#![deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]

use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use bms_model::{Chart, TimeUs};
use eval::Section;
use skin_model::chart_image::ChartTable;
use skin_model::{
    Atlas, AtlasId, BitmapLines, BuildError, Canvas, Layout, Loading, PackedPages, Play, Side,
    Skin, SkinFrame, TextRequest, TextSlots, TextTable, TextTableError, UvTable,
};

use crate::outline::{LineBounds, LineFit, LineLayout, TextResidency};

use crate::projection::ClipTable;
use crate::skin_atlas::{PageLevels, RESERVED_LAYERS};
use crate::{AttemptInput, FrameInput, Gpu, LoadingFrame, PlaySkin, SkinError, SpriteBatch};

pub trait AttemptText: Send + Sync + fmt::Debug {
    fn layout(&self, req: &TextRequest, em_px: f32, bounds: LineBounds) -> LineFit;

    fn raster(&self, layout: &LineLayout, out: &mut [u8]) -> Result<(), SkinError>;

    fn resident(&self) -> TextResidency;
}

impl AttemptText for crate::OutlineText {
    fn layout(&self, req: &TextRequest, em_px: f32, bounds: LineBounds) -> LineFit {
        self.layout_line(req, em_px, bounds)
    }

    fn raster(&self, layout: &LineLayout, out: &mut [u8]) -> Result<(), SkinError> {
        self.raster_line(layout, out).map_err(|e| SkinError {
            reason: e.to_string(),
        })
    }

    fn resident(&self) -> TextResidency {
        self.residency()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum BundleError {
    #[error("the atlas is not the skin's: {frames} frames for {expected}")]
    Atlas { frames: usize, expected: usize },
    #[error("the atlas was packed after {packed} reserved layers, not {RESERVED_LAYERS}")]
    Reserved { packed: u32 },
    #[error("the atlas's frames lie on layers {first} to {last}, not {RESERVED_LAYERS} to {end}")]
    Layers { first: u16, last: u16, end: u32 },
    #[error("the atlas has no text layer for the skin's rasterized text")]
    NoTextLayer,
    #[error("the skin draws under {referenced} clips, the table has {clips}")]
    Clips { referenced: usize, clips: usize },
}

pub struct SkinBundle {
    skin: Arc<Skin>,
    pages: Arc<PackedPages>,
    uvs: UvTable,
    clips: ClipTable,
    scratch: Side,
    text: Option<Arc<dyn AttemptText>>,
    vm: bool,
    text_scope: u64,
}

static NEXT_TEXT_SCOPE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

impl fmt::Debug for SkinBundle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SkinBundle")
            .field("side", &self.pages.side())
            .field("pages", &self.pages.pages().len())
            .field("frames", &self.uvs.frames().len())
            .field("clips", &self.clips.len())
            .field("scratch", &self.scratch)
            .field("text", &self.text)
            .field("vm", &self.vm)
            .finish_non_exhaustive()
    }
}

impl SkinBundle {
    pub fn new(
        skin: Arc<Skin>,
        atlas: Atlas,
        clips: ClipTable,
        scratch: Side,
    ) -> Result<Self, BundleError> {
        let (pages, uvs) = atlas.into_parts();
        if uvs.sheet_id() != skin.sheet().id() || uvs.frames().len() != skin.frame_count() {
            return Err(BundleError::Atlas {
                frames: uvs.frames().len(),
                expected: skin.frame_count(),
            });
        }
        let packed = pages.reserved_layers();
        if packed != RESERVED_LAYERS {
            return Err(BundleError::Reserved { packed });
        }
        let count = u32::try_from(pages.pages().len()).unwrap_or(u32::MAX);
        let end = RESERVED_LAYERS.saturating_add(count).saturating_sub(1);
        let layers = uvs.frames().iter().map(|f| f.layer);
        if let (Some(first), Some(last)) = (layers.clone().min(), layers.max())
            && (u32::from(first) < RESERVED_LAYERS || u32::from(last) > end)
        {
            return Err(BundleError::Layers { first, last, end });
        }
        let after = RESERVED_LAYERS.saturating_add(count);
        let chart_at = after.saturating_add(u32::from(pages.text_layer().is_some()));
        for (layer, at) in [(pages.text_layer(), after), (pages.chart_layer(), chart_at)] {
            if let Some(layer) = layer
                && u32::from(layer) != at
            {
                return Err(BundleError::Layers {
                    first: layer,
                    last: layer,
                    end: at,
                });
            }
        }
        let referenced = skin.clip_count();
        if referenced > clips.len() {
            return Err(BundleError::Clips {
                referenced,
                clips: clips.len(),
            });
        }
        Ok(Self {
            skin,
            pages,
            uvs,
            clips,
            scratch,
            text: None,
            vm: false,
            text_scope: 0,
        })
    }

