use std::fs::{self, File, OpenOptions};
use std::hash::{BuildHasher as _, Hasher as _, RandomState};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::SystemTime;

use replay::PlayRecord;
use rules::RulePreset;
use tempfile::NamedTempFile;

use crate::bests::{
    BestKey, BestLookup, BestView, PlayBest, PlayerTotals, ProgressLookup, ProgressQuery, SavedPlay,
};
use crate::error::IoFailure;

fn temp_in(dir: &Path, bytes: &[u8]) -> io::Result<NamedTempFile> {
    let mut tmp = NamedTempFile::new_in(dir)?;
    tmp.write_all(bytes)?;
    tmp.as_file().sync_all()?;
    Ok(tmp)
}

pub fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    temp_in(path.parent().unwrap_or_else(|| Path::new(".")), bytes)?
        .persist(path)
        .map(|_| ())
        .map_err(|e| e.error)
}

pub type LinkCount = fn(&Path) -> Option<u64>;

pub fn is_link(path: &Path, links: LinkCount) -> io::Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            Ok(meta.file_type().is_symlink()
                || (meta.is_file() && links(path).is_some_and(|n| n > 1)))
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

pub fn clear_link(path: &Path, links: LinkCount) -> io::Result<bool> {
    if !is_link(path, links)? {
        return Ok(false);
    }
    remove_name(path).map(|()| true)
}

pub fn remove_name(path: &Path) -> io::Result<()> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => remove_link(path),
        Ok(meta) if !meta.is_dir() => fs::remove_file(path),
        Ok(_) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}

/// Removes the symbolic link or junction at `path`: a file link is removed
/// as a file, a folder link or junction as a folder; either removes only
/// the link.
fn remove_link(path: &Path) -> io::Result<()> {
    fs::remove_file(path).or_else(|e| fs::remove_dir(path).map_err(|_| e))
}

pub fn create_fresh(path: &Path) -> io::Result<File> {
    remove_name(path)?;
    OpenOptions::new().write(true).create_new(true).open(path)
}

pub fn open_lock(path: &Path, links: LinkCount) -> io::Result<File> {
    clear_link(path, links)?;
    OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecordRef {
    pub path: PathBuf,
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum SaveError {
    #[error("the record cannot be saved")]
    Io(#[source] IoFailure),
}

impl From<io::Error> for SaveError {
    fn from(e: io::Error) -> Self {
        Self::Io(e.into())
    }
}

pub trait RecordSink {
    fn save(&mut self, rec: &PlayRecord) -> Result<RecordRef, SaveError>;

    fn after_result(&mut self, play: &SavedPlay<'_>) -> Option<BestView> {
        let _ = play;
        None
    }

    fn best_before(&mut self, key: &BestKey, preset: &RulePreset) -> BestLookup {
        let _ = (key, preset);
        BestLookup::Unavailable
    }

    fn play_best(
        &mut self,
        key: &BestKey,
        preset: &RulePreset,
        progress: Option<ProgressQuery>,
    ) -> PlayBest {
        let _ = progress;
        PlayBest {
            best: self.best_before(key, preset),
            progress: ProgressLookup::Unavailable,
        }
    }

    fn totals(&mut self) -> Option<PlayerTotals> {
        None
    }
}

pub const SAVE_ATTEMPTS: u64 = 64;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LocalRecords {
    dir: PathBuf,
}

impl LocalRecords {
    #[must_use]
    pub fn new(dir: PathBuf) -> Self {
        Self { dir }
    }
}

fn numbers_exhausted() -> io::Error {
    io::Error::other("no record number is left")
}

impl RecordSink for LocalRecords {
    fn save(&mut self, rec: &PlayRecord) -> Result<RecordRef, SaveError> {
        let hex: String = rec
            .chart
            .identity
            .sha256
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        let dir = self.dir.join(hex);
        fs::create_dir_all(&dir)?;
        let mut last = 0_u64;
        for entry in fs::read_dir(&dir)? {
            let entry = entry?;
            if !entry.file_type()?.is_file() {
                continue;
            }
            let name = entry.file_name();
            let name = Path::new(&name);
            let number = name
                .file_stem()
                .filter(|_| name.extension().is_some_and(|e| e == "tprl"))
                .and_then(|s| s.to_str())
                .and_then(record_number);
            last = last.max(number.unwrap_or(0));
        }
        let first = last.checked_add(1).ok_or_else(numbers_exhausted)?;
        let path = publish(&dir, &replay::encode(rec), first, record_id(now_us()))?;
        Ok(RecordRef { path })
    }
}

fn record_number(stem: &str) -> Option<u64> {
    stem.split_once('-').map_or(stem, |(n, _)| n).parse().ok()
}

fn now_us() -> u64 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_micros()).unwrap_or(u64::MAX))
}

fn record_id(now_us: u64) -> u64 {
    static MADE: AtomicU64 = AtomicU64::new(0);
    let mut h = RandomState::new().build_hasher();
    h.write_u64(now_us);
    h.write_u32(std::process::id());
    h.write_u64(MADE.fetch_add(1, Ordering::Relaxed));
    h.finish()
}

