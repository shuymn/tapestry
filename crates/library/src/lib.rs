#![forbid(unsafe_code)]
#![deny(
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss
)]

#[cfg(test)]
extern crate self as library;

#[cfg(test)]
#[path = "../tests/common/mod.rs"]
mod test_common;

mod bests;
mod db;
mod difficulty;
mod loudness;
mod preview;
mod scan;
mod search;
mod stored_profile;
pub mod tables;

use std::collections::HashMap;
use std::ffi::OsString;
use std::fmt;
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io;
use std::path::{Component, Path, PathBuf, Prefix};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use rusqlite::Connection;

pub use bests::{
    AssistLamp, BESTS_VERSION, BREAKDOWN_BYTES, Best, Breakdown, Contribution, Ineligible,
    Ingested, Key, MAX_PROGRESS, PlayBest, PlayId, PlayKind, Progress, ProgressQuery, Score,
    ShownLamp, Sums, Totals, TotalsByKind, Verified, counts_for_best, ineligible,
};
pub use bms_model::ChartSummary;
pub use bms_parser::{ChartFacts, ChartMode, Header};
pub use db::Tuple;
pub use loudness::{LoudnessKey, LoudnessRow};
pub use preview::{ChartInfoView, GaugeTotal};
pub use scan::{
    BATCH, BEST_BATCH, BestsReport, HEADER_FIELD_BYTES, PassGuard, PassStart, REBUILD_MEMORY,
    Refusal, Refusals, Scan, ScanError, ScanOptions, ScanReport, ThreadStart, stamp,
};
pub use search::{FolderKey, FolderRow, Level, SEPARATOR, Search, Sort};
pub use stored_profile::{MAX_PROFILE_BYTES, MAX_ROWS, StoredProfile};

pub const SCHEMA_VERSION: i64 = 18;

