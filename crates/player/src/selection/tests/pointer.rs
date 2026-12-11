//! Pointer input on a selection skin through the game's threads (design.md
//! "Input", **Pointer input**): the test thread is the window, feeding its
//! capture and the menu queue as the window does, and the game thread,
//! running the select screen's looks; the render thread is a real one over
//! stub screens that build the real model of
//! [`pointer_fixture`](crate::selection_skin::pointer_fixture), and answers
//! each batch and drag on what it last built. Holding the render thread
//! ([`hold`], [`grant`]) leaves its frames on the update it took before.

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use bms_model::TimeUs;
use game::AppRig as _;
use skin_model::{Button, RowRef, RowRefKind, ScreenKind, SelectionPlace};

use super::{Selection, panel_key, panel_keys, settle, tree};
use crate::controls::Controls;
use crate::play::PlayerRig;
use crate::pointer::{Built, Capture, Dispatched, PointerAct, PointerRequest, PointerShared};
use crate::render_side::tests::{Installers, wait_until};
use crate::select::{MenuInput, MenuKey, MenuQueue};

use Dispatched::{Drag, Input, Notch, Press};
use PointerAct::{Cover, Key, MoveTo, Nothing, Rows, Volume};
use game::CoverKind;

/// The window's side: its capture of the mouse, the pointer's shared state
/// and the menu queue it admits presses and notches into.
struct Window {
    capture: Capture,
    shared: Arc<PointerShared>,
    menu: Arc<MenuQueue>,
}

impl Window {
    /// The pointer moved to `at`.
    fn to(&mut self, c: &Controls, at: [i32; 2]) {
        let word = self.shared.word();
        self.capture.moved(&self.shared, at, word, c.scene());
    }

    /// `button` pressed at `at`, and held.
    fn down(&mut self, c: &Controls, at: [i32; 2], button: Button) {
        self.to(c, at);
        let word = self.shared.word();
        let menu = &self.menu;
        self.capture
            .button(&self.shared, button, true, word, c.scene(), |i| {
                menu.push_stamped(i, None)
            });
    }

    /// `button` released.
    fn up(&mut self, c: &Controls, button: Button) {
        let word = self.shared.word();
        let menu = &self.menu;
        self.capture
            .button(&self.shared, button, false, word, c.scene(), |i| {
                menu.push_stamped(i, None)
            });
    }

    /// `button` pressed at `at` and released.
    fn click(&mut self, c: &Controls, at: [i32; 2], button: Button) {
        self.down(c, at, button);
        self.up(c, button);
    }

    /// The wheel turned `notches` toward the user (a row down each).
    #[expect(clippy::cast_precision_loss, reason = "a few notches")]
    fn wheel(&mut self, c: &Controls, notches: i32) {
        let word = self.shared.word();
        let menu = &self.menu;
        self.capture
            .wheel(&self.shared, -(notches as f32), word, c.scene(), |i| {
                menu.push_stamped(i, None)
            });
    }

    /// The window's focus changed to `focused`, as the window reports it.
    fn focus(&mut self, c: &Controls, focused: bool) {
        self.capture
            .focus_changed(&self.shared, focused, |f| c.focus(f));
    }

    /// `key` typed.
    fn key(&self, key: MenuKey) {
        self.menu.push(MenuInput::Key(key));
    }
}

// The fixture's points (y-down target pixels; window pixels are the
// target's), each inside one target only.

/// Slot `i`'s point, right of every element drawn over the rows.
const fn slot(i: i32) -> [i32; 2] {
    [1_700, 140 + 100 * i]
}

/// Row `row`'s point while the build that answers has the cursor on
/// `cursor`: the center slot (3) holds the cursor's row.
fn row(cursor: usize, row: usize) -> [i32; 2] {
    let i = i32::try_from(3 + row).unwrap() - i32::try_from(cursor).unwrap();
    assert!((0..7).contains(&i), "row {row} is not drawn");
    slot(i)
}

/// Nothing is drawn here.
const EMPTY: [i32; 2] = [1_500, 1_000];
/// Event 12, the order.
const ORDER: [i32; 2] = [150, 225];
/// Event 15, play.
const PLAY: [i32; 2] = [150, 325];
/// Event 315, practice.
const PRACTICE: [i32; 2] = [150, 425];
/// Search text 30's input box: right-aligned at x 900, 400 wide, so its
/// box runs from 500; this is `x − w/2`.
const SEARCH: [i32; 2] = [700, 60];
/// The second search text's input box, x 1 000 to 1 300 and y 0 to 30,
/// past the first's.
const SEARCH_B: [i32; 2] = [1_200, 15];
/// Event 13 over the first search box, outside the second.
const MODE_ON_A: [i32; 2] = [620, 55];
/// Event 13 over the second search box, outside the first.
const MODE_ON_B: [i32; 2] = [1_070, 15];
/// Event 13 over the list slider's travel, at v = 0.42.
const MODE_ON_SLIDER: [i32; 2] = [520, 920];
/// Event 13 over slot 4.
const MODE_ON_ROW: [i32; 2] = [1_320, 530];
/// Event 331 over slot 4.
const COVER_ON_ROW: [i32; 2] = [1_420, 530];
/// Event 340 over slot 4.
const JUDGE_ON_ROW: [i32; 2] = [1_520, 530];
/// Inside the hover image's `mouseRect`.
const HOVER: [i32; 2] = [150, 1_010];
/// The hover image's region.
const HOVER_RECT: [f32; 4] = [100.0, 1_000.0, 179.0, 37.0];

/// The list slider's travel at `v`‰.
const fn list_slider(v: i32) -> [i32; 2] {
    [100 + v, 920]
}

/// Slider 17's travel (over slot 5) at `v`‰.
const fn volume_at(v: i32) -> [i32; 2] {
    [1_050 + v / 5, 630]
}

/// The point of slider 18 (the key volume) at `v` per mille, over slot 4.
const fn key_at(v: i32) -> [i32; 2] {
    [1_050 + v / 5, 540]
}

/// The point of slider 19 (the background volume) at `v` per mille, over
/// slot 5.
const fn background_at(v: i32) -> [i32; 2] {
    [1_400 + v / 5, 640]
}

/// The system volume the rig plays at: slider 17 shows it.
const GAIN: f32 = 0.45;
/// The key and background volumes the rig plays at: sliders 18 and 19.
const KEY: f32 = 0.2;
const BACKGROUND: f32 = 0.999;

/// The settings a selection skin shows, which slider 17 needs to draw; the
/// gain it shows is the rig's ([`GAIN`]).
fn shown() -> skin_model::SelectionSettings {
    skin_model::SelectionSettings {
        display_offset_ms: 0,
        system_volume: skin_model::VolumeReading::of_gain(GAIN),
        key_volume: skin_model::VolumeReading::of_gain(KEY),
        background_volume: skin_model::VolumeReading::of_gain(BACKGROUND),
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
    }
}

