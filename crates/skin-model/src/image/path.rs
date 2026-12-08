#![deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]

use std::collections::VecDeque;
use std::fs::{self, File};
use std::hash::{Hash, Hasher};
use std::io::{self, Read as _};
use std::path::{Path, PathBuf};

use super::source::FileSource;
use super::{MAX_FILE_BYTES, MAX_PATH_BYTES};

#[derive(Debug)]
pub(crate) enum PathError {
    Rejected,
    Missing,
    Escapes,
    NotAFile,
    TooLarge,
    Io(io::Error),
}

fn is_relative_form(name: &str) -> bool {
    name.len() <= MAX_PATH_BYTES
        && !name.is_empty()
        && !name.starts_with(['/', '\\'])
        && !name.contains([':', '\0'])
}

fn is_confined_name(name: &str) -> bool {
    is_relative_form(name) && name.split(['/', '\\']).all(|part| part != "..")
}

fn normalise(name: &str) -> Option<String> {
    let mut parts: Vec<&str> = Vec::new();
    for part in name.split(['/', '\\']) {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            _ => parts.push(part),
        }
    }
    Some(parts.join("/"))
}

fn checked_len(meta: &fs::Metadata, cap: u64) -> Result<u64, PathError> {
    if !meta.is_file() {
        return Err(PathError::NotAFile);
    }
    if meta.len() > cap {
        return Err(PathError::TooLarge);
    }
    Ok(meta.len())
}

// Opening a FIFO blocks: the file type is checked before any open.
pub(crate) fn resolve(root: &Path, name: &str) -> Result<(PathBuf, u64), PathError> {
    resolve_within(root, name, MAX_FILE_BYTES)
}

pub(crate) fn resolve_within(
    root: &Path,
    name: &str,
    cap: u64,
) -> Result<(PathBuf, u64), PathError> {
    if !is_confined_name(name) {
        return Err(PathError::Rejected);
    }
    let joined = root.join(name.replace('\\', "/"));
    let canonical = match joined.canonicalize() {
        Ok(c) => c,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Err(PathError::Missing),
        Err(e) => return Err(PathError::Io(e)),
    };
    if !canonical.starts_with(root) {
        return Err(PathError::Escapes);
    }
    let meta = fs::metadata(&canonical).map_err(PathError::Io)?;
    let len = checked_len(&meta, cap)?;
    Ok((canonical, len))
}

pub(crate) fn open(canonical: &Path) -> Result<(File, u64), PathError> {
    open_within(canonical, MAX_FILE_BYTES)
}

pub(crate) fn open_within(canonical: &Path, cap: u64) -> Result<(File, u64), PathError> {
    let file = File::open(canonical).map_err(PathError::Io)?;
    let meta = file.metadata().map_err(PathError::Io)?;
    let len = checked_len(&meta, cap)?;
    Ok((file, len))
}

#[derive(Debug, thiserror::Error)]
pub enum RootError {
    #[error(
        "the name is not a relative path (empty, rooted, with a drive or stream colon \
         or a NUL, or longer than {MAX_PATH_BYTES} bytes)"
    )]
    Rejected,
    #[error("the name leads above the skin folder")]
    Underflow,
    #[error("no such file or folder")]
    Missing,
    #[error("the name resolves outside the skin folder")]
    Escapes,
    #[error(
        "a link on the path leads nowhere inside the skin folder (its target is missing, \
         asks for a child under a file or is too long, or more than {MAX_LINK_HOPS} links \
         chain)"
    )]
    Dangling,
    #[error("not a regular file")]
    NotAFile,
    #[error("not a folder")]
    NotAFolder,
    #[error("the file is {len} bytes, more than the {max} allowed")]
    TooLarge { len: u64, max: u64 },
    #[error("the folder holds more than the {max} entries allowed")]
    TooManyEntries { max: usize },
    #[error("cannot open the skin folder: {0}")]
    Folder(#[source] io::Error),
    #[error(transparent)]
    Io(io::Error),
}

#[derive(Clone, Debug)]
pub struct Root {
    dir: PathBuf,
    as_given: PathBuf,
    source: FileSource,
}

