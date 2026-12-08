#![deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]

#[cfg(test)]
mod band_tests;
pub(crate) mod builder;
pub(crate) mod cim;
pub(crate) mod decode;
pub(crate) mod fnt;
pub(crate) mod font;
pub(crate) mod path;
pub(crate) mod source;
#[cfg(test)]
mod union_tests;

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use bms_model::TimeUs;

use crate::atlas::Variant;
use crate::atlas::pack::{PackError, Work};
use crate::quad::Filter;
use crate::skin::TimerRef;
use crate::track::MAX_KEY_US;
pub use cim::CimError;
use decode::{DecodeError, Halt, Mode};
use path::PathError;
use source::{FileSource, HeaderFail};

pub const MAX_FILES: usize = 4_096;
pub const MAX_IMAGES: usize = 16_384;
pub const MAX_IMAGE_FRAMES: u32 = 1_024;
pub const MAX_SKIN_FRAMES: usize = 65_536;
pub const MAX_PATH_BYTES: usize = 1_024;
pub const MAX_FILE_BYTES: u64 = 64 << 20;
pub const HEADER_BYTES: u64 = 1 << 20;
pub const MAX_TOTAL_FILE_BYTES: u64 = 512 << 20;
pub const MAX_SIDE: u32 = 16_384;
pub const MAX_IMAGE_TEXELS: u64 = 12 << 20;
pub const MAX_STREAMED_TEXELS: u64 = 64 << 20;
pub const MAX_TOTAL_TEXELS: u64 = 216 << 20;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileDef {
    pub path: String,
    pub hi: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CycleDef {
    pub period: TimeUs,
    pub timer: TimerRef,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ImageDef {
    pub file: u32,
    pub rect: Option<[u32; 4]>,
    pub grid: [u16; 2],
    pub cycle: Option<CycleDef>,
    pub filter: Filter,
}

pub const GRID_CELL: u8 = 5;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SolidImageDef {
    pub size: [u32; 2],
    pub color: [u8; 4],
    pub filter: Filter,
    pub grid: Option<[u8; 2]>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FileAt {
    pub file: usize,
    pub hi: bool,
}

impl fmt::Display for FileAt {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.hi {
            write!(f, "file {}'s @2x version", self.file)
        } else {
            write!(f, "file {}", self.file)
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TexelCap {
    Banded,
    FullDecode(Unbanded),
}

impl TexelCap {
    #[must_use]
    pub fn texels(self) -> u64 {
        match self {
            Self::Banded => MAX_STREAMED_TEXELS,
            Self::FullDecode(_) => MAX_IMAGE_TEXELS,
        }
    }
}

impl fmt::Display for TexelCap {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Banded => write!(f, "{MAX_STREAMED_TEXELS} texels"),
            Self::FullDecode(why) => write!(f, "{MAX_IMAGE_TEXELS} texels {why}"),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unbanded {
    Interlaced,
    Animated,
    Format,
}

impl fmt::Display for Unbanded {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Interlaced => "as an interlaced PNG",
            Self::Animated => "as an animated PNG",
            Self::Format => "as a JPEG, BMP or CIM image",
        })
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ImageError {
    #[error("the skin names {n} files, more than {MAX_FILES}")]
    TooManyFiles { n: usize },
    #[error("the skin has {n} images, more than {MAX_IMAGES}")]
    TooManyImages { n: usize },
    #[error("image {image}'s file does not exist")]
    UnknownFile { image: usize },
    #[error("image {image} has no columns or no rows")]
    EmptyGrid { image: usize },
    #[error("image {image} has {n} frames, more than {MAX_IMAGE_FRAMES}")]
    TooManyImageFrames { image: usize, n: u32 },
    #[error("the skin's images have more than {MAX_SKIN_FRAMES} frames")]
    TooManySkinFrames,
    #[error("image {image}'s cycle period is outside 1 µs to {MAX_KEY_US} µs")]
    CycleOutOfRange { image: usize },
    #[error("the skin folder")]
    Root(#[source] io::Error),
    #[error("{at}'s name may leave the skin folder")]
    PathRejected { at: FileAt },
    #[error("{at} does not exist")]
    Missing { at: FileAt },
    #[error("{at} resolves outside the skin folder")]
    PathEscapes { at: FileAt },
    #[error("{at} is not a regular file")]
    NotAFile { at: FileAt },
    #[error("{at} is larger than {MAX_FILE_BYTES} bytes")]
    FileTooLarge { at: FileAt },
    #[error("the files up to {at} pass {MAX_TOTAL_FILE_BYTES} bytes")]
    TotalBytesTooLarge { at: FileAt },
    #[error("{at}'s header is not within its first bytes")]
    HeaderTooLarge { at: FileAt },
    #[error("{at} is not a PNG, JPEG or BMP image")]
    Unsupported { at: FileAt },
    #[error("{at} has no pixels")]
    EmptyFile { at: FileAt },
    #[error("{at} is {w}×{h}, wider or taller than {MAX_SIDE}")]
    TooWide { at: FileAt, w: u32, h: u32 },
    #[error("{at} has more than {cap}")]
    TooManyTexels { at: FileAt, cap: TexelCap },
    #[error("the files up to {at} pass {MAX_TOTAL_TEXELS} texels")]
    TotalTooLarge { at: FileAt },
    #[error("file {file}'s @2x version is not exactly twice its size")]
    HiSizeMismatch { file: usize },
    #[error(
        "generated image {image} is {w}×{h}: empty, wider or taller than {MAX_SIDE}, \
         or more than {MAX_IMAGE_TEXELS} texels"
    )]
    SolidSize { image: usize, w: u32, h: u32 },
    #[error(
        "generated image {image}'s grid paints no texel or more than {GRID_CELL} of a cell side"
    )]
    SolidGrid { image: usize },
    #[error("generated image {image} passes {MAX_TOTAL_TEXELS} texels in a variant")]
    SolidTotalTooLarge { image: usize },
    #[error("image {image}'s rectangle does not start inside its file")]
    RectOutside { image: usize },
    #[error("image {image}'s frames are empty")]
    EmptyCell { image: usize },
    #[error("{at}'s dimensions changed since the skin was loaded")]
    DimensionsChanged { at: FileAt },
    #[error("{at}'s header changed since the skin was loaded")]
    HeaderChanged { at: FileAt },
    #[error("{at} needs more than the PNG decoder's allocation limit")]
    DecoderLimit { at: FileAt },
    #[error("{at}")]
    Decode {
        at: FileAt,
        #[source]
        source: ::image::ImageError,
    },
    #[error("{at}")]
    Png {
        at: FileAt,
        #[source]
        source: ::png::DecodingError,
    },
    #[error("{at}: {why}")]
    Cim { at: FileAt, why: CimError },
    #[error("{at}")]
    Io {
        at: FileAt,
        #[source]
        source: io::Error,
    },
}

impl ImageError {
    pub(crate) fn path(at: FileAt, e: PathError) -> Self {
        match e {
            PathError::Rejected => Self::PathRejected { at },
            PathError::Missing => Self::Missing { at },
            PathError::Escapes => Self::PathEscapes { at },
            PathError::NotAFile => Self::NotAFile { at },
            PathError::TooLarge => Self::FileTooLarge { at },
            PathError::Io(source) => Self::Io { at, source },
        }
    }

    pub(crate) fn decode(at: FileAt, e: DecodeError) -> Self {
        match e {
            DecodeError::HeaderTooLarge => Self::HeaderTooLarge { at },
            DecodeError::Unsupported => Self::Unsupported { at },
            DecodeError::Changed => Self::DimensionsChanged { at },
            DecodeError::HeaderChanged => Self::HeaderChanged { at },
            DecodeError::DecoderLimit => Self::DecoderLimit { at },
            DecodeError::Image(source) => Self::Decode { at, source },
            DecodeError::Png(source) => Self::Png { at, source },
            DecodeError::Cim(why) => Self::Cim { at, why },
            DecodeError::Io(source) => Self::Io { at, source },
            DecodeError::Refused => Self::Io {
                at,
                source: io::ErrorKind::OutOfMemory.into(),
            },
        }
    }
}

#[derive(Debug)]
pub(crate) enum Stop {
    Cancelled,
    Image(ImageError),
}

impl From<ImageError> for Stop {
    fn from(e: ImageError) -> Self {
        Self::Image(e)
    }
}

impl Stop {
    pub(crate) fn halt(at: FileAt, h: Halt) -> Self {
        match h {
            Halt::Cancelled => Self::Cancelled,
            Halt::Failed(e) => Self::Image(ImageError::decode(at, e)),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Version {
    pub name: String,
    pub dims: [u32; 2],
    pub mode: Mode,
}

#[derive(Clone, Debug)]
pub(crate) struct File {
    pub lo: Version,
    pub hi: Option<Version>,
}

impl File {
    pub(crate) fn version(&self, variant: Variant) -> (&Version, bool) {
        match (variant, &self.hi) {
            (Variant::Hi, Some(hi)) => (hi, true),
            _ => (&self.lo, false),
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Image {
    pub first: u32,
    pub frames: u16,
    pub cycle: Option<CycleDef>,
    pub filter: Filter,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum CellSource {
    File(u32),
    Solid([u8; 4], Option<[u8; 2]>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Cell {
    pub source: CellSource,
    pub rect: [u32; 4],
}

static NEXT_SHEET: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Debug)]
pub struct Sheet {
    id: u64,
    root: PathBuf,
    source: FileSource,
    files: Box<[File]>,
    images: Box<[Image]>,
    frames: Box<[u32]>,
    cells: Box<[Cell]>,
    fonts: Box<[String]>,
    movies: Box<[String]>,
    fnts: Box<[fnt::Fnt]>,
    bitmap_fonts: Box<[Box<[u16]>]>,
    #[cfg(any(test, feature = "dev-tools"))]
    charged: Vec<builder::ByteCharge>,
}

#[cfg(feature = "dev-tools")]
impl Sheet {
    #[must_use]
    pub fn survey_cells(&self, v: crate::atlas::Variant) -> Vec<(String, [u32; 4])> {
        self.cells
            .iter()
            .filter_map(|c| match c.source {
                CellSource::File(f) => {
                    let (ver, hi) = self.files.get(usize::try_from(f).ok()?)?.version(v);
                    Some((
                        ver.name.clone(),
                        if hi { c.rect.map(|x| x * 2) } else { c.rect },
                    ))
                }
                CellSource::Solid(rgba, g) => Some((format!("#{rgba:?}{g:?}"), c.rect)),
            })
            .collect()
    }

    pub(crate) fn frame_source(&self, frame: u32) -> Option<crate::observation::Cell> {
        use crate::observation::Cell as Shown;
        let i = usize::try_from(frame).ok()?;
        let cell = usize::try_from(*self.frames.get(i)?).ok()?;
        let cell = self.cells.get(cell)?;
        match cell.source {
            CellSource::File(f) => Some(Shown::File {
                name: self.files.get(usize::try_from(f).ok()?)?.lo.name.clone(),
                rect: cell.rect,
            }),
            CellSource::Solid(color, _) => Some(Shown::Solid(color)),
        }
    }
}

fn image_frames(image: usize, def: &ImageDef) -> Result<u32, ImageError> {
    let [cols, rows] = def.grid;
    if cols == 0 || rows == 0 {
        return Err(ImageError::EmptyGrid { image });
    }
    let n = u32::from(cols) * u32::from(rows);
    if n > MAX_IMAGE_FRAMES {
        return Err(ImageError::TooManyImageFrames { image, n });
    }
    Ok(n)
}

fn add_frames(total: usize, n: u32) -> Result<usize, ImageError> {
    let total = total.saturating_add(usize::try_from(n).unwrap_or(usize::MAX));
    if total > MAX_SKIN_FRAMES {
        return Err(ImageError::TooManySkinFrames);
    }
    Ok(total)
}

fn frame_total(images: &[ImageDef]) -> Result<usize, ImageError> {
    let mut total = 0_usize;
    for (image, def) in images.iter().enumerate() {
        total = add_frames(total, image_frames(image, def)?)?;
    }
    Ok(total)
}

fn check_cycle(image: usize, def: &ImageDef) -> Result<(), ImageError> {
    if def
        .cycle
        .is_some_and(|c| c.period.0 < 1 || c.period.0 > MAX_KEY_US)
    {
        return Err(ImageError::CycleOutOfRange { image });
    }
    Ok(())
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Total {
    pub(crate) sum: u64,
    pub(crate) cap: u64,
}

impl Total {
    pub(crate) fn add(&mut self, n: u64) -> bool {
        self.sum = self.sum.saturating_add(n);
        self.sum <= self.cap
    }

    pub(crate) fn with(self, n: u64) -> Option<Self> {
        let mut next = self;
        next.add(n).then_some(next)
    }

    pub(crate) const BYTES: Self = Self {
        sum: 0,
        cap: MAX_TOTAL_FILE_BYTES,
    };

    pub(crate) const TEXELS: Self = Self {
        sum: 0,
        cap: MAX_TOTAL_TEXELS,
    };
}

fn meta(
    src: &FileSource,
    root: &Path,
    at: FileAt,
    name: &str,
) -> Result<(PathBuf, u64), ImageError> {
    src.resolve(root, name).map_err(|e| ImageError::path(at, e))
}

struct Resolved {
    lo: PathBuf,
    hi: Option<PathBuf>,
}

fn resolve_file(
    src: &FileSource,
    root: &Path,
    file: usize,
    def: &FileDef,
    lo_bytes: Total,
    hi_bytes: Total,
) -> Result<(Resolved, Total, Total), ImageError> {
    let lo_at = FileAt { file, hi: false };
    let (lo, lo_len) = meta(src, root, lo_at, &def.path)?;
    let hi = match &def.hi {
        Some(name) => Some(meta(src, root, FileAt { file, hi: true }, name)?),
        None => None,
    };
    let lo_bytes = lo_bytes
        .with(lo_len)
        .ok_or(ImageError::TotalBytesTooLarge { at: lo_at })?;
    let hi_len = hi.as_ref().map_or(lo_len, |&(_, len)| len);
    let hi_at = FileAt {
        file,
        hi: hi.is_some(),
    };
    let hi_bytes = hi_bytes
        .with(hi_len)
        .ok_or(ImageError::TotalBytesTooLarge { at: hi_at })?;
    let resolved = Resolved {
        lo,
        hi: hi.map(|(p, _)| p),
    };
    Ok((resolved, lo_bytes, hi_bytes))
}

fn read_file(
    src: &FileSource,
    file: usize,
    def: FileDef,
    paths: &Resolved,
    lo_texels: Total,
    hi_texels: Total,
) -> Result<(File, Total, Total), ImageError> {
    let lo_at = FileAt { file, hi: false };
    let (lo_dims, lo_mode) = checked_header(src, lo_at, &paths.lo)?;
    let lo_texels = lo_texels
        .with(texels(lo_dims))
        .ok_or(ImageError::TotalTooLarge { at: lo_at })?;
    let hi = match (def.hi, &paths.hi) {
        (Some(name), Some(hi_path)) => {
            let (dims, mode) = checked_header(src, FileAt { file, hi: true }, hi_path)?;
            let [w, h] = lo_dims;
            if dims != [w * 2, h * 2] {
                return Err(ImageError::HiSizeMismatch { file });
            }
            Some(Version { name, dims, mode })
        }
        _ => None,
    };
    let hi_dims = hi.as_ref().map_or(lo_dims, |v| v.dims);
    let hi_at = FileAt {
        file,
        hi: hi.is_some(),
    };
    let hi_texels = hi_texels
        .with(texels(hi_dims))
        .ok_or(ImageError::TotalTooLarge { at: hi_at })?;
    let loaded = File {
        lo: Version {
            name: def.path,
            dims: lo_dims,
            mode: lo_mode,
        },
        hi,
    };
    Ok((loaded, lo_texels, hi_texels))
}

fn cut(image: usize, def: &ImageDef, dims: [u32; 2]) -> Result<([u32; 4], [u32; 2]), ImageError> {
    let [fw, fh] = dims;
    let rect = def.rect.unwrap_or([0, 0, fw, fh]);
    let [x, y, w, h] = rect;
    let starts = |at: u32, len: u32, max: u32| {
        at < max && at.checked_add(len).and_then(|e| e.checked_mul(2)).is_some()
    };
    if !starts(x, w, fw) || !starts(y, h, fh) {
        return Err(ImageError::RectOutside { image });
    }
    let [cols, rows] = def.grid;
    let (cw, ch) = (w / u32::from(cols), h / u32::from(rows));
    if cw == 0 || ch == 0 {
        return Err(ImageError::EmptyCell { image });
    }
    Ok((rect, [cw, ch]))
}

fn push_frames(
    def: &ImageDef,
    [x, y, ..]: [u32; 4],
    [cw, ch]: [u32; 2],
    cell_ids: &mut BTreeMap<Cell, u32>,
    frames: &mut Vec<u32>,
) -> Image {
    let first = u32::try_from(frames.len()).unwrap_or(u32::MAX);
    let [cols, rows] = def.grid;
    for r in 0..u32::from(rows) {
        for c in 0..u32::from(cols) {
            let cell = Cell {
                source: CellSource::File(def.file),
                rect: [x + c * cw, y + r * ch, cw, ch],
            };
            let next = u32::try_from(cell_ids.len()).unwrap_or(u32::MAX);
            frames.push(*cell_ids.entry(cell).or_insert(next));
        }
    }
    Image {
        first,
        frames: u16::try_from(u32::from(cols) * u32::from(rows)).unwrap_or(u16::MAX),
        cycle: def.cycle,
        filter: def.filter,
    }
}

fn push_solid(
    def: &SolidImageDef,
    cell_ids: &mut BTreeMap<Cell, u32>,
    frames: &mut Vec<u32>,
) -> Image {
    let first = u32::try_from(frames.len()).unwrap_or(u32::MAX);
    let [w, h] = def.size;
    let cell = Cell {
        source: CellSource::Solid(def.color, def.grid),
        rect: [0, 0, w, h],
    };
    let next = u32::try_from(cell_ids.len()).unwrap_or(u32::MAX);
    frames.push(*cell_ids.entry(cell).or_insert(next));
    Image {
        first,
        frames: 1,
        cycle: None,
        filter: def.filter,
    }
}

fn renumber(cell_ids: BTreeMap<Cell, u32>, frames: &mut [u32]) -> Vec<Cell> {
    let mut cells = Vec::with_capacity(cell_ids.len());
    let mut renumber = vec![0_u32; cell_ids.len()];
    for (sorted, (cell, id)) in (0_u32..).zip(cell_ids) {
        if let Some(slot) = usize::try_from(id).ok().and_then(|i| renumber.get_mut(i)) {
            *slot = sorted;
        }
        cells.push(cell);
    }
    for f in frames {
        if let Some(&n) = usize::try_from(*f).ok().and_then(|i| renumber.get(i)) {
            *f = n;
        }
    }
    cells
}

#[cfg(test)]
thread_local! {
    pub(crate) static HEADER_READS: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

pub(crate) fn checked_header(
    src: &FileSource,
    at: FileAt,
    path: &Path,
) -> Result<([u32; 2], Mode), ImageError> {
    #[cfg(test)]
    HEADER_READS.with(|n| n.set(n.get() + 1));
    let probe = src.header(path).map_err(|e| match e {
        HeaderFail::Path(e) => ImageError::path(at, e),
        HeaderFail::Decode(e) => ImageError::decode(at, e),
    })?;
    let [w, h] = probe.dims;
    if w == 0 || h == 0 {
        return Err(ImageError::EmptyFile { at });
    }
    if w > MAX_SIDE || h > MAX_SIDE {
        return Err(ImageError::TooWide { at, w, h });
    }
    if u64::from(w) * u64::from(h) > MAX_STREAMED_TEXELS {
        return Err(ImageError::TooManyTexels {
            at,
            cap: TexelCap::Banded,
        });
    }
    let mode = probe.mode.map_err(|why| ImageError::TooManyTexels {
        at,
        cap: TexelCap::FullDecode(why),
    })?;
    Ok((probe.dims, mode))
}

fn texels([w, h]: [u32; 2]) -> u64 {
    u64::from(w) * u64::from(h)
}

impl Sheet {
    #[must_use]
    pub fn empty() -> Self {
        Self {
            id: NEXT_SHEET.fetch_add(1, Ordering::Relaxed),
            root: PathBuf::new(),
            source: FileSource::disk(),
            files: Box::new([]),
            images: Box::new([]),
            frames: Box::new([]),
            cells: Box::new([]),
            fonts: Box::new([]),
            movies: Box::new([]),
            fnts: Box::new([]),
            bitmap_fonts: Box::new([]),
            #[cfg(any(test, feature = "dev-tools"))]
            charged: Vec::new(),
        }
    }

    #[must_use]
    pub fn movies(&self) -> &[String] {
        &self.movies
    }

    pub fn new(
        root: &Path,
        files: Vec<FileDef>,
        images: Vec<ImageDef>,
    ) -> Result<Self, ImageError> {
        if files.len() > MAX_FILES {
            return Err(ImageError::TooManyFiles { n: files.len() });
        }
        if images.len() > MAX_IMAGES {
            return Err(ImageError::TooManyImages { n: images.len() });
        }
        if let Some(image) = images
            .iter()
            .position(|d| usize::try_from(d.file).map_or(true, |f| f >= files.len()))
        {
            return Err(ImageError::UnknownFile { image });
        }
        let frame_count = frame_total(&images)?;
        for (image, def) in images.iter().enumerate() {
            check_cycle(image, def)?;
        }
        let root = root.canonicalize().map_err(ImageError::Root)?;
        let src = FileSource::disk();

        let mut paths = Vec::with_capacity(files.len());
        let (mut lo_bytes, mut hi_bytes) = (Total::BYTES, Total::BYTES);
        for (file, def) in files.iter().enumerate() {
            let (resolved, lo, hi) = resolve_file(&src, &root, file, def, lo_bytes, hi_bytes)?;
            (lo_bytes, hi_bytes) = (lo, hi);
            paths.push(resolved);
        }

        let (mut lo_texels, mut hi_texels) = (Total::TEXELS, Total::TEXELS);
        let mut loaded = Vec::with_capacity(files.len());
        for (file, (def, resolved)) in files.into_iter().zip(paths).enumerate() {
            let (f, lo, hi) = read_file(&src, file, def, &resolved, lo_texels, hi_texels)?;
            (lo_texels, hi_texels) = (lo, hi);
            loaded.push(f);
        }

        let mut cell_ids = BTreeMap::new();
        let mut frames = Vec::with_capacity(frame_count);
        let mut drawn = Vec::with_capacity(images.len());
        for (image, def) in images.iter().enumerate() {
            let Some(file) = usize::try_from(def.file).ok().and_then(|f| loaded.get(f)) else {
                return Err(ImageError::UnknownFile { image });
            };
            let (rect, cell) = cut(image, def, file.lo.dims)?;
            drawn.push(push_frames(def, rect, cell, &mut cell_ids, &mut frames));
        }
        let cells = renumber(cell_ids, &mut frames);
        Ok(Self {
            id: NEXT_SHEET.fetch_add(1, Ordering::Relaxed),
            root,
            source: src,
            files: loaded.into_boxed_slice(),
            images: drawn.into_boxed_slice(),
            frames: frames.into_boxed_slice(),
            cells: cells.into_boxed_slice(),
            fonts: Box::new([]),
            movies: Box::new([]),
            fnts: Box::new([]),
            bitmap_fonts: Box::new([]),
            #[cfg(any(test, feature = "dev-tools"))]
            charged: Vec::new(),
        })
    }

    #[must_use]
    pub fn union(&self, other: &Sheet) -> Option<Sheet> {
        self.union_with(other, &mut Work::never()).ok().flatten()
    }

    pub fn union_checked(
        &self,
        other: &Sheet,
        cancel: &dyn Fn() -> bool,
    ) -> Result<Option<Sheet>, crate::AtlasError> {
        self.union_with(other, &mut Work::new(cancel))
            .map_err(|_| crate::AtlasError::Cancelled)
    }

    fn union_with(&self, other: &Sheet, work: &mut Work<'_>) -> Result<Option<Sheet>, PackError> {
        if self.root != other.root {
            return Ok(None);
        }
        let same = |a: &File, b: &File| a.lo == b.lo && a.hi == b.hi;
        let mut files: Vec<File> = self.files.to_vec();
        let mut cell_ids = BTreeSet::new();
        for c in self.cells.iter() {
            cell_ids.insert(*c);
            Self::union_unit(work)?;
        }
        for c in other.cells.iter() {
            let source = match c.source {
                CellSource::File(f) => {
                    let Some(file) = usize::try_from(f).ok().and_then(|f| other.files.get(f))
                    else {
                        return Ok(None);
                    };
                    let mut found = None;
                    for (i, g) in files.iter().enumerate() {
                        Self::union_unit(work)?;
                        if same(g, file) {
                            found = Some(i);
                            break;
                        }
                    }
                    let i = found.unwrap_or_else(|| {
                        files.push(file.clone());
                        files.len() - 1
                    });
                    let Ok(i) = u32::try_from(i) else {
                        return Ok(None);
                    };
                    CellSource::File(i)
                }
                s @ CellSource::Solid(..) => s,
            };
            cell_ids.insert(Cell {
                source,
                rect: c.rect,
            });
            Self::union_unit(work)?;
        }
        let cells: Vec<Cell> = cell_ids.into_iter().collect();
        let frames: Vec<u32> = (0_u32..).take(cells.len()).collect();
        Ok(Some(Self {
            id: NEXT_SHEET.fetch_add(1, Ordering::Relaxed),
            root: self.root.clone(),
            source: self.source.clone(),
            files: files.into_boxed_slice(),
            images: Box::new([]),
            frames: frames.into_boxed_slice(),
            cells: cells.into_boxed_slice(),
            fonts: Box::new([]),
            movies: Box::new([]),
            fnts: Box::new([]),
            bitmap_fonts: Box::new([]),
            #[cfg(any(test, feature = "dev-tools"))]
            charged: Vec::new(),
        }))
    }

    fn union_unit(work: &mut Work<'_>) -> Result<(), PackError> {
        #[cfg(test)]
        crate::atlas::pack::bump(&crate::atlas::pack::UNION_UNITS);
        work.unit(decode::Site::UnionWork)
    }

    #[must_use]
    pub fn frame_count(&self) -> usize {
        self.frames.len()
    }

    #[must_use]
    pub fn image_count(&self) -> usize {
        self.images.len()
    }

    #[must_use]
    pub fn id(&self) -> u64 {
        self.id
    }

    pub(crate) fn root(&self) -> &Path {
        &self.root
    }

    #[must_use]
    pub fn with_movies(mut self, movies: impl IntoIterator<Item = String>) -> Self {
        self.movies = movies.into_iter().take(crate::movie::MAX_MOVIES).collect();
        self
    }

    pub fn open_movie(
        &self,
        slot: usize,
    ) -> Result<(std::fs::File, std::path::PathBuf), crate::RootError> {
        let name = self.movies.get(slot).ok_or(crate::RootError::Missing)?;
        let (file, id) = crate::Root::new(&self.root)?.open(name)?;
        Ok((file, id.canonical().to_path_buf()))
    }

    pub(crate) fn source(&self) -> &FileSource {
        &self.source
    }

    #[cfg(any(test, feature = "dev-tools"))]
    #[must_use]
    pub fn charged_bytes(&self) -> &[builder::ByteCharge] {
        &self.charged
    }

    pub(crate) fn files(&self) -> &[File] {
        &self.files
    }

    pub(crate) fn images(&self) -> &[Image] {
        &self.images
    }

    pub(crate) fn frames(&self) -> &[u32] {
        &self.frames
    }

    pub(crate) fn cells(&self) -> &[Cell] {
        &self.cells
    }

    #[must_use]
    pub fn bitmap_font_count(&self) -> usize {
        self.bitmap_fonts.len()
    }

    pub(crate) fn fnts(&self) -> &[fnt::Fnt] {
        &self.fnts
    }

    pub(crate) fn bitmap_fonts(&self) -> &[Box<[u16]>] {
        &self.bitmap_fonts
    }
}
