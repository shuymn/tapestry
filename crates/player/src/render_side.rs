#![deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]

use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use bms_model::{Chart, Speed, TimeSource, TimeUs};
use eval::{JudgeEvent, Section};
use game::{Chain, Preparation, PreparationRefusal, RenderSide, ResultGraphs};
use input::QpcClock;
use render::measure::{FrameStatistics, Presentation};
use render::{
    AttemptInput, CommitError, FrameInput, FrameOutcome, FrameTiming, Installation, LoadingFrame,
    PreparedToken, RenderError, SkinBundle,
};
use skin_model::{AtlasId, BuildError, PackedPages, PlayContext, ScreenKind};

use crate::attempt_context::AttemptContext;
use crate::loading_state::{LifetimeState, LoadInput, LoadingUpdate};
use crate::loading_text::LoadingText;
#[cfg(test)]
use crate::loading_text::Stage;
use crate::measure::{Drawn, Figures, Measure, PlayMeasure};
use crate::menu_screen::{Launch, MenuPage};
use crate::result_present::{
    Overlay, ResultBarrier, ResultPresentation, ResultReport, ResultSlot, ViewKey, ViewPayload,
};
use crate::screens::{Quiet, ScriptNotes, ScriptSlot, ScriptStop, Scripts, ViewCommit};
use crate::selection_skin::{SelectionDrawn, SelectionLogic, SelectionSlot, SelectionUpdate};
use crate::tuning::LiveTuning;
use crate::ui_text::{Label, Message};

pub trait Screen: Send {
    fn load(&mut self, chart: &Chart, section: Option<&Section>) -> Result<(), RenderError>;
    fn prepare_attempt(
        &mut self,
        a: &AttemptInput<'_>,
        skin: Option<&Arc<SkinBundle>>,
        request: u64,
        lifetime: Option<u64>,
    ) -> Option<Result<Preparation, RenderError>> {
        let _ = (request, lifetime);
        if skin.is_some() {
            return Some(Ok(refusal("this screen draws no declarative skin")));
        }
        Some(match self.load(a.chart, a.section()) {
            Ok(()) => Ok(Preparation::Ready),
            Err(RenderError::Skin(e)) => Ok(refusal(e.reason)),
            Err(e) => Err(e),
        })
    }
    fn device(&self) -> u64 {
        0
    }
    fn commit(&mut self, token: PreparedToken) -> Result<(), CommitError> {
        if token.device == self.device() {
            Ok(())
        } else {
            Err(CommitError::Device)
        }
    }
    fn discard(&mut self) {}
    fn discard_token(&mut self, token: PreparedToken) {
        let _ = token;
        self.discard();
    }
    fn publish_chart_images(
        &mut self,
        target: render::ChartTarget,
        images: [Option<&skin_model::chart_image::Fitted>; 3],
    ) -> Result<skin_model::chart_image::ChartTable, RenderError> {
        let _ = (target, images);
        Err(RenderError::NoChartLayer)
    }
    fn begin_chart_images(
        &mut self,
        target: render::ChartTarget,
        set: &Arc<crate::chart_images::ChartImages>,
    ) -> Result<Option<skin_model::chart_image::ChartTable>, RenderError> {
        self.publish_chart_images(target, set.fitted()).map(Some)
    }
    fn cancel_chart_images(&mut self) {}
    fn begin_bga(&mut self, pages: u32) -> Result<skin_model::bga::BgaKey, render::BgaFault> {
        let _ = pages;
        Err(render::BgaFault::Refused)
    }
    fn stage_bga_cells(
        &mut self,
        key: skin_model::bga::BgaKey,
        cells: Vec<(skin_model::bga::CellPlace, Vec<u8>)>,
    ) -> Result<(), render::BgaFault> {
        let _ = (key, cells);
        Err(render::BgaFault::Refused)
    }
    fn upload_boundary(
        &mut self,
        past: &mut dyn render::UploadGate,
        slice: Duration,
    ) -> render::Uploaded {
        let _ = (past, slice);
        render::Uploaded {
            bga: render::BgaStep::Idle,
            staged: None,
            text: None,
            chart: None,
            pages: None,
        }
    }
    fn upload_state(&self) -> render::UploadState {
        render::UploadState::Idle
    }
    fn upload_waited(&self) -> bool {
        false
    }
    fn wait_step(&mut self, timeout: Duration) -> Result<bool, RenderError> {
        let _ = timeout;
        Ok(true)
    }
    fn cancel_bga_upload(&mut self) {}
    fn publish_bga(
        &mut self,
        key: Option<skin_model::bga::BgaKey>,
        entries: Vec<skin_model::bga::BgaEntry>,
    ) -> Result<Arc<skin_model::bga::BgaTable>, render::BgaFault> {
        match key {
            None => Ok(Arc::new(skin_model::bga::BgaTable::new(entries))),
            Some(_) => Err(render::BgaFault::Stale),
        }
    }
    fn published_bga(
        &self,
        key: skin_model::bga::BgaKey,
    ) -> Option<Arc<skin_model::bga::BgaTable>> {
        let _ = key;
        None
    }
    fn drop_bga(&mut self) {}
    fn publish_chart_absent(
        &mut self,
        target: render::ChartTarget,
    ) -> Result<skin_model::chart_image::ChartTable, RenderError> {
        let _ = target;
        Err(RenderError::NoChartLayer)
    }
    fn write_result_chart(
        &mut self,
        target: render::ResultChartTarget,
        images: [Option<&skin_model::chart_image::Fitted>; 3],
        set: u64,
    ) -> Result<skin_model::chart_image::ChartTable, RenderError> {
        let _ = (target, images, set);
        Err(RenderError::NoChartLayer)
    }
    fn invalidate_chart_images(&mut self) {}
    fn chart_key(&self) -> Option<skin_model::chart_image::ChartKey> {
        None
    }
    fn pool(&self) -> Option<render::PoolLayout> {
        None
    }
    fn pool_table(
        &self,
        generation: u64,
        slot: u16,
    ) -> Option<skin_model::chart_image::ChartTable> {
        let _ = (generation, slot);
        None
    }
    fn write_pool_slot(
        &mut self,
        generation: u64,
        slot: u16,
        fits: [Option<&skin_model::chart_image::Fitted>; 2],
    ) -> Result<(), render::PoolWriteError> {
        let _ = (generation, slot, fits);
        Err(render::PoolWriteError::Stale)
    }
    fn regrow_pool(&mut self) {}
    fn install(
        &mut self,
        kind: ScreenKind,
        skin: &Arc<SkinBundle>,
        request: u64,
    ) -> Result<Preparation, RenderError> {
        let _ = (kind, skin, request);
        Ok(refusal("this screen draws no declarative skin"))
    }
    fn installation(&self, kind: ScreenKind) -> Option<Installation> {
        let _ = kind;
        None
    }
    fn restore(
        &mut self,
        kind: ScreenKind,
        installation: &Installation,
    ) -> Result<(), RenderError> {
        let _ = (kind, installation);
        Ok(())
    }
    fn remove(&mut self, kind: ScreenKind) {
        let _ = kind;
    }
    fn install_pages(
        &mut self,
        kind: ScreenKind,
        pages: &Arc<PackedPages>,
        request: u64,
    ) -> Result<Preparation, RenderError> {
        let _ = (kind, pages, request);
        Ok(refusal("this screen draws no declarative skin"))
    }
    fn begin_pages(
        &mut self,
        pages: &Arc<PackedPages>,
        ticket: u64,
    ) -> Result<Option<render::PagesBegun>, RenderError> {
        let _ = (pages, ticket);
        Ok(None)
    }
    fn publish_pages(&mut self) -> Option<u64> {
        None
    }
    fn withdraw_pages(&mut self) -> Option<u64> {
        None
    }
    fn take_result_release(&mut self) -> Option<[u64; 3]> {
        None
    }
    fn restore_pages(
        &mut self,
        kind: ScreenKind,
        pages: &Arc<PackedPages>,
    ) -> Result<(), RenderError> {
        let _ = (kind, pages);
        Ok(())
    }
    fn disable_result(&mut self) {}
    fn installed_pages(&self, kind: ScreenKind) -> Option<Arc<PackedPages>> {
        let _ = kind;
        None
    }
    fn retained_atlases(&self, kind: ScreenKind) -> [Option<AtlasId>; render::RETAINED_ATLASES] {
        let _ = kind;
        [None; render::RETAINED_ATLASES]
    }
    #[cfg(feature = "dev-tools")]
    fn entries_holding_pages(&self) -> [bool; render::RETIREMENT_ENTRIES] {
        [false; render::RETIREMENT_ENTRIES]
    }
    fn poll_completion(&mut self) -> Result<(), RenderError> {
        Ok(())
    }
    fn set_destroy_allowed(&mut self, allowed: bool) {
        let _ = allowed;
    }
    fn filled(&self) -> u32 {
        0
    }
    fn set_ticket_deadline(&mut self, deadline: bms_model::Deadline) {
        let _ = deadline;
    }
    fn creating(&self) -> bool {
        false
    }
    fn set_residency(&mut self, holder: render::ResidencyHolder, clock: Arc<dyn TimeSource>) {
        let _ = (holder, clock);
    }
    fn room_waits(&self, kind: ScreenKind, bundle: &Arc<SkinBundle>) -> bool {
        let _ = (kind, bundle);
        false
    }
    fn play_releases_result(&self, bundle: &Arc<SkinBundle>) -> bool {
        let _ = bundle;
        false
    }
    fn pages_room_waits(&self, pages: &Arc<PackedPages>) -> bool {
        let _ = pages;
        false
    }
    fn array_creation(&self) -> Option<(&'static str, &'static str)> {
        None
    }
    fn take_residency_line(&mut self) -> Option<render::ResidencyLine> {
        None
    }
    fn residency_pending(&self) -> Option<(usize, TimeUs)> {
        None
    }
    fn destroy_due(&mut self, heavy: bool) -> render::Destroyed {
        let _ = heavy;
        render::Destroyed::default()
    }
    fn due_heavy(&self) -> bool {
        false
    }
    fn pending_completion(&self) -> bool {
        false
    }
    fn pool_owed(&self) -> bool {
        false
    }
    fn make_owed_pool(&mut self) -> bool {
        false
    }
    fn take_handoff(&mut self) -> Option<render::Handoff> {
        None
    }
    fn return_handoff(&mut self, entry: usize, cpu: render::CpuParts) -> bool {
        let _ = (entry, cpu);
        false
    }
    fn result_changes(&self) -> u64 {
        0
    }
    fn heavy_ops(&self) -> render::HeavyOps {
        render::HeavyOps::default()
    }
    fn grant_ready(&self) -> bool {
        false
    }
    fn grant_probe(&self) -> Option<render::GrantProbe> {
        None
    }
    fn install_stepped(
        &mut self,
        kind: ScreenKind,
        skin: &Arc<SkinBundle>,
        request: u64,
    ) -> Option<Result<Preparation, RenderError>> {
        Some(self.install(kind, skin, request))
    }
    fn install_creates(&self, kind: ScreenKind, skin: &Arc<SkinBundle>) -> bool {
        let _ = (kind, skin);
        false
    }
    fn install_room(&self, kind: ScreenKind, skin: &Arc<SkinBundle>) -> bool {
        let _ = (kind, skin);
        true
    }
    fn read_font_ahead(&mut self) {}
    fn launch_holds(&self) -> bool {
        false
    }
    fn take_page_font(&mut self) -> Option<crate::menu_screen::PageFont> {
        None
    }
    fn give_page_font(&mut self, font: crate::menu_screen::PageFont) {
        let _ = font;
    }
    fn page_font_ready(&mut self) -> bool {
        true
    }
    fn settle_result_strips(&mut self) -> Result<(), RenderError> {
        Ok(())
    }
    fn loading_text_held(&self) -> bool {
        false
    }
    fn drop_loading_text(&mut self) {}
    fn bga_in_use(&self) -> bool {
        false
    }
    fn menus(&self) -> u64 {
        0
    }
    fn prepare_result(
        &mut self,
        skin: &Arc<SkinBundle>,
        state: &mut skin_model::ResultScreen,
        view: &skin_model::ResultView,
        labels: &skin_model::ResultLabels,
    ) -> Result<Result<(), String>, RenderError> {
        let _ = (skin, state, view, labels);
        Ok(Err("this screen draws no declarative skin".to_owned()))
    }
    fn begin_result_view(
        &mut self,
        skin: &Arc<SkinBundle>,
        state: &mut skin_model::ResultScreen,
        view: &skin_model::ResultView,
        labels: &skin_model::ResultLabels,
        target: render::ResultChartTarget,
        chart: Option<&Arc<crate::chart_images::ChartImages>>,
    ) -> Result<Result<Option<skin_model::chart_image::ChartTable>, String>, RenderError> {
        let table = match chart {
            None => skin_model::chart_image::ChartTable::ABSENT,
            Some(set) => chart_absent(self.write_result_chart(target, set.fitted(), set.id()))?,
        };
        Ok(self
            .prepare_result(skin, state, view, labels)?
            .map(|()| Some(table)))
    }
    fn result_view_ready(
        &mut self,
        state: &mut skin_model::ResultScreen,
    ) -> Option<Result<Result<skin_model::chart_image::ChartTable, String>, RenderError>> {
        let _ = state;
        None
    }
    fn cancel_result_view(&mut self) {}
    #[cfg(all(test, feature = "dev-tools"))]
    fn delay_steps(&mut self, _delay: Option<Duration>) {}
    #[cfg(all(test, feature = "dev-tools"))]
    fn set_slice_clock(&mut self, _clock: Option<Arc<dyn TimeSource>>) {}
    #[cfg(all(test, feature = "dev-tools"))]
    fn refuse_next_step(&mut self) {}
    #[cfg(all(test, feature = "dev-tools"))]
    fn steps_logged(&self) -> (Vec<u64>, usize) {
        (Vec::new(), 0)
    }
    fn install_result_text(&mut self) -> bool {
        false
    }
    fn prepare_result_strip(&mut self, which: usize, lines: &[&str]) -> Result<(), RenderError> {
        let _ = (which, lines);
        Ok(())
    }
    fn use_result_strip(&mut self, which: usize) {
        let _ = which;
    }
    fn build_result(
        &mut self,
        state: &mut skin_model::ResultScreen,
        frame: &skin_model::ResultFrame<'_>,
    ) -> Result<(), BuildError> {
        let _ = (state, frame);
        Err(BuildError::Kind)
    }
    fn submit_result(&mut self) -> Result<FrameTiming, RenderError> {
        self.draw()
    }
    fn decision_rows(&self) -> Option<Result<render::RowPlan, RenderError>> {
        None
    }
    fn write_decision_labels(&mut self, store: &mut render::LabelStore) -> render::FillStep {
        let _ = store;
        render::FillStep::Idle
    }
    fn settle_decision_labels(
        &mut self,
        store: &mut render::LabelStore,
    ) -> Result<render::Settled, RenderError> {
        let _ = store;
        Ok(render::Settled::Pending)
    }
    fn restore_decision_labels(
        &mut self,
        store: &mut render::LabelStore,
        slot: usize,
        staged: render::StagedLabels,
    ) -> Result<(), RenderError> {
        let _ = (store, slot, staged);
        Err(RenderError::LabelRegion { needed: 0, band: 0 })
    }
    fn watch_completion(&self) -> Arc<AtomicBool> {
        Arc::new(AtomicBool::new(true))
    }
    fn device_lost(&self) -> bool {
        false
    }
    fn build_decision(
        &mut self,
        dec: &mut skin_model::DecisionScreen,
        labels: skin_model::DecisionLabels<'_>,
        frame: &skin_model::DecisionFrame<'_>,
    ) -> Result<(), BuildError> {
        let _ = (dec, labels, frame);
        Err(BuildError::Kind)
    }
    fn submit_decision(&mut self) -> Result<FrameTiming, RenderError> {
        self.draw()
    }
    #[cfg(all(test, feature = "dev-tools"))]
    fn decision_fault(&mut self, settle: bool) {
        let _ = settle;
    }
    #[cfg(feature = "dev-tools")]
    fn allocate_in_next_decision(&mut self, refuse: bool) {
        let _ = refuse;
    }

    #[cfg(all(test, feature = "dev-tools"))]
    fn result_quads(&self) -> Option<Vec<skin_model::Quad>> {
        None
    }
    #[cfg(feature = "dev-tools")]
    fn atlas_uploads(&self) -> u64 {
        0
    }
    #[cfg(feature = "dev-tools")]
    fn take_upload_timing(&mut self) -> Option<render::UploadTiming> {
        None
    }
    #[cfg(feature = "dev-tools")]
    fn adapter(&self) -> Option<&render::AdapterInfo> {
        None
    }
    #[cfg(feature = "dev-tools")]
    fn debug_cleared(&self) -> bool {
        false
    }
    #[cfg(all(test, feature = "dev-tools"))]
    fn result_strip(&self) -> usize {
        0
    }
    #[cfg(all(test, feature = "dev-tools"))]
    fn refuse_next_result(&mut self, text: bool) {
        let _ = text;
    }
    fn wait(&self) -> bool;
    fn paced(&self) -> bool;
    fn wait_grant(&mut self, pace: Duration) -> Option<bool> {
        let _ = pace;
        Some(self.wait())
    }
    fn build(&mut self, f: &FrameInput<'_>) -> Result<(), BuildError>;
    fn movie_frame(&mut self, at: i64, chart: crate::movie_frame::ChartAt) {
        let _ = (at, chart);
    }
    fn chart_manifest(&mut self, generation: u64, manifest: crate::bga::Manifest) {
        let _ = (generation, manifest);
    }
    fn bga_generation(&mut self, generation: u64) {
        let _ = generation;
    }
    fn movie_boundary(&mut self) {}
    fn movie_turn(&mut self) {}
    fn abandon(&mut self, request: u64) {
        let _ = request;
    }
    fn begin_play(&mut self) {}
    fn draw(&mut self) -> Result<FrameTiming, RenderError>;
    fn statistics(&self) -> Option<FrameStatistics> {
        None
    }
    fn presentation(&self) -> Option<Presentation> {
        None
    }
    fn text(&mut self, lines: &[&str]) -> Result<bool, RenderError>;
    fn text_frame(&mut self, lines: &[&str]) -> Result<FrameTiming, RenderError> {
        self.text(lines).map(|p| timing_of(shown_or_retry(p)))
    }
    fn end(&mut self, page: &EndPage) -> Result<FrameOutcome, RenderError> {
        let lines: Vec<&str> = page.lines.iter().map(String::as_str).collect();
        self.text(&lines).map(shown_or_retry)
    }
    fn menu(&mut self, page: &MenuPage, changed: bool) -> Result<FrameTiming, RenderError> {
        let _ = (page, changed);
        Ok(FrameTiming {
            cpu: Duration::ZERO,
            sprites: 0,
            dropped: 0,
            outcome: render::FrameOutcome::Shown,
            present_count: None,
            movies: [false; skin_model::movie::SLOTS],
        })
    }
    fn selection(
        &mut self,
        update: &SelectionUpdate,
        logic: Option<&mut SelectionLogic>,
        changed: bool,
        now: TimeUs,
        app: skin_model::AppReadouts,
    ) -> Result<SelectionDrawn, RenderError> {
        let _ = (logic, now, app);
        self.menu(&update.page, changed)
            .map(|timing| SelectionDrawn {
                timing,
                refused: None,
                skinned: false,
            })
    }
    #[cfg(all(test, feature = "dev-tools"))]
    fn selection_requests(&self) -> (Vec<String>, usize) {
        (Vec::new(), 0)
    }
    #[cfg(all(test, feature = "dev-tools"))]
    fn selection_strip(&self) -> (Vec<String>, bool) {
        (Vec::new(), false)
    }
    #[cfg(all(test, feature = "dev-tools"))]
    fn selection_quads(&self) -> Option<Vec<skin_model::Quad>> {
        None
    }
    #[cfg(all(test, feature = "dev-tools"))]
    fn selection_observations(&self) -> Option<Vec<skin_model::ElementObservation>> {
        None
    }
    #[cfg(all(test, feature = "dev-tools"))]
    fn selection_views(&self) -> u64 {
        0
    }
    #[cfg(all(test, feature = "dev-tools"))]
    fn selection_layouts(&self) -> [u64; 2] {
        [0, 0]
    }
    fn begin_selection_prefetch(
        &mut self,
        update: &SelectionUpdate,
        logic: &mut SelectionLogic,
    ) -> bool {
        let _ = (update, logic);
        false
    }
    fn selection_prefetch_ready(&self) -> bool {
        false
    }
    fn selection_prefetch_lost(&self) -> bool {
        false
    }
    fn adopt_selection_prefetch(
        &mut self,
        update: &SelectionUpdate,
        logic: &mut SelectionLogic,
    ) -> bool {
        let _ = (update, logic);
        false
    }
    fn cancel_selection_prefetch(&mut self) {}
    fn loading(
        &mut self,
        page: &MenuPage,
        update: Option<&LoadingUpdate>,
        changed: bool,
        frame: &LoadingFrame<'_>,
    ) -> Result<Result<FrameTiming, BuildError>, RenderError> {
        let _ = (update, frame);
        self.menu(page, changed).map(Ok)
    }
    fn loading_staged(
        &mut self,
        page: &MenuPage,
        update: Option<&LoadingUpdate>,
        changed: bool,
        frame: &LoadingFrame<'_>,
        token: PreparedToken,
    ) -> Result<Result<FrameTiming, BuildError>, RenderError> {
        let _ = token;
        self.loading(page, update, changed, frame)
    }
    fn loading_text(
        &mut self,
        lifetime: u64,
        revision: u64,
        chart: &Arc<crate::loading_text::ChosenChart>,
        on: Option<PreparedToken>,
    ) {
        let _ = (lifetime, revision, chart, on);
    }
    fn text_settled(
        &self,
        lifetime: u64,
        revision: Option<u64>,
        on: Option<PreparedToken>,
    ) -> bool {
        let _ = (lifetime, revision, on);
        true
    }
    fn staged_token(&self) -> Option<PreparedToken> {
        None
    }
    fn staged_any(&self) -> Option<PreparedToken> {
        self.staged_token()
    }
    fn staged_drawable(&self) -> Option<PreparedToken> {
        self.staged_token()
    }
    fn stage_early(
        &mut self,
        bundle: &Arc<SkinBundle>,
        request: u64,
    ) -> Result<Option<PreparedToken>, RenderError> {
        let _ = (bundle, request);
        Err(RenderError::Skin(render::SkinError {
            reason: "this screen draws no declarative skin".to_owned(),
        }))
    }
    fn early_room(&self, bundle: &Arc<SkinBundle>) -> render::EarlyRoom {
        let _ = bundle;
        render::EarlyRoom::Fits
    }
    fn release_result_deferred(&mut self, bundle: &SkinBundle) -> Result<(), RenderError> {
        let _ = bundle;
        Ok(())
    }
    fn adopt_attempt(
        &mut self,
        early: u64,
        request: u64,
        a: &AttemptInput<'_>,
    ) -> Result<bool, RenderError> {
        let _ = (early, request, a);
        Ok(false)
    }
    fn pending_loading(
        &mut self,
        page: &MenuPage,
        changed: bool,
    ) -> Result<FrameTiming, RenderError> {
        self.menu(page, changed)
    }
    fn splash(&mut self, alpha: u8, step: &str) -> Option<Result<FrameOutcome, RenderError>> {
        let _ = (alpha, step);
        None
    }
    fn resize(&mut self, width: u32, height: u32) {
        let _ = (width, height);
    }
    fn target(&self) -> [u32; 2] {
        [1_920, 1_080]
    }
    fn atlas_limits(&self) -> Option<skin_model::AtlasLimits> {
        None
    }
    fn minimized(&self) -> bool {
        false
    }
    #[cfg(feature = "dev-tools")]
    fn read_back(&self) -> Option<(u32, u32, Vec<u8>)>;
    #[cfg(feature = "dev-tools")]
    fn present_stamps(&self) -> Option<render::PresentStamps> {
        None
    }

    #[cfg(feature = "dev-tools")]
    fn display_list(&self) -> Option<skin_model::DisplayList> {
        None
    }
}

#[derive(Debug)]
pub struct Extent {
    size: AtomicU64,
    queued: AtomicBool,
    notices: AtomicU64,
    refresh_mhz: AtomicU32,
    wake: Mutex<Option<Sender<RenderMsg>>>,
    #[cfg(test)]
    counting: TestGate,
}

const UNKNOWN: u64 = u64::MAX;

impl Default for Extent {
    fn default() -> Self {
        Self {
            size: AtomicU64::new(UNKNOWN),
            queued: AtomicBool::new(false),
            notices: AtomicU64::new(0),
            refresh_mhz: AtomicU32::new(0),
            wake: Mutex::new(None),
            #[cfg(test)]
            counting: TestGate::default(),
        }
    }
}

impl Extent {
    pub fn publish(&self, width: u32, height: u32) {
        let packed = (u64::from(width) << 32) | u64::from(height);
        self.size.store(packed, Ordering::Release);
        #[cfg(test)]
        self.counting.pass();
        self.notices.fetch_add(1, Ordering::Release);
        let wake = self.wake.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(tx) = wake.as_ref()
            && !self.queued.swap(true, Ordering::AcqRel)
        {
            let _ = tx.send(RenderMsg::Resize);
        }
    }

    pub fn publish_rate(&self, mhz: u32) -> u32 {
        self.refresh_mhz.swap(mhz, Ordering::AcqRel)
    }

    pub(crate) fn rate_mhz(&self) -> u32 {
        self.refresh_mhz.load(Ordering::Acquire)
    }

    fn acknowledge(&self) {
        self.queued.swap(false, Ordering::AcqRel);
    }

    fn notices(&self) -> u64 {
        self.notices.load(Ordering::Acquire)
    }

    pub(crate) fn latest(&self) -> Option<(u32, u32)> {
        let packed = self.size.load(Ordering::Acquire);
        #[expect(
            clippy::cast_possible_truncation,
            reason = "each half holds one u32 side"
        )]
        let size = ((packed >> 32) as u32, packed as u32);
        (packed != UNKNOWN).then_some(size)
    }
}

pub type MakeScreen = Box<
    dyn FnMut(&mut Option<crate::menu_screen::PageFont>) -> Result<Box<dyn Screen>, RenderError>
        + Send,
>;

#[derive(Debug, thiserror::Error)]
pub enum ScreenError {
    #[error(transparent)]
    Render(#[from] RenderError),
    #[error("the render thread cannot start")]
    Spawn(#[source] std::io::Error),
    #[error("the render thread ended")]
    Ended,
    #[error("the render thread ended while starting")]
    EndedWhileStarting,
    #[error("the render thread panicked while starting: {0}")]
    PanickedWhileStarting(String),
    #[error("the render thread did not build its first screen in time")]
    NoStart,
    #[error("the window closed while the render thread was starting")]
    Cancelled,
    #[error(transparent)]
    LeftRunning(Box<ScreenError>),
    #[error("the window was not shown: {0}")]
    NotShown(String),
    #[error("the render thread did not answer")]
    NoAnswer,
    #[error("the screen failed before the play opened")]
    Lost,
    #[error("the play skin refused its loading frame")]
    LoadingRefused(#[source] BuildError),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LoadingEnd {
    Ready,
    Lost,
    Refused(BuildError),
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct EndPage {
    pub lines: Vec<String>,
    pub graphs: Option<Arc<ResultGraphs>>,
    #[cfg(feature = "dev-tools")]
    pub id: Option<crate::measure::ResultId>,
}

pub(crate) fn refusal(reason: impl Into<String>) -> Preparation {
    Preparation::Refused(PreparationRefusal {
        location: None,
        reason: reason.into(),
    })
}

#[derive(Debug)]
pub enum AttemptSkin {
    InUse,
    Specialized(Arc<SkinBundle>),
}

#[derive(Debug)]
pub enum AttemptPart {
    Early { falls_back: bool },
    Full(Box<AttemptContext>),
    Outro(Box<AttemptContext>),
}

#[derive(Debug)]
pub enum Selected {
    Skin(Option<Arc<SkinBundle>>, ScriptSlot),
    Pending,
    Pages(Arc<PackedPages>),
}

pub enum RenderMsg {
    Presentation(Box<game::adjustment::PresentationReader>),
    Tuning(Arc<LiveTuning>),
    Pointer(Arc<crate::pointer::PointerShared>),
    Prepare(mpsc::SyncSender<Result<(), RenderError>>),
    PrepareAttempt {
        request: u64,
        lifetime: Option<u64>,
        attempt: AttemptPart,
        skin: AttemptSkin,
        reply: mpsc::SyncSender<Result<Answered, RenderError>>,
        adopts: Option<u64>,
    },
    Ready {
        request: u64,
        epoch: u64,
        reply: mpsc::SyncSender<ReadyAnswer>,
    },
    Load {
        chart: Arc<Chart>,
        section: Option<Section>,
        rearranged: bool,
        reply: mpsc::SyncSender<Result<(), RenderError>>,
    },
    Commit {
        request: u64,
        reply: mpsc::SyncSender<Result<Declared, CommitError>>,
    },
    Discard(u64),
    Abandon(u64),
    ChartImages {
        generation: u64,
        request: Option<u64>,
        set: Option<Arc<crate::chart_images::ChartImages>>,
        reply: mpsc::SyncSender<crate::chart_images::Ack>,
    },
    Bga {
        generation: u64,
        msg: crate::bga::BgaMsg,
    },
    PoolWrite(Box<PoolWrite>),
    Select {
        request: u64,
        kind: ScreenKind,
        skin: Selected,
        reply: mpsc::SyncSender<Result<Preparation, RenderError>>,
    },
    ResultPages {
        ticket: u64,
        pages: Arc<PackedPages>,
        reply: mpsc::SyncSender<PagesAnswer>,
    },
    Menu(Box<MenuPage>),
    Decision {
        page: Box<MenuPage>,
        shown: Option<crate::decision_side::ShownDecision>,
    },
    DecisionFade {
        lifetime: u64,
        from: Option<TimeUs>,
        at: TimeUs,
        end: TimeUs,
    },
    PracticePage(Box<MenuPage>),
    ParkScripts(mpsc::SyncSender<()>),
    #[cfg(test)]
    Fence(mpsc::SyncSender<()>),
    #[cfg(test)]
    ModeProbe(mpsc::SyncSender<String>),
    #[cfg(all(test, feature = "dev-tools"))]
    Panic,
    #[cfg(all(test, feature = "dev-tools"))]
    FramesProbe(mpsc::SyncSender<crate::dev::FramesProbe>),
    SelectionChanged,
    SelectionPrefetch,
    ResultChanged,
    HoldResult {
        number: u64,
        from: TimeUs,
        until: Option<TimeUs>,
    },
    FadeSkipped {
        number: u64,
        at: TimeUs,
    },
    Loading(u64),
    ArmReveal {
        lifetime: u64,
        at: TimeUs,
        built_in: TimeUs,
    },
    EndLoading {
        lifetime: u64,
        origin: Option<TimeUs>,
        reply: mpsc::SyncSender<LoadingEnd>,
    },
    PauseLoading {
        lifetime: u64,
        origin: Option<TimeUs>,
        reply: mpsc::SyncSender<LoadingEnd>,
    },
    ResumeLoading(u64),
    ClearLoading {
        origin: TimeUs,
    },
    Play {
        side: RenderSide,
        measure: Box<PlayMeasure>,
        state_origin: TimeUs,
    },
    PlayState(game::PlayState),
    Turntable {
        number: u64,
        pause: bool,
    },
    Finish {
        end: TimeUs,
        reply: mpsc::SyncSender<Option<Figures>>,
    },
    Resize,
    Follow(Arc<Extent>),
    End,
    Cutoff,
    Exit,
}

pub struct PoolWrite {
    pub generation: u64,
    pub slot: u16,
    pub fits: Arc<crate::chart_images::ChartImages>,
    pub reply: mpsc::SyncSender<Result<(), render::PoolWriteError>>,
}

impl PoolWrite {
    fn answer(self, outcome: Result<(), render::PoolWriteError>) {
        let _ = self.reply.try_send(outcome);
    }
}

#[derive(Clone, Debug)]
pub struct View {
    pub effects: usize,
}

const LOAD_TIMEOUT: Duration = Duration::from_secs(30);

const CANCEL_POLL: Duration = Duration::from_millis(10);

const EXIT_TIMEOUT: Duration = Duration::from_secs(5);

pub const STARTUP_TIMEOUT: Duration = LOAD_TIMEOUT;

pub(crate) const STARTUP_BUILDS: u32 = 3;

pub(crate) const STARTUP_RETRY: Duration = Duration::from_millis(250);

const FINISH_TIMEOUT: Duration = Duration::from_secs(60);

pub trait FrameSink: Send {
    fn frame(&mut self, screen: &dyn Screen, drawn: &Drawn<'_>);

    #[cfg(feature = "dev-tools")]
    fn finish(&mut self) {}

    #[cfg(feature = "dev-tools")]
    fn decision_left(&mut self, record: &crate::measure::DecisionRecord) {
        let _ = record;
    }

    #[cfg(feature = "dev-tools")]
    fn play_began(&mut self, origin: TimeUs) {
        let _ = origin;
    }

    #[cfg(feature = "dev-tools")]
    fn play_ended(&mut self, at: TimeUs) {
        let _ = at;
    }

    #[cfg(feature = "dev-tools")]
    fn result_taken(&mut self, at: TimeUs) {
        let _ = at;
    }

    #[cfg(feature = "dev-tools")]
    fn result_hold(&mut self, hold: crate::measure::HoldStamp) {
        let _ = hold;
    }

    #[cfg(feature = "dev-tools")]
    fn hold_lost(&mut self, hold: crate::measure::HoldStamp) {
        let _ = hold;
    }
}

pub struct NoFrames;

impl FrameSink for NoFrames {
    fn frame(&mut self, _screen: &dyn Screen, _drawn: &Drawn<'_>) {}
}

#[cfg(feature = "dev-tools")]
pub const SELECTION_CHART_ENV: &str = "TAPESTRY_DEV_SELECTION_CHART";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct ChartTargets {
    staged: Option<u64>,
    committed: Option<skin_model::chart_image::ChartKey>,
    pool: Option<render::PoolLayout>,
}

impl Shared {
    fn end_launch(&self, at: TimeUs) -> bool {
        self.launch_end
            .compare_exchange(i64::MIN, at.0, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
    }

    fn chart_now(&self, generation: u64) -> crate::chart_images::ChartNow {
        let t = *self
            .chart_targets
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        crate::chart_images::ChartNow {
            generation,
            staged: t.staged,
            committed: t.committed,
        }
    }

    fn pool_now(&self) -> (Option<render::PoolLayout>, u64) {
        let pool = self
            .chart_targets
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .pool;
        (pool, self.selection_displayed.load(Ordering::SeqCst))
    }
}

#[derive(Default)]
struct GameWake(Mutex<Option<Arc<dyn Fn() + Send + Sync>>>);

impl GameWake {
    fn wake(&self) -> bool {
        let wake = self
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        wake.map(|w| w()).is_some()
    }
}

mod cutoff {
    pub const RUNNING: u32 = 0;
    pub const WAITING: u32 = 1;
    pub const CUT_OFF: u32 = 2;
    pub const LOST: u32 = 3;
    pub const PHASE: u32 = 3;
    pub const ASKED: u32 = 4;
    pub const COUNT_SHIFT: u32 = 8;

    pub const fn with(word: u32, phase: u32, count: u32) -> u32 {
        (word & ASKED) | phase | (count << COUNT_SHIFT)
    }
}

mod reveal {
    pub const NONE: u64 = 0;
    pub const ARMED: u64 = 1;
    pub const REVEALED: u64 = 2;
    pub const REFUSED: u64 = 3;
    pub const CLOSED: u64 = 4;
    pub const SHIFT: u32 = 3;

    pub const fn word(lifetime: u64, state: u64) -> u64 {
        (lifetime << SHIFT) | state
    }

    pub const fn lifetime(word: u64) -> u64 {
        word >> SHIFT
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AtStep {
    Revealed,
    Refused,
    Pending,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct RevealArm {
    lifetime: u64,
    at: TimeUs,
    built_in: TimeUs,
    result: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CutoffPhase {
    Running,
    Waiting,
    CutOff,
    Lost,
}

impl std::fmt::Debug for GameWake {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("GameWake")
    }
}

#[derive(Debug)]
struct Shared {
    failed: AtomicBool,
    replay_slots: AtomicU32,
    cause: Mutex<Option<crate::render_report::Line>>,
    recovery: Mutex<Recovery>,
    chart_generation: Arc<AtomicU64>,
    bga_generation: Arc<AtomicU64>,
    selection_displayed: AtomicU64,
    chart_targets: Mutex<ChartTargets>,
    #[cfg(test)]
    chart_hold: AtomicBool,
    #[cfg(test)]
    bga_hold: AtomicBool,
    first_frame: AtomicI64,
    end_page: Mutex<EndSlot>,
    #[cfg(feature = "dev-tools")]
    end_drawn: AtomicU64,
    #[cfg(feature = "dev-tools")]
    selection_drawn: AtomicU64,
    #[cfg(feature = "dev-tools")]
    loading_drawn: AtomicU64,
    loading: Mutex<LoadingSlot>,
    loading_ack: Mutex<LoadingAck>,
    #[cfg(test)]
    loading_ack_hold: [AtomicBool; 2],
    #[cfg(test)]
    loading_ack_pass: std::sync::atomic::AtomicU32,
    #[cfg(test)]
    loading_acked: AtomicU64,
    #[cfg(test)]
    decisions_sent: AtomicU64,
    #[cfg(test)]
    chart_rebuilds: AtomicU64,
    #[cfg(test)]
    prepares: AtomicU64,
    #[cfg(test)]
    loading_end_gate: Arc<TestGate>,
    #[cfg(test)]
    epochs: [AtomicU64; 2],
    #[cfg(test)]
    attempt_scratch: Mutex<Vec<usize>>,
    producer: Mutex<Option<LifetimeState>>,
    commits: Mutex<Commits>,
    #[cfg(test)]
    between: AtomicU32,
    pages: Mutex<PageMarks>,
    #[cfg(test)]
    commit_timed_out: AtomicBool,
    #[cfg(test)]
    hold_declaration: AtomicBool,
    #[cfg(test)]
    hold_receipt: AtomicBool,
    #[cfg(test)]
    declaration_held: AtomicBool,
    #[cfg(test)]
    declaration_expired: AtomicBool,
    packing: Mutex<Option<(skin_model::AtlasLimits, [u32; 2])>>,
    selection: Mutex<SelectionSlot>,
    selection_prefetch: Mutex<Option<PrefetchRequest>>,
    #[cfg(test)]
    prefetch_ready: AtomicU64,
    #[cfg(test)]
    prefetch_taken: AtomicU64,
    selection_refused: Mutex<Option<String>>,
    labels: Arc<Mutex<render::LabelBook>>,
    prepared: Arc<crate::decision_side::PreparedStrings>,
    decision_takeover: Mutex<Option<game::DecisionTakeover>>,
    decision_refused: Mutex<Option<String>>,
    #[cfg(feature = "dev-tools")]
    decision_skin: Mutex<DecisionSkin>,
    game_wake: GameWake,
    #[cfg(test)]
    takeovers_woken: AtomicU64,
    cutoff: AtomicU32,
    reveal: AtomicU64,
    reveal_cancel: Mutex<Option<(u64, skin_beatoraja::Cancel)>>,
    reveal_latest: AtomicI64,
    #[cfg(test)]
    reveal_paused: AtomicBool,
    #[cfg(test)]
    after_reveal_cas: RevealHook,
    #[cfg(test)]
    after_arm: RevealHook,
    #[cfg(test)]
    bound_cas: [RevealHook; 2],
    #[cfg(all(test, feature = "dev-tools"))]
    staged_requests: Mutex<Vec<u64>>,
    #[cfg(test)]
    reveal_eligible: AtomicU64,
    #[cfg(test)]
    cutoffs_woken: AtomicU64,
    #[cfg(test)]
    reports_woken: AtomicU64,
    #[cfg(test)]
    reports_published: AtomicU64,
    #[cfg(test)]
    bga_ops_held: AtomicU64,
    #[cfg(test)]
    releases_read: AtomicU64,
    #[cfg(test)]
    worker_gate: Arc<TestGate>,
    #[cfg(test)]
    handoff_seed: Mutex<Option<(ScreenKind, Arc<PackedPages>)>>,
    #[cfg(test)]
    heavy_record: Mutex<Vec<HeavyRec>>,
    #[cfg(test)]
    refilling_frames: AtomicU64,
    #[cfg(all(test, feature = "dev-tools"))]
    boundary_allocations: AtomicU64,
    #[cfg(all(test, feature = "dev-tools"))]
    boundary_control: AtomicBool,
    #[cfg(all(test, feature = "dev-tools"))]
    control_allocations: AtomicU64,
    #[cfg(test)]
    decision_sent: Mutex<Option<crate::decision_side::ShownDecision>>,
    #[cfg(test)]
    decision_gate: Arc<TestGate>,
    #[cfg(all(test, feature = "dev-tools"))]
    decision_faults: Mutex<Option<crate::dev::DecisionFaults>>,
    #[cfg(all(test, feature = "dev-tools"))]
    decision_faults_fired: AtomicU64,
    #[cfg(all(test, feature = "dev-tools"))]
    decision_cleanup_gate: Arc<TestGate>,
    #[cfg(test)]
    label_gate: Arc<TestGate>,
    #[cfg(all(test, feature = "dev-tools"))]
    ready_gate: Arc<TestGate>,
    #[cfg(all(test, feature = "dev-tools"))]
    ready_checks: AtomicU64,
    #[cfg(test)]
    takeover_gate: TestGate,
    #[cfg(test)]
    takeover_acks: Arc<TakeoverAcks>,
    #[cfg(test)]
    notice_gate: TestGate,
    #[cfg(test)]
    launch_elapsed: Mutex<Option<Duration>>,
    launch_step: Mutex<String>,
    launch_end: AtomicI64,
    result: Mutex<ResultSlot>,
    barrier: Mutex<ResultBarrier>,
    result_entries: ResultEntries,
    result_status: Mutex<ResultReport>,
    early_refusal: crate::play::early::RenderRefusal,
    early_fallback: crate::play::early::RenderRefusal,
    #[cfg(test)]
    result_frame_hold: [AtomicBool; 2],
    #[cfg(test)]
    result_commit_hold: [AtomicBool; 2],
    #[cfg(test)]
    after_acknowledged_read: AckReadHook,
    #[cfg(test)]
    play_frame_hold: [AtomicBool; 2],
    #[cfg(all(test, feature = "dev-tools"))]
    result_runtime_timers: Mutex<Vec<(TimeUs, Option<i32>)>>,
    #[cfg(test)]
    selection_stall: AtomicBool,
    #[cfg(test)]
    result_stall: AtomicBool,
    #[cfg(test)]
    hold_bound: AtomicI64,
    #[cfg(test)]
    held: [AtomicU64; 2],
    #[cfg(test)]
    bitmap_frames: AtomicU64,
    #[cfg(test)]
    result_staging_paused: AtomicBool,
    #[cfg(all(test, feature = "dev-tools"))]
    step_delay_us: AtomicU64,
    #[cfg(all(test, feature = "dev-tools"))]
    slice_clock: SliceClockSlot,
    #[cfg(test)]
    creation_hook: [AtomicI64; 2],
    #[cfg(test)]
    creation_pass: AtomicU64,
    #[cfg(all(test, feature = "dev-tools"))]
    refuse_step: AtomicBool,
    #[cfg(all(test, feature = "dev-tools"))]
    step_records: Mutex<Vec<StepRecord>>,
    #[cfg(all(test, feature = "dev-tools"))]
    slices: (AtomicBool, Mutex<Vec<(u64, Duration)>>),
    #[cfg(all(test, feature = "dev-tools"))]
    messages: AtomicU64,
    #[cfg(all(test, feature = "dev-tools"))]
    withdrawals: Mutex<Vec<Withdrawal>>,
    #[cfg(all(test, feature = "dev-tools"))]
    select_reports: Mutex<Vec<usize>>,
    #[cfg(all(test, feature = "dev-tools"))]
    stagings_ended: AtomicU64,
    #[cfg(all(test, feature = "dev-tools"))]
    result_commits: AtomicU64,
    #[cfg(all(test, feature = "dev-tools"))]
    destruction_held: AtomicBool,
    #[cfg(all(test, feature = "dev-tools"))]
    after_pacing: PacingHook,
    #[cfg(all(test, feature = "dev-tools"))]
    held_allocations: AtomicU64,
    #[cfg(test)]
    frame_gates: [TestGate; 3],
    #[cfg(test)]
    hold_elapsed: AtomicI64,
    #[cfg(test)]
    reveal_clock: AtomicI64,
    #[cfg(test)]
    write_clock_step: AtomicI64,
    #[cfg(test)]
    passes: AtomicU64,
    #[cfg(test)]
    waits: [AtomicU64; 4],
    #[cfg(test)]
    staged_pass: AtomicU64,
    #[cfg(test)]
    answered_pass: AtomicU64,
    #[cfg(test)]
    attempt_waits: [[AtomicU64; 4]; 4],
    #[cfg(test)]
    first_shown: Mutex<Option<(u64, TimeUs)>>,
    #[cfg(test)]
    answer_gate: TestGate,
    #[cfg(test)]
    clock_paced: AtomicU64,
    #[cfg(test)]
    pacing: Mutex<Vec<Pace>>,
    #[cfg(test)]
    stamps: [AtomicU64; 2],
}

impl Shared {
    fn new() -> Self {
        Self {
            failed: AtomicBool::new(false),
            replay_slots: AtomicU32::new(0),
            cause: Mutex::new(None),
            recovery: Mutex::new(Recovery::Idle),
            chart_generation: Arc::default(),
            bga_generation: Arc::default(),
            selection_displayed: AtomicU64::new(0),
            chart_targets: Mutex::new(ChartTargets::default()),
            #[cfg(test)]
            chart_hold: AtomicBool::new(false),
            #[cfg(test)]
            bga_hold: AtomicBool::new(false),
            first_frame: AtomicI64::new(i64::MIN),
            end_page: Mutex::new(EndSlot::default()),
            #[cfg(feature = "dev-tools")]
            end_drawn: AtomicU64::new(0),
            #[cfg(feature = "dev-tools")]
            selection_drawn: AtomicU64::new(0),
            #[cfg(feature = "dev-tools")]
            loading_drawn: AtomicU64::new(0),
            loading: Mutex::new(LoadingSlot::default()),
            loading_ack: Mutex::new(LoadingAck::default()),
            #[cfg(test)]
            loading_ack_hold: [AtomicBool::new(false), AtomicBool::new(false)],
            #[cfg(test)]
            loading_ack_pass: std::sync::atomic::AtomicU32::new(0),
            #[cfg(test)]
            loading_acked: AtomicU64::new(0),
            #[cfg(test)]
            decisions_sent: AtomicU64::new(0),
            #[cfg(test)]
            chart_rebuilds: AtomicU64::new(0),
            #[cfg(test)]
            prepares: AtomicU64::new(0),
            #[cfg(test)]
            loading_end_gate: Arc::default(),
            #[cfg(test)]
            epochs: [AtomicU64::new(0), AtomicU64::new(0)],
            #[cfg(test)]
            attempt_scratch: Mutex::default(),
            producer: Mutex::new(None),
            commits: Mutex::new(Commits::default()),
            #[cfg(test)]
            between: AtomicU32::new(0),
            pages: Mutex::new(PageMarks::default()),
            #[cfg(test)]
            commit_timed_out: AtomicBool::new(false),
            #[cfg(test)]
            hold_declaration: AtomicBool::new(false),
            #[cfg(test)]
            hold_receipt: AtomicBool::new(false),
            #[cfg(test)]
            declaration_held: AtomicBool::new(false),
            #[cfg(test)]
            declaration_expired: AtomicBool::new(false),
            packing: Mutex::new(None),
            selection: Mutex::new(SelectionSlot::default()),
            selection_prefetch: Mutex::new(None),
            #[cfg(test)]
            prefetch_ready: AtomicU64::new(0),
            #[cfg(test)]
            prefetch_taken: AtomicU64::new(0),
            selection_refused: Mutex::new(None),
            labels: render::LabelBook::shared([1_920, 1_080]),
            prepared: Arc::default(),
            decision_takeover: Mutex::new(None),
            decision_refused: Mutex::new(None),
            #[cfg(feature = "dev-tools")]
            decision_skin: Mutex::new(DecisionSkin::None),
            game_wake: GameWake::default(),
            #[cfg(test)]
            takeovers_woken: AtomicU64::new(0),
            cutoff: AtomicU32::new(cutoff::RUNNING),
            reveal: AtomicU64::new(reveal::NONE),
            reveal_cancel: Mutex::new(None),
            reveal_latest: AtomicI64::new(i64::MAX),
            #[cfg(test)]
            reveal_paused: AtomicBool::new(false),
            #[cfg(test)]
            after_reveal_cas: RevealHook::default(),
            #[cfg(test)]
            after_arm: RevealHook::default(),
            #[cfg(test)]
            bound_cas: [RevealHook::default(), RevealHook::default()],
            #[cfg(all(test, feature = "dev-tools"))]
            staged_requests: Mutex::new(Vec::new()),
            #[cfg(test)]
            reveal_eligible: AtomicU64::new(0),
            #[cfg(test)]
            cutoffs_woken: AtomicU64::new(0),
            #[cfg(test)]
            reports_woken: AtomicU64::new(0),
            #[cfg(test)]
            reports_published: AtomicU64::new(0),
            #[cfg(test)]
            bga_ops_held: AtomicU64::new(0),
            #[cfg(test)]
            releases_read: AtomicU64::new(0),
            #[cfg(test)]
            worker_gate: Arc::default(),
            #[cfg(test)]
            handoff_seed: Mutex::new(None),
            #[cfg(test)]
            heavy_record: Mutex::new(Vec::new()),
            #[cfg(test)]
            refilling_frames: AtomicU64::new(0),
            #[cfg(all(test, feature = "dev-tools"))]
            boundary_allocations: AtomicU64::new(0),
            #[cfg(all(test, feature = "dev-tools"))]
            boundary_control: AtomicBool::new(false),
            #[cfg(all(test, feature = "dev-tools"))]
            control_allocations: AtomicU64::new(0),
            #[cfg(test)]
            decision_sent: Mutex::new(None),
            #[cfg(test)]
            decision_gate: Arc::default(),
            #[cfg(all(test, feature = "dev-tools"))]
            decision_faults: Mutex::new(None),
            #[cfg(all(test, feature = "dev-tools"))]
            decision_faults_fired: AtomicU64::new(0),
            #[cfg(all(test, feature = "dev-tools"))]
            decision_cleanup_gate: Arc::default(),
            #[cfg(test)]
            label_gate: Arc::default(),
            #[cfg(all(test, feature = "dev-tools"))]
            ready_gate: Arc::default(),
            #[cfg(all(test, feature = "dev-tools"))]
            ready_checks: AtomicU64::new(0),
            #[cfg(test)]
            takeover_gate: TestGate::default(),
            #[cfg(test)]
            takeover_acks: Arc::default(),
            #[cfg(test)]
            notice_gate: TestGate::default(),
            #[cfg(test)]
            launch_elapsed: Mutex::new(None),
            launch_step: Mutex::new(String::new()),
            launch_end: AtomicI64::new(i64::MIN),
            result: Mutex::new(ResultSlot::default()),
            barrier: Mutex::new(ResultBarrier::default()),
            result_entries: ResultEntries::default(),
            result_status: Mutex::new(ResultReport::default()),
            early_refusal: Arc::default(),
            early_fallback: Arc::default(),
            #[cfg(test)]
            result_frame_hold: [AtomicBool::new(false), AtomicBool::new(false)],
            #[cfg(test)]
            result_commit_hold: [AtomicBool::new(false), AtomicBool::new(false)],
            #[cfg(test)]
            after_acknowledged_read: AckReadHook::default(),
            #[cfg(test)]
            play_frame_hold: [AtomicBool::new(false), AtomicBool::new(false)],
            #[cfg(all(test, feature = "dev-tools"))]
            result_runtime_timers: Mutex::new(Vec::new()),
            #[cfg(test)]
            selection_stall: AtomicBool::new(false),
            #[cfg(test)]
            result_stall: AtomicBool::new(false),
            #[cfg(test)]
            hold_bound: AtomicI64::new(FIRST_FRAME_HOLD.0),
            #[cfg(test)]
            held: [AtomicU64::new(0), AtomicU64::new(0)],
            #[cfg(test)]
            bitmap_frames: AtomicU64::new(0),
            #[cfg(test)]
            result_staging_paused: AtomicBool::new(false),
            #[cfg(all(test, feature = "dev-tools"))]
            step_delay_us: AtomicU64::new(0),
            #[cfg(all(test, feature = "dev-tools"))]
            slice_clock: SliceClockSlot::default(),
            #[cfg(test)]
            creation_hook: [AtomicI64::new(0), AtomicI64::new(i64::MIN)],
            #[cfg(test)]
            creation_pass: AtomicU64::new(0),
            #[cfg(all(test, feature = "dev-tools"))]
            refuse_step: AtomicBool::new(false),
            #[cfg(all(test, feature = "dev-tools"))]
            step_records: Mutex::new(Vec::new()),
            #[cfg(all(test, feature = "dev-tools"))]
            slices: (AtomicBool::new(false), Mutex::new(Vec::new())),
            #[cfg(all(test, feature = "dev-tools"))]
            messages: AtomicU64::new(0),
            #[cfg(all(test, feature = "dev-tools"))]
            withdrawals: Mutex::new(Vec::new()),
            #[cfg(all(test, feature = "dev-tools"))]
            select_reports: Mutex::new(Vec::new()),
            #[cfg(all(test, feature = "dev-tools"))]
            stagings_ended: AtomicU64::new(0),
            #[cfg(all(test, feature = "dev-tools"))]
            result_commits: AtomicU64::new(0),
            #[cfg(all(test, feature = "dev-tools"))]
            destruction_held: AtomicBool::new(false),
            #[cfg(all(test, feature = "dev-tools"))]
            after_pacing: PacingHook::default(),
            #[cfg(all(test, feature = "dev-tools"))]
            held_allocations: AtomicU64::new(0),
            #[cfg(test)]
            frame_gates: Default::default(),
            #[cfg(test)]
            hold_elapsed: AtomicI64::new(i64::MIN),
            #[cfg(test)]
            reveal_clock: AtomicI64::new(i64::MIN),
            #[cfg(test)]
            write_clock_step: AtomicI64::new(0),
            #[cfg(test)]
            passes: AtomicU64::new(0),
            #[cfg(test)]
            waits: Default::default(),
            #[cfg(test)]
            staged_pass: AtomicU64::new(0),
            #[cfg(test)]
            answered_pass: AtomicU64::new(0),
            #[cfg(test)]
            attempt_waits: Default::default(),
            #[cfg(test)]
            first_shown: Mutex::new(None),
            #[cfg(test)]
            answer_gate: TestGate::default(),
            #[cfg(test)]
            clock_paced: AtomicU64::new(0),
            #[cfg(test)]
            pacing: Mutex::new(Vec::new()),
            #[cfg(test)]
            stamps: [AtomicU64::new(0), AtomicU64::new(0)],
        }
    }

    fn presented_loading(
        &self,
        lifetime: u64,
        loadend: Option<Option<TimeUs>>,
        now: impl FnOnce() -> TimeUs,
    ) {
        #[cfg(test)]
        {
            let [held, waiting] = &self.loading_ack_hold;
            if held.load(Ordering::SeqCst) {
                waiting.store(true, Ordering::SeqCst);
                while held.load(Ordering::SeqCst)
                    && self
                        .loading_ack_pass
                        .try_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1))
                        .is_err()
                {
                    std::thread::sleep(Duration::from_millis(1));
                }
                waiting.store(false, Ordering::SeqCst);
            }
        }
        {
            let mut ack = self
                .loading_ack
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            ack.declare(lifetime, loadend);
            if ack.first.is_none_or(|(l, _)| l != lifetime) {
                ack.first = Some((lifetime, now()));
            }
        }
        #[cfg(test)]
        self.loading_acked.fetch_add(1, Ordering::SeqCst);
    }

    fn committed_loading(&self, lifetime: u64, loadend: Option<TimeUs>) {
        self.loading_ack
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .declare(lifetime, Some(loadend));
    }

    fn current_lifetime(&self) -> Option<u64> {
        let producer = self.producer();
        let current = self.loading_slot().lifetime;
        producer
            .as_ref()
            .filter(|s| s.lifetime() == current)
            .map(LifetimeState::lifetime)
    }

    fn refused_loading(&self, lifetime: u64, why: BuildError) {
        self.loading_ack
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .refused = Some((lifetime, why));
    }

    fn loading_ack(&self) -> LoadingAck {
        *self
            .loading_ack
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    #[cfg(test)]
    fn hold_result_frame(&self) {
        Self::hold_frame(&self.result_frame_hold);
    }

    #[cfg(test)]
    fn hold_play_frame(&self) {
        Self::hold_frame(&self.play_frame_hold);
    }

    #[cfg(test)]
    fn hold_frame(hold: &[AtomicBool; 2]) {
        let [held, waiting] = hold;
        if !held.load(Ordering::SeqCst) {
            return;
        }
        waiting.store(true, Ordering::SeqCst);
        while held.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(1));
        }
        waiting.store(false, Ordering::SeqCst);
    }

    fn replay_slots(&self) -> [i32; 4] {
        self.replay_slots
            .load(Ordering::Acquire)
            .to_le_bytes()
            .map(i32::from)
    }

    fn set_replay_slots(&self, slots: [i32; 4]) {
        let bytes = slots.map(|s| u8::try_from(s).unwrap_or(0));
        self.replay_slots
            .store(u32::from_le_bytes(bytes), Ordering::Release);
    }

    fn result_slot(&self) -> std::sync::MutexGuard<'_, ResultSlot> {
        self.result.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn barrier(&self) -> std::sync::MutexGuard<'_, ResultBarrier> {
        self.barrier.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn result_status(&self) -> std::sync::MutexGuard<'_, ResultReport> {
        self.result_status
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }
}

impl Shared {
    #[cfg(feature = "dev-tools")]
    fn note_decision_skin(&self, _book: &render::LabelBook, to: DecisionSkin) {
        let mut skin = self
            .decision_skin
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if *skin != DecisionSkin::Refused {
            *skin = to;
        }
    }

    fn latch_failed(&self) {
        self.failed.store(true, Ordering::Release);
        self.game_wake.wake();
    }

    fn report_failure(&self, line: std::fmt::Arguments<'_>) {
        crate::render_report::report(line);
        let mut cause = self.cause.lock().unwrap_or_else(PoisonError::into_inner);
        if cause.is_none() {
            *cause = Some(crate::render_report::Line::format(line));
        }
    }

    fn clear_failed(&self) {
        *self.cause.lock().unwrap_or_else(PoisonError::into_inner) = None;
        self.failed.store(false, Ordering::Release);
    }

    fn selection_slot(&self) -> std::sync::MutexGuard<'_, SelectionSlot> {
        self.selection
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    fn selection_current(&self, lifetime: u64) -> bool {
        self.selection_slot().current(lifetime)
    }
}

#[cfg(all(test, feature = "dev-tools"))]
pub struct AckHold(Arc<Shared>);

#[cfg(all(test, feature = "dev-tools"))]
impl AckHold {
    pub fn hold(&self, on: bool) {
        self.0.loading_ack_hold[0].store(on, Ordering::SeqCst);
    }

    pub fn held(&self) -> bool {
        self.0.loading_ack_hold[1].load(Ordering::SeqCst)
    }

    pub fn pass(&self) {
        self.0.loading_ack_pass.fetch_add(1, Ordering::SeqCst);
    }
}

#[cfg(test)]
#[derive(Debug, Default)]
pub struct TestGate {
    held: AtomicBool,
    waiting: AtomicBool,
    passed: AtomicU64,
}

#[cfg(test)]
impl TestGate {
    #[cfg(feature = "dev-tools")]
    pub fn hold(&self, on: bool) {
        self.held.store(on, Ordering::SeqCst);
    }

    #[cfg(feature = "dev-tools")]
    pub fn waiting(&self) -> bool {
        self.waiting.load(Ordering::SeqCst)
    }

    #[cfg(feature = "dev-tools")]
    pub fn passed(&self) -> u64 {
        self.passed.load(Ordering::SeqCst)
    }

    pub fn pass(&self) {
        if self.held.load(Ordering::SeqCst) {
            self.waiting.store(true, Ordering::SeqCst);
            while self.held.load(Ordering::SeqCst) {
                std::thread::sleep(Duration::from_millis(1));
            }
            self.waiting.store(false, Ordering::SeqCst);
        }
        self.passed.fetch_add(1, Ordering::SeqCst);
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct LoadingAck {
    first: Option<(u64, TimeUs)>,
    loadend: Option<TimeUs>,
    loadend_of: Option<u64>,
    refused: Option<(u64, BuildError)>,
}

impl LoadingAck {
    const fn declare(&mut self, lifetime: u64, loadend: Option<Option<TimeUs>>) {
        let same = matches!(self.loadend_of, Some(l) if l == lifetime);
        if !same {
            self.loadend_of = Some(lifetime);
            self.loadend = None;
        }
        if let Some(declared) = loadend {
            self.loadend = declared;
        }
    }
}

#[derive(Debug, Default)]
struct Commits {
    committed: u64,
    withdrawn: u64,
    receipt: Receipt,
}

#[derive(Debug, Default)]
struct PageMarks {
    published: u64,
    withdrawn: u64,
}

#[derive(Clone, Copy, Debug, Default)]
struct Receipt {
    request: u64,
    declared: Declared,
    loadend: Option<(u64, Option<TimeUs>)>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Declared {
    pub close: Option<TimeUs>,
    pub ending: game::PlayEnding,
}

impl Declared {
    pub(crate) fn of(skin: Option<&skin_model::Skin>) -> Self {
        skin.map_or_else(Self::default, |s| {
            let e = s.play_ending();
            Self {
                close: s.close(),
                ending: game::PlayEnding {
                    finish_margin: e.finish_margin,
                    fadeout: e.fadeout,
                },
            }
        })
    }
}

#[derive(Debug, Default)]
struct LoadingSlot {
    lifetime: u64,
    page: Option<Box<MenuPage>>,
    update: Option<Box<LoadingUpdate>>,
    accepted: u64,
    signaled: bool,
    held: bool,
}

type TakenLoading = (Option<Box<MenuPage>>, Option<Box<LoadingUpdate>>);

impl LoadingSlot {
    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    fn held_peek(&self) -> Option<(u64, u64, Arc<crate::loading_text::ChosenChart>)> {
        if !self.held {
            return None;
        }
        self.update
            .as_ref()
            .map(|u| (self.lifetime, u.revision, Arc::clone(&u.chart)))
    }

    fn offer(
        &mut self,
        lifetime: u64,
        page: Option<MenuPage>,
        update: Option<Box<LoadingUpdate>>,
    ) -> bool {
        if lifetime != self.lifetime {
            return false;
        }
        if let Some(u) = update {
            if u.seq <= self.accepted {
                return false;
            }
            self.accepted = u.seq;
            drop(self.update.replace(u));
        }
        if let Some(page) = page {
            drop(self.page.replace(Box::new(page)));
        }
        true
    }

    fn take(&mut self, lifetime: u64) -> Option<TakenLoading> {
        if self.lifetime != lifetime {
            return None;
        }
        self.signaled = false;
        let taken = (self.page.take(), self.update.take());
        (taken.0.is_some() || taken.1.is_some()).then_some(taken)
    }

    fn end(&mut self) {
        self.lifetime = self.lifetime.wrapping_add(1);
        self.signaled = false;
        self.held = false;
        self.accepted = 0;
        drop(self.page.take());
        drop(self.update.take());
    }
}

fn newer(applied: Option<&LoadingUpdate>, incoming: &LoadingUpdate) -> bool {
    applied.is_none_or(|a| incoming.seq > a.seq)
}

#[derive(Debug, Default)]
struct EndSlot {
    page: Option<(u64, EndPage)>,
    cleared: u64,
}

impl Shared {
    fn built(&self, screen: &dyn Screen) {
        *self.packing.lock().unwrap_or_else(PoisonError::into_inner) =
            screen.atlas_limits().map(|l| (l, screen.target()));
    }

    fn slot(&self) -> std::sync::MutexGuard<'_, EndSlot> {
        self.end_page.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn put_end(&self, n: u64, page: EndPage) -> Option<(u64, EndPage)> {
        self.slot().page.replace((n, page))
    }

    fn clear_end(&self, upto: u64) -> Option<(u64, EndPage)> {
        let mut slot = self.slot();
        slot.cleared = slot.cleared.max(upto);
        slot.page.take()
    }

    fn take_end(&self) -> Option<(u64, EndPage)> {
        self.slot().page.take()
    }

    fn end_cleared(&self) -> u64 {
        self.slot().cleared
    }

    fn commits(&self) -> std::sync::MutexGuard<'_, Commits> {
        self.commits.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn pages(&self) -> std::sync::MutexGuard<'_, PageMarks> {
        self.pages.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn loading_slot(&self) -> std::sync::MutexGuard<'_, LoadingSlot> {
        self.loading.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn take_loading(&self, lifetime: u64) -> Option<TakenLoading> {
        self.loading_slot().take(lifetime)
    }

    fn producer(&self) -> std::sync::MutexGuard<'_, Option<LifetimeState>> {
        self.producer.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn report(&self, lifetime: u64, input: LoadInput, page: Option<MenuPage>) -> bool {
        let update = {
            let mut producer = self.producer();
            let Some(state) = producer.as_mut().filter(|s| s.lifetime() == lifetime) else {
                return false;
            };
            Box::new(state.apply(input))
        };
        self.loading_slot().offer(lifetime, page, Some(update))
    }

    fn loading_current(&self, lifetime: u64) -> bool {
        self.loading_slot().lifetime == lifetime
    }

    fn current_origin(&self) -> (u64, Option<TimeUs>) {
        let producer = self.producer();
        let lifetime = self.loading_slot().lifetime;
        let origin = producer
            .as_ref()
            .filter(|s| s.lifetime() == lifetime)
            .map(LifetimeState::origin);
        (lifetime, origin)
    }

    fn end_lifetime(&self) -> (u64, Option<TimeUs>) {
        let mut producer = self.producer();
        let mut slot = self.loading_slot();
        let lifetime = slot.lifetime;
        let origin = producer
            .as_ref()
            .filter(|s| s.lifetime() == lifetime)
            .map(LifetimeState::origin);
        slot.end();
        drop(slot);
        drop(producer.take());
        (lifetime, origin)
    }
}

#[derive(Clone)]
pub struct LoadingSink {
    tx: Sender<RenderMsg>,
    shared: Arc<Shared>,
    lifetime: u64,
    #[cfg(test)]
    clock: QpcClock,
}

impl LoadingSink {
    #[cfg(test)]
    pub fn show(&self, page: MenuPage) {
        {
            let mut producer = self.shared.producer();
            if producer
                .as_ref()
                .is_none_or(|s| s.lifetime() != self.lifetime)
                && self.shared.loading_current(self.lifetime)
            {
                *producer = Some(LifetimeState::new(
                    self.lifetime,
                    self.clock.now(),
                    &LoadingText::default(),
                    None,
                    None,
                ));
            }
        }
        self.report(LoadInput::Stage(Stage::Chart), Some(page));
    }

    pub fn report(&self, input: LoadInput, page: Option<MenuPage>) {
        if self.shared.report(self.lifetime, input, page) {
            self.signal();
        }
    }

    #[cfg(test)]
    fn offer(&self, page: Option<MenuPage>, update: LoadingUpdate) -> bool {
        let put = self
            .shared
            .loading_slot()
            .offer(self.lifetime, page, Some(Box::new(update)));
        if put {
            self.signal();
        }
        put
    }

    fn signal(&self) {
        let mut slot = self.shared.loading_slot();
        if slot.lifetime == self.lifetime && !slot.signaled && !slot.held {
            slot.signaled = true;
            let _ = self.tx.send(RenderMsg::Loading(self.lifetime));
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RenderEnd {
    Joined,
    Panicked(String),
    Stuck,
}

impl RenderEnd {
    #[must_use]
    pub fn released(&self) -> bool {
        !matches!(self, Self::Stuck)
    }
}

#[cfg(test)]
fn hook_bound() -> Duration {
    Duration::from_secs(
        std::env::var("TAPESTRY_TEST_WATCHDOG")
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(60),
    )
}

#[derive(Clone)]
pub struct BgaPublisher {
    tx: Sender<RenderMsg>,
    bound: Duration,
}

impl BgaPublisher {
    pub fn send(&self, generation: u64, msg: crate::bga::BgaMsg) -> bool {
        self.tx.send(RenderMsg::Bga { generation, msg }).is_ok()
    }

    #[must_use]
    pub const fn bound(&self) -> Duration {
        self.bound
    }

    #[cfg(test)]
    pub(crate) fn channel(bound: Duration) -> (Self, Receiver<RenderMsg>) {
        let (tx, rx) = mpsc::channel();
        (Self { tx, bound }, rx)
    }
}

#[derive(Clone)]
pub struct ChartPublisher {
    tx: Sender<RenderMsg>,
    shared: Arc<Shared>,
}

impl ChartPublisher {
    pub fn publish(
        &self,
        generation: u64,
        request: Option<u64>,
        set: Option<Arc<crate::chart_images::ChartImages>>,
        reply: mpsc::SyncSender<crate::chart_images::Ack>,
    ) {
        let _ = self.tx.send(RenderMsg::ChartImages {
            generation,
            request,
            set,
            reply,
        });
    }

    pub fn write_pool(&self, write: Box<PoolWrite>) {
        let _ = self.tx.send(RenderMsg::PoolWrite(write));
    }

    #[must_use]
    pub fn pool_now(&self) -> (Option<render::PoolLayout>, u64) {
        self.shared.pool_now()
    }
}

pub struct RenderLink {
    tx: Sender<RenderMsg>,
    shared: Arc<Shared>,
    handle: JoinHandle<()>,
    ended: Receiver<()>,
    answer_timeout: Duration,
    exit_timeout: Duration,
    finish_timeout: Duration,
    end_pages: AtomicU64,
    requests: Arc<AtomicU64>,
    page_uploads: AtomicU64,
    clock: QpcClock,
    scripts: Scripts,
    result_lifetimes: AtomicU64,
    result_holds: AtomicU64,
    reporter: Option<crate::render_report::Reporter>,
}

impl RenderLink {
    #[cfg(all(test, feature = "dev-tools"))]
    pub(crate) fn loading_score(&self) -> Option<Option<skin_model::LoadingScore>> {
        self.shared.producer().as_ref().map(LifetimeState::score)
    }

    #[cfg(all(test, feature = "dev-tools"))]
    pub(crate) fn loading_chart(&self) -> Option<crate::loading_text::ChosenChart> {
        self.shared.producer().as_ref().map(|s| s.chart().clone())
    }

    pub(crate) fn scripts(&self) -> &Scripts {
        &self.scripts
    }

    pub fn park_scripts(&self) -> bool {
        let (tx, rx) = mpsc::sync_channel(1);
        self.send(RenderMsg::ParkScripts(tx));
        rx.recv_timeout(self.answer_timeout).is_ok()
    }

    #[cfg(all(test, feature = "dev-tools"))]
    pub fn frames_probe(&self) -> crate::dev::FramesProbe {
        let (tx, rx) = mpsc::sync_channel(1);
        self.send(RenderMsg::FramesProbe(tx));
        rx.recv_timeout(self.answer_timeout).unwrap_or_default()
    }

    pub fn send(&self, msg: RenderMsg) {
        let _ = self.tx.send(msg);
    }

    pub fn follow(&self, extent: &Arc<Extent>) {
        let mut wake = extent.wake.lock().unwrap_or_else(PoisonError::into_inner);
        *wake = Some(self.tx.clone());
        extent.queued.store(false, Ordering::Release);
        self.send(RenderMsg::Follow(Arc::clone(extent)));
    }

    #[cfg(test)]
    pub(crate) fn fence(&self, deadline: Duration) -> bool {
        let (tx, rx) = mpsc::sync_channel(1);
        self.send(RenderMsg::Fence(tx));
        rx.recv_timeout(deadline).is_ok()
    }

    #[cfg(test)]
    pub(crate) fn mode(&self) -> String {
        let (tx, rx) = mpsc::sync_channel(1);
        self.send(RenderMsg::ModeProbe(tx));
        rx.recv_timeout(Duration::from_secs(60)).unwrap_or_default()
    }

    #[cfg(test)]
    pub(crate) fn set_launch_elapsed(&self, elapsed: Option<Duration>) {
        *self
            .shared
            .launch_elapsed
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = elapsed;
    }

    #[cfg(all(test, feature = "dev-tools"))]
    pub(crate) fn skip_launch(&self) {
        self.set_launch_elapsed(Some(Duration::MAX));
    }

    #[cfg(test)]
    pub(crate) fn launch_steps(&self) -> impl Fn() -> String + Send + Sync + 'static {
        let shared = Arc::clone(&self.shared);
        move || {
            shared
                .launch_step
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone()
        }
    }

    pub fn launch_ended(&self) -> Option<TimeUs> {
        let at = self.shared.launch_end.load(Ordering::Acquire);
        (at != i64::MIN).then_some(TimeUs(at))
    }

    pub fn launch_step(&self, step: &str) {
        let mut slot = self
            .shared
            .launch_step
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        slot.clear();
        slot.push_str(step);
    }

    pub fn enter_selection(&self, lifetime: u64) {
        self.shared.selection_slot().enter(lifetime);
    }

    pub fn leave_selection(&self) {
        self.shared.selection_slot().leave();
    }

    pub fn show_selection(&self, update: SelectionUpdate) {
        let mut slot = self.shared.selection_slot();
        if slot.offer(update) {
            self.send(RenderMsg::SelectionChanged);
        }
    }

    pub fn prefetch_selection(&self, id: u64, update: SelectionUpdate) {
        self.prefetch_with(id, update, None);
    }

    pub fn prefetch_selection_answered(&self, id: u64, update: SelectionUpdate) -> PendingPrefetch {
        let (tx, rx) = mpsc::sync_channel(1);
        self.prefetch_with(id, update, Some(tx));
        PendingPrefetch {
            rx,
            bound: self.answer_timeout,
            shared: Arc::clone(&self.shared),
        }
    }

    fn prefetch_with(
        &self,
        id: u64,
        update: SelectionUpdate,
        answer: Option<mpsc::SyncSender<()>>,
    ) {
        let slot = || {
            self.shared
                .selection_prefetch
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
        };
        *slot() = Some((id, update, answer));
        if self.tx.send(RenderMsg::SelectionPrefetch).is_err() {
            slot().take();
        }
    }

    #[cfg(all(test, feature = "dev-tools"))]
    pub(crate) fn prefetch_ready(&self) -> u64 {
        self.shared.prefetch_ready.load(Ordering::SeqCst)
    }

    pub fn take_selection_refusal(&self) -> Option<String> {
        self.shared
            .selection_refused
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
    }

    pub fn begin_result(&self) -> u64 {
        let lifetime = self.result_lifetimes.fetch_add(1, Ordering::Relaxed) + 1;
        self.shared.result_slot().enter(lifetime);
        self.scripts.enter_result(lifetime);
        *self.shared.barrier() = ResultBarrier {
            lifetime,
            ..ResultBarrier::default()
        };
        lifetime
    }

    pub fn hold_result(&self, from: TimeUs) -> u64 {
        self.hold_until(from, None)
    }

    pub fn fade_phase(&self, start: TimeUs, deadline: TimeUs) -> u64 {
        self.hold_until(start, Some(deadline))
    }

    pub fn fade_skipped(&self, number: u64, at: TimeUs) {
        self.send(RenderMsg::FadeSkipped { number, at });
    }

    fn hold_until(&self, from: TimeUs, until: Option<TimeUs>) -> u64 {
        let number = self.result_holds.fetch_add(1, Ordering::Relaxed) + 1;
        self.shared.result_slot().hold(number);
        self.send(RenderMsg::HoldResult {
            number,
            from,
            until,
        });
        number
    }

    pub fn set_replay_slots(&self, slots: [i32; 4]) {
        self.shared.set_replay_slots(slots);
    }

    pub fn release_result_hold(&self) {
        self.shared.result_slot().release_hold();
    }

    pub fn end_result(&self) {
        self.shared.result_slot().enter(0);
        self.scripts.leave_result();
    }

    pub fn next_request(&self) -> u64 {
        self.requests.fetch_add(1, Ordering::Relaxed) + 1
    }

    pub fn show_result(&self, p: ResultPresentation) {
        let mut slot = self.shared.result_slot();
        if slot.takes_first(&p) {
            self.scripts.set_first(p.payload.script, p.lifetime);
        }
        if slot.offer(p) {
            self.send(RenderMsg::ResultChanged);
        }
    }

    pub fn pin_result(
        &self,
        at: TimeUs,
        gate: Option<TimeUs>,
    ) -> Option<(Option<ViewKey>, Option<skin_model::ResultTiming>)> {
        let lifetime = self.result_lifetimes.load(Ordering::Relaxed);
        let mut b = self.shared.barrier();
        if b.lifetime != lifetime {
            *b = ResultBarrier {
                lifetime,
                ..ResultBarrier::default()
            };
        }
        let gate = gate.map(|g| b.origin.unwrap_or(g));
        if game::gated(b.timing.map(crate::play::flow_timing), at, gate) == game::Outro::Gated {
            return None;
        }
        b.pinned = b.presented;
        b.fadeout = Some(at);
        Some((b.pinned, b.timing))
    }

    pub fn presented_timing(&self) -> Option<skin_model::ResultTiming> {
        let lifetime = self.result_lifetimes.load(Ordering::Relaxed);
        let b = self.shared.barrier();
        b.timing.filter(|_| b.lifetime == lifetime)
    }

    pub fn presented_origin(&self) -> Option<TimeUs> {
        let lifetime = self.result_lifetimes.load(Ordering::Relaxed);
        let b = self.shared.barrier();
        b.origin.filter(|_| b.lifetime == lifetime)
    }

    pub fn enter_result_entry(&self, wake: Option<std::thread::Thread>) -> u64 {
        self.shared.result_entries.enter(wake)
    }

    #[cfg(all(test, feature = "dev-tools"))]
    pub(crate) fn result_acknowledger(&self) -> impl Fn(u64) + Send + Sync + use<> {
        let shared = Arc::clone(&self.shared);
        move |entry| shared.result_entries.acknowledge(entry)
    }

    #[cfg(all(test, feature = "dev-tools"))]
    pub(crate) fn result_status_hold(&self) -> impl Fn(&mut dyn FnMut()) + Send + Sync + use<> {
        let shared = Arc::clone(&self.shared);
        move |f| {
            let _held = shared.result_status();
            f();
        }
    }

    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    pub fn result_acknowledged(&self) -> u64 {
        let acknowledged = self
            .shared
            .result_entries
            .acknowledged
            .load(Ordering::Acquire);
        #[cfg(test)]
        let hook = self
            .shared
            .after_acknowledged_read
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        #[cfg(test)]
        if let Some(f) = hook {
            f(self);
        }
        acknowledged
    }

    #[cfg(all(test, feature = "dev-tools"))]
    pub(crate) fn after_acknowledged_read(&self, f: impl FnOnce(&Self) + Send + 'static) {
        *self
            .shared
            .after_acknowledged_read
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(Box::new(f));
    }

    pub fn result_status(&self) -> ResultReport {
        self.shared.result_status().clone()
    }

    pub fn early_refusal(&self) -> Option<crate::play::early::RenderRefusal> {
        Some(Arc::clone(&self.shared.early_refusal))
    }

    pub fn early_refused(&self, request: u64) -> Option<game::PreparationRefusal> {
        [&self.shared.early_refusal, &self.shared.early_fallback]
            .into_iter()
            .find_map(|cell| {
                cell.lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .as_ref()
                    .filter(|(r, _)| *r == request)
                    .map(|(_, refused)| refused.clone())
            })
    }

    pub fn begin_result_pages(&self, pages: Arc<PackedPages>) -> PendingPages {
        let ticket = self.page_uploads.fetch_add(1, Ordering::Relaxed) + 1;
        let (reply, rx) = mpsc::sync_channel(1);
        self.send(RenderMsg::ResultPages {
            ticket,
            pages,
            reply,
        });
        PendingPages {
            ticket,
            rx,
            shared: Arc::clone(&self.shared),
            settled: false,
        }
    }

    pub fn upload_result(&self, upload: crate::result_skin::Upload) -> PendingSelect {
        let skin = match upload {
            crate::result_skin::Upload::Bundle(b) => Selected::Skin(Some(b), ScriptSlot::default()),
            crate::result_skin::Upload::Pages(p) => Selected::Pages(p),
        };
        self.selecting(ScreenKind::Result, skin)
    }

    pub fn show_end(&self, page: EndPage) {
        let n = self.end_pages.fetch_add(1, Ordering::Relaxed) + 1;
        drop(self.shared.put_end(n, page));
        self.send(RenderMsg::End);
    }

    pub fn clear_end(&self) {
        let upto = self.end_pages.load(Ordering::Relaxed);
        drop(self.shared.clear_end(upto));
    }

    #[cfg(feature = "dev-tools")]
    pub fn end_pages_shown(&self) -> u64 {
        self.end_pages.load(Ordering::Relaxed)
    }

    #[cfg(feature = "dev-tools")]
    pub fn end_page_drawn(&self) -> bool {
        self.shared.end_drawn.load(Ordering::Acquire) >= self.end_pages.load(Ordering::Relaxed)
    }

    #[cfg(feature = "dev-tools")]
    pub fn selection_drawn(&self) -> u64 {
        self.shared.selection_drawn.load(Ordering::Acquire)
    }

    #[cfg(all(test, feature = "dev-tools"))]
    pub fn wait_end_drawn(&self, timeout: Duration) -> bool {
        let deadline = std::time::Instant::now() + timeout;
        loop {
            if self.end_page_drawn() {
                return true;
            }
            if std::time::Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    pub fn prepare(&self) -> Result<(), ScreenError> {
        let pending = self.begin_prepare();
        loop {
            if let Some(answered) = pending.poll(Some(pending.bound), &self.shared) {
                return answered;
            }
        }
    }

    pub fn begin_prepare(&self) -> PendingPrepare {
        begin_prepare(&self.tx, self.answer_timeout)
    }

    pub fn screen_outstanding(&self) -> bool {
        self.failed()
            || !matches!(
                *self
                    .shared
                    .recovery
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner),
                Recovery::Idle
            )
    }

    pub fn serve_recovery(&self, until: Option<Instant>, report: bool) -> Recovered {
        serve_recovery(&self.shared, &self.tx, self.answer_timeout, until, report)
    }

    #[cfg(all(test, feature = "dev-tools"))]
    pub(crate) fn prepares(&self) -> u64 {
        self.shared.prepares.load(Ordering::Acquire)
    }

    #[cfg(all(test, feature = "dev-tools"))]
    pub(crate) fn recovery_state(&self) -> &'static str {
        match &*self
            .shared
            .recovery
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
        {
            Recovery::Idle => "idle",
            Recovery::Pending(_) => "pending",
            Recovery::Failed(_) => "failed",
        }
    }

    pub fn recovery_handle(&self) -> RecoveryHandle {
        RecoveryHandle {
            tx: self.tx.clone(),
            shared: Arc::clone(&self.shared),
            timeout: self.answer_timeout,
        }
    }

    #[cfg(test)]
    pub fn prepare_attempt(
        &self,
        attempt: AttemptContext,
        cancelled: impl FnMut() -> bool,
    ) -> Result<Preparation, ScreenError> {
        self.prepare_attempt_with(attempt, AttemptSkin::InUse, cancelled)
    }

    #[cfg(test)]
    pub fn prepare_attempt_with(
        &self,
        attempt: AttemptContext,
        skin: AttemptSkin,
        mut cancelled: impl FnMut() -> bool,
    ) -> Result<Preparation, ScreenError> {
        let mut pending = self.begin_attempt(attempt, skin);
        loop {
            if let Some(answer) = pending.wait_until(None, &mut cancelled) {
                return answer.map(|a| a.preparation);
            }
        }
    }

    #[cfg(test)]
    pub fn begin_attempt(&self, attempt: AttemptContext, skin: AttemptSkin) -> PendingAttempt {
        self.begin_adopting(attempt, skin, None)
    }

    pub fn begin_adopting(
        &self,
        attempt: AttemptContext,
        skin: AttemptSkin,
        adopts: Option<u64>,
    ) -> PendingAttempt {
        self.early_sender()
            .begin(AttemptPart::Full(Box::new(attempt)), skin, adopts)
    }

    pub fn begin_behind_outro(&self, attempt: AttemptContext, skin: AttemptSkin) -> PendingAttempt {
        self.early_sender()
            .begin(AttemptPart::Outro(Box::new(attempt)), skin, None)
    }

    pub fn early_sender(&self) -> EarlySender {
        EarlySender {
            tx: self.tx.clone(),
            shared: Arc::clone(&self.shared),
            requests: Arc::clone(&self.requests),
            answer_timeout: self.answer_timeout,
        }
    }

    pub fn publish_chart_images(
        &self,
        generation: u64,
        request: Option<u64>,
        set: Option<Arc<crate::chart_images::ChartImages>>,
    ) -> mpsc::Receiver<crate::chart_images::Ack> {
        let (reply, rx) = mpsc::sync_channel(1);
        self.chart_publisher()
            .publish(generation, request, set, reply);
        rx
    }

    #[cfg(test)]
    pub fn write_pool(
        &self,
        generation: u64,
        slot: u16,
        fits: Arc<crate::chart_images::ChartImages>,
    ) -> mpsc::Receiver<Result<(), render::PoolWriteError>> {
        let (reply, rx) = mpsc::sync_channel(1);
        self.chart_publisher().write_pool(Box::new(PoolWrite {
            generation,
            slot,
            fits,
            reply,
        }));
        rx
    }

    #[must_use]
    pub fn bga_publisher(&self) -> BgaPublisher {
        BgaPublisher {
            tx: self.tx.clone(),
            bound: self.answer_timeout,
        }
    }

    #[must_use]
    pub fn bga_generation(&self) -> Arc<AtomicU64> {
        Arc::clone(&self.shared.bga_generation)
    }

    #[cfg(test)]
    pub fn pool_now(&self) -> (Option<render::PoolLayout>, u64) {
        self.shared.pool_now()
    }

    #[must_use]
    pub fn chart_publisher(&self) -> ChartPublisher {
        ChartPublisher {
            tx: self.tx.clone(),
            shared: Arc::clone(&self.shared),
        }
    }

    #[must_use]
    pub fn chart_generation(&self) -> Arc<AtomicU64> {
        Arc::clone(&self.shared.chart_generation)
    }

    #[must_use]
    pub fn chart_now(&self, generation: u64) -> crate::chart_images::ChartNow {
        self.shared.chart_now(generation)
    }

    #[must_use]
    pub const fn answer_bound(&self) -> Duration {
        self.answer_timeout
    }

    #[cfg(all(test, feature = "dev-tools"))]
    pub fn hold_chart_publications(&self, on: bool) {
        self.shared.chart_hold.store(on, Ordering::SeqCst);
    }

    #[cfg(all(test, feature = "dev-tools"))]
    pub fn hold_bga_publications(&self, on: bool) {
        self.shared.bga_hold.store(on, Ordering::SeqCst);
    }

    pub fn ready_attempt(&self, request: u64, epoch: u64) -> Result<ReadyAnswer, ScreenError> {
        let (reply, rx) = mpsc::sync_channel(1);
        self.send(RenderMsg::Ready {
            request,
            epoch,
            reply,
        });
        match rx.recv_timeout(self.answer_timeout) {
            Ok(answer) => Ok(answer),
            Err(mpsc::RecvTimeoutError::Timeout) => Err(ScreenError::NoAnswer),
            Err(mpsc::RecvTimeoutError::Disconnected) => Err(self.ended()),
        }
    }

    pub fn commit_attempt(&self) -> Result<Declared, ScreenError> {
        let request = self.requests.load(Ordering::Relaxed);
        let (reply, rx) = mpsc::sync_channel(1);
        self.send(RenderMsg::Commit { request, reply });
        match rx.recv_timeout(self.answer_timeout) {
            Ok(Ok(declared)) => Ok(declared),
            Ok(Err(e)) => {
                crate::render_report::report(format_args!(
                    "render: the attempt was not installed: {e}"
                ));
                Err(ScreenError::Lost)
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                #[cfg(test)]
                {
                    self.shared.commit_timed_out.store(true, Ordering::Release);
                    let deadline = Instant::now() + hook_bound();
                    while self.shared.hold_declaration.load(Ordering::Acquire)
                        && !self.shared.declaration_held.load(Ordering::Acquire)
                    {
                        assert!(
                            Instant::now() < deadline,
                            "the render thread never held its declaration"
                        );
                        std::thread::sleep(Duration::from_millis(1));
                    }
                }
                let mut commits = self.shared.commits();
                if commits.committed >= request {
                    let r = commits.receipt;
                    drop(commits);
                    if r.request != request {
                        return Ok(Declared::default());
                    }
                    if let Some((lifetime, loadend)) = r.loadend {
                        self.shared.committed_loading(lifetime, loadend);
                    }
                    return Ok(r.declared);
                }
                commits.withdrawn = commits.withdrawn.max(request);
                Err(ScreenError::NoAnswer)
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => Err(self.ended()),
        }
    }

    pub fn tuning(&self, tuning: Arc<LiveTuning>) {
        self.send(RenderMsg::Tuning(tuning));
    }

    pub fn pointer(&self, pointer: Arc<crate::pointer::PointerShared>) {
        self.send(RenderMsg::Pointer(pointer));
    }

    pub fn presentation(&self, reader: game::adjustment::PresentationReader) {
        self.send(RenderMsg::Presentation(Box::new(reader)));
    }

    pub fn play_state(&self, state: game::PlayState) {
        self.send(RenderMsg::PlayState(state));
    }

    pub fn turntable(&self, number: u64, pause: bool) {
        self.send(RenderMsg::Turntable { number, pause });
    }

    pub fn discard_attempt(&self) {
        self.send(RenderMsg::Discard(self.requests.load(Ordering::Relaxed)));
    }

    pub fn abandon_attempt(&self, request: u64) {
        self.send(RenderMsg::Abandon(request));
    }

    pub fn last_request(&self) -> u64 {
        self.requests.load(Ordering::Relaxed)
    }

    pub fn select(&self, kind: ScreenKind, skin: Option<Arc<SkinBundle>>) -> PendingSelect {
        self.select_with(kind, skin, ScriptSlot::default())
    }

    pub(crate) fn select_with(
        &self,
        kind: ScreenKind,
        skin: Option<Arc<SkinBundle>>,
        script: ScriptSlot,
    ) -> PendingSelect {
        self.selecting(kind, Selected::Skin(skin, script))
    }

    pub fn pend(&self, kind: ScreenKind) -> PendingSelect {
        self.selecting(kind, Selected::Pending)
    }

    fn selecting(&self, kind: ScreenKind, skin: Selected) -> PendingSelect {
        let request = self.requests.fetch_add(1, Ordering::Relaxed) + 1;
        let (reply, rx) = mpsc::sync_channel(1);
        self.send(RenderMsg::Select {
            request,
            kind,
            skin,
            reply,
        });
        PendingSelect {
            request,
            rx,
            deadline: Instant::now() + self.answer_timeout,
            shared: Arc::clone(&self.shared),
            settled: false,
        }
    }

    pub fn atlas_limits(&self) -> Option<(skin_model::AtlasLimits, [u32; 2])> {
        *self
            .shared
            .packing
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    #[cfg(test)]
    pub fn load(&self, chart: Arc<Chart>, section: Option<Section>) -> Result<(), ScreenError> {
        self.begin_load(chart, section).wait_serving(self, || false)
    }

    pub fn begin_load(&self, chart: Arc<Chart>, section: Option<Section>) -> PendingLoad {
        self.send_load(chart, section, false)
    }

    pub fn rearrange(
        &self,
        chart: Arc<Chart>,
        section: Option<Section>,
    ) -> Result<(), ScreenError> {
        self.send_load(chart, section, true)
            .wait_serving(self, || false)
    }

    fn send_load(
        &self,
        chart: Arc<Chart>,
        section: Option<Section>,
        rearranged: bool,
    ) -> PendingLoad {
        let (reply, rx) = mpsc::sync_channel(1);
        self.send(RenderMsg::Load {
            chart,
            section,
            rearranged,
            reply,
        });
        PendingLoad(rx)
    }

    #[cfg(feature = "dev-tools")]
    pub fn loading_drawn(&self) -> u64 {
        self.shared.loading_drawn.load(Ordering::Relaxed)
    }

    #[cfg(all(test, feature = "dev-tools"))]
    pub(crate) fn loading_stage(&self) -> impl Fn() -> Option<Stage> + Send + Sync + use<> {
        let shared = Arc::clone(&self.shared);
        move || {
            let lifetime = shared.loading_slot().lifetime;
            shared
                .producer()
                .as_ref()
                .filter(|s| s.lifetime() == lifetime)
                .map(LifetimeState::stage)
        }
    }

    pub fn loading_lifetime(&self) -> u64 {
        self.shared.loading_slot().lifetime
    }

    pub fn loading_ack(&self) -> Option<(u64, TimeUs)> {
        self.shared.loading_ack().first
    }

    #[cfg(feature = "dev-tools")]
    pub fn revealed_at(&self, lifetime: u64) -> Option<TimeUs> {
        if self.shared.reveal.load(Ordering::Acquire) != reveal::word(lifetime, reveal::REVEALED) {
            return None;
        }
        self.shared
            .producer()
            .as_ref()
            .filter(|s| s.lifetime() == lifetime)
            .map(LifetimeState::origin)
    }

    pub fn loading_loadend(&self) -> Option<TimeUs> {
        self.shared.loading_ack().loadend
    }

    pub fn loading_refused(&self, lifetime: u64) -> Option<BuildError> {
        self.shared
            .loading_ack()
            .refused
            .and_then(|(l, why)| (l == lifetime).then_some(why))
    }

    #[cfg(all(test, feature = "dev-tools"))]
    pub fn ack_hold(&self) -> AckHold {
        AckHold(Arc::clone(&self.shared))
    }

    #[cfg(all(test, feature = "dev-tools"))]
    pub fn loading_end_gate(&self) -> Arc<TestGate> {
        Arc::clone(&self.shared.loading_end_gate)
    }

    #[cfg(all(test, feature = "dev-tools"))]
    pub fn attempt_scratch(&self) -> Vec<usize> {
        self.shared
            .attempt_scratch
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    #[cfg(test)]
    pub fn epochs(&self) -> (u64, u64) {
        let [staged, committed] = &self.shared.epochs;
        (
            staged.load(Ordering::SeqCst),
            committed.load(Ordering::SeqCst),
        )
    }

    #[cfg(all(test, feature = "dev-tools"))]
    pub fn epochs_probe(&self) -> impl Fn() -> (u64, u64) + Send + Sync + 'static {
        let shared = Arc::clone(&self.shared);
        move || {
            let [staged, committed] = &shared.epochs;
            (
                staged.load(Ordering::SeqCst),
                committed.load(Ordering::SeqCst),
            )
        }
    }

    #[cfg(test)]
    pub fn hold_loading_ack(&self, held: bool) {
        self.shared.loading_ack_hold[0].store(held, Ordering::SeqCst);
    }

    #[cfg(test)]
    pub fn loading_ack_held(&self) -> bool {
        self.shared.loading_ack_hold[1].load(Ordering::SeqCst)
    }

    #[cfg(test)]
    pub fn pass_loading_ack(&self) {
        self.shared.loading_ack_pass.fetch_add(1, Ordering::SeqCst);
    }

    #[cfg(test)]
    pub fn loading_acked(&self) -> u64 {
        self.shared.loading_acked.load(Ordering::SeqCst)
    }

    #[cfg(all(test, feature = "dev-tools"))]
    pub fn set_first_frame_hold(&self, bound: TimeUs) {
        self.shared.hold_bound.store(bound.0, Ordering::SeqCst);
    }

    #[cfg(test)]
    pub(crate) fn set_reveal_clock(&self, at: Option<TimeUs>) {
        self.shared
            .reveal_clock
            .store(at.map_or(i64::MIN, |t| t.0), Ordering::SeqCst);
    }

    #[cfg(test)]
    pub(crate) fn reveal_armed_now(&self) {
        let lifetime = self.shared.loading_slot().lifetime;
        let armed = reveal::word(lifetime, reveal::ARMED);
        if self.shared.reveal.load(Ordering::SeqCst) != armed {
            return;
        }
        let latest = self.shared.reveal_latest.load(Ordering::SeqCst);
        self.set_reveal_clock(Some(TimeUs(latest)));
        let end = Instant::now() + Duration::from_secs(60);
        while self.shared.reveal.load(Ordering::SeqCst) == armed && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(1));
        }
        self.set_reveal_clock(None);
    }

    #[cfg(all(test, feature = "dev-tools"))]
    pub fn set_hold_clock(&self, elapsed: Option<i64>) {
        self.shared
            .hold_elapsed
            .store(elapsed.unwrap_or(i64::MIN), Ordering::SeqCst);
    }

    #[cfg(all(test, feature = "dev-tools"))]
    pub(crate) fn hold_result_commit(&self, on: bool) {
        self.shared.result_commit_hold[0].store(on, Ordering::SeqCst);
    }

    #[cfg(all(test, feature = "dev-tools"))]
    pub(crate) fn result_commit_held(&self) -> bool {
        self.shared.result_commit_hold[1].load(Ordering::SeqCst)
    }

    #[cfg(all(test, feature = "dev-tools"))]
    pub fn pause_result_staging(&self, on: bool) {
        self.shared
            .result_staging_paused
            .store(on, Ordering::SeqCst);
    }

    #[cfg(all(test, feature = "dev-tools"))]
    pub fn delay_steps(&self, us: u64) {
        self.shared.step_delay_us.store(us, Ordering::SeqCst);
    }

    #[cfg(all(test, feature = "dev-tools"))]
    pub fn set_slice_clock(&self, clock: Option<Arc<dyn TimeSource>>) {
        let mut slot = self
            .shared
            .slice_clock
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        *slot = (slot.0 + 1, clock);
    }

    #[cfg(all(test, feature = "dev-tools"))]
    pub fn delay_result_creation(&self, us: i64, then: i64) {
        let [delay, clock] = &self.shared.creation_hook;
        clock.store(then, Ordering::SeqCst);
        delay.store(us, Ordering::SeqCst);
    }

    #[cfg(all(test, feature = "dev-tools"))]
    pub fn refuse_next_step(&self) {
        self.shared.refuse_step.store(true, Ordering::SeqCst);
    }

    #[cfg(all(test, feature = "dev-tools"))]
    #[expect(
        clippy::indexing_slicing,
        reason = "a test names one of the three points"
    )]
    pub fn frame_gate(&self, at: usize) -> &TestGate {
        &self.shared.frame_gates[at]
    }

    #[cfg(all(test, feature = "dev-tools"))]
    pub fn creation_pass(&self) -> u64 {
        self.shared.creation_pass.load(Ordering::SeqCst)
    }

    #[cfg(all(test, feature = "dev-tools"))]
    pub fn step_records(&self) -> Vec<StepRecord> {
        self.shared
            .step_records
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    #[cfg(all(test, feature = "dev-tools"))]
    pub fn record_slices(&self, on: bool) {
        self.shared.slices.0.store(on, Ordering::SeqCst);
    }

    #[cfg(all(test, feature = "dev-tools"))]
    pub fn slices(&self) -> Vec<(u64, Duration)> {
        self.shared
            .slices
            .1
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    #[cfg(all(test, feature = "dev-tools"))]
    pub fn messages_taken(&self) -> u64 {
        self.shared.messages.load(Ordering::SeqCst)
    }

    #[cfg(all(test, feature = "dev-tools"))]
    pub fn select_reports(&self) -> Vec<usize> {
        self.shared
            .select_reports
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    #[cfg(all(test, feature = "dev-tools"))]
    pub fn withdrawals(&self) -> Vec<Withdrawal> {
        self.shared
            .withdrawals
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    #[cfg(all(test, feature = "dev-tools"))]
    pub fn result_commits(&self) -> u64 {
        self.shared.result_commits.load(Ordering::SeqCst)
    }

    #[cfg(all(test, feature = "dev-tools"))]
    pub fn stagings_ended(&self) -> u64 {
        self.shared.stagings_ended.load(Ordering::SeqCst)
    }

    #[cfg(all(test, feature = "dev-tools"))]
    pub fn after_next_pacing(&self, elapsed: i64, then: Box<dyn FnOnce() + Send>) {
        *self
            .shared
            .after_pacing
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some((elapsed, then));
    }

    #[cfg(all(test, feature = "dev-tools"))]
    pub fn hold_destruction(&self, on: bool) {
        self.shared.destruction_held.store(on, Ordering::SeqCst);
    }

    #[cfg(all(test, feature = "dev-tools"))]
    pub fn bitmap_frames(&self) -> u64 {
        self.shared.bitmap_frames.load(Ordering::SeqCst)
    }

    #[cfg(all(test, feature = "dev-tools"))]
    pub fn passes(&self) -> u64 {
        self.shared.passes.load(Ordering::SeqCst)
    }

    #[cfg(all(test, feature = "dev-tools"))]
    pub fn between(&self) -> u32 {
        self.shared.between.load(Ordering::SeqCst)
    }

    #[cfg(all(test, feature = "dev-tools"))]
    pub fn held_passes(&self) -> u64 {
        let [passes, _] = &self.shared.held;
        passes.load(Ordering::SeqCst)
    }

    #[cfg(all(test, feature = "dev-tools"))]
    pub fn held_waits(&self) -> impl Fn() -> u64 + Send + Sync + 'static {
        let shared = Arc::clone(&self.shared);
        move || {
            let [_, waits] = &shared.held;
            waits.load(Ordering::SeqCst)
        }
    }

    pub fn loading(&self) -> LoadingSink {
        LoadingSink {
            tx: self.tx.clone(),
            shared: Arc::clone(&self.shared),
            lifetime: self.shared.loading_slot().lifetime,
            #[cfg(test)]
            clock: self.clock,
        }
    }

    pub fn begin_loading(
        &self,
        text: &LoadingText,
        gauge: Option<skin_model::LoadingGauge>,
        settings: Option<game::adjustment::PresentationSnapshot>,
    ) {
        self.begin_lifetime(text, gauge, settings, false);
    }

    pub fn begin_loading_held(
        &self,
        text: &LoadingText,
        gauge: Option<skin_model::LoadingGauge>,
        settings: Option<game::adjustment::PresentationSnapshot>,
    ) {
        self.begin_lifetime(text, gauge, settings, true);
    }

    fn begin_lifetime(
        &self,
        text: &LoadingText,
        gauge: Option<skin_model::LoadingGauge>,
        settings: Option<game::adjustment::PresentationSnapshot>,
        held: bool,
    ) {
        let mut producer = self.shared.producer();
        let mut slot = self.shared.loading_slot();
        if producer
            .as_ref()
            .is_some_and(|s| s.lifetime() == slot.lifetime)
        {
            slot.end();
        }
        slot.held = held;
        *producer = Some(LifetimeState::new(
            slot.lifetime,
            self.clock.now(),
            text,
            gauge,
            settings,
        ));
    }

    #[cfg(test)]
    pub fn reveal_loading(&self) {
        let _ = self.reveal_at_step();
    }

    pub fn reveal_at_step(&self) -> AtStep {
        at_step(&self.shared, self.clock, &self.tx, self.answer_timeout)
    }

    pub fn arm_reveal(&self, at: TimeUs, built_in: TimeUs) {
        let slot = self.shared.loading_slot();
        if !slot.held {
            return;
        }
        let lifetime = slot.lifetime;
        *self
            .shared
            .reveal_cancel
            .lock()
            .unwrap_or_else(PoisonError::into_inner) =
            Some((lifetime, skin_beatoraja::Cancel::new()));
        self.shared
            .reveal_latest
            .store(at.0.max(built_in.0), Ordering::SeqCst);
        let armed = self
            .shared
            .reveal
            .try_update(Ordering::SeqCst, Ordering::SeqCst, |w| {
                (w & reveal::CLOSED == 0).then_some(reveal::word(lifetime, reveal::ARMED))
            })
            .is_ok();
        drop(slot);
        if !armed {
            cancel_lifetime(&self.shared, lifetime);
            return;
        }
        self.send(RenderMsg::ArmReveal {
            lifetime,
            at,
            built_in,
        });
        #[cfg(test)]
        {
            let hook = self
                .shared
                .after_arm
                .0
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .take();
            if let Some(hook) = hook {
                hook();
            }
        }
    }

    #[cfg(all(test, feature = "dev-tools"))]
    pub(crate) fn staged_requests(&self) -> Vec<u64> {
        self.shared
            .staged_requests
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    #[cfg(all(test, feature = "dev-tools"))]
    pub(crate) fn after_arm(&self, hook: impl FnOnce() + Send + 'static) {
        *self
            .shared
            .after_arm
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(Box::new(hook));
    }

    pub fn refuse_reveal(&self) -> bool {
        refuse_current(&self.shared)
    }

    pub fn close_reveal(&self) {
        close_word(&self.shared);
    }

    pub fn reveal_withdrawer(&self) -> Arc<dyn Fn() + Send + Sync> {
        let shared = Arc::clone(&self.shared);
        Arc::new(move || close_word(&shared))
    }

    pub fn reveal_order(&self, lifetime: u64) -> crate::play::early::RevealOrder {
        Arc::new(RevealOrder {
            shared: Arc::clone(&self.shared),
            lifetime,
        })
    }

    pub fn reveal_handle(&self) -> impl Fn() -> AtStep + Send + Sync + 'static {
        let (shared, clock, tx, bound) = (
            Arc::clone(&self.shared),
            self.clock,
            self.tx.clone(),
            self.answer_timeout,
        );
        move || at_step(&shared, clock, &tx, bound)
    }

    pub fn show_decision(
        &self,
        page: MenuPage,
        shown: Option<crate::decision_side::ShownDecision>,
    ) {
        #[cfg(test)]
        {
            self.shared.decisions_sent.fetch_add(1, Ordering::SeqCst);
            *self
                .shared
                .decision_sent
                .lock()
                .unwrap_or_else(PoisonError::into_inner) = shown;
        }
        self.send(RenderMsg::Decision {
            page: Box::new(page),
            shown,
        });
    }

    pub fn claim_decision(&self, practice: bool, command: game::DecisionCommand) -> bool {
        (self.decision_claimer())(practice, command)
    }

    pub fn decision_claimer(
        &self,
    ) -> impl Fn(bool, game::DecisionCommand) -> bool + Send + Sync + 'static {
        let shared = Arc::clone(&self.shared);
        move |practice, command| practice || claim_play(&shared, command)
    }

    pub fn decision_accepted(&self, d: &game::Decision, command: game::DecisionCommand) {
        (self.decision_accepter())(d, command);
    }

    pub fn decision_accepter(
        &self,
    ) -> impl Fn(&game::Decision, game::DecisionCommand) + Send + Sync + 'static {
        let (tx, clock) = (self.tx.clone(), self.clock);
        move |d, _| {
            if let (Some(lifetime), Some(end)) = (d.lifetime(), d.deadline()) {
                let _ = tx.send(RenderMsg::DecisionFade {
                    lifetime: lifetime.0,
                    from: d.fade(),
                    at: clock.now(),
                    end,
                });
            }
        }
    }

    #[cfg(all(test, feature = "dev-tools"))]
    pub fn label_book(&self) -> Arc<Mutex<render::LabelBook>> {
        Arc::clone(&self.shared.labels)
    }

    #[cfg(any(test, not(feature = "dev-tools")))]
    pub fn pin_decision(
        &self,
        chart: &std::path::Path,
        revision: u64,
        strings: &skin_model::DecisionStrings,
        lifetime: u64,
    ) -> Option<(usize, render::Gen, skin_model::DecisionTiming)> {
        let mut book = render::lock(&self.shared.labels);
        pin_ready(
            &mut book,
            &self.shared.prepared,
            chart,
            revision,
            strings,
            lifetime,
        )
    }

    #[cfg(feature = "dev-tools")]
    pub fn pin_decision_or_why(
        &self,
        chart: &std::path::Path,
        labels: Option<(u64, &skin_model::DecisionStrings)>,
        lifetime: u64,
    ) -> Result<(usize, render::Gen, skin_model::DecisionTiming), crate::measure::DecisionBuiltIn>
    {
        use crate::measure::DecisionBuiltIn as Why;
        let mut book = render::lock(&self.shared.labels);
        if let Some((revision, strings)) = labels
            && let Some(pinned) = pin_ready(
                &mut book,
                &self.shared.prepared,
                chart,
                revision,
                strings,
                lifetime,
            )
        {
            return Ok(pinned);
        }
        match *self
            .shared
            .decision_skin
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
        {
            DecisionSkin::None => return Err(Why::NoDecisionSkin),
            DecisionSkin::Refused => return Err(Why::SkinRefused),
            DecisionSkin::Installed => {}
        }
        let Some((revision, strings)) = labels else {
            return Err(Why::NoLabels);
        };
        if !book.healthy() {
            return Err(Why::DeviceUnhealthy);
        }
        match ready_slot(&book, chart, revision) {
            Some((slot, generation))
                if !crate::decision_side::prepared_holds(
                    &self.shared.prepared,
                    slot,
                    generation,
                    strings,
                ) =>
            {
                Err(Why::LabelsOtherStrings)
            }
            _ => Err(Why::LabelsNotReady),
        }
    }

    #[cfg(feature = "dev-tools")]
    pub fn note_decision_refused(&self) {
        let book = render::lock(&self.shared.labels);
        self.shared.note_decision_skin(&book, DecisionSkin::Refused);
    }

    #[cfg(feature = "dev-tools")]
    pub fn decision_ready(
        &self,
        chart: &std::path::Path,
        revision: u64,
        strings: &skin_model::DecisionStrings,
    ) -> bool {
        #[cfg(all(test, feature = "dev-tools"))]
        self.shared.ready_checks.fetch_add(1, Ordering::SeqCst);
        let book = render::lock(&self.shared.labels);
        if !book.healthy() {
            return false;
        }
        ready_slot(&book, chart, revision).is_some_and(|(slot, generation)| {
            crate::decision_side::prepared_holds(&self.shared.prepared, slot, generation, strings)
        })
    }

    #[cfg(all(test, feature = "dev-tools"))]
    pub fn set_decision_faults(&self, faults: crate::dev::DecisionFaults) {
        *self
            .shared
            .decision_faults
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(faults);
    }

    #[cfg(all(test, feature = "dev-tools"))]
    pub fn decision_faults_fired(&self) -> impl Fn() -> u64 + Send + Sync + 'static {
        let shared = Arc::clone(&self.shared);
        move || shared.decision_faults_fired.load(Ordering::SeqCst)
    }

    #[cfg(all(test, feature = "dev-tools"))]
    pub fn decision_cleanup_gate(&self) -> Arc<TestGate> {
        Arc::clone(&self.shared.decision_cleanup_gate)
    }

    #[cfg(all(test, feature = "dev-tools"))]
    pub fn ready_checks(&self) -> impl Fn() -> u64 + Send + Sync + 'static {
        let shared = Arc::clone(&self.shared);
        move || shared.ready_checks.load(Ordering::SeqCst)
    }

    #[cfg(all(test, feature = "dev-tools"))]
    pub fn label_gate(&self) -> Arc<TestGate> {
        Arc::clone(&self.shared.label_gate)
    }

    #[cfg(all(test, feature = "dev-tools"))]
    pub fn ready_gate(&self) -> Arc<TestGate> {
        Arc::clone(&self.shared.ready_gate)
    }

    #[cfg(all(test, feature = "dev-tools"))]
    pub fn prepared_strings(&self) -> Arc<crate::decision_side::PreparedStrings> {
        Arc::clone(&self.shared.prepared)
    }

    pub fn begin_decision(&self, lifetime: u64) {
        render::lock(&self.shared.labels).begin(lifetime);
    }

    pub fn end_decision(&self, lifetime: u64) {
        render::lock(&self.shared.labels).end(lifetime);
    }

    pub fn take_decision_takeover(&self) -> Option<game::DecisionTakeover> {
        take_takeover(&self.shared)
    }

    #[cfg(all(test, feature = "dev-tools"))]
    pub fn decision_sent(&self) -> Option<crate::decision_side::ShownDecision> {
        *self
            .shared
            .decision_sent
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    #[cfg(all(test, feature = "dev-tools"))]
    pub fn decision_gate(&self) -> Arc<TestGate> {
        Arc::clone(&self.shared.decision_gate)
    }

    #[cfg(all(test, feature = "dev-tools"))]
    pub fn takeover_acks(&self) -> Arc<TakeoverAcks> {
        Arc::clone(&self.shared.takeover_acks)
    }

    #[cfg(all(test, feature = "dev-tools"))]
    pub fn takeovers_woken(&self) -> u64 {
        self.shared.takeovers_woken.load(Ordering::Acquire)
    }

    pub fn take_decision_refusal(&self) -> Option<String> {
        self.shared
            .decision_refused
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
    }

    pub fn set_game_wake(&self, wake: Arc<dyn Fn() + Send + Sync>) {
        *self
            .shared
            .game_wake
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(wake);
    }

    #[cfg(all(test, feature = "dev-tools"))]
    pub fn decisions_sent(&self) -> impl Fn() -> u64 + Send + Sync + 'static {
        let shared = Arc::clone(&self.shared);
        move || shared.decisions_sent.load(Ordering::SeqCst)
    }

    pub fn clear_loading(&self) {
        if let (_, Some(origin)) = self.shared.end_lifetime() {
            self.send(RenderMsg::ClearLoading { origin });
        }
    }

    pub fn end_loading(&self) -> Result<(), ScreenError> {
        let (lifetime, origin) = self.shared.end_lifetime();
        let (reply, rx) = mpsc::sync_channel(1);
        self.send(RenderMsg::EndLoading {
            lifetime,
            origin,
            reply,
        });
        self.loading_end(&rx)
    }

    pub fn pause_loading(&self) -> Result<(), ScreenError> {
        let (lifetime, origin) = self.shared.current_origin();
        let (reply, rx) = mpsc::sync_channel(1);
        self.send(RenderMsg::PauseLoading {
            lifetime,
            origin,
            reply,
        });
        self.loading_end(&rx)
    }

    pub fn resume_loading(&self) {
        let lifetime = self.shared.loading_slot().lifetime;
        self.send(RenderMsg::ResumeLoading(lifetime));
    }

    fn loading_end(&self, rx: &Receiver<LoadingEnd>) -> Result<(), ScreenError> {
        match rx.recv_timeout(self.answer_timeout) {
            Ok(LoadingEnd::Ready) => Ok(()),
            Ok(LoadingEnd::Lost) => Err(ScreenError::Lost),
            Ok(LoadingEnd::Refused(e)) => Err(ScreenError::LoadingRefused(e)),
            Err(mpsc::RecvTimeoutError::Timeout) => Err(ScreenError::NoAnswer),
            Err(mpsc::RecvTimeoutError::Disconnected) => Err(self.ended()),
        }
    }

    pub fn failed(&self) -> bool {
        self.shared.failed.load(Ordering::Acquire)
    }

    pub fn failure(&self) -> Option<String> {
        if !self.failed() {
            return None;
        }
        let cause = self
            .shared
            .cause
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        Some(cause.as_ref().map_or_else(
            || "the render thread failed before its first frame".to_owned(),
            |line| line.as_str().to_owned(),
        ))
    }

    fn ended(&self) -> ScreenError {
        ended(&self.shared)
    }

    pub fn finish(&self, end: TimeUs) -> Option<Figures> {
        let (reply, rx) = mpsc::sync_channel(1);
        self.send(RenderMsg::Finish { end, reply });
        rx.recv_timeout(self.finish_timeout).ok().flatten()
    }

    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    pub fn ask_cutoff(&self) {
        if self
            .shared
            .cutoff
            .compare_exchange(
                cutoff::WAITING,
                cutoff::CUT_OFF | cutoff::ASKED,
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .is_ok()
        {
            return;
        }
        self.shared.cutoff.fetch_or(cutoff::ASKED, Ordering::AcqRel);
        self.send(RenderMsg::Cutoff);
    }

    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    pub fn cutoff_phase(&self) -> CutoffPhase {
        match self.shared.cutoff.load(Ordering::Acquire) & cutoff::PHASE {
            cutoff::WAITING => CutoffPhase::Waiting,
            cutoff::CUT_OFF => CutoffPhase::CutOff,
            cutoff::LOST => CutoffPhase::Lost,
            _ => CutoffPhase::Running,
        }
    }

    #[cfg(all(test, feature = "dev-tools"))]
    pub fn retire_counts(&self) -> [u64; 4] {
        [
            self.shared.cutoffs_woken.load(Ordering::Acquire),
            self.shared.reports_woken.load(Ordering::Acquire),
            self.shared.reports_published.load(Ordering::Acquire),
            self.shared.releases_read.load(Ordering::Acquire),
        ]
    }

    #[cfg(all(test, feature = "dev-tools"))]
    pub fn worker_gate(&self) -> Arc<TestGate> {
        Arc::clone(&self.shared.worker_gate)
    }

    #[cfg(all(test, feature = "dev-tools"))]
    pub fn seed_handoff(&self, kind: ScreenKind, pages: Arc<PackedPages>) {
        *self
            .shared
            .handoff_seed
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some((kind, pages));
    }

    #[cfg(all(test, feature = "dev-tools"))]
    pub(crate) fn bga_ops_held(&self) -> u64 {
        self.shared.bga_ops_held.load(Ordering::Acquire)
    }

    #[cfg(all(test, feature = "dev-tools"))]
    pub(crate) fn record_pacing(&self, room: usize) {
        *self
            .shared
            .pacing
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Vec::with_capacity(room);
    }

    #[cfg(all(test, feature = "dev-tools"))]
    pub(crate) fn pacing(&self) -> Vec<Pace> {
        self.shared
            .pacing
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    #[cfg(all(test, feature = "dev-tools"))]
    pub(crate) fn record_heavy(&self, room: usize) {
        *self
            .shared
            .heavy_record
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Vec::with_capacity(room);
    }

    #[cfg(all(test, feature = "dev-tools"))]
    pub(crate) fn heavy_record(&self) -> Vec<HeavyRec> {
        self.shared
            .heavy_record
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    #[cfg(all(test, feature = "dev-tools"))]
    pub(crate) fn boundary_allocations(&self) -> [u64; 2] {
        [
            self.shared.boundary_allocations.load(Ordering::SeqCst),
            self.shared.control_allocations.load(Ordering::SeqCst),
        ]
    }

    #[cfg(all(test, feature = "dev-tools"))]
    pub(crate) fn arm_boundary_control(&self) {
        self.shared.boundary_control.store(true, Ordering::SeqCst);
    }

    pub fn first_frame(&self) -> Option<TimeUs> {
        let t = self.shared.first_frame.load(Ordering::Acquire);
        (t != i64::MIN).then_some(TimeUs(t))
    }

    pub fn exit(self) -> RenderEnd {
        let by = Instant::now() + self.exit_timeout;
        self.exit_by(by)
    }

    pub fn exit_by(self, by: Instant) -> RenderEnd {
        let by = by.min(Instant::now() + self.exit_timeout);
        let left = || by.saturating_duration_since(Instant::now());
        self.send(RenderMsg::Exit);
        let end = match self.ended.recv_timeout(left()) {
            Err(mpsc::RecvTimeoutError::Timeout) => RenderEnd::Stuck,
            _ => match self.handle.join() {
                Ok(()) => RenderEnd::Joined,
                Err(payload) => RenderEnd::Panicked(game::coord::JobPanic::of(&*payload).0),
            },
        };
        if end.released()
            && let Some(reporter) = self.reporter
        {
            let _ = reporter.join(left());
        }
        if let Some(token) = self.scripts.inactive() {
            self.scripts.retire(Quiet::Inactive(token));
        }
        end
    }

    #[cfg(any(test, feature = "dev-tools"))]
    pub fn set_timeouts(&mut self, answer: Duration, exit: Duration) {
        self.answer_timeout = answer;
        self.finish_timeout = answer;
        self.exit_timeout = exit;
    }
}

impl crate::result_present::Publish for RenderLink {
    fn begin(&mut self) -> u64 {
        self.begin_result()
    }
    fn end(&mut self) {
        self.end_result();
    }
    fn request(&mut self) -> u64 {
        self.next_request()
    }
    fn show(&mut self, p: ResultPresentation) {
        self.show_result(p);
    }
    fn pin(
        &mut self,
        at: TimeUs,
        gate: Option<TimeUs>,
    ) -> Option<(Option<ViewKey>, Option<skin_model::ResultTiming>)> {
        self.pin_result(at, gate)
    }
    fn timing(&self) -> Option<skin_model::ResultTiming> {
        self.presented_timing()
    }
    fn origin(&self) -> Option<TimeUs> {
        self.presented_origin()
    }
}

fn pin_ready(
    book: &mut render::LabelBook,
    prepared: &crate::decision_side::PreparedStrings,
    chart: &std::path::Path,
    revision: u64,
    strings: &skin_model::DecisionStrings,
    lifetime: u64,
) -> Option<(usize, render::Gen, skin_model::DecisionTiming)> {
    let (slot, generation) = ready_slot(book, chart, revision)?;
    if !crate::decision_side::prepared_holds(prepared, slot, generation, strings) {
        return None;
    }
    book.pin(chart, revision, lifetime)
}

#[cfg(feature = "dev-tools")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DecisionSkin {
    None,
    Installed,
    Refused,
}

fn ready_slot(
    book: &render::LabelBook,
    chart: &std::path::Path,
    revision: u64,
) -> Option<(usize, render::Gen)> {
    (0..render::LABEL_SLOTS).find_map(|i| match book.state(i) {
        Some(render::LabelState::Ready {
            generation, key, ..
        }) if key.chart == chart && key.revision == revision => Some((i, *generation)),
        _ => None,
    })
}

pub struct PendingLoad(Receiver<Result<(), RenderError>>);

impl PendingLoad {
    #[cfg(test)]
    pub(crate) const fn answered_on(rx: Receiver<Result<(), RenderError>>) -> Self {
        Self(rx)
    }

    pub fn wait_serving(
        self,
        link: &RenderLink,
        mut serve: impl FnMut() -> bool,
    ) -> Result<(), ScreenError> {
        let deadline = Instant::now() + link.answer_timeout;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match self.0.recv_timeout(left.min(CANCEL_POLL)) {
                Ok(ready) => return Ok(ready?),
                Err(mpsc::RecvTimeoutError::Disconnected) => return Err(link.ended()),
                Err(mpsc::RecvTimeoutError::Timeout) if left.is_zero() => {
                    return Err(ScreenError::NoAnswer);
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    if serve() {
                        return Ok(());
                    }
                }
            }
        }
    }
}

fn at_step(shared: &Shared, clock: QpcClock, tx: &Sender<RenderMsg>, bound: Duration) -> AtStep {
    let mut producer = shared.producer();
    let mut slot = shared.loading_slot();
    if !slot.held {
        return AtStep::Revealed;
    }
    let lifetime = slot.lifetime;
    let mut w = shared.reveal.load(Ordering::SeqCst);
    if w == reveal::word(lifetime, reveal::ARMED) {
        let now = clock.now();
        #[cfg(test)]
        let now = match shared.reveal_clock.load(Ordering::SeqCst) {
            i64::MIN => now,
            at => TimeUs(at),
        };
        let bound = i64::try_from(bound.as_micros()).unwrap_or(i64::MAX);
        let latest = shared.reveal_latest.load(Ordering::SeqCst);
        if now.0 < latest.saturating_add(bound) {
            return AtStep::Pending;
        }
        crate::render_report::report(format_args!(
            "render: no frame revealed the loading state within {} ms of its deadline",
            bound / 1_000
        ));
        #[cfg(test)]
        run_hook(&shared.bound_cas[0]);
        let _ = refuse_armed(shared, lifetime);
        #[cfg(test)]
        run_hook(&shared.bound_cas[1]);
        w = shared.reveal.load(Ordering::SeqCst);
    }
    if w & reveal::CLOSED != 0 || w == reveal::word(lifetime, reveal::REFUSED) {
        return AtStep::Refused;
    }
    if w == reveal::word(lifetime, reveal::REVEALED) {
        return AtStep::Revealed;
    }
    slot.held = false;
    if let Some(state) = producer.as_mut().filter(|s| s.lifetime() == lifetime) {
        let update = state.restart(clock.now());
        slot.offer(lifetime, None, Some(Box::new(update)));
    }
    if !slot.signaled {
        slot.signaled = true;
        let _ = tx.send(RenderMsg::Loading(lifetime));
    }
    AtStep::Revealed
}

#[cfg(test)]
fn run_hook(hook: &RevealHook) {
    let hook = hook.0.lock().unwrap_or_else(PoisonError::into_inner).take();
    if let Some(hook) = hook {
        hook();
    }
}

fn cancel_lifetime(shared: &Shared, lifetime: u64) {
    let token = shared
        .reveal_cancel
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    if let Some((l, cancel)) = token.as_ref()
        && *l == lifetime
    {
        cancel.cancel();
    }
}

fn close_word(shared: &Shared) {
    let w = shared.reveal.fetch_or(reveal::CLOSED, Ordering::SeqCst);
    cancel_lifetime(shared, reveal::lifetime(w));
}

fn claim_play(shared: &Shared, command: game::DecisionCommand) -> bool {
    loop {
        let w = shared.reveal.load(Ordering::SeqCst);
        let lifetime = reveal::lifetime(w);
        if w & !reveal::CLOSED == reveal::word(lifetime, reveal::REVEALED) {
            return false;
        }
        if command == game::DecisionCommand::Skip
            || w != reveal::word(lifetime, reveal::ARMED)
            || refuse_armed(shared, lifetime)
        {
            return true;
        }
    }
}

fn refuse_current(shared: &Shared) -> bool {
    let w = shared.reveal.load(Ordering::SeqCst);
    w == reveal::word(reveal::lifetime(w), reveal::ARMED)
        && refuse_armed(shared, reveal::lifetime(w))
}

struct RevealOrder {
    shared: Arc<Shared>,
    lifetime: u64,
}

impl crate::play::early::RevealWord for RevealOrder {
    fn refuse(&self) -> bool {
        refuse_armed(&self.shared, self.lifetime) || !self.revealed()
    }

    fn revealed(&self) -> bool {
        self.shared.reveal.load(Ordering::SeqCst) & !reveal::CLOSED
            == reveal::word(self.lifetime, reveal::REVEALED)
    }

    fn cancel(&self) -> skin_beatoraja::Cancel {
        let token = self
            .shared
            .reveal_cancel
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        match token.as_ref() {
            Some((l, cancel)) if *l == self.lifetime => cancel.clone(),
            _ => {
                let cancel = skin_beatoraja::Cancel::new();
                cancel.cancel();
                cancel
            }
        }
    }
}

fn refuse_armed(shared: &Shared, lifetime: u64) -> bool {
    shared
        .reveal
        .compare_exchange(
            reveal::word(lifetime, reveal::ARMED),
            reveal::word(lifetime, reveal::REFUSED),
            Ordering::SeqCst,
            Ordering::SeqCst,
        )
        .is_ok()
}

fn reveal_armed(shared: &Shared, lifetime: u64, now: TimeUs) -> bool {
    let won = shared
        .reveal
        .compare_exchange(
            reveal::word(lifetime, reveal::ARMED),
            reveal::word(lifetime, reveal::REVEALED),
            Ordering::SeqCst,
            Ordering::SeqCst,
        )
        .is_ok();
    if !won {
        return false;
    }
    #[cfg(test)]
    {
        let hook = shared
            .after_reveal_cas
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(hook) = hook {
            hook();
        }
    }
    cancel_lifetime(shared, lifetime);
    let taken = {
        let mut producer = shared.producer();
        let mut slot = shared.loading_slot();
        if slot.lifetime != lifetime || !std::mem::take(&mut slot.held) {
            false
        } else {
            if let Some(state) = producer.as_mut().filter(|s| s.lifetime() == lifetime) {
                let update = state.restart(now);
                slot.offer(lifetime, None, Some(Box::new(update)));
            }
            slot.signaled = true;
            true
        }
    };
    shared.game_wake.wake();
    taken
}

#[derive(Clone)]
pub struct EarlySender {
    tx: Sender<RenderMsg>,
    shared: Arc<Shared>,
    requests: Arc<AtomicU64>,
    answer_timeout: Duration,
}

impl std::fmt::Debug for EarlySender {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EarlySender").finish_non_exhaustive()
    }
}

impl EarlySender {
    fn begin(
        &self,
        attempt: AttemptPart,
        skin: AttemptSkin,
        adopts: Option<u64>,
    ) -> PendingAttempt {
        let request = self.requests.fetch_add(1, Ordering::Relaxed) + 1;
        let (reply, rx) = mpsc::sync_channel(1);
        let lifetime = self.shared.current_lifetime();
        let _ = self.tx.send(RenderMsg::PrepareAttempt {
            request,
            lifetime,
            attempt,
            skin,
            reply,
            adopts,
        });
        PendingAttempt {
            request,
            rx,
            bound: Instant::now() + self.answer_timeout,
            tx: self.tx.clone(),
            shared: Arc::clone(&self.shared),
            open: true,
        }
    }

    #[cfg(all(test, feature = "dev-tools"))]
    pub fn begin_early(&self, bundle: Arc<SkinBundle>) -> PendingAttempt {
        self.begin_early_with(bundle, false)
    }

    pub fn begin_early_with(&self, bundle: Arc<SkinBundle>, falls_back: bool) -> PendingAttempt {
        self.begin(
            AttemptPart::Early { falls_back },
            AttemptSkin::Specialized(bundle),
            None,
        )
    }

    pub fn discard(&self, request: u64) {
        let _ = self.tx.send(RenderMsg::Discard(request));
    }
}

#[derive(Debug)]
pub struct PendingAttempt {
    request: u64,
    rx: Receiver<Result<Answered, RenderError>>,
    bound: Instant,
    tx: Sender<RenderMsg>,
    shared: Arc<Shared>,
    open: bool,
}

impl PendingAttempt {
    pub const fn request(&self) -> u64 {
        self.request
    }

    pub fn wait_until(
        &mut self,
        until: Option<Instant>,
        mut cancelled: impl FnMut() -> bool,
    ) -> Option<Result<Answered, ScreenError>> {
        loop {
            let end = until.map_or(self.bound, |u| u.min(self.bound));
            let left = end.saturating_duration_since(Instant::now());
            match self.rx.recv_timeout(left.min(CANCEL_POLL)) {
                Ok(answer) => {
                    self.open = false;
                    return Some(answer.map_err(ScreenError::from));
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    self.open = false;
                    return Some(Err(ended(&self.shared)));
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {}
            }
            if cancelled() {
                self.discard();
                return Some(Ok(Answered {
                    preparation: Preparation::Cancelled,
                    screen: game::ScreenKey::default(),
                    adopted: false,
                }));
            }
            let now = Instant::now();
            if now >= self.bound {
                self.discard();
                return Some(Err(ScreenError::NoAnswer));
            }
            if until.is_some_and(|u| now >= u) {
                return None;
            }
        }
    }

    #[cfg(all(test, feature = "dev-tools"))]
    pub fn try_answer(&mut self) -> Option<Result<Answered, ScreenError>> {
        if !self.open {
            return None;
        }
        match self.rx.try_recv() {
            Ok(answer) => {
                self.open = false;
                Some(answer.map_err(ScreenError::from))
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                self.open = false;
                Some(Err(ended(&self.shared)))
            }
            Err(mpsc::TryRecvError::Empty) => None,
        }
    }

    fn discard(&mut self) {
        if self.open {
            self.open = false;
            let _ = self.tx.send(RenderMsg::Discard(self.request));
        }
    }
}

impl Drop for PendingAttempt {
    fn drop(&mut self) {
        self.discard();
    }
}

#[derive(Debug)]
pub struct PendingSelect {
    request: u64,
    rx: Receiver<Result<Preparation, RenderError>>,
    deadline: Instant,
    shared: Arc<Shared>,
    settled: bool,
}

impl PendingSelect {
    pub fn poll(&mut self, slice: Duration) -> Option<Result<Preparation, ScreenError>> {
        if self.settled {
            return None;
        }
        match self.rx.recv_timeout(slice) {
            Ok(answer) => {
                self.settled = true;
                Some(answer.map_err(ScreenError::from))
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                self.settled = true;
                Some(Err(ended(&self.shared)))
            }
            Err(mpsc::RecvTimeoutError::Timeout) if Instant::now() >= self.deadline => {
                Some(if self.withdraw() {
                    Ok(Preparation::Ready)
                } else {
                    Err(ScreenError::NoAnswer)
                })
            }
            Err(mpsc::RecvTimeoutError::Timeout) => None,
        }
    }

    #[cfg(test)]
    pub fn wait(mut self) -> Result<Preparation, ScreenError> {
        loop {
            if let Some(answer) = self.poll(CANCEL_POLL) {
                return answer;
            }
        }
    }

    fn withdraw(&mut self) -> bool {
        if std::mem::replace(&mut self.settled, true) {
            return false;
        }
        let mut commits = self.shared.commits();
        if commits.committed >= self.request {
            return true;
        }
        commits.withdrawn = commits.withdrawn.max(self.request);
        false
    }
}

impl Drop for PendingSelect {
    fn drop(&mut self) {
        self.withdraw();
    }
}

type PrefetchRequest = (u64, SelectionUpdate, Option<mpsc::SyncSender<()>>);

#[derive(Debug)]
pub struct PendingPrefetch {
    rx: Receiver<()>,
    bound: Duration,
    shared: Arc<Shared>,
}

impl PendingPrefetch {
    pub fn wait(self, mut stop: impl FnMut() -> bool) -> bool {
        let deadline = Instant::now() + self.bound;
        loop {
            match self.rx.recv_timeout(CANCEL_POLL) {
                Ok(()) => return true,
                Err(mpsc::RecvTimeoutError::Disconnected) => return false,
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    if stop()
                        || self.shared.failed.load(Ordering::Acquire)
                        || Instant::now() >= deadline
                    {
                        return false;
                    }
                }
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PagesAnswer {
    Ready,
    Cancelled,
    Refused(String),
    Lost,
}

#[derive(Debug)]
pub struct PendingPages {
    ticket: u64,
    rx: Receiver<PagesAnswer>,
    shared: Arc<Shared>,
    settled: bool,
}

impl PendingPages {
    pub fn poll(&mut self, slice: Duration) -> Option<Result<PagesAnswer, ScreenError>> {
        if self.settled {
            return None;
        }
        match self.rx.recv_timeout(slice) {
            Ok(answer) => {
                self.settled = true;
                Some(Ok(answer))
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                self.settled = true;
                Some(Err(ended(&self.shared)))
            }
            Err(mpsc::RecvTimeoutError::Timeout) => None,
        }
    }

    pub const fn settled(&self) -> bool {
        self.settled
    }

    pub fn withdraw(&mut self) -> bool {
        if std::mem::replace(&mut self.settled, true) {
            return false;
        }
        let mut marks = self.shared.pages();
        if marks.published >= self.ticket {
            return true;
        }
        marks.withdrawn = marks.withdrawn.max(self.ticket);
        false
    }
}

impl Drop for PendingPages {
    fn drop(&mut self) {
        self.withdraw();
    }
}

pub(crate) const SELECT_SLICE: Duration = Duration::from_millis(1);

#[derive(Debug, Default)]
pub enum SkinState {
    #[default]
    Ready,
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "production selects no declarative skin yet")
    )]
    Selecting(PendingSelect),
    Refused(String),
}

impl SkinState {
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "production selects no declarative skin yet")
    )]
    pub fn select(&mut self, render: &RenderLink, skin: Option<Arc<SkinBundle>>) {
        *self = Self::Ready;
        *self = Self::Selecting(render.select(ScreenKind::Play, skin));
    }

    pub fn ready(&mut self) -> Result<(), String> {
        if let Self::Selecting(pending) = self {
            let Some(answer) = pending.poll(SELECT_SLICE) else {
                return Err(Label::SkinPreparing.text().to_owned());
            };
            *self = Self::answered(answer);
        }
        match self {
            Self::Refused(notice) => Err(notice.clone()),
            Self::Ready | Self::Selecting(_) => Ok(()),
        }
    }

    pub fn answered(answer: Result<Preparation, ScreenError>) -> Self {
        match answer {
            Ok(Preparation::Ready) => Self::Ready,
            Ok(Preparation::Refused(why)) => {
                crate::render_report::report(format_args!(
                    "render: the play skin was refused: {why}"
                ));
                Self::Refused(
                    Message::SkinUnusable {
                        why: &why.to_string(),
                    }
                    .text(),
                )
            }
            Ok(Preparation::Cancelled | Preparation::Missed) => {
                Self::Refused(Label::SkinCancelled.text().to_owned())
            }
            Err(e) => {
                crate::render_report::report(format_args!(
                    "render: the play skin cannot be installed: {}",
                    Chain(&e)
                ));
                Self::Refused(
                    Message::SkinCannotPrepare {
                        why: &Chain(&e).to_string(),
                    }
                    .text(),
                )
            }
        }
    }
}

#[cfg(any(test, feature = "dev-tools"))]
pub fn spawn(
    make: MakeScreen,
    chart: Option<Arc<Chart>>,
    section: Option<Section>,
    clock: QpcClock,
    view: View,
    measure: Measure,
    frames: Box<dyn FrameSink>,
) -> Result<RenderLink, ScreenError> {
    spawn_until(
        make,
        chart,
        section,
        clock,
        view,
        measure,
        frames,
        Instant::now() + startup_bound(),
        Arc::new(|| false),
    )
}

#[cfg(any(test, feature = "dev-tools"))]
fn startup_bound() -> Duration {
    #[cfg(test)]
    return hook_bound();
    #[cfg(not(test))]
    STARTUP_TIMEOUT
}

pub type Cancel = Arc<dyn Fn() -> bool + Send + Sync>;

#[expect(
    clippy::too_many_arguments,
    reason = "spawn's inputs, beside the startup's deadline and its cancel"
)]
pub fn spawn_until(
    mut make: MakeScreen,
    chart: Option<Arc<Chart>>,
    section: Option<Section>,
    clock: QpcClock,
    view: View,
    measure: Measure,
    frames: Box<dyn FrameSink>,
    deadline: Instant,
    cancelled: Cancel,
) -> Result<RenderLink, ScreenError> {
    let (producer, reporter) = match crate::render_report::start(crate::log_file::warn_sink()) {
        Ok((p, r)) => (Some(p), Some(r)),
        Err(e) => {
            crate::render_report::report(format_args!(
                "render: the report thread cannot start, render lines go to stderr only: {e}"
            ));
            (None, None)
        }
    };
    let (tx, rx) = mpsc::channel();
    let (ready_tx, ready_rx) = mpsc::sync_channel(1);
    let shared = Arc::new(Shared::new());
    let thread_shared = Arc::clone(&shared);
    let scripts = Scripts::new();
    let thread_scripts = scripts.clone();
    let (ended_tx, ended) = mpsc::sync_channel::<()>(0);
    let thread_cancelled = Arc::clone(&cancelled);
    let handle = std::thread::Builder::new()
        .name("render".into())
        .spawn(move || {
            let _ended = ended_tx;
            let ready_tx = ready_tx;
            match producer {
                Some(p) => crate::render_report::install(p),
                None => crate::render_report::stderr_only(),
            }
            let _orphan = thread_scripts.orphan_guard();
            let _unwinding = Unwinding(Arc::clone(&thread_shared));
            #[cfg(feature = "dev-tools")]
            crate::alloc_count::tag(crate::alloc_count::Tag::Render);
            #[cfg(feature = "dev-tools")]
            crate::dev::read_result_faults();
            #[cfg(feature = "dev-tools")]
            crate::dev::read_bga_faults();
            #[cfg(feature = "dev-tools")]
            crate::dev::read_render_faults();
            #[cfg(feature = "dev-tools")]
            crate::dev::read_script_switches();
            let residency = Residency {
                holder: render::ResidencyHolder::default(),
                clock,
            };
            let built = startup_build(
                &mut make,
                chart.as_deref(),
                section.as_ref(),
                deadline,
                &*thread_cancelled,
                &mut std::thread::sleep,
                &residency,
            );
            let screen = match built {
                Ok(screen) => {
                    thread_shared.built(screen.as_ref());
                    if !screen.launch_holds() {
                        thread_shared.end_launch(clock.now());
                    }
                    let _ = ready_tx.send(Ok(()));
                    screen
                }
                Err(e) => {
                    let _ = ready_tx.send(Err(e));
                    return;
                }
            };
            let heavy_seen = screen.heavy_ops().count;
            let launch = if screen.launch_holds() {
                Launch::default()
            } else {
                Launch::fixed()
            };
            let handoffs = crate::retire_worker::Handoffs::start(
                #[cfg(test)]
                Arc::clone(&thread_shared.worker_gate),
            );
            let mut r = Run {
                _unwinding: Unwinding(Arc::clone(&thread_shared)),
                screen: Some(screen),
                started: Instant::now(),
                launch,
                launch_step: String::new(),
                make,
                chart,
                section,
                clock,
                view,
                measure,
                frames,
                shared: thread_shared,
                end_page: (0, EndPage::default()),
                #[cfg(feature = "dev-tools")]
                rf_armed: 0,
                granted: false,
                chart_hand: None,
                pace_deadline: None,
                pages_hand: None,
                pages_owed: None,
                select_hand: None,
                creation_answered: false,
                released: None,
                #[cfg(feature = "dev-tools")]
                pages_retained: 0,
                staged_seen: false,
                image: Image::default(),
                first_frame: None,
                result_hold: None,
                interim: false,
                page_font: None,
                wait_page: None,
                wait_laid: false,
                extent: None,
                #[cfg(feature = "dev-tools")]
                slice_used: None,
                #[cfg(all(test, feature = "dev-tools"))]
                slice_clock_applied: (0, 0),
                applied: None,
                selected: None,
                play_selection: 0,
                committed: Committed::default(),
                specialized_in: None,
                loading_refused: None,
                paused: None,
                screen_pending: None,
                screen_resolved: None,
                requested: 0,
                attempt: None,
                early: None,
                early_tombstone: None,
                decision_drawn: None,
                prepared: None,
                chart_generation: 0,
                chart_table: None,
                staged_table: None,
                pool: PoolSide {
                    #[cfg(feature = "dev-tools")]
                    print: std::env::var(SELECTION_CHART_ENV).is_ok_and(|v| v == "1"),
                    ..PoolSide::default()
                },
                chart_targets: ChartTargets::default(),
                presentation: None,
                turntable: crate::turntable::Turntable::default(),
                app: crate::app_clock::AppClock::new(),
                page_turns: false,
                decision: None,
                decision_shown: None,
                reveal_arm: None,
                left_result: None,
                decision_screen: None,
                decision_side: None,
                #[cfg(feature = "dev-tools")]
                decision_record: None,
                #[cfg(feature = "dev-tools")]
                pending_decision: None,
                #[cfg(feature = "dev-tools")]
                decision_faults: crate::dev::DecisionFaults::read(),
                decision_want: None,
                bga_reply: None,
                bga_op: None,
                handoffs,
                allowance: None,
                heavy_seen,
                stalled: false,
                cut_off: false,
                result_unacked: false,
                regrow_due: false,
                loading_presented: None,
                loading_left: None,
                publish_due: false,
                result_changes: 0,
                destroy_allowed: true,
                decision_disabled: None,
                decision_next: 1,
                tuning: None,
                pointer: None,
                drag_seen: crate::pointer::Seen::default(),
                current: None,
                #[cfg(feature = "dev-tools")]
                ready: None,
                #[cfg(feature = "dev-tools")]
                gauge_looks: None,
                #[cfg(feature = "dev-tools")]
                menu_stats: crate::dev::MenuStats::default(),
                #[cfg(feature = "dev-tools")]
                select_stats: crate::dev::MenuStats::default(),
                #[cfg(feature = "dev-tools")]
                select_visit: None,
                #[cfg(feature = "dev-tools")]
                loading_stats: crate::dev::MenuStats::default(),
                selection: None,
                selection_states: 0,
                prefetch: None,
                prefetch_deferred: false,
                scripts: thread_scripts,
                result: None,
                result_disabled: None,
                #[cfg(feature = "dev-tools")]
                probe_view: None,
                #[cfg(feature = "dev-tools")]
                select_frames: crate::dev::ScreenFrames::default(),
                #[cfg(feature = "dev-tools")]
                result_frames: crate::dev::ScreenFrames::default(),
                #[cfg(feature = "dev-tools")]
                frames_view: None,
                #[cfg(feature = "dev-tools")]
                present_log: crate::dev::PresentLog::for_run(),
                residency,
                residency_logged: 0,
            };
            r.report_array_creation();
            r.run(&rx);
            #[cfg(feature = "dev-tools")]
            r.flush_screen_frames();
        })
        .map_err(ScreenError::Spawn)?;
    let answer = loop {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            break Err(ScreenError::NoStart);
        }
        match ready_rx.recv_timeout(left.min(CANCEL_POLL)) {
            Ok(answer) => break Ok(answer),
            Err(mpsc::RecvTimeoutError::Timeout) if cancelled() => {
                break Err(ScreenError::Cancelled);
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                break Err(ScreenError::EndedWhileStarting);
            }
        }
    };
    let answer = match answer {
        Ok(answer) => answer,
        // Joined only until the deadline: its unwinding may drop a device
        // the driver holds.
        Err(ScreenError::EndedWhileStarting) => {
            return Err(match crate::join_by(handle, end_by(deadline)) {
                Some(Err(payload)) => {
                    ScreenError::PanickedWhileStarting(game::coord::JobPanic::of(&*payload).0)
                }
                Some(Ok(())) => ScreenError::EndedWhileStarting,
                None => ScreenError::LeftRunning(Box::new(ScreenError::EndedWhileStarting)),
            });
        }
        Err(e) => return Err(e),
    };
    match answer {
        Ok(()) => Ok(RenderLink {
            tx,
            shared,
            handle,
            ended,
            answer_timeout: LOAD_TIMEOUT,
            exit_timeout: EXIT_TIMEOUT,
            finish_timeout: FINISH_TIMEOUT,
            end_pages: AtomicU64::new(0),
            requests: Arc::new(AtomicU64::new(0)),
            page_uploads: AtomicU64::new(0),
            clock,
            scripts,
            result_lifetimes: AtomicU64::new(0),
            result_holds: AtomicU64::new(0),
            reporter,
        }),
        Err(e) => {
            let e = if cancelled() {
                ScreenError::Cancelled
            } else {
                ScreenError::Render(e)
            };
            let by = end_by(deadline);
            let joined = crate::join_by(handle, by).is_some();
            if let Some(r) = reporter {
                let _ = r.join(by.saturating_duration_since(Instant::now()));
            }
            Err(match e {
                e @ ScreenError::Cancelled => e,
                e if !joined => ScreenError::LeftRunning(Box::new(e)),
                e => e,
            })
        }
    }
}

fn end_by(deadline: Instant) -> Instant {
    deadline.min(Instant::now() + EXIT_TIMEOUT)
}

fn startup_build(
    make: &mut MakeScreen,
    chart: Option<&Chart>,
    section: Option<&Section>,
    deadline: Instant,
    cancelled: &dyn Fn() -> bool,
    pause: &mut dyn FnMut(Duration),
    residency: &Residency,
) -> Result<Box<dyn Screen>, RenderError> {
    let mut builds = 1;
    loop {
        #[cfg(feature = "dev-tools")]
        crate::dev::startup_faults();
        crate::log_file::capture_gpu_errors(true);
        let built = build(
            make,
            &mut None,
            &mut Committed::default(),
            chart,
            section,
            false,
            &mut None,
            &mut None,
            residency,
        );
        crate::log_file::capture_gpu_errors(false);
        let e = match built {
            Ok(screen) => return Ok(screen),
            Err(e) => e,
        };
        if !e.is_retryable_configure() {
            return Err(e);
        }
        let again = builds < STARTUP_BUILDS && Instant::now() + STARTUP_RETRY < deadline;
        crate::render_report::report(format_args!(
            "render: the window's surface refused its configuration (build {builds} of at most {STARTUP_BUILDS}{}): {}",
            if again { ", built again" } else { "" },
            Chain(&e)
        ));
        if !again {
            return Err(e);
        }
        builds += 1;
        pause(STARTUP_RETRY);
        if cancelled() || Instant::now() >= deadline {
            return Err(e);
        }
    }
}

fn take_loading(
    mode: Mode,
    lifetime: u64,
    page: Option<Box<MenuPage>>,
    update: Option<Box<LoadingUpdate>>,
) -> Mode {
    match mode {
        Mode::Menu {
            page: shown,
            update: applied,
            changed,
            loading: Some(l),
        } if l == lifetime => {
            let changed = changed || page.is_some();
            let update = match update {
                Some(u) if newer(applied.as_deref(), &u) => Some(u),
                _ => applied,
            };
            Mode::Menu {
                page: page.unwrap_or(shown),
                update,
                changed,
                loading: Some(lifetime),
            }
        }
        _ => Mode::Menu {
            page: page.unwrap_or_default(),
            update,
            changed: true,
            loading: Some(lifetime),
        },
    }
}

#[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
pub(crate) fn loading_frame_of(
    lifetime: u64,
    now: TimeUs,
    update: Option<&LoadingUpdate>,
    snapshot: Option<&game::adjustment::PresentationSnapshot>,
    turntable: i32,
    app: skin_model::AppReadouts,
) -> LoadingFrame<'static> {
    let settings = snapshot.or_else(|| update.and_then(|u| u.settings.as_ref()));
    let (lanes, readouts, display_offset) = match settings {
        Some(s) => {
            let (lanes, readouts) =
                render::presentation::frame(s, None, None, Speed::NORMAL, false);
            (lanes, readouts, TimeUs(s.display_offset_us))
        }
        None => (
            skin_model::LaneView::NONE,
            skin_model::FrameReadouts::UNAVAILABLE,
            TimeUs(0),
        ),
    };
    let (since, percent, gauge, play_level, text, autoplay, lane_option) = match update {
        Some(u) => (
            u.origin,
            i32::from(u.percent),
            u.gauge,
            u.chart.play_level,
            u.revision,
            u.autoplay,
            u.lane_option,
        ),
        None => (now, 0, None, None, 0, false, 0),
    };
    let (difficulty, bga, length) = update.map_or((None, None, None), |u| {
        (u.chart.difficulty, u.chart.bga, u.chart.length_us)
    });
    let remaining = update
        .filter(|u| !u.practice)
        .and_then(|u| {
            if u.autoplay {
                length
            } else {
                u.chart.last_note_end
            }
        })
        .map(game::finish_point);
    let tempo = update.and_then(|u| u.chart.tempo.as_ref());
    let speed = render::presentation::loading(
        settings,
        tempo,
        update.and_then(|u| u.chart.main),
        tempo.and_then(crate::attempt_context::bpm_range),
    );
    LoadingFrame {
        difficulty,
        bga,
        length,
        remaining,
        score: update.and_then(|u| u.score),
        lifetime,
        now,
        load: skin_model::LoadState { since, percent },
        target: [1_920, 1_080],
        layout: &skin_model::Layout::AUTHOR,
        turntable,
        lanes,
        covers: readouts.covers,
        display_offset,
        fix_hispeed: readouts.fix_hispeed,
        readouts: speed,
        gauge,
        play_level,
        autoplay,
        lane_option,
        text,
        app,
    }
}

#[cfg(feature = "dev-tools")]
#[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
fn loading_values(
    frame: &LoadingFrame<'_>,
    snapshot: Option<&game::adjustment::PresentationSnapshot>,
) -> crate::measure::ValuesStamp {
    crate::measure::ValuesStamp {
        ready_generation: snapshot.map(|s| s.generation),
        gauge_look: frame.gauge.map(|g| g.look),
        gauge_value: frame.gauge.map(|g| g.start.0),
        readouts: skin_model::FrameReadouts {
            covers: frame.covers,
            fix_hispeed: frame.fix_hispeed,
            bpm_current_x100: frame.readouts.bpm_current_x100,
            hispeed_x100: frame.readouts.hispeed_x100,
            duration: frame.readouts.duration,
            duration_variants: frame.readouts.duration_variants,
            ..skin_model::FrameReadouts::UNAVAILABLE
        },
        bpm_range: frame.readouts.bpm_range,
        lane_option: Some(frame.lane_option),
    }
}

#[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
fn play_presentation(
    reader: Option<&mut game::adjustment::PresentationReader>,
    current: Option<&(game::AttemptTempo, u64)>,
    now: TimeUs,
) -> (
    skin_model::LaneView,
    skin_model::FrameReadouts,
    TimeUs,
    Option<u32>,
) {
    let Some(reader) = reader else {
        return (
            skin_model::LaneView::NONE,
            skin_model::FrameReadouts::UNAVAILABLE,
            TimeUs(0),
            None,
        );
    };
    let s = *reader.read();
    let offset = TimeUs(s.display_offset_us);
    let (lanes, readouts) = match current {
        Some((tempo, epoch)) => {
            let head = TimeUs(now.0.saturating_add(offset.0));
            render::presentation::frame(
                &s,
                game::adjustment::TempoMap::bpm_at(tempo, head),
                tempo.references().ok(),
                tempo.speed(),
                s.epoch == *epoch,
            )
        }
        None => render::presentation::frame(&s, None, None, Speed::NORMAL, false),
    };
    (lanes, readouts, offset, Some(s.generation))
}

#[cfg(feature = "dev-tools")]
#[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
const fn screen_kind(mode: &Mode, decision: bool, page_turns: bool) -> crate::measure::ScreenKind {
    use crate::measure::ScreenKind as K;
    match mode {
        Mode::Idle | Mode::Splash { .. } => K::Splash,
        Mode::Play { .. } => K::Play,
        Mode::End => K::End,
        Mode::Selection => K::Selection,
        Mode::Result | Mode::ResultPending => K::Result,
        Mode::Menu {
            loading: Some(_), ..
        } => K::Loading,
        Mode::Decision => K::Decision,
        Mode::Menu { .. } if decision => K::Decision,
        Mode::Menu { .. } if page_turns => K::Practice,
        Mode::Menu { .. } => K::Page,
    }
}

#[cfg(feature = "dev-tools")]
#[derive(Clone, Copy, Debug, Default)]
struct StageFacts {
    decision: Option<(u64, crate::measure::DecisionDrawnAs)>,
    deciding: bool,
    page_turns: bool,
    selection: Option<(u64, bool)>,
    skin_loading: bool,
    play: Option<TimeUs>,
    view: Option<crate::measure::ViewStamp>,
    result: Option<crate::measure::ResultStamp>,
}

#[cfg(feature = "dev-tools")]
#[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
fn stage_of(mode: &Mode, f: &StageFacts) -> crate::measure::Stage {
    use crate::measure::{DecisionDrawnAs as D, Drew, ResultPath, Stage, State};
    let stage = |state, lifetime, drew| Stage {
        state,
        lifetime,
        drew,
    };
    let result = |path: Option<ResultPath>| {
        let lifetime = f.result.and_then(|r| r.id).map_or(0, |id| id.seq);
        let drew = match path {
            Some(ResultPath::Skin) => Drew::Skin,
            Some(ResultPath::Refused) => Drew::Refused,
            Some(ResultPath::Pending) => Drew::Pending,
            Some(ResultPath::BuiltIn) | None => Drew::BuiltIn,
        };
        stage(State::Result, lifetime, drew)
    };
    let decision = || {
        let (lifetime, drew) = f.decision.map_or((0, Drew::BuiltIn), |(l, d)| {
            (
                l,
                match d {
                    D::Skin => Drew::Skin,
                    D::BuiltIn => Drew::BuiltIn,
                    D::Fallback => Drew::Fallback,
                    D::Ended => Drew::Ended,
                },
            )
        });
        stage(State::Decision, lifetime, drew)
    };
    match mode {
        Mode::Idle | Mode::Splash { .. } => Stage::plain(State::Splash),
        Mode::Play { state_origin, .. } => {
            let state = match (f.play, f.view) {
                (Some(t), Some(v)) => crate::measure::play_phase(t, &v),
                _ => State::PlayPending,
            };
            stage(state, state_origin.0.unsigned_abs(), Drew::Plain)
        }
        Mode::End => result(None),
        Mode::Result => result(f.result.map(|r| r.path)),
        Mode::ResultPending => result(Some(crate::measure::ResultPath::Pending)),
        Mode::Selection => {
            let (lifetime, skinned) = f.selection.unwrap_or((0, false));
            let drew = if skinned { Drew::Skin } else { Drew::BuiltIn };
            stage(State::Selection, lifetime, drew)
        }
        Mode::Menu {
            loading: Some(lifetime),
            ..
        } => {
            let drew = if f.skin_loading {
                Drew::Skin
            } else {
                Drew::Pending
            };
            stage(State::Loading, *lifetime, drew)
        }
        Mode::Decision => decision(),
        Mode::Menu { .. } if f.deciding => decision(),
        Mode::Menu { .. } if f.page_turns => Stage::plain(State::Practice),
        Mode::Menu { .. } => Stage::plain(State::Page),
    }
}

const fn attempt_token(request: u64, device: u64) -> PreparedToken {
    PreparedToken {
        request,
        device,
        kind: ScreenKind::Play,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Presented {
    Ordinary,
    Committed,
    Staged {
        token: PreparedToken,
        loadend: Option<TimeUs>,
    },
    Placeholder,
}

#[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
fn candidate_of(
    prepared: Option<&Prepared>,
    early: Option<&EarlyRecord>,
    attempt: Option<&Preparing>,
    screen: &dyn Screen,
) -> Option<Candidate> {
    if let Some(p) = prepared {
        return Some(p.candidate());
    }
    let drawable = screen.staged_drawable()?;
    if let Some(r) = early.filter(|r| r.answered == Some(drawable)) {
        return Some(Candidate {
            token: drawable,
            lifetime: r.lifetime,
            declarative: true,
            loadend: r.bundle.skin().loadend(),
        });
    }
    attempt
        .filter(|p| p.adopted && p.request == drawable.request)
        .map(|p| Candidate {
            token: drawable,
            lifetime: p.lifetime,
            declarative: true,
            loadend: p.skin.as_ref().and_then(|b| b.skin().loadend()),
        })
}

#[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
fn presentation_of(
    committed: &Committed,
    specialized_in: Option<u64>,
    prepared: Option<Candidate>,
    requested: u64,
    (staged, device): (Option<PreparedToken>, u64),
    lifetime: u64,
) -> Presented {
    if !committed.pending(ScreenKind::Play) {
        return Presented::Ordinary;
    }
    if let Some(p) = prepared
        && p.declarative
        && p.lifetime == Some(lifetime)
        && p.token.kind == ScreenKind::Play
        && p.token.request == requested
        && p.token.device == device
        && staged == Some(p.token)
    {
        return Presented::Staged {
            token: p.token,
            loadend: p.loadend,
        };
    }
    if specialized_in == Some(lifetime) && committed.get(ScreenKind::Play).is_some() {
        Presented::Committed
    } else {
        Presented::Placeholder
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LoadingTarget {
    Staged(PreparedToken),
    Installed,
}

impl Run {
    fn after_preparing(&self, mode: Mode) -> Mode {
        let skinned = self.decision.is_some()
            && self
                .decision_shown
                .as_ref()
                .is_some_and(|s| s.slot.is_some());
        match mode {
            Mode::Decision if skinned => Mode::Decision,
            decision @ Mode::Menu { loading: None, .. } if self.decision.is_some() => decision,
            Mode::Idle if self.screen.is_some() && skinned => Mode::Decision,
            Mode::Idle | Mode::Decision if self.screen.is_some() => match &self.decision {
                Some(page) => Mode::Menu {
                    page: page.clone(),
                    update: None,
                    changed: true,
                    loading: None,
                },
                None => Mode::Idle,
            },
            other => after_preparing(other),
        }
    }
}

fn after_preparing(mode: Mode) -> Mode {
    match mode {
        Mode::Splash { pending } => Mode::Splash { pending },
        loading @ Mode::Menu {
            loading: Some(_), ..
        } => loading,
        _ => Mode::Idle,
    }
}

#[derive(Debug)]
pub struct PendingPrepare {
    rx: Receiver<Result<(), RenderError>>,
    bound: Instant,
}

impl PendingPrepare {
    fn poll(&self, until: Option<Instant>, shared: &Shared) -> Option<Result<(), ScreenError>> {
        let now = Instant::now();
        let wait = until
            .map_or(Duration::ZERO, |u| u.saturating_duration_since(now))
            .min(self.bound.saturating_duration_since(now))
            .min(CANCEL_POLL);
        match self.rx.recv_timeout(wait) {
            Ok(ready) => Some(ready.map_err(ScreenError::from)),
            Err(mpsc::RecvTimeoutError::Timeout) => {
                (Instant::now() >= self.bound).then_some(Err(ScreenError::NoAnswer))
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => Some(Err(ended(shared))),
        }
    }
}

fn begin_prepare(tx: &Sender<RenderMsg>, timeout: Duration) -> PendingPrepare {
    let (reply, rx) = mpsc::sync_channel(1);
    let _ = tx.send(RenderMsg::Prepare(reply));
    PendingPrepare {
        rx,
        bound: Instant::now() + timeout,
    }
}

#[derive(Debug)]
pub enum Recovered {
    Nothing,
    Running,
    Answered(Result<(), ScreenError>),
}

fn serve_recovery(
    shared: &Shared,
    tx: &Sender<RenderMsg>,
    timeout: Duration,
    until: Option<Instant>,
    report: bool,
) -> Recovered {
    let mut slot = shared
        .recovery
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    if matches!(*slot, Recovery::Idle) {
        if !shared.failed.load(Ordering::Acquire) {
            return Recovered::Nothing;
        }
        *slot = Recovery::Pending(begin_prepare(tx, timeout));
    }
    let answered = match &*slot {
        Recovery::Idle => return Recovered::Nothing,
        Recovery::Pending(pending) => match pending.poll(until, shared) {
            None => return Recovered::Running,
            Some(answered) => answered,
        },
        Recovery::Failed(_) if !report => return Recovered::Running,
        Recovery::Failed(_) => match std::mem::take(&mut *slot) {
            Recovery::Failed(e) => return Recovered::Answered(Err(e)),
            _ => return Recovered::Nothing,
        },
    };
    *slot = match answered {
        Err(e) if !report => Recovery::Failed(e),
        _ if !report => Recovery::Idle,
        answered => {
            *slot = Recovery::Idle;
            return Recovered::Answered(answered);
        }
    };
    Recovered::Running
}

#[derive(Debug, Default)]
pub enum Recovery {
    #[default]
    Idle,
    Pending(PendingPrepare),
    Failed(ScreenError),
}

pub struct RecoveryHandle {
    tx: Sender<RenderMsg>,
    shared: Arc<Shared>,
    timeout: Duration,
}

impl RecoveryHandle {
    pub fn look(&self) {
        let _ = serve_recovery(&self.shared, &self.tx, self.timeout, None, false);
    }

    pub fn take_decision_takeover(&self) -> Option<game::DecisionTakeover> {
        take_takeover(&self.shared)
    }

    pub fn end_decision(&self, lifetime: u64) {
        render::lock(&self.shared.labels).end(lifetime);
    }

    #[cfg(all(test, feature = "dev-tools"))]
    pub fn leave_takeover(&self, takeover: game::DecisionTakeover) {
        *self
            .shared
            .decision_takeover
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(takeover);
    }
}

fn take_takeover(shared: &Shared) -> Option<game::DecisionTakeover> {
    let mut slot = shared
        .decision_takeover
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let taken = slot.take();
    #[cfg(test)]
    shared.takeover_acks.look(taken.is_some());
    drop(slot);
    taken
}

#[cfg(test)]
#[derive(Debug, Default)]
pub struct TakeoverAcks {
    looks: AtomicU64,
    took: AtomicU64,
    drained: AtomicU64,
}

#[cfg(test)]
impl TakeoverAcks {
    fn look(&self, took: bool) {
        let n = self.looks.fetch_add(1, Ordering::AcqRel).saturating_add(1);
        if took {
            self.took.store(n, Ordering::Release);
        }
    }

    #[cfg(feature = "dev-tools")]
    pub fn looked_after(&self) -> bool {
        let took = self.took.load(Ordering::Acquire);
        took != 0 && self.looks.load(Ordering::Acquire) > took
    }

    #[cfg(feature = "dev-tools")]
    pub fn drained(&self) -> u64 {
        self.drained.load(Ordering::Acquire)
    }
}

fn ended(shared: &Shared) -> ScreenError {
    shared.failed.store(true, Ordering::Release);
    ScreenError::Ended
}

struct Unwinding(Arc<Shared>);

impl Drop for Unwinding {
    fn drop(&mut self) {
        if std::thread::panicking() {
            self.0.failed.store(true, Ordering::Release);
            self.0.game_wake.wake();
        }
    }
}

#[derive(Debug, Default)]
enum Slot {
    #[default]
    BuiltIn,
    Pending(Option<Installation>),
    Installed(Installation),
    Pages(Arc<PackedPages>),
}

#[derive(Debug, Default)]
struct Committed([Slot; 4]);

impl Committed {
    const KINDS: [ScreenKind; 4] = [
        ScreenKind::Play,
        ScreenKind::Selection,
        ScreenKind::Decision,
        ScreenKind::Result,
    ];

    const fn index(kind: ScreenKind) -> usize {
        match kind {
            ScreenKind::Play => 0,
            ScreenKind::Selection => 1,
            ScreenKind::Decision => 2,
            ScreenKind::Result => 3,
        }
    }

    fn get(&self, kind: ScreenKind) -> Option<&Installation> {
        match self.0.get(Self::index(kind)) {
            Some(Slot::Installed(i) | Slot::Pending(Some(i))) => Some(i),
            _ => None,
        }
    }

    fn set(&mut self, kind: ScreenKind, installation: Option<Installation>) {
        if let Some(entry) = self.0.get_mut(Self::index(kind)) {
            *entry = installation.map_or(Slot::BuiltIn, Slot::Installed);
        }
    }

    fn clear(&mut self, kind: ScreenKind) {
        self.set(kind, None);
    }

    fn set_pages(&mut self, kind: ScreenKind, pages: Arc<PackedPages>) {
        if let Some(entry) = self.0.get_mut(Self::index(kind)) {
            *entry = Slot::Pages(pages);
        }
    }

    fn pages(&self, kind: ScreenKind) -> Option<&Arc<PackedPages>> {
        match self.0.get(Self::index(kind)) {
            Some(Slot::Pages(p)) => Some(p),
            _ => None,
        }
    }

    fn atlas(&self, kind: ScreenKind) -> Option<AtlasId> {
        match self.0.get(Self::index(kind)) {
            Some(Slot::Installed(i) | Slot::Pending(Some(i))) => Some(i.bundle().atlas_id()),
            Some(Slot::Pages(p)) => Some(p.id()),
            _ => None,
        }
    }

    fn pend(&mut self, kind: ScreenKind, specialization: Option<Installation>) {
        if let Some(entry) = self.0.get_mut(Self::index(kind)) {
            *entry = Slot::Pending(specialization);
        }
    }

    fn pending(&self, kind: ScreenKind) -> bool {
        matches!(self.0.get(Self::index(kind)), Some(Slot::Pending(_)))
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "the factory and the page font it is handed, beside the restore's inputs and its two refusals"
)]
fn build(
    make: &mut MakeScreen,
    font: &mut Option<crate::menu_screen::PageFont>,
    committed: &mut Committed,
    chart: Option<&Chart>,
    section: Option<&Section>,
    disabled: bool,
    result_refused: &mut Option<String>,
    decision_refused: &mut Option<String>,
    residency: &Residency,
) -> Result<Box<dyn Screen>, RenderError> {
    let mut s = make(font)?;
    s.set_residency(residency.holder.clone(), residency.clock());
    match fill(
        s.as_mut(),
        committed,
        chart,
        section,
        disabled,
        result_refused,
        decision_refused,
    ) {
        Ok(()) => Ok(s),
        Err(e) => {
            if let Some(f) = s.take_page_font() {
                *font = Some(f);
            }
            Err(e)
        }
    }
}

pub(crate) struct Residency {
    pub(crate) holder: render::ResidencyHolder,
    pub(crate) clock: QpcClock,
}

impl Residency {
    fn clock(&self) -> Arc<dyn TimeSource> {
        Arc::new(self.clock)
    }
}

fn fill(
    s: &mut dyn Screen,
    committed: &mut Committed,
    chart: Option<&Chart>,
    section: Option<&Section>,
    disabled: bool,
    result_refused: &mut Option<String>,
    decision_refused: &mut Option<String>,
) -> Result<(), RenderError> {
    if disabled {
        s.disable_result();
    }
    for kind in Committed::KINDS {
        if let Some(pages) = committed.pages(kind).cloned() {
            match s.restore_pages(kind, &pages) {
                Ok(()) => {}
                Err(e) if e.is_refusal() => {
                    crate::render_report::report(format_args!(
                        "render: the {kind} skin's atlas was not restored, its screen draws its built-in presentation: {}",
                        Chain(&e)
                    ));
                    committed.clear(kind);
                    if kind == ScreenKind::Result {
                        *result_refused = Some(format!(
                            "the result skin was not restored on the screen built again: {}",
                            Chain(&e)
                        ));
                    }
                }
                Err(e) => return Err(e),
            }
            continue;
        }
        let Some(installation) = committed.get(kind).cloned() else {
            continue;
        };
        let restored = s.restore(kind, &installation);
        #[cfg(feature = "dev-tools")]
        let restored = match restored {
            Ok(()) if kind == ScreenKind::Result && crate::dev::refuse_result_restore() => {
                Err(RenderError::Skin(render::SkinError {
                    reason: "dev: the result's restore was refused".to_owned(),
                }))
            }
            other => other,
        };
        match restored {
            Ok(()) => {}
            Err(e) if committed.pending(kind) && e.is_refusal() => {
                crate::render_report::report(format_args!(
                    "render: the {kind} skin's specialization was not restored, the next attempt stages one again: {}",
                    Chain(&e)
                ));
                committed.pend(kind, None);
            }
            Err(e) if kind != ScreenKind::Play && e.is_refusal() => {
                crate::render_report::report(format_args!(
                    "render: the {kind} skin was not restored, its screen draws its built-in presentation: {}",
                    Chain(&e)
                ));
                committed.clear(kind);
                if kind == ScreenKind::Result {
                    *result_refused = Some(format!(
                        "the result skin was not restored on the screen built again: {}",
                        Chain(&e)
                    ));
                }
                if kind == ScreenKind::Decision {
                    *decision_refused = Some(format!(
                        "the decision skin was not restored on the screen built again: {}",
                        Chain(&e)
                    ));
                }
            }
            Err(e) => return Err(e),
        }
    }
    s.regrow_pool();
    if let Some(chart) = chart {
        s.load(chart, section)?;
    }
    Ok(())
}

enum Mode {
    Idle,
    Splash {
        pending: Option<Box<MenuPage>>,
    },
    Play {
        origin: TimeUs,
        state_origin: TimeUs,
        screen_origin: TimeUs,
        side: RenderSide,
        first: bool,
    },
    End,
    Menu {
        page: Box<MenuPage>,
        update: Option<Box<LoadingUpdate>>,
        changed: bool,
        loading: Option<u64>,
    },
    Decision,
    Selection,
    Result,
    ResultPending,
}

struct ShownSelection {
    update: Box<SelectionUpdate>,
    changed: bool,
    logic: Option<SelectionLogic>,
}

struct Prefetched {
    id: u64,
    logic: SelectionLogic,
    ready: bool,
    answer: Option<mpsc::SyncSender<()>>,
}

#[derive(Default)]
struct PoolSide {
    generation: u64,
    held: Option<Box<PoolWrite>>,
    took_update: bool,
    #[cfg(feature = "dev-tools")]
    print: bool,
    #[cfg(feature = "dev-tools")]
    printed: Option<(u64, u64)>,
}

impl PoolSide {
    fn drop_held(&mut self) {
        if let Some(w) = self.held.take() {
            w.answer(Err(render::PoolWriteError::Stale));
        }
    }

    fn table(
        &self,
        screen: &dyn Screen,
        chart: crate::chart_currency::CursorChart,
    ) -> Option<skin_model::chart_image::ChartTable> {
        let slot = chart.slot_in(self.generation)?;
        screen.pool_table(self.generation, slot)
    }

    const fn displayed(&self, chart: crate::chart_currency::CursorChart) -> u64 {
        match chart.slot_in(self.generation) {
            Some(slot) => crate::chart_currency::CursorChart::pack(self.generation, slot),
            None => 0,
        }
    }
}

struct Preparing {
    request: u64,
    lifetime: Option<u64>,
    attempt: Box<AttemptContext>,
    skin: Option<Arc<SkinBundle>>,
    reply: mpsc::SyncSender<Result<Answered, RenderError>>,
    taken: bool,
    adopts: Option<u64>,
    adopted: bool,
    deadline: bms_model::Deadline,
    outro: bool,
}

struct EarlyRecord {
    request: u64,
    lifetime: Option<u64>,
    bundle: Arc<SkinBundle>,
    device: u64,
    target: [u32; 2],
    play_selection: u64,
    reply: Option<mpsc::SyncSender<Result<Answered, RenderError>>>,
    taken: bool,
    answered: Option<PreparedToken>,
    deadline: bms_model::Deadline,
    falls_back: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DecisionDrawnAs {
    Skin,
    BuiltIn,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Answered {
    pub preparation: Preparation,
    pub screen: game::ScreenKey,
    pub adopted: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReadyAnswer {
    Ready,
    Stale(game::ScreenKey),
}

#[derive(Clone, Copy, Debug)]
struct Candidate {
    token: PreparedToken,
    lifetime: Option<u64>,
    declarative: bool,
    loadend: Option<TimeUs>,
}

impl Prepared {
    const fn candidate(&self) -> Candidate {
        Candidate {
            token: self.token,
            lifetime: self.lifetime,
            declarative: self.declarative,
            loadend: self.loadend,
        }
    }
}

struct Prepared {
    token: PreparedToken,
    lifetime: Option<u64>,
    loadend: Option<TimeUs>,
    screen: game::ScreenKey,
    declarative: bool,
    presentation: (game::AttemptTempo, u64),
    scratch_notes: Vec<game::ScratchNote>,
    #[cfg(feature = "dev-tools")]
    ready: (TimeUs, TimeUs),
    #[cfg(feature = "dev-tools")]
    gauge_looks: Vec<skin_model::GaugeLook>,
}

const FIRST_FRAME_HOLD: TimeUs = TimeUs(500_000);

const HELD_PACE: TimeUs = TimeUs(4_000);

type FrameToken = (u64, u64);

#[derive(Clone, Copy, Debug, Default)]
struct Image {
    target: u64,
    stamp: Option<FrameToken>,
}

impl Image {
    const fn token(&self, notices: u64) -> FrameToken {
        (self.target, notices)
    }

    const fn changed(&mut self) {
        self.target = self.target.wrapping_add(1);
        self.stamp = None;
    }

    const fn broken(&mut self) {
        self.stamp = None;
    }

    fn presented(&mut self, token: FrameToken, notices: u64) {
        self.stamp = (token == self.token(notices)).then_some(token);
    }

    fn valid(&self, notices: u64) -> bool {
        self.stamp == Some(self.token(notices))
    }
}

fn upload_slice(rate_mhz: u32, presents: bool) -> Duration {
    if !presents || rate_mhz == 0 {
        return render::UPLOAD_TIME_SLICE;
    }
    let quarter = Duration::from_micros(250_000_000 / u64::from(rate_mhz));
    quarter.min(render::UPLOAD_TIME_SLICE)
}

const fn pass_presents(held: bool, idle: bool, minimized: bool) -> bool {
    !held && !idle && !minimized
}

#[cfg(feature = "dev-tools")]
#[cold]
fn log_slice(slice: Duration, rate_mhz: u32) {
    eprintln!("dev: upload slice {} at {rate_mhz}", slice.as_micros());
}

fn notices_of(extent: Option<&Arc<Extent>>) -> u64 {
    extent.map_or(0, |e| e.notices())
}

#[derive(Clone, Copy, Debug)]
struct ResultHold {
    number: u64,
    from: TimeUs,
    held: bool,
    until: Option<TimeUs>,
    handed: Option<Handed>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Handed {
    Result,
    End,
}

#[derive(Clone, Copy, Debug)]
struct FirstFrame {
    lifetime: u64,
    shown_at: TimeUs,
    ended: bool,
    after_skin: bool,
    skinned: bool,
    #[cfg(feature = "dev-tools")]
    hold: Option<crate::measure::HoldStamp>,
}

#[cfg(feature = "dev-tools")]
impl FirstFrame {
    fn held(&mut self, from: TimeUs, to: TimeUs) {
        let lifetime = self.lifetime;
        let h = self.hold.get_or_insert(crate::measure::HoldStamp {
            lifetime,
            from,
            to,
            ended_by: None,
        });
        h.to = to;
    }

    fn hold_ended(&mut self, why: crate::measure::HoldEnd) {
        if let Some(h) = &mut self.hold
            && h.ended_by.is_none()
        {
            h.ended_by = Some(why);
        }
    }
}

fn text_unsettled(
    skinned: bool,
    screen: &dyn Screen,
    lifetime: u64,
    revision: Option<u64>,
    presented: Presented,
) -> bool {
    let on = match presented {
        Presented::Staged { token, .. } => Some(token),
        Presented::Ordinary | Presented::Committed => None,
        Presented::Placeholder => return false,
    };
    !skinned && !screen.text_settled(lifetime, revision, on)
}

const fn pace_of(pace: TimeUs) -> Duration {
    Duration::from_micros(pace.0.unsigned_abs())
}

#[derive(Clone, Copy, Debug)]
enum FrameDue {
    Never,
    Now,
    Grant(render::GrantProbe),
    At(Instant),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct GateState {
    frame_due: bool,
    cut_off: bool,
    hold_past: bool,
    heavy_spent: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Ask {
    Heavy,
    Write,
}

const fn admits(s: GateState, ask: Ask) -> bool {
    if s.frame_due || s.cut_off {
        return false;
    }
    if matches!(ask, Ask::Heavy) && s.heavy_spent {
        return false;
    }
    !s.hold_past
}

fn gate_now() -> Instant {
    #[cfg(test)]
    if let Some(now) = GATE_NOW.with(std::cell::Cell::get) {
        return now;
    }
    Instant::now()
}

#[cfg(test)]
thread_local! {
    static GATE_NOW: std::cell::Cell<Option<Instant>> = const { std::cell::Cell::new(None) };
}

struct PassGate<'a, H: FnMut() -> bool> {
    frame: FrameDue,
    cut_off: bool,
    cutoff: Option<&'a AtomicU32>,
    hold: Option<H>,
    chart: Option<(&'a AtomicU64, u64)>,
    bga: Option<(&'a AtomicU64, u64)>,
    loading: Option<(u64, u64)>,
    slot: Option<&'a Mutex<LoadingSlot>>,
    granted: &'a mut bool,
}

impl<H: FnMut() -> bool> render::UploadGate for PassGate<'_, H> {
    fn past(&mut self) -> bool {
        let frame_due = match self.frame {
            FrameDue::Never => false,
            FrameDue::Now => true,
            FrameDue::Grant(g) => {
                if g.ready() {
                    *self.granted = true;
                    self.frame = FrameDue::Now;
                    true
                } else {
                    false
                }
            }
            FrameDue::At(at) => {
                let due = gate_now() >= at;
                if due {
                    self.frame = FrameDue::Now;
                }
                due
            }
        };
        let hold_past = self.hold.as_mut().is_some_and(|h| h());
        let cut_off = self.cut_off
            || self
                .cutoff
                .is_some_and(|w| w.load(Ordering::Acquire) & cutoff::ASKED != 0);
        !admits(
            GateState {
                frame_due,
                cut_off,
                hold_past,
                heavy_spent: false,
            },
            Ask::Write,
        )
    }

    fn current(&mut self, payload: render::Payload) -> bool {
        match payload {
            render::Payload::Chart => self
                .chart
                .is_none_or(|(now, g)| now.load(Ordering::SeqCst) == g),
            render::Payload::Bga => self
                .bga
                .is_none_or(|(now, g)| now.load(Ordering::SeqCst) == g),
            render::Payload::LoadingText { lifetime, revision } => {
                self.loading
                    .is_none_or(|(l, r)| l != lifetime || r == revision)
                    && self.slot.is_none_or(|m| {
                        let slot = m.lock().unwrap_or_else(PoisonError::into_inner);
                        slot.lifetime == lifetime
                            && slot.update.as_ref().is_none_or(|u| u.revision == revision)
                    })
            }
            render::Payload::Staging | render::Payload::Pages => true,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Creation {
    Play,
    Early,
    Pages,
    Select,
    ResultView,
}

struct SelectHand {
    request: u64,
    kind: ScreenKind,
    bundle: Arc<SkinBundle>,
    script: ScriptSlot,
    reply: mpsc::SyncSender<Result<Preparation, RenderError>>,
    taken: bool,
    #[cfg(feature = "dev-tools")]
    uploads: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Between {
    Frame,
    Granted,
    Pass,
}

fn first_frame_bound(shared: &Shared) -> TimeUs {
    #[cfg(test)]
    {
        TimeUs(shared.hold_bound.load(Ordering::SeqCst))
    }
    #[cfg(not(test))]
    {
        let _ = shared;
        FIRST_FRAME_HOLD
    }
}

#[cfg(test)]
fn hold_now(shared: &Shared, now: TimeUs, shown_at: TimeUs) -> TimeUs {
    match shared.hold_elapsed.load(Ordering::SeqCst) {
        i64::MIN => now,
        elapsed => TimeUs(shown_at.0.saturating_add(elapsed)),
    }
}

#[cfg(test)]
fn deschedule() -> u64 {
    static MS: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    *MS.get_or_init(|| {
        std::env::var("TAPESTRY_TEST_DESCHEDULE_MS")
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(0)
    })
}

const fn held_wait(now: TimeUs, shown_at: TimeUs, bound: TimeUs) -> Option<TimeUs> {
    let remaining = shown_at.0.saturating_add(bound.0).saturating_sub(now.0);
    if remaining <= 0 {
        None
    } else if remaining < HELD_PACE.0 {
        Some(TimeUs(remaining))
    } else {
        Some(HELD_PACE)
    }
}

struct ChartHand {
    key: crate::chart_images::PublicationKey,
    committed: bool,
    now_committed: Option<skin_model::chart_image::ChartKey>,
    device: u64,
    reply: mpsc::SyncSender<crate::chart_images::Ack>,
    #[cfg(feature = "dev-tools")]
    at: render::probe::Span,
}

#[cfg(test)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WaitKind {
    Message = 0,
    CancelPoll = 1,
    HeldPace = 2,
    Completion = 3,
}

#[cfg(test)]
fn snapshot_waits(shared: &Shared, at: usize) {
    if let Some(to) = shared.attempt_waits.get(at) {
        for (to, from) in to.iter().zip(&shared.waits) {
            to.store(from.load(Ordering::SeqCst), Ordering::SeqCst);
        }
    }
}

#[cfg(test)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Pace {
    Step(Instant),
    StepDue(Instant),
    Kept(Instant),
    Fresh,
}

#[cfg(test)]
fn note_pace(shared: &Shared, pace: Pace) {
    let mut v = shared.pacing.lock().unwrap_or_else(PoisonError::into_inner);
    if v.len() < v.capacity() {
        v.push(pace);
    }
}

#[cfg(test)]
fn count_wait(shared: &Shared, kind: WaitKind) {
    if let Some(n) = shared.waits.get(kind as usize) {
        n.fetch_add(1, Ordering::SeqCst);
    }
}

enum BgaOp {
    Begin {
        pages: u32,
        reply: mpsc::SyncSender<Result<skin_model::bga::BgaKey, render::BgaFault>>,
    },
    Drop,
    Absent {
        entries: Vec<skin_model::bga::BgaEntry>,
        reply: Arc<crate::bga::Answer>,
    },
}

impl BgaOp {
    fn stale(self) {
        match self {
            Self::Begin { reply, .. } => {
                let _ = reply.send(Err(render::BgaFault::Stale));
            }
            Self::Drop => {}
            Self::Absent { reply, .. } => {
                let _ = reply.give(|| Err(render::BgaFault::Stale));
            }
        }
    }
}

const CLOCK_PACE: Duration = Duration::from_millis(16);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Admit {
    Free,
    ByStall,
    No,
}

#[cfg(test)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct HeavyRec {
    pub(crate) kind: HeavyKind,
    pub(crate) start: Instant,
    pub(crate) end: Instant,
    pub(crate) regime: Regime,
    pub(crate) refills: u64,
}

#[cfg(test)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum HeavyKind {
    Regrowth,
    Bga,
    OwedPool,
    Destruction,
    PlayCreation,
    PagesCreation,
    SelectCreation,
    ResultCreation,
}

#[cfg(test)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Regime {
    Presenting,
    Clock,
    Stalled,
}

struct Run {
    /// Declared first so it drops first: the failure is published before
    /// the screen's resources are destroyed.
    _unwinding: Unwinding,
    screen: Option<Box<dyn Screen>>,
    started: Instant,
    launch: Launch,
    launch_step: String,
    make: MakeScreen,
    chart: Option<Arc<Chart>>,
    section: Option<Section>,
    clock: QpcClock,
    view: View,
    measure: Measure,
    frames: Box<dyn FrameSink>,
    shared: Arc<Shared>,
    end_page: (u64, EndPage),
    #[cfg(feature = "dev-tools")]
    rf_armed: u64,
    /// A swap chain's waitable object grants again only after a present:
    /// waiting again on an unused grant never returns.
    granted: bool,
    chart_hand: Option<ChartHand>,
    pace_deadline: Option<Instant>,
    pages_hand: Option<(u64, mpsc::SyncSender<PagesAnswer>)>,
    select_hand: Option<SelectHand>,
    creation_answered: bool,
    pages_owed: Option<(
        u64,
        Arc<PackedPages>,
        mpsc::SyncSender<PagesAnswer>,
        bms_model::Deadline,
    )>,
    released: Option<u64>,
    #[cfg(feature = "dev-tools")]
    pages_retained: usize,
    staged_seen: bool,
    image: Image,
    first_frame: Option<FirstFrame>,
    result_hold: Option<ResultHold>,
    interim: bool,
    page_font: Option<crate::menu_screen::PageFont>,
    wait_page: Option<MenuPage>,
    wait_laid: bool,
    extent: Option<Arc<Extent>>,
    #[cfg(feature = "dev-tools")]
    slice_used: Option<(Duration, u32)>,
    #[cfg(all(test, feature = "dev-tools"))]
    slice_clock_applied: (u64, u64),
    applied: Option<(u32, u32)>,
    selected: Option<Arc<SkinBundle>>,
    play_selection: u64,
    committed: Committed,
    specialized_in: Option<u64>,
    loading_refused: Option<(u64, BuildError)>,
    paused: Option<Mode>,
    screen_pending: Option<TimeUs>,
    screen_resolved: Option<TimeUs>,
    requested: u64,
    attempt: Option<Preparing>,
    early: Option<EarlyRecord>,
    early_tombstone: Option<(u64, game::PreparationRefusal)>,
    decision_drawn: Option<DecisionDrawnAs>,
    prepared: Option<Prepared>,
    chart_generation: u64,
    chart_table: Option<crate::chart_images::PublicationKey>,
    staged_table: Option<crate::chart_images::PublicationKey>,
    pool: PoolSide,
    chart_targets: ChartTargets,
    presentation: Option<game::adjustment::PresentationReader>,
    turntable: crate::turntable::Turntable,
    app: crate::app_clock::AppClock,
    page_turns: bool,
    decision: Option<Box<MenuPage>>,
    decision_shown: Option<crate::decision_side::ShownDecision>,
    reveal_arm: Option<RevealArm>,
    left_result: Option<u64>,
    decision_screen: Option<skin_model::DecisionScreen>,
    decision_side: Option<crate::decision_side::DecisionSide>,
    #[cfg(feature = "dev-tools")]
    decision_record: Option<crate::measure::DecisionRecord>,
    #[cfg(feature = "dev-tools")]
    pending_decision: Option<crate::measure::DecisionRecord>,
    #[cfg(feature = "dev-tools")]
    decision_faults: crate::dev::DecisionFaults,
    decision_want: Option<crate::decision_side::Want>,
    bga_reply: Option<(u64, mpsc::SyncSender<Result<(), render::BgaFault>>)>,
    bga_op: Option<(u64, BgaOp)>,
    handoffs: crate::retire_worker::Handoffs,
    allowance: Option<Instant>,
    heavy_seen: u64,
    stalled: bool,
    cut_off: bool,
    result_unacked: bool,
    regrow_due: bool,
    loading_presented: Option<u64>,
    loading_left: Option<u64>,
    publish_due: bool,
    result_changes: u64,
    destroy_allowed: bool,
    decision_disabled: Option<String>,
    decision_next: render::Gen,
    tuning: Option<Arc<LiveTuning>>,
    pointer: Option<Arc<crate::pointer::PointerShared>>,
    drag_seen: crate::pointer::Seen,
    current: Option<(game::AttemptTempo, u64)>,
    #[cfg(feature = "dev-tools")]
    ready: Option<(TimeUs, TimeUs)>,
    #[cfg(feature = "dev-tools")]
    gauge_looks: Option<Vec<skin_model::GaugeLook>>,
    #[cfg(feature = "dev-tools")]
    menu_stats: crate::dev::MenuStats,
    #[cfg(feature = "dev-tools")]
    select_stats: crate::dev::MenuStats,
    #[cfg(feature = "dev-tools")]
    select_visit: Option<u64>,
    #[cfg(feature = "dev-tools")]
    loading_stats: crate::dev::MenuStats,
    selection: Option<ShownSelection>,
    selection_states: u64,
    prefetch: Option<Prefetched>,
    prefetch_deferred: bool,
    scripts: Scripts,
    result: Option<ResultSide>,
    result_disabled: Option<String>,
    #[cfg(feature = "dev-tools")]
    probe_view: Option<crate::result_present::ViewKey>,
    #[cfg(feature = "dev-tools")]
    select_frames: crate::dev::ScreenFrames,
    #[cfg(feature = "dev-tools")]
    result_frames: crate::dev::ScreenFrames,
    #[cfg(feature = "dev-tools")]
    frames_view: Option<crate::result_present::ViewKey>,
    #[cfg(feature = "dev-tools")]
    present_log: crate::dev::PresentLog,
    residency: Residency,
    residency_logged: usize,
}

impl Run {
    fn launch_elapsed(shared: &Shared, started: Instant) -> Duration {
        #[cfg(test)]
        if let Some(elapsed) = *shared
            .launch_elapsed
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
        {
            return elapsed;
        }
        #[cfg(not(test))]
        let _ = shared;
        started.elapsed()
    }

    fn take_selection(&mut self) {
        let taken = {
            let mut slot = self.shared.selection_slot();
            slot.take().filter(|u| slot.current(u.lifetime))
        };
        let Some(update) = taken else {
            return;
        };
        let entry = self
            .selection
            .as_ref()
            .is_none_or(|s| update.lifetime > s.update.lifetime);
        let mut adopted = if entry {
            self.adopt_prefetch(&update)
        } else {
            None
        };
        match &mut self.selection {
            Some(shown) if !update.newer_than(&shown.update) => {}
            Some(shown) if shown.update.lifetime == update.lifetime => {
                shown.update = update;
                shown.changed = true;
                self.pool.took_update = true;
            }
            other => {
                *other = Some(ShownSelection {
                    update,
                    changed: true,
                    logic: adopted.take(),
                });
                self.pool.took_update = true;
                self.regrow_due = true;
            }
        }
        self.want_decision_labels();
    }

    fn adopt_prefetch(&mut self, update: &SelectionUpdate) -> Option<SelectionLogic> {
        let Some(prefetched) = self.prefetch.take() else {
            #[cfg(feature = "dev-tools")]
            if let Some(id) = update.prefetched {
                println!(
                    "dev: selection: entry {} built: it names prepared entry {id}, none held",
                    update.lifetime
                );
            }
            return None;
        };
        let screen = self.screen.as_mut()?;
        let mut logic = prefetched.logic;
        let named = update.prefetched == Some(prefetched.id);
        let installed = self
            .committed
            .get(ScreenKind::Selection)
            .is_some_and(|i| Arc::ptr_eq(i.bundle(), &logic.bundle));
        if !named || !installed || !screen.adopt_selection_prefetch(update, &mut logic) {
            screen.cancel_selection_prefetch();
            #[cfg(feature = "dev-tools")]
            println!(
                "dev: selection: entry {} built, its preparation {} not used: {}",
                update.lifetime,
                prefetched.id,
                if !named {
                    "not named"
                } else if !installed {
                    "another installation"
                } else if !prefetched.ready {
                    "its text unpublished"
                } else {
                    "the screen refused it"
                }
            );
            return None;
        }
        #[cfg(feature = "dev-tools")]
        println!(
            "dev: selection: entry {} drawn as prepared ({})",
            update.lifetime, prefetched.id
        );
        let script = self
            .scripts
            .slot(ScreenKind::Selection, Arc::as_ptr(&logic.bundle).addr());
        Some(logic.with_script(script))
    }

    fn take_prefetch(&mut self, mode: &Mode) {
        if !self.cut_off && matches!(mode, Mode::Play { .. }) {
            self.prefetch_deferred = true;
            return;
        }
        self.prefetch_deferred = false;
        let taken = self
            .shared
            .selection_prefetch
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        let Some((id, update, answer)) = taken else {
            return;
        };
        #[cfg(test)]
        self.shared.prefetch_taken.fetch_add(1, Ordering::SeqCst);
        self.cancel_prefetch();
        if self.cut_off {
            #[cfg(feature = "dev-tools")]
            println!("dev: selection: entry {id} not begun: READY's cutoff");
            return;
        }
        let (Some(screen), Some(installed)) = (
            self.screen.as_mut(),
            self.committed.get(ScreenKind::Selection),
        ) else {
            #[cfg(feature = "dev-tools")]
            println!("dev: selection: entry {id} not begun: no screen or selection installation");
            return;
        };
        self.selection_states = self.selection_states.saturating_add(1);
        let mut logic = SelectionLogic::new(installed.bundle(), self.selection_states);
        if screen.begin_selection_prefetch(&update, &mut logic) {
            #[cfg(feature = "dev-tools")]
            println!("dev: selection: entry {id} begun");
            self.prefetch = Some(Prefetched {
                id,
                logic,
                ready: false,
                answer,
            });
        } else {
            #[cfg(feature = "dev-tools")]
            println!("dev: selection: entry {id} not begun: the screen refused it");
        }
    }

    fn drop_prefetch(&mut self) {
        self.shared
            .selection_prefetch
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        self.cancel_prefetch();
    }

    fn cancel_prefetch(&mut self) {
        self.prefetch_deferred = false;
        if self.prefetch.take().is_some()
            && let Some(s) = self.screen.as_mut()
        {
            s.cancel_selection_prefetch();
        }
    }

    fn note_prefetch(&mut self) {
        let Some(p) = self.prefetch.as_mut().filter(|p| !p.ready) else {
            return;
        };
        if p.answer.is_some()
            && self
                .screen
                .as_ref()
                .is_some_and(|s| s.selection_prefetch_lost())
        {
            p.answer = None;
            #[cfg(feature = "dev-tools")]
            println!("dev: selection: entry {} lost unpublished", p.id);
            return;
        }
        if self
            .screen
            .as_ref()
            .is_some_and(|s| s.selection_prefetch_ready())
        {
            p.ready = true;
            #[cfg(test)]
            self.shared.prefetch_ready.store(p.id, Ordering::SeqCst);
            if let Some(answer) = p.answer.take() {
                let _ = answer.try_send(());
            }
            #[cfg(feature = "dev-tools")]
            println!("dev: selection: entry {} prepared", p.id);
        }
    }

    fn selection_logic(
        committed: &Committed,
        shown: &mut ShownSelection,
        states: &mut u64,
        scripts: &Scripts,
    ) {
        match committed.get(ScreenKind::Selection) {
            None => shown.logic = None,
            Some(i)
                if shown
                    .logic
                    .as_ref()
                    .is_none_or(|l| !Arc::ptr_eq(&l.bundle, i.bundle())) =>
            {
                *states = states.saturating_add(1);
                let script = scripts.slot(ScreenKind::Selection, Arc::as_ptr(i.bundle()).addr());
                shown.logic = Some(SelectionLogic::new(i.bundle(), *states).with_script(script));
            }
            Some(_) => {}
        }
    }

    fn run(&mut self, rx: &Receiver<RenderMsg>) {
        let mut mode = Mode::Splash { pending: None };
        let mut effects: Vec<JudgeEvent> = Vec::with_capacity(self.view.effects);
        loop {
            #[cfg(feature = "dev-tools")]
            if crate::dev::loop_probe::on() {
                render::probe::set_in_play(matches!(mode, Mode::Play { .. }));
            }
            #[cfg(feature = "dev-tools")]
            crate::dev::loop_probe::mark(
                "loop",
                match mode {
                    Mode::Idle => 0,
                    Mode::Splash { .. } => 1,
                    Mode::Play { .. } => 2,
                    Mode::End => 3,
                    Mode::Menu { .. } => 4,
                    Mode::Decision => 5,
                    Mode::Selection => 6,
                    Mode::Result => 7,
                    Mode::ResultPending => 8,
                },
            );
            self.sync_chart();
            if self.prefetch_deferred && !matches!(mode, Mode::Play { .. }) {
                #[cfg(feature = "dev-tools")]
                println!("dev: selection: a notice deferred in play is taken");
                self.take_prefetch(&mode);
            }
            if self.result_hold.is_some() {
                self.check_result_hold(&mut mode);
            }
            if self.interim {
                mode = Mode::ResultPending;
            }
            self.check_cutoff();
            self.note_heavy();
            let idle = matches!(mode, Mode::Idle) || self.screen.is_none();
            let msg = if idle {
                match self.idle_wait() {
                    Some(wait) if wait.is_zero() => rx.try_recv(),
                    Some(_) if self.step_in_flight() => {
                        self.wait_step(Duration::from_micros(HELD_PACE.0.unsigned_abs()));
                        rx.try_recv()
                    }
                    Some(_) if self.screen.as_ref().is_some_and(|s| s.creating()) => {
                        #[cfg(test)]
                        count_wait(&self.shared, WaitKind::Completion);
                        rx.recv_timeout(Duration::from_micros(HELD_PACE.0.unsigned_abs()))
                            .map_err(|e| match e {
                                mpsc::RecvTimeoutError::Timeout => TryRecvError::Empty,
                                mpsc::RecvTimeoutError::Disconnected => TryRecvError::Disconnected,
                            })
                    }
                    wait => {
                        self.mark_waiting();
                        #[cfg(test)]
                        count_wait(
                            &self.shared,
                            if wait.is_some() {
                                WaitKind::CancelPoll
                            } else {
                                WaitKind::Message
                            },
                        );
                        let msg = match wait {
                            Some(wait) => rx.recv_timeout(wait).map_err(|e| match e {
                                mpsc::RecvTimeoutError::Timeout => TryRecvError::Empty,
                                mpsc::RecvTimeoutError::Disconnected => TryRecvError::Disconnected,
                            }),
                            None => rx.recv().map_err(|_| TryRecvError::Disconnected),
                        };
                        self.mark_running();
                        msg
                    }
                }
            } else {
                rx.try_recv()
            };
            #[cfg(feature = "dev-tools")]
            if let Ok(m) = &msg {
                crate::dev::loop_probe::mark(
                    match m {
                        RenderMsg::Decision { .. } => "msg:Decision",
                        RenderMsg::SelectionChanged => "msg:SelectionChanged",
                        RenderMsg::ResultChanged => "msg:ResultChanged",
                        RenderMsg::Loading(_) => "msg:Loading",
                        RenderMsg::ParkScripts(_) => "msg:ParkScripts",
                        _ => "msg:other",
                    },
                    i64::from(idle),
                );
            }
            if self
                .result
                .as_ref()
                .is_some_and(|r| !self.shared.result_slot().current(r.lifetime))
            {
                self.enter_interim(&mode);
                self.drop_result();
            }
            #[cfg(all(test, feature = "dev-tools"))]
            if msg.is_ok() {
                self.shared.messages.fetch_add(1, Ordering::SeqCst);
            }
            if self.ends_cutoff(&msg) {
                self.end_cutoff();
                self.result_unacked = false;
            }
            if Self::ends_result_hold(&msg) {
                self.result_hold = None;
                self.interim = false;
            }
            if (self.prefetch.is_some() || self.prefetch_deferred)
                && matches!(
                    msg,
                    Ok(RenderMsg::Load { .. }
                        | RenderMsg::PrepareAttempt { .. }
                        | RenderMsg::Menu(_)
                        | RenderMsg::Decision { .. }
                        | RenderMsg::PracticePage(_)
                        | RenderMsg::Loading(_))
                )
            {
                self.drop_prefetch();
            }
            self.allow_destruction(&mode);
            #[cfg(feature = "dev-tools")]
            if msg.is_ok() && !matches!(msg, Ok(RenderMsg::Menu(_) | RenderMsg::PracticePage(_))) {
                self.menu_stats.report("menu");
            }
            #[cfg(feature = "dev-tools")]
            if self
                .select_visit
                .is_some_and(|l| !self.shared.selection_current(l))
            {
                Self::report_select(&mut self.select_stats, &mut self.select_visit, &self.shared);
            }
            #[cfg(feature = "dev-tools")]
            if msg.is_ok()
                && !matches!(
                    msg,
                    Ok(RenderMsg::Loading(_)
                        | RenderMsg::Load { .. }
                        | RenderMsg::Prepare(_)
                        | RenderMsg::PrepareAttempt { .. }
                        | RenderMsg::Commit { .. }
                        | RenderMsg::Ready { .. }
                        | RenderMsg::Discard(_)
                        | RenderMsg::Abandon(_)
                        | RenderMsg::ChartImages { .. }
                        | RenderMsg::Bga { .. }
                        | RenderMsg::PoolWrite(_)
                        | RenderMsg::ParkScripts(_)
                        | RenderMsg::Cutoff)
                )
            {
                self.loading_stats.report("loading");
            }
            match msg {
                Ok(RenderMsg::Load {
                    chart,
                    section,
                    rearranged,
                    reply,
                }) => {
                    #[cfg(feature = "dev-tools")]
                    crate::dev::hold(crate::dev::LoadPhase::ChartLoad);
                    #[cfg(feature = "dev-tools")]
                    {
                        let notes = || chart.lanes.iter().flatten();
                        match &section {
                            Some(s) => println!(
                                "dev: render: a section's {} targets of {} notes are drawn",
                                notes().filter(|n| s.is_target(n)).count(),
                                notes().count()
                            ),
                            None => {
                                println!("dev: render: all {} notes are drawn", notes().count())
                            }
                        }
                    }
                    self.chart = Some(chart);
                    self.section = section;
                    let mut ready = self.prepare();
                    if ready.as_ref().is_err_and(|e| !e.is_refusal()) {
                        #[cfg(test)]
                        self.shared.chart_rebuilds.fetch_add(1, Ordering::AcqRel);
                        ready = self.prepare();
                    }
                    if ready.is_err() {
                        self.chart = None;
                        self.section = None;
                        if self.prepare().is_err() {
                            self.shared.latch_failed();
                        }
                    }
                    let _ = reply.send(ready);
                    if !rearranged {
                        mode = self.after_preparing(mode);
                    }
                    continue;
                }
                #[cfg(test)]
                Ok(RenderMsg::Fence(reply)) => {
                    let _ = reply.send(());
                    continue;
                }
                #[cfg(test)]
                Ok(RenderMsg::ModeProbe(reply)) => {
                    let _ = reply.send(match &mode {
                        Mode::Idle => "idle".to_owned(),
                        Mode::Menu { page, .. } => format!(
                            "menu:{}",
                            page.lines.first().map_or("", |l| l.text.as_str())
                        ),
                        _ => "other".to_owned(),
                    });
                    continue;
                }
                Ok(RenderMsg::ParkScripts(reply)) => {
                    if let Some(logic) = self.selection.as_mut().and_then(|s| s.logic.as_mut()) {
                        logic.script.park();
                    }
                    if let Some(side) = &mut self.result {
                        side.park_scripts();
                    }
                    let _ = reply.send(());
                    continue;
                }
                Ok(RenderMsg::Menu(page)) => {
                    self.page_turns = false;
                    self.clear_decision();
                    mode =
                        Self::menu_mode(mode, page, &self.shared, self.started, &mut self.launch);
                }
                Ok(RenderMsg::Decision { page, shown }) => {
                    #[cfg(test)]
                    self.shared.decision_gate.pass();
                    self.page_turns = false;
                    #[cfg(feature = "dev-tools")]
                    {
                        self.leave_decision();
                        self.pending_decision = None;
                        self.decision_record = shown.map(|s| {
                            let mut r =
                                crate::measure::DecisionRecord::new(s.lifetime, s.slot.is_some());
                            r.built_in = s.built_in;
                            r
                        });
                    }
                    self.decision = Some(page.clone());
                    self.decision_drawn = None;
                    self.decision_shown = shown;
                    self.decision_screen = None;
                    if shown.is_some_and(|s| s.slot.is_some()) {
                        self.enter_skinned_decision();
                    }
                    mode = if self.decision_skinned() {
                        Mode::Decision
                    } else {
                        Self::menu_mode(mode, page, &self.shared, self.started, &mut self.launch)
                    };
                }
                Ok(RenderMsg::PracticePage(page)) => {
                    self.page_turns = true;
                    self.clear_decision();
                    self.turntable.practice_page();
                    mode =
                        Self::menu_mode(mode, page, &self.shared, self.started, &mut self.launch);
                }
                Ok(RenderMsg::HoldResult {
                    number,
                    from,
                    until,
                }) => {
                    self.result_hold = Some(ResultHold {
                        number,
                        from,
                        held: true,
                        until,
                        handed: None,
                    });
                    if until.is_some() {
                        self.end_cutoff();
                        self.result_unacked = true;
                    }
                    if let Some(s) = &mut self.screen {
                        s.read_font_ahead();
                    }
                    continue;
                }
                Ok(RenderMsg::FadeSkipped { number, at }) => {
                    if let Some(h) = &mut self.result_hold
                        && h.number == number
                        && let Some(until) = &mut h.until
                    {
                        *until = TimeUs(until.0.min(at.0));
                    }
                    continue;
                }
                Ok(RenderMsg::ResultChanged) => {
                    self.take_result();
                    if self.current_result().is_some() {
                        #[cfg(feature = "dev-tools")]
                        self.frames.result_taken(self.clock.now());
                        self.clear_decision();
                        let over = self.result_left();
                        match self.fading() {
                            Some(h) => h.handed = Some(Handed::Result),
                            None if over => {}
                            None => {
                                self.hand_over();
                                mode = Mode::Result;
                            }
                        }
                    }
                }
                Ok(RenderMsg::SelectionPrefetch) => self.take_prefetch(&mode),
                Ok(RenderMsg::SelectionChanged) => {
                    self.clear_decision();
                    self.take_selection();
                    let elapsed = Self::launch_elapsed(&self.shared, self.started);
                    if matches!(mode, Mode::Splash { .. }) && self.selection.is_some() {
                        self.launch.followed(elapsed);
                    }
                    let launching = !self.launch.over(elapsed);
                    mode = match mode {
                        Mode::Splash { .. } if launching => Mode::Splash { pending: None },
                        _ if self.selection.is_some() => Mode::Selection,
                        other => other,
                    };
                }
                Ok(RenderMsg::Loading(lifetime)) => {
                    #[cfg(test)]
                    std::thread::sleep(Duration::from_millis(deschedule()));
                    mode = self.enter_loading(mode, lifetime);
                }
                Ok(RenderMsg::DecisionFade {
                    lifetime,
                    from,
                    at,
                    end,
                }) => {
                    let taken_over = self.decision_shown.as_mut().and_then(|s| {
                        (s.lifetime == lifetime).then(|| {
                            if let Some(from) = from {
                                let scene = TimeUs(from.0.saturating_sub(s.origin.0).max(0));
                                s.timing.scene = TimeUs(s.timing.scene.0.min(scene.0));
                            }
                            s.slot.is_none()
                        })
                    });
                    if let Some(taken_over) = taken_over
                        && let Some(arm) = self.reveal_arm.as_mut().filter(|a| !a.result)
                    {
                        arm.built_in = TimeUs(arm.built_in.0.min(at.0));
                        arm.at = if taken_over {
                            arm.built_in
                        } else {
                            TimeUs(arm.at.0.min(end.0))
                        };
                    }
                }
                Ok(RenderMsg::ArmReveal {
                    lifetime,
                    at,
                    built_in,
                }) => {
                    if self.decision.is_some() {
                        let taken_over = self.decision_shown.is_some_and(|s| s.slot.is_none());
                        self.reveal_arm = Some(RevealArm {
                            lifetime,
                            at: if taken_over { built_in } else { at },
                            built_in,
                            result: false,
                        });
                    } else if self.current_result().is_some() {
                        self.reveal_arm = Some(RevealArm {
                            lifetime,
                            at,
                            built_in,
                            result: true,
                        });
                    }
                }
                Ok(RenderMsg::PauseLoading {
                    lifetime,
                    origin,
                    reply,
                }) => {
                    self.offer_screen_origin(origin);
                    self.loading_left = Some(lifetime);
                    self.paused = None;
                    if matches!(
                        mode,
                        Mode::Menu {
                            loading: Some(l),
                            ..
                        } if l == lifetime
                    ) {
                        self.paused = Some(std::mem::replace(&mut mode, Mode::Idle));
                    }
                    #[cfg(test)]
                    self.shared.loading_end_gate.pass();
                    if let Some(s) = self.screen.as_mut() {
                        s.drop_loading_text();
                    }
                    let _ = reply.send(self.loading_end(lifetime));
                    continue;
                }
                Ok(RenderMsg::ResumeLoading(lifetime)) => {
                    if let Some(
                        kept @ Mode::Menu {
                            loading: Some(l), ..
                        },
                    ) = self.paused.take()
                        && l == lifetime
                        && matches!(mode, Mode::Idle)
                        && self.shared.loading_current(lifetime)
                        && self.loading_refused.is_none_or(|(r, _)| r != lifetime)
                    {
                        mode = kept;
                    }
                }
                Ok(RenderMsg::ClearLoading { origin }) => {
                    self.offer_screen_origin(Some(origin));
                    continue;
                }
                Ok(RenderMsg::EndLoading {
                    lifetime,
                    origin,
                    reply,
                }) => {
                    self.offer_screen_origin(origin);
                    self.loading_left = Some(lifetime);
                    if matches!(
                        mode,
                        Mode::Menu {
                            loading: Some(_),
                            ..
                        }
                    ) {
                        mode = Mode::Idle;
                    }
                    self.paused = None;
                    #[cfg(test)]
                    self.shared.loading_end_gate.pass();
                    if let Some(s) = self.screen.as_mut() {
                        s.drop_loading_text();
                    }
                    let _ = reply.send(self.loading_end(lifetime));
                    continue;
                }
                Ok(RenderMsg::Prepare(reply)) => {
                    #[cfg(test)]
                    self.shared.prepares.fetch_add(1, Ordering::AcqRel);
                    let ready = self.recover();
                    let _ = reply.send(ready);
                    mode = self.after_preparing(mode);
                    if self.fading().is_some() {
                        continue;
                    }
                    if self.result_left() {
                        continue;
                    }
                    if self.current_result().is_some_and(ResultSide::shows) {
                        mode = Mode::Result;
                    } else if let Some(h) = self.result_hold {
                        #[cfg(feature = "dev-tools")]
                        if h.held {
                            self.result_held_ended(h, crate::measure::HoldEnd::Image);
                        }
                        self.result_hold = Some(ResultHold { held: false, ..h });
                        mode = Mode::ResultPending;
                    }
                    continue;
                }
                Ok(RenderMsg::PrepareAttempt {
                    request,
                    lifetime,
                    attempt,
                    skin,
                    reply,
                    adopts,
                }) => {
                    #[cfg(test)]
                    {
                        let deadline = Instant::now() + hook_bound();
                        while self.shared.hold_receipt.load(Ordering::Acquire)
                            && Instant::now() < deadline
                        {
                            std::thread::sleep(Duration::from_millis(1));
                        }
                    }
                    match attempt {
                        AttemptPart::Early { falls_back } => {
                            self.begin_early(request, lifetime, skin, reply, falls_back);
                        }
                        AttemptPart::Full(attempt) => {
                            self.turntable.begin_presentation();
                            self.begin_attempt(request, lifetime, attempt, skin, reply, adopts);
                            mode = self.after_preparing(mode);
                        }
                        AttemptPart::Outro(attempt) => {
                            let behind = self.reveal_arm.is_some_and(|a| a.result);
                            self.begin_attempt(request, lifetime, attempt, skin, reply, adopts);
                            if let Some(p) = self.attempt.as_mut().filter(|p| p.request == request)
                            {
                                p.outro = behind;
                            }
                        }
                    }
                    continue;
                }
                Ok(RenderMsg::PlayState(state)) => {
                    self.turntable.created(state);
                    self.screen_pending = None;
                    self.screen_resolved = None;
                    continue;
                }
                Ok(RenderMsg::Turntable { number, pause }) => {
                    if pause {
                        self.turntable.pause(number);
                    } else {
                        self.turntable.resume(number);
                    }
                    continue;
                }
                Ok(RenderMsg::Presentation(reader)) => {
                    self.presentation = Some(*reader);
                    continue;
                }
                Ok(RenderMsg::Tuning(tuning)) => {
                    self.tuning = Some(tuning);
                    continue;
                }
                Ok(RenderMsg::Pointer(pointer)) => {
                    self.pointer = Some(pointer);
                    continue;
                }
                Ok(RenderMsg::Commit { request, reply }) => {
                    let _ = reply.send(self.commit(request));
                    continue;
                }
                Ok(RenderMsg::Ready {
                    request,
                    epoch,
                    reply,
                }) => {
                    let _ = reply.send(self.ready(request, epoch));
                    continue;
                }
                Ok(RenderMsg::Discard(request)) => {
                    self.discard(request);
                    continue;
                }
                Ok(RenderMsg::Abandon(request)) => {
                    if let Some(screen) = &mut self.screen {
                        screen.abandon(request);
                    }
                    continue;
                }
                Ok(RenderMsg::ChartImages {
                    generation,
                    request,
                    set,
                    reply,
                }) => {
                    self.take_chart(generation, request, set, reply);
                    continue;
                }
                Ok(RenderMsg::Bga { generation, msg }) => {
                    self.bga(generation, msg);
                    continue;
                }
                Ok(RenderMsg::PoolWrite(write)) => {
                    let shown = matches!(mode, Mode::Selection)
                        || (matches!(mode, Mode::Splash { .. }) && self.selection.is_some());
                    if shown {
                        self.pool.drop_held();
                        self.pool.held = Some(write);
                    } else {
                        write.answer(Err(render::PoolWriteError::Stale));
                    }
                    continue;
                }
                Ok(RenderMsg::ResultPages {
                    ticket,
                    pages,
                    reply,
                }) => {
                    self.owe_pages(ticket, pages, reply);
                    continue;
                }
                Ok(RenderMsg::Select {
                    request,
                    kind,
                    skin,
                    reply,
                }) => {
                    #[cfg(feature = "dev-tools")]
                    crate::dev::loop_probe::mark(
                        "sel:recv",
                        i64::from(matches!(skin, Selected::Pages(_))),
                    );
                    let answer = match skin {
                        Selected::Skin(Some(skin), script) if kind == ScreenKind::Result => {
                            if let Some(answer) =
                                self.begin_select(request, kind, skin, script, reply.clone())
                            {
                                let _ = reply.send(answer);
                            }
                            mode = self.after_preparing(mode);
                            continue;
                        }
                        Selected::Skin(skin, script) => {
                            #[cfg(feature = "dev-tools")]
                            let _caller =
                                crate::dev::loop_probe::Caller::set(render::probe::SELECT_SKIN);
                            self.select(request, kind, skin, script)
                        }
                        Selected::Pending => self.pend(request, kind),
                        Selected::Pages(pages) => self.select_pages(request, kind, &pages),
                    };
                    self.reconcile_result();
                    #[cfg(feature = "dev-tools")]
                    crate::dev::loop_probe::mark(
                        "sel:reply",
                        i64::from(matches!(answer, Ok(Preparation::Ready))),
                    );
                    let _ = reply.send(answer);
                    mode = self.after_preparing(mode);
                    continue;
                }
                Ok(RenderMsg::Play {
                    side,
                    measure,
                    state_origin,
                }) => {
                    let origin = measure.origin;
                    #[cfg(feature = "dev-tools")]
                    self.frames.play_began(origin);
                    let screen_origin = self.resolve_screen_origin(&measure);
                    if let Some(s) = self.screen.as_mut() {
                        s.begin_play();
                    }
                    self.turntable.play_starts();
                    #[cfg(feature = "dev-tools")]
                    {
                        debug_assert!(
                            self.decision_record.is_none(),
                            "a play started on a decision screen not left"
                        );
                        self.leave_decision();
                    }
                    self.measure.start(*measure);
                    #[cfg(feature = "dev-tools")]
                    self.measure.led_by(self.pending_decision.take());
                    self.shared.first_frame.store(i64::MIN, Ordering::Release);
                    mode = Mode::Play {
                        origin,
                        state_origin,
                        screen_origin,
                        side,
                        first: true,
                    };
                }
                Ok(RenderMsg::End) => {
                    #[cfg(feature = "dev-tools")]
                    self.frames.result_taken(self.clock.now());
                    let shows = self.current_result().is_some_and(ResultSide::shows);
                    let pinned = self.result_hold.is_some()
                        && self.result.as_ref().is_some_and(|side| {
                            side.presented.is_none() && {
                                let b = self.shared.barrier();
                                b.lifetime == side.lifetime && b.fadeout.is_some()
                            }
                        });
                    if let Some(page) = self.shared.take_end() {
                        self.end_page = page;
                        if let Some(side) = &mut self.result {
                            side.end_changed = true;
                        }
                    }
                    let handed = if shows || pinned {
                        Handed::Result
                    } else {
                        Handed::End
                    };
                    let over = self.result_left();
                    if let Some(h) = self.fading() {
                        h.handed = Some(handed);
                    } else if over {
                    } else {
                        mode = Self::handed_mode(handed);
                        match handed {
                            Handed::End => self.result_hold = None,
                            Handed::Result => self.hand_over(),
                        }
                    }
                }
                Ok(RenderMsg::Finish { end, reply }) => {
                    if let Mode::Play { side, .. } = &mut mode {
                        effects.clear();
                        side.drain_effects(|e| effects.push(*e));
                        self.measure.never_drawn(&effects);
                        effects.clear();
                    }
                    #[cfg(feature = "dev-tools")]
                    {
                        self.frames.play_ended(self.clock.now());
                        self.frames.finish();
                    }
                    let _ = reply.send(self.measure.finish(end));
                    self.end_cutoff();
                    self.result_unacked = true;
                }
                Ok(RenderMsg::Follow(extent)) => {
                    self.extent = Some(extent);
                    self.applied = None;
                    self.image.changed();
                }
                Ok(RenderMsg::Resize) => {
                    if let Some(extent) = &self.extent {
                        extent.acknowledge();
                    }
                }
                #[cfg(all(test, feature = "dev-tools"))]
                Ok(RenderMsg::Panic) => panic!("the render thread fails (a test)"),
                #[cfg(all(test, feature = "dev-tools"))]
                Ok(RenderMsg::FramesProbe(reply)) => {
                    let (sl, sf, _) = self.select_frames.probe();
                    let (rl, rf, charged) = self.result_frames.probe();
                    let _ = reply.send(crate::dev::FramesProbe {
                        select: (sl, sf.len()),
                        result: (rl, rf),
                        charged,
                    });
                }
                Ok(RenderMsg::Cutoff) => {
                    self.check_cutoff();
                    if self.cut_off {
                        continue;
                    }
                }
                Ok(RenderMsg::Exit) | Err(TryRecvError::Disconnected) => {
                    #[cfg(feature = "dev-tools")]
                    self.leave_decision();
                    return;
                }
                Err(TryRecvError::Empty) => {
                    #[cfg(test)]
                    self.shared
                        .takeover_acks
                        .drained
                        .fetch_add(1, Ordering::AcqRel);
                }
            }
            #[cfg(feature = "dev-tools")]
            if self
                .select_frames
                .lifetime()
                .is_some_and(|l| !self.shared.selection_current(l))
            {
                self.select_frames
                    .report("select", self.clock.frequency().hz());
            }
            #[cfg(feature = "dev-tools")]
            if crate::dev::loop_probe::on() {
                render::probe::set_in_play(matches!(mode, Mode::Play { .. }));
            }
            self.allow_destruction(&mode);
            self.expire_room_waits();
            self.poll_attempt();
            self.poll_early();
            self.report_residency();
            let mut turn_extent = None;
            if matches!(mode, Mode::Result) {
                let notices = notices_of(self.extent.as_ref());
                let size = self.extent.as_ref().and_then(|e| e.latest());
                turn_extent = Some((notices, size));
                self.apply_size(size);
                #[cfg(feature = "dev-tools")]
                let (prepared, p_own) = (Instant::now(), render::probe::own_time());
                self.prepare_result();
                #[cfg(feature = "dev-tools")]
                if self.screen.is_some() {
                    let p_own = render::probe::own_time().saturating_sub(p_own);
                    self.result_frames
                        .before_wait(prepared.checked_add(p_own).unwrap_or(prepared));
                }
                if self.screen.is_none() {
                    mode = Mode::Idle;
                    continue;
                }
            } else if self
                .result_hold
                .is_some_and(|h| h.held && h.handed == Some(Handed::Result))
            {
                self.prepare_result();
                if self.screen.is_none() {
                    mode = Mode::Idle;
                    continue;
                }
            }
            let held = self.held(&mode);
            let regrow = std::mem::take(&mut self.regrow_due);
            #[cfg(test)]
            self.shared.passes.fetch_add(1, Ordering::SeqCst);
            #[cfg(all(test, feature = "dev-tools"))]
            render::probe::set_pass(match (&held, &mode) {
                (Some(_), _) => render::probe::PASS_HELD,
                (None, Mode::Idle) => render::probe::PASS_OTHER,
                (None, _) => render::probe::PASS_PRESENTING,
            });
            if self.boundary(&mode, held, regrow) {
                mode = Mode::Idle;
                continue;
            }
            if std::mem::take(&mut self.creation_answered) {
                continue;
            }
            if std::mem::take(&mut self.staged_seen) {
                self.poll_attempt();
                self.poll_early();
                self.poll_select();
            }
            if self.screen.is_none() {
                if let Some(lifetime) = self.reveal_due() {
                    mode = self.enter_loading(mode, lifetime);
                }
                continue;
            }
            #[cfg(test)]
            self.shared.frame_gates[0].pass();
            let token = match turn_extent {
                Some((notices, size)) => {
                    let token = self.image.token(notices);
                    self.apply_size(size);
                    token
                }
                None => {
                    let token = self.image.token(notices_of(self.extent.as_ref()));
                    self.apply_extent();
                    token
                }
            };
            #[cfg(test)]
            self.shared.frame_gates[1].pass();
            if self.decision_boundary() {
                mode = Mode::Idle;
                continue;
            }
            if matches!(mode, Mode::Idle)
                && self.fading().is_some()
                && let Some(next) = self.result_hold_passed()
            {
                mode = next;
            }
            if self.interim {
                mode = Mode::ResultPending;
            }
            if matches!(mode, Mode::Idle) {
                self.movie_admission(&mode);
                continue;
            }
            self.loading_text_pass(&mode);
            if !matches!(mode, Mode::Result | Mode::ResultPending)
                && let Some(next) = self.result_hold_passed()
            {
                mode = next;
            }
            let Some(screen) = &mut self.screen else {
                continue;
            };
            if let Mode::Menu {
                loading: Some(lifetime),
                update,
                ..
            } = &mode
            {
                if !self.shared.loading_current(*lifetime) {
                    mode = Mode::Idle;
                    continue;
                }
                let lifetime = *lifetime;
                let now = self.clock.now();
                let mut first = match self.first_frame {
                    Some(f) if f.lifetime == lifetime => f,
                    _ => {
                        let shown_at = update.as_deref().map_or(now, |u| u.origin);
                        #[cfg(test)]
                        {
                            *self
                                .shared
                                .first_shown
                                .lock()
                                .unwrap_or_else(PoisonError::into_inner) =
                                Some((lifetime, shown_at));
                        }
                        FirstFrame {
                            lifetime,
                            shown_at,
                            ended: false,
                            after_skin: self.decision_drawn.take() == Some(DecisionDrawnAs::Skin),
                            skinned: false,
                            #[cfg(feature = "dev-tools")]
                            hold: None,
                        }
                    }
                };
                let presented = presentation_of(
                    &self.committed,
                    self.specialized_in,
                    candidate_of(
                        self.prepared.as_ref(),
                        self.early.as_ref(),
                        self.attempt.as_ref(),
                        &**screen,
                    ),
                    self.requested,
                    (screen.staged_drawable(), screen.device()),
                    lifetime,
                );
                let unsettled = text_unsettled(
                    first.skinned,
                    &**screen,
                    lifetime,
                    update.as_deref().map(|u| u.revision),
                    presented,
                );
                let pending = !first.ended && (presented == Presented::Placeholder || unsettled);
                if pending && first.after_skin {
                    first.ended = true;
                    #[cfg(feature = "dev-tools")]
                    {
                        let miss = if unsettled { "text" } else { "atlas" };
                        println!("dev: early: miss {miss}");
                    }
                    self.first_frame = Some(first);
                    continue;
                }
                if pending && screen.device_lost() {
                    first.ended = true;
                    #[cfg(feature = "dev-tools")]
                    {
                        first.hold_ended(crate::measure::HoldEnd::DeviceLost);
                        if let Some(hold) = first.hold {
                            self.frames.hold_lost(hold);
                        }
                    }
                    self.first_frame = Some(first);
                    self.shared.report_failure(format_args!(
                        "render: {}",
                        Chain(&RenderError::DeviceLost)
                    ));
                    self.drop_screen();
                    self.shared.latch_failed();
                    mode = Mode::Idle;
                    continue;
                }
                if pending {
                    #[cfg(test)]
                    let now = hold_now(&self.shared, now, first.shown_at);
                    let wait = held_wait(now, first.shown_at, first_frame_bound(&self.shared));
                    #[cfg(feature = "dev-tools")]
                    let bound_passed = wait.is_none();
                    match wait.filter(|_| self.image.valid(notices_of(self.extent.as_ref()))) {
                        Some(wait) => {
                            #[cfg(feature = "dev-tools")]
                            let from = self.clock.now();
                            #[cfg(all(test, feature = "dev-tools"))]
                            self.shared
                                .held_allocations
                                .store(crate::alloc_count::this_thread(), Ordering::SeqCst);
                            #[cfg(test)]
                            self.shared.held[0].fetch_add(1, Ordering::SeqCst);
                            let wait = Duration::from_micros(wait.0.unsigned_abs());
                            match self.screen.as_ref().map(|s| s.upload_state()) {
                                Some(render::UploadState::Ready) => {}
                                Some(render::UploadState::InFlight) => self.wait_step(wait),
                                _ => {
                                    #[cfg(test)]
                                    count_wait(&self.shared, WaitKind::HeldPace);
                                    std::thread::sleep(wait);
                                }
                            }
                            #[cfg(feature = "dev-tools")]
                            first.held(from, self.clock.now());
                            self.first_frame = Some(first);
                            #[cfg(test)]
                            self.shared.held[1].fetch_add(1, Ordering::SeqCst);
                            continue;
                        }
                        None => {
                            first.ended = true;
                            #[cfg(feature = "dev-tools")]
                            first.hold_ended(if bound_passed {
                                crate::measure::HoldEnd::Bound
                            } else {
                                crate::measure::HoldEnd::Image
                            });
                        }
                    }
                } else {
                    #[cfg(feature = "dev-tools")]
                    first.hold_ended(crate::measure::HoldEnd::Skin);
                }
                self.first_frame = Some(first);
            }
            self.movie_admission(&mode);
            let Some(screen) = &mut self.screen else {
                continue;
            };
            // Minimized, nothing is presented, so the swap chain's waitable
            // object is never signaled: the clock paces frames instead.
            let minimized = screen.minimized();
            let swap_paced = screen.paced();
            let stepping = screen.upload_waited();
            self.mark_waiting();
            let Some(screen) = self.screen.as_mut() else {
                self.mark_running();
                continue;
            };
            let between = if !stepping {
                match self.pace_deadline.take() {
                    Some(deadline) if !(swap_paced && !minimized) => {
                        #[cfg(test)]
                        note_pace(&self.shared, Pace::Kept(deadline));
                        let left = deadline.saturating_duration_since(Instant::now());
                        if !left.is_zero() {
                            std::thread::sleep(left);
                        }
                        Between::Granted
                    }
                    _ => Between::Frame,
                }
            } else if swap_paced && !minimized {
                if self.granted {
                    Between::Frame
                } else {
                    match screen.wait_grant(pace_of(HELD_PACE)) {
                        Some(true) => Between::Granted,
                        Some(false) => Between::Pass,
                        None => Between::Frame,
                    }
                }
            } else {
                let now = Instant::now();
                let deadline = *self.pace_deadline.get_or_insert(now + CLOCK_PACE);
                if now < deadline {
                    #[cfg(all(test, feature = "dev-tools"))]
                    render::probe::set_pass(render::probe::PASS_BETWEEN);
                    let _ = screen.wait_step(
                        deadline
                            .saturating_duration_since(now)
                            .min(pace_of(HELD_PACE)),
                    );
                    #[cfg(all(test, feature = "dev-tools"))]
                    render::probe::set_pass(render::probe::PASS_PRESENTING);
                }
                if Instant::now() < deadline {
                    #[cfg(test)]
                    note_pace(&self.shared, Pace::Step(deadline));
                    Between::Pass
                } else {
                    #[cfg(test)]
                    note_pace(&self.shared, Pace::StepDue(deadline));
                    self.pace_deadline = None;
                    Between::Granted
                }
            };
            if between == Between::Pass {
                self.mark_running();
                #[cfg(test)]
                self.shared.between.fetch_add(1, Ordering::SeqCst);
                continue;
            }
            let granted = if between == Between::Granted {
                true
            } else if swap_paced && !minimized {
                #[cfg(feature = "dev-tools")]
                crate::dev::loop_probe::mark("wait0", i64::from(self.granted));
                self.granted || self.screen.as_ref().is_some_and(|s| s.wait())
            } else {
                #[cfg(test)]
                self.shared.clock_paced.fetch_add(1, Ordering::SeqCst);
                #[cfg(test)]
                note_pace(&self.shared, Pace::Fresh);
                #[cfg(feature = "dev-tools")]
                crate::dev::loop_probe::mark("sleep0", 0);
                std::thread::sleep(CLOCK_PACE);
                #[cfg(feature = "dev-tools")]
                crate::dev::loop_probe::mark("sleep1", 0);
                true
            };
            self.mark_running();
            if swap_paced && !minimized {
                if !granted {
                    #[cfg(feature = "dev-tools")]
                    crate::dev::loop_probe::mark("wait-false", 0);
                    self.stalled = true;
                    if let Some(lifetime) = self.reveal_due() {
                        mode = self.enter_loading(mode, lifetime);
                    }
                    continue;
                }
                #[cfg(feature = "dev-tools")]
                crate::dev::loop_probe::mark("wait1", 0);
                self.granted = true;
                self.stalled = false;
            }
            if let Some(lifetime) = self.reveal_due() {
                mode = self.enter_loading(mode, lifetime);
            }
            let Some(screen) = &mut self.screen else {
                continue;
            };
            if matches!(mode, Mode::End) && self.end_page.0 <= self.shared.end_cleared() {
                self.end_page.1 = EndPage::default();
                mode = Mode::Idle;
                continue;
            }
            if let Mode::Menu {
                loading: Some(lifetime),
                ..
            } = mode
                && !self.shared.loading_current(lifetime)
            {
                mode = Mode::Idle;
                continue;
            }
            let loading_frame = match mode {
                Mode::Menu { loading, .. } => loading,
                _ => None,
            };
            let elapsed = Self::launch_elapsed(&self.shared, self.started);
            if let Mode::Splash { pending } = &mode
                && (pending.is_some() || self.selection.is_some())
            {
                self.launch.followed(elapsed);
            }
            if self.launch.over(elapsed)
                && let Mode::Splash { pending } = &mut mode
            {
                if let Some(page) = pending.take() {
                    mode = Mode::Menu {
                        page,
                        update: None,
                        changed: true,
                        loading: None,
                    };
                } else if self.selection.is_some() {
                    mode = Mode::Selection;
                }
            }
            if matches!(mode, Mode::Selection)
                && self
                    .selection
                    .as_ref()
                    .is_none_or(|s| !self.shared.selection_current(s.update.lifetime))
            {
                #[cfg(feature = "dev-tools")]
                crate::dev::loop_probe::mark("sel-left-after-wait", 0);
                self.selection = None;
                mode = Mode::Idle;
                self.pool.drop_held();
                self.shared.selection_displayed.store(0, Ordering::SeqCst);
                if let Some(pointer) = &self.pointer {
                    pointer.serve(None, None, screen.target(), &mut self.drag_seen);
                }
                continue;
            }
            if matches!(mode, Mode::Result)
                && self
                    .result
                    .as_ref()
                    .is_none_or(|r| !self.shared.result_slot().current(r.lifetime))
            {
                self.enter_interim(&mode);
                self.drop_result();
                mode = Mode::Idle;
                continue;
            }
            #[cfg(all(test, feature = "dev-tools"))]
            self.after_pacing();
            if !matches!(mode, Mode::Result | Mode::ResultPending)
                && let Some(next) = self.result_hold_passed()
            {
                mode = next;
            }
            #[cfg(test)]
            if matches!(mode, Mode::Result) {
                self.shared.hold_result_frame();
            }
            self.sync_chart();
            match mode {
                Mode::Selection => {
                    if !std::mem::take(&mut self.pool.took_update) {
                        self.apply_pool_write();
                    }
                }
                Mode::Splash { .. } if self.selection.is_some() => {}
                _ => self.pool.drop_held(),
            }
            let Some(screen) = &mut self.screen else {
                continue;
            };
            #[cfg(feature = "dev-tools")]
            let mut view_stamp = None;
            #[cfg(feature = "dev-tools")]
            let mut values_stamp = None;
            #[cfg(feature = "dev-tools")]
            let mut selection_values = None;
            #[cfg(feature = "dev-tools")]
            let mut loading_stamp = None;
            #[cfg(feature = "dev-tools")]
            let mut frame_presented: Option<Presented> = None;
            #[cfg(feature = "dev-tools")]
            let mut screen_stamp = None;
            let mut frame_at = self.clock.now();
            if Self::fade_passed_at(self.result_hold, &self.shared, frame_at) {
                continue;
            }
            let mut pending_frame = false;
            #[cfg(feature = "dev-tools")]
            let mut skin_built = false;
            #[cfg(feature = "dev-tools")]
            let mut frame_began: Option<Instant> = None;
            #[cfg(feature = "dev-tools")]
            let mut skin_frame = false;
            #[cfg(feature = "dev-tools")]
            let mut presented_at: Option<TimeUs> = None;
            let mut decision_refused = None;
            let mut decision_fallback = false;
            #[cfg(feature = "dev-tools")]
            let mut decision_as = match (&mode, &self.decision_record) {
                (Mode::Menu { loading: None, .. }, Some(r))
                    if self.decision.is_some() && !self.page_turns =>
                {
                    Some(if r.ended {
                        crate::measure::DecisionDrawnAs::Ended
                    } else if r.skin {
                        crate::measure::DecisionDrawnAs::Fallback
                    } else {
                        crate::measure::DecisionDrawnAs::BuiltIn
                    })
                }
                _ => None,
            };
            #[cfg(feature = "dev-tools")]
            let mut selection_stamp: Option<(u64, u64)> = None;
            #[cfg(feature = "dev-tools")]
            let mut result_stamp: Option<crate::measure::ResultStamp> = None;
            #[cfg(feature = "dev-tools")]
            let mut selection_skinned: Option<bool> = None;
            #[cfg(feature = "dev-tools")]
            if crate::dev::loop_probe::on() {
                crate::dev::loop_probe::mark("draw0", 0);
                render::probe::set_in_play(matches!(mode, Mode::Play { .. }));
            }
            #[cfg(feature = "dev-tools")]
            let mut p_rf = false;
            let mut result_picture: Option<u64> = None;
            let drawn = match &mut mode {
                Mode::Idle => continue,
                Mode::Splash { pending } => {
                    {
                        let step = self
                            .shared
                            .launch_step
                            .lock()
                            .unwrap_or_else(PoisonError::into_inner);
                        if *step != self.launch_step {
                            self.launch_step.clone_from(&step);
                        }
                    }
                    let alpha = self.launch.alpha(elapsed);
                    let Some(drawn) = screen.splash(alpha, &self.launch_step) else {
                        mode = match pending.take() {
                            Some(page) => Mode::Menu {
                                page,
                                update: None,
                                changed: true,
                                loading: None,
                            },
                            None if self.selection.is_some() => Mode::Selection,
                            None => Mode::Idle,
                        };
                        continue;
                    };
                    drawn.map(|outcome| (timing_of(outcome), None))
                }
                Mode::Play {
                    origin,
                    state_origin,
                    screen_origin,
                    side,
                    first,
                } => {
                    #[cfg(feature = "dev-tools")]
                    let region = crate::alloc_count::AppRegion::enter();
                    effects.clear();
                    #[cfg(test)]
                    self.shared.hold_play_frame();
                    let room = effects.capacity();
                    let view = side.acquire(room, |e| effects.push(*e));
                    let gauge = view.displayed.0;
                    frame_at = self.clock.now();
                    if Self::fade_passed_at(self.result_hold, &self.shared, frame_at) {
                        continue;
                    }
                    let app = self.app.readouts(frame_at);
                    #[cfg(feature = "dev-tools")]
                    {
                        view_stamp = Some(crate::measure::ViewStamp {
                            finalized: view.finalized,
                            events: view.events,
                            playing: view.playing,
                            complete: view.complete,
                            closing: view.closing,
                            stopped: view.stopped,
                            ready: self.ready,
                            tally: view.tally,
                            shown_gauge: gauge,
                            gauges: crate::measure::gauge_values(&view.gauges),
                            look: self
                                .gauge_looks
                                .as_ref()
                                .and_then(|l| l.get(gauge).copied()),
                        });
                    }
                    let now = TimeUs(frame_at.0 - origin.0);
                    let state_us = frame_at.0 - state_origin.0;
                    let screen_us = frame_at.0 - screen_origin.0;
                    #[cfg(feature = "dev-tools")]
                    {
                        screen_stamp = Some(screen_us);
                    }
                    #[cfg(feature = "dev-tools")]
                    drop(region);
                    screen.movie_frame(
                        frame_at.0,
                        crate::movie_frame::ChartAt {
                            now: now.0,
                            k: self
                                .current
                                .as_ref()
                                .map_or(bms_model::Speed::NORMAL, |(t, _)| t.speed())
                                .twentieths(),
                        },
                    );
                    #[cfg(feature = "dev-tools")]
                    let region = crate::alloc_count::AppRegion::enter();
                    let (lanes, readouts, display_offset, ready_generation) =
                        play_presentation(self.presentation.as_mut(), self.current.as_ref(), now);
                    #[cfg(not(feature = "dev-tools"))]
                    let _ = ready_generation;
                    #[cfg(feature = "dev-tools")]
                    {
                        values_stamp = Some(crate::measure::ValuesStamp {
                            ready_generation,
                            gauge_look: view_stamp.and_then(|v| v.look),
                            gauge_value: view_stamp
                                .and_then(|v| v.gauges.get(v.shown_gauge).copied().flatten()),
                            readouts,
                            bpm_range: self
                                .current
                                .as_ref()
                                .and_then(|(t, _)| crate::attempt_context::bpm_range(t.meta())),
                            lane_option: None,
                        });
                    }
                    let overlay = self.measure.overlay();
                    let shown = overlay.iter().take_while(|l| !l.is_empty()).count();
                    #[expect(
                        clippy::indexing_slicing,
                        reason = "`shown` counts a prefix of `overlay`"
                    )]
                    let f = FrameInput {
                        now,
                        display_offset,
                        state_us,
                        screen_us,
                        lanes,
                        readouts,
                        view,
                        effects: &effects,
                        gauge,
                        overlay: &overlay[..shown],
                        target: screen.target(),
                        turntable: self.turntable.angle(),
                        app,
                    };
                    let built = screen.build(&f);
                    #[cfg(feature = "dev-tools")]
                    drop(region);
                    if let Err(e) = built {
                        self.measure.failed(&effects);
                        self.shared
                            .report_failure(format_args!("render: {}", Chain(&e)));
                        self.shared.latch_failed();
                        mode = Mode::Idle;
                        continue;
                    }
                    let drawn = screen.draw().map(|timing| (timing, Some(now)));
                    if matches!(&drawn, Ok((t, _)) if t.presented()) && *first {
                        *first = false;
                        self.shared
                            .first_frame
                            .store(self.clock.now().0, Ordering::Release);
                    }
                    drawn
                }
                Mode::Menu {
                    page,
                    update,
                    changed,
                    ..
                } => {
                    #[cfg(feature = "dev-tools")]
                    let [_, _, _, before] = crate::alloc_count::counts();
                    #[cfg(feature = "dev-tools")]
                    let app_before = crate::alloc_count::app_allocations();
                    let presented = loading_frame.map(|l| {
                        presentation_of(
                            &self.committed,
                            self.specialized_in,
                            candidate_of(
                                self.prepared.as_ref(),
                                self.early.as_ref(),
                                self.attempt.as_ref(),
                                &**screen,
                            ),
                            self.requested,
                            (screen.staged_drawable(), screen.device()),
                            l,
                        )
                    });
                    let skinned = self
                        .first_frame
                        .is_some_and(|f| loading_frame == Some(f.lifetime) && f.skinned);
                    let pending = presented == Some(Presented::Placeholder)
                        || loading_frame.zip(presented).is_some_and(|(l, p)| {
                            text_unsettled(
                                skinned,
                                &**screen,
                                l,
                                update.as_deref().map(|u| u.revision),
                                p,
                            )
                        });
                    #[cfg(feature = "dev-tools")]
                    {
                        frame_presented = if pending {
                            Some(Presented::Placeholder)
                        } else {
                            presented
                        };
                    }
                    let sampled = self.clock.now();
                    #[cfg(feature = "dev-tools")]
                    {
                        loading_stamp = loading_frame.map(|_| crate::measure::LoadingStamp {
                            sampled,
                            origin: update.as_deref().map_or(sampled, |u| u.origin),
                            settled: !pending,
                        });
                    }
                    #[cfg(feature = "dev-tools")]
                    if pending && let Some(lifetime) = loading_frame {
                        let snapshot = self.presentation.as_mut().map(|r| *r.read());
                        let frame = loading_frame_of(
                            lifetime,
                            sampled,
                            update.as_deref(),
                            snapshot.as_ref(),
                            self.turntable.angle(),
                            self.app.readouts(frame_at),
                        );
                        values_stamp = Some(loading_values(&frame, snapshot.as_ref()));
                    }
                    let drawn = if pending {
                        screen.pending_loading(page, *changed)
                    } else if let Some(lifetime) = loading_frame {
                        let snapshot = self.presentation.as_mut().map(|r| *r.read());
                        let frame = loading_frame_of(
                            lifetime,
                            sampled,
                            update.as_deref(),
                            snapshot.as_ref(),
                            self.turntable.angle(),
                            self.app.readouts(frame_at),
                        );
                        #[cfg(feature = "dev-tools")]
                        {
                            values_stamp = Some(loading_values(&frame, snapshot.as_ref()));
                        }
                        let drawn = match presented {
                            Some(Presented::Staged { token, .. }) => screen.loading_staged(
                                page,
                                update.as_deref(),
                                *changed,
                                &frame,
                                token,
                            ),
                            _ => screen.loading(page, update.as_deref(), *changed, &frame),
                        };
                        match drawn {
                            Ok(Ok(t)) => Ok(t),
                            Ok(Err(e)) => {
                                self.loading_refused = Some((lifetime, e));
                                self.shared.refused_loading(lifetime, e);
                                crate::render_report::report(format_args!(
                                    "render: the loading frame was refused: {}",
                                    Chain(&e)
                                ));
                                mode = Mode::Idle;
                                continue;
                            }
                            Err(e) => Err(e),
                        }
                    } else {
                        screen.menu(page, *changed)
                    }
                    .map(|t| (t, None));
                    if let (Some(lifetime), Ok((t, _))) = (loading_frame, &drawn)
                        && t.presented()
                    {
                        let loadend = match presented {
                            Some(Presented::Staged { loadend, .. }) => Some(loadend),
                            Some(Presented::Placeholder) | None => None,
                            Some(Presented::Ordinary | Presented::Committed) => Some(
                                self.committed
                                    .get(ScreenKind::Play)
                                    .and_then(|i| i.bundle().skin().loadend()),
                            ),
                        };
                        let clock = self.clock;
                        self.shared
                            .presented_loading(lifetime, loadend, || clock.now());
                        if let Some(f) = &mut self.first_frame
                            && f.lifetime == lifetime
                        {
                            f.ended = true;
                            f.skinned |= !pending;
                        }
                    }
                    #[cfg(feature = "dev-tools")]
                    if let Ok((t, _)) = &drawn {
                        let [_, _, _, after] = crate::alloc_count::counts();
                        let stats = if loading_frame.is_some() {
                            &mut self.loading_stats
                        } else {
                            &mut self.menu_stats
                        };
                        stats.frame(t.cpu, after - before, *changed);
                        stats.app(crate::alloc_count::app_allocations().saturating_sub(app_before));
                        if loading_frame.is_some() && t.presented() {
                            self.shared.loading_drawn.fetch_add(1, Ordering::Relaxed);
                        }
                        if *changed
                            && let Some(notice) = page.lines.iter().find(|l| {
                                l.style == crate::menu_screen::LineStyle::Notice
                                    && !l.text.is_empty()
                            })
                        {
                            println!("dev: drawn notice: {}", notice.text);
                        }
                    }
                    *changed = false;
                    drawn
                }
                Mode::Selection => {
                    #[cfg(test)]
                    if self.shared.selection_stall.load(Ordering::Acquire) {
                        std::thread::sleep(Duration::from_millis(2));
                    }
                    #[cfg(feature = "dev-tools")]
                    {
                        frame_began = Some(Instant::now());
                        let _ = crate::dev::take_build_mark();
                        let _ = crate::screens::take_visit();
                    }
                    let Some(shown) = self.selection.as_mut() else {
                        mode = Mode::Idle;
                        continue;
                    };
                    Self::selection_logic(
                        &self.committed,
                        shown,
                        &mut self.selection_states,
                        &self.scripts,
                    );
                    #[cfg(feature = "dev-tools")]
                    let [_, _, _, before] = crate::alloc_count::counts();
                    #[cfg(feature = "dev-tools")]
                    let app_before = crate::alloc_count::app_allocations();
                    if let Some(logic) = shown.logic.as_mut() {
                        logic
                            .apply_settings(shown.update.settings.as_ref(), self.tuning.as_deref());
                        logic.pointer = self
                            .pointer
                            .as_ref()
                            .and_then(|p| p.position())
                            .map(crate::pointer::point);
                    }
                    let changed = std::mem::replace(&mut shown.changed, false);
                    let cursor_chart = shown.update.cursor_chart;
                    let table = self.pool.table(screen.as_ref(), cursor_chart);
                    if let Some(logic) = shown.logic.as_mut() {
                        logic.sel.set_chart_images(table);
                    }
                    let drawn = screen.selection(
                        &shown.update,
                        shown.logic.as_mut(),
                        changed,
                        frame_at,
                        self.app.readouts(frame_at),
                    );
                    self.shared
                        .selection_displayed
                        .store(self.pool.displayed(cursor_chart), Ordering::SeqCst);
                    #[cfg(feature = "dev-tools")]
                    {
                        presented_at = Some(self.clock.now());
                        crate::dev::mark_presented();
                        selection_stamp = Some((shown.update.lifetime, shown.update.revision));
                        selection_values = shown.update.settings.as_ref().map(|s| {
                            crate::measure::SelectionValues {
                                gauge: s.gauge,
                                gauge_shift: s.gauge_shift,
                                gauge_shift_floor: s.gauge_shift_floor,
                                lane_option: s.lane_option,
                            }
                        });
                        selection_skinned = drawn.as_ref().ok().map(|d| d.skinned);
                    }
                    if let Ok(SelectionDrawn {
                        refused: Some(why), ..
                    }) = &drawn
                    {
                        crate::render_report::report(format_args!(
                            "render: the selection skin was refused, the built-in page draws from now on: {why}"
                        ));
                        screen.remove(ScreenKind::Selection);
                        self.committed.clear(ScreenKind::Selection);
                        self.pool.drop_held();
                        self.shared.selection_displayed.store(0, Ordering::SeqCst);
                        shown.logic = None;
                        self.scripts.retire_kind(ScreenKind::Selection);
                        *self
                            .shared
                            .selection_refused
                            .lock()
                            .unwrap_or_else(PoisonError::into_inner) = Some(why.clone());
                    }
                    if let Some(pointer) = &self.pointer {
                        let u = &shown.update;
                        let built = drawn.as_ref().ok().map(|d| crate::pointer::Built {
                            lifetime: u.lifetime,
                            revision: u.revision,
                            list_revision: u.list_revision,
                            cursor: u
                                .view
                                .cursor
                                .and_then(|c| u.view.rows.get(c))
                                .and_then(|r| r.index),
                            skinned: d.skinned && d.refused.is_none() && shown.logic.is_some(),
                        });
                        pointer.serve(
                            built,
                            shown.logic.as_ref(),
                            screen.target(),
                            &mut self.drag_seen,
                        );
                    }
                    #[cfg(feature = "dev-tools")]
                    if let Ok(d) = &drawn {
                        let [_, _, _, after] = crate::alloc_count::counts();
                        let lifetime = shown.update.lifetime;
                        if self.select_visit != Some(lifetime) {
                            Self::report_select(
                                &mut self.select_stats,
                                &mut self.select_visit,
                                &self.shared,
                            );
                            self.select_visit = Some(lifetime);
                        }
                        self.select_stats
                            .frame(d.timing.cpu, after - before, changed);
                        self.select_stats
                            .app(crate::alloc_count::app_allocations().saturating_sub(app_before));
                        skin_frame = shown.logic.is_some() && d.refused.is_none();
                        if changed
                            && let Some(notice) = shown.update.page.lines.iter().find(|l| {
                                l.style == crate::menu_screen::LineStyle::Notice
                                    && !l.text.is_empty()
                            })
                        {
                            println!("dev: drawn notice: {}", notice.text);
                        }
                        if d.refused.is_some() {
                            list_ended_notes(&self.scripts);
                        }
                        let u = &shown.update;
                        if self.pool.print
                            && d.timing.presented()
                            && self.pool.printed != Some((u.lifetime, u.revision))
                        {
                            self.pool.printed = Some((u.lifetime, u.revision));
                            let drew = match (cursor_chart, table) {
                                (_, Some(_)) => cursor_chart
                                    .slot_in(self.pool.generation)
                                    .map_or_else(String::new, |slot| {
                                        format!("resident {}/{slot}", self.pool.generation)
                                    }),
                                (crate::chart_currency::CursorChart::Absent, None) => {
                                    "absent".to_owned()
                                }
                                _ => "pending".to_owned(),
                            };
                            println!("dev: selection chart {}: {drew}", u.revision);
                        }
                    }
                    drawn.map(|d| (d.timing, None))
                }
                Mode::Result => {
                    #[cfg(test)]
                    if self.shared.result_stall.load(Ordering::Acquire) {
                        std::thread::sleep(Duration::from_millis(2));
                    }
                    #[cfg(feature = "dev-tools")]
                    {
                        frame_began = Some(Instant::now());
                        let _ = crate::dev::take_build_mark();
                        let _ = crate::screens::take_visit();
                    }
                    let now = frame_at;
                    let app = self.app.readouts(now);
                    if let Some(side) = &mut self.result {
                        side.drain();
                    }
                    let entry = self.shared.result_entries.drawing();
                    let fadeout = Self::result_commit(
                        screen.as_mut(),
                        self.result.as_mut(),
                        &self.shared,
                        &self.scripts,
                        now,
                    );
                    #[cfg(feature = "dev-tools")]
                    {
                        p_rf = probe_result_frame();
                    }
                    result_picture = self
                        .result
                        .as_ref()
                        .is_some_and(|s| s.presented.is_some())
                        .then_some(entry);
                    let replay_slots = self.shared.replay_slots();
                    Self::result_visit(self.result.as_mut(), now, fadeout, (&app, &replay_slots));
                    #[cfg(test)]
                    if self.result.as_ref().is_some_and(|s| s.presented.is_some()) {
                        Shared::hold_frame(&self.shared.result_commit_hold);
                    }
                    #[cfg(all(test, feature = "dev-tools"))]
                    if let Some(h) = self.result.as_ref().and_then(|s| s.presented.as_ref()) {
                        self.shared
                            .result_runtime_timers
                            .lock()
                            .unwrap_or_else(PoisonError::into_inner)
                            .push((now, h.script.running_frame_timer(0)));
                    }
                    let built = Self::result_build(
                        screen.as_mut(),
                        self.result.as_mut(),
                        now,
                        fadeout,
                        self.result_hold.is_some(),
                        (&app, &replay_slots),
                    );
                    #[cfg(feature = "dev-tools")]
                    let built = match built {
                        ResultDrawn::Built
                            if self.shared.barrier().fadeout.is_some()
                                && crate::dev::refuse_pinned_frame() =>
                        {
                            ResultDrawn::Refused(skin_model::BuildError::Kind)
                        }
                        other => other,
                    };
                    #[cfg(feature = "dev-tools")]
                    {
                        skin_built = matches!(built, ResultDrawn::Built);
                    }
                    if let Some(side) = &mut self.result
                        && std::mem::take(&mut side.reconcile)
                    {
                        self.reconcile_result();
                    }
                    let Some(screen) = &mut self.screen else {
                        continue;
                    };
                    let page = |side: Option<&ResultSide>, latest: &EndPage| match side
                        .and_then(|s| s.presented.as_ref())
                        .and_then(|h| h.page.as_ref())
                    {
                        Some(p) => p.clone(),
                        None => latest.clone(),
                    };
                    #[cfg(feature = "dev-tools")]
                    {
                        let held = self.result.as_ref().and_then(|s| s.presented.as_ref());
                        result_stamp = Some(crate::measure::ResultStamp {
                            id: match built {
                                ResultDrawn::Built => held.and_then(|h| h.payload.page.id),
                                _ => held
                                    .and_then(|h| h.page.as_ref())
                                    .map_or(self.end_page.1.id, |p| p.id),
                            },
                            path: match built {
                                ResultDrawn::Built => crate::measure::ResultPath::Skin,
                                ResultDrawn::BuiltIn => crate::measure::ResultPath::BuiltIn,
                                ResultDrawn::Pending => crate::measure::ResultPath::Pending,
                                ResultDrawn::Refused(_) => crate::measure::ResultPath::Refused,
                            },
                            page: self.end_page.0,
                            view: held.map(|h| h.payload.key),
                            sampled: now,
                            timer_origin: self
                                .result
                                .as_ref()
                                .filter(|_| matches!(built, ResultDrawn::Built))
                                .and_then(|s| s.origin),
                        });
                    }
                    match built {
                        #[cfg(feature = "dev-tools")]
                        ResultDrawn::Built
                            if self.shared.barrier().fadeout.is_some()
                                && crate::dev::lose_pinned_frame() =>
                        {
                            Err(RenderError::SurfaceLost)
                        }
                        ResultDrawn::Built => {
                            let submitted = screen.submit_result();
                            #[cfg(feature = "dev-tools")]
                            {
                                presented_at = Some(self.clock.now());
                                crate::dev::mark_presented();
                            }
                            submitted.map(|t| (t, None))
                        }
                        ResultDrawn::BuiltIn => screen
                            .end(&page(self.result.as_ref(), &self.end_page.1))
                            .map(|p| (timing_of(p), None)),
                        ResultDrawn::Pending => {
                            if screen.page_font_ready() {
                                let page = self
                                    .wait_page
                                    .get_or_insert_with(crate::loading_text::skin_wait_page);
                                pending_frame = true;
                                screen.menu(page, !self.wait_laid).map(|t| (t, None))
                            } else {
                                #[cfg(test)]
                                self.shared.bitmap_frames.fetch_add(1, Ordering::SeqCst);
                                pending_bitmap(screen.as_mut())
                            }
                        }
                        ResultDrawn::Refused(e) => {
                            self.disable_result(&e.to_string());
                            let page = page(self.result.as_ref(), &self.end_page.1);
                            #[cfg(feature = "dev-tools")]
                            if let Some(s) = &mut result_stamp {
                                s.id = page.id;
                            }
                            let Some(screen) = &mut self.screen else {
                                continue;
                            };
                            screen.end(&page).map(|p| (timing_of(p), None))
                        }
                    }
                }
                Mode::Decision => {
                    let (Some(shown), Some(dec)) =
                        (self.decision_shown.as_ref(), self.decision_screen.as_mut())
                    else {
                        mode = Mode::Idle;
                        continue;
                    };
                    let active = render::lock(&self.shared.labels).active();
                    #[cfg(all(test, feature = "dev-tools"))]
                    if let Some(f) = self
                        .shared
                        .decision_faults
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .take()
                    {
                        self.decision_faults = f;
                    }
                    #[cfg(feature = "dev-tools")]
                    let app_before = crate::alloc_count::app_allocations();
                    #[cfg(feature = "dev-tools")]
                    let region = crate::alloc_count::AppRegion::enter();
                    let built = crate::decision_side::decision_build(
                        screen.as_mut(),
                        dec,
                        self.decision_side
                            .as_ref()
                            .map(crate::decision_side::DecisionSide::store),
                        active,
                        shown,
                        frame_at,
                        #[cfg(feature = "dev-tools")]
                        &mut self.decision_faults,
                    );
                    #[cfg(feature = "dev-tools")]
                    {
                        drop(region);
                        use crate::decision_side::DecisionDrawn;
                        use crate::measure::DecisionDrawnAs;
                        let app = crate::alloc_count::app_allocations().saturating_sub(app_before);
                        let drew = match built {
                            DecisionDrawn::Built => DecisionDrawnAs::Skin,
                            DecisionDrawn::Ended => DecisionDrawnAs::Ended,
                            _ => DecisionDrawnAs::Fallback,
                        };
                        if let Some(r) = &mut self.decision_record {
                            r.app = r.app.saturating_add(app);
                            let a_build =
                                matches!(built, DecisionDrawn::Built | DecisionDrawn::Refused(_));
                            r.builds = r.builds.saturating_add(u64::from(a_build));
                            r.ended |= drew == DecisionDrawnAs::Ended;
                        }
                        decision_as = Some(drew);
                    }
                    match built {
                        crate::decision_side::DecisionDrawn::Built => {
                            #[cfg(feature = "dev-tools")]
                            let (alloc, lost) = self.decision_faults.submit();
                            #[cfg(feature = "dev-tools")]
                            if alloc {
                                drop(std::hint::black_box(Box::new(0_u8)));
                            }
                            let drawn = screen.submit_decision().map(|t| (t, None));
                            #[cfg(feature = "dev-tools")]
                            let drawn = match drawn {
                                Ok(_) if lost => Err(RenderError::SurfaceLost),
                                other => other,
                            };
                            drawn
                        }
                        other => {
                            match other {
                                crate::decision_side::DecisionDrawn::Refused(e) => {
                                    decision_refused = Some(e);
                                }
                                _ => decision_fallback = true,
                            }
                            let Some(page) = &self.decision else {
                                mode = Mode::Idle;
                                continue;
                            };
                            screen.menu(page, true).map(|t| (t, None))
                        }
                    }
                }
                Mode::ResultPending => {
                    let drawn = if screen.page_font_ready() {
                        let page = self
                            .wait_page
                            .get_or_insert_with(crate::loading_text::skin_wait_page);
                        pending_frame = true;
                        screen.menu(page, !self.wait_laid).map(|t| (t, None))
                    } else {
                        #[cfg(test)]
                        self.shared.bitmap_frames.fetch_add(1, Ordering::SeqCst);
                        pending_bitmap(screen.as_mut())
                    };
                    #[cfg(feature = "dev-tools")]
                    {
                        result_stamp = Some(crate::measure::ResultStamp {
                            id: None,
                            path: crate::measure::ResultPath::Pending,
                            page: self.end_page.0,
                            view: None,
                            sampled: frame_at,
                            timer_origin: None,
                        });
                    }
                    drawn
                }
                Mode::End => {
                    result_picture = (!self.shared.result_slot().open())
                        .then(|| self.shared.result_entries.drawing());
                    #[cfg(feature = "dev-tools")]
                    {
                        if let Some(entry) = result_picture
                            && entry != 0
                            && entry != self.rf_armed
                            && entry
                                != self
                                    .shared
                                    .result_entries
                                    .acknowledged
                                    .load(Ordering::Acquire)
                            && crate::dev::loop_probe::on()
                        {
                            self.rf_armed = entry;
                            crate::dev::loop_probe::RESULT_FRAMES
                                .store(3, std::sync::atomic::Ordering::Relaxed);
                        }
                        p_rf = probe_result_frame();
                    }
                    #[cfg(feature = "dev-tools")]
                    {
                        result_stamp = Some(crate::measure::ResultStamp {
                            id: self.end_page.1.id,
                            path: crate::measure::ResultPath::BuiltIn,
                            page: self.end_page.0,
                            view: None,
                            sampled: self.clock.now(),
                            timer_origin: None,
                        });
                    }
                    screen.end(&self.end_page.1).map(|p| (timing_of(p), None))
                }
            };
            #[cfg(feature = "dev-tools")]
            if decision_as.is_some() && presented_at.is_none() {
                presented_at = Some(self.clock.now());
            }
            #[cfg(all(test, feature = "dev-tools"))]
            if decision_refused.is_some() {
                self.shared.decision_cleanup_gate.pass();
            }
            self.wait_laid = pending_frame && drawn.is_ok();
            #[cfg(feature = "dev-tools")]
            crate::dev::loop_probe::mark("draw1", 0);
            #[cfg(feature = "dev-tools")]
            let drawn = match drawn {
                Ok(_)
                    if matches!(mode, Mode::Result | Mode::End | Mode::ResultPending)
                        && crate::dev::lose_result_frame() =>
                {
                    Err(RenderError::SurfaceLost)
                }
                other => other,
            };
            #[cfg(feature = "dev-tools")]
            if drawn.is_ok() {
                crate::dev::frame_fault();
            }
            if let Some(entry) = result_picture
                && drawn.as_ref().is_ok_and(|(t, _)| t.outcome.counts())
            {
                self.shared.result_entries.acknowledge(entry);
                self.result_unacked = false;
                self.result_hold = None;
                if matches!(mode, Mode::Result)
                    && let Some(side) = &mut self.result
                {
                    side.acked = true;
                    side.first = None;
                }
            }
            #[cfg(feature = "dev-tools")]
            let stage = stage_of(
                &mode,
                &StageFacts {
                    decision: self
                        .decision_record
                        .as_ref()
                        .zip(decision_as)
                        .map(|(r, drew)| (r.lifetime, drew)),
                    deciding: self.decision.is_some(),
                    page_turns: self.page_turns,
                    selection: selection_stamp.map(|(l, _)| l).zip(selection_skinned),
                    skin_loading: loading_frame
                        .filter(|_| frame_presented.is_some_and(|p| p != Presented::Placeholder))
                        .is_some(),
                    play: drawn.as_ref().ok().and_then(|(_, p)| *p),
                    view: view_stamp,
                    result: result_stamp,
                },
            );
            #[cfg(feature = "dev-tools")]
            {
                #[cfg(test)]
                self.shared
                    .decision_faults_fired
                    .store(self.decision_faults.fired, Ordering::SeqCst);
                if let (Some(r), Some(drew)) = (&mut self.decision_record, decision_as)
                    && matches!(&drawn, Ok((t, _)) if t.presented())
                {
                    let n = match drew {
                        crate::measure::DecisionDrawnAs::Skin => &mut r.skin_frames,
                        crate::measure::DecisionDrawnAs::Ended => &mut r.ended_frames,
                        _ => &mut r.page_frames,
                    };
                    *n = n.saturating_add(1);
                }
            }
            if decision_fallback || decision_refused.is_some() {
                if let Some(e) = decision_refused {
                    self.decision_frame_refused(e, frame_at);
                } else {
                    if let Some(shown) = self.decision_shown.as_mut() {
                        shown.slot = None;
                    }
                    self.decision_screen = None;
                }
                if matches!(mode, Mode::Decision) {
                    mode = Mode::Menu {
                        page: self.decision.clone().unwrap_or_default(),
                        update: None,
                        changed: false,
                        loading: None,
                    };
                }
            }
            #[cfg(feature = "dev-tools")]
            let presented_at = presented_at.unwrap_or_else(|| self.clock.now());
            #[cfg(test)]
            self.shared.frame_gates[2].pass();
            match &drawn {
                Ok((t, _)) if t.presented() => self
                    .image
                    .presented(token, notices_of(self.extent.as_ref())),
                _ => self.image.broken(),
            }
            #[cfg(test)]
            {
                let valid = self.image.valid(notices_of(self.extent.as_ref()));
                let [count, last] = &self.shared.stamps;
                last.store(u64::from(valid), Ordering::SeqCst);
                count.fetch_add(1, Ordering::SeqCst);
            }
            if !minimized {
                self.granted = false;
            }
            if let Some(screen) = &mut self.screen {
                screen.movie_turn();
            }
            if matches!(&drawn, Ok((t, _)) if t.outcome.counts()) {
                #[cfg(test)]
                self.shared.refilling_frames.fetch_add(1, Ordering::SeqCst);
                self.allowance = None;
                self.stalled = false;
                if let Mode::Menu {
                    loading: Some(l), ..
                } = &mode
                {
                    self.loading_presented = Some(*l);
                }
            } else if drawn.is_ok() && !swap_paced {
                self.stalled = true;
            }
            if let Ok((timing, _)) = &drawn
                && timing.presented()
            {
                self.app.presented(self.clock.now());
                if !matches!(mode, Mode::Splash { .. } | Mode::Idle)
                    && self.shared.end_launch(self.clock.now())
                {
                    self.shared.game_wake.wake();
                }
            }
            let turns = match &mode {
                Mode::Play { .. } => true,
                Mode::Menu { loading, .. } => loading.is_some() || self.page_turns,
                _ => false,
            };
            if let Ok((timing, chart)) = &drawn
                && timing.presented()
                && turns
            {
                #[cfg(feature = "dev-tools")]
                let region = chart.is_some().then(crate::alloc_count::AppRegion::enter);
                let scratch = self
                    .presentation
                    .as_mut()
                    .map_or(game::ScratchInput::NONE, |r| r.read().scratch);
                self.turntable.presented(frame_at, *chart, scratch);
                #[cfg(feature = "dev-tools")]
                drop(region);
            }
            #[cfg(feature = "dev-tools")]
            if p_rf {
                render::probe::arm_frame(false);
                crate::dev::loop_probe::mark("rf:drawn_ok", i64::from(drawn.is_ok()));
                crate::dev::loop_probe::mark(
                    "rf:presented",
                    i64::from(drawn.as_ref().is_ok_and(|(t, _)| t.presented())),
                );
            }
            #[cfg(feature = "dev-tools")]
            let p_t = render::probe::Span::start();
            let p_after = matches!(mode, Mode::Result) && drawn.is_ok();
            if p_after {
                self.after_result_frame();
            }
            #[cfg(feature = "dev-tools")]
            if p_rf {
                if p_after {
                    crate::dev::loop_probe::mark(
                        "rf:after_result_frame_us",
                        crate::dev::loop_probe::us(p_t.elapsed()),
                    );
                }
                crate::dev::loop_probe::RF_ACTIVE
                    .store(false, std::sync::atomic::Ordering::Relaxed);
            }
            #[cfg(feature = "dev-tools")]
            if skin_built && drawn.as_ref().is_ok_and(|(t, _)| t.presented()) {
                self.probe_result_frame();
            }
            #[cfg(feature = "dev-tools")]
            if matches!(mode, Mode::Result) {
                skin_frame = skin_built;
            }
            if drawn.as_ref().is_ok_and(|(t, _)| t.presented()) {
                match &mode {
                    Mode::Decision => self.decision_drawn = Some(DecisionDrawnAs::Skin),
                    Mode::Menu { loading: None, .. } if self.decision.is_some() => {
                        self.decision_drawn = Some(DecisionDrawnAs::BuiltIn);
                    }
                    _ => {}
                }
            }
            let Some(screen) = &mut self.screen else {
                continue;
            };
            match drawn {
                Ok((timing, play)) => {
                    let d = Drawn {
                        play,
                        #[cfg(feature = "dev-tools")]
                        view: view_stamp,
                        #[cfg(feature = "dev-tools")]
                        loading_stamp,
                        #[cfg(feature = "dev-tools")]
                        screen_us: screen_stamp,
                        #[cfg(feature = "dev-tools")]
                        generation: self.measure.generation(),
                        #[cfg(feature = "dev-tools")]
                        values: values_stamp,
                        #[cfg(feature = "dev-tools")]
                        selection_values,
                        #[cfg(feature = "dev-tools")]
                        screen: screen_kind(&mode, self.decision.is_some(), self.page_turns),
                        #[cfg(feature = "dev-tools")]
                        selection: selection_stamp,
                        #[cfg(feature = "dev-tools")]
                        result: result_stamp,
                        #[cfg(feature = "dev-tools")]
                        decision: self
                            .decision_record
                            .as_ref()
                            .zip(decision_as)
                            .map(|(r, drew)| (r.lifetime, drew)),
                        #[cfg(feature = "dev-tools")]
                        presented_at,
                        #[cfg(feature = "dev-tools")]
                        skin_loading: loading_frame.filter(|_| {
                            frame_presented.is_some_and(|p| p != Presented::Placeholder)
                        }),
                        #[cfg(feature = "dev-tools")]
                        stage,
                        #[cfg(feature = "dev-tools")]
                        hold: self
                            .first_frame
                            .filter(|f| loading_frame == Some(f.lifetime))
                            .and_then(|f| f.hold),
                        timing,
                        statistics: screen.statistics(),
                        presentation: screen.presentation(),
                        effects: if play.is_some() { &effects } else { &[] },
                        at: self.clock.now(),
                    };
                    #[cfg(feature = "dev-tools")]
                    if timing.presented() {
                        self.present_log.present(presented_at.0);
                    }
                    #[cfg(feature = "dev-tools")]
                    if let Some(began) = frame_began.filter(|_| skin_frame)
                        && let Some(built) = crate::dev::take_build_mark()
                        && let Some(lifetime) = if matches!(mode, Mode::Result) {
                            self.result.as_ref().map(|r| r.lifetime)
                        } else {
                            self.selection.as_ref().map(|s| s.update.lifetime)
                        }
                    {
                        let result = matches!(mode, Mode::Result);
                        let switch = result
                            && crate::dev::view_switched(
                                &mut self.frames_view,
                                self.result
                                    .as_ref()
                                    .and_then(|s| s.presented.as_ref())
                                    .map(|h| h.payload.key),
                            );
                        let frames = if result {
                            &mut self.result_frames
                        } else {
                            &mut self.select_frames
                        };
                        let visit = crate::screens::take_visit();
                        let marks = crate::dev::FrameMarks {
                            before_wait: frames.take_before_wait(),
                            began,
                            built,
                        };
                        let spans = crate::dev::Spans::of(
                            marks,
                            visit.span.saturating_add(visit.collect_span),
                            timing.cpu,
                        );
                        let presented = crate::dev::Presented {
                            at: timing.presented().then_some(presented_at.0),
                            statistics: d.statistics,
                            presentation: d.presentation,
                        };
                        if !frames.frame(lifetime, spans, visit, switch, presented) {
                            frames.report(
                                if result { "result" } else { "select" },
                                self.clock.frequency().hz(),
                            );
                            frames.frame(lifetime, spans, visit, switch, presented);
                        }
                    } else if matches!(mode, Mode::Result) {
                        let _ = self.result_frames.take_before_wait();
                    }
                    #[cfg(feature = "dev-tools")]
                    let region = play.is_some().then(crate::alloc_count::AppRegion::enter);
                    self.measure.frame(&d);
                    #[cfg(feature = "dev-tools")]
                    drop(region);
                    #[cfg(feature = "dev-tools")]
                    crate::dev::loop_probe::mark("present", d.presented_at.0);
                    self.frames.frame(screen.as_ref(), &d);
                    #[cfg(feature = "dev-tools")]
                    if timing.presented()
                        && (matches!(mode, Mode::End)
                            || matches!(mode, Mode::Result)
                                && self.result.as_ref().is_none_or(|r| {
                                    r.incoming.is_none()
                                        && r.later.is_none()
                                        && r.staging.is_none()
                                        && r.prepared.is_none()
                                }))
                    {
                        self.shared
                            .end_drawn
                            .store(self.end_page.0, Ordering::Release);
                    }
                    #[cfg(feature = "dev-tools")]
                    if matches!(mode, Mode::Selection) && timing.presented() {
                        self.shared.selection_drawn.fetch_add(1, Ordering::AcqRel);
                    }
                }
                Err(e) => {
                    if matches!(mode, Mode::Play { .. }) {
                        self.measure.failed(&effects);
                    }
                    self.shared
                        .report_failure(format_args!("render: {}", Chain(&e)));
                    self.drop_screen();
                    self.shared.latch_failed();
                    mode = Mode::Idle;
                }
            }
        }
    }

    fn menu_mode(
        mode: Mode,
        page: Box<MenuPage>,
        shared: &Shared,
        started: Instant,
        launch: &mut Launch,
    ) -> Mode {
        let elapsed = Self::launch_elapsed(shared, started);
        if matches!(mode, Mode::Splash { .. }) {
            launch.followed(elapsed);
        }
        match mode {
            Mode::Splash { .. } if !launch.over(elapsed) => Mode::Splash {
                pending: Some(page),
            },
            _ => Mode::Menu {
                page,
                update: None,
                changed: true,
                loading: None,
            },
        }
    }

    fn offer_screen_origin(&mut self, origin: Option<TimeUs>) {
        if self.screen_pending.is_none() && self.screen_resolved.is_none() {
            self.screen_pending = origin;
        }
    }

    fn resolve_screen_origin(&mut self, measure: &PlayMeasure) -> TimeUs {
        if let Some(origin) = self.screen_resolved {
            return origin;
        }
        let origin = self
            .screen_pending
            .take()
            .unwrap_or_else(|| self.ready_anchor(measure));
        self.screen_resolved = Some(origin);
        origin
    }

    fn ready_anchor(&self, measure: &PlayMeasure) -> TimeUs {
        let loadend = self
            .committed
            .get(ScreenKind::Play)
            .and_then(|i| i.bundle().skin().loadend());
        TimeUs(
            measure
                .ready_state_at
                .0
                .saturating_sub(game::loading_minimum(loadend).0),
        )
    }

    fn loading_end(&self, lifetime: u64) -> LoadingEnd {
        match (self.loading_refused, &self.screen) {
            (Some((l, e)), _) if l == lifetime => LoadingEnd::Refused(e),
            (_, None) => LoadingEnd::Lost,
            (_, Some(_)) => LoadingEnd::Ready,
        }
    }

    fn built(&self, screen: &dyn Screen) {
        self.shared.built(screen);
    }

    fn apply_extent(&mut self) {
        self.apply_size(self.extent.as_ref().and_then(|e| e.latest()));
    }

    fn apply_size(&mut self, size: Option<(u32, u32)>) {
        if let Some(size) = size
            && self.applied != Some(size)
            && let Some(screen) = &mut self.screen
        {
            screen.resize(size.0, size.1);
            self.applied = Some(size);
            self.image.changed();
        }
    }

    fn screen_built(&mut self) {
        if let Some(r) = &mut self.early {
            r.taken = false;
            r.answered = None;
            r.device = 0;
        }
        if let Some(s) = &mut self.screen {
            if let Some(font) = self.page_font.take() {
                s.give_page_font(font);
            }
            s.set_destroy_allowed(self.destroy_allowed);
            self.heavy_seen = s.heavy_ops().count;
            self.result_changes = s.result_changes();
        }
        self.report_array_creation();
        self.allowance = Some(Instant::now());
    }

    fn report_array_creation(&self) {
        if let Some((path, why)) = self.screen.as_ref().and_then(|s| s.array_creation()) {
            crate::render_report::report(format_args!("render: array creation: {path} ({why})"));
        }
    }

    fn expire_room_waits(&mut self) {
        if self.cut_off {
            return;
        }
        let now = self.clock.now();
        let room = || game::Chain(&render::timeout(render::TimeoutPhase::Room)).to_string();
        if self
            .attempt
            .as_ref()
            .is_some_and(|p| !p.taken && !p.outro && p.deadline.passed(now))
        {
            self.answer(Ok(refusal(room())));
        }
        if self
            .early
            .as_ref()
            .is_some_and(|r| !r.taken && r.deadline.passed(now))
        {
            self.refuse_early(room());
        }
        if let Some((ticket, _, reply, _)) = self.pages_owed.take_if(|(_, _, _, d)| d.passed(now)) {
            crate::render_report::report(format_args!(
                "render: the result pages begin of ticket {ticket} was refused: {}",
                room()
            ));
            let _ = reply.send(PagesAnswer::Refused(room()));
        }
    }

    fn report_residency(&mut self) {
        if self.cut_off {
            return;
        }
        let Some(s) = &mut self.screen else {
            return;
        };
        while let Some(line) = s.take_residency_line() {
            crate::render_report::report(format_args!("{line}"));
        }
        let pending = s.residency_pending();
        let n = pending.map_or(0, |(n, _)| n);
        if n != self.residency_logged {
            self.residency_logged = n;
            let oldest = pending.map_or(0, |(_, at)| {
                self.clock.now().0.saturating_sub(at.0) / 1_000_000
            });
            crate::render_report::report(format_args!(
                "render: residency pending {n} entries, oldest {oldest} s"
            ));
        }
    }

    fn screen_dropped(&mut self) {
        if let Some((_, reply)) = self.pages_hand.take() {
            let _ = reply.send(PagesAnswer::Lost);
        }
        if self.attempt.as_ref().is_some_and(|p| p.taken)
            || self.select_hand.as_ref().is_some_and(|h| h.taken)
        {
            self.staged_seen = true;
        }
        let word = self.shared.cutoff.load(Ordering::Acquire);
        if !self.cut_off && word & cutoff::ASKED != 0 && word & cutoff::PHASE != cutoff::CUT_OFF {
            self.shared
                .cutoff
                .store(cutoff::with(word, cutoff::LOST, 0), Ordering::Release);
            self.wake_for_cutoff();
        }
        self.publish_result_status();
    }

    fn wake_for_cutoff(&self) {
        #[cfg(test)]
        self.shared.cutoffs_woken.fetch_add(1, Ordering::AcqRel);
        self.shared.game_wake.wake();
    }

    const fn ends_result_hold(msg: &Result<RenderMsg, TryRecvError>) -> bool {
        matches!(
            msg,
            Ok(RenderMsg::Load { .. }
                | RenderMsg::PrepareAttempt { .. }
                | RenderMsg::Menu(_)
                | RenderMsg::Decision { .. }
                | RenderMsg::PracticePage(_)
                | RenderMsg::SelectionChanged
                | RenderMsg::Select { .. }
                | RenderMsg::Loading(_))
        )
    }

    fn hand_over(&mut self) {
        let Some(h) = self.result_hold.as_mut() else {
            return;
        };
        h.handed = Some(Handed::Result);
        if !h.held {
            return;
        }
        h.held = false;
        #[cfg(feature = "dev-tools")]
        {
            let h = *h;
            self.result_held_ended(h, crate::measure::HoldEnd::Handed);
        }
    }

    fn enter_interim(&mut self, mode: &Mode) {
        if matches!(mode, Mode::ResultPending | Mode::Result)
            && self
                .result_hold
                .is_some_and(|h| h.until.is_none() && h.handed.is_some())
        {
            self.interim = true;
        }
    }

    fn within(h: &ResultHold, now: TimeUs, shared: &Shared) -> bool {
        match h.until {
            Some(until) => now < until,
            None => held_wait(now, h.from, first_frame_bound(shared)).is_some(),
        }
    }

    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    fn fade_passed_at(hold: Option<ResultHold>, shared: &Shared, at: TimeUs) -> bool {
        hold.filter(|h| h.held && h.until.is_some())
            .is_some_and(|h| {
                #[cfg(test)]
                let at = hold_now(shared, at, h.from);
                !Self::within(&h, at, shared)
            })
    }

    fn fading(&mut self) -> Option<&mut ResultHold> {
        self.result_hold
            .as_mut()
            .filter(|h| h.held && h.until.is_some())
    }

    const fn handed_mode(handed: Handed) -> Mode {
        match handed {
            Handed::Result => Mode::Result,
            Handed::End => Mode::End,
        }
    }

    #[cfg(all(test, feature = "dev-tools"))]
    fn after_pacing(&self) {
        let hook = self
            .shared
            .after_pacing
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some((elapsed, then)) = hook {
            self.shared.hold_elapsed.store(elapsed, Ordering::SeqCst);
            then();
        }
    }

    fn result_staging_paused(&self) -> bool {
        #[cfg(test)]
        {
            self.shared.result_staging_paused.load(Ordering::SeqCst)
                && self.result.as_ref().is_some_and(|s| s.staging.is_some())
        }
        #[cfg(not(test))]
        false
    }

    fn check_result_hold(&mut self, mode: &mut Mode) {
        let Some(h) = self.result_hold else {
            return;
        };
        if self.shared.result_slot().holds(h.number) {
            return;
        }
        self.enter_interim(mode);
        self.result_hold = None;
        if matches!(mode, Mode::ResultPending) {
            *mode = Mode::Idle;
        }
    }

    fn result_hold_passed(&mut self) -> Option<Mode> {
        let h = self.result_hold.as_mut().filter(|h| h.held)?;
        let now = self.clock.now();
        #[cfg(test)]
        let now = hold_now(&self.shared, now, h.from);
        if Self::within(h, now, &self.shared) {
            return None;
        }
        let (fade, number) = (h.until.is_some(), h.number);
        if fade && !self.shared.result_slot().holds(number) {
            self.result_hold = None;
            return None;
        }
        let h = self.result_hold.as_mut()?;
        h.held = false;
        let handed = h.handed;
        #[cfg(feature = "dev-tools")]
        {
            let h = *h;
            self.result_held_ended(h, crate::measure::HoldEnd::Bound);
        }
        Some(match handed {
            Some(handed) => {
                if handed == Handed::End {
                    self.result_hold = None;
                }
                Self::handed_mode(handed)
            }
            None => Mode::ResultPending,
        })
    }

    #[cfg(feature = "dev-tools")]
    fn result_held_ended(&mut self, h: ResultHold, why: crate::measure::HoldEnd) {
        let to = self.clock.now();
        self.frames.result_hold(crate::measure::HoldStamp {
            lifetime: h.number,
            from: h.from,
            to,
            ended_by: Some(why),
        });
    }

    fn ends_cutoff(&self, msg: &Result<RenderMsg, TryRecvError>) -> bool {
        match msg {
            Ok(
                RenderMsg::Load { .. }
                | RenderMsg::Prepare(_)
                | RenderMsg::PrepareAttempt { .. }
                | RenderMsg::Menu(_)
                | RenderMsg::Decision { .. }
                | RenderMsg::PracticePage(_)
                | RenderMsg::SelectionChanged
                | RenderMsg::Select { .. },
            ) => true,
            Ok(RenderMsg::Loading(l)) => {
                self.loading_left != Some(*l)
                    && !matches!(self.paused, Some(Mode::Menu { loading: Some(p), .. }) if p == *l)
            }
            _ => false,
        }
    }

    fn end_cutoff(&mut self) {
        let count = self.screen.as_ref().map_or(0, |s| s.filled());
        self.shared
            .cutoff
            .store(cutoff::with(0, cutoff::RUNNING, count), Ordering::Release);
        if std::mem::take(&mut self.cut_off) {
            self.publish_due = true;
        }
    }

    fn check_cutoff(&mut self) {
        if self.cut_off {
            return;
        }
        let word = self.shared.cutoff.load(Ordering::Acquire);
        self.settle_for_cutoff(word);
        match word & cutoff::PHASE {
            cutoff::CUT_OFF => self.found_cut_off(),
            cutoff::LOST => {}
            _ if word & cutoff::ASKED != 0
                && self.screen.as_ref().map_or(0, |s| s.filled()) == 0 =>
            {
                self.cut_off_now();
            }
            _ => {}
        }
    }

    fn settle_for_cutoff(&mut self, word: u32) {
        if word & cutoff::ASKED == 0 {
            return;
        }
        if self.early.is_some() {
            self.drop_early();
        }
        if let Some(s) = &mut self.screen {
            s.drop_loading_text();
        }
    }

    fn cut_off_now(&mut self) {
        self.shared.cutoff.store(
            cutoff::with(cutoff::ASKED, cutoff::CUT_OFF, 0),
            Ordering::Release,
        );
        self.found_cut_off();
        self.wake_for_cutoff();
    }

    fn found_cut_off(&mut self) {
        self.cut_off = true;
        self.destroy_allowed = false;
        if let Some(s) = &mut self.screen {
            s.set_destroy_allowed(false);
        }
    }

    fn mark_waiting(&mut self) {
        if self.cut_off {
            return;
        }
        let unsettled = |run: &Self| {
            run.early.is_some() || run.screen.as_ref().is_some_and(|s| s.loading_text_held())
        };
        if unsettled(self) {
            self.settle_for_cutoff(self.shared.cutoff.load(Ordering::Acquire));
            if unsettled(self) {
                return;
            }
        }
        let mut word = self.shared.cutoff.load(Ordering::Acquire);
        loop {
            match word & cutoff::PHASE {
                cutoff::CUT_OFF => {
                    self.found_cut_off();
                    return;
                }
                cutoff::LOST => return,
                _ => {}
            }
            self.settle_for_cutoff(word);
            let filled = self.screen.as_ref().map_or(0, |s| s.filled());
            if word & cutoff::ASKED != 0 && filled == 0 {
                self.cut_off_now();
                return;
            }
            let next = cutoff::with(word, cutoff::WAITING, filled);
            match self.shared.cutoff.compare_exchange_weak(
                word,
                next,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => return,
                Err(now) => word = now,
            }
        }
    }

    fn mark_running(&mut self) {
        if self.cut_off {
            return;
        }
        let mut word = self.shared.cutoff.load(Ordering::Acquire);
        loop {
            match word & cutoff::PHASE {
                cutoff::WAITING => {}
                cutoff::CUT_OFF => {
                    self.found_cut_off();
                    return;
                }
                _ => return,
            }
            let next = (word & !cutoff::PHASE) | cutoff::RUNNING;
            match self.shared.cutoff.compare_exchange_weak(
                word,
                next,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => return,
                Err(now) => word = now,
            }
        }
    }

    fn allow_destruction(&mut self, mode: &Mode) {
        let allowed = !self.cut_off && !matches!(mode, Mode::Play { .. }) && !self.result_unacked;
        self.destroy_allowed = allowed;
        if let Some(s) = &mut self.screen {
            s.set_destroy_allowed(allowed);
        }
    }

    fn destroy_ok(&self, mode: &Mode) -> bool {
        #[cfg(all(test, feature = "dev-tools"))]
        if self.shared.destruction_held.load(Ordering::SeqCst) {
            return false;
        }
        !self.cut_off
            && !matches!(mode, Mode::Play { .. })
            && !self.result_unacked
            && !matches!(mode, Mode::Menu { loading: Some(l), .. } if self.loading_presented != Some(*l))
    }

    fn note_heavy(&mut self) {
        let Some(s) = &self.screen else {
            return;
        };
        let h = s.heavy_ops();
        if h.count != self.heavy_seen {
            self.heavy_seen = h.count;
            self.allowance = Some(h.last_end.unwrap_or_else(Instant::now));
        }
    }

    fn step_in_flight(&self) -> bool {
        self.screen
            .as_ref()
            .is_some_and(|s| s.upload_state() == render::UploadState::InFlight)
    }

    fn wait_step(&mut self, bound: Duration) {
        #[cfg(test)]
        count_wait(&self.shared, WaitKind::Completion);
        if let Some(s) = &mut self.screen
            && let Err(e) = s.wait_step(bound)
        {
            self.shared
                .report_failure(format_args!("render: {}", Chain(&e)));
            self.drop_screen();
            self.granted = false;
            self.shared.latch_failed();
        }
    }

    fn heavy_due(&self, destroy_ok: bool) -> bool {
        if self.cut_off {
            return false;
        }
        if self.bga_op.is_some() || self.creation_owed().is_some() {
            return true;
        }
        self.screen.as_ref().is_some_and(|s| {
            destroy_ok && (s.due_heavy() || (s.pool_owed() && s.filled() == 0 && !s.device_lost()))
        })
    }

    fn idle_wait(&self) -> Option<Duration> {
        let destroy_ok = !self.cut_off && !self.result_unacked;
        let upload = self
            .screen
            .as_ref()
            .map_or(render::UploadState::Idle, |s| s.upload_state());
        if upload == render::UploadState::Ready {
            return Some(Duration::ZERO);
        }
        let work = self.attempt.is_some()
            || self.reveal_arm.is_some()
            || self
                .result_hold
                .is_some_and(|h| h.held && h.until.is_some())
            || self.early.as_ref().is_some_and(|r| !r.taken)
            || self.pages_owed.is_some()
            || self.select_hand.is_some()
            || upload == render::UploadState::InFlight
            || self.decision_busy()
            || self.bga_reply.is_some()
            || self.bga_op.is_some()
            || (!self.cut_off
                && (self.handoffs.awaiting()
                    || self.screen.as_ref().is_some_and(|s| {
                        s.creating()
                            || s.residency_pending().is_some()
                            || (s.filled() > 0 && (destroy_ok || s.pending_completion()))
                    })));
        if !work {
            return None;
        }
        if self.heavy_due(destroy_ok) {
            let rest = self.allowance.map_or(Duration::ZERO, |end| {
                CLOCK_PACE.saturating_sub(end.elapsed())
            });
            return Some(rest.min(CANCEL_POLL));
        }
        Some(CANCEL_POLL)
    }

    fn held(&self, mode: &Mode) -> Option<TimeUs> {
        let (
            Mode::Menu {
                loading: Some(lifetime),
                update,
                ..
            },
            Some(screen),
        ) = (mode, &self.screen)
        else {
            return None;
        };
        if !self.shared.loading_current(*lifetime) {
            return None;
        }
        let now = self.clock.now();
        let (shown_at, skinned) = match self.first_frame {
            Some(f) if f.lifetime == *lifetime && f.ended => return None,
            Some(f) if f.lifetime == *lifetime => (f.shown_at, f.skinned),
            _ => (update.as_deref().map_or(now, |u| u.origin), false),
        };
        let presented = presentation_of(
            &self.committed,
            self.specialized_in,
            candidate_of(
                self.prepared.as_ref(),
                self.early.as_ref(),
                self.attempt.as_ref(),
                &**screen,
            ),
            self.requested,
            (screen.staged_drawable(), screen.device()),
            *lifetime,
        );
        let pending = presented == Presented::Placeholder
            || text_unsettled(
                skinned,
                &**screen,
                *lifetime,
                update.as_deref().map(|u| u.revision),
                presented,
            );
        #[cfg(test)]
        let now = hold_now(&self.shared, now, shown_at);
        (pending
            && held_wait(now, shown_at, first_frame_bound(&self.shared)).is_some()
            && self.image.valid(notices_of(self.extent.as_ref())))
        .then_some(shown_at)
    }

    fn loading_text_pass(&mut self, mode: &Mode) {
        if self.cut_off || self.shared.cutoff.load(Ordering::Acquire) & cutoff::ASKED != 0 {
            return;
        }
        let (lifetime, revision, chart) = match mode {
            Mode::Menu {
                loading: Some(lifetime),
                update: Some(update),
                ..
            } => (*lifetime, update.revision, Arc::clone(&update.chart)),
            Mode::Decision | Mode::Menu { loading: None, .. } if self.decision.is_some() => {
                let Some((lifetime, revision, chart)) = self.shared.loading_slot().held_peek()
                else {
                    return;
                };
                (lifetime, revision, chart)
            }
            _ => return,
        };
        let Some(screen) = self.screen.as_deref() else {
            return;
        };
        let on = match self.text_candidate(screen, lifetime) {
            None => return,
            Some(LoadingTarget::Staged(token)) => Some(token),
            Some(LoadingTarget::Installed) => None,
        };
        if let Some(screen) = self.screen.as_deref_mut() {
            screen.loading_text(lifetime, revision, &chart, on);
        }
    }

    fn hold_past(
        clock: QpcClock,
        shared: &Arc<Shared>,
        shown_at: TimeUs,
    ) -> impl FnMut() -> bool + use<'_> {
        let bound = first_frame_bound(shared);
        #[cfg(test)]
        let mut looks = 0_u32;
        move || {
            #[cfg(test)]
            {
                let step = shared.write_clock_step.load(Ordering::SeqCst);
                if looks > 0 && step > 0 {
                    let _ =
                        shared
                            .hold_elapsed
                            .try_update(Ordering::SeqCst, Ordering::SeqCst, |e| {
                                (e != i64::MIN).then(|| e.saturating_add(step))
                            });
                }
                looks += 1;
            }
            let now = clock.now();
            #[cfg(test)]
            let now = hold_now(shared, now, shown_at);
            held_wait(now, shown_at, bound).is_none()
        }
    }

    fn admit(&mut self, mode: &Mode, held: Option<TimeUs>) -> Admit {
        let held = held.is_some();
        let Some(end) = self.allowance else {
            return Admit::Free;
        };
        let passed = end.elapsed() >= CLOCK_PACE;
        let clock = self.screen.is_none() || matches!(mode, Mode::Idle) || held;
        match (clock, self.stalled, passed) {
            (true, _, true) => {
                self.allowance = None;
                Admit::Free
            }
            (false, true, true) => Admit::ByStall,
            _ => Admit::No,
        }
    }

    fn grant_found(&mut self) -> bool {
        let Some(s) = &self.screen else {
            return false;
        };
        if !s.paced() || s.minimized() {
            return false;
        }
        if !self.granted && s.grant_ready() {
            self.granted = true;
            self.stalled = false;
            return true;
        }
        false
    }

    fn boundary(&mut self, mode: &Mode, held: Option<TimeUs>, regrow: bool) -> bool {
        #[cfg(test)]
        self.take_handoff_seed();
        let mut dropped = false;
        debug_assert!(
            !self.cut_off || self.screen.as_ref().is_none_or(|s| s.filled() == 0),
            "a retirement entry was filled under READY's cutoff"
        );
        #[cfg(all(test, feature = "dev-tools"))]
        let (control, counted_from) = (
            self.shared.boundary_control.swap(false, Ordering::SeqCst),
            crate::alloc_count::this_thread(),
        );
        #[cfg(all(test, feature = "dev-tools"))]
        if control {
            drop(std::hint::black_box(vec![1_u8; 8]));
        }
        if !self.cut_off {
            let released = self.handoffs.read_releases();
            #[cfg(test)]
            self.shared.releases_read.fetch_add(1, Ordering::AcqRel);
            self.publish_due |= released.result;
            if let Some(s) = &mut self.screen
                && let Err(e) = s.poll_completion()
            {
                self.shared
                    .report_failure(format_args!("render: {}", Chain(&e)));
                self.drop_screen();
                self.granted = false;
                self.shared.latch_failed();
                dropped = true;
            }
            while self.handoffs.has_free()
                && let Some(s) = &mut self.screen
                && let Some(h) = s.take_handoff()
            {
                if let Err((entry, cpu)) = self.handoffs.send(h) {
                    s.return_handoff(entry, cpu);
                    break;
                }
            }
        }
        #[cfg(all(test, feature = "dev-tools"))]
        let counted = crate::alloc_count::this_thread() - counted_from;
        if self.cut_off || dropped {
            self.bga_op_boundary(false);
        } else {
            let destroy_ok = self.destroy_ok(mode);
            if destroy_ok && let Some(s) = &mut self.screen {
                let _ = s.destroy_due(false);
            }
            self.heavy_op(mode, held, regrow, destroy_ok);
        }
        self.upload_boundary(mode, held);
        if self.prefetch.is_some() {
            self.note_prefetch();
        }
        #[cfg(all(test, feature = "dev-tools"))]
        let published_from = crate::alloc_count::this_thread();
        if !self.cut_off {
            let changes = self
                .screen
                .as_ref()
                .map_or(self.result_changes, |s| s.result_changes());
            if std::mem::take(&mut self.publish_due) || changes != self.result_changes {
                self.result_changes = changes;
                self.publish_result_status();
            }
        }
        #[cfg(all(test, feature = "dev-tools"))]
        {
            let counted = counted + crate::alloc_count::this_thread() - published_from;
            let to = if control {
                &self.shared.control_allocations
            } else {
                &self.shared.boundary_allocations
            };
            to.fetch_add(counted, Ordering::SeqCst);
        }
        self.check_cutoff();
        dropped
    }

    fn heavy_op(&mut self, mode: &Mode, held: Option<TimeUs>, regrow: bool, destroy_ok: bool) {
        let bga = self.bga_op_boundary(false);
        let Some(s) = &self.screen else {
            return;
        };
        let owed = destroy_ok && s.pool_owed();
        let destroy = destroy_ok && s.due_heavy();
        let creation = self.creation_owed();
        if !(regrow || bga || owed || destroy || creation.is_some()) {
            return;
        }
        match self.admit(mode, held) {
            Admit::No => return,
            Admit::ByStall if self.grant_found() => return,
            Admit::ByStall | Admit::Free => {}
        }
        #[cfg(test)]
        let regime = if self.screen.is_none() || matches!(mode, Mode::Idle) || held.is_some() {
            Regime::Clock
        } else if self.stalled {
            Regime::Stalled
        } else {
            Regime::Presenting
        };
        if regrow {
            if !admits(self.heavy_state(FrameDue::Never, held), Ask::Heavy) {
                return;
            }
            let Some(before) = self.screen.as_ref().map(|s| s.heavy_ops().count) else {
                return;
            };
            #[cfg(test)]
            let (start, refills) = (
                Instant::now(),
                self.shared.refilling_frames.load(Ordering::SeqCst),
            );
            if let Some(s) = &mut self.screen {
                s.regrow_pool();
            }
            if self
                .screen
                .as_ref()
                .is_some_and(|s| s.heavy_ops().count != before)
            {
                #[cfg(test)]
                self.note_heavy_record(HeavyRec {
                    kind: HeavyKind::Regrowth,
                    start,
                    end: Instant::now(),
                    regime,
                    refills,
                });
                self.note_heavy();
                return;
            }
        }
        let frame = self.frame_due_by(mode, held);
        if !admits(self.heavy_state(frame, held), Ask::Heavy) {
            return;
        }
        if let Some(c) = creation {
            #[cfg(test)]
            let start = Instant::now();
            match c {
                Creation::Play => {
                    if let Some(p) = &mut self.attempt {
                        p.taken = true;
                    }
                    self.poll_attempt();
                    self.creation_answered = self.attempt.is_none();
                }
                Creation::Early => {
                    if let Some(r) = &mut self.early {
                        r.taken = true;
                    }
                    self.poll_early();
                }
                Creation::Pages => {
                    if let Some((ticket, pages, reply, deadline)) = self.pages_owed.take() {
                        if let Some(s) = self.screen.as_mut() {
                            s.set_ticket_deadline(deadline);
                        }
                        self.begin_pages(ticket, &pages, reply);
                    }
                }
                Creation::Select => {
                    if let Some(h) = &mut self.select_hand {
                        h.taken = true;
                    }
                    self.poll_select();
                }
                Creation::ResultView => {
                    #[cfg(feature = "dev-tools")]
                    let uploads = self.screen.as_ref().map_or(0, |s| s.atlas_uploads());
                    if let Some(st) = self.result.as_mut().and_then(|r| r.staging.as_mut()) {
                        st.taken = true;
                        #[cfg(feature = "dev-tools")]
                        {
                            st.uploads = uploads;
                        }
                    }
                    self.prepare_result();
                    #[cfg(test)]
                    {
                        let [delay, clock] = &self.shared.creation_hook;
                        let us = delay.swap(0, Ordering::SeqCst);
                        if us > 0 {
                            std::thread::sleep(Duration::from_micros(us.unsigned_abs()));
                            self.shared
                                .hold_elapsed
                                .store(clock.load(Ordering::SeqCst), Ordering::SeqCst);
                        }
                        self.shared
                            .creation_pass
                            .store(self.shared.passes.load(Ordering::SeqCst), Ordering::SeqCst);
                    }
                }
            }
            #[cfg(test)]
            self.note_heavy_record(HeavyRec {
                kind: match c {
                    Creation::Play | Creation::Early => HeavyKind::PlayCreation,
                    Creation::Pages => HeavyKind::PagesCreation,
                    Creation::Select => HeavyKind::SelectCreation,
                    Creation::ResultView => HeavyKind::ResultCreation,
                },
                start,
                end: Instant::now(),
                regime,
                refills: self.shared.refilling_frames.load(Ordering::SeqCst),
            });
            self.note_heavy();
            return;
        }
        let Some(before) = self.screen.as_ref().map(|s| s.heavy_ops().count) else {
            return;
        };
        #[cfg(test)]
        let (start, refills) = (
            Instant::now(),
            self.shared.refilling_frames.load(Ordering::SeqCst),
        );
        let ran = |r: &Self| {
            r.screen
                .as_ref()
                .is_some_and(|s| s.heavy_ops().count != before)
        };
        #[cfg(test)]
        let mut kind = None;
        if bga && !ran(self) {
            self.bga_op_boundary(true);
            #[cfg(test)]
            {
                kind = Some(HeavyKind::Bga);
            }
        }
        if owed
            && !ran(self)
            && let Some(s) = &mut self.screen
        {
            s.make_owed_pool();
            #[cfg(test)]
            {
                kind = Some(HeavyKind::OwedPool);
            }
        }
        if destroy
            && !ran(self)
            && let Some(s) = &mut self.screen
        {
            let _ = s.destroy_due(true);
            #[cfg(test)]
            {
                kind = Some(HeavyKind::Destruction);
            }
        }
        #[cfg(test)]
        if let Some(kind) = kind.filter(|_| ran(self)) {
            self.note_heavy_record(HeavyRec {
                kind,
                start,
                end: Instant::now(),
                regime,
                refills,
            });
        }
        self.note_heavy();
    }

    fn movie_admission(&mut self, mode: &Mode) {
        let frame = self.frame_due_by(mode, None);
        let due = !matches!(mode, Mode::Idle)
            && (self.granted || self.heavy_state(frame, None).frame_due);
        if !due && let Some(screen) = &mut self.screen {
            screen.movie_boundary();
        }
    }

    fn heavy_state(&mut self, frame: FrameDue, held: Option<TimeUs>) -> GateState {
        GateState {
            frame_due: match frame {
                FrameDue::Never => false,
                FrameDue::Now => true,
                FrameDue::Grant(g) => {
                    let found = g.ready();
                    if found {
                        self.granted = true;
                        self.stalled = false;
                    }
                    found
                }
                FrameDue::At(at) => gate_now() >= at,
            },
            cut_off: self.cut_off,
            hold_past: held
                .is_some_and(|shown_at| Self::hold_past(self.clock, &self.shared, shown_at)()),
            heavy_spent: false,
        }
    }

    fn frame_due_by(&self, mode: &Mode, held: Option<TimeUs>) -> FrameDue {
        let Some(s) = &self.screen else {
            return FrameDue::Never;
        };
        if held.is_some() || matches!(mode, Mode::Idle) {
            return FrameDue::Never;
        }
        if s.paced() && !s.minimized() {
            if self.granted {
                return FrameDue::Now;
            }
            return s.grant_probe().map_or(FrameDue::Never, FrameDue::Grant);
        }
        self.pace_deadline.map_or(FrameDue::Never, FrameDue::At)
    }

    fn boundary_slice(&mut self, mode: &Mode, held: Option<TimeUs>) -> Duration {
        let minimized = self.screen.as_ref().is_some_and(|s| s.minimized());
        let rate = self.extent.as_ref().map_or(0, |e| e.rate_mhz());
        let presents = pass_presents(held.is_some(), matches!(mode, Mode::Idle), minimized);
        let slice = upload_slice(rate, presents);
        #[cfg(feature = "dev-tools")]
        let slice = crate::dev::pinned_upload_slice().unwrap_or(slice);
        #[cfg(feature = "dev-tools")]
        if self.slice_used != Some((slice, rate)) {
            self.slice_used = Some((slice, rate));
            log_slice(slice, rate);
        }
        slice
    }

    fn begin_early(
        &mut self,
        request: u64,
        lifetime: Option<u64>,
        skin: AttemptSkin,
        reply: mpsc::SyncSender<Result<Answered, RenderError>>,
        falls_back: bool,
    ) {
        let AttemptSkin::Specialized(bundle) = skin else {
            let _ = reply.send(Ok(
                self.answered(refusal("an early request stages a specialization"))
            ));
            return;
        };
        if !self.newest(request) {
            let _ = reply.send(Ok(self.answered(refusal("a newer request superseded it"))));
            return;
        }
        self.supersede_attempts("a newer request superseded it");
        self.drop_early();
        self.early_tombstone = None;
        self.early = Some(EarlyRecord {
            request,
            lifetime,
            bundle,
            device: 0,
            target: [0, 0],
            play_selection: self.play_selection,
            reply: Some(reply),
            taken: false,
            answered: None,
            deadline: bms_model::Deadline::after(self.clock.now(), render::CREATE_BOUND),
            falls_back,
        });
        self.poll_early();
    }

    fn poll_early(&mut self) {
        let (Some(r), Some(screen)) = (&mut self.early, &mut self.screen) else {
            return;
        };
        if !r.taken {
            match screen.early_room(&r.bundle) {
                render::EarlyRoom::Release => {
                    let request = r.request;
                    match screen.release_result_deferred(&r.bundle) {
                        Ok(()) => {
                            crate::render_report::report(format_args!(
                                "render: the early staging released the result's installation for request {request}"
                            ));
                            self.released = Some(request);
                            self.reconcile_result();
                        }
                        Err(e) if e.is_refusal() => self.refuse_early(game::Chain(&e).to_string()),
                        Err(e) => self.lose_early_screen(&e),
                    }
                }
                render::EarlyRoom::Refused => {
                    let why = render::RenderError::Admission {
                        kind: ScreenKind::Play,
                        needed: 0,
                        limit: render::SHARED_TEXELS,
                    };
                    self.refuse_early(game::Chain(&why).to_string());
                }
                render::EarlyRoom::Fits | render::EarlyRoom::Wait => {}
            }
            return;
        }
        if r.answered.is_some() {
            return;
        }
        if r.device == 0 {
            r.device = screen.device();
            r.target = screen.target();
        }
        screen.set_ticket_deadline(r.deadline);
        match screen.stage_early(&r.bundle, r.request) {
            Ok(Some(token)) => {
                r.answered = Some(token);
                let reply = r.reply.take();
                let answer = Answered {
                    preparation: Preparation::Ready,
                    screen: game::ScreenKey {
                        device: r.device,
                        target: r.target,
                        skin: r.play_selection,
                    },
                    adopted: false,
                };
                if let Some(reply) = reply {
                    let _ = reply.send(Ok(answer));
                }
            }
            Ok(None) => {}
            Err(e) if e.is_refusal() => self.refuse_early(game::Chain(&e).to_string()),
            Err(e) => self.lose_early_screen(&e),
        }
    }

    fn lose_early_screen(&mut self, e: &RenderError) {
        if let Some(r) = &mut self.early {
            r.taken = false;
            r.answered = None;
            r.device = 0;
        }
        self.shared
            .report_failure(format_args!("render: {}", Chain(e)));
        self.drop_screen();
        self.granted = false;
        self.shared.latch_failed();
    }

    fn refuse_early(&mut self, why: String) {
        let Some(r) = self.early.take() else {
            return;
        };
        if let Some(screen) = &mut self.screen {
            screen.discard_token(attempt_token(r.request, screen.device()));
        }
        let refused = game::PreparationRefusal {
            location: None,
            reason: why,
        };
        crate::render_report::report(format_args!(
            "render: the early staging of request {} was refused: {}",
            r.request, refused.reason
        ));
        if let Some(reply) = r.reply {
            let _ = reply.send(Ok(self.answered(Preparation::Refused(refused.clone()))));
        }
        let cell = if r.falls_back {
            &self.shared.early_fallback
        } else {
            &self.shared.early_refusal
        };
        *cell.lock().unwrap_or_else(PoisonError::into_inner) = Some((r.request, refused.clone()));
        if let Some(lifetime) = r.lifetime
            && !r.falls_back
        {
            let _ = refuse_armed(&self.shared, lifetime);
        }
        self.early_tombstone = Some((r.request, refused));
    }

    fn drop_early(&mut self) {
        if let Some(r) = self.early.take()
            && let Some(screen) = &mut self.screen
        {
            screen.discard_token(attempt_token(r.request, screen.device()));
        }
    }

    fn promote(
        &mut self,
        early: u64,
        request: u64,
        lifetime: Option<u64>,
        skin: &AttemptSkin,
    ) -> Result<bool, game::PreparationRefusal> {
        if let Some((_, refused)) = self.early_tombstone.as_ref().filter(|(r, _)| *r == early) {
            return Err(refused.clone());
        }
        if self.released == Some(early) {
            self.released = Some(request);
            self.reconcile_result();
        }
        let Some(mut r) = self.early.take_if(|r| r.request == early) else {
            return Ok(false);
        };
        let fits = self.screen.as_ref().is_some_and(|screen| {
            r.taken
                && screen.staged_any().is_some_and(|t| t.request == early)
                && r.lifetime == lifetime
                && matches!(skin, AttemptSkin::Specialized(b) if Arc::ptr_eq(b, &r.bundle))
                && r.device == screen.device()
                && r.target == screen.target()
                && r.play_selection == self.play_selection
        });
        if let Some(reply) = r.reply.take() {
            let mut answer = self.answered(Preparation::Ready);
            answer.adopted = true;
            let _ = reply.send(Ok(answer));
        }
        if !fits && let Some(screen) = &mut self.screen {
            screen.discard_token(attempt_token(early, screen.device()));
        }
        Ok(fits)
    }

    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    fn text_candidate(&self, screen: &dyn Screen, lifetime: u64) -> Option<LoadingTarget> {
        if self.committed.pending(ScreenKind::Play)
            && let Some(t) = screen.staged_any().filter(|t| t.device == screen.device())
        {
            let early = self
                .early
                .as_ref()
                .is_some_and(|r| r.request == t.request && r.lifetime == Some(lifetime));
            let attempt = self
                .attempt
                .as_ref()
                .is_some_and(|p| p.request == t.request && p.lifetime == Some(lifetime));
            if early || attempt {
                return Some(LoadingTarget::Staged(t));
            }
        }
        let presented = presentation_of(
            &self.committed,
            self.specialized_in,
            candidate_of(
                self.prepared.as_ref(),
                self.early.as_ref(),
                self.attempt.as_ref(),
                screen,
            ),
            self.requested,
            (screen.staged_drawable(), screen.device()),
            lifetime,
        );
        match presented {
            Presented::Placeholder => None,
            Presented::Staged { token, .. } => Some(LoadingTarget::Staged(token)),
            Presented::Ordinary | Presented::Committed => Some(LoadingTarget::Installed),
        }
    }

    fn creation_owed(&self) -> Option<Creation> {
        let waits = |kind: ScreenKind, bundle: Option<&Arc<SkinBundle>>| {
            bundle.is_some_and(|b| {
                self.screen
                    .as_ref()
                    .is_some_and(|sc| sc.room_waits(kind, b))
            })
        };
        let keeps_result = |p: &Preparing| {
            p.outro
                && p.skin.as_ref().is_some_and(|b| {
                    self.screen
                        .as_ref()
                        .is_some_and(|sc| sc.play_releases_result(b))
                })
        };
        if self.attempt.as_ref().is_some_and(|p| {
            !p.taken
                && (p.adopts.is_some() || !waits(ScreenKind::Play, p.skin.as_ref()))
                && !keeps_result(p)
        }) {
            Some(Creation::Play)
        } else if self.early.as_ref().is_some_and(|r| {
            !r.taken
                && self
                    .screen
                    .as_ref()
                    .is_some_and(|sc| sc.early_room(&r.bundle) == render::EarlyRoom::Fits)
        }) {
            Some(Creation::Early)
        } else if self.pages_owed.as_ref().is_some_and(|(_, pages, _, _)| {
            !self
                .screen
                .as_ref()
                .is_some_and(|sc| sc.pages_room_waits(pages))
        }) {
            Some(Creation::Pages)
        } else if self.select_hand.as_ref().is_some_and(|h| !h.taken) {
            Some(Creation::Select)
        } else if self
            .result
            .as_ref()
            .and_then(|r| r.staging.as_ref())
            .is_some_and(|s| {
                !s.taken
                    && s.held.payload.skin.as_ref().is_none_or(|b| {
                        self.screen.as_ref().is_some_and(|sc| {
                            sc.install_creates(ScreenKind::Result, b)
                                && sc.install_room(ScreenKind::Result, b)
                        })
                    })
            })
        {
            Some(Creation::ResultView)
        } else {
            None
        }
    }

    #[cfg(test)]
    fn note_heavy_record(&self, rec: HeavyRec) {
        let mut r = self
            .shared
            .heavy_record
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if r.len() < r.capacity() {
            r.push(rec);
        }
    }

    #[cfg(test)]
    fn take_handoff_seed(&mut self) {
        let seed = self
            .shared
            .handoff_seed
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some((kind, pages)) = seed {
            let _ = self.handoffs.seed(kind, pages);
            self.publish_due = true;
        }
    }

    fn recover(&mut self) -> Result<(), RenderError> {
        if self.screen.is_none() {
            self.granted = false;
            let disabled = self.result_disabled.is_some();
            let (mut refused, mut decision_refused) = (None, None);
            let built = build(
                &mut self.make,
                &mut self.page_font,
                &mut self.committed,
                None,
                None,
                disabled,
                &mut refused,
                &mut decision_refused,
                &self.residency,
            );
            if let Some(why) = refused {
                self.disable_result(&why);
            }
            if let Some(why) = &decision_refused {
                self.disable_decision(why.clone());
            }
            let screen = built?;
            self.built(screen.as_ref());
            self.screen = Some(screen);
            self.screen_built();
            self.image.changed();
            self.result_rebuilt();
            self.applied = None;
            self.decision_rebuilt(decision_refused)?;
        }
        self.shared.clear_failed();
        Ok(())
    }

    fn begin_attempt(
        &mut self,
        request: u64,
        lifetime: Option<u64>,
        attempt: Box<AttemptContext>,
        skin: AttemptSkin,
        reply: mpsc::SyncSender<Result<Answered, RenderError>>,
        adopts: Option<u64>,
    ) {
        #[cfg(test)]
        snapshot_waits(&self.shared, 0);
        #[cfg(test)]
        self.shared
            .attempt_scratch
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(attempt.scratch_note_count());
        if !self.newest(request) {
            let _ = reply.send(Ok(self.answered(refusal("a newer request superseded it"))));
            return;
        }
        let adopted = match adopts {
            Some(early) => match self.promote(early, request, lifetime, &skin) {
                Ok(adopted) => adopted,
                Err(refused) => {
                    let _ = reply.send(Ok(self.answered(Preparation::Refused(refused))));
                    return;
                }
            },
            None => false,
        };
        self.supersede_attempts("a newer request superseded it");
        let skin = match skin {
            AttemptSkin::Specialized(bundle) => Some(bundle),
            AttemptSkin::InUse if self.committed.pending(ScreenKind::Play) => {
                let _ = reply.send(Ok(
                    self.answered(refusal("the play skin awaits its specialization"))
                ));
                return;
            }
            AttemptSkin::InUse => self.selected.clone(),
        };
        let mut p = Preparing {
            request,
            lifetime,
            attempt,
            skin,
            reply,
            taken: adopted,
            adopts: adopted.then_some(adopts).flatten(),
            adopted: false,
            deadline: bms_model::Deadline::after(self.clock.now(), render::CREATE_BOUND),
            outro: false,
        };
        if let Err(e) = self.recover() {
            let _ = p.reply.send(Err(e));
            return;
        }
        p.deadline = bms_model::Deadline::after(self.clock.now(), render::CREATE_BOUND);
        self.attempt = Some(p);
        self.poll_attempt();
    }

    fn poll_attempt(&mut self) {
        if self.attempt.is_none() {
            return;
        }
        if self.screen.is_none()
            && let Err(e) = self.recover()
        {
            self.answer(Err(e));
            return;
        }
        if self.chart.is_none() {
            self.answer(Ok(refusal("no chart is loaded")));
            return;
        }
        let (Some(p), Some(screen), Some(chart)) =
            (&mut self.attempt, &mut self.screen, self.chart.as_deref())
        else {
            return;
        };
        let base = p.attempt.context();
        let context = match &p.skin {
            Some(bundle) => PlayContext {
                scratch: bundle.scratch(),
                ..base
            },
            None => base,
        };
        let text = p.attempt.text();
        let a = AttemptInput {
            chart,
            context: &context,
            text: &text,
            target: screen.target(),
        };
        if !p.taken {
            return;
        }
        if let Some(early) = p.adopts.take() {
            match screen.adopt_attempt(early, p.request, &a) {
                Ok(true) => p.adopted = true,
                Ok(false) => {
                    p.taken = false;
                    return;
                }
                Err(e) if e.is_refusal() => {
                    self.answer(Ok(refusal(game::Chain(&e).to_string())));
                    return;
                }
                Err(e) => {
                    self.drop_screen();
                    self.granted = false;
                    self.answer(Err(e));
                    return;
                }
            }
        }
        #[cfg(feature = "dev-tools")]
        crate::dev::hold_preparing();
        screen.bga_generation(self.shared.bga_generation.load(Ordering::SeqCst));
        screen.set_ticket_deadline(p.deadline);
        let answer = screen.prepare_attempt(&a, p.skin.as_ref(), p.request, p.lifetime);
        let released = screen.take_result_release();
        if let Some([need, result, limit]) = released {
            crate::render_report::report(format_args!(
                "render: play's admission released the result's installation for request {}: play needs {need} texels with the result's {result}, of {limit}",
                p.request
            ));
            self.released = Some(p.request);
        }
        let Some(answer) = answer else {
            if released.is_some() {
                self.reconcile_result();
            }
            return;
        };
        if matches!(answer, Ok(Preparation::Ready)) {
            #[cfg(test)]
            self.shared.epochs[0].store(p.attempt.epoch(), Ordering::SeqCst);
            self.prepared = Some(Prepared {
                token: PreparedToken {
                    request: p.request,
                    device: screen.device(),
                    kind: ScreenKind::Play,
                },
                lifetime: p.lifetime,
                loadend: p.skin.as_ref().and_then(|b| b.skin().loadend()),
                screen: game::ScreenKey {
                    device: screen.device(),
                    target: screen.target(),
                    skin: self.play_selection,
                },
                declarative: p.skin.is_some(),
                presentation: (p.attempt.tempo().clone(), p.attempt.epoch()),
                scratch_notes: p.attempt.take_scratch_notes(),
                #[cfg(feature = "dev-tools")]
                ready: p.attempt.ready(),
                #[cfg(feature = "dev-tools")]
                gauge_looks: p.attempt.gauge_looks(),
            });
        }
        if answer.is_err() {
            self.drop_screen();
            self.granted = false;
        } else {
            self.reconcile_result();
        }
        self.answer(answer);
    }

    fn answer(&mut self, answer: Result<Preparation, RenderError>) {
        #[cfg(test)]
        {
            self.shared
                .answered_pass
                .store(self.shared.passes.load(Ordering::SeqCst), Ordering::SeqCst);
            snapshot_waits(&self.shared, 1);
        }
        let answer = answer.map(|preparation| self.answered(preparation));
        if let Some(p) = self.attempt.take() {
            let _ = p.reply.send(answer);
        }
        #[cfg(test)]
        self.shared.answer_gate.pass();
    }

    fn answered(&self, preparation: Preparation) -> Answered {
        let screen = match (&preparation, &self.prepared) {
            (Preparation::Ready, Some(p)) => p.screen,
            _ => self.screen_key(),
        };
        Answered {
            preparation,
            screen,
            adopted: false,
        }
    }

    fn screen_key(&self) -> game::ScreenKey {
        game::ScreenKey {
            device: self.screen.as_ref().map_or(0, |s| s.device()),
            target: self.screen.as_ref().map_or([0, 0], |s| s.target()),
            skin: self.play_selection,
        }
    }

    fn ready(&mut self, request: u64, epoch: u64) -> ReadyAnswer {
        let now = self.screen_key();
        match &mut self.prepared {
            Some(p) if p.token.request == request && p.screen == now => {
                p.presentation.1 = epoch;
                ReadyAnswer::Ready
            }
            _ => ReadyAnswer::Stale(now),
        }
    }

    fn chart_now(&self) -> crate::chart_images::ChartNow {
        crate::chart_images::ChartNow {
            generation: self.shared.chart_generation.load(Ordering::SeqCst),
            staged: self.prepared.as_ref().map(|p| p.token.request),
            committed: self.screen.as_ref().and_then(|s| s.chart_key()),
        }
    }

    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    fn sync_chart(&mut self) {
        let now = self.chart_now();
        let stale = |k: &Option<crate::chart_images::PublicationKey>, attempt: Option<u64>| {
            k.is_some_and(|k| !k.current(&now, attempt))
        };
        if self.chart_generation != now.generation || stale(&self.chart_table, None) {
            if let Some(screen) = &mut self.screen {
                screen.invalidate_chart_images();
            }
            self.chart_generation = now.generation;
            self.chart_table = None;
            self.staged_table = None;
        }
        if stale(&self.staged_table, now.staged) {
            self.staged_table = None;
        }
        let pool = self.screen.as_ref().and_then(|s| s.pool());
        let generation = pool.map_or(0, |p| p.generation);
        if self.pool.generation != generation {
            self.pool.generation = generation;
            if self
                .pool
                .held
                .as_ref()
                .is_some_and(|w| w.generation != generation)
            {
                self.pool.drop_held();
            }
        }
        let targets = ChartTargets {
            staged: now.staged,
            committed: now.committed,
            pool,
        };
        if self.chart_targets != targets {
            self.chart_targets = targets;
            *self
                .shared
                .chart_targets
                .lock()
                .unwrap_or_else(PoisonError::into_inner) = targets;
        }
    }

    fn take_chart(
        &mut self,
        generation: u64,
        request: Option<u64>,
        set: Option<Arc<crate::chart_images::ChartImages>>,
        reply: mpsc::SyncSender<crate::chart_images::Ack>,
    ) {
        use crate::chart_images::{Ack, PublicationKey, PublishedTo};
        #[cfg(test)]
        snapshot_waits(&self.shared, 2);
        if let Some(old) = self.chart_hand.take() {
            if let Some(screen) = &mut self.screen {
                screen.cancel_chart_images();
            }
            let _ = old.reply.send(Ack {
                key: old.key,
                answer: Err(render::ChartOutcome::Unavailable),
            });
        }
        #[cfg(test)]
        self.chart_held();
        self.sync_chart();
        let now = self.chart_now();
        let key = PublicationKey {
            generation,
            request,
            target: match request {
                Some(r) => PublishedTo::Staged(r),
                None => PublishedTo::Committed(now.committed),
            },
        };
        let unpublished = Ack {
            key,
            answer: Err(render::ChartOutcome::Unavailable),
        };
        if !key.current(&now, request) {
            let _ = reply.send(unpublished);
            return;
        }
        let target = match (request, self.prepared.as_ref()) {
            (None, _) => render::ChartTarget::Committed,
            (Some(_), Some(p)) => render::ChartTarget::Staged(p.token),
            (Some(_), None) => {
                let _ = reply.send(unpublished);
                return;
            }
        };
        let Some(screen) = &mut self.screen else {
            let _ = reply.send(unpublished);
            return;
        };
        let begin = |screen: &mut Box<dyn Screen>, target| match &set {
            Some(set) => screen.begin_chart_images(target, set),
            None => screen.publish_chart_absent(target).map(Some),
        };
        #[cfg(feature = "dev-tools")]
        let p_caller = crate::dev::loop_probe::Caller::set(render::probe::ATTEMPT);
        #[cfg(feature = "dev-tools")]
        let p_t = render::probe::Span::start();
        let mut begun = begin(screen, target);
        let committed = request.is_none() || matches!(begun, Err(RenderError::NoChartLayer));
        if request.is_some() && committed {
            begun = begin(screen, render::ChartTarget::Committed);
        }
        let device = screen.device();
        #[cfg(feature = "dev-tools")]
        {
            crate::dev::loop_probe::mark(
                "ci:att:publish_us",
                crate::dev::loop_probe::us(p_t.elapsed()),
            );
            crate::dev::loop_probe::mark("ci:att:staged", i64::from(!committed));
            drop(p_caller);
        }
        let hand = ChartHand {
            key,
            committed,
            now_committed: now.committed,
            device,
            reply,
            #[cfg(feature = "dev-tools")]
            at: p_t,
        };
        match begun {
            Ok(None) => self.chart_hand = Some(hand),
            Ok(Some(table)) => self.chart_answer(hand, Ok(table)),
            Err(e) => self.chart_answer(hand, Err(e)),
        }
    }

    fn check_chart_hand(&mut self) {
        if self.chart_hand.is_none() {
            return;
        }
        self.sync_chart();
        let now = self.chart_now();
        let device = self
            .screen
            .as_ref()
            .filter(|s| !s.device_lost())
            .map(|s| s.device());
        let current = self.chart_hand.as_ref().is_some_and(|h| {
            h.key.current(&now, h.key.request)
                && (!h.committed || now.committed == h.now_committed)
                && device == Some(h.device)
        });
        if current {
            return;
        }
        if let Some(screen) = &mut self.screen {
            screen.cancel_chart_images();
        }
        if let Some(hand) = self.chart_hand.take() {
            self.chart_answer(hand, Err(RenderError::ChartChanged));
        }
    }

    fn chart_answer(
        &mut self,
        hand: ChartHand,
        end: Result<skin_model::chart_image::ChartTable, RenderError>,
    ) {
        use crate::chart_images::{Ack, PublicationKey, PublishedTo};
        self.sync_chart();
        let now = self.chart_now();
        let current = hand.key.current(&now, hand.key.request)
            && (!hand.committed || now.committed == hand.now_committed);
        let answer = match end {
            _ if !current => Err(render::ChartOutcome::Unavailable),
            end => end.map_err(|e| e.chart_outcome()),
        };
        let left = answer.is_ok() || answer == Err(render::ChartOutcome::Absent);
        if left && hand.committed {
            self.chart_table = Some(PublicationKey {
                generation: hand.key.generation,
                request: None,
                target: PublishedTo::Committed(hand.now_committed),
            });
        } else if left {
            self.staged_table = Some(hand.key);
        }
        #[cfg(feature = "dev-tools")]
        {
            crate::dev::loop_probe::mark("ci:att:ok", i64::from(answer.is_ok()));
            crate::dev::loop_probe::mark(
                "ci:att:answer_us",
                crate::dev::loop_probe::us(hand.at.elapsed()),
            );
        }
        #[cfg(test)]
        snapshot_waits(&self.shared, 3);
        let _ = hand.reply.send(Ack {
            key: hand.key,
            answer,
        });
    }

    fn bga(&mut self, generation: u64, msg: crate::bga::BgaMsg) {
        use crate::bga::BgaMsg;
        let current = self.shared.bga_generation.load(Ordering::SeqCst) == generation;
        let msg = match msg {
            BgaMsg::Videos(manifest) => {
                if current && let Some(s) = self.screen.as_mut() {
                    s.chart_manifest(generation, manifest);
                }
                return;
            }
            msg => msg,
        };
        let in_use = current && self.screen.as_ref().is_some_and(|s| s.bga_in_use());
        let stale = render::BgaFault::Stale;
        let msg = match msg {
            BgaMsg::Begin { pages, reply } if current && self.screen.is_some() => {
                self.hold_bga(generation, BgaOp::Begin { pages, reply });
                return;
            }
            BgaMsg::Drop if in_use => {
                self.hold_bga(generation, BgaOp::Drop);
                return;
            }
            BgaMsg::Publish {
                key: None,
                entries,
                reply,
            } if in_use => {
                #[cfg(test)]
                self.bga_held_publication();
                self.hold_bga(generation, BgaOp::Absent { entries, reply });
                return;
            }
            msg => msg,
        };
        #[cfg(test)]
        if matches!(msg, BgaMsg::Publish { .. }) {
            self.bga_held_publication();
        }
        let screen = self.screen.as_mut().filter(|_| current);
        match msg {
            BgaMsg::Begin { reply, .. } => {
                let _ = reply.send(Err(stale));
            }
            BgaMsg::Cells { key, cells, reply } => {
                if let Some((_, superseded)) = self.bga_reply.take() {
                    let _ = superseded.send(Err(stale));
                }
                match screen.map_or(Err(stale), |s| s.stage_bga_cells(key, cells)) {
                    Ok(()) => self.bga_reply = Some((generation, reply)),
                    Err(e) => {
                        let _ = reply.send(Err(e));
                    }
                }
            }
            BgaMsg::Publish {
                key,
                entries,
                reply,
            } => {
                let _ = reply.give(|| screen.map_or(Err(stale), |s| s.publish_bga(key, entries)));
            }
            BgaMsg::Reuse { key, reply } => {
                let _ = reply.send(screen.and_then(|s| s.published_bga(key)));
            }
            BgaMsg::Drop => {
                if let Some(s) = screen {
                    s.drop_bga();
                }
            }
            BgaMsg::Videos(_) => {}
        }
    }

    #[cfg(test)]
    fn bga_held_publication(&self) {
        let end = Instant::now() + hook_bound();
        while self.shared.bga_hold.load(Ordering::SeqCst) && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    fn hold_bga(&mut self, generation: u64, op: BgaOp) {
        #[cfg(test)]
        self.shared.bga_ops_held.fetch_add(1, Ordering::AcqRel);
        if let Some((_, replaced)) = self.bga_op.replace((generation, op)) {
            replaced.stale();
        }
    }

    fn bga_op_boundary(&mut self, heavy: bool) -> bool {
        let Some((generation, op)) = &self.bga_op else {
            return false;
        };
        let current = self.shared.bga_generation.load(Ordering::SeqCst) == *generation;
        let run = match (&self.screen, op) {
            (Some(s), BgaOp::Drop | BgaOp::Absent { .. }) if current => heavy || !s.bga_in_use(),
            (Some(_), BgaOp::Begin { .. }) if current => heavy,
            _ => {
                if let Some((_, op)) = self.bga_op.take() {
                    op.stale();
                }
                return false;
            }
        };
        if !run {
            return true;
        }
        let (Some((_, op)), Some(s)) = (self.bga_op.take(), self.screen.as_mut()) else {
            return false;
        };
        match op {
            BgaOp::Begin { pages, reply } => {
                let _ = reply.send(s.begin_bga(pages));
            }
            BgaOp::Drop => s.drop_bga(),
            BgaOp::Absent { entries, reply } => {
                let _ = reply.give(|| s.publish_bga(None, entries));
            }
        }
        false
    }

    fn upload_boundary(&mut self, mode: &Mode, held: Option<TimeUs>) {
        let stale = render::BgaStep::Done(Err(render::BgaFault::Stale));
        let current = self
            .bga_reply
            .as_ref()
            .map(|(g, _)| self.shared.bga_generation.load(Ordering::SeqCst) == *g);
        if current == Some(false)
            && let Some(s) = self.screen.as_mut()
        {
            s.cancel_bga_upload();
        }
        self.check_chart_hand();
        self.check_pages_hand();
        #[cfg(feature = "dev-tools")]
        let _caller = self
            .select_hand
            .as_ref()
            .filter(|h| h.taken)
            .map(|_| crate::dev::loop_probe::Caller::set(render::probe::SELECT_SKIN));
        #[cfg(all(test, feature = "dev-tools"))]
        if let Some(s) = self.screen.as_mut() {
            let us = self.shared.step_delay_us.load(Ordering::SeqCst);
            s.delay_steps((us > 0).then(|| Duration::from_micros(us)));
            let slot = self
                .shared
                .slice_clock
                .0
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            let at = (slot.0, s.device());
            if at != self.slice_clock_applied {
                s.set_slice_clock(slot.1.clone());
                self.slice_clock_applied = at;
            }
        }
        if self.result_staging_paused() {
            return;
        }
        #[cfg(all(test, feature = "dev-tools"))]
        if self.shared.refuse_step.swap(false, Ordering::SeqCst)
            && let Some(s) = self.screen.as_mut()
        {
            s.refuse_next_step();
        }
        #[cfg(all(test, feature = "dev-tools"))]
        let logged = (
            self.screen.as_ref().map_or(0, |s| s.steps_logged().1),
            render::probe::steps(),
        );
        let mut pages_end = None;
        let frame = self.frame_due_by(mode, held);
        let slice = self.boundary_slice(mode, held);
        #[cfg(all(test, feature = "dev-tools"))]
        if self.shared.slices.0.load(Ordering::SeqCst) {
            let pass = self.shared.passes.load(Ordering::SeqCst);
            self.shared
                .slices
                .1
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push((pass, slice));
        }
        let chart = self
            .chart_hand
            .as_ref()
            .map(|h| (&*self.shared.chart_generation, h.key.generation));
        let loading = match mode {
            Mode::Menu {
                loading: Some(lifetime),
                update: Some(update),
                ..
            } => Some((*lifetime, update.revision)),
            _ => None,
        };
        let bga = self
            .bga_reply
            .as_ref()
            .map(|(g, _)| (&*self.shared.bga_generation, *g));
        let mut granted = false;
        let step = match self.screen.as_mut() {
            Some(s) => {
                let mut up = match held {
                    Some(shown_at) => s.upload_boundary(
                        &mut PassGate {
                            frame,
                            cut_off: self.cut_off,
                            cutoff: Some(&self.shared.cutoff),
                            hold: Some(Self::hold_past(self.clock, &self.shared, shown_at)),
                            chart,
                            bga,
                            loading,
                            slot: Some(&self.shared.loading),
                            granted: &mut granted,
                        },
                        slice,
                    ),
                    None => s.upload_boundary(
                        &mut PassGate::<fn() -> bool> {
                            frame,
                            cut_off: self.cut_off,
                            cutoff: Some(&self.shared.cutoff),
                            hold: None,
                            chart,
                            bga,
                            loading,
                            slot: Some(&self.shared.loading),
                            granted: &mut granted,
                        },
                        slice,
                    ),
                };
                self.staged_seen |= up.staged.is_some();
                pages_end = up.pages.take();
                if granted {
                    self.granted = true;
                    self.stalled = false;
                }
                if let Some(end) = up.chart
                    && let Some(hand) = self.chart_hand.take()
                {
                    self.chart_answer(hand, end);
                }
                #[cfg(test)]
                if up.staged.is_some() {
                    self.shared
                        .staged_pass
                        .store(self.shared.passes.load(Ordering::SeqCst), Ordering::SeqCst);
                }
                if current == Some(false) {
                    stale
                } else {
                    up.bga
                }
            }
            None => stale,
        };
        #[cfg(all(test, feature = "dev-tools"))]
        self.record_steps(logged, held.is_some());
        if let Some(end) = pages_end {
            self.pages_end(end);
        }
        if self.bga_reply.is_none() {
            return;
        }
        let answer = match step {
            render::BgaStep::Pending => return,
            render::BgaStep::Idle => Err(render::BgaFault::Stale),
            render::BgaStep::Done(r) => r,
        };
        if let Some((_, reply)) = self.bga_reply.take() {
            let _ = reply.send(answer);
        }
    }

    #[cfg(all(test, feature = "dev-tools"))]
    fn record_steps(&self, (logged, stepped): (usize, u64), held: bool) {
        let Some(s) = self.screen.as_ref() else {
            return;
        };
        let (_, now) = s.steps_logged();
        let others = (render::probe::steps() - stepped).saturating_sub((now - logged) as u64);
        let mut records = self
            .shared
            .step_records
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let pass = self.shared.passes.load(Ordering::SeqCst);
        for _ in logged..now {
            records.push(StepRecord {
                atlas: true,
                held,
                pass,
                at: Instant::now(),
            });
        }
        for _ in 0..others {
            records.push(StepRecord {
                atlas: false,
                held,
                pass,
                at: Instant::now(),
            });
        }
    }

    #[cfg(test)]
    fn chart_held(&self) {
        let end = Instant::now() + hook_bound();
        while self.shared.chart_hold.load(Ordering::SeqCst) && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    fn apply_pool_write(&mut self) {
        let Some(w) = self.pool.held.take() else {
            return;
        };
        let outcome = match &mut self.screen {
            Some(screen) if w.generation == self.pool.generation && w.generation != 0 => {
                let [stage, _, banner] = w.fits.fitted();
                screen.write_pool_slot(w.generation, w.slot, [stage, banner])
            }
            _ => Err(render::PoolWriteError::Stale),
        };
        w.answer(outcome);
    }

    fn commit(&mut self, request: u64) -> Result<Declared, CommitError> {
        let current = self.shared.current_lifetime();
        let shared = Arc::clone(&self.shared);
        let mut commits = shared.commits();
        if commits.withdrawn >= request {
            self.discard(request);
            return Err(CommitError::NothingStaged);
        }
        let Some(staged) = self.prepared.as_ref().map(|p| p.token.request) else {
            return Err(CommitError::NothingStaged);
        };
        if staged != request {
            return Err(CommitError::Request {
                staged,
                asked: request,
            });
        }
        let before = self.chart_now();
        let moving = self
            .staged_table
            .take()
            .filter(|k| k.current(&before, Some(request)));
        let Some(p) = self.prepared.take() else {
            return Err(CommitError::NothingStaged);
        };
        let Some(screen) = &mut self.screen else {
            return Err(CommitError::Device);
        };
        if let Err(e) = screen.commit(p.token) {
            screen.discard_token(p.token);
            return Err(e);
        }
        if let Some(k) = moving {
            self.chart_table = Some(crate::chart_images::PublicationKey {
                request: None,
                target: crate::chart_images::PublishedTo::Committed(screen.chart_key()),
                ..k
            });
        }
        let mut declared = None;
        if p.declarative && self.committed.pending(ScreenKind::Play) {
            self.committed
                .pend(ScreenKind::Play, screen.installation(ScreenKind::Play));
            self.specialized_in = p.lifetime;
            if let Some(lifetime) = p.lifetime.filter(|&l| Some(l) == current) {
                declared = Some((
                    lifetime,
                    self.committed
                        .get(ScreenKind::Play)
                        .and_then(|i| i.bundle().skin().loadend()),
                ));
            }
        } else if p.declarative {
            self.committed
                .set(ScreenKind::Play, screen.installation(ScreenKind::Play));
        }
        let drawn = Declared::of(
            self.committed
                .get(ScreenKind::Play)
                .map(|i| i.bundle().skin().as_ref()),
        );
        #[cfg(test)]
        self.shared.epochs[1].store(p.presentation.1, Ordering::SeqCst);
        self.current = Some(p.presentation);
        self.turntable.attempt(p.scratch_notes);
        #[cfg(feature = "dev-tools")]
        {
            self.ready = Some(p.ready);
            self.gauge_looks = Some(p.gauge_looks);
        }
        commits.committed = request;
        commits.receipt = Receipt {
            request,
            declared: drawn,
            loadend: declared,
        };
        drop(commits);
        #[cfg(test)]
        {
            let deadline = Instant::now() + hook_bound();
            while self.shared.hold_declaration.load(Ordering::Acquire) {
                if Instant::now() >= deadline {
                    self.shared
                        .declaration_expired
                        .store(true, Ordering::Release);
                    break;
                }
                self.shared.declaration_held.store(true, Ordering::Release);
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
        }
        if let Some((lifetime, loadend)) = declared {
            self.shared.committed_loading(lifetime, loadend);
        }
        Ok(drawn)
    }

    fn newest(&mut self, request: u64) -> bool {
        if request <= self.requested {
            return false;
        }
        self.requested = request;
        true
    }

    fn select(
        &mut self,
        request: u64,
        kind: ScreenKind,
        skin: Option<Arc<SkinBundle>>,
        script: ScriptSlot,
    ) -> Result<Preparation, RenderError> {
        if !self.newest(request) {
            return Ok(refusal("a newer request superseded it"));
        }
        self.supersede_attempts("a newer skin selection superseded it");
        let Some(bundle) = skin else {
            if kind != ScreenKind::Play {
                return self.remove(request, kind);
            }
            self.selected = None;
            self.play_selection = request;
            return Ok(Preparation::Ready);
        };
        if let Err(e) = self.recover() {
            self.shared.latch_failed();
            return Err(e);
        }
        let Some(screen) = &mut self.screen else {
            return Err(RenderError::SurfaceLost);
        };
        #[cfg(feature = "dev-tools")]
        if kind == ScreenKind::Result {
            crate::dev::hold_result_upload();
            if crate::dev::refuse_result_select() {
                return Ok(refusal("dev: the result's selection was refused"));
            }
        }
        #[cfg(feature = "dev-tools")]
        let uploads = screen.atlas_uploads();
        let installed = screen.install(kind, &bundle, request);
        #[cfg(feature = "dev-tools")]
        if kind == ScreenKind::Result {
            crate::dev::result_staged(screen.atlas_uploads() - uploads);
        }
        self.select_installed(request, kind, bundle, script, installed)
    }

    fn select_installed(
        &mut self,
        request: u64,
        kind: ScreenKind,
        bundle: Arc<SkinBundle>,
        script: ScriptSlot,
        installed: Result<Preparation, RenderError>,
    ) -> Result<Preparation, RenderError> {
        let Some(screen) = &mut self.screen else {
            return Err(RenderError::SurfaceLost);
        };
        match installed {
            Ok(Preparation::Ready) => {
                let shared = Arc::clone(&self.shared);
                let mut commits = shared.commits();
                if commits.withdrawn >= request {
                    screen.discard_token(PreparedToken {
                        request,
                        device: screen.device(),
                        kind,
                    });
                    return Ok(Preparation::Cancelled);
                }
                let token = PreparedToken {
                    request,
                    device: screen.device(),
                    kind,
                };
                if let Err(e) = screen.commit(token) {
                    screen.discard_token(PreparedToken {
                        request,
                        device: screen.device(),
                        kind,
                    });
                    return Ok(refusal(e.to_string()));
                }
                commits.committed = commits.committed.max(request);
                drop(commits);
                self.committed.set(kind, screen.installation(kind));
                self.scripts
                    .commit(kind, Arc::as_ptr(&bundle).addr(), script);
                #[cfg(feature = "dev-tools")]
                list_ended_notes(&self.scripts);
                if kind == ScreenKind::Play {
                    self.selected = Some(bundle);
                    self.play_selection = request;
                }
                if kind == ScreenKind::Decision {
                    #[cfg(feature = "dev-tools")]
                    {
                        let book = render::lock(&self.shared.labels);
                        self.shared
                            .note_decision_skin(&book, DecisionSkin::Installed);
                    }
                    self.ensure_decision();
                }
                Ok(Preparation::Ready)
            }
            Ok(refused) => {
                screen.discard_token(PreparedToken {
                    request,
                    device: screen.device(),
                    kind,
                });
                Ok(refused)
            }
            Err(e) => {
                self.drop_screen();
                self.granted = false;
                self.shared.latch_failed();
                Err(e)
            }
        }
    }

    fn supersede_attempts(&mut self, why: &str) {
        if let Some(h) = self.select_hand.take() {
            if let Some(screen) = &mut self.screen {
                screen.discard_token(PreparedToken {
                    request: h.request,
                    device: screen.device(),
                    kind: h.kind,
                });
            }
            let _ = h.reply.send(Ok(refusal(why)));
        }
        if let Some(p) = self.attempt.take() {
            let _ = p.reply.send(Ok(self.answered(refusal(why))));
            if let Some(screen) = &mut self.screen {
                screen.discard_token(attempt_token(p.request, screen.device()));
            }
        }
        self.drop_prepared();
    }

    fn pend(&mut self, request: u64, kind: ScreenKind) -> Result<Preparation, RenderError> {
        if kind != ScreenKind::Play {
            return Ok(refusal(format!("the {kind} skin cannot be pending")));
        }
        if !self.newest(request) {
            return Ok(refusal("a newer request superseded it"));
        }
        self.supersede_attempts("a newer skin selection superseded it");
        if let Err(e) = self.recover() {
            self.shared.latch_failed();
            return Err(e);
        }
        let shared = Arc::clone(&self.shared);
        let mut commits = shared.commits();
        if commits.withdrawn >= request {
            return Ok(Preparation::Cancelled);
        }
        self.committed.pend(kind, None);
        self.selected = None;
        self.play_selection = request;
        self.specialized_in = None;
        commits.committed = commits.committed.max(request);
        Ok(Preparation::Ready)
    }

    fn begin_select(
        &mut self,
        request: u64,
        kind: ScreenKind,
        bundle: Arc<SkinBundle>,
        script: ScriptSlot,
        reply: mpsc::SyncSender<Result<Preparation, RenderError>>,
    ) -> Option<Result<Preparation, RenderError>> {
        if !self.newest(request) {
            return Some(Ok(refusal("a newer request superseded it")));
        }
        self.supersede_attempts("a newer skin selection superseded it");
        if let Err(e) = self.recover() {
            self.shared.latch_failed();
            return Some(Err(e));
        }
        #[cfg(feature = "dev-tools")]
        {
            crate::dev::hold_result_upload();
            if crate::dev::refuse_result_select() {
                return Some(Ok(refusal("dev: the result's selection was refused")));
            }
        }
        self.select_hand = Some(SelectHand {
            request,
            kind,
            bundle,
            script,
            reply,
            taken: false,
            #[cfg(feature = "dev-tools")]
            uploads: 0,
        });
        None
    }

    fn poll_select(&mut self) {
        let Some(h) = self.select_hand.as_ref().filter(|h| h.taken) else {
            return;
        };
        let request = h.request;
        if self.shared.commits().withdrawn >= request {
            if let Some(h) = self.select_hand.take() {
                if let Some(s) = &mut self.screen {
                    s.discard_token(PreparedToken {
                        request,
                        device: s.device(),
                        kind: h.kind,
                    });
                }
                let _ = h.reply.send(Ok(Preparation::Cancelled));
            }
            return;
        }
        if self.screen.is_none()
            && let Err(e) = self.recover()
        {
            if let Some(h) = self.select_hand.take() {
                let _ = h.reply.send(Err(e));
            }
            return;
        }
        let (Some(h), Some(screen)) = (self.select_hand.as_mut(), self.screen.as_mut()) else {
            return;
        };
        #[cfg(feature = "dev-tools")]
        let before = screen.atlas_uploads();
        #[cfg(feature = "dev-tools")]
        let caller = crate::dev::loop_probe::Caller::set(render::probe::SELECT_SKIN);
        let installed = screen.install_stepped(h.kind, &h.bundle, h.request);
        #[cfg(feature = "dev-tools")]
        drop(caller);
        #[cfg(feature = "dev-tools")]
        {
            h.uploads += screen.atlas_uploads() - before;
        }
        let Some(installed) = installed else {
            return;
        };
        let Some(h) = self.select_hand.take() else {
            return;
        };
        #[cfg(feature = "dev-tools")]
        if h.kind == ScreenKind::Result {
            crate::dev::result_staged(h.uploads);
        }
        let answer = self.select_installed(h.request, h.kind, h.bundle, h.script, installed);
        self.reconcile_result();
        let _ = h.reply.send(answer);
    }

    fn remove(&mut self, request: u64, kind: ScreenKind) -> Result<Preparation, RenderError> {
        if let Err(e) = self.recover() {
            self.shared.latch_failed();
            return Err(e);
        }
        let Some(screen) = &mut self.screen else {
            return Err(RenderError::SurfaceLost);
        };
        let shared = Arc::clone(&self.shared);
        let mut commits = shared.commits();
        if commits.withdrawn >= request {
            return Ok(Preparation::Cancelled);
        }
        screen.remove(kind);
        self.committed.clear(kind);
        self.scripts.retire_kind(kind);
        #[cfg(feature = "dev-tools")]
        list_ended_notes(&self.scripts);
        if kind == ScreenKind::Decision {
            self.decision_side = None;
        }
        commits.committed = commits.committed.max(request);
        #[cfg(feature = "dev-tools")]
        if kind == ScreenKind::Decision {
            drop(commits);
            let book = render::lock(&self.shared.labels);
            self.shared.note_decision_skin(&book, DecisionSkin::None);
        }
        Ok(Preparation::Ready)
    }

    fn discard(&mut self, request: u64) {
        if self.early.as_ref().is_some_and(|r| r.request == request) {
            self.drop_early();
        }
        if self
            .early_tombstone
            .as_ref()
            .is_some_and(|(r, _)| *r == request)
        {
            self.early_tombstone = None;
        }
        if self.attempt.as_ref().is_some_and(|p| p.request == request) {
            self.attempt = None;
            if let Some(screen) = &mut self.screen {
                screen.discard_token(attempt_token(request, screen.device()));
            }
        }
        if self
            .prepared
            .as_ref()
            .is_some_and(|p| p.token.request == request)
        {
            self.drop_prepared();
        }
    }

    fn drop_prepared(&mut self) {
        if let Some(p) = self.prepared.take()
            && let Some(screen) = &mut self.screen
        {
            screen.discard_token(p.token);
        }
    }

    fn prepare(&mut self) -> Result<(), RenderError> {
        let chart = self.chart.as_deref();
        let section = self.section.as_ref();
        let (mut refused, mut decision_refused) = (None, None);
        let ready = match (&mut self.screen, chart) {
            (Some(s), Some(chart)) => s.load(chart, section),
            (Some(_), None) => Ok(()),
            (None, _) => {
                let built = build(
                    &mut self.make,
                    &mut self.page_font,
                    &mut self.committed,
                    chart,
                    section,
                    self.result_disabled.is_some(),
                    &mut refused,
                    &mut decision_refused,
                    &self.residency,
                );
                if let Some(why) = refused.take() {
                    self.disable_result(&why);
                }
                if let Some(why) = &decision_refused {
                    self.disable_decision(why.clone());
                }
                built.and_then(|s| {
                    self.built(s.as_ref());
                    self.screen = Some(s);
                    self.screen_built();
                    self.image.changed();
                    self.applied = None;
                    self.result_rebuilt();
                    self.decision_rebuilt(decision_refused.take())
                })
            }
        };
        if ready.is_ok() {
            self.shared.clear_failed();
        } else {
            self.keep_page_font();
            self.screen = None;
            self.image.changed();
            self.granted = false;
            self.screen_dropped();
        }
        ready
    }
}

impl Run {
    fn decision_skinned(&self) -> bool {
        self.decision.is_some()
            && self
                .decision_shown
                .as_ref()
                .is_some_and(|s| s.slot.is_some())
    }

    fn enter_loading(&mut self, mode: Mode, lifetime: u64) -> Mode {
        self.clear_decision();
        self.turntable.begin_presentation();
        if let Some((page, update)) = self.shared.take_loading(lifetime)
            && self.loading_refused.is_none_or(|(l, _)| l != lifetime)
        {
            match self.paused.take() {
                Some(
                    kept @ Mode::Menu {
                        loading: Some(l), ..
                    },
                ) if l == lifetime => {
                    self.paused = Some(take_loading(kept, lifetime, page, update));
                }
                other => {
                    self.paused = other;
                    return take_loading(mode, lifetime, page, update);
                }
            }
        }
        mode
    }

    fn reveal_due(&mut self) -> Option<u64> {
        if self.reveal_arm.is_some_and(|a| a.result)
            && self.current_result().is_some()
            && self.result_fell_back()
            && let Some(arm) = self.reveal_arm.as_mut()
        {
            arm.at = arm.built_in;
        }
        let arm = self.reveal_arm?;
        #[cfg(test)]
        if self.shared.reveal_paused.load(Ordering::SeqCst) {
            return None;
        }
        let now = self.clock.now();
        #[cfg(test)]
        let now = match self.shared.reveal_clock.load(Ordering::SeqCst) {
            i64::MIN => now,
            at => TimeUs(at),
        };
        if now < arm.at {
            return None;
        }
        #[cfg(test)]
        self.shared.reveal_eligible.fetch_add(1, Ordering::SeqCst);
        self.reveal_arm = None;
        let revealed = reveal_armed(&self.shared, arm.lifetime, now);
        if revealed && arm.result {
            self.left_result = self.result.as_ref().map(|r| r.lifetime);
            if let Some(p) = self.attempt.as_mut().filter(|p| p.outro) {
                p.outro = false;
                p.deadline = bms_model::Deadline::after(now, render::CREATE_BOUND);
            }
        }
        revealed.then_some(arm.lifetime)
    }

    fn result_fell_back(&self) -> bool {
        self.shared.barrier().timing.is_none()
    }

    fn result_left(&self) -> bool {
        self.result
            .as_ref()
            .is_some_and(|r| Some(r.lifetime) == self.left_result)
    }

    fn clear_decision(&mut self) {
        #[cfg(feature = "dev-tools")]
        self.leave_decision();
        self.decision = None;
        self.decision_shown = None;
        if self.reveal_arm.is_some_and(|a| !a.result) {
            self.reveal_arm = None;
        }
        self.decision_screen = None;
    }

    #[cfg(feature = "dev-tools")]
    fn leave_decision(&mut self) {
        if let Some(mut r) = self.decision_record.take() {
            r.left = Some((self.clock.origin(), self.clock.now()));
            println!("{}", r.line());
            self.frames.decision_left(&r);
            self.pending_decision = Some(r);
        }
    }

    #[cfg(feature = "dev-tools")]
    const fn fell_back(&mut self, why: crate::measure::DecisionFallback) {
        if let Some(r) = &mut self.decision_record
            && r.skin
            && r.fell_back.is_none()
        {
            r.fell_back = Some(why);
        }
    }

    fn enter_skinned_decision(&mut self) {
        #[cfg(feature = "dev-tools")]
        crate::dev::loop_probe::mark("enter-skinned-decision", 0);
        match &self.decision_side {
            Some(side) => {
                self.decision_screen = Some(side.bundle().skin().prepare_decision());
                #[cfg(feature = "dev-tools")]
                crate::dev::loop_probe::mark("prepare-decision-done", 0);
            }
            None => {
                #[cfg(feature = "dev-tools")]
                self.fell_back(crate::measure::DecisionFallback::NotInstalled);
                let now = self.clock.now();
                self.take_over(now, "the decision skin is not installed".to_owned());
            }
        }
    }

    fn decision_busy(&self) -> bool {
        let target = self.screen.as_ref().map_or([0, 0], |s| s.target());
        self.decision_side
            .as_ref()
            .is_some_and(|side| side.busy(target, self.decision_want.as_ref()))
    }

    fn decision_boundary(&mut self) -> bool {
        let (Some(screen), Some(side)) = (self.screen.as_deref_mut(), self.decision_side.as_mut())
        else {
            return false;
        };
        let book = Arc::clone(&self.shared.labels);
        #[cfg(test)]
        if side.busy(screen.target(), self.decision_want.as_ref()) {
            self.shared.label_gate.pass();
        }
        match side.boundary(screen, self.decision_want.as_ref()) {
            crate::decision_side::Boundary::Quiet => {}
            crate::decision_side::Boundary::Refused(e) => {
                self.disable_decision(format!("{}", Chain(&e)));
            }
            crate::decision_side::Boundary::Failed(e) => {
                self.shared.report_failure(format_args!(
                    "render: the decision labels' device failed: {}",
                    Chain(&e)
                ));
                self.drop_screen();
                self.granted = false;
                self.shared.latch_failed();
                return true;
            }
        }
        if !self.cut_off
            && self.decision_side.as_ref().is_some_and(|s| s.retiring)
            && render::lock(&book).active().is_none()
            && !self.decision_skinned()
        {
            self.drop_decision_side();
        }
        false
    }

    fn decision_frame_refused(&mut self, e: BuildError, at: TimeUs) {
        let why = format!("the decision skin refused its frame: {}", Chain(&e));
        #[cfg(feature = "dev-tools")]
        self.fell_back(crate::measure::DecisionFallback::Refused);
        self.disable_decision(why.clone());
        self.take_over(at, why);
    }

    fn take_over(&mut self, at: TimeUs, why: String) {
        let Some(shown) = self.decision_shown.as_mut() else {
            return;
        };
        shown.slot = None;
        self.decision_screen = None;
        if let Some(arm) = self.reveal_arm.as_mut() {
            arm.at = arm.built_in;
        }
        let lifetime = shown.lifetime;
        #[cfg(feature = "dev-tools")]
        self.fell_back(crate::measure::DecisionFallback::TakenOver);
        {
            let book = render::lock(&self.shared.labels);
            if book.active() != Some(lifetime) {
                crate::render_report::report(format_args!(
                    "render: a takeover of an ended decision lifetime was dropped: {why}"
                ));
                return;
            }
            #[cfg(test)]
            self.shared.takeover_gate.pass();
            crate::render_report::report(format_args!(
                "render: the built-in decision presentation takes over: {why}"
            ));
            *self
                .shared
                .decision_takeover
                .lock()
                .unwrap_or_else(PoisonError::into_inner) = Some(game::DecisionTakeover {
                lifetime: game::DecisionLifetime(lifetime),
                at,
                why,
            });
            drop(book);
        }
        let wake = self
            .shared
            .game_wake
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        if let Some(wake) = wake {
            #[cfg(test)]
            self.shared.takeovers_woken.fetch_add(1, Ordering::AcqRel);
            wake();
        }
    }

    fn disable_decision(&mut self, why: String) {
        crate::render_report::report(format_args!(
            "render: the decision skin is disabled for the run: {why}"
        ));
        if self.decision_disabled.is_none() {
            self.decision_disabled = Some(why.clone());
            #[cfg(test)]
            self.shared.notice_gate.pass();
            *self
                .shared
                .decision_refused
                .lock()
                .unwrap_or_else(PoisonError::into_inner) = Some(why);
        }
        self.committed.clear(ScreenKind::Decision);
        let active = {
            let mut book = render::lock(&self.shared.labels);
            book.set_unhealthy();
            #[cfg(feature = "dev-tools")]
            self.shared.note_decision_skin(&book, DecisionSkin::Refused);
            book.active()
        };
        if let Some(side) = &mut self.decision_side {
            side.retiring = true;
            match self.screen.as_deref() {
                Some(screen) => side.stop(&mut || screen.watch_completion()),
                None => side.stop(&mut || Arc::new(AtomicBool::new(true))),
            }
        }
        if !self.cut_off && active.is_none() && !self.decision_skinned() {
            self.drop_decision_side();
        }
    }

    fn drop_decision_side(&mut self) {
        if let Some(side) = self.decision_side.take() {
            self.decision_next = self.decision_next.max(side.next());
        }
        if let Some(screen) = &mut self.screen {
            screen.remove(ScreenKind::Decision);
        }
    }

    fn ensure_decision(&mut self) {
        let Some(bundle) = self
            .committed
            .get(ScreenKind::Decision)
            .map(|i| Arc::clone(i.bundle()))
        else {
            self.decision_side = None;
            return;
        };
        if self.decision_disabled.is_some()
            || self
                .decision_side
                .as_ref()
                .is_some_and(|s| s.is_for(&bundle))
        {
            return;
        }
        let Some(screen) = self.screen.as_deref() else {
            return;
        };
        if let Some(old) = self.decision_side.take() {
            self.decision_next = self.decision_next.max(old.next());
        }
        render::lock(&self.shared.labels).reset();
        match crate::decision_side::DecisionSide::new(
            &bundle,
            &self.shared.labels,
            self.decision_next,
            screen,
        ) {
            Ok(mut side) => {
                side.prepared = Arc::clone(&self.shared.prepared);
                self.decision_side = Some(side);
            }
            Err(why) => self.disable_decision(why),
        }
    }

    fn decision_rebuilt(&mut self, refused: Option<String>) -> Result<(), RenderError> {
        if let (Some(screen), Some(size)) = (
            self.screen.as_deref_mut(),
            self.extent.as_ref().and_then(|e| e.latest()),
        ) {
            screen.resize(size.0, size.1);
            self.applied = Some(size);
            self.image.changed();
        }
        let now = self.clock.now();
        if let Some(why) = refused
            && self.decision_skinned()
        {
            self.take_over(now, why);
        }
        let installed = self.committed.get(ScreenKind::Decision).is_some();
        let (Some(side), Some(screen), true) = (
            self.decision_side.as_mut(),
            self.screen.as_deref_mut(),
            installed,
        ) else {
            {
                let mut book = render::lock(&self.shared.labels);
                book.reset();
                book.set_unhealthy();
            }
            if self.decision_skinned() {
                self.take_over(now, "no decision skin was left to restore".to_owned());
            }
            if let Some(side) = self.decision_side.take() {
                self.decision_next = self.decision_next.max(side.next());
            }
            return Ok(());
        };
        match side.rebuilt(screen) {
            crate::decision_side::Rebuilt::Restored => Ok(()),
            crate::decision_side::Rebuilt::Refused(e) => {
                let why = format!(
                    "the decision labels were not restored on the screen built again: {}",
                    Chain(&e)
                );
                let skinned = self.decision_skinned();
                self.disable_decision(why.clone());
                if skinned {
                    self.take_over(now, why);
                }
                Ok(())
            }
            crate::decision_side::Rebuilt::Failed(e) => {
                self.keep_page_font();
                self.screen = None;
                self.image.changed();
                self.granted = false;
                self.screen_dropped();
                Err(e)
            }
        }
    }

    fn want_decision_labels(&mut self) {
        if let Some(shown) = &self.selection {
            crate::decision_side::update_want(&mut self.decision_want, &shown.update.view);
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
enum ResultDrawn {
    Built,
    BuiltIn,
    Pending,
    Refused(BuildError),
}

fn stage_result_chart(
    screen: &mut dyn Screen,
    target: render::ResultChartTarget,
    chart: Option<&crate::chart_images::ChartImages>,
) -> Result<skin_model::chart_image::ChartTable, RenderError> {
    use skin_model::chart_image::ChartTable;
    let Some(set) = chart else {
        return Ok(ChartTable::ABSENT);
    };
    match screen.write_result_chart(target, set.fitted(), set.id()) {
        Ok(table) => Ok(table),
        Err(RenderError::NoChartLayer) => Ok(ChartTable::ABSENT),
        Err(e) if e.chart_outcome() == render::ChartOutcome::Absent => {
            crate::render_report::report(format_args!(
                "render: the result's chart images are not shown: {}",
                Chain(&e)
            ));
            Ok(ChartTable::ABSENT)
        }
        Err(e) => Err(e),
    }
}

pub(crate) fn chart_absent(
    written: Result<skin_model::chart_image::ChartTable, RenderError>,
) -> Result<skin_model::chart_image::ChartTable, RenderError> {
    use skin_model::chart_image::ChartTable;
    match written {
        Ok(table) => Ok(table),
        Err(RenderError::NoChartLayer) => Ok(ChartTable::ABSENT),
        Err(e) if e.chart_outcome() == render::ChartOutcome::Absent => {
            crate::render_report::report(format_args!(
                "render: the result's chart images are not shown: {}",
                Chain(&e)
            ));
            Ok(ChartTable::ABSENT)
        }
        Err(e) => Err(e),
    }
}

pub(super) const STRIP_PREPARED: usize = 1;
pub(super) const STRIP_PRESENTED: usize = 2;

struct HeldView {
    revision: u64,
    payload: Arc<ViewPayload>,
    overlay: Overlay,
    state: Option<skin_model::ResultScreen>,
    page: Option<EndPage>,
    script: ScriptSlot,
}

struct StagingView {
    held: HeldView,
    request: u64,
    taken: bool,
    token: Option<PreparedToken>,
    state: Option<skin_model::ResultScreen>,
    #[cfg(feature = "dev-tools")]
    uploads: u64,
}

#[cfg(all(test, feature = "dev-tools"))]
#[derive(Clone, Copy, Debug)]
pub struct StepRecord {
    pub atlas: bool,
    pub held: bool,
    pub pass: u64,
    pub at: Instant,
}

#[cfg(all(test, feature = "dev-tools"))]
#[derive(Default)]
struct SliceClockSlot(Mutex<(u64, Option<Arc<dyn TimeSource>>)>);

#[cfg(all(test, feature = "dev-tools"))]
impl std::fmt::Debug for SliceClockSlot {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SliceClockSlot")
    }
}

#[cfg(all(test, feature = "dev-tools"))]
#[derive(Debug)]
pub struct ReadStepClock {
    now: AtomicI64,
    step: i64,
}

#[cfg(all(test, feature = "dev-tools"))]
impl ReadStepClock {
    pub const fn new(step: i64) -> Self {
        Self {
            now: AtomicI64::new(0),
            step,
        }
    }
}

#[cfg(all(test, feature = "dev-tools"))]
impl TimeSource for ReadStepClock {
    fn now(&self) -> TimeUs {
        TimeUs(self.now.fetch_add(self.step, Ordering::SeqCst))
    }
}

#[cfg(all(test, feature = "dev-tools"))]
#[derive(Default)]
struct PacingHook(Mutex<Option<(i64, PacingCall)>>);

#[cfg(all(test, feature = "dev-tools"))]
type PacingCall = Box<dyn FnOnce() + Send>;

#[cfg(all(test, feature = "dev-tools"))]
impl std::fmt::Debug for PacingHook {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("PacingHook")
    }
}

#[cfg(all(test, feature = "dev-tools"))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Withdrawal {
    pub messages: u64,
    pub filled: [u32; 2],
}

enum StagingEnd {
    Text(Result<(), String>),
    Refused(String),
    Failed(RenderError),
}

impl StagingView {
    fn withdraw(&self, screen: &mut dyn Screen) {
        if !self.taken {
            return;
        }
        screen.cancel_result_view();
        screen.discard_token(self.token.unwrap_or(PreparedToken {
            request: self.request,
            device: screen.device(),
            kind: ScreenKind::Result,
        }));
    }
}

struct PreparedView {
    held: HeldView,
    token: Option<PreparedToken>,
}

struct ResultSide {
    lifetime: u64,
    incoming: Option<Box<ResultPresentation>>,
    first: Option<Arc<ViewPayload>>,
    later: Option<Box<ResultPresentation>>,
    acked: bool,
    staging: Option<StagingView>,
    prepared: Option<PreparedView>,
    presented: Option<HeldView>,
    origin: Option<TimeUs>,
    overlay: Option<(u64, Overlay)>,
    dropped: [Option<HeldView>; 2],
    overflow: Option<HeldView>,
    notes: ScriptNotes,
    stop: Option<ScriptStop>,
    restrip: bool,
    discard: Option<PreparedToken>,
    reconcile: bool,
    reapply: bool,
    end_changed: bool,
    refused: Option<(ViewKey, String)>,
    restaged: bool,
    commit_refused: bool,
}

#[cfg(test)]
pub(crate) type LinkHook = Box<dyn FnOnce(&RenderLink) + Send>;

#[cfg(test)]
#[derive(Default)]
struct AckReadHook(Mutex<Option<LinkHook>>);

#[cfg(test)]
impl std::fmt::Debug for AckReadHook {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("AckReadHook")
    }
}

#[cfg(test)]
#[derive(Default)]
struct RevealHook(Mutex<Option<Box<dyn FnOnce() + Send>>>);

#[cfg(test)]
impl std::fmt::Debug for RevealHook {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("RevealHook")
    }
}

impl ResultSide {
    fn merge_overlay(&mut self, revision: u64, overlay: Overlay) {
        if self.overlay.as_ref().is_none_or(|(r, _)| *r <= revision) {
            self.overlay = Some((revision, overlay));
        }
    }

    fn new(lifetime: u64) -> Self {
        Self {
            lifetime,
            incoming: None,
            first: None,
            later: None,
            acked: false,
            staging: None,
            prepared: None,
            presented: None,
            origin: None,
            overlay: None,
            dropped: [None, None],
            overflow: None,
            notes: ScriptNotes::default(),
            stop: None,
            restrip: false,
            discard: None,
            reconcile: false,
            reapply: false,
            end_changed: false,
            refused: None,
            restaged: false,
            commit_refused: false,
        }
    }

    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    fn drop_later(&mut self, held: HeldView) {
        match &mut self.dropped {
            [slot @ None, _] | [_, slot @ None] => *slot = Some(held),
            [first, _] => {
                let older = first.replace(held);
                if self.overflow.is_none() {
                    self.overflow = older;
                }
            }
        }
    }

    fn drain(&mut self) {
        self.dropped = [None, None];
        self.overflow = None;
    }

    fn park_scripts(&mut self) {
        for h in self
            .presented
            .iter_mut()
            .chain(self.prepared.iter_mut().map(|v| &mut v.held))
            .chain(self.staging.iter_mut().map(|v| &mut v.held))
            .chain(self.dropped.iter_mut().flatten())
            .chain(self.overflow.iter_mut())
        {
            h.script.park();
        }
    }

    const fn shows(&self) -> bool {
        self.incoming.is_some()
            || self.later.is_some()
            || self.staging.is_some()
            || self.prepared.is_some()
            || self.presented.is_some()
    }

    #[cfg(feature = "dev-tools")]
    fn print_notes(&self) {
        print_lines(
            &self
                .notes
                .lines(&format!("result lifetime {}", self.lifetime)),
        );
    }
}

#[cfg(feature = "dev-tools")]
fn print_lines(lines: &[String]) {
    for l in lines {
        println!("{l}");
    }
}

#[cfg(feature = "dev-tools")]
fn list_ended_notes(scripts: &Scripts) {
    for (owner, book) in scripts.take_ended_notes() {
        print_lines(&crate::screens::note_lines(&owner, &book));
    }
}

fn strip_lines<'a>(
    payload: &'a ViewPayload,
    overlay: &'a Overlay,
    stop: Option<ScriptStop>,
) -> Vec<&'a str> {
    stop.map(ScriptStop::notice)
        .into_iter()
        .chain(
            payload
                .lines
                .iter()
                .chain(&overlay.lines)
                .map(String::as_str),
        )
        .take(crate::result_present::STRIP_LINES)
        .collect()
}

impl Run {
    fn take_result(&mut self) {
        let [first, newest] = self.shared.result_slot().take();
        for (is_first, p) in [(true, first), (false, newest)] {
            let Some(p) = p else {
                continue;
            };
            if self
                .result
                .as_ref()
                .is_none_or(|r| r.lifetime != p.lifetime)
            {
                self.drop_result();
                self.result = Some(ResultSide::new(p.lifetime));
                self.end_page.1 = p.payload.page.clone();
            }
            let Some(side) = &mut self.result else {
                continue;
            };
            if is_first {
                side.first = Some(Arc::clone(&p.payload));
            }
            let waits = !side.acked
                && side
                    .first
                    .as_ref()
                    .is_some_and(|f| !Arc::ptr_eq(f, &p.payload));
            if waits {
                side.merge_overlay(p.revision, p.overlay.clone());
                side.later = Some(p);
            } else {
                side.incoming = Some(p);
            }
        }
    }

    fn current_result(&mut self) -> Option<&ResultSide> {
        if self
            .result
            .as_ref()
            .is_some_and(|r| !self.shared.result_slot().current(r.lifetime))
        {
            self.drop_result();
        }
        self.result.as_ref()
    }

    #[cfg(feature = "dev-tools")]
    fn report_select(stats: &mut crate::dev::MenuStats, visit: &mut Option<u64>, shared: &Shared) {
        *visit = None;
        let reported = stats.report("select");
        #[cfg(test)]
        if reported > 0 {
            shared
                .select_reports
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(reported);
        }
        #[cfg(not(test))]
        let _ = (reported, shared);
    }

    #[cfg(feature = "dev-tools")]
    fn flush_screen_frames(&mut self) {
        Self::report_select(&mut self.select_stats, &mut self.select_visit, &self.shared);
        self.menu_stats.report("menu");
        let freq = self.clock.frequency().hz();
        self.select_frames.report("select", freq);
        self.result_frames.report("result", freq);
        crate::dev::keep_present_log(&mut self.present_log);
        list_ended_notes(&self.scripts);
        if let Some(side) = &self.result {
            side.print_notes();
        }
        if let Some((owner, book)) = self.scripts.take_live_notes() {
            print_lines(&crate::screens::note_lines(&owner, &book));
        }
    }

    fn drop_result(&mut self) {
        #[cfg(feature = "dev-tools")]
        {
            crate::dev::loop_probe::RESULT_FRAMES.store(0, std::sync::atomic::Ordering::Relaxed);
            self.result_frames
                .report("result", self.clock.frequency().hz());
            self.frames_view = None;
            if let Some(side) = &self.result {
                side.print_notes();
            }
        }
        if let Some(side) = self.result.take()
            && let Some(screen) = &mut self.screen
        {
            if let Some(st) = side.staging {
                #[cfg(all(test, feature = "dev-tools"))]
                let filled = screen.filled();
                st.withdraw(screen.as_mut());
                #[cfg(all(test, feature = "dev-tools"))]
                self.shared
                    .withdrawals
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .push(Withdrawal {
                        messages: self.shared.messages.load(Ordering::SeqCst),
                        filled: [filled, screen.filled()],
                    });
            }
            if let Some(token) = side.prepared.and_then(|p| p.token) {
                screen.discard_token(token);
            }
        }
    }

    fn result_rebuilt(&mut self) {
        if self.result_disabled.is_some()
            && let Some(screen) = &mut self.screen
        {
            screen.disable_result();
        }
        self.reconcile_result();
        if let Some(side) = &mut self.result {
            side.reapply = true;
            if let Some(st) = side.staging.take() {
                side.restaged = true;
                side.incoming = Some(Box::new(ResultPresentation {
                    lifetime: side.lifetime,
                    revision: st.held.revision,
                    request: st.request,
                    payload: st.held.payload,
                    overlay: st.held.overlay,
                }));
            }
            if let Some(p) = side.prepared.take() {
                side.restaged = true;
                side.incoming = Some(Box::new(ResultPresentation {
                    lifetime: side.lifetime,
                    revision: p.held.revision,
                    request: p.token.map_or(0, |t| t.request),
                    payload: p.held.payload,
                    overlay: p.held.overlay,
                }));
            }
        }
    }

    fn reconcile_result(&mut self) {
        if let Some(screen) = &self.screen {
            match (
                screen.installation(ScreenKind::Result),
                screen.installed_pages(ScreenKind::Result),
            ) {
                (Some(i), _) => {
                    if self
                        .committed
                        .get(ScreenKind::Result)
                        .is_none_or(|c| !Arc::ptr_eq(c.bundle(), i.bundle()))
                    {
                        self.committed.set(ScreenKind::Result, Some(i));
                    }
                }
                (None, Some(pages)) => {
                    if self
                        .committed
                        .pages(ScreenKind::Result)
                        .is_none_or(|c| !Arc::ptr_eq(c, &pages))
                    {
                        self.committed.set_pages(ScreenKind::Result, pages);
                    }
                }
                (None, None) => self.committed.clear(ScreenKind::Result),
            }
        }
        self.publish_result_status();
    }

    fn owe_pages(
        &mut self,
        ticket: u64,
        pages: Arc<PackedPages>,
        reply: mpsc::SyncSender<PagesAnswer>,
    ) {
        if ticket <= self.shared.pages().withdrawn {
            let _ = reply.send(PagesAnswer::Cancelled);
            return;
        }
        let deadline = bms_model::Deadline::after(self.clock.now(), render::CREATE_BOUND);
        if let Some((_, _, old, _)) = self.pages_owed.replace((ticket, pages, reply, deadline)) {
            let _ = old.send(PagesAnswer::Cancelled);
        }
    }

    fn begin_pages(
        &mut self,
        ticket: u64,
        pages: &Arc<PackedPages>,
        reply: mpsc::SyncSender<PagesAnswer>,
    ) {
        if ticket <= self.shared.pages().withdrawn {
            let _ = reply.send(PagesAnswer::Cancelled);
            return;
        }
        if let Some((_, old)) = self.pages_hand.take() {
            if let Some(s) = self.screen.as_mut() {
                s.withdraw_pages();
            }
            let _ = old.send(PagesAnswer::Cancelled);
        }
        let Some(screen) = self.screen.as_mut() else {
            let _ = reply.send(PagesAnswer::Lost);
            return;
        };
        #[cfg(feature = "dev-tools")]
        {
            crate::dev::hold_result_upload();
            if crate::dev::refuse_result_select() {
                let _ = reply.send(PagesAnswer::Refused(
                    "dev: the result's upload was refused".to_owned(),
                ));
                return;
            }
        }
        #[cfg(feature = "dev-tools")]
        let retained = screen
            .retained_atlases(ScreenKind::Result)
            .iter()
            .flatten()
            .count();
        #[cfg(feature = "dev-tools")]
        let _ = screen.take_upload_timing();
        let begun = screen.begin_pages(pages, ticket);
        #[cfg(feature = "dev-tools")]
        if let Ok(Some(b)) = &begun {
            crate::dev::result_staged(u64::from(*b == render::PagesBegun::Begun));
            self.pages_retained = retained;
        }
        match begun {
            Ok(None) => {
                let _ = reply.send(PagesAnswer::Refused(
                    "this screen draws no declarative skin".to_owned(),
                ));
            }
            Ok(Some(render::PagesBegun::Installed)) => {
                let answer = self.publish_marks(ticket);
                let _ = reply.send(answer);
            }
            Ok(Some(render::PagesBegun::Begun)) => {
                self.pages_hand = Some((ticket, reply));
                self.reconcile_result();
            }
            Err(e) if e.is_refusal() => {
                self.reconcile_result();
                let _ = reply.send(PagesAnswer::Refused(game::Chain(&e).to_string()));
            }
            Err(_) => {
                let _ = reply.send(PagesAnswer::Lost);
                self.drop_screen();
                self.granted = false;
                self.shared.latch_failed();
            }
        }
    }

    fn publish_marks(&self, ticket: u64) -> PagesAnswer {
        let mut marks = self.shared.pages();
        if marks.withdrawn >= ticket {
            return PagesAnswer::Cancelled;
        }
        marks.published = marks.published.max(ticket);
        PagesAnswer::Ready
    }

    fn check_pages_hand(&mut self) {
        let withdrawn = self.shared.pages().withdrawn;
        if let Some((_, _, reply, _)) = self.pages_owed.take_if(|(t, _, _, _)| *t <= withdrawn) {
            let _ = reply.send(PagesAnswer::Cancelled);
        }
        let Some(ticket) = self.pages_hand.as_ref().map(|(t, _)| *t) else {
            return;
        };
        if ticket > self.shared.pages().withdrawn {
            return;
        }
        if let Some(s) = self.screen.as_mut() {
            s.withdraw_pages();
        }
        self.reconcile_result();
        if let Some((_, reply)) = self.pages_hand.take() {
            let _ = reply.send(PagesAnswer::Cancelled);
        }
    }

    fn pages_end(&mut self, end: render::PagesStep) {
        if let render::PagesStep::Refused(_, e) = &end
            && !e.is_refusal()
        {
            self.shared
                .report_failure(format_args!("render: {}", Chain(e)));
            self.drop_screen();
            self.granted = false;
            self.shared.latch_failed();
            return;
        }
        let (ticket, answer) = match end {
            render::PagesStep::Written(t) => {
                let Some(screen) = self.screen.as_mut() else {
                    return;
                };
                let shared = Arc::clone(&self.shared);
                let mut marks = shared.pages();
                let answer = if marks.withdrawn >= t {
                    drop(marks);
                    screen.withdraw_pages();
                    PagesAnswer::Cancelled
                } else {
                    screen.publish_pages();
                    marks.published = marks.published.max(t);
                    drop(marks);
                    PagesAnswer::Ready
                };
                #[cfg(feature = "dev-tools")]
                if let Some(timing) = screen.take_upload_timing() {
                    crate::dev::print_upload(false, self.pages_retained, timing);
                }
                (t, answer)
            }
            render::PagesStep::Refused(t, e) => {
                (t, PagesAnswer::Refused(game::Chain(&e).to_string()))
            }
            render::PagesStep::Withdrawn(t) => (t, PagesAnswer::Cancelled),
        };
        self.reconcile_result();
        if let Some((_, reply)) = self.pages_hand.take_if(|(h, _)| *h == ticket) {
            let _ = reply.send(answer);
        }
    }

    fn drop_screen(&mut self) {
        if let Some(side) = &mut self.result {
            side.drain();
        }
        self.reconcile_result();
        self.keep_page_font();
        self.prefetch = None;
        self.prefetch_deferred = false;
        self.shared
            .selection_prefetch
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        self.screen = None;
        self.image.changed();
        self.screen_dropped();
        #[cfg(feature = "dev-tools")]
        let _ = self.result_frames.take_before_wait();
    }

    fn keep_page_font(&mut self) {
        if let Some(font) = self.screen.as_mut().and_then(|s| s.take_page_font()) {
            self.page_font = Some(font);
        }
    }

    fn disable_result(&mut self, why: &str) {
        crate::render_report::report(format_args!(
            "render: the result skin was refused, the built-in result draws from now on: {why}"
        ));
        if self.result_disabled.is_none() {
            self.result_disabled = Some(why.to_owned());
        }
        if let Some(screen) = &mut self.screen {
            screen.disable_result();
        }
        if let Some(side) = &mut self.result
            && let Some(mut st) = side.staging.take()
        {
            if let Some(screen) = &mut self.screen {
                st.withdraw(screen.as_mut());
            }
            st.held.state = None;
            if side.presented.is_none() && side.prepared.is_none() {
                side.prepared = Some(PreparedView {
                    held: st.held,
                    token: None,
                });
            }
        }
        if let Some(side) = &mut self.result {
            let latest = &self.end_page.1;
            let why = self.result_disabled.as_deref();
            for h in side
                .presented
                .iter_mut()
                .chain(side.prepared.iter_mut().map(|v| &mut v.held))
            {
                h.state = None;
                h.page = Some(crate::result_present::compose_page(
                    &h.payload.page,
                    latest,
                    why,
                ));
            }
            if side.presented.is_some() {
                side.prepared = None;
            } else if let Some(v) = &mut side.prepared {
                v.token = None;
            }
        }
        self.shared.barrier().timing = None;
        self.scripts.disable_result();
        if let Some(side) = &mut self.result {
            side.park_scripts();
        }
        self.reconcile_result();
    }

    fn prepare_result(&mut self) {
        #[cfg(feature = "dev-tools")]
        let _caller = crate::dev::loop_probe::Caller::set(render::probe::RESULT);
        if self
            .result
            .as_ref()
            .is_some_and(|r| !self.shared.result_slot().current(r.lifetime))
        {
            self.drop_result();
            return;
        }
        if self
            .result
            .as_ref()
            .and_then(|r| r.incoming.as_ref())
            .is_some_and(|p| p.request > self.requested)
        {
            self.supersede_attempts("a result view superseded it");
        }
        let disabled = self.result_disabled.is_some();
        let Some(side) = &mut self.result else {
            return;
        };
        let Some(screen) = &mut self.screen else {
            return;
        };
        if side.acked
            && let Some(p) = side.later.take()
            && side
                .incoming
                .as_ref()
                .is_none_or(|i| i.revision < p.revision)
        {
            side.incoming = Some(p);
        }
        if std::mem::take(&mut side.commit_refused)
            && let Some(v) = &mut side.prepared
        {
            const WHY: &str = "the view's runtime could not be committed";
            crate::render_report::report(format_args!(
                "render: the result's first view was refused at its commit"
            ));
            v.held.state = None;
            v.held.page = Some(crate::result_present::compose_page(
                &v.held.payload.page,
                &self.end_page.1,
                Some(WHY),
            ));
            side.refused = Some((v.held.payload.key, WHY.to_owned()));
        }
        let mut refused: Option<String> = None;
        let mut failed: Option<RenderError> = None;
        if let Err(e) = screen.settle_result_strips() {
            failed = Some(e);
        }
        if std::mem::take(&mut side.reapply)
            && let Some(h) = &mut side.presented
        {
            if let (Some(bundle), Some(state), false) = (&h.payload.skin, &mut h.state, disabled) {
                #[cfg(feature = "dev-tools")]
                let p_t = render::probe::Span::start();
                let p_prepared =
                    screen.prepare_result(bundle, state, &h.payload.view, &h.payload.labels);
                #[cfg(feature = "dev-tools")]
                crate::dev::loop_probe::mark(
                    "res:reapply_text_us",
                    crate::dev::loop_probe::us(p_t.elapsed()),
                );
                match p_prepared {
                    Ok(Ok(())) => {
                        screen.install_result_text();
                        #[cfg(feature = "dev-tools")]
                        let p_t = render::probe::Span::start();
                        let p_chart = stage_result_chart(
                            screen.as_mut(),
                            render::ResultChartTarget::Committed,
                            h.payload.chart.as_deref(),
                        );
                        #[cfg(feature = "dev-tools")]
                        crate::dev::loop_probe::mark(
                            "res:reapply_chart_us",
                            crate::dev::loop_probe::us(p_t.elapsed()),
                        );
                        match p_chart {
                            Ok(table) => state.set_chart_images(table),
                            Err(e) => failed = Some(e),
                        }
                    }
                    Ok(Err(why)) => refused = Some(why),
                    Err(e) => failed = Some(e),
                }
            }
            let lines = strip_lines(&h.payload, &h.overlay, side.stop);
            #[cfg(feature = "dev-tools")]
            let p_t = render::probe::Span::start();
            let p_strip = screen
                .prepare_result_strip(STRIP_PRESENTED, &lines)
                .map(|()| screen.use_result_strip(STRIP_PRESENTED));
            #[cfg(feature = "dev-tools")]
            crate::dev::loop_probe::mark(
                "res:reapply_strip_us",
                crate::dev::loop_probe::us(p_t.elapsed()),
            );
            if let Err(e) = p_strip {
                failed = Some(e);
            }
        }
        if let Some(p) = side.incoming.take() {
            let same = |h: &HeldView| Arc::ptr_eq(&h.payload, &p.payload);
            let presented = side.presented.as_ref().is_some_and(same);
            let known = presented
                || side.prepared.as_ref().is_some_and(|v| same(&v.held))
                || side.staging.as_ref().is_some_and(|v| same(&v.held));
            if presented {
                if side.prepared.as_ref().is_some_and(|v| !same(&v.held))
                    && let Some(token) = side.prepared.take().and_then(|v| v.token)
                {
                    screen.discard_token(token);
                }
                if let Some(st) = side.staging.take() {
                    st.withdraw(screen.as_mut());
                }
            }
            if !known {
                if let Some(token) = side.prepared.take().and_then(|v| v.token) {
                    screen.discard_token(token);
                }
                if let Some(st) = side.staging.take() {
                    st.withdraw(screen.as_mut());
                }
                let request = p.request;
                let restaged = std::mem::take(&mut side.restaged);
                let fresh = request > self.requested;
                if fresh {
                    self.requested = request;
                }
                let mut held = HeldView {
                    revision: p.revision,
                    payload: Arc::clone(&p.payload),
                    overlay: p.overlay.clone(),
                    state: None,
                    page: None,
                    script: self.scripts.result_slot(p.payload.script),
                };
                if !fresh && !restaged {
                } else if let (Some(_), false) = (&p.payload.skin, disabled) {
                    #[cfg(all(test, feature = "dev-tools"))]
                    self.shared
                        .staged_requests
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .push(request);
                    side.staging = Some(StagingView {
                        held,
                        request,
                        taken: false,
                        token: None,
                        state: None,
                        #[cfg(feature = "dev-tools")]
                        uploads: screen.atlas_uploads(),
                    });
                } else {
                    held.page = Some(crate::result_present::compose_page(
                        &held.payload.page,
                        &self.end_page.1,
                        self.result_disabled
                            .as_deref()
                            .or_else(|| held.payload.why.as_ref().map(|(_, w)| w.as_str())),
                    ));
                    side.prepared = Some(PreparedView { held, token: None });
                }
            }
            side.merge_overlay(p.revision, p.overlay);
        }
        let mut ended: Option<StagingEnd> = None;
        if let Some(st) = side.staging.as_mut().filter(|s| !s.taken)
            && st.held.payload.skin.as_ref().is_some_and(|b| {
                !screen.install_creates(ScreenKind::Result, b)
                    && screen.install_room(ScreenKind::Result, b)
            })
        {
            st.taken = true;
        }
        if let Some(st) = side.staging.as_mut().filter(|s| s.taken)
            && let Some(bundle) = st.held.payload.skin.clone()
        {
            if st.token.is_none() {
                #[cfg(feature = "dev-tools")]
                let p_t = render::probe::Span::start();
                let installed = screen.install_stepped(ScreenKind::Result, &bundle, st.request);
                if let Some(installed) = installed {
                    #[cfg(feature = "dev-tools")]
                    {
                        crate::dev::loop_probe::mark(
                            "res:install_us",
                            crate::dev::loop_probe::us(p_t.elapsed()),
                        );
                        crate::dev::loop_probe::mark(
                            "res:first_view",
                            i64::from(side.presented.is_none()),
                        );
                        let pages = bundle.atlas_pages();
                        crate::dev::loop_probe::mark(
                            "res:bundle_pages",
                            i64::try_from(pages.pages().len()).unwrap_or(-1),
                        );
                        crate::dev::loop_probe::mark(
                            "res:bundle_level_bytes",
                            crate::dev::loop_probe::pages_level_bytes(pages),
                        );
                        crate::dev::result_staged(screen.atlas_uploads() - st.uploads);
                    }
                    #[cfg(feature = "dev-tools")]
                    let installed = match installed {
                        Ok(Preparation::Ready) if crate::dev::refuse_result_staging() => {
                            screen.discard_token(PreparedToken {
                                request: st.request,
                                device: screen.device(),
                                kind: ScreenKind::Result,
                            });
                            Ok(refusal("dev: the view's staging was refused"))
                        }
                        other => other,
                    };
                    ended = match installed {
                        Ok(Preparation::Ready) => {
                            let token = PreparedToken {
                                request: st.request,
                                device: screen.device(),
                                kind: ScreenKind::Result,
                            };
                            st.token = Some(token);
                            let mut state = bundle.skin().prepare_result();
                            let begun = screen.begin_result_view(
                                &bundle,
                                &mut state,
                                &st.held.payload.view,
                                &st.held.payload.labels,
                                render::ResultChartTarget::Staged(token),
                                st.held.payload.chart.as_ref(),
                            );
                            let end = match begun {
                                Ok(Ok(Some(table))) => {
                                    state.set_chart_images(table);
                                    Some(StagingEnd::Text(Ok(())))
                                }
                                Ok(Ok(None)) => None,
                                Ok(Err(why)) => Some(StagingEnd::Text(Err(why))),
                                Err(e) => Some(StagingEnd::Failed(e)),
                            };
                            st.state = Some(state);
                            end
                        }
                        Ok(why) => Some(StagingEnd::Refused(match why {
                            Preparation::Refused(r) => r.to_string(),
                            _ => "the staging was cancelled".to_owned(),
                        })),
                        Err(e) => Some(StagingEnd::Failed(e)),
                    };
                }
            } else if let Some(state) = st.state.as_mut() {
                ended = match screen.result_view_ready(state) {
                    None => None,
                    Some(Ok(Ok(table))) => {
                        state.set_chart_images(table);
                        Some(StagingEnd::Text(Ok(())))
                    }
                    Some(Ok(Err(why))) => Some(StagingEnd::Text(Err(why))),
                    Some(Err(e)) => Some(StagingEnd::Failed(e)),
                };
            }
        }
        #[cfg(feature = "dev-tools")]
        let ended = match ended {
            Some(StagingEnd::Text(Ok(()))) if crate::dev::refuse_result_text() => Some(
                StagingEnd::Text(Err("dev: the view's text was refused".to_owned())),
            ),
            other => other,
        };
        #[cfg(feature = "dev-tools")]
        if matches!(ended, Some(StagingEnd::Text(_))) {
            crate::dev::loop_probe::mark("res:chart_us", 0);
        }
        if let Some(end) = ended
            && let Some(st) = side.staging.take()
        {
            #[cfg(all(test, feature = "dev-tools"))]
            self.shared.stagings_ended.fetch_add(1, Ordering::SeqCst);
            let StagingView {
                mut held,
                request,
                token,
                state,
                ..
            } = st;
            match end {
                StagingEnd::Text(Ok(())) => {
                    held.state = state;
                    side.prepared = Some(PreparedView { held, token });
                }
                StagingEnd::Text(Err(why)) => {
                    refused = Some(why);
                    if side.presented.is_none() {
                        held.page = Some(crate::result_present::compose_page(
                            &held.payload.page,
                            &self.end_page.1,
                            held.payload.why.as_ref().map(|(_, w)| w.as_str()),
                        ));
                        side.prepared = Some(PreparedView { held, token });
                    } else if let Some(token) = token {
                        screen.cancel_result_view();
                        screen.discard_token(token);
                    }
                }
                StagingEnd::Refused(why) => {
                    crate::render_report::report(format_args!(
                        "render: the result view's staging was refused: {why}"
                    ));
                    held.page = Some(crate::result_present::compose_page(
                        &held.payload.page,
                        &self.end_page.1,
                        Some(&why),
                    ));
                    side.refused = Some((held.payload.key, why));
                    side.prepared = Some(PreparedView { held, token: None });
                }
                StagingEnd::Failed(e) => {
                    failed = Some(e);
                    if let Some(token) = token {
                        screen.cancel_result_view();
                        screen.discard_token(token);
                    }
                    side.staging = Some(StagingView {
                        held,
                        request,
                        taken: false,
                        token: None,
                        state: None,
                        #[cfg(feature = "dev-tools")]
                        uploads: 0,
                    });
                }
            }
        }
        if let Some(v) = &side.prepared
            && side.overlay.is_none()
        {
            let overlay = side
                .presented
                .as_ref()
                .filter(|h| h.revision > v.held.revision)
                .map_or(&v.held.overlay, |h| &h.overlay);
            let lines = strip_lines(&v.held.payload, overlay, side.stop);
            if let Err(e) = screen.prepare_result_strip(STRIP_PREPARED, &lines) {
                failed = Some(e);
            }
        }
        if let Some((_, overlay)) = &side.overlay {
            if let Some(v) = &side.prepared {
                let lines = strip_lines(&v.held.payload, overlay, side.stop);
                if let Err(e) = screen.prepare_result_strip(STRIP_PREPARED, &lines) {
                    failed = Some(e);
                }
            }
            if let Some(h) = &side.presented {
                let lines = strip_lines(&h.payload, overlay, side.stop);
                if let Err(e) = screen.prepare_result_strip(STRIP_PRESENTED, &lines) {
                    failed = Some(e);
                }
            }
        }
        if std::mem::take(&mut side.end_changed) {
            let latest = &self.end_page.1;
            let why = self.result_disabled.as_deref();
            let refused = side.refused.as_ref();
            for h in side
                .presented
                .iter_mut()
                .chain(side.prepared.iter_mut().map(|v| &mut v.held))
            {
                if h.state.is_none() || disabled {
                    let why = why
                        .or_else(|| h.payload.why.as_ref().map(|(_, w)| w.as_str()))
                        .or_else(|| {
                            refused
                                .filter(|(k, _)| *k == h.payload.key)
                                .map(|(_, w)| w.as_str())
                        });
                    h.page = Some(crate::result_present::compose_page(
                        &h.payload.page,
                        latest,
                        why,
                    ));
                }
            }
        }
        if let Some(e) = failed {
            self.shared
                .report_failure(format_args!("render: {}", Chain(&e)));
            self.drop_screen();
            self.granted = false;
            self.shared.latch_failed();
            return;
        }
        if let Some(why) = refused {
            self.disable_result(&why);
        }
        self.publish_result_status();
    }

    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    fn result_commit(
        screen: &mut dyn Screen,
        side: Option<&mut ResultSide>,
        shared: &Shared,
        scripts: &Scripts,
        now: TimeUs,
    ) -> Option<TimeUs> {
        let side = side?;
        let fadeout;
        {
            let mut b = shared.barrier();
            if b.lifetime != side.lifetime {
                *b = ResultBarrier {
                    lifetime: side.lifetime,
                    ..ResultBarrier::default()
                };
            }
            if b.fadeout.is_some() {
                if let Some(v) = side.prepared.take() {
                    side.discard = v.token.or(side.discard);
                    side.drop_later(v.held);
                }
                if let Some(h) = side.presented.as_mut()
                    && let Some((revision, overlay)) = side.overlay.take()
                {
                    h.revision = h.revision.max(revision);
                    h.overlay = overlay;
                    screen.use_result_strip(STRIP_PRESENTED);
                }
            } else {
                let mut committed = None;
                if let Some(v) = side.prepared.take() {
                    let lifetime = side.lifetime;
                    let script = v.held.payload.script.filter(|_| v.held.state.is_some());
                    let commit = scripts.commit_view(script, lifetime, || match v.token {
                        Some(token) => match screen.commit(token) {
                            Ok(()) => {
                                screen.install_result_text();
                                true
                            }
                            Err(_) => false,
                        },
                        None => true,
                    });
                    match commit {
                        ViewCommit::Committed => {
                            #[cfg(all(test, feature = "dev-tools"))]
                            shared.result_commits.fetch_add(1, Ordering::SeqCst);
                            if v.token.is_some() {
                                side.reconcile = true;
                            }
                            committed = Some(v.held);
                        }
                        ViewCommit::Gone | ViewCommit::Refused if side.presented.is_none() => {
                            side.discard = v.token.or(side.discard);
                            side.prepared = Some(PreparedView {
                                held: v.held,
                                token: None,
                            });
                            side.commit_refused = true;
                        }
                        ViewCommit::Gone => {
                            side.discard = v.token.or(side.discard);
                            side.drop_later(v.held);
                        }
                        ViewCommit::Refused => {
                            side.discard = v.token.or(side.discard);
                            side.drop_later(v.held);
                        }
                    }
                }
                if let Some(mut h) = committed {
                    if let Some((revision, overlay)) = side.overlay.take() {
                        h.revision = h.revision.max(revision);
                        h.overlay = overlay;
                    } else if let Some(old) = side.presented.as_mut()
                        && old.revision > h.revision
                    {
                        h.revision = old.revision;
                        h.overlay = std::mem::take(&mut old.overlay);
                    }
                    screen.use_result_strip(STRIP_PREPARED);
                    if let Some(old) = side.presented.as_mut() {
                        h.script.transfer_from(&mut old.script);
                    }
                    #[cfg(feature = "dev-tools")]
                    if side.presented.is_none() && crate::dev::loop_probe::on() {
                        crate::dev::loop_probe::RESULT_FRAMES
                            .store(3, std::sync::atomic::Ordering::Relaxed);
                    }
                    if let Some(old) = side.presented.replace(h) {
                        side.drop_later(old);
                    }
                } else if let Some(h) = side.presented.as_mut()
                    && let Some((revision, overlay)) = side.overlay.take()
                {
                    h.revision = h.revision.max(revision);
                    h.overlay = overlay;
                    screen.use_result_strip(STRIP_PRESENTED);
                }
            }
            if side.origin.is_none() && side.presented.is_some() {
                side.origin = Some(now);
            }
            b.presented = side.presented.as_ref().map(|h| h.payload.key);
            b.origin = side.origin;
            b.timing = side
                .presented
                .as_ref()
                .filter(|h| h.state.is_some())
                .and_then(|h| h.payload.skin.as_ref())
                .map(|s| s.skin().result_timing());
            fadeout = b
                .fadeout
                .or_else(|| side.presented.as_ref().and_then(|h| h.overlay.fadeout));
        }
        fadeout
    }

    fn result_visit(
        side: Option<&mut ResultSide>,
        now: TimeUs,
        fadeout: Option<TimeUs>,
        (app, replay_slots): (&skin_model::AppReadouts, &[i32; 4]),
    ) {
        let Some(side) = side else {
            return;
        };
        let Some(h) = side.presented.as_mut() else {
            return;
        };
        let (Some(bundle), Some(state)) = (&h.payload.skin, h.state.as_mut()) else {
            return;
        };
        let timers = skin_model::ResultTimers {
            screen: side.origin,
            fadeout,
        };
        if let Ok(Some(stop)) = crate::screens::result_visit(
            &mut h.script,
            &side.notes,
            bundle.skin(),
            state,
            now,
            &timers,
            (app, replay_slots),
        ) && side.stop.is_none()
        {
            side.stop = Some(stop);
            side.restrip = true;
        }
    }

    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    fn result_build(
        screen: &mut dyn Screen,
        side: Option<&mut ResultSide>,
        now: TimeUs,
        fadeout: Option<TimeUs>,
        held: bool,
        (app, replay_slots): (&skin_model::AppReadouts, &[i32; 4]),
    ) -> ResultDrawn {
        let Some(side) = side else {
            return ResultDrawn::BuiltIn;
        };
        let origin = side.origin;
        let Some(h) = side.presented.as_mut() else {
            return if side.staging.is_some()
                || side.prepared.is_some()
                || (held && fadeout.is_some())
            {
                ResultDrawn::Pending
            } else {
                ResultDrawn::BuiltIn
            };
        };
        if let Some(state) = h.state.as_mut().filter(|_| h.payload.skin.is_some()) {
            let frame = skin_model::ResultFrame {
                now,
                target: screen.target(),
                layout: &skin_model::Layout::AUTHOR,
                timers: skin_model::ResultTimers {
                    screen: origin,
                    fadeout,
                },
                app: *app,
                replay_slots: *replay_slots,
            };
            #[cfg(feature = "dev-tools")]
            crate::dev::mark_build();
            return match screen.build_result(state, &frame) {
                Ok(()) => ResultDrawn::Built,
                Err(e) => ResultDrawn::Refused(e),
            };
        }
        ResultDrawn::BuiltIn
    }

    #[cfg(feature = "dev-tools")]
    fn probe_result_frame(&mut self) {
        let now = std::time::Instant::now();
        if let Some(us) = game::probe::take_since(&game::probe::RESULT_BEGAN, now) {
            eprintln!("dev: probe G3 save to first result: {us} us");
        }
        let view = self
            .result
            .as_ref()
            .and_then(|s| s.presented.as_ref())
            .map(|h| h.payload.key);
        if view != self.probe_view {
            self.probe_view = view;
            if let Some(us) = game::probe::take_since(&game::probe::STEP_ACCEPTED, now) {
                eprintln!("dev: probe G5 switch: {us} us");
            }
        }
    }

    fn after_result_frame(&mut self) {
        let Some(side) = &mut self.result else {
            return;
        };
        #[cfg(feature = "dev-tools")]
        let p_t = render::probe::Span::start();
        side.drain();
        #[cfg(feature = "dev-tools")]
        if crate::dev::loop_probe::RF_ACTIVE.load(std::sync::atomic::Ordering::Relaxed) {
            crate::dev::loop_probe::mark(
                "rf:side_drain_us",
                crate::dev::loop_probe::us(p_t.elapsed()),
            );
        }
        if std::mem::take(&mut side.restrip)
            && let (Some(h), Some(screen)) = (&side.presented, &mut self.screen)
        {
            let lines = strip_lines(&h.payload, &h.overlay, side.stop);
            if screen.prepare_result_strip(STRIP_PRESENTED, &lines).is_ok() {
                screen.use_result_strip(STRIP_PRESENTED);
            }
        }
        if let Some(screen) = &mut self.screen
            && let Some(token) = side.discard.take()
        {
            screen.discard_token(token);
        }
        self.publish_result_status();
    }

    fn publish_result_status(&mut self) {
        const PLACES: usize = render::RETAINED_ATLASES + crate::retire_worker::PLACES + 1;
        if self.cut_off {
            return;
        }
        let screen_ids = self
            .screen
            .as_ref()
            .map_or([None; render::RETAINED_ATLASES], |s| {
                s.retained_atlases(ScreenKind::Result)
            });
        let mut retained: [Option<AtlasId>; PLACES] = [None; PLACES];
        for (slot, id) in retained.iter_mut().zip(
            screen_ids
                .into_iter()
                .chain(self.handoffs.result_ids())
                .chain(std::iter::once(self.committed.atlas(ScreenKind::Result))),
        ) {
            *slot = id;
        }
        let ids = || {
            let mut seen: [Option<AtlasId>; PLACES] = [None; PLACES];
            let mut n = 0;
            for id in retained.iter().flatten() {
                if !seen.iter().flatten().any(|s| s == id)
                    && let Some(slot) = seen.get_mut(n)
                {
                    *slot = Some(*id);
                    n += 1;
                }
            }
            seen
        };
        let pinned = self.shared.barrier().pinned;
        let (lifetime, revision, shown, refused) = match &self.result {
            Some(side) => (
                side.lifetime,
                side.presented.as_ref().map_or(0, |h| h.revision),
                side.presented.as_ref().map(|h| {
                    (
                        h.payload.key,
                        h.state.is_some() && self.result_disabled.is_none(),
                    )
                }),
                side.refused.as_ref(),
            ),
            None => (0, 0, None, None),
        };
        let installed = self.committed.atlas(ScreenKind::Result);
        #[cfg(feature = "dev-tools")]
        let holders = self.result_holders(&screen_ids, &ids());
        let mut status = self.shared.result_status();
        let menus = self.screen.as_ref().map_or(status.menus, |s| s.menus());
        #[cfg(feature = "dev-tools")]
        let same_holders = status.holders == holders;
        #[cfg(not(feature = "dev-tools"))]
        let same_holders = true;
        let same = same_holders
            && status.installed == installed
            && status.released == self.released
            && status.menus == menus
            && status.disabled == self.result_disabled
            && status.lifetime == lifetime
            && status.revision == revision
            && status.shown == shown
            && status.pinned == pinned
            && status.refused.as_ref() == refused
            && status
                .retained
                .iter()
                .copied()
                .eq(ids().into_iter().flatten());
        if same {
            return;
        }
        #[cfg(feature = "dev-tools")]
        let announce = if status.shown != shown
            && let Some((_, skin)) = shown
        {
            let why = self.result_disabled.as_deref().or_else(|| {
                self.result
                    .as_ref()
                    .and_then(|r| r.presented.as_ref())
                    .and_then(|h| {
                        h.payload
                            .why
                            .as_ref()
                            .map(|(_, w)| w.as_str())
                            .or_else(|| refused.map(|(_, w)| w.as_str()))
                    })
            });
            Some((skin, why))
        } else {
            None
        };
        status.installed = installed;
        status.released = self.released;
        status.menus = menus;
        status.disabled.clone_from(&self.result_disabled);
        status.lifetime = lifetime;
        status.revision = revision;
        status.shown = shown;
        status.pinned = pinned;
        status.refused = refused.cloned();
        let now = ids();
        let left = status
            .retained
            .iter()
            .any(|old| !now.iter().flatten().any(|id| id == old));
        status.retained = now.into_iter().flatten().collect();
        #[cfg(feature = "dev-tools")]
        {
            status.holders = holders;
        }
        drop(status);
        #[cfg(test)]
        self.shared.reports_published.fetch_add(1, Ordering::AcqRel);
        if left {
            #[cfg(test)]
            self.shared.reports_woken.fetch_add(1, Ordering::AcqRel);
            self.shared.game_wake.wake();
        }
        #[cfg(feature = "dev-tools")]
        if let Some((skin, why)) = announce {
            #[cfg(test)]
            shown_print_gate();
            match (skin, why) {
                (true, _) => println!("dev: result shown: skin"),
                (false, Some(why)) => println!("dev: result shown: built-in: {why}"),
                (false, None) => println!("dev: result shown: built-in"),
            }
        }
    }

    #[cfg(feature = "dev-tools")]
    fn result_holders(
        &self,
        screen: &[Option<AtlasId>; render::RETAINED_ATLASES],
        ids: &[Option<AtlasId>],
    ) -> Vec<(AtlasId, crate::result_present::Holders)> {
        use crate::result_present::Holders;
        let holding = self
            .screen
            .as_ref()
            .map_or([false; render::RETIREMENT_ENTRIES], |s| {
                s.entries_holding_pages()
            });
        let places = self.handoffs.result_ids();
        let record = self.committed.atlas(ScreenKind::Result);
        ids.iter()
            .flatten()
            .map(|&id| {
                let mut h = Holders::default();
                let [committed, staged, upload, entries @ ..] = screen;
                h.committed = *committed == Some(id);
                h.staged = *staged == Some(id) || *upload == Some(id);
                for (e, pages) in entries.iter().zip(holding) {
                    if *e == Some(id) {
                        if pages {
                            h.entry_pages = true;
                        } else {
                            h.entry_array = true;
                        }
                    }
                }
                h.place = places.contains(&Some(id));
                h.record = record == Some(id);
                (id, h)
            })
            .collect()
    }

    fn select_pages(
        &mut self,
        request: u64,
        kind: ScreenKind,
        pages: &Arc<PackedPages>,
    ) -> Result<Preparation, RenderError> {
        if !self.newest(request) {
            return Ok(refusal("a newer request superseded it"));
        }
        self.supersede_attempts("a newer skin selection superseded it");
        if let Err(e) = self.recover() {
            self.shared.latch_failed();
            return Err(e);
        }
        let Some(screen) = &mut self.screen else {
            return Err(RenderError::SurfaceLost);
        };
        #[cfg(feature = "dev-tools")]
        {
            crate::dev::hold_result_upload();
            if crate::dev::refuse_result_select() {
                return Ok(refusal("dev: the result's upload was refused"));
            }
        }
        #[cfg(feature = "dev-tools")]
        let cold = crate::dev::result_cold();
        #[cfg(feature = "dev-tools")]
        if cold {
            screen.remove(kind);
            settle_entries(screen.as_mut());
        }
        #[cfg(feature = "dev-tools")]
        let retained = screen.retained_atlases(kind).iter().flatten().count();
        #[cfg(feature = "dev-tools")]
        let _ = screen.take_upload_timing();
        #[cfg(feature = "dev-tools")]
        let uploads = screen.atlas_uploads();
        #[cfg(feature = "dev-tools")]
        let p_caller = crate::dev::loop_probe::Caller::set(render::probe::SELECT);
        #[cfg(feature = "dev-tools")]
        let p_t = render::probe::Span::start();
        let installed = screen.install_pages(kind, pages, request);
        #[cfg(feature = "dev-tools")]
        {
            crate::dev::loop_probe::mark(
                "sel:install_pages_us",
                crate::dev::loop_probe::us(p_t.elapsed()),
            );
            crate::dev::loop_probe::mark(
                "sel:pages",
                i64::try_from(pages.pages().len()).unwrap_or(-1),
            );
            crate::dev::loop_probe::mark(
                "sel:pages_level_bytes",
                crate::dev::loop_probe::pages_level_bytes(pages),
            );
            drop(p_caller);
        }
        #[cfg(feature = "dev-tools")]
        crate::dev::result_staged(screen.atlas_uploads() - uploads);
        #[cfg(feature = "dev-tools")]
        if let Some(t) = screen.take_upload_timing() {
            crate::dev::print_upload(cold, retained, t);
        }
        match installed {
            Ok(Preparation::Ready) => {
                let shared = Arc::clone(&self.shared);
                let mut commits = shared.commits();
                if commits.withdrawn >= request {
                    screen.discard_token(PreparedToken {
                        request,
                        device: screen.device(),
                        kind,
                    });
                    return Ok(Preparation::Cancelled);
                }
                let token = PreparedToken {
                    request,
                    device: screen.device(),
                    kind,
                };
                if let Err(e) = screen.commit(token) {
                    screen.discard_token(PreparedToken {
                        request,
                        device: screen.device(),
                        kind,
                    });
                    return Ok(refusal(e.to_string()));
                }
                commits.committed = commits.committed.max(request);
                drop(commits);
                Ok(Preparation::Ready)
            }
            Ok(refused) => {
                screen.discard_token(PreparedToken {
                    request,
                    device: screen.device(),
                    kind,
                });
                Ok(refused)
            }
            Err(e) => {
                self.drop_screen();
                self.granted = false;
                self.shared.latch_failed();
                Err(e)
            }
        }
    }
}

#[cfg(feature = "dev-tools")]
fn settle_entries(screen: &mut dyn Screen) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while screen.filled() > 0 && Instant::now() < deadline {
        if screen.poll_completion().is_err() {
            return;
        }
        let _ = screen.destroy_due(true);
        std::thread::sleep(Duration::from_millis(1));
    }
}

#[derive(Debug, Default)]
struct ResultEntries {
    current: AtomicU64,
    acknowledged: AtomicU64,
    wake: Mutex<Option<std::thread::Thread>>,
    #[cfg(test)]
    publications: std::sync::atomic::AtomicU32,
}

impl ResultEntries {
    fn enter(&self, wake: Option<std::thread::Thread>) -> u64 {
        *self.wake.lock().unwrap_or_else(PoisonError::into_inner) = wake;
        self.current.fetch_add(1, Ordering::AcqRel) + 1
    }

    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    fn drawing(&self) -> u64 {
        self.current.load(Ordering::Acquire)
    }

    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    fn acknowledge(&self, entry: u64) {
        if entry == 0 || self.acknowledged.load(Ordering::Acquire) == entry {
            return;
        }
        self.acknowledged.store(entry, Ordering::Release);
        #[cfg(test)]
        self.publications.fetch_add(1, Ordering::Relaxed);
        if let Some(game) = &*self.wake.lock().unwrap_or_else(PoisonError::into_inner) {
            game.unpark();
        }
    }
}

#[cfg(all(test, feature = "dev-tools"))]
static SHOWN_PRINT_HOLD: AtomicBool = AtomicBool::new(false);
#[cfg(all(test, feature = "dev-tools"))]
static SHOWN_PRINT_HELD: AtomicBool = AtomicBool::new(false);

#[cfg(all(test, feature = "dev-tools"))]
fn shown_print_gate() {
    while SHOWN_PRINT_HOLD.load(Ordering::Acquire) {
        SHOWN_PRINT_HELD.store(true, Ordering::Release);
        std::thread::sleep(Duration::from_millis(1));
    }
}

const fn shown_or_retry(presented: bool) -> FrameOutcome {
    if presented {
        FrameOutcome::Shown
    } else {
        FrameOutcome::Retry
    }
}

fn pending_bitmap(screen: &mut dyn Screen) -> Result<(FrameTiming, Option<TimeUs>), RenderError> {
    screen
        .text_frame(&[crate::ui_text::Label::NowLoading.text()])
        .map(|t| (t, None))
}

const fn timing_of(outcome: FrameOutcome) -> FrameTiming {
    FrameTiming {
        cpu: Duration::ZERO,
        sprites: 0,
        dropped: 0,
        outcome,
        present_count: None,
        movies: [false; skin_model::movie::SLOTS],
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU32, AtomicU64, Ordering};
    use std::time::{Duration, Instant};

    use bms_model::{Chart, ChartBuilder, Lane, TimeSource, TimeUs};
    use eval::{DeviceProfile, InputStart};
    use game::{Logic, LogicConfig};
    use input::{QpcClock, SourceReader};
    use render::{FrameInput, FrameTiming, RenderError, SkinError};

    use game::Preparation;

    use super::{MakeScreen, NoFrames, RenderMsg, Screen, ScreenError, View, spawn};
    use crate::attempt_context::AttemptContext;
    use crate::loading_state::{LoadInput, LoadingUpdate};
    use crate::loading_text::{ChosenChart, LoadingText, Stage};
    use crate::measure::{Measure, PlayMeasure};
    use skin_model::ScreenKind;

    fn timing(presented: bool) -> FrameTiming {
        FrameTiming {
            cpu: Duration::from_micros(50),
            sprites: 0,
            dropped: 0,
            outcome: if presented {
                render::FrameOutcome::Shown
            } else {
                render::FrameOutcome::Retry
            },
            present_count: None,
            movies: [false; skin_model::movie::SLOTS],
        }
    }

    pub(crate) fn measure(clock: QpcClock) -> Measure {
        let (_steps, steps) = rtrb::RingBuffer::new(1);
        let (_sounds, sounds) = rtrb::RingBuffer::new(1);
        let overlay = Arc::new(std::sync::atomic::AtomicBool::new(false));
        Measure::new(clock, None, None, steps, sounds, overlay)
    }

    fn play_measure(origin: TimeUs) -> Box<PlayMeasure> {
        Box::new(PlayMeasure {
            generation: 1,
            origin,
            ready_state_at: origin,
            started: origin,
            page_faults: None,
            load_from: TimeUs(0),
            retry: false,
            audio: None,
            queued_periods: None,
        })
    }

    struct Flaky {
        text_frames: u32,
        play_frames: u32,
        clock: QpcClock,
        presented_at: Arc<AtomicI64>,
    }

    impl Screen for Flaky {
        fn load(
            &mut self,
            _chart: &Chart,
            _section: Option<&eval::Section>,
        ) -> Result<(), RenderError> {
            Ok(())
        }
        fn wait(&self) -> bool {
            true
        }
        fn paced(&self) -> bool {
            false
        }
        fn build(&mut self, _f: &FrameInput<'_>) -> Result<(), skin_model::BuildError> {
            Ok(())
        }
        fn draw(&mut self) -> Result<FrameTiming, RenderError> {
            self.play_frames += 1;
            let presented = self.play_frames >= 4;
            if presented {
                let _ = self.presented_at.compare_exchange(
                    i64::MIN,
                    self.clock.now().0,
                    Ordering::AcqRel,
                    Ordering::Acquire,
                );
            }
            Ok(timing(presented))
        }
        fn text(&mut self, _lines: &[&str]) -> Result<bool, RenderError> {
            self.text_frames += 1;
            if self.text_frames == 3 {
                Err(RenderError::SurfaceLost)
            } else {
                Ok(true)
            }
        }
        #[cfg(feature = "dev-tools")]
        fn read_back(&self) -> Option<(u32, u32, Vec<u8>)> {
            None
        }
    }

    struct Menus {
        id: u32,
        frames: u32,
        seen: Arc<std::sync::Mutex<Vec<(u32, bool)>>>,
    }

    impl Screen for Menus {
        fn load(
            &mut self,
            _chart: &Chart,
            _section: Option<&eval::Section>,
        ) -> Result<(), RenderError> {
            Ok(())
        }
        fn wait(&self) -> bool {
            true
        }
        fn paced(&self) -> bool {
            false
        }
        fn build(&mut self, _f: &FrameInput<'_>) -> Result<(), skin_model::BuildError> {
            Ok(())
        }
        fn draw(&mut self) -> Result<FrameTiming, RenderError> {
            Ok(timing(true))
        }
        fn text(&mut self, _lines: &[&str]) -> Result<bool, RenderError> {
            Ok(true)
        }
        fn menu(
            &mut self,
            _page: &crate::menu_screen::MenuPage,
            changed: bool,
        ) -> Result<FrameTiming, RenderError> {
            self.frames += 1;
            self.seen.lock().unwrap().push((self.id, changed));
            if self.id == 1 && self.frames == 3 {
                Err(RenderError::SurfaceLost)
            } else {
                Ok(timing(true))
            }
        }
        #[cfg(feature = "dev-tools")]
        fn read_back(&self) -> Option<(u32, u32, Vec<u8>)> {
            None
        }
    }

    #[test]
    fn a_failed_menu_frame_is_reported_and_the_page_draws_on_a_new_screen() {
        let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
        let builds = Arc::new(AtomicU32::new(0));
        let (made, noted) = (Arc::clone(&builds), Arc::clone(&seen));
        let make: MakeScreen = Box::new(move |_| {
            let id = made.fetch_add(1, Ordering::SeqCst) + 1;
            Ok(Box::new(Menus {
                id,
                frames: 0,
                seen: Arc::clone(&noted),
            }) as Box<dyn Screen>)
        });
        let clock = QpcClock::start();
        let link = spawn(
            make,
            None,
            None,
            clock,
            view(),
            measure(clock),
            Box::new(NoFrames),
        )
        .unwrap();
        link.send(RenderMsg::Menu(Box::default()));
        assert!(wait_until(|| link.failed()));
        assert!(link.prepare().is_ok());
        link.send(RenderMsg::Menu(Box::default()));
        assert!(wait_until(|| seen.lock().unwrap().contains(&(2, false))));
        link.exit();
        let seen = seen.lock().unwrap().clone();
        assert_eq!(&seen[..3], [(1, true), (1, false), (1, false)]);
        assert_eq!(seen[3], (2, true), "{seen:?}");
        assert_eq!(builds.load(Ordering::SeqCst), 2);
    }

    struct Texting {
        held: Arc<AtomicBool>,
        drops: Arc<AtomicU32>,
    }

    impl Screen for Texting {
        fn load(
            &mut self,
            _chart: &Chart,
            _section: Option<&eval::Section>,
        ) -> Result<(), RenderError> {
            Ok(())
        }
        fn wait(&self) -> bool {
            true
        }
        fn paced(&self) -> bool {
            false
        }
        fn build(&mut self, _f: &FrameInput<'_>) -> Result<(), skin_model::BuildError> {
            Ok(())
        }
        fn draw(&mut self) -> Result<FrameTiming, RenderError> {
            Ok(timing(true))
        }
        fn text(&mut self, _lines: &[&str]) -> Result<bool, RenderError> {
            Ok(true)
        }
        fn menu(
            &mut self,
            _page: &crate::menu_screen::MenuPage,
            _changed: bool,
        ) -> Result<FrameTiming, RenderError> {
            Ok(timing(true))
        }
        fn loading_text_held(&self) -> bool {
            self.held.load(Ordering::SeqCst)
        }
        fn drop_loading_text(&mut self) {
            if self.held.swap(false, Ordering::SeqCst) {
                self.drops.fetch_add(1, Ordering::SeqCst);
            }
        }
        #[cfg(feature = "dev-tools")]
        fn read_back(&self) -> Option<(u32, u32, Vec<u8>)> {
            None
        }
    }

    #[test]
    fn the_cutoff_is_acknowledged_only_after_the_loading_text_is_dropped() {
        for in_hand in [false, true] {
            let held = Arc::new(AtomicBool::new(in_hand));
            let drops = Arc::new(AtomicU32::new(0));
            let (h, d) = (Arc::clone(&held), Arc::clone(&drops));
            let make: MakeScreen = Box::new(move |_| {
                Ok(Box::new(Texting {
                    held: Arc::clone(&h),
                    drops: Arc::clone(&d),
                }) as Box<dyn Screen>)
            });
            let clock = QpcClock::start();
            let link = spawn(
                make,
                None,
                None,
                clock,
                view(),
                measure(clock),
                Box::new(NoFrames),
            )
            .unwrap();
            link.send(RenderMsg::Menu(Box::default()));
            let frames = link.shared.clock_paced.load(Ordering::SeqCst);
            assert!(wait_until(|| link
                .shared
                .clock_paced
                .load(Ordering::SeqCst)
                > frames + 2));
            assert_eq!(held.load(Ordering::SeqCst), in_hand, "kept until asked");
            link.ask_cutoff();
            assert!(wait_until(
                || link.cutoff_phase() == super::CutoffPhase::CutOff
            ));
            assert!(
                !held.load(Ordering::SeqCst),
                "cut off over a loading text in hand"
            );
            assert_eq!(drops.load(Ordering::SeqCst), u32::from(in_hand));
            link.exit();
        }
    }

    #[test]
    fn the_loading_state_is_drawn_through_the_load_and_the_preparation() {
        let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
        let noted = Arc::clone(&seen);
        let make: MakeScreen = Box::new(move |_| {
            Ok(Box::new(Menus {
                id: 2,
                frames: 0,
                seen: Arc::clone(&noted),
            }) as Box<dyn Screen>)
        });
        let clock = QpcClock::start();
        let link = spawn(
            make,
            None,
            None,
            clock,
            view(),
            measure(clock),
            Box::new(NoFrames),
        )
        .unwrap();
        let frames = || seen.lock().unwrap().len();
        let chart = Arc::new(ChartBuilder::new(120_000).build().unwrap());
        link.loading().show(crate::menu_screen::MenuPage::default());
        assert!(wait_until(|| frames() >= 2));
        link.load(Arc::clone(&chart), None).unwrap();
        let loaded = frames();
        assert!(
            wait_until(|| frames() >= loaded + 3),
            "no frame after the load"
        );
        link.prepare().unwrap();
        let prepared = frames();
        assert!(
            wait_until(|| frames() >= prepared + 3),
            "no frame after the preparation"
        );
        link.send(RenderMsg::Menu(Box::default()));
        let menu = frames();
        assert!(wait_until(|| frames() >= menu + 2));
        link.load(chart, None).unwrap();
        let after = frames();
        std::thread::sleep(Duration::from_millis(200));
        assert_eq!(frames(), after);
        link.exit();
    }

    struct StalledMenus {
        stall: Arc<AtomicBool>,
        stalled: Arc<AtomicBool>,
        seen: Arc<std::sync::Mutex<Vec<(String, bool)>>>,
        answer: Arc<std::sync::Mutex<Answer>>,
    }

    #[derive(Default)]
    struct Answer {
        pending: Option<std::sync::mpsc::Receiver<Result<(), RenderError>>>,
        taken: Option<(usize, bool)>,
    }

    impl Screen for StalledMenus {
        fn load(
            &mut self,
            _chart: &Chart,
            _section: Option<&eval::Section>,
        ) -> Result<(), RenderError> {
            Ok(())
        }
        fn wait(&self) -> bool {
            true
        }
        fn paced(&self) -> bool {
            false
        }
        fn build(&mut self, _f: &FrameInput<'_>) -> Result<(), skin_model::BuildError> {
            Ok(())
        }
        fn draw(&mut self) -> Result<FrameTiming, RenderError> {
            Ok(timing(true))
        }
        fn text(&mut self, _lines: &[&str]) -> Result<bool, RenderError> {
            Ok(true)
        }
        fn menu(
            &mut self,
            page: &crate::menu_screen::MenuPage,
            changed: bool,
        ) -> Result<FrameTiming, RenderError> {
            let line = page
                .lines
                .first()
                .map_or_else(String::new, |l| l.text.clone());
            let mut seen = self.seen.lock().unwrap();
            let mut answer = self.answer.lock().unwrap();
            if let Some(ready) = answer.pending.as_ref().and_then(|rx| rx.try_recv().ok()) {
                answer.pending = None;
                answer.taken = Some((seen.len(), ready.is_ok()));
            }
            drop(answer);
            seen.push((line, changed));
            drop(seen);
            while self.stall.load(Ordering::Acquire) {
                self.stalled.store(true, Ordering::Release);
                std::thread::sleep(Duration::from_millis(1));
            }
            self.stalled.store(false, Ordering::Release);
            Ok(timing(true))
        }
        #[cfg(feature = "dev-tools")]
        fn read_back(&self) -> Option<(u32, u32, Vec<u8>)> {
            None
        }
    }

    pub(crate) fn one_line(text: &str) -> crate::menu_screen::MenuPage {
        crate::menu_screen::MenuPage {
            lines: vec![crate::menu_screen::MenuLine {
                text: text.to_owned(),
                style: crate::menu_screen::LineStyle::Title,
            }],
            caret: None,
        }
    }

    static POOL_GENERATIONS: AtomicU64 = AtomicU64::new(1 << 40);

    pub(crate) fn pool_layout(slots: u16) -> render::PoolLayout {
        let cell = skin_model::chart_image::Slot::new;
        render::PoolLayout {
            generation: POOL_GENERATIONS.fetch_add(1, Ordering::Relaxed),
            slots,
            cells: skin_model::chart_image::ChartCells {
                stage: cell([448, 320]),
                banner: cell([320, 128]),
                ..skin_model::chart_image::ChartCells::NONE
            },
            side: 2_048,
            layers: 1,
        }
    }

    pub(crate) fn selection_update(
        lifetime: u64,
        revision: u64,
    ) -> crate::selection_skin::SelectionUpdate {
        crate::selection_skin::SelectionUpdate {
            lifetime,
            revision,
            list_revision: 1,
            page: one_line("select"),
            view: skin_model::SelectionView::default(),
            labels: crate::select::labels(game::ScoreTarget::Max),
            strip: crate::selection_skin::StripText::default(),
            events: crate::selection_skin::SelectionEvents::default(),
            settings: None,
            cursor_chart: crate::chart_currency::CursorChart::Pending,
            prefetched: None,
        }
    }

    #[test]
    fn a_stalled_render_thread_draws_only_the_newest_loading_lines() {
        let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
        let stall = Arc::new(AtomicBool::new(false));
        let stalled = Arc::new(AtomicBool::new(false));
        let answer = Arc::new(std::sync::Mutex::new(Answer::default()));
        let (noted, held, at) = (Arc::clone(&seen), Arc::clone(&stall), Arc::clone(&stalled));
        let answered = Arc::clone(&answer);
        let make: MakeScreen = Box::new(move |_| {
            Ok(Box::new(StalledMenus {
                stall: Arc::clone(&held),
                stalled: Arc::clone(&at),
                seen: Arc::clone(&noted),
                answer: Arc::clone(&answered),
            }) as Box<dyn Screen>)
        });
        let clock = QpcClock::start();
        let link = spawn(
            make,
            None,
            None,
            clock,
            view(),
            measure(clock),
            Box::new(NoFrames),
        )
        .unwrap();
        let sink = link.loading();
        let frames = || seen.lock().unwrap().len();
        sink.show(one_line("0"));
        assert!(wait_until(|| frames() >= 1));
        stall.store(true, Ordering::Release);
        assert!(wait_until(|| stalled.load(Ordering::Acquire)));
        let before = frames();
        for n in 1..=300 {
            sink.show(one_line(&n.to_string()));
        }
        let (reply, rx) = std::sync::mpsc::sync_channel(1);
        answer.lock().unwrap().pending = Some(rx);
        link.send(RenderMsg::Prepare(reply));
        stall.store(false, Ordering::Release);
        assert!(wait_until(|| answer.lock().unwrap().taken.is_some()));
        let (drawn, ready) = answer.lock().unwrap().taken.unwrap();
        assert!(ready);
        let after: Vec<_> = seen.lock().unwrap()[before..drawn].to_vec();
        assert_eq!(after, [("300".to_owned(), true)]);

        stall.store(true, Ordering::Release);
        assert!(wait_until(|| stalled.load(Ordering::Acquire)));
        sink.show(one_line("stale"));
        link.clear_loading();
        link.send(RenderMsg::Menu(Box::new(one_line("select"))));
        stall.store(false, Ordering::Release);
        assert!(wait_until(|| seen
            .lock()
            .unwrap()
            .iter()
            .any(|(l, _)| l == "select")));
        std::thread::sleep(Duration::from_millis(100));
        link.exit();
        let seen = seen.lock().unwrap().clone();
        assert!(!seen.iter().any(|(l, _)| l == "stale"), "{seen:?}");
    }

    struct PacedLoading {
        hold: Arc<AtomicBool>,
        waiting: Arc<AtomicBool>,
        seen: Arc<std::sync::Mutex<Vec<(bool, String)>>>,
    }

    impl PacedLoading {
        fn note(&self, loading: bool, page: &crate::menu_screen::MenuPage) -> FrameTiming {
            let line = page
                .lines
                .first()
                .map_or_else(String::new, |l| l.text.clone());
            self.seen.lock().unwrap().push((loading, line));
            timing(true)
        }
    }

    impl Screen for PacedLoading {
        fn load(
            &mut self,
            _chart: &Chart,
            _section: Option<&eval::Section>,
        ) -> Result<(), RenderError> {
            Ok(())
        }
        fn wait(&self) -> bool {
            while self.hold.load(Ordering::Acquire) {
                self.waiting.store(true, Ordering::Release);
                std::thread::sleep(Duration::from_millis(1));
            }
            self.waiting.store(false, Ordering::Release);
            true
        }
        fn paced(&self) -> bool {
            true
        }
        fn build(&mut self, _f: &FrameInput<'_>) -> Result<(), skin_model::BuildError> {
            Ok(())
        }
        fn draw(&mut self) -> Result<FrameTiming, RenderError> {
            Ok(timing(true))
        }
        fn text(&mut self, _lines: &[&str]) -> Result<bool, RenderError> {
            Ok(true)
        }
        fn menu(
            &mut self,
            page: &crate::menu_screen::MenuPage,
            _changed: bool,
        ) -> Result<FrameTiming, RenderError> {
            Ok(self.note(false, page))
        }
        fn loading(
            &mut self,
            page: &crate::menu_screen::MenuPage,
            _update: Option<&LoadingUpdate>,
            _changed: bool,
            _frame: &render::LoadingFrame<'_>,
        ) -> Result<Result<FrameTiming, skin_model::BuildError>, RenderError> {
            Ok(Ok(self.note(true, page)))
        }
        #[cfg(feature = "dev-tools")]
        fn read_back(&self) -> Option<(u32, u32, Vec<u8>)> {
            None
        }
    }

    #[test]
    fn no_loading_frame_follows_the_end_of_loading() {
        let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
        let hold = Arc::new(AtomicBool::new(false));
        let waiting = Arc::new(AtomicBool::new(false));
        let (noted, held, at) = (Arc::clone(&seen), Arc::clone(&hold), Arc::clone(&waiting));
        let make: MakeScreen = Box::new(move |_| {
            Ok(Box::new(PacedLoading {
                hold: Arc::clone(&held),
                waiting: Arc::clone(&at),
                seen: Arc::clone(&noted),
            }) as Box<dyn Screen>)
        });
        let clock = QpcClock::start();
        let link = spawn(
            make,
            None,
            None,
            clock,
            view(),
            measure(clock),
            Box::new(NoFrames),
        )
        .unwrap();
        let loading = || seen.lock().unwrap().iter().filter(|(l, _)| *l).count();
        link.loading().show(one_line("L"));
        assert!(wait_until(|| loading() >= 2));
        hold.store(true, Ordering::Release);
        assert!(wait_until(|| waiting.load(Ordering::Acquire)));
        let before = loading();
        let release = {
            let hold = Arc::clone(&hold);
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(100));
                hold.store(false, Ordering::Release);
            })
        };
        link.end_loading().unwrap();
        let answered = loading();
        release.join().unwrap();
        std::thread::sleep(Duration::from_millis(100));
        link.exit();
        assert_eq!(answered, before, "a loading frame before the answer");
        assert_eq!(loading(), before, "a loading frame after the answer");
    }

    type Clocked = (u64, TimeUs, TimeUs, String);

    struct ClockedLoading(Arc<std::sync::Mutex<Vec<Clocked>>>);

    impl Screen for ClockedLoading {
        fn load(
            &mut self,
            _chart: &Chart,
            _section: Option<&eval::Section>,
        ) -> Result<(), RenderError> {
            Ok(())
        }
        fn wait(&self) -> bool {
            true
        }
        fn paced(&self) -> bool {
            false
        }
        fn build(&mut self, _f: &FrameInput<'_>) -> Result<(), skin_model::BuildError> {
            Ok(())
        }
        fn draw(&mut self) -> Result<FrameTiming, RenderError> {
            Ok(timing(true))
        }
        fn text(&mut self, _lines: &[&str]) -> Result<bool, RenderError> {
            Ok(true)
        }
        fn menu(
            &mut self,
            _page: &crate::menu_screen::MenuPage,
            _changed: bool,
        ) -> Result<FrameTiming, RenderError> {
            Ok(timing(true))
        }
        fn loading(
            &mut self,
            page: &crate::menu_screen::MenuPage,
            _update: Option<&LoadingUpdate>,
            _changed: bool,
            frame: &render::LoadingFrame<'_>,
        ) -> Result<Result<FrameTiming, skin_model::BuildError>, RenderError> {
            let line = page
                .lines
                .first()
                .map_or_else(String::new, |l| l.text.clone());
            self.0
                .lock()
                .unwrap()
                .push((frame.lifetime, frame.load.since, frame.now, line));
            Ok(Ok(timing(true)))
        }
        #[cfg(feature = "dev-tools")]
        fn read_back(&self) -> Option<(u32, u32, Vec<u8>)> {
            None
        }
    }

    type Turned = (i32, TimeUs);

    struct Turning(Arc<std::sync::Mutex<Vec<Turned>>>, Arc<AtomicU64>);

    impl Screen for Turning {
        fn load(
            &mut self,
            _chart: &Chart,
            _section: Option<&eval::Section>,
        ) -> Result<(), RenderError> {
            Ok(())
        }
        fn wait(&self) -> bool {
            true
        }
        fn paced(&self) -> bool {
            false
        }
        fn build(&mut self, _f: &FrameInput<'_>) -> Result<(), skin_model::BuildError> {
            Ok(())
        }
        fn draw(&mut self) -> Result<FrameTiming, RenderError> {
            Ok(timing(true))
        }
        fn text(&mut self, _lines: &[&str]) -> Result<bool, RenderError> {
            Ok(true)
        }
        fn menu(
            &mut self,
            _page: &crate::menu_screen::MenuPage,
            _changed: bool,
        ) -> Result<FrameTiming, RenderError> {
            self.1.fetch_add(1, Ordering::SeqCst);
            Ok(timing(true))
        }
        fn loading(
            &mut self,
            _page: &crate::menu_screen::MenuPage,
            _update: Option<&LoadingUpdate>,
            _changed: bool,
            frame: &render::LoadingFrame<'_>,
        ) -> Result<Result<FrameTiming, skin_model::BuildError>, RenderError> {
            self.0.lock().unwrap().push((frame.turntable, frame.now));
            Ok(Ok(timing(true)))
        }
        #[cfg(feature = "dev-tools")]
        fn read_back(&self) -> Option<(u32, u32, Vec<u8>)> {
            None
        }
    }

    #[cfg(feature = "dev-tools")]
    #[test]
    fn loading_frames_carry_the_play_states_turntable() {
        let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
        let pages = Arc::new(AtomicU64::new(0));
        let (noted, paged) = (Arc::clone(&seen), Arc::clone(&pages));
        let make: MakeScreen = Box::new(move |_| {
            Ok(Box::new(Turning(Arc::clone(&noted), Arc::clone(&paged))) as Box<dyn Screen>)
        });
        let clock = QpcClock::holdable();
        let link = spawn(
            make,
            None,
            None,
            clock,
            view(),
            measure(clock),
            Box::new(NoFrames),
        )
        .unwrap();
        let start = clock.hold();
        let at = |ms: i64| TimeUs(start.0 + ms * 1_000);
        let count = || seen.lock().unwrap().len();
        let until_drawn_at = |t: TimeUs, frames: usize| {
            assert!(wait_until(|| {
                let s = seen.lock().unwrap();
                s.iter().rev().take(frames).filter(|f| f.1 == t).count() == frames
            }));
        };
        let until_pages = |more: u64| {
            let p = pages.load(Ordering::SeqCst);
            assert!(wait_until(|| pages.load(Ordering::SeqCst) > p + more));
        };
        let state = |number| game::PlayState {
            number,
            origin: clock.now(),
        };
        link.play_state(state(1));
        link.loading().show(one_line("L"));
        assert!(wait_until(|| count() >= 1));
        assert_eq!(
            seen.lock().unwrap()[0],
            (0, start),
            "the first frame adds 0"
        );
        clock.set(at(60));
        until_drawn_at(at(60), 3);
        let (angle, previous) = {
            let s = seen.lock().unwrap();
            (s[s.len() - 1].0, s[s.len() - 2].1)
        };
        assert_eq!(i64::from(angle), previous.0 - start.0);
        link.turntable(2, true);
        link.turntable(1, true);
        assert!(link.fence(Duration::from_secs(5)));
        let n = count();
        clock.set(at(100));
        until_drawn_at(at(100), 3);
        let held = seen.lock().unwrap()[n].0;
        assert!(
            seen.lock().unwrap()[n..].iter().all(|f| f.0 == held),
            "paused"
        );
        link.turntable(1, false);
        assert!(link.fence(Duration::from_secs(5)));
        let n = count();
        assert!(wait_until(|| count() > n + 1));
        clock.set(at(200));
        until_drawn_at(at(200), 3);
        assert!(
            seen.lock().unwrap()[n..].iter().all(|f| f.0 == held),
            "frames before the page after the resume"
        );
        link.end_loading().unwrap();
        link.send(RenderMsg::PracticePage(Box::new(one_line("page"))));
        until_pages(1);
        clock.set(at(260));
        until_pages(1);
        let n = count();
        link.loading().show(one_line("Start"));
        assert!(wait_until(|| count() > n + 1));
        assert_eq!(
            i64::from(seen.lock().unwrap()[n + 1].0) - i64::from(held),
            60_000,
            "from the held angle at the page"
        );
        link.end_loading().unwrap();
        link.play_state(state(2));
        let n = count();
        link.loading().show(one_line("M"));
        assert!(wait_until(|| count() > n));
        assert_eq!(
            seen.lock().unwrap()[n].0,
            0,
            "the new play state's first frame"
        );
        link.end_loading().unwrap();
        link.exit();
        clock.run();
    }

    #[test]
    fn a_generic_page_does_not_turn_the_turntable() {
        let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
        let noted = Arc::clone(&seen);
        let make: MakeScreen = Box::new(move |_| {
            Ok(Box::new(Turning(Arc::clone(&noted), Arc::default())) as Box<dyn Screen>)
        });
        let chart = Arc::new(ChartBuilder::new(120_000).build().unwrap());
        let clock = QpcClock::start();
        let link = spawn(
            make,
            Some(Arc::clone(&chart)),
            None,
            clock,
            view(),
            measure(clock),
            Box::new(NoFrames),
        )
        .unwrap();
        link.play_state(game::PlayState {
            number: 1,
            origin: clock.now(),
        });
        link.prepare().unwrap();
        let ready = link.prepare_attempt(attempt(&chart, None), || false);
        assert_eq!(ready.unwrap(), Preparation::Ready);
        link.send(RenderMsg::Menu(Box::new(one_line("wait"))));
        std::thread::sleep(Duration::from_millis(150));
        link.loading().show(one_line("L"));
        assert!(wait_until(|| !seen.lock().unwrap().is_empty()));
        assert_eq!(seen.lock().unwrap()[0].0, 0, "the wait page turned it");
        link.end_loading().unwrap();
        link.exit();
    }

    type PlayTurned = (i32, TimeUs);

    struct PlayTurning(Arc<std::sync::Mutex<Vec<PlayTurned>>>);

    impl Screen for PlayTurning {
        fn load(
            &mut self,
            _chart: &Chart,
            _section: Option<&eval::Section>,
        ) -> Result<(), RenderError> {
            Ok(())
        }
        fn wait(&self) -> bool {
            true
        }
        fn paced(&self) -> bool {
            false
        }
        fn build(&mut self, f: &FrameInput<'_>) -> Result<(), skin_model::BuildError> {
            self.0.lock().unwrap().push((f.turntable, f.now));
            Ok(())
        }
        fn draw(&mut self) -> Result<FrameTiming, RenderError> {
            Ok(timing(true))
        }
        fn text(&mut self, _lines: &[&str]) -> Result<bool, RenderError> {
            Ok(true)
        }
        #[cfg(feature = "dev-tools")]
        fn read_back(&self) -> Option<(u32, u32, Vec<u8>)> {
            None
        }
    }

    #[test]
    fn play_frames_carry_the_turntable_and_autoplay() {
        let chart = ChartBuilder::new(120_000)
            .tap(Lane::new(1).unwrap(), TimeUs(60_000_000))
            .build()
            .unwrap();
        let (rule, device) = (rules::tapestry(), DeviceProfile::default());
        let (_logic, side) = Logic::<SourceReader>::new(
            &chart,
            &rule,
            &device,
            &InputStart::default(),
            Vec::new(),
            LogicConfig {
                judge: eval::JudgeAssist::Off,
                ln_mode: bms_model::LnMode::Ln,
                inputs: 0,
                effects: 16,
            },
            Vec::new(),
        )
        .unwrap();
        let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
        let noted = Arc::clone(&seen);
        let make: MakeScreen =
            Box::new(move |_| Ok(Box::new(PlayTurning(Arc::clone(&noted))) as Box<dyn Screen>));
        let clock = QpcClock::start();
        let shared_chart = Arc::new(chart.clone());
        let link = spawn(
            make,
            Some(Arc::clone(&shared_chart)),
            None,
            clock,
            view(),
            measure(clock),
            Box::new(NoFrames),
        )
        .unwrap();
        link.play_state(game::PlayState {
            number: 1,
            origin: clock.now(),
        });
        let notes = vec![game::ScratchNote {
            time: TimeUs(150_000),
            kind: game::ScratchNoteKind::Tap,
        }];
        let ready = link.prepare_attempt(
            attempt(&shared_chart, None).with_scratch_notes(notes),
            || false,
        );
        assert_eq!(ready.unwrap(), Preparation::Ready);
        link.commit_attempt().unwrap();
        link.send(RenderMsg::Play {
            state_origin: TimeUs(0),
            side,
            measure: play_measure(TimeUs(clock.now().0 + 100_000)),
        });
        assert!(wait_until(|| seen
            .lock()
            .unwrap()
            .last()
            .is_some_and(|f| f.1.0 > 400_000)));
        let _ = link.finish(clock.now());
        link.exit();
        let f = seen.lock().unwrap().clone();
        assert_eq!(f[0].0, 0, "the first READY frame adds 0");
        assert!(f[0].1.0 < 0, "the first frame is READY's");
        let mut rates = Vec::new();
        for k in 1..f.len() - 1 {
            let turned = i64::from(f[k + 1].0 - f[k].0).rem_euclid(2_160_000);
            let dt = f[k].1.0 - f[k - 1].1.0;
            if dt > 0 {
                rates.push((f[k].1, turned as f64 / dt as f64));
            }
        }
        let mut pressed = 0;
        for (now, r) in &rates {
            let expected = if (150_000..230_000).contains(&now.0) {
                pressed += 1;
                3.0
            } else {
                1.0
            };
            assert!((r - expected).abs() < 1e-9, "rate {r} at {now:?}");
        }
        assert!(pressed > 0, "no frame while the tap was pressed");
    }

    #[test]
    fn a_practice_retry_resumes_the_turntable_for_the_next_round() {
        let chart = ChartBuilder::new(120_000)
            .tap(Lane::new(1).unwrap(), TimeUs(60_000_000))
            .build()
            .unwrap();
        let (rule, device) = (rules::tapestry(), DeviceProfile::default());
        let side = || {
            Logic::<SourceReader>::new(
                &chart,
                &rule,
                &device,
                &InputStart::default(),
                Vec::new(),
                LogicConfig {
                    judge: eval::JudgeAssist::Off,
                    ln_mode: bms_model::LnMode::Ln,
                    inputs: 0,
                    effects: 16,
                },
                Vec::new(),
            )
            .unwrap()
            .1
        };
        let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
        let noted = Arc::clone(&seen);
        let make: MakeScreen =
            Box::new(move |_| Ok(Box::new(PlayTurning(Arc::clone(&noted))) as Box<dyn Screen>));
        let clock = QpcClock::start();
        let shared_chart = Arc::new(chart.clone());
        let link = spawn(
            make,
            Some(Arc::clone(&shared_chart)),
            None,
            clock,
            view(),
            measure(clock),
            Box::new(NoFrames),
        )
        .unwrap();
        link.play_state(game::PlayState {
            number: 1,
            origin: clock.now(),
        });
        let play = |link: &super::RenderLink| {
            let ready = link.prepare_attempt(attempt(&shared_chart, None), || false);
            assert_eq!(ready.unwrap(), Preparation::Ready);
            link.commit_attempt().unwrap();
            link.send(RenderMsg::Play {
                state_origin: TimeUs(0),
                side: side(),
                measure: play_measure(TimeUs(clock.now().0 + 50_000)),
            });
        };
        play(&link);
        assert!(wait_until(|| seen
            .lock()
            .unwrap()
            .last()
            .is_some_and(|f| f.1.0 > 200_000)));
        link.turntable(1, true);
        assert!(link.fence(Duration::from_secs(5)));
        let paused_at = seen.lock().unwrap().len();
        std::thread::sleep(Duration::from_millis(100));
        link.turntable(1, false);
        assert!(link.fence(Duration::from_secs(5)));
        std::thread::sleep(Duration::from_millis(100));
        let _ = link.finish(clock.now());
        let round2 = seen.lock().unwrap().len();
        let held = seen.lock().unwrap()[paused_at].0;
        assert!(
            seen.lock().unwrap()[paused_at..round2]
                .iter()
                .all(|f| f.0 == held),
            "frames between the pause and the next round's preparation"
        );
        play(&link);
        assert!(wait_until(|| seen.lock().unwrap().len() > round2 + 1
            && seen.lock().unwrap().last().is_some_and(|f| f.1.0 > 100_000)));
        let _ = link.finish(clock.now());
        link.exit();
        let f = seen.lock().unwrap().clone();
        let next = &f[round2..];
        assert_eq!(next[0].0, held, "the next round's first frame adds 0");
        let last = next[next.len() - 1];
        let turned = i64::from(last.0 - held).rem_euclid(2_160_000);
        assert!(
            turned > 50_000,
            "the next round's frames turn on: {turned} units by {:?}",
            last.1
        );
    }

    fn clocked() -> (
        super::RenderLink,
        QpcClock,
        Arc<std::sync::Mutex<Vec<Clocked>>>,
    ) {
        let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
        let noted = Arc::clone(&seen);
        let make: MakeScreen =
            Box::new(move |_| Ok(Box::new(ClockedLoading(Arc::clone(&noted))) as Box<dyn Screen>));
        let clock = QpcClock::start();
        let link = spawn(
            make,
            None,
            None,
            clock,
            view(),
            measure(clock),
            Box::new(NoFrames),
        )
        .unwrap();
        (link, clock, seen)
    }

    #[test]
    fn a_paused_loading_lifetime_resumes_where_it_was() {
        let (link, clock, seen) = clocked();
        let count = || seen.lock().unwrap().len();
        link.loading().show(one_line("L"));
        assert!(wait_until(|| count() >= 2));
        let (lifetime, since, _, _) = seen.lock().unwrap()[0].clone();
        link.pause_loading().unwrap();
        let paused = count();
        link.loading().show(one_line("M"));
        std::thread::sleep(Duration::from_millis(150));
        assert_eq!(count(), paused, "a loading frame while paused");
        let resumed = clock.now();
        link.resume_loading();
        assert!(wait_until(|| count() > paused));
        link.end_loading().unwrap();
        link.exit();
        let seen = seen.lock().unwrap();
        for (l, s, now, line) in &seen[paused..] {
            assert_eq!((*l, *s), (lifetime, since), "the lifetime started over");
            assert!(*now >= resumed, "the loading clock went back");
            assert_eq!(line, "M", "the lines reported while paused were lost");
        }
    }

    #[test]
    fn a_gated_opening_held_returns_to_its_loading_state() {
        let (link, clock, seen) = clocked();
        let controls = Arc::new(crate::controls::Controls::new(clock));
        let (_hook, input) = crate::input_side::link(
            controls,
            crate::input_side::Mode::Clock,
            input::Waker::new().unwrap(),
        );
        let (mut tap, _rx) = input::adjustment_queue(input::AdjustmentBindings {
            controls: vec![(input::TapControl::Key(eval::ControlId(0x10)), 0)],
            latched: 1,
            ..input::AdjustmentBindings::default()
        })
        .unwrap();
        tap.set_active(true);
        let mut gate = crate::start_gate::PlayerGate::install(&input, tap);
        let count = || seen.lock().unwrap().len();
        link.loading().show(one_line("L"));
        assert!(wait_until(|| count() >= 2));
        let (lifetime, since, _, _) = seen.lock().unwrap()[0].clone();
        gate.end_loading(&link, true).unwrap();
        let paused = count();
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(count(), paused, "a loading frame before the opening");
        let resumed = clock.now();
        gate.defer(&link);
        assert!(wait_until(|| count() > paused));
        gate.end_loading(&link, false).unwrap();
        let again = count();
        gate.end_paused_loading(&link);
        gate.defer(&link);
        std::thread::sleep(Duration::from_millis(100));
        link.exit();
        let seen = seen.lock().unwrap();
        assert_eq!(seen.len(), again, "a loading frame after the opening");
        for (l, s, now, _) in &seen[paused..] {
            assert_eq!((*l, *s), (lifetime, since), "the lifetime started over");
            assert!(*now >= resumed, "the loading clock went back");
        }
    }

    #[test]
    fn no_loading_frame_resumes_without_its_lifetime() {
        let (link, _, seen) = clocked();
        link.pause_loading().unwrap();
        link.resume_loading();
        std::thread::sleep(Duration::from_millis(100));
        assert!(
            seen.lock().unwrap().is_empty(),
            "a loading frame of nothing"
        );
        link.loading().show(one_line("L"));
        assert!(wait_until(|| !seen.lock().unwrap().is_empty()));
        link.pause_loading().unwrap();
        let paused = seen.lock().unwrap().len();
        link.clear_loading();
        link.resume_loading();
        std::thread::sleep(Duration::from_millis(100));
        link.exit();
        assert_eq!(
            seen.lock().unwrap().len(),
            paused,
            "an ended lifetime resumed"
        );
    }

    #[test]
    fn an_unconfirmed_end_of_loading_is_an_error() {
        let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
        let stall = Arc::new(AtomicBool::new(false));
        let stalled = Arc::new(AtomicBool::new(false));
        let (noted, held, at) = (Arc::clone(&seen), Arc::clone(&stall), Arc::clone(&stalled));
        let make: MakeScreen = Box::new(move |_| {
            Ok(Box::new(StalledMenus {
                stall: Arc::clone(&held),
                stalled: Arc::clone(&at),
                seen: Arc::clone(&noted),
                answer: Arc::default(),
            }) as Box<dyn Screen>)
        });
        let clock = QpcClock::start();
        let mut link = spawn(
            make,
            None,
            None,
            clock,
            view(),
            measure(clock),
            Box::new(NoFrames),
        )
        .unwrap();
        link.set_timeouts(Duration::from_millis(200), Duration::from_secs(5));
        link.loading().show(one_line("L"));
        assert!(wait_until(|| !seen.lock().unwrap().is_empty()));
        stall.store(true, Ordering::Release);
        assert!(wait_until(|| stalled.load(Ordering::Acquire)));
        assert!(matches!(link.end_loading(), Err(ScreenError::NoAnswer)));
        stall.store(false, Ordering::Release);
        link.send(RenderMsg::Exit);
        assert!(wait_until(
            || link.ended.try_recv() == Err(std::sync::mpsc::TryRecvError::Disconnected)
        ));
        assert!(matches!(link.end_loading(), Err(ScreenError::Ended)));
    }

    #[test]
    fn a_cancelled_loads_signal_leaves_the_next_loads_lines() {
        let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
        let stall = Arc::new(AtomicBool::new(false));
        let stalled = Arc::new(AtomicBool::new(false));
        let (noted, held, at) = (Arc::clone(&seen), Arc::clone(&stall), Arc::clone(&stalled));
        let make: MakeScreen = Box::new(move |_| {
            Ok(Box::new(StalledMenus {
                stall: Arc::clone(&held),
                stalled: Arc::clone(&at),
                seen: Arc::clone(&noted),
                answer: Arc::default(),
            }) as Box<dyn Screen>)
        });
        let clock = QpcClock::start();
        let link = spawn(
            make,
            None,
            None,
            clock,
            view(),
            measure(clock),
            Box::new(NoFrames),
        )
        .unwrap();
        link.send(RenderMsg::Menu(Box::new(one_line("select"))));
        assert!(wait_until(|| !seen.lock().unwrap().is_empty()));
        stall.store(true, Ordering::Release);
        assert!(wait_until(|| stalled.load(Ordering::Acquire)));
        link.loading().show(one_line("A"));
        link.clear_loading();
        link.send(RenderMsg::Menu(Box::new(one_line("select"))));
        link.loading().show(one_line("B"));
        stall.store(false, Ordering::Release);
        let chart = Arc::new(ChartBuilder::new(120_000).build().unwrap());
        link.load(chart, None).unwrap();
        std::thread::sleep(Duration::from_millis(100));
        link.exit();
        let seen = seen.lock().unwrap().clone();
        let lines: Vec<&str> = seen.iter().map(|(l, _)| l.as_str()).collect();
        assert!(!lines.contains(&"A"), "{lines:?}");
        let last_select = lines.iter().rposition(|l| *l == "select").unwrap();
        assert!(
            lines[last_select..].contains(&"B"),
            "B not drawn after the select page: {lines:?}"
        );
        assert_eq!(lines.last(), Some(&"B"), "{lines:?}");
    }

    struct NoCharts {
        id: u32,
        seen: Arc<std::sync::Mutex<Vec<u32>>>,
    }

    impl Screen for NoCharts {
        fn load(
            &mut self,
            _chart: &Chart,
            _section: Option<&eval::Section>,
        ) -> Result<(), RenderError> {
            Err(RenderError::Skin(SkinError {
                reason: "no lanes".to_owned(),
            }))
        }
        fn wait(&self) -> bool {
            true
        }
        fn paced(&self) -> bool {
            false
        }
        fn build(&mut self, _f: &FrameInput<'_>) -> Result<(), skin_model::BuildError> {
            Ok(())
        }
        fn draw(&mut self) -> Result<FrameTiming, RenderError> {
            Ok(timing(true))
        }
        fn text(&mut self, _lines: &[&str]) -> Result<bool, RenderError> {
            Ok(true)
        }
        fn menu(
            &mut self,
            _page: &crate::menu_screen::MenuPage,
            _changed: bool,
        ) -> Result<FrameTiming, RenderError> {
            self.seen.lock().unwrap().push(self.id);
            Ok(timing(true))
        }
        #[cfg(feature = "dev-tools")]
        fn read_back(&self) -> Option<(u32, u32, Vec<u8>)> {
            None
        }
    }

    struct Splashes {
        splashes: Arc<AtomicU32>,
        menus: Arc<AtomicU32>,
        last: Arc<std::sync::Mutex<(u8, String)>>,
        holds: bool,
    }

    impl Screen for Splashes {
        fn load(
            &mut self,
            _chart: &Chart,
            _section: Option<&eval::Section>,
        ) -> Result<(), RenderError> {
            Ok(())
        }
        fn wait(&self) -> bool {
            true
        }
        fn paced(&self) -> bool {
            false
        }
        fn build(&mut self, _f: &FrameInput<'_>) -> Result<(), skin_model::BuildError> {
            Ok(())
        }
        fn draw(&mut self) -> Result<FrameTiming, RenderError> {
            Ok(timing(true))
        }
        fn text(&mut self, _lines: &[&str]) -> Result<bool, RenderError> {
            Ok(true)
        }
        fn launch_holds(&self) -> bool {
            self.holds
        }
        fn splash(
            &mut self,
            alpha: u8,
            step: &str,
        ) -> Option<Result<render::FrameOutcome, RenderError>> {
            *self.last.lock().unwrap() = (alpha, step.to_owned());
            self.splashes.fetch_add(1, Ordering::SeqCst);
            Some(Ok(render::FrameOutcome::Shown))
        }
        fn menu(
            &mut self,
            _page: &crate::menu_screen::MenuPage,
            _changed: bool,
        ) -> Result<FrameTiming, RenderError> {
            self.menus.fetch_add(1, Ordering::SeqCst);
            Ok(timing(true))
        }
        #[cfg(feature = "dev-tools")]
        fn read_back(&self) -> Option<(u32, u32, Vec<u8>)> {
            None
        }
    }

    #[test]
    fn the_splash_shows_out_its_time_then_the_first_page() {
        let (splashes, menus) = (Arc::new(AtomicU32::new(0)), Arc::new(AtomicU32::new(0)));
        let (s, m) = (Arc::clone(&splashes), Arc::clone(&menus));
        let make: MakeScreen = Box::new(move |_| {
            Ok(Box::new(Splashes {
                splashes: Arc::clone(&s),
                menus: Arc::clone(&m),
                last: Arc::default(),
                holds: true,
            }) as Box<dyn Screen>)
        });
        let clock = QpcClock::start();
        let link = spawn(
            make,
            None,
            None,
            clock,
            view(),
            measure(clock),
            Box::new(NoFrames),
        )
        .unwrap();
        let spawned = Instant::now();
        assert!(wait_until(|| splashes.load(Ordering::SeqCst) >= 2));
        link.send(RenderMsg::Menu(Box::default()));
        assert!(wait_until(|| menus.load(Ordering::SeqCst) >= 1));
        assert!(spawned.elapsed() >= crate::menu_screen::SPLASH);
        let drawn = splashes.load(Ordering::SeqCst);
        assert!(wait_until(|| menus.load(Ordering::SeqCst) >= 3));
        link.exit();
        assert_eq!(splashes.load(Ordering::SeqCst), drawn);
    }

    #[test]
    fn the_launch_screen_holds_until_a_page_follows_then_fades() {
        let holds = true;
        let (splashes, menus) = (Arc::new(AtomicU32::new(0)), Arc::new(AtomicU32::new(0)));
        let last = Arc::new(std::sync::Mutex::new((0_u8, String::new())));
        let (s, m, l) = (Arc::clone(&splashes), Arc::clone(&menus), Arc::clone(&last));
        let make: MakeScreen = Box::new(move |_| {
            Ok(Box::new(Splashes {
                splashes: Arc::clone(&s),
                menus: Arc::clone(&m),
                last: Arc::clone(&l),
                holds,
            }) as Box<dyn Screen>)
        });
        let clock = QpcClock::start();
        let link = spawn(
            make,
            None,
            None,
            clock,
            view(),
            measure(clock),
            Box::new(NoFrames),
        )
        .unwrap();
        let ms = Duration::from_millis;
        let alpha_at = |elapsed| {
            link.set_launch_elapsed(Some(elapsed));
            let drawn = splashes.load(Ordering::SeqCst);
            assert!(wait_until(|| splashes.load(Ordering::SeqCst) >= drawn + 2));
            last.lock().unwrap().0
        };
        assert_eq!(alpha_at(ms(5_000)), 255);
        assert_eq!(alpha_at(ms(60_000)), 255);
        assert_eq!(menus.load(Ordering::SeqCst), 0);
        link.send(RenderMsg::Menu(Box::default()));
        assert!(link.fence(super::hook_bound()));
        assert_eq!(alpha_at(ms(60_150)), 127);
        assert_eq!(menus.load(Ordering::SeqCst), 0);
        link.set_launch_elapsed(Some(ms(60_300)));
        assert!(wait_until(|| menus.load(Ordering::SeqCst) >= 1));
        let drawn = splashes.load(Ordering::SeqCst);
        let shown = menus.load(Ordering::SeqCst);
        assert!(wait_until(|| menus.load(Ordering::SeqCst) >= shown + 2));
        link.exit();
        assert_eq!(splashes.load(Ordering::SeqCst), drawn);
    }

    #[test]
    fn a_launch_screen_that_does_not_hold_gives_a_late_page_at_once() {
        let (splashes, menus) = (Arc::new(AtomicU32::new(0)), Arc::new(AtomicU32::new(0)));
        let (s, m) = (Arc::clone(&splashes), Arc::clone(&menus));
        let make: MakeScreen = Box::new(move |_| {
            Ok(Box::new(Splashes {
                splashes: Arc::clone(&s),
                menus: Arc::clone(&m),
                last: Arc::default(),
                holds: false,
            }) as Box<dyn Screen>)
        });
        let clock = QpcClock::start();
        let link = spawn(
            make,
            None,
            None,
            clock,
            view(),
            measure(clock),
            Box::new(NoFrames),
        )
        .unwrap();
        assert!(link.launch_ended().is_some());
        link.set_launch_elapsed(Some(Duration::from_secs(5)));
        let drawn = splashes.load(Ordering::SeqCst);
        assert!(wait_until(|| splashes.load(Ordering::SeqCst) >= drawn + 2));
        link.send(RenderMsg::Menu(Box::default()));
        assert!(wait_until(|| menus.load(Ordering::SeqCst) >= 1));
        let drawn = splashes.load(Ordering::SeqCst);
        let shown = menus.load(Ordering::SeqCst);
        assert!(wait_until(|| menus.load(Ordering::SeqCst) >= shown + 2));
        link.exit();
        assert_eq!(splashes.load(Ordering::SeqCst), drawn);
    }

    #[test]
    fn the_launch_screen_draws_the_newest_step() {
        let splashes = Arc::new(AtomicU32::new(0));
        let last = Arc::new(std::sync::Mutex::new((0_u8, String::new())));
        let (s, l) = (Arc::clone(&splashes), Arc::clone(&last));
        let make: MakeScreen = Box::new(move |_| {
            Ok(Box::new(Splashes {
                splashes: Arc::clone(&s),
                menus: Arc::new(AtomicU32::new(0)),
                last: Arc::clone(&l),
                holds: true,
            }) as Box<dyn Screen>)
        });
        let clock = QpcClock::start();
        let link = spawn(
            make,
            None,
            None,
            clock,
            view(),
            measure(clock),
            Box::new(NoFrames),
        )
        .unwrap();
        assert!(wait_until(|| splashes.load(Ordering::SeqCst) >= 1));
        assert_eq!(last.lock().unwrap().1, "");
        for step in ["one (1/2)", "two (2/2)", "last"] {
            link.launch_step(step);
            assert!(wait_until(|| last.lock().unwrap().1 == step), "{step}");
        }
        link.launch_step("a");
        link.launch_step("b");
        assert!(wait_until(|| last.lock().unwrap().1 == "b"));
        link.exit();
    }

    #[test]
    fn a_preparation_keeps_the_splash_drawn() {
        for prepare_first in [true, false] {
            let splashes = Arc::new(AtomicU32::new(0));
            let s = Arc::clone(&splashes);
            let make: MakeScreen = Box::new(move |_| {
                Ok(Box::new(Splashes {
                    splashes: Arc::clone(&s),
                    menus: Arc::new(AtomicU32::new(0)),
                    last: Arc::default(),
                    holds: false,
                }) as Box<dyn Screen>)
            });
            let clock = QpcClock::start();
            let link = spawn(
                make,
                None,
                None,
                clock,
                view(),
                measure(clock),
                Box::new(NoFrames),
            )
            .unwrap();
            if !prepare_first {
                assert!(wait_until(|| splashes.load(Ordering::SeqCst) >= 1));
            }
            assert!(link.prepare().is_ok());
            let drawn = splashes.load(Ordering::SeqCst);
            assert!(
                wait_until(|| splashes.load(Ordering::SeqCst) >= drawn + 2),
                "prepare first: {prepare_first}"
            );
            link.exit();
        }
    }

    struct Sections(Arc<std::sync::Mutex<Vec<Option<eval::Section>>>>);

    impl Screen for Sections {
        fn load(
            &mut self,
            _chart: &Chart,
            section: Option<&eval::Section>,
        ) -> Result<(), RenderError> {
            self.0.lock().unwrap().push(section.cloned());
            Ok(())
        }
        fn wait(&self) -> bool {
            true
        }
        fn paced(&self) -> bool {
            false
        }
        fn build(&mut self, _f: &FrameInput<'_>) -> Result<(), skin_model::BuildError> {
            Ok(())
        }
        fn draw(&mut self) -> Result<FrameTiming, RenderError> {
            Ok(timing(true))
        }
        fn text(&mut self, _lines: &[&str]) -> Result<bool, RenderError> {
            Ok(true)
        }
        fn menu(
            &mut self,
            _page: &crate::menu_screen::MenuPage,
            _changed: bool,
        ) -> Result<FrameTiming, RenderError> {
            Ok(timing(true))
        }
        #[cfg(feature = "dev-tools")]
        fn read_back(&self) -> Option<(u32, u32, Vec<u8>)> {
            None
        }
    }

    #[test]
    fn each_attempt_prepares_with_its_own_section() {
        let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
        let noted = Arc::clone(&seen);
        let make: MakeScreen =
            Box::new(move |_| Ok(Box::new(Sections(Arc::clone(&noted))) as Box<dyn Screen>));
        let section = |s: i64| eval::Section {
            start: TimeUs(s),
            end: TimeUs(s + 1_000_000),
            lead_in: TimeUs(2_000_000),
            initial_gauges: Vec::new(),
        };
        let chart = Arc::new(ChartBuilder::new(120_000).build().unwrap());
        let clock = QpcClock::start();
        let link = spawn(
            make,
            Some(Arc::clone(&chart)),
            Some(section(1)),
            clock,
            view(),
            measure(clock),
            Box::new(NoFrames),
        )
        .unwrap();
        link.load(Arc::clone(&chart), Some(section(2))).unwrap();
        link.prepare().unwrap();
        let ready = link.prepare_attempt(attempt(&chart, Some(&section(3))), || false);
        assert_eq!(ready.unwrap(), Preparation::Ready);
        link.prepare().unwrap();
        let ready = link.prepare_attempt(attempt(&chart, None), || false);
        assert_eq!(ready.unwrap(), Preparation::Ready);
        assert_eq!(
            *seen.lock().unwrap(),
            [Some(section(1)), Some(section(2)), Some(section(3)), None]
        );
        link.exit();
    }

    fn attempt(chart: &Chart, section: Option<&eval::Section>) -> AttemptContext {
        preset_attempt(chart, &rules::tapestry(), section, "")
    }

    /// WARP builds the cap's 256 Mi texels on the CPU, which takes past
    /// [`LOAD_TIMEOUT`] on a loaded machine.
    #[cfg(feature = "dev-tools")]
    const ATLAS_CAP_ANSWER: Duration = Duration::from_secs(180);

    pub(crate) fn spawn_empty(make: MakeScreen) -> super::RenderLink {
        spawn_empty_on(make, QpcClock::start())
    }

    pub(crate) fn spawn_empty_on(make: MakeScreen, clock: QpcClock) -> super::RenderLink {
        spawn_on_with(make, clock, Box::new(NoFrames))
    }

    pub(crate) fn spawn_on_with(
        make: MakeScreen,
        clock: QpcClock,
        frames: Box<dyn super::FrameSink>,
    ) -> super::RenderLink {
        spawn(make, None, None, clock, view(), measure(clock), frames).unwrap()
    }

    struct Refusing {
        id: u32,
        lost: Arc<AtomicBool>,
        seen: Arc<std::sync::Mutex<Vec<u32>>>,
    }

    impl Screen for Refusing {
        fn load(
            &mut self,
            _chart: &Chart,
            section: Option<&eval::Section>,
        ) -> Result<(), RenderError> {
            if section.is_some() {
                Err(RenderError::Skin(SkinError {
                    reason: "no section".to_owned(),
                }))
            } else if self.lost.load(Ordering::Acquire) {
                Err(RenderError::SurfaceLost)
            } else {
                Ok(())
            }
        }
        fn wait(&self) -> bool {
            true
        }
        fn paced(&self) -> bool {
            false
        }
        fn build(&mut self, _f: &FrameInput<'_>) -> Result<(), skin_model::BuildError> {
            Ok(())
        }
        fn draw(&mut self) -> Result<FrameTiming, RenderError> {
            Ok(timing(true))
        }
        fn text(&mut self, _lines: &[&str]) -> Result<bool, RenderError> {
            Ok(true)
        }
        fn menu(
            &mut self,
            _page: &crate::menu_screen::MenuPage,
            _changed: bool,
        ) -> Result<FrameTiming, RenderError> {
            self.seen.lock().unwrap().push(self.id);
            Ok(timing(true))
        }
        #[cfg(feature = "dev-tools")]
        fn read_back(&self) -> Option<(u32, u32, Vec<u8>)> {
            None
        }
    }

    #[test]
    fn a_refused_attempt_keeps_the_screen_and_reports_no_failure() {
        let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
        let lost = Arc::new(AtomicBool::new(false));
        let builds = Arc::new(AtomicU32::new(0));
        let (made, noted, gone) = (Arc::clone(&builds), Arc::clone(&seen), Arc::clone(&lost));
        let make: MakeScreen = Box::new(move |_| {
            let id = made.fetch_add(1, Ordering::SeqCst) + 1;
            Ok(Box::new(Refusing {
                id,
                lost: Arc::clone(&gone),
                seen: Arc::clone(&noted),
            }) as Box<dyn Screen>)
        });
        let link = spawn_empty(make);
        let chart = Arc::new(ChartBuilder::new(120_000).build().unwrap());
        link.load(Arc::clone(&chart), None).unwrap();
        let round = eval::Section {
            start: TimeUs(0),
            end: TimeUs(1_000_000),
            lead_in: TimeUs(2_000_000),
            initial_gauges: Vec::new(),
        };
        let refused = link.prepare_attempt(attempt(&chart, Some(&round)), || false);
        assert_eq!(
            refused.unwrap(),
            Preparation::Refused(game::PreparationRefusal {
                location: None,
                reason: "no section".to_owned(),
            })
        );
        assert!(!link.failed(), "a refusal reported a failure");
        link.send(RenderMsg::Menu(Box::default()));
        assert!(wait_until(|| seen.lock().unwrap().len() >= 3));
        assert!(!link.failed());
        assert_eq!(
            builds.load(Ordering::SeqCst),
            1,
            "the screen was built again"
        );
        assert!(seen.lock().unwrap().iter().all(|id| *id == 1));
        let ready = link.prepare_attempt(attempt(&chart, None), || false);
        assert_eq!(ready.unwrap(), Preparation::Ready);

        lost.store(true, Ordering::Release);
        let failed = link.prepare_attempt(attempt(&chart, None), || false);
        assert!(
            matches!(failed, Err(ScreenError::Render(RenderError::SurfaceLost))),
            "{failed:?}"
        );
        lost.store(false, Ordering::Release);
        link.prepare().unwrap();
        assert_eq!(builds.load(Ordering::SeqCst), 2);
        link.exit();
    }

    #[cfg(feature = "dev-tools")]
    #[test]
    fn a_specialization_past_the_shared_texels_is_refused() {
        use crate::render_decl::{Look, atlas_cap_bundle, solid_bundle};
        const TINY: u64 = 256 * 256 * 2;
        let r = crate::render_common::offscreen(1_920, 1_080);
        let big = atlas_cap_bundle(&r, [0, 0, 255, 255]);
        let (result, play) = (
            solid_bundle(&r, &Look::left([255, 0, 0, 255]), [16, 16]),
            solid_bundle(&r, &Look::left([0, 255, 0, 255]), [16, 16]),
        );
        drop(r);
        assert_eq!(result.atlas_texels(), TINY);
        let stated = Arc::clone(&result);
        let make: MakeScreen = Box::new(move |_| {
            let mut renderer = render::Renderer::new(
                render::Target::Offscreen {
                    width: 1_920,
                    height: 1_080,
                },
                render::AdapterChoice::Warp,
            )?;
            renderer.state_charge(
                &stated,
                render::SHARED_TEXELS - skin_model::MAX_ATLAS_TEXELS + TINY,
            );
            Ok(Box::new(crate::menu_screen::MenuScreen::new(renderer, None)) as Box<dyn Screen>)
        });
        let mut link = spawn_empty(make);
        link.set_timeouts(ATLAS_CAP_ANSWER, Duration::from_secs(10));
        let chart = Arc::new(ChartBuilder::new(120_000).build().unwrap());
        link.load(Arc::clone(&chart), None).unwrap();
        assert_eq!(
            link.select(ScreenKind::Selection, Some(result))
                .wait()
                .unwrap(),
            Preparation::Ready
        );
        assert_eq!(
            link.pend(ScreenKind::Play).wait().unwrap(),
            Preparation::Ready
        );
        let answer = specialized(&link, &chart, &big).unwrap();
        let Preparation::Refused(why) = answer else {
            panic!("{answer:?}");
        };
        let needed = render::SHARED_TEXELS + 256 * 256 * 2;
        assert_eq!(
            why.reason,
            format!(
                "the {} skin needs {needed} texels with the other screens' skins, past {}",
                ScreenKind::Play,
                render::SHARED_TEXELS
            )
        );
        assert!(!link.failed());
        assert_eq!(
            specialized(&link, &chart, &play).unwrap(),
            Preparation::Ready
        );
        link.commit_attempt().unwrap();
        link.exit();
    }

    #[cfg(feature = "dev-tools")]
    #[test]
    fn a_specialization_kept_out_by_the_result_alone_releases_it() {
        use crate::render_decl::{Look, atlas_cap_bundle, solid_bundle};
        const TINY: u64 = 256 * 256 * 2;
        let r = crate::render_common::offscreen(1_920, 1_080);
        let big = atlas_cap_bundle(&r, [0, 0, 255, 255]);
        let result = solid_bundle(&r, &Look::left([255, 0, 0, 255]), [16, 16]);
        drop(r);
        assert_eq!(result.atlas_texels(), TINY);
        let stated = Arc::clone(&result);
        let make: MakeScreen = Box::new(move |_| {
            let mut renderer = render::Renderer::new(
                render::Target::Offscreen {
                    width: 1_920,
                    height: 1_080,
                },
                render::AdapterChoice::Warp,
            )?;
            renderer.state_charge(
                &stated,
                render::SHARED_TEXELS - skin_model::MAX_ATLAS_TEXELS + TINY,
            );
            Ok(Box::new(crate::menu_screen::MenuScreen::new(renderer, None)) as Box<dyn Screen>)
        });
        let mut link = spawn_empty(make);
        link.set_timeouts(ATLAS_CAP_ANSWER, Duration::from_secs(10));
        let chart = Arc::new(ChartBuilder::new(120_000).build().unwrap());
        link.load(Arc::clone(&chart), None).unwrap();
        let id = result.atlas_id();
        assert_eq!(
            link.select(ScreenKind::Result, Some(result))
                .wait()
                .unwrap(),
            Preparation::Ready
        );
        assert_eq!(link.result_status().installed, Some(id));
        assert_eq!(
            link.pend(ScreenKind::Play).wait().unwrap(),
            Preparation::Ready
        );
        assert_eq!(
            specialized(&link, &chart, &big).unwrap(),
            Preparation::Ready
        );
        assert!(!link.failed());
        let status = link.result_status();
        assert_eq!(status.installed, None);
        assert!(!status.retained.contains(&id), "{status:?}");
        link.commit_attempt().unwrap();
        link.exit();
    }

    #[cfg(feature = "dev-tools")]
    #[test]
    fn creation_poll_alloc() {
        use crate::alloc_count::this_thread;
        use crate::render_common::{GAUGES, attempt, context, offscreen};
        use crate::render_decl::{Look, solid_bundle};
        let _warp = crate::warp_turn::take();
        let mut r = offscreen(1_920, 1_080);
        let fake = r.use_fake_residency();
        let b = solid_bundle(&r, &Look::left([255, 0, 0, 255]), [16, 16]);
        let chart = ChartBuilder::new(120_000).build().unwrap();
        let ctx = context(&GAUGES, false);
        assert_eq!(
            r.stage_stepped(&b, &attempt(&r, &chart, &ctx), 1).unwrap(),
            None
        );
        assert!(r.creating());
        assert!(!r.poll_creations_now(), "warm");

        let control = this_thread();
        drop(std::hint::black_box(vec![1_u8; 8]));
        assert!(this_thread() > control, "the allocation was not counted");
        let start = this_thread();
        for _ in 0..16 {
            std::hint::black_box(r.poll_creations_now());
        }
        let allocs = this_thread() - start;
        assert_eq!(allocs, 0, "the poll allocated");
        assert!(r.creating(), "still in flight");
        fake.complete(1);
        assert!(r.stage_stepped(&b, &attempt(&r, &chart, &ctx), 1).is_ok());
    }

    #[cfg(feature = "dev-tools")]
    #[test]
    fn a_refused_shared_admission_alloc() {
        use crate::alloc_count::this_thread;
        use crate::render_common::{GAUGES, attempt, context, input, offscreen, view};
        use crate::render_decl::{Look, atlas_cap_bundle, solid_bundle};
        const TINY: u64 = 256 * 256 * 2;
        let _warp = crate::warp_turn::take();
        let mut r = offscreen(1_920, 1_080);
        let big = atlas_cap_bundle(&r, [0, 0, 255, 255]);
        let tiny = solid_bundle(&r, &Look::left([255, 0, 0, 255]), [16, 16]);
        assert_eq!(tiny.atlas_texels(), TINY);
        let chart = ChartBuilder::new(120_000).build().unwrap();
        let ctx = context(&GAUGES, false);
        let token = r.stage(&tiny, &attempt(&r, &chart, &ctx), 1).unwrap();
        r.commit(token).unwrap();
        r.state_charge(&tiny, render::SHARED_TEXELS - skin_model::MAX_ATLAS_TEXELS);
        let result = solid_bundle(&r, &Look::left([0, 255, 0, 255]), [16, 16]);
        let token = r.install(ScreenKind::Result, &result, 2).unwrap();
        r.commit(token).unwrap();
        crate::render_common::settle(&mut r);
        let drawn = |r: &mut render::Renderer| {
            let v = view(0, 0);
            let timing = r.frame(&input(&v, TimeUs(0), TimeUs(0), &[])).unwrap();
            assert!(timing.presented());
            let pixels = crate::render_common::read_back(r);
            (
                timing.sprites,
                crate::render_common::rgb_at(&pixels, 1_920, (480, 540)),
            )
        };
        let before = drawn(&mut r);
        assert!(before.0 > 0);
        assert_eq!(before.1, [255, 0, 0]);
        let generation = r.resource_generation();

        let control = this_thread();
        drop(std::hint::black_box(vec![1_u8; 8]));
        assert!(this_thread() > control, "the allocation was not counted");
        let start = this_thread();
        let answer = r.install(ScreenKind::Selection, &big, 3);
        let allocs = this_thread() - start;
        let e = answer.unwrap_err();
        assert!(
            matches!(
                e,
                RenderError::Admission {
                    kind: ScreenKind::Selection,
                    needed,
                    limit,
                } if needed == render::SHARED_TEXELS + TINY && limit == render::SHARED_TEXELS
            ),
            "{e:?}"
        );
        assert!(e.is_refusal());
        assert_eq!(allocs, 0, "the refused admission allocated");
        assert!(r.staged().is_none());
        assert!(Arc::ptr_eq(r.installed(ScreenKind::Play).unwrap(), &tiny));
        assert_eq!(r.resource_generation(), generation);
        assert_eq!(drawn(&mut r), before);
    }

    #[test]
    fn the_default_skins_refusal_keeps_the_screen() {
        let builds = Arc::new(AtomicU32::new(0));
        let made = Arc::clone(&builds);
        let make: MakeScreen = Box::new(move |_| {
            made.fetch_add(1, Ordering::SeqCst);
            let renderer = render::Renderer::new(
                render::Target::Offscreen {
                    width: 1_920,
                    height: 1_080,
                },
                render::AdapterChoice::Warp,
            )?;
            Ok(Box::new(crate::menu_screen::MenuScreen::new(renderer, None)) as Box<dyn Screen>)
        });
        let link = spawn_empty(make);
        let key = Lane::new(1).unwrap();
        let past = Arc::new(
            ChartBuilder::new(120_000)
                .tap(key, TimeUs(bms_model::DOMAIN + 1))
                .build()
                .unwrap(),
        );
        link.load(Arc::clone(&past), None).unwrap();
        let refused = link.prepare_attempt(attempt(&past, None), || false);
        let Ok(Preparation::Refused(why)) = refused else {
            panic!("{refused:?}");
        };
        assert!(
            why.reason.contains("outside the playhead's range"),
            "{why:?}"
        );
        assert!(!link.failed(), "a refusal reported a failure");
        let chart = Arc::new(
            ChartBuilder::new(120_000)
                .tap(key, TimeUs(2_000_000))
                .build()
                .unwrap(),
        );
        link.load(Arc::clone(&chart), None).unwrap();
        let ready = link.prepare_attempt(attempt(&chart, None), || false);
        assert_eq!(ready.unwrap(), Preparation::Ready);
        assert!(!link.failed());
        assert_eq!(
            builds.load(Ordering::SeqCst),
            1,
            "the screen was built again"
        );
        link.exit();
    }

    struct Held(Arc<AtomicBool>);

    impl Screen for Held {
        fn load(
            &mut self,
            _chart: &Chart,
            _section: Option<&eval::Section>,
        ) -> Result<(), RenderError> {
            while self.0.load(Ordering::Acquire) {
                std::thread::sleep(Duration::from_millis(1));
            }
            Ok(())
        }
        fn wait(&self) -> bool {
            true
        }
        fn paced(&self) -> bool {
            false
        }
        fn build(&mut self, _f: &FrameInput<'_>) -> Result<(), skin_model::BuildError> {
            Ok(())
        }
        fn draw(&mut self) -> Result<FrameTiming, RenderError> {
            Ok(timing(true))
        }
        fn text(&mut self, _lines: &[&str]) -> Result<bool, RenderError> {
            Ok(true)
        }
        #[cfg(feature = "dev-tools")]
        fn read_back(&self) -> Option<(u32, u32, Vec<u8>)> {
            None
        }
    }

    #[test]
    fn a_slow_attempt_stops_when_the_player_leaves_or_a_thread_fails() {
        let hold = Arc::new(AtomicBool::new(false));
        let held = Arc::clone(&hold);
        let make: MakeScreen =
            Box::new(move |_| Ok(Box::new(Held(Arc::clone(&held))) as Box<dyn Screen>));
        let link = spawn_empty(make);
        let chart = Arc::new(ChartBuilder::new(120_000).build().unwrap());
        link.load(Arc::clone(&chart), None).unwrap();
        for cause in ["leave", "input", "audio"] {
            hold.store(true, Ordering::Release);
            let started = Instant::now();
            let at = started + Duration::from_millis(100);
            let answer = link.prepare_attempt(attempt(&chart, None), || {
                let now = Instant::now() >= at;
                crate::play::preparation_stops(
                    false,
                    now && cause == "leave",
                    (now && cause == "input").then_some(game::InputWaitError::Gone),
                    (now && cause == "audio").then_some(audio::OutputError::DeviceLost),
                )
            });
            assert_eq!(answer.unwrap(), Preparation::Cancelled, "{cause}");
            assert!(
                started.elapsed() < Duration::from_secs(2),
                "{cause}: {:?}",
                started.elapsed()
            );
            hold.store(false, Ordering::Release);
        }
        link.exit();
    }

    #[test]
    fn the_end_of_loading_reports_a_screen_lost_after_the_preparation() {
        let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
        let noted = Arc::clone(&seen);
        let make: MakeScreen = Box::new(move |_| {
            Ok(Box::new(Menus {
                id: 1,
                frames: 0,
                seen: Arc::clone(&noted),
            }) as Box<dyn Screen>)
        });
        let link = spawn_empty(make);
        let chart = Arc::new(ChartBuilder::new(120_000).build().unwrap());
        link.load(Arc::clone(&chart), None).unwrap();
        let ready = link.prepare_attempt(attempt(&chart, None), || false);
        assert_eq!(ready.unwrap(), Preparation::Ready);
        link.loading().show(one_line("L"));
        assert!(wait_until(|| link.failed()));
        assert!(matches!(link.end_loading(), Err(ScreenError::Lost)));
        link.exit();
    }

    type Seen = (String, Option<LoadingUpdate>, skin_model::LoadState);

    type Typed = Arc<std::sync::Mutex<Vec<Seen>>>;

    struct TypedLoading {
        seen: Typed,
        fault: Fault,
    }

    #[derive(Clone, Default)]
    struct Fault {
        lost: Arc<AtomicBool>,
        stall: Arc<AtomicBool>,
    }

    impl TypedLoading {
        fn lost(&self) -> Result<(), RenderError> {
            if self.fault.lost.load(Ordering::Acquire) {
                Err(RenderError::SurfaceLost)
            } else {
                Ok(())
            }
        }
    }

    impl Screen for TypedLoading {
        fn load(
            &mut self,
            _chart: &Chart,
            _section: Option<&eval::Section>,
        ) -> Result<(), RenderError> {
            Ok(())
        }
        fn wait(&self) -> bool {
            if self.fault.stall.load(Ordering::Acquire) {
                std::thread::sleep(Duration::from_millis(2));
                return false;
            }
            true
        }
        fn paced(&self) -> bool {
            self.fault.stall.load(Ordering::Acquire)
        }
        fn device_lost(&self) -> bool {
            self.fault.lost.load(Ordering::Acquire)
        }
        fn build(&mut self, _f: &FrameInput<'_>) -> Result<(), skin_model::BuildError> {
            Ok(())
        }
        fn draw(&mut self) -> Result<FrameTiming, RenderError> {
            self.lost()?;
            Ok(timing(true))
        }
        fn text(&mut self, _lines: &[&str]) -> Result<bool, RenderError> {
            self.lost()?;
            Ok(true)
        }
        fn menu(
            &mut self,
            _page: &crate::menu_screen::MenuPage,
            _changed: bool,
        ) -> Result<FrameTiming, RenderError> {
            self.lost()?;
            Ok(timing(true))
        }
        fn loading(
            &mut self,
            page: &crate::menu_screen::MenuPage,
            update: Option<&LoadingUpdate>,
            _changed: bool,
            frame: &render::LoadingFrame<'_>,
        ) -> Result<Result<FrameTiming, skin_model::BuildError>, RenderError> {
            self.lost()?;
            let line = page
                .lines
                .first()
                .map_or_else(String::new, |l| l.text.clone());
            self.seen
                .lock()
                .unwrap()
                .push((line, update.cloned(), frame.load));
            Ok(Ok(timing(true)))
        }
        #[cfg(feature = "dev-tools")]
        fn read_back(&self) -> Option<(u32, u32, Vec<u8>)> {
            None
        }
    }

    fn held_loading() -> (super::RenderLink, Typed) {
        let (link, seen, _) = faulted_loading();
        (link, seen)
    }

    fn faulted_loading() -> (super::RenderLink, Typed, Fault) {
        let seen: Typed = Arc::new(std::sync::Mutex::new(Vec::new()));
        let fault = Fault::default();
        let (noted, made) = (Arc::clone(&seen), fault.clone());
        let make: MakeScreen = Box::new(move |_| {
            Ok(Box::new(TypedLoading {
                seen: Arc::clone(&noted),
                fault: made.clone(),
            }) as Box<dyn Screen>)
        });
        let link = spawn_empty(make);
        link.hold_loading_ack(true);
        (link, seen, fault)
    }

    #[test]
    fn the_minimum_counts_from_this_lifetimes_first_presented_frame() {
        let (link, _seen) = held_loading();
        link.begin_loading(&chosen("One"), None, None);
        let lifetime = link.loading_lifetime();
        link.loading()
            .report(LoadInput::Stage(Stage::Chart), Some(one_line("A")));
        assert!(wait_until(|| link.loading_ack_held()));
        assert_eq!(link.loading_ack(), None, "held: not acknowledged");
        let let_through = link.clock.now();
        link.pass_loading_ack();
        assert!(wait_until(|| link.loading_acked() == 1));
        let (acked, at) = link.loading_ack().unwrap();
        assert_eq!(acked, lifetime);
        assert!(at >= let_through, "{at:?} {let_through:?}");
        assert_eq!(link.loading_loadend(), None);
        assert_eq!(game::minimum_ends(at, link.loading_loadend()), at);
        link.loading()
            .report(LoadInput::Stage(Stage::Loudness), Some(one_line("B")));
        assert!(wait_until(|| link.loading_ack_held()));
        link.pass_loading_ack();
        assert!(wait_until(|| link.loading_acked() == 2));
        assert_eq!(link.loading_ack(), Some((lifetime, at)));
        link.hold_loading_ack(false);
        link.exit();
    }

    #[test]
    fn a_held_lifetime_is_drawn_from_its_reveal() {
        let (link, seen) = held_loading();
        link.begin_loading_held(&chosen("One"), None, None);
        let lifetime = link.loading_lifetime();
        let made = link.clock.now();
        link.loading()
            .report(LoadInput::Stage(Stage::Chart), Some(one_line("A")));
        while link.clock.now() == made {
            std::thread::yield_now();
        }
        let revealed = link.clock.now();
        link.reveal_loading();
        assert!(wait_until(|| link.loading_ack_held()));
        link.pass_loading_ack();
        assert!(wait_until(|| link.loading_acked() == 1));
        assert_eq!(link.loading_ack().map(|(l, _)| l), Some(lifetime));
        let frames = seen.lock().unwrap().clone();
        assert!(!frames.is_empty());
        for (_, update, _) in &frames {
            let origin = update.as_ref().map(|u| u.origin);
            assert!(
                origin.is_some_and(|o| o >= revealed),
                "{origin:?} {revealed:?}"
            );
        }
        link.hold_loading_ack(false);
        link.exit();
    }

    #[test]
    fn an_armed_reveal_draws_the_held_lifetime_at_its_deadline() {
        let (link, seen) = held_loading();
        link.show_decision(one_line("decision"), None);
        link.begin_loading_held(&chosen("One"), None, None);
        let lifetime = link.loading_lifetime();
        link.loading()
            .report(LoadInput::Stage(Stage::Chart), Some(one_line("A")));
        let at = TimeUs(link.clock.now().0 + 60_000_000);
        link.set_reveal_clock(Some(TimeUs(at.0 - 1)));
        link.arm_reveal(at, TimeUs(at.0 + 1_000_000));
        assert!(link.fence(Duration::from_secs(60)), "armed");
        std::thread::sleep(Duration::from_millis(100));
        assert!(link.fence(Duration::from_secs(60)));
        assert_eq!(
            link.shared.reveal.load(Ordering::Acquire),
            super::reveal::word(lifetime, super::reveal::ARMED),
            "revealed before its deadline"
        );
        assert!(seen.lock().unwrap().is_empty());
        link.set_reveal_clock(Some(at));
        assert!(wait_until(|| link.loading_ack_held()));
        link.pass_loading_ack();
        assert!(wait_until(|| link.loading_acked() == 1));
        assert_eq!(link.loading_ack().map(|(l, _)| l), Some(lifetime));
        let frames = seen.lock().unwrap().clone();
        assert!(!frames.is_empty());
        for (_, update, _) in &frames {
            let origin = update.as_ref().map(|u| u.origin);
            assert_eq!(origin, Some(at), "the first frame at the deadline");
        }
        assert_eq!(
            link.shared.reveal_eligible.load(Ordering::SeqCst),
            1,
            "revealed after its first pass at the deadline"
        );
        assert_eq!(link.reveal_at_step(), super::AtStep::Revealed);
        assert!(!link.refuse_reveal(), "a refusal after the reveal lost");
        assert_eq!(
            link.shared.reveal.load(Ordering::Acquire),
            super::reveal::word(lifetime, super::reveal::REVEALED)
        );
        link.hold_loading_ack(false);
        link.exit();
    }

    #[test]
    fn a_refusal_before_the_deadline_withdraws_the_armed_reveal() {
        let (link, seen) = held_loading();
        link.show_decision(one_line("decision"), None);
        link.begin_loading_held(&chosen("One"), None, None);
        link.loading()
            .report(LoadInput::Stage(Stage::Chart), Some(one_line("A")));
        let at = TimeUs(link.clock.now().0 + 30_000);
        link.arm_reveal(at, TimeUs(at.0 + 1_000_000));
        assert!(link.refuse_reveal(), "armed, so withdrawn here");
        while link.clock.now().0 < at.0 + 100_000 {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(link.fence(Duration::from_secs(60)));
        assert!(!link.loading_ack_held(), "no loading frame after a refusal");
        assert!(seen.lock().unwrap().is_empty());
        link.hold_loading_ack(false);
        link.exit();
    }

    #[test]
    fn a_step_after_the_render_threads_reveal_touches_nothing() {
        let (link, _seen) = held_loading();
        link.show_decision(one_line("decision"), None);
        link.begin_loading_held(&chosen("One"), None, None);
        let lifetime = link.loading_lifetime();
        link.loading()
            .report(LoadInput::Stage(Stage::Chart), Some(one_line("A")));
        let at = TimeUs(link.clock.now().0 + 60_000_000);
        link.set_reveal_clock(Some(at));
        let (reached_tx, reached) = std::sync::mpsc::channel();
        let (go, go_rx) = std::sync::mpsc::channel::<()>();
        *link
            .shared
            .after_reveal_cas
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(Box::new(move || {
            let _ = reached_tx.send(());
            let _ = go_rx.recv_timeout(Duration::from_secs(60));
        }));
        link.arm_reveal(at, TimeUs(at.0 + 1_000_000));
        reached
            .recv_timeout(Duration::from_secs(60))
            .expect("the render thread's reveal");
        assert_eq!(link.reveal_at_step(), super::AtStep::Revealed);
        assert!(link.shared.loading_slot().held, "unheld by the game's step");
        go.send(()).unwrap();
        assert!(wait_until(|| link.loading_ack_held()));
        let origin = link
            .shared
            .producer()
            .as_ref()
            .filter(|s| s.lifetime() == lifetime)
            .map(crate::loading_state::LifetimeState::origin);
        assert_eq!(origin, Some(at), "the render thread's origin replaced");
        link.hold_loading_ack(false);
        link.exit();
    }

    #[test]
    fn a_closed_word_arms_nothing() {
        let (link, seen) = held_loading();
        link.show_decision(one_line("decision"), None);
        link.begin_loading_held(&chosen("One"), None, None);
        let first = link.loading_lifetime();
        let soon = TimeUs(link.clock.now().0 + 60_000_000);
        link.arm_reveal(soon, soon);
        let first_cancel = link.reveal_order(first).cancel();
        (link.reveal_withdrawer())();
        let closed = super::reveal::word(first, super::reveal::ARMED) | super::reveal::CLOSED;
        assert_eq!(link.shared.reveal.load(Ordering::SeqCst), closed);
        assert!(
            first_cancel.is_cancelled(),
            "the close left the job running"
        );
        link.begin_loading_held(&chosen("Two"), None, None);
        let second = link.loading_lifetime();
        assert_ne!(first, second);
        let at = TimeUs(link.clock.now().0 + 30_000);
        link.arm_reveal(at, TimeUs(at.0 + 1_000_000));
        assert_eq!(
            link.shared.reveal.load(Ordering::SeqCst),
            closed,
            "a later arm overwrote the close"
        );
        assert!(link.reveal_order(second).cancel().is_cancelled());
        assert_eq!(link.reveal_at_step(), super::AtStep::Refused);
        while link.clock.now().0 < at.0 + 100_000 {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(link.fence(Duration::from_secs(60)));
        assert!(!link.loading_ack_held(), "a loading frame after a close");
        assert!(seen.lock().unwrap().is_empty());
        link.hold_loading_ack(false);
        link.exit();
    }

    #[test]
    fn a_refusal_before_the_games_step_shows_nothing() {
        let (link, seen) = held_loading();
        link.show_decision(one_line("decision"), None);
        link.begin_loading_held(&chosen("One"), None, None);
        let lifetime = link.loading_lifetime();
        link.loading()
            .report(LoadInput::Stage(Stage::Chart), Some(one_line("A")));
        let at = TimeUs(link.clock.now().0 + 30_000);
        link.arm_reveal(at, TimeUs(at.0 + 1_000_000));
        assert!(link.reveal_order(lifetime).refuse(), "armed, so withdrawn");
        assert_eq!(link.reveal_at_step(), super::AtStep::Refused);
        assert_eq!(link.reveal_at_step(), super::AtStep::Refused);
        assert!(link.shared.loading_slot().held, "unheld by a refused step");
        while link.clock.now().0 < at.0 + 100_000 {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(link.fence(Duration::from_secs(60)));
        assert!(!link.loading_ack_held(), "a loading frame after a refusal");
        assert!(seen.lock().unwrap().is_empty());
        link.hold_loading_ack(false);
        link.exit();
    }

    #[test]
    fn a_stale_lifetime_neither_cancels_nor_reveals_the_next() {
        let (link, _seen) = held_loading();
        link.show_decision(one_line("decision"), None);
        link.begin_loading_held(&chosen("One"), None, None);
        let first = link.loading_lifetime();
        let far = TimeUs(link.clock.now().0 + 60_000_000);
        link.arm_reveal(far, far);
        let stale = link.reveal_order(first);
        let stale_cancel = stale.cancel();
        assert!(super::reveal_armed(&link.shared, first, link.clock.now()));
        assert!(stale_cancel.is_cancelled());
        link.show_decision(one_line("decision"), None);
        link.begin_loading_held(&chosen("Two"), None, None);
        let second = link.loading_lifetime();
        assert_ne!(first, second);
        link.arm_reveal(far, far);
        let armed = super::reveal::word(second, super::reveal::ARMED);
        let cancel = link.reveal_order(second).cancel();
        assert!(
            !cancel.is_cancelled(),
            "the next lifetime's cancel is fresh"
        );
        assert!(stale.refuse(), "the stale refusal is its own lifetime's");
        assert!(!super::reveal_armed(&link.shared, first, link.clock.now()));
        stale.cancel().cancel();
        assert_eq!(link.shared.reveal.load(Ordering::SeqCst), armed);
        assert!(!cancel.is_cancelled(), "cancelled by the stale lifetime");
        assert!(
            link.shared.loading_slot().held,
            "revealed by the stale lifetime"
        );
        link.hold_loading_ack(false);
        link.exit();
    }

    #[test]
    fn an_armed_reveal_is_taken_with_no_screen() {
        let (link, seen, fault) = faulted_loading();
        link.show_decision(one_line("decision"), None);
        link.begin_loading_held(&chosen("One"), None, None);
        let lifetime = link.loading_lifetime();
        link.loading()
            .report(LoadInput::Stage(Stage::Chart), Some(one_line("A")));
        let at = TimeUs(link.clock.now().0 + 60_000_000);
        link.set_reveal_clock(Some(TimeUs(at.0 - 1)));
        link.arm_reveal(at, TimeUs(at.0 + 1_000_000));
        assert!(link.fence(Duration::from_secs(60)), "armed");
        fault.lost.store(true, Ordering::Release);
        assert!(wait_until(|| link.failed()), "the screen lost");
        link.set_reveal_clock(Some(at));
        let revealed = super::reveal::word(lifetime, super::reveal::REVEALED);
        assert!(
            wait_until(|| link.shared.reveal.load(Ordering::SeqCst) == revealed),
            "not revealed with no screen"
        );
        assert!(seen.lock().unwrap().is_empty());
        fault.lost.store(false, Ordering::Release);
        link.prepare().unwrap();
        assert!(
            wait_until(|| link.loading_ack_held()),
            "drawn once built again"
        );
        link.hold_loading_ack(false);
        link.exit();
    }

    #[test]
    fn an_armed_reveal_is_taken_while_no_frame_is_granted() {
        let (link, seen, fault) = faulted_loading();
        link.show_decision(one_line("decision"), None);
        link.begin_loading_held(&chosen("One"), None, None);
        let lifetime = link.loading_lifetime();
        link.loading()
            .report(LoadInput::Stage(Stage::Chart), Some(one_line("A")));
        let at = TimeUs(link.clock.now().0 + 60_000_000);
        link.set_reveal_clock(Some(TimeUs(at.0 - 1)));
        link.arm_reveal(at, TimeUs(at.0 + 1_000_000));
        assert!(link.fence(Duration::from_secs(60)), "armed");
        fault.stall.store(true, Ordering::Release);
        assert!(link.fence(Duration::from_secs(60)));
        link.set_reveal_clock(Some(at));
        let revealed = super::reveal::word(lifetime, super::reveal::REVEALED);
        assert!(
            wait_until(|| link.shared.reveal.load(Ordering::SeqCst) == revealed),
            "not revealed with no frame granted"
        );
        assert!(seen.lock().unwrap().is_empty(), "a frame drawn ungranted");
        fault.stall.store(false, Ordering::Release);
        assert!(wait_until(|| link.loading_ack_held()), "drawn once granted");
        link.hold_loading_ack(false);
        link.exit();
    }

    #[test]
    fn a_close_at_the_bounds_refusal_leaves_the_step_refused() {
        for after in [false, true] {
            let (mut link, seen) = held_loading();
            link.set_timeouts(Duration::from_secs(2), Duration::from_secs(60));
            link.show_decision(one_line("decision"), None);
            link.begin_loading_held(&chosen("One"), None, None);
            let lifetime = link.loading_lifetime();
            link.shared.reveal_paused.store(true, Ordering::SeqCst);
            let at = TimeUs(link.clock.now().0 + 60_000_000);
            link.arm_reveal(at, at);
            assert!(link.fence(Duration::from_secs(60)), "armed");
            let shared = Arc::clone(&link.shared);
            *link.shared.bound_cas[usize::from(after)]
                .0
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) =
                Some(Box::new(move || super::close_word(&shared)));
            link.set_reveal_clock(Some(TimeUs(at.0 + 2_000_000)));
            assert_eq!(
                link.reveal_at_step(),
                super::AtStep::Refused,
                "after: {after}"
            );
            assert!(
                link.shared.loading_slot().held,
                "after: {after}: revealed by the step"
            );
            let state = if after {
                super::reveal::REFUSED
            } else {
                super::reveal::ARMED
            };
            assert_eq!(
                link.shared.reveal.load(Ordering::SeqCst),
                super::reveal::word(lifetime, state) | super::reveal::CLOSED,
                "after: {after}"
            );
            link.shared.reveal_paused.store(false, Ordering::SeqCst);
            assert!(link.fence(Duration::from_secs(60)));
            assert!(!link.loading_ack_held(), "after: {after}: a loading frame");
            assert!(seen.lock().unwrap().is_empty());
            link.hold_loading_ack(false);
            link.exit();
        }
    }

    #[test]
    fn a_reveal_no_frame_takes_is_refused_at_the_answer_bound() {
        let (mut link, seen) = held_loading();
        link.set_timeouts(Duration::from_secs(2), Duration::from_secs(60));
        link.show_decision(one_line("decision"), None);
        link.begin_loading_held(&chosen("One"), None, None);
        let lifetime = link.loading_lifetime();
        link.shared.reveal_paused.store(true, Ordering::SeqCst);
        let at = TimeUs(link.clock.now().0 + 60_000_000);
        let built_in = TimeUs(at.0 + 1_000_000);
        link.arm_reveal(at, built_in);
        assert!(link.fence(Duration::from_secs(60)), "armed");
        let armed = super::reveal::word(lifetime, super::reveal::ARMED);
        for now in [at.0, built_in.0, built_in.0 + 2_000_000 - 1] {
            link.set_reveal_clock(Some(TimeUs(now)));
            assert_eq!(link.reveal_at_step(), super::AtStep::Pending, "at {now}");
            assert_eq!(link.shared.reveal.load(Ordering::SeqCst), armed);
        }
        link.set_reveal_clock(Some(TimeUs(built_in.0 + 2_000_000)));
        assert_eq!(link.reveal_at_step(), super::AtStep::Refused);
        assert_eq!(
            link.shared.reveal.load(Ordering::SeqCst),
            super::reveal::word(lifetime, super::reveal::REFUSED)
        );
        link.shared.reveal_paused.store(false, Ordering::SeqCst);
        assert!(link.fence(Duration::from_secs(60)));
        assert!(link.shared.loading_slot().held);
        assert!(!link.loading_ack_held(), "a loading frame after the bound");
        assert!(seen.lock().unwrap().is_empty());
        link.hold_loading_ack(false);
        link.exit();
    }

    #[test]
    fn a_refuser_withdraws_only_its_own_lifetimes_reveal() {
        let (link, _seen) = held_loading();
        link.show_decision(one_line("decision"), None);
        link.begin_loading_held(&chosen("One"), None, None);
        let lifetime = link.loading_lifetime();
        link.arm_reveal(TimeUs(link.clock.now().0 + 60_000_000), link.clock.now());
        assert!(link.reveal_order(lifetime + 1).refuse());
        assert_eq!(
            link.shared.reveal.load(Ordering::Acquire),
            super::reveal::word(lifetime, super::reveal::ARMED),
            "another lifetime's refusal"
        );
        assert!(link.reveal_order(lifetime).refuse());
        assert_eq!(
            link.shared.reveal.load(Ordering::Acquire),
            super::reveal::word(lifetime, super::reveal::REFUSED)
        );
        link.hold_loading_ack(false);
        link.exit();
    }

    #[test]
    fn nothing_is_armed_without_a_held_lifetime() {
        let (link, _seen) = held_loading();
        link.show_decision(one_line("decision"), None);
        link.begin_loading(&chosen("One"), None, None);
        link.arm_reveal(link.clock.now(), link.clock.now());
        assert_eq!(
            link.shared.reveal.load(Ordering::Acquire),
            super::reveal::NONE
        );
        assert!(!link.refuse_reveal(), "nothing armed");
        link.hold_loading_ack(false);
        link.exit();
    }

    #[test]
    fn the_render_threads_reveal_freezes_the_early_gate() {
        use crate::play::early::{Committed, EarlyGate, EarlyOutcome, Start};
        let armed = |link: &super::RenderLink| {
            let gate = EarlyGate::<u32>::new(None);
            link.show_decision(one_line("decision"), None);
            link.begin_loading_held(&chosen("One"), None, None);
            let at = TimeUs(link.clock.now().0 + 60_000_000);
            link.set_reveal_clock(Some(TimeUs(at.0 - 1)));
            link.arm_reveal(at, TimeUs(at.0 + 1_000_000));
            gate.set_order(link.reveal_order(link.loading_lifetime()));
            gate
        };
        let soon = |link: &super::RenderLink| link.reveal_armed_now();

        let (link, _seen) = held_loading();
        let gate = armed(&link);
        let mut cancel = skin_beatoraja::Cancel::new();
        assert_eq!(
            gate.start(|c| {
                cancel = c.clone();
                Ok(())
            }),
            Start::Running
        );
        soon(&link);
        assert!(
            wait_until(|| cancel.is_cancelled()),
            "cancelled by the render thread's reveal"
        );
        assert!(!gate.complete(EarlyOutcome::Specialized(7)), "dropped");
        assert_eq!(gate.commit_reveal(), Committed::Revealed);
        assert_eq!(gate.take_specialized(), None);
        assert!(wait_until(|| link.loading_ack_held()));
        link.hold_loading_ack(false);
        link.exit();

        let (link, _seen) = held_loading();
        let gate = armed(&link);
        assert_eq!(gate.start(|_| Ok(())), Start::Running);
        assert!(gate.complete(EarlyOutcome::Specialized(3)));
        soon(&link);
        assert!(wait_until(|| gate.revealed()));
        assert_eq!(gate.state_name(), "revealed specialized");
        assert_eq!(gate.commit_reveal(), Committed::Revealed);
        assert_eq!(gate.take_specialized(), Some(3));
        link.hold_loading_ack(false);
        link.exit();

        let (link, seen) = held_loading();
        let gate = armed(&link);
        let lifetime = link.loading_lifetime();
        let mut cancel = skin_beatoraja::Cancel::new();
        assert_eq!(
            gate.start(|c| {
                cancel = c.clone();
                Ok(())
            }),
            Start::Running
        );
        assert!(link.fence(Duration::from_secs(60)), "armed");
        assert_eq!(link.reveal_at_step(), super::AtStep::Pending);
        assert_eq!(
            link.shared.reveal.load(Ordering::Acquire),
            super::reveal::word(lifetime, super::reveal::ARMED)
        );
        assert!(!cancel.is_cancelled(), "cancelled by the game's step");
        assert_eq!(gate.state_name(), "running");
        assert!(link.shared.loading_slot().held);
        assert!(link.fence(Duration::from_secs(60)));
        assert!(seen.lock().unwrap().is_empty());
        link.hold_loading_ack(false);
        link.exit();
    }

    #[test]
    fn an_older_lifetimes_frame_does_not_start_the_minimum() {
        let (link, _seen) = held_loading();
        link.begin_loading(&chosen("One"), None, None);
        let old = link.loading_lifetime();
        link.loading()
            .report(LoadInput::Stage(Stage::Chart), Some(one_line("A")));
        assert!(wait_until(|| link.loading_ack_held()));
        link.begin_loading(&chosen("Two"), None, None);
        let new = link.loading_lifetime();
        assert_ne!(old, new);
        link.loading()
            .report(LoadInput::Stage(Stage::Chart), Some(one_line("C")));
        link.pass_loading_ack();
        assert!(wait_until(|| link.loading_acked() == 1));
        let (acked, old_at) = link.loading_ack().unwrap();
        assert_eq!(acked, old, "tagged with the lifetime it was drawn for");
        assert_eq!(
            link.loading_ack().filter(|&(l, _)| l == new),
            None,
            "nothing of the new lifetime"
        );
        assert!(wait_until(|| link.loading_ack_held()));
        let let_through = link.clock.now();
        link.pass_loading_ack();
        assert!(wait_until(|| link.loading_acked() == 2));
        let (acked, at) = link.loading_ack().unwrap();
        assert_eq!(acked, new);
        assert!(at >= let_through && at >= old_at, "{at:?}");
        link.hold_loading_ack(false);
        link.exit();
    }

    #[test]
    fn the_result_s_replay_slots_reach_the_render_thread() {
        let shared = super::Shared::new();
        assert_eq!(shared.replay_slots(), [0; 4]);
        let slots = [
            skin_model::SLOT_SAVED,
            skin_model::SLOT_EMPTY,
            skin_model::SLOT_HELD,
            skin_model::SLOT_SAVED,
        ];
        shared.set_replay_slots(slots);
        assert_eq!(shared.replay_slots(), slots);
        shared.set_replay_slots([-1, 300, 1, 0]);
        assert_eq!(shared.replay_slots(), [0, 0, 1, 0]);
    }

    #[cfg(feature = "dev-tools")]
    #[test]
    fn the_drawn_skin_s_declaration_alloc() {
        use super::{Candidate, Committed, Presented, presentation_of};
        let shared = super::Shared::new();
        let clock = QpcClock::start();
        let ordinary = Committed::default();
        let mut pending = Committed::default();
        pending.pend(ScreenKind::Play, Some(render::Installation::new(bundle())));
        let token = render::PreparedToken {
            request: 5,
            device: 1,
            kind: ScreenKind::Play,
        };
        let staged = Candidate {
            token,
            lifetime: Some(3),
            declarative: true,
            loadend: Some(TimeUs(2_700_000)),
        };
        shared.presented_loading(1, Some(Some(TimeUs(2_700_000))), || clock.now());
        let before = crate::alloc_count::this_thread();
        for lifetime in 2..10 {
            let drawn = presentation_of(&ordinary, None, None, 0, (None, 1), lifetime);
            assert_eq!(drawn, Presented::Ordinary);
            let at = |l| presentation_of(&pending, Some(2), Some(staged), 5, (Some(token), 1), l);
            assert_eq!(
                at(3),
                Presented::Staged {
                    token,
                    loadend: Some(TimeUs(2_700_000))
                }
            );
            assert_eq!(at(2), Presented::Committed);
            assert_eq!(at(4), Presented::Placeholder);
            shared.presented_loading(lifetime, Some(Some(TimeUs(2_700_000))), || clock.now());
            shared.presented_loading(lifetime, Some(Some(TimeUs(600_000))), || clock.now());
            shared.presented_loading(lifetime, None, || clock.now());
            shared.committed_loading(lifetime, Some(TimeUs(1_500_000)));
            assert_eq!(shared.loading_ack().loadend, Some(TimeUs(1_500_000)));
        }
        assert_eq!(crate::alloc_count::this_thread() - before, 0);
    }

    #[cfg(feature = "dev-tools")]
    #[test]
    fn the_loading_ack_presents_without_allocating_alloc() {
        let shared = super::Shared::new();
        let clock = QpcClock::start();
        shared.presented_loading(1, None, || clock.now());
        let before = crate::alloc_count::this_thread();
        for lifetime in 2..10 {
            shared.presented_loading(lifetime, Some(Some(TimeUs(1_500_000))), || clock.now());
            shared.presented_loading(lifetime, None, || clock.now());
            let read = shared.loading_ack();
            assert_eq!(read.first.map(|(l, _)| l), Some(lifetime));
            assert_eq!(read.loadend, Some(TimeUs(1_500_000)));
        }
        assert_eq!(crate::alloc_count::this_thread() - before, 0);
    }

    #[test]
    fn upload_slice_is_a_quarter_period() {
        assert_eq!(
            super::upload_slice(143_856, true),
            Duration::from_micros(1_737)
        );
        assert_eq!(
            super::upload_slice(240_085, true),
            Duration::from_micros(1_041)
        );
    }

    #[test]
    fn upload_slice_is_capped_at_4_ms() {
        assert_eq!(super::upload_slice(60_000, true), Duration::from_millis(4));
        assert_eq!(super::upload_slice(30_000, true), Duration::from_millis(4));
    }

    #[test]
    fn an_unknown_rate_takes_4_ms() {
        assert_eq!(super::upload_slice(0, true), Duration::from_millis(4));
    }

    #[cfg(feature = "dev-tools")]
    #[test]
    fn upload_slice_alloc() {
        let before = crate::alloc_count::this_thread();
        let mut sum = Duration::ZERO;
        for (rate, held, idle, minimized) in [
            (240_085, false, false, false),
            (143_856, true, false, false),
            (60_000, false, true, false),
            (0, false, false, true),
        ] {
            let presents = super::pass_presents(held, idle, minimized);
            sum += super::upload_slice(std::hint::black_box(rate), presents);
        }
        assert_eq!(crate::alloc_count::this_thread() - before, 0);
        assert_eq!(sum, Duration::from_micros(1_041 + 3 * 4_000));
        let control = std::hint::black_box(vec![0_u8; 16]);
        assert_eq!(crate::alloc_count::this_thread() - before, 1);
        drop(control);
    }

    #[cfg(feature = "dev-tools")]
    #[test]
    fn held_peek_alloc() {
        use crate::alloc_count::{this_thread, this_thread_frees};

        let (_chart, _screens, link) = pending_link();
        link.begin_loading_held(&chosen("T"), None, None);
        link.loading().show(one_line("loading"));
        let lifetime = link.loading_lifetime();
        let (before, freed) = (this_thread(), this_thread_frees());
        let peek = link.shared.loading_slot().held_peek();
        let held = peek.as_ref().map(|(l, _, c)| (*l, c.title.is_some()));
        drop(peek);
        assert_eq!(
            (this_thread() - before, this_thread_frees() - freed),
            (0, 0)
        );
        assert_eq!(held, Some((lifetime, true)));
        let control = std::hint::black_box(vec![0_u8; 16]);
        assert_eq!(this_thread() - before, 1);
        drop(control);
        link.exit();
    }

    #[cfg(feature = "dev-tools")]
    #[test]
    fn result_acknowledgement_alloc() {
        use crate::alloc_count::{this_thread, this_thread_frees};
        let link = Installers::default().spawn_bare();
        let counts = || (this_thread(), this_thread_frees());
        let before = counts();
        drop(std::hint::black_box(vec![0_u8; 16]));
        let after = counts();
        assert!(after.0 > before.0 && after.1 > before.1, "the control");
        for _ in 0..3 {
            let entry = link.enter_result_entry(Some(std::thread::current()));
            let before = counts();
            link.shared.result_entries.acknowledge(entry);
            link.shared.result_entries.acknowledge(entry);
            std::thread::park_timeout(Duration::ZERO);
            let read = link.result_acknowledged();
            let after = counts();
            assert_eq!(read, entry);
            assert_eq!(after, before, "allocations and frees, entry {entry}");
        }
        link.exit();
    }

    pub(crate) fn chosen(title: &str) -> LoadingText {
        LoadingText {
            title: title.to_owned(),
            preset: "preset".to_owned(),
            chart: ChosenChart {
                title: Some(title.to_owned()),
                ..ChosenChart::default()
            },
            ..LoadingText::default()
        }
    }

    #[test]
    fn a_loading_lifetimes_state_reaches_the_screen_whole_and_in_order() {
        let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
        let noted = Arc::clone(&seen);
        let make: MakeScreen = Box::new(move |_| {
            Ok(Box::new(TypedLoading {
                seen: Arc::clone(&noted),
                fault: Fault::default(),
            }) as Box<dyn Screen>)
        });
        let link = spawn_empty(make);
        let drawn =
            |what: &dyn Fn(&Seen) -> bool| wait_until(|| seen.lock().unwrap().iter().any(what));
        link.begin_loading(&chosen("One"), None, None);
        let sink = link.loading();
        sink.report(LoadInput::Stage(Stage::Chart), Some(one_line("A")));
        assert!(drawn(&|(l, _, _)| l == "A"));
        let four = Stage::Sounds { done: 4, files: 9 };
        sink.report(LoadInput::Stage(four), None);
        assert!(drawn(
            &|(l, u, _)| l == "A" && u.as_ref().is_some_and(|u| u.percent == 40)
        ));
        let old = seen
            .lock()
            .unwrap()
            .first()
            .and_then(|s| s.1.clone())
            .unwrap();
        assert!(!sink.offer(Some(one_line("old")), old));
        link.clear_loading();
        sink.report(LoadInput::Stage(Stage::Loudness), Some(one_line("stale")));
        link.begin_loading(&chosen("Two"), None, None);
        let next = link.loading();
        next.report(LoadInput::Stage(Stage::Chart), Some(one_line("C")));
        assert!(drawn(&|(l, _, _)| l == "C"));
        std::thread::sleep(Duration::from_millis(50));
        link.exit();
        let seen = seen.lock().unwrap().clone();
        let first = |line: &str| seen.iter().find(|(l, _, _)| l == line).cloned().unwrap();
        let (_, a, a_load) = first("A");
        let a = a.unwrap();
        assert_eq!(
            (a.seq, a.stage, a.percent, a.revision),
            (1, Stage::Chart, 0, 1)
        );
        assert_eq!(a.chart.title.as_deref(), Some("One"));
        assert_eq!(a_load.since, a.origin, "{seen:?}");
        assert_eq!(a_load.percent, 0);
        let forty = seen
            .iter()
            .find(|(_, u, _)| u.as_ref().is_some_and(|u| u.percent == 40))
            .unwrap();
        assert_eq!(forty.1.as_ref().unwrap().seq, 2);
        assert_eq!(forty.2.percent, 40);
        assert_eq!(forty.2.since, a.origin);
        assert!(
            !seen.iter().any(|(l, _, _)| l == "stale" || l == "old"),
            "{seen:?}"
        );
        let (_, c, c_load) = first("C");
        let c = c.unwrap();
        assert_eq!((c.seq, c.percent), (1, 0));
        assert_eq!(c.chart.title.as_deref(), Some("Two"));
        assert!(c.origin > a.origin, "{seen:?}");
        assert_eq!(c_load.since, c.origin);
        let mut newest = 0;
        for (l, u, _) in &seen {
            if l == "A" {
                let seq = u.as_ref().unwrap().seq;
                assert!(seq >= newest, "{seen:?}");
                newest = seq;
            }
        }
    }

    #[test]
    fn a_refused_chart_leaves_a_working_select_screen() {
        let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
        let builds = Arc::new(AtomicU32::new(0));
        let (made, noted) = (Arc::clone(&builds), Arc::clone(&seen));
        let make: MakeScreen = Box::new(move |_| {
            let id = made.fetch_add(1, Ordering::SeqCst) + 1;
            Ok(Box::new(NoCharts {
                id,
                seen: Arc::clone(&noted),
            }) as Box<dyn Screen>)
        });
        let clock = QpcClock::start();
        let link = spawn(
            make,
            None,
            None,
            clock,
            view(),
            measure(clock),
            Box::new(NoFrames),
        )
        .unwrap();
        let chart = Arc::new(ChartBuilder::new(120_000).build().unwrap());
        assert!(matches!(
            link.load(chart, None),
            Err(ScreenError::Render(RenderError::Skin(_)))
        ));
        assert!(!link.failed());
        link.send(RenderMsg::Menu(Box::default()));
        assert!(wait_until(|| seen.lock().unwrap().contains(&2)));
        assert!(!link.failed());
        link.exit();
        assert_eq!(builds.load(Ordering::SeqCst), 2);
    }

    struct Blocking {
        release: std::sync::mpsc::Receiver<()>,
    }

    impl Screen for Blocking {
        fn load(
            &mut self,
            _chart: &Chart,
            _section: Option<&eval::Section>,
        ) -> Result<(), RenderError> {
            let _ = self.release.recv();
            Ok(())
        }
        fn wait(&self) -> bool {
            true
        }
        fn paced(&self) -> bool {
            false
        }
        fn build(&mut self, _f: &FrameInput<'_>) -> Result<(), skin_model::BuildError> {
            Ok(())
        }
        fn draw(&mut self) -> Result<FrameTiming, RenderError> {
            Ok(timing(true))
        }
        fn text(&mut self, _lines: &[&str]) -> Result<bool, RenderError> {
            Ok(true)
        }
        #[cfg(feature = "dev-tools")]
        fn read_back(&self) -> Option<(u32, u32, Vec<u8>)> {
            None
        }
    }

    #[test]
    fn a_blocked_thread_bounds_the_figures_wait() {
        let (release, blocked) = std::sync::mpsc::channel();
        let mut blocked = Some(blocked);
        let make: MakeScreen = Box::new(move |_| {
            let release = blocked.take().expect("built once");
            Ok(Box::new(Blocking { release }) as Box<dyn Screen>)
        });
        let clock = QpcClock::start();
        let mut link = spawn(
            make,
            None,
            None,
            clock,
            view(),
            measure(clock),
            Box::new(NoFrames),
        )
        .unwrap();
        link.set_timeouts(Duration::from_millis(200), Duration::from_millis(200));
        let chart = Arc::new(ChartBuilder::new(120_000).build().unwrap());
        assert!(matches!(link.load(chart, None), Err(ScreenError::NoAnswer)));
        let started = Instant::now();
        assert!(link.finish(clock.now()).is_none());
        assert!(started.elapsed() < Duration::from_secs(5));
        assert_eq!(link.exit(), super::RenderEnd::Stuck);
        release.send(()).unwrap();
    }

    #[test]
    fn a_blocked_load_bounds_the_preparation_and_the_close() {
        let (release, blocked) = std::sync::mpsc::channel();
        let mut blocked = Some(blocked);
        let make: MakeScreen = Box::new(move |_| {
            let release = blocked.take().expect("built once");
            Ok(Box::new(Blocking { release }) as Box<dyn Screen>)
        });
        let clock = QpcClock::start();
        let mut link = spawn(
            make,
            None,
            None,
            clock,
            view(),
            measure(clock),
            Box::new(NoFrames),
        )
        .unwrap();
        link.set_timeouts(Duration::from_millis(200), Duration::from_millis(200));
        let chart = Arc::new(ChartBuilder::new(120_000).build().unwrap());
        let started = Instant::now();
        assert!(matches!(link.load(chart, None), Err(ScreenError::NoAnswer)));
        assert!(matches!(link.prepare(), Err(ScreenError::NoAnswer)));
        assert_eq!(link.exit(), super::RenderEnd::Stuck);
        assert!(started.elapsed() < Duration::from_secs(5));
        release.send(()).unwrap();
    }

    pub(crate) fn wait_until(f: impl Fn() -> bool) -> bool {
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            if f() {
                return true;
            }
            if Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    pub(crate) fn view() -> View {
        View { effects: 16 }
    }

    fn factory(
        ok: u32,
        clock: QpcClock,
        presented_at: &Arc<AtomicI64>,
    ) -> (Arc<AtomicU32>, MakeScreen) {
        let builds = Arc::new(AtomicU32::new(0));
        let counter = Arc::clone(&builds);
        let presented_at = Arc::clone(presented_at);
        let make = Box::new(move |_: &mut Option<crate::menu_screen::PageFont>| {
            let n = counter.fetch_add(1, Ordering::SeqCst) + 1;
            if n <= ok {
                Ok(Box::new(Flaky {
                    text_frames: 0,
                    play_frames: 0,
                    clock,
                    presented_at: Arc::clone(&presented_at),
                }) as Box<dyn Screen>)
            } else {
                Err(RenderError::Skin(SkinError {
                    reason: format!("build {n} failed"),
                }))
            }
        });
        (builds, make)
    }

    #[test]
    fn screen_errors_keep_their_sources() {
        use std::error::Error as _;

        let skin = SkinError {
            reason: "no lanes".to_owned(),
        };
        let e = ScreenError::from(RenderError::Skin(skin.clone()));
        assert_eq!(e.to_string(), "skin");
        let source = e.source().expect("the skin error is the source");
        assert_eq!(source.downcast_ref::<SkinError>(), Some(&skin));
        assert!(source.source().is_none());
        assert_eq!(game::Chain(&e).to_string(), "skin: no lanes");

        let e = ScreenError::Spawn(std::io::Error::other("no threads"));
        assert_eq!(e.to_string(), "the render thread cannot start");
        let source = e.source().expect("the spawn error is the source");
        assert!(source.downcast_ref::<std::io::Error>().is_some());
        assert_eq!(
            game::Chain(&e).to_string(),
            "the render thread cannot start: no threads"
        );
        assert!(ScreenError::Ended.source().is_none());
        assert!(ScreenError::EndedWhileStarting.source().is_none());
    }

    #[test]
    fn a_failed_frame_is_reported_and_only_a_preparation_builds_again() {
        let chart = Arc::new(ChartBuilder::new(120_000).build().unwrap());
        let clock = QpcClock::start();
        let presented = Arc::new(AtomicI64::new(i64::MIN));
        let (builds, make) = factory(2, clock, &presented);
        let link = spawn(
            make,
            Some(chart),
            None,
            clock,
            view(),
            measure(clock),
            Box::new(NoFrames),
        )
        .unwrap();
        assert!(!link.failed());
        link.show_end(super::EndPage {
            lines: vec!["A".to_owned()],
            graphs: None,
            #[cfg(feature = "dev-tools")]
            id: None,
        });
        assert!(wait_until(|| link.failed()), "the failure was not reported");
        link.show_end(super::EndPage {
            lines: vec!["A".to_owned()],
            graphs: None,
            #[cfg(feature = "dev-tools")]
            id: None,
        });
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(builds.load(Ordering::SeqCst), 1);
        assert!(link.failed());
        assert!(link.prepare().is_ok());
        assert!(!link.failed());
        assert_eq!(builds.load(Ordering::SeqCst), 2);
        link.show_end(super::EndPage {
            lines: vec!["B".to_owned()],
            graphs: None,
            #[cfg(feature = "dev-tools")]
            id: None,
        });
        assert!(wait_until(|| link.failed()));
        let refused = link.prepare();
        assert!(
            matches!(
                &refused,
                Err(ScreenError::Render(RenderError::Skin(SkinError { reason })))
                    if reason == "build 3 failed"
            ),
            "{refused:?}"
        );
        link.exit();
    }

    #[derive(Default)]
    struct FrameCalls {
        epoch: AtomicU32,
        builds: AtomicU32,
        last_build_epoch: AtomicU32,
        draws: AtomicU32,
        texts: AtomicU32,
    }

    struct RefusingFrames {
        calls: Arc<FrameCalls>,
        refuse: Arc<AtomicBool>,
    }

    impl Screen for RefusingFrames {
        fn load(
            &mut self,
            _chart: &Chart,
            _section: Option<&eval::Section>,
        ) -> Result<(), RenderError> {
            self.calls.epoch.fetch_add(1, Ordering::AcqRel);
            Ok(())
        }
        fn wait(&self) -> bool {
            true
        }
        fn paced(&self) -> bool {
            false
        }
        fn build(&mut self, _f: &FrameInput<'_>) -> Result<(), skin_model::BuildError> {
            let epoch = self.calls.epoch.load(Ordering::Acquire);
            self.calls.last_build_epoch.store(epoch, Ordering::Release);
            self.calls.builds.fetch_add(1, Ordering::AcqRel);
            if self.refuse.load(Ordering::Acquire) {
                return Err(skin_model::BuildError::InconsistentTally);
            }
            Ok(())
        }
        fn draw(&mut self) -> Result<FrameTiming, RenderError> {
            self.calls.draws.fetch_add(1, Ordering::AcqRel);
            Ok(timing(true))
        }
        fn text(&mut self, _lines: &[&str]) -> Result<bool, RenderError> {
            self.calls.texts.fetch_add(1, Ordering::AcqRel);
            Ok(true)
        }
        #[cfg(feature = "dev-tools")]
        fn read_back(&self) -> Option<(u32, u32, Vec<u8>)> {
            None
        }
    }

    struct NotedFrames {
        frames: Noted,
    }

    impl Screen for NotedFrames {
        fn load(
            &mut self,
            _chart: &Chart,
            _section: Option<&eval::Section>,
        ) -> Result<(), RenderError> {
            Ok(())
        }
        fn wait(&self) -> bool {
            true
        }
        fn paced(&self) -> bool {
            false
        }
        fn build(&mut self, f: &FrameInput<'_>) -> Result<(), skin_model::BuildError> {
            self.frames.lock().unwrap().push((f.now, f.state_us, f.app));
            Ok(())
        }
        fn draw(&mut self) -> Result<FrameTiming, RenderError> {
            Ok(timing(true))
        }
        fn text(&mut self, _lines: &[&str]) -> Result<bool, RenderError> {
            Ok(true)
        }
        #[cfg(feature = "dev-tools")]
        fn read_back(&self) -> Option<(u32, u32, Vec<u8>)> {
            None
        }
    }

    type Noted = Arc<std::sync::Mutex<Vec<(TimeUs, i64, skin_model::AppReadouts)>>>;

    fn late_tap() -> Chart {
        ChartBuilder::new(120_000)
            .tap(Lane::new(1).unwrap(), TimeUs(60_000_000))
            .build()
            .unwrap()
    }

    fn noted_play<'a>(
        chart: &'a Chart,
        rule: &'a rules::RulePreset,
        device: &'a DeviceProfile,
    ) -> (
        Logic<'a, SourceReader>,
        game::RenderSide,
        Noted,
        QpcClock,
        super::RenderLink,
    ) {
        noted_play_into(chart, rule, device, Box::new(NoFrames))
    }

    fn noted_play_into<'a>(
        chart: &'a Chart,
        rule: &'a rules::RulePreset,
        device: &'a DeviceProfile,
        sink: Box<dyn super::FrameSink>,
    ) -> (
        Logic<'a, SourceReader>,
        game::RenderSide,
        Noted,
        QpcClock,
        super::RenderLink,
    ) {
        let (logic, side) = Logic::<SourceReader>::new(
            chart,
            rule,
            device,
            &InputStart::default(),
            Vec::new(),
            LogicConfig {
                judge: eval::JudgeAssist::Off,
                ln_mode: bms_model::LnMode::Ln,
                inputs: 0,
                effects: 16,
            },
            Vec::new(),
        )
        .unwrap();
        let frames = Arc::new(std::sync::Mutex::new(Vec::new()));
        let noted = Arc::clone(&frames);
        let make: MakeScreen = Box::new(move |_| {
            Ok(Box::new(NotedFrames {
                frames: Arc::clone(&noted),
            }) as Box<dyn Screen>)
        });
        let clock = QpcClock::start();
        let shared_chart = Arc::new(chart.clone());
        let link = spawn(
            make,
            Some(Arc::clone(&shared_chart)),
            None,
            clock,
            view(),
            measure(clock),
            sink,
        )
        .unwrap();
        let ready = link.prepare_attempt(attempt(&shared_chart, None), || false);
        assert_eq!(ready.unwrap(), Preparation::Ready);
        (logic, side, frames, clock, link)
    }

    #[cfg(feature = "dev-tools")]
    #[test]
    fn a_play_s_origin_reaches_the_frame_sink_before_its_frames() {
        struct Began(Arc<std::sync::Mutex<Vec<Option<TimeUs>>>>);
        impl super::FrameSink for Began {
            fn frame(&mut self, _screen: &dyn Screen, _drawn: &super::Drawn<'_>) {
                self.0.lock().unwrap().push(None);
            }
            fn play_began(&mut self, origin: TimeUs) {
                self.0.lock().unwrap().push(Some(origin));
            }
        }
        let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
        let (chart, rule, device) = (late_tap(), rules::tapestry(), DeviceProfile::default());
        let (_logic, side, frames, clock, link) =
            noted_play_into(&chart, &rule, &device, Box::new(Began(Arc::clone(&seen))));
        let origin = TimeUs(clock.now().0 + 5_000_000);
        link.send(RenderMsg::Play {
            state_origin: TimeUs(0),
            side,
            measure: play_measure(origin),
        });
        assert!(wait_until(|| frames.lock().unwrap().len() >= 4));
        let _ = link.finish(clock.now());
        link.exit();
        let seen = seen.lock().unwrap();
        let began: Vec<_> = seen.iter().flatten().collect();
        assert_eq!(began, [&origin], "one play, named once");
        let at = seen.iter().position(Option::is_some).unwrap();
        let play_frames = frames.lock().unwrap().len();
        assert!(seen.len() - at > play_frames, "every play frame after it");
    }

    #[test]
    fn the_state_clock_runs_from_the_play_state_through_ready() {
        let (chart, rule, device) = (late_tap(), rules::tapestry(), DeviceProfile::default());
        let (_logic, side, frames, clock, link) = noted_play(&chart, &rule, &device);
        let state_origin = TimeUs(clock.now().0 - 7_000_000);
        let first = TimeUs(clock.now().0 + 2_000_000);
        link.send(RenderMsg::Play {
            side,
            measure: play_measure(first),
            state_origin,
        });
        assert!(wait_until(|| frames.lock().unwrap().len() >= 4));
        let _ = link.finish(clock.now());
        link.exit();
        let frames = frames.lock().unwrap();
        let mut last = i64::MIN;
        for &(now, state_us, _) in frames.iter() {
            assert_eq!(state_us - now.0, first.0 - state_origin.0, "{now:?}");
            assert!(now.0 < 0 && state_us >= 7_000_000 && state_us >= last);
            last = state_us;
        }
    }

    #[test]
    fn the_uptime_is_the_launch_clock_s_not_the_state_clock() {
        let (chart, rule, device) = (late_tap(), rules::tapestry(), DeviceProfile::default());
        let (_logic, side, frames, clock, link) = noted_play(&chart, &rule, &device);
        let state_origin = TimeUs(clock.now().0 - 7_000_000);
        let first = TimeUs(clock.now().0 + 2_000_000);
        link.send(RenderMsg::Play {
            side,
            measure: play_measure(first),
            state_origin,
        });
        assert!(wait_until(|| frames.lock().unwrap().len() >= 30));
        let _ = link.finish(clock.now());
        link.exit();
        let end = clock.now();
        let frames = frames.lock().unwrap();
        let mut last = 0;
        for &(now, state_us, app) in frames.iter() {
            assert_eq!(app.uptime_us, state_us + state_origin.0, "{now:?}");
            assert_ne!(app.uptime_us, state_us);
            assert_ne!(app.uptime_us, now.0);
            assert!(app.uptime_us >= last && app.uptime_us <= end.0);
            last = app.uptime_us;
            assert!(app.fps <= 1_024 && (1..=12).contains(&app.local.month));
        }
        assert!(frames.iter().any(|f| f.2.fps >= 10), "{:?}", frames.last());
    }

    #[test]
    fn a_refused_frame_stops_the_attempt_and_keeps_the_screen() {
        let chart = ChartBuilder::new(120_000)
            .tap(Lane::new(1).unwrap(), TimeUs(60_000_000))
            .build()
            .unwrap();
        let (rule, device) = (rules::tapestry(), DeviceProfile::default());
        let play = || {
            Logic::<SourceReader>::new(
                &chart,
                &rule,
                &device,
                &InputStart::default(),
                Vec::new(),
                LogicConfig {
                    judge: eval::JudgeAssist::Off,
                    ln_mode: bms_model::LnMode::Ln,
                    inputs: 0,
                    effects: 16,
                },
                Vec::new(),
            )
            .unwrap()
        };
        let calls = Arc::new(FrameCalls::default());
        let refuse = Arc::new(AtomicBool::new(false));
        let made = Arc::new(AtomicU32::new(0));
        let (seen, refusing, count) = (Arc::clone(&calls), Arc::clone(&refuse), Arc::clone(&made));
        let make: MakeScreen = Box::new(move |_| {
            count.fetch_add(1, Ordering::AcqRel);
            Ok(Box::new(RefusingFrames {
                calls: Arc::clone(&seen),
                refuse: Arc::clone(&refusing),
            }) as Box<dyn Screen>)
        });
        let clock = QpcClock::start();
        let shared_chart = Arc::new(chart.clone());
        let link = spawn(
            make,
            Some(Arc::clone(&shared_chart)),
            None,
            clock,
            view(),
            measure(clock),
            Box::new(NoFrames),
        )
        .unwrap();
        let ready = link.prepare_attempt(attempt(&shared_chart, None), || false);
        assert_eq!(ready.unwrap(), Preparation::Ready);
        let first = calls.epoch.load(Ordering::Acquire);
        let (_logic, side) = play();
        link.send(RenderMsg::Play {
            state_origin: TimeUs(0),
            side,
            measure: play_measure(clock.now()),
        });
        assert!(wait_until(|| calls.draws.load(Ordering::Acquire) >= 3));
        assert!(!link.failed());

        refuse.store(true, Ordering::Release);
        assert!(wait_until(|| link.failed()), "the refusal was not reported");
        let (builds, draws) = (
            calls.builds.load(Ordering::Acquire),
            calls.draws.load(Ordering::Acquire),
        );
        assert_eq!(calls.last_build_epoch.load(Ordering::Acquire), first);
        for _ in 0..5 {
            link.send(RenderMsg::Resize);
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(calls.builds.load(Ordering::Acquire), builds, "built again");
        assert_eq!(calls.draws.load(Ordering::Acquire), draws, "drawn again");
        link.show_end(super::EndPage {
            lines: vec!["END".to_owned()],
            graphs: None,
            #[cfg(feature = "dev-tools")]
            id: None,
        });
        assert!(wait_until(|| calls.texts.load(Ordering::Acquire) >= 1));
        let fig = link.finish(clock.now()).expect("the play's figures");
        #[cfg(feature = "dev-tools")]
        assert_eq!(fig.render_app_allocations, Some(0));
        #[cfg(not(feature = "dev-tools"))]
        assert_eq!(fig.render_app_allocations, None);
        assert_eq!(calls.builds.load(Ordering::Acquire), builds);

        link.prepare().unwrap();
        assert!(!link.failed());
        refuse.store(false, Ordering::Release);
        let ready = link.prepare_attempt(attempt(&shared_chart, None), || false);
        assert_eq!(ready.unwrap(), Preparation::Ready);
        let next = calls.epoch.load(Ordering::Acquire);
        assert!(next > first);
        let (_next_logic, side) = play();
        link.send(RenderMsg::Play {
            state_origin: TimeUs(0),
            side,
            measure: play_measure(clock.now()),
        });
        assert!(wait_until(
            || calls.draws.load(Ordering::Acquire) >= draws + 3
        ));
        assert!(calls.builds.load(Ordering::Acquire) > builds);
        assert_eq!(calls.last_build_epoch.load(Ordering::Acquire), next);
        assert!(!link.failed());
        assert_eq!(
            made.load(Ordering::Acquire),
            1,
            "the screen was built again"
        );
        let _ = link.finish(clock.now());
        link.exit();
    }

    #[test]
    fn the_first_frame_is_the_first_presented_one() {
        let chart = ChartBuilder::new(120_000)
            .tap(Lane::new(1).unwrap(), TimeUs(1_000_000))
            .build()
            .unwrap();
        let rule = rules::tapestry();
        let device = DeviceProfile::default();
        let (_logic, side) = Logic::<SourceReader>::new(
            &chart,
            &rule,
            &device,
            &InputStart::default(),
            Vec::new(),
            LogicConfig {
                judge: eval::JudgeAssist::Off,
                ln_mode: bms_model::LnMode::Ln,
                inputs: 0,
                effects: 16,
            },
            Vec::new(),
        )
        .unwrap();
        let clock = QpcClock::start();
        let presented = Arc::new(AtomicI64::new(i64::MIN));
        let (_builds, make) = factory(1, clock, &presented);
        let link = spawn(
            make,
            Some(Arc::new(chart.clone())),
            None,
            clock,
            view(),
            measure(clock),
            Box::new(NoFrames),
        )
        .unwrap();
        let origin = clock.now();
        link.send(RenderMsg::Play {
            state_origin: TimeUs(0),
            side,
            measure: play_measure(origin),
        });
        assert!(wait_until(|| link.first_frame().is_some()));
        let first = link.first_frame().unwrap().0;
        let at = presented.load(Ordering::Acquire);
        assert_ne!(at, i64::MIN);
        assert!(first >= at, "first frame at {first}, presented at {at}");
        link.exit();
    }

    type FrameSeen = (Option<skin_model::Gain>, TimeUs, Option<u32>);

    struct Inputs(Arc<std::sync::Mutex<Vec<FrameSeen>>>);

    impl Screen for Inputs {
        fn load(
            &mut self,
            _chart: &Chart,
            _section: Option<&eval::Section>,
        ) -> Result<(), RenderError> {
            Ok(())
        }
        fn wait(&self) -> bool {
            true
        }
        fn paced(&self) -> bool {
            false
        }
        fn build(&mut self, f: &FrameInput<'_>) -> Result<(), skin_model::BuildError> {
            self.0.lock().unwrap().push((
                f.lanes.gain,
                f.display_offset,
                f.readouts.native.target_green,
            ));
            Ok(())
        }
        fn draw(&mut self) -> Result<FrameTiming, RenderError> {
            Ok(timing(true))
        }
        fn text(&mut self, _lines: &[&str]) -> Result<bool, RenderError> {
            Ok(true)
        }
        #[cfg(feature = "dev-tools")]
        fn read_back(&self) -> Option<(u32, u32, Vec<u8>)> {
            None
        }
    }

    #[test]
    fn render_frames_follow_the_presentation_snapshot() {
        use game::adjustment::{PresentationSnapshot, presentation_link};

        let chart = ChartBuilder::new(120_000)
            .tap(Lane::new(1).unwrap(), TimeUs(1_000_000))
            .build()
            .unwrap();
        let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
        let screen_seen = Arc::clone(&seen);
        let make: MakeScreen =
            Box::new(move |_| Ok(Box::new(Inputs(Arc::clone(&screen_seen))) as Box<dyn Screen>));
        let clock = QpcClock::start();
        let view = View { effects: 16 };
        let link = spawn(
            make,
            Some(Arc::new(chart.clone())),
            None,
            clock,
            view,
            measure(clock),
            Box::new(NoFrames),
        )
        .unwrap();
        let (rule, device) = (rules::tapestry(), DeviceProfile::default());
        let snapshot = |h: Option<(u64, u64)>, offset, epoch| PresentationSnapshot {
            hispeed: h.and_then(|(n, d)| game::Ratio::new(n, d)),
            display_offset_us: offset,
            epoch,
            scratch: game::ScratchInput::NONE,
            ..PresentationSnapshot {
                options: game::PlayOptions::default(),
                hispeed: None,
                target: None,
                display_offset_us: 0,
                adjusting: false,
                generation: 0,
                sequence: 0,
                epoch: 0,
                scratch: game::ScratchInput::NONE,
            }
        };
        let (mut writer, reader) = presentation_link(&snapshot(Some((4, 1)), 0, 1));
        link.presentation(reader);
        let ready = link.prepare_attempt(attempt(&chart, None), || false);
        assert!(matches!(ready, Ok(Preparation::Ready)), "{ready:?}");
        link.commit_attempt().unwrap();
        let (_logic, side) = Logic::<SourceReader>::new(
            &chart,
            &rule,
            &device,
            &InputStart::default(),
            Vec::new(),
            LogicConfig {
                judge: eval::JudgeAssist::Off,
                ln_mode: bms_model::LnMode::Ln,
                inputs: 0,
                effects: 16,
            },
            Vec::new(),
        )
        .unwrap();
        let origin = clock.now();
        link.send(RenderMsg::Play {
            state_origin: TimeUs(0),
            side,
            measure: play_measure(origin),
        });
        let gain = |n, d| skin_model::Gain::new(n, d);
        let start = (gain(4, 1), TimeUs(0), Some(300));
        let faster = (gain(9, 2), TimeUs(0), Some(300));
        let later = (gain(9, 2), TimeUs(1_000), Some(300));
        let other = (None, TimeUs(1_000), Some(300));
        assert!(wait_until(|| seen.lock().unwrap().contains(&start)));
        writer.write(snapshot(Some((9, 2)), 0, 1));
        assert!(wait_until(|| seen.lock().unwrap().contains(&faster)));
        writer.write(snapshot(Some((9, 2)), 1_000, 1));
        assert!(wait_until(|| seen.lock().unwrap().contains(&later)));
        writer.write(snapshot(Some((9, 2)), 1_000, 2));
        assert!(wait_until(|| seen.lock().unwrap().contains(&other)));
        link.exit();
        let mut frames = seen.lock().unwrap().clone();
        frames.dedup();
        assert_eq!(frames, [start, faster, later, other]);
    }

    struct Lost;

    impl Screen for Lost {
        fn load(
            &mut self,
            _chart: &Chart,
            _section: Option<&eval::Section>,
        ) -> Result<(), RenderError> {
            Ok(())
        }
        fn wait(&self) -> bool {
            true
        }
        fn paced(&self) -> bool {
            false
        }
        fn build(&mut self, _f: &FrameInput<'_>) -> Result<(), skin_model::BuildError> {
            Ok(())
        }
        fn draw(&mut self) -> Result<FrameTiming, RenderError> {
            Err(RenderError::SurfaceLost)
        }
        fn text(&mut self, _lines: &[&str]) -> Result<bool, RenderError> {
            Ok(true)
        }
        #[cfg(feature = "dev-tools")]
        fn read_back(&self) -> Option<(u32, u32, Vec<u8>)> {
            None
        }
    }

    #[test]
    fn a_failed_play_frame_makes_its_judgments_na() {
        use eval::{ControlId, InputKind, PhysicalInputEvent, SourceId};
        use game::DeviceSettings;
        use input::DeviceKind;

        let chart = ChartBuilder::new(120_000)
            .tap(Lane::new(1).unwrap(), TimeUs(1_000_000))
            .build()
            .unwrap();
        let rule = rules::tapestry();
        let device = DeviceSettings::default().profile(&[DeviceKind::Keyboard], &[]);
        let (mut writer, reader) = input::source_queue(16);
        let press = PhysicalInputEvent {
            received: TimeUs(1_000_000),
            source: SourceId(0),
            kind: InputKind::Control {
                control: ControlId(0x2c),
                value: 1,
            },
        };
        writer.push(press).unwrap();
        writer.publish(TimeUs(1_000_001));
        let (mut logic, side) = Logic::<SourceReader>::new(
            &chart,
            &rule,
            &device,
            &InputStart::default(),
            vec![reader],
            LogicConfig {
                judge: eval::JudgeAssist::Off,
                ln_mode: bms_model::LnMode::Ln,
                inputs: 16,
                effects: 16,
            },
            Vec::new(),
        )
        .unwrap();
        logic.advance_to(TimeUs(1_000_002));
        assert!(
            logic
                .events()
                .iter()
                .any(|e| matches!(e.kind, eval::JudgeEventKind::Judged { .. }))
        );
        let clock = QpcClock::start();
        let make: MakeScreen = Box::new(|_| Ok(Box::new(Lost) as Box<dyn Screen>));
        let link = spawn(
            make,
            Some(Arc::new(chart.clone())),
            None,
            clock,
            view(),
            measure(clock),
            Box::new(NoFrames),
        )
        .unwrap();
        let origin = clock.now();
        link.send(RenderMsg::Play {
            state_origin: TimeUs(0),
            side,
            measure: play_measure(origin),
        });
        assert!(wait_until(|| link.failed()));
        let fig = link.finish(clock.now()).expect("the play's figures");
        assert_eq!(fig.press_to_screen_unavailable, 1);
        assert_eq!(fig.press_to_screen, None);
        link.exit();
    }

    struct Stepping {
        steps: Arc<AtomicU32>,
        draws: Arc<AtomicU32>,
        waits: Arc<AtomicU32>,
        at_end: Arc<AtomicU32>,
        swap: bool,
    }

    impl Screen for Stepping {
        fn load(
            &mut self,
            _chart: &Chart,
            _section: Option<&eval::Section>,
        ) -> Result<(), RenderError> {
            Ok(())
        }
        fn wait(&self) -> bool {
            true
        }
        fn paced(&self) -> bool {
            self.swap
        }
        fn wait_grant(&mut self, _pace: Duration) -> Option<bool> {
            Some((self.waits.fetch_add(1, Ordering::AcqRel) + 1).is_multiple_of(4))
        }
        fn upload_state(&self) -> render::UploadState {
            if self.steps.load(Ordering::Acquire) > 0 {
                render::UploadState::Ready
            } else {
                render::UploadState::Idle
            }
        }
        fn upload_waited(&self) -> bool {
            self.steps.load(Ordering::Acquire) > 0
        }
        fn upload_boundary(
            &mut self,
            _past: &mut dyn render::UploadGate,
            _slice: Duration,
        ) -> render::Uploaded {
            if self
                .steps
                .try_update(Ordering::AcqRel, Ordering::Acquire, |n| n.checked_sub(1))
                == Ok(1)
            {
                self.at_end
                    .store(self.draws.load(Ordering::Acquire), Ordering::Release);
            }
            render::Uploaded {
                bga: render::BgaStep::Idle,
                staged: None,
                text: None,
                chart: None,
                pages: None,
            }
        }
        fn build(&mut self, _f: &FrameInput<'_>) -> Result<(), skin_model::BuildError> {
            Ok(())
        }
        fn draw(&mut self) -> Result<FrameTiming, RenderError> {
            Ok(timing(true))
        }
        fn text(&mut self, _lines: &[&str]) -> Result<bool, RenderError> {
            Ok(true)
        }
        fn menu(
            &mut self,
            _page: &crate::menu_screen::MenuPage,
            _changed: bool,
        ) -> Result<FrameTiming, RenderError> {
            self.draws.fetch_add(1, Ordering::AcqRel);
            Ok(timing(true))
        }
        #[cfg(feature = "dev-tools")]
        fn read_back(&self) -> Option<(u32, u32, Vec<u8>)> {
            None
        }
    }

    #[test]
    fn an_upload_steps_in_passes_between_frames() {
        let (drawn, between, waits) = stepped_frames(true);
        assert!(
            drawn <= 10,
            "{drawn} frames for 20 steps, {between} between, {waits} waits"
        );
        assert!(between >= 10, "{between} passes between frames");
    }

    #[test]
    fn an_offscreen_upload_steps_until_the_frames_deadline() {
        let (drawn, between, waits) = stepped_frames(false);
        assert_eq!(waits, 0, "no grant to wait for");
        assert!(drawn <= 5, "{drawn} frames for 20 steps, {between} between");
        assert!(between >= 15, "{between} passes between frames");
    }

    fn stepped_frames(swap: bool) -> (u32, u32, u32) {
        let steps = Arc::new(AtomicU32::new(0));
        let draws = Arc::new(AtomicU32::new(0));
        let waits = Arc::new(AtomicU32::new(0));
        let at_end = Arc::new(AtomicU32::new(0));
        let (s, d, w, e) = (
            Arc::clone(&steps),
            Arc::clone(&draws),
            Arc::clone(&waits),
            Arc::clone(&at_end),
        );
        let make: MakeScreen = Box::new(move |_| {
            Ok(Box::new(Stepping {
                steps: Arc::clone(&s),
                draws: Arc::clone(&d),
                waits: Arc::clone(&w),
                at_end: Arc::clone(&e),
                swap,
            }) as Box<dyn Screen>)
        });
        let link = spawn_empty(make);
        link.send(RenderMsg::Menu(Box::new(one_line("menu"))));
        assert!(wait_until(|| draws.load(Ordering::Acquire) >= 2));
        assert_eq!(
            waits.load(Ordering::Acquire),
            0,
            "no upload: no pass between"
        );
        assert_eq!(link.shared.between.load(Ordering::SeqCst), 0);
        let from = draws.load(Ordering::Acquire);
        steps.store(20, Ordering::Release);
        assert!(wait_until(|| steps.load(Ordering::Acquire) == 0));
        let drawn = at_end.load(Ordering::Acquire) - from;
        let between = link.shared.between.load(Ordering::SeqCst);
        link.exit();
        (drawn, between, waits.load(Ordering::Acquire))
    }

    const DRAWN_FRAMES: u32 = 2;

    struct Stalling {
        waits: Arc<AtomicU32>,
        seen: Arc<std::sync::Mutex<Vec<(usize, usize)>>>,
    }

    impl Screen for Stalling {
        fn load(
            &mut self,
            _chart: &Chart,
            _section: Option<&eval::Section>,
        ) -> Result<(), RenderError> {
            Ok(())
        }
        fn wait(&self) -> bool {
            if self.waits.fetch_add(1, Ordering::AcqRel) < DRAWN_FRAMES {
                return true;
            }
            std::thread::sleep(Duration::from_millis(1));
            false
        }
        fn paced(&self) -> bool {
            true
        }
        fn build(&mut self, f: &FrameInput<'_>) -> Result<(), skin_model::BuildError> {
            let judged = f
                .effects
                .iter()
                .filter(|e| matches!(e.kind, eval::JudgeEventKind::Judged { .. }))
                .count();
            self.seen.lock().unwrap().push((f.effects.len(), judged));
            Ok(())
        }
        fn draw(&mut self) -> Result<FrameTiming, RenderError> {
            Ok(timing(true))
        }
        fn text(&mut self, _lines: &[&str]) -> Result<bool, RenderError> {
            Ok(true)
        }
        #[cfg(feature = "dev-tools")]
        fn read_back(&self) -> Option<(u32, u32, Vec<u8>)> {
            None
        }
    }

    #[test]
    fn frames_draw_a_buffer_of_effects_and_the_rest_end_na() {
        use game::DeviceSettings;
        use input::DeviceKind;

        let buffer = Vec::<eval::JudgeEvent>::with_capacity(2).capacity();
        let mut builder = ChartBuilder::new(120_000);
        for k in 0..6 {
            builder = builder.tap(Lane::new(1).unwrap(), TimeUs(1_000_000 + k * 200_000));
        }
        let chart = builder.build().unwrap();
        let rule = rules::tapestry();
        let device = DeviceSettings::default().profile(&[DeviceKind::Keyboard], &[]);
        let (mut writer, reader) = input::source_queue(32);
        for e in input::autoplay(&chart, &device.sources[0]).unwrap() {
            writer.push(e).unwrap();
        }
        writer.publish(TimeUs(3_000_000));
        let (mut logic, side) = Logic::<SourceReader>::new(
            &chart,
            &rule,
            &device,
            &InputStart::default(),
            vec![reader],
            LogicConfig {
                judge: eval::JudgeAssist::Off,
                ln_mode: bms_model::LnMode::Ln,
                inputs: 32,
                effects: 64,
            },
            Vec::new(),
        )
        .unwrap();
        logic.advance_to(TimeUs(3_000_001));
        let judged = logic
            .events()
            .iter()
            .filter(|e| matches!(e.kind, eval::JudgeEventKind::Judged { .. }))
            .count();
        assert_eq!(judged, 6);
        assert!(logic.events().len() > DRAWN_FRAMES as usize * buffer);
        let waits = Arc::new(AtomicU32::new(0));
        let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
        let screen = (Arc::clone(&waits), Arc::clone(&seen));
        let make: MakeScreen = Box::new(move |_| {
            Ok(Box::new(Stalling {
                waits: Arc::clone(&screen.0),
                seen: Arc::clone(&screen.1),
            }) as Box<dyn Screen>)
        });
        let clock = QpcClock::start();
        let view = View { effects: buffer };
        let link = spawn(
            make,
            Some(Arc::new(chart.clone())),
            None,
            clock,
            view,
            measure(clock),
            Box::new(NoFrames),
        )
        .unwrap();
        link.send(RenderMsg::Play {
            state_origin: TimeUs(0),
            side,
            measure: play_measure(clock.now()),
        });
        assert!(wait_until(|| waits.load(Ordering::Acquire) > DRAWN_FRAMES));
        let fig = link.finish(clock.now()).expect("the play's figures");
        link.exit();
        let frames = seen.lock().unwrap().clone();
        assert_eq!(frames.len(), DRAWN_FRAMES as usize);
        assert!(frames.iter().all(|&(n, _)| n == buffer), "{frames:?}");
        let drawn: usize = frames.iter().map(|&(_, j)| j).sum();
        assert!(drawn < judged, "{frames:?}");
        assert_eq!(fig.press_to_screen_unavailable, judged as u64);
        assert_eq!(fig.press_to_screen, None);
    }

    #[cfg(feature = "dev-tools")]
    fn allocate() {
        drop(std::hint::black_box(vec![0u8; 8]));
    }

    #[cfg(feature = "dev-tools")]
    struct Allocating {
        in_build: bool,
        draws: Arc<AtomicU32>,
        read_backs: Arc<AtomicU32>,
    }

    #[cfg(feature = "dev-tools")]
    impl Screen for Allocating {
        fn load(
            &mut self,
            _chart: &Chart,
            _section: Option<&eval::Section>,
        ) -> Result<(), RenderError> {
            Ok(())
        }
        fn wait(&self) -> bool {
            true
        }
        fn paced(&self) -> bool {
            false
        }
        fn build(&mut self, _f: &FrameInput<'_>) -> Result<(), skin_model::BuildError> {
            if self.in_build {
                allocate();
            }
            Ok(())
        }
        fn draw(&mut self) -> Result<FrameTiming, RenderError> {
            allocate();
            self.draws.fetch_add(1, Ordering::AcqRel);
            Ok(timing(true))
        }
        fn text(&mut self, _lines: &[&str]) -> Result<bool, RenderError> {
            Ok(true)
        }
        fn read_back(&self) -> Option<(u32, u32, Vec<u8>)> {
            self.read_backs.fetch_add(1, Ordering::AcqRel);
            Some((1, 1, vec![0; 4]))
        }
    }

    #[cfg(feature = "dev-tools")]
    struct Dumping(Arc<AtomicU32>);

    #[cfg(feature = "dev-tools")]
    impl super::FrameSink for Dumping {
        fn frame(&mut self, screen: &dyn Screen, _drawn: &crate::measure::Drawn<'_>) {
            drop(std::hint::black_box(screen.read_back()));
            allocate();
            self.0.fetch_add(1, Ordering::AcqRel);
        }
    }

    #[cfg(feature = "dev-tools")]
    fn app_region_count(in_build: bool, in_measure: bool) -> (Option<u64>, [u32; 3]) {
        let chart = ChartBuilder::new(120_000)
            .tap(Lane::new(1).unwrap(), TimeUs(1_000_000))
            .build()
            .unwrap();
        let (rule, device) = (rules::tapestry(), DeviceProfile::default());
        let (_logic, side) = Logic::<SourceReader>::new(
            &chart,
            &rule,
            &device,
            &InputStart::default(),
            Vec::new(),
            LogicConfig {
                judge: eval::JudgeAssist::Off,
                ln_mode: bms_model::LnMode::Ln,
                inputs: 0,
                effects: 16,
            },
            Vec::new(),
        )
        .unwrap();
        let counters = [(); 3].map(|()| Arc::new(AtomicU32::new(0)));
        let [draws, read_backs, sunk] = counters.clone();
        let make: MakeScreen = Box::new(move |_| {
            Ok(Box::new(Allocating {
                in_build,
                draws: Arc::clone(&draws),
                read_backs: Arc::clone(&read_backs),
            }) as Box<dyn Screen>)
        });
        let clock = QpcClock::start();
        let mut m = measure(clock);
        if in_measure {
            m.allocate_in_frames();
        }
        let link = spawn(
            make,
            Some(Arc::new(chart.clone())),
            None,
            clock,
            view(),
            m,
            Box::new(Dumping(sunk)),
        )
        .unwrap();
        link.send(RenderMsg::Play {
            state_origin: TimeUs(0),
            side,
            measure: play_measure(clock.now()),
        });
        let [_, _, sunk] = &counters;
        assert!(wait_until(|| sunk.load(Ordering::Acquire) >= 5));
        let fig = link.finish(clock.now()).expect("the play's figures");
        link.exit();
        (
            fig.render_app_allocations,
            counters.map(|c| c.load(Ordering::Acquire)),
        )
    }

    #[cfg(feature = "dev-tools")]
    #[test]
    fn the_app_region_leaves_out_drawing_and_the_frame_sink() {
        let (count, [draws, read_backs, sunk]) = app_region_count(false, false);
        assert_eq!(count, Some(0));
        assert!(draws >= 5 && read_backs >= 5 && sunk >= 5);
    }

    #[cfg(feature = "dev-tools")]
    #[test]
    fn the_app_region_counts_the_frame_build() {
        let (count, _) = app_region_count(true, false);
        assert!(count.is_some_and(|n| n > 0), "{count:?}");
    }

    #[cfg(feature = "dev-tools")]
    #[test]
    fn the_app_region_counts_the_frame_measurement() {
        let (count, _) = app_region_count(false, true);
        assert!(count.is_some_and(|n| n > 0), "{count:?}");
    }

    #[cfg(feature = "dev-tools")]
    #[test]
    fn a_plays_end_settles_its_captures_after_its_last_frame() {
        use crate::dev::scenario::{CaptureState, Captures, ScenarioFrames};
        let chart = ChartBuilder::new(120_000)
            .tap(Lane::new(1).unwrap(), TimeUs(1_000_000))
            .build()
            .unwrap();
        let (rule, device) = (rules::tapestry(), DeviceProfile::default());
        let (_logic, side) = Logic::<SourceReader>::new(
            &chart,
            &rule,
            &device,
            &InputStart::default(),
            Vec::new(),
            LogicConfig {
                judge: eval::JudgeAssist::Off,
                ln_mode: bms_model::LnMode::Ln,
                inputs: 0,
                effects: 16,
            },
            Vec::new(),
        )
        .unwrap();
        let dir = tempfile::tempdir().unwrap();
        let (taken, late) = (dir.path().join("taken.png"), dir.path().join("late.png"));
        let captures = Captures::of(vec![
            (TimeUs(2_900_000), taken.clone()),
            (TimeUs(0), late.clone()),
        ]);
        let draws = Arc::new(AtomicU32::new(0));
        let drawn = Arc::clone(&draws);
        let make: MakeScreen = Box::new(move |_| {
            Ok(Box::new(Allocating {
                in_build: false,
                draws: Arc::clone(&drawn),
                read_backs: Arc::new(AtomicU32::new(0)),
            }) as Box<dyn Screen>)
        });
        let clock = QpcClock::start();
        let link = spawn(
            make,
            Some(Arc::new(chart.clone())),
            None,
            clock,
            view(),
            measure(clock),
            Box::new(ScenarioFrames::new(captures.clone())),
        )
        .unwrap();
        captures.arm(0);
        captures.bind(1);
        link.send(RenderMsg::Play {
            state_origin: TimeUs(0),
            side,
            measure: play_measure(TimeUs(clock.now().0 - 3_000_000)),
        });
        assert!(link.finish(clock.now()).is_some());
        assert_eq!(captures.states()[0], CaptureState::Succeeded);
        assert!(std::fs::read(&taken).unwrap().starts_with(b"\x89PNG"));
        captures.arm(1);
        captures.bind(1);
        let after = draws.load(Ordering::Acquire);
        assert!(wait_until(|| draws.load(Ordering::Acquire) >= after + 2));
        assert_eq!(captures.states()[1], CaptureState::Bound(1));
        assert!(!late.exists());
        link.exit();
    }

    type Drew = (String, Option<Arc<game::ResultGraphs>>);

    struct Ends {
        drew: Arc<std::sync::Mutex<Vec<Drew>>>,
        hold: Arc<std::sync::atomic::AtomicBool>,
        release: std::sync::mpsc::Receiver<()>,
    }

    impl Screen for Ends {
        fn load(
            &mut self,
            _chart: &Chart,
            _section: Option<&eval::Section>,
        ) -> Result<(), RenderError> {
            Ok(())
        }
        fn wait(&self) -> bool {
            true
        }
        fn paced(&self) -> bool {
            false
        }
        fn build(&mut self, _f: &FrameInput<'_>) -> Result<(), skin_model::BuildError> {
            Ok(())
        }
        fn draw(&mut self) -> Result<FrameTiming, RenderError> {
            Ok(timing(true))
        }
        fn text(&mut self, _lines: &[&str]) -> Result<bool, RenderError> {
            panic!("an end page is drawn with its graphs")
        }
        fn end(&mut self, page: &super::EndPage) -> Result<render::FrameOutcome, RenderError> {
            let first = page.lines.first().cloned().unwrap_or_default();
            self.drew.lock().unwrap().push((first, page.graphs.clone()));
            if self.hold.swap(false, Ordering::SeqCst) {
                let _ = self.release.recv_timeout(Duration::from_secs(10));
            }
            Ok(render::FrameOutcome::Shown)
        }
        fn menu(
            &mut self,
            _page: &crate::menu_screen::MenuPage,
            _changed: bool,
        ) -> Result<FrameTiming, RenderError> {
            self.drew.lock().unwrap().push(("<menu>".to_owned(), None));
            Ok(timing(true))
        }
        #[cfg(feature = "dev-tools")]
        fn read_back(&self) -> Option<(u32, u32, Vec<u8>)> {
            None
        }
    }

    type Ended = (
        super::RenderLink,
        Arc<std::sync::Mutex<Vec<Drew>>>,
        Arc<std::sync::atomic::AtomicBool>,
        std::sync::mpsc::Sender<()>,
    );

    fn ends() -> Ended {
        let drew = Arc::new(std::sync::Mutex::new(Vec::new()));
        let hold = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (release, released) = std::sync::mpsc::channel();
        let mut released = Some(released);
        let (noted, held) = (Arc::clone(&drew), Arc::clone(&hold));
        let make: MakeScreen = Box::new(move |_| {
            let release = released.take().expect("built once");
            Ok(Box::new(Ends {
                drew: Arc::clone(&noted),
                hold: Arc::clone(&held),
                release,
            }) as Box<dyn Screen>)
        });
        let clock = QpcClock::start();
        let link = spawn(
            make,
            None,
            None,
            clock,
            view(),
            measure(clock),
            Box::new(NoFrames),
        )
        .unwrap();
        (link, drew, hold, release)
    }

    fn page(line: &str, graphs: Option<&Arc<game::ResultGraphs>>) -> super::EndPage {
        super::EndPage {
            lines: vec![line.to_owned()],
            graphs: graphs.cloned(),
            #[cfg(feature = "dev-tools")]
            id: None,
        }
    }

    fn graphs(reached: u16) -> Arc<game::ResultGraphs> {
        Arc::new(game::ResultGraphs {
            reached,
            ..game::ResultGraphs::EMPTY
        })
    }

    #[test]
    fn a_rearranged_chart_keeps_what_shows() {
        let (link, drew, _, _) = ends();
        let ends = || drew.lock().unwrap().iter().filter(|d| d.0 == "A").count();
        link.show_end(page("A", None));
        assert!(wait_until(|| ends() > 0));
        let chart = Arc::new(
            ChartBuilder::new(120_000)
                .tap(Lane::new(1).unwrap(), TimeUs(2_000_000))
                .build()
                .unwrap(),
        );
        link.rearrange(Arc::clone(&chart), None).unwrap();
        let after = ends();
        assert!(wait_until(|| ends() >= after + 2), "the end page stopped");
        link.load(chart, None).unwrap();
        let left = ends();
        std::thread::sleep(Duration::from_millis(200));
        assert!(ends() <= left + 1, "the end page drew on after a load");
        link.exit();
    }

    #[test]
    fn end_pages_reach_the_screen_with_their_graphs() {
        let (link, drew, _, _) = ends();
        let g = graphs(7);
        let last = |line: &str| {
            let drew = Arc::clone(&drew);
            let line = line.to_owned();
            move || drew.lock().unwrap().last().is_some_and(|d| d.0 == line)
        };
        link.show_end(page("A", Some(&g)));
        assert!(wait_until(last("A")));
        link.show_end(page("B", Some(&g)));
        assert!(wait_until(last("B")));
        link.show_end(page("C", None));
        assert!(wait_until(last("C")));
        let drew = drew.lock().unwrap().clone();
        let by = |line: &str| drew.iter().find(|d| d.0 == line).unwrap().1.clone();
        assert!(Arc::ptr_eq(&by("A").unwrap(), &g));
        assert!(Arc::ptr_eq(&by("B").unwrap(), &g));
        assert!(by("C").is_none());
        link.exit();
    }

    #[test]
    fn end_pages_coalesce_while_the_render_thread_stalls() {
        let (link, drew, hold, release) = ends();
        let first = graphs(1);
        hold.store(true, Ordering::SeqCst);
        link.show_end(page("first", Some(&first)));
        assert!(wait_until(|| !hold.load(Ordering::SeqCst)));
        let sent: Vec<_> = (2..=6).map(graphs).collect();
        for (i, g) in sent.iter().enumerate() {
            link.show_end(page(&format!("page {i}"), Some(g)));
        }
        assert_eq!(Arc::strong_count(&first), 3);
        for g in &sent[..4] {
            assert_eq!(Arc::strong_count(g), 1);
        }
        assert_eq!(Arc::strong_count(&sent[4]), 2);
        release.send(()).unwrap();
        assert!(wait_until(|| {
            drew.lock().unwrap().last().is_some_and(|d| d.0 == "page 4")
        }));
        let drew_lines: Vec<String> = drew.lock().unwrap().iter().map(|d| d.0.clone()).collect();
        assert!(
            drew_lines.iter().all(|l| l == "first" || l == "page 4"),
            "{drew_lines:?}"
        );
        assert_eq!(Arc::strong_count(&first), 2);
        link.exit();
    }

    #[test]
    fn a_left_end_screen_draws_no_stale_page() {
        for (stalled, retry) in [(true, true), (true, false), (false, true), (false, false)] {
            let (link, drew, hold, release) = ends();
            let old = graphs(1);
            hold.store(stalled, Ordering::SeqCst);
            link.show_end(page("old", Some(&old)));
            assert!(wait_until(|| !drew.lock().unwrap().is_empty()));
            let waiting = graphs(2);
            if stalled {
                link.show_end(page("waiting", Some(&waiting)));
                assert_eq!(Arc::strong_count(&waiting), 2);
            }
            link.clear_end();
            assert_eq!(Arc::strong_count(&waiting), 1);
            if retry {
                if stalled {
                    release.send(()).unwrap();
                }
                assert!(link.prepare().is_ok());
            } else {
                link.send(RenderMsg::Menu(Box::default()));
                if stalled {
                    release.send(()).unwrap();
                }
                assert!(wait_until(|| {
                    drew.lock().unwrap().iter().any(|d| d.0 == "<menu>")
                }));
            }
            let ends = |drew: &[Drew]| drew.iter().filter(|d| d.0 != "<menu>").count();
            let before = ends(&drew.lock().unwrap());
            std::thread::sleep(Duration::from_millis(100));
            let lines: Vec<String> = drew.lock().unwrap().iter().map(|d| d.0.clone()).collect();
            assert!(!lines.iter().any(|l| l == "waiting"), "{lines:?}");
            assert_eq!(ends(&drew.lock().unwrap()), before, "{lines:?}");
            if stalled {
                assert_eq!(before, 1, "{lines:?}");
            }
            if let Some(m) = lines.iter().position(|l| l == "<menu>") {
                assert!(lines[m..].iter().all(|l| l == "<menu>"), "{lines:?}");
            }
            let notes = drew
                .lock()
                .unwrap()
                .iter()
                .filter(|d| d.1.as_ref().is_some_and(|g| Arc::ptr_eq(g, &old)))
                .count();
            if stalled {
                assert_eq!(Arc::strong_count(&old), 1 + notes, "{retry}");
            }
            link.exit();
        }
    }
    #[cfg(feature = "dev-tools")]
    #[test]
    fn a_scripted_end_waits_for_its_page() {
        use crate::dev::STEP_TIMEOUT;
        use crate::play::scripted_end_over;
        let after = Duration::from_millis(300);
        let (link, _, hold, release) = ends();
        link.show_end(page("first", None));
        assert!(link.wait_end_drawn(Duration::from_secs(10)));
        assert!(!scripted_end_over(
            after,
            Duration::from_millis(299),
            &link,
            None
        ));
        assert!(scripted_end_over(after, after, &link, None));
        hold.store(true, Ordering::SeqCst);
        link.show_end(page("stuck", None));
        assert!(wait_until(|| !hold.load(Ordering::SeqCst)));
        link.show_end(page("waiting", None));
        assert!(!scripted_end_over(after, after, &link, None));
        assert!(!scripted_end_over(after, STEP_TIMEOUT - after, &link, None));
        assert!(scripted_end_over(after, STEP_TIMEOUT, &link, None));
        release.send(()).unwrap();
        assert!(wait_until(|| scripted_end_over(after, after, &link, None)));
        link.exit();
    }

    #[cfg(feature = "dev-tools")]
    #[test]
    fn a_scripted_end_waits_for_the_results_steps() {
        use crate::dev::SelectScript;
        use crate::play::scripted_end_over;
        let after = Duration::from_millis(300);
        let late = Duration::from_secs(5);
        let (link, _, _, _) = ends();
        link.show_end(page("first", None));
        assert!(link.wait_end_drawn(Duration::from_secs(10)));
        let mut script = SelectScript::parse("next,back").unwrap();
        assert!(!scripted_end_over(after, late, &link, Some(&script)));
        script.done();
        assert!(!scripted_end_over(after, late, &link, Some(&script)));
        script.left_result = true;
        assert!(scripted_end_over(after, late, &link, Some(&script)));
        script.left_result = false;
        script.done();
        assert!(scripted_end_over(after, late, &link, Some(&script)));
        link.exit();
    }

    #[cfg(feature = "dev-tools")]
    #[test]
    fn waiting_for_the_end_page_ends_when_drawn_or_at_its_bound() {
        let (link, drew, hold, release) = ends();
        link.show_end(page("first", None));
        assert!(link.wait_end_drawn(Duration::from_secs(10)));
        assert!(!drew.lock().unwrap().is_empty());
        hold.store(true, Ordering::SeqCst);
        link.show_end(page("stuck", None));
        assert!(wait_until(|| !hold.load(Ordering::SeqCst)));
        link.show_end(page("waiting", None));
        let began = Instant::now();
        assert!(!link.wait_end_drawn(Duration::from_millis(200)));
        assert!(began.elapsed() >= Duration::from_millis(200));
        release.send(()).unwrap();
        assert!(link.wait_end_drawn(Duration::from_secs(10)));
        assert_eq!(drew.lock().unwrap().last().unwrap().0, "waiting");
        link.exit();
    }

    #[test]
    fn a_cleared_page_is_not_drawn_again() {
        let (link, drew, hold, release) = ends();
        let count = |line: &str| drew.lock().unwrap().iter().filter(|d| d.0 == line).count();
        hold.store(true, Ordering::SeqCst);
        link.show_end(page("page 1", None));
        assert!(wait_until(|| !hold.load(Ordering::SeqCst)));
        link.show_end(page("page 2", None));
        link.show_end(page("page 3", None));
        hold.store(true, Ordering::SeqCst);
        release.send(()).unwrap();
        assert!(wait_until(|| !hold.load(Ordering::SeqCst)));
        assert_eq!(count("page 3"), 1);
        link.clear_end();
        release.send(()).unwrap();
        std::thread::sleep(Duration::from_millis(150));
        assert_eq!(count("page 3"), 1, "{:?}", drew.lock().unwrap());
        assert_eq!(count("page 2"), 0);

        let (link, drew, _, _) = ends();
        let count = |line: &str| drew.lock().unwrap().iter().filter(|d| d.0 == line).count();
        link.show_end(page("shown", None));
        assert!(wait_until(|| count("shown") >= 3));
        link.clear_end();
        std::thread::sleep(Duration::from_millis(50));
        let after = count("shown");
        std::thread::sleep(Duration::from_millis(150));
        assert_eq!(count("shown"), after);
        link.exit();
    }

    #[test]
    fn a_retry_leaves_the_end_screen_before_preparing() {
        let (link, drew, hold, release) = ends();
        hold.store(true, Ordering::SeqCst);
        link.show_end(page("shown", None));
        assert!(wait_until(|| !hold.load(Ordering::SeqCst)));
        link.show_end(page("waiting", None));
        let mut end_page = Some(super::EndPage::default());
        let resume = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(100));
            release.send(()).unwrap();
        });
        assert!(crate::play::prepare_render(&mut end_page, &link).is_ok());
        resume.join().unwrap();
        assert_eq!(end_page, None);
        std::thread::sleep(Duration::from_millis(100));
        let lines: Vec<String> = drew.lock().unwrap().iter().map(|d| d.0.clone()).collect();
        assert_eq!(lines, ["shown"]);
        link.exit();
    }

    struct Paced {
        drew: Arc<std::sync::Mutex<Vec<String>>>,
        grants: AtomicU32,
        hold: Arc<std::sync::atomic::AtomicBool>,
        release: std::sync::mpsc::Receiver<()>,
    }

    impl Paced {
        fn drawn(&self, what: String) {
            self.drew.lock().unwrap().push(what);
            self.grants.store(1, Ordering::SeqCst);
        }
    }

    impl Screen for Paced {
        fn load(
            &mut self,
            _chart: &Chart,
            _section: Option<&eval::Section>,
        ) -> Result<(), RenderError> {
            Ok(())
        }
        fn wait(&self) -> bool {
            let took = self
                .grants
                .try_update(Ordering::SeqCst, Ordering::SeqCst, |g| g.checked_sub(1));
            if took.is_err() {
                std::thread::sleep(Duration::from_millis(5));
                return false;
            }
            if self.hold.swap(false, Ordering::SeqCst) {
                let _ = self.release.recv_timeout(Duration::from_secs(10));
            }
            true
        }
        fn paced(&self) -> bool {
            true
        }
        fn build(&mut self, _f: &FrameInput<'_>) -> Result<(), skin_model::BuildError> {
            Ok(())
        }
        fn draw(&mut self) -> Result<FrameTiming, RenderError> {
            self.drawn("<play>".to_owned());
            Ok(timing(true))
        }
        fn text(&mut self, _lines: &[&str]) -> Result<bool, RenderError> {
            panic!("an end page is drawn with its graphs")
        }
        fn end(&mut self, page: &super::EndPage) -> Result<render::FrameOutcome, RenderError> {
            self.drawn(page.lines.first().cloned().unwrap_or_default());
            Ok(render::FrameOutcome::Shown)
        }
        fn menu(
            &mut self,
            _page: &crate::menu_screen::MenuPage,
            _changed: bool,
        ) -> Result<FrameTiming, RenderError> {
            self.drawn("<menu>".to_owned());
            Ok(timing(true))
        }
        #[cfg(feature = "dev-tools")]
        fn read_back(&self) -> Option<(u32, u32, Vec<u8>)> {
            None
        }
    }

    fn held_in_a_wait() -> (
        super::RenderLink,
        Arc<std::sync::Mutex<Vec<String>>>,
        std::sync::mpsc::Sender<()>,
    ) {
        let drew = Arc::new(std::sync::Mutex::new(Vec::new()));
        let hold = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (release, released) = std::sync::mpsc::channel();
        let mut released = Some(released);
        let (noted, held) = (Arc::clone(&drew), Arc::clone(&hold));
        let make: MakeScreen = Box::new(move |_| {
            let release = released.take().expect("built once");
            Ok(Box::new(Paced {
                drew: Arc::clone(&noted),
                grants: AtomicU32::new(1),
                hold: Arc::clone(&held),
                release,
            }) as Box<dyn Screen>)
        });
        let clock = QpcClock::start();
        let link = spawn(
            make,
            None,
            None,
            clock,
            view(),
            measure(clock),
            Box::new(NoFrames),
        )
        .unwrap();
        link.show_end(page("result", None));
        assert!(drawn(&drew, "result"));
        hold.store(true, Ordering::SeqCst);
        assert!(wait_until(|| !hold.load(Ordering::SeqCst)));
        (link, drew, release)
    }

    fn drawn(drew: &std::sync::Mutex<Vec<String>>, what: &str) -> bool {
        wait_until(|| drew.lock().unwrap().iter().any(|d| d == what))
    }

    #[test]
    fn a_menu_entered_during_an_end_frame_wait_is_drawn() {
        let (link, drew, release) = held_in_a_wait();
        link.clear_end();
        link.send(RenderMsg::Menu(Box::default()));
        release.send(()).unwrap();
        assert!(drawn(&drew, "<menu>"), "{:?}", drew.lock().unwrap());
        let drew = drew.lock().unwrap().clone();
        let menu = drew.iter().position(|d| d == "<menu>").unwrap();
        assert!(drew[menu..].iter().all(|d| d != "result"), "{drew:?}");
        link.exit();
    }

    #[test]
    fn a_retry_during_an_end_frame_wait_draws_its_play() {
        let chart = ChartBuilder::new(120_000)
            .tap(Lane::new(1).unwrap(), TimeUs(1_000_000))
            .build()
            .unwrap();
        let (rule, device) = (rules::tapestry(), DeviceProfile::default());
        let (_logic, side) = Logic::<SourceReader>::new(
            &chart,
            &rule,
            &device,
            &InputStart::default(),
            Vec::new(),
            LogicConfig {
                judge: eval::JudgeAssist::Off,
                ln_mode: bms_model::LnMode::Ln,
                inputs: 0,
                effects: 16,
            },
            Vec::new(),
        )
        .unwrap();
        let (link, drew, release) = held_in_a_wait();
        let resume = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(100));
            release.send(()).unwrap();
        });
        let mut end_page = Some(super::EndPage::default());
        assert!(crate::play::prepare_render(&mut end_page, &link).is_ok());
        resume.join().unwrap();
        let clock = QpcClock::start();
        link.send(RenderMsg::Play {
            state_origin: TimeUs(0),
            side,
            measure: play_measure(clock.now()),
        });
        assert!(drawn(&drew, "<play>"), "{:?}", drew.lock().unwrap());
        link.exit();
    }

    #[test]
    fn extent_publishes_coalesce() {
        let extent = super::Extent::default();
        assert_eq!(extent.latest(), None);
        extent.publish(640, 480);
        assert_eq!(extent.latest(), Some((640, 480)));
        let (tx, rx) = std::sync::mpsc::channel();
        *extent.wake.lock().unwrap() = Some(tx);
        extent.publish(800, 600);
        assert!(matches!(rx.try_recv(), Ok(RenderMsg::Resize)));
        assert_eq!(extent.latest(), Some((800, 600)));
        extent.publish(0, 0);
        extent.publish(2_560, 1_080);
        assert!(rx.try_recv().is_err(), "one wake for three publishes");
        extent.acknowledge();
        assert_eq!(extent.latest(), Some((2_560, 1_080)));
        extent.publish(u32::MAX, 1);
        assert!(matches!(rx.try_recv(), Ok(RenderMsg::Resize)));
        assert!(rx.try_recv().is_err());
        extent.acknowledge();
        assert_eq!(extent.latest(), Some((u32::MAX, 1)));
    }

    type Applied = Arc<std::sync::Mutex<Vec<(u32, u32, u32)>>>;

    fn resizing_thread() -> (super::RenderLink, Applied) {
        let resized = Arc::new(std::sync::Mutex::new(Vec::new()));
        let r = Arc::clone(&resized);
        let make: MakeScreen = Box::new(move |_| {
            Ok(Box::new(Resizing {
                id: 1,
                size: (1_920, 1_080),
                resized: Arc::clone(&r),
                frames: Arc::new(std::sync::Mutex::new(Vec::new())),
                waited_minimized: Arc::new(AtomicU32::new(0)),
                fail: Arc::new(AtomicBool::new(false)),
            }) as Box<dyn Screen>)
        });
        let clock = QpcClock::start();
        let link = spawn(
            make,
            None,
            None,
            clock,
            view(),
            measure(clock),
            Box::new(NoFrames),
        )
        .unwrap();
        (link, resized)
    }

    #[test]
    fn publishes_during_registration_still_wake_the_render_thread() {
        let (link, resized) = resizing_thread();
        let last = || resized.lock().unwrap().last().copied();
        for round in 1..=100 {
            let extent = Arc::new(super::Extent::default());
            let start = Arc::new(std::sync::Barrier::new(2));
            let (published, go) = (Arc::clone(&extent), Arc::clone(&start));
            let publisher = std::thread::spawn(move || {
                go.wait();
                for w in 1..=200 {
                    published.publish(w, 1);
                }
            });
            start.wait();
            link.follow(&extent);
            publisher.join().unwrap();
            link.end_loading().unwrap();
            extent.publish(4_096, round);
            assert!(
                wait_until(|| last() == Some((1, 4_096, round))),
                "{round}: {:?}",
                last()
            );
        }
        link.exit();
    }

    #[test]
    fn a_new_render_thread_is_woken_after_the_last_ended() {
        let extent = Arc::new(super::Extent::default());
        let (first, _) = resizing_thread();
        first.follow(&extent);
        first.end_loading().unwrap();
        assert_eq!(first.exit(), super::RenderEnd::Joined);
        extent.publish(800, 600);
        let (second, resized) = resizing_thread();
        let last = || resized.lock().unwrap().last().copied();
        second.follow(&extent);
        assert!(wait_until(|| last() == Some((1, 800, 600))), "{:?}", last());
        second.end_loading().unwrap();
        extent.publish(1_280, 720);
        assert!(
            wait_until(|| last() == Some((1, 1_280, 720))),
            "{:?}",
            last()
        );
        second.exit();
    }

    #[test]
    fn a_slot_followed_again_is_woken() {
        let (link, resized) = resizing_thread();
        let last = || resized.lock().unwrap().last().copied();
        let (a, b) = (
            Arc::new(super::Extent::default()),
            Arc::new(super::Extent::default()),
        );
        link.follow(&a);
        link.follow(&b);
        a.publish(800, 600);
        link.follow(&a);
        assert!(wait_until(|| last() == Some((1, 800, 600))), "{:?}", last());
        link.end_loading().unwrap();
        a.publish(1_280, 720);
        assert!(
            wait_until(|| last() == Some((1, 1_280, 720))),
            "{:?}",
            last()
        );
        link.exit();
    }

    struct Resizing {
        id: u32,
        size: (u32, u32),
        resized: Arc<std::sync::Mutex<Vec<(u32, u32, u32)>>>,
        frames: Arc<std::sync::Mutex<Vec<bool>>>,
        waited_minimized: Arc<AtomicU32>,
        fail: Arc<AtomicBool>,
    }

    impl Screen for Resizing {
        fn load(
            &mut self,
            _chart: &Chart,
            _section: Option<&eval::Section>,
        ) -> Result<(), RenderError> {
            Ok(())
        }
        fn wait(&self) -> bool {
            if self.minimized() {
                self.waited_minimized.fetch_add(1, Ordering::SeqCst);
            }
            true
        }
        fn paced(&self) -> bool {
            true
        }
        fn build(&mut self, _f: &FrameInput<'_>) -> Result<(), skin_model::BuildError> {
            Ok(())
        }
        fn draw(&mut self) -> Result<FrameTiming, RenderError> {
            Ok(timing(true))
        }
        fn text(&mut self, _lines: &[&str]) -> Result<bool, RenderError> {
            Ok(true)
        }
        fn menu(
            &mut self,
            _page: &crate::menu_screen::MenuPage,
            _changed: bool,
        ) -> Result<FrameTiming, RenderError> {
            if self.fail.swap(false, Ordering::SeqCst) {
                return Err(RenderError::SurfaceLost);
            }
            let minimized = self.minimized();
            self.frames.lock().unwrap().push(minimized);
            Ok(timing(!minimized))
        }
        fn resize(&mut self, width: u32, height: u32) {
            self.resized.lock().unwrap().push((self.id, width, height));
            self.size = (width, height);
        }
        fn minimized(&self) -> bool {
            self.size.0 == 0 || self.size.1 == 0
        }
        #[cfg(feature = "dev-tools")]
        fn read_back(&self) -> Option<(u32, u32, Vec<u8>)> {
            None
        }
    }

    #[test]
    fn the_render_thread_follows_the_newest_size() {
        let resized = Arc::new(std::sync::Mutex::new(Vec::new()));
        let frames = Arc::new(std::sync::Mutex::new(Vec::new()));
        let waited_minimized = Arc::new(AtomicU32::new(0));
        let fail = Arc::new(AtomicBool::new(false));
        let builds = Arc::new(AtomicU32::new(0));
        let (r, f, w, x, b) = (
            Arc::clone(&resized),
            Arc::clone(&frames),
            Arc::clone(&waited_minimized),
            Arc::clone(&fail),
            Arc::clone(&builds),
        );
        let make: MakeScreen = Box::new(move |_| {
            Ok(Box::new(Resizing {
                id: b.fetch_add(1, Ordering::SeqCst) + 1,
                size: (1_920, 1_080),
                resized: Arc::clone(&r),
                frames: Arc::clone(&f),
                waited_minimized: Arc::clone(&w),
                fail: Arc::clone(&x),
            }) as Box<dyn Screen>)
        });
        let clock = QpcClock::start();
        let link = spawn(
            make,
            None,
            None,
            clock,
            view(),
            measure(clock),
            Box::new(NoFrames),
        )
        .unwrap();
        let last = || resized.lock().unwrap().last().copied();
        let extent = Arc::new(super::Extent::default());
        extent.publish(800, 600);
        link.follow(&extent);
        link.send(RenderMsg::Menu(Box::default()));
        assert!(wait_until(|| last() == Some((1, 800, 600))));
        extent.publish(0, 0);
        assert!(wait_until(|| last() == Some((1, 0, 0))));
        let before = frames.lock().unwrap().len();
        assert!(wait_until(|| frames.lock().unwrap().len() >= before + 3));
        assert!(frames.lock().unwrap().last() == Some(&true));
        assert!(link.prepare().is_ok());
        link.send(RenderMsg::Menu(Box::default()));
        assert_eq!(waited_minimized.load(Ordering::SeqCst), 0);
        for size in [(1_024, 768), (1_280, 720), (2_560, 1_080)] {
            extent.publish(size.0, size.1);
        }
        assert!(wait_until(|| last() == Some((1, 2_560, 1_080))));
        let before = frames.lock().unwrap().len();
        assert!(wait_until(|| frames.lock().unwrap().len() > before));
        assert!(frames.lock().unwrap().last() == Some(&false));
        fail.store(true, Ordering::SeqCst);
        assert!(wait_until(|| link.failed()));
        assert!(link.prepare().is_ok());
        link.send(RenderMsg::Menu(Box::default()));
        assert!(wait_until(|| last() == Some((2, 2_560, 1_080))));
        link.exit();
        let resized = resized.lock().unwrap().clone();
        assert!(resized.windows(2).all(|p| p[0] != p[1]), "{resized:?}");
        assert_eq!(resized.first(), Some(&(1, 800, 600)));
        assert_eq!(resized.iter().filter(|r| r.0 == 2).count(), 1);
        assert_eq!(builds.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn loading_follows_a_minimized_window_and_its_handshakes_complete() {
        let resized = Arc::new(std::sync::Mutex::new(Vec::new()));
        let frames = Arc::new(std::sync::Mutex::new(Vec::new()));
        let waited_minimized = Arc::new(AtomicU32::new(0));
        let (r, f, w) = (
            Arc::clone(&resized),
            Arc::clone(&frames),
            Arc::clone(&waited_minimized),
        );
        let make: MakeScreen = Box::new(move |_| {
            Ok(Box::new(Resizing {
                id: 1,
                size: (1_920, 1_080),
                resized: Arc::clone(&r),
                frames: Arc::clone(&f),
                waited_minimized: Arc::clone(&w),
                fail: Arc::new(AtomicBool::new(false)),
            }) as Box<dyn Screen>)
        });
        let link = spawn_empty(make);
        let last = || resized.lock().unwrap().last().copied();
        let drawn = || frames.lock().unwrap().len();
        let extent = Arc::new(super::Extent::default());
        link.follow(&extent);
        link.loading().show(one_line("A"));
        assert!(wait_until(|| drawn() > 0));
        extent.publish(0, 0);
        assert!(wait_until(|| last() == Some((1, 0, 0))));
        let from = drawn();
        assert!(wait_until(|| drawn() >= from + 3));
        assert_eq!(frames.lock().unwrap().last(), Some(&true));
        assert!(link.prepare().is_ok());
        link.end_loading().unwrap();
        assert_eq!(waited_minimized.load(Ordering::SeqCst), 0);
        extent.publish(1_280, 720);
        assert!(wait_until(|| last() == Some((1, 1_280, 720))));
        link.loading().show(one_line("B"));
        let from = drawn();
        assert!(wait_until(|| drawn() > from));
        assert_eq!(frames.lock().unwrap().last(), Some(&false));
        link.end_loading().unwrap();
        link.exit();
    }

    pub(crate) fn bundle() -> Arc<render::SkinBundle> {
        bundle_closing(None)
    }

    pub(crate) fn bundle_closing(close: Option<TimeUs>) -> Arc<render::SkinBundle> {
        bundle_declaring(close, None)
    }

    pub(crate) fn bundle_declaring(
        close: Option<TimeUs>,
        loadend: Option<TimeUs>,
    ) -> Arc<render::SkinBundle> {
        bundle_ending(close, loadend, skin_model::PlayEnding::default())
    }

    pub(crate) fn bundle_ending(
        close: Option<TimeUs>,
        loadend: Option<TimeUs>,
        ending: skin_model::PlayEnding,
    ) -> Arc<render::SkinBundle> {
        use skin_model::{Anchor, AtlasLimits, Fit, Region, RegionDef, Sheet, SkinDef, Variant};
        let sheet = Sheet::new(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")),
            Vec::new(),
            Vec::new(),
        )
        .unwrap();
        let skin = skin_model::Skin::new(SkinDef {
            fit: Fit::Fixed,
            regions: [RegionDef {
                anchor: Anchor::TopLeft,
                optional: false,
            }; Region::COUNT],
            whens: Vec::new(),
            sheet,
            lanes: None,
            elements: Vec::new(),
            widgets: skin_model::WidgetDefs::default(),
            bomb_up_to: None,
            close,
            loadend,
            present: None,
        })
        .unwrap()
        .with_play_ending(ending);
        let limits = AtlasLimits {
            max_side: 256,
            max_layers: 4,
            reserved_layers: 1,
        };
        let atlas = skin.atlas(Variant::Lo, limits, &|| false).unwrap();
        let clips = render::ClipTable::new(Vec::new()).unwrap();
        Arc::new(
            render::SkinBundle::new(Arc::new(skin), atlas, clips, skin_model::Side::Right).unwrap(),
        )
    }

    fn titled(chart: &Chart) -> AttemptContext {
        preset_attempt(chart, &rules::tapestry(), None, "T")
    }

    type Log = Arc<std::sync::Mutex<Vec<String>>>;

    pub(crate) type TextsAsked = Arc<std::sync::Mutex<Vec<(u64, Option<u64>)>>>;

    pub(crate) struct Installer {
        device: u64,
        shared: Installers,
        staged: Option<(ScreenKind, render::Installation)>,
        installed: super::Committed,
        held: Option<u64>,
        target: [u32; 2],
        staged_score: Option<skin_model::ScoreBasis>,
        staged_pace: Option<Vec<u32>>,
        staged_token: Option<render::PreparedToken>,
    }

    impl Installer {
        fn note(&self, step: &str) {
            self.shared
                .log
                .lock()
                .unwrap()
                .push(format!("{} {step}", self.device));
        }
    }

    impl Screen for Installer {
        fn chart_manifest(&mut self, _generation: u64, manifest: crate::bga::Manifest) {
            self.note("manifest");
            let files = manifest.files.iter().flatten().count();
            self.shared.manifests.lock().unwrap().push(files);
        }
        fn pool(&self) -> Option<render::PoolLayout> {
            *self.shared.pool.lock().unwrap()
        }
        fn write_pool_slot(
            &mut self,
            generation: u64,
            slot: u16,
            _fits: [Option<&skin_model::chart_image::Fitted>; 2],
        ) -> Result<(), render::PoolWriteError> {
            if self
                .pool()
                .is_none_or(|p| p.generation != generation || slot >= p.slots)
            {
                return Err(render::PoolWriteError::Stale);
            }
            self.shared
                .pool_writes
                .lock()
                .unwrap()
                .push((generation, slot));
            Ok(())
        }
        fn resize(&mut self, width: u32, height: u32) {
            if width > 0 && height > 0 {
                self.target = [width, height];
            }
        }
        fn target(&self) -> [u32; 2] {
            self.target
        }
        fn load(
            &mut self,
            chart: &Chart,
            section: Option<&eval::Section>,
        ) -> Result<(), RenderError> {
            self.shared
                .chart_loads
                .lock()
                .unwrap()
                .push((std::ptr::from_ref(chart) as usize, section.is_some()));
            if self
                .shared
                .lose_chart_loads
                .try_update(Ordering::AcqRel, Ordering::Acquire, |n| n.checked_sub(1))
                .is_ok()
            {
                return Err(RenderError::SurfaceLost);
            }
            if self.shared.refuse_chart_loads.load(Ordering::Acquire) {
                return Err(RenderError::Skin(render::SkinError {
                    reason: "refused".to_owned(),
                }));
            }
            if self.shared.hold_load.load(Ordering::Acquire) {
                self.shared.load_held.store(true, Ordering::Release);
                while self.shared.hold_load.load(Ordering::Acquire) {
                    std::thread::park_timeout(Duration::from_millis(1));
                }
            }
            Ok(())
        }
        fn prepare_attempt(
            &mut self,
            a: &render::AttemptInput<'_>,
            skin: Option<&Arc<render::SkinBundle>>,
            request: u64,
            _lifetime: Option<u64>,
        ) -> Option<Result<Preparation, RenderError>> {
            if self.shared.hold.load(Ordering::Acquire) {
                return None;
            }
            if self.shared.wait_manifest.load(Ordering::Acquire)
                && self.shared.manifests.lock().unwrap().is_empty()
            {
                return None;
            }
            assert!(
                !self.shared.panic_prepare.swap(false, Ordering::AcqRel),
                "the render thread panics for the test"
            );
            let hold = self.shared.hold_staged.load(Ordering::Acquire) == request;
            if hold && self.held == Some(request) {
                return None;
            }
            assert!(skin.is_some() || self.installed.get(ScreenKind::Play).is_some());
            if let Some(skin) = skin
                && self
                    .shared
                    .refuse_staging
                    .lock()
                    .unwrap()
                    .as_ref()
                    .is_some_and(|r| Arc::ptr_eq(r, skin))
            {
                self.note(&format!("refuse staging {request}"));
                return Some(Ok(crate::render_side::refusal("staging refused (test)")));
            }
            self.note(&format!(
                "prepare {request} {:?} {}",
                a.context.scratch, a.text.title
            ));
            self.shared
                .bga_shown
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push(a.context.bga_shown);
            self.staged_score = Some(a.context.score.basis);
            self.staged_pace = a.context.score.pace.map(<[u32]>::to_vec);
            if let Some(skin) = skin {
                self.staged = Some((
                    ScreenKind::Play,
                    render::Installation::new(Arc::clone(skin)),
                ));
                *self.shared.staging.lock().unwrap() = Some(Arc::clone(skin));
                self.staged_token = Some(render::PreparedToken {
                    request,
                    device: self.device,
                    kind: ScreenKind::Play,
                });
            }
            if hold {
                self.held = Some(request);
                return None;
            }
            Some(Ok(Preparation::Ready))
        }
        fn device(&self) -> u64 {
            self.device
        }
        fn commit(&mut self, token: render::PreparedToken) -> Result<(), render::CommitError> {
            if token.device != self.device {
                return Err(render::CommitError::Device);
            }
            self.note(&format!("commit {}", token.request));
            while self.shared.hold_commit.load(Ordering::Acquire) {
                self.shared.commit_held.store(true, Ordering::Release);
                std::thread::sleep(Duration::from_millis(1));
            }
            self.staged_token = None;
            if let Some((kind, staged)) = self.staged.take() {
                if kind == ScreenKind::Play {
                    *self.shared.play.lock().unwrap() = Some(Arc::clone(staged.bundle()));
                }
                self.installed.set(kind, Some(staged));
            }
            *self.shared.staging.lock().unwrap() = None;
            if token.kind == ScreenKind::Play
                && let Some(score) = self.staged_score.take()
            {
                self.shared.committed_scores.lock().unwrap().push(score);
                let pace = self.staged_pace.take();
                self.shared.committed_paces.lock().unwrap().push(pace);
            }
            Ok(())
        }
        fn abandon(&mut self, request: u64) {
            self.note(&format!("abandon {request}"));
        }
        fn discard(&mut self) {
            self.note("discard");
            if self.shared.fill_on_discard.load(Ordering::Acquire) {
                self.shared.filled.fetch_add(1, Ordering::AcqRel);
            }
            self.staged = None;
            self.staged_score = None;
            self.staged_pace = None;
            self.staged_token = None;
            *self.shared.staging.lock().unwrap() = None;
        }
        fn begin_bga(&mut self, pages: u32) -> Result<skin_model::bga::BgaKey, render::BgaFault> {
            let mut b = self.shared.bga.lock().unwrap();
            b.arrays += 1;
            b.live = Some(b.arrays);
            b.begins.push(pages);
            Ok(skin_model::bga::BgaKey {
                renderer: self.device,
                array: b.arrays,
            })
        }
        fn stage_bga_cells(
            &mut self,
            key: skin_model::bga::BgaKey,
            cells: Vec<(skin_model::bga::CellPlace, Vec<u8>)>,
        ) -> Result<(), render::BgaFault> {
            let mut b = self.shared.bga.lock().unwrap();
            b.pending = None;
            if b.live != Some(key.array) {
                return Err(render::BgaFault::Stale);
            }
            let mut bytes = 0;
            for (place, texels) in &cells {
                let [w, h] = place.padded();
                if texels.len() != usize::try_from(u64::from(w) * u64::from(h) * 4).unwrap() {
                    return Err(render::BgaFault::Cell);
                }
                bytes += texels.len();
            }
            let boundaries = b.boundaries_per_batch;
            b.pending = Some((key.array, cells.len(), bytes, boundaries));
            Ok(())
        }
        fn upload_boundary(
            &mut self,
            _past: &mut dyn render::UploadGate,
            slice: Duration,
        ) -> render::Uploaded {
            let us = u64::try_from(slice.as_micros()).unwrap();
            self.shared.slice_us.store(us, Ordering::SeqCst);
            self.shared.slice_boundaries.fetch_add(1, Ordering::SeqCst);
            let bga = (|| {
                let mut b = self.shared.bga.lock().unwrap();
                let Some((array, cells, bytes, left)) = b.pending else {
                    return render::BgaStep::Idle;
                };
                b.boundaries += 1;
                if b.live != Some(array) {
                    b.pending = None;
                    return render::BgaStep::Done(Err(render::BgaFault::Stale));
                }
                if left > 0 {
                    b.pending = Some((array, cells, bytes, left - 1));
                    return render::BgaStep::Pending;
                }
                b.pending = None;
                b.cells += u32::try_from(cells).unwrap();
                b.batches.push((cells, bytes));
                render::BgaStep::Done(Ok(()))
            })();
            render::Uploaded {
                bga,
                staged: None,
                text: None,
                chart: None,
                pages: None,
            }
        }
        fn upload_state(&self) -> render::UploadState {
            if self.shared.bga.lock().unwrap().pending.is_some() {
                render::UploadState::Ready
            } else {
                render::UploadState::Idle
            }
        }
        fn cancel_bga_upload(&mut self) {
            let mut b = self.shared.bga.lock().unwrap();
            if b.pending.take().is_some() {
                b.cancelled += 1;
            }
        }
        fn publish_bga(
            &mut self,
            key: Option<skin_model::bga::BgaKey>,
            entries: Vec<skin_model::bga::BgaEntry>,
        ) -> Result<Arc<skin_model::bga::BgaTable>, render::BgaFault> {
            let mut b = self.shared.bga.lock().unwrap();
            let table = skin_model::bga::BgaTable::new(entries);
            let table = match key {
                Some(k) if b.live == Some(k.array) => table.keyed(k),
                Some(_) => return Err(render::BgaFault::Stale),
                None => {
                    b.live = None;
                    table
                }
            };
            let table = Arc::new(table);
            b.published.push(Arc::clone(&table));
            Ok(table)
        }
        fn published_bga(
            &self,
            key: skin_model::bga::BgaKey,
        ) -> Option<Arc<skin_model::bga::BgaTable>> {
            let b = self.shared.bga.lock().unwrap();
            b.current().filter(|t| t.key() == Some(key)).cloned()
        }
        fn drop_bga(&mut self) {
            let mut b = self.shared.bga.lock().unwrap();
            b.live = None;
        }
        fn install(
            &mut self,
            kind: ScreenKind,
            skin: &Arc<render::SkinBundle>,
            request: u64,
        ) -> Result<Preparation, RenderError> {
            let request = match kind {
                ScreenKind::Play => request.to_string(),
                _ => format!("{kind:?} {request}"),
            };
            while self.shared.hold_install.load(Ordering::Acquire) {
                self.shared.install_held.store(true, Ordering::Release);
                std::thread::sleep(Duration::from_millis(1));
            }
            if self.shared.fail.load(Ordering::Acquire) {
                self.note(&format!("fail {request}"));
                return Err(RenderError::SurfaceLost);
            }
            if self.shared.refuse_install.load(Ordering::Acquire) {
                self.note(&format!("refuse {request}"));
                return Ok(super::refusal("the skin cannot be installed"));
            }
            self.note(&format!("install {request}"));
            self.staged = Some((kind, render::Installation::new(Arc::clone(skin))));
            Ok(Preparation::Ready)
        }
        fn installation(&self, kind: ScreenKind) -> Option<render::Installation> {
            self.installed.get(kind).cloned()
        }
        fn atlas_limits(&self) -> Option<skin_model::AtlasLimits> {
            Some(skin_model::AtlasLimits {
                max_side: 8_192,
                max_layers: 256,
                reserved_layers: render::RESERVED_LAYERS,
            })
        }
        fn restore(
            &mut self,
            kind: ScreenKind,
            installation: &render::Installation,
        ) -> Result<(), RenderError> {
            match kind {
                ScreenKind::Play => self.note("restore"),
                _ => self.note(&format!("restore {kind:?}")),
            }
            if *self.shared.refuse_restore.lock().unwrap() == Some(kind) {
                return Err(RenderError::Admission {
                    kind,
                    needed: render::SHARED_TEXELS + 1,
                    limit: render::SHARED_TEXELS,
                });
            }
            if *self.shared.fail_restore.lock().unwrap() == Some(kind) {
                return Err(RenderError::SurfaceLost);
            }
            if kind == ScreenKind::Play {
                *self.shared.play.lock().unwrap() = Some(Arc::clone(installation.bundle()));
            }
            self.installed.set(kind, Some(installation.clone()));
            self.shared
                .restored
                .lock()
                .unwrap()
                .push((kind, installation.clone()));
            Ok(())
        }
        fn remove(&mut self, kind: ScreenKind) {
            self.note(&format!("remove {kind:?}"));
            while self.shared.hold_remove.load(Ordering::Acquire) {
                self.shared.remove_held.store(true, Ordering::Release);
                std::thread::sleep(Duration::from_millis(1));
            }
            self.installed.clear(kind);
        }
        fn wait(&self) -> bool {
            self.shared.waits.fetch_add(1, Ordering::AcqRel);
            while self.shared.pace.load(Ordering::Acquire) {
                let permits = &self.shared.permits;
                if permits
                    .try_update(Ordering::AcqRel, Ordering::Acquire, |n| n.checked_sub(1))
                    .is_ok()
                {
                    break;
                }
                self.shared.held.store(true, Ordering::Release);
                std::thread::sleep(Duration::from_millis(1));
            }
            self.shared.held.store(false, Ordering::Release);
            true
        }
        fn paced(&self) -> bool {
            self.shared.pace.load(Ordering::Acquire)
        }
        fn launch_holds(&self) -> bool {
            self.shared.launch.load(Ordering::Acquire)
        }
        fn splash(
            &mut self,
            _alpha: u8,
            _step: &str,
        ) -> Option<Result<render::FrameOutcome, RenderError>> {
            let shown = self.shared.splash.load(Ordering::Acquire);
            if shown {
                self.shared.splashes.fetch_add(1, Ordering::AcqRel);
            }
            shown.then_some(Ok(render::FrameOutcome::Shown))
        }
        fn selection(
            &mut self,
            update: &crate::selection_skin::SelectionUpdate,
            logic: Option<&mut crate::selection_skin::SelectionLogic>,
            changed: bool,
            now: TimeUs,
            app: skin_model::AppReadouts,
        ) -> Result<crate::selection_skin::SelectionDrawn, RenderError> {
            if self.shared.fail.load(Ordering::Acquire) {
                return Err(RenderError::SurfaceLost);
            }
            let logic = logic.filter(|_| self.installed.get(ScreenKind::Selection).is_some());
            let state = logic.as_ref().map(|l| l.id);
            let seen = SelectionSeen {
                device: self.device,
                lifetime: update.lifetime,
                revision: update.revision,
                state,
                changed,
                events: update.events,
                now,
                app,
            };
            self.shared.selections.lock().unwrap().push(seen);
            if changed {
                self.shared.updates.lock().unwrap().push(update.clone());
            }
            let mut skinned = false;
            if let Some(logic) = logic.filter(|_| state.is_some()) {
                let skin = Arc::clone(logic.bundle.skin());
                if skin
                    .update_selection(&mut logic.sel, &update.view, &update.labels)
                    .is_ok()
                {
                    let mut batch = skin_model::QuadBatch::with_capacity(
                        skin.quad_capacity(),
                        skin.run_capacity(),
                    );
                    let frame = skin_model::SelectionFrame {
                        now,
                        target: [1_920, 1_080],
                        layout: &skin_model::Layout::AUTHOR,
                        timers: update.events.timers(),
                        app,
                        pointer: logic.pointer,
                    };
                    if skin
                        .build_selection(&mut logic.sel, &frame, logic.bundle.uvs(), &mut batch)
                        .is_ok()
                    {
                        skinned = true;
                        let rects = batch.quads().iter().map(|q| q.rect).collect();
                        self.shared.built.lock().unwrap().push((seen, now, rects));
                    }
                }
            }
            let refused = (state.is_some() && self.shared.refuse_selection.load(Ordering::Acquire))
                .then(|| "refused for the test".to_owned());
            Ok(crate::selection_skin::SelectionDrawn {
                timing: timing(!self.shared.unpresented_selection.load(Ordering::Acquire)),
                skinned: skinned && refused.is_none(),
                refused,
            })
        }
        fn build(&mut self, f: &FrameInput<'_>) -> Result<(), skin_model::BuildError> {
            let mut seen = self.shared.screen_clocks.lock().unwrap();
            if seen.len() < seen.capacity() {
                seen.push((f.app.uptime_us, f.screen_us, f.now));
            }
            Ok(())
        }
        fn draw(&mut self) -> Result<FrameTiming, RenderError> {
            if self.shared.fail.load(Ordering::Acquire) {
                return Err(RenderError::SurfaceLost);
            }
            Ok(timing(true))
        }
        fn text(&mut self, _lines: &[&str]) -> Result<bool, RenderError> {
            Ok(true)
        }
        fn end(&mut self, _page: &super::EndPage) -> Result<render::FrameOutcome, RenderError> {
            self.shared.ends.fetch_add(1, Ordering::AcqRel);
            Ok(self
                .shared
                .end_outcomes
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or(render::FrameOutcome::Shown))
        }
        fn menu(
            &mut self,
            page: &crate::menu_screen::MenuPage,
            _changed: bool,
        ) -> Result<FrameTiming, RenderError> {
            if self.shared.fail.load(Ordering::Acquire) {
                return Err(RenderError::SurfaceLost);
            }
            let first = page
                .lines
                .first()
                .map_or_else(String::new, |l| l.text.clone());
            self.shared.menu_frames.lock().unwrap().push(first);
            Ok(timing(!self.shared.unpresented.load(Ordering::Acquire)))
        }
        fn loading(
            &mut self,
            _page: &crate::menu_screen::MenuPage,
            update: Option<&LoadingUpdate>,
            _changed: bool,
            frame: &render::LoadingFrame<'_>,
        ) -> Result<Result<FrameTiming, skin_model::BuildError>, RenderError> {
            if self.shared.fail.load(Ordering::Acquire) {
                return Err(RenderError::SurfaceLost);
            }
            self.shared.loading.fetch_add(1, Ordering::AcqRel);
            self.shared.origins.lock().unwrap().push((
                self.device,
                frame.lifetime,
                frame.load.since,
            ));
            self.shared.loading_seen.lock().unwrap().push((
                frame.lifetime,
                update.map(|u| u.settings),
                frame.covers,
            ));
            while self.shared.stall.load(Ordering::Acquire) {
                self.shared.stalled.store(true, Ordering::Release);
                std::thread::sleep(Duration::from_millis(1));
            }
            self.shared.stalled.store(false, Ordering::Release);
            if self.shared.refuse_loading.load(Ordering::Acquire) {
                return Ok(Err(skin_model::BuildError::InvalidReadouts));
            }
            Ok(Ok(timing(!self.shared.unpresented.load(Ordering::Acquire))))
        }
        fn loading_staged(
            &mut self,
            page: &crate::menu_screen::MenuPage,
            update: Option<&LoadingUpdate>,
            changed: bool,
            frame: &render::LoadingFrame<'_>,
            token: render::PreparedToken,
        ) -> Result<Result<FrameTiming, skin_model::BuildError>, RenderError> {
            self.shared
                .staged_frames
                .lock()
                .unwrap()
                .push((frame.lifetime, token.request));
            self.loading(page, update, changed, frame)
        }
        fn staged_token(&self) -> Option<render::PreparedToken> {
            self.staged_token
        }
        fn staged_any(&self) -> Option<render::PreparedToken> {
            self.staged_token
        }
        fn staged_drawable(&self) -> Option<render::PreparedToken> {
            self.staged_token.filter(|t| self.held != Some(t.request))
        }
        fn loading_text(
            &mut self,
            lifetime: u64,
            _revision: u64,
            _chart: &Arc<crate::loading_text::ChosenChart>,
            on: Option<render::PreparedToken>,
        ) {
            let mut texts = self.shared.texts.lock().unwrap();
            if texts.len() < texts.capacity() {
                texts.push((lifetime, on.map(|t| t.request)));
            }
        }
        fn text_settled(
            &self,
            _lifetime: u64,
            _revision: Option<u64>,
            _on: Option<render::PreparedToken>,
        ) -> bool {
            !self.shared.text_unsettled.load(Ordering::Acquire)
        }
        fn filled(&self) -> u32 {
            self.shared.filled.load(Ordering::Acquire)
        }
        fn stage_early(
            &mut self,
            bundle: &Arc<render::SkinBundle>,
            request: u64,
        ) -> Result<Option<render::PreparedToken>, RenderError> {
            if self.shared.refuse_early.load(Ordering::Acquire) {
                self.note(&format!("refuse early {request}"));
                return Err(RenderError::Skin(render::SkinError {
                    reason: "early refused (test)".to_owned(),
                }));
            }
            let lose = self.shared.lose_early.load(Ordering::Acquire);
            if lose > 0 {
                self.shared.lose_early.store(lose - 1, Ordering::Release);
                self.note(&format!("lose early {request}"));
                return Err(RenderError::DeviceLost);
            }
            let hold = self.shared.hold_staged.load(Ordering::Acquire) == request;
            if self.staged_token.is_none_or(|t| t.request != request) {
                self.note(&format!("early {request}"));
                self.staged = Some((
                    ScreenKind::Play,
                    render::Installation::new(Arc::clone(bundle)),
                ));
                *self.shared.staging.lock().unwrap() = Some(Arc::clone(bundle));
                self.staged_token = Some(render::PreparedToken {
                    request,
                    device: self.device,
                    kind: ScreenKind::Play,
                });
            }
            if hold {
                self.held = Some(request);
                return Ok(None);
            }
            self.held = None;
            Ok(self.staged_token)
        }
        fn room_waits(&self, _kind: ScreenKind, _bundle: &Arc<render::SkinBundle>) -> bool {
            self.shared.room_waits.load(Ordering::Acquire)
        }
        fn set_residency(
            &mut self,
            _holder: render::ResidencyHolder,
            _clock: Arc<dyn bms_model::TimeSource>,
        ) {
            let at = self.shared.log.lock().unwrap().len();
            self.shared.residency_at.lock().unwrap().push(at);
        }
        fn early_room(&self, _bundle: &Arc<render::SkinBundle>) -> render::EarlyRoom {
            match self.shared.early_room.load(Ordering::Acquire) {
                1 => render::EarlyRoom::Wait,
                2 => render::EarlyRoom::Release,
                3 => render::EarlyRoom::Refused,
                _ => render::EarlyRoom::Fits,
            }
        }
        fn release_result_deferred(
            &mut self,
            _bundle: &render::SkinBundle,
        ) -> Result<(), RenderError> {
            self.note("release");
            self.shared.early_room.store(1, Ordering::Release);
            Ok(())
        }
        fn adopt_attempt(
            &mut self,
            early: u64,
            request: u64,
            _a: &render::AttemptInput<'_>,
        ) -> Result<bool, RenderError> {
            match self.staged_token {
                Some(t) if t.request == early => {
                    self.note(&format!("adopt {early} {request}"));
                    self.staged_token = Some(render::PreparedToken { request, ..t });
                    if self.held == Some(early) {
                        self.held = None;
                    }
                    Ok(true)
                }
                _ => Ok(false),
            }
        }
        fn pending_loading(
            &mut self,
            _page: &crate::menu_screen::MenuPage,
            _changed: bool,
        ) -> Result<FrameTiming, RenderError> {
            if self.shared.fail.load(Ordering::Acquire) {
                return Err(RenderError::SurfaceLost);
            }
            self.shared.pending.fetch_add(1, Ordering::AcqRel);
            Ok(timing(!self.shared.unpresented.load(Ordering::Acquire)))
        }
        fn device_lost(&self) -> bool {
            self.shared.lost.load(Ordering::Acquire)
        }
        #[cfg(feature = "dev-tools")]
        fn read_back(&self) -> Option<(u32, u32, Vec<u8>)> {
            None
        }
    }

    #[derive(Debug, Default)]
    pub(crate) struct BgaSeen {
        pub(crate) begins: Vec<u32>,
        pub(crate) cells: u32,
        pub(crate) batches: Vec<(usize, usize)>,
        pending: Option<(u64, usize, usize, u32)>,
        pub(crate) boundaries_per_batch: u32,
        pub(crate) boundaries: u32,
        pub(crate) cancelled: u32,
        pub(crate) published: Vec<Arc<skin_model::bga::BgaTable>>,
        live: Option<u64>,
        arrays: u64,
    }

    impl BgaSeen {
        pub(crate) fn current(&self) -> Option<&Arc<skin_model::bga::BgaTable>> {
            self.published
                .last()
                .filter(|t| t.key().is_none_or(|k| Some(k.array) == self.live))
        }
    }

    pub(crate) type LoadingSeen = (
        u64,
        Option<Option<game::adjustment::PresentationSnapshot>>,
        skin_model::CoverSettings,
    );

    #[derive(Clone, Default)]
    pub(crate) struct Installers {
        pub(crate) wait_manifest: Arc<AtomicBool>,
        pub(crate) manifests: Arc<std::sync::Mutex<Vec<usize>>>,
        pub(crate) builds: Arc<AtomicU32>,
        pub(crate) end_outcomes:
            Arc<std::sync::Mutex<std::collections::VecDeque<render::FrameOutcome>>>,
        pub(crate) ends: Arc<AtomicU32>,
        hold: Arc<AtomicBool>,
        unpresented: Arc<AtomicBool>,
        lost: Arc<AtomicBool>,
        pub(crate) fail: Arc<AtomicBool>,
        pub(crate) loading: Arc<AtomicU32>,
        pub(crate) menu_frames: Arc<std::sync::Mutex<Vec<String>>>,
        pub(crate) lose_chart_loads: Arc<AtomicU32>,
        pub(crate) build_calls: Arc<AtomicU32>,
        pub(crate) hold_builds: Arc<AtomicBool>,
        pub(crate) build_held: Arc<AtomicBool>,
        pub(crate) fail_builds: Arc<AtomicU32>,
        pub(crate) refuse_chart_loads: Arc<AtomicBool>,
        pub(crate) chart_loads: Arc<std::sync::Mutex<Vec<(usize, bool)>>>,
        pub(crate) pending: Arc<AtomicU32>,
        stall: Arc<AtomicBool>,
        stalled: Arc<AtomicBool>,
        pub(crate) hold_install: Arc<AtomicBool>,
        pub(crate) install_held: Arc<AtomicBool>,
        pub(crate) refuse_install: Arc<AtomicBool>,
        pub(crate) refuse_loading: Arc<AtomicBool>,
        pub(crate) hold_load: Arc<AtomicBool>,
        pub(crate) load_held: Arc<AtomicBool>,
        hold_commit: Arc<AtomicBool>,
        commit_held: Arc<AtomicBool>,
        hold_remove: Arc<AtomicBool>,
        remove_held: Arc<AtomicBool>,
        log: Log,
        pub(crate) refuse_selection: Arc<AtomicBool>,
        pub(crate) unpresented_selection: Arc<AtomicBool>,
        pub(crate) bga_shown: Arc<std::sync::Mutex<Vec<bool>>>,
        pub(crate) pace: Arc<AtomicBool>,
        pub(crate) permits: Arc<AtomicU32>,
        pub(crate) waits: Arc<AtomicU32>,
        pub(crate) held: Arc<AtomicBool>,
        pub(crate) splash: Arc<AtomicBool>,
        pub(crate) splashes: Arc<AtomicU32>,
        pub(crate) launch: Arc<AtomicBool>,
        pub(crate) selections: Arc<std::sync::Mutex<Vec<SelectionSeen>>>,
        pub(crate) updates: Arc<std::sync::Mutex<Vec<crate::selection_skin::SelectionUpdate>>>,
        pub(crate) built: Arc<std::sync::Mutex<Vec<SelectionBuilt>>>,
        restored: Arc<std::sync::Mutex<Vec<(ScreenKind, render::Installation)>>>,
        pub(crate) pool: Arc<std::sync::Mutex<Option<render::PoolLayout>>>,
        pub(crate) pool_writes: Arc<std::sync::Mutex<Vec<(u64, u16)>>>,
        pub(crate) refuse_restore: Arc<std::sync::Mutex<Option<ScreenKind>>>,
        fail_restore: Arc<std::sync::Mutex<Option<ScreenKind>>>,
        origins: Arc<std::sync::Mutex<Vec<(u64, u64, TimeUs)>>>,
        pub(crate) loading_seen: Arc<std::sync::Mutex<Vec<LoadingSeen>>>,
        play: Arc<std::sync::Mutex<Option<Arc<render::SkinBundle>>>>,
        staging: Arc<std::sync::Mutex<Option<Arc<render::SkinBundle>>>>,
        pub(crate) staged_frames: Arc<std::sync::Mutex<Vec<(u64, u64)>>>,
        hold_staged: Arc<std::sync::atomic::AtomicU64>,
        pub(crate) panic_prepare: Arc<AtomicBool>,
        pub(crate) committed_scores: Arc<std::sync::Mutex<Vec<skin_model::ScoreBasis>>>,
        pub(crate) committed_paces: Arc<std::sync::Mutex<Vec<Option<Vec<u32>>>>>,
        pub(crate) bga: Arc<std::sync::Mutex<BgaSeen>>,
        pub(crate) screen_clocks: Arc<std::sync::Mutex<Vec<(i64, i64, TimeUs)>>>,
        pub(crate) slice_us: Arc<AtomicU64>,
        pub(crate) slice_boundaries: Arc<AtomicU64>,
        pub(crate) early_room: Arc<std::sync::atomic::AtomicU8>,
        pub(crate) room_waits: Arc<AtomicBool>,
        pub(crate) residency_at: Arc<std::sync::Mutex<Vec<usize>>>,
        pub(crate) refuse_early: Arc<AtomicBool>,
        pub(crate) refuse_staging: Arc<std::sync::Mutex<Option<Arc<render::SkinBundle>>>>,
        pub(crate) lose_early: Arc<AtomicU32>,
        pub(crate) texts: TextsAsked,
        pub(crate) text_unsettled: Arc<AtomicBool>,
        pub(crate) filled: Arc<AtomicU32>,
        pub(crate) fill_on_discard: Arc<AtomicBool>,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub(crate) struct SelectionSeen {
        pub(crate) device: u64,
        pub(crate) lifetime: u64,
        pub(crate) revision: u64,
        pub(crate) state: Option<u64>,
        pub(crate) changed: bool,
        pub(crate) events: crate::selection_skin::SelectionEvents,
        pub(crate) now: TimeUs,
        pub(crate) app: skin_model::AppReadouts,
    }

    pub(crate) type SelectionBuilt = (SelectionSeen, TimeUs, Vec<[f32; 4]>);

    impl Installers {
        pub(crate) fn spawn(
            &self,
            chart: &Arc<Chart>,
            skin: &Arc<render::SkinBundle>,
        ) -> super::RenderLink {
            let link = self.spawn_bare();
            link.load(Arc::clone(chart), None).unwrap();
            assert_eq!(
                link.select(ScreenKind::Play, Some(Arc::clone(skin)))
                    .wait()
                    .unwrap(),
                Preparation::Ready
            );
            link
        }

        pub(crate) fn spawn_bare(&self) -> super::RenderLink {
            self.spawn_with(Box::new(NoFrames))
        }

        #[cfg(feature = "dev-tools")]
        pub(crate) fn spawn_bare_on(&self, clock: QpcClock) -> super::RenderLink {
            self.spawn_with_on(Box::new(NoFrames), clock)
        }

        pub(crate) fn spawn_with(&self, frames: Box<dyn super::FrameSink>) -> super::RenderLink {
            self.spawn_with_on(frames, QpcClock::start())
        }

        fn spawn_with_on(
            &self,
            frames: Box<dyn super::FrameSink>,
            clock: QpcClock,
        ) -> super::RenderLink {
            let shared = self.clone();
            let make: MakeScreen = Box::new(move |_| {
                shared.build_calls.fetch_add(1, Ordering::AcqRel);
                while shared.hold_builds.load(Ordering::Acquire) {
                    shared.build_held.store(true, Ordering::Release);
                    std::thread::park_timeout(Duration::from_millis(1));
                }
                shared.build_held.store(false, Ordering::Release);
                if shared
                    .fail_builds
                    .try_update(Ordering::AcqRel, Ordering::Acquire, |n| n.checked_sub(1))
                    .is_ok()
                {
                    return Err(RenderError::SurfaceLost);
                }
                let device = u64::from(shared.builds.fetch_add(1, Ordering::SeqCst) + 1);
                *shared.play.lock().unwrap() = None;
                *shared.staging.lock().unwrap() = None;
                Ok(Box::new(Installer {
                    device,
                    shared: shared.clone(),
                    staged: None,
                    installed: super::Committed::default(),
                    held: None,
                    target: [1_920, 1_080],
                    staged_score: None,
                    staged_pace: None,
                    staged_token: None,
                }) as Box<dyn Screen>)
            });
            spawn(make, None, None, clock, view(), measure(clock), frames).unwrap()
        }

        pub(crate) fn log(&self) -> Vec<String> {
            self.log.lock().unwrap().clone()
        }

        pub(crate) fn play(&self) -> Option<Arc<render::SkinBundle>> {
            self.play.lock().unwrap().clone()
        }

        #[cfg(feature = "dev-tools")]
        pub(crate) fn staging(&self) -> Option<Arc<render::SkinBundle>> {
            self.staging.lock().unwrap().clone()
        }

        #[cfg(feature = "dev-tools")]
        pub(crate) fn hold_next_staging(&self, link: &super::RenderLink) {
            let next = link.requests.load(Ordering::Relaxed) + 1;
            self.hold_staged.store(next, Ordering::Release);
        }

        #[cfg(feature = "dev-tools")]
        pub(crate) fn release_staged(&self) {
            self.hold_staged.store(0, Ordering::Release);
        }

        #[cfg(feature = "dev-tools")]
        pub(crate) fn hold_preparations(&self, on: bool) {
            self.hold.store(on, Ordering::Release);
        }

        #[cfg(feature = "dev-tools")]
        pub(crate) fn hold_commits(&self, on: bool) {
            if !on {
                self.commit_held.store(false, Ordering::Release);
            }
            self.hold_commit.store(on, Ordering::Release);
        }

        #[cfg(feature = "dev-tools")]
        pub(crate) fn commit_held(&self) -> bool {
            self.commit_held.load(Ordering::Acquire)
        }
    }

    pub(crate) fn in_use_attempt(link: &super::RenderLink) -> String {
        let chart = Arc::new(ChartBuilder::new(120_000).build().unwrap());
        link.load(Arc::clone(&chart), None).unwrap();
        match link.prepare_attempt(titled(&chart), || false).unwrap() {
            Preparation::Refused(why) => why.reason,
            other => panic!("{other:?}"),
        }
    }

    pub(crate) fn pending_link() -> (Arc<Chart>, Installers, super::RenderLink) {
        pending_link_with(Box::new(NoFrames))
    }

    pub(crate) fn pending_link_with(
        frames: Box<dyn super::FrameSink>,
    ) -> (Arc<Chart>, Installers, super::RenderLink) {
        let chart = Arc::new(ChartBuilder::new(120_000).build().unwrap());
        let screens = Installers::default();
        let link = screens.spawn_with(frames);
        link.load(Arc::clone(&chart), None).unwrap();
        assert_eq!(
            link.pend(ScreenKind::Play).wait().unwrap(),
            Preparation::Ready
        );
        (chart, screens, link)
    }

    pub(crate) fn specialized(
        link: &super::RenderLink,
        chart: &Chart,
        skin: &Arc<render::SkinBundle>,
    ) -> Result<Preparation, ScreenError> {
        link.prepare_attempt_with(
            titled(chart),
            super::AttemptSkin::Specialized(Arc::clone(skin)),
            || false,
        )
    }

    pub(crate) fn installed_is(screens: &Installers, skin: &Arc<render::SkinBundle>) -> bool {
        screens.play().is_some_and(|p| Arc::ptr_eq(&p, skin))
    }

    #[test]
    fn a_specialization_installs_only_by_its_commit() {
        let (chart, screens, mut link) = pending_link();
        let first = bundle();
        assert_eq!(
            specialized(&link, &chart, &first).unwrap(),
            Preparation::Ready
        );
        assert!(screens.play().is_none(), "staged, not installed");
        link.commit_attempt().unwrap();
        assert!(installed_is(&screens, &first));

        let other = bundle();
        assert_eq!(
            specialized(&link, &chart, &other).unwrap(),
            Preparation::Ready
        );
        link.discard_attempt();
        assert!(matches!(link.commit_attempt(), Err(ScreenError::Lost)));
        assert!(installed_is(&screens, &first));

        link.set_timeouts(Duration::from_millis(100), Duration::from_secs(5));
        screens.hold.store(true, Ordering::Release);
        let late = specialized(&link, &chart, &other);
        assert!(matches!(late, Err(ScreenError::NoAnswer)), "{late:?}");
        screens.hold.store(false, Ordering::Release);
        link.set_timeouts(Duration::from_secs(10), Duration::from_secs(5));
        assert!(matches!(link.commit_attempt(), Err(ScreenError::Lost)));
        assert!(installed_is(&screens, &first));

        assert_eq!(
            specialized(&link, &chart, &other).unwrap(),
            Preparation::Ready
        );
        assert_eq!(
            specialized(&link, &chart, &first).unwrap(),
            Preparation::Ready
        );
        let (reply, rx) = std::sync::mpsc::sync_channel(1);
        link.send(RenderMsg::Commit {
            request: link.requests.load(Ordering::Relaxed) - 1,
            reply,
        });
        assert!(rx.recv().unwrap().is_err());
        link.discard_attempt();
        assert!(installed_is(&screens, &first));

        assert_eq!(
            specialized(&link, &chart, &other).unwrap(),
            Preparation::Ready
        );
        rebuild_screen(&link, &screens);
        assert!(matches!(link.commit_attempt(), Err(ScreenError::Lost)));
        assert!(installed_is(&screens, &first));

        assert_eq!(
            specialized(&link, &chart, &other).unwrap(),
            Preparation::Ready
        );
        link.commit_attempt().unwrap();
        assert!(installed_is(&screens, &other));
        let cancelled = link.prepare_attempt_with(
            titled(&chart),
            super::AttemptSkin::Specialized(Arc::clone(&first)),
            || true,
        );
        assert!(cancelled.is_ok(), "{cancelled:?}");
        link.discard_attempt();
        assert!(installed_is(&screens, &other));
        link.exit();
    }

    #[test]
    fn an_in_use_attempt_is_refused_while_pending() {
        let (chart, screens, link) = pending_link();
        let first = bundle();
        assert_eq!(
            specialized(&link, &chart, &first).unwrap(),
            Preparation::Ready
        );
        link.commit_attempt().unwrap();
        assert_eq!(
            specialized(&link, &chart, &bundle()).unwrap(),
            Preparation::Ready
        );
        let before = screens.log().len();
        let answer = link.prepare_attempt(titled(&chart), || false).unwrap();
        let Preparation::Refused(why) = answer else {
            panic!("{answer:?}");
        };
        assert_eq!(why.reason, "the play skin awaits its specialization");
        assert_eq!(screens.log()[before..], ["1 discard"]);
        assert!(matches!(link.commit_attempt(), Err(ScreenError::Lost)));
        assert!(installed_is(&screens, &first));
        link.exit();
    }

    #[test]
    fn a_newer_request_discards_an_unanswered_staging() {
        for next_in_use in [true, false] {
            let (chart, screens, link) = pending_link();
            let (held, next) = (bundle(), bundle());
            let request = link.requests.fetch_add(1, Ordering::Relaxed) + 1;
            screens.hold_staged.store(request, Ordering::Release);
            let (reply, rx) = std::sync::mpsc::sync_channel(1);
            link.send(RenderMsg::PrepareAttempt {
                request,
                lifetime: None,
                attempt: super::AttemptPart::Full(Box::new(titled(&chart))),
                skin: super::AttemptSkin::Specialized(Arc::clone(&held)),
                reply,
                adopts: None,
            });
            assert!(wait_until(|| screens.staging.lock().unwrap().is_some()));
            if next_in_use {
                let answer = link.prepare_attempt(titled(&chart), || false).unwrap();
                let Preparation::Refused(why) = answer else {
                    panic!("{answer:?}");
                };
                assert_eq!(why.reason, "the play skin awaits its specialization");
            } else {
                assert_eq!(
                    specialized(&link, &chart, &next).unwrap(),
                    Preparation::Ready
                );
            }
            let older = rx.recv_timeout(Duration::from_secs(10)).unwrap().unwrap();
            let Preparation::Refused(why) = older.preparation else {
                panic!("{older:?}");
            };
            assert_eq!(why.reason, "a newer request superseded it");
            let staged = screens.staging.lock().unwrap().clone();
            if next_in_use {
                assert!(staged.is_none());
            } else {
                assert!(staged.is_some_and(|s| Arc::ptr_eq(&s, &next)));
                link.commit_attempt().unwrap();
                assert!(installed_is(&screens, &next));
                assert!(screens.staging.lock().unwrap().is_none());
            }
            screens.hold_staged.store(0, Ordering::Release);
            if next_in_use {
                assert!(screens.play().is_none());
            }
            let log = screens.log();
            let staged = log
                .iter()
                .position(|l| l == &format!("1 prepare {request} Right T"))
                .unwrap();
            assert_eq!(log[staged + 1], "1 discard", "{log:?}");
            link.exit();
        }
    }

    #[test]
    fn the_pending_presentation_lasts_until_a_commit_in_its_lifetime() {
        let (chart, screens, link) = pending_link();
        let pending = || screens.pending.load(Ordering::Acquire);
        let skin = || screens.loading.load(Ordering::Acquire);

        link.loading().show(one_line("one"));
        assert!(wait_until(|| pending() >= 3));
        assert_eq!(skin(), 0);
        assert_eq!(
            specialized(&link, &chart, &bundle()).unwrap(),
            Preparation::Ready
        );
        link.commit_attempt().unwrap();
        let from = pending();
        assert!(wait_until(|| skin() >= 3));
        let after = pending();
        assert!(after <= from + 1, "{from} {after}");

        link.pause_loading().unwrap();
        let paused = skin();
        link.resume_loading();
        assert!(wait_until(|| skin() >= paused + 3));
        link.end_loading().unwrap();

        let (p, s) = (pending(), skin());
        link.loading().show(one_line("two"));
        assert!(wait_until(|| pending() >= p + 3));
        assert_eq!(skin(), s);
        assert_eq!(
            specialized(&link, &chart, &bundle()).unwrap(),
            Preparation::Ready
        );
        link.commit_attempt().unwrap();
        assert!(wait_until(|| skin() >= s + 3));
        link.end_loading().unwrap();
        link.exit();
    }

    #[test]
    fn a_staged_specialization_draws_before_its_commit() {
        let (chart, screens, link) = pending_link();
        let pending = || screens.pending.load(Ordering::Acquire);
        link.loading().show(one_line("one"));
        assert!(wait_until(|| pending() >= 3));
        let (lifetime, _) = link.loading_ack().unwrap();
        assert_eq!(
            specialized(&link, &chart, &bundle()).unwrap(),
            Preparation::Ready
        );
        let staged = || screens.staged_frames.lock().unwrap().clone();
        assert!(wait_until(|| staged().len() >= 3));
        let from = pending();
        assert!(wait_until(|| staged().len() >= 6));
        assert!(pending() <= from + 1, "{from} {}", pending());
        assert!(
            staged().iter().all(|&(l, _)| l == lifetime),
            "{:?}",
            staged()
        );
        assert!(screens.play.lock().unwrap().is_none(), "nothing committed");
        link.end_loading().unwrap();
        link.exit();
    }

    #[test]
    fn an_ordinary_skin_draws_its_loading_frames_as_before() {
        for selected in [true, false] {
            let chart = Arc::new(ChartBuilder::new(120_000).build().unwrap());
            let screens = Installers::default();
            let link = screens.spawn_bare();
            link.load(Arc::clone(&chart), None).unwrap();
            if selected {
                assert_eq!(
                    link.select(
                        ScreenKind::Play,
                        Some(bundle_declaring(None, Some(TimeUs(2_000_000))))
                    )
                    .wait()
                    .unwrap(),
                    Preparation::Ready
                );
            }
            link.loading().show(one_line("one"));
            let frames = || screens.loading.load(Ordering::Acquire);
            assert!(wait_until(|| frames() >= 2), "{selected}");
            assert_eq!(
                specialized(
                    &link,
                    &chart,
                    &bundle_declaring(None, Some(TimeUs(600_000)))
                )
                .unwrap(),
                Preparation::Ready
            );
            let from = frames();
            assert!(wait_until(|| frames() >= from + 3), "{selected}");
            assert!(
                screens.staged_frames.lock().unwrap().is_empty(),
                "{selected}"
            );
            assert_eq!(screens.pending.load(Ordering::Acquire), 0, "{selected}");
            let installed = selected.then_some(TimeUs(2_000_000));
            assert_eq!(link.loading_loadend(), installed, "{selected}");
            link.end_loading().unwrap();
            link.exit();
        }
    }

    #[test]
    fn a_staging_after_a_commit_in_the_lifetime_draws() {
        let (chart, screens, link) = pending_link();
        link.loading().show(one_line("one"));
        assert!(wait_until(|| screens.pending.load(Ordering::Acquire) >= 2));
        assert_eq!(
            specialized(&link, &chart, &bundle()).unwrap(),
            Preparation::Ready
        );
        link.commit_attempt().unwrap();
        let from = screens.staged_frames.lock().unwrap().len();
        let staged = || screens.staged_frames.lock().unwrap()[from..].to_vec();
        let mut r2 = link.begin_attempt(titled(&chart), super::AttemptSkin::Specialized(bundle()));
        let answer = loop {
            if let Some(a) = r2.wait_until(None, || false) {
                break a.unwrap();
            }
        };
        assert_eq!(answer.preparation, Preparation::Ready);
        assert!(wait_until(|| staged().len() >= 3));
        let request = staged().last().unwrap().1;
        drop(r2);
        link.discard_attempt();
        let skin = screens.loading.load(Ordering::Acquire);
        assert!(wait_until(
            || screens.loading.load(Ordering::Acquire) >= skin + 3
        ));
        let after = staged();
        assert!(wait_until(
            || screens.loading.load(Ordering::Acquire) >= skin + 6
        ));
        assert!(
            staged().len() <= after.len() + 1,
            "{after:?} {:?}",
            staged()
        );
        assert!(staged().iter().all(|&(_, r)| r == request));
        link.end_loading().unwrap();
        link.exit();
    }

    #[test]
    fn a_staging_draws_only_in_its_request_s_lifetime() {
        let (chart, screens, link) = pending_link();
        let pending = || screens.pending.load(Ordering::Acquire);
        let staged = || screens.staged_frames.lock().unwrap().clone();
        link.loading().show(one_line("one"));
        assert!(wait_until(|| pending() >= 2));
        link.shared.hold_receipt.store(true, Ordering::Release);
        let mut r1 = link.begin_attempt(
            titled(&chart),
            super::AttemptSkin::Specialized(bundle_declaring(None, Some(TimeUs(3_000_000)))),
        );
        link.clear_loading();
        link.loading().show(one_line("two"));
        link.shared.hold_receipt.store(false, Ordering::Release);
        let answer = loop {
            if let Some(a) = r1.wait_until(None, || false) {
                break a.unwrap();
            }
        };
        assert_eq!(answer.preparation, Preparation::Ready);
        let p = pending();
        assert!(wait_until(|| pending() >= p + 3));
        assert!(staged().is_empty(), "{:?}", staged());
        let (two, _) = link.loading_ack().unwrap();
        link.commit_attempt().unwrap();
        let p = pending();
        assert!(
            wait_until(|| pending() >= p + 3),
            "lifetime 2 stays pending"
        );
        assert!(staged().is_empty(), "{:?}", staged());
        assert_eq!(
            link.loading_loadend(),
            None,
            "nothing declared for lifetime 2"
        );
        assert_eq!(
            specialized(&link, &chart, &bundle()).unwrap(),
            Preparation::Ready
        );
        assert!(wait_until(|| !staged().is_empty()));
        assert!(staged().iter().all(|&(l, _)| l == two), "{:?}", staged());
        link.end_loading().unwrap();
        link.exit();
    }

    #[test]
    fn the_drawn_skin_s_loadend_governs_the_minimum() {
        let (chart, screens, link) = pending_link();
        let staged = || screens.staged_frames.lock().unwrap().clone();
        link.loading().show(one_line("one"));
        assert!(wait_until(|| link.loading_acked() >= 2));
        let (_, at) = link.loading_ack().unwrap();
        let minimum = || game::minimum_ends(at, link.loading_loadend()).0 - at.0;
        let stage = |ms: i64| {
            let earlier: Vec<u64> = staged().iter().map(|&(_, r)| r).collect();
            assert_eq!(
                specialized(
                    &link,
                    &chart,
                    &bundle_declaring(None, Some(TimeUs(ms * 1_000)))
                )
                .unwrap(),
                Preparation::Ready
            );
            assert!(wait_until(|| {
                staged()
                    .iter()
                    .filter(|(_, r)| !earlier.contains(r))
                    .count()
                    >= 2
            }));
        };
        stage(2_700);
        assert_eq!(minimum(), 2_700_000);
        stage(600);
        assert_eq!(minimum(), 600_000, "the shorter skin drawn");
        stage(2_700);
        assert_eq!(minimum(), 2_700_000);
        link.discard_attempt();
        let p = screens.pending.load(Ordering::Acquire);
        assert!(wait_until(
            || screens.pending.load(Ordering::Acquire) >= p + 3
        ));
        assert_eq!(minimum(), 2_700_000, "the placeholder changes nothing");
        link.end_loading().unwrap();
        link.exit();
    }

    #[test]
    fn a_commit_before_any_staged_frame_declares_at_the_commit() {
        let (chart, screens, link) = pending_link();
        link.begin_loading_held(&chosen("One"), None, None);
        assert_eq!(
            specialized(
                &link,
                &chart,
                &bundle_declaring(None, Some(TimeUs(2_700_000)))
            )
            .unwrap(),
            Preparation::Ready
        );
        assert_eq!(link.loading_loadend(), None, "no frame drew it");
        link.commit_attempt().unwrap();
        assert_eq!(link.loading_loadend(), Some(TimeUs(2_700_000)));
        assert!(screens.staged_frames.lock().unwrap().is_empty());
        link.reveal_loading();
        assert!(wait_until(|| link.loading_acked() >= 2));
        assert_eq!(link.loading_loadend(), Some(TimeUs(2_700_000)));
        link.end_loading().unwrap();
        link.exit();
    }

    #[test]
    fn each_drop_of_a_staging_stops_its_drawing() {
        type DropIt = Box<dyn Fn(&super::RenderLink, &Installers, &Chart)>;
        let drops: [(&str, DropIt); 3] =
            [
                ("discard", Box::new(|link, _, _| link.discard_attempt())),
                (
                    "newer request",
                    Box::new(|link, screens, chart| {
                        let next = link.requests.load(Ordering::Relaxed) + 1;
                        screens.hold_staged.store(next, Ordering::Release);
                        std::mem::forget(link.begin_attempt(
                            titled(chart),
                            super::AttemptSkin::Specialized(bundle()),
                        ));
                    }),
                ),
                (
                    "pend",
                    Box::new(|link, _, _| {
                        assert_eq!(
                            link.pend(ScreenKind::Play).wait().unwrap(),
                            Preparation::Ready
                        );
                    }),
                ),
            ];
        for (name, drop_it) in drops {
            let (chart, screens, link) = pending_link();
            let staged = || screens.staged_frames.lock().unwrap().clone();
            let pending = || screens.pending.load(Ordering::Acquire);
            link.loading().show(one_line("one"));
            assert!(wait_until(|| pending() >= 2), "{name}");
            assert_eq!(
                specialized(&link, &chart, &bundle()).unwrap(),
                Preparation::Ready
            );
            assert!(wait_until(|| staged().len() >= 2), "{name}");
            drop_it(&link, &screens, &chart);
            let p = pending();
            assert!(wait_until(|| pending() >= p + 3), "{name}");
            let after = staged().len();
            let p = pending();
            assert!(wait_until(|| pending() >= p + 3), "{name}");
            assert!(staged().len() <= after + 1, "{name}: {:?}", staged());
            screens.hold_staged.store(0, Ordering::Release);
            link.end_loading().unwrap();
            link.exit();
        }

        let (chart, screens, link) = pending_link();
        let staged = || screens.staged_frames.lock().unwrap().clone();
        link.loading().show(one_line("one"));
        assert!(wait_until(|| screens.pending.load(Ordering::Acquire) >= 2));
        let r1 = link.requests.load(Ordering::Relaxed) + 1;
        screens.hold_staged.store(r1, Ordering::Release);
        let older = link.begin_attempt(titled(&chart), super::AttemptSkin::Specialized(bundle()));
        assert_eq!(
            specialized(&link, &chart, &bundle()).unwrap(),
            Preparation::Ready
        );
        assert!(wait_until(|| staged().len() >= 2));
        let r2 = staged().last().unwrap().1;
        assert_ne!(r2, r1);
        drop(older);
        let n = staged().len();
        assert!(wait_until(|| staged().len() >= n + 3), "R2 still drawn");
        assert!(staged().iter().all(|&(_, r)| r == r2));
        screens.hold_staged.store(0, Ordering::Release);
        link.end_loading().unwrap();
        link.exit();
    }

    #[test]
    fn a_refused_pend_leaves_the_drawn_staging() {
        let (chart, screens, link) = pending_link();
        let staged = || screens.staged_frames.lock().unwrap().clone();
        link.loading().show(one_line("one"));
        assert!(wait_until(|| screens.pending.load(Ordering::Acquire) >= 2));
        assert_eq!(
            specialized(&link, &chart, &bundle()).unwrap(),
            Preparation::Ready
        );
        assert!(wait_until(|| staged().len() >= 2));
        let request = staged().last().unwrap().1;
        assert!(matches!(
            link.pend(ScreenKind::Result).wait().unwrap(),
            Preparation::Refused(_)
        ));
        let n = staged().len();
        assert!(wait_until(|| staged().len() >= n + 3), "still drawn");
        assert!(staged().iter().all(|&(_, r)| r == request));
        assert!(screens.staging.lock().unwrap().is_some(), "still resident");
        link.end_loading().unwrap();
        link.exit();
    }

    #[test]
    fn a_lost_device_never_draws_the_old_staging() {
        let (chart, screens, link) = pending_link();
        let staged = || screens.staged_frames.lock().unwrap().clone();
        let pending = || screens.pending.load(Ordering::Acquire);
        link.loading().show(one_line("one"));
        assert!(wait_until(|| pending() >= 2));
        assert_eq!(
            specialized(&link, &chart, &bundle()).unwrap(),
            Preparation::Ready
        );
        assert!(wait_until(|| staged().len() >= 2));
        let old = staged().last().unwrap().1;
        let builds = screens.builds.load(Ordering::Acquire);
        screens.fail.store(true, Ordering::Release);
        assert!(wait_until(|| link.failed()));
        screens.fail.store(false, Ordering::Release);
        link.prepare().unwrap();
        assert!(screens.builds.load(Ordering::Acquire) > builds);
        link.loading().show(one_line("one"));
        let p = pending();
        assert!(
            wait_until(|| pending() >= p + 3),
            "the pending presentation"
        );
        let n = staged().len();
        let p = pending();
        assert!(wait_until(|| pending() >= p + 3));
        assert!(staged().len() <= n, "{:?}", staged());
        assert_eq!(
            specialized(&link, &chart, &bundle()).unwrap(),
            Preparation::Ready
        );
        assert!(wait_until(|| staged().len() >= n + 2));
        assert!(staged().last().unwrap().1 > old);
        link.end_loading().unwrap();
        link.exit();
    }

    #[test]
    fn a_result_selection_supersedes_a_drawn_staging() {
        let (chart, screens, link) = pending_link();
        let staged = || screens.staged_frames.lock().unwrap().len();
        let pending = || screens.pending.load(Ordering::Acquire);
        link.loading().show(one_line("one"));
        assert!(wait_until(|| pending() >= 2));
        assert_eq!(
            specialized(&link, &chart, &bundle()).unwrap(),
            Preparation::Ready
        );
        assert!(wait_until(|| staged() >= 2));
        assert_eq!(
            link.select(ScreenKind::Result, Some(bundle()))
                .wait()
                .unwrap(),
            Preparation::Ready
        );
        assert!(screens.staging.lock().unwrap().is_none(), "released");
        let p = pending();
        assert!(wait_until(|| pending() >= p + 3));
        let n = staged();
        let p = pending();
        assert!(wait_until(|| pending() >= p + 3));
        assert!(staged() <= n + 1);
        assert!(link.commit_attempt().is_err(), "nothing staged");
        link.end_loading().unwrap();
        link.exit();
    }

    #[test]
    fn a_pending_skin_has_no_minimum_until_its_specialization_commits() {
        let (chart, _screens, link) = pending_link();
        link.loading().show(one_line("one"));
        assert!(wait_until(|| link.loading_acked() >= 2));
        let (lifetime, at) = link.loading_ack().unwrap();
        assert_eq!(link.loading_loadend(), None);
        assert_eq!(game::minimum_ends(at, link.loading_loadend()), at);
        let declared = bundle_declaring(None, Some(TimeUs(3_000_000)));
        assert_eq!(
            specialized(&link, &chart, &declared).unwrap(),
            Preparation::Ready
        );
        assert!(wait_until(
            || link.loading_loadend() == Some(TimeUs(3_000_000))
        ));
        link.commit_attempt().unwrap();
        assert_eq!(link.loading_loadend(), Some(TimeUs(3_000_000)));
        let committed = link.loading_acked();
        assert!(wait_until(|| link.loading_acked() > committed));
        assert_eq!(link.loading_loadend(), Some(TimeUs(3_000_000)));
        assert_eq!(link.loading_ack(), Some((lifetime, at)));
        assert_eq!(
            game::minimum_ends(at, link.loading_loadend()),
            TimeUs(at.0 + 3_000_000)
        );
        link.end_loading().unwrap();
        link.exit();
    }

    #[test]
    fn a_timed_out_commit_declares_its_loading_time_from_the_receipt() {
        let (chart, _screens, mut link) = pending_link();
        link.begin_loading_held(&chosen("One"), None, None);
        let declared = bundle_declaring(None, Some(TimeUs(3_000_000)));
        assert_eq!(
            specialized(&link, &chart, &declared).unwrap(),
            Preparation::Ready
        );
        assert_eq!(link.loading_loadend(), None, "no frame drew it");
        struct Hold(Arc<super::Shared>);
        impl Drop for Hold {
            fn drop(&mut self) {
                self.0.hold_declaration.store(false, Ordering::Release);
            }
        }
        link.set_timeouts(Duration::from_millis(100), Duration::from_secs(5));
        link.shared.commit_timed_out.store(false, Ordering::Release);
        link.shared.declaration_held.store(false, Ordering::Release);
        link.shared.hold_declaration.store(true, Ordering::Release);
        let hold = Hold(Arc::clone(&link.shared));
        link.commit_attempt().unwrap();
        assert!(link.shared.commit_timed_out.load(Ordering::Acquire));
        assert!(link.shared.declaration_held.load(Ordering::Acquire));
        assert_eq!(link.loading_loadend(), Some(TimeUs(3_000_000)));
        assert!(!link.shared.declaration_expired.load(Ordering::Acquire));
        drop(hold);
        link.set_timeouts(Duration::from_secs(10), Duration::from_secs(5));
        link.end_loading().unwrap();
        link.exit();
    }

    #[cfg(feature = "dev-tools")]
    #[test]
    fn a_loading_stamp_says_which_branch_drew() {
        struct Stamps(Arc<std::sync::Mutex<Vec<bool>>>);
        impl super::FrameSink for Stamps {
            fn frame(&mut self, _screen: &dyn Screen, drawn: &super::Drawn<'_>) {
                if let Some(l) = drawn.loading_stamp {
                    self.0.lock().unwrap().push(l.settled);
                }
            }
        }
        let chart = Arc::new(ChartBuilder::new(120_000).build().unwrap());
        let screens = Installers::default();
        let stamps = Arc::new(std::sync::Mutex::new(Vec::new()));
        let link = screens.spawn_with(Box::new(Stamps(Arc::clone(&stamps))));
        link.load(Arc::clone(&chart), None).unwrap();
        assert_eq!(
            link.pend(ScreenKind::Play).wait().unwrap(),
            Preparation::Ready
        );
        let (pending, skin) = (&screens.pending, &screens.loading);
        link.loading().show(one_line("one"));
        assert!(wait_until(|| pending.load(Ordering::Acquire) >= 3));
        assert_eq!(skin.load(Ordering::Acquire), 0);
        assert!(wait_until(|| stamps.lock().unwrap().len() >= 2));
        assert!(stamps.lock().unwrap().iter().all(|settled| !settled));
        assert_eq!(
            specialized(&link, &chart, &bundle()).unwrap(),
            Preparation::Ready
        );
        link.commit_attempt().unwrap();
        assert!(wait_until(|| skin.load(Ordering::Acquire) >= 3));
        assert!(wait_until(|| stamps
            .lock()
            .unwrap()
            .last()
            .is_some_and(|settled| *settled)));
        link.end_loading().unwrap();
        link.exit();
    }

    #[test]
    fn a_loading_frame_reads_only_its_lifetimes_play_level() {
        let update = |lifetime, play_level| {
            let text = LoadingText {
                chart: ChosenChart {
                    play_level,
                    ..ChosenChart::default()
                },
                ..LoadingText::default()
            };
            crate::loading_state::LifetimeState::new(lifetime, TimeUs(0), &text, None, None)
                .apply(LoadInput::Stage(Stage::Chart))
        };
        let level = |lifetime, u: Option<&LoadingUpdate>| {
            super::loading_frame_of(
                lifetime,
                TimeUs(1_000),
                u,
                None,
                0,
                skin_model::AppReadouts::LAUNCH,
            )
            .play_level
        };
        assert_eq!(level(1, None), None);
        assert_eq!(level(1, Some(&update(1, Some(12)))), Some(12));
        assert_eq!(level(2, Some(&update(2, None))), None);
    }

    #[test]
    fn a_loading_frame_reads_its_lifetimes_difficulty_and_bga() {
        let update = |lifetime, difficulty, bga| {
            let text = LoadingText {
                chart: ChosenChart {
                    difficulty,
                    bga,
                    ..ChosenChart::default()
                },
                ..LoadingText::default()
            };
            crate::loading_state::LifetimeState::new(lifetime, TimeUs(0), &text, None, None)
                .apply(LoadInput::Stage(Stage::Chart))
        };
        let read = |lifetime, u: Option<&LoadingUpdate>| {
            let f = super::loading_frame_of(
                lifetime,
                TimeUs(1_000),
                u,
                None,
                0,
                skin_model::AppReadouts::LAUNCH,
            );
            (f.difficulty, f.bga)
        };
        assert_eq!(read(1, None), (None, None));
        assert_eq!(
            read(1, Some(&update(1, Some(4), Some(true)))),
            (Some(4), Some(true))
        );
        assert_eq!(read(2, Some(&update(2, None, None))), (None, None));
    }

    #[test]
    fn a_loading_frame_reads_its_lifetimes_length() {
        let update = |lifetime, length_us| {
            let text = LoadingText {
                chart: ChosenChart {
                    length_us,
                    ..ChosenChart::default()
                },
                ..LoadingText::default()
            };
            crate::loading_state::LifetimeState::new(lifetime, TimeUs(0), &text, None, None)
                .apply(LoadInput::Stage(Stage::Chart))
        };
        let read = |lifetime, u: Option<&LoadingUpdate>| {
            let f = super::loading_frame_of(
                lifetime,
                TimeUs(1_000),
                u,
                None,
                0,
                skin_model::AppReadouts::LAUNCH,
            );
            assert_eq!(f.model().length, f.length);
            f.length
        };
        let l = TimeUs(125_400_000);
        assert_eq!(read(1, None), None);
        assert_eq!(read(1, Some(&update(1, Some(l)))), Some(l));
        assert_eq!(read(2, Some(&update(2, None))), None);
    }

    #[test]
    fn a_loading_frames_remaining_time_runs_to_its_finish_anchor() {
        let read = |autoplay, practice, last_note_end| {
            let text = LoadingText {
                autoplay,
                practice,
                chart: ChosenChart {
                    length_us: Some(TimeUs(25_000_000)),
                    last_note_end,
                    ..ChosenChart::default()
                },
                ..LoadingText::default()
            };
            let u = crate::loading_state::LifetimeState::new(1, TimeUs(0), &text, None, None)
                .apply(LoadInput::Stage(Stage::Chart));
            let f = super::loading_frame_of(
                1,
                TimeUs(1_000),
                Some(&u),
                None,
                0,
                skin_model::AppReadouts::LAUNCH,
            );
            assert_eq!(f.model().remaining, f.remaining);
            f.remaining
        };
        let notes = Some(TimeUs(18_200_000));
        assert_eq!(read(false, false, notes), Some(TimeUs(23_200_000)));
        assert_eq!(read(true, false, notes), Some(TimeUs(30_000_000)));
        assert_eq!(read(false, true, notes), None);
        assert_eq!(read(false, false, None), None);
    }

    fn floating_snapshot(sudden: u16) -> game::adjustment::PresentationSnapshot {
        let covers = game::Covers {
            sudden: game::Cover {
                amount: sudden,
                on: true,
            },
            ..game::Covers::default()
        };
        game::adjustment::PresentationSnapshot {
            options: game::PlayOptions::new(game::HiSpeedSettings::default(), covers).unwrap(),
            hispeed: None,
            target: None,
            display_offset_us: 0,
            adjusting: true,
            generation: 0,
            sequence: 1,
            epoch: 0,
            scratch: game::ScratchInput::NONE,
        }
    }

    fn tempo_update(
        speed: bms_model::Speed,
        settings: Option<game::adjustment::PresentationSnapshot>,
    ) -> LoadingUpdate {
        let bpm = bms_model::Tempo::from_milli(120_000).unwrap();
        let text = LoadingText {
            chart: ChosenChart {
                tempo: Some(bms_model::TempoMeta {
                    initial: bpm,
                    min: bpm,
                    max: bpm,
                    speed,
                }),
                main: Some(bpm),
                ..ChosenChart::default()
            },
            ..LoadingText::default()
        };
        crate::loading_state::LifetimeState::new(1, TimeUs(0), &text, None, settings)
            .apply(LoadInput::Stage(Stage::Chart))
    }

    #[test]
    fn a_loading_frame_projects_its_lifetimes_tempos() {
        let read = |u: Option<&LoadingUpdate>,
                    s: Option<&game::adjustment::PresentationSnapshot>| {
            let f =
                super::loading_frame_of(1, TimeUs(1_000), u, s, 0, skin_model::AppReadouts::LAUNCH);
            assert_eq!(f.model().readouts, f.readouts);
            f.readouts
        };
        let ms = |r: skin_model::LoadingReadouts| r.duration.map(|d| d.numerator / d.denominator);
        let first = tempo_update(bms_model::Speed::NORMAL, Some(floating_snapshot(300)));
        let r = read(Some(&first), None);
        assert_eq!(r.bpm_current_x100, Some(12_000));
        assert_eq!(
            r.bpm_range,
            Some(skin_model::BpmRange {
                min_x100: 12_000,
                max_x100: 12_000
            })
        );
        assert_eq!(r.hispeed_x100, Some(280));
        assert_eq!(ms(r), Some(500));
        let [covered, uncovered, main, ..] = r.duration_variants;
        assert!(covered.is_some() && uncovered.is_some());
        assert_eq!(main, covered, "MAIN is 120 BPM too");
        let r = read(Some(&first), Some(&floating_snapshot(0)));
        assert_eq!((r.hispeed_x100, ms(r)), (Some(400), Some(500)));
        let fast = bms_model::Speed::from_twentieths(30).unwrap();
        let r = read(Some(&tempo_update(fast, Some(floating_snapshot(0)))), None);
        assert_eq!(r.bpm_current_x100, Some(18_000));
        assert_eq!(ms(r), Some(500));
        let bare = read(Some(&tempo_update(bms_model::Speed::NORMAL, None)), None);
        assert_eq!(
            (bare.bpm_current_x100, bare.hispeed_x100, bare.duration),
            (Some(12_000), None, None)
        );
        assert!(bare.bpm_range.is_some());
        assert_eq!(read(None, None), skin_model::LoadingReadouts::UNAVAILABLE);
    }

    #[test]
    fn a_loading_frames_gauge_carries_its_start() {
        let preset = rules::tapestry();
        let gauge = crate::loading_state::shown_gauge(&preset, 0);
        let rule = preset.gauges.first().unwrap();
        assert_eq!(gauge.map(|g| g.start), Some(rule.start));
        let text = LoadingText::default();
        let u = crate::loading_state::LifetimeState::new(1, TimeUs(0), &text, gauge, None)
            .apply(LoadInput::Stage(Stage::Chart));
        let f = super::loading_frame_of(
            1,
            TimeUs(1_000),
            Some(&u),
            None,
            0,
            skin_model::AppReadouts::LAUNCH,
        );
        assert_eq!(f.model().gauge.map(|g| g.start), Some(rule.start));
    }

    #[test]
    fn a_loading_frame_draws_the_chosen_charts_metadata() {
        let dir = tempfile::tempdir().unwrap();
        let (skin, uvs) = crate::attempt_context::meta_tests::skin(dir.path());
        let mut loading = skin.prepare_loading(skin_model::Side::Left);
        let mut batch =
            skin_model::QuadBatch::with_capacity(skin.quad_capacity(), skin.run_capacity());
        let mut drawn = |chart: Option<ChosenChart>| {
            let update = chart.map(|chart| {
                let text = LoadingText {
                    chart,
                    ..LoadingText::default()
                };
                crate::loading_state::LifetimeState::new(1, TimeUs(0), &text, None, None)
                    .apply(LoadInput::Stage(Stage::Chart))
            });
            let frame = super::loading_frame_of(
                1,
                TimeUs(1_000),
                update.as_ref(),
                None,
                0,
                skin_model::AppReadouts::LAUNCH,
            );
            batch.clear();
            skin.build_loading(&mut loading, &frame.model(), &uvs, &mut batch)
                .unwrap();
            let mut w: Vec<i32> = batch
                .quads()
                .iter()
                .map(|q| {
                    #[expect(clippy::cast_possible_truncation, reason = "test rects are small")]
                    let w = q.rect[2].round() as i32;
                    w
                })
                .collect();
            w.sort_unstable();
            w
        };
        assert_eq!(drawn(None), [] as [i32; 0]);
        let chosen = |difficulty, bga| ChosenChart {
            difficulty,
            bga,
            ..ChosenChart::default()
        };
        assert_eq!(drawn(Some(chosen(Some(3), Some(false)))), [13, 20]);
        assert_eq!(drawn(Some(chosen(Some(0), Some(true)))), [10, 21]);
        assert_eq!(drawn(Some(chosen(None, None))), [] as [i32; 0]);
    }

    #[cfg(feature = "dev-tools")]
    #[test]
    fn a_loading_frames_chosen_metadata_alloc() {
        use crate::alloc_count::this_thread;
        let update = |difficulty, bga| {
            let text = LoadingText {
                chart: ChosenChart {
                    difficulty,
                    bga,
                    ..ChosenChart::default()
                },
                ..LoadingText::default()
            };
            crate::loading_state::LifetimeState::new(1, TimeUs(0), &text, None, None)
                .apply(LoadInput::Stage(Stage::Chart))
        };
        let updates = [
            update(Some(4), Some(true)),
            update(Some(0), Some(false)),
            update(None, None),
        ];
        let tempo = tempo_update(bms_model::Speed::NORMAL, Some(floating_snapshot(300)));
        let newest = floating_snapshot(0);
        let control = this_thread();
        drop(std::hint::black_box(vec![1_u8; 8]));
        assert!(this_thread() > control, "the allocation was not counted");
        let before = this_thread();
        let mut speeds = [skin_model::LoadingReadouts::UNAVAILABLE; 2];
        for (r, s) in speeds.iter_mut().zip([None, Some(&newest)]) {
            let f = super::loading_frame_of(
                1,
                TimeUs(1_000),
                Some(&tempo),
                s,
                0,
                skin_model::AppReadouts::LAUNCH,
            );
            *r = std::hint::black_box(f.readouts);
        }
        let mut read = [(None, None); 4];
        for (r, u) in read.iter_mut().zip(updates.iter().map(Some).chain([None])) {
            let f = super::loading_frame_of(
                1,
                TimeUs(1_000),
                u,
                None,
                0,
                skin_model::AppReadouts::LAUNCH,
            );
            *r = std::hint::black_box((f.difficulty, f.bga));
        }
        assert_eq!(this_thread(), before, "a loading frame allocated");
        assert_eq!(speeds.map(|r| r.hispeed_x100), [Some(280), Some(400)]);
        assert_eq!(
            read,
            [
                (Some(4), Some(true)),
                (Some(0), Some(false)),
                (None, None),
                (None, None)
            ]
        );
    }

    #[test]
    fn a_loading_frame_carries_its_lifetimes_autoplay() {
        let update = |autoplay| {
            let text = LoadingText {
                autoplay,
                ..LoadingText::default()
            };
            crate::loading_state::LifetimeState::new(1, TimeUs(0), &text, None, None)
                .apply(LoadInput::Stage(Stage::Chart))
        };
        let autoplay = |u: Option<&LoadingUpdate>| {
            super::loading_frame_of(
                1,
                TimeUs(1_000),
                u,
                None,
                0,
                skin_model::AppReadouts::LAUNCH,
            )
            .model()
            .autoplay
        };
        assert!(!autoplay(None));
        assert!(autoplay(Some(&update(true))));
        assert!(!autoplay(Some(&update(false))));
    }

    #[test]
    fn a_loading_frame_carries_the_snapshots_settings() {
        use game::adjustment::PresentationSnapshot;
        let hispeed = game::HiSpeedSettings {
            reference: game::HiSpeedReference::Main,
            ..game::HiSpeedSettings::default()
        };
        let snapshot = |display_offset_us| PresentationSnapshot {
            options: game::PlayOptions::new(hispeed, game::Covers::default()).unwrap(),
            hispeed: None,
            target: None,
            display_offset_us,
            adjusting: false,
            generation: 0,
            sequence: 1,
            epoch: 0,
            scratch: game::ScratchInput::NONE,
        };
        let settings = skin_model::SelectionSettings {
            display_offset_ms: 0,
            system_volume: skin_model::VolumeReading::of_gain(0.0),
            key_volume: skin_model::VolumeReading::of_gain(0.0),
            background_volume: skin_model::VolumeReading::of_gain(0.0),
            speed: skin_model::SpeedView::Classic,
            order: skin_model::SelectionOrder::Title,
            gauge: None,
            covers_on: [false; 3],
            gauge_shift: skin_model::GaugeShift::Close,
            gauge_shift_floor: skin_model::ShiftFloor::Normal,
            assignment: None,
            bga: Default::default(),
            lane_option: 0,
            assist: bms_model::AssistOptions::NONE,
        };
        for (us, ms) in [
            (-15_600, -15),
            (-15_000, -15),
            (0, 0),
            (1_500, 1),
            (15_000, 15),
        ] {
            let f = super::loading_frame_of(
                1,
                TimeUs(1_000),
                None,
                Some(&snapshot(us)),
                0,
                skin_model::AppReadouts::LAUNCH,
            )
            .model();
            assert_eq!((f.display_offset, f.fix_hispeed), (TimeUs(us), 3), "{us}");
            let tuning = crate::tuning::LiveTuning::new(game::Tuning {
                system: game::Volume {
                    percent: 100,
                    intent: false,
                },
                key: game::Volume {
                    percent: 100,
                    intent: false,
                },
                background: game::Volume {
                    percent: 100,
                    intent: false,
                },
                display_offset_us: us,
                input_offset_us: 0,
            });
            let shown = crate::selection_skin::live_settings(&settings, &tuning);
            assert_eq!(shown.display_offset_ms, ms, "{us}");
            assert_eq!(f.display_offset.0 / 1_000, i64::from(ms), "{us}");
        }
        let f = super::loading_frame_of(
            1,
            TimeUs(1_000),
            None,
            None,
            0,
            skin_model::AppReadouts::LAUNCH,
        )
        .model();
        assert_eq!((f.display_offset, f.fix_hispeed), (TimeUs(0), 0));
    }

    #[test]
    fn a_loading_frame_reads_the_first_updates_settings() {
        use game::adjustment::PresentationSnapshot;
        let snapshot = |sudden: u16, display_offset_us| PresentationSnapshot {
            options: game::PlayOptions::new(
                game::HiSpeedSettings {
                    reference: game::HiSpeedReference::Main,
                    ..game::HiSpeedSettings::default()
                },
                game::Covers {
                    sudden: game::Cover {
                        amount: sudden,
                        on: true,
                    },
                    lift: game::Cover {
                        amount: 150,
                        on: false,
                    },
                    hidden: game::Cover {
                        amount: 0,
                        on: false,
                    },
                },
            )
            .unwrap(),
            hispeed: None,
            target: None,
            display_offset_us,
            adjusting: true,
            generation: 0,
            sequence: 1,
            epoch: 0,
            scratch: game::ScratchInput::NONE,
        };
        let stored = snapshot(300, 4_000);
        let first = crate::loading_state::LifetimeState::new(
            1,
            TimeUs(0),
            &LoadingText::default(),
            None,
            Some(stored),
        )
        .apply(LoadInput::Stage(Stage::Chart));
        assert_eq!((first.seq, first.settings), (1, Some(stored)));
        let frame = |live: Option<&PresentationSnapshot>| {
            super::loading_frame_of(
                1,
                TimeUs(1_000),
                Some(&first),
                live,
                0,
                skin_model::AppReadouts::LAUNCH,
            )
            .model()
        };
        let f = frame(None);
        assert_eq!(f.covers, render::cover_settings(&stored));
        assert_eq!((f.covers.cover, f.covers.lift), (300, 150));
        assert!(f.covers.cover_enabled && !f.covers.lift_enabled && f.covers.adjusting);
        assert_eq!(f.lanes.cover, 300, "the effective lane cover");
        assert_eq!((f.display_offset, f.fix_hispeed), (TimeUs(4_000), 3));
        let live = snapshot(500, -2_000);
        let f = frame(Some(&live));
        assert_eq!(f.covers.cover, 500);
        assert_eq!(f.display_offset, TimeUs(-2_000));
    }

    struct Frames(Arc<std::sync::atomic::AtomicU32>);

    impl super::FrameSink for Frames {
        fn frame(&mut self, _screen: &dyn Screen, _drawn: &super::Drawn<'_>) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }

    #[test]
    fn a_direct_launch_draws_the_skin_wait_on_its_screen() {
        let builds = Arc::new(std::sync::atomic::AtomicU32::new(0));
        let built = Arc::clone(&builds);
        let make: MakeScreen = Box::new(move |_| {
            built.fetch_add(1, Ordering::SeqCst);
            let target = render::Target::Offscreen {
                width: 1_280,
                height: 720,
            };
            render::Renderer::new(target, render::AdapterChoice::Warp)
                .map(|r| Box::new(crate::menu_screen::MenuScreen::new(r, None)) as Box<dyn Screen>)
        });
        let frames = Arc::new(std::sync::atomic::AtomicU32::new(0));
        let clock = QpcClock::start();
        let link = spawn(
            make,
            None,
            None,
            clock,
            view(),
            measure(clock),
            Box::new(Frames(Arc::clone(&frames))),
        )
        .unwrap();
        link.send(RenderMsg::Menu(Box::new(
            crate::loading_text::skin_wait_page(),
        )));
        let drawn = wait_until(|| frames.load(Ordering::SeqCst) >= 3 || link.failed());
        assert!(drawn);
        assert!(!link.failed());
        assert_eq!(builds.load(Ordering::SeqCst), 1);
        link.exit();
    }

    #[test]
    fn recovery_keeps_the_pending_marker() {
        let (chart, screens, link) = pending_link();
        rebuild(&screens, &link).unwrap();
        assert!(restored(&screens).is_empty());

        let first = bundle();
        assert_eq!(
            specialized(&link, &chart, &first).unwrap(),
            Preparation::Ready
        );
        link.commit_attempt().unwrap();
        rebuild(&screens, &link).unwrap();
        let got = restored(&screens);
        let [(ScreenKind::Play, kept)] = &got[..] else {
            panic!("{got:?}");
        };
        assert!(Arc::ptr_eq(kept, &first));

        *screens.refuse_restore.lock().unwrap() = Some(ScreenKind::Play);
        rebuild(&screens, &link).unwrap();
        *screens.refuse_restore.lock().unwrap() = None;
        rebuild(&screens, &link).unwrap();
        assert!(restored(&screens).is_empty(), "{:?}", restored(&screens));
        assert_eq!(
            in_use_attempt(&link),
            "the play skin awaits its specialization"
        );
        let next = bundle();
        assert_eq!(
            specialized(&link, &chart, &next).unwrap(),
            Preparation::Ready
        );
        link.commit_attempt().unwrap();
        assert!(installed_is(&screens, &next));

        *screens.fail_restore.lock().unwrap() = Some(ScreenKind::Play);
        assert!(rebuild(&screens, &link).is_err());
        *screens.fail_restore.lock().unwrap() = None;
        link.prepare().unwrap();
        assert!(installed_is(&screens, &next));
        link.exit();
    }

    #[test]
    fn a_withdrawn_pend_changes_nothing() {
        let chart = Arc::new(ChartBuilder::new(120_000).build().unwrap());
        let skin = bundle();
        let screens = Installers::default();
        let link = screens.spawn(&chart, &skin);
        stall_render(&link, &screens);
        let mut pending = link.pend(ScreenKind::Play);
        let (_, apart) = std::sync::mpsc::sync_channel(1);
        let rx = std::mem::replace(&mut pending.rx, apart);
        drop(pending);
        screens.stall.store(false, Ordering::Release);
        let answer = rx.recv_timeout(Duration::from_secs(10)).unwrap().unwrap();
        assert_eq!(answer, Preparation::Cancelled);
        assert_eq!(link.shared.commits().committed, 1);
        let frames = || screens.loading.load(Ordering::Acquire);
        let from = frames();
        assert!(wait_until(|| frames() >= from + 3));
        assert_eq!(screens.pending.load(Ordering::Acquire), 0);
        link.end_loading().unwrap();
        ready_attempt(&link, &chart);
        link.commit_attempt().unwrap();
        assert!(installed_is(&screens, &skin));

        let other = link.pend(ScreenKind::Result).wait().unwrap();
        assert!(matches!(other, Preparation::Refused(_)), "{other:?}");
        link.exit();
    }

    #[test]
    fn an_attempt_installs_only_by_its_own_commit() {
        let chart = Arc::new(ChartBuilder::new(120_000).build().unwrap());
        let skin = bundle();
        let screens = Installers::default();
        let link = screens.spawn(&chart, &skin);
        let ready = |link: &super::RenderLink| link.prepare_attempt(titled(&chart), || false);

        assert_eq!(ready(&link).unwrap(), Preparation::Ready);
        link.commit_attempt().unwrap();
        assert_eq!(ready(&link).unwrap(), Preparation::Ready);
        assert_eq!(ready(&link).unwrap(), Preparation::Ready);
        let (reply, rx) = std::sync::mpsc::sync_channel(1);
        link.send(RenderMsg::Commit { request: 3, reply });
        assert_eq!(
            rx.recv().unwrap(),
            Err(render::CommitError::Request {
                staged: 4,
                asked: 3
            })
        );
        link.commit_attempt().unwrap();
        assert_eq!(ready(&link).unwrap(), Preparation::Ready);
        link.discard_attempt();
        assert!(matches!(link.commit_attempt(), Err(ScreenError::Lost)));
        link.exit();
        assert_eq!(
            screens.log(),
            [
                "1 install 1",
                "1 commit 1",
                "1 prepare 2 Right T",
                "1 commit 2",
                "1 prepare 3 Right T",
                "1 discard",
                "1 prepare 4 Right T",
                "1 commit 4",
                "1 prepare 5 Right T",
                "1 discard",
            ]
        );
    }

    fn receipt_link(close: Option<TimeUs>) -> (Arc<Chart>, Installers, super::RenderLink) {
        let chart = Arc::new(ChartBuilder::new(120_000).build().unwrap());
        let screens = Installers::default();
        let link = screens.spawn(&chart, &bundle_closing(close));
        (chart, screens, link)
    }

    #[track_caller]
    fn ready_attempt(link: &super::RenderLink, chart: &Chart) {
        let ready = link.prepare_attempt(titled(chart), || false);
        assert_eq!(ready.unwrap(), Preparation::Ready);
    }

    #[test]
    fn a_stale_readiness_stamps_nothing() {
        let chart = Arc::new(ChartBuilder::new(120_000).build().unwrap());
        let screens = Installers::default();
        let link = screens.spawn(&chart, &bundle());
        ready_attempt(&link, &chart);
        let first = link.requests.load(Ordering::Relaxed);
        assert_eq!(
            link.ready_attempt(first, 7).unwrap(),
            super::ReadyAnswer::Ready
        );
        link.commit_attempt().unwrap();
        assert_eq!(link.epochs().1, 7);
        ready_attempt(&link, &chart);
        let second = link.requests.load(Ordering::Relaxed);
        rebuild_screen(&link, &screens);
        assert!(matches!(
            link.ready_attempt(second, 9).unwrap(),
            super::ReadyAnswer::Stale(_)
        ));
        assert!(matches!(link.commit_attempt(), Err(ScreenError::Lost)));
        assert_eq!(link.epochs().1, 7, "nothing stamped or committed");
        link.exit();
    }

    #[test]
    fn the_render_thread_draws_the_latest_mode_after_a_rebuild() {
        #[derive(Clone, Copy, Debug)]
        enum Next {
            Nothing,
            PrepareThenLoading,
            LoadingThenPrepare,
            Selection,
            Practice,
        }
        for next in [
            Next::Nothing,
            Next::PrepareThenLoading,
            Next::LoadingThenPrepare,
            Next::Selection,
            Next::Practice,
        ] {
            let screens = Installers::default();
            let link = screens.spawn_bare();
            let frames = |screens: &Installers| screens.menu_frames.lock().unwrap().clone();
            let decisions = |from: usize| {
                frames(&screens)[from..]
                    .iter()
                    .filter(|l| *l == "decision")
                    .count()
            };
            link.show_decision(one_line("decision"), None);
            assert!(wait_until(|| decisions(0) > 0), "{next:?}: the page drawn");
            screens.fail.store(true, Ordering::Release);
            assert!(wait_until(|| link.failed()), "{next:?}");
            screens.fail.store(false, Ordering::Release);
            assert!(link.fence(Duration::from_secs(60)));
            let lost = frames(&screens).len();
            match next {
                Next::Nothing => {
                    link.prepare().unwrap();
                    assert!(
                        wait_until(|| decisions(lost) > 0),
                        "{next:?}: the page not drawn again"
                    );
                    link.exit();
                    continue;
                }
                Next::PrepareThenLoading => {
                    link.prepare().unwrap();
                    link.loading().show(one_line("loading"));
                }
                Next::LoadingThenPrepare => {
                    link.loading().show(one_line("loading"));
                    link.prepare().unwrap();
                }
                Next::Selection => {
                    link.send(RenderMsg::SelectionChanged);
                    link.prepare().unwrap();
                    assert_eq!(link.mode(), "idle", "{next:?}: the mode after the rebuild");
                    link.send(RenderMsg::Menu(Box::new(one_line("select"))));
                }
                Next::Practice => {
                    link.send(RenderMsg::PracticePage(Box::new(one_line("page"))));
                    link.prepare().unwrap();
                }
            }
            assert!(link.fence(Duration::from_secs(60)));
            let taken = frames(&screens).len();
            assert!(link.fence(Duration::from_secs(60)));
            assert!(link.fence(Duration::from_secs(60)));
            let after = match next {
                Next::PrepareThenLoading => taken,
                _ => lost,
            };
            assert_eq!(
                decisions(after),
                0,
                "{next:?}: a decision frame after the mode's message: {:?}",
                &frames(&screens)[lost..]
            );
            link.exit();
        }
    }

    #[test]
    fn a_device_loss_in_the_chart_load_is_rebuilt_with_the_chart() {
        let screens = Installers::default();
        let link = screens.spawn_bare();
        screens.lose_chart_loads.store(1, Ordering::Release);
        let chart = Arc::new(ChartBuilder::new(120_000).build().unwrap());
        let at = std::ptr::from_ref(chart.as_ref()) as usize;
        link.load(Arc::clone(&chart), None).unwrap();
        assert_eq!(
            *screens.chart_loads.lock().unwrap(),
            [(at, false), (at, false)],
            "the chart built twice, the same chart"
        );
        assert!(!link.failed());
        link.exit();
    }

    #[test]
    fn a_second_device_loss_in_the_chart_load_ends_the_run() {
        let screens = Installers::default();
        let link = screens.spawn_bare();
        screens.lose_chart_loads.store(2, Ordering::Release);
        let chart = Arc::new(ChartBuilder::new(120_000).build().unwrap());
        let got = link.load(chart, None);
        assert!(
            matches!(&got, Err(ScreenError::Render(e)) if !e.is_refusal()),
            "{got:?}"
        );
        assert_eq!(screens.chart_loads.lock().unwrap().len(), 2);
        link.exit();
    }

    #[test]
    fn a_skin_refusal_in_the_chart_load_is_still_refused() {
        let screens = Installers::default();
        let link = screens.spawn_bare();
        screens.refuse_chart_loads.store(true, Ordering::Release);
        let chart = Arc::new(ChartBuilder::new(120_000).build().unwrap());
        let got = link.load(chart, None);
        assert!(
            matches!(&got, Err(ScreenError::Render(e)) if e.is_refusal()),
            "{got:?}"
        );
        assert_eq!(screens.chart_loads.lock().unwrap().len(), 1, "built again");
        link.exit();
    }

    fn rebuild_screen(link: &super::RenderLink, screens: &Installers) {
        screens.fail.store(true, Ordering::Release);
        link.send(RenderMsg::Menu(Box::default()));
        assert!(wait_until(|| link.failed()));
        screens.fail.store(false, Ordering::Release);
        link.prepare().unwrap();
    }

    #[test]
    fn a_screen_takes_the_holder_before_its_restores() {
        let chart = Arc::new(ChartBuilder::new(120_000).build().unwrap());
        let screens = Installers::default();
        let link = screens.spawn(&chart, &bundle());
        let from = screens.log().len();
        rebuild_screen(&link, &screens);
        link.exit();
        let log = screens.log();
        let given = screens
            .residency_at
            .lock()
            .unwrap()
            .iter()
            .copied()
            .find(|&at| at >= from);
        let restored = (from..log.len()).find(|&i| log[i].contains("restore"));
        assert!(
            given.is_some_and(|g| restored.is_some_and(|r| g <= r)),
            "given at {given:?}: {:?}",
            &log[from..]
        );
    }

    fn stall_render(link: &super::RenderLink, screens: &Installers) {
        let frames = || screens.loading.load(Ordering::Acquire);
        link.loading().show(one_line("loading"));
        assert!(wait_until(|| frames() > 0));
        screens.stall.store(true, Ordering::Release);
        assert!(wait_until(|| screens.stalled.load(Ordering::Acquire)));
    }

    #[test]
    fn a_commit_receipt_carries_the_declared_close() {
        let three = Some(TimeUs(3_000_000));
        let longest = Some(TimeUs(2_147_483_647_000));
        let (chart, screens, mut link) = receipt_link(three);
        let mut declared = super::Declared::default();

        ready_attempt(&link, &chart);
        crate::play::commit_ready(&link, false, &mut declared).unwrap();
        assert_eq!(declared.close, three);
        ready_attempt(&link, &chart);
        crate::play::commit_ready(&link, false, &mut declared).unwrap();
        assert_eq!(declared.close, three);

        ready_attempt(&link, &chart);
        rebuild_screen(&link, &screens);
        assert!(matches!(
            crate::play::commit_ready(&link, false, &mut declared),
            Err(ScreenError::Lost)
        ));
        assert_eq!(declared.close, None);
        ready_attempt(&link, &chart);
        crate::play::commit_ready(&link, false, &mut declared).unwrap();
        rebuild_screen(&link, &screens);
        assert_eq!(declared.close, three);

        ready_attempt(&link, &chart);
        stall_render(&link, &screens);
        link.set_timeouts(Duration::from_millis(100), Duration::from_secs(5));
        assert!(matches!(
            crate::play::commit_ready(&link, false, &mut declared),
            Err(ScreenError::NoAnswer)
        ));
        assert_eq!(declared.close, None);
        screens.stall.store(false, Ordering::Release);
        let frames = || screens.loading.load(Ordering::Acquire);
        let from = frames();
        assert!(wait_until(|| frames() >= from + 3));
        link.set_timeouts(Duration::from_secs(10), Duration::from_secs(5));

        assert_eq!(
            link.select(ScreenKind::Play, Some(bundle_closing(longest)))
                .wait()
                .unwrap(),
            Preparation::Ready
        );
        ready_attempt(&link, &chart);
        link.set_timeouts(Duration::from_millis(100), Duration::from_secs(5));
        link.shared.commit_timed_out.store(false, Ordering::Release);
        screens.hold_commit.store(true, Ordering::Release);
        let release = std::thread::spawn({
            let screens = screens.clone();
            let shared = Arc::clone(&link.shared);
            move || {
                assert!(wait_until(|| screens.commit_held.load(Ordering::Acquire)));
                assert!(wait_until(|| shared
                    .commit_timed_out
                    .load(Ordering::Acquire)));
                screens.hold_commit.store(false, Ordering::Release);
            }
        });
        crate::play::commit_ready(&link, false, &mut declared).unwrap();
        release.join().unwrap();
        assert!(link.shared.commit_timed_out.load(Ordering::Acquire));
        assert_eq!(declared.close, longest);
        assert_eq!(
            game::closing_time(declared.close),
            TimeUs(2_147_483_647_000),
            "i32::MAX ms is admitted whole"
        );
        link.exit();
    }

    #[test]
    fn a_commit_receipt_carries_the_declared_ending() {
        let ms = |v: i64| TimeUs(v * 1_000);
        let declares = skin_model::PlayEnding {
            finish_margin: ms(3_000),
            fadeout: ms(1_000),
        };
        let chart = Arc::new(ChartBuilder::new(120_000).build().unwrap());
        let screens = Installers::default();
        let link = screens.spawn(&chart, &bundle_ending(Some(ms(2_000)), None, declares));
        let mut declared = super::Declared::default();
        ready_attempt(&link, &chart);
        crate::play::commit_ready(&link, false, &mut declared).unwrap();
        assert_eq!(
            declared,
            super::Declared {
                close: Some(ms(2_000)),
                ending: game::PlayEnding {
                    finish_margin: ms(3_000),
                    fadeout: ms(1_000),
                },
            }
        );

        let negative = skin_model::PlayEnding {
            finish_margin: ms(12_000),
            fadeout: ms(-250),
        };
        assert_eq!(
            link.select(ScreenKind::Play, Some(bundle_ending(None, None, negative)))
                .wait()
                .unwrap(),
            Preparation::Ready
        );
        ready_attempt(&link, &chart);
        crate::play::commit_ready(&link, false, &mut declared).unwrap();
        assert_eq!(
            declared.ending,
            game::PlayEnding {
                finish_margin: ms(12_000),
                fadeout: ms(-250),
            }
        );
        assert_eq!(declared.close, None);

        ready_attempt(&link, &chart);
        rebuild_screen(&link, &screens);
        assert!(matches!(
            crate::play::commit_ready(&link, false, &mut declared),
            Err(ScreenError::Lost)
        ));
        assert_eq!(declared.ending, game::PlayEnding::NONE);

        assert_eq!(
            link.select(ScreenKind::Play, Some(bundle()))
                .wait()
                .unwrap(),
            Preparation::Ready
        );
        ready_attempt(&link, &chart);
        crate::play::commit_ready(&link, false, &mut declared).unwrap();
        assert_eq!(declared, super::Declared::default());
        link.exit();
    }

    #[test]
    fn a_skin_declaring_no_close_clears_the_receipt() {
        let (chart, _screens, link) = receipt_link(Some(TimeUs(3_000_000)));
        let mut declared = super::Declared::default();
        ready_attempt(&link, &chart);
        crate::play::commit_ready(&link, false, &mut declared).unwrap();
        assert_eq!(declared.close, Some(TimeUs(3_000_000)));
        assert_eq!(
            link.select(ScreenKind::Play, Some(bundle()))
                .wait()
                .unwrap(),
            Preparation::Ready
        );
        ready_attempt(&link, &chart);
        crate::play::commit_ready(&link, false, &mut declared).unwrap();
        assert_eq!(declared.close, None);
        link.exit();
    }

    #[test]
    fn the_skin_in_use_gives_its_declared_close() {
        let three = Some(TimeUs(3_000_000));
        let (chart, _screens, link) = receipt_link(three);
        assert_eq!(
            link.select(ScreenKind::Play, None).wait().unwrap(),
            Preparation::Ready
        );
        let mut declared = super::Declared::default();
        for _ in 0..2 {
            ready_attempt(&link, &chart);
            crate::play::commit_ready(&link, false, &mut declared).unwrap();
            assert_eq!(declared.close, three);
        }
        link.exit();
    }

    #[test]
    fn a_receipt_past_the_bound_is_only_its_own_requests() {
        let (chart, screens, mut link) = receipt_link(Some(TimeUs(3_000_000)));
        let mut declared = super::Declared::default();
        ready_attempt(&link, &chart);
        crate::play::commit_ready(&link, false, &mut declared).unwrap();
        assert_eq!(declared.close, Some(TimeUs(3_000_000)));
        ready_attempt(&link, &chart);

        stall_render(&link, &screens);
        let request = link.requests.load(Ordering::Relaxed);
        link.shared.commits().committed = request + 1;
        link.set_timeouts(Duration::from_millis(100), Duration::from_secs(5));
        link.shared.commit_timed_out.store(false, Ordering::Release);
        crate::play::commit_ready(&link, false, &mut declared).unwrap();
        assert!(link.shared.commit_timed_out.load(Ordering::Acquire));
        assert_ne!(link.shared.commits().receipt.request, request);
        assert_eq!(declared.close, None);
        screens.stall.store(false, Ordering::Release);
        link.exit();
    }

    #[test]
    fn loading_frames_go_on_while_a_preparation_is_held() {
        let chart = Arc::new(ChartBuilder::new(120_000).build().unwrap());
        let skin = bundle();
        let screens = Installers::default();
        let mut link = screens.spawn(&chart, &skin);
        let frames = || screens.loading.load(Ordering::Acquire);
        link.loading().show(one_line("loading"));
        assert!(wait_until(|| frames() > 0));

        screens.hold.store(true, Ordering::Release);
        let from = frames();
        let ready = link.prepare_attempt(titled(&chart), || {
            if frames() >= from + 3 {
                screens.hold.store(false, Ordering::Release);
            }
            false
        });
        assert_eq!(ready.unwrap(), Preparation::Ready);
        assert!(frames() >= from + 3);
        link.commit_attempt().unwrap();

        let discarded = |n: usize| {
            wait_until(|| screens.log().iter().filter(|l| *l == "1 discard").count() == n)
        };

        screens.hold.store(true, Ordering::Release);
        let from = frames();
        let cancelled = link.prepare_attempt(titled(&chart), || frames() >= from + 3);
        assert_eq!(cancelled.unwrap(), Preparation::Cancelled);
        assert!(discarded(1));
        screens.hold.store(false, Ordering::Release);
        let from = frames();
        assert!(wait_until(|| frames() >= from + 3));
        assert!(matches!(link.commit_attempt(), Err(ScreenError::Lost)));

        link.set_timeouts(Duration::from_millis(100), Duration::from_secs(5));
        screens.hold.store(true, Ordering::Release);
        let late = link.prepare_attempt(titled(&chart), || false);
        assert!(matches!(late, Err(ScreenError::NoAnswer)), "{late:?}");
        assert!(discarded(2));
        screens.hold.store(false, Ordering::Release);
        let from = frames();
        assert!(wait_until(|| frames() >= from + 3));
        link.set_timeouts(super::LOAD_TIMEOUT, super::EXIT_TIMEOUT);
        assert!(matches!(link.commit_attempt(), Err(ScreenError::Lost)));
        link.exit();
        assert_eq!(
            screens.log(),
            [
                "1 install 1",
                "1 commit 1",
                "1 prepare 2 Right T",
                "1 commit 2",
                "1 discard",
                "1 discard"
            ]
        );
    }

    #[test]
    fn a_commit_past_its_bound_installs_nothing() {
        let chart = Arc::new(ChartBuilder::new(120_000).build().unwrap());
        let skin = bundle();
        let screens = Installers::default();
        let mut link = screens.spawn(&chart, &skin);
        let frames = || screens.loading.load(Ordering::Acquire);
        link.loading().show(one_line("loading"));
        assert!(wait_until(|| frames() > 0));
        let ready = link.prepare_attempt(titled(&chart), || false);
        assert_eq!(ready.unwrap(), Preparation::Ready);

        screens.stall.store(true, Ordering::Release);
        assert!(wait_until(|| screens.stalled.load(Ordering::Acquire)));
        link.set_timeouts(Duration::from_millis(100), Duration::from_secs(5));
        assert!(matches!(link.commit_attempt(), Err(ScreenError::NoAnswer)));
        screens.stall.store(false, Ordering::Release);
        let from = frames();
        assert!(wait_until(|| frames() >= from + 3));
        link.set_timeouts(Duration::from_secs(10), Duration::from_secs(5));

        let ready = link.prepare_attempt(titled(&chart), || false);
        assert_eq!(ready.unwrap(), Preparation::Ready);
        link.commit_attempt().unwrap();
        link.exit();
        assert_eq!(
            screens.log(),
            [
                "1 install 1",
                "1 commit 1",
                "1 prepare 2 Right T",
                "1 discard",
                "1 prepare 3 Right T",
                "1 commit 3"
            ]
        );
    }

    #[test]
    fn a_screen_built_again_restores_the_committed_bundle() {
        let chart = Arc::new(ChartBuilder::new(120_000).build().unwrap());
        let skin = bundle();
        let screens = Installers::default();
        let link = screens.spawn(&chart, &skin);
        let ready = |link: &super::RenderLink| link.prepare_attempt(titled(&chart), || false);
        assert_eq!(ready(&link).unwrap(), Preparation::Ready);
        link.commit_attempt().unwrap();
        assert_eq!(ready(&link).unwrap(), Preparation::Ready);

        screens.fail.store(true, Ordering::Release);
        link.send(RenderMsg::Menu(Box::default()));
        assert!(wait_until(|| link.failed()));
        screens.fail.store(false, Ordering::Release);
        link.prepare().unwrap();
        assert_eq!(screens.builds.load(Ordering::SeqCst), 2);
        let restored = screens.restored.lock().unwrap().clone();
        assert_eq!(restored.len(), 1);
        assert!(Arc::ptr_eq(restored[0].1.bundle(), &skin));
        assert!(matches!(link.commit_attempt(), Err(ScreenError::Lost)));

        assert_eq!(ready(&link).unwrap(), Preparation::Ready);
        link.commit_attempt().unwrap();
        link.exit();
        assert_eq!(
            screens.log(),
            [
                "1 install 1",
                "1 commit 1",
                "1 prepare 2 Right T",
                "1 commit 2",
                "1 prepare 3 Right T",
                "2 restore",
                "2 discard",
                "2 prepare 4 Right T",
                "2 commit 4",
            ]
        );
    }

    #[test]
    fn a_final_readiness_answers_stale_once_the_screen_changed() {
        let chart = Arc::new(ChartBuilder::new(120_000).build().unwrap());
        let skin = bundle();
        let screens = Installers::default();
        let link = screens.spawn(&chart, &skin);
        let mut pending = link.begin_attempt(titled(&chart), super::AttemptSkin::InUse);
        let answered = loop {
            if let Some(a) = pending.wait_until(None, || false) {
                break a.unwrap();
            }
        };
        assert_eq!(answered.preparation, Preparation::Ready);
        let staged = answered.screen;
        let request = pending.request();
        assert_eq!(
            link.ready_attempt(request, 3).unwrap(),
            super::ReadyAnswer::Ready
        );
        assert_eq!(
            link.ready_attempt(request + 1, 3).unwrap(),
            super::ReadyAnswer::Stale(staged)
        );
        let prepared = |screens: &Installers| {
            screens
                .log()
                .iter()
                .filter(|l| l.contains("prepare"))
                .count()
        };
        let before = prepared(&screens);
        rebuild(&screens, &link).unwrap();
        let super::ReadyAnswer::Stale(now) = link.ready_attempt(request, 3).unwrap() else {
            panic!("ready after the screen was built again");
        };
        assert_ne!(now.device, staged.device);
        assert_eq!((now.target, now.skin), (staged.target, staged.skin));
        assert_eq!(prepared(&screens), before);
        link.exit();
    }

    #[test]
    fn a_final_readiness_answers_stale_for_a_new_target_or_skin_selection() {
        for case in ["target", "skin"] {
            let chart = Arc::new(ChartBuilder::new(120_000).build().unwrap());
            let skin = bundle();
            let screens = Installers::default();
            let link = screens.spawn(&chart, &skin);
            let mut pending = link.begin_attempt(titled(&chart), super::AttemptSkin::InUse);
            let answered = loop {
                if let Some(a) = pending.wait_until(None, || false) {
                    break a.unwrap();
                }
            };
            assert_eq!(answered.preparation, Preparation::Ready, "{case}");
            let staged = answered.screen;
            let request = pending.request();
            assert_eq!(
                link.ready_attempt(request, 3).unwrap(),
                super::ReadyAnswer::Ready,
                "{case}"
            );
            let extent = Arc::new(super::Extent::default());
            if case == "target" {
                link.follow(&extent);
                extent.publish(staged.target[0] / 2, staged.target[1] / 2);
                assert!(
                    wait_until(
                        || link.ready_attempt(request, 3).unwrap() != super::ReadyAnswer::Ready
                    ),
                    "{case}"
                );
            } else {
                assert_eq!(
                    link.select(ScreenKind::Play, None).wait().unwrap(),
                    Preparation::Ready
                );
            }
            let super::ReadyAnswer::Stale(now) = link.ready_attempt(request, 3).unwrap() else {
                panic!("{case}: ready after the change");
            };
            if case == "target" {
                assert_eq!(now.target, [staged.target[0] / 2, staged.target[1] / 2]);
                assert_eq!((now.device, now.skin), (staged.device, staged.skin));
            } else {
                assert_ne!(now.skin, staged.skin);
                assert_eq!((now.device, now.target), (staged.device, staged.target));
            }
            link.exit();
        }
    }

    #[test]
    fn a_disconnected_attempt_or_readiness_reply_latches_the_failure() {
        for case in ["attempt", "ready"] {
            let chart = Arc::new(ChartBuilder::new(120_000).build().unwrap());
            let skin = bundle();
            let screens = Installers::default();
            let link = screens.spawn(&chart, &skin);
            link.send(RenderMsg::Exit);
            assert!(wait_until(
                || link.ended.try_recv() == Err(std::sync::mpsc::TryRecvError::Disconnected)
            ));
            assert!(!link.failed(), "{case}");
            if case == "attempt" {
                let mut pending = link.begin_attempt(titled(&chart), super::AttemptSkin::InUse);
                assert!(
                    matches!(
                        pending.wait_until(None, || false),
                        Some(Err(ScreenError::Ended))
                    ),
                    "{case}"
                );
            } else {
                assert!(
                    matches!(link.ready_attempt(1, 0), Err(ScreenError::Ended)),
                    "{case}"
                );
            }
            assert!(link.failed(), "{case}");
        }
    }

    #[test]
    fn a_dropped_attempt_request_installs_nothing() {
        let chart = Arc::new(ChartBuilder::new(120_000).build().unwrap());
        let skin = bundle();
        let screens = Installers::default();
        let link = screens.spawn(&chart, &skin);
        drop(link.begin_attempt(titled(&chart), super::AttemptSkin::InUse));
        assert!(matches!(link.commit_attempt(), Err(ScreenError::Lost)));
        let pending = link.begin_attempt(titled(&chart), super::AttemptSkin::InUse);
        let request = pending.request();
        assert!(wait_until(
            || link.ready_attempt(request, 0).unwrap() == super::ReadyAnswer::Ready
        ));
        drop(pending);
        assert!(matches!(link.commit_attempt(), Err(ScreenError::Lost)));
        let mut pending = link.begin_attempt(titled(&chart), super::AttemptSkin::InUse);
        while pending.wait_until(None, || false).is_none() {}
        drop(pending);
        link.commit_attempt().unwrap();
        link.exit();
    }

    pub(crate) fn rebuild(
        screens: &Installers,
        link: &super::RenderLink,
    ) -> Result<(), ScreenError> {
        screens.fail.store(true, Ordering::Release);
        link.send(RenderMsg::Menu(Box::default()));
        assert!(wait_until(|| link.failed()));
        screens.fail.store(false, Ordering::Release);
        screens.restored.lock().unwrap().clear();
        link.prepare()
    }

    fn restored(screens: &Installers) -> Vec<(ScreenKind, Arc<render::SkinBundle>)> {
        screens
            .restored
            .lock()
            .unwrap()
            .iter()
            .map(|(k, i)| (*k, Arc::clone(i.bundle())))
            .collect()
    }

    #[test]
    fn a_screen_built_again_restores_every_kind_in_order() {
        let chart = Arc::new(ChartBuilder::new(120_000).build().unwrap());
        let screens = Installers::default();
        let link = screens.spawn_bare();
        link.load(Arc::clone(&chart), None).unwrap();
        let kinds = [
            ScreenKind::Play,
            ScreenKind::Selection,
            ScreenKind::Decision,
            ScreenKind::Result,
        ];
        let skins = kinds.map(|_| bundle());
        for (kind, skin) in kinds.iter().zip(&skins).rev() {
            assert_eq!(
                link.select(*kind, Some(Arc::clone(skin))).wait().unwrap(),
                Preparation::Ready
            );
        }
        rebuild(&screens, &link).unwrap();
        let got = restored(&screens);
        assert_eq!(got.iter().map(|(k, _)| *k).collect::<Vec<_>>(), kinds);
        for ((kind, bundle), skin) in got.iter().zip(&skins) {
            assert!(Arc::ptr_eq(bundle, skin), "{kind:?}");
        }
        link.exit();
    }

    #[test]
    fn recovery_drops_a_refused_screen_skin_alone() {
        let chart = Arc::new(ChartBuilder::new(120_000).build().unwrap());
        let (play, selection, decision) = (bundle(), bundle(), bundle());
        let screens = Installers::default();
        let link = screens.spawn(&chart, &play);
        for (kind, skin) in [
            (ScreenKind::Selection, &selection),
            (ScreenKind::Decision, &decision),
        ] {
            assert_eq!(
                link.select(kind, Some(Arc::clone(skin))).wait().unwrap(),
                Preparation::Ready
            );
        }
        let kinds = |screens: &Installers| {
            restored(screens)
                .into_iter()
                .map(|(k, _)| k)
                .collect::<Vec<_>>()
        };

        *screens.fail_restore.lock().unwrap() = Some(ScreenKind::Selection);
        assert!(rebuild(&screens, &link).is_err());
        *screens.fail_restore.lock().unwrap() = None;
        link.prepare().unwrap();
        assert_eq!(
            kinds(&screens),
            [
                ScreenKind::Play,
                ScreenKind::Play,
                ScreenKind::Selection,
                ScreenKind::Decision
            ]
        );

        *screens.refuse_restore.lock().unwrap() = Some(ScreenKind::Selection);
        rebuild(&screens, &link).unwrap();
        assert_eq!(kinds(&screens), [ScreenKind::Play, ScreenKind::Decision]);
        *screens.refuse_restore.lock().unwrap() = None;
        rebuild(&screens, &link).unwrap();
        assert_eq!(kinds(&screens), [ScreenKind::Play, ScreenKind::Decision]);

        *screens.refuse_restore.lock().unwrap() = Some(ScreenKind::Play);
        assert!(rebuild(&screens, &link).is_err());
        *screens.refuse_restore.lock().unwrap() = None;
        link.exit();
        let log = screens.log();
        let tried = |device: u32, step: &str| log.contains(&format!("{device} {step}"));
        assert!(tried(4, "restore Selection"), "{log:?}");
        assert!(!tried(5, "restore Selection"), "{log:?}");
        assert!(tried(5, "restore Decision"), "{log:?}");
    }

    #[test]
    fn no_screen_skin_removes_its_installation() {
        let chart = Arc::new(ChartBuilder::new(120_000).build().unwrap());
        let (play, selection) = (bundle(), bundle());
        let screens = Installers::default();
        let link = screens.spawn(&chart, &play);
        assert_eq!(
            link.select(ScreenKind::Selection, Some(Arc::clone(&selection)))
                .wait()
                .unwrap(),
            Preparation::Ready
        );
        assert_eq!(
            link.select(ScreenKind::Selection, None).wait().unwrap(),
            Preparation::Ready
        );
        assert_eq!(
            link.select(ScreenKind::Play, None).wait().unwrap(),
            Preparation::Ready
        );
        rebuild(&screens, &link).unwrap();
        let got = restored(&screens);
        let [(ScreenKind::Play, kept)] = &got[..] else {
            panic!("{got:?}");
        };
        assert!(Arc::ptr_eq(kept, &play));
        link.exit();
        let removals: Vec<_> = screens
            .log()
            .into_iter()
            .filter(|s| s.contains("remove"))
            .collect();
        assert_eq!(removals, ["1 remove Selection"]);
    }

    #[test]
    fn a_removal_holds_the_commits_lock() {
        let chart = Arc::new(ChartBuilder::new(120_000).build().unwrap());
        let (play, selection) = (bundle(), bundle());
        let screens = Installers::default();
        let link = screens.spawn(&chart, &play);
        assert_eq!(
            link.select(ScreenKind::Selection, Some(selection))
                .wait()
                .unwrap(),
            Preparation::Ready
        );
        screens.hold_remove.store(true, Ordering::Release);
        let pending = link.select(ScreenKind::Selection, None);
        assert!(wait_until(|| screens.remove_held.load(Ordering::Acquire)));
        let held = matches!(
            link.shared.commits.try_lock(),
            Err(std::sync::TryLockError::WouldBlock)
        );
        screens.hold_remove.store(false, Ordering::Release);
        assert!(held, "the commits' lock is free during the removal");
        assert_eq!(pending.wait().unwrap(), Preparation::Ready);
        link.exit();
    }

    #[test]
    fn a_withdrawn_removal_removes_nothing() {
        let chart = Arc::new(ChartBuilder::new(120_000).build().unwrap());
        let (play, selection) = (bundle(), bundle());
        let screens = Installers::default();
        let link = screens.spawn(&chart, &play);
        assert_eq!(
            link.select(ScreenKind::Selection, Some(Arc::clone(&selection)))
                .wait()
                .unwrap(),
            Preparation::Ready
        );
        stall_render(&link, &screens);
        let mut pending = link.select(ScreenKind::Selection, None);
        let (_, apart) = std::sync::mpsc::sync_channel(1);
        let rx = std::mem::replace(&mut pending.rx, apart);
        drop(pending);
        screens.stall.store(false, Ordering::Release);
        let answer = rx.recv_timeout(Duration::from_secs(10)).unwrap().unwrap();
        assert_eq!(answer, Preparation::Cancelled);
        link.end_loading().unwrap();

        rebuild(&screens, &link).unwrap();
        let got = restored(&screens);
        let [(ScreenKind::Play, _), (ScreenKind::Selection, kept)] = &got[..] else {
            panic!("{got:?}");
        };
        assert!(Arc::ptr_eq(kept, &selection));
        link.exit();
        assert!(
            !screens.log().iter().any(|s| s.contains("remove")),
            "{:?}",
            screens.log()
        );
    }

    #[test]
    fn a_selection_given_up_on_installs_nothing() {
        let chart = Arc::new(ChartBuilder::new(120_000).build().unwrap());
        let (old, late) = (bundle(), bundle());
        let screens = Installers::default();
        let mut link = screens.spawn(&chart, &old);
        let frames = || screens.loading.load(Ordering::Acquire);
        link.loading().show(one_line("loading"));
        assert!(wait_until(|| frames() > 0));
        let stalled = |link: &super::RenderLink, give_up: &dyn Fn(super::PendingSelect)| {
            screens.stall.store(true, Ordering::Release);
            assert!(wait_until(|| screens.stalled.load(Ordering::Acquire)));
            give_up(link.select(ScreenKind::Play, Some(Arc::clone(&late))));
            screens.stall.store(false, Ordering::Release);
            let from = frames();
            assert!(wait_until(|| frames() >= from + 3));
        };

        stalled(&link, &drop);
        link.set_timeouts(Duration::from_millis(100), Duration::from_secs(5));
        stalled(&link, &|pending| {
            let answer = pending.wait();
            assert!(matches!(answer, Err(ScreenError::NoAnswer)), "{answer:?}");
        });
        link.set_timeouts(Duration::from_secs(10), Duration::from_secs(5));

        screens.fail.store(true, Ordering::Release);
        assert!(wait_until(|| link.failed()));
        screens.fail.store(false, Ordering::Release);
        link.prepare().unwrap();
        let restored = screens.restored.lock().unwrap().clone();
        let [(ScreenKind::Play, restored)] = &restored[..] else {
            panic!("{restored:?}");
        };
        assert!(Arc::ptr_eq(restored.bundle(), &old));
        assert_eq!(
            link.select(ScreenKind::Play, Some(Arc::clone(&late)))
                .wait()
                .unwrap(),
            Preparation::Ready
        );
        link.exit();
        assert_eq!(
            screens.log(),
            [
                "1 install 1",
                "1 commit 1",
                "1 install 2",
                "1 discard",
                "1 install 3",
                "1 discard",
                "2 restore",
                "2 install 4",
                "2 commit 4",
            ]
        );
    }

    #[test]
    fn a_newer_selection_discards_an_older_attempt() {
        let chart = Arc::new(ChartBuilder::new(120_000).build().unwrap());
        let (first, second) = (bundle(), bundle());
        let screens = Installers::default();
        let link = screens.spawn(&chart, &first);
        let ready = |link: &super::RenderLink| link.prepare_attempt(titled(&chart), || false);
        assert_eq!(ready(&link).unwrap(), Preparation::Ready);
        assert_eq!(
            link.select(ScreenKind::Play, Some(Arc::clone(&second)))
                .wait()
                .unwrap(),
            Preparation::Ready
        );
        assert!(matches!(link.commit_attempt(), Err(ScreenError::Lost)));
        assert_eq!(ready(&link).unwrap(), Preparation::Ready);
        link.commit_attempt().unwrap();
        link.exit();
        assert_eq!(
            screens.log(),
            [
                "1 install 1",
                "1 commit 1",
                "1 prepare 2 Right T",
                "1 discard",
                "1 install 3",
                "1 commit 3",
                "1 prepare 4 Right T",
                "1 commit 4",
            ]
        );
    }

    #[test]
    fn a_failed_selection_reports_the_screen_failure() {
        let chart = Arc::new(ChartBuilder::new(120_000).build().unwrap());
        let (old, failing) = (bundle(), bundle());
        let screens = Installers::default();
        let link = screens.spawn(&chart, &old);
        screens.fail.store(true, Ordering::Release);
        let answer = link
            .select(ScreenKind::Play, Some(Arc::clone(&failing)))
            .wait();
        assert!(
            matches!(answer, Err(ScreenError::Render(RenderError::SurfaceLost))),
            "{answer:?}"
        );
        assert!(link.failed());
        screens.fail.store(false, Ordering::Release);
        link.prepare().unwrap();
        assert!(!link.failed());
        let restored = screens.restored.lock().unwrap().clone();
        let [(ScreenKind::Play, restored)] = &restored[..] else {
            panic!("{restored:?}");
        };
        assert!(Arc::ptr_eq(restored.bundle(), &old));
        link.exit();
        assert_eq!(screens.builds.load(Ordering::SeqCst), 2);
        assert_eq!(
            screens.log(),
            ["1 install 1", "1 commit 1", "1 fail 2", "2 restore"]
        );
    }

    #[test]
    fn a_late_older_request_changes_nothing() {
        let chart = Arc::new(ChartBuilder::new(120_000).build().unwrap());
        let (first, late) = (bundle(), bundle());
        let screens = Installers::default();
        let link = screens.spawn(&chart, &first);
        let ready = link.prepare_attempt(titled(&chart), || false);
        assert_eq!(ready.unwrap(), Preparation::Ready);
        let (reply, rx) = std::sync::mpsc::sync_channel(1);
        link.send(RenderMsg::Select {
            request: 1,
            kind: ScreenKind::Play,
            skin: super::Selected::Skin(
                Some(Arc::clone(&late)),
                crate::screens::ScriptSlot::default(),
            ),
            reply,
        });
        let answer = rx.recv().unwrap().unwrap();
        assert!(matches!(answer, Preparation::Refused(_)), "{answer:?}");
        link.commit_attempt().unwrap();
        let (reply, rx) = std::sync::mpsc::sync_channel(1);
        link.send(RenderMsg::PrepareAttempt {
            request: 2,
            lifetime: None,
            attempt: super::AttemptPart::Full(Box::new(titled(&chart))),
            skin: super::AttemptSkin::InUse,
            reply,
            adopts: None,
        });
        let answer = rx.recv().unwrap().unwrap();
        assert!(
            matches!(answer.preparation, Preparation::Refused(_)),
            "{answer:?}"
        );
        link.exit();
        assert_eq!(
            screens.log(),
            [
                "1 install 1",
                "1 commit 1",
                "1 prepare 2 Right T",
                "1 commit 2"
            ]
        );
    }

    #[test]
    fn a_refused_selection_keeps_the_installation_before_it() {
        let chart = Arc::new(ChartBuilder::new(120_000).build().unwrap());
        let (old, refused) = (bundle(), bundle());
        let screens = Installers::default();
        let link = screens.spawn(&chart, &old);
        screens.refuse_install.store(true, Ordering::Release);
        let answer = link
            .select(ScreenKind::Play, Some(Arc::clone(&refused)))
            .wait()
            .unwrap();
        let Preparation::Refused(why) = answer else {
            panic!("{answer:?}");
        };
        assert_eq!(why.reason, "the skin cannot be installed");
        assert!(!link.failed());
        screens.fail.store(true, Ordering::Release);
        link.send(RenderMsg::Menu(Box::default()));
        assert!(wait_until(|| link.failed()));
        screens.fail.store(false, Ordering::Release);
        link.prepare().unwrap();
        let restored = screens.restored.lock().unwrap().clone();
        let [(ScreenKind::Play, restored)] = &restored[..] else {
            panic!("{restored:?}");
        };
        assert!(Arc::ptr_eq(restored.bundle(), &old));
        link.exit();
        assert_eq!(
            screens.log(),
            [
                "1 install 1",
                "1 commit 1",
                "1 refuse 2",
                "1 discard",
                "2 restore"
            ]
        );
    }

    #[test]
    fn a_refused_loading_frame_refuses_the_end_of_loading() {
        let chart = Arc::new(ChartBuilder::new(120_000).build().unwrap());
        let screens = Installers::default();
        let link = screens.spawn(&chart, &bundle());
        let frames = || screens.loading.load(Ordering::Acquire);
        screens.refuse_loading.store(true, Ordering::Release);
        link.loading().show(one_line("A"));
        assert!(wait_until(|| frames() == 1));
        link.loading().show(one_line("B"));
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(frames(), 1, "a refused lifetime drew again");
        let ended = link.end_loading();
        assert!(
            matches!(
                ended,
                Err(ScreenError::LoadingRefused(
                    skin_model::BuildError::InvalidReadouts
                ))
            ),
            "{ended:?}"
        );
        assert!(!link.failed());

        screens.refuse_loading.store(false, Ordering::Release);
        link.loading().show(one_line("C"));
        assert!(wait_until(|| frames() >= 3));
        link.end_loading().unwrap();
        link.exit();
        assert_eq!(screens.builds.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn a_loading_origin_outlives_a_screen_built_again() {
        let chart = Arc::new(ChartBuilder::new(120_000).build().unwrap());
        let skin = bundle();
        let screens = Installers::default();
        let link = screens.spawn(&chart, &skin);
        let frames = || screens.loading.load(Ordering::Acquire);
        let sink = link.loading();
        sink.show(one_line("A"));
        assert!(wait_until(|| frames() >= 3));
        screens.fail.store(true, Ordering::Release);
        sink.show(one_line("A"));
        assert!(wait_until(|| link.failed()));
        screens.fail.store(false, Ordering::Release);
        link.prepare().unwrap();
        let from = frames();
        sink.show(one_line("A"));
        assert!(wait_until(|| frames() >= from + 3));
        link.end_loading().unwrap();
        link.loading().show(one_line("B"));
        let from = frames();
        assert!(wait_until(|| frames() >= from + 3));
        link.end_loading().unwrap();
        link.exit();

        let restored = screens.restored.lock().unwrap().clone();
        assert!(Arc::ptr_eq(restored[0].1.bundle(), &skin));
        let origins = screens.origins.lock().unwrap().clone();
        let lifetimes: Vec<u64> = origins.iter().map(|o| o.1).collect();
        let first = lifetimes[0];
        let of = |device: u64, lifetime: u64| -> Vec<TimeUs> {
            origins
                .iter()
                .filter(|o| o.0 == device && o.1 == lifetime)
                .map(|o| o.2)
                .collect()
        };
        let (before, after) = (of(1, first), of(2, first));
        assert!(before.len() >= 3 && after.len() >= 3, "{origins:?}");
        assert!(
            before.iter().chain(&after).all(|t| *t == before[0]),
            "{origins:?}"
        );
        let next = of(2, first + 1);
        assert!(next.len() >= 3, "{origins:?}");
        assert!(next.iter().all(|t| *t == next[0] && *t > before[0]));
    }

    type Adaptations = Arc<std::sync::Mutex<Vec<(Vec<u64>, bool)>>>;

    struct Adapted {
        seen: Adaptations,
    }

    impl Screen for Adapted {
        fn load(
            &mut self,
            _chart: &Chart,
            _section: Option<&eval::Section>,
        ) -> Result<(), RenderError> {
            Ok(())
        }
        fn wait(&self) -> bool {
            true
        }
        fn paced(&self) -> bool {
            false
        }
        fn build(&mut self, f: &FrameInput<'_>) -> Result<(), skin_model::BuildError> {
            let frame = render::skin_frame(f);
            assert!(std::ptr::eq(frame.tally, &f.view.tally));
            let seqs = frame.effects.iter().map(|e| e.seq).collect();
            self.seen.lock().unwrap().push((seqs, frame.playing));
            Ok(())
        }
        fn draw(&mut self) -> Result<FrameTiming, RenderError> {
            Ok(timing(true))
        }
        fn text(&mut self, _lines: &[&str]) -> Result<bool, RenderError> {
            Ok(true)
        }
        #[cfg(feature = "dev-tools")]
        fn read_back(&self) -> Option<(u32, u32, Vec<u8>)> {
            None
        }
    }

    #[test]
    fn effects_reach_the_skin_frames_in_order_across_drains() {
        use game::DeviceSettings;
        use input::DeviceKind;

        let buffer = Vec::<eval::JudgeEvent>::with_capacity(2).capacity();
        let mut builder = ChartBuilder::new(120_000);
        for k in 0..6 {
            builder = builder.tap(Lane::new(1).unwrap(), TimeUs(1_000_000 + k * 200_000));
        }
        let chart = builder.build().unwrap();
        let rule = rules::tapestry();
        let device = DeviceSettings::default().profile(&[DeviceKind::Keyboard], &[]);
        let (mut writer, reader) = input::source_queue(32);
        for e in input::autoplay(&chart, &device.sources[0]).unwrap() {
            writer.push(e).unwrap();
        }
        writer.publish(TimeUs(3_000_000));
        let (mut logic, side) = Logic::<SourceReader>::new(
            &chart,
            &rule,
            &device,
            &InputStart::default(),
            vec![reader],
            LogicConfig {
                judge: eval::JudgeAssist::Off,
                ln_mode: bms_model::LnMode::Ln,
                inputs: 32,
                effects: 64,
            },
            Vec::new(),
        )
        .unwrap();
        logic.advance_to(TimeUs(3_000_001));
        let queued: Vec<u64> = logic.events().iter().map(|e| e.seq).collect();
        assert!(queued.len() > 2 * buffer);
        let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
        let noted = Arc::clone(&seen);
        let make: MakeScreen = Box::new(move |_| {
            Ok(Box::new(Adapted {
                seen: Arc::clone(&noted),
            }) as Box<dyn Screen>)
        });
        let clock = QpcClock::start();
        let link = spawn(
            make,
            Some(Arc::new(chart.clone())),
            None,
            clock,
            View { effects: buffer },
            measure(clock),
            Box::new(NoFrames),
        )
        .unwrap();
        link.send(RenderMsg::Play {
            state_origin: TimeUs(0),
            side,
            measure: play_measure(clock.now()),
        });
        let drawn = || -> usize { seen.lock().unwrap().iter().map(|(s, _)| s.len()).sum() };
        assert!(wait_until(|| drawn() >= queued.len()));
        let _ = link.finish(clock.now());
        link.exit();
        let frames = seen.lock().unwrap().clone();
        assert!(frames.iter().all(|(s, _)| s.len() <= buffer), "{frames:?}");
        assert!(frames.iter().filter(|(s, _)| !s.is_empty()).count() > 1);
        let order: Vec<u64> = frames.iter().flat_map(|(s, _)| s.iter().copied()).collect();
        assert_eq!(order, queued);
        let playing = logic.view().playing;
        assert!(frames.iter().all(|&(_, p)| p == playing));
    }

    type Closings = Arc<std::sync::Mutex<Vec<(TimeUs, Option<TimeUs>, bool)>>>;

    struct ClosingFrames {
        seen: Closings,
    }

    impl Screen for ClosingFrames {
        fn load(
            &mut self,
            _chart: &Chart,
            _section: Option<&eval::Section>,
        ) -> Result<(), RenderError> {
            Ok(())
        }
        fn wait(&self) -> bool {
            true
        }
        fn paced(&self) -> bool {
            false
        }
        fn build(&mut self, f: &FrameInput<'_>) -> Result<(), skin_model::BuildError> {
            let frame = render::skin_frame(f);
            self.seen
                .lock()
                .unwrap()
                .push((frame.now, frame.closing, frame.playing));
            Ok(())
        }
        fn draw(&mut self) -> Result<FrameTiming, RenderError> {
            Ok(timing(true))
        }
        fn text(&mut self, _lines: &[&str]) -> Result<bool, RenderError> {
            Ok(true)
        }
        #[cfg(feature = "dev-tools")]
        fn read_back(&self) -> Option<(u32, u32, Vec<u8>)> {
            None
        }
    }

    #[test]
    fn closing_frames_draw_on_the_play_clock_until_the_end() {
        use game::DeviceSettings;
        use input::DeviceKind;

        let chart = ChartBuilder::new(120_000)
            .tap(Lane::new(1).unwrap(), TimeUs(1_000_000))
            .build()
            .unwrap();
        let rule = rules::tapestry();
        let device = DeviceSettings::default().profile(&[DeviceKind::Keyboard], &[]);
        let (writer, reader) = input::source_queue(8);
        writer.publish(TimeUs(0));
        let (mut logic, side) = Logic::<SourceReader>::new(
            &chart,
            &rule,
            &device,
            &InputStart::default(),
            vec![reader],
            LogicConfig {
                judge: eval::JudgeAssist::Off,
                ln_mode: bms_model::LnMode::Ln,
                inputs: 8,
                effects: 8,
            },
            Vec::new(),
        )
        .unwrap();
        logic.advance_to(TimeUs(1));
        let at = TimeUs(-5_000_000);
        logic.enter_closing(at);
        let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
        let noted = Arc::clone(&seen);
        let make: MakeScreen = Box::new(move |_| {
            Ok(Box::new(ClosingFrames {
                seen: Arc::clone(&noted),
            }) as Box<dyn Screen>)
        });
        let clock = QpcClock::start();
        let link = spawn(
            make,
            Some(Arc::new(chart.clone())),
            None,
            clock,
            View { effects: 8 },
            measure(clock),
            Box::new(NoFrames),
        )
        .unwrap();
        link.send(RenderMsg::Play {
            state_origin: TimeUs(0),
            side,
            measure: play_measure(clock.now()),
        });
        let closing = || {
            seen.lock()
                .unwrap()
                .iter()
                .filter(|(_, c, _)| *c == Some(at))
                .count()
        };
        assert!(wait_until(|| closing() >= 3));
        let _ = link.finish(clock.now());
        link.exit();
        let frames: Vec<_> = seen
            .lock()
            .unwrap()
            .iter()
            .copied()
            .filter(|(_, c, _)| *c == Some(at))
            .collect();
        assert!(frames.len() >= 3, "{frames:?}");
        assert!(frames.iter().all(|&(_, _, playing)| !playing), "{frames:?}");
        assert!(frames.windows(2).all(|w| w[0].0 <= w[1].0), "{frames:?}");
        assert!(
            frames.first().unwrap().0 < frames.last().unwrap().0,
            "{frames:?}"
        );
    }

    #[derive(Debug, Default)]
    struct Probed {
        restores: Vec<(bool, u64, Probing)>,
        installs: Vec<u64>,
        staged_atlas: Vec<u64>,
        commits: Vec<(u64, Probing)>,
        loadings: Vec<(u64, u64, TimeUs, Option<TimeUs>)>,
        presentations: Vec<render::LoadingPresentation>,
    }

    type Probing = Result<(usize, [[u8; 3]; 4]), RenderError>;

    const SAMPLES: [(u32, u32); 4] = [(480, 540), (1_440, 540), (1_250, 150), (1_550, 150)];

    const RED: [u8; 3] = [255, 0, 0];
    const BLACK: [u8; 3] = [0; 3];

    struct Probe {
        menu: crate::menu_screen::MenuScreen,
        fail: Arc<AtomicBool>,
        judge: Arc<AtomicBool>,
        gauges: Arc<std::sync::atomic::AtomicUsize>,
        probed: Arc<std::sync::Mutex<Probed>>,
    }

    impl Probe {
        fn frame(&mut self) -> Probing {
            let mut v = crate::render_common::view(0, 0);
            let gauge = v.gauges[0];
            v.gauges.resize(self.gauges.load(Ordering::Acquire), gauge);
            let judged = [eval::JudgeEvent {
                seq: 1,
                time: TimeUs(0),
                origin: Some(TimeUs(0)),
                kind: eval::JudgeEventKind::Judged {
                    end: false,
                    lane: Lane::new(1).unwrap(),
                    note: 0,
                    judgment: rules::Judgment::Great,
                    deviation: Some(TimeUs(0)),
                    release: None,
                    combo: 1,
                    presses: 0,
                },
            }];
            let effects: &[eval::JudgeEvent] = if self.judge.load(Ordering::Acquire) {
                &judged
            } else {
                &[]
            };
            let r = self.menu.renderer_mut();
            let f = crate::render_common::input(&v, TimeUs(1_000), TimeUs(0), effects);
            let sprites = r.frame(&f)?.sprites;
            let p = r.read_back();
            Ok((
                sprites,
                SAMPLES.map(|at| crate::render_common::rgb_at(&p, 1_920, at)),
            ))
        }

        fn probed(&self) -> std::sync::MutexGuard<'_, Probed> {
            self.probed.lock().unwrap()
        }
    }

    impl Screen for Probe {
        fn load(
            &mut self,
            chart: &Chart,
            section: Option<&eval::Section>,
        ) -> Result<(), RenderError> {
            self.menu.load(chart, section)
        }
        fn prepare_attempt(
            &mut self,
            a: &render::AttemptInput<'_>,
            skin: Option<&Arc<render::SkinBundle>>,
            request: u64,
            lifetime: Option<u64>,
        ) -> Option<Result<Preparation, RenderError>> {
            let answer = self.menu.prepare_attempt(a, skin, request, lifetime);
            if matches!(answer, Some(Ok(Preparation::Ready))) {
                let staged = self.menu.renderer_mut().memory().staged_atlas;
                self.probed().staged_atlas.push(staged);
            }
            answer
        }
        fn upload_boundary(
            &mut self,
            past: &mut dyn render::UploadGate,
            slice: Duration,
        ) -> render::Uploaded {
            self.menu.upload_boundary(past, slice)
        }
        fn creating(&self) -> bool {
            self.menu.creating()
        }
        fn set_residency(
            &mut self,
            holder: render::ResidencyHolder,
            clock: Arc<dyn bms_model::TimeSource>,
        ) {
            self.menu.set_residency(holder, clock);
        }
        fn room_waits(&self, kind: ScreenKind, bundle: &Arc<render::SkinBundle>) -> bool {
            self.menu.room_waits(kind, bundle)
        }
        fn pages_room_waits(&self, pages: &Arc<skin_model::PackedPages>) -> bool {
            self.menu.pages_room_waits(pages)
        }
        fn upload_state(&self) -> render::UploadState {
            self.menu.upload_state()
        }
        fn upload_waited(&self) -> bool {
            self.menu.upload_waited()
        }
        fn wait_step(&mut self, timeout: std::time::Duration) -> Result<bool, render::RenderError> {
            self.menu.wait_step(timeout)
        }
        fn device(&self) -> u64 {
            self.menu.device()
        }
        fn commit(&mut self, token: render::PreparedToken) -> Result<(), render::CommitError> {
            self.menu.commit(token)?;
            let generation = self.menu.renderer_mut().resource_generation();
            let drew = self.frame();
            self.probed().commits.push((generation, drew));
            Ok(())
        }
        fn discard(&mut self) {
            self.menu.discard();
        }
        fn install(
            &mut self,
            kind: ScreenKind,
            skin: &Arc<render::SkinBundle>,
            request: u64,
        ) -> Result<Preparation, RenderError> {
            let answer = self.menu.install(kind, skin, request);
            if matches!(answer, Ok(Preparation::Ready)) {
                let staged = self.menu.renderer_mut().memory().staged_atlas;
                self.probed().installs.push(staged);
            }
            answer
        }
        fn install_stepped(
            &mut self,
            kind: ScreenKind,
            skin: &Arc<render::SkinBundle>,
            request: u64,
        ) -> Option<Result<Preparation, RenderError>> {
            let answer = self.menu.install_stepped(kind, skin, request);
            if matches!(answer, Some(Ok(Preparation::Ready))) {
                let staged = self.menu.renderer_mut().memory().staged_atlas;
                self.probed().installs.push(staged);
            }
            answer
        }
        fn installation(&self, kind: ScreenKind) -> Option<render::Installation> {
            self.menu.installation(kind)
        }
        fn restore(
            &mut self,
            kind: ScreenKind,
            installation: &render::Installation,
        ) -> Result<(), RenderError> {
            self.menu.restore(kind, installation)?;
            let r = self.menu.renderer_mut();
            let same = r
                .installed(kind)
                .is_some_and(|i| Arc::ptr_eq(i, installation.bundle()));
            let generation = r.resource_generation();
            let drew = self.frame();
            self.probed().restores.push((same, generation, drew));
            Ok(())
        }
        fn remove(&mut self, kind: ScreenKind) {
            self.menu.remove(kind);
        }
        fn wait(&self) -> bool {
            self.menu.wait()
        }
        fn paced(&self) -> bool {
            self.menu.paced()
        }
        fn build(&mut self, f: &FrameInput<'_>) -> Result<(), skin_model::BuildError> {
            self.menu.build(f)
        }
        fn draw(&mut self) -> Result<FrameTiming, RenderError> {
            self.menu.draw()
        }
        fn text(&mut self, lines: &[&str]) -> Result<bool, RenderError> {
            self.menu.text(lines)
        }
        fn menu(
            &mut self,
            page: &crate::menu_screen::MenuPage,
            changed: bool,
        ) -> Result<FrameTiming, RenderError> {
            if self.fail.load(Ordering::Acquire) {
                return Err(RenderError::SurfaceLost);
            }
            self.menu.menu(page, changed)
        }
        fn loading_text(
            &mut self,
            lifetime: u64,
            revision: u64,
            chart: &std::sync::Arc<crate::loading_text::ChosenChart>,
            on: Option<render::PreparedToken>,
        ) {
            self.menu.loading_text(lifetime, revision, chart, on);
        }
        fn text_settled(
            &self,
            lifetime: u64,
            revision: Option<u64>,
            on: Option<render::PreparedToken>,
        ) -> bool {
            self.menu.text_settled(lifetime, revision, on)
        }
        fn drop_loading_text(&mut self) {
            self.menu.drop_loading_text();
        }
        fn loading_text_held(&self) -> bool {
            self.menu.loading_text_held()
        }
        fn grant_probe(&self) -> Option<render::GrantProbe> {
            self.menu.grant_probe()
        }
        fn loading(
            &mut self,
            page: &crate::menu_screen::MenuPage,
            update: Option<&LoadingUpdate>,
            changed: bool,
            frame: &render::LoadingFrame<'_>,
        ) -> Result<Result<FrameTiming, skin_model::BuildError>, RenderError> {
            if self.fail.load(Ordering::Acquire) {
                return Err(RenderError::SurfaceLost);
            }
            let drawn = self.menu.loading(page, update, changed, frame)?;
            let device = self.menu.device();
            if let Some(i) = self.menu.installation(ScreenKind::Play) {
                let when = i.loading().timer(crate::render_decl::WHEN_SLOT);
                let mut probed = self.probed();
                probed
                    .loadings
                    .push((device, frame.lifetime, frame.load.since, when));
                probed.presentations.push(i.loading().clone());
            }
            Ok(drawn)
        }
        fn resize(&mut self, width: u32, height: u32) {
            self.menu.resize(width, height);
        }
        fn target(&self) -> [u32; 2] {
            self.menu.target()
        }
        #[cfg(feature = "dev-tools")]
        fn read_back(&self) -> Option<(u32, u32, Vec<u8>)> {
            self.menu.read_back()
        }
    }

    #[test]
    fn a_loading_presentation_keeps_its_lifetime_across_a_rebuilt_renderer() {
        use crate::render_decl::{Look, bundle};

        let chart = Arc::new(ChartBuilder::new(120_000).build().unwrap());
        let dir = tempfile::tempdir().unwrap();
        let look = Look {
            loading: true,
            ..Look::left([255, 0, 0, 255])
        };
        let (skin, _) = bundle(
            &crate::render_common::offscreen(1_920, 1_080),
            dir.path(),
            &look,
        );
        let fail = Arc::new(AtomicBool::new(false));
        let probed = Arc::new(std::sync::Mutex::new(Probed::default()));
        let builds = Arc::new(AtomicU32::new(0));
        let (f, p, b) = (Arc::clone(&fail), Arc::clone(&probed), Arc::clone(&builds));
        let make: MakeScreen = Box::new(move |_| {
            b.fetch_add(1, Ordering::SeqCst);
            let renderer = render::Renderer::new(
                render::Target::Offscreen {
                    width: 1_920,
                    height: 1_080,
                },
                render::AdapterChoice::Warp,
            )?;
            Ok(Box::new(Probe {
                menu: crate::menu_screen::MenuScreen::new(
                    renderer,
                    Some(render::text::Fonts::runtime()?),
                ),
                fail: Arc::clone(&f),
                judge: Arc::new(AtomicBool::new(false)),
                gauges: Arc::new(std::sync::atomic::AtomicUsize::new(2)),
                probed: Arc::clone(&p),
            }) as Box<dyn Screen>)
        });
        let link = spawn_empty(make);
        link.load(Arc::clone(&chart), None).unwrap();
        assert_eq!(
            link.select(ScreenKind::Play, Some(Arc::clone(&skin)))
                .wait()
                .unwrap(),
            Preparation::Ready
        );
        let drawn = || probed.lock().unwrap().loadings.len();
        let sink = link.loading();
        sink.show(one_line("A"));
        assert!(wait_until(|| drawn() >= 3));

        let attempt = preset_attempt(&chart, &rules::tapestry(), None, "T");
        assert_eq!(
            link.prepare_attempt(attempt, || false).unwrap(),
            Preparation::Ready
        );
        link.commit_attempt().unwrap();
        let from = drawn();
        assert!(wait_until(|| drawn() >= from + 3));

        let (first_device, a) = {
            let probed = probed.lock().unwrap();
            (probed.loadings[0].0, probed.loadings[0].1)
        };
        dir.close().unwrap();
        fail.store(true, Ordering::Release);
        assert!(wait_until(|| link.failed()));
        fail.store(false, Ordering::Release);
        link.prepare().unwrap();
        sink.show(one_line("A"));
        type Seen = (u64, u64, TimeUs, Option<TimeUs>);
        let counted = |what: &dyn Fn(&Seen) -> bool| {
            probed
                .lock()
                .unwrap()
                .loadings
                .iter()
                .filter(|l| what(l))
                .count()
        };
        assert!(wait_until(
            || counted(&|l| l.0 != first_device && l.1 == a) >= 3
        ));

        link.end_loading().unwrap();
        link.loading().show(one_line("B"));
        assert!(wait_until(|| counted(&|l| l.1 != a) >= 3));
        link.end_loading().unwrap();
        link.exit();
        assert_eq!(builds.load(Ordering::SeqCst), 2);

        let probed = probed.lock().unwrap();
        let all = &probed.loadings;
        let rebuilt = all.iter().position(|l| l.1 != a).unwrap();
        assert!(all[rebuilt..].iter().all(|l| l.1 != a), "{all:?}");
        let b = all[rebuilt].1;
        let (_, _, since, when) = all[0];
        let started = when.expect("the when timer starts on the first frame");
        let lifetime_a = &all[..rebuilt];
        assert!(lifetime_a.iter().all(|l| l.1 == a), "{all:?}");
        assert!(lifetime_a.iter().any(|l| l.0 != first_device), "{all:?}");
        assert!(
            lifetime_a
                .iter()
                .all(|&(_, _, s, w)| s == since && w == Some(started)),
            "{all:?}"
        );
        assert!(
            probed.presentations[..rebuilt]
                .iter()
                .all(|p| p.same(&probed.presentations[0]))
        );
        let lifetime_b = &all[rebuilt..];
        let (_, _, since_b, when_b) = lifetime_b[0];
        assert!(since_b > since, "{all:?}");
        let started_b = when_b.expect("the when timer starts afresh");
        assert!(started_b > started, "{all:?}");
        assert!(
            lifetime_b
                .iter()
                .all(|&(_, l, s, w)| l == b && s == since_b && w == Some(started_b)),
            "{all:?}"
        );
    }

    #[derive(Clone, Copy, Debug)]
    struct Red {
        title: bool,
        artist: bool,
        genre: bool,
        full_title: bool,
        gauge: bool,
        line: bool,
        background: bool,
        percent: bool,
        progress: bool,
        animation_start: bool,
        animation_now: bool,
    }

    #[derive(Clone, Debug)]
    struct Shot {
        device: u64,
        target: [u32; 2],
        lifetime: u64,
        now: TimeUs,
        load: skin_model::LoadState,
        gauge: Option<skin_model::LoadingGauge>,
        text: u64,
        bundle: Option<usize>,
        when: Option<TimeUs>,
        progress: Option<TimeUs>,
        staged: u64,
        red: Option<Red>,
        glyphs: Option<[[u8; 3]; 4]>,
        pending: u32,
        remaining: Option<TimeUs>,
        remaining_s: Option<i32>,
    }

    type Shots = Arc<std::sync::Mutex<Vec<Shot>>>;

    type Resize = Arc<std::sync::Mutex<Option<(Option<u64>, (u32, u32))>>>;

    struct Recorder {
        menu: crate::menu_screen::MenuScreen,
        shots: Shots,
        builds: Arc<AtomicU32>,
        resize: Resize,
        fail: Arc<AtomicBool>,
        hold_up: Arc<AtomicBool>,
        #[cfg(feature = "dev-tools")]
        text_fault: Arc<AtomicBool>,
        pending: Arc<AtomicU32>,
        settled: Arc<std::sync::Mutex<Vec<(u64, bool)>>>,
    }

    impl Recorder {
        fn shot(&mut self, frame: &render::LoadingFrame<'_>, drawn: bool) -> Shot {
            use crate::render_decl::{
                ANIMATION, ARTIST, BACKGROUND, FULL_TITLE, GAUGE, GENRE, LINE_AT, PERCENT_MARK,
                PROGRESS_MARK, PROGRESS_SLOT, TITLE, WHEN_SLOT,
            };
            let device = self.menu.device();
            let installation = self.menu.installation(ScreenKind::Play);
            let r = self.menu.renderer_mut();
            let staged = r.memory().staged_text;
            let target = r.target();
            let pixels = (drawn && r.target() == [1_920, 1_080]).then(|| r.read_back());
            let glyphs = pixels.as_deref().map(crate::render_json::text_at);
            let red = pixels.map(|p| {
                let red_at = |at: (u32, u32)| crate::render_common::rgb_at(&p, 1_920, at) == RED;
                let centre = |[x, y, w, h]: [i32; 4]| {
                    red_at((
                        u32::try_from(x + w / 2).unwrap(),
                        u32::try_from(y + h / 2).unwrap(),
                    ))
                };
                let moved = ((frame.now.0 - frame.load.since.0) / 1_000).min(1_000);
                let x = 250 + moved;
                Red {
                    title: centre(TITLE),
                    artist: centre(ARTIST),
                    genre: centre(GENRE),
                    full_title: centre(FULL_TITLE),
                    gauge: centre(GAUGE),
                    line: red_at(LINE_AT),
                    background: centre(BACKGROUND),
                    percent: centre(PERCENT_MARK),
                    progress: centre(PROGRESS_MARK),
                    animation_start: centre(ANIMATION),
                    animation_now: red_at((u32::try_from(x).unwrap(), 950)),
                }
            });
            Shot {
                device,
                target,
                lifetime: frame.lifetime,
                now: frame.now,
                load: frame.load,
                gauge: frame.gauge,
                text: frame.text,
                bundle: installation
                    .as_ref()
                    .map(|i| Arc::as_ptr(i.bundle()) as *const () as usize),
                when: installation
                    .as_ref()
                    .and_then(|i| i.loading().timer(WHEN_SLOT)),
                progress: installation
                    .as_ref()
                    .and_then(|i| i.loading().timer(PROGRESS_SLOT)),
                staged,
                red,
                glyphs,
                pending: self.pending.load(Ordering::SeqCst),
                remaining: frame.remaining,
                remaining_s: installation
                    .as_ref()
                    .and_then(|i| i.loading().field(skin_model::field::TIME_REMAINING_S)),
            }
        }
    }

    impl Screen for Recorder {
        fn load(
            &mut self,
            chart: &Chart,
            section: Option<&eval::Section>,
        ) -> Result<(), RenderError> {
            self.menu.load(chart, section)
        }
        fn prepare_attempt(
            &mut self,
            a: &render::AttemptInput<'_>,
            skin: Option<&Arc<render::SkinBundle>>,
            request: u64,
            lifetime: Option<u64>,
        ) -> Option<Result<Preparation, RenderError>> {
            self.menu.prepare_attempt(a, skin, request, lifetime)
        }
        fn upload_boundary(
            &mut self,
            past: &mut dyn render::UploadGate,
            slice: Duration,
        ) -> render::Uploaded {
            if self.hold_up.load(Ordering::Acquire) {
                return render::Uploaded {
                    bga: render::BgaStep::Idle,
                    staged: None,
                    text: None,
                    chart: None,
                    pages: None,
                };
            }
            let up = self.menu.upload_boundary(past, slice);
            if let Some(done) = &up.text {
                self.settled
                    .lock()
                    .unwrap()
                    .push((done.lifetime, done.result.is_ok()));
            }
            up
        }
        fn creating(&self) -> bool {
            self.menu.creating()
        }
        fn set_residency(
            &mut self,
            holder: render::ResidencyHolder,
            clock: Arc<dyn bms_model::TimeSource>,
        ) {
            self.menu.set_residency(holder, clock);
        }
        fn room_waits(&self, kind: ScreenKind, bundle: &Arc<render::SkinBundle>) -> bool {
            self.menu.room_waits(kind, bundle)
        }
        fn pages_room_waits(&self, pages: &Arc<skin_model::PackedPages>) -> bool {
            self.menu.pages_room_waits(pages)
        }
        fn upload_state(&self) -> render::UploadState {
            if self.hold_up.load(Ordering::Acquire) {
                return render::UploadState::Idle;
            }
            self.menu.upload_state()
        }
        fn upload_waited(&self) -> bool {
            !self.hold_up.load(Ordering::Acquire) && self.menu.upload_waited()
        }
        fn begin_pages(
            &mut self,
            pages: &Arc<skin_model::PackedPages>,
            ticket: u64,
        ) -> Result<Option<render::PagesBegun>, RenderError> {
            self.menu.begin_pages(pages, ticket)
        }
        fn publish_pages(&mut self) -> Option<u64> {
            self.menu.publish_pages()
        }
        fn withdraw_pages(&mut self) -> Option<u64> {
            self.menu.withdraw_pages()
        }
        fn installed_pages(&self, kind: ScreenKind) -> Option<Arc<skin_model::PackedPages>> {
            self.menu.installed_pages(kind)
        }
        fn wait_step(&mut self, timeout: std::time::Duration) -> Result<bool, render::RenderError> {
            self.menu.wait_step(timeout)
        }
        fn device(&self) -> u64 {
            self.menu.device()
        }
        fn commit(&mut self, token: render::PreparedToken) -> Result<(), render::CommitError> {
            self.menu.commit(token)
        }
        fn discard(&mut self) {
            self.menu.discard();
        }
        fn install(
            &mut self,
            kind: ScreenKind,
            skin: &Arc<render::SkinBundle>,
            request: u64,
        ) -> Result<Preparation, RenderError> {
            self.menu.install(kind, skin, request)
        }
        fn install_stepped(
            &mut self,
            kind: ScreenKind,
            skin: &Arc<render::SkinBundle>,
            request: u64,
        ) -> Option<Result<Preparation, RenderError>> {
            self.menu.install_stepped(kind, skin, request)
        }
        fn installation(&self, kind: ScreenKind) -> Option<render::Installation> {
            self.menu.installation(kind)
        }
        fn restore(
            &mut self,
            kind: ScreenKind,
            installation: &render::Installation,
        ) -> Result<(), RenderError> {
            self.menu.restore(kind, installation)
        }
        fn remove(&mut self, kind: ScreenKind) {
            self.menu.remove(kind);
        }
        fn wait(&self) -> bool {
            self.menu.wait()
        }
        fn paced(&self) -> bool {
            self.menu.paced()
        }
        fn build(&mut self, f: &FrameInput<'_>) -> Result<(), skin_model::BuildError> {
            self.builds.fetch_add(1, Ordering::SeqCst);
            self.menu.build(f)
        }
        fn draw(&mut self) -> Result<FrameTiming, RenderError> {
            self.menu.draw()
        }
        fn text(&mut self, lines: &[&str]) -> Result<bool, RenderError> {
            self.menu.text(lines)
        }
        fn menu(
            &mut self,
            page: &crate::menu_screen::MenuPage,
            changed: bool,
        ) -> Result<FrameTiming, RenderError> {
            self.menu.menu(page, changed)
        }
        fn loading_text(
            &mut self,
            lifetime: u64,
            revision: u64,
            chart: &std::sync::Arc<crate::loading_text::ChosenChart>,
            on: Option<render::PreparedToken>,
        ) {
            self.menu.loading_text(lifetime, revision, chart, on);
        }
        fn text_settled(
            &self,
            lifetime: u64,
            revision: Option<u64>,
            on: Option<render::PreparedToken>,
        ) -> bool {
            self.menu.text_settled(lifetime, revision, on)
        }
        fn drop_loading_text(&mut self) {
            self.menu.drop_loading_text();
        }
        fn loading_text_held(&self) -> bool {
            self.menu.loading_text_held()
        }
        fn grant_probe(&self) -> Option<render::GrantProbe> {
            self.menu.grant_probe()
        }
        fn loading(
            &mut self,
            page: &crate::menu_screen::MenuPage,
            update: Option<&LoadingUpdate>,
            changed: bool,
            frame: &render::LoadingFrame<'_>,
        ) -> Result<Result<FrameTiming, skin_model::BuildError>, RenderError> {
            if self.fail.load(Ordering::Acquire) {
                return Err(RenderError::SurfaceLost);
            }
            #[cfg(feature = "dev-tools")]
            if self.text_fault.swap(false, Ordering::AcqRel) {
                self.menu.renderer_mut().fail_next_text_wait();
            }
            {
                let mut resize = self.resize.lock().unwrap();
                if let Some((at, (w, h))) = *resize
                    && at.is_none_or(|r| update.is_some_and(|u| u.revision == r))
                {
                    *resize = None;
                    self.menu.resize(w, h);
                }
            }
            let drawn = self.menu.loading(page, update, changed, frame)?;
            let shot = self.shot(frame, drawn.is_ok());
            self.shots.lock().unwrap().push(shot);
            Ok(drawn)
        }
        fn pending_loading(
            &mut self,
            page: &crate::menu_screen::MenuPage,
            changed: bool,
        ) -> Result<FrameTiming, RenderError> {
            let t = self.menu.pending_loading(page, changed)?;
            if t.presented() {
                self.pending.fetch_add(1, Ordering::SeqCst);
            }
            Ok(t)
        }
        fn resize(&mut self, width: u32, height: u32) {
            self.menu.resize(width, height);
        }
        fn target(&self) -> [u32; 2] {
            self.menu.target()
        }
        #[cfg(feature = "dev-tools")]
        fn read_back(&self) -> Option<(u32, u32, Vec<u8>)> {
            self.menu.read_back()
        }
    }

    struct Recording {
        shots: Shots,
        builds: Arc<AtomicU32>,
        resize: Resize,
        fail: Arc<AtomicBool>,
        hold_up: Arc<AtomicBool>,
        made: Arc<AtomicU32>,
        #[cfg(feature = "dev-tools")]
        text_fault: Arc<AtomicBool>,
        pending: Arc<AtomicU32>,
        settled: Arc<std::sync::Mutex<Vec<(u64, bool)>>>,
    }

    impl Recording {
        fn new() -> (super::RenderLink, Self) {
            let shots: Shots = Arc::new(std::sync::Mutex::new(Vec::new()));
            let builds = Arc::new(AtomicU32::new(0));
            let resize: Resize = Arc::new(std::sync::Mutex::new(None));
            let fail = Arc::new(AtomicBool::new(false));
            let hold_up = Arc::new(AtomicBool::new(false));
            let h = Arc::clone(&hold_up);
            let made = Arc::new(AtomicU32::new(0));
            #[cfg(feature = "dev-tools")]
            let text_fault = Arc::new(AtomicBool::new(false));
            #[cfg(feature = "dev-tools")]
            let t = Arc::clone(&text_fault);
            let pending = Arc::new(AtomicU32::new(0));
            let settled: Arc<std::sync::Mutex<Vec<(u64, bool)>>> = Arc::default();
            let (p, d) = (Arc::clone(&pending), Arc::clone(&settled));
            let (s, b, r, f, m) = (
                Arc::clone(&shots),
                Arc::clone(&builds),
                Arc::clone(&resize),
                Arc::clone(&fail),
                Arc::clone(&made),
            );
            let make: MakeScreen = Box::new(move |_| {
                m.fetch_add(1, Ordering::SeqCst);
                let renderer = render::Renderer::new(
                    render::Target::Offscreen {
                        width: 1_920,
                        height: 1_080,
                    },
                    render::AdapterChoice::Warp,
                )?;
                Ok(Box::new(Recorder {
                    menu: crate::menu_screen::MenuScreen::new(
                        renderer,
                        Some(render::text::Fonts::runtime()?),
                    ),
                    shots: Arc::clone(&s),
                    builds: Arc::clone(&b),
                    resize: Arc::clone(&r),
                    fail: Arc::clone(&f),
                    hold_up: Arc::clone(&h),
                    #[cfg(feature = "dev-tools")]
                    text_fault: Arc::clone(&t),
                    pending: Arc::clone(&p),
                    settled: Arc::clone(&d),
                }) as Box<dyn Screen>)
            });
            let recording = Self {
                shots,
                builds,
                resize,
                fail,
                hold_up,
                made,
                #[cfg(feature = "dev-tools")]
                text_fault,
                pending,
                settled,
            };
            (spawn_empty(make), recording)
        }

        fn count(&self) -> usize {
            self.shots.lock().unwrap().len()
        }

        fn more(&self, from: usize, n: usize) -> usize {
            assert!(
                wait_until(|| self.count() >= from + n),
                "{} frames",
                self.count()
            );
            self.count()
        }

        fn until(&self, from: usize, what: impl Fn(&Shot) -> bool) -> usize {
            assert!(
                wait_until(|| self.shots.lock().unwrap().iter().skip(from).any(&what)),
                "{:?}",
                self.shots
                    .lock()
                    .unwrap()
                    .iter()
                    .skip(from)
                    .collect::<Vec<_>>()
            );
            self.count()
        }

        fn shots(&self) -> Vec<Shot> {
            self.shots.lock().unwrap().clone()
        }
    }

    fn bridge_look() -> crate::render_decl::Look {
        crate::render_decl::Look {
            loading: true,
            structure: true,
            chart_text: true,
            progress: true,
            ..crate::render_decl::Look::left([255, 0, 0, 255])
        }
    }

    fn chosen_by(title: &str, artist: Option<&str>) -> LoadingText {
        let mut text = chosen(title);
        text.chart.artist = artist.map(str::to_owned);
        text
    }

    #[test]
    fn the_first_loading_frame_gives_a_full_plays_remaining_time() {
        let (link, rec) = Recording::new();
        let dir = tempfile::tempdir().unwrap();
        let (skin, _) = crate::render_decl::bundle(
            &crate::render_common::offscreen(1_920, 1_080),
            dir.path(),
            &bridge_look(),
        );
        let chart = Arc::new(ChartBuilder::new(120_000).build().unwrap());
        link.load(Arc::clone(&chart), None).unwrap();
        assert_eq!(
            link.select(ScreenKind::Play, Some(skin)).wait().unwrap(),
            Preparation::Ready
        );
        let mut full = chosen("A");
        full.chart.length_us = Some(TimeUs(25_000_000));
        full.chart.last_note_end = Some(TimeUs(18_200_000));
        link.begin_loading(&full, None, None);
        link.loading()
            .report(LoadInput::Stage(Stage::Chart), Some(one_line("A")));
        let a_end = rec.until(0, |s| s.remaining_s.is_some());
        link.end_loading().unwrap();
        let mut practice = full.clone();
        practice.practice = true;
        link.begin_loading(&practice, None, None);
        link.loading()
            .report(LoadInput::Stage(Stage::Chart), Some(one_line("A")));
        let end = rec.until(a_end, |s| s.remaining_s.is_some());
        link.end_loading().unwrap();
        link.exit();

        let shots = rec.shots();
        let first = &shots[0];
        assert_eq!(first.remaining, Some(TimeUs(23_200_000)), "{shots:?}");
        assert_eq!(first.remaining_s, Some(24), "{shots:?}");
        let b = shots[end - 1].lifetime;
        assert_ne!(first.lifetime, b);
        let first_b = shots.iter().find(|s| s.lifetime == b).unwrap();
        assert_eq!(first_b.remaining, None, "{shots:?}");
        assert_eq!(first_b.remaining_s, Some(0), "{shots:?}");
    }

    #[test]
    fn a_stalled_load_keeps_drawing_its_lifetime() {
        let (link, rec) = Recording::new();
        let dir = tempfile::tempdir().unwrap();
        let (skin, _) = crate::render_decl::bundle(
            &crate::render_common::offscreen(1_920, 1_080),
            dir.path(),
            &bridge_look(),
        );
        let chart = Arc::new(ChartBuilder::new(120_000).build().unwrap());
        link.load(Arc::clone(&chart), None).unwrap();
        assert_eq!(
            link.select(ScreenKind::Play, Some(skin)).wait().unwrap(),
            Preparation::Ready
        );

        link.begin_loading(&chosen_by("A", Some("a")), None, None);
        link.loading()
            .report(LoadInput::Stage(Stage::Chart), Some(one_line("A")));
        let a_end = rec.until(0, |s| s.red.is_some_and(|r| r.artist));
        link.end_loading().unwrap();

        let gauge = crate::loading_state::shown_gauge(&rules::tapestry(), 0);
        link.begin_loading(&chosen("B"), gauge, None);
        let sink = link.loading();
        sink.report(LoadInput::Stage(Stage::Chart), Some(one_line("B")));
        let four = Stage::Sounds { done: 4, files: 9 };
        sink.report(LoadInput::Stage(four), Some(one_line("B 4/9")));
        let forty = rec.until(a_end, |s| s.load.percent == 40);
        let stalled = rec.more(forty, 10);
        assert!(wait_until(|| rec.shots().last().is_some_and(|s| s
            .progress
            .is_some_and(|p| s.now.0 - p.0 > 200_000))));
        let end = rec.more(stalled, 3);
        link.end_loading().unwrap();
        link.exit();

        let shots = rec.shots();
        let a = shots[0].lifetime;
        let b = shots[end - 1].lifetime;
        assert_ne!(a, b);
        let lifetime_b: Vec<&Shot> = shots.iter().filter(|s| s.lifetime == b).collect();
        let first = lifetime_b[0];
        assert!(first.load.since > shots[0].load.since, "{shots:?}");
        assert!(first.load.since <= first.now);
        assert!(lifetime_b.iter().all(|s| s.load.since == first.load.since));
        let when = first
            .when
            .expect("the when timer starts on B's first frame");
        assert!(lifetime_b.iter().all(|s| s.when == Some(when)), "{shots:?}");
        assert!(lifetime_b.iter().all(|s| s.gauge == gauge), "{shots:?}");
        let from_forty: Vec<&Shot> = lifetime_b
            .iter()
            .copied()
            .skip_while(|s| s.load.percent != 40)
            .collect();
        assert!(from_forty.len() >= 10, "{shots:?}");
        assert!(from_forty.iter().all(|s| s.load.percent == 40), "{shots:?}");
        let started = from_forty[0]
            .progress
            .expect("the progress timer starts at 40");
        assert!(from_forty.iter().all(|s| s.progress == Some(started)));
        assert!(
            lifetime_b
                .iter()
                .take_while(|s| s.load.percent != 40)
                .all(|s| s.progress.is_none() && s.load.percent == 0)
        );
        let last = from_forty.last().unwrap();
        assert!(last.now.0 - started.0 > 200_000);
        for s in &from_forty {
            let r = s.red.unwrap();
            assert!(r.background && r.line && r.gauge, "{s:?}");
            assert!(r.percent && r.progress, "{s:?}");
            assert!(!r.artist && !r.genre, "{s:?}");
            assert!(r.animation_now, "{s:?}");
        }
        assert!(!last.red.unwrap().animation_start, "{last:?}");
        assert!(
            lifetime_b.iter().all(|s| !s.red.unwrap().artist),
            "{shots:?}"
        );
        let titled = lifetime_b
            .iter()
            .skip_while(|s| !s.red.unwrap().title)
            .collect::<Vec<_>>();
        assert!(titled.len() >= 10, "{shots:?}");
        assert!(titled.iter().all(|s| {
            let r = s.red.unwrap();
            r.title && r.full_title
        }));
        assert_eq!(rec.builds.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn a_lifetimes_descriptor_and_chart_text_change_in_place() {
        let (link, rec, text, _dir) = bridge_recording();
        link.begin_loading(&chosen_by("T", Some("x")), None, None);
        let sink = link.loading();
        sink.report(LoadInput::Stage(Stage::Chart), Some(one_line("T")));
        let shown = rec.until(0, |s| s.red.is_some_and(|r| r.title && r.artist));
        let hard = crate::loading_state::shown_gauge(&rules::tapestry(), 1);
        assert!(hard.is_some());
        crate::play::refresh_loading_gauge(
            &link,
            true,
            crate::loading_state::shown_gauge(&rules::tapestry(), 1),
        );
        let refreshed = rec.until(shown, |s| s.gauge == hard);
        sink.report(LoadInput::Stage(Stage::Loudness), Some(one_line("later")));
        let later = rec.more(refreshed, 3);
        let y = ChosenChart {
            title: Some("T".to_owned()),
            artist: Some("y".to_owned()),
            ..ChosenChart::default()
        };
        sink.report(LoadInput::Chart(y), None);
        let changed = rec.until(later, |s| s.text == 2);
        let replaced = rec.until(changed, |s| s.text == 2 && s.red.unwrap().artist);
        let gone = ChosenChart {
            title: Some("T".to_owned()),
            ..ChosenChart::default()
        };
        sink.report(LoadInput::Chart(gone), None);
        let cleared = rec.until(replaced, |s| s.text == 3);
        let end = rec.more(cleared, 3);
        link.end_loading().unwrap();
        link.exit();

        let shots = rec.shots();
        let all = &shots[..end];
        assert!(all.iter().all(|s| s.lifetime == all[0].lifetime));
        let since = all[0].load.since;
        assert!(all.iter().all(|s| s.load.since == since), "{all:?}");
        let when = all[0].when.unwrap();
        assert!(all.iter().all(|s| s.when == Some(when)), "{all:?}");
        let first_hard = all.iter().position(|s| s.gauge == hard).unwrap();
        assert!(all[..first_hard].iter().all(|s| s.gauge.is_none()));
        assert!(all[first_hard..].iter().all(|s| s.gauge == hard), "{all:?}");
        assert!(all[..first_hard].iter().all(|s| !s.red.unwrap().gauge));
        assert!(all[first_hard..].iter().all(|s| s.red.unwrap().gauge));
        let r2: Vec<&Shot> = all.iter().filter(|s| s.text == 2).collect();
        let installed = r2
            .iter()
            .position(|s| s.red.unwrap().artist)
            .expect("the replacement drawn");
        assert!(installed >= 1, "{r2:?}");
        assert!(
            r2[..installed].iter().all(|s| {
                let r = s.red.unwrap();
                !r.artist && r.title && s.staged > 0
            }),
            "{r2:?}"
        );
        assert!(r2[installed..].iter().all(|s| {
            let r = s.red.unwrap();
            r.artist && r.title && s.staged == 0
        }));
        let r3: Vec<&Shot> = all.iter().filter(|s| s.text == 3).collect();
        assert!(r3.iter().all(|s| {
            let r = s.red.unwrap();
            !r.artist && r.title
        }));
        assert_eq!(*text.strings.lock().unwrap(), ["T", "x", "y"]);
    }

    fn bridge_recording() -> (
        super::RenderLink,
        Recording,
        Arc<crate::render_decl::Text>,
        tempfile::TempDir,
    ) {
        let (link, rec) = Recording::new();
        let dir = tempfile::tempdir().unwrap();
        let (skin, text) = crate::render_decl::bundle(
            &crate::render_common::offscreen(1_920, 1_080),
            dir.path(),
            &bridge_look(),
        );
        let chart = Arc::new(ChartBuilder::new(120_000).build().unwrap());
        link.load(chart, None).unwrap();
        assert_eq!(
            link.select(ScreenKind::Play, Some(skin)).wait().unwrap(),
            Preparation::Ready
        );
        (link, rec, text.unwrap(), dir)
    }

    #[test]
    fn a_new_size_never_draws_a_dropped_field() {
        let (link, rec, _text, _dir) = bridge_recording();
        link.begin_loading(&chosen_by("T", Some("x")), None, None);
        let sink = link.loading();
        sink.report(LoadInput::Stage(Stage::Chart), Some(one_line("T")));
        let shown = rec.until(0, |s| s.red.is_some_and(|r| r.title && r.artist));
        *rec.resize.lock().unwrap() = Some((None, (960, 540)));
        let small = rec.until(shown, |s| s.target == [960, 540] && s.staged == 0);
        *rec.resize.lock().unwrap() = Some((Some(2), (1_920, 1_080)));
        sink.report(
            LoadInput::Chart(ChosenChart {
                title: Some("T".to_owned()),
                ..ChosenChart::default()
            }),
            None,
        );
        let end = rec.until(small, |s| s.text == 2 && s.red.is_some_and(|r| r.title));
        link.end_loading().unwrap();
        link.exit();

        let shots = rec.shots();
        let r2: Vec<&Shot> = shots[..end].iter().filter(|s| s.text == 2).collect();
        assert!(r2.iter().all(|s| s.target == [1_920, 1_080]), "{r2:?}");
        assert!(r2.iter().all(|s| !s.red.unwrap().artist), "{r2:?}");
    }

    #[test]
    fn each_lifetimes_first_skin_frame_has_its_text() {
        let (link, rec, _text, _dir) = bridge_recording();
        let mut lifetimes = Vec::new();
        let mut seen = 0;
        for (title, artist, held) in [
            ("T", "x", false),
            ("U", "y", true),
            ("U", "y", false),
            ("V", "z", true),
        ] {
            if held {
                link.begin_loading_held(&chosen_by(title, Some(artist)), None, None);
            } else {
                link.begin_loading(&chosen_by(title, Some(artist)), None, None);
            }
            let lifetime = link.loading_lifetime();
            if held {
                link.reveal_loading();
            }
            link.loading()
                .report(LoadInput::Stage(Stage::Chart), Some(one_line(title)));
            seen = rec.until(seen, |s| s.lifetime == lifetime);
            lifetimes.push(lifetime);
        }
        link.end_loading().unwrap();
        link.exit();

        let shots = rec.shots();
        for lifetime in lifetimes {
            let first = shots.iter().find(|s| s.lifetime == lifetime).unwrap();
            assert!(
                first.red.is_some_and(|r| r.title && r.artist),
                "{lifetime}: {first:?}"
            );
        }
    }

    #[test]
    fn the_decisions_reveal_draws_the_installed_skin_with_its_text_at_once() {
        let (link, rec, _text, _dir) = bridge_recording();
        link.show_decision(one_line("decision"), None);
        link.begin_loading_held(&chosen_by("U", Some("y")), None, None);
        let lifetime = link.loading_lifetime();
        link.loading()
            .report(LoadInput::Stage(Stage::Chart), Some(one_line("U")));
        assert!(
            wait_until(|| rec.settled.lock().unwrap().contains(&(lifetime, true))),
            "the held lifetime's text never installed under the decision: {:?}",
            rec.settled.lock().unwrap()
        );
        let pending = rec.pending.load(Ordering::SeqCst);
        let at = link.clock.now();
        link.arm_reveal(at, at);
        rec.until(0, |s| s.lifetime == lifetime);
        link.end_loading().unwrap();
        link.exit();

        let shots = rec.shots();
        let first = shots.iter().find(|s| s.lifetime == lifetime).unwrap();
        assert!(
            first.red.is_some_and(|r| r.title && r.artist),
            "the first skin frame: {first:?}"
        );
        assert_eq!(first.pending, pending, "a pending frame before the skin");
    }

    #[test]
    fn a_request_back_to_the_installed_text_after_a_clear_is_prepared_again() {
        let (link, rec, _text, _dir) = bridge_recording();
        link.begin_loading(&chosen_by("T", Some("x")), None, None);
        let sink = link.loading();
        sink.report(LoadInput::Stage(Stage::Chart), Some(one_line("T")));
        let shown = rec.until(0, |s| s.red.is_some_and(|r| r.title && r.artist));
        let by = |artist: &str| {
            LoadInput::Chart(ChosenChart {
                title: Some("T".to_owned()),
                artist: Some(artist.to_owned()),
                ..ChosenChart::default()
            })
        };
        rec.hold_up.store(true, Ordering::Release);
        sink.report(by("y"), None);
        let cleared = rec.until(shown, |s| s.text == 2 && s.red.is_some_and(|r| !r.artist));
        sink.report(by("x"), None);
        let back = rec.until(cleared, |s| s.text == 3);
        rec.hold_up.store(false, Ordering::Release);
        rec.until(back, |s| {
            s.text == 3 && s.red.is_some_and(|r| r.title && r.artist)
        });
        link.end_loading().unwrap();
        link.exit();
    }

    #[cfg(feature = "dev-tools")]
    #[test]
    fn a_pages_answer_follows_the_results_record() {
        let (link, rec) = Recording::new();
        let (_dir, skin) = result::fixed_skin();
        let chart = Arc::new(ChartBuilder::new(120_000).build().unwrap());
        link.load(chart, None).unwrap();
        rec.hold_up.store(true, Ordering::Release);
        let mut t = link.begin_result_pages(Arc::clone(skin.atlas_pages()));
        assert!(link.fence(Duration::from_secs(10)));
        assert!(t.poll(Duration::ZERO).is_none(), "in hand");
        let holding = Arc::new(AtomicBool::new(false));
        let freed = Arc::new(AtomicBool::new(false));
        let hold = link.result_status_hold();
        let (h, f) = (Arc::clone(&holding), Arc::clone(&freed));
        let holder = std::thread::spawn(move || {
            hold(&mut || {
                h.store(true, Ordering::Release);
                std::thread::sleep(Duration::from_secs(2));
                f.store(true, Ordering::Release);
            });
        });
        assert!(wait_until(|| holding.load(Ordering::Acquire)));
        rec.hold_up.store(false, Ordering::Release);
        let (woke, _fenced) = std::sync::mpsc::sync_channel(1);
        link.send(RenderMsg::Fence(woke));
        let answer = result::pages_answer(&mut t);
        assert!(
            freed.load(Ordering::Acquire),
            "answered with the status held"
        );
        assert_eq!(answer, super::PagesAnswer::Ready);
        assert_eq!(link.result_status().installed, Some(skin.atlas_id()));
        holder.join().unwrap();
        link.exit();
    }

    #[test]
    fn a_frame_pending_on_the_text_declares_the_skins_time() {
        let (link, rec) = Recording::new();
        let dir = tempfile::tempdir().unwrap();
        let (skin, _) = crate::render_decl::bundle(
            &crate::render_common::offscreen(1_920, 1_080),
            dir.path(),
            &crate::render_decl::Look {
                loadend: Some(TimeUs(2_000_000)),
                ..bridge_look()
            },
        );
        let chart = Arc::new(ChartBuilder::new(120_000).build().unwrap());
        link.load(chart, None).unwrap();
        assert_eq!(
            link.select(ScreenKind::Play, Some(skin)).wait().unwrap(),
            Preparation::Ready
        );
        rec.hold_up.store(true, Ordering::Release);
        link.begin_loading(&chosen_by("T", Some("x")), None, None);
        link.loading()
            .report(LoadInput::Stage(Stage::Chart), Some(one_line("T")));
        assert!(wait_until(|| link.loading_acked() >= 2));
        assert_eq!(rec.count(), 0, "{:?}", rec.shots());
        assert_eq!(link.loading_loadend(), Some(TimeUs(2_000_000)));
        rec.hold_up.store(false, Ordering::Release);
        let filled = rec.until(0, |s| s.red.is_some());
        link.end_loading().unwrap();
        link.exit();

        let shots = rec.shots();
        assert!(
            shots[0].red.is_some_and(|r| r.title && r.artist),
            "{:?}",
            &shots[..filled]
        );
    }

    #[test]
    fn a_refused_revision_is_laid_out_again_by_the_next() {
        let (link, rec, text, _dir) = bridge_recording();
        link.begin_loading(&chosen_by("T", Some("x")), None, None);
        let sink = link.loading();
        sink.report(LoadInput::Stage(Stage::Chart), Some(one_line("T")));
        let shown = rec.until(0, |s| s.red.is_some_and(|r| r.title && r.artist));
        text.refuse.store(true, Ordering::SeqCst);
        sink.report(
            LoadInput::Chart(ChosenChart {
                title: Some("T".to_owned()),
                artist: Some("y".to_owned()),
                ..ChosenChart::default()
            }),
            None,
        );
        let refused = rec.until(shown, |s| s.text == 2);
        let refused = rec.until(refused, |s| s.text == 2);
        let asked = text.rasters.load(Ordering::SeqCst);
        text.refuse.store(false, Ordering::SeqCst);
        sink.report(
            LoadInput::Chart(ChosenChart {
                title: Some("T".to_owned()),
                artist: Some("y".to_owned()),
                genre: Some("g".to_owned()),
                ..ChosenChart::default()
            }),
            None,
        );
        let end = rec.until(refused, |s| {
            s.text == 3 && s.red.is_some_and(|r| r.title && r.artist && r.genre)
        });
        link.end_loading().unwrap();
        link.exit();

        let shots = rec.shots();
        let r2: Vec<&Shot> = shots[..end].iter().filter(|s| s.text == 2).collect();
        assert!(r2.len() >= 2, "{r2:?}");
        assert!(r2.iter().all(|s| !s.red.unwrap().artist), "{r2:?}");
        assert_eq!(
            asked, 3,
            "the first revision's two lines and the refused one"
        );
        assert_eq!(*text.strings.lock().unwrap(), ["T", "x", "y", "y", "g"]);
    }

    #[test]
    fn restore_clears_before_build() {
        let (link, rec, _text, _dir) = bridge_recording();
        link.begin_loading(&chosen_by("T", Some("x")), None, None);
        let sink = link.loading();
        sink.report(LoadInput::Stage(Stage::Chart), Some(one_line("T")));
        let shown = rec.until(0, |s| s.red.is_some_and(|r| r.title && r.artist));
        rec.fail.store(true, Ordering::Release);
        assert!(wait_until(|| link.failed()));
        sink.report(
            LoadInput::Chart(ChosenChart {
                title: Some("T".to_owned()),
                genre: Some("g".to_owned()),
                ..ChosenChart::default()
            }),
            None,
        );
        rec.fail.store(false, Ordering::Release);
        link.prepare().unwrap();
        let first_device = rec.shots()[0].device;
        let end = rec.until(shown, |s| {
            s.device != first_device && s.red.is_some_and(|r| r.title && r.genre)
        });
        link.end_loading().unwrap();
        link.exit();

        let shots = rec.shots();
        let when = shots[0].when.unwrap();
        let rebuilt: Vec<&Shot> = shots[..end]
            .iter()
            .filter(|s| s.device != first_device)
            .collect();
        assert!(rebuilt.len() >= 2, "{rebuilt:?}");
        let first = rebuilt[0].red.unwrap();
        assert!(
            !first.title && !first.artist && !first.genre,
            "{:?}",
            rebuilt[0]
        );
        assert!(
            rebuilt.iter().all(|s| !s.red.unwrap().artist),
            "{rebuilt:?}"
        );
        assert!(
            shots[..end].iter().all(|s| s.when == Some(when)),
            "{shots:?}"
        );
    }

    #[cfg(feature = "dev-tools")]
    #[test]
    fn a_device_failure_preparing_loading_text_drops_the_screen() {
        let (link, rec, _text, _dir) = bridge_recording();
        link.begin_loading(&chosen_by("T", Some("x")), None, None);
        let sink = link.loading();
        sink.report(LoadInput::Stage(Stage::Chart), Some(one_line("T")));
        let shown = rec.until(0, |s| s.red.is_some_and(|r| r.title && r.artist));
        let first_device = rec.shots()[0].device;
        rec.text_fault.store(true, Ordering::Release);
        sink.report(
            LoadInput::Chart(ChosenChart {
                title: Some("T".to_owned()),
                artist: Some("y".to_owned()),
                ..ChosenChart::default()
            }),
            None,
        );
        assert!(wait_until(|| link.failed()), "the screen was kept");
        link.prepare().unwrap();
        sink.report(LoadInput::Stage(Stage::Loudness), Some(one_line("T")));
        rec.until(shown, |s| {
            s.device != first_device && s.red.is_some_and(|r| r.title && r.artist)
        });
        link.end_loading().unwrap();
        link.exit();
        assert_eq!(rec.made.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn a_refusal_is_forgotten_once_text_installs() {
        let (link, rec, text, _dir) = bridge_recording();
        link.begin_loading(&chosen_by("T", Some("x")), None, None);
        let sink = link.loading();
        sink.report(LoadInput::Stage(Stage::Chart), Some(one_line("T")));
        let shown = rec.until(0, |s| s.red.is_some_and(|r| r.title && r.artist));
        text.refuse.store(true, Ordering::SeqCst);
        *rec.resize.lock().unwrap() = Some((None, (960, 540)));
        let small = rec.until(shown, |s| s.target == [960, 540]);
        let refused = rec.more(small, 2);
        text.refuse.store(false, Ordering::SeqCst);
        *rec.resize.lock().unwrap() = Some((None, (1_920, 1_080)));
        let back = rec.until(refused, |s| {
            s.target == [1_920, 1_080] && s.staged == 0 && s.red.is_some_and(|r| r.title)
        });
        let laid = text.strings.lock().unwrap().len();
        *rec.resize.lock().unwrap() = Some((None, (960, 540)));
        let again = rec.until(back, |s| s.target == [960, 540]);
        let end = rec.more(again, 3);
        link.end_loading().unwrap();
        link.exit();

        let shots = rec.shots();
        let at_small: Vec<&Shot> = shots[back..end]
            .iter()
            .filter(|s| s.target == [960, 540])
            .collect();
        assert!(at_small.iter().any(|s| s.staged > 0), "{at_small:?}");
        assert!(text.strings.lock().unwrap().len() > laid);
    }

    #[test]
    fn a_lifetimes_clock_survives_what_happens_during_it() {
        let (link, rec) = Recording::new();
        let dir = tempfile::tempdir().unwrap();
        let other_dir = tempfile::tempdir().unwrap();
        let r = crate::render_common::offscreen(1_920, 1_080);
        let (skin, _) = crate::render_decl::bundle(&r, dir.path(), &bridge_look());
        let (other, _) = crate::render_decl::bundle(&r, other_dir.path(), &bridge_look());
        let chart = Arc::new(ChartBuilder::new(120_000).build().unwrap());
        link.load(Arc::clone(&chart), None).unwrap();
        assert_eq!(
            link.select(ScreenKind::Play, Some(Arc::clone(&skin)))
                .wait()
                .unwrap(),
            Preparation::Ready
        );

        link.begin_loading(&chosen("A"), None, None);
        let sink = link.loading();
        sink.report(LoadInput::Stage(Stage::Chart), Some(one_line("A")));
        let shown = rec.until(0, |s| s.red.is_some_and(|r| r.title));
        let four = Stage::Sounds { done: 4, files: 9 };
        sink.report(LoadInput::Stage(four), Some(one_line("A 4/9")));
        let progressed = rec.until(shown, |s| s.load.percent == 40);
        let attempt = preset_attempt(&chart, &rules::tapestry(), None, "T");
        assert_eq!(
            link.prepare_attempt(attempt, || false).unwrap(),
            Preparation::Ready
        );
        link.commit_attempt().unwrap();
        let committed = rec.more(progressed, 3);
        *rec.resize.lock().unwrap() = Some((None, (960, 540)));
        let small = rec.until(committed, |s| s.target == [960, 540]);
        *rec.resize.lock().unwrap() = Some((None, (1_920, 1_080)));
        let resized = rec.until(small, |s| {
            s.target == [1_920, 1_080] && s.red.is_some_and(|r| r.title)
        });
        rec.fail.store(true, Ordering::Release);
        assert!(wait_until(|| link.failed()));
        rec.fail.store(false, Ordering::Release);
        link.prepare().unwrap();
        sink.report(LoadInput::BankComplete, Some(one_line("A bank")));
        let rebuilt = rec.until(resized, |s| {
            s.load.percent == 90 && s.red.is_some_and(|r| r.title)
        });
        assert_eq!(
            link.select(ScreenKind::Play, Some(Arc::clone(&other)))
                .wait()
                .unwrap(),
            Preparation::Ready
        );
        let attempt = preset_attempt(&chart, &rules::tapestry(), None, "T");
        assert_eq!(
            link.prepare_attempt(attempt, || false).unwrap(),
            Preparation::Ready
        );
        link.commit_attempt().unwrap();
        let other_at = Arc::as_ptr(&other) as *const () as usize;
        let switched = rec.until(rebuilt, |s| {
            s.bundle == Some(other_at) && s.red.is_some_and(|r| r.title)
        });
        let a = rec.shots()[0].lifetime;
        link.clear_loading();
        sink.report(LoadInput::Ready, Some(one_line("late")));
        sink.report(LoadInput::BankComplete, None);
        link.begin_loading(&chosen("B"), None, None);
        link.loading()
            .report(LoadInput::Stage(Stage::Chart), Some(one_line("B")));
        let next = rec.until(switched, |s| {
            s.lifetime != a && s.red.is_some_and(|r| r.title)
        });
        let attempt = preset_attempt(&chart, &rules::tapestry(), None, "T");
        assert_eq!(
            link.prepare_attempt(attempt, || false).unwrap(),
            Preparation::Ready
        );
        crate::play::commit_ready(&link, true, &mut super::Declared::default()).unwrap();
        let ready = rec.until(next, |s| s.load.percent == 100);
        link.end_loading().unwrap();
        let ended = rec.count();
        std::thread::sleep(Duration::from_millis(50));
        assert_eq!(rec.count(), ended, "a loading frame after the answer");
        link.exit();

        let shots = rec.shots();
        let a = shots[0].lifetime;
        let lifetime_a: Vec<&Shot> = shots.iter().filter(|s| s.lifetime == a).collect();
        let since = lifetime_a[0].load.since;
        assert!(
            lifetime_a.iter().all(|s| s.load.since == since),
            "{shots:?}"
        );
        assert!(lifetime_a.iter().all(|s| s.load.percent < 100), "{shots:?}");
        assert!(lifetime_a.iter().any(|s| s.device != lifetime_a[0].device));
        let skin_at = Arc::as_ptr(&skin) as *const () as usize;
        let (on_skin, on_other): (Vec<&Shot>, Vec<&Shot>) = lifetime_a
            .iter()
            .copied()
            .partition(|s| s.bundle == Some(skin_at));
        assert!(on_other.iter().all(|s| s.bundle == Some(other_at)));
        assert!(!on_other.is_empty());
        let when = on_skin[0].when.unwrap();
        assert!(on_skin.iter().all(|s| s.when == Some(when)), "{shots:?}");
        let other_when = on_other[0].when.unwrap();
        assert!(other_when > when, "{shots:?}");
        assert!(on_other.iter().all(|s| s.when == Some(other_when)));
        assert!(
            shots[..switched]
                .iter()
                .skip_while(|s| s.bundle != Some(other_at))
                .all(|s| s.bundle == Some(other_at))
        );
        assert!(shots[committed..resized].iter().any(|s| s.red.is_none()));
        let first_b = shots.iter().position(|s| s.lifetime != a).unwrap();
        assert!(
            shots[first_b..].iter().all(|s| s.lifetime != a),
            "{shots:?}"
        );
        let lifetime_b: Vec<&Shot> = shots[first_b..].iter().collect();
        let since_b = lifetime_b[0].load.since;
        assert!(since_b > since);
        assert!(lifetime_b.iter().all(|s| s.load.since == since_b));
        let when_b = lifetime_b[0].when.unwrap();
        assert!(when_b > other_when);
        assert!(lifetime_b.iter().all(|s| s.when == Some(when_b)));
        assert!(shots[..next].iter().all(|s| s.load.percent < 100));
        assert_eq!(shots[ready - 1].load.percent, 100);
        assert_eq!(rec.builds.load(Ordering::SeqCst), 0);
        assert_eq!(rec.made.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn the_loading_slot_takes_only_newer_states() {
        use super::LoadingSlot;

        let text = chosen("C");
        let mut state = crate::loading_state::LifetimeState::new(0, TimeUs(5), &text, None, None);
        let mut slot = LoadingSlot::default();
        let four = state.apply(LoadInput::Stage(Stage::Sounds { done: 4, files: 9 }));
        let bank = state.apply(LoadInput::BankComplete);
        let screen = state.apply(LoadInput::Stage(Stage::Screen));
        assert!(slot.offer(0, Some(one_line("4")), Some(Box::new(four.clone()))));
        assert!(slot.offer(0, None, Some(Box::new(bank))));
        assert!(slot.offer(0, Some(one_line("screen")), Some(Box::new(screen))));
        let (page, update) = slot.take(0).unwrap();
        let update = update.unwrap();
        assert_eq!(
            (update.seq, update.percent, update.stage),
            (3, 90, Stage::Screen)
        );
        assert_eq!(page.unwrap().lines[0].text, "screen");
        assert!(!slot.offer(0, Some(one_line("old")), Some(Box::new(four.clone()))));
        assert!(slot.take(0).is_none());
        let between = state.apply(LoadInput::Stage(Stage::Loudness));
        let newer = state.apply(LoadInput::Stage(Stage::Scan));
        assert!(slot.offer(0, Some(one_line("newer")), Some(Box::new(newer))));
        assert!(!slot.offer(0, Some(one_line("old")), Some(Box::new(between))));
        let (page, update) = slot.take(0).unwrap();
        assert_eq!(update.unwrap().seq, 5);
        assert_eq!(page.unwrap().lines[0].text, "newer");
        assert!(slot.offer(0, Some(one_line("page")), None));
        assert!(slot.take(0).unwrap().1.is_none());
        assert!(!slot.offer(1, None, Some(Box::new(four.clone()))));
        slot.end();
        assert!(slot.take(0).is_none());
        assert!(slot.offer(1, None, Some(Box::new(four))));
    }

    #[test]
    fn the_render_thread_applies_only_newer_states() {
        use super::{Mode, take_loading};

        let text = chosen("C");
        let mut state = crate::loading_state::LifetimeState::new(0, TimeUs(5), &text, None, None);
        let one = Box::new(state.apply(LoadInput::Stage(Stage::Chart)));
        let two = Box::new(state.apply(LoadInput::BankComplete));
        let mode = take_loading(Mode::Idle, 0, Some(Box::new(one_line("A"))), Some(two));
        let mode = take_loading(mode, 0, None, Some(one.clone()));
        let Mode::Menu {
            page,
            update,
            loading,
            ..
        } = &mode
        else {
            panic!("not the loading state");
        };
        assert_eq!((update.as_ref().unwrap().seq, *loading), (2, Some(0)));
        assert_eq!(page.lines[0].text, "A");
        let mode = take_loading(mode, 1, None, Some(one));
        let Mode::Menu {
            page,
            update,
            loading,
            ..
        } = &mode
        else {
            panic!("not the loading state");
        };
        assert_eq!((update.as_ref().unwrap().seq, *loading), (1, Some(1)));
        assert!(page.lines.is_empty());
    }

    fn preset_attempt(
        chart: &Chart,
        preset: &rules::RulePreset,
        section: Option<&eval::Section>,
        title: &str,
    ) -> AttemptContext {
        let labels = game::ChartLabels {
            title: title.to_owned(),
            ..game::ChartLabels::default()
        };
        let attempt = game::Attempt::new(
            1,
            preset,
            TimeUs(1_000_000),
            section,
            game::NoteEnd::Play.of(chart),
            game::finish_point(game::finish_anchor(chart, false)),
            &labels,
            chart,
            bms_model::LnMode::Ln,
        );
        AttemptContext::new(attempt, crate::attempt_context::SIMPLE_SCRATCH, 1, false)
    }

    #[test]
    fn a_menu_screen_built_again_restores_the_bundle_and_starts_each_attempt_afresh() {
        use crate::render_decl::{Look, bundle};

        let chart = Arc::new(ChartBuilder::new(120_000).build().unwrap());
        let dir = tempfile::tempdir().unwrap();
        let look = Look {
            text: true,
            markers: true,
            ..Look::left([255, 0, 0, 255])
        };
        let (skin, text) = bundle(
            &crate::render_common::offscreen(1_920, 1_080),
            dir.path(),
            &look,
        );
        let text = text.unwrap();
        let fail = Arc::new(AtomicBool::new(false));
        let judge = Arc::new(AtomicBool::new(false));
        let gauges = Arc::new(std::sync::atomic::AtomicUsize::new(2));
        let probed = Arc::new(std::sync::Mutex::new(Probed::default()));
        let builds = Arc::new(AtomicU32::new(0));
        let (f, j, g, p, b) = (
            Arc::clone(&fail),
            Arc::clone(&judge),
            Arc::clone(&gauges),
            Arc::clone(&probed),
            Arc::clone(&builds),
        );
        let make: MakeScreen = Box::new(move |_| {
            b.fetch_add(1, Ordering::SeqCst);
            let renderer = render::Renderer::new(
                render::Target::Offscreen {
                    width: 1_920,
                    height: 1_080,
                },
                render::AdapterChoice::Warp,
            )?;
            Ok(Box::new(Probe {
                menu: crate::menu_screen::MenuScreen::new(renderer, None),
                fail: Arc::clone(&f),
                judge: Arc::clone(&j),
                gauges: Arc::clone(&g),
                probed: Arc::clone(&p),
            }) as Box<dyn Screen>)
        });
        let link = spawn_empty(make);
        link.load(Arc::clone(&chart), None).unwrap();
        assert_eq!(
            link.select(ScreenKind::Play, Some(Arc::clone(&skin)))
                .wait()
                .unwrap(),
            Preparation::Ready
        );
        let play = |preset: &rules::RulePreset,
                    section: Option<&eval::Section>,
                    title: &str,
                    judged: bool| {
            judge.store(judged, Ordering::Release);
            let attempt = preset_attempt(&chart, preset, section, title);
            assert_eq!(
                link.prepare_attempt(attempt, || false).unwrap(),
                Preparation::Ready
            );
            link.commit_attempt().unwrap();
        };
        let tapestry = rules::tapestry();

        play(&tapestry, None, "T", false);
        dir.close().unwrap();

        fail.store(true, Ordering::Release);
        link.send(RenderMsg::Menu(Box::default()));
        assert!(wait_until(|| link.failed()));
        fail.store(false, Ordering::Release);
        play(&tapestry, None, "T", true);
        assert_eq!(builds.load(Ordering::SeqCst), 2);

        let mut counted = rules::tapestry();
        counted.empty_poor.counted = true;
        play(&counted, None, "T", false);

        let mut reordered = rules::tapestry();
        reordered.gauges.reverse();
        play(&reordered, None, "", false);

        let mut one = rules::tapestry();
        one.gauges.truncate(1);
        gauges.store(1, Ordering::Release);
        let round = eval::Section {
            start: TimeUs(0),
            end: TimeUs(1_000_000),
            lead_in: TimeUs(2_000_000),
            initial_gauges: vec![rules::GaugeValue(20 * rules::GaugeValue::PERCENT)],
        };
        play(&one, Some(&round), "T", true);
        play(&one, Some(&round), "", false);
        assert_eq!(text.calls.load(Ordering::SeqCst), 2, "each renderer's line");

        text.refuse.store(true, Ordering::SeqCst);
        let attempt = preset_attempt(&chart, &tapestry, None, "U");
        let refused = link.prepare_attempt(attempt, || false).unwrap();
        let Preparation::Refused(refusal) = refused else {
            panic!("{refused:?}");
        };
        assert!(
            refusal.reason.contains("the text cannot be prepared"),
            "{}",
            refusal.reason
        );
        assert!(!link.failed());
        link.exit();
        assert_eq!(builds.load(Ordering::SeqCst), 2);

        let probed = probed.lock().unwrap();
        let [(same, restored, drew)] = &probed.restores[..] else {
            panic!("{:?}", probed.restores);
        };
        assert!(same, "the restored bundle is not installed");
        assert!(
            matches!(drew, Ok((0, [BLACK, BLACK, BLACK, BLACK]))),
            "{drew:?}"
        );
        let [installed] = probed.installs[..] else {
            panic!("{:?}", probed.installs);
        };
        assert!(installed > 0);
        assert_eq!(probed.staged_atlas, [0; 6]);
        let generations: Vec<u64> = probed.commits.iter().map(|c| c.0).collect();
        assert_eq!(generations[0], generations[1]);
        assert_eq!(generations[2..], [*restored; 5]);
        assert!(
            matches!(&probed.commits[0].1, Ok((0, [BLACK, BLACK, BLACK, BLACK]))),
            "{:?}",
            probed.commits[0].1
        );
        let drew: Vec<&Probing> = probed.commits[1..].iter().map(|c| &c.1).collect();
        let expect = |i: usize, sprites: usize, gauge: [u8; 3], judgment: [u8; 3]| {
            let want = (sprites, [RED, BLACK, gauge, judgment]);
            assert!(
                matches!(drew[i], Ok(got) if *got == want),
                "attempt {}: {:?}, not {want:?}",
                i + 1,
                drew[i]
            );
        };
        expect(0, 2, BLACK, BLACK);
        expect(1, 3, BLACK, RED);
        assert!(
            matches!(
                drew[2],
                Err(RenderError::Build(
                    skin_model::BuildError::InconsistentTally
                ))
            ),
            "{:?}",
            drew[2]
        );
        expect(3, 2, RED, BLACK);
        expect(4, 3, BLACK, RED);
        expect(5, 1, BLACK, BLACK);
    }

    #[cfg(feature = "dev-tools")]
    mod admission_gate;
    #[cfg(feature = "dev-tools")]
    mod allowance;
    mod bitmap;
    mod chart;
    #[cfg(feature = "dev-tools")]
    mod chart_fixture;
    #[cfg(feature = "dev-tools")]
    mod decision;
    #[cfg(feature = "dev-tools")]
    mod early;
    #[cfg(feature = "dev-tools")]
    mod first_frame;
    #[cfg(feature = "dev-tools")]
    mod frame_sample;
    #[cfg(feature = "dev-tools")]
    mod gate;
    mod lane_input;
    #[cfg(feature = "dev-tools")]
    pub(crate) mod movies;
    mod note_snapshot;
    #[cfg(feature = "dev-tools")]
    pub(crate) mod result;
    #[cfg(feature = "dev-tools")]
    mod result_chart;
    #[cfg(feature = "dev-tools")]
    mod retirement;
    mod screen_clock;
    mod selection;
    mod startup;
    #[cfg(feature = "dev-tools")]
    mod upload;
}

#[cfg(feature = "dev-tools")]
fn probe_result_frame() -> bool {
    use std::sync::atomic::Ordering::Relaxed;
    let probed = render::probe::count_down(&crate::dev::loop_probe::RESULT_FRAMES);
    if probed {
        crate::dev::loop_probe::mark(
            "rf:frame_left",
            i64::from(crate::dev::loop_probe::RESULT_FRAMES.load(Relaxed)),
        );
        crate::dev::loop_probe::RF_ACTIVE.store(true, Relaxed);
        render::probe::arm_frame(true);
    }
    probed
}

#[cfg(all(test, feature = "dev-tools"))]
mod screen_kind_tests {
    use bms_model::TimeUs;

    use super::{Mode, screen_kind};
    use crate::measure::ScreenKind as K;
    use crate::menu_screen::MenuPage;

    fn menu(loading: Option<u64>) -> Mode {
        Mode::Menu {
            page: Box::new(MenuPage::default()),
            update: None,
            changed: false,
            loading,
        }
    }

    #[test]
    fn each_mode_names_its_screen() {
        assert_eq!(
            screen_kind(&Mode::Splash { pending: None }, false, false),
            K::Splash
        );
        assert_eq!(screen_kind(&Mode::Selection, true, true), K::Selection);
        assert_eq!(screen_kind(&Mode::Result, false, false), K::Result);
        assert_eq!(screen_kind(&Mode::End, false, false), K::End);
        assert_eq!(screen_kind(&menu(Some(1)), true, true), K::Loading);
        assert_eq!(screen_kind(&menu(None), true, false), K::Decision);
        assert_eq!(screen_kind(&menu(None), false, true), K::Practice);
        assert_eq!(screen_kind(&menu(None), false, false), K::Page);
        assert!(K::Result.is_result() && K::End.is_result() && !K::Selection.is_result());
    }

    fn view(complete: bool, closing: Option<TimeUs>) -> crate::measure::ViewStamp {
        crate::measure::ViewStamp {
            finalized: None,
            events: 0,
            playing: !complete,
            complete,
            closing,
            stopped: complete || closing.is_some(),
            ready: Some((TimeUs(-2_500_000), TimeUs(0))),
            tally: eval::Tally::default(),
            shown_gauge: 0,
            gauges: [None; crate::measure::MAX_STAMPED_GAUGES],
            look: None,
        }
    }

    #[test]
    fn stage_of_names_each_state_and_presentation() {
        use super::{StageFacts, stage_of};
        use crate::measure::{DecisionDrawnAs as D, Drew, ResultPath, State};
        let initial = crate::render_common::view(0, 0);
        let (_, _, side) = game::render_link(4, &initial);
        let play = Mode::Play {
            origin: TimeUs(5_000_000),
            state_origin: TimeUs(4_000_013),
            screen_origin: TimeUs(4_000_013),
            side,
            first: false,
        };
        let at = |t: i64, v| StageFacts {
            play: Some(TimeUs(t)),
            view: Some(v),
            ..StageFacts::default()
        };
        let of = |m: &Mode, f: StageFacts| {
            let s = stage_of(m, &f);
            (s.state, s.lifetime, s.drew)
        };
        assert_eq!(
            of(&play, at(-1_200_000, view(false, None))),
            (State::Ready, 4_000_013, Drew::Plain)
        );
        assert_eq!(of(&play, at(700_000, view(false, None))).0, State::Play);
        assert_eq!(of(&play, at(-1, view(false, None))).0, State::Ready);
        assert_eq!(of(&play, at(0, view(false, None))).0, State::Play);
        let lagging = crate::measure::ViewStamp {
            playing: false,
            ..view(false, None)
        };
        assert_eq!(of(&play, at(400, lagging)).0, State::Ready);
        let stopped = crate::measure::ViewStamp {
            stopped: true,
            ..lagging
        };
        assert_eq!(of(&play, at(400, stopped)).0, State::Tail);
        assert_eq!(of(&play, at(9_000_000, view(true, None))).0, State::Tail);
        assert_eq!(
            of(&play, at(800_000, view(false, Some(TimeUs(600_000))))).0,
            State::Closing
        );
        assert_eq!(of(&play, StageFacts::default()).0, State::PlayPending);
        assert_eq!(
            of(&menu(Some(7)), StageFacts::default()),
            (State::Loading, 7, Drew::Pending)
        );
        let skin_loading = StageFacts {
            skin_loading: true,
            ..StageFacts::default()
        };
        assert_eq!(
            of(&menu(Some(7)), skin_loading),
            (State::Loading, 7, Drew::Skin)
        );
        for (drew, expected) in [
            (D::Skin, Drew::Skin),
            (D::BuiltIn, Drew::BuiltIn),
            (D::Fallback, Drew::Fallback),
            (D::Ended, Drew::Ended),
        ] {
            let f = StageFacts {
                decision: Some((13, drew)),
                deciding: true,
                ..StageFacts::default()
            };
            assert_eq!(of(&Mode::Decision, f), (State::Decision, 13, expected));
            assert_eq!(of(&menu(None), f), (State::Decision, 13, expected));
        }
        for (skinned, drew) in [(true, Drew::Skin), (false, Drew::BuiltIn)] {
            let f = StageFacts {
                selection: Some((21, skinned)),
                ..StageFacts::default()
            };
            assert_eq!(of(&Mode::Selection, f), (State::Selection, 21, drew));
        }
        let practice = StageFacts {
            page_turns: true,
            ..StageFacts::default()
        };
        assert_eq!(of(&menu(None), practice).0, State::Practice);
        assert_eq!(of(&menu(None), StageFacts::default()).0, State::Page);
        let result = |path| StageFacts {
            result: Some(crate::measure::ResultStamp {
                id: Some(crate::measure::ResultId {
                    seq: 34,
                    generation: 2,
                }),
                path,
                page: 1,
                view: None,
                sampled: TimeUs(0),
                timer_origin: None,
            }),
            ..StageFacts::default()
        };
        assert_eq!(
            of(&Mode::Result, result(ResultPath::Skin)),
            (State::Result, 34, Drew::Skin)
        );
        assert_eq!(
            of(&Mode::Result, result(ResultPath::Refused)),
            (State::Result, 34, Drew::Refused)
        );
        assert_eq!(
            of(&Mode::End, result(ResultPath::BuiltIn)),
            (State::Result, 34, Drew::BuiltIn)
        );
        assert_eq!(
            of(&Mode::Splash { pending: None }, StageFacts::default()).0,
            State::Splash
        );
    }
}
