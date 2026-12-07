use std::collections::{HashMap, HashSet};
use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read as _, Write as _};
use std::path::{Path, PathBuf};

use serde::de::{DeserializeSeed, Deserializer, IgnoredAny, MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest as _, Sha256};

pub const MAX_FILE_BYTES: u64 = 16 * 1024 * 1024;
pub const MAX_ENTRIES: usize = 65_536;
pub const MAX_TABLES: usize = 64;
pub const STORE_VERSION: u32 = 1;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Table {
    pub name: String,
    pub symbol: String,
    pub levels: Vec<TableLevel>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TableLevel {
    pub level: String,
    pub md5s: Vec<[u8; 16]>,
}

impl Table {
    #[must_use]
    pub fn label(&self, level: &TableLevel) -> String {
        format!("{}{}", self.symbol, level.level)
    }

    #[must_use]
    pub fn entries(&self) -> usize {
        self.levels.iter().map(|l| l.md5s.len()).sum()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Input {
    Header,
    Data,
}

impl fmt::Display for Input {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Header => "the header",
            Self::Data => "the data",
        })
    }
}

#[derive(Debug, thiserror::Error)]
pub enum TableError {
    #[error("{}", path.display())]
    Io {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("{}: is a symbolic link or junction, which a table is never read through", .0.display())]
    Link(PathBuf),
    #[error("{}: is not a regular file", .0.display())]
    NotFile(PathBuf),
    #[error("{}: is larger than {MAX_FILE_BYTES} bytes", .0.display())]
    TooLarge(PathBuf),
    #[error("{input} is not valid JSON")]
    Json {
        input: Input,
        #[source]
        source: serde_json::Error,
    },
    #[error("the header has no name (a non-empty string)")]
    NoName,
    #[error("{0} has more than {MAX_ENTRIES} entries")]
    TooManyEntries(Input),
    #[error("the header has no data_url: give the data file with --data")]
    NoDataUrl,
    #[error(
        "data_url {0:?} is a URL or an absolute path, which is never fetched: give the data file with --data"
    )]
    DataUrlAbsolute(String),
    #[error("data_url {0:?} leads out of the header's folder: give the data file with --data")]
    DataUrlEscape(String),
    #[error(
        "data_url {url:?} passes the symbolic link or junction {}: give the data file with --data",
        path.display()
    )]
    DataUrlLink { url: String, path: PathBuf },
    #[error("{MAX_TABLES} tables are kept already: remove one first")]
    TooManyTables,
    #[error("the table has more than {0} levels, more than selection lists")]
    TooManyLevels(usize),
    #[error("the table would be stored in more than {MAX_FILE_BYTES} bytes")]
    StoredTooLarge,
    #[error("no table is named {0:?}")]
    NotFound(String),
    #[error(
        "{}: a stored table of version {found}, where this build reads version {STORE_VERSION}: import the table again",
        path.display()
    )]
    Version { path: PathBuf, found: u64 },
    #[error("{}: the stored table does not read: {reason}", path.display())]
    Stored { path: PathBuf, reason: String },
}

fn io_error(path: &Path) -> impl FnOnce(io::Error) -> TableError + '_ {
    |source| TableError::Io {
        path: path.to_owned(),
        source,
    }
}

fn is_link(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt as _;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
        if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return true;
        }
    }
    meta.file_type().is_symlink()
}

fn open_lock(path: &Path) -> Result<File, TableError> {
    match fs::symlink_metadata(path) {
        Ok(meta) if is_link(&meta) => return Err(TableError::Link(path.to_owned())),
        Ok(_) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(source) => {
            return Err(TableError::Io {
                path: path.to_owned(),
                source,
            });
        }
    }
    let mut options = OpenOptions::new();
    options.read(true).write(true).create(true).truncate(false);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt as _;
        const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let lock = options.open(path).map_err(io_error(path))?;
    lock.lock().map_err(io_error(path))?;
    Ok(lock)
}

fn read_capped(path: &Path) -> Result<Vec<u8>, TableError> {
    let meta = fs::symlink_metadata(path).map_err(io_error(path))?;
    if meta.file_type().is_symlink() {
        return Err(TableError::Link(path.to_owned()));
    }
    if !meta.is_file() {
        return Err(TableError::NotFile(path.to_owned()));
    }
    if meta.len() > MAX_FILE_BYTES {
        return Err(TableError::TooLarge(path.to_owned()));
    }
    let file = File::open(path).map_err(io_error(path))?;
    if !file.metadata().map_err(io_error(path))?.is_file() {
        return Err(TableError::NotFile(path.to_owned()));
    }
    let mut bytes = Vec::new();
    file.take(MAX_FILE_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(io_error(path))?;
    if bytes.len() as u64 > MAX_FILE_BYTES {
        return Err(TableError::TooLarge(path.to_owned()));
    }
    Ok(bytes)
}

fn without_bom(bytes: &[u8]) -> &[u8] {
    bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes)
}