    pub fn with_text(mut self, text: Arc<dyn AttemptText>) -> Result<Self, BundleError> {
        if self.pages.text_layer().is_none() {
            return Err(BundleError::NoTextLayer);
        }
        self.text = Some(text);
        self.text_scope = NEXT_TEXT_SCOPE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        Ok(self)
    }

    #[must_use]
    pub fn text_residency(&self) -> Option<TextResidency> {
        self.text.as_ref().map(|t| t.resident())
    }

    #[must_use]
    pub fn text_layer(&self) -> Option<u16> {
        self.pages.text_layer()
    }

    #[must_use]
    pub fn chart_layer(&self) -> Option<u16> {
        self.pages.chart_layer()
    }

    #[must_use]
    pub fn side(&self) -> u32 {
        self.pages.side()
    }

    #[must_use]
    pub const fn atlas_pages(&self) -> &Arc<PackedPages> {
        &self.pages
    }

    #[must_use]
    pub const fn keeping_vm(mut self) -> Self {
        self.vm = true;
        self
    }

    #[must_use]
    pub const fn keeps_vm(&self) -> bool {
        self.vm
    }

    #[must_use]
    pub fn atlas_texels(&self) -> u64 {
        pages_texels(&self.pages)
    }

    #[must_use]
    pub fn atlas_id(&self) -> AtlasId {
        self.pages.id()
    }

    #[must_use]
    pub fn text_scope(&self) -> u64 {
        self.text_scope
    }

    #[must_use]
    pub fn text_producer(&self) -> Option<&Arc<dyn AttemptText>> {
        self.text.as_ref()
    }

    #[must_use]
    pub fn skin(&self) -> &Arc<Skin> {
        &self.skin
    }

    #[must_use]
    pub const fn scratch(&self) -> Side {
        self.scratch
    }

    #[must_use]
    pub const fn clips(&self) -> &ClipTable {
        &self.clips
    }

    #[must_use]
    pub const fn uvs(&self) -> &UvTable {
        &self.uvs
    }

    #[must_use]
    pub fn resident_bytes(&self) -> u64 {
        let uvs = size_of_val(self.uvs.frames());
        let clips = self.clips.len() * size_of::<[f32; 4]>();
        let fonts = self.text.as_ref().map_or(0, |t| t.resident().skin_fonts);
        u64::try_from(uvs + clips)
            .unwrap_or(u64::MAX)
            .saturating_add(fonts)
    }

    #[must_use]
    pub fn shared_bytes(&self) -> u64 {
        pages_bytes(&self.pages)
    }
}

#[must_use]
pub fn pages_texels(pages: &PackedPages) -> u64 {
    let side = u64::from(pages.side());
    let layers = u64::try_from(pages.pages().len())
        .unwrap_or(u64::MAX)
        .saturating_add(u64::from(RESERVED_LAYERS))
        .saturating_add(u64::from(pages.text_layer().is_some()))
        .saturating_add(u64::from(pages.chart_layer().is_some()));
    side.saturating_mul(side).saturating_mul(layers)
}

#[must_use]
pub fn pages_bytes(pages: &PackedPages) -> u64 {
    let levels: usize = pages
        .pages()
        .iter()
        .flat_map(|p| (0..skin_model::MIP_LEVELS).filter_map(|k| p.level(k)))
        .map(<[u8]>::len)
        .sum();
    u64::try_from(levels)
        .unwrap_or(u64::MAX)
        .saturating_add(pages.placement_bytes())
}

