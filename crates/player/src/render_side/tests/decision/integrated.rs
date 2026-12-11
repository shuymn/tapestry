//! The decision skin inside the whole run (the 09f design's C14): the
//! full configured set (play, selection, decision and result skins,
//! self-made and kind-correct) built and installed by production's
//! startup, then `game::App::run` on the player's rig, choices made with
//! the select screen's keys and every frame drawn on WARP by a real menu
//! screen that notes each frame that reached the target. The run's clock
//! is the test's: held from before the choice, it reads only the times the
//! test sets, so the choice, every timer and every frame drawn meanwhile
//! fall on exact times whatever the threads' scheduling; a frame gate on
//! the render thread lets the frames a test reads (the fade marker's
//! pixels, the refused build) through one at a time at those times.
//! Everything else is observed as drawn, never classified by hand. Wall
//! clock limits only detect a hang.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::{Duration, Instant};

use bms_model::{TimeSource as _, TimeUs};
use game::Preparation;
use input::QpcClock;
use render::{FrameTiming, LabelBook, LabelState, RenderError, SkinBundle, lock};
use skin_model::{AtlasId, BuildError, ScreenKind};
use tempfile::TempDir;

use crate::controls::Controls;
use crate::measure::{DecisionDrawnAs, DecisionFallback, DecisionRecord};

use super::{Decided, DecidedSink, RigSink};
use crate::menu_screen::{MenuPage, MenuScreen};
use crate::render_side::tests::gate::Gate;
use crate::render_side::tests::wait_until;
use crate::render_side::{EndPage, MakeScreen, Screen, TakeoverAcks};
use crate::select::{MenuInput, MenuKey, MenuQueue};

const MS: i64 = 1_000;

/// The fade marker's box, y down: a white image on timer 2 whose alpha
/// rises from 128 at the fade-out's start to 255 at its end.
const MARK: [i32; 4] = [800, 500, 64, 64];

/// The pixel read inside [`MARK`].
const MARK_AT: (u32, u32) = (832, 532);

/// The result fixture's marker, a gray (9, 9, 9) box at x 1,600, y 780
/// up from the bottom, 64 × 64 (Lua destinations): drawn only by the
/// result skin.
const RESULT_MARK: &str = "{ id = \"dot\", dst = { { x = 1600, y = 780, w = 64, h = 64 } } },";

/// The pixel read inside [`RESULT_MARK`], y down.
const RESULT_MARK_AT: (u32, u32) = (1_632, 268);

/// How long a wait for the render thread or the run lasts at most: hang
/// detection only, never part of a claim.
const BOUND: Duration = Duration::from_secs(20);

/// What one frame drew, or the play's commit.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Frame {
    /// A select screen's frame, drawn by its skin or as its page.
    Selection { skinned: bool },
    /// A decision skin's frame: its `screen` timer's start (the choice)
    /// and, when probed, the red of the fade marker's pixel.
    Decision {
        screen: Option<TimeUs>,
        mark: Option<u8>,
    },
    /// A menu page (the built-in decision presentation, the practice
    /// page): its first line.
    Page(String),
    /// A play skin's loading frame.
    Loading,
    /// A play frame.
    Play,
    /// A staged installation committed (not a frame).
    Commit,
    /// A result skin's frame: the skin's own quads and, in the first one,
    /// the color of [`RESULT_MARK_AT`].
    Result { quads: usize, mark: Option<[u8; 3]> },
    /// The built-in result page.
    End,
}

/// A frame that reached the target, and when it was drawn: a decision
/// frame's own time, else the clock as the screen drew it; and the
/// decision installation's atlas resident on the GPU then.
#[derive(Clone, Debug)]
struct Drawn {
    at: TimeUs,
    frame: Frame,
    decision: Option<AtlasId>,
}

/// What the test sets and reads of the screens a render thread builds.
#[derive(Default)]
struct Seen {
    gate: Gate,
    /// The next decision frame is refused by the renderer.
    refuse: AtomicBool,
    /// The refused decision frame's time.
    refused_at: Mutex<Option<TimeUs>>,
    /// The next decision frame's fade marker is read back.
    probe: AtomicBool,
    /// A chart's load on the render thread waits here while held.
    load_gate: crate::render_side::TestGate,
    /// The next result skin frame's submission reports the device lost.
    lose_result: AtomicBool,
    /// The losses [`lose_result`](Self::lose_result) made.
    lost: AtomicU64,
    drawn: Mutex<Vec<Drawn>>,
    more: Condvar,
    /// Play frames built from a view the game published as playing, and
    /// as in Closing.
    playing: AtomicU64,
    closing: AtomicU64,
    /// Each attempt's `chart.difficulty` as its preparation reached the
    /// screen.
    play_difficulties: Mutex<Vec<Option<u8>>>,
    /// Each result view's chart difficulty as its layout was prepared.
    result_difficulties: Mutex<Vec<Option<u8>>>,
    /// Each loading frame's lane option and gauge as the skin was given
    /// them.
    loading_shown: Mutex<Vec<(u8, Option<skin_model::LoadingGauge>)>>,
}

impl Seen {
    fn push(&self, drawn: Drawn) {
        self.drawn
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(drawn);
        self.more.notify_all();
    }

    fn frames(&self) -> Vec<Drawn> {
        self.drawn
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Waits until the frames drawn so far satisfy `done`, within
    /// [`BOUND`]; the frames then.
    #[track_caller]
    fn until(&self, what: &str, done: impl Fn(&[Drawn]) -> bool) -> Vec<Drawn> {
        let d = self.drawn.lock().unwrap_or_else(PoisonError::into_inner);
        let (d, waited) = self
            .more
            .wait_timeout_while(d, BOUND, |d| !done(d))
            .unwrap_or_else(PoisonError::into_inner);
        assert!(
            !waited.timed_out(),
            "never {what}: last frames {:?}",
            d.iter().rev().take(6).collect::<Vec<_>>()
        );
        d.clone()
    }

    fn refused_at(&self) -> Option<TimeUs> {
        *self
            .refused_at
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }
}

/// A real menu screen on WARP that notes each frame that reached the
/// target ([`Frame`]) and lets [`Seen`]'s gate time its frames.
struct Noted {
    menu: MenuScreen,
    seen: Arc<Seen>,
    clock: QpcClock,
    /// The decision frame built last: its time and `screen` timer.
    decision: Option<(TimeUs, Option<TimeUs>)>,
    /// A result skin frame reached the target, its marker read.
    result_read: bool,
}

impl Noted {
    /// The decision installation's atlas resident on the GPU.
    fn resident(&self) -> Option<AtlasId> {
        let [committed, ..] = self.menu.retained_atlases(ScreenKind::Decision);
        committed
    }

    fn note_at(&self, at: TimeUs, frame: Frame) {
        self.seen.push(Drawn {
            at,
            frame,
            decision: self.resident(),
        });
    }