/// `f` on a rig of the game's threads with `sel` on its select screen,
/// the render thread drawing [`pointer_fixture`] (slider 17 drawn with
/// `volume`) and taking the pointer, entered with `panels`' level if given,
/// the settings shown and its first update drawn; the system volume at
/// [`GAIN`]; the library's scan paused, so the list changes only as the
/// test changes it.
///
/// [`pointer_fixture`]: crate::selection_skin::pointer_fixture
fn on_pointer<R>(
    sel: Selection,
    volume: bool,
    panels: Option<input::PanelLevel>,
    f: impl FnOnce(&mut PlayerRig<'_>, &mut Window, &Installers) -> R,
) -> R {
    let dir = crate::selection_skin::pointer_fixture(volume);
    on_pointer_from(&dir, sel, panels, false, f)
}

/// [`on_pointer`] on the skin in `dir`, the rig's adjustments' driver
/// kept when `driver` (otherwise none, as before the first play's).
fn on_pointer_from<R>(
    dir: &tempfile::TempDir,
    sel: Selection,
    panels: Option<input::PanelLevel>,
    driver: bool,
    f: impl FnOnce(&mut PlayerRig<'_>, &mut Window, &Installers) -> R,
) -> R {
    on_pointer_gated(dir, sel, panels, driver, None, f)
}

/// [`on_pointer_from`], the rig's audio thread held by `gate` while it is.
fn on_pointer_gated<R>(
    dir: &tempfile::TempDir,
    mut sel: Selection,
    panels: Option<input::PanelLevel>,
    driver: bool,
    gate: Option<Arc<crate::dev::AudioGate>>,
    f: impl FnOnce(&mut PlayerRig<'_>, &mut Window, &Installers) -> R,
) -> R {
    let limits = skin_model::AtlasLimits {
        max_side: 4_096,
        max_layers: 16,
        reserved_layers: render::RESERVED_LAYERS,
    };
    let (skin, _) = crate::selection_skin::fixture_scripted(
        limits,
        dir.path(),
        "s.json",
        crate::screens::ScriptBudget::Unlimited,
    );
    let screens = Installers::default();
    let render = screens.spawn_bare();
    assert_eq!(
        render
            .select(ScreenKind::Selection, Some(skin))
            .wait()
            .unwrap(),
        game::Preparation::Ready
    );
    sel.started(Vec::new(), Some((3, 7)));
    sel.pointer.log = Some(Vec::new());
    let shared = Arc::clone(&sel.pointer.shared);
    render.pointer(Arc::clone(&shared));
    let mut window = Window {
        capture: Capture::default(),
        shared,
        menu: Arc::clone(&sel.menu),
    };
    let settings = game::Settings {
        device: game::DeviceSettings {
            system_volume: GAIN,
            key_volume: KEY,
            background_volume: BACKGROUND,
            ..game::DeviceSettings::default()
        },
        player: game::PlayerSettings::default(),
    };
    let clock = input::QpcClock::start();
    let (out, _) = crate::tests::on_rig_gated(settings, render, clock, gate, |rig, _, _| {
        if !driver {
            rig.adjust = None;
        }
        if let Some(level) = panels {
            rig.panels = Some(level);
        }
        rig.selection = Some(sel);
        rig.entered_selection();
        assert_eq!(rig.controls.tuning().volume(game::Channel::System), GAIN);
        sel_mut(rig).feed.settings = Some(shown());
        sel_mut(rig).dirty = true;
        quiet(rig);
        drawn(rig, &screens);
        log(rig);
        f(rig, &mut window, &screens)
    });
    out
}

fn sel_of<'r>(rig: &'r PlayerRig<'_>) -> &'r Selection {
    rig.selection.as_ref().unwrap()
}

fn sel_mut<'r>(rig: &'r mut PlayerRig<'_>) -> &'r mut Selection {
    rig.selection.as_mut().unwrap()
}

/// The library's scan paused, and a pass that ended meanwhile read: the
/// list stays as it is.
fn quiet(rig: &mut PlayerRig<'_>) {
    let sel = sel_mut(rig);
    let _ = sel.shelf.wait_paused(
        Duration::from_millis(1),
        || false,
        Duration::from_secs(3_600),
        || {},
    );
    for _ in 0..2 {
        if sel.shelf.poll(Instant::now()) {
            sel.refresh();
        }
    }
}

/// One look, then the render thread's frame after what it sent.
fn drawn(rig: &mut PlayerRig<'_>, screens: &Installers) {
    assert!(rig.look().is_none());
    assert!(rig.render.fence(Duration::from_secs(60)));
    frames(screens, 1);
}

/// Waits for `n` more selection frames.
fn frames(screens: &Installers, n: usize) {
    let seen = screens.selections.lock().unwrap().len();
    assert!(wait_until(
        || screens.selections.lock().unwrap().len() >= seen + n
    ));
}

/// Looks until every queued input was dispatched and no batch is in
/// flight; the pick, if one was made.
fn take_all(rig: &mut PlayerRig<'_>) -> Option<game::Pick> {
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        if let Some(pick) = rig.look() {
            return Some(pick);
        }
        let s = sel_of(rig);
        if s.pointer.settled() && s.menu.queued() == 0 {
            return None;
        }
        assert!(Instant::now() < deadline, "a batch was never answered");
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// [`take_all`] with nothing picked, then the frame after it.
fn act(rig: &mut PlayerRig<'_>, screens: &Installers) {
    assert_eq!(take_all(rig), None);
    drawn(rig, screens);
}

/// Two more frames, so the render thread took the latest movement, then
/// [`act`].
fn dragged(rig: &mut PlayerRig<'_>, screens: &Installers) {
    frames(screens, 2);
    act(rig, screens);
}

/// What the passes dispatched since the last call, with the cursor after
/// each.
fn log(rig: &mut PlayerRig<'_>) -> Vec<(Dispatched, usize)> {
    std::mem::take(sel_mut(rig).pointer.log.as_mut().unwrap())
}

fn cursor(rig: &PlayerRig<'_>) -> usize {
    sel_of(rig).screen.cursor()
}

fn place(rig: &PlayerRig<'_>) -> SelectionPlace {
    sel_of(rig).screen.view(0, 0, false).place
}

/// The render thread held in its frame wait, on the update it took.
fn hold(screens: &Installers) {
    screens.pace.store(true, Ordering::Release);
    assert!(wait_until(|| screens.held.load(Ordering::Acquire)));
}

/// Grants the held render thread `n` frames and waits until it holds in
/// the frame wait after them.
fn grant(screens: &Installers, n: u32) {
    let before = screens.waits.load(Ordering::Acquire);
    screens.permits.store(n, Ordering::Release);
    assert!(wait_until(|| {
        screens.waits.load(Ordering::Acquire) >= before + n
            && screens.held.load(Ordering::Acquire)
            && screens.permits.load(Ordering::Acquire) == 0
    }));
}

fn release(screens: &Installers) {
    screens.pace.store(false, Ordering::Release);
}

/// The rects the last frame built.
fn last_rects(screens: &Installers) -> Vec<[f32; 4]> {
    screens.built.lock().unwrap().last().unwrap().2.clone()
}

/// The fixture as built: each slot draws its bar at its rect, the list's
/// ring filling all seven, and every target is where the points above
/// take it.
#[test]
fn the_pointer_fixture_draws_where_its_points_are() {
    let dir = tempfile::tempdir().unwrap();
    let (sel, _) = tree(dir.path(), &[&["a.bms", "b.bms", "c.bms"]]);
    on_pointer(sel, true, None, |_, _, screens| {
        let rects = last_rects(screens);
        let has = |r: [f32; 4]| rects.contains(&r);
        // The cursor on row 0: slots 3 to 6 hold rows 0 to 3, and slots
        // 0 to 2 rows 1 to 3 around the ring.
        for i in 0..7 {
            assert!(
                has([1_000.0, 100.0 + 100.0 * i as f32, 800.0, 80.0]),
                "{rects:?}"
            );
        }
        for r in [
            [100.0, 200.0, 100.0, 50.0],
            [100.0, 300.0, 100.0, 50.0],
            [100.0, 400.0, 100.0, 50.0],
            [500.0, 905.0, 40.0, 30.0],
            [1_300.0, 510.0, 60.0, 40.0],
            [1_400.0, 510.0, 60.0, 40.0],
            [1_500.0, 510.0, 60.0, 40.0],
            // The list slider at 0 and slider 17 at 0.45 of 200.
            [100.0, 900.0, 20.0, 40.0],
            [1_140.0, 610.0, 20.0, 40.0],
        ] {
            assert!(has(r), "{r:?} {rects:?}");
        }
        // No pointer: the hover image is not drawn.
        assert!(!has(HOVER_RECT));
    });
}

/// P2: a left press on a row moves the cursor to it by its identity, on
/// the drawn cursor's row acts as Enter, and the slot above the first
/// row's shows the last row on the list's ring. With the render thread a frame behind (the cursor moved down
/// after the frame it holds), the old cursor row moves the cursor back
/// and plays nothing; an off-centre chart or folder is moved to, not
/// played or opened; once drawn at the centre, the chart plays.
#[test]
fn a_left_press_moves_to_its_row_and_enters_the_drawn_cursors() {
    let dir = tempfile::tempdir().unwrap();
    let (sel, roots) = tree(dir.path(), &[&["f/s/x.bms", "a.bms", "b.bms", "c.bms"]]);
    on_pointer(sel, true, None, |rig, w, screens| {
        let c = rig.controls;
        // Top: all charts, folder f, charts a, b and c.
        let kinds: Vec<_> = (0..5).map(|i| sel_of(rig).screen.row_kind_at(i)).collect();
        assert_eq!(
            kinds,
            [
                RowRefKind::All,
                RowRefKind::Folder,
                RowRefKind::Chart,
                RowRefKind::Chart,
                RowRefKind::Chart
            ]
            .map(Some)
        );
        w.key(MenuKey::Down);
        w.key(MenuKey::Down);
        act(rig, screens);
        assert_eq!(cursor(rig), 2);
        log(rig);
        // The render thread holds the frame with the cursor on a; Down
        // moves it to b, and the press on a's slot is answered on that
        // frame.
        hold(screens);
        w.key(MenuKey::Down);
        w.click(c, row(2, 2), Button::Left);
        assert!(rig.look().is_none());
        assert_eq!(cursor(rig), 3);
        grant(screens, 1);
        assert_eq!(take_all(rig), None);
        assert_eq!(log(rig), [(Input, 3), (Press(MoveTo(2)), 2)]);
        release(screens);
        drawn(rig, screens);
        // An off-centre chart: moved to.
        w.click(c, row(2, 4), Button::Left);
        act(rig, screens);
        assert_eq!(log(rig), [(Press(MoveTo(4)), 4)]);
        // An off-centre folder: moved to, not opened.
        w.click(c, row(4, 1), Button::Left);
        act(rig, screens);
        assert_eq!(log(rig), [(Press(MoveTo(1)), 1)]);
        assert_eq!(place(rig), SelectionPlace::Top);
        // The slot above the first row's shows the last on the list's
        // ring: chart c, moved to, then once drawn at the centre, played.
        w.click(c, slot(1), Button::Left);
        act(rig, screens);
        assert_eq!(log(rig), [(Press(MoveTo(4)), 4)]);
        w.click(c, row(4, 4), Button::Left);
        let pick = take_all(rig);
        assert_eq!(pick, Some(game::Pick::Play(roots[0].join("c.bms"))));
        assert_eq!(log(rig), [(Press(Key(MenuKey::Enter)), 4)]);
    });
}

/// The listed rows' titles as the page shows them, the cursor's with `>`.
fn titles(rig: &PlayerRig<'_>) -> Vec<String> {
    super::list(sel_of(rig))
}

/// P2 and P3: a row or list slider command made on a list read before the
/// current one does nothing, whichever button, and a row command whose
/// index or kind is not the current list's does nothing. Two levels down,
/// the folders Alpha and Gamma and the charts beta, delta and epsilon are
/// listed, the cursor on Gamma; with the render thread holding that frame,
/// Alpha is renamed Zeta and the list read again: Gamma, Zeta and the same
/// charts, the cursor kept on Gamma, now first. From the held frame, a
/// left press on Gamma's slot, a left press on delta's, a right press on
/// Gamma's and the list slider at 0.75 do nothing (by index alone they
/// would move to Zeta and delta, go up a level and move to delta). Then
/// commands at the current revision: index 5 (the count) and a chart's
/// index named a folder do nothing, left or right; a valid one moves. On
/// the new frame, the list slider at 0.75 moves to row 3.
#[test]
fn a_command_on_another_list_or_row_does_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let (sel, roots) = tree(
        dir.path(),
        &[&[
            "one/two/Alpha/s/a.bms",
            "one/two/Gamma/s/g.bms",
            "one/two/beta/beta.bms",
            "one/two/delta/delta.bms",
            "one/two/epsilon/epsilon.bms",
        ]],
    );
    on_pointer(sel, true, None, |rig, w, screens| {
        let c = rig.controls;
        w.key(MenuKey::Down);
        w.key(MenuKey::Enter);
        act(rig, screens);
        w.key(MenuKey::Enter);
        act(rig, screens);
        w.key(MenuKey::Down);
        act(rig, screens);
        let two = place(rig);
        assert_eq!(
            two,
            SelectionPlace::Folder(vec!["one".to_owned(), "two".to_owned()])
        );
        assert_eq!(
            titles(rig),
            ["▶ Alpha  (1)", ">▶ Gamma  (1)", "beta", "delta", "epsilon"]
        );
        log(rig);
        hold(screens);
        let dir = roots[0].join("one/two");
        std::fs::rename(dir.join("Alpha"), dir.join("Zeta")).unwrap();
        {
            let s = sel_mut(rig);
            s.shelf.release();
            settle(s);
        }
        quiet(rig);
        assert_eq!(
            titles(rig),
            [">▶ Gamma  (1)", "▶ Zeta  (1)", "beta", "delta", "epsilon"]
        );
        assert_eq!(cursor(rig), 0);
        // The new list's update waits while the frame of the old one is
        // held; the presses are answered on the old one.
        w.click(c, row(1, 1), Button::Left);
        w.click(c, row(1, 3), Button::Left);
        w.click(c, row(1, 1), Button::Right);
        w.click(c, list_slider(750), Button::Left);
        assert!(rig.look().is_none());
        grant(screens, 1);
        assert_eq!(take_all(rig), None);
        assert_eq!(log(rig), [(Press(Nothing), 0); 4]);
        assert_eq!(place(rig), two);
        // Commands made at the current revision, as the render thread
        // would answer them.
        let s = sel_mut(rig);
        let word = s.pointer.shared.word();
        let built = Built {
            lifetime: s.feed.lifetime,
            revision: 0,
            list_revision: s.feed.list_revision,
            cursor: Some(0),
            skinned: true,
        };
        let commands = [
            (5, RowRefKind::Chart, Button::Left),
            (5, RowRefKind::Chart, Button::Right),
            (2, RowRefKind::Folder, Button::Left),
            (2, RowRefKind::Folder, Button::Right),
            // Valid: Zeta.
            (1, RowRefKind::Folder, Button::Left),
        ];
        let mut requests = commands
            .iter()
            .map(|&(_, _, button)| PointerRequest::Press {
                word,
                button,
                at: [0, 0],
            });
        s.pointer.flight = s.pointer.shared.submit(built.lifetime, || requests.next());
        assert!(s.pointer.flight.is_some());
        let mut hits = commands.iter().map(|&(index, kind, button)| {
            Some(skin_model::PointerHit::Row {
                row: RowRef {
                    list_revision: built.list_revision,
                    index,
                    kind,
                },
                button,
            })
        });
        assert!(
            s.pointer
                .shared
                .answer(Some(built), |_| skin_model::PressHit {
                    hit: hits.next().unwrap(),
                    inside_search: skin_model::SearchBoxes::NONE,
                })
        );
        assert_eq!(take_all(rig), None);
        assert_eq!(
            log(rig),
            [
                (Press(Nothing), 0),
                (Press(Nothing), 0),
                (Press(Nothing), 0),
                (Press(Nothing), 0),
                (Press(MoveTo(1)), 1),
            ]
        );
        assert_eq!(place(rig), two);
        // The new list drawn: the list slider at 0.75 of five rows.
        release(screens);
        drawn(rig, screens);
        w.click(c, list_slider(750), Button::Left);
        act(rig, screens);
        assert_eq!(log(rig), [(Press(MoveTo(3)), 3)]);
    });
}

/// P3: the list slider moves the cursor to `round((count − 1)·v)`, ties
/// up, for a press or a drag; with one row it does nothing.
#[test]
fn the_list_slider_moves_to_its_rounded_row() {
    let dir = tempfile::tempdir().unwrap();
    let (sel, _) = tree(dir.path(), &[&["a.bms", "b.bms"]]);
    on_pointer(sel, true, None, |rig, w, screens| {
        let c = rig.controls;
        // Three rows: all charts, a and b.
        assert_eq!(sel_of(rig).screen.selectable(), 3);
        w.click(c, list_slider(250), Button::Left);
        act(rig, screens);
        assert_eq!(log(rig), [(Press(MoveTo(1)), 1)]);
        w.click(c, list_slider(1_000), Button::Left);
        act(rig, screens);
        assert_eq!(log(rig), [(Press(MoveTo(2)), 2)]);
        w.key(MenuKey::Home);
        act(rig, screens);
        log(rig);
        // A drag from 0 to 1.
        w.down(c, list_slider(0), Button::Left);
        act(rig, screens);
        w.to(c, list_slider(1_000));
        dragged(rig, screens);
        w.up(c, Button::Left);
        assert_eq!(log(rig), [(Press(MoveTo(0)), 0), (Drag(MoveTo(2)), 2)]);
        // One row: the search for "a".
        w.key(MenuKey::Tab);
        w.menu.push(MenuInput::Text("a".to_owned()));
        w.key(MenuKey::Tab);
        act(rig, screens);
        assert_eq!(sel_of(rig).screen.selectable(), 1);
        log(rig);
        w.click(c, list_slider(500), Button::Left);
        act(rig, screens);
        assert_eq!(log(rig), [(Press(Nothing), 0)]);
    });
}

/// Charts `c1` to `c{n}` at Top, under the "all charts" row.
fn charts(dir: &std::path::Path, n: usize) -> (Selection, Vec<std::path::PathBuf>) {
    let files: Vec<String> = (1..=n).map(|i| format!("c{i}.bms")).collect();
    let files: Vec<&str> = files.iter().map(String::as_str).collect();
    tree(dir, &[&files])
}

/// P4: the wheel moves the cursor a row a notch, toward the user down,
/// with the search box focused too; under a panel it does nothing.
#[test]
fn the_wheel_moves_a_row_a_notch_but_not_under_a_panel() {
    let dir = tempfile::tempdir().unwrap();
    let (sel, _) = charts(dir.path(), 8);
    let (mut set, level) = panel_keys();
    on_pointer(sel, true, Some(level), |rig, w, screens| {
        let c = rig.controls;
        w.wheel(c, 3);
        act(rig, screens);
        assert_eq!(log(rig), [(Notch(Rows(3)), 3)]);
        w.wheel(c, -1);
        act(rig, screens);
        assert_eq!(log(rig), [(Notch(Rows(-1)), 2)]);
        w.key(MenuKey::Tab);
        w.wheel(c, 2);
        act(rig, screens);
        assert_eq!(log(rig), [(Input, 2), (Notch(Rows(2)), 4)]);
        assert!(sel_of(rig).screen.searching());
        w.key(MenuKey::Tab);
        act(rig, screens);
        log(rig);
        // START held: panel 1.
        panel_key(&mut set, 0x12, 1);
        w.wheel(c, 1);
        act(rig, screens);
        assert_eq!(log(rig), [(Notch(Nothing), 4)]);
        panel_key(&mut set, 0x12, 0);
    });
}

/// P5: event 12 steps the order to the next for the left button and to the
/// previous for the right one (click type 0); event 15 on a folder does
/// nothing, and 315 on a chart opens its practice.
#[test]
fn the_order_play_and_practice_buttons_act() {
    let dir = tempfile::tempdir().unwrap();
    let (sel, roots) = tree(dir.path(), &[&["f/s/x.bms", "a.bms"]]);
    on_pointer(sel, true, None, |rig, w, screens| {
        let c = rig.controls;
        assert_eq!(sel_of(rig).screen.order(), 0);
        w.click(c, ORDER, Button::Left);
        act(rig, screens);
        assert_eq!(log(rig), [(Press(Key(MenuKey::Order)), 0)]);
        assert_eq!(sel_of(rig).screen.order(), 1);
        w.click(c, ORDER, Button::Right);
        act(rig, screens);
        assert_eq!(log(rig), [(Press(Key(MenuKey::OrderBack)), 0)]);
        assert_eq!(sel_of(rig).screen.order(), 0);
        // Folder f under the cursor.
        w.key(MenuKey::Down);
        act(rig, screens);
        log(rig);
        assert_eq!(sel_of(rig).screen.row_kind_at(1), Some(RowRefKind::Folder));
        w.click(c, PLAY, Button::Left);
        act(rig, screens);
        assert_eq!(log(rig), [(Press(Nothing), 1)]);
        assert_eq!(place(rig), SelectionPlace::Top);
        // Chart a under the cursor.
        w.key(MenuKey::Down);
        act(rig, screens);
        log(rig);
        w.click(c, PRACTICE, Button::Left);
        assert_eq!(
            take_all(rig),
            Some(game::Pick::Practice(roots[0].join("a.bms")))
        );
        assert_eq!(log(rig), [(Press(Key(MenuKey::Practice)), 2)]);
    });
}

/// P6: an element whose event has no native contract takes the press over
/// the row under it and does nothing; the same row beside it moves the
/// cursor.
#[test]
fn an_event_with_no_contract_takes_the_press() {
    let dir = tempfile::tempdir().unwrap();
    let (sel, _) = charts(dir.path(), 3);
    on_pointer(sel, true, None, |rig, w, screens| {
        let c = rig.controls;
        // Slot 4 holds row 1.
        w.click(c, MODE_ON_ROW, Button::Left);
        w.click(c, JUDGE_ON_ROW, Button::Left);
        act(rig, screens);
        assert_eq!(log(rig), [(Press(Nothing), 0), (Press(Nothing), 0)]);
        w.click(c, [1_700, 530], Button::Left);
        act(rig, screens);
        assert_eq!(log(rig), [(Press(MoveTo(1)), 1)]);
    });
}

/// The volume `channel` plays at `percent`, as the tuning gives it.
fn percent_gain(percent: u32) -> f32 {
    percent as f32 / 100.0
}

/// K2: volume slider 17, 18 or 19 pressed at v sets the system, key or
/// background volume to `round(100 · v)` % and nothing else: the row under
/// it is not moved, the other two volumes stay, and the next update shows
/// it; a drag sets it again. With no volume slider drawn, the same press
/// moves to the row.
#[test]
fn a_volume_slider_sets_its_own_volume() {
    use game::Channel;
    type At = fn(i32) -> [i32; 2];
    // Each slider's point in per mille, the row under it (slots 5 and 4
    // hold the third and second rows), its channel and the percent its
    // point gives: 0.76, 0.765 (ties up) and 1.0 of the travel.
    let sliders: [(At, i32, usize, Channel, u32); 3] = [
        (volume_at, 760, 2, Channel::System, 76),
        (key_at, 765, 1, Channel::Key, 77),
        (background_at, 1_000, 2, Channel::Background, 100),
    ];
    let loaded = [
        (Channel::System, GAIN),
        (Channel::Key, KEY),
        (Channel::Background, BACKGROUND),
    ];
    for (at, v, row, channel, percent) in sliders {
        for volume in [true, false] {
            let dir = tempfile::tempdir().unwrap();
            let (sel, _) = charts(dir.path(), 3);
            on_pointer(sel, volume, None, |rig, w, screens| {
                let c = rig.controls;
                w.click(c, at(v), Button::Left);
                act(rig, screens);
                if !volume {
                    assert_eq!(log(rig), [(Press(MoveTo(row)), row)]);
                    return;
                }
                assert_eq!(log(rig), [(Press(Volume(channel, percent)), 0)]);
                let tuning = rig.controls.tuning();
                for (other, gain) in loaded {
                    let want = if other == channel {
                        percent_gain(percent)
                    } else {
                        gain
                    };
                    assert_eq!(tuning.volume(other), want, "{channel:?}: {other:?}");
                }
                let shown = |s: skin_model::SelectionSettings| match channel {
                    Channel::System => s.system_volume,
                    Channel::Key => s.key_volume,
                    Channel::Background => s.background_volume,
                };
                assert_eq!(
                    sel_of(rig).feed.settings.map(shown),
                    Some(skin_model::VolumeReading::of_gain(percent_gain(percent)))
                );
                // A drag to 0 sets it again.
                w.down(c, at(1_000), Button::Left);
                act(rig, screens);
                w.to(c, at(0));
                dragged(rig, screens);
                w.up(c, Button::Left);
                assert_eq!(
                    log(rig),
                    [
                        (Press(Volume(channel, 100)), 0),
                        (Drag(Volume(channel, 0)), 0)
                    ]
                );
                assert_eq!(rig.controls.tuning().volume(channel), 0.0);
            });
        }
    }
}

/// The volume arm's witness for a test device's shots (dev-tools) names
/// the pointer input that brought each volume: a click's press, then a
/// held press's drag, each as it reached the arm.
#[cfg(feature = "dev-tools")]
#[test]
fn the_volume_witness_tells_a_press_from_a_drag() {
    use crate::dev::present_shot::{VolumeOrigin, volumes_reached};
    let dir = tempfile::tempdir().unwrap();
    let (sel, _) = charts(dir.path(), 3);
    on_pointer(sel, true, None, |rig, w, screens| {
        let c = rig.controls;
        let from = volumes_reached().unwrap().len();
        w.click(c, volume_at(200), Button::Left);
        act(rig, screens);
        w.down(c, volume_at(1_000), Button::Left);
        act(rig, screens);
        w.to(c, volume_at(0));
        dragged(rig, screens);
        w.up(c, Button::Left);
        let got: Vec<(u8, u32, VolumeOrigin)> = volumes_reached()
            .unwrap()
            .get(from..)
            .unwrap()
            .iter()
            .map(|v| (v.slider, v.percent, v.origin))
            .collect();
        assert_eq!(
            got,
            [
                (17, 20, VolumeOrigin::Press),
                (17, 100, VolumeOrigin::Press),
                (17, 0, VolumeOrigin::Drag),
            ]
        );
    });
}

/// K3: a volume slider's setting is written at the next settings write,
/// not at once: `device.toml` then holds the system volume it set, the key
/// and background volumes exactly as loaded and every other setting as
/// before; `player.toml` is not written.
#[test]
fn a_volume_slider_is_written_with_the_other_settings_kept() {
    let dir = tempfile::tempdir().unwrap();
    let (sel, _) = charts(dir.path(), 3);
    on_pointer(sel, true, None, |rig, w, screens| {
        let c = rig.controls;
        let device = rig.files.root().device_settings();
        let player = rig.files.root().player_settings();
        let before = std::fs::read(&device).ok();
        w.click(c, volume_at(200), Button::Left);
        act(rig, screens);
        assert_eq!(log(rig), [(Press(Volume(game::Channel::System, 20)), 0)]);
        assert_eq!(std::fs::read(&device).ok(), before, "written at once");
        rig.persist();
        let written: game::DeviceSettings = game::load_settings(&device).unwrap();
        assert_eq!(
            written,
            game::DeviceSettings {
                system_volume: 0.2,
                key_volume: KEY,
                background_volume: BACKGROUND,
                ..game::DeviceSettings::default()
            }
        );
        assert!(!player.exists(), "player.toml written");
    });
}

/// P8: inside a folder, a right press on a row that is not the cursor's,
/// or a middle press on a row, goes up a place without moving to it; at
/// the root it does nothing; a right press no target takes goes up, a
/// middle one does nothing; a right press on event 12 steps the order
/// back.
#[test]
fn another_button_on_a_row_or_a_right_press_goes_back() {
    let dir = tempfile::tempdir().unwrap();
    let (sel, _) = tree(
        dir.path(),
        &[&["f/s1/a.bms", "f/s2/b.bms", "f/s3/c.bms", "g.bms"]],
    );
    on_pointer(sel, true, None, |rig, w, screens| {
        let c = rig.controls;
        let f = SelectionPlace::Folder(vec!["f".to_owned()]);
        let into_f = |rig: &mut PlayerRig<'_>, w: &mut Window| {
            w.key(MenuKey::Enter);
            act(rig, screens);
            assert_eq!(place(rig), f);
            assert_eq!(cursor(rig), 0);
            log(rig);
        };
        // Top: all charts, f and g.
        w.key(MenuKey::Down);
        act(rig, screens);
        into_f(rig, w);
        // Up a place: f's row under the cursor once the list is read.
        let top = (SelectionPlace::Top, 1);
        let at = |rig: &PlayerRig<'_>| (place(rig), cursor(rig));
        w.click(c, row(0, 2), Button::Right);
        act(rig, screens);
        assert_eq!(log(rig), [(Press(Key(MenuKey::Escape)), 0)]);
        assert_eq!(at(rig), top);
        into_f(rig, w);
        w.click(c, row(0, 1), Button::Middle);
        act(rig, screens);
        assert_eq!(log(rig), [(Press(Key(MenuKey::Escape)), 0)]);
        assert_eq!(at(rig), top);
        // At the root: nothing.
        w.click(c, row(1, 2), Button::Right);
        act(rig, screens);
        assert_eq!(log(rig), [(Press(Key(MenuKey::Escape)), 1)]);
        assert_eq!(at(rig), top);
        into_f(rig, w);
        w.click(c, EMPTY, Button::Right);
        act(rig, screens);
        assert_eq!(log(rig), [(Press(Key(MenuKey::Escape)), 0)]);
        assert_eq!(at(rig), top);
        into_f(rig, w);
        w.click(c, EMPTY, Button::Middle);
        act(rig, screens);
        assert_eq!(log(rig), [(Press(Nothing), 0)]);
        assert_eq!(place(rig), f);
        w.click(c, ORDER, Button::Right);
        act(rig, screens);
        assert_eq!(log(rig), [(Press(Key(MenuKey::OrderBack)), 0)]);
        assert_eq!(sel_of(rig).screen.order(), 3);
    });
}

/// P9: with two search texts, the focus goes by the last bounds of the box
/// a press focused: the source commits its focused text on a press outside
/// that text's own bounds (`skin/Skin.java:394-404`,
/// `skin/SkinTextInput.java:77-81`). Focused by a press in A, event 13
/// drawn over A takes the press and the focus stays, and over B (inside B,
/// outside A) it takes A's focus away; focused by a press in B, the
/// reverse. A press in B while A has the focus moves the focus to B. Focus
/// Tab gave is every box's: it goes only outside both.
#[test]
fn the_search_focus_goes_by_the_bounds_of_the_box_that_took_it() {
    let dir = tempfile::tempdir().unwrap();
    let (sel, _) = charts(dir.path(), 3);
    on_pointer(sel, true, None, |rig, w, screens| {
        let c = rig.controls;
        let searching = |rig: &PlayerRig<'_>| sel_of(rig).screen.searching();
        let press = |rig: &mut PlayerRig<'_>, w: &mut Window, at| {
            w.click(c, at, Button::Left);
            act(rig, screens);
            log(rig)
        };
        assert_eq!(press(rig, w, SEARCH), [(Press(Key(MenuKey::Tab)), 0)]);
        assert_eq!(press(rig, w, MODE_ON_A), [(Press(Nothing), 0)]);
        assert!(searching(rig), "A focused, the press inside A");
        assert_eq!(press(rig, w, MODE_ON_B), [(Press(Nothing), 0)]);
        assert!(!searching(rig), "A focused, the press inside B only");
        assert_eq!(press(rig, w, SEARCH_B), [(Press(Key(MenuKey::Tab)), 0)]);
        press(rig, w, MODE_ON_B);
        assert!(searching(rig), "B focused, the press inside B");
        press(rig, w, MODE_ON_A);
        assert!(!searching(rig), "B focused, the press inside A only");
        // A focused, then a press in B: B takes the focus.
        press(rig, w, SEARCH);
        assert_eq!(press(rig, w, SEARCH_B), [(Press(Key(MenuKey::Tab)), 0)]);
        assert!(searching(rig));
        press(rig, w, MODE_ON_A);
        assert!(!searching(rig), "B took the focus from A");
        // Focus Tab gave: inside either box keeps it, outside both drops it.
        w.key(MenuKey::Tab);
        act(rig, screens);
        log(rig);
        press(rig, w, MODE_ON_A);
        press(rig, w, MODE_ON_B);
        assert!(searching(rig), "Tab's focus, the presses inside a box");
        press(rig, w, EMPTY);
        assert!(!searching(rig), "Tab's focus, the press outside both");
    });
}

/// P9: a press of any button in search text 30's input box, its alignment
/// placing the box and the query empty, focuses the box; a press elsewhere
/// while focused takes the focus first and then hits, a row included.
/// While the IME composes, a press or a notch changes nothing; once the
/// composition ends, the same press moves the cursor.
#[test]
fn the_search_text_takes_focus_and_a_press_outside_takes_it_away() {
    let dir = tempfile::tempdir().unwrap();
    let (sel, _) = tree(dir.path(), &[&["ab1.bms", "ab2.bms", "ab3.bms", "x.bms"]]);
    on_pointer(sel, true, None, |rig, w, screens| {
        let c = rig.controls;
        let searching = |rig: &PlayerRig<'_>| sel_of(rig).screen.searching();
        w.click(c, SEARCH, Button::Right);
        act(rig, screens);
        assert_eq!(log(rig), [(Press(Key(MenuKey::Tab)), 0)]);
        assert!(searching(rig));
        w.key(MenuKey::Tab);
        act(rig, screens);
        assert!(!searching(rig));
        log(rig);
        w.click(c, SEARCH, Button::Left);
        act(rig, screens);
        assert_eq!(log(rig), [(Press(Key(MenuKey::Tab)), 0)]);
        assert!(searching(rig));
        // A press in the box while it has focus: taken, nothing more.
        w.click(c, SEARCH, Button::Left);
        act(rig, screens);
        assert_eq!(log(rig), [(Press(Nothing), 0)]);
        assert!(searching(rig));
        w.click(c, EMPTY, Button::Left);
        act(rig, screens);
        assert_eq!(log(rig), [(Press(Nothing), 0)]);
        assert!(!searching(rig));
        w.key(MenuKey::Tab);
        act(rig, screens);
        log(rig);
        w.click(c, row(0, 2), Button::Left);
        act(rig, screens);
        assert_eq!(log(rig), [(Press(MoveTo(2)), 2)]);
        assert!(!searching(rig));
        // Composing "かな" after "ab".
        w.key(MenuKey::Tab);
        w.menu.push(MenuInput::Text("ab".to_owned()));
        w.menu.push(MenuInput::Preedit("かな".to_owned()));
        act(rig, screens);
        log(rig);
        assert!(sel_of(rig).screen.composing());
        // The results: ab1, ab2 and ab3; an off-centre row of them.
        assert_eq!(sel_of(rig).screen.selectable(), 3);
        let at = cursor(rig);
        let to = if at == 0 { 2 } else { 0 };
        w.click(c, SEARCH, Button::Left);
        w.click(c, row(at, to), Button::Left);
        w.wheel(c, 2);
        act(rig, screens);
        assert_eq!(
            log(rig),
            [
                (Press(Nothing), at),
                (Press(Nothing), at),
                (Notch(Nothing), at)
            ]
        );
        assert!(searching(rig));
        assert!(sel_of(rig).screen.composing());
        assert_eq!(sel_of(rig).screen.query(), "ab");
        // The composition ends: the press takes the focus and moves.
        w.menu.push(MenuInput::Preedit(String::new()));
        act(rig, screens);
        log(rig);
        w.click(c, row(at, to), Button::Left);
        act(rig, screens);
        assert_eq!(log(rig), [(Press(MoveTo(to)), to)]);
        assert!(!searching(rig));
    });
}

/// P13 and K4: under panel 3 only the order button and the cover switches
/// act: a press on a row, on event 15, on empty space (right) or in search
/// text 30, a notch and a drag on the list slider do nothing; event 331
/// turns LIFT over on the chart under the cursor without moving to the row
/// under it; sliders 17 and 18 set their volumes without moving to the row
/// under them; the hover image still draws under the pointer. With the search box focused, SELECT held opens
/// no panel (design.md "Input"): a press on empty space acts as without
/// one, taking the focus away, and the panel opens with it.
#[test]
fn under_a_panel_only_the_order_button_and_the_covers_act() {
    let dir = tempfile::tempdir().unwrap();
    let (sel, _) = charts(dir.path(), 4);
    let (mut set, level) = panel_keys();
    on_pointer(sel, true, Some(level), |rig, w, screens| {
        let c = rig.controls;
        let searching = |rig: &PlayerRig<'_>| sel_of(rig).screen.searching();
        // The cursor on chart c1.
        w.key(MenuKey::Down);
        act(rig, screens);
        log(rig);
        // The box focused, then SELECT held: no panel while it has focus.
        w.key(MenuKey::Tab);
        act(rig, screens);
        log(rig);
        panel_key(&mut set, 0x11, 1);
        act(rig, screens);
        assert_eq!(sel_of(rig).feed.panel(), None);
        w.click(c, EMPTY, Button::Left);
        act(rig, screens);
        assert_eq!(log(rig), [(Press(Nothing), 1)]);
        assert!(!searching(rig));
        // The focus gone, panel 3 shows.
        assert!(sel_of(rig).feed.panel().is_some());
        w.click(c, row(1, 3), Button::Left);
        w.click(c, PLAY, Button::Left);
        w.click(c, EMPTY, Button::Right);
        w.click(c, SEARCH, Button::Left);
        w.wheel(c, 1);
        act(rig, screens);
        assert_eq!(
            log(rig),
            [
                (Press(Nothing), 1),
                (Press(Nothing), 1),
                (Press(Nothing), 1),
                (Press(Nothing), 1),
                (Notch(Nothing), 1),
            ]
        );
        assert!(!searching(rig));
        // A drag along the list slider.
        w.down(c, list_slider(0), Button::Left);
        act(rig, screens);
        w.to(c, list_slider(1_000));
        dragged(rig, screens);
        w.up(c, Button::Left);
        assert_eq!(log(rig), [(Press(Nothing), 1), (Drag(Nothing), 1)]);
        // The order steps.
        w.click(c, ORDER, Button::Left);
        act(rig, screens);
        assert_eq!(log(rig), [(Press(Key(MenuKey::Order)), 1)]);
        assert_eq!(sel_of(rig).screen.order(), 1);
        // 331 over row 2: LIFT on, no move.
        w.click(c, COVER_ON_ROW, Button::Left);
        act(rig, screens);
        assert_eq!(log(rig), [(Press(Cover(CoverKind::Lift)), 1)]);
        assert_eq!(
            sel_of(rig).feed.settings.map(|s| s.covers_on),
            Some([false, true, false])
        );
        // Slider 17 over row 2 pressed at 0.5 and dragged to 0.3: the
        // system volume set, no row moved.
        w.down(c, volume_at(500), Button::Left);
        act(rig, screens);
        w.to(c, volume_at(300));
        dragged(rig, screens);
        w.up(c, Button::Left);
        assert_eq!(
            log(rig),
            [
                (Press(Volume(game::Channel::System, 50)), 1),
                (Drag(Volume(game::Channel::System, 30)), 1)
            ]
        );
        assert_eq!(rig.controls.tuning().volume(game::Channel::System), 0.3);
        // Slider 18 over row 1 dragged to 0.4: the key volume set.
        w.down(c, key_at(500), Button::Left);
        act(rig, screens);
        w.to(c, key_at(400));
        dragged(rig, screens);
        w.up(c, Button::Left);
        assert_eq!(
            log(rig),
            [
                (Press(Volume(game::Channel::Key, 50)), 1),
                (Drag(Volume(game::Channel::Key, 40)), 1)
            ]
        );
        assert_eq!(rig.controls.tuning().volume(game::Channel::Key), 0.4);
        assert_eq!(
            rig.controls.tuning().volume(game::Channel::Background),
            BACKGROUND
        );
        // The hover image draws under the pointer, and not away from it.
        w.to(c, HOVER);
        frames(screens, 2);
        assert!(last_rects(screens).contains(&HOVER_RECT));
        w.to(c, EMPTY);
        frames(screens, 2);
        assert!(!last_rects(screens).contains(&HOVER_RECT));
        panel_key(&mut set, 0x11, 0);
    });
}

/// P14: on the built-in page (the skin refused at runtime), a left press
/// where a row was drawn, a right press and notches do nothing.
#[test]
fn the_built_in_page_takes_no_pointer_input() {
    let dir = tempfile::tempdir().unwrap();
    let (sel, _) = charts(dir.path(), 2);
    on_pointer(sel, true, None, |rig, w, screens| {
        let c = rig.controls;
        screens.refuse_selection.store(true, Ordering::Release);
        // The skin's state removed: the page draws.
        assert!(wait_until(|| {
            screens
                .selections
                .lock()
                .unwrap()
                .last()
                .is_some_and(|s| s.state.is_none())
        }));
        drawn(rig, screens);
        log(rig);
        w.click(c, row(0, 1), Button::Left);
        w.click(c, row(0, 1), Button::Right);
        w.click(c, EMPTY, Button::Right);
        w.wheel(c, 2);
        act(rig, screens);
        assert_eq!(
            log(rig),
            [
                (Press(Nothing), 0),
                (Press(Nothing), 0),
                (Press(Nothing), 0),
                (Notch(Nothing), 0),
            ]
        );
        assert_eq!(place(rig), SelectionPlace::Top);
    });
}

/// P15: moving a held button drags the topmost slider under the latest
/// point, once a frame: from empty space onto the list slider at 0.5 it
/// moves to row 1; over a row it drags nothing; a press on event 13 lying
/// over the list slider, held still for 10 frames, drags nothing, and
/// then moved to 1.0 moves to row 2; released, a move drags nothing.
#[test]
fn a_drag_moves_only_a_slider_under_its_latest_point() {
    let dir = tempfile::tempdir().unwrap();
    let (sel, _) = charts(dir.path(), 2);
    on_pointer(sel, true, None, |rig, w, screens| {
        let c = rig.controls;
        w.down(c, EMPTY, Button::Left);
        act(rig, screens);
        w.to(c, list_slider(500));
        dragged(rig, screens);
        w.up(c, Button::Left);
        assert_eq!(log(rig), [(Press(Nothing), 0), (Drag(MoveTo(1)), 1)]);
        // Over row 2 (drawn with the cursor on row 1).
        let [x, y] = row(1, 2);
        w.down(c, [x, y], Button::Left);
        act(rig, screens);
        w.to(c, [x - 100, y + 10]);
        w.to(c, [x - 200, y]);
        dragged(rig, screens);
        w.up(c, Button::Left);
        assert_eq!(log(rig), [(Press(MoveTo(2)), 2)]);
        w.key(MenuKey::Home);
        act(rig, screens);
        log(rig);
        // Event 13 over the list slider, held still.
        w.down(c, MODE_ON_SLIDER, Button::Left);
        act(rig, screens);
        frames(screens, 10);
        act(rig, screens);
        assert_eq!(log(rig), [(Press(Nothing), 0)]);
        w.to(c, list_slider(1_000));
        dragged(rig, screens);
        assert_eq!(log(rig), [(Drag(MoveTo(2)), 2)]);
        // Released, then moved.
        w.up(c, Button::Left);
        w.to(c, list_slider(250));
        dragged(rig, screens);
        assert_eq!(log(rig), []);
        assert_eq!(cursor(rig), 2);
    });
}

/// P16: what was observed in one selection lifetime acts in no other.
/// Lifetime 7 → 8, the render thread holding 7's frame: a left press on
/// row 3 and two notches observed under 7 reach the queue after the
/// switch and are hit-tested on 8's frame: nothing; the press observed
/// under 8 moves to row 3. Lifetime 8 → 9: a press answered on 8's frame
/// and left untaken is never dispatched; a press observed under 8 does
/// nothing in 9, answered on 8's frame or on 9's. Lifetime 9 → 10 with the list slider held
/// and no pointer event between: moving it drags nothing, a fresh press
/// there moves to row 4. A hold across a focus loss, or across a new
/// scene alone, drags nothing. While selection is not in front nothing is
/// queued.
#[test]
fn an_input_of_another_lifetime_does_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let (mut sel, roots) = charts(dir.path(), 4);
    sel.feed.lifetime = 6;
    on_pointer(sel, true, None, |rig, w, screens| {
        let c = rig.controls;
        let chart = roots[0].join("c1.bms");
        // Selection left for loading and entered again.
        let again = |rig: &mut PlayerRig<'_>| {
            rig.entered_loading(&chart);
            rig.entered_selection();
            quiet(rig);
        };
        let lifetime = |rig: &PlayerRig<'_>| sel_of(rig).feed.lifetime;
        let built_in = |l: u64| {
            screens
                .built
                .lock()
                .unwrap()
                .iter()
                .any(|(s, _, _)| s.lifetime == l)
        };
        assert_eq!(lifetime(rig), 7);
        let w7 = w.shared.word();
        assert_eq!(w7, crate::pointer::word_of(7));
        // Observed under 7, taken in 8.
        hold(screens);
        again(rig);
        assert_eq!(lifetime(rig), 8);
        w.menu.push_stamped(
            MenuInput::Pointer {
                button: Button::Left,
                at: row(0, 3),
                word: w7,
            },
            None,
        );
        w.menu.push_stamped(
            MenuInput::Wheel {
                notches: 2,
                word: w7,
            },
            None,
        );
        release(screens);
        assert!(wait_until(|| built_in(8)));
        act(rig, screens);
        assert_eq!(log(rig), [(Press(Nothing), 0), (Notch(Nothing), 0)]);
        w.click(c, row(0, 3), Button::Left);
        act(rig, screens);
        assert_eq!(log(rig), [(Press(MoveTo(3)), 3)]);
        w.key(MenuKey::Home);
        act(rig, screens);
        log(rig);
        // Answered on 8's frame, taken in 9: abandoned.
        let w8 = w.shared.word();
        w.click(c, row(0, 3), Button::Left);
        assert!(rig.look().is_none());
        assert!(sel_of(rig).pointer.flight.is_some());
        frames(screens, 2);
        again(rig);
        assert_eq!(lifetime(rig), 9);
        act(rig, screens);
        assert_eq!(log(rig), []);
        assert_eq!(cursor(rig), 0);
        // A press observed under 8 answered on 8's frame and dispatched in
        // 9, then one observed under 8 answered on 9's frame, as the
        // render thread would answer them.
        hold(screens);
        for answered in [8, 9] {
            let s = sel_mut(rig);
            let list_revision = s.feed.list_revision;
            let mut request = Some(PointerRequest::Press {
                word: w8,
                button: Button::Left,
                at: row(0, 3),
            });
            s.pointer.flight = s.pointer.shared.submit(9, || request.take());
            let built = Built {
                lifetime: answered,
                revision: 0,
                list_revision,
                cursor: Some(0),
                skinned: true,
            };
            assert!(s.pointer.shared.answer(Some(built), |_| {
                skin_model::PressHit {
                    hit: Some(skin_model::PointerHit::Row {
                        row: RowRef {
                            list_revision,
                            index: 3,
                            kind: RowRefKind::Chart,
                        },
                        button: Button::Left,
                    }),
                    inside_search: skin_model::SearchBoxes::NONE,
                }
            }));
            assert_eq!(take_all(rig), None);
            assert_eq!(log(rig), [(Press(Nothing), 0)], "answered on {answered}");
        }
        release(screens);
        drawn(rig, screens);
        // A hold of 9, moved in 10 with no pointer event between.
        w.down(c, list_slider(0), Button::Left);
        act(rig, screens);
        w.to(c, list_slider(250));
        dragged(rig, screens);
        assert_eq!(log(rig), [(Press(MoveTo(0)), 0), (Drag(MoveTo(1)), 1)]);
        w.key(MenuKey::Home);
        act(rig, screens);
        log(rig);
        again(rig);
        assert_eq!(lifetime(rig), 10);
        drawn(rig, screens);
        w.to(c, list_slider(1_000));
        dragged(rig, screens);
        assert_eq!(log(rig), []);
        w.down(c, list_slider(1_000), Button::Left);
        act(rig, screens);
        w.up(c, Button::Left);
        assert_eq!(log(rig), [(Press(MoveTo(4)), 4)]);
        w.key(MenuKey::Home);
        act(rig, screens);
        log(rig);
        // Across a focus loss, as the window sees one.
        w.down(c, list_slider(0), Button::Left);
        act(rig, screens);
        w.focus(c, false);
        w.focus(c, true);
        w.to(c, list_slider(1_000));
        dragged(rig, screens);
        assert_eq!(log(rig), [(Press(MoveTo(0)), 0)]);
        // Across a new scene alone.
        w.down(c, list_slider(0), Button::Left);
        act(rig, screens);
        c.next_scene();
        w.to(c, list_slider(1_000));
        dragged(rig, screens);
        assert_eq!(log(rig), [(Press(MoveTo(0)), 0)]);
        // Selection not in front: nothing queued.
        rig.entered_loading(&chart);
        w.click(c, row(0, 1), Button::Left);
        w.wheel(c, 1);
        assert_eq!(w.menu.queued(), 0);
        assert_eq!(w.shared.dropped(), 0);
    });
}