fn publish(dir: &Path, bytes: &[u8], first: u64, id: u64) -> io::Result<PathBuf> {
    let mut tmp = temp_in(dir, bytes)?;
    let mut n = first;
    for _ in 0..SAVE_ATTEMPTS {
        let path = dir.join(format!("{n}-{id:016x}.tprl"));
        match tmp.persist_noclobber(&path) {
            Ok(_) => return Ok(path),
            Err(e) if e.error.kind() == io::ErrorKind::AlreadyExists => tmp = e.file,
            Err(e) => return Err(e.error),
        }
        n = n.checked_add(1).ok_or_else(numbers_exhausted)?;
    }
    Err(io::Error::from(io::ErrorKind::AlreadyExists))
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::sync::Barrier;

    use super::{SAVE_ATTEMPTS, publish, record_id, record_number};

    fn dir() -> tempfile::TempDir {
        tempfile::tempdir().unwrap()
    }

    #[test]
    fn a_taken_name_is_never_replaced() {
        let dir = dir();
        fs::write(dir.path().join("1-0000000000000007.tprl"), b"first").unwrap();
        let path = publish(dir.path(), b"second", 1, 7).unwrap();
        assert_eq!(path, dir.path().join("2-0000000000000007.tprl"));
        assert_eq!(
            fs::read(dir.path().join("1-0000000000000007.tprl")).unwrap(),
            b"first"
        );
        assert_eq!(fs::read(&path).unwrap(), b"second");
        let path = publish(dir.path(), b"third", 1, 8).unwrap();
        assert_eq!(path, dir.path().join("1-0000000000000008.tprl"));
    }

    #[test]
    fn two_publishers_competing_for_one_name_both_land() {
        let dir = dir();
        let barrier = Barrier::new(2);
        let paths: Vec<_> = std::thread::scope(|s| {
            let handles: Vec<_> = [b"writer a", b"writer b"]
                .into_iter()
                .map(|bytes| {
                    let (dir, barrier) = (dir.path(), &barrier);
                    s.spawn(move || {
                        barrier.wait();
                        (publish(dir, bytes, 1, 5).unwrap(), bytes)
                    })
                })
                .collect();
            handles.into_iter().map(|h| h.join().unwrap()).collect()
        });
        let mut names: Vec<_> = paths.iter().map(|(p, _)| p.clone()).collect();
        names.sort();
        assert_eq!(
            names,
            [
                dir.path().join("1-0000000000000005.tprl"),
                dir.path().join("2-0000000000000005.tprl")
            ]
        );
        for (path, bytes) in &paths {
            assert_eq!(fs::read(path).unwrap(), *bytes);
        }
    }

    #[test]
    fn numbering_past_the_last_number_is_an_error() {
        let dir = dir();
        let last = format!("{}-{:016x}.tprl", u64::MAX, 1);
        fs::write(dir.path().join(&last), b"last").unwrap();
        assert_eq!(
            publish(dir.path(), b"next", u64::MAX, 1)
                .unwrap_err()
                .kind(),
            std::io::ErrorKind::Other
        );
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn publishing_gives_up_after_the_bound_of_taken_names() {
        let dir = dir();
        let taken =
            |n: u64| fs::create_dir(dir.path().join(format!("{n}-0000000000000003.tprl"))).unwrap();
        for n in 1..SAVE_ATTEMPTS {
            taken(n);
        }
        let last = publish(dir.path(), b"x", 1, 3).unwrap();
        assert_eq!(
            last,
            dir.path()
                .join(format!("{SAVE_ATTEMPTS}-0000000000000003.tprl"))
        );
        fs::remove_file(&last).unwrap();
        taken(SAVE_ATTEMPTS);
        assert_eq!(
            publish(dir.path(), b"x", 1, 3).unwrap_err().kind(),
            std::io::ErrorKind::AlreadyExists
        );
        let names: Vec<_> = fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        assert!(names.iter().all(|n| n.ends_with(".tprl")), "{names:?}");
    }

    #[test]
    fn a_record_number_is_the_stem_up_to_its_id() {
        assert_eq!(record_number("12-00ab00cd00ef0012"), Some(12));
        assert_eq!(record_number("12"), Some(12));
        assert_eq!(record_number("x-1"), None);
        assert_eq!(record_number("notes"), None);
    }

    #[test]
    fn record_ids_do_not_repeat_with_the_clock() {
        let ids: std::collections::HashSet<u64> = (0..1_000).map(|_| record_id(42)).collect();
        assert_eq!(ids.len(), 1_000);
        let dir = dir();
        let first = publish(dir.path(), b"x", 1, record_id(42)).unwrap();
        fs::remove_file(&first).unwrap();
        let again = publish(dir.path(), b"x", 1, record_id(42)).unwrap();
        assert_ne!(first, again);
    }
}