    /// `frame`, when `presented`.
    fn note(&self, presented: bool, frame: Frame) {
        if presented {
            self.note_at(self.clock.now(), frame);
        }
    }
}

impl Screen for Noted {
    fn load(
        &mut self,
        chart: &bms_model::Chart,
        section: Option<&eval::Section>,
    ) -> Result<(), RenderError> {
        self.seen.load_gate.pass();
        self.menu.load(chart, section)
    }
    fn prepare_attempt(
        &mut self,
        a: &render::AttemptInput<'_>,
        skin: Option<&Arc<SkinBundle>>,
        request: u64,
        lifetime: Option<u64>,
    ) -> Option<Result<Preparation, RenderError>> {
        self.seen
            .play_difficulties
            .lock()
            .unwrap()
            .push(a.context.meta.difficulty);
        self.menu.prepare_attempt(a, skin, request, lifetime)
    }
    fn device(&self) -> u64 {
        self.menu.device()
    }
    fn commit(&mut self, token: render::PreparedToken) -> Result<(), render::CommitError> {
        self.menu.commit(token)?;
        self.note(true, Frame::Commit);
        Ok(())
    }
    fn discard(&mut self) {
        self.menu.discard();
    }
    fn publish_chart_images(
        &mut self,
        target: render::ChartTarget,
        images: [Option<&skin_model::chart_image::Fitted>; 3],
    ) -> Result<skin_model::chart_image::ChartTable, RenderError> {
        self.menu.publish_chart_images(target, images)
    }
    fn begin_chart_images(
        &mut self,
        target: render::ChartTarget,
        set: &Arc<crate::chart_images::ChartImages>,
    ) -> Result<Option<skin_model::chart_image::ChartTable>, RenderError> {
        self.menu.begin_chart_images(target, set)
    }
    fn cancel_chart_images(&mut self) {
        self.menu.cancel_chart_images();
    }
    fn publish_chart_absent(
        &mut self,
        target: render::ChartTarget,
    ) -> Result<skin_model::chart_image::ChartTable, RenderError> {
        self.menu.publish_chart_absent(target)
    }
    fn invalidate_chart_images(&mut self) {
        self.menu.invalidate_chart_images();
    }
    fn chart_key(&self) -> Option<skin_model::chart_image::ChartKey> {
        self.menu.chart_key()
    }
    fn begin_bga(&mut self, pages: u32) -> Result<skin_model::bga::BgaKey, render::BgaFault> {
        self.menu.begin_bga(pages)
    }
    fn stage_bga_cells(
        &mut self,
        key: skin_model::bga::BgaKey,
        cells: Vec<(skin_model::bga::CellPlace, Vec<u8>)>,
    ) -> Result<(), render::BgaFault> {
        self.menu.stage_bga_cells(key, cells)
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
    fn upload_state(&self) -> render::UploadState {
        self.menu.upload_state()
    }
    fn upload_waited(&self) -> bool {
        self.menu.upload_waited()
    }
    fn wait_step(&mut self, timeout: std::time::Duration) -> Result<bool, render::RenderError> {
        self.menu.wait_step(timeout)
    }
    fn cancel_bga_upload(&mut self) {
        self.menu.cancel_bga_upload();
    }
    fn publish_bga(
        &mut self,
        key: Option<skin_model::bga::BgaKey>,
        entries: Vec<skin_model::bga::BgaEntry>,
    ) -> Result<Arc<skin_model::bga::BgaTable>, render::BgaFault> {
        self.menu.publish_bga(key, entries)
    }
    fn published_bga(
        &self,
        key: skin_model::bga::BgaKey,
    ) -> Option<Arc<skin_model::bga::BgaTable>> {
        self.menu.published_bga(key)
    }
    fn drop_bga(&mut self) {
        self.menu.drop_bga();
    }
    fn install(
        &mut self,
        kind: ScreenKind,
        skin: &Arc<SkinBundle>,
        request: u64,
    ) -> Result<Preparation, RenderError> {
        self.menu.install(kind, skin, request)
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
    fn install_pages(
        &mut self,
        kind: ScreenKind,
        pages: &Arc<skin_model::PackedPages>,
        request: u64,
    ) -> Result<Preparation, RenderError> {
        self.menu.install_pages(kind, pages, request)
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
    fn take_result_release(&mut self) -> Option<[u64; 3]> {
        self.menu.take_result_release()
    }
    fn restore_pages(
        &mut self,
        kind: ScreenKind,
        pages: &Arc<skin_model::PackedPages>,
    ) -> Result<(), RenderError> {
        self.menu.restore_pages(kind, pages)
    }
    fn disable_result(&mut self) {
        self.menu.disable_result();
    }
    fn installed_pages(&self, kind: ScreenKind) -> Option<Arc<skin_model::PackedPages>> {
        self.menu.installed_pages(kind)
    }
    fn retained_atlases(
        &self,
        kind: ScreenKind,
    ) -> [Option<skin_model::AtlasId>; render::RETAINED_ATLASES] {
        self.menu.retained_atlases(kind)
    }
    fn poll_completion(&mut self) -> Result<(), render::RenderError> {
        self.menu.poll_completion()
    }
    fn set_destroy_allowed(&mut self, allowed: bool) {
        self.menu.set_destroy_allowed(allowed);
    }
    fn filled(&self) -> u32 {
        self.menu.filled()
    }
    fn destroy_due(&mut self, heavy: bool) -> render::Destroyed {
        self.menu.destroy_due(heavy)
    }
    fn due_heavy(&self) -> bool {
        self.menu.due_heavy()
    }
    fn pending_completion(&self) -> bool {
        self.menu.pending_completion()
    }
    fn pool_owed(&self) -> bool {
        self.menu.pool_owed()
    }
    fn make_owed_pool(&mut self) -> bool {
        self.menu.make_owed_pool()
    }
    fn take_handoff(&mut self) -> Option<render::Handoff> {
        self.menu.take_handoff()
    }
    fn return_handoff(&mut self, entry: usize, cpu: render::CpuParts) -> bool {
        self.menu.return_handoff(entry, cpu)
    }
    fn result_changes(&self) -> u64 {
        self.menu.result_changes()
    }
    fn heavy_ops(&self) -> render::HeavyOps {
        self.menu.heavy_ops()
    }
    fn grant_ready(&self) -> bool {
        self.menu.grant_ready()
    }
    fn bga_in_use(&self) -> bool {
        self.menu.bga_in_use()
    }
    fn entries_holding_pages(&self) -> [bool; render::RETIREMENT_ENTRIES] {
        self.menu.entries_holding_pages()
    }
    fn prepare_result(
        &mut self,
        skin: &Arc<SkinBundle>,
        state: &mut skin_model::ResultScreen,
        view: &skin_model::ResultView,
        labels: &skin_model::ResultLabels,
    ) -> Result<Result<(), String>, RenderError> {
        self.seen
            .result_difficulties
            .lock()
            .unwrap()
            .push(view.chart.difficulty);
        self.menu.prepare_result(skin, state, view, labels)
    }
    fn install_result_text(&mut self) -> bool {
        self.menu.install_result_text()
    }
    fn prepare_result_strip(&mut self, which: usize, lines: &[&str]) -> Result<(), RenderError> {
        self.menu.prepare_result_strip(which, lines)
    }
    fn use_result_strip(&mut self, which: usize) {
        self.menu.use_result_strip(which);
    }
    fn build_result(
        &mut self,
        state: &mut skin_model::ResultScreen,
        frame: &skin_model::ResultFrame<'_>,
    ) -> Result<(), BuildError> {
        self.menu.build_result(state, frame)
    }
    fn submit_result(&mut self) -> Result<FrameTiming, RenderError> {
        if self.seen.lose_result.swap(false, Ordering::AcqRel) {
            self.seen.lost.fetch_add(1, Ordering::AcqRel);
            return Err(RenderError::DeviceLost);
        }
        let t = self.menu.submit_result()?;
        let quads = self
            .menu
            .result_quads()
            .map_or(0, |q| q.iter().filter(|q| q.layer != 0).count());
        // The first one to reach the target has its marker read back.
        let mark = if t.presented() && !self.result_read {
            self.result_read = true;
            let (w, _, pixels) = self.menu.read_back().ok_or(RenderError::DeviceLost)?;
            Some(crate::render_common::rgb_at(&pixels, w, RESULT_MARK_AT))
        } else {
            None
        };
        self.note(t.presented(), Frame::Result { quads, mark });
        Ok(t)
    }
    fn decision_rows(&self) -> Option<Result<render::RowPlan, RenderError>> {
        self.menu.decision_rows()
    }
    fn write_decision_labels(&mut self, store: &mut render::LabelStore) -> render::FillStep {
        self.menu.write_decision_labels(store)
    }
    fn settle_decision_labels(
        &mut self,
        store: &mut render::LabelStore,
    ) -> Result<render::Settled, RenderError> {
        self.menu.settle_decision_labels(store)
    }
    fn restore_decision_labels(
        &mut self,
        store: &mut render::LabelStore,
        slot: usize,
        staged: render::StagedLabels,
    ) -> Result<(), RenderError> {
        self.menu.restore_decision_labels(store, slot, staged)
    }
    fn watch_completion(&self) -> Arc<AtomicBool> {
        self.menu.watch_completion()
    }
    fn device_lost(&self) -> bool {
        self.menu.device_lost()
    }
    fn build_decision(
        &mut self,
        dec: &mut skin_model::DecisionScreen,
        labels: skin_model::DecisionLabels<'_>,
        frame: &skin_model::DecisionFrame<'_>,
    ) -> Result<(), BuildError> {
        let refuse = self.seen.refuse.swap(false, Ordering::AcqRel);
        if refuse {
            self.menu.decision_fault(false);
        }
        let built = self.menu.build_decision(dec, labels, frame);
        if refuse && built.is_err() {
            *self
                .seen
                .refused_at
                .lock()
                .unwrap_or_else(PoisonError::into_inner) = Some(frame.now);
        }
        self.decision = Some((frame.now, frame.timers.screen));
        built
    }
    fn submit_decision(&mut self) -> Result<FrameTiming, RenderError> {
        let t = self.menu.submit_decision()?;
        let (at, screen) = self.decision.take().unwrap_or((self.clock.now(), None));
        if !t.presented() {
            return Ok(t);
        }
        let mark = if self.seen.probe.swap(false, Ordering::AcqRel) {
            let (w, _, pixels) = self.menu.read_back().ok_or(RenderError::DeviceLost)?;
            Some(crate::render_common::rgb_at(&pixels, w, MARK_AT)[0])
        } else {
            None
        };
        self.note_at(at, Frame::Decision { screen, mark });
        Ok(t)
    }
    fn decision_fault(&mut self, settle: bool) {
        self.menu.decision_fault(settle);
    }
    fn result_quads(&self) -> Option<Vec<skin_model::Quad>> {
        self.menu.result_quads()
    }
    fn result_strip(&self) -> usize {
        Screen::result_strip(&self.menu)
    }
    fn refuse_next_result(&mut self, text: bool) {
        self.menu.refuse_next_result(text);
    }
    fn wait(&self) -> bool {
        if !self.seen.gate.wait() {
            return false;
        }
        !self.menu.paced() || self.menu.wait()
    }
    fn allocate_in_next_decision(&mut self, refuse: bool) {
        self.menu.allocate_in_next_decision(refuse);
    }
    fn paced(&self) -> bool {
        self.seen.gate.pacing() || self.menu.paced()
    }
    fn build(&mut self, f: &render::FrameInput<'_>) -> Result<(), BuildError> {
        if f.view.playing {
            self.seen.playing.fetch_add(1, Ordering::AcqRel);
        }
        if f.view.closing.is_some() {
            self.seen.closing.fetch_add(1, Ordering::AcqRel);
        }
        self.menu.build(f)
    }
    fn draw(&mut self) -> Result<FrameTiming, RenderError> {
        let t = self.menu.draw()?;
        self.note(t.presented(), Frame::Play);
        Ok(t)
    }
    fn text(&mut self, lines: &[&str]) -> Result<bool, RenderError> {
        self.menu.text(lines)
    }
    fn end(&mut self, page: &EndPage) -> Result<render::FrameOutcome, RenderError> {
        let p = self.menu.end(page)?;
        self.note(p == render::FrameOutcome::Shown, Frame::End);
        Ok(p)
    }
    fn splash(
        &mut self,
        alpha: u8,
        step: &str,
    ) -> Option<Result<render::FrameOutcome, RenderError>> {
        self.menu.splash(alpha, step)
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
        page: &MenuPage,
        update: Option<&crate::loading_state::LoadingUpdate>,
        changed: bool,
        frame: &render::LoadingFrame<'_>,
    ) -> Result<Result<FrameTiming, BuildError>, RenderError> {
        let t = self.menu.loading(page, update, changed, frame)?;
        self.seen
            .loading_shown
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push((frame.lane_option, frame.gauge));
        if let Ok(t) = &t {
            self.note(t.presented(), Frame::Loading);
        }
        Ok(t)
    }
    fn pending_loading(
        &mut self,
        page: &MenuPage,
        changed: bool,
    ) -> Result<FrameTiming, RenderError> {
        let t = self.menu.pending_loading(page, changed)?;
        self.note(t.presented(), Frame::Loading);
        Ok(t)
    }
    fn menu(&mut self, page: &MenuPage, changed: bool) -> Result<FrameTiming, RenderError> {
        let t = self.menu.menu(page, changed)?;
        let line = page
            .lines
            .first()
            .map_or_else(String::new, |l| l.text.clone());
        self.note(t.presented(), Frame::Page(line));
        Ok(t)
    }
    fn selection(
        &mut self,
        update: &crate::selection_skin::SelectionUpdate,
        logic: Option<&mut crate::selection_skin::SelectionLogic>,
        changed: bool,
        now: TimeUs,
        app: skin_model::AppReadouts,
    ) -> Result<crate::selection_skin::SelectionDrawn, RenderError> {
        let drawn = self.menu.selection(update, logic, changed, now, app)?;
        self.note(
            drawn.timing.presented(),
            Frame::Selection {
                skinned: drawn.skinned,
            },
        );
        Ok(drawn)
    }
    fn resize(&mut self, width: u32, height: u32) {
        self.menu.resize(width, height);
    }
    fn target(&self) -> [u32; 2] {
        self.menu.target()
    }
    fn atlas_limits(&self) -> Option<skin_model::AtlasLimits> {
        self.menu.atlas_limits()
    }
    fn minimized(&self) -> bool {
        self.menu.minimized()
    }
    fn read_back(&self) -> Option<(u32, u32, Vec<u8>)> {
        self.menu.read_back()
    }
}

/// A white `w`×`h` PNG's bytes.
fn white_png(w: u32, h: u32) -> Vec<u8> {
    let mut bytes = Vec::new();
    {
        let mut e = png::Encoder::new(&mut bytes, w, h);
        e.set_color(png::ColorType::Rgba);
        e.set_depth(png::BitDepth::Eight);
        let data = vec![255_u8; usize::try_from(w * h * 4).unwrap()];
        e.write_header().unwrap().write_image_data(&data).unwrap();
    }
    bytes
}

/// A decision skin, as JSON `s.json` and as Lua `s.luaskin`, declaring
/// scene / input / fade-out 2,500 / 500 / 500 ms: the chart's title (text
/// 10) in a generated Latin face, and the fade marker at [`MARK`].
fn decision_dir() -> TempDir {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    std::fs::write(
        d.join("ttf.ttf"),
        crate::font_support::build(&crate::font_support::latin("Skin")),
    )
    .unwrap();
    std::fs::write(d.join("m.png"), white_png(8, 8)).unwrap();
    let [x, y, w, h] = MARK;
    // Source y is up from the canvas's bottom.
    let y = 1_080 - y - h;
    let title_y = 1_080 - 100 - 18;
    let json = format!(
        r#"{{"type": 6, "w": 1920, "h": 1080, "scene": 2500, "input": 500, "fadeout": 500,
            "source": [{{"id": "m", "path": "m.png"}}],
            "font": [{{"id": "f", "path": "ttf.ttf"}}],
            "image": [{{"id": "mark", "src": "m", "x": 0, "y": 0, "w": 8, "h": 8}}],
            "text": [{{"id": "t0", "font": "f", "size": 18, "ref": 10}}],
            "destination": [
              {{"id": "t0", "dst": [{{"x": 100, "y": {title_y}, "w": 1200, "h": 18}}]}},
              {{"id": "mark", "timer": 2, "loop": 500,
                "dst": [{{"time": 0, "x": {x}, "y": {y}, "w": {w}, "h": {h}, "a": 128}},
                        {{"time": 500, "x": {x}, "y": {y}, "w": {w}, "h": {h}, "a": 255}}]}}]}}"#
    );
    std::fs::write(d.join("s.json"), json).unwrap();
    let lua = format!(
        "local skin = {{ type = 6, name = \"t\", w = 1920, h = 1080 }}\n\
         if not skin_config then return skin end\n\
         skin.scene = 2500 skin.input = 500 skin.fadeout = 500\n\
         skin.source = {{ {{ id = \"m\", path = \"m.png\" }} }}\n\
         skin.font = {{ {{ id = \"f\", path = \"ttf.ttf\" }} }}\n\
         skin.image = {{ {{ id = \"mark\", src = \"m\", x = 0, y = 0, w = 8, h = 8 }} }}\n\
         skin.text = {{ {{ id = \"t0\", font = \"f\", size = 18, ref = 10 }} }}\n\
         skin.destination = {{\n\
         {{ id = \"t0\", dst = {{ {{ x = 100, y = {title_y}, w = 1200, h = 18 }} }} }},\n\
         {{ id = \"mark\", timer = 2, loop = 500, dst = {{\n\
         {{ time = 0, x = {x}, y = {y}, w = {w}, h = {h}, a = 128 }},\n\
         {{ time = 500, x = {x}, y = {y}, w = {w}, h = {h}, a = 255 }} }} }} }}\n\
         return skin\n"
    );
    std::fs::write(d.join("s.luaskin"), lua).unwrap();
    dir
}

/// The full configured set's folders, each a self-made skin of its kind:
/// a Lua play skin, a JSON select screen skin, the decision skin (its
/// `entry`, JSON or Lua) and a Lua result skin with no fact pending, its
/// marker at [`RESULT_MARK`].
struct Set {
    play: TempDir,
    selection: TempDir,
    decision: TempDir,
    entry: &'static str,
    /// None: the built-in result.
    result: Option<TempDir>,
}

impl Set {
    fn new(entry: &'static str) -> Self {
        Self::with_play(entry, "")
    }

    /// [`new`](Self::new) with `body` in the play skin's script, after
    /// its table is made (`skin` names it).
    fn with_play(entry: &'static str, body: &str) -> Self {
        Self::with_parts(
            entry,
            body,
            Some(
                crate::render_side::tests::result::lua_skin_scripted(
                    "",
                    RESULT_MARK,
                    crate::screens::ScriptBudget::Unlimited,
                )
                .0,
            ),
        )
    }

    /// The set with `result` as its result skin's folder, none for the
    /// built-in result.
    fn with_result(entry: &'static str, result: Option<TempDir>) -> Self {
        Self::with_parts(entry, "", result)
    }

    /// The set with `body` in the play skin's script and `result` as its
    /// result skin's folder.
    fn with_parts(entry: &'static str, body: &str, result: Option<TempDir>) -> Self {
        Self {
            play: crate::imports::tests::lua_skin(body),
            selection: crate::selection_skin::fixture(),
            decision: decision_dir(),
            entry,
            result,
        }
    }

    fn choices(&self) -> game::SkinChoices {
        use crate::imports::tests::choice;
        game::SkinChoices {
            play: Some(choice(self.play.path(), "play.luaskin")),
            selection: Some(choice(self.selection.path(), "s.json")),
            decision: Some(choice(self.decision.path(), self.entry)),
            result: self.result.as_ref().map(|r| choice(r.path(), "s.luaskin")),
        }
    }
}

/// What a run's helper reaches beside the game thread.
struct Side<'a> {
    seen: &'a Seen,
    /// The game thread's controls: the decision screen its waits watch.
    controls: &'a Controls,
    menu: &'a MenuQueue,
    book: &'a Mutex<LabelBook>,
    /// The chart under the cursor, as the library lists it.
    chart: PathBuf,
    /// The run's clock, which the helper holds and moves on.
    clock: QpcClock,
    /// The game thread's looks for the decision skin's takeover and the
    /// render thread's drained frame loops.
    acks: Arc<TakeoverAcks>,
    /// The decision faults fired so far.
    fired: Box<dyn Fn() -> u64 + Send + Sync>,
    /// The decision labels' work at a frame boundary waits here.
    label_gate: Arc<crate::render_side::TestGate>,
    /// A scenario's choice waits here, its labels found ready.
    ready_gate: Arc<crate::render_side::TestGate>,
    /// The decision labels' readiness asked so far.
    ready_checks: Box<dyn Fn() -> u64 + Send + Sync>,
    /// The decision screens sent so far.
    decisions_sent: Box<dyn Fn() -> u64 + Send + Sync>,
    /// A refused decision frame waits here, its present sampled.
    cleanup_gate: Arc<crate::render_side::TestGate>,
    /// The decision screens the render thread left so far.
    decided: Arc<Decided>,
    /// The audio output's probe, read while the run goes on: the system
    /// sounds' requests.
    probe: game::OutputProbe,
    /// The result's preparation waits here at each poll while held.
    result_gate: Arc<crate::render_side::TestGate>,
    /// The game thread's screen rebuilds and the end screen's shows after
    /// them.
    rebuilds: Arc<crate::play::RebuildProbe>,
    /// The App's replay slots and the chart's SHA-256, when the run has
    /// them.
    slots: Option<(game::ReplaySlots, [u8; 32])>,
}

impl Side<'_> {
    fn slot_held(&self, slot: game::ReplaySlot) -> bool {
        self.slots
            .as_ref()
            .is_some_and(|(store, chart)| store.states(chart)[slot.index()].held())
    }

    /// Waits until the chart's decision labels are ready in a slot.
    fn prepared(&self) {
        assert!(
            wait_until(|| {
                let book = lock(self.book);
                (0..render::LABEL_SLOTS).any(|i| {
                    matches!(book.state(i), Some(LabelState::Ready { key, .. })
                        if key.chart == self.chart)
                })
            }),
            "never ready: {:?}",
            lock(self.book)
        );
    }

    /// The select screen's key `key` pressed.
    fn press(&self, key: MenuKey) {
        self.menu.push(MenuInput::Key(key));
    }

    /// The clock held from now: the time every thread reads until the
    /// helper moves it.
    fn hold_clock(&self) -> TimeUs {
        self.clock.hold()
    }

    /// The chart chosen (`key`) on the held clock, which stays at the
    /// choice's time until the first decision skin frame is drawn, at that
    /// time: the frame (its time, `screen` timer and probe).
    fn choose(&self, key: MenuKey) -> (TimeUs, Option<TimeUs>, Option<u8>) {
        let chosen = self.hold_clock();
        self.press(key);
        let frames = self.seen.until("a decision skin frame", |d| {
            d.iter().any(|d| matches!(d.frame, Frame::Decision { .. }))
        });
        let (at, screen, mark) = frames
            .iter()
            .find_map(|d| match d.frame {
                Frame::Decision { screen, mark } => Some((d.at, screen, mark)),
                _ => None,
            })
            .expect("a decision skin frame");
        assert_eq!(
            at, chosen,
            "the first decision skin frame on the held clock"
        );
        (at, screen, mark)
    }