/// P17: presses and notches are dispatched once each, in the order
/// observed among themselves and the keys, whichever thread is held; one
/// past 64 queued is refused and counted; drags take no press room, come
/// once a frame and never before the press that began their hold; one
/// pass takes at most 128 entries.
#[test]
fn the_pointer_keeps_its_order_and_its_bounds() {
    let dir = tempfile::tempdir().unwrap();
    let (sel, _) = charts(dir.path(), 9);
    on_pointer(sel, true, None, |rig, w, screens| {
        let c = rig.controls;
        assert_eq!(sel_of(rig).screen.selectable(), 10);
        let cursors = |log: &[(Dispatched, usize)]| log.iter().map(|&(_, c)| c).collect::<Vec<_>>();
        // The render thread held: a press on row 3, Down, Down, a press on
        // row 2 and Up. The second press is answered on the held frame
        // (the cursor on row 0), where row 2 is drawn.
        hold(screens);
        w.click(c, row(0, 3), Button::Left);
        w.key(MenuKey::Down);
        w.key(MenuKey::Down);
        w.click(c, row(0, 2), Button::Left);
        w.key(MenuKey::Up);
        assert!(rig.look().is_none());
        grant(screens, 1);
        assert!(rig.look().is_none());
        grant(screens, 1);
        assert_eq!(take_all(rig), None);
        let l = log(rig);
        assert_eq!(cursors(&l), [3, 4, 5, 2, 1], "{l:?}");
        assert_eq!(cursor(rig), 1);
        release(screens);
        drawn(rig, screens);
        w.key(MenuKey::Home);
        act(rig, screens);
        log(rig);
        // Several batches: 40 presses in flight, Down, 40 more.
        hold(screens);
        for i in 0..40 {
            w.click(c, row(0, if i % 2 == 0 { 3 } else { 2 }), Button::Left);
        }
        w.key(MenuKey::Down);
        assert!(rig.look().is_none());
        assert!(sel_of(rig).pointer.flight.is_some());
        for i in 0..40 {
            w.click(c, row(0, if i % 2 == 0 { 2 } else { 1 }), Button::Left);
        }
        grant(screens, 1);
        assert!(rig.look().is_none());
        grant(screens, 1);
        assert_eq!(take_all(rig), None);
        let want: Vec<(Dispatched, usize)> = (0..40)
            .map(|i| if i % 2 == 0 { 3 } else { 2 })
            .map(|r| (Press(MoveTo(r)), r))
            .chain([(Input, 3)])
            .chain(
                (0..40)
                    .map(|i| if i % 2 == 0 { 2 } else { 1 })
                    .map(|r| (Press(MoveTo(r)), r)),
            )
            .collect();
        assert_eq!(log(rig), want);
        assert_eq!(w.shared.dropped(), 0);
        release(screens);
        drawn(rig, screens);
        w.key(MenuKey::Home);
        act(rig, screens);
        log(rig);
        // The game thread held: 65 presses, the last refused.
        let rows: Vec<usize> = (0..65).map(|i| i % 3 + 1).collect();
        for &r in &rows {
            w.click(c, row(0, r), Button::Left);
        }
        assert_eq!(w.shared.dropped(), 1);
        act(rig, screens);
        let want: Vec<(Dispatched, usize)> =
            rows[..64].iter().map(|&r| (Press(MoveTo(r)), r)).collect();
        assert_eq!(log(rig), want);
        assert_eq!(sel_of(rig).dropped_pointer, 1);
        w.key(MenuKey::Home);
        act(rig, screens);
        log(rig);
        // Drags competing: 60 middle presses on the order button queued,
        // then the list slider held and moved 50 times a frame for 5
        // frames (a press after the hold's would end its drag).
        hold(screens);
        let word = w.shared.word();
        for _ in 0..60 {
            assert!(
                w.menu
                    .push_stamped(
                        MenuInput::Pointer {
                            button: Button::Middle,
                            at: ORDER,
                            word,
                        },
                        None,
                    )
                    .queued()
                    .is_some()
            );
        }
        w.down(c, list_slider(0), Button::Left);
        for _ in 0..5 {
            for k in 1..=50 {
                w.to(c, list_slider(20 * k));
            }
            assert!(rig.look().is_none());
            grant(screens, 1);
        }
        assert_eq!(take_all(rig), None);
        w.up(c, Button::Left);
        let l = log(rig);
        let steps = l
            .iter()
            .filter(|(d, _)| *d == Press(Key(MenuKey::Order)))
            .count();
        let drags: Vec<usize> = (0..l.len())
            .filter(|&i| matches!(l[i].0, Drag(_)))
            .collect();
        assert_eq!(steps, 60, "{l:?}");
        assert!((1..=5).contains(&drags.len()), "{l:?}");
        // The hold's press after the 60 order steps: the list they made
        // anew is not the one it was drawn with.
        assert_eq!(l[60], (Press(Nothing), 0), "{l:?}");
        assert!(drags[0] > 60);
        assert_eq!(w.shared.dropped(), 1);
        assert_eq!(sel_of(rig).screen.order(), 0);
        release(screens);
        drawn(rig, screens);
        // One pass takes 128 entries: 65 one-letter texts alternating
        // with 64 keys (Down, which the search box ignores).
        w.key(MenuKey::Tab);
        act(rig, screens);
        log(rig);
        let letter = |i: u8| char::from(b'a' + i % 26).to_string();
        for i in 0..65 {
            w.menu.push(MenuInput::Text(letter(i)));
            if i < 64 {
                w.key(MenuKey::Down);
            }
        }
        assert!(rig.look().is_none());
        let first: String = (0..64).map(letter).collect();
        assert_eq!(log(rig).len(), 128);
        assert_eq!(sel_of(rig).screen.query(), first);
        assert!(rig.look().is_none());
        assert_eq!(log(rig), [(Input, cursor(rig))]);
        assert_eq!(sel_of(rig).screen.query(), format!("{first}{}", letter(64)));
        assert_eq!(w.menu.dropped(), 0);
    });
}

