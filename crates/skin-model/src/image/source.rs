#![deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]

use std::collections::HashMap;
use std::fmt;
use std::io::{self, Read as _};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use super::cim::{self, CimError, CimHeader};
use super::decode::{self, Bands, DecodeError, Mode, Probe};
use super::font::{FontError, MAX_TOTAL_FONT_BYTES};
use super::path::{self, PathError};
use super::{FileAt, ImageError, MAX_FILE_BYTES, MAX_FILES, MAX_PATH_BYTES, Stop};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Failed {
    Rejected,
    Missing,
    Escapes,
    NotAFile,
    TooLarge,
    HeaderTooLarge,
    Unsupported,
    Changed,
    HeaderChanged,
    DecoderLimit,
    Cim(CimError),
}

impl Failed {
    fn of_path(e: &PathError) -> Option<Self> {
        match e {
            PathError::Rejected => Some(Self::Rejected),
            PathError::Missing => Some(Self::Missing),
            PathError::Escapes => Some(Self::Escapes),
            PathError::NotAFile => Some(Self::NotAFile),
            PathError::TooLarge => Some(Self::TooLarge),
            PathError::Io(_) => None,
        }
    }

    fn of_decode(e: &DecodeError) -> Option<Self> {
        match e {
            DecodeError::HeaderTooLarge => Some(Self::HeaderTooLarge),
            DecodeError::Unsupported => Some(Self::Unsupported),
            DecodeError::Changed => Some(Self::Changed),
            DecodeError::HeaderChanged => Some(Self::HeaderChanged),
            DecodeError::DecoderLimit => Some(Self::DecoderLimit),
            &DecodeError::Cim(why) => Some(Self::Cim(why)),
            DecodeError::Image(_)
            | DecodeError::Png(_)
            | DecodeError::Io(_)
            | DecodeError::Refused => None,
        }
    }

    fn of_image(e: &ImageError) -> Option<Self> {
        match e {
            ImageError::PathRejected { .. } => Some(Self::Rejected),
            ImageError::Missing { .. } => Some(Self::Missing),
            ImageError::PathEscapes { .. } => Some(Self::Escapes),
            ImageError::NotAFile { .. } => Some(Self::NotAFile),
            ImageError::FileTooLarge { .. } => Some(Self::TooLarge),
            ImageError::HeaderTooLarge { .. } => Some(Self::HeaderTooLarge),
            ImageError::Unsupported { .. } => Some(Self::Unsupported),
            ImageError::DimensionsChanged { .. } => Some(Self::Changed),
            ImageError::HeaderChanged { .. } => Some(Self::HeaderChanged),
            ImageError::DecoderLimit { .. } => Some(Self::DecoderLimit),
            &ImageError::Cim { why, .. } => Some(Self::Cim(why)),
            _ => None,
        }
    }

    fn path(self) -> Option<PathError> {
        match self {
            Self::Rejected => Some(PathError::Rejected),
            Self::Missing => Some(PathError::Missing),
            Self::Escapes => Some(PathError::Escapes),
            Self::NotAFile => Some(PathError::NotAFile),
            Self::TooLarge => Some(PathError::TooLarge),
            _ => None,
        }
    }

    fn header(self) -> HeaderFail {
        match self.path() {
            Some(p) => HeaderFail::Path(p),
            None => HeaderFail::Decode(match self {
                Self::HeaderTooLarge => DecodeError::HeaderTooLarge,
                Self::Changed => DecodeError::Changed,
                Self::HeaderChanged => DecodeError::HeaderChanged,
                Self::DecoderLimit => DecodeError::DecoderLimit,
                Self::Cim(why) => DecodeError::Cim(why),
                _ => DecodeError::Unsupported,
            }),
        }
    }

    fn image(self, at: FileAt) -> ImageError {
        match self.header() {
            HeaderFail::Path(p) => ImageError::path(at, p),
            HeaderFail::Decode(d) => ImageError::decode(at, d),
        }
    }
}

#[derive(Debug)]
pub(crate) enum HeaderFail {
    Path(PathError),
    Decode(DecodeError),
}