    /// The takeover of a build refused at `refused_t`, before the
    /// destination is due, processed with the clock held there: the game
    /// thread took it and looked again, so the look that took it and what
    /// that look routed are over; then frames are let through until one
    /// from a frame loop that drained the render thread's messages after
    /// that look has drawn, so it drew whatever the look sent, and each
    /// drew the built-in page. No frame since the refusal (`from`) drew
    /// the destination.
    #[track_caller]
    fn taken_over(
        &self,
        case: &str,
        from: usize,
        refused_t: TimeUs,
        destination: &dyn Fn(&Frame) -> bool,
    ) {
        let early = |what: &str| {
            let frames = self.seen.frames();
            assert!(
                !frames.iter().skip(from).any(|d| destination(&d.frame)),
                "{case}: the destination drawn {what}, the clock held at the refusal: {:?}",
                frames.get(from..).unwrap()
            );
        };
        let start = Instant::now();
        while !self.acks.looked_after() {
            early("before the game looked again");
            assert!(
                start.elapsed() < BOUND,
                "{case}: the game never looked again after taking the takeover: last frames {:?}",
                self.seen.frames().iter().rev().take(6).collect::<Vec<_>>()
            );
            std::thread::sleep(Duration::from_millis(1));
        }
        early("as the game looked again");
        let looked = self.acks.drained();
        self.seen.gate.hold();
        let start = Instant::now();
        loop {
            // The frame held now is drawn by a loop that drained after
            // the look.
            let consumed = self.acks.drained() > looked;
            let (_, drawn) = self.step_until("a frame after the look", |_, d| !d.is_empty());
            assert!(
                drawn
                    .iter()
                    .all(|d| d.at == refused_t && matches!(d.frame, Frame::Page(_))),
                "{case}: the frame after the game's look drew {drawn:?}"
            );
            if consumed {
                break;
            }
            assert!(
                start.elapsed() < BOUND,
                "{case}: the render thread never drained its messages after the look"
            );
        }
        early("after the game's look");
        assert_eq!(self.clock.now(), refused_t, "{case}: the clock held");
        self.seen.gate.release();
    }

    /// Lets frames through one at a time, the gate held, until `done`
    /// holds of the seen state and the frames the last one drew: those
    /// frames, and the index of the first.
    #[track_caller]
    fn step_until(
        &self,
        what: &str,
        done: impl Fn(&Seen, &[Drawn]) -> bool,
    ) -> (usize, Vec<Drawn>) {
        let start = Instant::now();
        loop {
            // Nothing is drawn while the render thread is held.
            let from = self.seen.frames().len();
            self.seen.gate.step();
            let drawn = self.seen.frames().split_off(from);
            if done(self.seen, &drawn) {
                return (from, drawn);
            }
            assert!(
                start.elapsed() < BOUND,
                "never {what}: last frames {drawn:?}"
            );
        }
    }
}

/// Lets the run's clock run when dropped, so a helper that fails leaves
/// the run's threads on a running clock to end on.
struct RunClock(QpcClock);

impl Drop for RunClock {
    fn drop(&mut self) {
        self.0.run();
    }
}

/// Closes the window when dropped, so the run ends even when the helper
/// driving it fails.
struct CloseOnDrop<'a>(&'a Controls);

impl Drop for CloseOnDrop<'_> {
    fn drop(&mut self) {
        self.0.close();
    }
}

/// What a run gave: how `App::run` ended, the frames drawn and the plays
/// that ended; each decision screen the render thread left, as its record
/// says, and each presented decision frame's stamp; and the audio output's
/// probe, read after the run.
struct Ran {
    ran: Result<(), game::LiveError<crate::render_side::ScreenError>>,
    probe: game::OutputProbe,
    frames: Vec<Drawn>,
    ended: Vec<game::PlayEnd>,
    /// Each ended play's Closing, in order (`None` without one).
    closings: Vec<Option<game::ClosingReport>>,
    records: Vec<DecisionRecord>,
    stamps: Vec<(u64, DecisionDrawnAs)>,
    /// Why the select screen's script failed, if it did.
    failure: Option<String>,
    /// Each saved play's figures and its measure file's text, when the
    /// run saves its plays.
    measured: Vec<(crate::measure::Figures, String)>,
    /// The run's clock: its origin on the host counter and its time once
    /// the run had ended.
    clock: (i64, TimeUs),
    /// Replay slot 1's bytes once the run had ended.
    slot_one: Option<Vec<u8>>,
    loading_shown: Vec<(u8, Option<skin_model::LoadingGauge>)>,
}

/// What a run starts with beyond its set: the decision faults the first
/// decision screen takes, the select screen's script, whether the
/// decision labels' work is held at its gate from the start, whether the
/// plays are saved with their measure files, as `measure play` saves
/// them, and a scenario's captures.
#[derive(Default)]
struct Opts {
    faults: Option<crate::dev::DecisionFaults>,
    script: Option<crate::dev::SelectScript>,
    hold_labels: bool,
    /// A scenario's captures, written by its frame sink, which the run's
    /// choices bind.
    captures: Option<crate::dev::scenario::Captures>,
    saved: bool,
    /// A scenario file's steps (TOML `[[step]]` bodies, its first a
    /// `select` or `practice`), loaded by production's loader in place of
    /// `script`: the select screen runs its first step through the choice.
    scenario: Option<&'static [&'static str]>,
    /// A scenario's choice held at its ready gate from the start.
    hold_ready: bool,
    /// The system sounds' set for the run's owner to pick, and
    /// `[sounds] loop_result` at startup.
    sounds: Option<ResultSounds>,
    /// A user preset written to the App's data root, its play preset.
    user_preset: Option<rules::RulePreset>,
    /// The chart's text in place of the one-note chart.
    chart: Option<&'static str>,
    /// A 640x480 `a.png` beside the chart.
    picture: bool,
    /// The replay slots under the App's data root, slot 1 holding these
    /// bytes from the start when given.
    replays: Option<Option<Vec<u8>>>,
    lane_option: Option<game::LaneOptionSetting>,
}

/// The sound set a run's system sounds pick: `clear` (1.25 s) and `fail`
/// (0.83 s), and `resultclose` (0.63 s) when `close`; `[sounds]
/// loop_result` as `looped` at startup.
#[derive(Clone, Copy, Debug, Default)]
struct ResultSounds {
    close: bool,
    looped: bool,
}

/// `set` installed by production's startup on a render thread of
/// [`Noted`] screens, then `game::App::run` on the player's rig, its input
/// thread serving it, with a library of one chart; the App's play preset
/// `preset` when given. `helper` runs beside the run; the window closes
/// when it returns, which ends the run.
fn run(set: &Set, preset: Option<&str>, helper: impl FnOnce(&Side<'_>) + Send) -> Ran {
    run_with(set, preset, Opts::default(), helper)
}

/// [`run`] with `opts`.
fn run_with(
    set: &Set,
    preset: Option<&str>,
    opts: Opts,
    helper: impl FnOnce(&Side<'_>) + Send,
) -> Ran {
    use crate::imports::{Build, Launch, startup};
    let _turn = crate::warp_turn::take();
    // The Lua skins' VMs and the startup's jobs, counted by the importer's
    // tests: one run at a time with them.
    let _serial = crate::imports::tests::serial();
    // Every thread of the run reads this clock; the helper holds it.
    let clock = QpcClock::holdable();
    let seen = Arc::new(Seen::default());
    let make: MakeScreen = {
        let seen = Arc::clone(&seen);
        Box::new(move |_| {
            let mut r = render::Renderer::new(
                render::Target::Offscreen {
                    width: 1_920,
                    height: 1_080,
                },
                render::AdapterChoice::Warp,
            )?;
            r.set_offscreen_frame_wait(super::FRAME_WAIT);
            Ok(Box::new(Noted {
                menu: MenuScreen::new(r, Some(render::text::Fonts::runtime()?)),
                seen: Arc::clone(&seen),
                clock,
                decision: None,
                result_read: false,
            }) as Box<dyn Screen>)
        })
    };
    let decided = Arc::new(Decided::default());
    let link = crate::render_side::tests::spawn_on_with(
        make,
        clock,
        Box::new(RigSink {
            decided: DecidedSink(Arc::clone(&decided)),
            frames: opts
                .captures
                .clone()
                .map(crate::dev::scenario::ScenarioFrames::new),
        }),
    );
    let cleanup_gate = link.decision_cleanup_gate();
    if let Some(f) = opts.faults {
        link.set_decision_faults(f);
    }
    let fired = link.decision_faults_fired();
    let (label_gate, ready_gate) = (link.label_gate(), link.ready_gate());
    let (ready_checks, decisions_sent) = (link.ready_checks(), link.decisions_sent());
    let build: Build = Arc::new(crate::imports::build);
    let started = startup(
        &link,
        &set.choices(),
        Launch::Selection,
        crate::imports::SkinSession::default(),
        &build,
        || false,
    )
    .expect("the set installs");
    assert_eq!(
        (started.play.as_deref(), started.notice.as_deref()),
        (None, None),
        "every kind installed"
    );
    assert!(started.pending.is_none(), "the play skin is fixed");
    assert!(started.selection.is_some(), "the select screen's song list");
    assert_eq!(
        matches!(
            started.result,
            Some(crate::result_skin::ResultStart::Fixed(..))
        ),
        set.result.is_some(),
        "the result skin is fixed"
    );
    let book = link.label_book();
    let acks = link.takeover_acks();
    // Held after the set installed: the labels for the cursor's chart are
    // asked once the select screen shows.
    if opts.hold_labels {
        label_gate.hold(true);
    }
    if opts.hold_ready {
        ready_gate.hold(true);
    }
    let charts = tempfile::tempdir().unwrap();
    // A 7-key chart (its invisible note on key 6) with one note to play.
    let root = charts.path().join("root0");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(
        root.join("a.bms"),
        opts.chart
            .unwrap_or("#TITLE a\n#BPM 120\n#00111:01\n#00138:01\n"),
    )
    .unwrap();
    let (mut sel, roots) = crate::selection::tests::over(charts.path(), vec![root.clone()]);
    // Written once the folder is listed, which counts its files.
    if opts.picture {
        crate::bga::tests::png(&root, "a.png", [640, 480], [200, 0, 0]);
    }
    assert!(sel.screen.select_path(&roots[0].join("a.bms")));
    let chart = sel.screen.selected().unwrap().path.clone();
    let menu = Arc::clone(&sel.menu);
    sel.script = opts.script;
    if let Some(steps) = opts.scenario {
        sel.script = Some(loaded(charts.path(), steps));
    }
    let saved = opts.saved;
    let slots = opts.replays.map(|one| {
        let store = game::ReplaySlots::new(
            game::DataRoot::new(charts.path().join("app")).replays(),
            crate::sound_sets_disk::link_count,
        );
        let sha = sel.screen.selected().unwrap().sha256;
        if let Some(bytes) = one {
            store.save(&sha, game::ReplaySlot::ALL[0], &bytes).unwrap();
        }
        sel.replays = crate::replay_cache::ReplayCache::new(store.clone());
        (store, sha)
    });
    let measured: crate::play::MeasuredPlays = Arc::default();
    sel.started(started.notice.into_iter().collect(), started.selection);
    let mut settings = game::Settings {
        device: game::DeviceSettings::default(),
        player: game::PlayerSettings::default(),
    };
    // The set the system sounds pick, armed for the owner the rig makes on
    // this thread; its folder lives through the run.
    let _sounds = opts.sounds.map(|s| {
        use audio::SystemKind;
        let fx = crate::system_sounds::tests::Fixture::new();
        fx.sound("sound/A", SystemKind::Clear, 60_000);
        fx.sound("sound/A", SystemKind::Fail, 40_000);
        if s.close {
            fx.sound("sound/A", SystemKind::ResultClose, 30_000);
        }
        let root = fx.root();
        crate::system_sounds::arm(move |setup, _| {
            setup.root = root;
            setup.fs = Box::new(crate::system_sounds::tests::MemFs::new());
        });
        settings.player.sounds.loop_result = s.looped;
        fx
    });
    if let Some(lane) = opts.lane_option {
        settings.player.lane_option = lane;
    }
    let mut app_settings = settings.clone();
    if let Some(p) = preset {
        p.clone_into(&mut app_settings.player.preset);
    }
    if let Some(p) = &opts.user_preset {
        p.id.clone_into(&mut app_settings.player.preset);
        let presets = game::DataRoot::new(charts.path().join("app")).presets();
        std::fs::create_dir_all(&presets).unwrap();
        let file = presets.join(format!("{}.toml", p.id));
        std::fs::write(file, game::preset_to_toml(p)).unwrap();
    }
    let (ran, _) = crate::tests::on_rig_hooked(settings, link, clock, |rig, _, end| {
        use input::{DeviceId, DeviceKind, SourceConfig, SourceSet};
        let crate::tests::InputEnd {
            mut hook,
            waker,
            clock,
        } = end;
        let mut sources = SourceSet::new(SourceConfig {
            max_devices: 2,
            max_sources: 2,
            max_held: 16,
            queue_capacity: 64,
            max_arrivals: 2,
        })
        .unwrap();
        sources.begin_batch(TimeUs(0));
        sources.connect(DeviceId(1), DeviceKind::Keyboard);
        sources.end_batch(TimeUs(0));
        // The window's focus latches the source set's gate, as at startup.
        rig.controls.set_latch(sources.gate().handle());
        // The keyboard read at every wake with nothing pressed, as the raw
        // input thread reads it: its watermark follows the clock, so the
        // play's evaluation advances to its end.
        let thread = input::ClockedThread::spawn(clock, sources, &waker, move |s, now| {
            s.begin_batch(now);
            s.end_batch(now);
            hook.wake(s, now)
        })
        .unwrap();
        // As the song selection launch hands startup's skins to the rig.
        rig.pending = started.pending;
        rig.play_chart = started.play_chart;
        rig.result_skin = crate::result_skin::ResultSkin::new(started.result)
            .with_scripts(rig.render.scripts().clone());
        rig.result_skin.set_wake(rig.controls.game_thread());
        rig.selection = Some(sel);
        if let Some((store, _)) = &slots {
            rig.replay_slots = store.clone();
            rig.result_input = crate::result_input::ResultInput::new(Arc::clone(&menu), None)
                .sharing(rig.controls.takeover_mark());
        }
        rig.scenario = opts.captures.map(crate::selection::tests::capture_state);
        let probe = rig.audio.control.failure_probe();
        let result_gate = Arc::clone(&rig.result_gate);
        let rebuilds = Arc::clone(&rig.rebuilds);
        if saved {
            rig.measured_plays = Some(Arc::clone(&measured));
        }
        let controls = rig.controls;
        let side = Side {
            seen: &seen,
            controls,
            menu: &menu,
            book: &book,
            chart,
            clock,
            acks,
            fired: Box::new(fired),
            label_gate: Arc::clone(&label_gate),
            ready_gate: Arc::clone(&ready_gate),
            ready_checks: Box::new(ready_checks),
            decisions_sent: Box::new(decisions_sent),
            cleanup_gate: Arc::clone(&cleanup_gate),
            decided: Arc::clone(&decided),
            probe: probe.clone(),
            result_gate,
            rebuilds,
            slots: slots.clone(),
        };
        let root = game::DataRoot::new(charts.path().join("app"));
        let parts = root.clone();
        let mut app = game::App::new(
            root,
            app_settings,
            crate::session_config(replay::ReceiveMethod::Scripted, None),
            Box::new(move |s: &game::Settings| {
                if saved {
                    game::Parts::standard(&parts, &s.player)
                } else {
                    game::Parts::unsaved(&s.player)
                }
            }),
            Box::new(game::NoSessionEvents),
        );
        let ran = std::thread::scope(|s| {
            let helper = s.spawn(|| {
                let _close = CloseOnDrop(controls);
                let _let_go = LetGo(&seen.gate);
                let _labels = LetLabelsGo(&label_gate, &ready_gate);
                let _run = RunClock(clock);
                helper(&side);
            });
            let ran = app.run(rig);
            if let Err(panic) = helper.join() {
                std::panic::resume_unwind(panic);
            }
            ran
        });
        thread.stop().unwrap();
        let ended = rig.ended_plays.iter().map(|(end, _)| *end).collect();
        let closings = rig.ended_closings.clone();
        let failure = rig
            .selection
            .as_ref()
            .and_then(|s| s.script.as_ref())
            .and_then(|s| s.failure().map(str::to_owned));
        (ran, ended, closings, failure, probe)
    });
    let (ran, ended, closings, failure, probe) = ran;
    let slot_one = slots
        .and_then(|(store, sha)| std::fs::read(store.path(&sha, game::ReplaySlot::ALL[0])).ok());
    // Read while the run's data folder stands.
    let measured = measured
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .iter()
        .map(|(path, fig)| {
            let text = std::fs::read_to_string(crate::measure::measure_path(path))
                .expect("the measure file beside the saved record");
            (fig.clone(), text)
        })
        .collect();
    let records = decided
        .records
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone();
    let stamps = decided
        .stamps
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone();
    Ran {
        ran,
        probe,
        frames: seen.frames(),
        ended,
        closings,
        records,
        stamps,
        failure,
        measured,
        clock: (clock.origin(), clock.now()),
        slot_one,
        loading_shown: seen
            .loading_shown
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone(),
    }
}

/// Lets the label and ready gates go when dropped, so a helper that fails
/// leaves neither held.
struct LetLabelsGo<'a>(
    &'a crate::render_side::TestGate,
    &'a crate::render_side::TestGate,
);

impl Drop for LetLabelsGo<'_> {
    fn drop(&mut self) {
        self.0.hold(false);
        self.1.hold(false);
    }
}