pub const MAX_LINK_HOPS: u32 = 32;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum From {
    Name,
    Link,
}

fn absent(e: &io::Error) -> bool {
    matches!(
        e.kind(),
        io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
    )
}

fn anchored(path: &str) -> Option<(String, Vec<String>)> {
    let sep = |c: char| c == '/' || c == '\\';
    let (anchor, rest) = if cfg!(windows) {
        let plain = if let Some(unc) = path.strip_prefix(r"\\?\UNC\") {
            format!(r"\\{unc}")
        } else if let Some(v) = path.strip_prefix(r"\\?\") {
            v.to_owned()
        } else if path.starts_with(r"\\.\") || path.starts_with(r"\??\") {
            return None;
        } else {
            path.to_owned()
        };
        let bytes = plain.as_bytes();
        if bytes.len() >= 3
            && bytes.first().is_some_and(u8::is_ascii_alphabetic)
            && bytes.get(1) == Some(&b':')
            && bytes.get(2).is_some_and(|&b| b == b'/' || b == b'\\')
        {
            (plain.get(..2)?.to_owned(), plain.get(3..)?.to_owned())
        } else {
            let unc = plain.strip_prefix(r"\\").or(plain.strip_prefix("//"))?;
            let mut parts = unc.splitn(3, sep);
            let server = parts.next().filter(|s| !s.is_empty())?;
            let share = parts.next().filter(|s| !s.is_empty())?;
            (
                format!(r"\\{server}\{share}"),
                parts.next().unwrap_or("").to_owned(),
            )
        }
    } else {
        (String::from("/"), path.strip_prefix('/')?.to_owned())
    };
    let parts = rest
        .split(sep)
        .filter(|p| !p.is_empty() && *p != ".")
        .map(str::to_owned)
        .collect();
    Some((anchor, parts))
}

#[derive(Clone, Debug)]
pub struct FileId {
    canonical: PathBuf,
    name: String,
}

impl FileId {
    #[must_use]
    pub fn canonical(&self) -> &Path {
        &self.canonical
    }

    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }
}

impl PartialEq for FileId {
    fn eq(&self, other: &Self) -> bool {
        self.canonical == other.canonical
    }
}

impl Eq for FileId {}

impl Hash for FileId {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.canonical.hash(state);
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub name: String,
    pub folder: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Listing {
    pub entries: Vec<Entry>,
    pub enumerated: usize,
}

impl Root {
    pub fn new(dir: &Path) -> Result<Self, RootError> {
        let as_given = std::path::absolute(dir).map_err(RootError::Folder)?;
        let dir = dir.canonicalize().map_err(RootError::Folder)?;
        if !dir.is_dir() {
            return Err(RootError::NotAFolder);
        }
        Ok(Self {
            dir,
            as_given,
            source: FileSource::disk(),
        })
    }

    #[must_use]
    pub fn with_source(&self, source: FileSource) -> Self {
        Self {
            dir: self.dir.clone(),
            as_given: self.as_given.clone(),
            source,
        }
    }

    #[must_use]
    pub fn source(&self) -> &FileSource {
        &self.source
    }

    pub(crate) fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn check_name(name: &str) -> Result<(), RootError> {
        if is_relative_form(name) {
            Ok(())
        } else {
            Err(RootError::Rejected)
        }
    }

    pub fn normalise(name: &str) -> Result<String, RootError> {
        Self::check_name(name)?;
        normalise(name).ok_or(RootError::Underflow)
    }

    fn locate(&self, name: &str) -> Result<(PathBuf, String), RootError> {
        let normal = Self::normalise(name)?;
        let reached = self.walk(&normal)?;
        let canonical = match reached.canonicalize() {
            Ok(c) => c,
            Err(e) if absent(&e) => return Err(RootError::Missing),
            Err(e) => return Err(RootError::Io(e)),
        };
        if !canonical.starts_with(&self.dir) {
            return Err(RootError::Escapes);
        }
        Ok((canonical, normal))
    }

