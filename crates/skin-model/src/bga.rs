#![deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]

use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use bms_model::{BgaImageId, ChartBga, TimeUs};

use crate::atlas::pack::{self, MAX_CELLS_PER_PAGE};
use crate::atlas::premultiply;
use crate::atlas::uv::FrameUv;
use crate::canvas::f32_of;
use crate::chart_image::{
    self, Absent, Cap, ChartDir, ChartStretch, FileKey, Identity, Stop, Unresolved, fitted_size,
};
use crate::image::decode::{self, Mode, Site};
use crate::image::path::{self, PathError};
use crate::image::{MAX_FILE_BYTES, MAX_IMAGE_TEXELS, MAX_PATH_BYTES, MAX_SIDE};
use crate::place::Native;

pub const MAX_VIDEO_FILE_BYTES: u64 = 4 << 30;

pub const CANVAS_SIDE: u32 = 256;
pub const PAGE_SIDE: u32 = 4_096;
pub const CELL_GUTTER: u32 = 1;
pub const MAX_CELL_SIDE: u32 = PAGE_SIDE - 2 * CELL_GUTTER;
pub const PAGE_BUDGET: u32 = 6;
pub const STEP_CAPS: [u32; 4] = [2_048, 1_024, 512, 256];
pub const GRID_SIDE: u32 = 128;
const GRID_CELL: u32 = GRID_SIDE + 2 * CELL_GUTTER;
const GRID_ROW: u32 = PAGE_SIDE / GRID_CELL;
const GRID_PAGE: u32 = GRID_ROW * GRID_ROW;

pub const PICTURE_EXTENSIONS: [&str; 6] = ["jpg", "jpeg", "gif", "bmp", "png", "tga"];
pub const VIDEO_EXTENSIONS: [&str; 9] = [
    "mp4", "m4v", "wmv", "webm", "mpg", "mpeg", "m1v", "m2v", "avi",
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BgaBinding {
    Unresolved(Unresolved),
    Resolved {
        path: PathBuf,
        key: FileKey,
        video: bool,
    },
}

impl BgaBinding {
    #[must_use]
    pub fn same_as(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Unresolved(a), Self::Unresolved(b)) => a == b,
            (
                Self::Resolved {
                    path: p,
                    key: k,
                    video: v,
                },
                Self::Resolved {
                    path: q,
                    key: l,
                    video: w,
                },
            ) => p == q && v == w && k.same_as(l),
            _ => false,
        }
    }
}

fn extension(name: &str) -> Option<String> {
    let (_, ext) = name.rsplit_once('.')?;
    Some(ext.to_ascii_lowercase())
}

fn stem(name: &str) -> &str {
    name.rsplit_once('.').map_or(name, |(stem, _)| stem)
}

fn is_video(name: &str) -> bool {
    extension(name).is_some_and(|e| VIDEO_EXTENSIONS.contains(&e.as_str()))
}

#[must_use]
pub fn resolve(dir: &ChartDir, name: &str, identity: Identity<'_>) -> BgaBinding {
    resolve_capped(dir, name, identity, MAX_VIDEO_FILE_BYTES)
}