/// Lets the frames go when dropped, so a helper that fails leaves no frame
/// held.
struct LetGo<'a>(&'a Gate);

impl Drop for LetGo<'_> {
    fn drop(&mut self) {
        self.0.release();
    }
}

/// The index of the first frame at or after `from` that `f` matches.
fn first(frames: &[Drawn], from: usize, f: impl Fn(&Frame) -> bool) -> Option<usize> {
    frames
        .iter()
        .skip(from)
        .position(|d| f(&d.frame))
        .map(|i| i + from)
}

/// C14, P5: with the full configured set installed by production's
/// startup (JSON and Lua decision skins in turn), a chart chosen on the
/// skinned select screen draws the decision skin from the choice; its
/// fade marker, on timer 2 from choice + `scene`, is dark in the frame
/// drawn at the choice and drawn as the fade defines in frames let through
/// at exactly 2,500 and 2,750 ms on the held clock; then the play loads
/// (loading frames), commits and runs to its end (play frames, a completed
/// play), and the result draws skinned: result skin frames, the first one
/// reaching the target with the skin's marker in its pixels, never the
/// built-in result page. The decision installation's atlas stays resident
/// on the GPU from its first frame through the play's commit to that
/// result frame.
#[test]
fn full_set_draws_the_decision_then_plays_to_a_skinned_result() {
    for entry in ["s.json", "s.luaskin"] {
        let set = Set::new(entry);
        let Ran {
            ran, frames, ended, ..
        } = run(&set, None, |side| {
            side.prepared();
            assert!(
                wait_until(|| first(&side.seen.frames(), 0, |f| {
                    matches!(f, Frame::Selection { skinned: true })
                })
                .is_some()),
                "{entry}: never drew the select screen's skin"
            );
            side.seen.probe.store(true, Ordering::Release);
            let (chosen, origin, mark) = side.choose(MenuKey::Enter);
            assert_eq!(
                origin,
                Some(chosen),
                "{entry}: the screen timer from the choice"
            );
            assert_eq!(mark, Some(0), "{entry}: the marker before timer 2");
            // One frame let through at 2,500 ms from the choice, as timer
            // 2 starts, and one at 2,750 ms, halfway through the fade-out.
            side.seen.gate.hold();
            for ms in [2_500, 2_750] {
                let t = TimeUs(chosen.0 + ms * MS);
                side.clock.set(t);
                side.seen.probe.store(true, Ordering::Release);
                let (_, drawn) = side
                    .step_until(&format!("a decision frame at {ms} ms"), |_, d| {
                        d.iter().any(|d| matches!(d.frame, Frame::Decision { .. }))
                    });
                let Some(Drawn {
                    at,
                    frame: Frame::Decision { mark, .. },
                    ..
                }) = drawn
                    .iter()
                    .find(|d| matches!(d.frame, Frame::Decision { .. }))
                else {
                    unreachable!()
                };
                assert_eq!(*at, t, "{entry}: the frame let through at {ms} ms");
                // Alpha 128 at the fade-out's start, rising to 255 at its
                // end.
                let alpha = 128 + 127 * (ms - 2_500) / 500;
                let mark = i64::from(mark.expect("probed"));
                assert!(
                    (mark - alpha).abs() <= 1,
                    "{entry}: marker {mark} at {ms} ms, alpha {alpha}"
                );
            }
            side.clock.run();
            side.seen.gate.release();
            side.seen
                .until("a skinned result frame reaching the target", |d| {
                    d.iter().any(
                        |d| matches!(d.frame, Frame::Result { quads, mark: Some(_) } if quads > 0),
                    )
                });
        });
        assert!(ran.is_ok(), "{entry}: {ran:?}");
        assert_eq!(ended, [game::PlayEnd::Completed], "{entry}");
        let skinned = first(&frames, 0, |f| {
            matches!(f, Frame::Selection { skinned: true })
        })
        .expect("the select screen's skin drew");
        let decision = first(&frames, skinned, |f| matches!(f, Frame::Decision { .. }))
            .expect("the decision skin drew");
        let loading = first(&frames, decision, |f| *f == Frame::Loading).expect("loading drew");
        let play = first(&frames, loading, |f| *f == Frame::Play).expect("the play drew");
        let commit = first(&frames, decision, |f| *f == Frame::Commit)
            .filter(|&i| i < play)
            .expect("the play committed before its first frame");
        let result = first(
            &frames,
            play,
            |f| matches!(f, Frame::Result { quads, .. } if *quads > 0),
        )
        .expect("the result skin drew");
        let Frame::Result { mark, .. } = &frames[result].frame else {
            unreachable!()
        };
        assert_eq!(
            *mark,
            Some([9, 9, 9]),
            "{entry}: the result skin's marker in its first frame"
        );
        assert!(
            first(&frames, loading, |f| matches!(f, Frame::Decision { .. })).is_none(),
            "{entry}: a decision frame after loading"
        );
        assert!(
            first(&frames, decision, |f| *f == Frame::End).is_none(),
            "{entry}: the built-in result page drew (the skin's first frame {result})"
        );
        // P5: the decision installation resident from its first frame
        // through the play's commit to the result's first frame.
        let resident = frames[decision]
            .decision
            .expect("the decision installation's atlas at its first frame");
        for (i, d) in frames.iter().enumerate().take(result + 1).skip(decision) {
            assert_eq!(
                d.decision,
                Some(resident),
                "{entry}: the decision installation not resident at {i} (commit {commit}, \
                 result {result}): {d:?}"
            );
        }
    }
}

/// Where a chosen chart goes once its decision screen ends.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Route {
    /// Played: the loading state.
    Play,
    /// Practised: the practice page, once the chart is read.
    Practice,
    /// Played with a play preset that does not exist: the load is
    /// refused, held to the screen's end, then selection.
    Held,
}

/// R4.1, R4.2 (stage3's list) through the run, on the held clock: the
/// decision skin's build refused by the renderer in the frame let through
/// at exactly 1,000 ms from the choice draws the built-in presentation in
/// that very frame; with the clock still held there, the game takes the
/// takeover and looks again, and the frames drawn after that are still
/// the built-in page ([`Side::taken_over`]); only then does the clock
/// move, and the destination (`route`) first draws at exactly 1,500 ms.
/// Refused at exactly 2,000 ms, past the presentation's time, the
/// destination draws at once, at the refusal's own time. The clock moves
/// only when the test moves it, so each destination is due at a time the
/// run cannot pass before drawing it, and the skin's own 3,000 ms never
/// comes. The built-in page draws in between, and no skin frame after the
/// refusal.
fn refused_build_routes(route: Route) {
    let practice = crate::ui_text::Message::PracticeTitle { name: "a" }.text();
    let destination = |f: &Frame| match route {
        Route::Play => *f == Frame::Loading,
        Route::Practice => *f == Frame::Page(practice.clone()),
        Route::Held => matches!(f, Frame::Selection { .. }),
    };
    for refused_ms in [1_000, 2_000] {
        let set = Set::new("s.json");
        let preset = (route == Route::Held).then_some("missing");
        let case = format!("{route:?} refused at {refused_ms} ms");
        let mut seen = None;
        let Ran { ran, frames, .. } = run(&set, preset, |side| {
            side.prepared();
            let (chosen, ..) = side.choose(if route == Route::Practice {
                MenuKey::Practice
            } else {
                MenuKey::Enter
            });
            // The refused frame is the first one at the time.
            side.seen.gate.hold();
            let refused_t = TimeUs(chosen.0 + refused_ms * MS);
            side.clock.set(refused_t);
            side.seen.refuse.store(true, Ordering::Release);
            let (from, drawn) =
                side.step_until("the build refused", |s, _| s.refused_at().is_some());
            let refused_at = side.seen.refused_at().expect("the build refused");
            assert_eq!(refused_at, refused_t, "{case}: the refusal's time");
            // That frame itself drew the built-in page, before any other.
            assert!(
                matches!(
                    drawn.as_slice(),
                    [Drawn { at, frame: Frame::Page(l), .. }] if *at == refused_t && *l != practice
                ),
                "{case}: the refused frame drew {drawn:?}"
            );
            side.seen.gate.release();
            // At 1,500 ms from the choice, or at once past it: the clock
            // stays there until the destination draws.
            let due = if refused_ms < 1_500 {
                side.taken_over(&case, from, refused_t, &destination);
                TimeUs(chosen.0 + 1_500 * MS)
            } else {
                refused_at
            };
            side.clock.set(due);
            side.seen.until("the destination drawn", |d| {
                d.iter().skip(from).any(|d| destination(&d.frame))
            });
            seen = Some((from, due));
        });
        assert!(ran.is_ok(), "{case}: {ran:?}");
        let (refused, due) = seen.expect("the helper ran");
        assert!(
            first(&frames, refused, |f| matches!(f, Frame::Decision { .. })).is_none(),
            "{case}: a skin frame after the refusal"
        );
        let first_decision = first(&frames, 0, |f| matches!(f, Frame::Decision { .. })).unwrap();
        assert!(
            first(&frames, first_decision, destination).is_some_and(|i| i > refused),
            "{case}: the destination before the refusal"
        );
        let dest = first(&frames, refused, destination).expect("the destination drew");
        assert!(
            frames
                .get(refused..dest)
                .unwrap()
                .iter()
                .all(|d| matches!(&d.frame, Frame::Page(l) if *l != practice)),
            "{case}: the built-in page draws until the destination"
        );
        assert!(
            route != Route::Held || !frames.iter().any(|d| d.frame == Frame::Loading),
            "{case}: the refused load's loading state drew"
        );
        assert_eq!(
            frames.get(dest).unwrap().at,
            due,
            "{case}: the destination's first frame"
        );
    }
}

#[test]
fn refused_build_routes_the_play_path() {
    refused_build_routes(Route::Play);
}

#[test]
fn refused_build_routes_the_practice_path() {
    refused_build_routes(Route::Practice);
}

#[test]
fn refused_build_returns_a_held_refused_load() {
    refused_build_routes(Route::Held);
}

/// The decision skin frames drawn so far.
fn skin_frames(frames: &[Drawn]) -> usize {
    frames
        .iter()
        .filter(|d| matches!(d.frame, Frame::Decision { .. }))
        .count()
}

impl Side<'_> {
    /// With the gate held, lets frames through one at a time, the clock
    /// moved 50 ms on before each, until `done` holds of the frames drawn
    /// so far: the clock's time then.
    #[track_caller]
    fn frames_until(&self, chosen: TimeUs, what: &str, done: impl Fn(&[Drawn]) -> bool) -> TimeUs {
        self.seen.gate.hold();
        let mut t = chosen;
        for k in 1..=40 {
            if done(&self.seen.frames()) {
                return t;
            }
            t = TimeUs(chosen.0 + k * 50 * MS);
            self.clock.set(t);
            self.step_until(what, |_, d| !d.is_empty());
        }
        panic!(
            "never {what}: {:?}",
            self.seen.frames().iter().rev().take(6).collect::<Vec<_>>()
        );
    }

    /// The decision screens the render thread left so far.
    fn decided_count(&self) -> usize {
        self.decided.records().len()
    }

    /// The decision screen left for the loading state: the clock let run
    /// and the frames let go until the loading state draws.
    fn to_loading(&self) {
        self.clock.run();
        self.seen.gate.release();
        self.seen.until("the loading state", |d| {
            d.iter().any(|d| d.frame == Frame::Loading)
        });
    }
}

/// The one decision screen a run left, and its frames' stamps.
#[track_caller]
fn one_record(ran: &Ran) -> (DecisionRecord, Vec<DecisionDrawnAs>) {
    assert!(ran.ran.is_ok(), "{:?}", ran.ran);
    let [r] = ran.records[..] else {
        panic!("one decision screen: {:?}", ran.records);
    };
    let stamps = ran
        .stamps
        .iter()
        .filter(|(l, _)| *l == r.lifetime)
        .map(|&(_, s)| s)
        .collect();
    (r, stamps)
}

/// A decision skin's screen, its frames let through at times the test
/// sets: its builds, counted as an app region of their own, allocate
/// nothing, and its record says the skin drew, built and presented, with
/// no allocation (design.md "Scope of No Allocation").
#[test]
fn a_decision_skin_screen_allocates_nothing() {
    let set = Set::new("s.luaskin");
    let ran = run(&set, None, |side| {
        side.prepared();
        let (chosen, ..) = side.choose(MenuKey::Enter);
        side.frames_until(chosen, "three decision skin frames", |f| {
            skin_frames(f) >= 3
        });
        side.to_loading();
    });
    let (r, stamps) = one_record(&ran);
    assert!(r.skin_allocates_nothing(), "{r:?}");
    assert!(r.builds >= 3 && r.skin_frames >= 3, "{r:?}");
    assert_eq!(r.presentation(), "skin");
    // The skin's line has no reason of a built-in choice.
    assert_eq!(r.built_in, None, "{r:?}");
    let skin = format!("dev: decision {}: skin, builds ", r.lifetime);
    assert!(r.line().starts_with(&skin), "{}", r.line());
    assert!(
        stamps.iter().all(|s| *s == DecisionDrawnAs::Skin),
        "{stamps:?}"
    );
    assert_eq!(stamps.len() as u64, r.skin_frames);
}