fn level_text(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

fn md5_of(text: &str) -> Option<[u8; 16]> {
    let digits = text.as_bytes();
    if digits.len() != 32 || !digits.iter().all(u8::is_ascii_hexdigit) {
        return None;
    }
    let mut md5 = [0; 16];
    for (byte, pair) in md5.iter_mut().zip(digits.as_chunks::<2>().0) {
        let hex = std::str::from_utf8(pair).ok()?;
        *byte = u8::from_str_radix(hex, 16).ok()?;
    }
    Some(md5)
}

fn hex(bytes: &[u8]) -> String {
    use fmt::Write as _;
    bytes.iter().fold(String::new(), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    })
}

struct Items<F> {
    limit: usize,
    each: F,
}

impl<'de, F: FnMut(Value)> Visitor<'de> for Items<F> {
    type Value = Option<()>;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("an array")
    }

    fn visit_seq<A: SeqAccess<'de>>(mut self, mut seq: A) -> Result<Self::Value, A::Error> {
        let mut n = 0;
        while n < self.limit {
            let Some(v) = seq.next_element::<Value>()? else {
                return Ok(Some(()));
            };
            (self.each)(v);
            n += 1;
        }
        let mut over = false;
        while seq.next_element::<IgnoredAny>()?.is_some() {
            over = true;
        }
        Ok((!over).then_some(()))
    }
}

impl<'de, F: FnMut(Value)> DeserializeSeed<'de> for Items<F> {
    type Value = Option<()>;

    fn deserialize<D: Deserializer<'de>>(self, d: D) -> Result<Self::Value, D::Error> {
        d.deserialize_seq(self)
    }
}

#[derive(Debug, Default)]
struct RawHeader {
    name: Option<Value>,
    symbol: Option<Value>,
    level_order: Vec<String>,
    level_order_over: bool,
    data_url: Option<Value>,
}