/// P12: the game thread's side of the pointer allocates nothing: 64
/// presses admitted into the menu queue's reserved storage and taken as
/// one batch, answered by `hit_at` on folder and chart rows whose paths
/// are 260 bytes, dispatched, and 50 drags written to the drag slot, one
/// applied; the queue's storage stays as it was reserved.
#[test]
fn pointer_dispatch_alloc() {
    use crate::pointer::{DragCommand, PointerSlot};
    use skin_model::{FolderId, RowKey};

    let counted = |f: &mut dyn FnMut()| {
        let before = crate::alloc_count::this_thread();
        f();
        crate::alloc_count::this_thread() - before
    };
    // The positive control: the counter sees this thread's allocation.
    assert!(
        counted(&mut || {
            std::hint::black_box(Vec::<u8>::with_capacity(16));
        }) > 0
    );
    let dir = tempfile::tempdir().unwrap();
    let (mut sel, _) = tree(
        dir.path(),
        &[&[
            "f0/s/a.bms",
            "f1/s/b.bms",
            "f2/s/c.bms",
            "d.bms",
            "e.bms",
            "g.bms",
            "h.bms",
        ]],
    );
    // Top: all charts (0), folders f0 to f2 (1 to 3), charts d to h (4 to
    // 7); the cursor on f2, drawn at slot 3.
    sel.started(Vec::new(), Some((3, 7)));
    sel.feed.enter(TimeUs(0));
    let lifetime = sel.feed.lifetime;
    sel.pointer.enter(lifetime);
    assert!(sel.screen.move_to(3));
    let page = sel.screen.page("");
    let mut u = sel.feed.update(&sel.screen, page, TimeUs(0));
    let long = |i: usize| std::path::PathBuf::from(format!("{}{i:03}", "p".repeat(257)));
    for (i, r) in u.view.rows.iter_mut().enumerate() {
        assert_eq!(long(i).as_os_str().len(), 260);
        r.key = match &r.key {
            RowKey::Chart(_) => RowKey::Chart(long(i)),
            RowKey::Folder(_) => RowKey::Folder(FolderId::new(long(i))),
            other => other.clone(),
        };
    }
    let fixture = crate::selection_skin::pointer_fixture(true);
    let limits = skin_model::AtlasLimits {
        max_side: 4_096,
        max_layers: 16,
        reserved_layers: render::RESERVED_LAYERS,
    };
    let (bundle, _) = crate::selection_skin::fixture_scripted(
        limits,
        fixture.path(),
        "s.json",
        crate::screens::ScriptBudget::Unlimited,
    );
    let mut logic = crate::selection_skin::SelectionLogic::new(&bundle, 1);
    let skin = Arc::clone(bundle.skin());
    skin.update_selection(&mut logic.sel, &u.view, &u.labels)
        .unwrap();
    let target = [1_920, 1_080];
    let mut quads = skin_model::QuadBatch::with_capacity(skin.quad_capacity(), skin.run_capacity());
    let frame = skin_model::SelectionFrame {
        now: TimeUs(0),
        target,
        layout: &skin_model::Layout::AUTHOR,
        timers: u.events.timers(),
        app: skin_model::AppReadouts::LAUNCH,
        pointer: None,
    };
    skin.build_selection(&mut logic.sel, &frame, bundle.uvs(), &mut quads)
        .unwrap();
    // Slot 1 draws folder f0, slot 5 chart e.
    let row_hit = |at: [i32; 2], index: u32, kind| {
        assert_eq!(
            skin.hit_at(&logic.sel, crate::pointer::point(at), target, Button::Left)
                .hit,
            Some(skin_model::PointerHit::Row {
                row: RowRef {
                    list_revision: u.list_revision,
                    index,
                    kind,
                },
                button: Button::Left,
            })
        );
    };
    row_hit(slot(1), 1, RowRefKind::Folder);
    row_hit(slot(5), 5, RowRefKind::Chart);
    let built = Built {
        lifetime,
        revision: u.revision,
        list_revision: u.list_revision,
        cursor: Some(3),
        skinned: true,
    };
    let shared = Arc::clone(&sel.pointer.shared);
    let menu = Arc::clone(&sel.menu);
    let word = shared.word();
    let mut capture = Capture::default();
    let mut seen = crate::pointer::Seen::default();
    // The hold the drags belong to, begun on the list slider and
    // dispatched.
    capture.moved(&shared, list_slider(0), word, 0);
    capture.button(&shared, Button::Left, true, word, 0, |i| {
        menu.push_stamped(i, None)
    });
    assert!(sel.pass(None, TimeUs(0)).is_none());
    shared.serve(Some(built), Some(&logic), target, &mut seen);
    assert!(sel.pass(None, TimeUs(0)).is_none());
    assert!(sel.pointer.flight.is_none());
    let capacity = menu.capacity();
    let round = |sel: &mut Selection, capture: &mut Capture, seen: &mut crate::pointer::Seen| {
        let admit = |i| menu.push_stamped(i, None);
        capture.button(&shared, Button::Left, false, word, 0, admit);
        // 63 clicks on rows, then the hold the drags belong to.
        for k in 0..63 {
            let at = if k % 2 == 0 { slot(1) } else { slot(5) };
            capture.moved(&shared, at, word, 0);
            capture.button(&shared, Button::Left, true, word, 0, admit);
            capture.button(&shared, Button::Left, false, word, 0, admit);
        }
        capture.moved(&shared, list_slider(0), word, 0);
        capture.button(&shared, Button::Left, true, word, 0, admit);
        assert!(sel.pass(None, TimeUs(0)).is_none());
        assert!(sel.pointer.flight.is_some());
        shared.serve(Some(built), Some(&logic), target, seen);
        for k in 1..=50 {
            capture.moved(&shared, list_slider(20 * k), word, 0);
            shared.serve(Some(built), Some(&logic), target, seen);
        }
        assert!(sel.pass(None, TimeUs(0)).is_none());
    };
    // Once to warm, then counted.
    round(&mut sel, &mut capture, &mut seen);
    let taken = menu.presses_taken();
    let n = counted(&mut || round(&mut sel, &mut capture, &mut seen));
    assert_eq!(n, 0);
    // Every press dispatched (the last the hold's), then the drag to the
    // list slider's end: the last row.
    assert_eq!(menu.presses_taken(), taken + 64);
    assert_eq!((menu.queued(), sel.pointer.flight), (0, None));
    assert_eq!(sel.screen.cursor(), 7);
    assert_eq!(menu.capacity(), capacity);
    assert_eq!(size_of::<RowRef>(), 16);
    assert!(
        size_of::<PointerSlot>() <= 64,
        "{}",
        size_of::<PointerSlot>()
    );
    assert!(
        size_of::<DragCommand>() <= 96,
        "{}",
        size_of::<DragCommand>()
    );
}