/// The third decision skin build made to allocate inside the skin's own
/// build: the allocation is counted, once, and the fault fired. The play
/// the screen led, saved, carries that record: its decision count is the
/// allocation and its own frames' count holds none of it, in its figures
/// and in its measure file.
#[test]
fn a_later_decision_build_made_to_allocate_is_counted() {
    let set = Set::new("s.luaskin");
    let opts = Opts {
        faults: Some(crate::dev::DecisionFaults::parse("alloc3")),
        saved: true,
        ..Opts::default()
    };
    let ran = run_with(&set, None, opts, |side| {
        side.prepared();
        let (chosen, ..) = side.choose(MenuKey::Enter);
        side.frames_until(chosen, "four decision skin frames", |f| skin_frames(f) >= 4);
        assert_eq!((side.fired)(), 1, "the fault fired");
        side.to_loading();
        side.seen.until("the result skin", |d| {
            d.iter()
                .any(|d| matches!(d.frame, Frame::Result { quads, .. } if quads > 0))
        });
    });
    let (r, _) = one_record(&ran);
    assert_eq!(r.app, 1, "{r:?}");
    assert!(r.builds >= 4, "{r:?}");
    assert_eq!(r.presentation(), "skin");
    assert!(!r.skin_allocates_nothing());
    let [(fig, text)] = &ran.measured[..] else {
        panic!("one saved play: {:?}", ran.measured);
    };
    assert_eq!(
        fig.decision,
        Some(r),
        "the play carries the screen's record"
    );
    assert_eq!(fig.render_app_allocations, Some(0), "{fig:?}");
    for line in ["decision_app = 1", "render_app = 0"] {
        assert!(text.lines().any(|l| l == line), "{line}: {text}");
    }
}

/// A choice of a chart with a BGA, made with the clock held 600 s from its
/// origin, writes the load's stages beside the play it led to
/// (`[load_stages]`): each in µs from the choice, so below 600 s; each
/// job's start no later than its end; the decision screen's end no earlier
/// than the built-in presentation's 1.5 s, the loading minimum's end at
/// least 1 s after it; the one picture's file, read 30 ms slower, read
/// whole after the packing and before its decode, its time in the reads'
/// busy time; READY last.
#[test]
fn load_stages_are_recorded_in_order() {
    /// Reads at full speed again when dropped, a failing test's included.
    struct Quick;
    impl Drop for Quick {
        fn drop(&mut self) {
            crate::bga::READ_DELAY_MS.store(0, Ordering::SeqCst);
        }
    }
    let _quick = Quick;
    crate::bga::READ_DELAY_MS.store(30, Ordering::SeqCst);
    let set = Set::new("s.luaskin");
    let opts = Opts {
        saved: true,
        picture: true,
        chart: Some("#TITLE a\n#BPM 120\n#BMP01 a.png\n#00004:01\n#00111:01\n#00138:01\n"),
        ..Opts::default()
    };
    let ran = run_with(&set, None, opts, |side| {
        side.prepared();
        side.hold_clock();
        side.clock.set(TimeUs(600_000_000));
        let (chosen, ..) = side.choose(MenuKey::Enter);
        assert_eq!(chosen, TimeUs(600_000_000));
        side.to_loading();
        side.seen.until("the result skin", |d| {
            d.iter()
                .any(|d| matches!(d.frame, Frame::Result { quads, .. } if quads > 0))
        });
    });
    let stages = load_stages(&ran);
    let at = |k: &str| stage_at(&stages, k);
    for (k, v) in &stages {
        assert!((0..600_000_000).contains(v), "{k} = {v}: from the choice");
    }
    for stage in [
        "chart",
        "sounds",
        "loudness",
        "bga",
        "bga_reads",
        "bga_packing",
        "bga_decodes",
        "bga_upload",
    ] {
        let (start, end) = (at(&format!("{stage}_start")), at(&format!("{stage}_end")));
        assert!(start <= end, "{stage}: {start} {end}");
    }
    // The one picture's file is read whole after the packing, and decoded
    // after it is read: the reads end there, the decodes span the decode,
    // and the read's 30 ms count as reading.
    assert!(at("bga_reads_end") > at("bga_packing_end"), "{stages:?}");
    assert!(at("bga_reads_end") <= at("bga_decodes_start"), "{stages:?}");
    assert!(at("bga_reads_busy") >= 30_000, "{stages:?}");
    assert!(at("bga_decodes_busy") >= 0, "{stages:?}");
    let decided = at("decision_end");
    assert!(decided >= 1_500_000, "{stages:?}");
    // The play skin declares no loading time: the minimum is 0, ending at
    // the loading state's first frame, after the decision.
    assert!(at("minimum_end") >= decided, "{stages:?}");
    let ready = at("ready");
    assert_eq!(
        stages.last().map(|s| s.0.as_str()),
        Some("ready"),
        "{stages:?}"
    );
    assert!(stages.iter().all(|&(_, v)| v <= ready), "{stages:?}");
}

/// With the transition probe on, its deciding marks are on the game's
/// clock, between the game's own times: the choice, made with the clock
/// held 600 s from its origin, and READY, the choice plus the load's own
/// `ready` stage; the preparation's mark (`prep:begin`) before the
/// opening's (`g:open`), each once.
#[test]
fn the_probe_marks_the_deciding_events_on_the_games_clock() {
    let set = Set::new("s.luaskin");
    let opts = Opts {
        saved: true,
        picture: true,
        chart: Some("#TITLE a\n#BPM 120\n#BMP01 a.png\n#00004:01\n#00111:01\n#00138:01\n"),
        ..Opts::default()
    };
    let ran = run_with(&set, None, opts, |side| {
        crate::dev::loop_probe::tests::turn_on_on(side.clock);
        side.prepared();
        side.hold_clock();
        side.clock.set(TimeUs(600_000_000));
        let (chosen, ..) = side.choose(MenuKey::Enter);
        assert_eq!(chosen, TimeUs(600_000_000));
        side.to_loading();
        side.seen.until("the result skin", |d| {
            d.iter()
                .any(|d| matches!(d.frame, Frame::Result { quads, .. } if quads > 0))
        });
    });
    let ready_stage = stage_at(&load_stages(&ran), "ready");
    let marks = crate::dev::loop_probe::tests::marks();
    let at = |tag: &str| -> Vec<(i64, i64)> {
        marks
            .iter()
            .filter(|m| m.1 == tag)
            .map(|m| (i64::try_from(m.0).unwrap(), m.2))
            .collect()
    };
    let ready = 600_000_000 + ready_stage;
    let (prep, open) = (at("prep:begin"), at("g:open"));
    assert_eq!((prep.len(), open.len()), (1, 1), "{prep:?} {open:?}");
    assert!(
        600_000_000 <= prep[0].0 && prep[0].0 <= open[0].0 && open[0].0 <= ready,
        "out of order: choice 600000000, prep {prep:?}, open {open:?}, READY {ready}"
    );
}

/// The `[load_stages]` of the one play `ran` saved, in their order.
#[track_caller]
fn load_stages(ran: &Ran) -> Vec<(String, i64)> {
    assert!(ran.ran.is_ok(), "{:?}", ran.ran);
    let [(_, text)] = &ran.measured[..] else {
        panic!("one saved play: {:?}", ran.measured);
    };
    let section = text
        .split("[load_stages]\n")
        .nth(1)
        .unwrap_or_else(|| panic!("no load stages: {text}"));
    section
        .lines()
        .take_while(|l| !l.is_empty() && !l.starts_with('['))
        .map(|l| {
            let (k, v) = l.split_once(" = ").unwrap();
            (k.to_owned(), v.parse().unwrap())
        })
        .collect()
}

/// Stage `k` of `stages`, which must be there.
#[track_caller]
fn stage_at(stages: &[(String, i64)], k: &str) -> i64 {
    stages
        .iter()
        .find(|(n, _)| n == k)
        .map(|&(_, v)| v)
        .unwrap_or_else(|| panic!("{k}: {stages:?}"))
}

