//! The decision screen on the render thread (design.md "Play Lifecycle",
//! the decision screen): the labels' preparation for the chart under the
//! cursor, driven at frame boundaries on WARP; the skin drawn from the
//! pinned slot, through a screen built again, an attempt's preparation and
//! a later mode; the takeover for the active lifetime only; and the kind
//! disabled for the run on a refusal. The game's side (its pin, its
//! lifetime) is played by the test through the label book.

use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::Duration;

use bms_model::{ChartBuilder, TimeSource, TimeUs};
use game::Preparation;
use render::{FrameInput, FrameTiming, LabelBook, LabelState, RenderError, SkinBundle, lock};
use skin_model::{
    ChartLabels, DecisionTiming, RowKey, RowKind, RowScore, RowView, ScreenKind, SelectedChart,
    SelectionView,
};
use tempfile::TempDir;

use super::super::{Extent, MakeScreen, RenderLink, Screen};
use super::{one_line, preset_attempt, wait_until};
use crate::decision_side::{
    Boundary, DecisionDrawn, DecisionSide, Rebuilt, ShownDecision, Want, decision_build,
    decision_frame_of, labels_revision, update_want,
};
use crate::menu_screen::MenuScreen;
use crate::render_outline::{Value, decision_bundle_in, decision_folder, default_font, text, ttf};
use crate::selection_skin::{SelectionEvents, SelectionUpdate, StripText};

const TARGET: [u32; 2] = [1_920, 1_080];
/// The title's box, y down: 18 pixels tall.
const TITLE: [i32; 4] = [100, 100, 1_200, 18];

/// The band the animated fixture's moving text crosses, `[x, y, w, h]` in
/// canvas pixels, y down: at x 100 at the screen's start, at x 1 500
/// 4 000 ms later.
const ANIMATED: [i32; 4] = [100, 600, 300, 18];

/// A decision skin with the title (ref 10) and the artist (ref 16) in a
/// generated Latin face, at em 18.
fn skin_dir() -> TempDir {
    decision_folder(
        &[(
            "ttf.ttf",
            crate::font_support::build(&crate::font_support::latin("Skin")),
        )],
        &[ttf()],
        &[
            text("f", 18, Value::Ref(10), TITLE),
            text("f", 18, Value::Ref(16), [100, 600, 1_200, 18]),
        ],
    )
}

/// [`skin_dir`] whose artist line moves: its destination runs from x 100
/// to x 1 500 over the screen timer's first 4 000 ms, in [`ANIMATED`]'s
/// band, so each frame draws it elsewhere while the screen stays one.
fn animated_skin_dir() -> TempDir {
    let dir = decision_folder(
        &[(
            "ttf.ttf",
            crate::font_support::build(&crate::font_support::latin("Skin")),
        )],
        &[ttf()],
        &[
            text("f", 18, Value::Ref(10), TITLE),
            text("f", 18, Value::Ref(16), ANIMATED),
        ],
    );
    let path = dir.path().join("s.json");
    let json = std::fs::read_to_string(&path).unwrap();
    let [x, y, w, h] = ANIMATED;
    let y = 1_080 - y - h;
    let fixed = format!(r#"{{"id": "t1", "dst": [{{"x": {x}, "y": {y}, "w": {w}, "h": {h}}}]}}"#);
    let moving = format!(
        r#"{{"id": "t1", "dst": [{{"time": 0, "x": {x}, "y": {y}, "w": {w}, "h": {h}}},
            {{"time": 4000, "x": 1500, "y": {y}, "w": {w}, "h": {h}}}]}}"#
    );
    assert_eq!(json.matches(&fixed).count(), 1, "{json}");
    std::fs::write(&path, json.replace(&fixed, &moving)).unwrap();
    dir
}

/// The labels of a chart titled `title`, its artist `AB`.
fn labels(title: &str) -> ChartLabels {
    ChartLabels {
        title: title.to_owned(),
        artist: "AB".to_owned(),
        ..ChartLabels::default()
    }
}

/// The selection view with the cursor on `chart`, titled `title`.
fn view_on(chart: &str, title: &str) -> SelectionView {
    let l = labels(title);
    SelectionView {
        rows: vec![RowView {
            index: Some(0),
            key: RowKey::Chart(chart.into()),
            kind: RowKind::Chart,
            title: l.title.clone(),
            subtitle: String::new(),
            artist: l.artist.clone(),
            level: String::new(),
            level_value: 0,
            difficulty: None,
            score: RowScore::Unplayed,
            features: None,
            random: false,
        }],
        cursor: Some(0),
        selected: Some(SelectedChart {
            labels: l,
            summary: None,
            random: false,
            max_ex: None,
            score: RowScore::Unplayed,
            judge_class: None,
            bga: false,
            text: false,
            stop: false,
            clears: 0,
            best: None,
            info: None,
            graphs: None,
            replays: [false; 4],
        }),
        ..SelectionView::default()
    }
}

/// The preparation asked for `chart` titled `title`.
fn want(chart: &str, title: &str) -> Option<Want> {
    let mut w = None;
    update_want(&mut w, &view_on(chart, title));
    w
}

/// Whether a slot of `book` is ready with `chart` titled `title`.
fn ready(book: &LabelBook, chart: &str, title: &str) -> bool {
    let revision = labels_revision(&labels(title));
    (0..render::LABEL_SLOTS).any(|i| {
        matches!(book.state(i), Some(LabelState::Ready { key, .. })
            if key.chart == Path::new(chart) && key.revision == revision)
    })
}

/// The pinned slot of `book`, its generation and its timing.
fn pinned(book: &LabelBook) -> Option<(usize, u64, DecisionTiming)> {
    (0..render::LABEL_SLOTS).find_map(|i| match book.state(i) {
        Some(LabelState::Pinned {
            generation, timing, ..
        }) => Some((i, *generation, *timing)),
        _ => None,
    })
}

/// One frame as a [`Recorder`] drew it.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Drew {
    /// A decision skin's frame: its device, its frame time and its
    /// `screen` timer's start.
    Skin {
        device: u64,
        now: TimeUs,
        screen: Option<TimeUs>,
    },
    /// A page: its device, its first line and whether its layout was
    /// prepared again (`changed`).
    Page {
        device: u64,
        line: String,
        changed: bool,
    },
}

/// Where a [`Recorder`]'s row plan meets the test ([`Seen::rows`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum RowsGate {
    #[default]
    Open,
    /// The next row plan asked waits here for the test, then is refused.
    Armed,
    /// The render thread waits in its row plan until the test opens the
    /// gate.
    Held,
}

/// One tracked skin frame: its time, its `screen` timer's start, and the
/// leftmost lit column in [`ANIMATED`]'s band.
type Tracked = (TimeUs, Option<TimeUs>, Option<u32>);

/// What the test sets and reads of the [`Recorder`]s a render thread
/// builds, their devices numbered from 1.
#[derive(Default)]
struct Seen {
    builds: AtomicU64,
    /// Frames fail as a lost surface while set.
    fail: AtomicBool,
    /// The next decision frame is refused by the renderer.
    refuse_frame: AtomicBool,
    /// The first decision frame drawn at or past this time is refused by
    /// the renderer.
    refuse_from: Mutex<Option<TimeUs>>,
    /// The next settling of the labels fails as a poll fails.
    fail_settle: AtomicBool,
    /// A filling slot's settling is refused, as a refused write is, while
    /// set.
    refuse_settle: AtomicBool,
    /// The decision kind's restore is refused on a healthy device while
    /// set.
    refuse_restore: AtomicBool,
    /// The next pinned labels' restore fails as a lost device.
    fail_label_restore: AtomicBool,
    /// The result kind's restore fails as a lost device while set.
    fail_result_restore: AtomicBool,
    /// This many chart loads fail as a lost surface.
    lose_loads: AtomicU32,
    /// The decision installation's removals.
    removed: AtomicU32,
    /// The next skin frame's lit pixels in the title's box are noted.
    probe: AtomicBool,
    /// While set, each submitted skin frame is read back and its moving
    /// text's place noted in `tracked`.
    track: AtomicBool,
    /// Each tracked skin frame.
    tracked: Mutex<Vec<Tracked>>,
    /// A filling slot whose writes were all submitted is not settled
    /// while set, as if their completion had not come.
    hold_settle: AtomicBool,
    /// The settlings `hold_settle` skipped.
    skipped_settles: AtomicU32,
    /// Each skin frame's time and its input and fade-out timers' starts.
    timers: Mutex<Vec<FrameTimers>>,
    lit: Mutex<Vec<(u64, usize)>>,
    drew: Mutex<Vec<Drew>>,
    /// Signaled, under `drew`'s lock, at each frame noted and each
    /// removal.
    moved: Condvar,
    /// The row plan's meeting point, signaled through `rows_moved`.
    rows: Mutex<RowsGate>,
    rows_moved: Condvar,
    /// Each loading text asked: its lifetime and the staging's request it
    /// is for; noted only while the vector has room (a test reserves it).
    texts: Mutex<Vec<(u64, Option<u64>)>>,
    /// Each loading frame drawn from a play staging: its lifetime and
    /// whether the chart-text fixture's title drew there
    /// ([`crate::render_decl::TITLE`]).
    staged: Mutex<Vec<(u64, bool)>>,
}

/// A skin frame's time and its input and fade-out timers' starts.
type FrameTimers = (TimeUs, Option<TimeUs>, Option<TimeUs>);

impl Seen {
    fn skins(&self, from: usize) -> usize {
        self.drew
            .lock()
            .unwrap()
            .iter()
            .skip(from)
            .filter(|d| matches!(d, Drew::Skin { .. }))
            .count()
    }

    /// The pages drawn after the `from`th frame whose layout was prepared
    /// again.
    fn relaid(&self, from: usize) -> usize {
        self.drew
            .lock()
            .unwrap()
            .iter()
            .skip(from)
            .filter(|d| matches!(d, Drew::Page { changed: true, .. }))
            .count()
    }

    fn pages(&self, from: usize, line: &str) -> usize {
        self.drew
            .lock()
            .unwrap()
            .iter()
            .skip(from)
            .filter(|d| matches!(d, Drew::Page { line: l, .. } if l == line))
            .count()
    }

    fn len(&self) -> usize {
        self.drew.lock().unwrap().len()
    }

    /// `frame` noted, the waiters told.
    fn note(&self, frame: Drew) {
        self.drew.lock().unwrap().push(frame);
        self.moved.notify_all();
    }

    /// The frames once `done` holds (checked at each frame noted and each
    /// removal), or after 60 s, the bound [`wait_until`]'s is.
    fn wait_for(&self, done: impl Fn(&[Drew]) -> bool) -> MutexGuard<'_, Vec<Drew>> {
        let drew = self.drew.lock().unwrap();
        self.moved
            .wait_timeout_while(drew, Duration::from_secs(60), |d| !done(d))
            .unwrap()
            .0
    }

    /// Waits until the render thread is held in its row plan; whether it
    /// was within 60 s.
    fn held_in_rows(&self) -> bool {
        let gate = self.rows.lock().unwrap();
        let (gate, _) = self
            .rows_moved
            .wait_timeout_while(gate, Duration::from_secs(60), |g| *g != RowsGate::Held)
            .unwrap();
        *gate == RowsGate::Held
    }

    /// Lets the row plan held go, refused.
    fn open_rows(&self) {
        *self.rows.lock().unwrap() = RowsGate::Open;
        self.rows_moved.notify_all();
    }
}

/// A real menu screen on WARP that notes each frame ([`Drew`]) and fails
/// or refuses what [`Seen`] says.
struct Recorder {
    menu: MenuScreen,
    device: u64,
    seen: Arc<Seen>,
}