impl HeaderFail {
    fn recorded(&self) -> Option<Failed> {
        match self {
            Self::Path(p) => Failed::of_path(p),
            Self::Decode(d) => Failed::of_decode(d),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CacheBounds {
    pub resolutions: usize,
    pub contents: usize,
    pub fnt_bytes: u64,
    pub font_bytes: u64,
}

impl CacheBounds {
    pub const DEFAULT: Self = Self {
        resolutions: MAX_FILES,
        contents: MAX_FILES,
        fnt_bytes: MAX_TOTAL_FONT_BYTES,
        font_bytes: MAX_TOTAL_FONT_BYTES,
    };
}

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
enum ContentKey {
    Header(PathBuf),
    FntText(PathBuf),
    Page(PathBuf),
    FontMagic(PathBuf),
    FontBytes(PathBuf),
}

#[derive(Clone, Debug)]
enum Content {
    Header(Result<Probe, Failed>),
    FntText(Arc<[u8]>),
    Page([u32; 2], Mode, Result<(), Failed>),
    FontMagic(Result<Option<[u8; 4]>, Failed>),
    FontBytes(Arc<[u8]>),
}

#[derive(Debug, Default)]
struct Entries {
    resolutions: HashMap<String, Result<(PathBuf, u64), Failed>>,
    contents: HashMap<ContentKey, Content>,
    fnt_bytes: u64,
    font_bytes: u64,
}

pub struct ResourceCache {
    root: PathBuf,
    bounds: CacheBounds,
    entries: Mutex<Entries>,
}

impl fmt::Debug for ResourceCache {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let e = self.lock();
        f.debug_struct("ResourceCache")
            .field("root", &self.root)
            .field("resolutions", &e.resolutions.len())
            .field("contents", &e.contents.len())
            .field("fnt_bytes", &e.fnt_bytes)
            .field("font_bytes", &e.font_bytes)
            .finish()
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CacheUsage {
    pub resolutions: usize,
    pub name_bytes: u64,
    pub contents: usize,
    pub fnt_bytes: u64,
    pub font_bytes: u64,
}

impl ResourceCache {
    #[must_use]
    pub fn new(root: &path::Root) -> Arc<Self> {
        Self::bounded(root, CacheBounds::DEFAULT)
    }

    #[cfg(any(test, feature = "dev-tools"))]
    #[must_use]
    pub fn with_bounds(root: &path::Root, bounds: CacheBounds) -> Arc<Self> {
        Self::bounded(root, bounds)
    }

    fn bounded(root: &path::Root, bounds: CacheBounds) -> Arc<Self> {
        Arc::new(Self {
            root: root.dir().to_path_buf(),
            bounds,
            entries: Mutex::new(Entries::default()),
        })
    }

    #[must_use]
    pub fn usage(&self) -> CacheUsage {
        let e = self.lock();
        CacheUsage {
            resolutions: e.resolutions.len(),
            name_bytes: e
                .resolutions
                .keys()
                .map(|n| u64::try_from(n.len()).unwrap_or(u64::MAX))
                .sum(),
            contents: e.contents.len(),
            fnt_bytes: e.fnt_bytes,
            font_bytes: e.font_bytes,
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Entries> {
        self.entries.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn resolution(&self, name: &str) -> Option<Result<(PathBuf, u64), Failed>> {
        self.lock().resolutions.get(name).cloned()
    }

    fn record_resolution(&self, name: &str, r: Result<(PathBuf, u64), Failed>) {
        let mut e = self.lock();
        if name.len() > MAX_PATH_BYTES
            || e.resolutions.len() >= self.bounds.resolutions
            || e.resolutions.contains_key(name)
        {
            return;
        }
        e.resolutions.insert(name.to_owned(), r);
    }

    fn content(&self, key: &ContentKey) -> Option<Content> {
        self.lock().contents.get(key).cloned()
    }

    fn record(&self, key: ContentKey, content: Content) {
        let mut e = self.lock();
        if e.contents.len() >= self.bounds.contents || e.contents.contains_key(&key) {
            return;
        }
        match &content {
            Content::FntText(b) => {
                let n = u64::try_from(b.len()).unwrap_or(u64::MAX);
                if e.fnt_bytes.saturating_add(n) > self.bounds.fnt_bytes {
                    return;
                }
                e.fnt_bytes += n;
            }
            Content::FontBytes(b) => {
                let n = u64::try_from(b.len()).unwrap_or(u64::MAX);
                if e.font_bytes.saturating_add(n) > self.bounds.font_bytes {
                    return;
                }
                e.font_bytes += n;
            }
            _ => {}
        }
        e.contents.insert(key, content);
    }
}

#[cfg(any(test, feature = "dev-tools"))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SourceCounts {
    pub resolutions: u32,
    pub headers: u32,
    pub fnt_texts: u32,
    pub page_validations: u32,
    pub font_magics: u32,
    pub font_bytes: u32,
    pub encoded_reads: u32,
    pub decodes: u32,
}

#[cfg(any(test, feature = "dev-tools"))]
#[derive(Debug, Default)]
struct Counters(Mutex<SourceCounts>);

#[derive(Clone)]
pub struct FileSource {
    cache: Option<Arc<ResourceCache>>,
    #[cfg(any(test, feature = "dev-tools"))]
    counts: Arc<Counters>,
}

impl fmt::Debug for FileSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.cache {
            None => f.write_str("FileSource::Disk"),
            Some(c) => f.debug_tuple("FileSource::Cached").field(c).finish(),
        }
    }
}

impl Default for FileSource {
    fn default() -> Self {
        Self::disk()
    }
}

impl FileSource {
    #[must_use]
    pub fn disk() -> Self {
        Self {
            cache: None,
            #[cfg(any(test, feature = "dev-tools"))]
            counts: Arc::default(),
        }
    }

    #[must_use]
    pub fn cached(cache: Arc<ResourceCache>) -> Self {
        Self {
            cache: Some(cache),
            #[cfg(any(test, feature = "dev-tools"))]
            counts: Arc::default(),
        }
    }

    #[cfg(any(test, feature = "dev-tools"))]
    #[must_use]
    pub fn counts(&self) -> SourceCounts {
        *self.counts.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    #[cfg(any(test, feature = "dev-tools"))]
    fn count(&self, f: impl FnOnce(&mut SourceCounts)) {
        f(&mut self.counts.0.lock().unwrap_or_else(PoisonError::into_inner));
    }

    fn cache_for(&self, root: &Path) -> Option<&ResourceCache> {
        self.cache.as_deref().filter(|c| c.root == root)
    }

    fn cache_holding(&self, canonical: &Path) -> Option<&ResourceCache> {
        self.cache
            .as_deref()
            .filter(|c| canonical.starts_with(&c.root))
    }

    pub(crate) fn resolve(&self, root: &Path, name: &str) -> Result<(PathBuf, u64), PathError> {
        let cache = self.cache_for(root);
        if let Some(r) = cache.and_then(|c| c.resolution(name)) {
            return r.map_err(|f| f.path().unwrap_or(PathError::Missing));
        }
        #[cfg(any(test, feature = "dev-tools"))]
        self.count(|c| c.resolutions += 1);
        let r = path::resolve(root, name);
        if let Some(c) = cache {
            match &r {
                Ok(ok) => c.record_resolution(name, Ok(ok.clone())),
                Err(e) => {
                    if let Some(f) = Failed::of_path(e) {
                        c.record_resolution(name, Err(f));
                    }
                }
            }
        }
        r
    }

    pub(crate) fn header(&self, canonical: &Path) -> Result<Probe, HeaderFail> {
        let cache = self.cache_holding(canonical);
        let key = cache.map(|_| ContentKey::Header(canonical.to_path_buf()));
        if let Some(Content::Header(r)) = cache.zip(key.as_ref()).and_then(|(c, k)| c.content(k)) {
            return r.map_err(Failed::header);
        }
        #[cfg(any(test, feature = "dev-tools"))]
        self.count(|c| c.headers += 1);
        let r = path::open(canonical)
            .map_err(HeaderFail::Path)
            .and_then(|(mut file, len)| {
                if cim::names(canonical) {
                    cim::header(&mut file, len)
                } else {
                    decode::header(&mut file, len)
                }
                .map_err(HeaderFail::Decode)
            });
        if let (Some(c), Some(key)) = (cache, key) {
            let recorded = match &r {
                Ok(p) => Some(Ok(*p)),
                Err(e) => e.recorded().map(Err),
            };
            if let Some(v) = recorded {
                c.record(key, Content::Header(v));
            }
        }
        r
    }

    pub(crate) fn fnt_text<E>(
        &self,
        canonical: &Path,
        max: u64,
        check: impl FnOnce(u64) -> Result<(), E>,
        path_err: impl Fn(PathError) -> E,
    ) -> Result<Arc<[u8]>, E> {
        let cache = self.cache_holding(canonical);
        let key = cache.map(|_| ContentKey::FntText(canonical.to_path_buf()));
        if let Some(Content::FntText(b)) = cache.zip(key.as_ref()).and_then(|(c, k)| c.content(k)) {
            check(u64::try_from(b.len()).unwrap_or(u64::MAX))?;
            return Ok(b);
        }
        #[cfg(any(test, feature = "dev-tools"))]
        self.count(|c| c.fnt_texts += 1);
        let (handle, len) = path::open(canonical).map_err(&path_err)?;
        check(len)?;
        let mut bytes = Vec::with_capacity(usize::try_from(len).unwrap_or(0));
        handle
            .take(max.saturating_add(1))
            .read_to_end(&mut bytes)
            .map_err(|e| path_err(PathError::Io(e)))?;
        let bytes: Arc<[u8]> = bytes.into();
        if let (Some(c), Some(key)) = (cache, key) {
            c.record(key, Content::FntText(Arc::clone(&bytes)));
        }
        Ok(bytes)
    }

    pub(crate) fn validate_page(
        &self,
        canonical: &Path,
        at: FileAt,
        header: ([u32; 2], Mode),
        max: u64,
        cancel: &dyn Fn() -> bool,
    ) -> Result<(), Stop> {
        let cache = self.cache_holding(canonical);
        let key = cache.map(|_| ContentKey::Page(canonical.to_path_buf()));
        if let Some(Content::Page(dims, mode, r)) =
            cache.zip(key.as_ref()).and_then(|(c, k)| c.content(k))
            && (dims, mode) == header
        {
            if cancel() {
                return Err(Stop::Cancelled);
            }
            return r.map_err(|f| Stop::Image(f.image(at)));
        }
        #[cfg(any(test, feature = "dev-tools"))]
        self.count(|c| c.page_validations += 1);
        let r = self
            .encoded(canonical, at, max, cancel)
            .and_then(|bytes| self.decode(bytes, at, header, cancel, &mut Validate))
            .map(drop);
        if let (Some(c), Some(key)) = (cache, key) {
            let recorded = match &r {
                Ok(()) => Some(Ok(())),
                Err(Stop::Image(e)) => Failed::of_image(e).map(Err),
                Err(Stop::Cancelled) => None,
            };
            if let Some(v) = recorded {
                c.record(key, Content::Page(header.0, header.1, v));
            }
        }
        r
    }

    pub(crate) fn font_magic(
        &self,
        font: usize,
        canonical: &Path,
    ) -> Result<Option<[u8; 4]>, FontError> {
        let cache = self.cache_holding(canonical);
        if let Some(c) = cache {
            if let Some(Content::FontBytes(b)) =
                c.content(&ContentKey::FontBytes(canonical.to_path_buf()))
            {
                return Ok(b.first_chunk::<4>().copied());
            }
            if let Some(Content::FontMagic(r)) =
                c.content(&ContentKey::FontMagic(canonical.to_path_buf()))
            {
                return r
                    .map_err(|f| FontError::path(font, f.path().unwrap_or(PathError::Missing)));
            }
        }
        #[cfg(any(test, feature = "dev-tools"))]
        self.count(|c| c.font_magics += 1);
        let opened = path::open(canonical);
        let r = match opened {
            Err(e) => {
                if let (Some(c), Some(f)) = (cache, Failed::of_path(&e)) {
                    c.record(
                        ContentKey::FontMagic(canonical.to_path_buf()),
                        Content::FontMagic(Err(f)),
                    );
                }
                return Err(FontError::path(font, e));
            }
            Ok((mut file, _)) => {
                let mut magic = [0_u8; 4];
                match file.read_exact(&mut magic) {
                    Ok(()) => Some(magic),
                    Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => None,
                    Err(source) => return Err(FontError::Io { font, source }),
                }
            }
        };
        if let Some(c) = cache {
            c.record(
                ContentKey::FontMagic(canonical.to_path_buf()),
                Content::FontMagic(Ok(r)),
            );
        }
        Ok(r)
    }

    pub(crate) fn font_bytes(
        &self,
        font: usize,
        canonical: &Path,
        check: impl FnOnce(u64) -> Result<(), FontError>,
        read: impl FnOnce(std::fs::File, u64) -> (u64, Result<Vec<u8>, FontError>),
    ) -> (u64, Result<Vec<u8>, FontError>) {
        let cache = self.cache_holding(canonical);
        let key = cache.map(|_| ContentKey::FontBytes(canonical.to_path_buf()));
        if let Some(Content::FontBytes(b)) = cache.zip(key.as_ref()).and_then(|(c, k)| c.content(k))
        {
            let len = u64::try_from(b.len()).unwrap_or(u64::MAX);
            if let Err(e) = check(len) {
                return (0, Err(e));
            }
            return (len, Ok(b.to_vec()));
        }
        #[cfg(any(test, feature = "dev-tools"))]
        self.count(|c| c.font_bytes += 1);
        let (file, len) = match path::open(canonical) {
            Ok(opened) => opened,
            Err(e) => return (0, Err(FontError::path(font, e))),
        };
        if let Err(e) = check(len) {
            return (0, Err(e));
        }
        let (taken, r) = read(file, len);
        if let (Some(c), Some(key), Ok(b)) = (cache, key, &r) {
            c.record(key, Content::FontBytes(Arc::from(b.as_slice())));
        }
        (taken, r)
    }

    pub(crate) fn encoded(
        &self,
        canonical: &Path,
        at: FileAt,
        limit: u64,
        cancel: &dyn Fn() -> bool,
    ) -> Result<Vec<u8>, Stop> {
        #[cfg(any(test, feature = "dev-tools"))]
        self.count(|c| c.encoded_reads += 1);
        let (mut file, len) = path::open(canonical).map_err(|e| ImageError::path(at, e))?;
        let (bytes, more) =
            decode::read_capped(&mut file, len, limit, cancel).map_err(|source| {
                if decode::is_cancelled(&source) {
                    Stop::Cancelled
                } else {
                    Stop::Image(ImageError::Io { at, source })
                }
            })?;
        drop(file);
        if more {
            return Err(Stop::Image(if limit < MAX_FILE_BYTES {
                ImageError::TotalBytesTooLarge { at }
            } else {
                ImageError::FileTooLarge { at }
            }));
        }
        Ok(bytes)
    }

    pub(crate) fn decode(
        &self,
        bytes: Vec<u8>,
        at: FileAt,
        (dims, mode): ([u32; 2], Mode),
        cancel: &dyn Fn() -> bool,
        bands: &mut dyn Bands,
    ) -> Result<Option<::image::RgbaImage>, Stop> {
        #[cfg(any(test, feature = "dev-tools"))]
        self.count(|c| c.decodes += 1);
        match mode {
            Mode::Full(header) => decode::check_whole(&bytes, dims, header)
                .and_then(|()| {
                    #[cfg(any(test, feature = "dev-tools"))]
                    crate::dev::whole_decode();
                    decode::decode(bytes, dims)
                })
                .map(Some)
                .map_err(|e| Stop::Image(ImageError::decode(at, e))),
            Mode::Banded(header) => decode::banded(bytes, dims, header, cancel, bands)
                .map(|()| None)
                .map_err(|h| Stop::halt(at, h)),
            Mode::Cim(format) => cim::decode(bytes, CimHeader { dims, format }, cancel)
                .map(Some)
                .map_err(|h| Stop::halt(at, h)),
        }
    }
}

pub(crate) struct Validate;

impl Bands for Validate {
    fn wants(&mut self, _: u32, _: u32) -> bool {
        false
    }

    fn put(&mut self, _: u32, _: &::image::RgbaImage) {}
}