/// A decision screen whose deadline passes while the chart's load still
/// runs (held at its start) takes its step inside the load's wait, and
/// its end is recorded there: at least the built-in presentation's 1.5 s,
/// before the sounds' load began.
#[test]
fn a_decision_ended_inside_the_load_s_wait_is_recorded() {
    /// Lets the load go when dropped, a failing test's included.
    struct LetGo;
    impl Drop for LetGo {
        fn drop(&mut self) {
            crate::selection::LOAD_HOLD.store(false, Ordering::Release);
        }
    }
    let _let_go = LetGo;
    let set = Set::new("s.luaskin");
    let opts = Opts {
        saved: true,
        ..Opts::default()
    };
    crate::selection::LOAD_HOLD.store(true, Ordering::Release);
    let ran = run_with(&set, None, opts, |side| {
        side.prepared();
        side.hold_clock();
        side.clock.set(TimeUs(600_000_000));
        side.choose(MenuKey::Enter);
        let end = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while !crate::selection::LOAD_HELD.load(Ordering::Acquire) {
            assert!(std::time::Instant::now() < end, "the load never held");
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        // The deadline passes while the load is held: its step is taken
        // by the held wait's look.
        side.to_loading();
        assert!(
            crate::selection::LOAD_HELD.load(Ordering::Acquire),
            "still held"
        );
        crate::selection::LOAD_HOLD.store(false, Ordering::Release);
        side.seen.until("the result skin", |d| {
            d.iter()
                .any(|d| matches!(d.frame, Frame::Result { quads, .. } if quads > 0))
        });
    });
    let stages = load_stages(&ran);
    let decided = stage_at(&stages, "decision_end");
    assert!(decided >= 1_500_000, "{stages:?}");
    assert!(decided < stage_at(&stages, "sounds_start"), "{stages:?}");
}

/// The second build made to allocate inside the skin's build, then
/// refused: its allocation counts, exactly once (the refusal's report and
/// takeover outside the region); the screen fell back, the refused frame
/// itself and every later one drawn as the fallback, never as the
/// built-in presentation chosen.
#[test]
fn a_refused_allocating_build_is_counted() {
    let set = Set::new("s.luaskin");
    let opts = Opts {
        faults: Some(crate::dev::DecisionFaults::parse("allocrefuse2")),
        ..Opts::default()
    };
    let ran = run_with(&set, None, opts, |side| {
        side.prepared();
        let (chosen, ..) = side.choose(MenuKey::Enter);
        side.frames_until(chosen, "the refused build's page", |f| {
            f.iter().any(|d| matches!(d.frame, Frame::Page(_)))
        });
        assert_eq!((side.fired)(), 1, "the fault fired");
        side.to_loading();
    });
    let (r, stamps) = one_record(&ran);
    assert_eq!(r.app, 1, "{r:?}");
    assert_eq!(r.builds, 2, "{r:?}");
    assert_eq!(r.fell_back, Some(DecisionFallback::Refused));
    assert_eq!(r.presentation(), "fallback:refused");
    // A takeover's line has no reason of a built-in choice.
    let fallback = format!("dev: decision {}: fallback:refused, builds ", r.lifetime);
    assert!(r.line().starts_with(&fallback), "{}", r.line());
    assert_eq!(stamps.first(), Some(&DecisionDrawnAs::Skin), "{stamps:?}");
    assert!(stamps.len() >= 2, "{stamps:?}");
    assert!(
        stamps
            .iter()
            .skip(1)
            .all(|s| *s == DecisionDrawnAs::Fallback),
        "{stamps:?}"
    );
}

/// The second skin frame made to allocate before its submission, outside
/// the counted build: nothing is counted (the region's negative control).
#[test]
fn a_submission_allocation_is_not_counted() {
    let set = Set::new("s.luaskin");
    let opts = Opts {
        faults: Some(crate::dev::DecisionFaults::parse("submitalloc2")),
        ..Opts::default()
    };
    let ran = run_with(&set, None, opts, |side| {
        side.prepared();
        let (chosen, ..) = side.choose(MenuKey::Enter);
        side.frames_until(chosen, "three decision skin frames", |f| {
            skin_frames(f) >= 3
        });
        assert_eq!((side.fired)(), 1, "the fault fired");
        side.to_loading();
    });
    let (r, _) = one_record(&ran);
    assert!(r.skin_allocates_nothing(), "{r:?}");
}

/// A build made to allocate before a lost frame and one after the screen
/// was built again both count, in one record the recovery kept; the frames
/// after it are the skin's again.
#[test]
fn allocations_before_and_after_recovery_both_count() {
    let set = Set::new("s.luaskin");
    let opts = Opts {
        faults: Some(crate::dev::DecisionFaults::parse("alloc2,lost3,alloc5")),
        ..Opts::default()
    };
    let ran = run_with(&set, None, opts, |side| {
        side.prepared();
        let (chosen, ..) = side.choose(MenuKey::Enter);
        side.frames_until(chosen, "skin frames after the recovery", |f| {
            skin_frames(f) >= 5
        });
        assert_eq!((side.fired)(), 3, "every fault fired");
        side.to_loading();
    });
    let (r, stamps) = one_record(&ran);
    assert_eq!(r.app, 2, "{r:?}");
    assert!(r.builds >= 5, "{r:?}");
    assert_eq!(r.presentation(), "skin");
    assert!(
        stamps.iter().all(|s| *s == DecisionDrawnAs::Skin),
        "{stamps:?}"
    );
}

/// C25-2: a decision screen lost on its third frame is rebuilt through
/// `App::run`'s recovery (`PlayerRig::begin_recovery`, `poll_recovery`)
/// and draws the skin again, and the run's one choice requested one
/// decision sound: with no set, one tone, none for the rebuild.
#[test]
fn a_decision_rebuild_plays_no_second_decide() {
    use audio::SystemKind;
    let set = Set::new("s.luaskin");
    let opts = Opts {
        faults: Some(crate::dev::DecisionFaults::parse("lost3")),
        ..Opts::default()
    };
    let ran = run_with(&set, None, opts, |side| {
        side.prepared();
        let (chosen, ..) = side.choose(MenuKey::Enter);
        side.frames_until(chosen, "skin frames after the recovery", |f| {
            skin_frames(f) >= 5
        });
        assert_eq!((side.fired)(), 1, "the loss fired");
        side.to_loading();
    });
    let (r, _) = one_record(&ran);
    assert_eq!(r.presentation(), "skin", "{r:?}");
    assert_eq!(ran.probe.system_starts(SystemKind::Decide), 1);
    assert_eq!(ran.probe.tones_started(), 1);
    assert_eq!(ran.probe.tone_requests(), 0);
}

/// The origin of a select step, for a script made of compiled steps.
fn select_origin() -> crate::dev::scenario::Origin {
    crate::dev::scenario::Origin {
        index: 1,
        kind: crate::dev::scenario::StepKind::Select,
    }
}

/// A scenario file of `steps` written in the run's folder `dir` (its
/// library `root0`, an input log of no events beside it), loaded and
/// compiled by production's loader: its script through the first step's
/// choice (Enter, or P), what it waits for before it included. The steps
/// after (the play, the practice's rounds) run on screens the rig does
/// not script.
fn loaded(dir: &std::path::Path, steps: &[&str]) -> crate::dev::SelectScript {
    use crate::dev::SelectStep;
    crate::dev::scenario::tests::write_log(dir);
    let mut text = "version = 9\n[library]\nroots = [\"root0\"]\n".to_owned();
    for s in steps {
        text.push_str("[[step]]\n");
        text.push_str(s);
        text.push('\n');
    }
    let file = dir.join("scenario.toml");
    std::fs::write(&file, text).unwrap();
    let mut script = crate::dev::scenario::load(&file)
        .expect("the scenario loads")
        .script;
    let mut first = Vec::new();
    while let (Some(step), Some(origin)) = (script.front().cloned(), script.origin()) {
        script.done();
        let chose = matches!(step, SelectStep::Enter | SelectStep::PracticeKey(_));
        first.push((step, origin));
        if chose {
            break;
        }
    }
    assert!(
        first.iter().all(|(_, o)| o.index == 1)
            && first.iter().any(|(s, _)| *s == SelectStep::DecisionReady),
        "{first:?}"
    );
    crate::dev::SelectScript::compiled(first)
}

/// A `select` with `decision = "skin"` on the rig's chart, then its play.
const SELECT: &[&str] = &[
    "select = { path = \"root0/a.bms\", decision = \"skin\" }",
    "play = { input = \"auto\", until = \"end\" }",
    "quit = {}",
];

/// A `practice` with `decision = "skin"` on the rig's chart.
const PRACTICE: &[&str] = &[
    "practice = { path = \"root0/a.bms\", from = 1, to = 1, speed = 100, \
     lead_in_ms = 2500, gauge = 20, repeat = true, input = \"log.tprl\", rounds = 1, \
     decision = \"skin\" }",
    "quit = {}",
];

/// A scenario's choice with `decision = "skin"` (its file loaded by
/// production's loader, run by the select screen's script on the rig),
/// its labels' work held at its gate: the script asks the readiness again
/// and again and sends no decision screen; let go, the labels are
/// prepared and the choice pins them, the skin chosen. For a `select`
/// (Enter) and a `practice` (P).
#[test]
fn a_scenario_choice_waits_for_its_labels() {
    for (what, steps) in [("select", SELECT), ("practice", PRACTICE)] {
        let set = Set::new("s.luaskin");
        let opts = Opts {
            scenario: Some(steps),
            hold_labels: true,
            ..Opts::default()
        };
        let ran = run_with(&set, None, opts, |side| {
            assert!(
                wait_until(|| side.label_gate.waiting()),
                "{what}: the labels' work held"
            );
            let from = (side.ready_checks)();
            assert!(
                wait_until(|| (side.ready_checks)() >= from + 3),
                "{what}: asked again"
            );
            assert_eq!(
                (side.decisions_sent)(),
                0,
                "{what}: chosen before its labels"
            );
            side.label_gate.hold(false);
            side.seen.until("a decision skin frame", |d| {
                d.iter().any(|d| matches!(d.frame, Frame::Decision { .. }))
            });
            assert_eq!((side.decisions_sent)(), 1, "{what}");
        });
        assert!(ran.failure.is_none(), "{what}: {:?}", ran.failure);
        let r = ran.records.first().expect("the decision screen left");
        assert!(r.skin, "{what}: {r:?}");
    }
}

/// The labels found ready, then gone before the choice (the book marked
/// unhealthy while the script waits at its ready gate, held before the
/// run starts): the choice pins nothing, and the script fails naming the
/// scenario's step. For a `select` and a `practice`.
#[test]
fn a_pin_lost_after_readiness_fails_its_step() {
    for (what, steps) in [("select", SELECT), ("practice", PRACTICE)] {
        let set = Set::new("s.luaskin");
        let opts = Opts {
            scenario: Some(steps),
            hold_ready: true,
            ..Opts::default()
        };
        let ran = run_with(&set, None, opts, |side| {
            assert!(
                wait_until(|| side.ready_gate.waiting()),
                "{what}: found ready"
            );
            lock(side.book).set_unhealthy();
            side.ready_gate.hold(false);
            assert!(
                wait_until(|| (side.decisions_sent)() == 1),
                "{what}: chosen"
            );
        });
        let failure = ran.failure.expect("the script failed");
        assert!(
            failure.contains("the decision skin's labels were not pinned at the choice"),
            "{what}: {failure}"
        );
        assert!(
            failure.contains(&format!("step 1 ({what})")),
            "{what}: {failure}"
        );
        assert!(
            ran.records.iter().all(|r| !r.skin),
            "{what}: {:?}",
            ran.records
        );
    }
}

/// A choice without `decision = "skin"` does not wait: its labels' work
/// held, it is chosen at once, the built-in presentation drawn, and the
/// script does not fail.
#[test]
fn a_choice_without_the_option_does_not_wait() {
    let set = Set::new("s.luaskin");
    let opts = Opts {
        script: Some(crate::dev::SelectScript::compiled(vec![(
            crate::dev::SelectStep::Enter,
            select_origin(),
        )])),
        hold_labels: true,
        ..Opts::default()
    };
    let ran = run_with(&set, None, opts, |side| {
        assert!(
            wait_until(|| (side.decisions_sent)() == 1),
            "chosen at once"
        );
        side.label_gate.hold(false);
    });
    assert!(ran.failure.is_none(), "{:?}", ran.failure);
    let r = ran.records.first().expect("the decision screen left");
    assert!(!r.skin, "{r:?}");
    // Chosen with the labels' work held: none ready at the choice.
    assert_eq!(
        r.built_in,
        Some(crate::measure::DecisionBuiltIn::LabelsNotReady),
        "{r:?}"
    );
    let line = r.line();
    let built_in = format!(
        "dev: decision {}: built-in, at the choice labels-not-ready, builds ",
        r.lifetime
    );
    assert!(line.starts_with(&built_in), "{line}");
    // Left on the run's own clock, at a time inside the run.
    let (origin, ended) = ran.clock;
    let (left_origin, left_at) = r.left.expect("the screen was left");
    assert_eq!(left_origin, origin, "{r:?}");
    assert!(
        TimeUs(0) < left_at && left_at <= ended,
        "{r:?}, ended {ended:?}"
    );
    let left = format!(", clock origin {origin}, left at {}", left_at.0);
    assert!(line.ends_with(&left), "{line}");
}

/// Captures of the decision axis at each of `ms`, written under `dir`,
/// none armed.
fn decision_captures(dir: &std::path::Path, ms: &[i64]) -> crate::dev::scenario::Captures {
    let axes: Vec<_> = ms
        .iter()
        .map(|&m| (crate::dev::scenario::Axis::Decision(TimeUs(m * MS)), false))
        .collect();
    crate::dev::scenario::tests::screen_captures(dir, &axes)
}

/// Capture `k`'s state.
fn state_of(c: &crate::dev::scenario::Captures, k: u16) -> crate::dev::scenario::CaptureState {
    c.status(k).expect("a capture").state
}

/// Capture `k` written: its sidecar.
#[track_caller]
fn written(c: &crate::dev::scenario::Captures, dir: &std::path::Path, k: u16) -> String {
    assert!(
        wait_until(|| state_of(c, k) == crate::dev::scenario::CaptureState::Succeeded),
        "{:?}",
        state_of(c, k)
    );
    std::fs::read_to_string(dir.join(format!("{k}.json"))).unwrap()
}

/// A number field of a sidecar.
#[track_caller]
fn field(side: &str, key: &str) -> String {
    let rest = side
        .split(&format!("\"{key}\":"))
        .nth(1)
        .unwrap_or_else(|| panic!("{key} in {side}"));
    rest.split([',', '}']).next().unwrap().to_owned()
}

/// Capture `k` failed, and why.
#[track_caller]
fn failed(c: &crate::dev::scenario::Captures, k: u16) -> String {
    assert!(
        wait_until(|| matches!(
            state_of(c, k),
            crate::dev::scenario::CaptureState::Failed(_)
        )),
        "{:?}",
        state_of(c, k)
    );
    match state_of(c, k) {
        crate::dev::scenario::CaptureState::Failed(why) => why,
        _ => unreachable!(),
    }
}

/// Capture `k` failed already: the render thread drew `next`, so it took
/// the message that left the decision screen, and the screen's departure
/// came before that frame.
#[track_caller]
fn settled_by_now(c: &crate::dev::scenario::Captures, k: u16, next: &str) {
    assert!(
        matches!(
            state_of(c, k),
            crate::dev::scenario::CaptureState::Failed(_)
        ),
        "not failed when {next} drew: {:?}",
        state_of(c, k)
    );
}

/// A decision skin frame at 300 ms from the choice is captured: the frame
/// let through at 100 ms is not taken, the one at 300 ms is, its sidecar
/// naming the skin, the screen's lifetime and the time since the choice.
#[test]
fn a_decision_skin_frame_is_captured() {
    let dir = tempfile::tempdir().unwrap();
    let c = decision_captures(dir.path(), &[300]);
    c.arm(0);
    let set = Set::new("s.luaskin");
    let opts = Opts {
        captures: Some(c.clone()),
        ..Opts::default()
    };
    let mut chosen_at = None;
    let ran = run_with(&set, None, opts, |side| {
        side.prepared();
        let (chosen, ..) = side.choose(MenuKey::Enter);
        chosen_at = Some(chosen);
        side.seen.gate.hold();
        side.clock.set(TimeUs(chosen.0 + 100 * MS));
        side.step_until("a frame at 100 ms", |_, d| !d.is_empty());
        assert!(
            matches!(
                state_of(&c, 0),
                crate::dev::scenario::CaptureState::Deciding { .. }
            ),
            "{:?}",
            state_of(&c, 0)
        );
        side.clock.set(TimeUs(chosen.0 + 300 * MS));
        side.step_until("a frame at 300 ms", |_, d| !d.is_empty());
        side.to_loading();
    });
    assert!(ran.ran.is_ok(), "{:?}", ran.ran);
    let side = written(&c, dir.path(), 0);
    let chosen = chosen_at.unwrap();
    assert_eq!(field(&side, "decision_presentation"), "\"skin\"", "{side}");
    assert_eq!(field(&side, "decision_us"), "300000", "{side}");
    assert_eq!(
        field(&side, "decision_origin_us"),
        chosen.0.to_string(),
        "{side}"
    );
    assert_eq!(
        field(&side, "presented_us"),
        (chosen.0 + 300 * MS).to_string(),
        "{side}"
    );
    assert_eq!(field(&side, "screen"), "\"decision\"", "{side}");
    let r = ran.records.first().expect("the screen left");
    assert_eq!(
        field(&side, "decision_lifetime"),
        r.lifetime.to_string(),
        "{side}"
    );
}

/// The built-in presentation's frame is captured the same way: its labels
/// held unprepared, the choice draws the built-in presentation.
#[test]
fn a_built_in_decision_frame_is_captured() {
    let dir = tempfile::tempdir().unwrap();
    let c = decision_captures(dir.path(), &[0]);
    c.arm(0);
    let set = Set::new("s.luaskin");
    let opts = Opts {
        captures: Some(c.clone()),
        hold_labels: true,
        script: Some(crate::dev::SelectScript::compiled(vec![(
            crate::dev::SelectStep::Enter,
            select_origin(),
        )])),
        ..Opts::default()
    };
    let ran = run_with(&set, None, opts, |side| {
        assert!(wait_until(|| (side.decisions_sent)() == 1), "chosen");
        // Chosen with no labels ready: the built-in presentation for this
        // screen, whatever is prepared after.
        side.label_gate.hold(false);
        side.seen.until("a decision page", |d| {
            d.iter().any(|d| matches!(d.frame, Frame::Page(_)))
        });
    });
    assert!(ran.ran.is_ok(), "{:?}", ran.ran);
    let side = written(&c, dir.path(), 0);
    assert_eq!(
        field(&side, "decision_presentation"),
        "\"built-in\"",
        "{side}"
    );
}

/// A capture past the decision screen's time fails when the render thread
/// leaves the screen for the loading state, with frames drawn before it:
/// failed once a loading frame is drawn, before the run ends.
#[test]
fn a_decision_capture_past_its_screen_fails() {
    let dir = tempfile::tempdir().unwrap();
    let c = decision_captures(dir.path(), &[600_000]);
    c.arm(0);
    let set = Set::new("s.luaskin");
    let opts = Opts {
        captures: Some(c.clone()),
        ..Opts::default()
    };
    let ran = run_with(&set, None, opts, |side| {
        side.prepared();
        side.choose(MenuKey::Enter);
        side.to_loading();
        settled_by_now(&c, 0, "the loading state");
    });
    assert!(ran.ran.is_ok(), "{:?}", ran.ran);
    let why = failed(&c, 0);
    assert!(
        why.contains("its decision screen ended before a frame at 600000 ms"),
        "{why}"
    );
}

/// The present a capture is judged by is the one sampled right after the
/// frame's draw, before a refusal's report and takeover: the refused frame
/// drawn at T - 1 µs, held after its draw while the clock moves to T, is
/// not taken by a capture at T; the next frame, at T + 1 ms, is, drawn as
/// the fallback.
#[test]
fn the_present_time_is_sampled_before_cleanup() {
    let dir = tempfile::tempdir().unwrap();
    let t_ms = 400;
    let c = decision_captures(dir.path(), &[t_ms]);
    c.arm(0);
    let set = Set::new("s.luaskin");
    let opts = Opts {
        captures: Some(c.clone()),
        ..Opts::default()
    };
    let ran = run_with(&set, None, opts, |side| {
        side.prepared();
        let (chosen, ..) = side.choose(MenuKey::Enter);
        let t = TimeUs(chosen.0 + t_ms * MS);
        side.seen.gate.hold();
        side.cleanup_gate.hold(true);
        side.clock.set(TimeUs(t.0 - 1));
        side.seen.refuse.store(true, Ordering::Release);
        // Let one frame through: the refused one, parked after its draw.
        side.seen.gate.step_into(|| side.cleanup_gate.waiting());
        side.clock.set(t);
        side.cleanup_gate.hold(false);
        assert!(wait_until(|| side.seen.gate.lock().held));
        assert!(
            matches!(
                state_of(&c, 0),
                crate::dev::scenario::CaptureState::Deciding { .. }
            ),
            "the refused frame taken: {:?}",
            state_of(&c, 0)
        );
        side.clock.set(TimeUs(t.0 + MS));
        side.step_until("a frame after the refusal", |_, d| !d.is_empty());
        side.to_loading();
    });
    assert!(ran.ran.is_ok(), "{:?}", ran.ran);
    let side = written(&c, dir.path(), 0);
    assert_eq!(
        field(&side, "decision_presentation"),
        "\"fallback\"",
        "{side}"
    );
    assert_eq!(
        field(&side, "decision_us"),
        ((t_ms + 1) * MS).to_string(),
        "{side}"
    );
}

/// A decision screen that presents no frame at all still settles its
/// capture when the render thread leaves it. Drawing is suppressed from
/// before the choice (no frame granted survives), the render thread still
/// taking its messages; the real choice binds the capture and the real
/// departure fails it: (a) at the loading state's reveal, past the
/// deadline; (b) at the return to selection after a refused load.
#[test]
fn zero_presented_frames_fail_at_departure() {
    for refused in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let c = decision_captures(dir.path(), &[0]);
        c.arm(0);
        let set = Set::new("s.luaskin");
        let opts = Opts {
            captures: Some(c.clone()),
            ..Opts::default()
        };
        let preset = refused.then_some("missing");
        let ran = run_with(&set, preset, opts, |side| {
            side.prepared();
            side.seen.gate.suppress(true);
            let chosen = side.hold_clock();
            side.press(MenuKey::Enter);
            assert!(
                wait_until(|| matches!(
                    state_of(&c, 0),
                    crate::dev::scenario::CaptureState::Deciding { .. }
                )),
                "bound at the choice: {:?}",
                state_of(&c, 0)
            );
            side.clock.set(TimeUs(chosen.0 + 4_000 * MS));
            let _ = failed(&c, 0);
            side.clock.run();
            side.seen.gate.suppress(false);
        });
        assert!(ran.ran.is_ok(), "{refused}: {:?}", ran.ran);
        let why = failed(&c, 0);
        assert!(
            why.contains("its decision screen ended"),
            "{refused}: {why}"
        );
        let r = ran.records.first().expect("the screen left");
        assert_eq!(
            (r.skin_frames, r.page_frames, r.ended_frames),
            (0, 0, 0),
            "{refused}: {r:?}"
        );
        assert!(
            ran.stamps.iter().all(|(l, _)| *l != r.lifetime),
            "{refused}: {:?}",
            ran.stamps
        );
    }
}