    fn walk(&self, normal: &str) -> Result<PathBuf, RootError> {
        let mut queue: VecDeque<(String, From)> = normal
            .split('/')
            .filter(|p| !p.is_empty())
            .map(|p| (p.to_owned(), From::Name))
            .collect();
        let mut at = self.dir.clone();
        let mut hops = 0;
        while let Some((part, from)) = queue.pop_front() {
            if part == ".." {
                if at == self.dir {
                    return Err(RootError::Escapes);
                }
                at.pop();
                continue;
            }
            let next = at.join(&part);
            let meta = match fs::symlink_metadata(&next) {
                Ok(m) => m,
                Err(e) if absent(&e) => {
                    return Err(match from {
                        From::Name => RootError::Missing,
                        From::Link => RootError::Dangling,
                    });
                }
                Err(e) => return Err(RootError::Io(e)),
            };
            if meta.file_type().is_symlink() {
                hops += 1;
                if hops > MAX_LINK_HOPS {
                    return Err(RootError::Dangling);
                }
                let target = fs::read_link(&next).map_err(RootError::Io)?;
                let rest = self.inside(&at, &target)?;
                for p in rest.into_iter().rev() {
                    queue.push_front((p, From::Link));
                }
                at.clone_from(&self.dir);
            } else if meta.is_dir() {
                at = next;
            } else if let Some(&(_, after)) = queue.front() {
                return Err(match after {
                    From::Name => RootError::Missing,
                    From::Link => RootError::Dangling,
                });
            } else {
                at = next;
            }
        }
        Ok(at)
    }

    fn inside(&self, at: &Path, target: &Path) -> Result<Vec<String>, RootError> {
        let target = target.to_str().ok_or(RootError::Escapes)?;
        if target.len() > MAX_PATH_BYTES {
            return Err(RootError::Dangling);
        }
        let relative = if cfg!(windows) {
            let b = target.as_bytes();
            !(target.starts_with(['/', '\\']) || b.get(1) == Some(&b':'))
        } else {
            !target.starts_with('/')
        };
        let full = if relative {
            let base = at.to_str().ok_or(RootError::Escapes)?;
            format!("{base}/{target}")
        } else {
            target.to_owned()
        };
        let (anchor, parts) = anchored(&full).ok_or(RootError::Escapes)?;
        for root in [&self.dir, &self.as_given] {
            let Some((root_anchor, root_parts)) = root.to_str().and_then(anchored) else {
                continue;
            };
            if anchor == root_anchor && parts.starts_with(&root_parts) {
                return Ok(parts.get(root_parts.len()..).unwrap_or(&[]).to_vec());
            }
        }
        Err(RootError::Escapes)
    }

    // Opening a FIFO blocks: the file type is checked before any open.
    pub fn read(&self, name: &str, max_bytes: u64) -> Result<(Vec<u8>, FileId), RootError> {
        let (canonical, normal) = self.locate(name)?;
        if normal.is_empty() {
            return Err(RootError::NotAFile);
        }
        let bounded = |meta: &fs::Metadata| {
            if !meta.is_file() {
                return Err(RootError::NotAFile);
            }
            if meta.len() > max_bytes {
                return Err(RootError::TooLarge {
                    len: meta.len(),
                    max: max_bytes,
                });
            }
            Ok(meta.len())
        };
        bounded(&fs::metadata(&canonical).map_err(RootError::Io)?)?;
        let file = File::open(&canonical).map_err(RootError::Io)?;
        let len = bounded(&file.metadata().map_err(RootError::Io)?)?;
        let mut bytes = Vec::with_capacity(usize::try_from(len).unwrap_or(0));
        file.take(max_bytes.saturating_add(1))
            .read_to_end(&mut bytes)
            .map_err(RootError::Io)?;
        let read = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
        if read > max_bytes {
            return Err(RootError::TooLarge {
                len: read,
                max: max_bytes,
            });
        }
        Ok((
            bytes,
            FileId {
                canonical,
                name: normal,
            },
        ))
    }

