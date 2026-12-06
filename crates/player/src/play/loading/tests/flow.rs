//! `game::load_and_open` on the player's rig with its threads (S10 item
//! 9.4a plan §2.3, §2.4, §2.8): a selection's loading state on a render
//! thread of [`Installers`], an input thread serving the rig's link, and
//! the opener's steps met at the rig's test gates (the epoch's refresh,
//! the revalidation), the screen's held commit and the held end of the
//! loading lifetime, never by timing. A watchdog
//! (`TAPESTRY_TEST_WATCHDOG`, seconds) panics a wait that never ends.

use std::sync::Arc;
use std::time::{Duration, Instant};

use bms_model::TimeUs;
use game::{Adjust, AppRig as _, Command, CoverKind, Leave, LiveError};

use super::{Keyboard, accepting, covers, fenced, on_input_rig_with, watchdog};
use crate::imports::tests as imports;
use crate::play::PlayerRig;
use crate::render_side::ScreenError;
use crate::render_side::tests::{Installers, bundle};
use crate::tuning::{Acceptance, KeyEvent};

/// How the opener's run ended.
type Ended = Result<Leave, LiveError<ScreenError>>;

/// Waits until `done`, looking every 1 ms; panics past the watchdog.
#[track_caller]
fn until(what: &str, mut done: impl FnMut() -> bool) {
    let began = Instant::now();
    while !done() {
        assert!(began.elapsed() < watchdog(), "{what} never happened");
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// The chart `text` (its notes included) loaded under `settings`, its
/// file kept in the directory returned.
fn chart(text: &str, settings: game::Settings) -> (tempfile::TempDir, game::Loaded) {
    let dir = tempfile::tempdir().unwrap();
    let root = game::DataRoot::new(dir.path().join("root"));
    let path = dir.path().join("a.bms");
    std::fs::write(&path, text).unwrap();
    let config = game::SessionConfig {
        lead_in: TimeUs(1_000_000),
        step: TimeUs(1_000),
        start: TimeUs(0),
        effects: 64,
        seed: 1,
        speed: bms_model::Speed::NORMAL,
        app_version: "0.0.0-test".to_owned(),
        provenance: replay::BuildProvenance::Development,
        receive: replay::ReceiveMethod::Scripted,
        autoplay: None,
    };
    let parts = game::Parts::unsaved(&settings.player);
    let loaded = game::Loaded::load(root, settings, &path, config, parts).unwrap();
    (dir, loaded)
}

/// A record sink that saves nothing and answers every best read with
/// `answer`.
struct Answers(game::BestLookup);

impl game::RecordSink for Answers {
    fn save(&mut self, _: &replay::PlayRecord) -> Result<game::RecordRef, game::SaveError> {
        Err(std::io::Error::other("not saved").into())
    }

    fn best_before(&mut self, _: &game::BestKey, _: &rules::RulePreset) -> game::BestLookup {
        self.0.clone()
    }
}

/// A record sink that saves nothing and answers every read of a play's
/// best and progress with its one answer.
struct PacedAnswers(game::PlayBest);

impl game::RecordSink for PacedAnswers {
    fn save(&mut self, _: &replay::PlayRecord) -> Result<game::RecordRef, game::SaveError> {
        Err(std::io::Error::other("not saved").into())
    }

    fn play_best(
        &mut self,
        _: &game::BestKey,
        _: &rules::RulePreset,
        _: Option<game::ProgressQuery>,
    ) -> game::PlayBest {
        self.0.clone()
    }
}

/// A chart at 120 BPM with 27 notes, LIFT and HIDDEN on, the player's
/// target `target`, its best reads answered with `answer` (no library for
/// `None`).
fn notes_27(
    target: game::ScoreTarget,
    answer: Option<game::BestLookup>,
) -> (tempfile::TempDir, game::Loaded) {
    notes_27_with(
        target,
        answer.map(|a| Box::new(Answers(a)) as Box<dyn game::RecordSink>),
    )
}

/// [`notes_27`] with the record sink `records`.
fn notes_27_with(
    target: game::ScoreTarget,
    records: Option<Box<dyn game::RecordSink>>,
) -> (tempfile::TempDir, game::Loaded) {
    let mut settings = covers();
    settings.player.target = target;
    let dir = tempfile::tempdir().unwrap();
    let root = game::DataRoot::new(dir.path().join("root"));
    let path = dir.path().join("a.bms");
    std::fs::write(&path, format!("#BPM 120\n#00111:{}\n", "01".repeat(27))).unwrap();
    let config = game::SessionConfig {
        lead_in: TimeUs(1_000_000),
        step: TimeUs(1_000),
        start: TimeUs(0),
        effects: 64,
        seed: 1,
        speed: bms_model::Speed::NORMAL,
        app_version: "0.0.0-test".to_owned(),
        provenance: replay::BuildProvenance::Development,
        receive: replay::ReceiveMethod::Scripted,
        autoplay: None,
    };
    let parts = game::Parts {
        records,
        ..game::Parts::unsaved(&settings.player)
    };
    let loaded = game::Loaded::load(root, settings, &path, config, parts).unwrap();
    (dir, loaded)
}

/// A chart at 120 BPM with one note, LIFT and HIDDEN on.
fn plain() -> (tempfile::TempDir, game::Loaded) {
    chart("#PLAYLEVEL 13\n#BPM 120\n#00111:01\n", covers())
}

/// A pending play skin built from `body`.
fn pending_play(body: &str) -> (tempfile::TempDir, crate::imports::PendingSkin) {
    let r = crate::render_common::offscreen(1_920, 1_080);
    let t = imports::target(&r);
    let dir = imports::lua_skin(body);
    let (p, _) = imports::pending(imports::play(
        &imports::choice(dir.path(), "play.luaskin"),
        &t,
    ));
    (dir, crate::imports::PendingSkin::new(p))
}

/// What a test reaches beside the game thread: the controls, the
/// keyboard, the screens and the render thread's holds, and the opener's
/// gates on the rig.
struct Side<'a> {
    controls: &'a crate::controls::Controls,
    keys: &'a Keyboard,
    screens: &'a Installers,
    loading_end: Arc<crate::render_side::TestGate>,
    ack: crate::render_side::AckHold,
    gates: Arc<crate::play::loading::OpeningGates>,
    tuning: Arc<crate::tuning::LiveTuning>,
    /// Set once `load_and_open` returned.
    returned: std::sync::atomic::AtomicBool,
}

impl Side<'_> {
    /// Lets every hold go.
    fn let_go(&self) {
        self.loading_end.hold(false);
        self.ack.hold(false);
        self.gates.refresh.hold(false);
        self.gates.revalidate.hold(false);
        self.screens.hold_commits(false);
        skin_beatoraja::vm_hooks::release();
    }

    /// A settings key pressed and released, from the window thread's side.
    fn tap(&self, a: Adjust) {
        self.controls.settings_key(a, KeyEvent::Press);
        self.controls.settings_key(a, KeyEvent::Release);
    }

    /// Waits until recording opened after the `ends`-th end of loading
    /// (acceptance, closed for the candidate, reads open once the input
    /// thread opened it), then presses the quit key until the run returns:
    /// the play aborts, and its result is left.
    fn quit_the_play(&self, ends: u64) {
        until("recording opened", || {
            self.loading_end.passed() >= ends && self.tuning.acceptance() == Acceptance::Open
        });
        self.quit_until_returned();
    }

    /// Presses the quit key until the run returns.
    fn quit_until_returned(&self) {
        let began = Instant::now();
        while !self.returned.load(std::sync::atomic::Ordering::SeqCst) {
            assert!(began.elapsed() < watchdog(), "the run never returned");
            self.controls.command(Command::Quit);
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Waits for the end of loading's answer held (O13 or a deferral's
    /// second end), quits, and lets it go: the next look leaves.
    fn quit_at_the_end_of_loading(&self) {
        until("the end of loading held", || self.loading_end.waiting());
        self.controls.command(Command::Quit);
        self.loading_end.hold(false);
    }
}

/// `f` on a player's rig in a selection's loading state of `loaded`'s
/// chart, the chart's load done as `load_chart` leaves it (its attachment,
/// a refusal ignored), with a fixed play skin or `pending`, and the quit
/// key leaving rather than ending the run, as with selection. With
/// `held_ack`, the loading lifetime's first presented frame is held
/// unacknowledged from before the lifetime begins.
fn on_loading<R>(
    loaded: &mut game::Loaded,
    pending: Option<&str>,
    held_ack: bool,
    f: impl FnOnce(&mut PlayerRig<'_>, &Side<'_>, &mut game::Loaded) -> R,
) -> R {
    on_loading_with(loaded, pending, held_ack, false, None, f)
}

/// [`on_loading`], with every loading frame refused from before the
/// lifetime begins while `refused`, and the first frame's hold bound
/// `hold` when given, from before the lifetime begins.
fn on_loading_with<R>(
    loaded: &mut game::Loaded,
    pending: Option<&str>,
    held_ack: bool,
    refused: bool,
    hold: Option<TimeUs>,
    f: impl FnOnce(&mut PlayerRig<'_>, &Side<'_>, &mut game::Loaded) -> R,
) -> R {
    let _serial = imports::serial();
    // Built under the lock: its base import's VM is counted by the
    // serialized tests that read the live VM count.
    let (_skin_dir, pending) = match pending.map(pending_play) {
        Some((dir, skin)) => (Some(dir), Some(skin)),
        None => (None, None),
    };
    let screens = Installers::default();
    let chart = Arc::new(loaded.chart().clone());
    let render = if pending.is_some() {
        let render = screens.spawn_bare();
        render.load(chart, None).unwrap();
        assert_eq!(
            render.pend(skin_model::ScreenKind::Play).wait().unwrap(),
            game::Preparation::Ready
        );
        render
    } else {
        screens.spawn(&chart, &bundle())
    };
    if let Some(bound) = hold {
        render.set_first_frame_hold(bound);
        // A page presented before the lifetime: the image the hold keeps.
        render.show_decision(crate::menu_screen::MenuPage::default(), None);
        until("the page presented", || {
            screens.menu_frames.lock().unwrap().len() >= 2
        });
    }
    on_input_rig_with(covers(), render, |rig, keys| {
        let dir = tempfile::tempdir().unwrap();
        let (sel, _) = crate::selection::tests::tree(dir.path(), &[&["b.bms"]]);
        rig.selection = Some(sel);
        rig.pending = pending;
        rig.controls.quit_leaves();
        rig.render.hold_loading_ack(held_ack);
        screens
            .refuse_loading
            .store(refused, std::sync::atomic::Ordering::Release);
        rig.entered_selection();
        rig.entered_loading(loaded.path());
        if let Some((driver, mut pump)) = rig.adjustments() {
            let _ = driver.attach_loaded(loaded, &mut pump);
        }
        let side = Side {
            controls: rig.controls,
            keys,
            screens: &screens,
            loading_end: rig.render.loading_end_gate(),
            ack: rig.render.ack_hold(),
            gates: Arc::clone(&rig.opening_gates),
            tuning: Arc::clone(rig.controls.tuning()),
            returned: std::sync::atomic::AtomicBool::new(false),
        };
        let out = f(rig, &side, loaded);
        side.let_go();
        out
    })
}

/// `load_and_open` on the game thread while `helper` runs beside it. A
/// helper that panics lets every hold go and closes the window, so the
/// run ends and the panic is reported; a run that never returns ends the
/// process ([`crate::tests::Watchdog`]).
fn open_with(
    loaded: &mut game::Loaded,
    rig: &mut PlayerRig<'_>,
    side: &Side<'_>,
    helper: impl FnOnce() + Send,
) -> Ended {
    // A run that never returns ends the process: the scope would join
    // its helper forever.
    let _watchdog = crate::tests::Watchdog::arm("load_and_open");
    std::thread::scope(|s| {
        let helper = s.spawn(|| {
            let ran = std::panic::catch_unwind(std::panic::AssertUnwindSafe(helper));
            if ran.is_err() {
                side.let_go();
                side.controls.close();
            }
            ran
        });
        let ended = game::load_and_open(loaded, rig);
        side.returned
            .store(true, std::sync::atomic::Ordering::SeqCst);
        if let Err(panic) = helper.join().unwrap() {
            std::panic::resume_unwind(panic);
        }
        ended
    })
}

/// SELECT and START together on the keyboard: HIDDEN selected (LIFT is
/// after the attempt's entry), one accepted adjustment.
fn select_hidden(rig: &mut PlayerRig<'_>, side: &Side<'_>) -> u64 {
    let base = fenced(rig);
    side.keys.both();
    assert_eq!(fenced(rig), base + 1);
    assert_eq!(selected(rig), Some(CoverKind::Hidden));
    base + 1
}

/// Gives the window its focus back, lost before the loading state began
/// (`Controls::focus`), only once
/// `ready` holds: the loading state waits for focus, so it cannot end and
/// the opening (its O5 refresh first) cannot begin before it, while the
/// render thread goes on preparing. A fixture that needs the load-ready
/// preparation answered or staged before O5 orders it with this, never
/// with a minimum's length (design.md "Play Lifecycle", the loading
/// state's wait).
fn focused_once(side: &Side<'_>, what: &str, ready: impl FnMut() -> bool) {
    until(what, ready);
    side.controls.focus(true);
}

/// The cover the reducer has selected.
fn selected(rig: &PlayerRig<'_>) -> Option<CoverKind> {
    rig.adjust.as_ref().and_then(|d| d.snapshot().target)
}

/// After the opener returned to the page or selection: acceptance open on
/// both sides, a display offset key steps and START with SELECT act.
#[track_caller]
fn tuning_works(rig: &mut PlayerRig<'_>, side: &Side<'_>) {
    settings_key_steps(rig, side);
    let base = fenced(rig);
    side.keys.both();
    assert_eq!(fenced(rig), base + 1);
}

/// Acceptance open on both sides, and a display offset key steps.
#[track_caller]
fn settings_key_steps(rig: &mut PlayerRig<'_>, side: &Side<'_>) {
    assert_eq!(rig.controls.tuning().acceptance(), Acceptance::Open);
    assert!(accepting(rig));
    let before = rig.controls.tuning().get().display_offset_us;
    side.tap(Adjust::DisplayOffsetUp);
    assert_eq!(
        rig.controls.tuning().get().display_offset_us,
        before + 1_000
    );
}

/// E1 (M13): a fixed play skin and no result skin, so the preparation
/// begun at load-ready sends its screen request with the load's epoch at
/// once, answered before O5 ([`focused_once`]); the epoch's refresh at O5
/// names the next one, which the final readiness stamps and the commit
/// installs. HIDDEN, selected before,
/// stays selected through the refresh. (The held repeating control of the
/// row cannot be down through the wait here: every repeating adjustment
/// holds START, which holds the wait; its half is the driver's
/// `the_epoch_refresh_keeps_the_selected_cover_and_holds`.)
#[test]
fn the_final_readiness_stamps_the_attempts_epoch() {
    let (_dir, mut loaded) = plain();
    on_loading(&mut loaded, None, false, |rig, side, loaded| {
        let accepted = select_hidden(rig, side);
        let epochs = rig.render.epochs_probe();
        side.loading_end.hold(true);
        side.controls.focus(false);
        let ended = open_with(loaded, rig, side, || {
            focused_once(side, "the load's epoch answered", || epochs().0 > 0);
            side.quit_at_the_end_of_loading();
        });
        assert!(matches!(ended, Ok(Leave::Back)), "{ended:?}");
        let (staged, committed) = rig.render.epochs();
        assert!(staged > 0);
        assert_eq!(committed, staged + 1, "e2, named at O5, not e1");
        assert_eq!(side.gates.refresh.passed(), 1);
        assert_eq!(fenced(rig), accepted, "the refresh is no change");
        assert_eq!(selected(rig), Some(CoverKind::Hidden));
    });
}

/// A choice's loading lifetime, through to recording past READY, gives
/// its skin the settings from its first loading frame (design.md
/// "Rendering and Skins", loading state): that frame's update is the
/// lifetime's first, carrying the adjustments' settings (LIFT and HIDDEN
/// on), and the stored covers the frame gives the skin are theirs.
#[test]
fn the_first_loading_frame_reads_the_lifetimes_settings() {
    let (_dir, mut loaded) = plain();
    on_loading(&mut loaded, None, false, |rig, side, loaded| {
        let ended = open_with(loaded, rig, side, || side.quit_the_play(1));
        assert!(matches!(ended, Ok(Leave::Back)), "{ended:?}");
        let seen = side.screens.loading_seen.lock().unwrap();
        let (_, update, covers) = *seen.first().expect("a loading frame");
        let settings = update
            .expect("the first frame's update")
            .expect("its settings");
        let stored = settings.options.covers();
        assert!(!stored.sudden.on && stored.lift.on && stored.hidden.on);
        assert!(!covers.cover_enabled && covers.lift_enabled && covers.hidden_enabled);
        assert_eq!(covers, render::cover_settings(&settings));
    });
}

/// The play skin committed out of the loading state prepares the play's
/// best and target, set before the preparation begun at load-ready, the
/// preset and screen unchanged so that preparation is the one committed
/// (stage 3, S10-10): 27 notes, a known best of 40 under `"next"` gives
/// rank 21, 42; no library under `"max"` gives 54.
#[test]
fn the_committed_play_skin_has_the_plays_best_and_target() {
    let known = game::BestLookup::Known(game::BestScore {
        plays: 1,
        ex: Some(40),
        bp: Some(0),
        max_combo: None,
        clear: None,
    });
    let cases = [
        (game::ScoreTarget::Next, Some(known), (40, true, 42)),
        (game::ScoreTarget::Max, None, (0, false, 54)),
    ];
    for (target, answer, (best, best_known, t)) in cases {
        let (_dir, mut loaded) = notes_27(target, answer);
        on_loading(&mut loaded, None, false, |rig, side, loaded| {
            side.loading_end.hold(true);
            let ended = open_with(loaded, rig, side, || side.quit_at_the_end_of_loading());
            assert!(matches!(ended, Ok(Leave::Back)), "{ended:?}");
            assert_eq!(rig.preps, 1, "{target:?}: the load-ready preparation");
            assert_eq!(
                *side.screens.committed_scores.lock().unwrap(),
                [skin_model::ScoreBasis {
                    best,
                    best_known,
                    target: t,
                    seeded: false,
                }],
                "{target:?}"
            );
        });
    }
}

/// The play skin committed out of the loading state prepares the best
/// paced by its play, read with the best before the preparation begun at
/// load-ready (design.md "Personal Bests", skin projections): 27 notes, a
/// best of 40 whose progress is six GREATs, PERFECT and GREAT in turn
/// eight times, then five PERFECTs, gives its cumulative EX under the play
/// preset, 6 at p = 6 where the line gives 8. A refused progress keeps the best of 40 and gives no
/// series; no library gives neither.
#[test]
fn the_committed_play_skin_has_the_best_plays_pace() {
    use rules::Judgment::{Great, Perfect};
    let mut progress = vec![Great; 6];
    for _ in 0..8 {
        progress.extend([Perfect, Great]);
    }
    progress.extend([Perfect; 5]);
    let counted = |j: &rules::Judgment| match j {
        Perfect => 2,
        Great => 1,
        _ => 0,
    };
    let mut series = vec![0_u32];
    for j in &progress {
        series.push(series.last().unwrap() + counted(j));
    }
    assert_eq!((progress.len(), series[27], series[6]), (27, 40, 6));
    let best = game::BestLookup::Known(game::BestScore {
        plays: 2,
        ex: Some(40),
        bp: Some(0),
        max_combo: None,
        clear: None,
    });
    let answer = |progress| {
        Some(Box::new(PacedAnswers(game::PlayBest {
            best: best.clone(),
            progress,
        })) as Box<dyn game::RecordSink>)
    };
    let cases = [
        (
            answer(game::ProgressLookup::Known(progress.clone().into())),
            40,
            Some(series),
        ),
        (
            answer(game::ProgressLookup::Refused("refused".to_owned())),
            40,
            None,
        ),
        (None, 0, None),
    ];
    for (records, best, pace) in cases {
        let (_dir, mut loaded) = notes_27_with(game::ScoreTarget::Max, records);
        on_loading(&mut loaded, None, false, |rig, side, loaded| {
            side.loading_end.hold(true);
            let ended = open_with(loaded, rig, side, || side.quit_at_the_end_of_loading());
            assert!(matches!(ended, Ok(Leave::Back)), "{ended:?}");
            assert_eq!(rig.preps, 1, "the load-ready preparation");
            let scores = side.screens.committed_scores.lock().unwrap();
            assert_eq!(scores.iter().map(|s| s.best).collect::<Vec<_>>(), [best]);
            assert_eq!(
                *side.screens.committed_paces.lock().unwrap(),
                std::slice::from_ref(&pace)
            );
        });
    }
}

/// E1b: a pending play skin whose specialization still runs at O5: the
/// load's epoch is still pending, so the refresh attaches nothing and
/// names no epoch; the specialization's screen request then takes the
/// load's epoch, which the final readiness stamps.
#[test]
fn a_pending_skin_keeps_the_loads_epoch() {
    let (_dir, mut loaded) = plain();
    on_loading(
        &mut loaded,
        Some("local lv = ms.number(96)"),
        false,
        |rig, side, loaded| {
            // The specialization's VM is held at its destruction: the job
            // does not end until let go.
            skin_beatoraja::vm_hooks::hold();
            side.gates.refresh.hold(true);
            side.loading_end.hold(true);
            let ended = open_with(loaded, rig, side, || {
                until("the specialization held", || {
                    skin_beatoraja::vm_hooks::waiting() > 0
                });
                until("the refresh", || side.gates.refresh.waiting());
                // Still specializing at O5: let it go only now.
                skin_beatoraja::vm_hooks::release();
                side.gates.refresh.hold(false);
                side.quit_at_the_end_of_loading();
            });
            skin_beatoraja::vm_hooks::release();
            assert!(matches!(ended, Ok(Leave::Back)), "{ended:?}");
            let (staged, committed) = rig.render.epochs();
            assert!(staged > 0);
            assert_eq!(committed, staged, "e1, the load's");
            assert_eq!(side.gates.refresh.passed(), 1);
        },
    );
}

/// E3 (and A11's player half): a settings key pressed after the opening's
/// copy is found at the revalidation: the opening retries locally, the
/// preparation kept (answered at the load's epoch before O5,
/// [`focused_once`]), and its second refresh names e3, which the final
/// readiness stamps. HIDDEN stays selected through the retry.
#[test]
fn a_local_retry_stamps_the_new_epoch() {
    let (_dir, mut loaded) = plain();
    on_loading(&mut loaded, None, false, |rig, side, loaded| {
        let accepted = select_hidden(rig, side);
        let offset = rig.controls.tuning().get().display_offset_us;
        let epochs = rig.render.epochs_probe();
        side.gates.revalidate.hold(true);
        side.loading_end.hold(true);
        side.controls.focus(false);
        let ended = open_with(loaded, rig, side, || {
            focused_once(side, "the load's epoch answered", || epochs().0 > 0);
            until("the revalidation", || side.gates.revalidate.waiting());
            side.tap(Adjust::DisplayOffsetUp);
            side.gates.revalidate.hold(false);
            side.quit_at_the_end_of_loading();
        });
        assert!(matches!(ended, Ok(Leave::Back)), "{ended:?}");
        let (staged, committed) = rig.render.epochs();
        assert_eq!(committed, staged + 2, "e3: e2 was the retried attempt's");
        assert_eq!(side.gates.refresh.passed(), 2);
        assert_eq!(side.gates.revalidate.passed(), 2);
        assert_eq!(rig.preps, 1, "the preparation was kept");
        assert_eq!(fenced(rig), accepted);
        assert_eq!(selected(rig), Some(CoverKind::Hidden));
        assert_eq!(
            loaded.settings().device.display_offset_us,
            offset + 1_000,
            "the retry's copy took the press"
        );
    });
}

/// A10c, the production half: Floating without references. The load's
/// attachment was refused and ignored; the refresh at O5 attaches again
/// and reports the refusal, the preparation begun at load-ready, staged
/// before O5 ([`focused_once`]), is discarded, nothing is committed and
/// recording does not open; tuning acceptance is open after.
#[test]
fn a_failed_load_attachment_is_refused_at_o5() {
    // A tempo with no exact ratio: no START reference.
    let (_dir, mut loaded) = chart(
        "#PLAYLEVEL 13\n#BPM 150.000000000000000001\n#00111:01\n",
        covers(),
    );
    assert!(loaded.attempt_tempo().references().is_err());
    on_loading(&mut loaded, None, false, |rig, side, loaded| {
        side.controls.focus(false);
        let ended = open_with(loaded, rig, side, || {
            focused_once(side, "the preparation staged", || {
                side.screens.log().iter().any(|l| l.contains(" prepare "))
            });
        });
        let Err(LiveError::Preparation(why)) = &ended else {
            panic!("{ended:?}");
        };
        assert!(
            why.reason.contains("Floating hi-speed cannot be solved"),
            "{why:?}"
        );
        assert_eq!(side.gates.refresh.passed(), 1);
        assert_eq!(rig.render.epochs().1, 0, "nothing committed");
        // The discard is the render thread's to note.
        until("the staging discarded", || {
            side.screens
                .log()
                .last()
                .is_some_and(|l| l.ends_with(" discard"))
        });
        let log = side.screens.log();
        let staged = log
            .iter()
            .position(|l| l.contains(" prepare "))
            .expect("prepared at load-ready");
        assert_eq!(log[staged + 1..], ["1 discard"], "{log:?}");
        assert!(rig.prep.is_none(), "the handle disposed of");
        assert_eq!(side.gates.revalidate.passed(), 0);
        assert_eq!(rig.controls.tuning().acceptance(), Acceptance::Open);
    });
}

/// A13, the flow's half: a settings key and START with SELECT pressed
/// while the commit's reply is held, or while the end of loading's
/// answer is held, act on nothing; once the last look's quit returned,
/// a fresh press acts again.
#[test]
fn a_press_in_the_closed_gap_is_discarded_and_rearms() {
    for at_commit in [true, false] {
        let (_dir, mut loaded) = plain();
        on_loading(&mut loaded, None, false, |rig, side, loaded| {
            let accepted = fenced(rig);
            let offset = rig.controls.tuning().get().display_offset_us;
            side.screens.hold_commits(at_commit);
            side.loading_end.hold(true);
            let ended = open_with(loaded, rig, side, || {
                if at_commit {
                    until("the commit held", || side.screens.commit_held());
                } else {
                    until("the end held", || side.loading_end.waiting());
                }
                side.tap(Adjust::DisplayOffsetUp);
                side.keys.both();
                side.screens.hold_commits(false);
                side.quit_at_the_end_of_loading();
            });
            assert!(matches!(ended, Ok(Leave::Back)), "{ended:?}");
            assert_eq!(
                rig.controls.tuning().get().display_offset_us,
                offset,
                "{at_commit}"
            );
            assert!(rig.controls.tuning().held().is_empty(), "{at_commit}");
            assert_eq!(fenced(rig), accepted, "{at_commit}");
            tuning_works(rig, side);
        });
    }
}

/// A14: a quit at the last look, after the commit and the end of
/// loading: the run is left for the page, the committed installation
/// stays, its play abandoned on the render thread after the commit (its
/// movies go), and acceptance is open again on both sides: on the
/// practice page a settings key steps, while START with SELECT, the
/// panels' between attempts (design.md "Play Adjustments", settings),
/// act on nothing.
// Revert: the abandonment dropped from `PlayerRig::end_presentation` ->
// "the committed request abandoned".
#[test]
fn a_quit_at_the_last_look_reopens_tuning_on_the_page() {
    let (_dir, mut loaded) = plain();
    on_loading(&mut loaded, None, false, |rig, side, loaded| {
        side.loading_end.hold(true);
        let ended = open_with(loaded, rig, side, || side.quit_at_the_end_of_loading());
        assert!(matches!(ended, Ok(Leave::Back)), "{ended:?}");
        assert!(rig.render.epochs().1 > 0, "committed");
        let log = side.screens.log();
        // The attempt's commit, the last (the play skin's installation
        // commits first).
        let commit = log
            .iter()
            .rposition(|l| l.contains(" commit "))
            .expect("the installation stays");
        let request = log[commit].rsplit(' ').next().unwrap().to_owned();
        assert!(
            log[commit..]
                .iter()
                .any(|l| l.ends_with(&format!(" abandon {request}"))),
            "the committed request abandoned: {log:?}"
        );
        let c = bms_model::ChartBuilder::new(120_000).build().unwrap();
        rig.entered_practice(&game::PracticeScreen::new(&c, &rules::tapestry(), 0));
        settings_key_steps(rig, side);
        let base = fenced(rig);
        side.keys.both();
        assert_eq!(fenced(rig), base, "the panels'");
    });
}

/// A Start refused after recording opened (design.md "Rendering and
/// Skins", skin movies: a committed play left before it began): a chart
/// of 57 minutes, under the load's duration cap, is over one keyboard's
/// recording cap, which the opening's sources decide, so the attempt is
/// committed, recording opens and closes again with the refusal, and the
/// play never starts. The committed
/// attempt's guard retires its movies: the render thread is told the
/// committed request's abandonment after its commit, and the practice page
/// drawn after holds none of them.
// Revert: the guard not fired by a close before the start
// (`retire_unstarted` dropped from `close`) -> "the committed request
// abandoned".
#[test]
fn a_start_refused_after_recording_opens_abandons_its_commit() {
    let (_dir, mut loaded) = chart("#PLAYLEVEL 13\n#BPM 30\n#43011:01\n", covers());
    on_loading(&mut loaded, None, false, |rig, side, loaded| {
        let ended = open_with(loaded, rig, side, || {});
        assert!(
            matches!(
                ended,
                Err(LiveError::Logic(game::LogicError::RecordingTooLarge { .. }))
            ),
            "{ended:?}"
        );
        assert!(rig.render.epochs().1 > 0, "committed");
        let log = side.screens.log();
        let commit = log
            .iter()
            .rposition(|l| l.contains(" commit "))
            .expect("the attempt committed");
        let request = log[commit].rsplit(' ').next().unwrap().to_owned();
        until("the committed request abandoned", || {
            side.screens.log()[commit..]
                .iter()
                .any(|l| l.ends_with(&format!(" abandon {request}")))
        });
        let c = bms_model::ChartBuilder::new(120_000).build().unwrap();
        rig.entered_practice(&game::PracticeScreen::new(&c, &rules::tapestry(), 0));
    });
}

/// The times the flow decided to end the loading state at: the clock it
/// last read before each end of loading it asked.
fn ends(side: &Side<'_>) -> Vec<TimeUs> {
    side.gates.ends.lock().unwrap().clone()
}

/// The skin refuses the loading lifetime's first frame: no frame of the
/// lifetime is presented, so its minimum never starts, and the wait ends
/// the run with the refusal, as the end of the lifetime would report it,
/// with no input from the player. Nothing opens: no end of loading is
/// asked, no epoch is refreshed and the attempt took no number.
#[test]
fn a_refused_first_loading_frame_ends_the_run() {
    let (_dir, mut loaded) = plain();
    on_loading_with(&mut loaded, None, false, true, None, |rig, side, loaded| {
        let lifetime = rig.render.loading_lifetime();
        let frames = || {
            side.screens
                .loading
                .load(std::sync::atomic::Ordering::Acquire)
        };
        let ended = open_with(loaded, rig, side, || {
            until("the first loading frame refused", || frames() == 1);
            // Half the watchdog: a wait that never ends fails here, with
            // its reason, before the run's own watchdog aborts the process.
            let began = Instant::now();
            while !side.returned.load(std::sync::atomic::Ordering::SeqCst) {
                assert!(
                    began.elapsed() < watchdog() / 2,
                    "the run never ended on the refusal"
                );
                std::thread::sleep(Duration::from_millis(1));
            }
        });
        assert!(
            matches!(
                ended,
                Err(LiveError::Screen(ScreenError::LoadingRefused(
                    skin_model::BuildError::InvalidReadouts
                )))
            ),
            "{ended:?}"
        );
        assert_eq!(frames(), 1, "the refused lifetime drew again");
        assert_eq!(
            rig.render.loading_refused(lifetime),
            Some(skin_model::BuildError::InvalidReadouts)
        );
        assert_eq!(rig.render.loading_ack(), None, "a frame was presented");
        assert!(ends(side).is_empty(), "loading ended: {:?}", ends(side));
        assert_eq!(side.gates.refresh.passed(), 0, "an opening began");
        assert_eq!(loaded.attempt().number, 0, "the attempt took a number");
    });
}

/// L1 and L3, the opener's side: the minimum counts from the render
/// thread's acknowledgement of the lifetime's first presented frame, held
/// here until the flow has looked at its wait without it; the loading
/// state ends no earlier than the minimum the drawn skin declares (none
/// here, so the acknowledgement itself) after it, as the flow decided on
/// its own clock reading.
#[test]
fn the_opener_counts_the_minimum_from_the_render_ack() {
    let (_dir, mut loaded) = plain();
    opens_on_the_held_ack(&mut loaded, |_, _| {}, |_| {});
}

/// A chart naming one BGA picture, which its folder holds: a job that
/// runs publishes it in an array.
fn with_bga() -> (tempfile::TempDir, game::Loaded) {
    let (dir, loaded) = chart(
        "#PLAYLEVEL 13\n#BPM 120\n#BMP01 a.png\n#00104:01\n#00111:01\n",
        covers(),
    );
    crate::bga::tests::png(dir.path(), "a.png", [8, 8], [200, 0, 0]);
    (dir, loaded)
}

/// Lets the BGA job run again when dropped, a failing test's included.
struct JobRuns;

impl Drop for JobRuns {
    fn drop(&mut self) {
        crate::bga::FAIL.store(0, std::sync::atomic::Ordering::SeqCst);
    }
}

/// A BGA job whose thread is refused, or which panics, leaves the
/// pictures absent without the game thread waiting for the render
/// thread's answer: the absent table is sent and its answer taken later,
/// so the first frame's held acknowledgement does not hold the opening.
/// The refusal comes at the preparation's step; the panicking job is
/// begun at the choice and has ended before that step, which takes its
/// panic, both while the first frame is held.
#[test]
fn a_bga_job_refused_or_panicking_waits_for_no_render_answer() {
    for fail in [crate::bga::FAIL_SPAWN, crate::bga::FAIL_PANIC] {
        let _runs = JobRuns;
        crate::bga::FAIL.store(fail, std::sync::atomic::Ordering::SeqCst);
        let (_dir, mut loaded) = with_bga();
        let at_choice = |rig: &mut PlayerRig<'_>, loaded: &game::Loaded| {
            if fail == crate::bga::FAIL_PANIC {
                rig.chart_images_at_choice(loaded);
                until("the job panicked", || rig.bga.job_ended());
            }
        };
        opens_on_the_held_ack(&mut loaded, at_choice, |side| {
            let seen = side.screens.bga.lock().unwrap();
            let table = seen.published.last().expect("a table published");
            assert_eq!(
                table.entries(),
                [skin_model::bga::BgaEntry::Absent],
                "{fail}"
            );
            assert_eq!(table.key(), None, "{fail}");
        });
    }
}

/// [`the_opener_counts_the_minimum_from_the_render_ack`] on `loaded`,
/// `before` the opening with the first frame held, then `check`.
fn opens_on_the_held_ack(
    loaded: &mut game::Loaded,
    before: impl FnOnce(&mut PlayerRig<'_>, &game::Loaded),
    check: impl FnOnce(&Side<'_>),
) {
    on_loading(loaded, None, true, |rig, side, loaded| {
        before(rig, loaded);
        let lifetime = rig.render.loading_lifetime();
        side.loading_end.hold(true);
        let mut looked = TimeUs(0);
        let ended = open_with(loaded, rig, side, || {
            until("the first frame held", || side.ack.held());
            // The flow looked at its wait (it read its clock) with the
            // frame still unacknowledged.
            until("the flow's look", || side.gates.clock_read().0 > 0);
            looked = side.gates.clock_read();
            side.ack.hold(false);
            side.ack.pass();
            side.quit_at_the_end_of_loading();
        });
        assert!(matches!(ended, Ok(Leave::Back)), "{ended:?}");
        let (acked, at) = rig.render.loading_ack().unwrap();
        assert_eq!(acked, lifetime);
        assert!(at >= looked, "{at:?} {looked:?}");
        let [end] = ends(side)[..] else {
            panic!("{:?}", ends(side));
        };
        let minimum = game::minimum_ends(at, rig.render.loading_loadend());
        assert!(end >= minimum, "{end:?} {minimum:?}");
        check(side);
    });
}

/// TB12: a pending play skin's first loading frame held while its
/// specialization runs, over the selection frames presented before: no
/// frame of the lifetime is presented or acknowledged during the hold, the
/// opening waits for it, and the first acknowledged frame is the staged
/// skin's, the minimum it declares (1 s) counting from it.
#[test]
fn the_opening_waits_for_the_held_first_frame() {
    let (_dir, mut loaded) = plain();
    let never = Some(TimeUs(3_600_000_000));
    on_loading_with(
        &mut loaded,
        Some(
            "local lv = ms.number(96)
skin.loadend = 1000",
        ),
        false,
        false,
        never,
        |rig, side, loaded| {
            let lifetime = rig.render.loading_lifetime();
            let held = rig.render.held_waits();
            let acked = rig.render.ack_hold();
            // The specialization's job does not end until let go.
            skin_beatoraja::vm_hooks::hold();
            side.loading_end.hold(true);
            let ended = open_with(loaded, rig, side, || {
                until("the specialization held", || {
                    skin_beatoraja::vm_hooks::waiting() > 0
                });
                until("the first frame held", || held() >= 3);
                assert!(!acked.held(), "a held frame was presented");
                skin_beatoraja::vm_hooks::release();
                side.quit_at_the_end_of_loading();
            });
            skin_beatoraja::vm_hooks::release();
            assert!(matches!(ended, Ok(Leave::Back)), "{ended:?}");
            let pending = side
                .screens
                .pending
                .load(std::sync::atomic::Ordering::Acquire);
            assert_eq!(pending, 0, "the placeholder drawn");
            let staged = side.screens.staged_frames.lock().unwrap().clone();
            assert_eq!(staged.first().map(|&(l, _)| l), Some(lifetime));
            let (first, at) = rig.render.loading_ack().unwrap();
            assert_eq!(first, lifetime);
            assert_eq!(rig.render.loading_loadend(), Some(TimeUs(1_000_000)));
            let [end] = ends(side)[..] else {
                panic!("{:?}", ends(side));
            };
            assert!(end.0 >= at.0 + 1_000_000, "{end:?} {at:?}");
        },
    );
}

/// The one close after a deferral or a commit: the time the flow decided
/// at and the copy it closed on.
#[track_caller]
fn one_close(side: &Side<'_>) -> (TimeUs, game::TuningSnapshot) {
    let closes = side.gates.closes.lock().unwrap().clone();
    let [close] = *closes.as_slice() else {
        panic!("{closes:?}");
    };
    close
}

/// A18f, on the player's rig: focus lost while the commit's reply is
/// held. The opening defers for focus, reopening acceptance; it is asked
/// again only once focus is back and the tuning quiet for a second from
/// the return: the close's copy has the return as its last activity, and
/// the flow decided it quiet on its own clock reading, a second or more
/// after it. (The exact deadline is the headless test's.)
#[test]
fn focus_lost_during_the_commit_reply_waits_a_quiet_second_after_return() {
    let (_dir, mut loaded) = plain();
    on_loading(&mut loaded, None, false, |rig, side, loaded| {
        side.screens.hold_commits(true);
        side.loading_end.hold(true);
        let mut returned = None;
        let tuning = Arc::clone(rig.controls.tuning());
        let ended = open_with(loaded, rig, side, || {
            until("the commit held", || side.screens.commit_held());
            side.controls.focus(false);
            side.screens.hold_commits(false);
            until("the end held", || side.loading_end.waiting());
            side.loading_end.hold(false);
            // Deferred for focus: acceptance reopened.
            until("the deferral", || {
                side.loading_end.passed() == 1 && tuning.acceptance() == Acceptance::Open
            });
            side.loading_end.hold(true);
            side.controls.focus(true);
            returned = tuning.snapshot().last_activity;
            until("the second end held", || side.loading_end.waiting());
            side.quit_at_the_end_of_loading();
        });
        assert!(matches!(ended, Ok(Leave::Back)), "{ended:?}");
        let returned = returned.expect("the return's stamp");
        let (closed_at, copy) = one_close(side);
        assert_eq!(copy.last_activity, Some(returned));
        assert!(copy.quiet_at(closed_at));
        assert!(
            closed_at.0 >= returned.0 + game::QUIET.0,
            "{closed_at:?} {returned:?}"
        );
        assert!(ends(side)[1] >= closed_at, "decided after the close");
        assert_eq!(side.loading_end.passed(), 2);
    });
}

/// §2.10 R16, I3 and I4 (finding 5): the end of loading's answer (O13)
/// held after the revalidation closed acceptance; focus lost and back
/// meanwhile, and the input thread samples the return at a batch, so its
/// own focus check would pass. Let go, the opening is still deferred: the
/// window's focus-loss generation moved since the close. It is asked
/// again only once the tuning is quiet a second from the return, on a
/// close whose copy has that return as its last activity.
#[test]
fn focus_lost_and_back_while_the_end_of_loading_is_held_defers_then_waits_a_quiet_second() {
    let (_dir, mut loaded) = plain();
    on_loading(&mut loaded, None, false, |rig, side, loaded| {
        side.loading_end.hold(true);
        let mut returned = None;
        let ended = open_with(loaded, rig, side, || {
            until("the end of loading held", || side.loading_end.waiting());
            assert_eq!(
                side.tuning.acceptance(),
                Acceptance::Closed { reopen_at: 1 }
            );
            side.controls.focus(false);
            side.controls.focus(true);
            returned = side.tuning.snapshot().last_activity;
            let losses = side.tuning.focus_losses();
            assert_eq!(side.keys.sample_focus(), (true, losses), "sampled");
            side.loading_end.hold(false);
            until("the deferral", || side.gates.deferred.passed() == 1);
            side.loading_end.hold(true);
            until("the second end held", || side.loading_end.waiting());
            side.quit_at_the_end_of_loading();
        });
        assert!(matches!(ended, Ok(Leave::Back)), "{ended:?}");
        let returned = returned.expect("the return's stamp");
        assert_eq!(side.gates.deferred.passed(), 1);
        assert_eq!(side.loading_end.passed(), 2);
        let closes = side.gates.closes.lock().unwrap().clone();
        let [(closed_at, copy)] = *closes.as_slice() else {
            panic!("{closes:?}");
        };
        assert_eq!(copy.last_activity, Some(returned));
        assert_eq!(copy.focus_losses, 1);
        assert!(copy.quiet_at(closed_at));
        assert!(
            closed_at.0 >= returned.0 + game::QUIET.0,
            "{closed_at:?} {returned:?}"
        );
    });
}

/// The display offset the one ended play recorded.
#[track_caller]
fn recorded_offset(rig: &PlayerRig<'_>) -> TimeUs {
    let [(_, record)] = rig.ended_plays.as_slice() else {
        panic!("{:?}", rig.ended_plays.len());
    };
    record.as_ref().expect("a record").devices.display_offset
}

/// A23: an opening deferred by START held (pressed in the closed gap,
/// while the commit's reply is held): acceptance reopens, a display
/// offset key steps, START is released, acceptance closes again on a
/// fresh copy, and recording opens with it: the record's display offset
/// is the one set during the deferral.
#[test]
fn a_display_offset_set_during_a_deferral_is_recorded() {
    let (_dir, mut loaded) = plain();
    on_loading(&mut loaded, None, false, |rig, side, loaded| {
        let offset = rig.controls.tuning().get().display_offset_us;
        side.screens.hold_commits(true);
        let ended = open_with(loaded, rig, side, || {
            until("the commit held", || side.screens.commit_held());
            side.keys.key(super::START, 1);
            side.screens.hold_commits(false);
            // Deferred for START: acceptance reopened.
            until("the deferral", || {
                side.loading_end.passed() == 1 && side.tuning.acceptance() == Acceptance::Open
            });
            side.tap(Adjust::DisplayOffsetUp);
            side.keys.key(super::START, 0);
            side.quit_the_play(2);
        });
        assert!(matches!(ended, Ok(Leave::Back)), "{ended:?}");
        assert_eq!(side.loading_end.passed(), 2, "deferred once");
        assert_eq!(recorded_offset(rig), TimeUs(offset + 1_000));
    });
}

/// With the transition probe on, an opening deferred by START held and
/// then opened is marked once (`g:open`), by the call that opened, after
/// the deferral: no mark for the deferred call.
#[test]
fn the_probe_marks_an_opening_once_across_a_deferral() {
    crate::dev::loop_probe::tests::turn_on();
    let opens = || -> Vec<(u64, i64)> {
        crate::dev::loop_probe::tests::marks()
            .iter()
            .filter(|m| m.1 == "g:open")
            .map(|m| (m.0, m.2))
            .collect()
    };
    let (_dir, mut loaded) = plain();
    on_loading(&mut loaded, None, false, |rig, side, loaded| {
        side.screens.hold_commits(true);
        let mut deferred_at = 0;
        let ended = open_with(loaded, rig, side, || {
            until("the commit held", || side.screens.commit_held());
            side.keys.key(super::START, 1);
            side.screens.hold_commits(false);
            until("the deferral", || {
                side.loading_end.passed() == 1 && side.tuning.acceptance() == Acceptance::Open
            });
            deferred_at = crate::dev::loop_probe::tests::now();
            assert!(
                opens().is_empty(),
                "the deferred call marked: {:?}",
                opens()
            );
            side.keys.key(super::START, 0);
            side.quit_the_play(2);
        });
        assert!(matches!(ended, Ok(Leave::Back)), "{ended:?}");
        let opens = opens();
        assert_eq!(opens.len(), 1, "{opens:?}");
        assert_eq!(opens[0].1, 1, "a gated candidate's opening");
        assert!(opens[0].0 > deferred_at, "{opens:?} {deferred_at}");
    });
}

/// O-20, the player's half: settings keys pressed after the epoch's
/// refresh (O5) and before the revalidation (O11) each send the opening
/// back to the wait; the copy it finally opens with has both, and so do
/// the record and the settings files the ended play wrote. HIDDEN,
/// selected before, stays selected.
#[test]
fn an_adjustment_at_each_opening_step_reaches_the_record() {
    let (_dir, mut loaded) = plain();
    on_loading(&mut loaded, None, false, |rig, side, loaded| {
        select_hidden(rig, side);
        let offset = rig.controls.tuning().get().display_offset_us;
        side.gates.refresh.hold(true);
        let ended = open_with(loaded, rig, side, || {
            until("the refresh", || side.gates.refresh.waiting());
            side.tap(Adjust::DisplayOffsetUp);
            side.gates.revalidate.hold(true);
            side.gates.refresh.hold(false);
            until("the revalidation", || side.gates.revalidate.waiting());
            side.tap(Adjust::DisplayOffsetUp);
            side.gates.revalidate.hold(false);
            side.quit_the_play(1);
        });
        assert!(matches!(ended, Ok(Leave::Back)), "{ended:?}");
        // Both presses are found at the first revalidation: one local
        // retry, then the opening.
        assert_eq!(side.gates.refresh.passed(), 2);
        assert_eq!(side.gates.revalidate.passed(), 2);
        assert_eq!(recorded_offset(rig), TimeUs(offset + 2_000));
        assert_eq!(loaded.settings().device.display_offset_us, offset + 2_000);
        assert_eq!(selected(rig), Some(CoverKind::Hidden));
        // `device.toml`, which the ended play wrote, holds them.
        let root = rig.files.root();
        let device: game::DeviceSettings = game::load_settings(&root.device_settings()).unwrap();
        assert_eq!(device.display_offset_us, offset + 2_000);
    });
}

/// A18p: focus lost once recording opened out of the loading state
/// aborts the play through the focus gate, as for any opening.
#[test]
fn focus_lost_after_a_loading_opening_aborts_the_play() {
    let (_dir, mut loaded) = plain();
    on_loading(&mut loaded, None, false, |rig, side, loaded| {
        let ended = open_with(loaded, rig, side, || {
            until("recording opened", || {
                side.loading_end.passed() >= 1 && side.tuning.acceptance() == Acceptance::Open
            });
            side.controls.focus(false);
            // The gate looks at its latch before the next batch.
            side.keys.key(super::SELECT, 0);
            until("the result", || side.tuning.end_screen_shown());
            side.controls.focus(true);
            side.quit_until_returned();
        });
        assert!(matches!(ended, Ok(Leave::Back)), "{ended:?}");
        let [(end, _)] = rig.ended_plays.as_slice() else {
            panic!("{:?}", rig.ended_plays.len());
        };
        assert_eq!(*end, game::PlayEnd::Aborted(game::AbortCause::FocusLoss));
    });
}

/// F2 on the keyboard: hi-speed faster through the play adjustments, a
/// tuning control that is not latched (no START or SELECT): its press and
/// release move the input side's revision in the activity record and the
/// reducer's count, not the window's revision.
const FASTER: u32 = game::SPEED_KEYS[1];

/// A11 and §2.10 R9/R18: F2 pressed and released after the opening's copy
/// and before the revalidation (no settings key, no START or SELECT,
/// nothing held at O11). The revalidation finds the input side's
/// revision and the reducer's count moved; the opening retries locally
/// and opens with the faster hi-speed at e3, two refreshes past the
/// load's epoch, which the preparation answered at before O5
/// ([`focused_once`]).
#[test]
fn a_reducer_change_before_the_revalidation_retries() {
    let (_dir, mut loaded) = plain();
    on_loading(&mut loaded, None, false, |rig, side, loaded| {
        let accepted = fenced(rig);
        let hispeed = rig.adjust.as_ref().unwrap().snapshot().hispeed;
        let window = rig.controls.tuning().snapshot().revision;
        let epochs = rig.render.epochs_probe();
        side.gates.revalidate.hold(true);
        side.loading_end.hold(true);
        side.controls.focus(false);
        let ended = open_with(loaded, rig, side, || {
            focused_once(side, "the load's epoch answered", || epochs().0 > 0);
            until("the revalidation", || side.gates.revalidate.waiting());
            side.keys.key(FASTER, 1);
            side.keys.key(FASTER, 0);
            side.gates.revalidate.hold(false);
            side.quit_at_the_end_of_loading();
        });
        assert!(matches!(ended, Ok(Leave::Back)), "{ended:?}");
        let now = rig.controls.tuning().snapshot().revision;
        // The focus loss and return before the opening, and no settings key.
        assert_eq!(now.window, window.window + 2, "no settings key");
        assert_eq!(now.input, window.input + 2, "F2's press and release");
        assert_eq!(fenced(rig), accepted + 1);
        assert_ne!(rig.adjust.as_ref().unwrap().snapshot().hispeed, hispeed);
        assert_eq!(side.gates.revalidate.passed(), 2, "one local retry");
        assert_eq!(side.gates.refresh.passed(), 2);
        let (staged, committed) = rig.render.epochs();
        assert!(staged > 0);
        assert_eq!(committed, staged + 2, "e3: e2 was the retried attempt's");
    });
}

/// A11's input half: after a local retry, the reducer's close at the
/// revalidation was reversed, so START with SELECT pressed in the next
/// wait acts (HIDDEN selected).
#[test]
fn a_local_retry_reopens_the_reducer() {
    let (_dir, mut loaded) = plain();
    on_loading(&mut loaded, None, false, |rig, side, loaded| {
        let accepted = fenced(rig);
        side.gates.revalidate.hold(true);
        side.loading_end.hold(true);
        let ended = open_with(loaded, rig, side, || {
            until("the revalidation", || side.gates.revalidate.waiting());
            side.tap(Adjust::DisplayOffsetUp);
            side.gates.revalidate.hold(false);
            until("the retry", || side.gates.revalidate.passed() == 1);
            side.gates.revalidate.hold(true);
            // In the wait again, before the next revalidation.
            until("the second revalidation", || {
                side.gates.revalidate.waiting()
            });
            side.keys.both();
            side.gates.revalidate.hold(false);
            side.quit_at_the_end_of_loading();
        });
        assert!(matches!(ended, Ok(Leave::Back)), "{ended:?}");
        assert_eq!(fenced(rig), accepted + 1, "START with SELECT acted");
        assert_eq!(selected(rig), Some(CoverKind::Hidden));
        assert_eq!(side.gates.revalidate.passed(), 3, "two local retries");
    });
}

/// A18f by the latch alone: focus lost and back while the commit's reply
/// is held, so it is back when the deferral is read. The opening defers
/// for the loss, and asks again only a quiet second after the return: the
/// close's copy has the return as its last activity, decided quiet on the
/// flow's clock reading a second or more after it.
#[test]
fn focus_lost_and_back_during_the_commit_reply_waits_a_quiet_second() {
    let (_dir, mut loaded) = plain();
    on_loading(&mut loaded, None, false, |rig, side, loaded| {
        side.screens.hold_commits(true);
        side.loading_end.hold(true);
        let mut returned = None;
        let ended = open_with(loaded, rig, side, || {
            until("the commit held", || side.screens.commit_held());
            side.controls.focus(false);
            side.controls.focus(true);
            returned = side.tuning.snapshot().last_activity;
            side.screens.hold_commits(false);
            until("the end held", || side.loading_end.waiting());
            side.loading_end.hold(false);
            until("the deferral", || {
                side.loading_end.passed() == 1 && side.tuning.acceptance() == Acceptance::Open
            });
            side.loading_end.hold(true);
            until("the second end held", || side.loading_end.waiting());
            side.quit_at_the_end_of_loading();
        });
        assert!(matches!(ended, Ok(Leave::Back)), "{ended:?}");
        let returned = returned.expect("the return's stamp");
        let (closed_at, copy) = one_close(side);
        assert_eq!(copy.last_activity, Some(returned));
        assert!(copy.quiet_at(closed_at));
        assert!(
            closed_at.0 >= returned.0 + game::QUIET.0,
            "{closed_at:?} {returned:?}"
        );
        assert_eq!(side.loading_end.passed(), 2);
    });
}

/// L5b and O12a (finding 2), on the player's rig: a pending play skin
/// whose base declares no loading time and whose specialization, quick to
/// prepare, declares 3 s. The wait passes with no minimum of the base's;
/// the specialization commits before the 3 s are up, and the end of loading
/// waits for them from the same first frame, acceptance reopened and
/// closed again on a fresh copy: the flow decided the end of loading at
/// its own clock reading 3 s or more after the acknowledgement, and
/// committed once. The commit's time is the real clock's: one that came
/// within the 3 s waited the rest with one close after it, a later one
/// had nothing left to wait and closed nothing more (each branch's exact
/// timing is the headless tests').
#[test]
fn a_committed_specializations_minimum_holds_the_end_of_loading() {
    let (_dir, mut loaded) = plain();
    let skin = "local lv = ms.number(96)\nskin.loadend = 3000";
    on_loading(&mut loaded, Some(skin), false, |rig, side, loaded| {
        side.loading_end.hold(true);
        let ended = open_with(loaded, rig, side, || side.quit_at_the_end_of_loading());
        assert!(matches!(ended, Ok(Leave::Back)), "{ended:?}");
        let (_, at) = rig.render.loading_ack().unwrap();
        assert_eq!(rig.render.loading_loadend(), Some(TimeUs(3_000_000)));
        let [end] = ends(side)[..] else {
            panic!("{:?}", ends(side));
        };
        assert!(end.0 >= at.0 + 3_000_000, "{end:?} {at:?}");
        let closes = side.gates.closes.lock().unwrap().clone();
        if !closes.is_empty() {
            // The commit came within the 3 s: the remaining minimum was
            // waited with acceptance open, then closed once.
            let (closed_at, copy) = one_close(side);
            assert!(copy.quiet_at(closed_at));
            assert!(closed_at.0 >= at.0 + 3_000_000, "{closed_at:?} {at:?}");
            assert!(
                end >= closed_at && copy.quiet_at(end),
                "decided after the close"
            );
        }
        assert_eq!(side.gates.revalidate.passed(), 1);
        let commits = side
            .screens
            .log()
            .iter()
            .filter(|l| l.contains(" commit "))
            .count();
        assert_eq!(commits, 1, "{:?}", side.screens.log());
        assert_eq!(rig.controls.tuning().acceptance(), Acceptance::Open);
    });
}

/// H4 and O-1 (finding 8), through `load_and_open`: the quit in the wait
/// while the pending skin's specialization runs, its VM held; the discard
/// settles the job, and the audio output fails during that join. The
/// settle gives the job up at its bound on the stop clock, and the run
/// ends with the audio's failure, not back on the page.
#[test]
fn an_audio_failure_during_the_quits_settle_ends_the_run() {
    let (_dir, mut loaded) = chart("#PLAYLEVEL 12\n#BPM 120\n#00111:01\n", covers());
    let skin = "local lv = ms.number(96)\nif lv == 12 then while true do end end";
    on_loading(&mut loaded, Some(skin), false, |rig, side, loaded| {
        let base = skin_beatoraja::vm_hooks::live();
        skin_beatoraja::vm_hooks::hold();
        let audio = Arc::clone(&rig.audio_lost);
        let clock = imports::stop_clock();
        let ended = open_with(loaded, rig, side, || {
            imports::executing(base);
            side.controls.command(Command::Quit);
            until("the settle began", || clock.seen().settling.is_some());
            audio.store(true, std::sync::atomic::Ordering::Release);
            until("the failure seen", || clock.seen().stopped.is_some());
            let (_, by) = clock.seen().stopped.expect("seen");
            clock.advance_to(by);
            clock.looked_now();
            clock.thaw();
        });
        assert!(matches!(ended, Err(LiveError::Output(_))), "{ended:?}");
        assert_eq!(side.gates.refresh.passed(), 0, "left in the wait");
        skin_beatoraja::vm_hooks::release();
        imports::hold_exit(false);
        until("every job thread ended", || imports::workers() == 0);
    });
}

/// ST15, through `load_and_open` in a selection's loading state: the
/// startup pick's read blocked when the chart was chosen holds READY: the
/// loading state shows the system sounds' wait, recording does not open,
/// and the play opens once the read returns, after the pick's report and
/// its install's acknowledgement. No receipt of the system sounds is made
/// while the play runs. The quit key during that wait returns to selection
/// without waiting for the pick, the preparation begun at load-ready never
/// begun again and the pick running on.
#[test]
fn the_pick_settles_before_recording() {
    use crate::system_sounds::tests::{Fixture, Rule, Seam};
    for quit in [false, true] {
        let fx = Fixture::new();
        fx.sound("sound/A", audio::SystemKind::Clear, 10);
        let seam = Seam::new(Arc::new(crate::system_sounds::RealClock));
        seam.rule(
            "A/clear.wav",
            Rule {
                block: true,
                ..Rule::default()
            },
        );
        let (root, theirs) = (fx.root(), seam.clone());
        crate::system_sounds::arm(move |setup, _| {
            setup.root = root;
            setup.decoder = Box::new(theirs);
        });
        let (_dir, mut loaded) = plain();
        on_loading(&mut loaded, None, false, |rig, side, loaded| {
            let stage = rig.render.loading_stage();
            let opened = || side.loading_end.passed() > 0;
            let ended = open_with(loaded, rig, side, || {
                until("the system sounds' wait shown", || {
                    stage() == Some(crate::loading_text::Stage::SystemSounds)
                });
                assert!(seam.opens("A/clear.wav") > 0);
                std::thread::sleep(Duration::from_millis(300));
                assert!(
                    !opened(),
                    "the loading state ended with the pick's read blocked"
                );
                assert_eq!(side.gates.revalidate.passed(), 0, "the preparation went on");
                if quit {
                    side.controls.command(Command::Quit);
                } else {
                    seam.open_gate();
                    side.quit_the_play(1);
                }
            });
            let sounds = rig.system_sounds.as_ref().unwrap();
            if quit {
                assert!(matches!(ended, Ok(Leave::Back)), "{ended:?}");
                assert_eq!(side.gates.revalidate.passed(), 0, "the preparation went on");
                assert_eq!(side.loading_end.passed(), 0);
                assert_eq!(sounds.pick_running(), Some(false), "the pick was stopped");
                seam.open_gate();
            } else {
                assert!(ended.is_ok(), "{ended:?}");
                let pushed = sounds.pushed();
                assert_eq!(pushed.len(), 1, "{pushed:?}");
                assert_eq!(
                    rig.audio.control.system_installed(),
                    pushed.first().copied()
                );
                assert_eq!(rig.system_polls_in_play, 0, "received in play");
            }
        });
    }
}

/// P10: the cursor is hidden as the play opens and shown again once its
/// result shows, and at the play's end.
#[test]
fn the_cursor_hides_for_the_play_and_shows_at_its_result() {
    let (_dir, mut loaded) = plain();
    on_loading(&mut loaded, None, false, |rig, side, loaded| {
        let (switch, seen) = crate::window::CursorSwitch::recording();
        rig.cursor = Some(switch);
        let during = std::sync::Mutex::new(Vec::new());
        let at_result = std::sync::Mutex::new(Vec::new());
        let ended = open_with(loaded, rig, side, || {
            until("recording opened", || {
                side.loading_end.passed() >= 1 && side.tuning.acceptance() == Acceptance::Open
            });
            *during.lock().unwrap() = seen.lock().unwrap().clone();
            side.controls.focus(false);
            side.keys.key(super::SELECT, 0);
            until("the result", || side.tuning.end_screen_shown());
            *at_result.lock().unwrap() = seen.lock().unwrap().clone();
            side.controls.focus(true);
            side.quit_until_returned();
        });
        assert!(matches!(ended, Ok(Leave::Back)), "{ended:?}");
        assert_eq!(*during.lock().unwrap(), [false]);
        // Shown once the result began, and again at the play's end.
        assert!(at_result.lock().unwrap().starts_with(&[false, true]));
        assert_eq!(*seen.lock().unwrap(), [false, true, true]);
    });
}

/// K1 and K5 end to end, and the cancelled load: a load attached and then
/// left before its play (as a cancel while decoding or measuring, a
/// refusal or Back leave it) leaves nothing pending once selection is
/// entered, so SUDDEN+ turned from the skin there is taken; the next load
/// attaches with it, the play opens with it, and the
/// play's end writes it to `player.toml`, which did not hold it before.
#[test]
fn a_cover_turned_after_a_cancelled_load_reaches_the_next_play() {
    let (_dir, mut loaded) = plain();
    on_loading(&mut loaded, None, false, |rig, side, loaded| {
        let player_toml = |rig: &PlayerRig<'_>| {
            let path = rig.files.root().player_settings();
            path.exists()
                .then(|| game::load_settings::<game::PlayerSettings>(&path).unwrap())
                .is_some_and(|p| p.covers.sudden_on)
        };
        assert!(rig.adjust.as_ref().unwrap().has_pending());
        rig.left_chart().unwrap();
        rig.entered_selection();
        assert!(!rig.adjust.as_ref().unwrap().has_pending());
        rig.selection.as_mut().unwrap().covers_turned[0] = true;
        // The look that takes them.
        assert!(rig.choose().is_none());
        assert!(rig.adjust.as_ref().unwrap().options().covers().sudden.on);
        assert!(!player_toml(rig));
        // The next play, loaded, attached and played to its end.
        rig.entered_loading(loaded.path());
        if let Some((driver, mut pump)) = rig.adjustments() {
            assert_eq!(driver.attach_loaded(loaded, &mut pump).unwrap(), None);
        }
        let ended = open_with(loaded, rig, side, || side.quit_the_play(1));
        assert!(matches!(ended, Ok(Leave::Back)), "{ended:?}");
        assert_eq!(rig.ended_plays.len(), 1);
        // The state the play's opening started with.
        let driver = rig.adjust.as_ref().unwrap();
        let opened = (0..8).find_map(|g| driver.opened(g)).expect("an opening");
        assert!(opened.sudden.on);
        assert!(player_toml(rig));
    });
}