/// Two choices in quick succession, each with its own capture: the first
/// screen's departure fails only its own capture. The render thread is
/// held from taking any message after the first choice (drawing
/// suppressed, so none of either screen presents); the game returns to
/// selection after the first load is refused, and the second choice binds
/// the second capture while the render thread still draws the first
/// screen. Let go, the first screen's departure fails the first capture
/// and leaves the second pending; the second fails at its own departure.
#[test]
fn a_departure_fails_only_its_own_screen_s_capture() {
    let dir = tempfile::tempdir().unwrap();
    let c = decision_captures(dir.path(), &[0, 0]);
    c.arm(0);
    let set = Set::new("s.luaskin");
    let opts = Opts {
        captures: Some(c.clone()),
        ..Opts::default()
    };
    let deciding = |k: u16| {
        matches!(
            state_of(&c, k),
            crate::dev::scenario::CaptureState::Deciding { .. }
        )
    };
    let ran = run_with(&set, Some("missing"), opts, |side| {
        side.prepared();
        side.seen.gate.suppress(true);
        let chosen = side.hold_clock();
        side.press(MenuKey::Enter);
        assert!(wait_until(|| deciding(0)), "the first bound");
        // The second capture armed once the first is bound.
        c.arm(1);
        // From here the render thread takes no message.
        side.seen.gate.block();
        let first = side.decided_count();
        side.clock.set(TimeUs(chosen.0 + 4_000 * MS));
        // The second choice, once the game is back on selection: Enter is
        // dropped until then, so it is pressed again until a second
        // decision screen is sent.
        let start = Instant::now();
        while (side.decisions_sent)() < 2 {
            assert!(start.elapsed() < BOUND, "never chose again");
            side.press(MenuKey::Enter);
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(
            wait_until(|| deciding(1)),
            "the second bound: {:?}",
            state_of(&c, 1)
        );
        assert_eq!(side.decided_count(), first, "a screen left while held");
        side.seen.gate.suppress(true);
        // Let go: the first screen is left, then the second shown.
        assert!(
            wait_until(|| side.decided_count() > first),
            "the first screen left"
        );
        assert!(
            matches!(
                state_of(&c, 0),
                crate::dev::scenario::CaptureState::Failed(_)
            ),
            "{:?}",
            state_of(&c, 0)
        );
        assert!(
            deciding(1),
            "the second failed by the first departure: {:?}",
            state_of(&c, 1)
        );
        side.clock.set(TimeUs(chosen.0 + 8_000 * MS));
        let _ = failed(&c, 1);
        side.clock.run();
        side.seen.gate.suppress(false);
    });
    assert!(ran.ran.is_ok(), "{:?}", ran.ran);
    // The two screens presented nothing (an Enter pressed again may have
    // made a later choice after them).
    let two = ran.records.get(..2).expect("both screens left");
    for r in two {
        assert_eq!((r.skin_frames, r.page_frames), (0, 0), "{r:?}");
        assert!(
            ran.stamps.iter().all(|(l, _)| *l != r.lifetime),
            "{:?}",
            ran.stamps
        );
    }
}

/// The deadline reached while the game thread waits for the chart's load
/// (the render thread held inside it): the render thread takes the reveal
/// only once out of the load, so nothing steps before it and the capture
/// stands; its departure then fails the capture.
#[test]
fn a_deadline_inside_a_watched_wait_departs() {
    let dir = tempfile::tempdir().unwrap();
    let c = decision_captures(dir.path(), &[600_000]);
    c.arm(0);
    let set = Set::new("s.luaskin");
    let opts = Opts {
        captures: Some(c.clone()),
        ..Opts::default()
    };
    let ran = run_with(&set, None, opts, |side| {
        side.prepared();
        side.seen.load_gate.hold(true);
        let chosen = side.hold_clock();
        side.press(MenuKey::Enter);
        assert!(
            wait_until(|| side.seen.load_gate.waiting()),
            "the chart's load never reached the render thread"
        );
        let left = side.decided_count();
        side.clock.set(TimeUs(chosen.0 + 4_000 * MS));
        // The wait's looks meanwhile find the reveal pending.
        std::thread::sleep(std::time::Duration::from_millis(200));
        assert!(
            !side
                .controls
                .with_watched(|d| d.is_some_and(game::Decision::stepped)),
            "stepped with the render thread inside the load"
        );
        assert!(
            matches!(
                state_of(&c, 0),
                crate::dev::scenario::CaptureState::Deciding { .. }
            ),
            "settled before the render thread left the screen: {:?}",
            state_of(&c, 0)
        );
        assert_eq!(side.decided_count(), left, "left inside the load");
        side.seen.load_gate.hold(false);
        let why = failed(&c, 0);
        assert!(
            why.contains("its decision screen ended before a frame at 600000 ms"),
            "{why}"
        );
        side.clock.run();
    });
    assert!(ran.ran.is_ok(), "{:?}", ran.ran);
    let r = ran.records.first().expect("the screen left");
    assert!(
        ran.stamps.iter().filter(|(l, _)| *l == r.lifetime).count()
            == usize::try_from(r.skin_frames + r.page_frames + r.ended_frames).unwrap(),
        "{r:?} {:?}",
        ran.stamps
    );
}

/// The practice page's entry leaves the decision screen: a capture past
/// its time fails there.
#[test]
fn the_practice_page_leaves_the_decision_screen() {
    let dir = tempfile::tempdir().unwrap();
    let c = decision_captures(dir.path(), &[600_000]);
    c.arm(0);
    let set = Set::new("s.luaskin");
    let opts = Opts {
        captures: Some(c.clone()),
        ..Opts::default()
    };
    let practice = crate::ui_text::Message::PracticeTitle { name: "a" }.text();
    let ran = run_with(&set, None, opts, |side| {
        side.prepared();
        side.choose(MenuKey::Practice);
        side.clock.run();
        side.seen.until("the practice page", |d| {
            d.iter().any(|d| d.frame == Frame::Page(practice.clone()))
        });
        settled_by_now(&c, 0, "the practice page");
    });
    assert!(ran.ran.is_ok(), "{:?}", ran.ran);
    let why = failed(&c, 0);
    assert!(why.contains("its decision screen ended"), "{why}");
}

/// The tapestry preset with no judgment changing its gauges: when
/// `clears`, `lenient`, every gauge starting full, so a play run to its
/// end clears whatever it missed; otherwise `harsh`, every gauge starting
/// at its least and clearing only full, so none clears.
fn user_preset(clears: bool) -> rules::RulePreset {
    let mut p = rules::tapestry();
    let id = if clears { "lenient" } else { "harsh" };
    id.clone_into(&mut p.id);
    let none = rules::GaugeDelta::Fixed(rules::GaugeValue::EMPTY);
    for g in &mut p.gauges {
        if clears {
            g.start = g.max;
        } else {
            g.kind = rules::GaugeKind::EndThreshold { clear: g.max };
            g.start = g.min;
        }
        g.change = rules::PerJudgment {
            perfect: none,
            great: none,
            good: none,
            bad: none,
            poor: none,
        };
        g.empty_poor = none;
        g.low_damage.clear();
    }
    p
}

/// How a result cell's play ends.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Outcome {
    /// Run to its end under the lenient [`user_preset`]: the own view
    /// clears.
    Cleared,
    /// Run to its end under the harsh [`user_preset`]: the own view fails.
    Failed,
    /// The quit key during the play, between its two notes.
    Midway,
}

/// How a result cell leaves Result.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Exit {
    /// Retry, at the skin's input time.
    Retry,
    /// The quit key (back) at the skin's input time.
    Quit,
    /// The skin's scene time (800 ms) with no command.
    Scene,
    /// The quit key on the built-in result (no result skin).
    BuiltIn,
    /// A retry pressed while the result prepares: it never shows.
    Withdrawn,
    /// The quit key, then the device lost on a result frame during the
    /// fade-out; served once the outro is over.
    Lost,
}

/// The three result kinds, in this order.
const RESULT_KINDS: [audio::SystemKind; 3] = [
    audio::SystemKind::Clear,
    audio::SystemKind::Fail,
    audio::SystemKind::ResultClose,
];

/// The result kinds' starts and stops so far.
fn result_counts(probe: &game::OutputProbe) -> ([u64; 3], [u64; 3]) {
    (
        RESULT_KINDS.map(|k| probe.system_starts(k)),
        RESULT_KINDS.map(|k| probe.system_stops(k)),
    )
}

/// The result skin of a cell: input 100 ms, fade-out 500 ms and `scene`
/// ms (0, never), its marker, and a box on timer 2 drawn only once the
/// fade-out has begun.
fn result_skin(scene: i64) -> TempDir {
    let head = format!("skin.input = 100 skin.fadeout = 500 skin.scene = {scene}\n");
    let places = format!(
        "{RESULT_MARK}\n{{ id = \"dot\", timer = 2, dst = {{ {{ x = 0, y = 500, w = 8, h = 8 }} }} }},"
    );
    crate::render_side::tests::result::lua_skin_scripted(
        &head,
        &places,
        crate::screens::ScriptBudget::Unlimited,
    )
    .0
}

/// The index and quads of the first skinned result frame at or after
/// `from`.
fn result_quads(frames: &[Drawn], from: usize) -> Option<(usize, usize)> {
    frames
        .iter()
        .enumerate()
        .skip(from)
        .find_map(|(i, d)| match d.frame {
            Frame::Result { quads, .. } if quads > 0 => Some((i, quads)),
            _ => None,
        })
}

/// A cell: the chart chosen, played to `outcome`, its result left by
/// `exit`, with a set that has `resultclose` when `close`, `[sounds]
/// loop_result` as `looped`; the result kinds' starts and stops are read,
/// in order with the flow, against those before the play.
#[track_caller]
fn result_cell(outcome: Outcome, exit: Exit, close: bool, looped: bool) {
    use audio::SystemKind;
    use game::Command;
    let case = format!("{outcome:?}, {exit:?}, resultclose {close}, loop_result {looped}");
    let skin = match exit {
        Exit::BuiltIn => None,
        Exit::Scene => Some(result_skin(800)),
        _ => Some(result_skin(0)),
    };
    let set = Set::with_result("s.luaskin", skin);
    let opts = Opts {
        sounds: Some(ResultSounds { close, looped }),
        user_preset: match outcome {
            Outcome::Cleared => Some(user_preset(true)),
            Outcome::Failed => Some(user_preset(false)),
            Outcome::Midway => None,
        },
        // Notes at 2 s and 8 s: the quit key at 4 s on the run's clock
        // from the first play frame falls between them.
        chart: (outcome == Outcome::Midway)
            .then_some("#TITLE a\n#BPM 120\n#00111:01\n#00138:01\n#00411:01\n"),
        ..Opts::default()
    };
    let kind = if outcome == Outcome::Cleared {
        SystemKind::Clear
    } else {
        SystemKind::Fail
    };
    let ran = run_with(&set, None, opts, |side| {
        let probe = &side.probe;
        side.prepared();
        let (chosen, ..) = side.choose(MenuKey::Enter);
        // Before the play: what the selection's entry and exit drew.
        let (starts0, stops0) = result_counts(probe);
        assert_eq!(starts0, [0, 0, 0], "{case}: before the play");
        let delta = |p: &game::OutputProbe| {
            let (s, t) = result_counts(p);
            (
                [0, 1, 2].map(|i| s[i] - starts0[i]),
                [0, 1, 2].map(|i| t[i] - stops0[i]),
            )
        };
        if exit == Exit::Withdrawn {
            side.result_gate.hold(true);
        }
        // The decision screen's scene (2.5 s) and fade-out (0.5 s) over at
        // once.
        side.clock.set(TimeUs(chosen.0 + 3_000 * MS));
        side.to_loading();
        // The play's first frame, then, once recording is open (READY's 1 s
        // lead-in over), its clock moved on to 4 s past that frame: past the
        // first note at 2 s, before the midway chart's second at 8 s, and
        // before the end of a full play's tail, which then runs on the
        // running clock. The audio thread catches up the 2.5 s skipped
        // during that tail, seconds before the result's sounds start.
        let frames = side
            .seen
            .until("a play frame", |d| d.iter().any(|d| d.frame == Frame::Play));
        let first = frames
            .iter()
            .find(|d| d.frame == Frame::Play)
            .map(|d| d.at)
            .unwrap();
        side.seen.until("a play frame past READY", |d| {
            d.iter()
                .any(|d| d.frame == Frame::Play && d.at.0 >= first.0 + 1_500 * MS)
        });
        let held = side.hold_clock();
        side.clock.set(TimeUs(held.0.max(first.0 + 4_000 * MS)));
        side.clock.run();
        if outcome == Outcome::Midway {
            side.seen.until("a play frame 4 s on", |d| {
                d.iter()
                    .any(|d| d.frame == Frame::Play && d.at.0 >= first.0 + 4_000 * MS)
            });
            side.controls.command(Command::Quit);
        }
        if exit == Exit::Withdrawn {
            assert!(
                wait_until(|| side.result_gate.waiting()),
                "{case}: the preparation polled"
            );
            let held = side.hold_clock();
            side.controls.command(Command::Retry);
            let from = side.seen.frames().len();
            side.result_gate.hold(false);
            side.seen.until("the retry's play", |d| {
                d.iter().skip(from).any(|d| d.frame == Frame::Play)
            });
            assert_eq!(side.clock.now(), held, "{case}: the clock held");
            assert_eq!(delta(probe), ([0; 3], [0; 3]), "{case}: withdrawn");
            return;
        }
        // The result's first frame: its show asked for its sound.
        let frames = side.seen.until("the result's first frame", |d| {
            d.iter().any(|d| match d.frame {
                Frame::Result { quads, .. } => quads > 0,
                Frame::End => exit == Exit::BuiltIn,
                _ => false,
            })
        });
        let shown = if exit == Exit::BuiltIn {
            None
        } else {
            Some(result_quads(&frames, 0).expect("a skinned result frame"))
        };
        let own = if kind == SystemKind::Clear {
            [1, 0, 0]
        } else {
            [0, 1, 0]
        };
        // The show publishes its frame before it asks for its sound: the
        // ask is waited for apart from the frame.
        assert!(
            wait_until(|| delta(probe).0.iter().sum::<u64>() >= 1),
            "{case}: the show's start"
        );
        assert_eq!(delta(probe), (own, [0; 3]), "{case}: the show");
        // Read as kept once silent: a one-shot runs on the running clock,
        // and an audio thread behind it plays the sound through at once.
        assert!(
            wait_until(|| probe.sounded(kind).is_some()),
            "{case}: the result's sound sounds"
        );
        assert_eq!(
            probe.sounded(kind).map(|(_, l)| l),
            Some(looped),
            "{case}: looped as loop_result"
        );
        // The skin's input time passed from its origin, on the held clock.
        let t0 = side.hold_clock();
        let at = match exit {
            Exit::Scene => TimeUs(t0.0 + 900 * MS),
            _ => TimeUs(t0.0 + 200 * MS),
        };
        side.clock.set(at);
        match exit {
            Exit::Retry => side.controls.command(Command::Retry),
            Exit::Quit | Exit::BuiltIn | Exit::Lost => side.controls.command(Command::Quit),
            Exit::Scene | Exit::Withdrawn => {}
        }
        if let Some((first, quads)) = shown {
            // The fade-out began: the timer-2 box drawn.
            side.seen.until("the fade-out", |d| {
                d.iter()
                    .skip(first + 1)
                    .any(|d| matches!(d.frame, Frame::Result { quads: q, .. } if q > quads))
            });
            let swap = u64::from(close);
            if close {
                assert!(
                    wait_until(|| probe.system_starts(SystemKind::ResultClose) > 0),
                    "{case}: resultclose at the fade-out"
                );
            }
            let mut fading = own;
            fading[2] = swap;
            assert_eq!(
                delta(probe),
                (fading, [swap, swap, 0]),
                "{case}: the fade-out's start"
            );
            if exit == Exit::Lost {
                // Held at a frame wait, every frame drawn before is noted
                // and none is under way: the next submission after the gate
                // opens is the lost one, so every frame noted from `from` on
                // is the rebuilt screen's.
                side.seen.gate.hold();
                let from = side.seen.frames().len();
                let rebuilt = side.rebuilds.rebuilt.load(Ordering::Acquire);
                side.seen.lose_result.store(true, Ordering::Release);
                side.seen.gate.release();
                assert!(
                    wait_until(|| side.seen.lost.load(Ordering::Acquire) == 1),
                    "{case}: the loss taken"
                );
                // The game thread built the screen again and showed the
                // result after it, its requests made.
                assert!(
                    wait_until(|| side.rebuilds.shown.load(Ordering::Acquire) > rebuilt),
                    "{case}: the result shown after the rebuild"
                );
                side.seen.until("a result frame after the loss", |d| {
                    d.iter()
                        .skip(from)
                        .any(|d| matches!(d.frame, Frame::Result { quads, .. } if quads > 0))
                });
                assert_eq!(
                    delta(probe),
                    (fading, [swap, swap, 0]),
                    "{case}: the screen built again mid fade-out"
                );
            }
            // The outro over: the command is served.
            side.clock.set(TimeUs(at.0 + 600 * MS));
        }
        // Leaving Result stops all three: once for a retry, and once more
        // by the entry to selection after back.
        let left = if exit == Exit::Retry { 1 } else { 2 };
        assert!(
            wait_until(|| delta(probe).1[2] >= left),
            "{case}: Result left: {:?}",
            delta(probe)
        );
        let swap = u64::from(close && exit != Exit::BuiltIn);
        let mut starts = own;
        starts[2] = swap;
        assert_eq!(
            delta(probe),
            (starts, [left + swap, left + swap, left]),
            "{case}: Result left"
        );
    });
    assert!(ran.ran.is_ok(), "{case}: {:?}", ran.ran);
}