/// A drag with no other input wakes the game thread once its command is
/// written: one look after the wake applies it.
#[test]
fn a_drag_alone_wakes_the_game_thread() {
    let dir = tempfile::tempdir().unwrap();
    let (sel, _) = charts(dir.path(), 3);
    on_pointer(sel, true, None, |rig, w, screens| {
        let c = rig.controls;
        w.down(c, list_slider(0), Button::Left);
        act(rig, screens);
        assert_eq!(log(rig), [(Press(MoveTo(0)), 0)]);
        // A wake owed from before is taken.
        std::thread::park_timeout(Duration::ZERO);
        w.to(c, list_slider(1_000));
        let began = Instant::now();
        std::thread::park_timeout(Duration::from_secs(30));
        assert!(
            began.elapsed() < Duration::from_secs(10),
            "not woken: {:?}",
            began.elapsed()
        );
        assert!(rig.look().is_none());
        assert_eq!(log(rig), [(Drag(MoveTo(3)), 3)]);
    });
}

/// A drag written for a hold and left untaken does nothing once a later
/// press was dispatched: the list slider held and dragged to its end while
/// the game thread looks nowhere, released, then row 2 clicked: the
/// cursor ends on row 2.
#[test]
fn a_later_press_ends_a_drag_left_untaken() {
    let dir = tempfile::tempdir().unwrap();
    let (sel, _) = charts(dir.path(), 5);
    on_pointer(sel, true, None, |rig, w, screens| {
        let c = rig.controls;
        w.down(c, list_slider(0), Button::Left);
        act(rig, screens);
        log(rig);
        w.to(c, list_slider(1_000));
        frames(screens, 2);
        w.up(c, Button::Left);
        w.click(c, row(0, 2), Button::Left);
        act(rig, screens);
        assert_eq!(log(rig), [(Press(MoveTo(2)), 2)]);
        assert_eq!(cursor(rig), 2);
    });
}