pub(crate) fn page_levels(pages: &PackedPages) -> Vec<PageLevels<'_>> {
    pages
        .pages()
        .iter()
        .map(|p| std::array::from_fn(|k| p.level(k).unwrap_or(&[])))
        .collect()
}

#[derive(Clone)]
pub struct LoadingPresentation(Arc<Mutex<Presented>>);

static PRESENTATIONS: AtomicU64 = AtomicU64::new(0);

#[derive(Debug)]
struct Presented {
    id: u64,
    loading: Loading,
    lifetime: Option<u64>,
    built: bool,
    text: Option<u64>,
}

impl LoadingPresentation {
    pub(crate) fn set_chart_images(&self, table: Option<ChartTable>) {
        self.lock().loading.set_chart_images(table);
    }

    #[must_use]
    pub fn chart_images(&self) -> Option<ChartTable> {
        self.lock().loading.chart_images().copied()
    }
}

impl fmt::Debug for LoadingPresentation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let p = self.lock();
        f.debug_struct("LoadingPresentation")
            .field("lifetime", &p.lifetime)
            .field("built", &p.built)
            .field("refused", &p.loading.refused())
            .finish_non_exhaustive()
    }
}

impl LoadingPresentation {
    #[must_use]
    pub fn new(bundle: &SkinBundle) -> Self {
        Self(Arc::new(Mutex::new(Presented {
            id: PRESENTATIONS.fetch_add(1, Ordering::Relaxed),
            loading: bundle.skin.prepare_loading(bundle.scratch),
            lifetime: None,
            built: false,
            text: None,
        })))
    }

    fn lock(&self) -> MutexGuard<'_, Presented> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    #[must_use]
    pub fn same(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }

    #[must_use]
    pub fn id(&self) -> u64 {
        self.lock().id
    }

    pub(crate) fn install_text(
        &self,
        bundle: &SkinBundle,
        which: TextSlots,
        table: &TextTable,
    ) -> Result<(), TextTableError> {
        bundle
            .skin
            .install_loading_text(&mut self.lock().loading, which, table)
    }

    pub(crate) fn install_revision(
        &self,
        bundle: &SkinBundle,
        lifetime: u64,
        revision: u64,
        which: TextSlots,
        table: Option<&TextTable>,
        bitmap: BitmapLines,
    ) -> Result<(), crate::LoadingTextError> {
        let mut p = self.lock();
        if p.lifetime != Some(lifetime) {
            return Err(crate::LoadingTextError::Lifetime);
        }
        if let Some(installed) = p.text.filter(|r| *r > revision) {
            return Err(crate::LoadingTextError::Older {
                installed,
                revision,
            });
        }
        let expected = bundle.skin.text_slots();
        if bitmap.len() != expected {
            return Err(TextTableError::Len {
                expected,
                got: bitmap.len(),
            }
            .into());
        }
        match table {
            Some(t) => bundle.skin.install_loading_text(&mut p.loading, which, t)?,
            None => bundle.skin.clear_loading_text(&mut p.loading, which),
        }
        bundle
            .skin
            .install_loading_bitmap_lines(&mut p.loading, which, bitmap)?;
        p.text = Some(revision);
        Ok(())
    }

    pub(crate) fn clear_text(&self, bundle: &SkinBundle, which: TextSlots) {
        bundle
            .skin
            .clear_loading_text(&mut self.lock().loading, which);
    }

    #[must_use]
    pub fn text_revision(&self) -> Option<u64> {
        self.lock().text
    }

    #[must_use]
    pub fn lifetime(&self) -> Option<u64> {
        self.lock().lifetime
    }

    #[must_use]
    pub fn timer(&self, slot: u16) -> Option<TimeUs> {
        self.lock().loading.timer(slot)
    }

    #[must_use]
    pub fn field(&self, slot: u16) -> Option<i32> {
        self.lock()
            .loading
            .state()
            .fields
            .get(usize::from(slot))
            .copied()
    }

    #[must_use]
    pub fn refused(&self) -> Option<BuildError> {
        self.lock().loading.refused()
    }

    #[must_use]
    pub fn bytes(&self) -> u64 {
        let p = self.lock();
        let around = size_of::<Presented>().saturating_sub(size_of::<Loading>());
        let own = u64::try_from(around).unwrap_or(u64::MAX);
        p.loading.resident_bytes().saturating_add(own)
    }