fn resolve_capped(
    dir: &ChartDir,
    name: &str,
    identity: Identity<'_>,
    video_cap: u64,
) -> BgaBinding {
    let name = name.trim();
    if name.len() > MAX_PATH_BYTES {
        return BgaBinding::Unresolved(Unresolved::Overlong);
    }
    let name = name.replace('\\', "/");
    let cap = |candidate: &str| {
        if is_video(candidate) {
            video_cap
        } else {
            MAX_FILE_BYTES
        }
    };
    let refused = |e: PathError, video: bool| match e {
        PathError::TooLarge if video => Unresolved::VideoTooLarge,
        e => e.into(),
    };
    let first =
        |candidates: &mut dyn Iterator<Item = String>| -> Option<Result<PathBuf, Unresolved>> {
            for c in candidates {
                match path::resolve_within(dir.path(), &c, cap(&c)) {
                    Ok((canonical, _)) => return Some(Ok(canonical)),
                    Err(PathError::Missing) => {}
                    Err(e) => return Some(Err(refused(e, is_video(&c)))),
                }
            }
            None
        };
    let with = |exts: &'static [&'static str], base: &str| {
        let base = base.to_owned();
        exts.iter().map(move |e| format!("{base}.{e}"))
    };
    let found = match path::resolve_within(dir.path(), &name, cap(&name)) {
        Ok((written, _)) => match extension(&name) {
            Some(ext) if VIDEO_EXTENSIONS.contains(&ext.as_str()) => {
                first(&mut with(&VIDEO_EXTENSIONS, stem(&name))).or(Some(Ok(written)))
            }
            Some(ext) if PICTURE_EXTENSIONS.contains(&ext.as_str()) => {
                first(&mut with(&PICTURE_EXTENSIONS, stem(&name))).or(Some(Ok(written)))
            }
            Some(_) => Some(Ok(written)),
            None => None,
        },
        Err(PathError::Missing) => None,
        Err(e) => return BgaBinding::Unresolved(refused(e, is_video(&name))),
    };
    let found = found.or_else(|| {
        let base = stem(&name);
        first(&mut with(&VIDEO_EXTENSIONS, base).chain(with(&PICTURE_EXTENSIONS, base)))
    });
    let canonical = match found {
        Some(Ok(c)) => c,
        Some(Err(why)) => return BgaBinding::Unresolved(why),
        None => return BgaBinding::Unresolved(Unresolved::Missing),
    };
    let video = canonical
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(is_video);
    let cap = if video { video_cap } else { MAX_FILE_BYTES };
    match chart_image::observe_within(&canonical, identity, cap) {
        Ok((_, key)) => BgaBinding::Resolved {
            path: canonical,
            key,
            video,
        },
        Err(e) => BgaBinding::Unresolved(refused(e, video)),
    }
}

#[must_use]
pub fn drawn_size(native: [u32; 2]) -> [u32; 2] {
    if native[0].max(native[1]) <= CANVAS_SIDE {
        [CANVAS_SIDE, CANVAS_SIDE]
    } else {
        native
    }
}

#[must_use]
pub fn stored_size(native: [u32; 2]) -> [u32; 2] {
    fitted_size(drawn_size(native), [MAX_CELL_SIDE, MAX_CELL_SIDE])
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    Full,
    Cap(u32),
    Grid,
}