/// A pick made by one answer of a batch and refused (no play skin ready)
/// leaves selection in front: the batch's later answers act at the next
/// pass, in order.
#[test]
fn a_refused_pick_leaves_the_rest_of_its_batch_to_act() {
    let dir = tempfile::tempdir().unwrap();
    let (sel, _) = charts(dir.path(), 5);
    on_pointer(sel, true, None, |rig, w, screens| {
        let c = rig.controls;
        for _ in 0..3 {
            w.key(MenuKey::Down);
        }
        act(rig, screens);
        assert_eq!(cursor(rig), 3);
        log(rig);
        rig.skin = crate::render_side::SkinState::Refused("not ready".to_owned());
        // One batch: Enter on the drawn cursor's row, a move to row 1 and
        // two notches.
        hold(screens);
        w.click(c, row(3, 3), Button::Left);
        w.click(c, row(3, 1), Button::Left);
        w.wheel(c, 2);
        assert!(rig.look().is_none());
        grant(screens, 1);
        assert_eq!(take_all(rig), None);
        assert_eq!(
            log(rig),
            [
                (Press(Key(MenuKey::Enter)), 3),
                (Press(MoveTo(1)), 1),
                (Notch(Rows(2)), 3),
            ]
        );
        release(screens);
    });
}

/// P17: a pass that stops at 128 entries with the press of a hold still
/// queued applies no drag of that hold; the next pass dispatches the
/// press, then the drag.
#[test]
fn a_drag_waits_for_its_press_past_a_full_pass() {
    let dir = tempfile::tempdir().unwrap();
    let (sel, _) = charts(dir.path(), 3);
    on_pointer(sel, true, None, |rig, w, screens| {
        let c = rig.controls;
        // 128 entries that change nothing outside the search box: a held
        // Backspace's repeats and one-letter texts, alternating.
        for _ in 0..64 {
            w.key(MenuKey::BackspaceHeld);
            w.menu.push(MenuInput::Text("a".to_owned()));
        }
        w.down(c, list_slider(0), Button::Left);
        w.to(c, list_slider(1_000));
        // The render thread wrote the hold's drag.
        frames(screens, 2);
        assert!(rig.look().is_none());
        let l = log(rig);
        assert_eq!(l.len(), 128);
        assert!(l.iter().all(|&e| e == (Input, 0)), "{l:?}");
        assert_eq!(cursor(rig), 0);
        act(rig, screens);
        assert_eq!(log(rig), [(Press(MoveTo(0)), 0), (Drag(MoveTo(3)), 3)]);
    });
}