impl Screen for Recorder {
    fn load(
        &mut self,
        chart: &bms_model::Chart,
        section: Option<&eval::Section>,
    ) -> Result<(), RenderError> {
        if self
            .seen
            .lose_loads
            .try_update(Ordering::AcqRel, Ordering::Acquire, |n| n.checked_sub(1))
            .is_ok()
        {
            return Err(RenderError::SurfaceLost);
        }
        self.menu.load(chart, section)
    }
    fn prepare_attempt(
        &mut self,
        a: &render::AttemptInput<'_>,
        skin: Option<&Arc<SkinBundle>>,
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
        self.menu.commit(token)
    }
    fn discard(&mut self) {
        self.menu.discard();
    }
    fn discard_token(&mut self, token: render::PreparedToken) {
        self.menu.discard_token(token);
    }
    fn staged_any(&self) -> Option<render::PreparedToken> {
        self.menu.staged_any()
    }
    fn staged_drawable(&self) -> Option<render::PreparedToken> {
        self.menu.staged_drawable()
    }
    fn loading_staged(
        &mut self,
        page: &crate::menu_screen::MenuPage,
        update: Option<&crate::loading_state::LoadingUpdate>,
        changed: bool,
        frame: &render::LoadingFrame<'_>,
        token: render::PreparedToken,
    ) -> Result<Result<FrameTiming, skin_model::BuildError>, RenderError> {
        let drawn = self
            .menu
            .loading_staged(page, update, changed, frame, token)?;
        if drawn.as_ref().is_ok_and(FrameTiming::presented)
            && let Some((w, _, pixels)) = self.menu.read_back()
        {
            let [x, y, bw, bh] = crate::render_decl::TITLE;
            let centre = (
                u32::try_from(x + bw / 2).unwrap(),
                u32::try_from(y + bh / 2).unwrap(),
            );
            let title = crate::render_common::rgb_at(&pixels, w, centre) == [255, 0, 0];
            self.seen
                .staged
                .lock()
                .unwrap()
                .push((frame.lifetime, title));
        }
        Ok(drawn)
    }
    fn stage_early(
        &mut self,
        bundle: &Arc<SkinBundle>,
        request: u64,
    ) -> Result<Option<render::PreparedToken>, RenderError> {
        self.menu.stage_early(bundle, request)
    }
    fn early_room(&self, bundle: &Arc<SkinBundle>) -> render::EarlyRoom {
        self.menu.early_room(bundle)
    }
    fn loading_text(
        &mut self,
        lifetime: u64,
        revision: u64,
        chart: &Arc<crate::loading_text::ChosenChart>,
        on: Option<render::PreparedToken>,
    ) {
        {
            let mut texts = self.seen.texts.lock().unwrap();
            if texts.len() < texts.capacity() {
                texts.push((lifetime, on.map(|t| t.request)));
            }
        }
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
        if kind == ScreenKind::Decision && self.seen.refuse_restore.load(Ordering::Acquire) {
            return Err(RenderError::Skin(render::SkinError {
                reason: "refused for the test".to_owned(),
            }));
        }
        if kind == ScreenKind::Result && self.seen.fail_result_restore.load(Ordering::Acquire) {
            return Err(RenderError::DeviceLost);
        }
        self.menu.restore(kind, installation)
    }
    fn remove(&mut self, kind: ScreenKind) {
        if kind == ScreenKind::Decision {
            let _drew = self.seen.drew.lock().unwrap();
            self.seen.removed.fetch_add(1, Ordering::AcqRel);
            self.seen.moved.notify_all();
        }
        self.menu.remove(kind);
    }
    fn decision_rows(&self) -> Option<Result<render::RowPlan, RenderError>> {
        let mut gate = self.seen.rows.lock().unwrap();
        if *gate == RowsGate::Armed {
            *gate = RowsGate::Held;
            self.seen.rows_moved.notify_all();
            // Bounded, so a test failing while it holds the gate never
            // strands the render thread.
            drop(
                self.seen
                    .rows_moved
                    .wait_timeout_while(gate, Duration::from_secs(60), |g| *g == RowsGate::Held)
                    .unwrap(),
            );
            return Some(Err(RenderError::LabelRegion { needed: 1, band: 0 }));
        }
        drop(gate);
        self.menu.decision_rows()
    }
    fn write_decision_labels(&mut self, store: &mut render::LabelStore) -> render::FillStep {
        self.menu.write_decision_labels(store)
    }
    fn settle_decision_labels(
        &mut self,
        store: &mut render::LabelStore,
    ) -> Result<render::Settled, RenderError> {
        if self.seen.refuse_settle.load(Ordering::Acquire) && store.filling().is_some() {
            return Err(RenderError::LabelRegion { needed: 1, band: 0 });
        }
        if self.seen.hold_settle.load(Ordering::Acquire)
            && store.progress().is_some_and(|p| p.complete)
        {
            self.seen.skipped_settles.fetch_add(1, Ordering::AcqRel);
            return Ok(render::Settled::Pending);
        }
        if self.seen.fail_settle.swap(false, Ordering::AcqRel) {
            self.menu.decision_fault(true);
        }
        self.menu.settle_decision_labels(store)
    }
    fn restore_decision_labels(
        &mut self,
        store: &mut render::LabelStore,
        slot: usize,
        staged: render::StagedLabels,
    ) -> Result<(), RenderError> {
        if self.seen.fail_label_restore.swap(false, Ordering::AcqRel) {
            return Err(RenderError::DeviceLost);
        }
        self.menu.restore_decision_labels(store, slot, staged)
    }
    fn watch_completion(&self) -> Arc<AtomicBool> {
        self.menu.watch_completion()
    }
    fn device_lost(&self) -> bool {
        self.menu.device_lost()
    }
    fn allocate_in_next_decision(&mut self, refuse: bool) {
        self.menu.allocate_in_next_decision(refuse);
    }
    fn build_decision(
        &mut self,
        dec: &mut skin_model::DecisionScreen,
        labels: skin_model::DecisionLabels<'_>,
        frame: &skin_model::DecisionFrame<'_>,
    ) -> Result<(), skin_model::BuildError> {
        let due = self
            .seen
            .refuse_from
            .lock()
            .unwrap()
            .take_if(|at| frame.now >= *at)
            .is_some();
        if self.seen.refuse_frame.swap(false, Ordering::AcqRel) || due {
            self.menu.decision_fault(false);
        }
        self.menu.build_decision(dec, labels, frame)?;
        self.seen.timers.lock().unwrap().push((
            frame.now,
            frame.timers.input,
            frame.timers.fadeout,
        ));
        self.seen.note(Drew::Skin {
            device: self.device,
            now: frame.now,
            screen: frame.timers.screen,
        });
        Ok(())
    }
    fn submit_decision(&mut self) -> Result<FrameTiming, RenderError> {
        if self.seen.fail.load(Ordering::Acquire) {
            return Err(RenderError::SurfaceLost);
        }
        let timing = self.menu.submit_decision()?;
        if self.seen.probe.swap(false, Ordering::AcqRel)
            && let Some((w, _, pixels)) = self.menu.read_back()
        {
            let [x, y, bw, bh] = TITLE.map(|v| u32::try_from(v).unwrap());
            let lit = (y..y + bh)
                .flat_map(|py| (x..x + bw).map(move |px| (px, py)))
                .filter(|&p| crate::render_common::rgb_at(&pixels, w, p)[0] > 128)
                .count();
            self.seen.lit.lock().unwrap().push((self.device, lit));
        }
        if self.seen.track.load(Ordering::Acquire)
            && let Some((w, _, pixels)) = self.menu.read_back()
        {
            let [_, y, _, bh] = ANIMATED.map(|v| u32::try_from(v).unwrap());
            let left = (0..w).find(|&px| {
                (y..y + bh).any(|py| crate::render_common::rgb_at(&pixels, w, (px, py))[0] > 128)
            });
            let (now, screen) = match self.seen.drew.lock().unwrap().last() {
                Some(Drew::Skin { now, screen, .. }) => (*now, *screen),
                _ => (TimeUs(-1), None),
            };
            self.seen.tracked.lock().unwrap().push((now, screen, left));
        }
        Ok(timing)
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
        if self.seen.fail.load(Ordering::Acquire) {
            return Err(RenderError::SurfaceLost);
        }
        let line = page
            .lines
            .first()
            .map_or_else(String::new, |l| l.text.clone());
        self.seen.note(Drew::Page {
            device: self.device,
            line,
            changed,
        });
        self.menu.menu(page, changed)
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
    fn read_back(&self) -> Option<(u32, u32, Vec<u8>)> {
        self.menu.read_back()
    }
}

/// A render thread on [`Recorder`]s with the decision skin of `dir`
/// committed, holding WARP's turn.
/// What the render thread reported of the decision screens.
#[derive(Default)]
pub(super) struct Decided {
    pub(super) records: Mutex<Vec<crate::measure::DecisionRecord>>,
    pub(super) stamps: Mutex<Vec<(u64, crate::measure::DecisionDrawnAs)>>,
}

/// The frame sink noting [`Decided`].
pub(super) struct DecidedSink(pub(super) Arc<Decided>);

impl crate::render_side::FrameSink for DecidedSink {
    fn frame(&mut self, _: &dyn Screen, drawn: &crate::measure::Drawn<'_>) {
        if let Some(stamp) = drawn.decision.filter(|_| drawn.timing.presented()) {
            self.0
                .stamps
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push(stamp);
        }
    }

    fn decision_left(&mut self, record: &crate::measure::DecisionRecord) {
        self.0
            .records
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(*record);
    }
}

/// The rig's frame sink: the decision screens' records, and a scenario's
/// captures when it has some.
pub(super) struct RigSink {
    pub(super) decided: DecidedSink,
    pub(super) frames: Option<crate::dev::scenario::ScenarioFrames>,
}

impl crate::render_side::FrameSink for RigSink {
    fn frame(&mut self, screen: &dyn Screen, drawn: &crate::measure::Drawn<'_>) {
        self.decided.frame(screen, drawn);
        if let Some(f) = &mut self.frames {
            f.frame(screen, drawn);
        }
    }

    fn finish(&mut self) {
        if let Some(f) = &mut self.frames {
            f.finish();
        }
    }

    /// Settles the scenario's captures before publishing the record, so a
    /// test that sees the record sees the settlement too.
    fn decision_left(&mut self, record: &crate::measure::DecisionRecord) {
        if let Some(f) = &mut self.frames {
            f.decision_left(record);
        }
        self.decided.decision_left(record);
    }

    fn play_ended(&mut self, at: bms_model::TimeUs) {
        if let Some(f) = &mut self.frames {
            f.play_ended(at);
        }
    }

    fn result_taken(&mut self, at: bms_model::TimeUs) {
        if let Some(f) = &mut self.frames {
            f.result_taken(at);
        }
    }
}

impl Decided {
    /// The decision screens left so far.
    pub(super) fn records(&self) -> Vec<crate::measure::DecisionRecord> {
        self.records
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// The presented frames' stamps of lifetime `lifetime` so far.
    pub(super) fn stamps_of(&self, lifetime: u64) -> Vec<crate::measure::DecisionDrawnAs> {
        self.stamps
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .filter(|(l, _)| *l == lifetime)
            .map(|&(_, s)| s)
            .collect()
    }
}

struct Rig {
    link: RenderLink,
    seen: Arc<Seen>,
    /// The decision screens the render thread left, and its frames'
    /// stamps.
    decided: Arc<Decided>,
    book: Arc<Mutex<LabelBook>>,
    extent: Arc<Extent>,
    _turn: crate::warp_turn::Turn,
}

/// The rigs' offscreen frames wait for the frame before them on WARP
/// until it is done, never the renderer's 100 ms: the tests count the
/// frames that reached the target, and past that wait a frame is skipped
/// (`presented` false), which a loaded machine slowing the software
/// adapter would decide.
const FRAME_WAIT: Option<Duration> = None;

impl Rig {
    fn new(dir: &TempDir) -> Self {
        Self::sized(dir, TARGET)
    }

    /// [`new`](Self::new) whose screens are made at `size`, as the
    /// production factory makes them at the window's first size.
    fn sized(dir: &TempDir, size: [u32; 2]) -> Self {
        Self::at(dir, size, input::QpcClock::start())
    }

    /// [`new`](Self::new) on `clock`.
    fn on(dir: &TempDir, clock: input::QpcClock) -> Self {
        Self::at(dir, TARGET, clock)
    }

    /// [`sized`](Self::sized) on `clock`.
    fn at(dir: &TempDir, size: [u32; 2], clock: input::QpcClock) -> Self {
        let rig = Self::bare_at(crate::warp_turn::take(), size, clock);
        rig.install(dir, size);
        rig
    }

    /// The decision skin of `dir` committed, made at `size`.
    fn install(&self, dir: &TempDir, size: [u32; 2]) {
        let bundle = {
            let probe = crate::render_common::offscreen(size[0], size[1]);
            decision_bundle_in(&probe, dir.path(), &default_font())
        };
        let answer = self.link.select(ScreenKind::Decision, Some(bundle)).wait();
        assert_eq!(answer.unwrap(), Preparation::Ready);
    }

    /// [`new`](Self::new), its frames recorded into `transitions` by a
    /// scenario's frame sink with no capture.
    fn recording(dir: &TempDir, transitions: &crate::dev::transitions::Transitions) -> Self {
        let frames = crate::dev::scenario::ScenarioFrames::recording(
            crate::dev::scenario::Captures::of(Vec::new()),
            transitions.clone(),
        );
        let rig = Self::bare_with(
            crate::warp_turn::take(),
            TARGET,
            input::QpcClock::start(),
            Some(frames),
        );
        rig.install(dir, TARGET);
        rig
    }

    /// [`on`](Self::on), its frames also given to `captures`' frame sink.
    fn capturing(
        dir: &TempDir,
        clock: input::QpcClock,
        captures: &crate::dev::scenario::Captures,
    ) -> Self {
        let frames = crate::dev::scenario::ScenarioFrames::new(captures.clone());
        let rig = Self::bare_with(crate::warp_turn::take(), TARGET, clock, Some(frames));
        rig.install(dir, TARGET);
        rig
    }

    /// A render thread on [`Recorder`]s on `clock`, nothing committed,
    /// holding `turn`, WARP's turn the caller took (before
    /// `crate::imports::tests::serial` when it takes both).
    fn bare(turn: crate::warp_turn::Turn, clock: input::QpcClock) -> Self {
        Self::bare_at(turn, TARGET, clock)
    }

    /// [`bare`](Self::bare) whose screens are made at `size`.
    fn bare_at(turn: crate::warp_turn::Turn, size: [u32; 2], clock: input::QpcClock) -> Self {
        Self::bare_with(turn, size, clock, None)
    }

    /// [`bare_at`](Self::bare_at), its frames also given to `frames`.
    fn bare_with(
        turn: crate::warp_turn::Turn,
        size: [u32; 2],
        clock: input::QpcClock,
        frames: Option<crate::dev::scenario::ScenarioFrames>,
    ) -> Self {
        let seen = Arc::new(Seen::default());
        let s = Arc::clone(&seen);
        let make: MakeScreen = Box::new(move |_| {
            let mut r = render::Renderer::new(
                render::Target::Offscreen {
                    width: size[0],
                    height: size[1],
                },
                render::AdapterChoice::Warp,
            )?;
            r.set_offscreen_frame_wait(FRAME_WAIT);
            let device = s.builds.fetch_add(1, Ordering::AcqRel) + 1;
            Ok(Box::new(Recorder {
                menu: MenuScreen::new(r, Some(render::text::Fonts::runtime()?)),
                device,
                seen: Arc::clone(&s),
            }) as Box<dyn Screen>)
        });
        let decided = Arc::new(Decided::default());
        let link = super::spawn_on_with(
            make,
            clock,
            Box::new(RigSink {
                decided: DecidedSink(Arc::clone(&decided)),
                frames,
            }),
        );
        let extent = Arc::new(Extent::default());
        link.follow(&extent);
        let book = link.label_book();
        Self {
            link,
            seen,
            decided,
            book,
            extent,
            _turn: turn,
        }
    }

    /// Update `revision` of selection lifetime 1, its cursor on `chart`
    /// titled `title`.
    fn cursor(&self, revision: u64, chart: &str, title: &str) {
        self.link.enter_selection(1);
        self.link.show_selection(SelectionUpdate {
            lifetime: 1,
            revision,
            list_revision: 1,
            page: one_line("select"),
            view: view_on(chart, title),
            labels: crate::select::labels(game::ScoreTarget::Max),
            strip: StripText::default(),
            events: SelectionEvents::default(),
            settings: None,
            cursor_chart: crate::chart_currency::CursorChart::Pending,
            prefetched: None,
        });
    }

    /// The cursor on `chart` until its labels are ready.
    fn prepared(&self, chart: &str, title: &str) {
        self.cursor(1, chart, title);
        assert!(
            wait_until(|| ready(&lock(&self.book), chart, title)),
            "{chart} never ready: {:?}",
            lock(&self.book)
        );
    }

    /// The game's choice of `chart` titled `title` under `lifetime`: its
    /// ready slot pinned and the skinned screen shown, chosen now.
    fn choose(&self, chart: &str, title: &str, lifetime: u64) -> ShownDecision {
        let revision = labels_revision(&labels(title));
        let (slot, generation, timing) = lock(&self.book)
            .pin(Path::new(chart), revision, lifetime)
            .expect("a ready slot pinned");
        let shown = ShownDecision {
            lifetime,
            origin: self.link.clock.now(),
            timing,
            slot: Some((slot, generation)),
            built_in: None,
        };
        self.link.leave_selection();
        self.link.show_decision(one_line("page"), Some(shown));
        shown
    }

    /// Waits for `n` skin frames after the `from`th frame.
    fn skin_frames(&self, from: usize, n: usize) {
        assert!(
            wait_until(|| self.seen.skins(from) >= n),
            "{:?}",
            self.seen
                .drew
                .lock()
                .unwrap()
                .iter()
                .rev()
                .take(5)
                .collect::<Vec<_>>()
        );
    }