impl<'de> Visitor<'de> for &mut RawHeader {
    type Value = ();

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("an object")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<(), A::Error> {
        while let Some(key) = map.next_key::<String>()? {
            match key.as_str() {
                "name" => self.name = Some(map.next_value()?),
                "symbol" => self.symbol = Some(map.next_value()?),
                "data_url" => self.data_url = Some(map.next_value()?),
                "level_order" => {
                    let mut order = Vec::new();
                    let within = map.next_value_seed(Items {
                        limit: MAX_ENTRIES,
                        each: |v: Value| order.extend(level_text(&v)),
                    })?;
                    self.level_order = order;
                    self.level_order_over = within.is_none();
                }
                _ => {
                    map.next_value::<IgnoredAny>()?;
                }
            }
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Header {
    pub name: String,
    pub symbol: String,
    pub level_order: Vec<String>,
    pub data_url: Option<String>,
}

impl Header {
    pub fn parse(bytes: &[u8]) -> Result<Self, TableError> {
        let mut raw = RawHeader::default();
        let mut d = serde_json::Deserializer::from_slice(without_bom(bytes));
        d.deserialize_map(&mut raw)
            .and_then(|()| d.end())
            .map_err(|source| TableError::Json {
                input: Input::Header,
                source,
            })?;
        if raw.level_order_over {
            return Err(TableError::TooManyEntries(Input::Header));
        }
        let name = match raw.name {
            Some(Value::String(name)) if !name.is_empty() => name,
            _ => return Err(TableError::NoName),
        };
        let text = |v: Option<Value>| match v {
            Some(Value::String(s)) => Some(s),
            _ => None,
        };
        Ok(Self {
            name,
            symbol: text(raw.symbol).unwrap_or_default(),
            level_order: raw.level_order,
            data_url: text(raw.data_url),
        })
    }

    pub fn with_data(self, bytes: &[u8]) -> Result<Parsed, TableError> {
        let mut entries: Vec<(String, [u8; 16])> = Vec::new();
        let mut skipped = 0;
        let mut d = serde_json::Deserializer::from_slice(without_bom(bytes));
        let within = Items {
            limit: MAX_ENTRIES,
            each: |v: Value| {
                let level = v.get("level").and_then(level_text);
                let md5 = v.get("md5").and_then(Value::as_str).and_then(md5_of);
                match (level, md5) {
                    (Some(level), Some(md5)) => entries.push((level, md5)),
                    _ => skipped += 1,
                }
            },
        }
        .deserialize(&mut d)
        .and_then(|within| d.end().map(|()| within))
        .map_err(|source| TableError::Json {
            input: Input::Data,
            source,
        })?;
        if within.is_none() {
            return Err(TableError::TooManyEntries(Input::Data));
        }
        Ok(Parsed {
            table: self.table(entries),
            skipped,
        })
    }

    fn table(self, entries: Vec<(String, [u8; 16])>) -> Table {
        let named: HashSet<&str> = entries.iter().map(|(l, _)| l.as_str()).collect();
        let mut index: HashMap<String, usize> = HashMap::new();
        let mut levels: Vec<TableLevel> = Vec::new();
        let mut add = |level: &str, levels: &mut Vec<TableLevel>| {
            if !index.contains_key(level) {
                index.insert(level.to_owned(), levels.len());
                levels.push(TableLevel {
                    level: level.to_owned(),
                    md5s: Vec::new(),
                });
            }
            index.get(level).copied()
        };
        for level in &self.level_order {
            if named.contains(level.as_str()) {
                add(level, &mut levels);
            }
        }
        let mut seen: HashSet<(usize, [u8; 16])> = HashSet::new();
        for (level, md5) in &entries {
            if let Some(at) = add(level, &mut levels)
                && seen.insert((at, *md5))
                && let Some(l) = levels.get_mut(at)
            {
                l.md5s.push(*md5);
            }
        }
        Table {
            name: self.name,
            symbol: self.symbol,
            levels,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Parsed {
    pub table: Table,
    pub skipped: usize,
}

pub fn data_path(header: &Path, url: &str) -> Result<PathBuf, TableError> {
    if url.contains(':') || url.starts_with(['/', '\\']) {
        return Err(TableError::DataUrlAbsolute(url.to_owned()));
    }
    let mut path = header
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."))
        .to_path_buf();
    let mut named = false;
    for segment in url.split(['/', '\\']) {
        match segment {
            "" | "." => continue,
            ".." => return Err(TableError::DataUrlEscape(url.to_owned())),
            s if s.contains('\0') => return Err(TableError::DataUrlEscape(url.to_owned())),
            s => path.push(s),
        }
        named = true;
        match fs::symlink_metadata(&path) {
            Ok(meta) if meta.file_type().is_symlink() => {
                return Err(TableError::DataUrlLink {
                    url: url.to_owned(),
                    path,
                });
            }
            Ok(_) => {}
            Err(source) => return Err(TableError::Io { path, source }),
        }
    }
    if named {
        Ok(path)
    } else {
        Err(TableError::NoDataUrl)
    }
}

pub fn read(header: &Path, data: Option<&Path>) -> Result<Parsed, TableError> {
    let read = Header::parse(&read_capped(header)?)?;
    let data = match data {
        Some(data) => data.to_owned(),
        None => data_path(
            header,
            read.data_url.as_deref().ok_or(TableError::NoDataUrl)?,
        )?,
    };
    read.with_data(&read_capped(&data)?)
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Stored {
    version: u32,
    name: String,
    symbol: String,
    levels: Vec<StoredLevel>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct StoredLevel {
    level: String,
    md5: Vec<String>,
}

#[derive(Deserialize)]
struct StoredVersion {
    version: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Imported {
    pub table: Table,
    pub skipped: usize,
    pub replaced: bool,
}

#[derive(Debug, Default)]
pub struct Loaded {
    pub tables: Vec<Table>,
    pub errors: Vec<TableError>,
}

#[derive(Clone, Debug)]
pub struct TableStore {
    dir: PathBuf,
    max_levels: usize,
}

impl TableStore {
    #[must_use]
    pub const fn new(dir: PathBuf, max_levels: usize) -> Self {
        Self { dir, max_levels }
    }

    fn file_of(&self, name: &str) -> PathBuf {
        let digest = Sha256::digest(name.as_bytes());
        self.dir.join(format!(
            "{}.json",
            hex(digest.get(..16).unwrap_or_default())
        ))
    }

    fn files(&self) -> Result<Vec<PathBuf>, TableError> {
        let entries = match fs::read_dir(&self.dir) {
            Ok(entries) => entries,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(source) => {
                return Err(TableError::Io {
                    path: self.dir.clone(),
                    source,
                });
            }
        };
        let mut files = Vec::new();
        for entry in entries {
            let path = entry.map_err(io_error(&self.dir))?.path();
            if path.extension().is_some_and(|e| e == "json") {
                files.push(path);
            }
        }
        files.sort();
        Ok(files)
    }

    pub fn import(&self, header: &Path, data: Option<&Path>) -> Result<Imported, TableError> {
        let Parsed { table, skipped } = read(header, data)?;
        let replaced = self.save(&table)?;
        Ok(Imported {
            table,
            skipped,
            replaced,
        })
    }

    pub fn save(&self, table: &Table) -> Result<bool, TableError> {
        if table.levels.len() > self.max_levels {
            return Err(TableError::TooManyLevels(self.max_levels));
        }
        let file = self.file_of(&table.name);
        let stored = Stored {
            version: STORE_VERSION,
            name: table.name.clone(),
            symbol: table.symbol.clone(),
            levels: table
                .levels
                .iter()
                .map(|l| StoredLevel {
                    level: l.level.clone(),
                    md5: l.md5s.iter().map(|m| hex(m)).collect(),
                })
                .collect(),
        };
        let bytes = serde_json::to_vec(&stored).map_err(|e| TableError::Io {
            path: file.clone(),
            source: io::Error::other(e),
        })?;
        if bytes.len() as u64 > MAX_FILE_BYTES {
            return Err(TableError::StoredTooLarge);
        }
        fs::create_dir_all(&self.dir).map_err(io_error(&self.dir))?;
        let lock_path = self.dir.join("tables.lock");
        let _lock = open_lock(&lock_path)?;
        let files = self.files()?;
        let replaced = files.contains(&file);
        if !replaced && files.len() >= MAX_TABLES {
            return Err(TableError::TooManyTables);
        }
        let mut tmp = tempfile::NamedTempFile::new_in(&self.dir).map_err(io_error(&self.dir))?;
        tmp.write_all(&bytes).map_err(io_error(&file))?;
        tmp.as_file().sync_all().map_err(io_error(&file))?;
        tmp.persist(&file).map_err(|e| TableError::Io {
            path: file.clone(),
            source: e.error,
        })?;
        Ok(replaced)
    }

    pub fn remove(&self, name: &str) -> Result<(), TableError> {
        let file = self.file_of(name);
        match fs::remove_file(&file) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                Err(TableError::NotFound(name.to_owned()))
            }
            Err(source) => Err(TableError::Io { path: file, source }),
        }
    }

    #[must_use]
    pub fn load(&self) -> Loaded {
        let mut loaded = Loaded::default();
        let files = match self.files() {
            Ok(files) => files,
            Err(e) => {
                loaded.errors.push(e);
                return loaded;
            }
        };
        for file in files {
            if loaded.tables.len() == MAX_TABLES {
                loaded.errors.push(TableError::TooManyTables);
                break;
            }
            match self.read_stored(&file) {
                Ok(table) => loaded.tables.push(table),
                Err(e) => loaded.errors.push(e),
            }
        }
        loaded.tables.sort_by(|a, b| a.name.cmp(&b.name));
        loaded
    }

    fn read_stored(&self, path: &Path) -> Result<Table, TableError> {
        let bytes = read_capped(path)?;
        let stored_error = |reason: String| TableError::Stored {
            path: path.to_owned(),
            reason,
        };
        let version: StoredVersion =
            serde_json::from_slice(&bytes).map_err(|e| stored_error(e.to_string()))?;
        if version.version != u64::from(STORE_VERSION) {
            return Err(TableError::Version {
                path: path.to_owned(),
                found: version.version,
            });
        }
        let stored: Stored =
            serde_json::from_slice(&bytes).map_err(|e| stored_error(e.to_string()))?;
        let entries: usize = stored.levels.iter().map(|l| l.md5.len()).sum();
        if stored.name.is_empty() || entries > MAX_ENTRIES || stored.levels.len() > self.max_levels
        {
            return Err(stored_error(
                "its name is empty or it is past the limits".into(),
            ));
        }
        let levels = stored
            .levels
            .into_iter()
            .map(|l| {
                let md5s = l.md5.iter().map(|m| md5_of(m)).collect::<Option<_>>();
                md5s.map(|md5s| TableLevel {
                    level: l.level,
                    md5s,
                })
            })
            .collect::<Option<Vec<_>>>()
            .ok_or_else(|| stored_error("an MD5 is not 32 hexadecimal digits".into()))?;
        Ok(Table {
            name: stored.name,
            symbol: stored.symbol,
            levels,
        })
    }
}

#[cfg(test)]
mod tests;