/// P2: with the render thread a frame behind, a press on the row the
/// cursor moved to since that frame, drawn off its cursor, moves there
/// (nothing to move) and is not Enter.
#[test]
fn a_press_on_the_cursors_row_drawn_off_the_cursor_is_no_enter() {
    let dir = tempfile::tempdir().unwrap();
    let (sel, _) = charts(dir.path(), 4);
    on_pointer(sel, true, None, |rig, w, screens| {
        let c = rig.controls;
        w.key(MenuKey::Down);
        w.key(MenuKey::Down);
        act(rig, screens);
        assert_eq!(cursor(rig), 2);
        log(rig);
        hold(screens);
        w.key(MenuKey::Down);
        w.click(c, row(2, 3), Button::Left);
        assert!(rig.look().is_none());
        assert_eq!(cursor(rig), 3);
        grant(screens, 1);
        assert_eq!(take_all(rig), None);
        assert_eq!(log(rig), [(Input, 3), (Press(MoveTo(3)), 3)]);
        release(screens);
    });
}

/// P15: a hold's drag is its own movement only. With the render thread
/// held, the list slider pressed, moved to its end and released, then
/// event 13 over the slider pressed without moving: the second hold drags
/// nothing (the first hold's unseen movement is not its), and the cursor
/// stays where the first press put it.
#[test]
fn a_new_hold_drags_nothing_of_an_earlier_holds_movement() {
    let dir = tempfile::tempdir().unwrap();
    let (sel, _) = charts(dir.path(), 5);
    on_pointer(sel, true, None, |rig, w, screens| {
        let c = rig.controls;
        hold(screens);
        w.down(c, list_slider(0), Button::Left);
        w.to(c, list_slider(1_000));
        w.up(c, Button::Left);
        w.down(c, MODE_ON_SLIDER, Button::Left);
        release(screens);
        dragged(rig, screens);
        assert_eq!(log(rig), [(Press(MoveTo(0)), 0), (Press(Nothing), 0)]);
        assert_eq!(cursor(rig), 0);
        w.up(c, Button::Left);
    });
}

/// The window loses its focus through the path the window takes
/// ([`Capture::focus_changed`]), and the game thread, woken by the loss it
/// publishes, runs its passes there, before the window thread goes on: the
/// interleaving in which an input observed before the loss must already be
/// stale.
fn lose_focus(rig: &mut PlayerRig<'_>, w: &mut Window) {
    let c = rig.controls;
    w.capture.focus_changed(&w.shared, false, |focused| {
        c.focus(focused);
        assert_eq!(take_all(rig), None);
    });
}

/// P16: a drag the render thread wrote before a focus loss and the game
/// thread took after it does nothing; once back, a fresh press acts.
#[test]
fn a_focus_loss_drops_a_drag_already_written() {
    let dir = tempfile::tempdir().unwrap();
    let (sel, _) = charts(dir.path(), 5);
    on_pointer(sel, true, None, |rig, w, screens| {
        let c = rig.controls;
        w.down(c, list_slider(0), Button::Left);
        act(rig, screens);
        assert_eq!(log(rig), [(Press(MoveTo(0)), 0)]);
        w.to(c, list_slider(1_000));
        // The render thread wrote the drag; the game thread took nothing.
        frames(screens, 2);
        lose_focus(rig, w);
        act(rig, screens);
        assert_eq!(log(rig), [(Drag(Nothing), 0)]);
        assert_eq!(cursor(rig), 0);
        w.focus(c, true);
        w.click(c, row(0, 2), Button::Left);
        act(rig, screens);
        assert_eq!(log(rig), [(Press(MoveTo(2)), 2)]);
    });
}

/// P16: a press answered before a focus loss and dispatched after it does
/// nothing, nor does a notch queued before it; once back, both act.
#[test]
fn a_focus_loss_drops_an_answered_press_and_a_queued_notch() {
    let dir = tempfile::tempdir().unwrap();
    let (sel, _) = charts(dir.path(), 5);
    on_pointer(sel, true, None, |rig, w, screens| {
        let c = rig.controls;
        // A press, answered on the frame granted, then the focus lost.
        hold(screens);
        w.click(c, row(0, 2), Button::Left);
        assert!(rig.look().is_none());
        grant(screens, 1);
        lose_focus(rig, w);
        release(screens);
        act(rig, screens);
        assert_eq!(log(rig), [(Press(Nothing), 0)], "the answered press");
        assert_eq!(cursor(rig), 0);
        w.focus(c, true);
        // A notch queued, then the focus lost.
        w.wheel(c, 2);
        lose_focus(rig, w);
        act(rig, screens);
        assert_eq!(log(rig), [(Notch(Nothing), 0)], "the queued notch");
        assert_eq!(cursor(rig), 0);
        w.focus(c, true);
        w.click(c, row(0, 2), Button::Left);
        w.wheel(c, 1);
        act(rig, screens);
        assert_eq!(log(rig), [(Press(MoveTo(2)), 2), (Notch(Rows(1)), 3)]);
    });
}

/// Event 330's point.
const SUDDEN: [i32; 2] = [150, 525];
/// Event 332's point.
const HIDDEN: [i32; 2] = [150, 625];

/// The play options `player.toml` holds now: the defaults while it does
/// not exist.
fn player_toml(rig: &PlayerRig<'_>) -> game::PlayerSettings {
    let path = rig.files.root().player_settings();
    if path.exists() {
        game::load_settings(&path).unwrap()
    } else {
        game::PlayerSettings::default()
    }
}

/// The covers' switches `settings` holds.
fn switches(settings: &game::PlayerSettings) -> [bool; 3] {
    let c = settings.options().unwrap().covers();
    [c.sudden.on, c.lift.on, c.hidden.on]
}

/// The settings the last update sent to the render thread carry.
fn sent(screens: &Installers) -> Option<[bool; 3]> {
    let updates = screens.updates.lock().unwrap();
    updates.last().and_then(|u| u.settings).map(|s| s.covers_on)
}

/// K1: with the driver, event 330 turns SUDDEN+ on whatever the row, a
/// folder's here as the source's: the next update shows it, the driver
/// holds it for the next play, and `player.toml` gets it at the next
/// settings write, not at once (the real play's end is
/// `a_cover_turned_after_a_cancelled_load_reaches_the_next_play`). 332
/// twice on a chart row turns HIDDEN+ on and off again.
#[test]
fn a_cover_switch_turns_on_any_row_and_is_written_later() {
    let dir = tempfile::tempdir().unwrap();
    let (sel, _) = tree(dir.path(), &[&["f/s/x.bms", "a.bms"]]);
    let skin = crate::selection_skin::pointer_fixture(true);
    on_pointer_from(&skin, sel, None, true, |rig, w, screens| {
        let c = rig.controls;
        let held = |rig: &PlayerRig<'_>| {
            let c = rig.adjust.as_ref().unwrap().options().covers();
            [c.sudden.on, c.lift.on, c.hidden.on]
        };
        // Folder f under the cursor.
        w.key(MenuKey::Down);
        act(rig, screens);
        log(rig);
        assert_eq!(sel_of(rig).screen.row_kind_at(1), Some(RowRefKind::Folder));
        w.click(c, SUDDEN, Button::Left);
        act(rig, screens);
        assert_eq!(log(rig), [(Press(Cover(CoverKind::Sudden)), 1)]);
        assert_eq!(held(rig), [true, false, false]);
        assert_eq!(sent(screens), Some([true, false, false]));
        // Chart a under the cursor.
        w.key(MenuKey::Down);
        act(rig, screens);
        log(rig);
        w.click(c, HIDDEN, Button::Left);
        w.click(c, HIDDEN, Button::Left);
        act(rig, screens);
        assert_eq!(
            log(rig),
            [
                (Press(Cover(CoverKind::Hidden)), 2),
                (Press(Cover(CoverKind::Hidden)), 2)
            ]
        );
        assert_eq!(held(rig), [true, false, false]);
        // Not written yet; written at the next settings write.
        assert_eq!(switches(&player_toml(rig)), [false; 3]);
        rig.persist();
        assert_eq!(switches(&player_toml(rig)), [true, false, false]);
    });
}

/// K5: with no driver (none was made yet), event 332 on a chart row turns
/// HIDDEN+ on in the options `player.toml` is to hold, shown at once and
/// written at the next settings write.
#[test]
fn a_cover_switch_with_no_driver_reaches_the_files() {
    let dir = tempfile::tempdir().unwrap();
    let (sel, _) = charts(dir.path(), 2);
    on_pointer(sel, true, None, |rig, w, screens| {
        let c = rig.controls;
        w.key(MenuKey::Down);
        act(rig, screens);
        log(rig);
        w.click(c, HIDDEN, Button::Left);
        act(rig, screens);
        assert_eq!(log(rig), [(Press(Cover(CoverKind::Hidden)), 1)]);
        let o = rig.files.play_options().unwrap().covers();
        assert_eq!([o.sudden.on, o.lift.on, o.hidden.on], [false, false, true]);
        assert_eq!(sent(screens), Some([false, false, true]));
        assert_eq!(switches(&player_toml(rig)), [false; 3]);
        rig.persist();
        assert_eq!(switches(&player_toml(rig)), [false, false, true]);
    });
}

