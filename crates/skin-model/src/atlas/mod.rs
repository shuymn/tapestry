#![deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]

mod mip;
pub use mip::downsample_rgba;
pub(crate) use mip::premultiply;
pub(crate) mod pack;
pub(crate) mod uv;

use std::path::PathBuf;
use std::sync::Arc;

use ::image::RgbaImage;

use crate::image::decode::{self, Bands, Site};
use crate::image::{self, Stop};
use crate::image::{CellSource, FileAt, ImageError, MAX_FILE_BYTES, MAX_TOTAL_FILE_BYTES, Sheet};
use pack::{PackError, Work};
use uv::{FrameUv, UvTable};

pub const CELL_TABLE_BYTES: usize = size_of::<[u32; 4]>() + size_of::<pack::Place>();
pub const FILE_TABLE_BYTES: usize = size_of::<FileCells>();
pub const ATLAS_TABLE_BYTES: usize =
    crate::MAX_SKIN_FRAMES * CELL_TABLE_BYTES + crate::image::MAX_FILES * FILE_TABLE_BYTES;

type FileCells = (usize, usize, usize);

pub const MIP_LEVELS: usize = 4;
pub const GUTTER: u32 = 8;
pub const ALIGN: u32 = 1 << (MIP_LEVELS - 1);
pub const PAGE_SIDE_STEP: u32 = 128;
pub const MIN_PAGE_SIDE: u32 = 256;
pub const MAX_PAGE_SIDE: u32 = 8_192;

const _: () = assert!(PAGE_SIDE_STEP.is_multiple_of(ALIGN));
const _: () = assert!(
    MIN_PAGE_SIDE.is_multiple_of(PAGE_SIDE_STEP) && MAX_PAGE_SIDE.is_multiple_of(PAGE_SIDE_STEP)
);
pub const MAX_PAGES: u32 = 64;
pub const MAX_ATLAS_TEXELS: u64 = 256 << 20;
pub const MIN_TEXT_SIDE: u32 = 2_048;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Variant {
    Lo,
    Hi,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AtlasLimits {
    pub max_side: u32,
    pub max_layers: u32,
    pub reserved_layers: u32,
}

#[cfg(feature = "dev-tools")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PlanShape {
    pub side: u32,
    pub pages: u32,
    pub layers: u32,
    pub texels: u64,
}

#[derive(Debug)]
pub struct AtlasPlan<'a> {
    sheet: &'a Sheet,
    variant: Variant,
    limits: AtlasLimits,
    kept: KeptLayers,
    rects: Vec<[u32; 4]>,
    packing: pack::Packing,
}