    /// The pinned skin drawn: `chart`'s labels prepared, chosen under
    /// lifetime 5, three skin frames drawn.
    fn drawing(&self, chart: &str, title: &str) -> ShownDecision {
        self.prepared(chart, title);
        let shown = self.choose(chart, title, 5);
        self.skin_frames(0, 3);
        shown
    }

    /// The screen lost on its next frame and built again, as the flow
    /// does.
    fn rebuild(&self) -> Result<(), crate::render_side::ScreenError> {
        self.seen.fail.store(true, Ordering::Release);
        assert!(wait_until(|| self.link.failed()));
        self.seen.fail.store(false, Ordering::Release);
        self.link.prepare()
    }

    /// The rebuilds the label book has seen.
    fn epoch(&self) -> u64 {
        lock(&self.book).current().1
    }

    /// Another preparation refused while the pinned skin draws: a resize
    /// re-prepares the pinned chart at the new target, its settling
    /// refused.
    fn refuse_another(&self) {
        self.seen.refuse_settle.store(true, Ordering::Release);
        self.extent.publish(1_280, 720);
        assert!(wait_until(|| self.link.take_decision_refusal().is_some()));
    }
}

/// C4: a skinned frame's timers run from the choice (7,000 ms), not from
/// the frame's time: `screen` at the choice throughout, the fade-out from
/// 2,500 ms after it, the input timer from 500 ms.
#[test]
fn decision_frame_timers_at_0_2499_2500_2999() {
    let origin = TimeUs(7_000_000);
    let shown = ShownDecision {
        lifetime: 1,
        origin,
        timing: DecisionTiming {
            scene: TimeUs(2_500_000),
            fadeout: TimeUs(500_000),
            input: TimeUs(500_000),
        },
        slot: Some((0, 1)),
        built_in: None,
    };
    let at = |ms: i64| TimeUs(origin.0 + ms * 1_000);
    for (ms, fadeout) in [
        (0, None),
        (2_499, None),
        (2_500, Some(at(2_500))),
        (2_999, Some(at(2_500))),
    ] {
        let f = decision_frame_of(&shown, at(ms), TARGET);
        assert_eq!(f.now, at(ms));
        assert_eq!(f.timers.screen, Some(origin), "{ms} ms");
        assert_eq!(f.timers.fadeout, fadeout, "{ms} ms");
        assert_eq!(f.timers.input, (ms >= 500).then_some(at(500)), "{ms} ms");
    }
}

thread_local! {
    /// The completions a holding [`Direct`] made on this thread.
    static HELD: std::cell::RefCell<Vec<Arc<AtomicBool>>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

/// Fires every completion a holding [`Direct`] made on this thread.
fn fire_held() {
    HELD.with(|h| {
        for f in h.borrow_mut().drain(..) {
            f.store(true, Ordering::Release);
        }
    });
}

/// A screen of the test thread over a real renderer on WARP with the
/// decision skin committed, whose completions the test fires itself
/// ([`fire_held`]) while `hold` is set.
struct Direct {
    menu: MenuScreen,
    hold: bool,
    /// While set, a filling slot's settling finds its writes pending.
    hold_settle: bool,
}

impl Screen for Direct {
    fn load(
        &mut self,
        chart: &bms_model::Chart,
        section: Option<&eval::Section>,
    ) -> Result<(), RenderError> {
        self.menu.load(chart, section)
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
        if self.hold_settle && store.filling().is_some() {
            return Ok(render::Settled::Pending);
        }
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
        if !self.hold {
            return self.menu.watch_completion();
        }
        let flag = Arc::new(AtomicBool::new(false));
        HELD.with(|h| h.borrow_mut().push(Arc::clone(&flag)));
        flag
    }
    fn device_lost(&self) -> bool {
        self.menu.device_lost()
    }
    fn allocate_in_next_decision(&mut self, refuse: bool) {
        self.menu.allocate_in_next_decision(refuse);
    }
    fn build_decision(
        &mut self,
        dec: &mut skin_model::DecisionScreen,
        labels: skin_model::DecisionLabels<'_>,
        frame: &skin_model::DecisionFrame<'_>,
    ) -> Result<(), skin_model::BuildError> {
        self.menu.build_decision(dec, labels, frame)
    }
    fn submit_decision(&mut self) -> Result<FrameTiming, RenderError> {
        self.menu.submit_decision()
    }
    fn decision_fault(&mut self, settle: bool) {
        self.menu.decision_fault(settle);
    }
    fn selection(
        &mut self,
        update: &SelectionUpdate,
        logic: Option<&mut crate::selection_skin::SelectionLogic>,
        changed: bool,
        now: TimeUs,
        app: skin_model::AppReadouts,
    ) -> Result<crate::selection_skin::SelectionDrawn, RenderError> {
        self.menu.selection(update, logic, changed, now, app)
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
    fn resize(&mut self, width: u32, height: u32) {
        self.menu.resize(width, height);
    }
    fn target(&self) -> [u32; 2] {
        self.menu.target()
    }
    fn read_back(&self) -> Option<(u32, u32, Vec<u8>)> {
        self.menu.read_back()
    }
}

/// A test-thread preparation: the screen (with the runtime fonts when
/// `fonts`), the side and its book.
fn side_of(dir: &TempDir, fonts: bool) -> (Direct, DecisionSide, Arc<Mutex<LabelBook>>) {
    side_on(
        crate::render_common::offscreen(TARGET[0], TARGET[1]),
        dir,
        fonts,
        1,
    )
}

/// [`side_of`] on `r`, the decision skin installed as `request`.
fn side_on(
    mut r: render::Renderer,
    dir: &TempDir,
    fonts: bool,
    request: u64,
) -> (Direct, DecisionSide, Arc<Mutex<LabelBook>>) {
    let b = decision_bundle_in(&r, dir.path(), &default_font());
    let token = r.install(ScreenKind::Decision, &b, request).unwrap();
    r.commit(token).unwrap();
    let fonts = fonts.then(|| render::text::Fonts::runtime().unwrap());
    let screen = Direct {
        menu: MenuScreen::new(r, fonts),
        hold: false,
        hold_settle: false,
    };
    let book = LabelBook::shared(TARGET);
    let side = DecisionSide::new(&b, &book, 1, &screen).unwrap();
    (screen, side, book)
}

/// One boundary, which must be quiet.
fn quiet(screen: &mut Direct, side: &mut DecisionSide, want: Option<&Want>) {
    let b = side.boundary(screen, want);
    assert!(matches!(b, Boundary::Quiet), "{b:?}");
}

/// Boundaries until `f` holds of the book, 1 ms apart, at most 60 s.
fn until(
    screen: &mut Direct,
    side: &mut DecisionSide,
    want: Option<&Want>,
    book: &Mutex<LabelBook>,
    f: impl Fn(&LabelBook) -> bool,
) {
    for _ in 0..60_000 {
        quiet(screen, side, want);
        if f(&lock(book)) {
            return;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    panic!("never: {:?}", lock(book));
}

/// O1: the cursor back on a chart whose slot is retired and cooling (its
/// last frame not yet completed) posts no job for it; the cooling slot
/// becomes ready again at its flag.
#[test]
fn return_during_cooling_posts_no_duplicate() {
    let _turn = crate::warp_turn::take();
    let dir = skin_dir();
    let (mut screen, mut side, book) = side_of(&dir, false);
    let (a, b) = (want("a", "A"), want("b", "B"));
    until(&mut screen, &mut side, a.as_ref(), &book, |k| {
        ready(k, "a", "A")
    });
    lock(&book)
        .pin(Path::new("a"), labels_revision(&labels("A")), 1)
        .unwrap();
    until(&mut screen, &mut side, b.as_ref(), &book, |k| {
        ready(k, "b", "B")
    });
    // A's lifetime ends; its last frame's completion held.
    lock(&book).end(1);
    screen.hold = true;
    let posts = side.posts;
    for _ in 0..3 {
        quiet(&mut screen, &mut side, a.as_ref());
    }
    assert!(
        (0..2).any(|i| matches!(
            lock(&book).state(i),
            Some(LabelState::Cooling {
                from: render::CoolFrom::Retired,
                ..
            })
        )),
        "{:?}",
        lock(&book)
    );
    assert_eq!(side.posts, posts, "a job posted for the cooling chart");
    screen.hold = false;
    fire_held();
    until(&mut screen, &mut side, a.as_ref(), &book, |k| {
        ready(k, "a", "A")
    });
    assert_eq!(side.posts, posts);
}

/// R0.2: the cursor back on a chart whose slot is ready posts no job.
#[test]
fn cached_key_posts_no_job() {
    let _turn = crate::warp_turn::take();
    let dir = skin_dir();
    let (mut screen, mut side, book) = side_of(&dir, false);
    let (a, b) = (want("a", "A"), want("b", "B"));
    until(&mut screen, &mut side, a.as_ref(), &book, |k| {
        ready(k, "a", "A")
    });
    until(&mut screen, &mut side, b.as_ref(), &book, |k| {
        ready(k, "b", "B")
    });
    let posts = side.posts;
    for _ in 0..3 {
        quiet(&mut screen, &mut side, a.as_ref());
    }
    assert_eq!(side.posts, posts);
    assert!(ready(&lock(&book), "a", "A") && ready(&lock(&book), "b", "B"));
}

/// R0.2: ten cursor moves before one boundary make one job, for the last
/// chart.
#[test]
fn cursor_moves_coalesce_to_the_last_chart() {
    let _turn = crate::warp_turn::take();
    let dir = skin_dir();
    let (mut screen, mut side, book) = side_of(&dir, false);
    let mut w = None;
    for i in 0..10 {
        update_want(&mut w, &view_on(&format!("c{i}"), &format!("T{i}")));
    }
    quiet(&mut screen, &mut side, w.as_ref());
    assert_eq!(side.posts, 1);
    until(&mut screen, &mut side, w.as_ref(), &book, |k| {
        ready(k, "c9", "T9")
    });
    assert_eq!(side.posts, 1);
}

/// O2: a newer request drops the output waiting for a slot (both slots
/// taken: one pinned, one cooling), so the staging alive stays within one
/// generation's bound.
#[test]
fn newer_request_drops_waiting_output_and_cancels_job() {
    let _turn = crate::warp_turn::take();
    let dir = skin_dir();
    let (mut screen, mut side, book) = side_of(&dir, false);
    let bound = screen.decision_rows().unwrap().unwrap().staged_bound();
    let (a, b, c, d) = (
        want("a", "A"),
        want("b", "B"),
        want("c", "C"),
        want("d", "D"),
    );
    until(&mut screen, &mut side, a.as_ref(), &book, |k| {
        ready(k, "a", "A")
    });
    until(&mut screen, &mut side, b.as_ref(), &book, |k| {
        ready(k, "b", "B")
    });
    // B's slot retired and cooling, its completion held; A pinned.
    let rb = labels_revision(&labels("B"));
    let ra = labels_revision(&labels("A"));
    lock(&book).pin(Path::new("b"), rb, 2).unwrap();
    lock(&book).pin(Path::new("a"), ra, 3).unwrap();
    screen.hold = true;
    quiet(&mut screen, &mut side, b.as_ref());
    // C's output waits for a slot.
    let mut c_gen = None;
    for _ in 0..60_000 {
        quiet(&mut screen, &mut side, c.as_ref());
        c_gen = side.store().waiting();
        if c_gen.is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    let c_gen = c_gen.expect("C's output waiting");
    // D asked: C's waiting output is dropped before D's job stages, so
    // the store stages nothing beside the worker.
    side.check_posts = true;
    quiet(&mut screen, &mut side, d.as_ref());
    side.check_posts = false;
    assert_ne!(side.store().waiting(), Some(c_gen), "C's output kept");
    assert_eq!(side.staged_at_post, [0], "C's staging alive at D's post");
    for _ in 0..60_000 {
        quiet(&mut screen, &mut side, d.as_ref());
        assert!(side.memory().staged <= bound);
        if side.store().waiting().is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    screen.hold = false;
    fire_held();
}

/// R1.4 (C12): the choice finds no ready slot for another path, another
/// revision of the same path's labels, after a target change, or after a
/// rebuild; the chart's own key pins.
#[test]
fn labels_not_ready_at_the_choice_per_key_part() {
    let _turn = crate::warp_turn::take();
    let dir = skin_dir();
    let (mut screen, mut side, book) = side_of(&dir, false);
    let a = want("a", "A");
    let revision = labels_revision(&labels("A"));
    until(&mut screen, &mut side, a.as_ref(), &book, |k| {
        ready(k, "a", "A")
    });
    assert_eq!(lock(&book).pin(Path::new("b"), revision, 1), None, "path");
    assert_eq!(
        lock(&book).pin(Path::new("a"), revision ^ 1, 1),
        None,
        "revision"
    );
    // Target: the next boundary after a resize frees the slot.
    screen.resize(1_280, 720);
    side.stop(&mut || screen.watch_completion());
    quiet(&mut screen, &mut side, None);
    assert_eq!(lock(&book).pin(Path::new("a"), revision, 1), None, "target");
    screen.resize(TARGET[0], TARGET[1]);
    until(&mut screen, &mut side, a.as_ref(), &book, |k| {
        ready(k, "a", "A")
    });
    // Rebuild: the installation and the device change together.
    assert!(matches!(side.rebuilt(&mut screen), Rebuilt::Restored));
    assert_eq!(
        lock(&book).pin(Path::new("a"), revision, 1),
        None,
        "rebuild"
    );
    until(&mut screen, &mut side, a.as_ref(), &book, |k| {
        ready(k, "a", "A")
    });
    assert!(lock(&book).pin(Path::new("a"), revision, 1).is_some());
}

/// The choice's readiness and its pin answer for the same slot: the first
/// ready one of the chart's key, as the book pins it. With two ready slots
/// for one key, a later slot prepared from the chart's strings does not make
/// the choice ready while the first was prepared from others (equal digests
/// of other labels).
#[test]
fn readiness_checks_the_slot_the_pin_takes() {
    let rig = Rig::bare(crate::warp_turn::take(), input::QpcClock::start());
    let chart = Path::new("a");
    let revision = labels_revision(&labels("A"));
    let ours = want("a", "A").unwrap().strings;
    let others = want("a", "B").unwrap().strings;
    let slots = {
        let mut book = lock(&rig.book);
        let target = book.current().0;
        [1, 2].map(|generation| {
            let key = render::LabelKey {
                chart: chart.to_owned(),
                revision,
                target,
            };
            let slot = book
                .claim(generation, key, DecisionTiming::default())
                .expect("a free slot");
            assert_eq!(book.publish(slot, generation), render::Publish::Published);
            (slot, generation)
        })
    };
    assert_eq!(slots.map(|(slot, _)| slot), [0, 1]);
    let prepare = |first: &skin_model::DecisionStrings| {
        *rig.link.shared.prepared.lock().unwrap() =
            [Some((1, first.clone())), Some((2, ours.clone()))];
    };
    prepare(&others);
    assert!(
        !rig.link.decision_ready(chart, revision, &ours),
        "ready on the later slot"
    );
    assert_eq!(rig.link.pin_decision(chart, revision, &ours, 1), None);
    prepare(&ours);
    assert!(rig.link.decision_ready(chart, revision, &ours));
    let (slot, generation, _) = rig
        .link
        .pin_decision(chart, revision, &ours, 1)
        .expect("the first slot pinned");
    assert_eq!((slot, generation), (0, 1));
}

/// The choice's built-in presentation, by its cause, told under the lock
/// its pin was attempted in (design.md "Play Lifecycle", the decision
/// screen: none configured, the skin refused, or no ready preparation of
/// the chosen chart's labels to pin at the choice): `chart` chosen under
/// lifetime 1 with `labels`, their revision and strings.
fn why_built_in(
    rig: &Rig,
    chart: &str,
    labels: Option<(u64, &skin_model::DecisionStrings)>,
) -> Result<(usize, u64, DecisionTiming), crate::measure::DecisionBuiltIn> {
    rig.link.pin_decision_or_why(Path::new(chart), labels, 1)
}

/// With no decision installation the choice's reason is that none is
/// configured, whatever its labels.
#[test]
fn no_installation_is_the_no_decision_skin_reason() {
    use crate::measure::DecisionBuiltIn as Why;
    let rig = Rig::bare(crate::warp_turn::take(), input::QpcClock::start());
    let ours = want("a", "A").unwrap().strings;
    let revision = labels_revision(&labels("A"));
    assert_eq!(
        why_built_in(&rig, "a", Some((revision, &ours))),
        Err(Why::NoDecisionSkin)
    );
    assert_eq!(why_built_in(&rig, "a", None), Err(Why::NoDecisionSkin));
    rig.link.exit();
}

/// A decision skin refused on the render thread (its rows misfit at the
/// target) leaves the choice the skin's refusal as its reason, not the
/// unhealthy book the refusal leaves.
#[test]
fn a_refused_installation_is_the_skin_refused_reason() {
    use crate::measure::DecisionBuiltIn as Why;
    let dir = decision_folder(
        &[(
            "ttf.ttf",
            crate::font_support::build(&crate::font_support::latin("Skin")),
        )],
        &[ttf()],
        &[
            text("f", 256, Value::Ref(10), [0, 0, 100, 256]),
            text("f", 256, Value::Ref(11), [0, 300, 100, 256]),
            text("f", 256, Value::Ref(16), [0, 600, 100, 256]),
        ],
    );
    let rig = Rig::new(&dir);
    assert!(rig.link.take_decision_refusal().is_some(), "refused");
    assert!(!lock(&rig.book).healthy());
    let ours = want("a", "A").unwrap().strings;
    let revision = labels_revision(&labels("A"));
    assert_eq!(
        why_built_in(&rig, "a", Some((revision, &ours))),
        Err(Why::SkinRefused)
    );
    rig.link.exit();
}

/// An installed decision skin: no labels at the choice, none ready, a
/// ready slot of the revision prepared from other strings (equal digests
/// of other labels), and an unhealthy book are each their own reason; the
/// chart's own labels pin.
#[test]
fn each_unpinned_choice_names_its_reason() {
    use crate::measure::DecisionBuiltIn as Why;
    let dir = skin_dir();
    let rig = Rig::new(&dir);
    let revision = labels_revision(&labels("A"));
    let ours = want("a", "A").unwrap().strings;
    let others = want("a", "B").unwrap().strings;
    assert_eq!(why_built_in(&rig, "a", None), Err(Why::NoLabels));
    assert_eq!(
        why_built_in(&rig, "a", Some((revision, &ours))),
        Err(Why::LabelsNotReady)
    );
    rig.prepared("a", "A");
    assert_eq!(
        why_built_in(&rig, "a", Some((revision, &others))),
        Err(Why::LabelsOtherStrings)
    );
    assert_eq!(
        why_built_in(&rig, "a", Some((revision ^ 1, &ours))),
        Err(Why::LabelsNotReady)
    );
    // Nothing was pinned by those: the chart's own labels pin.
    assert!(why_built_in(&rig, "a", Some((revision, &ours))).is_ok());
    lock(&rig.book).set_unhealthy();
    assert_eq!(
        why_built_in(&rig, "a", Some((revision, &ours))),
        Err(Why::DeviceUnhealthy)
    );
    rig.link.exit();
}

/// R0.1 (C12): each key part's own event re-schedules without a cursor
/// move: a scan replacing the chart under the cursor (same labels, another
/// path), a scan updating its labels (same path), a resize, a rebuild;
/// each makes one new job and a ready slot with the new key.
#[test]
fn key_events_reschedule_without_a_cursor_move() {
    let _turn = crate::warp_turn::take();
    let dir = skin_dir();
    let (mut screen, mut side, book) = side_of(&dir, false);
    let mut w = None;
    update_want(&mut w, &view_on("a", "A"));
    until(&mut screen, &mut side, w.as_ref(), &book, |k| {
        ready(k, "a", "A")
    });
    let mut posts = side.posts;
    let mut one_more = |side: &DecisionSide, what: &str| {
        assert_eq!(side.posts, posts + 1, "{what}");
        posts = side.posts;
    };
    update_want(&mut w, &view_on("a2", "A"));
    until(&mut screen, &mut side, w.as_ref(), &book, |k| {
        ready(k, "a2", "A")
    });
    one_more(&side, "path");
    update_want(&mut w, &view_on("a2", "A2"));
    until(&mut screen, &mut side, w.as_ref(), &book, |k| {
        ready(k, "a2", "A2")
    });
    one_more(&side, "revision");
    screen.resize(1_280, 720);
    until(&mut screen, &mut side, w.as_ref(), &book, |k| {
        ready(k, "a2", "A2") && k.current().0 == [1_280, 720]
    });
    one_more(&side, "target");
    assert!(matches!(side.rebuilt(&mut screen), Rebuilt::Restored));
    until(&mut screen, &mut side, w.as_ref(), &book, |k| {
        ready(k, "a2", "A2")
    });
    one_more(&side, "rebuild");
}

/// Q9: a region misfit at installation (three labels at em 256) disables
/// the kind for the run with the notice: no slot pins, and the
/// installation is dropped.
#[test]
fn region_misfit_refuses_the_kind() {
    let dir = decision_folder(
        &[(
            "ttf.ttf",
            crate::font_support::build(&crate::font_support::latin("Skin")),
        )],
        &[ttf()],
        &[
            text("f", 256, Value::Ref(10), [0, 0, 100, 256]),
            text("f", 256, Value::Ref(11), [0, 300, 100, 256]),
            text("f", 256, Value::Ref(16), [0, 600, 100, 256]),
        ],
    );
    let rig = Rig::new(&dir);
    let notice = rig.link.take_decision_refusal().expect("the notice");
    assert!(notice.contains("rows"), "{notice}");
    assert_eq!(rig.seen.removed.load(Ordering::Acquire), 1);
    assert!(!lock(&rig.book).healthy());
    rig.link.exit();
}

/// Q9: a preparation refused before any choice (a refused write)
/// disables the kind with the notice, not as one chart not ready: no slot
/// is ready from then on and the installation goes.
#[test]
fn prep_refused_before_choice_disables_kind_with_notice() {
    let dir = skin_dir();
    let rig = Rig::new(&dir);
    rig.seen.refuse_settle.store(true, Ordering::Release);
    rig.cursor(1, "a", "A");
    assert!(wait_until(|| rig.seen.removed.load(Ordering::Acquire) > 0));
    assert!(rig.link.take_decision_refusal().is_some(), "no notice");
    assert!(!lock(&rig.book).healthy());
    rig.seen.refuse_settle.store(false, Ordering::Release);
    rig.cursor(2, "b", "B");
    assert!(rig.link.fence(Duration::from_secs(60)));
    assert!(rig.link.fence(Duration::from_secs(60)));
    assert!(!ready(&lock(&rig.book), "b", "B"));
    rig.link.exit();
}

/// A decision skin refused at runtime (its preparation refused after its
/// installation) is the reason of every later choice for the run: before
/// the refusal a choice with no ready labels reads `labels-not-ready`,
/// after it `skin-refused`, and still after a rebuild resets the label
/// book to healthy, since nothing installs the kind again.
#[test]
fn a_skin_refused_at_runtime_stays_the_reason_of_later_choices() {
    use crate::measure::DecisionBuiltIn as Why;
    let dir = skin_dir();
    let rig = Rig::new(&dir);
    let ours = want("b", "B").unwrap().strings;
    let revision = labels_revision(&labels("B"));
    assert_eq!(
        why_built_in(&rig, "b", Some((revision, &ours))),
        Err(Why::LabelsNotReady)
    );
    rig.seen.refuse_settle.store(true, Ordering::Release);
    rig.cursor(1, "a", "A");
    assert!(wait_until(|| rig.seen.removed.load(Ordering::Acquire) > 0));
    assert!(rig.link.take_decision_refusal().is_some(), "no notice");
    rig.seen.refuse_settle.store(false, Ordering::Release);
    assert_eq!(
        why_built_in(&rig, "b", Some((revision, &ours))),
        Err(Why::SkinRefused)
    );
    lock(&rig.book).reset();
    assert!(lock(&rig.book).healthy());
    assert_eq!(
        why_built_in(&rig, "b", Some((revision, &ours))),
        Err(Why::SkinRefused)
    );
    assert_eq!(why_built_in(&rig, "b", None), Err(Why::SkinRefused));
    rig.link.exit();
}

/// A poll failure while a preparation settles is the device's: the screen
/// is built again, and nothing is refused.
#[test]
fn poll_error_during_prep_goes_to_recovery() {
    let dir = skin_dir();
    let rig = Rig::new(&dir);
    rig.seen.fail_settle.store(true, Ordering::Release);
    rig.cursor(1, "a", "A");
    assert!(wait_until(|| rig.link.failed()));
    assert_eq!(rig.link.take_decision_refusal(), None);
    rig.link.prepare().unwrap();
    assert!(wait_until(|| ready(&lock(&rig.book), "a", "A")));
    assert!(lock(&rig.book).healthy());
    rig.link.exit();
}

/// The skin draws from its pinned slot, its frames' `screen` timer at the
/// choice; on a renderer built again by a recovery it draws again from
/// the same generation, rebuilt on the new device (its title drawn), with
/// the same timers and no new presentation; at the lifetime's end the
/// slot is retired, ready again at its flag, and the next choice pins it.
#[test]
fn pin_survives_a_rebuild_and_retires() {
    let dir = skin_dir();
    let rig = Rig::new(&dir);
    let shown = rig.drawing("a", "A");
    let sent = rig.link.decisions_sent()();
    let epoch = rig.epoch();
    rig.rebuild().unwrap();
    let from = rig.seen.len();
    rig.skin_frames(from, 3);
    assert!(rig.epoch() > epoch, "the book was not reset");
    rig.seen.probe.store(true, Ordering::Release);
    assert!(wait_until(|| !rig.seen.lit.lock().unwrap().is_empty()));
    let (device, lit) = rig.seen.lit.lock().unwrap()[0];
    assert_eq!(device, 2);
    assert!(lit > 50, "the title drawn on the new device: {lit}");
    let skins: Vec<_> = rig
        .seen
        .drew
        .lock()
        .unwrap()
        .iter()
        .filter_map(|d| match d {
            Drew::Skin {
                device,
                now,
                screen,
            } => Some((*device, *now, *screen)),
            Drew::Page { .. } => None,
        })
        .collect();
    assert!(skins.iter().any(|s| s.0 == 2));
    assert!(
        skins
            .iter()
            .all(|s| s.2 == Some(shown.origin) && s.1 >= shown.origin)
    );
    assert_eq!(rig.link.decisions_sent()(), sent, "a second presentation");
    assert_eq!(rig.link.take_decision_takeover(), None);
    let (slot, generation) = shown.slot.unwrap();
    assert_eq!(
        pinned(&lock(&rig.book)).map(|p| (p.0, p.1)),
        Some((slot, generation))
    );
    // The lifetime ends and selection is back: the slot retired, ready
    // again, and the next choice pins the same generation.
    lock(&rig.book).end(5);
    rig.cursor(2, "a", "A");
    assert!(wait_until(|| ready(&lock(&rig.book), "a", "A")));
    let again = lock(&rig.book)
        .pin(Path::new("a"), labels_revision(&labels("A")), 6)
        .unwrap();
    assert_eq!((again.0, again.1), (slot, generation));
    rig.link.exit();
}

/// R4.5: a chart's load whose device is lost builds the renderer again
/// inside the load: the pinned labels are prepared again there, and the
/// skin draws on.
#[test]
fn decision_rebuild_during_load_reprepares_labels() {
    let dir = skin_dir();
    let rig = Rig::new(&dir);
    rig.drawing("a", "A");
    let epoch = rig.epoch();
    rig.seen.lose_loads.store(1, Ordering::Release);
    let chart = Arc::new(ChartBuilder::new(120_000).build().unwrap());
    rig.link.load(chart, None).unwrap();
    assert!(rig.epoch() > epoch, "the labels were not prepared again");
    let from = rig.seen.len();
    rig.skin_frames(from, 3);
    assert_eq!(rig.seen.builds.load(Ordering::Acquire), 2);
    assert_eq!(rig.link.take_decision_takeover(), None);
    rig.link.exit();
}

/// R4.5: the decision kind's restore refused on a healthy device is a
/// takeover of the active lifetime, with the notice; the page draws.
#[test]
fn decision_restore_refused_on_healthy_device_takes_over() {
    let dir = skin_dir();
    let rig = Rig::new(&dir);
    rig.drawing("a", "A");
    rig.seen.refuse_restore.store(true, Ordering::Release);
    rig.rebuild().unwrap();
    let t = rig.link.take_decision_takeover().expect("a takeover");
    assert_eq!(t.lifetime, game::DecisionLifetime(5));
    assert!(rig.link.take_decision_refusal().is_some(), "no notice");
    let from = rig.seen.len();
    assert!(wait_until(|| rig.seen.pages(from, "page") >= 3));
    assert_eq!(rig.seen.skins(from), 0);
    rig.link.exit();
}

/// R4.5: the pinned labels' restore failing as the device fails is a
/// recovery failure, not a takeover and not a refusal; the next recovery
/// draws the skin.
#[test]
fn decision_rebuild_poll_failure_is_not_a_takeover() {
    let dir = skin_dir();
    let rig = Rig::new(&dir);
    rig.drawing("a", "A");
    rig.seen.fail_label_restore.store(true, Ordering::Release);
    assert!(rig.rebuild().is_err());
    assert_eq!(rig.link.take_decision_takeover(), None);
    assert_eq!(rig.link.take_decision_refusal(), None);
    rig.link.prepare().unwrap();
    let from = rig.seen.len();
    rig.skin_frames(from, 3);
    rig.link.exit();
}

/// R4.6: another preparation refused while a lifetime is active (the
/// pinned chart's re-preparation after a target change) disables the
/// kind for later choices but is no takeover: the pinned skin draws to
/// the lifetime's end and on until the render leaves the screen (the
/// target back, so the retired slot keeps its content), and the
/// installation goes then.
#[test]
fn other_prep_refused_during_lifetime_keeps_drawing() {
    let dir = skin_dir();
    let rig = Rig::new(&dir);
    rig.drawing("a", "A");
    rig.refuse_another();
    let from = rig.seen.len();
    rig.skin_frames(from, 3);
    assert_eq!(rig.link.take_decision_takeover(), None);
    assert_eq!(rig.seen.removed.load(Ordering::Acquire), 0);
    rig.extent.publish(TARGET[0], TARGET[1]);
    assert!(wait_until(|| lock(&rig.book).current().0 == TARGET));
    lock(&rig.book).end(5);
    let from = rig.seen.len();
    rig.skin_frames(from, 3);
    assert_eq!(rig.seen.removed.load(Ordering::Acquire), 0);
    assert_eq!(rig.seen.pages(from, "page"), 0, "the skin cut short");
    rig.link.loading().show(one_line("loading"));
    assert!(wait_until(|| rig.seen.removed.load(Ordering::Acquire) == 1));
    rig.link.exit();
    // The screen's record: the skin drew to its end, the other refusal no
    // fallback of it.
    let [r] = rig.decided.records()[..] else {
        panic!("{:?}", rig.decided.records());
    };
    assert_eq!((r.skin, r.fell_back), (true, None), "{r:?}");
    assert!(r.skin_frames >= 6, "{r:?}");
    let stamps = rig.decided.stamps_of(r.lifetime);
    assert!(
        stamps
            .iter()
            .all(|s| *s == crate::measure::DecisionDrawnAs::Skin),
        "{stamps:?}"
    );
}

/// R4.6: a refusal reaching the boundary after the lifetime ended, before
/// the render took the next mode message: the skin still draws from its
/// pinned slot, so the installation stays. The resize's row plan is held
/// at its gate, then refused; while it is held the lifetime ends, the
/// window goes back to the pinned target (applied from the next loop, so
/// the slot keeps its content) and no mode message is sent. The first
/// frame after the refusal draws the skin, with no removal and no
/// takeover; the next mode message removes the installation.
#[test]
fn refusal_after_the_lifetime_ended_keeps_the_skin_until_the_next_mode() {
    let dir = skin_dir();
    let rig = Rig::new(&dir);
    rig.drawing("a", "A");
    *rig.seen.rows.lock().unwrap() = RowsGate::Armed;
    rig.extent.publish(1_280, 720);
    assert!(rig.seen.held_in_rows(), "the resize's rows never asked");
    lock(&rig.book).end(5);
    rig.extent.publish(TARGET[0], TARGET[1]);
    let from = rig.seen.len();
    rig.seen.open_rows();
    let first = rig.seen.wait_for(|d| d.len() > from).get(from).cloned();
    assert!(
        matches!(first, Some(Drew::Skin { .. })),
        "the first frame after the refusal: {first:?}"
    );
    assert_eq!(
        rig.seen.removed.load(Ordering::Acquire),
        0,
        "the installation removed while the skin draws"
    );
    assert_eq!(rig.link.take_decision_takeover(), None);
    assert!(rig.link.take_decision_refusal().is_some(), "no notice");
    rig.link.loading().show(one_line("loading"));
    drop(
        rig.seen
            .wait_for(|_| rig.seen.removed.load(Ordering::Acquire) > 0),
    );
    assert_eq!(rig.seen.removed.load(Ordering::Acquire), 1, "never removed");
    rig.link.exit();
}

/// R4.6: after another preparation's refusal cleared the committed entry,
/// a rebuild while the pinned skin draws finds nothing to restore: a
/// takeover.
#[test]
fn rebuild_under_o8_takes_over() {
    let dir = skin_dir();
    let rig = Rig::new(&dir);
    rig.drawing("a", "A");
    rig.refuse_another();
    assert_eq!(rig.link.take_decision_takeover(), None);
    rig.rebuild().unwrap();
    let t = rig.link.take_decision_takeover().expect("a takeover");
    assert_eq!(t.lifetime, game::DecisionLifetime(5));
    let from = rig.seen.len();
    assert!(wait_until(|| rig.seen.pages(from, "page") >= 3));
    assert_eq!(rig.seen.skins(from), 0);
    rig.link.exit();
}

/// R4.4, O8: the skin's frame refused for a lifetime no longer active
/// produces no takeover, and the run's notice still stands.
#[test]
fn ignored_takeover_keeps_the_run_notice() {
    let dir = skin_dir();
    let rig = Rig::new(&dir);
    rig.drawing("a", "A");
    // The game ended the lifetime; the render thread still draws it.
    lock(&rig.book).end(5);
    rig.seen.refuse_frame.store(true, Ordering::Release);
    assert!(wait_until(|| rig.seen.removed.load(Ordering::Acquire) == 1));
    assert_eq!(rig.link.take_decision_takeover(), None);
    assert_eq!(rig.link.shared.takeovers_woken.load(Ordering::Acquire), 0);
    assert!(rig.link.take_decision_refusal().is_some(), "the notice");
    rig.link.exit();
}

/// O6, O8: a refusal's notice is stored before its takeover is published
/// and the game thread woken: held before the notice, the game thread is
/// not woken and no takeover can be taken; once let go, the takeover it
/// is woken for finds the notice.
#[test]
fn refusal_notice_stands_before_the_takeover_wakes_the_game() {
    let dir = skin_dir();
    let rig = Rig::new(&dir);
    let woken = Arc::new(AtomicU32::new(0));
    let w = Arc::clone(&woken);
    rig.link.set_game_wake(Arc::new(move || {
        w.fetch_add(1, Ordering::AcqRel);
    }));
    rig.drawing("a", "A");
    let gate = &rig.link.shared.notice_gate;
    gate.hold(true);
    rig.seen.refuse_frame.store(true, Ordering::Release);
    assert!(wait_until(|| gate.waiting()));
    assert_eq!(woken.load(Ordering::Acquire), 0, "woken before the notice");
    assert_eq!(rig.link.take_decision_takeover(), None);
    gate.hold(false);
    assert!(wait_until(|| woken.load(Ordering::Acquire) == 1));
    let t = rig.link.take_decision_takeover().expect("a takeover");
    assert_eq!(t.lifetime, game::DecisionLifetime(5));
    assert!(rig.link.take_decision_refusal().is_some(), "the notice");
    rig.link.exit();
}

/// O6, O8: a label restore refused on the screen built again stores its
/// notice before its takeover is published and the game thread woken. (The
/// screen's failure that starts the rebuild wakes the game too; only the
/// wakes after it are the takeover's.)
#[test]
fn restore_refusal_notice_stands_before_the_takeover() {
    let dir = skin_dir();
    let rig = Rig::new(&dir);
    let woken = Arc::new(AtomicU32::new(0));
    let w = Arc::clone(&woken);
    rig.link.set_game_wake(Arc::new(move || {
        w.fetch_add(1, Ordering::AcqRel);
    }));
    rig.drawing("a", "A");
    let gate = &rig.link.shared.notice_gate;
    gate.hold(true);
    *rig.seen.rows.lock().unwrap() = RowsGate::Armed;
    // The rebuild asks from the test thread; a helper meets the render
    // thread at the rows and then at the notice, and notes what it finds
    // there before letting it go.
    // The screen fails, then is built again. The failure is latched before
    // its wake is sent, so the wakes are counted only once that wake came.
    let before_failure = woken.load(Ordering::Acquire);
    rig.seen.fail.store(true, Ordering::Release);
    assert!(wait_until(|| woken.load(Ordering::Acquire) > before_failure));
    assert!(rig.link.failed());
    rig.seen.fail.store(false, Ordering::Release);
    let failed_wakes = woken.load(Ordering::Acquire);
    let seen = Arc::clone(&rig.seen);
    let shared = Arc::clone(&rig.link.shared);
    let w = Arc::clone(&woken);
    let helper = std::thread::spawn(move || {
        assert!(seen.held_in_rows(), "the rebuild's rows never asked");
        seen.open_rows();
        let gate = &shared.notice_gate;
        assert!(wait_until(|| gate.waiting()), "no refusal's notice");
        let at_notice = (
            w.load(Ordering::Acquire),
            shared.decision_takeover.lock().unwrap().is_some(),
        );
        gate.hold(false);
        at_notice
    });
    rig.link.prepare().unwrap();
    let (woken_at_notice, takeover_at_notice) = helper.join().unwrap();
    assert_eq!(woken_at_notice, failed_wakes, "woken before the notice");
    assert!(
        !takeover_at_notice,
        "the takeover published before the notice"
    );
    assert!(wait_until(
        || woken.load(Ordering::Acquire) == failed_wakes + 1
    ));
    let t = rig.link.take_decision_takeover().expect("a takeover");
    assert_eq!(t.lifetime, game::DecisionLifetime(5));
    assert!(rig.link.take_decision_refusal().is_some(), "the notice");
    rig.link.exit();
}

/// O6: the skin's frame refused for the active lifetime is a takeover,
/// and the game thread is woken for it; the page draws from then on.
#[test]
fn refused_frame_takes_over_and_wakes_the_game() {
    let dir = skin_dir();
    let rig = Rig::new(&dir);
    let woken = Arc::new(AtomicU32::new(0));
    let w = Arc::clone(&woken);
    rig.link.set_game_wake(Arc::new(move || {
        w.fetch_add(1, Ordering::AcqRel);
    }));
    rig.drawing("a", "A");
    rig.seen.refuse_frame.store(true, Ordering::Release);
    assert!(wait_until(|| woken.load(Ordering::Acquire) == 1));
    let t = rig.link.take_decision_takeover().expect("a takeover");
    assert_eq!(t.lifetime, game::DecisionLifetime(5));
    assert!(rig.link.take_decision_refusal().is_some());
    let from = rig.seen.len();
    assert!(wait_until(|| rig.seen.pages(from, "page") >= 3));
    assert_eq!(rig.seen.skins(from), 0);
    rig.link.exit();
}

/// R6.1: an attempt's preparation keeps the skinned decision screen.
#[test]
fn decision_skin_survives_attempt_preparation() {
    let dir = skin_dir();
    let rig = Rig::new(&dir);
    let chart = Arc::new(ChartBuilder::new(120_000).build().unwrap());
    rig.link.load(Arc::clone(&chart), None).unwrap();
    rig.drawing("a", "A");
    let attempt = preset_attempt(&chart, &rules::tapestry(), None, "T");
    assert_eq!(
        rig.link.prepare_attempt(attempt, || false).unwrap(),
        Preparation::Ready
    );
    let from = rig.seen.len();
    rig.skin_frames(from, 3);
    rig.link.exit();
}

/// E3: no skinned decision frame follows the loading state's message,
/// nor is the skin drawn again on a screen built again after it.
#[test]
fn stale_decision_frame_never_follows_loading() {
    let dir = skin_dir();
    let rig = Rig::new(&dir);
    rig.drawing("a", "A");
    rig.link.loading().show(one_line("loading"));
    assert!(rig.link.fence(Duration::from_secs(60)));
    let from = rig.seen.len();
    assert!(wait_until(|| rig.seen.pages(from, "loading") >= 3));
    rig.rebuild().unwrap();
    assert!(rig.link.fence(Duration::from_secs(60)));
    assert_eq!(rig.link.mode(), "idle");
    assert_eq!(rig.seen.skins(from), 0);
    rig.link.exit();
}

/// R0.4, R6.5: a skinned decision frame's build allocates nothing, after a
/// positive control proving the counter counts.
#[test]
fn decision_frame_alloc() {
    use crate::alloc_count::this_thread;
    let _turn = crate::warp_turn::take();
    let dir = skin_dir();
    let (mut screen, mut side, book) = side_of(&dir, false);
    let a = want("a", "A");
    until(&mut screen, &mut side, a.as_ref(), &book, |k| {
        ready(k, "a", "A")
    });
    let (slot, generation, timing) = lock(&book)
        .pin(Path::new("a"), labels_revision(&labels("A")), 1)
        .unwrap();
    let shown = ShownDecision {
        lifetime: 1,
        origin: TimeUs(7_000_000),
        timing,
        slot: Some((slot, generation)),
        built_in: None,
    };
    let mut dec = side.bundle().skin().prepare_decision();
    let control = this_thread();
    drop(std::hint::black_box(vec![1_u8; 8]));
    assert!(this_thread() > control, "the allocation was not counted");
    let mut frames = [0; 3];
    for (i, n) in (0_i64..).zip(frames.iter_mut()) {
        let now = TimeUs(7_000_000 + i * 1_000_000);
        let before = this_thread();
        let drawn = decision_build(
            &mut screen,
            &mut dec,
            Some(side.store()),
            Some(1),
            &shown,
            now,
            &mut crate::dev::DecisionFaults::default(),
        );
        *n = this_thread() - before;
        assert_eq!(drawn, DecisionDrawn::Built);
        screen.submit_decision().unwrap();
    }
    assert_eq!(frames, [0; 3]);
}

/// R0.4, R6.5: the built-in fallback's frame (no slot pinned), a frame
/// whose slot holds another generation and one the skin refuses build
/// nothing and allocate nothing.
#[test]
fn decision_builtin_frame_alloc() {
    use crate::alloc_count::this_thread;
    let _turn = crate::warp_turn::take();
    let dir = skin_dir();
    let (mut screen, mut side, book) = side_of(&dir, false);
    let a = want("a", "A");
    until(&mut screen, &mut side, a.as_ref(), &book, |k| {
        ready(k, "a", "A")
    });
    let (slot, generation, timing) = lock(&book)
        .pin(Path::new("a"), labels_revision(&labels("A")), 1)
        .unwrap();
    let skinned = ShownDecision {
        lifetime: 1,
        origin: TimeUs(0),
        timing,
        slot: Some((slot, generation)),
        built_in: None,
    };
    let builtin = ShownDecision {
        slot: None,
        ..skinned
    };
    let stale = ShownDecision {
        slot: Some((slot, generation + 1)),
        ..skinned
    };
    let mut dec = side.bundle().skin().prepare_decision();
    let control = this_thread();
    drop(std::hint::black_box(vec![1_u8; 8]));
    assert!(this_thread() > control, "the allocation was not counted");
    let mut build = |screen: &mut Direct, shown: &ShownDecision, active: Option<u64>| {
        let before = this_thread();
        let drawn = decision_build(
            screen,
            &mut dec,
            Some(side.store()),
            active,
            shown,
            TimeUs(1),
            &mut crate::dev::DecisionFaults::default(),
        );
        (drawn, this_thread() - before)
    };
    assert_eq!(
        build(&mut screen, &builtin, Some(1)),
        (DecisionDrawn::BuiltIn, 0)
    );
    let refused = DecisionDrawn::Refused(skin_model::BuildError::Kind);
    assert_eq!(build(&mut screen, &stale, Some(1)), (refused, 0));
    assert_eq!(build(&mut screen, &stale, None), (DecisionDrawn::Ended, 0));
    screen.decision_fault(false);
    let refused = DecisionDrawn::Refused(skin_model::BuildError::Kind);
    assert_eq!(build(&mut screen, &skinned, Some(1)), (refused, 0));
}

/// A decision build fault counts only the builds that call the skin: a
/// frame of a screen that ended (its slot's content gone) builds nothing
/// and takes no fault's number. `alloc3` allocates in the third real
/// build, after an ended attempt, never in the second; it fires once.
#[test]
fn a_build_fault_skips_an_ended_frame_alloc() {
    use crate::alloc_count::this_thread;
    let _turn = crate::warp_turn::take();
    let dir = skin_dir();
    let (mut screen, mut side, book) = side_of(&dir, false);
    let a = want("a", "A");
    until(&mut screen, &mut side, a.as_ref(), &book, |k| {
        ready(k, "a", "A")
    });
    let (slot, generation, timing) = lock(&book)
        .pin(Path::new("a"), labels_revision(&labels("A")), 1)
        .unwrap();
    let skinned = ShownDecision {
        lifetime: 1,
        origin: TimeUs(0),
        timing,
        slot: Some((slot, generation)),
        built_in: None,
    };
    let ended = ShownDecision {
        slot: Some((slot, generation + 1)),
        ..skinned
    };
    let mut dec = side.bundle().skin().prepare_decision();
    let mut faults = crate::dev::DecisionFaults::parse("alloc3");
    let control = this_thread();
    drop(std::hint::black_box(vec![1_u8; 8]));
    assert!(this_thread() > control, "the allocation was not counted");
    let mut build = |screen: &mut Direct, shown: &ShownDecision, active: Option<u64>| {
        let before = this_thread();
        let drawn = decision_build(
            screen,
            &mut dec,
            Some(side.store()),
            active,
            shown,
            TimeUs(1),
            &mut faults,
        );
        (drawn, this_thread() - before)
    };
    assert_eq!(
        build(&mut screen, &skinned, Some(1)),
        (DecisionDrawn::Built, 0)
    );
    assert_eq!(build(&mut screen, &ended, None), (DecisionDrawn::Ended, 0));
    assert_eq!(
        build(&mut screen, &skinned, Some(1)),
        (DecisionDrawn::Built, 0),
        "the ended attempt took a number"
    );
    assert_eq!(
        build(&mut screen, &skinned, Some(1)),
        (DecisionDrawn::Built, 1)
    );
    assert_eq!(faults.fired, 1);
}

/// R0.4: a skinned selection frame while a decision preparation runs on
/// the same screen (its job on the worker, then its slot filling) only
/// reads prepared state: its app work (the skin's build, design.md "Scope
/// of No Allocation") allocates nothing, as a steady selection frame's
/// does. The boundary's work and the GPU submission are outside the count.
#[test]
fn selection_frame_during_decision_prep_alloc() {
    use crate::alloc_count::this_thread;
    let _turn = crate::warp_turn::take();
    let dir = skin_dir();
    let sel_dir = crate::selection_skin::fixture();
    let mut r = crate::render_common::offscreen(TARGET[0], TARGET[1]);
    let sel = crate::selection_skin::fixture_bundle(&r, sel_dir.path(), "s.json");
    let token = r.install(ScreenKind::Selection, &sel, 1).unwrap();
    r.commit(token).unwrap();
    let mut logic = crate::selection_skin::SelectionLogic::new(&sel, 1);
    let (mut screen, mut side, book) = side_on(r, &dir, true, 2);
    let update = SelectionUpdate {
        lifetime: 1,
        revision: 1,
        list_revision: 1,
        page: one_line("select"),
        view: view_on("a", "A"),
        labels: crate::select::labels(game::ScoreTarget::Max),
        strip: StripText::default(),
        events: SelectionEvents::default(),
        settings: None,
        prefetched: None,
        cursor_chart: crate::chart_currency::CursorChart::Pending,
    };
    let mut k = 0_i64;
    let mut frame = |screen: &mut Direct, changed: bool| {
        k += 1;
        screen
            .menu
            .selection_build_count(&update, &mut logic, changed, TimeUs(k * 16_667))
    };
    let control = this_thread();
    drop(std::hint::black_box(vec![1_u8; 8]));
    assert!(this_thread() > control, "the allocation was not counted");
    assert_eq!(frame(&mut screen, true), 0, "first");
    assert_eq!(frame(&mut screen, false), 0, "steady");
    let a = want("a", "A");
    let mut during = Vec::new();
    quiet(&mut screen, &mut side, a.as_ref());
    during.push(frame(&mut screen, false));
    for _ in 0..60_000 {
        quiet(&mut screen, &mut side, a.as_ref());
        during.push(frame(&mut screen, false));
        if ready(&lock(&book), "a", "A") {
            break;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    assert!(ready(&lock(&book), "a", "A"));
    assert!(during.iter().all(|&n| n == 0), "during {during:?}");
}

/// A pinned decision skin frame while the labels are prepared again at
/// the frame boundaries (a resize re-prepares the pinned chart at the new
/// target): the decision screen's count holds exactly the allocation made
/// inside one of those frames' builds (the positive control, which fired
/// once), none of the preparation's work (design.md "Scope of No
/// Allocation").
#[test]
fn decision_frame_during_label_prep_alloc() {
    let dir = skin_dir();
    let rig = Rig::new(&dir);
    // The test double notes each build it makes; its notes reserved, so
    // only the screen's own work is in the count.
    rig.seen.timers.lock().unwrap().reserve(1 << 12);
    rig.seen.drew.lock().unwrap().reserve(1 << 12);
    rig.drawing("a", "A");
    let fired = rig.link.decision_faults_fired();
    rig.link
        .set_decision_faults(crate::dev::DecisionFaults::parse("alloc2"));
    rig.extent.publish(1_280, 720);
    assert!(wait_until(|| lock(&rig.book).current().0 == [1_280, 720]));
    let from = rig.seen.len();
    rig.skin_frames(from, 3);
    assert!(
        wait_until(|| ready(&lock(&rig.book), "a", "A")),
        "prepared again"
    );
    assert_eq!(fired(), 1, "the fault fired");
    rig.link.loading().show(one_line("loading"));
    rig.link.exit();
    let [r] = rig.decided.records()[..] else {
        panic!("{:?}", rig.decided.records());
    };
    assert_eq!(r.app, 1, "{r:?}");
    assert_eq!((r.skin, r.fell_back), (true, None), "{r:?}");
}

/// A lost decision screen built again by the recovery the game asks for
/// (`RenderLink::prepare`, no chart loaded, so no preparation builds it):
/// a build made to allocate before the loss and one after the rebuild are
/// both in the screen's one record, which the rebuild keeps.
#[test]
fn a_recovery_keeps_the_decision_screen_s_count() {
    let dir = skin_dir();
    let rig = Rig::new(&dir);
    // The test double notes each build it makes; its notes reserved, so
    // only the screen's own work is in the count.
    rig.seen.timers.lock().unwrap().reserve(1 << 12);
    rig.seen.drew.lock().unwrap().reserve(1 << 12);
    rig.drawing("a", "A");
    let fired = rig.link.decision_faults_fired();
    rig.link
        .set_decision_faults(crate::dev::DecisionFaults::parse("alloc1"));
    assert!(wait_until(|| fired() == 1), "the fault before the loss");
    assert_eq!(rig.seen.builds.load(Ordering::Acquire), 1);
    rig.rebuild().unwrap();
    assert_eq!(
        rig.seen.builds.load(Ordering::Acquire),
        2,
        "the recovery built the screen again"
    );
    rig.link
        .set_decision_faults(crate::dev::DecisionFaults::default());
    rig.skin_frames(rig.seen.len(), 3);
    assert_eq!(fired(), 0);
    rig.link
        .set_decision_faults(crate::dev::DecisionFaults::parse("alloc1"));
    assert!(wait_until(|| fired() == 1), "the fault after the rebuild");
    rig.skin_frames(rig.seen.len(), 3);
    rig.link.loading().show(one_line("loading"));
    rig.link.exit();
    let [r] = rig.decided.records()[..] else {
        panic!("{:?}", rig.decided.records());
    };
    assert_eq!(r.app, 2, "{r:?}");
    assert_eq!((r.skin, r.fell_back), (true, None), "{r:?}");
}

/// The slot of `book` pinned by `lifetime` at `generation`, its content
/// restored (not restoring).
fn restored_pin(book: &LabelBook, slot: usize, generation: u64, lifetime: u64) -> bool {
    matches!(
        book.state(slot),
        Some(LabelState::Pinned { generation: g, lifetime: l, restoring: false, .. })
            if *g == generation && *l == lifetime
    )
}

/// O3, O4: a rebuild with two pins, one of a lifetime that ended before a
/// boundary retired it and one of the active lifetime: the active pin is
/// the one restored (drawable on the new renderer), and the ended one is
/// freed.
#[test]
fn two_pin_rebuild_restores_the_active_pin() {
    let _turn = crate::warp_turn::take();
    let dir = skin_dir();
    let (mut screen, mut side, book) = side_of(&dir, false);
    let (a, b) = (want("a", "A"), want("b", "B"));
    until(&mut screen, &mut side, a.as_ref(), &book, |k| {
        ready(k, "a", "A")
    });
    until(&mut screen, &mut side, b.as_ref(), &book, |k| {
        ready(k, "b", "B")
    });
    let (sa, ..) = lock(&book)
        .pin(Path::new("a"), labels_revision(&labels("A")), 1)
        .unwrap();
    lock(&book).end(1);
    let (sb, gb, _) = lock(&book)
        .pin(Path::new("b"), labels_revision(&labels("B")), 2)
        .unwrap();
    assert!(matches!(side.rebuilt(&mut screen), Rebuilt::Restored));
    let k = lock(&book);
    assert!(
        matches!(k.state(sa), Some(LabelState::Free)),
        "the ended lifetime's pin kept: {k:?}"
    );
    assert!(restored_pin(&k, sb, gb, 2), "{k:?}");
    drop(k);
    assert!(side.store().content(sb, gb).is_some(), "B not restored");
}

/// O1, O2: the cursor back on a ready chart while another chart's job is
/// in flight supersedes that job: it never claims the older ready slot,
/// so both ready charts stay ready.
#[test]
fn return_to_a_cached_chart_supersedes_the_job() {
    let _turn = crate::warp_turn::take();
    let dir = skin_dir();
    let (mut screen, mut side, book) = side_of(&dir, false);
    let (a, x, b) = (want("a", "A"), want("x", "X"), want("b", "B"));
    until(&mut screen, &mut side, a.as_ref(), &book, |k| {
        ready(k, "a", "A")
    });
    until(&mut screen, &mut side, x.as_ref(), &book, |k| {
        ready(k, "x", "X")
    });
    let posts = side.posts;
    quiet(&mut screen, &mut side, b.as_ref());
    assert_eq!(side.posts, posts + 1, "B's job posted");
    // Boundaries long enough for B's job, had it gone on, to take a slot.
    for _ in 0..500 {
        quiet(&mut screen, &mut side, a.as_ref());
        if !ready(&lock(&book), "a", "A") {
            break;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    let k = lock(&book);
    assert!(ready(&k, "a", "A"), "A's slot taken: {k:?}");
    assert!(ready(&k, "x", "X"), "{k:?}");
    assert!(!ready(&k, "b", "B"), "B prepared after the return: {k:?}");
    drop(k);
    assert_eq!(side.posts, posts + 1);
}

/// O2: a newer request while the older one's slot is filling (its writes
/// not settled) cancels the fill: the slot is never published for the
/// old chart, cools as a cancelled one and is freed; the newer one is
/// prepared.
#[test]
fn newer_request_cancels_a_filling_slot() {
    let _turn = crate::warp_turn::take();
    let dir = skin_dir();
    let (mut screen, mut side, book) = side_of(&dir, false);
    let (c, d) = (want("c", "C"), want("d", "D"));
    screen.hold_settle = true;
    let mut filling = None;
    for _ in 0..60_000 {
        quiet(&mut screen, &mut side, c.as_ref());
        filling = side.store().filling();
        if filling.is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    let (slot, generation) = filling.expect("C's slot filling");
    quiet(&mut screen, &mut side, d.as_ref());
    assert_ne!(
        side.store().filling(),
        Some((slot, generation)),
        "C's fill kept"
    );
    screen.hold_settle = false;
    for _ in 0..60_000 {
        quiet(&mut screen, &mut side, d.as_ref());
        let k = lock(&book);
        assert!(!ready(&k, "c", "C"), "C published after D was asked: {k:?}");
        if ready(&k, "d", "D") {
            return;
        }
        drop(k);
        std::thread::sleep(Duration::from_millis(1));
    }
    panic!("D never ready: {:?}", lock(&book));
}

/// Two label sets of one chart made to share a digest: the second is
/// asked and prepared again (its strings differ), not taken as the first
/// one's ready slot.
#[test]
fn equal_digests_of_other_labels_are_prepared_again() {
    struct Unforce;
    impl Drop for Unforce {
        fn drop(&mut self) {
            crate::decision_side::FORCED_REVISION.set(None);
        }
    }
    let _turn = crate::warp_turn::take();
    crate::decision_side::FORCED_REVISION.set(Some(42));
    let _unforce = Unforce;
    let dir = skin_dir();
    let (mut screen, mut side, book) = side_of(&dir, false);
    let mut w = None;
    update_want(&mut w, &view_on("a", "A"));
    until(&mut screen, &mut side, w.as_ref(), &book, |k| {
        ready(k, "a", "A")
    });
    let first = w.as_ref().unwrap().strings.clone();
    update_want(&mut w, &view_on("a", "B"));
    let second = w.as_ref().unwrap().strings.clone();
    assert_ne!(first, second, "the want kept the first labels");
    let holds = |side: &DecisionSide, strings: &skin_model::DecisionStrings| {
        let k = lock(&book);
        (0..render::LABEL_SLOTS).any(|i| match k.state(i) {
            Some(LabelState::Ready { generation, .. }) => side
                .store()
                .content_of(i, *generation)
                .is_some_and(|c| c.strings() == strings),
            _ => false,
        })
    };
    for _ in 0..60_000 {
        quiet(&mut screen, &mut side, w.as_ref());
        if holds(&side, &second) {
            assert!(!holds(&side, &first), "the first labels still ready");
            return;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    panic!("the second labels never prepared: {:?}", lock(&book));
}

/// R4.4, O8: a resized skinned screen whose lifetime ended before the
/// render left it: its retired slot is freed (another target) and its
/// content goes, and the frames draw the page with no refusal, no
/// takeover and no notice.
#[test]
fn ended_resized_decision_draws_the_page_without_refusal() {
    let dir = skin_dir();
    let rig = Rig::new(&dir);
    let shown = rig.drawing("a", "A");
    let (slot, generation) = shown.slot.unwrap();
    rig.extent.publish(1_280, 720);
    assert!(wait_until(|| lock(&rig.book).current().0 == [1_280, 720]));
    lock(&rig.book).end(5);
    assert!(wait_until(|| {
        lock(&rig.book).state(slot).and_then(LabelState::generation) != Some(generation)
    }));
    let from = rig.seen.len();
    assert!(wait_until(|| rig.seen.pages(from, "page") >= 3));
    // The page mode took the screen: its layout prepared once, not at
    // each frame.
    assert!(
        rig.seen.relaid(from) <= 1,
        "the page laid out again at each frame: {}",
        rig.seen.relaid(from)
    );
    assert_eq!(rig.link.take_decision_refusal(), None, "a refusal noted");
    assert_eq!(rig.link.take_decision_takeover(), None);
    assert_eq!(rig.seen.removed.load(Ordering::Acquire), 0);
    assert!(lock(&rig.book).healthy());
    rig.link.exit();
    // Its record: the skin chosen, no fallback; the frames after its
    // content went counted apart and stamped so.
    let [r] = rig.decided.records()[..] else {
        panic!("{:?}", rig.decided.records());
    };
    assert_eq!((r.skin, r.fell_back, r.ended), (true, None, true), "{r:?}");
    assert!(r.ended_frames >= 3, "{r:?}");
    assert_eq!(r.page_frames, 0, "{r:?}");
    assert_eq!(r.presentation(), "skin");
    let stamps = rig.decided.stamps_of(r.lifetime);
    let ended = stamps
        .iter()
        .position(|s| *s == crate::measure::DecisionDrawnAs::Ended)
        .expect("an ended frame");
    assert!(
        stamps[ended..]
            .iter()
            .all(|s| *s == crate::measure::DecisionDrawnAs::Ended),
        "{stamps:?}"
    );
}

/// A capture due after the screen's labels went with its lifetime: the
/// resized screen's frames since (stamped `Ended`) are not taken, though
/// presented at and past its time, and it fails when the render thread
/// leaves the screen.
#[test]
fn ended_frames_are_not_captured() {
    use crate::dev::scenario::{Axis, CaptureState, Captures};
    use crate::measure::DecisionDrawnAs;
    let dir = skin_dir();
    let out = tempfile::tempdir().unwrap();
    let c = Captures::of(vec![(TimeUs(0), out.path().join("0.png"))]);
    c.set_axis(0, Axis::Decision(TimeUs(1_000_000)));
    c.arm(0);
    let clock = input::QpcClock::holdable();
    let rig = Rig::capturing(&dir, clock, &c);
    rig.prepared("a", "A");
    // The game's side: the capture bound at the choice, on the held clock.
    let origin = clock.hold();
    c.bind_decision(5, origin);
    let shown = rig.choose("a", "A", 5);
    assert_eq!(shown.origin, origin);
    rig.skin_frames(0, 3);
    let (slot, generation) = shown.slot.unwrap();
    rig.extent.publish(1_280, 720);
    assert!(wait_until(|| lock(&rig.book).current().0 == [1_280, 720]));
    lock(&rig.book).end(5);
    assert!(wait_until(|| {
        lock(&rig.book).state(slot).and_then(LabelState::generation) != Some(generation)
    }));
    // Every frame from here is drawn past the capture's time.
    clock.set(TimeUs(origin.0 + 1_500_000));
    let from = rig.decided.stamps_of(5).len();
    assert!(wait_until(|| rig.decided.stamps_of(5).len() >= from + 3));
    let since = rig.decided.stamps_of(5).split_off(from);
    assert!(
        since.iter().all(|s| *s == DecisionDrawnAs::Ended),
        "{since:?}"
    );
    assert!(
        matches!(c.status(0).unwrap().state, CaptureState::Deciding { .. }),
        "an ended frame taken: {:?}",
        c.status(0)
    );
    rig.link.exit();
    clock.run();
    assert!(wait_until(|| matches!(
        c.status(0).unwrap().state,
        CaptureState::Failed(_)
    )));
    let CaptureState::Failed(why) = c.status(0).unwrap().state else {
        panic!("{:?}", c.status(0));
    };
    assert_eq!(
        why,
        "its decision screen ended before a frame at 1000 ms on its decision axis"
    );
    let [r] = rig.decided.records()[..] else {
        panic!("{:?}", rig.decided.records());
    };
    assert!(r.ended_frames >= 3, "{r:?}");
}

/// R4.5, O8: a decision restore refused on a healthy device stands for
/// the run (its notice) when the rest of the rebuild then fails: a
/// chart's load lost again after the refused restore.
#[test]
fn decision_restore_refusal_stands_when_the_rebuild_fails() {
    let dir = skin_dir();
    let rig = Rig::new(&dir);
    rig.drawing("a", "A");
    rig.seen.refuse_restore.store(true, Ordering::Release);
    rig.seen.lose_loads.store(2, Ordering::Release);
    let chart = Arc::new(ChartBuilder::new(120_000).build().unwrap());
    assert!(rig.link.load(chart, None).is_err());
    let notice = rig.link.take_decision_refusal().expect("the refusal lost");
    assert!(notice.contains("not restored"), "{notice}");
    rig.link.exit();
}

/// R1.5, R4.6: a choice pinned before another preparation's refusal,
/// its decision message taken after it: the pinned presentation enters
/// on the installation kept for it and draws the skin; no takeover.
#[test]
fn delayed_entry_after_another_refusal_draws_the_pin() {
    let dir = skin_dir();
    let rig = Rig::new(&dir);
    rig.prepared("a", "A");
    let (slot, generation, timing) = lock(&rig.book)
        .pin(Path::new("a"), labels_revision(&labels("A")), 5)
        .unwrap();
    rig.refuse_another();
    let shown = ShownDecision {
        lifetime: 5,
        origin: rig.link.clock.now(),
        timing,
        slot: Some((slot, generation)),
        built_in: None,
    };
    let from = rig.seen.len();
    rig.link.leave_selection();
    rig.link.show_decision(one_line("page"), Some(shown));
    rig.skin_frames(from, 3);
    assert_eq!(rig.link.take_decision_takeover(), None);
    rig.link.exit();
}

/// O6, R4.4: a takeover is published under the lock the game ends a
/// lifetime under: held between its lifetime's check and its
/// publication, the book cannot be locked, so the lifetime cannot end
/// between them.
#[test]
fn takeover_published_under_the_lifetime_lock() {
    let dir = skin_dir();
    let rig = Rig::new(&dir);
    rig.drawing("a", "A");
    let gate = &rig.link.shared.takeover_gate;
    gate.hold(true);
    rig.seen.refuse_frame.store(true, Ordering::Release);
    assert!(wait_until(|| gate.waiting()));
    let free = rig.book.try_lock().is_ok();
    gate.hold(false);
    assert!(!free, "the lifetime could end before the publication");
    // Taken once published: the slot is read until it holds the takeover,
    // never at the gate's pass, which precedes the publication.
    let taken = Mutex::new(None);
    assert!(wait_until(|| {
        let t = rig.link.take_decision_takeover();
        let some = t.is_some();
        *taken.lock().unwrap() = t;
        some
    }));
    assert_eq!(gate.passed(), 1);
    let t = taken.into_inner().unwrap().expect("a takeover");
    assert_eq!(t.lifetime, game::DecisionLifetime(5));
    rig.link.exit();
}

/// A producer that refuses every line while `refuse` is set.
#[derive(Debug)]
struct Refusing {
    inner: Arc<dyn render::AttemptText>,
    refuse: Arc<AtomicBool>,
}

impl render::AttemptText for Refusing {
    fn layout(
        &self,
        req: &skin_model::TextRequest,
        em_px: f32,
        bounds: render::LineBounds,
    ) -> render::LineFit {
        self.inner.layout(req, em_px, bounds)
    }

    fn raster(&self, layout: &render::LineLayout, out: &mut [u8]) -> Result<(), render::SkinError> {
        if self.refuse.load(Ordering::Acquire) {
            return Err(render::SkinError {
                reason: "refused for the test".to_owned(),
            });
        }
        self.inner.raster(layout, out)
    }

    fn resident(&self) -> render::TextResidency {
        self.inner.resident()
    }
}

/// Supersession: B's job refused by its producer and its refusal queued
/// on the worker (the worker's wake seen), then the cursor back on A,
/// whose slot is ready: the boundary reconciles the changed request before
/// it takes any output, so B's obsolete refusal never reaches it: no
/// refusal (the kind not disabled), A's slot kept, no job for A.
#[test]
fn obsolete_refusal_before_return_to_a_cached_key_is_dropped() {
    let _turn = crate::warp_turn::take();
    let dir = skin_dir();
    let mut r = crate::render_common::offscreen(TARGET[0], TARGET[1]);
    let b = decision_bundle_in(&r, dir.path(), &default_font());
    let token = r.install(ScreenKind::Decision, &b, 1).unwrap();
    r.commit(token).unwrap();
    let mut screen = Direct {
        menu: MenuScreen::new(r, None),
        hold: false,
        hold_settle: false,
    };
    let book = LabelBook::shared(TARGET);
    let refuse = Arc::new(AtomicBool::new(false));
    let (stored_tx, stored_rx) = std::sync::mpsc::channel();
    let stored_tx = Mutex::new(stored_tx);
    let wake: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
        let _ = stored_tx.lock().unwrap().send(());
    });
    let producer = Arc::new(Refusing {
        inner: Arc::clone(b.text_producer().unwrap()),
        refuse: Arc::clone(&refuse),
    });
    let worker =
        render::LabelWorker::spawn(Arc::clone(b.skin()), Some(producer), Some(wake)).unwrap();
    let mut side = DecisionSide::with_worker(&b, &book, 1, &screen, worker).unwrap();
    let (a, bw) = (want("a", "A"), want("b", "B"));
    until(&mut screen, &mut side, a.as_ref(), &book, |k| {
        ready(k, "a", "A")
    });
    while stored_rx.try_recv().is_ok() {}
    refuse.store(true, Ordering::Release);
    let posts = side.posts;
    quiet(&mut screen, &mut side, bw.as_ref());
    assert_eq!(side.posts, posts + 1, "B's job posted");
    stored_rx
        .recv_timeout(Duration::from_secs(60))
        .expect("B's refusal queued");
    refuse.store(false, Ordering::Release);
    for _ in 0..3 {
        let at = side.boundary(&mut screen, a.as_ref());
        assert!(
            matches!(at, Boundary::Quiet),
            "B's obsolete refusal reached the boundary: {at:?}"
        );
    }
    let k = lock(&book);
    assert!(ready(&k, "a", "A"), "A's preparation lost: {k:?}");
    assert!(k.healthy());
    drop(k);
    assert_eq!(side.posts, posts + 1, "a job posted for A");
}

/// The target of slot `slot`'s key in `book`.
fn key_target(book: &LabelBook, slot: usize) -> Option<[u32; 2]> {
    match book.state(slot) {
        Some(
            LabelState::Ready { key, .. }
            | LabelState::Pinned { key, .. }
            | LabelState::Cooling { key, .. },
        ) => Some(key.target),
        _ => None,
    }
}

/// Whether a slot of `book` is ready with `chart` titled `title` under a
/// key of `target`.
fn ready_at(book: &LabelBook, chart: &str, title: &str, target: [u32; 2]) -> bool {
    let revision = labels_revision(&labels(title));
    (0..render::LABEL_SLOTS).any(|i| {
        matches!(book.state(i), Some(LabelState::Ready { key, .. })
            if key.chart == Path::new(chart) && key.revision == revision && key.target == target)
    })
}

/// Target identity: a rebuild while the screen is 1280x720, the screen
/// back at 1920x1080 before the next boundary: the book's target and the
/// rows follow the screen together, so the next chart is published under
/// a 1080p key (a 720p row plan under a 1080p book would never publish).
#[test]
fn rows_follow_the_target_after_a_rebuild() {
    let _turn = crate::warp_turn::take();
    let dir = skin_dir();
    let (mut screen, mut side, book) = side_of(&dir, false);
    let a = want("a", "A");
    until(&mut screen, &mut side, a.as_ref(), &book, |k| {
        ready(k, "a", "A")
    });
    screen.resize(1_280, 720);
    assert!(matches!(side.rebuilt(&mut screen), Rebuilt::Restored));
    screen.resize(TARGET[0], TARGET[1]);
    let b = want("b", "B");
    until(&mut screen, &mut side, b.as_ref(), &book, |k| {
        ready_at(k, "b", "B", TARGET)
    });
}

/// Target identity, R4.5: the screen made at its first size (1280x720),
/// the window resized to 1920x1080 and the pin taken there, then a
/// recovery: the live size is applied before the restore, so the restored
/// pin, the book and the rows all name 1080p, and no 720p raster sits
/// under a 1080p key.
#[test]
fn resized_then_recovered_restores_at_the_live_target() {
    let dir = skin_dir();
    let rig = Rig::sized(&dir, [1_280, 720]);
    rig.extent.publish(TARGET[0], TARGET[1]);
    assert!(wait_until(|| lock(&rig.book).current().0 == TARGET));
    let shown = rig.drawing("a", "A");
    let (slot, generation) = shown.slot.unwrap();
    assert_eq!(key_target(&lock(&rig.book), slot), Some(TARGET));
    rig.rebuild().unwrap();
    let from = rig.seen.len();
    rig.skin_frames(from, 3);
    let k = lock(&rig.book);
    assert!(restored_pin(&k, slot, generation, 5), "{k:?}");
    assert_eq!(
        key_target(&k, slot),
        Some(TARGET),
        "the pin restored at another target: {k:?}"
    );
    assert_eq!(k.current().0, TARGET);
    drop(k);
    lock(&rig.book).end(5);
    rig.cursor(2, "b", "B");
    assert!(
        wait_until(|| ready_at(&lock(&rig.book), "b", "B", TARGET)),
        "{:?}",
        lock(&rig.book)
    );
    rig.link.exit();
}

/// Target identity, R4.5: pinned at T (1080p), restored at U (720p) by a
/// recovery, the window back at T, then the lifetime's end: the slot's
/// key names U, the target its lines were rasterized at, so once retired
/// it is freed, never ready at T; the chart is prepared again at T.
#[test]
fn restored_at_another_target_is_never_ready_at_the_first() {
    let dir = skin_dir();
    let rig = Rig::new(&dir);
    let shown = rig.drawing("a", "A");
    let (slot, generation) = shown.slot.unwrap();
    rig.extent.publish(1_280, 720);
    assert!(wait_until(|| lock(&rig.book).current().0 == [1_280, 720]));
    rig.rebuild().unwrap();
    let from = rig.seen.len();
    rig.skin_frames(from, 3);
    assert_eq!(key_target(&lock(&rig.book), slot), Some([1_280, 720]));
    rig.extent.publish(TARGET[0], TARGET[1]);
    assert!(wait_until(|| lock(&rig.book).current().0 == TARGET));
    lock(&rig.book).end(5);
    assert!(
        wait_until(
            || lock(&rig.book).state(slot).and_then(LabelState::generation) != Some(generation)
        ),
        "the 720p raster made ready under 1080p: {:?}",
        lock(&rig.book)
    );
    rig.cursor(2, "a", "A");
    assert!(
        wait_until(|| ready_at(&lock(&rig.book), "a", "A", TARGET)),
        "{:?}",
        lock(&rig.book)
    );
    let k = lock(&rig.book);
    assert!(
        (0..render::LABEL_SLOTS)
            .all(|i| k.state(i).and_then(LabelState::generation) != Some(generation)),
        "{k:?}"
    );
    drop(k);
    rig.link.exit();
}

/// R4.5, O8: a recovery with both installations committed, the decision
/// kind's restore refused and the result kind's failing as the device
/// fails: the recovery returns the device's error, and the decision
/// refusal stands for the run (its notice, the kind disabled: nothing
/// prepared after a later recovery).
#[test]
fn recover_refusal_stands_when_the_result_restore_fails() {
    let dir = skin_dir();
    let rig = Rig::new(&dir);
    let (_result_dir, result) = super::result::fixed_skin();
    assert_eq!(
        rig.link
            .select(ScreenKind::Result, Some(result))
            .wait()
            .unwrap(),
        Preparation::Ready
    );
    rig.drawing("a", "A");
    rig.seen.refuse_restore.store(true, Ordering::Release);
    rig.seen.fail_result_restore.store(true, Ordering::Release);
    let e = rig.rebuild().expect_err("the result's restore failed");
    assert!(
        matches!(
            e,
            crate::render_side::ScreenError::Render(RenderError::DeviceLost)
        ),
        "{e:?}"
    );
    let notice = rig.link.take_decision_refusal().expect("the refusal lost");
    assert!(notice.contains("not restored"), "{notice}");
    assert!(!lock(&rig.book).healthy());
    rig.seen.refuse_restore.store(false, Ordering::Release);
    rig.seen.fail_result_restore.store(false, Ordering::Release);
    rig.link.prepare().unwrap();
    lock(&rig.book).end(5);
    rig.cursor(2, "b", "B");
    assert!(rig.link.fence(Duration::from_secs(60)));
    assert!(rig.link.fence(Duration::from_secs(60)));
    assert!(!ready(&lock(&rig.book), "b", "B"), "the kind not disabled");
    rig.link.exit();
}

// The decision skin through the player's flow.
mod flow;
// The decision skin inside the whole run, with the full configured set.
mod integrated;

/// The real render loop's frames, recorded by a scenario's frame sink:
/// the built-in selection page, the decision skin's frames, its refused
/// frame's fallback to the built-in presentation, and the loading state.
/// The selection, the decision screen and the loading state are each a
/// transition; the skin giving way to the fallback is a presentation
/// change inside the decision screen, not a span of its own. The skin's
/// artist line moves with its timer: frame by frame it is drawn further
/// right, its frame time advancing and its `screen` timer's start
/// constant, and the decision screen stays one span whose frames are the
/// frames presented under its lifetime.
#[test]
fn the_render_loop_records_selection_decision_and_its_fallback() {
    use crate::dev::transitions::{Record, Transitions};
    use crate::measure::{Drew, State};
    let dir = animated_skin_dir();
    let book = Transitions::with_capacity(64);
    let rig = Rig::recording(&dir, &book);
    rig.prepared("a", "A");
    let from = rig.seen.len();
    assert!(wait_until(|| rig.seen.pages(from, "select") >= 2));
    rig.choose("a", "A", 5);
    rig.skin_frames(0, 2);
    rig.seen.track.store(true, Ordering::Release);
    assert!(wait_until(|| {
        rig.seen
            .tracked
            .lock()
            .unwrap()
            .iter()
            .filter(|(_, _, left)| left.is_some())
            .count()
            >= 4
    }));
    rig.seen.track.store(false, Ordering::Release);
    let tracked: Vec<_> = rig
        .seen
        .tracked
        .lock()
        .unwrap()
        .iter()
        .filter_map(|&(now, screen, left)| left.map(|x| (now, screen, x)))
        .collect();
    let (first, last) = (tracked[0], tracked[tracked.len() - 1]);
    assert!(
        tracked.iter().all(|t| t.1.is_some() && t.1 == first.1),
        "one screen: {tracked:?}"
    );
    assert!(
        tracked.windows(2).all(|w| w[0].0 < w[1].0),
        "its time advances: {tracked:?}"
    );
    assert!(last.2 > first.2, "the artist line moved right: {tracked:?}");
    rig.seen.refuse_frame.store(true, Ordering::Release);
    assert!(wait_until(|| {
        rig.decided
            .stamps_of(5)
            .iter()
            .filter(|s| **s == crate::measure::DecisionDrawnAs::Fallback)
            .count()
            >= 2
    }));
    let from = rig.seen.len();
    rig.link.loading().show(one_line("loading"));
    assert!(wait_until(|| rig.seen.pages(from, "loading") >= 2));
    rig.link.exit();
    let records = book.records();
    let edges: Vec<_> = records
        .iter()
        .filter_map(|r| match r {
            Record::Edge(e) => Some((
                e.presentation,
                e.from.state,
                e.from.drew,
                e.to.state,
                e.to.drew,
                e.to.lifetime,
            )),
            _ => None,
        })
        .collect();
    assert_eq!(
        edges,
        [
            (
                false,
                State::Selection,
                Drew::BuiltIn,
                State::Decision,
                Drew::Skin,
                5
            ),
            (
                true,
                State::Decision,
                Drew::Skin,
                State::Decision,
                Drew::Fallback,
                5
            ),
            // No specialization is pending: the loading state's first
            // frame is its skin's presentation, of the rig's lifetime 0.
            (
                false,
                State::Decision,
                Drew::Fallback,
                State::Loading,
                Drew::Skin,
                0
            ),
        ],
        "{records:?}"
    );
    // The interval into the loading state ends at its span's first present.
    let into_loading = records.iter().find_map(|r| match r {
        Record::Edge(e) if e.to.state == State::Loading => Some(e.gap.to),
        _ => None,
    });
    let loading_first = records.iter().find_map(|r| match r {
        Record::Span(s) if s.stage.state == State::Loading => Some(s.first),
        _ => None,
    });
    assert_eq!(into_loading, loading_first, "{records:?}");
    assert!(into_loading.is_some());
    // The moving skin and its fallback are one span: every frame presented
    // under the decision screen's lifetime, no more.
    let spans: Vec<_> = records
        .iter()
        .filter_map(|r| match r {
            Record::Span(s) if s.stage.state == State::Decision => Some(s),
            _ => None,
        })
        .collect();
    let [span] = spans[..] else {
        panic!("one decision span: {records:?}");
    };
    assert_eq!(span.stage.lifetime, 5);
    assert_eq!(
        span.frames,
        u32::try_from(rig.decided.stamps_of(5).len()).unwrap(),
        "{records:?}"
    );
}

/// Play's skin pending, the first frame's hold bounded by a bound no test
/// reaches.
fn pend_play(rig: &Rig) {
    let answer = rig.link.pend(ScreenKind::Play).wait();
    assert_eq!(answer.unwrap(), Preparation::Ready);
    rig.link
        .shared
        .hold_bound
        .store(3_600_000_000, Ordering::SeqCst);
}

/// A held loading lifetime of chart `title` begun and published, nothing
/// of it drawn: its number.
fn begin_held(rig: &Rig, title: &str) -> u64 {
    rig.link
        .begin_loading_held(&super::chosen(title), None, None);
    rig.link.loading().show(one_line("loading"));
    rig.link.loading_lifetime()
}

/// The held lifetime revealed, as the decision screen's deadline does.
fn reveal(rig: &Rig) {
    rig.link.reveal_loading();
    rig.link.loading().show(one_line("loading"));
}

/// B7: a reveal after the decision skin's last presented frame, play's
/// skin pending and not ready (its early staging missed), draws its first
/// loading frame at once: nothing held.
// Revert: the hold kept for `Skin` -> held passes counted, no loading
// page drawn.
#[test]
fn a_miss_after_a_skin_fade_draws_at_once() {
    let dir = skin_dir();
    let rig = Rig::new(&dir);
    pend_play(&rig);
    rig.prepared("a", "A");
    begin_held(&rig, "A");
    rig.choose("a", "A", 5);
    rig.skin_frames(0, 3);
    let (held, from) = (rig.link.held_passes(), rig.seen.len());
    reveal(&rig);
    assert!(wait_until(|| rig.seen.pages(from, "loading") >= 2));
    assert_eq!(rig.link.held_passes(), held, "nothing held");
    rig.link.exit();
}

/// B8a: where the last presented decision frame was the built-in page,
/// the first loading frame's hold stays.
// Revert: the hold dropped for `BuiltIn` -> a loading page drawn.
#[test]
fn the_built_in_decision_keeps_the_hold() {
    let rig = Rig::bare(crate::warp_turn::take(), input::QpcClock::start());
    pend_play(&rig);
    begin_held(&rig, "A");
    rig.link.show_decision(one_line("page"), None);
    assert!(wait_until(|| rig.seen.pages(0, "page") >= 3));
    let (held, from) = (rig.link.held_passes(), rig.seen.len());
    reveal(&rig);
    assert!(wait_until(|| rig.link.held_passes() >= held + 5));
    assert_eq!(rig.seen.pages(from, "loading"), 0, "held");
    rig.link.exit();
}

/// B8b: where a takeover replaced the decision skin with the built-in
/// page, the first loading frame's hold stays: the reveal lands right
/// after the takeover's first frame, the refused one, presented, with no
/// decision frame after it.
// Revert: the refused frame recorded under the decision mode, as the
// skin's -> a loading page drawn at once.
#[test]
fn a_takeover_keeps_the_hold() {
    let dir = skin_dir();
    let rig = Rig::new(&dir);
    pend_play(&rig);
    rig.prepared("a", "A");
    begin_held(&rig, "A");
    rig.choose("a", "A", 5);
    rig.skin_frames(0, 3);
    let shared = std::sync::Arc::clone(&rig.link.shared);
    let [before_token, _, before_stamp] = &shared.frame_gates;
    /// Lets every frame go when dropped, a failing test's included.
    struct LetGo<'a>(&'a [crate::render_side::TestGate; 3]);
    impl Drop for LetGo<'_> {
        fn drop(&mut self) {
            for gate in self.0 {
                gate.hold(false);
            }
        }
    }
    let _let_go = LetGo(&shared.frame_gates);
    // A skin frame held after its draw; the next frame's build refused.
    before_stamp.hold(true);
    assert!(wait_until(|| before_stamp.waiting()));
    before_token.hold(true);
    rig.seen.refuse_frame.store(true, Ordering::Release);
    before_stamp.hold(false);
    assert!(wait_until(|| before_token.waiting()));
    // The refused frame drawn, held before its record; the reveal sent.
    before_stamp.hold(true);
    before_token.hold(false);
    assert!(wait_until(|| before_stamp.waiting()));
    assert!(!rig.seen.refuse_frame.load(Ordering::Acquire), "refused");
    let (held, from) = (rig.link.held_passes(), rig.seen.len());
    reveal(&rig);
    before_stamp.hold(false);
    assert!(wait_until(|| rig.link.held_passes() >= held + 5));
    assert_eq!(rig.seen.pages(from, "loading"), 0, "held");
    assert_eq!(
        rig.decided.stamps_of(5).last().copied(),
        Some(crate::measure::DecisionDrawnAs::Fallback),
        "the refused frame was the last decision frame"
    );
    rig.link.exit();
}

/// B16a: while the skinned decision draws a held lifetime with an early
/// staging, the lifetime's loading text is prepared on that staging.
// Revert: the `Mode::Decision` arm removed -> no text asked.
#[test]
fn loading_text_during_the_skinned_decision() {
    let dir = skin_dir();
    let rig = Rig::new(&dir);
    pend_play(&rig);
    rig.seen.texts.lock().unwrap().reserve(64);
    rig.prepared("a", "A");
    let lifetime = begin_held(&rig, "A");
    rig.choose("a", "A", 5);
    rig.skin_frames(0, 3);
    let mut ticket = rig.link.early_sender().begin_early(super::bundle());
    let e = ticket.request();
    let a = ticket.wait_until(None, || false).unwrap().unwrap();
    assert_eq!(a.preparation, Preparation::Ready);
    assert!(wait_until(|| rig
        .seen
        .texts
        .lock()
        .unwrap()
        .contains(&(lifetime, Some(e)))));
    let from = rig.seen.len();
    rig.skin_frames(from, 2);
    rig.link.exit();
}

/// #650: play's skin pending, its early staging answered while the
/// decision screen draws as its built-in page, the held lifetime revealed
/// by the render thread at its armed deadline: the first loading frame the
/// staged skin draws carries the skin's own chart text, its title slot
/// drawn in red at its place ([`crate::render_decl::TITLE`]); frames before
/// it are the engine's pending presentation, a page of the load's lines,
/// which draws nothing of the skin. (The installed skin's case, whose text
/// the decision screen never asks, is
/// `an_armed_reveals_first_skin_frame_has_its_text`.)
#[test]
fn the_first_staged_frame_after_a_built_in_decision_has_its_text() {
    let rig = Rig::bare(crate::warp_turn::take(), input::QpcClock::start());
    pend_play(&rig);
    begin_held(&rig, "A");
    rig.link.show_decision(one_line("page"), None);
    assert!(wait_until(|| rig.seen.pages(0, "page") >= 2));
    let skin_dir = tempfile::tempdir().unwrap();
    let (bundle, _text) = crate::render_decl::bundle(
        &crate::render_common::offscreen(TARGET[0], TARGET[1]),
        skin_dir.path(),
        &crate::render_decl::Look {
            chart_text: true,
            ..crate::render_decl::Look::left([255, 0, 0, 255])
        },
    );
    let mut ticket = rig.link.early_sender().begin_early(bundle);
    let a = ticket.wait_until(None, || false).unwrap().unwrap();
    assert_eq!(a.preparation, Preparation::Ready);
    // Due at once: the render thread's first pass after the arm reveals.
    let at = rig.link.clock.now();
    rig.link.arm_reveal(at, at);
    assert!(wait_until(|| !rig.seen.staged.lock().unwrap().is_empty()));
    let staged = rig.seen.staged.lock().unwrap().clone();
    rig.link.exit();
    let (_, title) = staged[0];
    assert!(title, "the first staged frame drew no title: {staged:?}");
}