/// K6: a preset step after a switch the driver holds writes `player.toml`
/// with the new preset and the switch.
#[test]
fn a_preset_step_writes_the_switch_the_driver_holds() {
    use game::AppRig as _;
    let dir = tempfile::tempdir().unwrap();
    let (sel, _) = charts(dir.path(), 2);
    let presets = dir.path().join("presets");
    std::fs::create_dir_all(&presets).unwrap();
    let skin = crate::selection_skin::pointer_fixture(true);
    on_pointer_from(&skin, sel, None, true, |rig, w, screens| {
        let c = rig.controls;
        let before = rig.files.preset().to_owned();
        let mut shelf = game::Shelf::open(presets, &before).unwrap();
        w.key(MenuKey::Down);
        act(rig, screens);
        log(rig);
        w.click(c, COVER_ON_ROW, Button::Left);
        act(rig, screens);
        assert_eq!(log(rig), [(Press(Cover(CoverKind::Lift)), 1)]);
        assert_eq!(switches(&player_toml(rig)), [false; 3]);
        shelf.step(game::PresetStep::Next);
        rig.presets_changed(Ok(&shelf));
        assert!(rig.files.root().player_settings().exists());
        let written = player_toml(rig);
        assert_ne!(written.preset, before);
        assert_eq!(written.preset, shelf.chosen_name());
        assert_eq!(switches(&written), [false, true, false]);
    });
}

/// P2: a slot whose bar image 0's file is missing draws nothing and takes
/// no click, and a folder row whose image 1's file is missing draws its
/// title with no bar and takes no click; a chart row beside it moves.
#[test]
fn a_slot_or_row_without_its_bar_takes_no_click() {
    let dir = tempfile::tempdir().unwrap();
    let (sel, _) = tree(dir.path(), &[&["f/s/x.bms", "g/s/y.bms", "a.bms"]]);
    let skin = crate::selection_skin::pointer_fixture_with(true, true);
    on_pointer_from(&skin, sel, None, false, |rig, w, screens| {
        let c = rig.controls;
        // All charts, folders f and g, chart a; the cursor on chart a,
        // drawn at slot 3: slot 1 holds folder f, slot 2 folder g.
        for _ in 0..3 {
            w.key(MenuKey::Down);
        }
        act(rig, screens);
        log(rig);
        assert_eq!(cursor(rig), 3);
        assert_eq!(sel_of(rig).screen.row_kind_at(2), Some(RowRefKind::Folder));
        // Slot 1, hidden; slot 2, folder g without its bar.
        w.click(c, slot(1), Button::Left);
        w.click(c, slot(2), Button::Left);
        act(rig, screens);
        assert_eq!(log(rig), [(Press(Nothing), 3), (Press(Nothing), 3)]);
        let rects = last_rects(screens);
        assert!(!rects.contains(&[1_000.0, 200.0, 800.0, 80.0]), "{rects:?}");
        assert!(!rects.contains(&[1_000.0, 300.0, 800.0, 80.0]), "{rects:?}");
        // Slot 0, the "all charts" row with its bar: moved to.
        w.click(c, slot(0), Button::Left);
        act(rig, screens);
        assert_eq!(log(rig), [(Press(MoveTo(0)), 0)]);
    });
}

/// A press on a slot acts on the row the slot shows, wherever the ring
/// repeats it (design.md "Input", Pointer input): on Top's three rows
/// (all charts, c1, c2) with the cursor on c1, slot `i` shows row
/// `(i − 2) mod 3`, so slots 1 and 2 move to c2 and to all charts, and
/// slots 0 and 6, copies of the cursor's row, choose c1. Each case runs on
/// a fresh rig.
// Source: SF-016
#[test]
fn a_press_on_a_repeated_row_acts_on_the_row_it_shows() {
    for (at, want) in [
        (1, MoveTo(2)),
        (2, MoveTo(0)),
        (0, Key(MenuKey::Enter)),
        (6, Key(MenuKey::Enter)),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let (sel, roots) = charts(dir.path(), 2);
        on_pointer(sel, true, None, |rig, w, screens| {
            let c = rig.controls;
            w.key(MenuKey::Down);
            act(rig, screens);
            assert_eq!(cursor(rig), 1);
            log(rig);
            w.click(c, slot(at), Button::Left);
            let pick = take_all(rig);
            let cursor = match want {
                MoveTo(to) => {
                    assert_eq!(pick, None, "slot {at}");
                    to
                }
                _ => {
                    assert_eq!(
                        pick,
                        Some(game::Pick::Play(roots[0].join("c1.bms"))),
                        "slot {at}"
                    );
                    1
                }
            };
            assert_eq!(log(rig), [(Press(want), cursor)], "slot {at}");
        });
    }
}

/// The wheel steps around the list's ring and sounds `scratch` once a
/// notch, whole laps that bring the cursor back included; on a one-row
/// list it sounds and stays.
// Source: SF-012
// Source: SF-016
#[test]
fn the_wheel_steps_around_the_ring() {
    use audio::SystemKind;
    let starts = |rig: &mut PlayerRig<'_>| {
        rig.audio
            .control
            .failure_probe()
            .system_starts(SystemKind::Scratch)
    };
    // Top: all charts and three charts.
    let dir = tempfile::tempdir().unwrap();
    let (sel, _) = charts(dir.path(), 3);
    let skin = crate::selection_skin::pointer_fixture(true);
    on_pointer_from(&skin, sel, None, true, |rig, w, screens| {
        let c = rig.controls;
        let mut last = starts(rig);
        for (notches, at, sounds) in [(1, 1, 1), (-3, 2, 3), (4, 2, 4), (-4, 2, 4)] {
            w.wheel(c, notches);
            act(rig, screens);
            assert_eq!(log(rig), [(Notch(Rows(notches)), at)], "{notches}");
            let now = starts(rig);
            assert_eq!(now - last, sounds, "{notches} notches");
            last = now;
        }
    });
    // All charts entered with one chart: a one-row list.
    let dir = tempfile::tempdir().unwrap();
    let (sel, _) = charts(dir.path(), 1);
    on_pointer_from(&skin, sel, None, true, |rig, w, screens| {
        let c = rig.controls;
        w.key(MenuKey::Enter);
        act(rig, screens);
        assert_eq!(sel_of(rig).screen.selectable(), 1);
        log(rig);
        let last = starts(rig);
        w.wheel(c, 1);
        act(rig, screens);
        assert_eq!(log(rig), [(Notch(Rows(1)), 0)]);
        assert_eq!(starts(rig) - last, 1, "a notch on one row");
    });
}

/// C24-5, C24-8 through the pointer's own path (design.md "State Model",
/// system sounds, Selection): each look's requests to the audio thread.
/// The wheel sounds `scratch` once a notch; a click on a
/// row, the list slider and a volume slider move or set without a sound;
/// the order button and a cover switch sound `o-change`.
// Source: SF-012
#[test]
fn the_wheel_sounds_a_row_a_notch() {
    use audio::SystemKind;
    let dir = tempfile::tempdir().unwrap();
    let (sel, _) = charts(dir.path(), 8);
    let skin = crate::selection_skin::pointer_fixture(true);
    on_pointer_from(&skin, sel, None, true, |rig, w, screens| {
        let c = rig.controls;
        let probe = rig.audio.control.failure_probe();
        let starts = |p: &game::OutputProbe| {
            [SystemKind::Scratch, SystemKind::OptionChange].map(|k| p.system_starts(k))
        };
        // Positive control: a start queued moves its count.
        rig.audio
            .control
            .system_start(SystemKind::OptionChange, false, None)
            .unwrap();
        assert_eq!(probe.system_starts(SystemKind::OptionChange), 1);
        let mut last = starts(&probe);
        let mut took = |p: &game::OutputProbe| {
            let now = starts(p);
            let d = [now[0] - last[0], now[1] - last[1]];
            last = now;
            d
        };
        w.wheel(c, 3);
        act(rig, screens);
        assert_eq!(log(rig), [(Notch(Rows(3)), 3)]);
        assert_eq!(took(&probe), [3, 0], "three notches down");
        w.wheel(c, -1);
        act(rig, screens);
        assert_eq!(log(rig), [(Notch(Rows(-1)), 2)]);
        assert_eq!(took(&probe), [1, 0], "a notch up");
        w.click(c, row(2, 5), Button::Left);
        act(rig, screens);
        assert_eq!(log(rig), [(Press(MoveTo(5)), 5)]);
        w.click(c, list_slider(0), Button::Left);
        act(rig, screens);
        assert_eq!(log(rig), [(Press(MoveTo(0)), 0)]);
        w.click(c, volume_at(200), Button::Left);
        act(rig, screens);
        assert_eq!(log(rig), [(Press(Volume(game::Channel::System, 20)), 0)]);
        assert_eq!(took(&probe), [0, 0], "a click and two sliders");
        w.click(c, ORDER, Button::Left);
        act(rig, screens);
        assert_eq!(log(rig), [(Press(Key(MenuKey::Order)), 0)]);
        assert_eq!(took(&probe), [0, 1], "the order button");
        w.click(c, COVER_ON_ROW, Button::Left);
        act(rig, screens);
        assert_eq!(log(rig), [(Press(Cover(CoverKind::Lift)), 0)]);
        assert_eq!(took(&probe), [0, 1], "a cover switch turned");
    });
}

/// C24-5 and C25-5 (design.md "Audio", Mixing: one-shot starts leave the
/// start ring's last four places to the reserved kinds): a wheel of 70
/// notches on a list of 100 charts and Enter, taken by one look while the
/// audio thread takes no request: the look asks for 70 `scratch`, of which
/// the ring takes 60 and refuses 10, counted; the choice's decision sound
/// still finds its place, and sounds the installed set's `decide` once
/// the audio thread runs again.
// Source: SF-012
#[test]
fn a_choice_after_a_cue_burst_sounds_decide() {
    use crate::system_sounds::tests::{Fixture, wait};
    use audio::SystemKind;
    let fx = Fixture::new();
    fx.sound("bgm/A", SystemKind::Select, 96_000);
    fx.sound("bgm/A", SystemKind::Decide, 480_000);
    let root = fx.root();
    crate::system_sounds::arm(move |setup, _| setup.root = root);
    let dir = tempfile::tempdir().unwrap();
    let (sel, _) = charts(dir.path(), 100);
    let gate = Arc::new(crate::dev::AudioGate::default());
    let skin = crate::selection_skin::pointer_fixture(true);
    let held = Arc::clone(&gate);
    on_pointer_gated(&skin, sel, None, false, Some(held), |rig, w, _| {
        let c = rig.controls;
        let probe = rig.audio.control.failure_probe();
        wait("A installed", || {
            rig.poll_system_sounds();
            rig.audio.control.system_installed().is_some()
        });
        let a = rig.audio.control.system_installed().unwrap();
        // The entry's loop sounding: the start ring holds nothing.
        wait("A's loop", || {
            probe.reserved(SystemKind::Select) == Some((a, true))
        });
        gate.hold();
        wait("the audio thread held", || gate.stopped());
        let scratch = probe.system_starts(SystemKind::Scratch);
        let refused = rig.audio.control.counters().system_refused();
        w.wheel(c, 70);
        w.key(MenuKey::Enter);
        let pick = take_all(rig).expect("Enter chooses");
        assert_eq!(cursor(rig), 70);
        assert_eq!(log(rig), [(Notch(Rows(70)), 70), (Input, 70)]);
        assert_eq!(probe.system_starts(SystemKind::Scratch) - scratch, 60);
        assert_eq!(rig.audio.control.counters().system_refused() - refused, 10);
        let _ = rig.entered_decision(&pick, game::Decision::off());
        assert_eq!(probe.system_starts(SystemKind::Decide), 1);
        gate.release();
        wait("the decision sound", || {
            probe.reserved(SystemKind::Decide).is_some()
        });
        assert_eq!(probe.reserved(SystemKind::Decide), Some((a, false)));
    });
}
