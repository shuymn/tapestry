use std::collections::HashMap;
use std::fmt;
use std::fs::{self, File};
use std::hash::{BuildHasher as _, Hasher as _, RandomState};
use std::io;
use std::panic::{self, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::UNIX_EPOCH;

use ::audio::{
    BankLimits, Decoded, FileRefusal, GenId, PickBudget, SYSTEM_KINDS, Sound, SystemGeneration,
    SystemKind,
};
use serde::{Deserialize, Serialize};

use crate::error::IoFailure;
pub use crate::save::LinkCount;
use crate::save::{open_lock, write_atomic};
use crate::settings::{DataRoot, PlayerSettingsError};

pub const PICK_BYTES: u64 = 128 * 1024 * 1024;

pub const SOUND_SETS_VERSION: i64 = 1;

pub const EXTENSIONS: [&str; 4] = ["wav", "flac", "ogg", "mp3"];

pub(crate) const SOUND_KEYS: [&str; 3] = ["sound_root", "bgm_root", "loop_result"];

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct SoundSettings {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sound_root: Option<PathBuf>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bgm_root: Option<PathBuf>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub loop_result: bool,
}

impl SoundSettings {
    #[must_use]
    pub fn is_default(&self) -> bool {
        self == &Self::default()
    }

    pub fn check(&self) -> Result<(), PlayerSettingsError> {
        for (key, root) in [
            ("sound_root", &self.sound_root),
            ("bgm_root", &self.bgm_root),
        ] {
            if let Some(root) = root
                && !root.as_os_str().is_empty()
                && !root.is_absolute()
            {
                return Err(PlayerSettingsError::SoundRoot {
                    key,
                    value: root.display().to_string(),
                });
            }
        }
        Ok(())
    }

    #[must_use]
    pub fn root(&self, role: SetRole, data: &DataRoot) -> Option<PathBuf> {
        let (given, default) = match role {
            SetRole::Sound => (&self.sound_root, data.sound()),
            SetRole::Bgm => (&self.bgm_root, data.bgm()),
        };
        match given {
            None => Some(default),
            Some(p) if p.as_os_str().is_empty() => None,
            Some(p) => Some(p.clone()),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SetRole {
    Sound,
    Bgm,
}

impl SetRole {
    #[must_use]
    pub const fn marker(self) -> SystemKind {
        match self {
            Self::Sound => SystemKind::Clear,
            Self::Bgm => SystemKind::Select,
        }
    }

    #[must_use]
    pub const fn of(kind: SystemKind) -> Self {
        match kind {
            SystemKind::Select | SystemKind::Decide => Self::Bgm,
            _ => Self::Sound,
        }
    }
}

#[must_use]
pub const fn file_stem(kind: SystemKind) -> &'static str {
    match kind {
        SystemKind::Select => "select",
        SystemKind::Decide => "decide",
        SystemKind::Scratch => "scratch",
        SystemKind::FolderOpen => "f-open",
        SystemKind::FolderClose => "f-close",
        SystemKind::OptionOpen => "o-open",
        SystemKind::OptionClose => "o-close",
        SystemKind::OptionChange => "o-change",
        SystemKind::PlayReady => "playready",
        SystemKind::PlayStop => "playstop",
        SystemKind::Clear => "clear",
        SystemKind::Fail => "fail",
        SystemKind::ResultClose => "resultclose",
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScanLimits {
    pub depth: usize,
    pub folders: usize,
    pub entries: usize,
}

impl Default for ScanLimits {
    fn default() -> Self {
        Self {
            depth: 8,
            folders: 4_096,
            entries: 65_536,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScanCap {
    Depth,
    Folders,
    Entries,
}

impl fmt::Display for ScanCap {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let limits = ScanLimits::default();
        match self {
            Self::Depth => write!(f, "folders deeper than {} were not searched", limits.depth),
            Self::Folders => write!(f, "the search stopped after {} folders", limits.folders),
            Self::Entries => write!(f, "the search stopped after {} entries", limits.entries),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Scanned {
    pub sets: Vec<PathBuf>,
    pub caps: Vec<ScanCap>,
}

#[must_use]
pub fn scan(root: &Path, role: SetRole, limits: &ScanLimits) -> Scanned {
    let mut out = Scanned::default();
    let is_folder = fs::symlink_metadata(root)
        .is_ok_and(|m| m.file_type().is_dir() && !m.file_type().is_symlink());
    let Some(root) = is_folder.then(|| root.canonicalize().ok()).flatten() else {
        return out;
    };
    let cap = |out: &mut Scanned, c| {
        if !out.caps.contains(&c) {
            out.caps.push(c);
        }
    };
    let (mut listed, mut entries) = (0_usize, 0_usize);
    let mut stack = vec![(root, 0_usize)];
    'scan: while let Some((folder, depth)) = stack.pop() {
        if listed == limits.folders {
            cap(&mut out, ScanCap::Folders);
            break;
        }
        listed += 1;
        let Ok(list) = fs::read_dir(&folder) else {
            continue;
        };
        let mut children = Vec::new();
        for entry in list {
            if entries == limits.entries {
                cap(&mut out, ScanCap::Entries);
                break 'scan;
            }
            entries += 1;
            let Ok(entry) = entry else { continue };
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_dir() && !kind.is_symlink() {
                if depth == limits.depth {
                    cap(&mut out, ScanCap::Depth);
                } else {
                    children.push(entry.path());
                }
            }
        }
        set_if_marked(&folder, role, &mut out);
        children.sort();
        stack.extend(children.into_iter().rev().map(|c| (c, depth + 1)));
    }
    out.sets.sort();
    out
}

fn set_if_marked(folder: &Path, role: SetRole, out: &mut Scanned) {
    if locate(folder, role.marker(), &mut Vec::new()).is_some() {
        out.sets.push(folder.to_owned());
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Why {
    Escapes,
    NotAFile,
    Unresolved,
    Extension,
    Unreadable(io::ErrorKind),
    File(FileRefusal),
}

impl fmt::Display for Why {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Escapes => f.write_str("it leads out of its folder"),
            Self::NotAFile => f.write_str("it is not a regular file"),
            Self::Unresolved => f.write_str("it cannot be resolved"),
            Self::Extension => f.write_str("it leads to a file of another extension"),
            Self::Unreadable(kind) => write!(f, "it cannot be read: {kind}"),
            Self::File(r) => r.fmt(f),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Refused {
    pub path: PathBuf,
    pub why: Why,
}

impl fmt::Display for Refused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "system sound {} was refused: {}",
            self.path.display(),
            self.why
        )
    }
}

fn locate(folder: &Path, kind: SystemKind, refused: &mut Vec<Refused>) -> Option<PathBuf> {
    for ext in EXTENSIONS {
        let joined = folder.join(format!("{}.{ext}", file_stem(kind)));
        let why = match candidate_metadata(&joined) {
            Ok(_) => match admit(folder, &joined, ext) {
                Ok((canonical, _)) => return Some(canonical),
                Err(why) => why,
            },
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(e) => Why::Unreadable(e.kind()),
        };
        refused.push(Refused { path: joined, why });
    }
    None
}

fn admit(folder: &Path, joined: &Path, ext: &str) -> Result<(PathBuf, fs::Metadata), Why> {
    let canonical = joined.canonicalize().map_err(|_| Why::Unresolved)?;
    if !canonical.starts_with(folder) {
        return Err(Why::Escapes);
    }
    let meta = fs::metadata(&canonical)
        .ok()
        .filter(fs::Metadata::is_file)
        .ok_or(Why::NotAFile)?;
    if !canonical
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case(ext))
    {
        return Err(Why::Extension);
    }
    Ok((canonical, meta))
}

fn candidate_metadata(path: &Path) -> io::Result<fs::Metadata> {
    #[cfg(test)]
    if let Some(kind) = inject::metadata_fault(path) {
        return Err(kind.into());
    }
    fs::symlink_metadata(path)
}

#[cfg(test)]
mod inject {
    use std::cell::RefCell;
    use std::io::ErrorKind;
    use std::path::{Path, PathBuf};

    thread_local! {
        static METADATA: RefCell<Vec<(PathBuf, ErrorKind)>> = const { RefCell::new(Vec::new()) };
    }

    pub fn fail_metadata(path: &Path, kind: ErrorKind) {
        METADATA.with(|m| m.borrow_mut().push((path.to_owned(), kind)));
    }

    pub fn metadata_fault(path: &Path) -> Option<ErrorKind> {
        METADATA.with(|m| m.borrow().iter().find(|(p, _)| p == path).map(|&(_, k)| k))
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FileStamp {
    pub name: String,
    pub size: u64,
    pub mtime_ns: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SourceIdentity {
    pub path: PathBuf,
    pub files: Vec<FileStamp>,
}

impl SourceIdentity {
    fn of(folder: &Path, links: LinkCount) -> Self {
        let mut files = Vec::new();
        for kind in SystemKind::ALL {
            for ext in EXTENSIONS {
                let name = format!("{}.{ext}", file_stem(kind));
                let path = folder.join(&name);
                if fs::symlink_metadata(&path).is_err() {
                    continue;
                }
                let (size, mtime_ns) = match admit(folder, &path, ext) {
                    Ok((canonical, meta)) if links(&canonical) == Some(1) => {
                        (meta.len(), mtime_ns(&meta))
                    }
                    _ => (0, 0),
                };
                files.push(FileStamp {
                    name,
                    size,
                    mtime_ns,
                });
            }
        }
        files.sort_by(|a, b| a.name.cmp(&b.name));
        Self {
            path: folder.to_owned(),
            files,
        }
    }
}

fn mtime_ns(meta: &fs::Metadata) -> i64 {
    meta.modified()
        .ok()
        .map_or(0, |t| match t.duration_since(UNIX_EPOCH) {
            Ok(d) => i64::try_from(d.as_nanos()).unwrap_or(i64::MAX),
            Err(e) => i64::try_from(e.duration().as_nanos()).map_or(i64::MIN, |n| -n),
        })
}

impl fmt::Display for SourceIdentity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.path.display().fmt(f)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Source {
    SoundSet,
    BgmSet,
    Defaults,
}

impl Source {
    pub const ALL: [Self; 3] = [Self::SoundSet, Self::BgmSet, Self::Defaults];

    const fn index(self) -> usize {
        self as usize
    }
}

#[derive(Clone, Debug)]
pub struct SetPick {
    pub sound_set: Option<PathBuf>,
    pub bgm_set: Option<PathBuf>,
    pub defaults: PathBuf,
    pub id: GenId,
    pub rate: u32,
    pub limits: BankLimits,
    pub skipped: Vec<SourceIdentity>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Resolved {
    Found { path: PathBuf, source: Source },
    Silent,
}

#[derive(Clone, Debug)]
pub struct Resolution {
    pub kinds: [Resolved; SYSTEM_KINDS],
    pub sources: [Option<SourceIdentity>; 3],
    pub refused: Vec<Refused>,
}

pub fn resolve(
    pick: &SetPick,
    links: LinkCount,
    excluded: &mut dyn FnMut(&SourceIdentity) -> bool,
) -> Resolution {
    let mut sources: [Option<SourceIdentity>; 3] = Default::default();
    for (source, folder) in [
        (Source::SoundSet, pick.sound_set.as_deref()),
        (Source::BgmSet, pick.bgm_set.as_deref()),
        (Source::Defaults, Some(pick.defaults.as_path())),
    ] {
        let Some(folder) = folder.and_then(|f| f.canonicalize().ok()) else {
            continue;
        };
        let identity = SourceIdentity::of(&folder, links);
        if !excluded(&identity)
            && let Some(slot) = sources.get_mut(source.index())
        {
            *slot = Some(identity);
        }
    }
    let mut refused = Vec::new();
    let kinds = SystemKind::ALL.map(|kind| {
        let set = match SetRole::of(kind) {
            SetRole::Sound => Source::SoundSet,
            SetRole::Bgm => Source::BgmSet,
        };
        for source in [set, Source::Defaults] {
            let Some(Some(identity)) = sources.get(source.index()) else {
                continue;
            };
            if let Some(path) = locate(&identity.path, kind, &mut refused) {
                return Resolved::Found { path, source };
            }
        }
        Resolved::Silent
    });
    Resolution {
        kinds,
        sources,
        refused,
    }
}

#[must_use]
pub fn random_index(n: usize) -> usize {
    let n = u64::try_from(n).unwrap_or(u64::MAX).max(1);
    let mut h = RandomState::new().build_hasher();
    h.write_u64(n);
    usize::try_from(h.finish() % n).unwrap_or(0)
}

pub fn choose(
    sets: &[PathBuf],
    recovery: &mut Recovery,
    skipped: &[SourceIdentity],
    index: &mut dyn FnMut(usize) -> usize,
) -> Option<PathBuf> {
    let links = recovery.fs.links();
    let open: Vec<&PathBuf> = sets
        .iter()
        .filter(|set| {
            let named = recovery.names(set) || skipped.iter().any(|s| &s.path == *set);
            !named || {
                let identity = SourceIdentity::of(set, links);
                recovery.admits(&identity) && !skipped.contains(&identity)
            }
        })
        .collect();
    if open.is_empty() {
        return None;
    }
    let at = index(open.len()).min(open.len() - 1);
    open.get(at).map(|p| (*p).clone())
}

pub trait RecoveryFs: Send {
    fn lock(&mut self, path: &Path) -> io::Result<bool>;

    fn read(&mut self, path: &Path) -> io::Result<Option<Vec<u8>>>;

    fn write(&mut self, path: &Path, bytes: &[u8]) -> io::Result<()>;

    /// The standard library reads it portably only on Unix, so the caller
    /// supplies it.
    fn links(&self) -> LinkCount;
}

const fn no_count(_: &Path) -> Option<u64> {
    None
}

#[derive(Debug)]
pub struct DiskFs {
    lock: Option<File>,
    links: LinkCount,
}

impl DiskFs {
    #[must_use]
    pub fn new(links: LinkCount) -> Self {
        Self { lock: None, links }
    }
}

impl Default for DiskFs {
    fn default() -> Self {
        Self::new(no_count)
    }
}

impl RecoveryFs for DiskFs {
    fn lock(&mut self, path: &Path) -> io::Result<bool> {
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir)?;
        }
        let file = open_lock(path, self.links)?;
        match file.try_lock() {
            Ok(()) => {
                self.lock = Some(file);
                Ok(true)
            }
            Err(fs::TryLockError::WouldBlock) => Ok(false),
            Err(fs::TryLockError::Error(e)) => Err(e),
        }
    }

    fn read(&mut self, path: &Path) -> io::Result<Option<Vec<u8>>> {
        match fs::read(path) {
            Ok(bytes) => Ok(Some(bytes)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }

    fn write(&mut self, path: &Path, bytes: &[u8]) -> io::Result<()> {
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir)?;
        }
        write_atomic(path, bytes)
    }

    fn links(&self) -> LinkCount {
        self.links
    }
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum Unavailable {
    #[error(
        "{} is held by another tapestry: sound sets are off for this run",
        .path.display()
    )]
    Locked { path: PathBuf },
    #[error("{} cannot be locked ({}): sound sets are off for this run", .path.display(), .failure.message())]
    Lock { path: PathBuf, failure: IoFailure },
    #[error(
        "{} cannot be read ({}): sound sets are off for this run; move it aside to use them again",
        .path.display(),
        .failure.message()
    )]
    Read { path: PathBuf, failure: IoFailure },
    #[error(
        "{} cannot be parsed ({detail}): sound sets are off for this run; move it aside to use \
         them again",
        .path.display()
    )]
    Parse { path: PathBuf, detail: String },
    #[error(
        "{} has version {}; this tapestry reads only version {SOUND_SETS_VERSION}: sound sets \
         are off for this run; move it aside to use them again",
        .path.display(),
        .found.map_or_else(|| "none".to_owned(), |v| v.to_string())
    )]
    Version { path: PathBuf, found: Option<i64> },
    #[error("{} cannot be written ({}): sound sets are off for this run", .path.display(), .failure.message())]
    Commit { path: PathBuf, failure: IoFailure },
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct StateFile {
    version: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    decoding: Option<SourceIdentity>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    quarantined: Vec<SourceIdentity>,
}

pub struct Recovery {
    fs: Box<dyn RecoveryFs>,
    path: PathBuf,
    state: StateFile,
}

impl fmt::Debug for Recovery {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Recovery")
            .field("path", &self.path)
            .field("state", &self.state)
            .finish_non_exhaustive()
    }
}

#[derive(Debug)]
pub struct Opened {
    pub recovery: Recovery,
    pub quarantined: Option<SourceIdentity>,
}

impl Recovery {
    pub fn open(root: &DataRoot, mut fs: Box<dyn RecoveryFs>) -> Result<Opened, Unavailable> {
        let lock = root.sound_sets_lock();
        match fs.lock(&lock) {
            Ok(true) => {}
            Ok(false) => return Err(Unavailable::Locked { path: lock }),
            Err(e) => {
                return Err(Unavailable::Lock {
                    path: lock,
                    failure: e.into(),
                });
            }
        }
        let path = root.sound_sets();
        let read = fs.read(&path).map_err(|e| Unavailable::Read {
            path: path.clone(),
            failure: e.into(),
        })?;
        let mut recovery = Self {
            fs,
            path,
            state: StateFile {
                version: SOUND_SETS_VERSION,
                ..StateFile::default()
            },
        };
        let Some(bytes) = read else {
            recovery.commit()?;
            return Ok(Opened {
                recovery,
                quarantined: None,
            });
        };
        recovery.state = recovery.parse(&bytes)?;
        let quarantined = recovery.state.decoding.take();
        if let Some(marker) = &quarantined {
            recovery.state.quarantined.retain(|q| q != marker);
            recovery.state.quarantined.push(marker.clone());
            recovery.commit()?;
        }
        Ok(Opened {
            recovery,
            quarantined,
        })
    }

    fn parse(&self, bytes: &[u8]) -> Result<StateFile, Unavailable> {
        let parse = |detail: String| Unavailable::Parse {
            path: self.path.clone(),
            detail,
        };
        let text = std::str::from_utf8(bytes).map_err(|e| parse(e.to_string()))?;
        let table: toml::Table = toml::from_str(text).map_err(|e| parse(e.to_string()))?;
        let found = match table.get("version") {
            None => None,
            Some(toml::Value::Integer(v)) => Some(*v),
            Some(_) => return Err(parse("version is not an integer".to_owned())),
        };
        if found != Some(SOUND_SETS_VERSION) {
            return Err(Unavailable::Version {
                path: self.path.clone(),
                found,
            });
        }
        toml::from_str(text).map_err(|e| parse(e.to_string()))
    }

    #[must_use]
    pub fn quarantined(&self) -> &[SourceIdentity] {
        &self.state.quarantined
    }

    #[must_use]
    pub fn decoding(&self) -> Option<&SourceIdentity> {
        self.state.decoding.as_ref()
    }

    #[must_use]
    pub fn names(&self, folder: &Path) -> bool {
        self.state.quarantined.iter().any(|q| q.path == folder)
    }

    pub fn admits(&mut self, identity: &SourceIdentity) -> bool {
        if self.state.quarantined.contains(identity) {
            return false;
        }
        self.state.quarantined.retain(|q| q.path != identity.path);
        true
    }

    pub fn mark(&mut self, identity: &SourceIdentity) -> Result<(), Unavailable> {
        self.state.decoding = Some(identity.clone());
        self.commit().inspect_err(|_| self.state.decoding = None)
    }

    pub fn clear(&mut self) -> Result<(), Unavailable> {
        self.state.decoding = None;
        self.commit()
    }

    fn commit(&mut self) -> Result<(), Unavailable> {
        let failed = |failure: IoFailure| Unavailable::Commit {
            path: self.path.clone(),
            failure,
        };
        let text = toml::to_string(&self.state)
            .map_err(|e| failed(io::Error::new(io::ErrorKind::InvalidData, e).into()))?;
        self.fs
            .write(&self.path, text.as_bytes())
            .map_err(|e| failed(e.into()))
    }
}

pub trait DecodeFile: Sync {
    fn decode(
        &self,
        path: &Path,
        rate: u32,
        budget: &PickBudget,
        limits: &BankLimits,
        cancel: &(dyn Fn() -> bool + Sync),
    ) -> Result<Decoded, FileRefusal>;
}

#[derive(Clone, Copy, Debug, Default)]
pub struct OneFile;

impl DecodeFile for OneFile {
    fn decode(
        &self,
        path: &Path,
        rate: u32,
        budget: &PickBudget,
        limits: &BankLimits,
        cancel: &(dyn Fn() -> bool + Sync),
    ) -> Result<Decoded, FileRefusal> {
        ::audio::decode_one(path, rate, budget, limits, cancel)
    }
}

#[derive(Debug)]
pub enum PickDecode {
    Ready(SystemGeneration),
    Cancelled,
    Panicked,
}

#[derive(Debug)]
pub struct PickReport {
    pub decode: PickDecode,
    pub recovery: Result<(), Unavailable>,
    pub refused: Vec<Refused>,
    pub panicked: Vec<SourceIdentity>,
}

type Slots = [Option<Arc<Sound>>; SYSTEM_KINDS];

pub fn decode_pick(
    pick: &SetPick,
    budget: &PickBudget,
    recovery: &mut Recovery,
    cancel: &(dyn Fn() -> bool + Sync),
    decoder: &dyn DecodeFile,
) -> PickReport {
    let body = panic::catch_unwind(AssertUnwindSafe(|| {
        pick_body(pick, budget, recovery, cancel, decoder)
    }));
    body.unwrap_or_else(|_| {
        let recovery = match recovery.decoding() {
            Some(_) => recovery.clear(),
            None => Ok(()),
        };
        PickReport {
            decode: PickDecode::Panicked,
            recovery,
            refused: Vec::new(),
            panicked: Vec::new(),
        }
    })
}

fn pick_body(
    pick: &SetPick,
    budget: &PickBudget,
    recovery: &mut Recovery,
    cancel: &(dyn Fn() -> bool + Sync),
    decoder: &dyn DecodeFile,
) -> PickReport {
    let links = recovery.fs.links();
    let resolution = resolve(pick, links, &mut |id| {
        !recovery.admits(id) || pick.skipped.contains(id)
    });
    let mut slots: Slots = Default::default();
    let mut digests: HashMap<[u8; 32], Arc<Sound>> = HashMap::new();
    let mut report = PickReport {
        decode: PickDecode::Cancelled,
        recovery: Ok(()),
        refused: resolution.refused,
        panicked: Vec::new(),
    };
    let mut cancelled = false;
    for source in Source::ALL {
        let files: Vec<(SystemKind, &Path)> = SystemKind::ALL
            .into_iter()
            .filter_map(|kind| match resolution.kinds.get(kind.index()) {
                Some(Resolved::Found { path, source: s }) if *s == source => {
                    Some((kind, path.as_path()))
                }
                _ => None,
            })
            .collect();
        let Some(Some(identity)) = resolution.sources.get(source.index()) else {
            continue;
        };
        if files.is_empty() {
            continue;
        }
        if cancel() {
            cancelled = true;
            break;
        }
        if let Err(e) = recovery.mark(identity) {
            report.recovery = Err(e);
            break;
        }
        let decoded = panic::catch_unwind(AssertUnwindSafe(|| {
            decode_source(&files, pick, budget, cancel, decoder, &mut digests)
        }));
        let cleared = recovery.clear();
        match decoded {
            Ok(SourceDecode {
                sounds,
                refused: r,
                cancelled: c,
            }) => {
                report.refused.extend(r);
                for (kind, sound) in sounds {
                    if let Some(slot) = slots.get_mut(kind.index()) {
                        *slot = Some(sound);
                    }
                }
                cancelled = c;
            }
            Err(_) => report.panicked.push(identity.clone()),
        }
        if let Err(e) = cleared {
            report.recovery = Err(e);
            break;
        }
        if cancelled {
            break;
        }
    }
    if cancelled {
        return report;
    }
    let mut generation = SystemGeneration::new(pick.id, pick.rate);
    for (kind, slot) in SystemKind::ALL.into_iter().zip(slots) {
        if let Some(sound) = slot {
            generation = generation.with(kind, sound);
        }
    }
    report.decode = PickDecode::Ready(generation);
    report
}

struct SourceDecode {
    sounds: Vec<(SystemKind, Arc<Sound>)>,
    refused: Vec<Refused>,
    cancelled: bool,
}

fn decode_source(
    files: &[(SystemKind, &Path)],
    pick: &SetPick,
    budget: &PickBudget,
    cancel: &(dyn Fn() -> bool + Sync),
    decoder: &dyn DecodeFile,
    digests: &mut HashMap<[u8; 32], Arc<Sound>>,
) -> SourceDecode {
    let mut out = SourceDecode {
        sounds: Vec::new(),
        refused: Vec::new(),
        cancelled: false,
    };
    for &(kind, path) in files {
        match decoder.decode(path, pick.rate, budget, &pick.limits, cancel) {
            Ok(Decoded::Sound { sound, digest }) => {
                let sound = Arc::new(sound);
                digests.insert(digest, Arc::clone(&sound));
                out.sounds.push((kind, sound));
            }
            Ok(Decoded::Same { digest }) => {
                if let Some(sound) = digests.get(&digest) {
                    out.sounds.push((kind, Arc::clone(sound)));
                }
            }
            Err(FileRefusal::Cancelled) => {
                out.cancelled = true;
                break;
            }
            Err(e) => out.refused.push(Refused {
                path: path.to_owned(),
                why: Why::File(e),
            }),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use std::io::ErrorKind;

    use super::*;

    fn wav(value: i16) -> Vec<u8> {
        let data: u32 = 128;
        let mut b = Vec::new();
        b.extend_from_slice(b"RIFF");
        b.extend_from_slice(&(36 + data).to_le_bytes());
        b.extend_from_slice(b"WAVEfmt ");
        b.extend_from_slice(&16u32.to_le_bytes());
        b.extend_from_slice(&1u16.to_le_bytes());
        b.extend_from_slice(&1u16.to_le_bytes());
        b.extend_from_slice(&48_000u32.to_le_bytes());
        b.extend_from_slice(&96_000u32.to_le_bytes());
        b.extend_from_slice(&2u16.to_le_bytes());
        b.extend_from_slice(&16u16.to_le_bytes());
        b.extend_from_slice(b"data");
        b.extend_from_slice(&data.to_le_bytes());
        for _ in 0..64 {
            b.extend_from_slice(&value.to_le_bytes());
        }
        b
    }

    fn decode(pick: &SetPick, recovery: &mut Recovery) -> PickReport {
        let budget = PickBudget::new(PICK_BYTES);
        decode_pick(pick, &budget, recovery, &|| false, &OneFile)
    }

    #[test]
    fn an_unreadable_candidate_is_refused_and_named() {
        let tmp = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/tmp");
        fs::create_dir_all(&tmp).unwrap();
        let dir = tempfile::tempdir_in(tmp).unwrap();
        let data = DataRoot::new(dir.path().join("data"));
        let set = data.sound().join("set");
        fs::create_dir_all(&set).unwrap();
        for (name, value) in [
            ("clear.wav", 1),
            ("fail.wav", 2),
            ("scratch.wav", 3),
            ("scratch.flac", 4),
        ] {
            fs::write(set.join(name), wav(value)).unwrap();
        }
        let pick = SetPick {
            sound_set: Some(set.clone()),
            bgm_set: None,
            defaults: data.default_sounds(),
            id: GenId(1),
            rate: 48_000,
            limits: BankLimits::default(),
            skipped: Vec::new(),
        };
        let mut recovery = Recovery::open(&data, Box::new(DiskFs::default()))
            .unwrap()
            .recovery;
        let set = set.canonicalize().unwrap();
        for name in ["fail.wav", "scratch.wav"] {
            inject::fail_metadata(&set.join(name), ErrorKind::PermissionDenied);
        }
        let b = decode(&pick, &mut recovery);
        let PickDecode::Ready(generation) = b.decode else {
            panic!("{:?}", b.decode)
        };
        let unreadable = |name: &str| Refused {
            path: set.join(name),
            why: Why::Unreadable(ErrorKind::PermissionDenied),
        };
        let mut refused = b.refused.clone();
        refused.sort_by(|x, y| x.path.cmp(&y.path));
        assert_eq!(
            refused,
            [unreadable("fail.wav"), unreadable("scratch.wav")],
            "each refused once"
        );
        assert_eq!(generation.sound(SystemKind::Fail), None);
        assert!(generation.sound(SystemKind::Scratch).is_some());
        assert!(generation.sound(SystemKind::Clear).is_some());
    }
}
