#![deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]

use std::fs::{File, Metadata};
use std::io::{self, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use image::RgbaImage;

use crate::atlas::uv::FrameUv;
use crate::atlas::{ALIGN, GUTTER, MAX_PAGE_SIDE, MIP_LEVELS, downsample_rgba, premultiply};
use crate::canvas::f32_of;
use crate::image::decode::{self, DecodeError, Mode, Site};
use crate::image::path::{self, PathError};
use crate::image::{MAX_FILE_BYTES, MAX_IMAGE_TEXELS, MAX_PATH_BYTES, MAX_SIDE};
use crate::place::Native;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChartDir {
    dir: PathBuf,
}

impl ChartDir {
    pub fn new(dir: &Path) -> io::Result<Self> {
        Ok(Self {
            dir: dir.canonicalize()?,
        })
    }

    #[must_use]
    pub fn path(&self) -> &Path {
        &self.dir
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct FileIdentity(pub u128);

pub type Identity<'a> = &'a dyn Fn(&File) -> Option<FileIdentity>;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileKey {
    pub len: u64,
    pub modified: Option<SystemTime>,
    pub identity: Option<FileIdentity>,
}

impl FileKey {
    fn of(meta: &Metadata, file: &File, identity: Identity<'_>) -> Self {
        Self {
            len: meta.len(),
            modified: meta.modified().ok(),
            identity: identity(file),
        }
    }

    #[must_use]
    pub fn same_as(&self, other: &Self) -> bool {
        self.len == other.len
            && self.modified == other.modified
            && self.identity.is_some()
            && self.identity == other.identity
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum Unresolved {
    #[error("the name is longer than {MAX_PATH_BYTES} bytes")]
    Overlong,
    #[error("the name is not a relative path inside the chart folder")]
    Rejected,
    #[error("the name resolves outside the chart folder")]
    Escapes,
    #[error("no such file")]
    Missing,
    #[error("not a regular file")]
    NotAFile,
    #[error("the file is larger than {MAX_FILE_BYTES} bytes")]
    TooLarge,
    #[error("the video is larger than {} bytes", crate::bga::MAX_VIDEO_FILE_BYTES)]
    VideoTooLarge,
    #[error("the file cannot be read: {0}")]
    Io(io::ErrorKind),
}

impl From<PathError> for Unresolved {
    fn from(e: PathError) -> Self {
        match e {
            PathError::Rejected => Self::Rejected,
            PathError::Missing => Self::Missing,
            PathError::Escapes => Self::Escapes,
            PathError::NotAFile => Self::NotAFile,
            PathError::TooLarge => Self::TooLarge,
            PathError::Io(e) => Self::Io(e.kind()),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Binding {
    NoHeader,
    Unresolved {
        name: String,
        why: Unresolved,
    },
    Resolved {
        name: String,
        path: PathBuf,
        key: FileKey,
    },
}

impl Binding {
    #[must_use]
    pub fn same_as(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::NoHeader, Self::NoHeader) => true,
            (Self::Unresolved { name: a, why: x }, Self::Unresolved { name: b, why: y }) => {
                a == b && x == y
            }
            (
                Self::Resolved {
                    name: a,
                    path: p,
                    key: k,
                },
                Self::Resolved {
                    name: b,
                    path: q,
                    key: l,
                },
            ) => a == b && p == q && k.same_as(l),
            _ => false,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cap {
    Side,
    Texels,
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum Absent {
    #[error("no header names an image")]
    NoHeader,
    #[error(transparent)]
    Unresolved(Unresolved),
    #[error("the image exceeds the {0:?} cap")]
    OverCap(Cap),
    #[error("the image is not a PNG, JPEG or BMP")]
    Format,
    #[error("the image cannot be decoded")]
    Decode,
    #[error("the file changed while it was read")]
    Changed,
    #[error("the read was cancelled")]
    Cancelled,
    #[error("the image's memory was refused")]
    Refused,
    #[error("the image's worker failed")]
    Failed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Slot {
    size: [u32; 2],
}

impl Slot {
    #[must_use]
    pub fn new(size: [u32; 2]) -> Option<Self> {
        size.iter()
            .all(|&s| s % ALIGN == 0 && (2 * GUTTER + ALIGN..=MAX_PAGE_SIDE).contains(&s))
            .then_some(Self { size })
    }

    #[must_use]
    pub fn size(self) -> [u32; 2] {
        self.size
    }

    #[must_use]
    pub fn max_content(self) -> [u32; 2] {
        self.size.map(|s| s - 2 * GUTTER)
    }

    #[must_use]
    pub fn cell(reach: [u32; 2], cap: Self) -> Self {
        let side = |r: u32, c: u32| {
            r.checked_next_multiple_of(ALIGN)
                .and_then(|r| r.checked_add(2 * GUTTER))
                .and_then(|r| r.checked_next_multiple_of(CELL_ALIGN))
                .map_or(c, |r| r.min(c))
        };
        let [rw, rh] = reach;
        let [cw, ch] = cap.size;
        Self::new([side(rw, cw), side(rh, ch)]).unwrap_or(cap)
    }

    #[must_use]
    pub fn holds(self, fitted: &Fitted) -> bool {
        let [pw, ph] = fitted.padded;
        let [sw, sh] = self.size;
        pw <= sw && ph <= sh
    }

    #[must_use]
    pub fn derives_as(self, fitted: &Fitted) -> bool {
        self.holds(fitted)
            && fitted.levels.len() == MIP_LEVELS
            && fitted_size(fitted.native, self.max_content()) == fitted.content
    }
}

pub const CELL_ALIGN: u32 = 64;

pub const POOL_LAYER: u16 = 1 << 15;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ChartCells {
    pub stage: Option<Slot>,
    pub banner: Option<Slot>,
    pub stage_fills: bool,
    pub banner_fills: bool,
}

impl ChartCells {
    pub const NONE: Self = Self {
        stage: None,
        banner: None,
        stage_fills: false,
        banner_fills: false,
    };

    #[must_use]
    pub fn of(self, which: ChartImage) -> Option<(Slot, bool)> {
        match which {
            ChartImage::Stage => self.stage.map(|c| (c, self.stage_fills)),
            ChartImage::Banner => self.banner.map(|c| (c, self.banner_fills)),
            ChartImage::Back => None,
        }
    }

    pub(crate) fn holding(self, which: ChartImage, cell: Slot, fills: bool) -> Self {
        let grown = |kept: Option<Slot>| {
            Some(kept.map_or(cell, |k| {
                let [kw, kh] = k.size;
                let [cw, ch] = cell.size;
                Slot::new([kw.max(cw), kh.max(ch)]).unwrap_or(cell)
            }))
        };
        match which {
            ChartImage::Stage => Self {
                stage: grown(self.stage),
                stage_fills: self.stage_fills || fills,
                ..self
            },
            ChartImage::Banner => Self {
                banner: grown(self.banner),
                banner_fills: self.banner_fills || fills,
                ..self
            },
            ChartImage::Back => self,
        }
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct Fitted {
    native: [u32; 2],
    content: [u32; 2],
    padded: [u32; 2],
    levels: Box<[Box<[u8]>]>,
}

impl std::fmt::Debug for Fitted {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Fitted")
            .field("native", &self.native)
            .field("content", &self.content)
            .field("padded", &self.padded)
            .finish_non_exhaustive()
    }
}

impl Fitted {
    #[must_use]
    pub fn native(&self) -> [u32; 2] {
        self.native
    }

    #[must_use]
    pub fn content(&self) -> [u32; 2] {
        self.content
    }

    #[must_use]
    pub fn padded(&self) -> [u32; 2] {
        self.padded
    }

    #[must_use]
    pub fn level_size(&self, k: usize) -> Option<[u32; 2]> {
        (k < MIP_LEVELS).then(|| self.padded.map(|s| s >> k))
    }

    #[must_use]
    pub fn levels(&self) -> &[Box<[u8]>] {
        &self.levels
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Read {
    pub binding: Binding,
    pub image: Result<Fitted, Absent>,
}

#[must_use]
pub fn resolve(dir: &ChartDir, label: &str, fallbacks: &[&str], identity: Identity<'_>) -> Binding {
    let name = label.trim();
    if name.is_empty() {
        return Binding::NoHeader;
    }
    if name.len() > MAX_PATH_BYTES {
        return Binding::Unresolved {
            name: String::new(),
            why: Unresolved::Overlong,
        };
    }
    let unresolved = |why| Binding::Unresolved {
        name: name.to_owned(),
        why,
    };
    let slashed = name.replace('\\', "/");
    let candidates = std::iter::once(name.to_owned()).chain(fallbacks.iter().filter_map(|ext| {
        let alt = Path::new(&slashed).with_extension(ext).to_str()?.to_owned();
        (alt != slashed).then_some(alt)
    }));
    for candidate in candidates {
        let canonical = match path::resolve(&dir.dir, &candidate) {
            Ok((canonical, _)) => canonical,
            Err(PathError::Missing) => continue,
            Err(e) => return unresolved(e.into()),
        };
        return match observe(&canonical, identity) {
            Ok((_, key)) => Binding::Resolved {
                name: name.to_owned(),
                path: canonical,
                key,
            },
            Err(e) => unresolved(e.into()),
        };
    }
    unresolved(Unresolved::Missing)
}

pub(crate) fn observe(
    canonical: &Path,
    identity: Identity<'_>,
) -> Result<(File, FileKey), PathError> {
    observe_within(canonical, identity, crate::image::MAX_FILE_BYTES)
}

pub(crate) fn observe_within(
    canonical: &Path,
    identity: Identity<'_>,
    cap: u64,
) -> Result<(File, FileKey), PathError> {
    let (file, _) = path::open_within(canonical, cap)?;
    let meta = file.metadata().map_err(PathError::Io)?;
    let key = FileKey::of(&meta, &file, identity);
    Ok((file, key))
}

pub(crate) enum Stop {
    Absent(Absent),
    Changed,
}

impl From<Absent> for Stop {
    fn from(a: Absent) -> Self {
        Self::Absent(a)
    }
}

#[must_use]
pub fn read(
    dir: &ChartDir,
    label: &str,
    fallbacks: &[&str],
    slot: Slot,
    cancel: &dyn Fn() -> bool,
    identity: Identity<'_>,
) -> Read {
    read_levels(dir, label, fallbacks, slot, MIP_LEVELS, cancel, identity)
}

pub const SOURCE_SIDE: u32 = MAX_PAGE_SIDE / 2;

pub const DECODE_LIMIT: u64 = 161 << 20;

#[must_use]
pub fn source_slot() -> Option<Slot> {
    Slot::new([SOURCE_SIDE, SOURCE_SIDE])
}

#[must_use]
pub fn read_source(
    dir: &ChartDir,
    label: &str,
    fallbacks: &[&str],
    cancel: &dyn Fn() -> bool,
    identity: Identity<'_>,
) -> Read {
    let Some(slot) = source_slot() else {
        return Read {
            binding: resolve(dir, label, fallbacks, identity),
            image: Err(Absent::Failed),
        };
    };
    read_levels(dir, label, fallbacks, slot, 1, cancel, identity)
}

pub fn derive(source: &Fitted, slot: Slot, cancel: &dyn Fn() -> bool) -> Result<Fitted, Absent> {
    derive_to(
        source,
        fitted_size(source.native, slot.max_content()),
        cancel,
    )
}

pub fn derive_filling(
    source: &Fitted,
    slot: Slot,
    cancel: &dyn Fn() -> bool,
) -> Result<Fitted, Absent> {
    derive_to(source, slot.max_content(), cancel)
}

fn derive_to(source: &Fitted, want: [u32; 2], cancel: &dyn Fn() -> bool) -> Result<Fitted, Absent> {
    checkpoint(cancel, Site::Fitted)?;
    let [cw, ch] = want;
    let [mw, mh] = source.content;
    let content = [cw.min(mw), ch.min(mh)];
    let [sw, sh] = source.content;
    let pw = to_usize(source.padded[0]);
    let level0 = source.levels.first().ok_or(Absent::Decode)?;
    let mut texels = zeroed(u64::from(sw) * u64::from(sh) * 4)?;
    let row = to_usize(sw) * 4;
    for (y, out) in (0..to_usize(sh)).zip(texels.chunks_exact_mut(row)) {
        let at = ((y + to_usize(GUTTER)) * pw + to_usize(GUTTER)) * 4;
        let src = level0.get(at..at + row).ok_or(Absent::Decode)?;
        out.copy_from_slice(src);
    }
    let texels = downscaled(texels, source.content, content)?;
    finish(source.native, content, texels, MIP_LEVELS, cancel)
}

fn read_levels(
    dir: &ChartDir,
    label: &str,
    fallbacks: &[&str],
    slot: Slot,
    levels: usize,
    cancel: &dyn Fn() -> bool,
    identity: Identity<'_>,
) -> Read {
    let mut retried = false;
    loop {
        let binding = resolve(dir, label, fallbacks, identity);
        let (canonical, key) = match &binding {
            Binding::NoHeader => {
                return Read {
                    binding,
                    image: Err(Absent::NoHeader),
                };
            }
            Binding::Unresolved { why, .. } => {
                let why = *why;
                return Read {
                    binding,
                    image: Err(Absent::Unresolved(why)),
                };
            }
            Binding::Resolved { path, key, .. } => (path.clone(), key.clone()),
        };
        match read_resolved(&canonical, &key, slot, levels, cancel, identity) {
            Ok(fitted) => {
                return Read {
                    binding,
                    image: Ok(fitted),
                };
            }
            Err(Stop::Absent(a)) => {
                return Read {
                    binding,
                    image: Err(a),
                };
            }
            Err(Stop::Changed) if !retried => retried = true,
            Err(Stop::Changed) => {
                return Read {
                    binding,
                    image: Err(Absent::Changed),
                };
            }
        }
    }
}

pub(crate) fn checkpoint(cancel: &dyn Fn() -> bool, site: Site) -> Result<(), Absent> {
    decode::checkpoint(cancel, site).map_err(|_| Absent::Cancelled)
}

pub(crate) fn absent_of(e: DecodeError) -> Stop {
    match e {
        DecodeError::Unsupported => Stop::Absent(Absent::Format),
        DecodeError::Changed | DecodeError::HeaderChanged => Stop::Changed,
        DecodeError::Refused => Stop::Absent(Absent::Refused),
        _ => Stop::Absent(Absent::Decode),
    }
}

fn read_resolved(
    canonical: &Path,
    key: &FileKey,
    slot: Slot,
    levels: usize,
    cancel: &dyn Fn() -> bool,
    identity: Identity<'_>,
) -> Result<Fitted, Stop> {
    checkpoint(cancel, Site::Read)?;
    let unchanged = |file: &File| -> Result<(), Stop> {
        let meta = file.metadata().map_err(|_| Stop::Changed)?;
        let now = FileKey::of(&meta, file, identity);
        if now.len == key.len && now.modified == key.modified && now.identity == key.identity {
            Ok(())
        } else {
            Err(Stop::Changed)
        }
    };
    let Ok((mut file, len)) = path::open(canonical) else {
        return Err(Stop::Changed);
    };
    unchanged(&file)?;
    let snapshot = take(&mut file, len, cancel);
    if !matches!(snapshot, Err(Stop::Absent(Absent::Cancelled))) {
        unchanged(&file)?;
    }
    drop(file);
    let (bytes, dims, header) = snapshot?;
    decode::check_whole(&bytes, dims, header).map_err(absent_of)?;
    let (image, _) = decode::decode_alpha(bytes, dims, Some(DECODE_LIMIT)).map_err(absent_of)?;
    checkpoint(cancel, Site::Decoded)?;
    Ok(fit(image, slot, levels, cancel)?)
}

pub(crate) type Snapshot = (Vec<u8>, [u32; 2], Option<decode::PngHeader>);

pub(crate) fn take(file: &mut File, len: u64, cancel: &dyn Fn() -> bool) -> Result<Snapshot, Stop> {
    let probe = decode::header(file, len).map_err(absent_of)?;
    let [w, h] = probe.dims;
    if w > MAX_SIDE || h > MAX_SIDE {
        return Err(Absent::OverCap(Cap::Side).into());
    }
    if u64::from(w) * u64::from(h) > MAX_IMAGE_TEXELS {
        return Err(Absent::OverCap(Cap::Texels).into());
    }
    let Ok(Mode::Full(header)) = probe.mode else {
        return Err(Absent::OverCap(Cap::Texels).into());
    };
    file.seek(SeekFrom::Start(0)).map_err(|_| Absent::Decode)?;
    let (bytes, more) = match decode::read_capped(file, len, MAX_FILE_BYTES, cancel) {
        Ok(read) => read,
        Err(e) if decode::is_cancelled(&e) => return Err(Absent::Cancelled.into()),
        Err(e) if e.kind() == io::ErrorKind::OutOfMemory => return Err(Absent::Refused.into()),
        Err(_) => return Err(Absent::Decode.into()),
    };
    if more || u64::try_from(bytes.len()).ok() != Some(len) {
        return Err(Stop::Changed);
    }
    Ok((bytes, probe.dims, header))
}

pub(crate) fn fitted_size(native: [u32; 2], max: [u32; 2]) -> [u32; 2] {
    let [w, h] = native;
    let [mw, mh] = max;
    if w <= mw && h <= mh {
        return native;
    }
    let (w, h, mw64, mh64) = (u64::from(w), u64::from(h), u64::from(mw), u64::from(mh));
    let down = |n: u64, d: u64, m: u32| u32::try_from(n / d).unwrap_or(m).clamp(1, m);
    if w * mh64 >= h * mw64 {
        [mw, down(h * mw64, w, mh)]
    } else {
        [down(w * mh64, h, mw), mh]
    }
}

pub(crate) fn zeroed(len: u64) -> Result<Vec<u8>, Absent> {
    let n = usize::try_from(len).map_err(|_| Absent::Decode)?;
    let mut v = Vec::new();
    v.try_reserve_exact(n).map_err(|_| Absent::Decode)?;
    v.resize(n, 0);
    Ok(v)
}

fn to_usize(n: u32) -> usize {
    usize::try_from(n).unwrap_or(usize::MAX)
}

fn fit(
    image: RgbaImage,
    slot: Slot,
    levels: usize,
    cancel: &dyn Fn() -> bool,
) -> Result<Fitted, Absent> {
    let native = [image.width(), image.height()];
    let content = fitted_size(native, slot.max_content());
    let mut texels = image.into_raw();
    for t in texels.as_chunks_mut::<4>().0 {
        let [r, g, b, a] = *t;
        *t = [premultiply(r, a), premultiply(g, a), premultiply(b, a), a];
    }
    let texels = downscaled(texels, native, content)?;
    checkpoint(cancel, Site::Fitted)?;
    finish(native, content, texels, levels, cancel)
}

fn finish(
    native: [u32; 2],
    content: [u32; 2],
    texels: Vec<u8>,
    count: usize,
    cancel: &dyn Fn() -> bool,
) -> Result<Fitted, Absent> {
    let padded = content.map(|c| c.next_multiple_of(ALIGN) + 2 * GUTTER);
    let mut levels = Vec::with_capacity(count);
    levels.push(extrude(&texels, content, padded, GUTTER)?.into_boxed_slice());
    drop(texels);
    for k in 1..count.min(MIP_LEVELS) {
        checkpoint(cancel, Site::Mip)?;
        let [pw, ph] = padded.map(|s| s >> (k - 1));
        let mut dst = zeroed(u64::from(pw / 2) * u64::from(ph / 2) * 4)?;
        if let Some(src) = levels.last() {
            downsample_rgba(src, pw, &mut dst);
        }
        levels.push(dst.into_boxed_slice());
    }
    Ok(Fitted {
        native,
        content,
        padded,
        levels: levels.into_boxed_slice(),
    })
}

fn downscaled(texels: Vec<u8>, from: [u32; 2], to: [u32; 2]) -> Result<Vec<u8>, Absent> {
    if to == from {
        return Ok(texels);
    }
    let out = area(&texels, from, to)?;
    drop(texels);
    Ok(out)
}

pub(crate) fn area(src: &[u8], from: [u32; 2], to: [u32; 2]) -> Result<Vec<u8>, Absent> {
    let [w, h] = from.map(u64::from);
    let [cw, ch] = to.map(u64::from);
    let mut out = zeroed(cw * ch * 4)?;
    let row_bytes = to_usize(from[0]) * 4;
    let mut acc = Vec::new();
    acc.try_reserve_exact(row_bytes)
        .map_err(|_| Absent::Decode)?;
    acc.resize(row_bytes, 0_u64);
    let total = w * h;
    for (oy, out_row) in (0..ch).zip(out.chunks_exact_mut(to_usize(to[0]) * 4)) {
        acc.iter_mut().for_each(|a| *a = 0);
        let (top, bottom) = (oy * h, (oy + 1) * h);
        for sy in top / ch..bottom.div_ceil(ch) {
            let wy = bottom.min((sy + 1) * ch) - top.max(sy * ch);
            let start = usize::try_from(sy).unwrap_or(usize::MAX) * row_bytes;
            let Some(row) = src.get(start..start + row_bytes) else {
                continue;
            };
            for (a, &v) in acc.iter_mut().zip(row) {
                *a += u64::from(v) * wy;
            }
        }
        for (ox, texel) in (0..cw).zip(out_row.as_chunks_mut::<4>().0) {
            let (left, right) = (ox * w, (ox + 1) * w);
            let mut sum = [0_u64; 4];
            for sx in left / cw..right.div_ceil(cw) {
                let wx = right.min((sx + 1) * cw) - left.max(sx * cw);
                let at = usize::try_from(sx).unwrap_or(usize::MAX) * 4;
                let Some(&[r, g, b, a]) = acc.get(at..at + 4) else {
                    continue;
                };
                for (s, v) in sum.iter_mut().zip([r, g, b, a]) {
                    *s += v * wx;
                }
            }
            *texel = sum.map(|s| u8::try_from((s + total / 2) / total).unwrap_or(u8::MAX));
        }
    }
    Ok(out)
}

pub(crate) fn extrude(
    src: &[u8],
    content: [u32; 2],
    padded: [u32; 2],
    gutter: u32,
) -> Result<Vec<u8>, Absent> {
    let [cw, ch] = content;
    let [pw, ph] = padded;
    let mut out = zeroed(u64::from(pw) * u64::from(ph) * 4)?;
    let nearest = |d: u32, n: u32| to_usize(d.saturating_sub(gutter).min(n - 1));
    for (dy, row) in (0..ph).zip(out.chunks_exact_mut(to_usize(pw) * 4)) {
        let sy = nearest(dy, ch);
        for (dx, texel) in (0..pw).zip(row.as_chunks_mut::<4>().0) {
            let at = (sy * to_usize(cw) + nearest(dx, cw)) * 4;
            if let Some(&[r, g, b, a]) = src.get(at..at + 4) {
                *texel = [r, g, b, a];
            }
        }
    }
    Ok(out)
}

const ONE: i128 = 1 << 24;

#[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
fn exact(v: [f32; 4]) -> Option<[i128; 4]> {
    let mut out = [0_i128; 4];
    for (o, v) in out.iter_mut().zip(v) {
        let scaled = f64::from(v) * f64::from(1_u32 << 24);
        if !scaled.is_finite() || scaled.abs() > f64::from(1_u32 << 31) * f64::from(1_u32 << 31) {
            return None;
        }
        #[expect(
            clippy::cast_possible_truncation,
            reason = "a finite whole number within 2^62, checked above"
        )]
        let whole = scaled.round() as i64;
        *o = i128::from(whole);
    }
    Some(out)
}

#[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
fn to_f32(v: i128) -> f32 {
    let clamped = v.clamp(i128::from(i32::MIN), i128::from(i32::MAX));
    let v = i32::try_from(clamped).unwrap_or(0);
    f32_of(f64::from(v))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ChartImage {
    Stage,
    Back,
    Banner,
}

impl ChartImage {
    pub const ALL: [Self; 3] = [Self::Stage, Self::Back, Self::Banner];

    #[must_use]
    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    pub const fn index(self) -> usize {
        match self {
            Self::Stage => 0,
            Self::Back => 1,
            Self::Banner => 2,
        }
    }

    #[must_use]
    pub fn slot(self, side: u32) -> Option<([u32; 2], Slot)> {
        let half = side / 2;
        let (origin, size) = match self {
            Self::Stage => ([0, 0], [half, half]),
            Self::Back => ([half, 0], [half, half]),
            Self::Banner => ([0, half], [half, side / 4]),
        };
        Slot::new(size).map(|s| (origin, s))
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ChartUv {
    pub uv: FrameUv,
    pub native: [u32; 2],
}

impl ChartUv {
    #[must_use]
    pub fn of(fitted: &Fitted, which: ChartImage, side: u32, layer: u16) -> Option<Self> {
        let (origin, slot) = which.slot(side)?;
        Self::at(fitted, origin, slot, side, layer)
    }

    #[must_use]
    pub fn at(
        fitted: &Fitted,
        [ox, oy]: [u32; 2],
        cell: Slot,
        side: u32,
        layer: u16,
    ) -> Option<Self> {
        let [sw, sh] = cell.size;
        let inside = |o: u32, s: u32| o.checked_add(s).is_some_and(|end| end <= side);
        if !inside(ox, sw) || !inside(oy, sh) || !cell.holds(fitted) {
            return None;
        }
        let [cw, ch] = fitted.content;
        let s = f64::from(side);
        let at = |v: u32| f32_of(f64::from(v) / s);
        Some(Self {
            uv: FrameUv {
                uv: [
                    at(ox + GUTTER),
                    at(oy + GUTTER),
                    at(ox + GUTTER + cw),
                    at(oy + GUTTER + ch),
                ],
                layer,
            },
            native: fitted.native,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ChartKey {
    pub renderer: u64,
    pub installation: u64,
    pub atlas: u64,
    pub generation: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ChartTable {
    uvs: [Option<ChartUv>; 3],
    key: Option<ChartKey>,
}

impl ChartTable {
    pub const ABSENT: Self = Self {
        uvs: [None, None, None],
        key: None,
    };

    #[must_use]
    pub const fn new(
        stage: Option<ChartUv>,
        back: Option<ChartUv>,
        banner: Option<ChartUv>,
    ) -> Self {
        Self {
            uvs: [stage, back, banner],
            key: None,
        }
    }

    #[must_use]
    pub const fn keyed(self, key: ChartKey) -> Self {
        Self {
            key: Some(key),
            ..self
        }
    }

    #[must_use]
    pub const fn key(&self) -> Option<ChartKey> {
        self.key
    }

    #[must_use]
    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    pub fn drawable(&self, live: Option<ChartKey>) -> bool {
        live.is_some() && self.key == live
    }

    #[must_use]
    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    pub fn get(&self, which: ChartImage) -> Option<ChartUv> {
        self.uvs.get(which.index()).copied().flatten()
    }

    #[must_use]
    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    pub fn present(&self, which: ChartImage) -> bool {
        self.get(which).is_some()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChartStretch {
    Fill,
    Inner,
    Outer,
    FitWidth,
    FitHeight,
    NoExpanding,
    NoResize,
}

impl ChartStretch {
    #[must_use]
    pub const fn bounded(self) -> bool {
        matches!(self, Self::Fill | Self::Inner | Self::NoExpanding)
    }

    #[must_use]
    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    pub fn place(self, [x, y, w, h]: [f32; 4], native: [u32; 2]) -> ([f32; 4], Option<Native>) {
        let [iw, ih] = native;
        if iw == 0 || ih == 0 {
            return ([x, y, w, h], None);
        }
        let Some([qx, qy, qw, qh]) = exact([x, y, w, h]) else {
            return ([x, y, w, h], None);
        };
        let (iw, ih) = (i128::from(iw), i128::from(ih));
        let up = |num: i128, den: i128| (2 * num + den * ONE).div_euclid(2 * den * ONE);
        let rect = |l: i128, t: i128, r: i128, b: i128| [l, t, r - l, b - t].map(to_f32);
        let fit_height = || {
            let den = 2 * iw;
            rect(
                up(qx, 1),
                up(den * qy + qh * iw - ih * qw, den),
                up(qx + qw, 1),
                up(den * qy + qh * iw + ih * qw, den),
            )
        };
        let fit_width = || {
            let den = 2 * ih;
            rect(
                up(den * qx + qw * ih - iw * qh, den),
                up(qy, 1),
                up(den * qx + qw * ih + iw * qh, den),
                up(qy + qh, 1),
            )
        };
        let narrower = qw * ih <= qh * iw;
        let wider = qw * ih >= qh * iw;
        let rect = match self {
            Self::Fill => [x, y, w, h],
            Self::Inner if narrower => fit_height(),
            Self::Inner => fit_width(),
            Self::Outer if wider => fit_height(),
            Self::Outer => fit_width(),
            Self::FitWidth => fit_height(),
            Self::FitHeight => fit_width(),
            Self::NoExpanding => return ([x, y, w, h], Some(Native::NoLarger(native))),
            Self::NoResize => return ([x, y, w, h], Some(Native::Exact(native))),
        };
        (rect, None)
    }
}

#[cfg(test)]
mod tests {
    use super::fitted_size;

    #[test]
    fn the_fitted_size_keeps_the_aspect_within_the_slot() {
        assert_eq!(fitted_size([640, 480], [1008, 1008]), [640, 480]);
        assert_eq!(fitted_size([1920, 1080], [1008, 1008]), [1008, 567]);
        assert_eq!(fitted_size([1080, 1920], [1008, 1008]), [567, 1008]);
        assert_eq!(fitted_size([4000, 1], [1008, 1008]), [1008, 1]);
        assert_eq!(fitted_size([1, 4000], [1008, 1008]), [1, 1008]);
        assert_eq!(fitted_size([2016, 2016], [1008, 1008]), [1008, 1008]);
    }
}