    pub fn open(&self, name: &str) -> Result<(File, FileId), RootError> {
        let (canonical, normal) = self.locate(name)?;
        if normal.is_empty() {
            return Err(RootError::NotAFile);
        }
        let regular = |meta: &fs::Metadata| {
            if meta.is_file() {
                Ok(())
            } else {
                Err(RootError::NotAFile)
            }
        };
        regular(&fs::metadata(&canonical).map_err(RootError::Io)?)?;
        let file = File::open(&canonical).map_err(RootError::Io)?;
        regular(&file.metadata().map_err(RootError::Io)?)?;
        Ok((
            file,
            FileId {
                canonical,
                name: normal,
            },
        ))
    }

    pub fn list(&self, dir: &str, max_entries: usize) -> Result<Listing, RootError> {
        let (canonical, normal) = if dir.is_empty() {
            (self.dir.clone(), String::new())
        } else {
            self.locate(dir)?
        };
        if !fs::metadata(&canonical).map_err(RootError::Io)?.is_dir() {
            return Err(RootError::NotAFolder);
        }
        let mut entries = Vec::new();
        let mut enumerated = 0;
        for entry in fs::read_dir(&canonical).map_err(RootError::Io)? {
            enumerated += 1;
            if enumerated > max_entries {
                return Err(RootError::TooManyEntries { max: max_entries });
            }
            let entry = entry.map_err(RootError::Io)?;
            let Ok(name) = entry.file_name().into_string() else {
                continue;
            };
            let mut path = entry.path();
            if entry.file_type().map_err(RootError::Io)?.is_symlink() {
                let named = if normal.is_empty() {
                    name.clone()
                } else {
                    format!("{normal}/{name}")
                };
                let Ok(reached) = self.walk(&named) else {
                    continue;
                };
                path = reached;
            }
            let Ok(meta) = fs::symlink_metadata(&path) else {
                continue;
            };
            if meta.is_file() || meta.is_dir() {
                entries.push(Entry {
                    name,
                    folder: meta.is_dir(),
                });
            }
        }
        entries.sort_unstable_by(|a, b| a.name.cmp(&b.name));
        Ok(Listing {
            entries,
            enumerated,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::{is_confined_name, is_relative_form, normalise};
    use crate::image::MAX_PATH_BYTES;

    #[test]
    fn names_leaving_the_folder_are_refused() {
        let long = "a".repeat(MAX_PATH_BYTES + 1);
        for bad in [
            "",
            "../x.png",
            "..\\x.png",
            "a/../../x.png",
            "/x.png",
            "\\x.png",
            "\\\\server\\s\\x.png",
            "C:\\x.png",
            "c:x.png",
            "x.png:s",
            "a\0.png",
            long.as_str(),
        ] {
            assert!(!is_confined_name(bad), "{bad}");
        }
        let at_cap = "a".repeat(MAX_PATH_BYTES);
        for good in ["x.png", "a/b.png", "a\\b.png", "..x.png", at_cap.as_str()] {
            assert!(is_confined_name(good), "{good}");
        }
    }

    #[test]
    fn the_form_is_checked_on_every_platform() {
        let long = "a".repeat(MAX_PATH_BYTES + 1);
        for bad in [
            "",
            "/x",
            "\\x",
            "\\\\server\\s\\x",
            "//server/s/x",
            "\\\\?\\C:\\x",
            "//?/C:/x",
            "\\\\?\\UNC\\server\\s",
            "C:\\x",
            "c:x",
            "x:s",
            "a\0b",
            long.as_str(),
        ] {
            assert!(!is_relative_form(bad), "{bad}");
        }
        for good in ["x", "a/../b", "..\\x", "./x"] {
            assert!(is_relative_form(good), "{good}");
        }
    }

    #[test]
    fn normalising_drops_dots_and_refuses_underflow() {
        assert_eq!(normalise("a/./b//c").as_deref(), Some("a/b/c"));
        assert_eq!(normalise("a\\..\\b").as_deref(), Some("b"));
        assert_eq!(
            normalise("play/../_font/x.ttf").as_deref(),
            Some("_font/x.ttf")
        );
        assert_eq!(normalise("a/..").as_deref(), Some(""));
        assert_eq!(normalise(".."), None);
        assert_eq!(normalise("a/../../x"), None);
        assert_eq!(normalise("../a/x"), None);
    }
}