/// C27-1–C27-4 through `App::run` on the player's rig (design.md "State
/// Model", system sounds, Result), per exit, each with and without
/// `resultclose`, `loop_result` on in the cell with it, the outcomes
/// rotated so each appears in four cells: the result's show starts `clear`
/// or `fail` by the own view's lamp, looped as `loop_result` says; a
/// skin's fade-out (a command or the scene time) swaps it for
/// `resultclose` when the set has one and otherwise leaves it; the
/// built-in result plays none; a result frame's device loss mid fade-out
/// starts and stops nothing; leaving stops all three; a retry that
/// withdraws the preparation starts and stops nothing.
// Source: SF-015
#[test]
fn result_sounds_through_a_run() {
    let exits = [
        Exit::Retry,
        Exit::Quit,
        Exit::Scene,
        Exit::BuiltIn,
        Exit::Withdrawn,
        Exit::Lost,
    ];
    let outcomes = [Outcome::Cleared, Outcome::Failed, Outcome::Midway];
    let mut i = 0;
    for exit in exits {
        for close in [false, true] {
            result_cell(outcomes[i % 3], exit, close, close);
            i += 1;
        }
    }
}

/// A chart that declares no `#DIFFICULTY`, its subtitle naming the third
/// keyword step and its one note giving 1 by count, chosen on selection:
/// the library's inferred difficulty (3) is what its play's
/// `chart.difficulty` and its result's chart show, never the attempt's
/// own header (none: 0 on play, none on the result).
// Source: SF-021
#[test]
fn a_chosen_charts_stored_difficulty_reaches_play_and_result() {
    let set = Set::with_result("s.luaskin", Some(result_skin(0)));
    let opts = Opts {
        user_preset: Some(user_preset(true)),
        chart: Some("#TITLE a\n#SUBTITLE [HYPER]\n#BPM 120\n#00111:01\n#00138:01\n"),
        ..Opts::default()
    };
    let seen = Arc::new(Mutex::new((Vec::new(), Vec::new())));
    let out = Arc::clone(&seen);
    let ran = run_with(&set, None, opts, move |side| {
        side.prepared();
        let (chosen, ..) = side.choose(MenuKey::Enter);
        // The decision screen's scene and fade-out over at once.
        side.clock.set(TimeUs(chosen.0 + 3_000 * MS));
        side.to_loading();
        side.seen
            .until("a play frame", |d| d.iter().any(|d| d.frame == Frame::Play));
        side.clock.run();
        side.seen.until("the result's first frame", |d| {
            d.iter()
                .any(|d| matches!(d.frame, Frame::Result { quads, .. } if quads > 0))
        });
        *out.lock().unwrap() = (
            side.seen.play_difficulties.lock().unwrap().clone(),
            side.seen.result_difficulties.lock().unwrap().clone(),
        );
    });
    assert!(ran.ran.is_ok(), "{:?}", ran.ran);
    let (play, result) = seen.lock().unwrap().clone();
    assert!(
        !play.is_empty() && !result.is_empty(),
        "{play:?} {result:?}"
    );
    assert!(play.iter().all(|d| *d == Some(3)), "play: {play:?}");
    assert!(result.iter().all(|d| *d == Some(3)), "result: {result:?}");
}

/// C26-1, C26-2, C26-3 through the whole run, the system sounds armed with
/// a sound set holding `playready` and `playstop`: the chart chosen, the
/// quit key during its play enters Closing, a retry in Closing opens the
/// second READY, and the second play runs to its result. Read on the result,
/// before the run's close: two `playready` and one `playstop` asked, and
/// neither stopped from the first READY on, the retry and the chart's start
/// included. Selection's entry stops every set kind before that, so the
/// stops are counted from the first READY.
/// `tapestry play <chart>` makes the same owner in `rig()` and plays
/// through the same `open_and_play`.
///
/// Each key is placed by what the game published, never by a wait on the
/// wall clock: the quit key once a play frame shows the play playing (so
/// its transport committed), with 70 s of chart left; the retry once
/// Closing asked its sound, with the 90 s of Closing the play skin
/// declares left. The first play's Closing report then shows it ended by
/// the retry, so a retry that landed after Closing ran out (taken by the
/// result's preparation, which also retries) fails the test instead of
/// passing it. The second play, once a frame shows it playing, is moved
/// past its end on the held clock.
// Source: SF-013
#[test]
fn ready_and_closing_sounds_through_a_run() {
    use audio::SystemKind::{Clear, PlayReady, PlayStop};
    use game::Command;

    let fx = crate::system_sounds::tests::Fixture::new();
    for kind in [Clear, PlayReady, PlayStop] {
        fx.sound("sound/A", kind, 48_000);
    }
    let root = fx.root();
    crate::system_sounds::arm(move |setup, _| setup.root = root);
    let set = Set::with_play("s.json", "skin.close = 90000");
    let opts = Opts {
        // Its one note at 70 s (measure 35 at 120 BPM).
        chart: Some("#TITLE a\n#BPM 120\n#03511:01\n#03538:01\n"),
        ..Opts::default()
    };
    let Ran {
        ran,
        ended,
        closings,
        ..
    } = run_with(&set, None, opts, |side| {
        // As the song selection launch sets it: the quit key leaves the
        // play it arrives in.
        side.controls.quit_leaves();
        let probe = &side.probe;
        let until = |what: &str, done: &dyn Fn() -> bool| {
            assert!(wait_until(done), "never {what}");
        };
        let results = || {
            side.seen
                .frames()
                .iter()
                .filter(|d| matches!(d.frame, Frame::Result { .. } | Frame::End))
                .count()
        };
        side.prepared();
        side.press(MenuKey::Enter);
        until("the first READY", &|| probe.system_starts(PlayReady) == 1);
        assert_eq!(probe.system_starts(PlayStop), 0, "a closing sound in READY");
        let stops = |kind| probe.system_stops(kind);
        let before = [stops(PlayReady), stops(PlayStop)];
        until("the first play playing", &|| {
            side.seen.playing.load(Ordering::Acquire) > 0
        });
        side.controls.command(Command::Quit);
        until("Closing's sound", &|| probe.system_starts(PlayStop) == 1);
        until("a frame of Closing", &|| {
            side.seen.closing.load(Ordering::Acquire) > 0
        });
        side.controls.command(Command::Retry);
        until("the retry's READY", &|| probe.system_starts(PlayReady) == 2);
        assert_eq!(results(), 0, "a result showed before the retry");
        let played = side.seen.playing.load(Ordering::Acquire);
        until("the second play playing", &|| {
            side.seen.playing.load(Ordering::Acquire) > played
        });
        // Past the chart's end and its five-second hold.
        let now = side.hold_clock();
        side.clock.set(TimeUs(now.0 + 90_000 * MS));
        side.clock.run();
        until("the second play's result", &|| results() > 0);
        assert_eq!(probe.system_starts(PlayReady), 2);
        assert_eq!(probe.system_starts(PlayStop), 1);
        assert_eq!(stops(PlayReady) - before[0], 0, "the ready sound stopped");
        assert_eq!(stops(PlayStop) - before[1], 0, "the closing sound stopped");
    });
    assert!(ran.is_ok(), "{ran:?}");
    assert_eq!(
        ended,
        [
            game::PlayEnd::Aborted(game::AbortCause::Quit),
            game::PlayEnd::Completed
        ]
    );
    // The retry ended the first play's Closing; the second play had none.
    assert_eq!(
        closings
            .iter()
            .map(|c| c.map(|c| c.end))
            .collect::<Vec<_>>(),
        [Some(game::ClosingEnd::Retry), None],
        "the retry did not land in Closing"
    );
}

#[track_caller]
fn play_to_the_result(side: &Side<'_>, played: u64) {
    assert!(
        wait_until(|| side.seen.playing.load(Ordering::Acquire) > played),
        "never played: last frames {:?}",
        side.seen.frames().iter().rev().take(6).collect::<Vec<_>>()
    );
    let from = side.seen.frames().len();
    let now = side.hold_clock();
    side.clock.set(TimeUs(now.0 + 60_000 * MS));
    side.clock.run();
    assert!(
        wait_until(|| first(&side.seen.frames(), from, |f| {
            matches!(f, Frame::Result { .. } | Frame::End)
        })
        .is_some()),
        "never reached the result"
    );
}

#[track_caller]
fn press_until(side: &Side<'_>, key: MenuKey, what: &str, done: impl Fn() -> bool) {
    let start = Instant::now();
    while !done() {
        assert!(start.elapsed() < Duration::from_secs(120), "never {what}");
        side.press(key);
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[track_caller]
fn play_back_slot_one(side: &Side<'_>) {
    let sent = (side.decisions_sent)();
    press_until(
        side,
        MenuKey::Replay(game::ReplaySlot::ALL[0]),
        "chose the replay",
        || (side.decisions_sent)() > sent,
    );
}

#[track_caller]
fn played_from_the_decision_skin(frames: &[Drawn], from: usize) {
    let decision = first(frames, from, |f| matches!(f, Frame::Decision { .. }))
        .expect("the decision skin drew");
    let loading = first(frames, decision, |f| *f == Frame::Loading).expect("loading drew");
    let play = first(frames, loading, |f| *f == Frame::Play).expect("the playback drew");
    first(frames, play, |f| {
        matches!(f, Frame::Result { .. } | Frame::End)
    })
    .expect("the playback's result drew");
}

#[test]
fn a_replay_slot_plays_back_through_the_decision_skin() {
    use game::{Command, ReplaySlot};
    let [one, ..] = ReplaySlot::ALL;
    let set = Set::new("s.json");
    let opts = Opts {
        saved: true,
        replays: Some(None),
        ..Opts::default()
    };
    let after = run_with(&set, None, opts, |side| {
        side.controls.quit_leaves();
        side.prepared();
        side.press(MenuKey::Enter);
        play_to_the_result(side, 0);
        press_until(side, MenuKey::Digit(one), "saved slot 1", || {
            side.slot_held(one)
        });
        let played = side.seen.playing.load(Ordering::Acquire);
        let from = side.seen.frames().len();
        side.controls.command(Command::Quit);
        assert!(
            wait_until(|| first(&side.seen.frames(), from, |f| {
                matches!(f, Frame::Selection { .. })
            })
            .is_some()),
            "never back on the select screen"
        );
        play_back_slot_one(side);
        play_to_the_result(side, played);
    });
    assert!(after.ran.is_ok(), "{:?}", after.ran);
    assert_eq!(
        after.ended,
        [game::PlayEnd::Completed, game::PlayEnd::Completed]
    );
    assert_eq!(after.measured.len(), 1, "the playback saved a record");
    let first_result = first(&after.frames, 0, |f| {
        matches!(f, Frame::Result { .. } | Frame::End)
    })
    .unwrap();
    let back = first(&after.frames, first_result, |f| {
        matches!(f, Frame::Selection { .. })
    })
    .expect("back on the select screen");
    played_from_the_decision_skin(&after.frames, back);

    let bytes = after.slot_one.expect("slot 1 saved");
    let record = replay::decode(&bytes, &replay::DecodeLimits::STANDARD).unwrap();
    let recorded = replay::verify::check_record(&record).unwrap();
    let current = user_preset(true);
    let displayed = game::PlayerSettings::default().displayed_gauge;
    let expected = crate::play::loading_gauge(&recorded, displayed);
    assert_ne!(
        expected,
        crate::play::loading_gauge(&current, displayed),
        "the presets' gauges differ"
    );
    let opts = Opts {
        replays: Some(Some(bytes)),
        user_preset: Some(current),
        lane_option: Some(game::LaneOptionSetting::Mirror),
        ..Opts::default()
    };
    let at_start = run_with(&set, None, opts, |side| {
        side.prepared();
        play_back_slot_one(side);
        play_to_the_result(side, 0);
    });
    assert!(at_start.ran.is_ok(), "{:?}", at_start.ran);
    assert_eq!(at_start.ended, [game::PlayEnd::Completed]);
    played_from_the_decision_skin(&at_start.frames, 0);
    assert!(!at_start.loading_shown.is_empty());
    assert!(
        at_start
            .loading_shown
            .iter()
            .all(|&shown| shown == (0, expected)),
        "the loading state not the record's: {:?}",
        at_start.loading_shown
    );
}