impl AtlasPlan<'_> {
    #[must_use]
    pub fn texels(&self) -> u64 {
        let layers = self.limits.reserved_layers + self.kept.count();
        pack::cost(layers, self.packing.pages, self.packing.side)
    }

    #[cfg(feature = "dev-tools")]
    #[must_use]
    pub fn shape(&self) -> PlanShape {
        let layers = self.limits.reserved_layers + self.kept.count();
        PlanShape {
            side: self.packing.side,
            pages: self.packing.pages,
            layers: layers + self.packing.pages,
            texels: self.texels(),
        }
    }

    pub fn build(self, cancel: &dyn Fn() -> bool) -> Result<Atlas, AtlasError> {
        self.sheet.build(
            self.variant,
            self.limits,
            self.kept,
            self.rects,
            self.packing,
            cancel,
        )
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct KeptLayers {
    pub text: bool,
    pub chart: bool,
}

impl KeptLayers {
    pub const NONE: Self = Self {
        text: false,
        chart: false,
    };

    #[must_use]
    pub const fn text(text: bool) -> Self {
        Self { text, chart: false }
    }

    #[must_use]
    pub const fn count(self) -> u32 {
        self.text as u32 + self.chart as u32
    }

    const fn any(self) -> bool {
        self.text || self.chart
    }
}

#[derive(Debug, thiserror::Error)]
pub enum AtlasError {
    #[error("the atlas limits leave no layer, a side below {MIN_PAGE_SIDE} or a layer past u16")]
    Limits,
    #[error("a frame of {w}×{h} with its gutter does not fit a page")]
    CellTooLarge { w: u32, h: u32 },
    #[error("the frames need more pages than the device's layers or {MAX_PAGES}")]
    TooManyPages,
    #[error("the atlas needs {texels} texels, more than {MAX_ATLAS_TEXELS}")]
    AtlasTooLarge { texels: u64 },
    #[error("the atlas pages could not be allocated")]
    AtlasAlloc,
    #[error("the packer placed a frame off the alignment")]
    Misaligned,
    #[error("the atlas does not hold the sheet's cells for its folder, variant and text layer")]
    NotHeld,
    #[error(transparent)]
    Image(#[from] ImageError),
    #[error("the atlas build was cancelled")]
    Cancelled,
}

impl From<Stop> for AtlasError {
    fn from(s: Stop) -> Self {
        match s {
            Stop::Cancelled => Self::Cancelled,
            Stop::Image(e) => Self::Image(e),
        }
    }
}

#[derive(Clone, Debug)]
pub struct Page {
    levels: [Vec<u8>; MIP_LEVELS],
}

impl Page {
    #[must_use]
    pub fn level(&self, k: usize) -> Option<&[u8]> {
        self.levels.get(k).map(Vec::as_slice)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct AtlasId(pub u64);

static NEXT_ATLAS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

#[derive(Debug)]
pub struct PackedPages {
    id: AtlasId,
    side: u32,
    pages: Vec<Page>,
    variant: Variant,
    text_layer: Option<u16>,
    chart_layer: Option<u16>,
    reserved_layers: u32,
    root: PathBuf,
    files: Box<[image::Version]>,
    cells: Box<[HeldCell]>,
}

type Held = (Box<[image::Version]>, Box<[HeldCell]>);

fn held_file(files: &[image::Version], version: &image::Version) -> Option<u32> {
    let from = files.partition_point(|f| f.name.as_str() < version.name.as_str());
    let i = files
        .get(from..)?
        .iter()
        .take_while(|f| f.name == version.name)
        .position(|f| f == version)?;
    u32::try_from(from + i).ok()
}

#[derive(Clone, Copy, Debug)]
struct HeldCell {
    source: CellSource,
    rect: [u32; 4],
    at: [u32; 2],
    layer: u16,
}

impl HeldCell {
    fn key(&self) -> (CellSource, [u32; 4]) {
        (self.source, self.rect)
    }
}

impl PackedPages {
    #[must_use]
    pub fn id(&self) -> AtlasId {
        self.id
    }

    #[must_use]
    pub fn side(&self) -> u32 {
        self.side
    }

    #[must_use]
    pub fn pages(&self) -> &[Page] {
        &self.pages
    }

    #[must_use]
    pub fn text_layer(&self) -> Option<u16> {
        self.text_layer
    }

    #[must_use]
    pub fn chart_layer(&self) -> Option<u16> {
        self.chart_layer
    }

    #[must_use]
    pub fn kept(&self) -> KeptLayers {
        KeptLayers {
            text: self.text_layer.is_some(),
            chart: self.chart_layer.is_some(),
        }
    }

    #[must_use]
    pub fn variant(&self) -> Variant {
        self.variant
    }

    #[must_use]
    pub fn reserved_layers(&self) -> u32 {
        self.reserved_layers
    }

    #[must_use]
    pub fn placement_bytes(&self) -> u64 {
        let names: usize = self.files.iter().map(|f| f.name.capacity()).sum();
        u64::try_from(size_of_val(&*self.cells) + size_of_val(&*self.files) + names)
            .unwrap_or(u64::MAX)
    }

    fn uvs_for(
        &self,
        sheet: &Sheet,
        variant: Variant,
        kept: KeptLayers,
    ) -> Result<UvTable, AtlasError> {
        if variant != self.variant || kept != self.kept() || sheet.root() != self.root.as_path() {
            return Err(AtlasError::NotHeld);
        }
        let files = sheet.files();
        let mut held = Vec::with_capacity(sheet.cells().len());
        for cell in sheet.cells() {
            let key = match cell.source {
                CellSource::File(f) => {
                    let (version, hi) = usize::try_from(f)
                        .ok()
                        .and_then(|f| files.get(f))
                        .ok_or(AtlasError::NotHeld)?
                        .version(variant);
                    let file = held_file(&self.files, version).ok_or(AtlasError::NotHeld)?;
                    let rect = if hi {
                        cell.rect.map(|v| v * 2)
                    } else {
                        cell.rect
                    };
                    (CellSource::File(file), rect)
                }
                CellSource::Solid(..) => (cell.source, cell.rect),
            };
            let i = self
                .cells
                .binary_search_by(|h| h.key().cmp(&key))
                .map_err(|_| AtlasError::NotHeld)?;
            held.push(i);
        }
        let to_uv = |v: u32| v as f32 / self.side as f32;
        let mut frames = Vec::with_capacity(sheet.frames().len());
        for &cell in sheet.frames() {
            let Some(c) = usize::try_from(cell)
                .ok()
                .and_then(|c| held.get(c))
                .and_then(|&h| self.cells.get(h))
            else {
                return Err(AtlasError::NotHeld);
            };
            let ([x, y], [_, _, w, h]) = (c.at, c.rect);
            frames.push(FrameUv {
                uv: [to_uv(x), to_uv(y), to_uv(x + w), to_uv(y + h)],
                layer: c.layer,
            });
        }
        Ok(UvTable::new(sheet.id(), frames.into_boxed_slice()))
    }
}

#[cfg(feature = "dev-tools")]
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NotHeldWhy {
    Header {
        variant: bool,
        kept: bool,
        root: bool,
    },
    File(String),
    Cell(String, [u32; 4]),
    Sheet,
}

#[cfg(feature = "dev-tools")]
impl PackedPages {
    #[must_use]
    pub fn root(&self) -> &std::path::Path {
        &self.root
    }

    #[must_use]
    pub fn not_held_why(
        &self,
        sheet: &Sheet,
        variant: Variant,
        kept: KeptLayers,
    ) -> Option<NotHeldWhy> {
        let header = NotHeldWhy::Header {
            variant: variant != self.variant,
            kept: kept != self.kept(),
            root: sheet.root() != self.root.as_path(),
        };
        if header
            != (NotHeldWhy::Header {
                variant: false,
                kept: false,
                root: false,
            })
        {
            return Some(header);
        }
        let files = sheet.files();
        let mut held = Vec::with_capacity(sheet.cells().len());
        for cell in sheet.cells() {
            let (key, name) = match cell.source {
                CellSource::File(f) => {
                    let Some(file) = usize::try_from(f).ok().and_then(|f| files.get(f)) else {
                        return Some(NotHeldWhy::Sheet);
                    };
                    let (version, hi) = file.version(variant);
                    let Some(at) = held_file(&self.files, version) else {
                        return Some(NotHeldWhy::File(version.name.clone()));
                    };
                    let rect = if hi {
                        cell.rect.map(|v| v * 2)
                    } else {
                        cell.rect
                    };
                    ((CellSource::File(at), rect), version.name.clone())
                }
                CellSource::Solid(rgba, g) => ((cell.source, cell.rect), format!("#{rgba:?}{g:?}")),
            };
            match self.cells.binary_search_by(|h| h.key().cmp(&key)) {
                Ok(i) => held.push(i),
                Err(_) => return Some(NotHeldWhy::Cell(name, key.1)),
            }
        }
        let resolves = |cell: &u32| {
            usize::try_from(*cell)
                .ok()
                .and_then(|c| held.get(c))
                .and_then(|&h| self.cells.get(h))
                .is_some()
        };
        if sheet.frames().iter().all(resolves) {
            None
        } else {
            Some(NotHeldWhy::Sheet)
        }
    }
}

#[derive(Clone, Debug)]
pub struct Atlas {
    pages: Arc<PackedPages>,
    uvs: UvTable,
}

impl Atlas {
    #[must_use]
    pub fn text_layer(&self) -> Option<u16> {
        self.pages.text_layer
    }

    #[must_use]
    pub fn chart_layer(&self) -> Option<u16> {
        self.pages.chart_layer
    }

    #[must_use]
    pub fn side(&self) -> u32 {
        self.pages.side
    }

    #[must_use]
    pub fn pages(&self) -> &[Page] {
        &self.pages.pages
    }

    #[must_use]
    pub fn shared_pages(&self) -> &Arc<PackedPages> {
        &self.pages
    }

    #[must_use]
    pub fn uvs(&self) -> &UvTable {
        &self.uvs
    }

    #[must_use]
    pub fn variant(&self) -> Variant {
        self.pages.variant
    }

    #[must_use]
    pub fn into_parts(self) -> (Arc<PackedPages>, UvTable) {
        (self.pages, self.uvs)
    }

    pub fn rebind(&self, sheet: &Sheet, variant: Variant, text: bool) -> Result<Self, AtlasError> {
        self.rebind_keeping(sheet, variant, KeptLayers::text(text))
    }

    pub fn rebind_keeping(
        &self,
        sheet: &Sheet,
        variant: Variant,
        kept: KeptLayers,
    ) -> Result<Self, AtlasError> {
        let uvs = self.pages.uvs_for(sheet, variant, kept)?;
        Ok(Self {
            pages: Arc::clone(&self.pages),
            uvs,
        })
    }
}

fn alloc_level(bytes: u64) -> Result<Vec<u8>, AtlasError> {
    let n = usize::try_from(bytes).map_err(|_| AtlasError::AtlasAlloc)?;
    let mut v = Vec::new();
    v.try_reserve_exact(n).map_err(|_| AtlasError::AtlasAlloc)?;
    v.resize(n, 0);
    Ok(v)
}

fn page_cap(limits: &AtlasLimits, extra: u32) -> Result<u32, AtlasError> {
    let AtlasLimits {
        max_side,
        max_layers,
        reserved_layers,
    } = *limits;
    let kept = reserved_layers.saturating_add(extra);
    if kept >= max_layers || max_side < MIN_PAGE_SIDE {
        return Err(AtlasError::Limits);
    }
    let pages = (max_layers - kept).min(MAX_PAGES);
    let last = u64::from(kept) + u64::from(pages) - 1;
    if last > u64::from(u16::MAX) {
        return Err(AtlasError::Limits);
    }
    Ok(pages)
}

fn allocation(cell: [u32; 2], cap: u32) -> Option<[u32; 2]> {
    pack::padded(cell).filter(|size| size.iter().all(|&s| s <= cap))
}

#[must_use]
pub fn cell_fits_page(cell: [u32; 2]) -> bool {
    allocation(cell, pack::side_cap(MAX_PAGE_SIDE)).is_some()
}

impl Sheet {
    pub fn atlas(
        &self,
        variant: Variant,
        limits: AtlasLimits,
        cancel: &dyn Fn() -> bool,
    ) -> Result<Atlas, AtlasError> {
        self.atlas_keeping(variant, limits, KeptLayers::NONE, cancel)
    }

    pub fn atlas_reserving(
        &self,
        variant: Variant,
        limits: AtlasLimits,
        text: bool,
        cancel: &dyn Fn() -> bool,
    ) -> Result<Atlas, AtlasError> {
        self.atlas_keeping(variant, limits, KeptLayers::text(text), cancel)
    }

    pub fn atlas_keeping(
        &self,
        variant: Variant,
        limits: AtlasLimits,
        kept: KeptLayers,
        cancel: &dyn Fn() -> bool,
    ) -> Result<Atlas, AtlasError> {
        self.plan_atlas(variant, limits, kept, cancel)?
            .build(cancel)
    }

    pub fn plan_atlas(
        &self,
        variant: Variant,
        limits: AtlasLimits,
        kept: KeptLayers,
        cancel: &dyn Fn() -> bool,
    ) -> Result<AtlasPlan<'_>, AtlasError> {
        let (rects, packing) = self.packing(variant, limits, kept, &mut Work::new(cancel))?;
        Ok(AtlasPlan {
            sheet: self,
            variant,
            limits,
            kept,
            rects,
            packing,
        })
    }

    pub fn plan(
        &self,
        variant: Variant,
        limits: AtlasLimits,
        text: bool,
    ) -> Result<u64, AtlasError> {
        self.plan_keeping(variant, limits, KeptLayers::text(text))
    }

    pub fn plan_keeping(
        &self,
        variant: Variant,
        limits: AtlasLimits,
        kept: KeptLayers,
    ) -> Result<u64, AtlasError> {
        Ok(self.plan_atlas(variant, limits, kept, &|| false)?.texels())
    }

    #[cfg(feature = "dev-tools")]
    pub fn plan_shape(
        &self,
        variant: Variant,
        limits: AtlasLimits,
        kept: KeptLayers,
    ) -> Result<PlanShape, AtlasError> {
        Ok(self.plan_atlas(variant, limits, kept, &|| false)?.shape())
    }

    fn packing(
        &self,
        variant: Variant,
        limits: AtlasLimits,
        kept: KeptLayers,
        work: &mut Work<'_>,
    ) -> Result<(Vec<[u32; 4]>, pack::Packing), AtlasError> {
        #[cfg(any(test, feature = "dev-tools"))]
        crate::dev::PACKINGS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        #[cfg(test)]
        pack::bump(&pack::PACKINGS_HERE);
        let cancelled = |e: PackError| match e {
            PackError::TooManyPages => AtlasError::TooManyPages,
            PackError::Misaligned => AtlasError::Misaligned,
            PackError::Cancelled => AtlasError::Cancelled,
        };
        let extra = kept.count();
        let min_side = if kept.any() { MIN_TEXT_SIDE } else { 0 };
        let max_pages = page_cap(&limits, extra)?;
        let cap = pack::side_cap(limits.max_side.min(MAX_PAGE_SIDE));
        let files = self.files();
        work.phase(Site::PlanRects).map_err(cancelled)?;
        let mut rects = Vec::with_capacity(self.cells().len());
        let mut padded = Vec::with_capacity(self.cells().len());
        for cell in self.cells() {
            #[cfg(test)]
            pack::RECT_UNITS.with(|c| c.set(c.get() + 1));
            let hi = match cell.source {
                CellSource::File(f) => usize::try_from(f)
                    .ok()
                    .and_then(|f| files.get(f))
                    .is_some_and(|f| f.version(variant).1),
                CellSource::Solid(..) => false,
            };
            let rect = if hi {
                cell.rect.map(|v| v * 2)
            } else {
                cell.rect
            };
            let [_, _, w, h] = rect;
            let size = allocation([w, h], cap).ok_or(AtlasError::CellTooLarge { w, h })?;
            rects.push(rect);
            padded.push(size);
            work.unit(Site::PlanRectWork).map_err(cancelled)?;
        }
        let kept = limits.reserved_layers + extra;
        let packing =
            pack::pack(&padded, cap, max_pages, kept, min_side, work).map_err(cancelled)?;
        work.phase(Site::PlanEnd).map_err(cancelled)?;
        drop(padded);
        let texels = pack::cost(kept, packing.pages, packing.side);
        if texels > MAX_ATLAS_TEXELS {
            return Err(AtlasError::AtlasTooLarge { texels });
        }
        Ok((rects, packing))
    }

    fn build(
        &self,
        variant: Variant,
        limits: AtlasLimits,
        kept: KeptLayers,
        rects: Vec<[u32; 4]>,
        packing: pack::Packing,
        cancel: &dyn Fn() -> bool,
    ) -> Result<Atlas, AtlasError> {
        let side = packing.side;

        let mut pages = Vec::new();
        pages
            .try_reserve_exact(usize::try_from(packing.pages).unwrap_or(usize::MAX))
            .map_err(|_| AtlasError::AtlasAlloc)?;
        for _ in 0..packing.pages {
            decode::checkpoint(cancel, Site::Page).map_err(|_| AtlasError::Cancelled)?;
            let level = |k: u32| alloc_level(u64::from(side >> k) * u64::from(side >> k) * 4);
            pages.push(Page {
                levels: [level(0)?, level(1)?, level(2)?, level(3)?],
            });
        }

        self.fill(variant, &rects, &packing, &mut pages, cancel)?;
        for page in &mut pages {
            for k in 1..MIP_LEVELS {
                decode::checkpoint(cancel, Site::Mip).map_err(|_| AtlasError::Cancelled)?;
                let (done, rest) = page.levels.split_at_mut(k);
                if let (Some(src), Some(dst)) = (done.last(), rest.first_mut()) {
                    let src_side = side >> (k - 1);
                    mip::downsample_rgba(src, src_side, dst);
                }
            }
        }

        let after = limits.reserved_layers + packing.pages;
        let layer = |l: u32| u16::try_from(l).map_err(|_| AtlasError::Limits);
        let text_layer = if kept.text { Some(layer(after)?) } else { None };
        let chart_layer = if kept.chart {
            Some(layer(after + u32::from(kept.text))?)
        } else {
            None
        };
        #[cfg(any(test, feature = "dev-tools"))]
        crate::dev::note(crate::dev::kind::HELD);
        let (files, cells) = self.held(variant, limits.reserved_layers, &rects, &packing)?;
        drop((rects, packing));
        let pages = PackedPages {
            id: AtlasId(NEXT_ATLAS.fetch_add(1, std::sync::atomic::Ordering::Relaxed)),
            side,
            pages,
            variant,
            text_layer,
            chart_layer,
            reserved_layers: limits.reserved_layers,
            root: self.root().to_path_buf(),
            files,
            cells,
        };
        #[cfg(any(test, feature = "dev-tools"))]
        crate::dev::note(crate::dev::kind::BINDING);
        let uvs = pages
            .uvs_for(self, variant, kept)
            .map_err(|_| AtlasError::Misaligned)?;
        Ok(Atlas {
            pages: Arc::new(pages),
            uvs,
        })
    }

    fn held(
        &self,
        variant: Variant,
        reserved: u32,
        rects: &[[u32; 4]],
        packing: &pack::Packing,
    ) -> Result<Held, AtlasError> {
        let identity = |file: u32| {
            let (version, _) = self
                .files()
                .get(usize::try_from(file).ok()?)?
                .version(variant);
            Some(version)
        };
        let mut files: Vec<image::Version> = Vec::new();
        let mut last = None;
        for cell in self.cells() {
            if let CellSource::File(f) = cell.source
                && last != Some(f)
            {
                last = Some(f);
                files.push(identity(f).ok_or(AtlasError::Misaligned)?.clone());
            }
        }
        files.sort_by(|a, b| a.name.cmp(&b.name));
        files.dedup();
        let files = files.into_boxed_slice();
        let index = |file: u32| held_file(&files, identity(file)?);
        let mut cells = Vec::with_capacity(self.cells().len());
        for (i, cell) in self.cells().iter().enumerate() {
            let (Some(place), Some(&rect)) = (packing.places.get(i), rects.get(i)) else {
                return Err(AtlasError::Misaligned);
            };
            let source = match cell.source {
                CellSource::File(f) => CellSource::File(index(f).ok_or(AtlasError::Misaligned)?),
                CellSource::Solid(..) => cell.source,
            };
            let [x, y, ..] = place.alloc;
            cells.push(HeldCell {
                source,
                rect,
                at: [x + GUTTER, y + GUTTER],
                layer: u16::try_from(reserved + place.page).map_err(|_| AtlasError::Limits)?,
            });
        }
        cells.sort_by_key(HeldCell::key);
        cells.dedup_by_key(|c| c.key());
        Ok((files, cells.into_boxed_slice()))
    }

    fn fill(
        &self,
        variant: Variant,
        rects: &[[u32; 4]],
        packing: &pack::Packing,
        pages: &mut [Page],
        cancel: &dyn Fn() -> bool,
    ) -> Result<(), AtlasError> {
        let files = self.files();
        let cells = self.cells();
        let mut used: Vec<FileCells> = Vec::new();
        let mut start = 0;
        while let Some(&CellSource::File(file)) = cells.get(start).map(|c| &c.source) {
            let end = start
                + cells.get(start..).map_or(0, |rest| {
                    rest.iter()
                        .take_while(|c| c.source == CellSource::File(file))
                        .count()
                });
            used.push((usize::try_from(file).unwrap_or(usize::MAX), start, end));
            start = end;
        }
        used.shrink_to_fit();
        let version = |file: usize| {
            let (version, hi) = files.get(file)?.version(variant);
            Some((version, FileAt { file, hi }))
        };
        let mut total = 0_u64;
        #[cfg(any(test, feature = "dev-tools"))]
        crate::dev::note(crate::dev::kind::METADATA);
        for &(file, _, _) in &used {
            let Some((version, at)) = version(file) else {
                continue;
            };
            let (_, len) = self
                .source()
                .resolve(self.root(), &version.name)
                .map_err(|e| ImageError::path(at, e))?;
            total = total.saturating_add(len);
            if total > MAX_TOTAL_FILE_BYTES {
                return Err(ImageError::TotalBytesTooLarge { at }.into());
            }
        }

        let mut budget = MAX_TOTAL_FILE_BYTES;
        for &(file, start, end) in &used {
            let Some((version, at)) = version(file) else {
                continue;
            };
            let header = (version.dims, version.mode);
            let (canonical, _) = self
                .source()
                .resolve(self.root(), &version.name)
                .map_err(|e| ImageError::path(at, e))?;
            let bytes =
                self.source()
                    .encoded(&canonical, at, MAX_FILE_BYTES.min(budget), cancel)?;
            drop(canonical);
            budget = budget.saturating_sub(u64::try_from(bytes.len()).unwrap_or(budget));
            let banded = matches!(header.1, decode::Mode::Banded(_));
            let mut places = Vec::with_capacity(end.saturating_sub(start));
            let mut active = Vec::with_capacity(if banded { places.capacity() } else { 0 });
            places.extend((start..end).filter_map(|i| {
                let place = packing.places.get(i)?;
                Some(Placement {
                    rect: in_file(*rects.get(i)?, version.dims),
                    page: usize::try_from(place.page).ok()?,
                    alloc: place.alloc,
                })
            }));
            if banded {
                places.sort_unstable_by_key(Placement::top);
            }
            let mut router = Router::new(&places, &mut active, pages, packing.side);
            match self
                .source()
                .decode(bytes, at, header, cancel, &mut router)?
            {
                Some(image) => {
                    #[cfg(any(test, feature = "dev-tools"))]
                    crate::dev::note(crate::dev::kind::BLIT);
                    router.blit(&image);
                }
                None => router.complete(),
            }
        }

        #[cfg(any(test, feature = "dev-tools"))]
        if cells.get(start..).is_some_and(|c| !c.is_empty()) {
            crate::dev::note(crate::dev::kind::BLIT);
        }
        for (i, cell) in cells.iter().enumerate().skip(start) {
            let CellSource::Solid(color, grid) = cell.source else {
                continue;
            };
            let Some(place) = packing.places.get(i) else {
                continue;
            };
            let Some(level) = usize::try_from(place.page)
                .ok()
                .and_then(|p| level0(pages, p))
            else {
                continue;
            };
            match grid {
                None => mip::blit_solid(level, packing.side, color, place.alloc),
                Some(lit) => {
                    let [_, _, w, h] = cell.rect;
                    mip::blit_grid(level, packing.side, color, lit, [w, h], place.alloc);
                }
            }
        }
        Ok(())
    }
}

fn in_file([x, y, w, h]: [u32; 4], [fw, fh]: [u32; 2]) -> [u32; 4] {
    let x = x.min(fw.saturating_sub(1));
    let y = y.min(fh.saturating_sub(1));
    [
        x,
        y,
        w.min(fw.saturating_sub(x)),
        h.min(fh.saturating_sub(y)),
    ]
}

fn level0(pages: &mut [Page], page: usize) -> Option<&mut Vec<u8>> {
    pages.get_mut(page)?.levels.first_mut()
}

#[derive(Clone, Copy, Debug)]
struct Placement {
    rect: [u32; 4],
    page: usize,
    alloc: [u32; 4],
}

impl Placement {
    fn top(&self) -> u32 {
        self.rect[1]
    }

    fn bottom(&self) -> u32 {
        self.rect[1].saturating_add(self.rect[3])
    }
}

struct Router<'a> {
    places: &'a [Placement],
    next: usize,
    active: &'a mut Vec<usize>,
    pages: &'a mut [Page],
    side: u32,
}

impl<'a> Router<'a> {
    fn new(
        places: &'a [Placement],
        active: &'a mut Vec<usize>,
        pages: &'a mut [Page],
        side: u32,
    ) -> Self {
        Self {
            places,
            next: 0,
            active,
            pages,
            side,
        }
    }

    fn blit(self, image: &RgbaImage) {
        for p in self.places {
            if let Some(level) = level0(self.pages, p.page) {
                mip::blit(level, self.side, image, p.rect, p.alloc);
            }
        }
    }

    fn complete(self) {
        for p in self.places {
            if let Some(level) = level0(self.pages, p.page) {
                mip::complete(level, self.side, p.rect[3], p.alloc);
            }
        }
    }
}

impl Bands for Router<'_> {
    fn wants(&mut self, top: u32, bottom: u32) -> bool {
        let places = self.places;
        self.active
            .retain(|&i| places.get(i).is_some_and(|p| p.bottom() > top));
        while let Some(p) = places.get(self.next)
            && p.top() < bottom
        {
            if p.bottom() > top {
                self.active.push(self.next);
            }
            self.next += 1;
        }
        !self.active.is_empty()
    }

    fn put(&mut self, top: u32, band: &RgbaImage) {
        for &i in self.active.iter() {
            let Some(p) = self.places.get(i) else {
                continue;
            };
            if let Some(level) = level0(self.pages, p.page) {
                mip::scatter(level, self.side, band, top, p.rect, p.alloc);
            }
        }
    }
}

#[cfg(test)]
mod plan_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_tables_hold_36_bytes_a_cell_and_24_a_file() {
        assert_eq!(CELL_TABLE_BYTES, 36);
        assert_eq!(FILE_TABLE_BYTES, 24);
        assert_eq!(ATLAS_TABLE_BYTES, 65_536 * 36 + 4_096 * 24);
        assert_eq!(ATLAS_TABLE_BYTES, 2_457_600);
    }

    #[test]
    fn the_window_holds_the_cells_a_band_crosses() {
        let mut places: Vec<Placement> = [[0, 30, 1, 30], [0, 0, 1, 40], [0, 10, 1, 10]]
            .into_iter()
            .map(|rect| Placement {
                rect,
                page: 0,
                alloc: [0, 0, 24, 80],
            })
            .collect();
        places.sort_unstable_by_key(Placement::top);
        let mut active = Vec::new();
        let mut router = Router::new(&places, &mut active, &mut [], 256);
        let mut seen = Vec::new();
        for top in (0..64).step_by(16) {
            let wants = router.wants(top, top + 16);
            let mut tops: Vec<u32> = router
                .active
                .iter()
                .map(|&i| router.places[i].top())
                .collect();
            tops.sort_unstable();
            seen.push((wants, tops));
        }
        assert_eq!(
            seen,
            [
                (true, vec![0, 10]),
                (true, vec![0, 10, 30]),
                (true, vec![0, 30]),
                (true, vec![30]),
            ]
        );
        assert!(!router.wants(64, 80));
    }
}