    pub(crate) fn enter(&self, lifetime: u64) {
        let mut p = self.lock();
        if p.lifetime == Some(lifetime) {
            return;
        }
        if p.lifetime.is_some() {
            p.loading.reset();
            p.built = false;
            p.text = None;
        }
        p.lifetime = Some(lifetime);
    }

    pub(crate) fn build(
        &self,
        bundle: &SkinBundle,
        f: &LoadingFrame<'_>,
        out: &mut SpriteBatch,
        live: Option<skin_model::chart_image::ChartKey>,
        movies: skin_model::movie::MovieShows,
    ) -> Result<(), BuildError> {
        let mut p = self.lock();
        p.loading.set_chart_live(live);
        p.loading.set_movies(movies);
        if p.lifetime != Some(f.lifetime) {
            if p.built {
                return Ok(());
            }
            if p.lifetime.is_some() {
                p.loading.reset();
                p.text = None;
            }
            p.lifetime = Some(f.lifetime);
        }
        p.built = true;
        bundle
            .skin
            .build_loading(&mut p.loading, &f.model(), &bundle.uvs, out.quads_mut())
    }
}

#[derive(Clone, Debug)]
pub struct Installation {
    bundle: Arc<SkinBundle>,
    loading: LoadingPresentation,
}

impl Installation {
    #[must_use]
    pub fn new(bundle: Arc<SkinBundle>) -> Self {
        let loading = LoadingPresentation::new(&bundle);
        Self { bundle, loading }
    }

    #[must_use]
    pub const fn bundle(&self) -> &Arc<SkinBundle> {
        &self.bundle
    }

    #[must_use]
    pub const fn loading(&self) -> &LoadingPresentation {
        &self.loading
    }
}

#[must_use]
pub fn skin_frame<'a>(f: &FrameInput<'a>) -> SkinFrame<'a> {
    let view = f.view;
    SkinFrame {
        judgments: view
            .judge_bins
            .available
            .then_some(view.judge_bins.bins.as_slice()),
        now: f.now,
        display_offset: f.display_offset,
        state_us: f.state_us,
        screen_us: f.screen_us,
        tally: &view.tally,
        gauges: &view.gauges,
        gauge: f.gauge,
        effects: f.effects,
        notes: &view.notes,
        offsets: skin_model::Offsets {
            slots: view.offsets.slots(),
            count: view.offsets.count(),
        },
        input: &view.input,
        complete: view.complete,
        playing: view.playing,
        closing: view.closing,
        fading: view.fading,
        target: f.target,
        layout: &Layout::AUTHOR,
        turntable: f.turntable,
        lanes: f.lanes,
        readouts: f.readouts,
        app: f.app,
    }
}

#[derive(Debug)]
pub struct DeclSkin {
    bundle: Arc<SkinBundle>,
    loading: LoadingPresentation,
    play: Option<Play>,
    chart_live: Option<skin_model::chart_image::ChartKey>,
    bga_live: Option<skin_model::bga::BgaKey>,
    movies: skin_model::movie::MovieShows,
    #[cfg(feature = "dev-tools")]
    labels: [String; 5],
}

impl DeclSkin {
    #[must_use]
    pub fn new(bundle: Arc<SkinBundle>) -> Self {
        Self::of(&Installation::new(bundle))
    }

    #[must_use]
    pub fn of(installation: &Installation) -> Self {
        Self {
            bundle: Arc::clone(&installation.bundle),
            loading: installation.loading.clone(),
            play: None,
            chart_live: None,
            bga_live: None,
            movies: skin_model::movie::MovieShows::default(),
            #[cfg(feature = "dev-tools")]
            labels: Default::default(),
        }
    }

    #[must_use]
    pub const fn bundle(&self) -> &Arc<SkinBundle> {
        &self.bundle
    }

    #[must_use]
    pub(crate) const fn loading(&self) -> &LoadingPresentation {
        &self.loading
    }

    #[must_use]
    pub fn installation(&self) -> Installation {
        Installation {
            bundle: Arc::clone(&self.bundle),
            loading: self.loading.clone(),
        }
    }