#[derive(Debug, thiserror::Error)]
pub enum LibraryError {
    #[error("the library database cannot be used: {}", path.display())]
    Database {
        path: PathBuf,
        #[source]
        source: rusqlite::Error,
    },
    #[error("the old library database cannot be deleted: {}", path.display())]
    Remove {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("a library scan thread cannot be started")]
    Spawn(#[source] io::Error),
    #[error("the library database's path cannot be resolved: {}", path.display())]
    Resolve {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("the library database's lock cannot be taken: {}", path.display())]
    Lock {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("the library database is already open: {}", path.display())]
    AlreadyOpen { path: PathBuf },
    #[error("a library scan is already running")]
    ScanRunning,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Opened {
    Created,
    Current,
    Rebuilt { old_version: i64 },
}

impl fmt::Display for Opened {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Created => write!(f, "library: created schema version {SCHEMA_VERSION}"),
            Self::Current => write!(f, "library: schema version {SCHEMA_VERSION}"),
            Self::Rebuilt { old_version } => write!(
                f,
                "library: schema version {old_version} is not {SCHEMA_VERSION}; \
                 the database was deleted and is rebuilt by a full scan"
            ),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChartEntry {
    pub path: PathBuf,
    pub size: u64,
    pub mtime_ns: i64,
    pub sha256: [u8; 32],
    pub md5: [u8; 16],
    pub header: Header,
    pub random: bool,
    pub ln_mode: Option<bms_model::LnMode>,
    pub bga: bool,
    pub summary: Option<ChartSummary>,
    pub tempo_main: Option<bms_model::Tempo>,
    pub facts: Option<ChartFacts>,
    pub rank: Option<Option<rules::JudgeRank>>,
    pub images: Option<ChartNames>,
    pub info: Option<ChartInfoView>,
    pub difficulty: u8,
}

impl ChartEntry {
    #[must_use]
    pub fn ln_mode_in_effect(&self, chosen: bms_model::LnMode) -> bms_model::LnMode {
        let long = self.summary.is_none_or(|s| s.longs > 0);
        bms_model::LnMode::in_effect(long, self.ln_mode, chosen)
    }
}

pub const IMAGE_NAME_BYTES: usize = 1_024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Name {
    None,
    Named(String),
    Overlong,
}

impl Name {
    #[must_use]
    pub fn of(label: &str) -> Self {
        let name = label.trim();
        if name.is_empty() {
            Self::None
        } else if name.len() > IMAGE_NAME_BYTES {
            Self::Overlong
        } else {
            Self::Named(name.to_owned())
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChartNames {
    pub stagefile: Name,
    pub banner: Name,
    pub preview: Name,
}

impl ChartNames {
    #[must_use]
    pub fn of(labels: &bms_parser::Labels) -> Self {
        Self {
            stagefile: Name::of(&labels.stagefile),
            banner: Name::of(&labels.banner),
            preview: Name::of(&labels.preview),
        }
    }
}

#[derive(Debug)]
struct Owner {
    _lock: File,
    scanning: AtomicBool,
    catch_up: AtomicBool,
}

impl Owner {
    fn request(&self, conn: &Connection) -> rusqlite::Result<()> {
        db::request(conn).inspect_err(|_| self.catch_up.store(true, Ordering::Release))
    }
}

impl Owner {
    /// The database file itself is never locked: SQLite does its own locking on it.
    fn take(path: &Path) -> Result<Arc<Self>, LibraryError> {
        let mut name = path.file_name().unwrap_or_default().to_owned();
        name.push(".lock");
        let lock_path = path.with_file_name(name);
        let refused = |source| LibraryError::Lock {
            path: lock_path.clone(),
            source,
        };
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&lock_path)
            .map_err(refused)?;
        match lock.try_lock() {
            Ok(()) => Ok(Arc::new(Self {
                _lock: lock,
                scanning: AtomicBool::new(false),
                catch_up: AtomicBool::new(false),
            })),
            Err(TryLockError::WouldBlock) => Err(LibraryError::AlreadyOpen {
                path: path.to_owned(),
            }),
            Err(TryLockError::Error(e)) => Err(refused(e)),
        }
    }
}

#[derive(Debug)]
pub(crate) struct ScanLease(Arc<Owner>);

impl Drop for ScanLease {
    fn drop(&mut self) {
        self.0.scanning.store(false, Ordering::Release);
    }
}

fn resolve(path: &Path) -> Result<PathBuf, LibraryError> {
    let unresolved = |source| LibraryError::Resolve {
        path: path.to_owned(),
        source,
    };
    match fs::canonicalize(path) {
        Ok(file) => Ok(file),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            let name = path.file_name().ok_or_else(|| {
                unresolved(io::Error::new(io::ErrorKind::InvalidInput, "no file name"))
            })?;
            let dir = match path.parent() {
                Some(dir) if !dir.as_os_str().is_empty() => dir,
                _ => Path::new("."),
            };
            let candidate = fs::canonicalize(dir).map_err(unresolved)?.join(name);
            match fs::symlink_metadata(&candidate) {
                Err(gone) if gone.kind() == io::ErrorKind::NotFound => Ok(candidate),
                Ok(_) => Err(unresolved(e)),
                Err(other) => Err(unresolved(other)),
            }
        }
        Err(e) => Err(unresolved(e)),
    }
}

#[derive(Debug)]
pub struct Library {
    path: PathBuf,
    // Before `owner`, so the connection closes before the lock is released.
    reader: Connection,
    owner: Arc<Owner>,
    bests: BestsState,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BestsState {
    Current,
    Invalidated { old: Option<Tuple> },
}

impl fmt::Display for BestsState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Current => f.write_str("library: personal bests are current"),
            Self::Invalidated { old: None } => {
                f.write_str("library: personal bests are rebuilt from the records")
            }
            Self::Invalidated { old: Some(old) } => write!(
                f,
                "library: personal bests were derived under {old}, not {}; \
                 they were cleared and are rebuilt from the records",
                Tuple::current()
            ),
        }
    }
}

#[derive(Debug)]
pub struct BestWriter {
    path: PathBuf,
    // Before `owner`, so the connection closes before the lock is released.
    conn: Connection,
    owner: Arc<Owner>,
}

impl BestWriter {
    fn database(&self, source: rusqlite::Error) -> LibraryError {
        LibraryError::Database {
            path: self.path.clone(),
            source,
        }
    }

    pub fn ingest(&mut self, c: &Contribution) -> Result<Ingested, LibraryError> {
        let run = |conn: &mut Connection| {
            let tx = conn.transaction()?;
            let ingested = bests::ingest(&tx, c)?;
            tx.commit()?;
            Ok(ingested)
        };
        run(&mut self.conn).map_err(|e| self.database(e))
    }

    pub fn score(&self, key: &Key) -> Result<Option<Score>, LibraryError> {
        bests::score(&self.conn, key).map_err(|e| self.database(e))
    }

    pub fn play_best(
        &self,
        key: &Key,
        query: Option<ProgressQuery>,
    ) -> Result<PlayBest, LibraryError> {
        bests::play_best(&self.conn, key, query).map_err(|e| self.database(e))
    }

    pub fn totals(&self) -> Result<Totals, LibraryError> {
        bests::totals(&self.conn)
            .map(|t| t.sum())
            .map_err(|e| self.database(e))
    }

    pub fn request_pass(&self) -> Result<(), LibraryError> {
        self.owner.request(&self.conn).map_err(|e| self.database(e))
    }
}

impl Library {
    pub fn open(path: &Path) -> Result<(Self, Opened), LibraryError> {
        let resolved = resolve(path)?;
        let path = resolved.as_path();
        let owner = Owner::take(path)?;
        let database = |source| LibraryError::Database {
            path: path.to_owned(),
            source,
        };
        let opened = match db::stored_version(path).map_err(database)? {
            None => Opened::Created,
            Some(SCHEMA_VERSION) => Opened::Current,
            Some(old_version) => Opened::Rebuilt { old_version },
        };
        if opened != Opened::Current {
            db::remove(path)?;
        }
        let mut reader = db::connect(path).map_err(database)?;
        if opened != Opened::Current {
            db::create(&reader).map_err(database)?;
        }
        let bests = match db::check_tuple(&mut reader).map_err(database)? {
            None => BestsState::Current,
            Some(old) => BestsState::Invalidated { old },
        };
        Ok((
            Self {
                path: path.to_owned(),
                reader,
                owner,
                bests,
            },
            opened,
        ))
    }

    fn database(&self, source: rusqlite::Error) -> LibraryError {
        LibraryError::Database {
            path: self.path.clone(),
            source,
        }
    }

    #[must_use]
    pub const fn bests_state(&self) -> BestsState {
        self.bests
    }

    pub fn request_bests_pass(&self) -> Result<(), LibraryError> {
        self.owner
            .request(&self.reader)
            .map_err(|e| self.database(e))
    }

    pub fn bests_pending(&self) -> Result<bool, LibraryError> {
        let (requested, completed) = db::progress(&self.reader).map_err(|e| self.database(e))?;
        Ok(requested > completed || self.owner.catch_up.load(Ordering::Acquire))
    }

    pub fn bests(
        &self,
        preset_sha256: &[u8; 32],
        ln_mode: bms_model::LnMode,
    ) -> Result<HashMap<[u8; 32], Score>, LibraryError> {
        bests::scores(&self.reader, preset_sha256, ln_mode).map_err(|e| self.database(e))
    }

    pub fn totals(&self) -> Result<Totals, LibraryError> {
        self.totals_by_kind().map(|t| t.sum())
    }

    pub fn totals_by_kind(&self) -> Result<TotalsByKind, LibraryError> {
        bests::totals(&self.reader).map_err(|e| self.database(e))
    }

    pub fn loudness(&self, key: &LoudnessKey) -> Result<Option<LoudnessRow>, LibraryError> {
        loudness::get(&self.reader, key).map_err(|e| self.database(e))
    }

    pub fn store_loudness(
        &mut self,
        key: &LoudnessKey,
        row: &LoudnessRow,
    ) -> Result<(), LibraryError> {
        loudness::put(&mut self.reader, key, row).map_err(|source| LibraryError::Database {
            path: self.path.clone(),
            source,
        })
    }

    pub fn best_writer(&self) -> Result<BestWriter, LibraryError> {
        Ok(BestWriter {
            path: self.path.clone(),
            conn: db::connect(&self.path).map_err(|e| self.database(e))?,
            owner: Arc::clone(&self.owner),
        })
    }

    pub fn profile(&self, entry: &ChartEntry) -> Result<Option<StoredProfile>, LibraryError> {
        let Some(path) = entry.path.to_str() else {
            return Ok(None);
        };
        db::profile(&self.reader, path, &entry.sha256).map_err(|e| self.database(e))
    }

    pub fn charts(&self) -> Result<Vec<ChartEntry>, LibraryError> {
        db::charts(&self.reader).map_err(|source| LibraryError::Database {
            path: self.path.clone(),
            source,
        })
    }

    pub fn search(&self, search: &Search<'_>) -> Result<Vec<ChartEntry>, LibraryError> {
        search::run(&self.reader, search).map_err(|source| LibraryError::Database {
            path: self.path.clone(),
            source,
        })
    }

    pub fn top(&self) -> Result<Vec<FolderRow>, LibraryError> {
        search::top(&self.reader).map_err(|e| self.database(e))
    }

    pub fn level(&self, key: &FolderKey, sort: Sort, limit: usize) -> Result<Level, LibraryError> {
        search::level(&self.reader, key, sort, limit, || {}).map_err(|e| self.database(e))
    }

    pub fn listed_md5s(&self) -> Result<HashMap<[u8; 16], u64>, LibraryError> {
        search::listed_md5s(&self.reader).map_err(|e| self.database(e))
    }

    pub fn charts_by_md5(
        &self,
        md5s: &[[u8; 16]],
        sort: Sort,
        limit: usize,
    ) -> Result<Level, LibraryError> {
        search::by_md5(&self.reader, md5s, sort, limit).map_err(|e| self.database(e))
    }

    pub fn unlisted(&self) -> Result<u64, LibraryError> {
        search::unlisted(&self.reader).map_err(|e| self.database(e))
    }

    pub fn scan(&self, roots: &[PathBuf], options: ScanOptions) -> Result<Scan, LibraryError> {
        if self.owner.scanning.swap(true, Ordering::AcqRel) {
            return Err(LibraryError::ScanRunning);
        }
        let lease = ScanLease(Arc::clone(&self.owner));
        let writer = db::connect(&self.path).map_err(|source| LibraryError::Database {
            path: self.path.clone(),
            source,
        })?;
        let roots = roots.iter().map(|root| one_spelling(root)).collect();
        scan::start(writer, roots, options, lease).map_err(LibraryError::Spawn)
    }

    #[cfg(test)]
    pub(crate) const fn reader(&self) -> &Connection {
        &self.reader
    }
}

fn one_spelling(root: &Path) -> PathBuf {
    let mut spelled = PathBuf::new();
    for component in root.components() {
        match component {
            Component::Prefix(prefix) => {
                if let Prefix::UNC(server, share) = prefix.kind() {
                    // The prefix keeps the separators it was written with, and a
                    // share root holds its charts under its own separator.
                    let mut unc = OsString::from(r"\\");
                    unc.push(server);
                    unc.push(r"\");
                    unc.push(share);
                    unc.push(r"\");
                    spelled.push(unc);
                } else {
                    spelled.push(prefix.as_os_str());
                }
            }
            other => spelled.push(other),
        }
    }
    spelled
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn a_root_has_one_spelling() {
        let table = [
            (r"D:\Music", r"D:\Music"),
            (r"D:\Music\", r"D:\Music"),
            ("D:/Music", r"D:\Music"),
            (r"D:/Music\", r"D:\Music"),
            (r"D:\a\\b\.\c", r"D:\a\b\c"),
            (r"D:\", r"D:\"),
            ("D:/", r"D:\"),
            (r"\\server\share\dir", r"\\server\share\dir"),
            (r"\\server\share\dir\", r"\\server\share\dir"),
            ("//server/share/dir", r"\\server\share\dir"),
            ("//server/share/dir/", r"\\server\share\dir"),
            (r"\\server/share\dir", r"\\server\share\dir"),
            (r"\\server\share", r"\\server\share\"),
            (r"\\server\share\", r"\\server\share\"),
            ("//server/share", r"\\server\share\"),
            ("//server/share/", r"\\server\share\"),
            (r"\\?\D:\Music", r"\\?\D:\Music"),
            (r"\\?\UNC\server\share\dir", r"\\?\UNC\server\share\dir"),
        ];
        for (spelled, stored) in table {
            assert_eq!(
                one_spelling(Path::new(spelled)).to_str(),
                Some(stored),
                "{spelled}"
            );
        }
    }

    #[test]
    fn a_share_roots_spelling_is_its_charts_folder() {
        let root = one_spelling(Path::new("//server/share"));
        let chart = root.join("a.bms");
        assert_eq!(
            chart.parent().and_then(Path::to_str),
            root.to_str(),
            "{chart:?}"
        );
    }
}