impl Step {
    #[must_use]
    pub fn content(self, stored: [u32; 2]) -> [u32; 2] {
        match self {
            Self::Full => stored,
            Self::Cap(c) => fitted_size(stored, [c, c]),
            Self::Grid => fitted_size(stored, [GRID_SIDE, GRID_SIDE]),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CellPlace {
    pub page: u32,
    pub origin: [u32; 2],
    pub content: [u32; 2],
}

impl CellPlace {
    #[must_use]
    pub fn padded(&self) -> [u32; 2] {
        self.content.map(|c| c + 2 * CELL_GUTTER)
    }

    #[must_use]
    pub fn uv(&self) -> FrameUv {
        let s = f64::from(PAGE_SIDE);
        let at = |v: u32| f32_of(f64::from(v) / s);
        let [x, y] = self.origin.map(|v| v + CELL_GUTTER);
        let [w, h] = self.content;
        FrameUv {
            uv: [at(x), at(y), at(x + w), at(y + h)],
            layer: u16::try_from(self.page).unwrap_or(u16::MAX),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Packing {
    pub step: Step,
    pub pages: u32,
    pub cells: Vec<Option<CellPlace>>,
}

#[must_use]
pub fn pack(stored: &[Option<[u32; 2]>], budget: u32) -> Packing {
    let present: Vec<(usize, [u32; 2])> = stored
        .iter()
        .enumerate()
        .filter_map(|(i, s)| s.map(|s| (i, s)))
        .collect();
    if present.is_empty() {
        return Packing {
            step: Step::Full,
            pages: 0,
            cells: vec![None; stored.len()],
        };
    }
    let steps = std::iter::once(Step::Full).chain(STEP_CAPS.iter().map(|&c| Step::Cap(c)));
    for step in steps {
        let contents: Vec<[u32; 2]> = present.iter().map(|&(_, s)| step.content(s)).collect();
        let padded: Vec<[u32; 2]> = contents
            .iter()
            .map(|c| c.map(|v| v + 2 * CELL_GUTTER))
            .collect();
        let order = pack::order(&padded);
        let Ok(Some(p)) = pack::pack_side_aligned(
            &padded,
            &order,
            PAGE_SIDE,
            budget,
            MAX_CELLS_PER_PAGE,
            1,
            &mut pack::Work::never(),
        ) else {
            continue;
        };
        let mut cells = vec![None; stored.len()];
        for ((&(i, _), place), content) in present.iter().zip(&p.places).zip(&contents) {
            if let Some(c) = cells.get_mut(i) {
                *c = Some(CellPlace {
                    page: place.page,
                    origin: [place.alloc[0], place.alloc[1]],
                    content: *content,
                });
            }
        }
        return Packing {
            step,
            pages: p.pages,
            cells,
        };
    }
    let mut cells = vec![None; stored.len()];
    let mut k: u32 = 0;
    for &(i, s) in &present {
        let slot = k % GRID_PAGE;
        if let Some(c) = cells.get_mut(i) {
            *c = Some(CellPlace {
                page: k / GRID_PAGE,
                origin: [(slot % GRID_ROW) * GRID_CELL, (slot / GRID_ROW) * GRID_CELL],
                content: Step::Grid.content(s),
            });
        }
        k += 1;
    }
    Packing {
        step: Step::Grid,
        pages: k.div_ceil(GRID_PAGE),
        cells,
    }
}

fn open_unchanged(
    canonical: &Path,
    key: &FileKey,
    identity: Identity<'_>,
) -> Result<(File, u64), Absent> {
    let Ok((file, len)) = path::open(canonical) else {
        return Err(Absent::Changed);
    };
    unchanged(&file, key, identity)?;
    Ok((file, len))
}

fn unchanged(file: &File, key: &FileKey, identity: Identity<'_>) -> Result<(), Absent> {
    let meta = file.metadata().map_err(|_| Absent::Changed)?;
    let now = FileKey {
        len: meta.len(),
        modified: meta.modified().ok(),
        identity: identity(file),
    };
    if now.len == key.len && now.modified == key.modified && now.identity == key.identity {
        Ok(())
    } else {
        Err(Absent::Changed)
    }
}

fn absent(stop: Stop) -> Absent {
    match stop {
        Stop::Absent(a) => a,
        Stop::Changed => Absent::Changed,
    }
}

pub fn probe(canonical: &Path, key: &FileKey, identity: Identity<'_>) -> Result<[u32; 2], Absent> {
    let (mut file, len) = open_unchanged(canonical, key, identity)?;
    let probe = decode::header(&mut file, len).map_err(|e| absent(chart_image::absent_of(e)))?;
    let [w, h] = probe.dims;
    if w > MAX_SIDE || h > MAX_SIDE {
        return Err(Absent::OverCap(Cap::Side));
    }
    if u64::from(w) * u64::from(h) > MAX_IMAGE_TEXELS || !matches!(probe.mode, Ok(Mode::Full(_))) {
        return Err(Absent::OverCap(Cap::Texels));
    }
    if w == 0 || h == 0 {
        return Err(Absent::Decode);
    }
    Ok(probe.dims)
}

#[derive(Clone, PartialEq, Eq)]
pub struct CellPixels {
    pub native: [u32; 2],
    pub padded: [u32; 2],
    pub texels: Vec<u8>,
}

impl std::fmt::Debug for CellPixels {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CellPixels")
            .field("native", &self.native)
            .field("padded", &self.padded)
            .finish_non_exhaustive()
    }
}

fn alloc(bytes: u64) -> Result<Vec<u8>, Absent> {
    let n = usize::try_from(bytes).map_err(|_| Absent::Refused)?;
    let mut v = Vec::new();
    v.try_reserve_exact(n).map_err(|_| Absent::Refused)?;
    v.resize(n, 0);
    Ok(v)
}

pub fn read_cell(
    canonical: &Path,
    key: &FileKey,
    native: [u32; 2],
    content: [u32; 2],
    cancel: &dyn Fn() -> bool,
    identity: Identity<'_>,
    limit: Option<u64>,
) -> Result<CellPixels, Absent> {
    read_picture(canonical, key, native, cancel, identity, limit)?.cell(content, cancel, limit)
}

pub struct ReadPicture {
    bytes: Vec<u8>,
    dims: [u32; 2],
    header: Option<decode::PngHeader>,
}

impl std::fmt::Debug for ReadPicture {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ReadPicture")
            .field("bytes", &self.bytes.len())
            .field("dims", &self.dims)
            .finish_non_exhaustive()
    }
}

pub fn read_picture(
    canonical: &Path,
    key: &FileKey,
    native: [u32; 2],
    cancel: &dyn Fn() -> bool,
    identity: Identity<'_>,
    limit: Option<u64>,
) -> Result<ReadPicture, Absent> {
    chart_image::checkpoint(cancel, Site::Read)?;
    let (mut file, len) = open_unchanged(canonical, key, identity)?;
    if limit.is_some_and(|l| len > l) {
        return Err(Absent::Refused);
    }
    let snapshot = chart_image::take(&mut file, len, cancel);
    if !matches!(snapshot, Err(Stop::Absent(Absent::Cancelled))) {
        unchanged(&file, key, identity)?;
    }
    drop(file);
    let (bytes, dims, header) = snapshot.map_err(absent)?;
    if dims != native {
        return Err(Absent::Changed);
    }
    Ok(ReadPicture {
        bytes,
        dims,
        header,
    })
}

impl ReadPicture {
    pub fn cell(
        self,
        content: [u32; 2],
        cancel: &dyn Fn() -> bool,
        limit: Option<u64>,
    ) -> Result<CellPixels, Absent> {
        let Self {
            bytes,
            dims,
            header,
        } = self;
        let padded = content.map(|c| c + 2 * CELL_GUTTER);
        if limit.is_some_and(|l| cell_peak(dims, drawn_size(dims), content, padded) > l) {
            return Err(Absent::Refused);
        }
        decode::check_whole(&bytes, dims, header).map_err(|e| absent(chart_image::absent_of(e)))?;
        let (image, alpha) = decode::decode_alpha(bytes, dims, limit)
            .map_err(|e| absent(chart_image::absent_of(e)))?;
        chart_image::checkpoint(cancel, Site::Decoded)?;
        cell_of(image.into_raw(), dims, alpha, content).map(|(padded, texels)| CellPixels {
            native: dims,
            padded,
            texels,
        })
    }
}

fn cell_of(
    mut texels: Vec<u8>,
    dims: [u32; 2],
    alpha: bool,
    content: [u32; 2],
) -> Result<([u32; 2], Vec<u8>), Absent> {
    let drawn = drawn_size(dims);
    let padded = content.map(|c| c + 2 * CELL_GUTTER);
    let alpha = alpha && texels.as_chunks::<4>().0.iter().any(|t| t[3] != 0);
    for t in texels.as_chunks_mut::<4>().0 {
        let [r, g, b, a] = *t;
        let a = if alpha { a } else { 255 };
        *t = [premultiply(r, a), premultiply(g, a), premultiply(b, a), a];
    }
    let texels = if drawn == dims {
        texels
    } else {
        let mut canvas = alloc(u64::from(drawn[0]) * u64::from(drawn[1]) * 4)?;
        // Source: SF-017
        if !alpha {
            for t in canvas.as_chunks_mut::<4>().0 {
                *t = [0, 0, 0, 255];
            }
        }
        place_on_canvas(&texels, dims, &mut canvas);
        drop(texels);
        canvas
    };
    let texels = if content == drawn {
        texels
    } else {
        let out = chart_image::area(&texels, drawn, content).map_err(|_| Absent::Refused)?;
        drop(texels);
        out
    };
    let cell =
        chart_image::extrude(&texels, content, padded, CELL_GUTTER).map_err(|_| Absent::Refused)?;
    Ok((padded, cell))
}

fn cell_peak(dims: [u32; 2], drawn: [u32; 2], content: [u32; 2], padded: [u32; 2]) -> u64 {
    let bytes = |[w, h]: [u32; 2]| u64::from(w) * u64::from(h) * 4;
    let canvas = if drawn == dims {
        0
    } else {
        bytes(dims) + bytes(drawn)
    };
    let downscale = if content == drawn {
        0
    } else {
        bytes(drawn) + bytes(content) + u64::from(drawn[0]) * 4 * 8
    };
    let cell = bytes(content) + bytes(padded);
    canvas.max(downscale).max(cell)
}

fn place_on_canvas(src: &[u8], dims: [u32; 2], canvas: &mut [u8]) {
    let [w, h] = dims.map(|v| usize::try_from(v).unwrap_or(0));
    let side = usize::try_from(CANVAS_SIDE).unwrap_or(0);
    let left = (side.saturating_sub(w)) / 2;
    for y in 0..h.min(side) {
        let from = y * w * 4;
        let to = (y * side + left) * 4;
        if let (Some(s), Some(d)) = (src.get(from..from + w * 4), canvas.get_mut(to..to + w * 4)) {
            d.copy_from_slice(s);
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BgaCell {
    pub uv: FrameUv,
    pub native: [u32; 2],
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum BgaEntry {
    Absent,
    Picture(BgaCell),
    Video,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct BgaKey {
    pub renderer: u64,
    pub array: u64,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct BgaTable {
    entries: Vec<BgaEntry>,
    key: Option<BgaKey>,
    published: bool,
}

impl BgaTable {
    pub const ABSENT: Self = Self {
        entries: Vec::new(),
        key: None,
        published: false,
    };

    #[must_use]
    pub fn new(entries: Vec<BgaEntry>) -> Self {
        Self {
            entries,
            key: None,
            published: true,
        }
    }

    #[must_use]
    pub const fn published(&self) -> bool {
        self.published
    }

    #[must_use]
    pub fn keyed(self, key: BgaKey) -> Self {
        Self {
            key: Some(key),
            ..self
        }
    }

    #[must_use]
    pub const fn key(&self) -> Option<BgaKey> {
        self.key
    }

    #[must_use]
    pub fn entries(&self) -> &[BgaEntry] {
        &self.entries
    }

    #[must_use]
    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    pub fn drawable(&self, live: Option<BgaKey>) -> bool {
        live.is_some() && self.key == live
    }

    #[must_use]
    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    pub fn get(&self, id: BgaImageId) -> BgaEntry {
        self.entries
            .get(usize::from(id.0))
            .copied()
            .unwrap_or(BgaEntry::Absent)
    }
}

pub static NO_TABLE: BgaTable = BgaTable::ABSENT;

#[cfg(feature = "dev-tools")]
pub static ALLOCATE_IN_DRAW: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

pub(crate) fn absent_table() -> Arc<BgaTable> {
    Arc::new(BgaTable::ABSENT)
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ChartVideos {
    slots: Box<[Option<u8>]>,
    starts: [Box<[TimeUs]>; 2],
}

pub const MAX_CHART_FILES: usize = crate::movie::CHART_SLOTS.len();

impl ChartVideos {
    #[must_use]
    pub fn new(slots: &[Option<u8>]) -> Self {
        let chart = |s: &u8| crate::movie::CHART_SLOTS.contains(&usize::from(*s));
        let slots = slots.iter().map(|s| s.filter(chart)).collect();
        Self {
            slots,
            starts: Default::default(),
        }
    }

    #[must_use]
    pub fn of(bga: &ChartBga, slots: &[Option<u8>]) -> Self {
        let mut videos = Self::new(slots);
        let events = || bga.base().iter().chain(bga.layer());
        for (k, &slot) in crate::movie::CHART_SLOTS.iter().enumerate() {
            let mut starts: Vec<TimeUs> = events()
                .filter(|e| e.image.and_then(|id| videos.slot(id)) == Some(slot))
                .map(|e| e.time)
                .collect();
            starts.sort_unstable();
            starts.dedup();
            if let Some(s) = videos.starts.get_mut(k) {
                *s = starts.into_boxed_slice();
            }
        }
        videos
    }

    #[must_use]
    // Source: SF-026
    pub fn choose(
        bga: &ChartBga,
        file_of: &[Option<usize>],
        boundary: TimeUs,
    ) -> (Vec<Option<u8>>, [Option<usize>; MAX_CHART_FILES]) {
        let mut first: Vec<(usize, (TimeUs, u8, u16))> = Vec::new();
        for (channel, events) in [(0_u8, bga.base()), (1, bga.layer())] {
            let after = events.partition_point(|e| e.time <= boundary);
            let effect = after
                .checked_sub(1)
                .and_then(|j| events.get(j))
                .map(|e| (boundary, e.image));
            let later = events.get(after..).unwrap_or(&[]);
            for (time, image) in effect
                .into_iter()
                .chain(later.iter().map(|e| (e.time, e.image)))
            {
                let Some(id) = image else { continue };
                let Some(&Some(file)) = file_of.get(usize::from(id.0)) else {
                    continue;
                };
                let key = (time, channel, id.0);
                match first.iter_mut().find(|(f, _)| *f == file) {
                    Some((_, k)) => *k = (*k).min(key),
                    None => first.push((file, key)),
                }
            }
        }
        first.sort_unstable_by_key(|(_, k)| *k);
        let mut files = [None; MAX_CHART_FILES];
        for (out, (file, _)) in files.iter_mut().zip(&first) {
            *out = Some(*file);
        }
        let slot_of = |file: usize| {
            files
                .iter()
                .zip(crate::movie::CHART_SLOTS)
                .find(|(f, _)| **f == Some(file))
                .and_then(|(_, s)| u8::try_from(s).ok())
        };
        let slots = file_of.iter().map(|f| f.and_then(slot_of)).collect();
        (slots, files)
    }

    #[must_use]
    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    pub fn starts(&self, slot: usize) -> &[TimeUs] {
        crate::movie::CHART_SLOTS
            .iter()
            .position(|s| *s == slot)
            .and_then(|k| self.starts.get(k))
            .map_or(&[], |s| s)
    }

    #[must_use]
    pub fn any(&self) -> bool {
        self.slots.iter().any(Option::is_some)
    }

    #[must_use]
    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    pub fn slot(&self, id: BgaImageId) -> Option<usize> {
        self.slots
            .get(usize::from(id.0))
            .copied()
            .flatten()
            .map(usize::from)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Crop {
    Outer,
    FitWidth,
    FitHeight,
    NoResize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BgaStretch {
    Whole(ChartStretch),
    Crop(Crop),
}

impl BgaStretch {
    #[must_use]
    pub const fn of(mode: i32) -> Option<Self> {
        Some(match mode {
            0 => Self::Whole(ChartStretch::Fill),
            1 => Self::Whole(ChartStretch::Inner),
            2 => Self::Whole(ChartStretch::Outer),
            3 => Self::Crop(Crop::Outer),
            4 => Self::Whole(ChartStretch::FitWidth),
            5 => Self::Crop(Crop::FitWidth),
            6 => Self::Whole(ChartStretch::FitHeight),
            7 => Self::Crop(Crop::FitHeight),
            8 => Self::Whole(ChartStretch::NoExpanding),
            9 => Self::Whole(ChartStretch::NoResize),
            10 => Self::Crop(Crop::NoResize),
            _ => return None,
        })
    }

    #[must_use]
    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    pub fn place(
        self,
        rect: [f32; 4],
        native: [u32; 2],
        uv: FrameUv,
        scale: f32,
    ) -> ([f32; 4], FrameUv, Option<Native>) {
        let crop = match self {
            Self::Whole(s) => {
                let (r, n) = s.place(rect, native);
                return (r, uv, n);
            }
            Self::Crop(c) => c,
        };
        let [x, y, w, h] = rect.map(f64::from);
        let [iw, ih] = native.map(f64::from);
        if iw <= 0.0 || ih <= 0.0 || w <= 0.0 || h <= 0.0 {
            return (rect, uv, None);
        }
        let (sx, sy) = (w / iw, h / ih);
        let (kx, ky) = match crop {
            Crop::Outer => (sx.max(sy), sx.max(sy)),
            Crop::FitWidth => (sx, sx),
            Crop::FitHeight => (sy, sy),
            Crop::NoResize => {
                let k = if scale > 0.0 {
                    1.0 / f64::from(scale)
                } else {
                    1.0
                };
                (k, k)
            }
        };
        let axis = |at: f64, len: f64, pixels: f64| {
            let drawn = pixels;
            if drawn > len {
                let keep = len / drawn;
                (at, len, (1.0 - keep) / 2.0, (1.0 + keep) / 2.0)
            } else {
                (at + (len - drawn) / 2.0, drawn, 0.0, 1.0)
            }
        };
        let (nx, nw, u0, u1) = axis(x, w, iw * kx);
        let (ny, nh, v0, v1) = axis(y, h, ih * ky);
        let [a, b, c, d] = uv.uv.map(f64::from);
        let lerp = |p: f64, q: f64, t: f64| f32_of(p + (q - p) * t);
        (
            [f32_of(nx), f32_of(ny), f32_of(nw), f32_of(nh)],
            FrameUv {
                uv: [
                    lerp(a, c, u0),
                    lerp(b, d, v0),
                    lerp(a, c, u1),
                    lerp(b, d, v1),
                ],
                layer: uv.layer,
            },
            None,
        )
    }
}

pub const SOLID: FrameUv = FrameUv {
    uv: [124.0 / 128.0; 4],
    layer: 0,
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_video_over_its_cap_is_refused() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("at.mp4"), [0; 16]).unwrap();
        std::fs::write(d.path().join("over.mp4"), [0; 17]).unwrap();
        let dir = ChartDir::new(d.path()).unwrap();
        let identity: Identity<'_> = &|_| Some(chart_image::FileIdentity(1));
        let resolve = |name| resolve_capped(&dir, name, identity, 16);
        assert!(matches!(
            resolve("at.mp4"),
            BgaBinding::Resolved { video: true, .. }
        ));
        for name in ["over.mp4", "over.mpg", "over"] {
            assert_eq!(
                resolve(name),
                BgaBinding::Unresolved(Unresolved::VideoTooLarge),
                "{name}"
            );
        }
    }

    fn uv() -> FrameUv {
        FrameUv {
            uv: [0.0, 0.0, 1.0, 1.0],
            layer: 3,
        }
    }

    #[test]
    fn stretch_3_crops_the_overflowing_axis_about_the_centre() {
        let (r, f, n) =
            BgaStretch::Crop(Crop::Outer).place([10.0, 20.0, 100.0, 100.0], [200, 100], uv(), 1.0);
        assert_eq!(r, [10.0, 20.0, 100.0, 100.0]);
        assert_eq!(f.uv, [0.25, 0.0, 0.75, 1.0]);
        assert_eq!(f.layer, 3);
        assert_eq!(n, None);
    }

    #[test]
    fn stretch_5_centres_a_short_picture_and_crops_a_tall_one() {
        let (r, f, _) =
            BgaStretch::Crop(Crop::FitWidth).place([0.0, 0.0, 100.0, 100.0], [100, 50], uv(), 1.0);
        assert_eq!(r, [0.0, 25.0, 100.0, 50.0]);
        assert_eq!(f.uv, [0.0, 0.0, 1.0, 1.0]);
        let (r, f, _) =
            BgaStretch::Crop(Crop::FitWidth).place([0.0, 0.0, 100.0, 100.0], [100, 400], uv(), 1.0);
        assert_eq!(r, [0.0, 0.0, 100.0, 100.0]);
        assert_eq!(f.uv, [0.0, 0.375, 1.0, 0.625]);
    }

    #[test]
    fn stretch_10_keeps_the_native_size_and_crops_past_the_rect() {
        let (r, f, _) =
            BgaStretch::Crop(Crop::NoResize).place([0.0, 0.0, 100.0, 100.0], [50, 400], uv(), 1.0);
        assert_eq!(r, [25.0, 0.0, 50.0, 100.0]);
        assert_eq!(f.uv, [0.0, 0.375, 1.0, 0.625]);
    }

    #[test]
    fn unset_and_unknown_modes_are_none() {
        assert_eq!(BgaStretch::of(-1), None);
        assert_eq!(BgaStretch::of(11), None);
        assert_eq!(
            BgaStretch::of(0),
            Some(BgaStretch::Whole(ChartStretch::Fill))
        );
        assert_eq!(BgaStretch::of(3), Some(BgaStretch::Crop(Crop::Outer)));
        assert_eq!(BgaStretch::of(10), Some(BgaStretch::Crop(Crop::NoResize)));
    }
}
