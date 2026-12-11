//! The selection skin on a real screen, on WARP through the render thread
//! (dev-tools: the screen reports its selection frames and text).

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use game::Preparation;
use input::QpcClock;
use skin_model::{RowKey, RowKind, RowScore, RowView, ScreenKind, SelectionPlace, SelectionView};

use super::super::{MakeScreen, measure, view, wait_until};
use super::update_of;
use crate::menu_screen::MenuScreen;
use crate::render_side::{FrameSink, RenderLink, Screen, spawn};

/// What a real screen's frames show: the selection frame's quads and the
/// lines the skin's text asked for.
#[derive(Clone, Default)]
struct Frames(Arc<Mutex<Vec<Frame>>>);

/// One frame: its selection quads, the lines asked for, its device,
/// whether it was presented, for the first frames how many pixels differ
/// from the top-left one (what it drew over the clear colour), and the
/// strip's lines with whether the frame drew them.
type Frame = (
    Option<usize>,
    Vec<String>,
    u64,
    bool,
    Option<usize>,
    (Vec<String>, bool),
);

/// The frames whose pixels [`Frames`] reads back.
const READ_BACK: usize = 3;

impl FrameSink for Frames {
    fn frame(&mut self, screen: &dyn Screen, drawn: &crate::measure::Drawn<'_>) {
        let quads = screen.selection_quads().map(|q| q.len());
        let (lines, _) = screen.selection_requests();
        let mut frames = self.0.lock().unwrap();
        let lit = (frames.len() < READ_BACK)
            .then(|| screen.read_back())
            .flatten()
            .map(|(_, _, px)| {
                let (pixels, _) = px.as_chunks::<4>();
                let corner = pixels[0];
                pixels.iter().filter(|p| **p != corner).count()
            });
        frames.push((
            quads,
            lines,
            screen.device(),
            drawn.timing.presented(),
            lit,
            screen.selection_strip(),
        ));
    }
}

/// The pacing of a [`Lossy`] screen: while `pace` is set, each frame wait
/// takes one of `permits`, holding until there is one.
#[derive(Default)]
struct Gate {
    pace: AtomicBool,
    permits: AtomicU32,
    /// The waits begun.
    waits: AtomicU32,
    /// Set while a wait holds for want of a permit.
    held: AtomicBool,
}

impl Gate {
    /// Holds the render thread in its next frame wait.
    fn hold(&self) {
        self.pace.store(true, Ordering::Release);
        self.check(wait_until(|| self.held.load(Ordering::Acquire)));
    }

    /// Grants the held render thread one frame and waits until it holds
    /// in the frame wait after it.
    fn step(&self) {
        let before = self.waits.load(Ordering::Acquire);
        self.permits.store(1, Ordering::Release);
        self.check(wait_until(|| {
            self.waits.load(Ordering::Acquire) > before
                && self.held.load(Ordering::Acquire)
                && self.permits.load(Ordering::Acquire) == 0
        }));
    }

    /// Releases the render thread before failing, so that it can exit.
    fn check(&self, held: bool) {
        if !held {
            self.pace.store(false, Ordering::Release);
        }
        assert!(held, "the render thread did not hold in its frame wait");
    }
}

/// A [`MenuScreen`] whose next selection frame fails as a lost device
/// while `lose` is set (a real device loss: the screen is built again on a
/// new device), whose next selection frame is reported not presented while
/// `skip` is set (as the renderer skips an offscreen frame whose previous
/// frame the GPU has not done in time, a slow WARP on a loaded machine),
/// and whose frames `gate` paces. While `bad_month` is set, its next
/// selection frame is given readouts whose month is 13, out of its
/// field's range.
struct Lossy {
    menu: MenuScreen,
    lose: Arc<AtomicBool>,
    skip: Arc<AtomicBool>,
    gate: Arc<Gate>,
    bad_month: Arc<AtomicBool>,
}