    pub fn attach_text(&mut self, table: TextTable) -> Result<(), SkinError> {
        let Some(play) = &mut self.play else {
            return Err(SkinError {
                reason: "no attempt is prepared".to_owned(),
            });
        };
        self.bundle
            .skin
            .attach_text(play, table)
            .map_err(|e| SkinError {
                reason: e.to_string(),
            })
    }

    #[must_use]
    pub const fn prepared(&self) -> bool {
        self.play.is_some()
    }
}

impl PlaySkin for DeclSkin {
    fn prepare(&mut self, _gpu: &Gpu, a: &AttemptInput<'_>) -> Result<(), SkinError> {
        self.play = None;
        let skin = &self.bundle.skin;
        let mut play = skin.prepare(a.chart, a.context).map_err(|e| SkinError {
            reason: e.to_string(),
        })?;
        skin.attach_bitmap_text(&mut play, a.text);
        play.set_chart_images(self.loading.chart_images().unwrap_or(ChartTable::ABSENT));
        self.play = Some(play);
        #[cfg(feature = "dev-tools")]
        {
            let t = a.text;
            self.labels = [t.title, t.subtitle, t.artist, t.subartist, t.genre].map(str::to_owned);
        }
        Ok(())
    }

    #[cfg(feature = "dev-tools")]
    fn display_list(
        &self,
        batch: &skin_model::QuadBatch,
        clips: &ClipTable,
    ) -> Option<skin_model::DisplayList> {
        let [title, subtitle, artist, subartist, genre] = &self.labels;
        let chart = skin_model::ChartText {
            title,
            subtitle,
            artist,
            subartist,
            genre,
        };
        Some(
            self.bundle
                .skin
                .display_list(batch, &self.bundle.uvs, &chart, &|id| clips.get(id)),
        )
    }

    fn load_chart(&mut self, _chart: &Chart, _section: Option<&Section>) -> Result<(), SkinError> {
        self.play = None;
        Ok(())
    }

    fn set_bga_images(&mut self, table: std::sync::Arc<skin_model::bga::BgaTable>) {
        if let Some(play) = &mut self.play {
            play.set_bga_images(table);
        }
    }

    fn set_bga_live(&mut self, live: Option<skin_model::bga::BgaKey>) {
        self.bga_live = live;
    }

    fn set_movies(&mut self, movies: skin_model::movie::MovieShows) {
        self.movies = movies;
    }

    fn set_chart_videos(&mut self, videos: skin_model::bga::ChartVideos) {
        if let Some(play) = &mut self.play {
            play.set_chart_videos(videos);
        }
    }

    fn set_chart_images(&mut self, table: ChartTable) {
        if let Some(play) = &mut self.play {
            play.set_chart_images(table);
        }
    }

    fn build(&mut self, f: &FrameInput<'_>, out: &mut SpriteBatch) -> Result<(), BuildError> {
        let Some(play) = &mut self.play else {
            return Ok(());
        };
        play.set_chart_live(self.chart_live);
        play.set_bga_live(self.bga_live);
        play.set_movies(self.movies);
        let bundle = &*self.bundle;
        bundle
            .skin
            .build(play, &skin_frame(f), &bundle.uvs, out.quads_mut())
    }

    fn set_chart_live(&mut self, live: Option<skin_model::chart_image::ChartKey>) {
        self.chart_live = live;
    }

    fn enter_loading(&mut self, lifetime: u64) {
        self.loading.enter(lifetime);
    }

    fn build_loading(
        &mut self,
        f: &LoadingFrame<'_>,
        out: &mut SpriteBatch,
    ) -> Result<(), BuildError> {
        self.loading
            .build(&self.bundle, f, out, self.chart_live, self.movies)
    }

    fn capacity(&self) -> u32 {
        self.bundle.skin.quad_capacity()
    }

    fn attempt_bytes(&self) -> u64 {
        self.play.as_ref().map_or(0, Play::resident_bytes)
    }

    fn run_capacity(&self) -> u32 {
        self.bundle.skin.run_capacity()
    }

    fn canvas(&self, target: [u32; 2]) -> Canvas {
        self.bundle.skin.canvas(target)
    }
}