impl Screen for Lossy {
    fn load(
        &mut self,
        chart: &bms_model::Chart,
        section: Option<&eval::Section>,
    ) -> Result<(), render::RenderError> {
        self.menu.load(chart, section)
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
    ) -> Result<Preparation, render::RenderError> {
        self.menu.install(kind, skin, request)
    }
    fn installation(&self, kind: ScreenKind) -> Option<render::Installation> {
        self.menu.installation(kind)
    }
    fn restore(
        &mut self,
        kind: ScreenKind,
        installation: &render::Installation,
    ) -> Result<(), render::RenderError> {
        self.menu.restore(kind, installation)
    }
    fn remove(&mut self, kind: ScreenKind) {
        self.menu.remove(kind);
    }
    fn publish_chart_absent(
        &mut self,
        target: render::ChartTarget,
    ) -> Result<skin_model::chart_image::ChartTable, render::RenderError> {
        self.menu.publish_chart_absent(target)
    }
    fn pool(&self) -> Option<render::PoolLayout> {
        self.menu.pool()
    }
    fn pool_table(
        &self,
        generation: u64,
        slot: u16,
    ) -> Option<skin_model::chart_image::ChartTable> {
        self.menu.pool_table(generation, slot)
    }
    fn write_pool_slot(
        &mut self,
        generation: u64,
        slot: u16,
        fits: [Option<&skin_model::chart_image::Fitted>; 2],
    ) -> Result<(), render::PoolWriteError> {
        self.menu.write_pool_slot(generation, slot, fits)
    }
    fn regrow_pool(&mut self) {
        self.menu.regrow_pool();
    }
    fn retained_atlases(
        &self,
        kind: skin_model::ScreenKind,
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
    fn wait(&self) -> bool {
        let gate = &self.gate;
        gate.waits.fetch_add(1, Ordering::AcqRel);
        while gate.pace.load(Ordering::Acquire) {
            if gate
                .permits
                .try_update(Ordering::AcqRel, Ordering::Acquire, |n| n.checked_sub(1))
                .is_ok()
            {
                break;
            }
            gate.held.store(true, Ordering::Release);
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        gate.held.store(false, Ordering::Release);
        !self.menu.paced() || self.menu.wait()
    }
    fn paced(&self) -> bool {
        self.gate.pace.load(Ordering::Acquire) || self.menu.paced()
    }
    fn build(&mut self, f: &render::FrameInput<'_>) -> Result<(), skin_model::BuildError> {
        self.menu.build(f)
    }
    fn draw(&mut self) -> Result<render::FrameTiming, render::RenderError> {
        self.menu.draw()
    }
    fn text(&mut self, lines: &[&str]) -> Result<bool, render::RenderError> {
        self.menu.text(lines)
    }
    fn menu(
        &mut self,
        page: &crate::menu_screen::MenuPage,
        changed: bool,
    ) -> Result<render::FrameTiming, render::RenderError> {
        self.menu.menu(page, changed)
    }
    fn selection(
        &mut self,
        update: &crate::selection_skin::SelectionUpdate,
        logic: Option<&mut crate::selection_skin::SelectionLogic>,
        changed: bool,
        now: bms_model::TimeUs,
        mut app: skin_model::AppReadouts,
    ) -> Result<crate::selection_skin::SelectionDrawn, render::RenderError> {
        if self.lose.swap(false, Ordering::AcqRel) {
            return Err(render::RenderError::SurfaceLost);
        }
        if logic.is_some() && self.bad_month.swap(false, Ordering::AcqRel) {
            app.local.month = 13;
        }
        let mut drawn = self.menu.selection(update, logic, changed, now, app)?;
        if self.skip.swap(false, Ordering::AcqRel) {
            drawn.timing.outcome = render::FrameOutcome::Retry;
        }
        Ok(drawn)
    }
    fn selection_requests(&self) -> (Vec<String>, usize) {
        self.menu.selection_requests()
    }
    fn selection_strip(&self) -> (Vec<String>, bool) {
        self.menu.selection_strip()
    }
    fn selection_quads(&self) -> Option<Vec<skin_model::Quad>> {
        self.menu.selection_quads()
    }
    fn selection_observations(&self) -> Option<Vec<skin_model::ElementObservation>> {
        self.menu.selection_observations()
    }
    fn selection_views(&self) -> u64 {
        self.menu.selection_views()
    }
    fn selection_layouts(&self) -> [u64; 2] {
        self.menu.selection_layouts()
    }
    fn begin_selection_prefetch(
        &mut self,
        update: &crate::selection_skin::SelectionUpdate,
        logic: &mut crate::selection_skin::SelectionLogic,
    ) -> bool {
        self.menu.begin_selection_prefetch(update, logic)
    }
    fn selection_prefetch_ready(&self) -> bool {
        self.menu.selection_prefetch_ready()
    }
    fn selection_prefetch_lost(&self) -> bool {
        self.menu.selection_prefetch_lost()
    }
    fn adopt_selection_prefetch(
        &mut self,
        update: &crate::selection_skin::SelectionUpdate,
        logic: &mut crate::selection_skin::SelectionLogic,
    ) -> bool {
        self.menu.adopt_selection_prefetch(update, logic)
    }
    fn cancel_selection_prefetch(&mut self) {
        self.menu.cancel_selection_prefetch();
    }
    fn upload_boundary(
        &mut self,
        past: &mut dyn render::UploadGate,
        slice: std::time::Duration,
    ) -> render::Uploaded {
        self.menu.upload_boundary(past, slice)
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

/// A render thread on a WARP menu screen whose renderer refuses its first
/// selection frame, or its first selection text with `text` (`None`:
/// neither), and its frames.
fn warp_link(fault: Option<bool>) -> (RenderLink, Frames) {
    let (link, frames, ..) = lossy_link(fault);
    (link, frames)
}

/// [`warp_link`] on [`Lossy`] screens, with their `lose` and `skip` flags.
fn lossy_link(fault: Option<bool>) -> (RenderLink, Frames, Arc<AtomicBool>, Arc<AtomicBool>) {
    lossy_link_with(fault, &Arc::default())
}

/// [`lossy_link`], its screens' selection frames given readouts out of
/// range while `bad_month` is set.
fn lossy_link_with(
    fault: Option<bool>,
    bad_month: &Arc<AtomicBool>,
) -> (RenderLink, Frames, Arc<AtomicBool>, Arc<AtomicBool>) {
    let frames = Frames::default();
    let (link, lose, skip) = lossy_spawn(fault, bad_month, Box::new(frames.clone()));
    (link, frames, lose, skip)
}

/// A render thread on [`Lossy`] WARP screens as [`lossy_link_with`]
/// makes it, its frames given to `sink`, with the screens' `lose` and
/// `skip` flags.
pub(super) fn lossy_spawn(
    fault: Option<bool>,
    bad_month: &Arc<AtomicBool>,
    sink: Box<dyn FrameSink>,
) -> (RenderLink, Arc<AtomicBool>, Arc<AtomicBool>) {
    let bad_month = Arc::clone(bad_month);
    let lose = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&lose);
    let skip = Arc::new(AtomicBool::new(false));
    let skipping = Arc::clone(&skip);
    let built = Arc::new(AtomicBool::new(false));
    let make: MakeScreen = Box::new(move |_| {
        let r = render::Renderer::new(
            render::Target::Offscreen {
                width: 1_920,
                height: 1_080,
            },
            render::AdapterChoice::Warp,
        )?;
        let mut s = MenuScreen::new(r, Some(render::text::Fonts::runtime()?));
        // The first screen only: a screen built again draws as it can.
        if let Some(text) = fault.filter(|_| !built.swap(true, Ordering::AcqRel)) {
            s.renderer_mut().refuse_next_selection(text);
        }
        Ok(Box::new(Lossy {
            menu: s,
            lose: Arc::clone(&flag),
            skip: Arc::clone(&skipping),
            gate: Arc::default(),
            bad_month: Arc::clone(&bad_month),
        }) as Box<dyn Screen>)
    });
    let clock = QpcClock::start();
    let link = spawn(make, None, None, clock, view(), measure(clock), sink).unwrap();
    (link, lose, skip)
}

fn row(key: RowKey, kind: RowKind, title: &str) -> RowView {
    RowView {
        key,
        kind,
        index: None,
        title: title.to_owned(),
        subtitle: String::new(),
        artist: String::new(),
        level: String::new(),
        level_value: 0,
        difficulty: None,
        score: RowScore::Unplayed,
        features: None,
        random: false,
    }
}

/// A view of the all-charts row, a folder and a chart at `place` with
/// `query`, the cursor on the first.
pub(super) fn listed(place: SelectionPlace, query: &str) -> SelectionView {
    let folder = skin_model::FolderId::new(std::path::PathBuf::from("曲集"));
    SelectionView {
        rows: vec![
            row(RowKey::All, RowKind::All { charts: 2 }, ""),
            row(
                RowKey::Folder(folder),
                RowKind::Folder { charts: 1 },
                "曲集",
            ),
            row(
                RowKey::Chart(std::path::PathBuf::from("a.bms")),
                RowKind::Chart,
                "譜面の名前",
            ),
        ],
        cursor: Some(0),
        position: None,
        place,
        query: query.to_owned(),
        selected: None,
        list_revision: 0,
        totals: Default::default(),
        ln_mode: bms_model::LnMode::Ln,
    }
}

/// The fixture skin built for a WARP target.
fn skin() -> (tempfile::TempDir, Arc<render::SkinBundle>) {
    skin_of("s.json")
}

/// The Lua fixture's skin `entry` (its JSON or its Lua) built for a WARP
/// target.
fn skin_of(entry: &str) -> (tempfile::TempDir, Arc<render::SkinBundle>) {
    let dir = crate::selection_skin::lua_fixture();
    let limits = crate::render_common::offscreen(1_920, 1_080);
    let skin = crate::selection_skin::fixture_bundle(&limits, dir.path(), entry);
    (dir, skin)
}

/// The selection skin installed on a real screen, JSON or Lua, draws each
/// update with the player's labels, folder names and the query as they
/// are: the all-charts row's label, the place's text at All, in the
/// results and in a folder, and the search's text; without the skin the
/// same updates draw the page, and no selection frame.
#[test]
fn the_installed_skin_draws_each_place_with_the_players_labels() {
    for entry in ["s.json", "s.luaskin"] {
        let (_dir, skin) = skin_of(entry);
        let (link, frames) = warp_link(None);
        assert_eq!(
            link.select(ScreenKind::Selection, Some(Arc::clone(&skin)))
                .wait()
                .unwrap(),
            Preparation::Ready,
            "{entry}"
        );
        link.enter_selection(1);
        let asked = |lines: &[&str]| {
            wait_until(|| {
                frames.0.lock().unwrap().iter().any(|(quads, asked, ..)| {
                    quads.is_some_and(|n| n > 0)
                        && lines.iter().all(|l| asked.iter().any(|a| a == l))
                })
            })
        };
        let places = [
            (
                SelectionPlace::All,
                "",
                vec!["全譜面", "全譜面 > ", "曲集", "譜面の名前"],
            ),
            (SelectionPlace::Results, "abc", vec!["検索結果 > ", "abc"]),
            (
                SelectionPlace::Folder(vec!["曲集".to_owned(), "下の階".to_owned()]),
                "",
                vec!["曲集 > 下の階 > "],
            ),
        ];
        for (revision, (place, query, lines)) in (1..).zip(places) {
            link.show_selection(update_of(1, revision, listed(place, query)));
            assert!(
                asked(&lines),
                "{entry}: {lines:?}: {:?}",
                frames.0.lock().unwrap().last()
            );
        }
        assert_eq!(link.take_selection_refusal(), None, "{entry}");
        link.exit();
    }

    // No skin installed: the page, and no selection frame.
    let (link, frames) = warp_link(None);
    link.enter_selection(1);
    link.show_selection(update_of(1, 1, listed(SelectionPlace::All, "")));
    assert!(wait_until(|| frames.0.lock().unwrap().len() > 3));
    assert!(frames.0.lock().unwrap().iter().all(|(q, ..)| q.is_none()));
    link.exit();
}

/// An update of `revision` whose page is lines of text no frame drew
/// before.
fn with_page(revision: u64) -> crate::selection_skin::SelectionUpdate {
    use crate::menu_screen::{LineStyle, MenuLine, MenuPage};
    let mut u = update_of(1, revision, listed(SelectionPlace::All, ""));
    u.page = MenuPage {
        lines: ["FALLBACK PAGE", "ＷＷＷＷＷＷＷＷ", "the built-in page"]
            .into_iter()
            .map(|text| MenuLine {
                text: text.to_owned(),
                style: LineStyle::Title,
            })
            .collect(),
        caret: None,
    };
    u
}

/// A selection frame or its text refused on a healthy device presents
/// the page prepared with the update in that very frame, removes the skin
/// from the screen and from what a screen built again restores, and says
/// why once: after a real device loss, the screen built again on another
/// device draws the page, never the skin.
#[test]
fn a_refused_selection_frame_or_text_falls_back_for_the_run() {
    for text in [false, true] {
        let (_dir, skin) = skin();
        let (link, frames, lose, skip) = lossy_link(Some(text));
        assert_eq!(
            link.select(ScreenKind::Selection, Some(skin))
                .wait()
                .unwrap(),
            Preparation::Ready
        );
        link.enter_selection(1);
        link.show_selection(with_page(1));
        let why = Mutex::new(None);
        assert!(wait_until(|| {
            let mut why = why.lock().unwrap();
            if why.is_none() {
                *why = link.take_selection_refusal();
            }
            why.is_some()
        }));
        let why = why.into_inner().unwrap().unwrap();
        assert_eq!(why.contains("development fault"), text, "{why}");
        // The refused frame, the first drawn, presented the page: its
        // refusal is said before the frame sink sees it.
        assert!(wait_until(|| !frames.0.lock().unwrap().is_empty()));
        let (_, _, device, presented, lit, _) = frames.0.lock().unwrap()[0].clone();
        assert!(presented, "{text}");
        assert!(lit.is_some_and(|n| n > 500), "{text}: {lit:?}");
        // From then on the page.
        let drawn = frames.0.lock().unwrap().len();
        assert!(wait_until(|| frames.0.lock().unwrap().len() > drawn + 2));
        assert!(
            frames.0.lock().unwrap()[drawn..]
                .iter()
                .all(|(q, ..)| q.is_none())
        );
        // The device lost: the screen built again on another restores no
        // selection skin, and draws the page. Its first frame is skipped,
        // as a slow GPU skips an offscreen frame: a frame skipped draws
        // nothing, the skin neither, and the page draws in the frames
        // presented.
        lose.store(true, Ordering::Release);
        assert!(wait_until(|| link.failed()));
        skip.store(true, Ordering::Release);
        link.prepare().unwrap();
        link.show_selection(with_page(2));
        let other = |f: &Frame| f.2 != device;
        assert!(wait_until(|| frames
            .0
            .lock()
            .unwrap()
            .iter()
            .filter(|f| other(f) && f.3)
            .count()
            > 2));
        let after: Vec<Frame> = frames
            .0
            .lock()
            .unwrap()
            .iter()
            .filter(|f| other(f))
            .cloned()
            .collect();
        assert!(after.iter().all(|(q, ..)| q.is_none()), "{text}");
        assert!(after.iter().any(|f| !f.3), "{text}: no frame skipped");
        assert_eq!(link.take_selection_refusal(), None);
        link.exit();
    }
}

/// A readout out of its field's range (month 13) refuses the selection
/// frame on the production path: the frame presents the page, the refusal
/// says why, and from then on the page draws, the skin gone for the run.
#[test]
fn an_invalid_readout_falls_back_for_the_run() {
    let (_dir, skin) = skin();
    let bad = Arc::new(AtomicBool::new(true));
    let (link, frames, ..) = lossy_link_with(None, &bad);
    assert_eq!(
        link.select(ScreenKind::Selection, Some(skin))
            .wait()
            .unwrap(),
        Preparation::Ready
    );
    link.enter_selection(1);
    link.show_selection(with_page(1));
    let why = Mutex::new(None);
    assert!(wait_until(|| {
        let mut why = why.lock().unwrap();
        if why.is_none() {
            *why = link.take_selection_refusal();
        }
        why.is_some()
    }));
    let why = why.into_inner().unwrap().unwrap();
    assert!(
        why.contains(&skin_model::BuildError::InvalidReadouts.to_string()),
        "{why}"
    );
    assert!(!bad.load(Ordering::Acquire));
    assert!(wait_until(|| !frames.0.lock().unwrap().is_empty()));
    let (quads, _, _, presented, lit, _) = frames.0.lock().unwrap()[0].clone();
    assert!(presented);
    assert_eq!(quads, None);
    assert!(lit.is_some_and(|n| n > 500), "{lit:?}");
    let drawn = frames.0.lock().unwrap().len();
    assert!(wait_until(|| frames.0.lock().unwrap().len() > drawn + 2));
    assert!(
        frames.0.lock().unwrap()[drawn..]
            .iter()
            .all(|(q, ..)| q.is_none())
    );
    link.exit();
}

/// The select screen frames a script's `drawn` step counts are the
/// presented ones only: a frame skipped behind a slow GPU shows nothing,
/// so a frame dump waiting on it would have nothing to write.
#[test]
fn only_presented_select_frames_count_as_drawn() {
    let (link, frames, _, skip) = lossy_link(None);
    link.enter_selection(1);
    link.show_selection(with_page(1));
    assert!(wait_until(|| !frames.0.lock().unwrap().is_empty()));
    skip.store(true, Ordering::Release);
    let n = frames.0.lock().unwrap().len();
    assert!(wait_until(|| frames.0.lock().unwrap().len() > n + 2));
    assert!(frames.0.lock().unwrap().iter().any(|f| !f.3));
    // The sink sees a frame before it is counted.
    assert!(wait_until(|| {
        let presented = frames.0.lock().unwrap().iter().filter(|f| f.3).count();
        usize::try_from(link.selection_drawn()).unwrap() == presented
    }));
    link.exit();
}

/// What a selection frame of the settings fixture showed: numbers 57 and
/// 12 as drawn, the system volume's graph's width, and the views the skin
/// had taken by then.
#[derive(Clone, Debug, PartialEq)]
struct SettingsSeen {
    numbers: Vec<i64>,
    graph: Option<f32>,
    views: u64,
}

/// Each selection frame's [`SettingsSeen`].
#[derive(Clone, Default)]
struct SettingsFrames(Arc<Mutex<Vec<SettingsSeen>>>);

impl FrameSink for SettingsFrames {
    fn frame(&mut self, screen: &dyn Screen, _drawn: &crate::measure::Drawn<'_>) {
        let (Some(observed), Some(quads)) =
            (screen.selection_observations(), screen.selection_quads())
        else {
            return;
        };
        let numbers = observed.iter().filter_map(|o| o.value).collect();
        // The graph is the fixture's last element.
        let graph = observed
            .last()
            .filter(|o| o.outcome == skin_model::Outcome::Sampled)
            .and_then(|o| quads.get(o.quad_start as usize))
            .map(|q| q.rect[2]);
        self.0.lock().unwrap().push(SettingsSeen {
            numbers,
            graph,
            views: screen.selection_views(),
        });
    }
}

/// C13 (player half) and C14: through the player's startup settings, its
/// settings keys' values, the select screen's update and the render
/// thread's frame on WARP, a loaded `system_volume` shows the source's
/// number of the `f32` that plays and its exact ratio, the gain playing
/// unchanged; F4 (the key and background volumes, so neither 57 nor 17
/// moves), F6 and F5 on selection each show in the one frame granted
/// after the key, with no view taken.
#[test]
fn the_settings_show_the_gain_that_plays_and_follow_the_keys() {
    let _serial = crate::imports::tests::serial();
    use game::{Adjust, AppRig as _};
    let dir = crate::selection_skin::settings_fixture();
    let limits = crate::render_common::offscreen(1_920, 1_080);
    let skin = crate::selection_skin::fixture_bundle(&limits, dir.path(), "s.json");
    // The width of graph 17 for the gain `n / d`, 1 000 wide.
    let width = |n: u64, d: u64| (1_000.0 * n as f64 / d as f64) as f32;
    for (gain, number, ratio) in [
        (0.7649_f32, 76, (12_832_893, 1 << 24)),
        (0.01, 1, (5_368_709, 1 << 29)),
        (0.45, 45, (7_549_747, 1 << 24)),
    ] {
        let frames = SettingsFrames::default();
        let gate = Arc::new(Gate::default());
        let paced = Arc::clone(&gate);
        let make: MakeScreen = Box::new(move |_| {
            let r = render::Renderer::new(
                render::Target::Offscreen {
                    width: 1_920,
                    height: 1_080,
                },
                render::AdapterChoice::Warp,
            )?;
            Ok(Box::new(Lossy {
                menu: MenuScreen::new(r, Some(render::text::Fonts::runtime()?)),
                lose: Arc::default(),
                skip: Arc::default(),
                gate: Arc::clone(&paced),
                bad_month: Arc::default(),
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
            Box::new(frames.clone()),
        )
        .unwrap();
        assert_eq!(
            link.select(ScreenKind::Selection, Some(Arc::clone(&skin)))
                .wait()
                .unwrap(),
            Preparation::Ready
        );
        let mut settings = game::Settings {
            device: game::DeviceSettings::default(),
            player: game::PlayerSettings::default(),
        };
        settings.device.system_volume = gain;
        // The key and background volumes the keys step: F4 moves the key
        // volume (background 0.999 is at 100 %), never the system volume.
        settings.device.key_volume = 0.2;
        settings.device.background_volume = 0.999;
        let charts = tempfile::tempdir().unwrap();
        let (sel, _) = crate::selection::tests::tree(charts.path(), &[&["a.bms"]]);
        let seen = || frames.0.lock().unwrap().clone();
        let shows = |numbers: [i64; 2], graph: f32| {
            wait_until(|| {
                seen().last().is_some_and(|s| {
                    s.numbers == numbers && s.graph.is_some_and(|g| (g - graph).abs() < 0.01)
                })
            })
        };
        crate::tests::on_rig_with(settings, link, |rig, _| {
            rig.adjust = None;
            rig.selection = Some(sel);
            rig.entered_selection();
            let tuning = Arc::clone(rig.controls.tuning());
            assert!(
                shows([number, 0], width(ratio.0, ratio.1)),
                "{gain}: {:?}",
                seen().last()
            );
            // The audio's gain is the loaded one, exactly.
            assert_eq!(
                tuning.volume(game::Channel::System).to_bits(),
                gain.to_bits()
            );
            if gain != 0.7649 {
                return;
            }
            // Each key pressed while the render thread holds in its frame
            // wait, before it reads the settings, then exactly one frame
            // granted: that frame shows the key.
            gate.hold();
            let views = seen().last().unwrap().views;
            let next = |key| {
                let before = seen().len();
                let pressed = tuning.adjust(key);
                gate.step();
                let after = seen();
                (pressed, after.len() - before, after.last().cloned())
            };
            // F4: the key volume 20 + 5, the system volume, 57 and 17
            // unchanged; then F6 and F5: the display offset 1 ms, then 0.
            let steps = [
                (next(Adjust::VolumeUp), [76, 0]),
                (next(Adjust::DisplayOffsetUp), [76, 1]),
                (next(Adjust::DisplayOffsetDown), [76, 0]),
            ];
            assert_eq!(tuning.get().key.percent, 25);
            assert_eq!(
                tuning.volume(game::Channel::System).to_bits(),
                gain.to_bits()
            );
            gate.pace.store(false, Ordering::Release);
            let graph = width(ratio.0, ratio.1);
            for ((pressed, drawn, frame), numbers) in steps {
                assert!(pressed, "{numbers:?}");
                assert_eq!(drawn, 1, "{numbers:?}: {frame:?}");
                let frame = frame.unwrap();
                assert_eq!(frame.numbers, numbers, "{frame:?}");
                assert!(
                    frame.graph.is_some_and(|g| (g - graph).abs() < 0.01),
                    "{frame:?}"
                );
                // No view was taken for any of them.
                assert_eq!(frame.views, views, "{frame:?}");
            }
        });
    }
}

/// The runtime fixture's `entry`, with the runtime its import kept, built
/// for a WARP target.
fn scripted(
    entry: &str,
) -> (
    tempfile::TempDir,
    Arc<render::SkinBundle>,
    crate::screens::ScriptSlot,
) {
    let dir = crate::selection_skin::runtime_fixture();
    let limits = crate::render_common::offscreen(1_920, 1_080).atlas_limits();
    let (skin, script) = crate::selection_skin::fixture_scripted(
        limits,
        dir.path(),
        entry,
        crate::screens::ScriptBudget::Unlimited,
    );
    (dir, skin, script)
}

/// The quads of the newest frame once `frames` has `more` frames after
/// the `seen` it had.
fn quads_after(frames: &Frames, seen: usize, more: usize) -> Option<usize> {
    assert!(wait_until(|| frames.0.lock().unwrap().len() >= seen + more));
    frames.0.lock().unwrap().last().and_then(|f| f.0)
}

/// The selection skin's runtime runs in each frame on a real screen
/// between the frame's preparation and its build: its callback's image
/// draws, one quad more than the same skin without its runtime, whose
/// callback has its constant (false). Before a play the game thread's
/// acknowledgment parks it; while the play's interval is open no frame
/// takes it (its callback's constant draws, and it makes no call); after
/// the interval closes the screen takes it again, its Lua state kept
/// (docs/stage3.md S7-07; design.md "beatoraja Lua Skins"). The run's
/// end retires it.
#[test]
fn the_runtime_draws_each_frame_and_rests_through_a_play() {
    let _serial = crate::imports::tests::serial();
    let shown = |link: &RenderLink, frames: &Frames, lifetime: u64| {
        link.enter_selection(lifetime);
        link.show_selection(update_of(lifetime, 1, listed(SelectionPlace::All, "")));
        let seen = frames.0.lock().unwrap().len();
        quads_after(frames, seen, 3).unwrap()
    };
    // Without its runtime.
    let (_dir, skin, _) = scripted("rt.luaskin");
    let (link, frames) = warp_link(None);
    link.select(ScreenKind::Selection, Some(skin))
        .wait()
        .unwrap();
    let constant = shown(&link, &frames, 1);
    link.exit();

    let (_dir, skin, script) = scripted("rt.luaskin");
    let gone = Arc::new(AtomicBool::new(false));
    script.on_vm_drop(&gone);
    let (link, frames) = warp_link(None);
    assert_eq!(
        link.select_with(ScreenKind::Selection, Some(skin), script)
            .wait()
            .unwrap(),
        Preparation::Ready
    );
    assert_eq!(
        link.scripts().parked(ScreenKind::Selection),
        Some((0, false))
    );
    assert_eq!(shown(&link, &frames, 1), constant + 1);
    assert_eq!(link.scripts().parked(ScreenKind::Selection), None, "taken");

    // A choice leaves selection; the play's preparation acknowledges.
    link.leave_selection();
    assert!(link.park_scripts());
    let (calls, _) = link.scripts().parked(ScreenKind::Selection).unwrap();
    assert!(calls >= 3, "{calls}");
    let interval = link.scripts().open_interval();
    assert_eq!(shown(&link, &frames, 2), constant);
    assert_eq!(
        link.scripts().parked(ScreenKind::Selection),
        Some((calls, false)),
        "no call while the interval is open"
    );

    let _closed = interval.close();
    let seen = frames.0.lock().unwrap().len();
    assert_eq!(quads_after(&frames, seen, 3), Some(constant + 1));
    link.leave_selection();
    assert!(link.park_scripts());
    let (after, _) = link.scripts().parked(ScreenKind::Selection).unwrap();
    assert!(after > calls, "resumed: {after} after {calls}");
    // The run's end, no interval open, retires it on the game thread.
    assert!(!gone.load(Ordering::Acquire));
    link.exit();
    assert!(gone.load(Ordering::Acquire));
}

/// A runtime whose callback never returns stops after its budget frames,
/// and the screen keeps drawing its frames with the callback's constant
/// (docs/stage3.md S7-07's gate), the stop's notice on its strip
/// (design.md "beatoraja Lua Skins", failures), through a new update and
/// a device loss with the screen built again for the same lifetime. A
/// later visit of the stopped runtime shows the notice again.
#[test]
fn a_runtime_past_its_budget_stops_and_the_screen_draws_on() {
    let _serial = crate::imports::tests::serial();
    let notice = crate::screens::ScriptStop::Budget.notice();
    let strip_of = |frames: &Frames| frames.0.lock().unwrap().last().unwrap().5.clone();
    let (_dir, skin, script) = scripted("stop.luaskin");
    let (link, frames, lose, _) = lossy_link(None);
    link.select_with(ScreenKind::Selection, Some(skin), script)
        .wait()
        .unwrap();
    link.enter_selection(1);
    link.show_selection(update_of(1, 1, listed(SelectionPlace::All, "")));
    let seen = frames.0.lock().unwrap().len();
    let drawn = quads_after(&frames, seen, 8);
    assert!(drawn.is_some_and(|n| n > 0));
    let seen = frames.0.lock().unwrap().len();
    assert_eq!(quads_after(&frames, seen, 3), drawn);
    assert_eq!(link.take_selection_refusal(), None);
    assert_eq!(strip_of(&frames), (vec![notice.to_owned()], true));
    // A new update lays the strip out again: the notice stays.
    link.show_selection(update_of(1, 2, listed(SelectionPlace::All, "")));
    let seen = frames.0.lock().unwrap().len();
    let _ = quads_after(&frames, seen, 3);
    assert_eq!(strip_of(&frames), (vec![notice.to_owned()], true));
    // The device lost: the screen built again for the same lifetime lays
    // the strip out from the state, the notice with it.
    let device = frames.0.lock().unwrap().last().unwrap().2;
    lose.store(true, Ordering::Release);
    assert!(wait_until(|| link.failed()));
    link.prepare().unwrap();
    link.show_selection(update_of(1, 3, listed(SelectionPlace::All, "")));
    let recovered = |frames: &Frames| {
        frames
            .0
            .lock()
            .unwrap()
            .iter()
            .filter(|f| f.2 != device && f.3 && f.0.is_some())
            .count()
    };
    assert!(wait_until(|| recovered(&frames) > 2));
    let last = frames.0.lock().unwrap().last().unwrap().clone();
    assert_ne!(last.2, device);
    assert_eq!(last.0, drawn);
    assert_eq!(last.5, (vec![notice.to_owned()], true));
    link.leave_selection();
    assert!(link.park_scripts());
    assert_eq!(
        link.scripts().parked(ScreenKind::Selection).map(|(_, s)| s),
        Some(true)
    );
    // Back on the screen: a new state, the stopped runtime resumed.
    link.enter_selection(2);
    link.show_selection(update_of(2, 1, listed(SelectionPlace::All, "")));
    let seen = frames.0.lock().unwrap().len();
    assert_eq!(quads_after(&frames, seen, 3), drawn);
    assert_eq!(strip_of(&frames), (vec![notice.to_owned()], true));
    link.exit();
}

/// The render thread failing while a play's interval is open destroys no
/// VM: the runtime stays parked in the cell the link shares, and only the
/// game thread's retirement with the interval's token destroys it
/// (design.md "beatoraja Lua Skins", Quiescence acknowledged).
#[test]
fn a_render_failure_in_a_play_leaves_the_runtime_to_the_game_thread() {
    let _serial = crate::imports::tests::serial();
    let (_dir, skin, script) = scripted("rt.luaskin");
    let gone = Arc::new(AtomicBool::new(false));
    script.on_vm_drop(&gone);
    let (link, frames) = warp_link(None);
    link.select_with(ScreenKind::Selection, Some(skin), script)
        .wait()
        .unwrap();
    link.enter_selection(1);
    link.show_selection(update_of(1, 1, listed(SelectionPlace::All, "")));
    let _ = quads_after(&frames, 0, 3);
    link.leave_selection();
    assert!(link.park_scripts());
    let interval = link.scripts().open_interval();
    link.send(crate::render_side::RenderMsg::Panic);
    assert!(wait_until(|| link.scripts().orphaned()));
    assert!(!gone.load(Ordering::Acquire));
    assert!(link.scripts().inactive().is_none());
    link.scripts()
        .retire(crate::screens::Quiet::Closed(interval.close()));
    assert!(gone.load(Ordering::Acquire));
    assert_eq!(
        link.exit(),
        crate::render_side::RenderEnd::Panicked("the render thread fails (a test)".to_owned())
    );
}

/// A menu page (the loading or practice page) taken before selection's
/// cleanup keeps the select screen's state, its runtime checked out; the
/// acknowledgment before recording opens parks it (design.md "beatoraja
/// Lua Skins", Quiescence acknowledged).
#[test]
fn a_menu_page_before_selections_cleanup_leaves_the_runtime_to_the_acknowledgment() {
    let _serial = crate::imports::tests::serial();
    let (_dir, skin, script) = scripted("rt.luaskin");
    let (link, frames) = warp_link(None);
    link.select_with(ScreenKind::Selection, Some(skin), script)
        .wait()
        .unwrap();
    link.enter_selection(1);
    link.show_selection(update_of(1, 1, listed(SelectionPlace::All, "")));
    let _ = quads_after(&frames, 0, 3);
    assert_eq!(
        link.scripts().parked(ScreenKind::Selection),
        None,
        "taken by the screen"
    );
    link.send(crate::render_side::RenderMsg::Menu(Box::default()));
    assert!(link.fence(std::time::Duration::from_secs(10)));
    assert_eq!(
        link.scripts().parked(ScreenKind::Selection),
        None,
        "after the menu"
    );
    link.leave_selection();
    assert!(link.fence(std::time::Duration::from_secs(10)));
    assert_eq!(
        link.scripts().parked(ScreenKind::Selection),
        None,
        "the select screen's state holds its runtime"
    );
    assert!(link.park_scripts());
    assert!(link.scripts().parked(ScreenKind::Selection).is_some());
    link.exit();
}

/// The whole frames (dev-tools, the S7-07d gate): a selection lifetime's
/// frames stay together across its updates and are reported only when it
/// ends, not at every message the render thread takes.
#[test]
fn a_selections_updates_keep_its_whole_frames() {
    let _serial = crate::imports::tests::serial();
    let (_dir, skin, script) = scripted("rt.luaskin");
    let (link, frames) = warp_link(None);
    link.select_with(ScreenKind::Selection, Some(skin), script)
        .wait()
        .unwrap();
    link.enter_selection(1);
    link.show_selection(update_of(1, 1, listed(SelectionPlace::All, "")));
    let seen = frames.0.lock().unwrap().len();
    assert!(quads_after(&frames, seen, 3).is_some());
    let before = link.frames_probe().select;
    assert_eq!(before.0, Some(1));
    for revision in 2..5 {
        link.show_selection(update_of(1, revision, listed(SelectionPlace::All, "")));
        let seen = frames.0.lock().unwrap().len();
        assert!(quads_after(&frames, seen, 2).is_some());
    }
    let after = link.frames_probe().select;
    assert_eq!(after.0, Some(1), "kept across updates");
    assert!(after.1 > before.1, "{before:?} then {after:?}");
    link.leave_selection();
    assert!(wait_until(|| link.frames_probe().select.0.is_none()));
    link.exit();
}

/// What a recording sink saw of each frame: its stage, whether it was
/// presented, and the moving image's left edge (`MOVING`'s size).
type Moving = Arc<Mutex<Vec<(crate::measure::Stage, bool, Option<f32>)>>>;

/// The moving image's width and height in the selection fixture.
const MOVING: [f32; 2] = [37.0, 23.0];

/// A scenario's recording sink with the frames it saw noted beside it.
struct Recording {
    sink: crate::dev::scenario::ScenarioFrames,
    seen: Moving,
}

impl FrameSink for Recording {
    fn frame(&mut self, screen: &dyn Screen, drawn: &crate::measure::Drawn<'_>) {
        self.sink.frame(screen, drawn);
        let left = screen.selection_quads().and_then(|qs| {
            qs.iter()
                .find(|q| {
                    (q.rect[2] - MOVING[0]).abs() < 0.5 && (q.rect[3] - MOVING[1]).abs() < 0.5
                })
                .map(|q| q.rect[0])
        });
        self.seen
            .lock()
            .unwrap()
            .push((drawn.stage, drawn.timing.presented(), left));
    }
}

/// A selection skin's timers advancing and a new revision of its update
/// keep its span (design.md "Shortening Launch-Based Checks", transition
/// record): the fixture's image moves with the screen's timer, frame by
/// frame further right, and a second update of the same lifetime comes
/// in between; the record holds one span of that lifetime whose frames
/// are the frames presented under it, and no record between them.
#[test]
fn a_selection_skin_s_timers_and_updates_keep_its_span() {
    use crate::dev::transitions::{Record, Transitions};
    use crate::measure::State;
    let dir = crate::selection_skin::lua_fixture();
    let lua = std::fs::read_to_string(dir.path().join("s.luaskin")).unwrap();
    // An hour's way across, longer than any run of the test: the image's
    // animation loops at its end, and the screen's timer runs from the
    // clock's start, so a shorter one could wrap between frames of a test
    // starved for seconds.
    let moving = format!(
        "skin.destination = {{\n  {{ id = \"b\", dst = {{ {{ time = 0, x = 100, y = 500, w = {w}, h = {h} }}, \
         {{ time = 3600000, x = 1500, y = 500, w = {w}, h = {h} }} }} }},",
        w = MOVING[0],
        h = MOVING[1]
    );
    assert_eq!(lua.matches("skin.destination = {").count(), 1);
    std::fs::write(
        dir.path().join("moving.luaskin"),
        lua.replace("skin.destination = {", &moving),
    )
    .unwrap();
    let limits = crate::render_common::offscreen(1_920, 1_080);
    let skin = crate::selection_skin::fixture_bundle(&limits, dir.path(), "moving.luaskin");
    let book = Transitions::with_capacity(64);
    let seen: Moving = Arc::default();
    let sink = Recording {
        sink: crate::dev::scenario::ScenarioFrames::recording(
            crate::dev::scenario::Captures::of(Vec::new()),
            book.clone(),
        ),
        seen: Arc::clone(&seen),
    };
    let bad_month = Arc::new(AtomicBool::new(false));
    let (link, _, _) = lossy_spawn(None, &bad_month, Box::new(sink));
    assert_eq!(
        link.select(ScreenKind::Selection, Some(skin))
            .wait()
            .unwrap(),
        Preparation::Ready
    );
    // The screen's timer from the clock's start, so the image moves at once.
    let entered = |revision| {
        let mut u = update_of(1, revision, listed(SelectionPlace::All, ""));
        u.events.entered = bms_model::TimeUs(0);
        u.events.changed = bms_model::TimeUs(0);
        u
    };
    let moved = |n: usize| {
        wait_until(|| {
            seen.lock()
                .unwrap()
                .iter()
                .filter(|(_, presented, left)| *presented && left.is_some())
                .count()
                >= n
        })
    };
    link.enter_selection(1);
    link.show_selection(entered(1));
    assert!(moved(3));
    link.show_selection(entered(2));
    assert!(moved(6));
    link.exit();
    let seen = seen.lock().unwrap().clone();
    let lefts: Vec<f32> = seen
        .iter()
        .filter_map(|(_, p, l)| l.filter(|_| *p))
        .collect();
    assert!(
        lefts.windows(2).all(|w| w[0] <= w[1]) && lefts.last() > lefts.first(),
        "the image moves right: {lefts:?}"
    );
    let presented = seen
        .iter()
        .filter(|(s, p, _)| *p && s.state == State::Selection && s.lifetime == 1)
        .count();
    let records = book.records();
    let spans: Vec<_> = records
        .iter()
        .filter_map(|r| match r {
            Record::Span(s) if s.stage.state == State::Selection && s.stage.lifetime == 1 => {
                Some(s)
            }
            _ => None,
        })
        .collect();
    let [span] = spans[..] else {
        panic!("one span of selection 1: {records:?}");
    };
    assert_eq!(
        span.frames,
        u32::try_from(presented).unwrap(),
        "{records:?}"
    );
    assert!(
        !records.iter().any(|r| matches!(r, Record::Edge(e)
            if e.from.state == State::Selection && e.from.lifetime == 1
                && e.to.state == State::Selection && e.to.lifetime == 1)),
        "no record between its frames: {records:?}"
    );
}
