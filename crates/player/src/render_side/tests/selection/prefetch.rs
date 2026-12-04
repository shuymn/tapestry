//! The select screen's next entry prepared while a result shows (design.md
//! "Load Pipeline", Selection's own frame), on WARP through the render
//! thread and through the player's flow (dev-tools: the screen reports
//! what its selection frames built).

use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};

use game::Preparation;
use skin_model::{ScreenKind, SelectionPlace};

use super::super::wait_until;
use super::update_of;
use super::warp::{listed, lossy_spawn};
use crate::menu_screen::MenuPage;
use crate::render_side::{FrameSink, RenderLink, RenderMsg, Screen};
use crate::selection_skin::SelectionUpdate;

/// What a selection frame showed of its build: its update's lifetime, its
/// quads, the views the skin had taken on the screen so far, the pages
/// laid out and strip texts made so far, the lines its text asked for and
/// how many of them its preparation rasterized.
#[derive(Clone, Debug)]
struct Built {
    lifetime: u64,
    quads: usize,
    views: u64,
    layouts: [u64; 2],
    lines: Vec<String>,
    rasterized: usize,
}

/// The selection frames drawn.
#[derive(Clone, Default)]
struct Entries(Arc<Mutex<Vec<Built>>>);

impl FrameSink for Entries {
    fn frame(&mut self, screen: &dyn Screen, drawn: &crate::measure::Drawn<'_>) {
        let Some((lifetime, _)) = drawn.selection else {
            return;
        };
        let (lines, rasterized) = screen.selection_requests();
        self.0.lock().unwrap().push(Built {
            lifetime,
            quads: screen.selection_quads().map_or(0, |q| q.len()),
            views: screen.selection_views(),
            layouts: screen.selection_layouts(),
            lines,
            rasterized,
        });
    }
}

impl Entries {
    /// The first skinned frame of selection lifetime `lifetime`, once
    /// drawn.
    fn first(&self, lifetime: u64) -> Built {
        let of = || {
            self.0
                .lock()
                .unwrap()
                .iter()
                .find(|b| b.lifetime == lifetime && b.quads > 0)
                .cloned()
        };
        assert!(wait_until(|| of().is_some()), "lifetime {lifetime}");
        of().unwrap()
    }
}

/// A render thread on WARP screens with the fixture selection skin
/// committed, and its selection frames.
fn skinned_link() -> (tempfile::TempDir, RenderLink, Entries) {
    let entries = Entries::default();
    let (link, _, _) = lossy_spawn(None, &Arc::default(), Box::new(entries.clone()));
    let dir = crate::selection_skin::lua_fixture();
    let limits = crate::render_common::offscreen(1_920, 1_080);
    let skin = crate::selection_skin::fixture_bundle(&limits, dir.path(), "s.json");
    assert_eq!(
        link.select(ScreenKind::Selection, Some(skin))
            .wait()
            .unwrap(),
        Preparation::Ready
    );
    (dir, link, entries)
}

/// Selection lifetime `lifetime`'s first update, the prepared entry
/// `prefetched`'s or none's.
fn entry(lifetime: u64, prefetched: Option<u64>) -> SelectionUpdate {
    SelectionUpdate {
        prefetched,
        ..update_of(lifetime, 1, listed(SelectionPlace::All, ""))
    }
}

/// The render thread prepares the entry the game gives it and the entry's
/// first frame draws it without building its rows or its text, on a
/// screen that never drew selection (a zero-dwell choice): no view taken,
/// no line rasterized, no page laid out and no strip text made, the rows'
/// lines asked for. An entry whose first
/// update names no prepared entry (its generation changed on the game
/// thread), or another one, or that comes after another screen than
/// selection was given, builds as before, a view taken and its lines
/// rasterized.
#[test]
fn the_render_thread_draws_a_prepared_entry_only_when_it_is_named() {
    let (_dir, link, entries) = skinned_link();
    link.prefetch_selection(7, entry(1, None));
    assert!(wait_until(|| link.prefetch_ready() == 7));
    link.enter_selection(1);
    link.show_selection(entry(1, Some(7)));
    let first = entries.first(1);
    assert_eq!((first.views, first.rasterized), (0, 0), "{first:?}");
    assert_eq!(first.layouts, [0, 0], "{first:?}");
    assert!(first.lines.iter().any(|l| l == "譜面の名前"), "{first:?}");
    link.leave_selection();
    // Each way the preparation is not taken: the entry builds its rows.
    let page = || RenderMsg::Menu(Box::<MenuPage>::default());
    let cases: [(&str, Option<u64>, bool); 3] = [
        ("no generation", None, false),
        ("another entry", Some(99), false),
        ("another screen", Some(10), true),
    ];
    for ((what, named, other), lifetime) in cases.into_iter().zip(2_u64..) {
        let (views, [pages, _]) = {
            let built = entries.0.lock().unwrap();
            let last = built.last().unwrap();
            (last.views, last.layouts)
        };
        let id = lifetime + 8;
        link.prefetch_selection(id, entry(lifetime, None));
        assert!(wait_until(|| link.prefetch_ready() == id), "{what}");
        if other {
            link.send(page());
        }
        link.enter_selection(lifetime);
        link.show_selection(entry(lifetime, named));
        let first = entries.first(lifetime);
        assert_eq!(first.views, views + 1, "{what}: {first:?}");
        assert!(first.layouts[0] > pages, "{what}: no page laid out");
        assert!(first.lines.iter().any(|l| l == "譜面の名前"), "{what}");
        link.leave_selection();
    }
    link.exit();
}

/// A zero-dwell flow through the player's hooks (issue #760): the chart
/// was chosen before any selection frame was drawn, its play's loading
/// began, its result showed and back returned to selection: the result's
/// show prepared the entry, and the entry's first frame draws the chart's
/// row without building its rows or text. Without the result's show the
/// same entry builds them, as before the preparation.
#[test]
fn a_zero_dwell_return_from_the_result_draws_the_prepared_entry() {
    for shown in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let (mut sel, roots) = crate::selection::tests::tree(dir.path(), &[&["a.bms"]]);
        sel.feed.window = Some((3, 7));
        let chart = roots[0].join("a.bms");
        let (_skin, link, entries) = skinned_link();
        let settings = game::Settings {
            device: game::DeviceSettings::default(),
            player: game::PlayerSettings::default(),
        };
        let clock = input::QpcClock::start();
        let ((), _) = crate::tests::on_rig_hooked(settings, link, clock, |rig, _, _| {
            use game::{AppRig as _, Rig as _};
            rig.adjust = None;
            rig.selection = Some(sel);
            // The choice, before any selection frame: its play's loading.
            rig.play_state_began();
            rig.entered_loading(&chart);
            // The result shows, then back.
            if shown {
                rig.result_shown();
                assert!(wait_until(|| rig.render.prefetch_ready() == 1));
            }
            rig.entered_selection();
            let lifetime = rig.selection.as_ref().unwrap().feed.lifetime;
            let first = entries.first(lifetime);
            assert!(first.lines.iter().any(|l| l == "a"), "{shown}: {first:?}");
            if shown {
                assert_eq!((first.views, first.rasterized), (0, 0), "{first:?}");
            } else {
                assert_eq!(first.views, 1, "{first:?}");
                assert!(first.rasterized > 0, "{first:?}");
            }
        });
    }
}

/// Selection's first entry from Startup through the player's hooks, in
/// the order the run makes them (issue #776): Startup's end prepares the
/// entry on the run's shelf and waits for its text, then the entry and its
/// shelf come at once: the entry's
/// frames draw the chart's row, its best among the rows, without building
/// its rows or text, the entry's update after the shelf's included. A
/// scan pass that lists another chart between the preparation and the
/// entry changes its generation: the entry builds its rows, the new chart
/// among them, as it does with no preparation at Startup.
#[test]
fn selection_entered_from_startup_draws_its_startup_preparation() {
    for case in ["prepared", "stale", "none"] {
        let dir = tempfile::tempdir().unwrap();
        let (mut sel, roots) = crate::selection::tests::tree(dir.path(), &[&["a.bms"]]);
        sel.feed.window = Some((3, 7));
        let presets = dir.path().join("presets");
        std::fs::create_dir_all(&presets).unwrap();
        let (_skin, link, entries) = skinned_link();
        let settings = game::Settings {
            device: game::DeviceSettings::default(),
            player: game::PlayerSettings::default(),
        };
        let clock = input::QpcClock::start();
        let ((), _) = crate::tests::on_rig_hooked(settings, link, clock, |rig, _, _| {
            use game::AppRig as _;
            let shelf = game::Shelf::open(presets.clone(), rig.files.preset()).unwrap();
            // A best of the chart on the shelf's preset, which the rows
            // show once the preset is the screen's: the list of all charts
            // shows its row.
            sel.screen.show_all();
            crate::selection::tests::settle(&mut sel);
            let chart = sel.screen.selected().unwrap().sha256;
            let best = crate::selection::tests::counted(shelf.chosen(), chart);
            sel.shelf.best_writer().unwrap().ingest(&best).unwrap();
            rig.adjust = None;
            rig.selection = Some(sel);
            if case != "none" {
                // Startup waits for the preparation's text.
                rig.startup_ended(Ok(&shelf));
                assert_eq!(rig.render.prefetch_ready(), 1, "{case}");
            }
            if case == "stale" {
                std::fs::write(roots[0].join("c.bms"), "#TITLE c\n#BPM 120\n#00138:01\n").unwrap();
                crate::selection::tests::settle(rig.selection.as_mut().unwrap());
            }
            rig.entered_selection();
            rig.presets_changed(Ok(&shelf));
            let lifetime = rig.selection.as_ref().unwrap().feed.lifetime;
            let first = entries.first(lifetime);
            assert!(first.lines.iter().any(|l| l == "a"), "{case}: {first:?}");
            if case == "prepared" {
                assert_eq!((first.views, first.rasterized), (0, 0), "{first:?}");
                // The entry's update after the shelf's still names the
                // preparation: its rows, the best among them, are the
                // prepared ones.
                let sel = rig.selection.as_ref().unwrap();
                assert_eq!(sel.prefetch_held(), Some(1));
            } else {
                assert_eq!(first.views, 1, "{case}: {first:?}");
                assert!(first.rasterized > 0, "{case}: {first:?}");
            }
            if case == "stale" {
                assert!(first.lines.iter().any(|l| l == "c"), "{first:?}");
            }
        });
    }
}

/// Startup's wait for its entry's preparation ends with the preparation's
/// fate, never by waiting out its bound: answered once the text is
/// published; unanswered at once when the render thread has no selection
/// installation to prepare it on, when the preparation began and its text
/// then ended unpublished (the target changed while a step's completion
/// was held), and when the render thread has ended before the request.
#[test]
fn the_startup_wait_ends_with_the_preparation() {
    use std::time::Instant;
    let (_dir, link, _) = skinned_link();
    // Begun, then refused: each step's completion held a while, and the
    // window resized once the render thread took the entry, before any of
    // its lines was in the text layer.
    link.delay_steps(2_000_000);
    let begun = Instant::now();
    let pending = link.prefetch_selection_answered(1, entry(1, None));
    assert!(wait_until(|| link
        .shared
        .prefetch_taken
        .load(Ordering::SeqCst)
        == 1));
    let extent = Arc::new(crate::render_side::Extent::default());
    extent.publish(1_280, 720);
    link.follow(&extent);
    assert!(!pending.wait(|| false));
    assert!(
        begun.elapsed() < link.answer_bound(),
        "{:?}",
        begun.elapsed()
    );
    assert_eq!(link.prefetch_ready(), 0, "published");
    // Published: answered.
    link.delay_steps(0);
    let begun = Instant::now();
    assert!(
        link.prefetch_selection_answered(2, entry(2, None))
            .wait(|| false)
    );
    assert_eq!(link.prefetch_ready(), 2);
    assert!(begun.elapsed() < link.answer_bound());
    link.exit();
    let (bare, _, _) = lossy_spawn(
        None,
        &Arc::default(),
        Box::new(crate::render_side::NoFrames),
    );
    let begun = Instant::now();
    assert!(
        !bare
            .prefetch_selection_answered(1, entry(1, None))
            .wait(|| false)
    );
    assert!(begun.elapsed() < bare.answer_bound());
    // The render thread ends, the link kept.
    bare.send(RenderMsg::Exit);
    assert!(wait_until(|| bare.tx.send(RenderMsg::Resize).is_err()));
    let begun = Instant::now();
    assert!(
        !bare
            .prefetch_selection_answered(2, entry(2, None))
            .wait(|| false)
    );
    assert!(begun.elapsed() < bare.answer_bound());
}

/// Two notices taken in one drain, as two result views shown while the
/// render thread is busy leave them: the first takes the newest update,
/// and the second, finding the slot empty, changes nothing, so the entry
/// still draws the update the first took as prepared.
#[test]
fn a_notice_finding_no_update_keeps_the_preparation() {
    let (_dir, link, entries) = skinned_link();
    *link.shared.selection_prefetch.lock().unwrap() = Some((7, entry(1, None), None));
    link.send(RenderMsg::SelectionPrefetch);
    link.send(RenderMsg::SelectionPrefetch);
    assert!(link.fence(std::time::Duration::from_secs(60)));
    assert!(wait_until(|| link.prefetch_ready() == 7));
    link.enter_selection(1);
    link.show_selection(entry(1, Some(7)));
    let first = entries.first(1);
    assert_eq!((first.views, first.rasterized), (0, 0), "{first:?}");
    link.exit();
}

/// A screen that draws every frame it is asked for, a millisecond apart,
/// whose device poll fails while its flag is set.
struct Plays(Arc<std::sync::atomic::AtomicBool>);

impl Screen for Plays {
    fn load(
        &mut self,
        _: &super::super::Chart,
        _: Option<&eval::Section>,
    ) -> Result<(), render::RenderError> {
        Ok(())
    }
    fn wait(&self) -> bool {
        std::thread::sleep(std::time::Duration::from_millis(1));
        true
    }
    fn paced(&self) -> bool {
        false
    }
    fn build(&mut self, _: &super::super::FrameInput<'_>) -> Result<(), skin_model::BuildError> {
        Ok(())
    }
    fn draw(&mut self) -> Result<super::super::FrameTiming, render::RenderError> {
        Ok(super::super::timing(true))
    }
    fn text(&mut self, _lines: &[&str]) -> Result<bool, render::RenderError> {
        Ok(true)
    }
    fn read_back(&self) -> Option<(u32, u32, Vec<u8>)> {
        None
    }
    fn poll_completion(&mut self) -> Result<(), render::RenderError> {
        if self.0.load(std::sync::atomic::Ordering::SeqCst) {
            Err(render::RenderError::SurfaceUnsupported)
        } else {
            Ok(())
        }
    }
}

/// The entry to prepare whose notice came on a play frame (a result
/// handed over in the play's fade phase), deferred past the play, goes
/// with each next screen than selection, an attempt or a chart's load,
/// and with the screen dropped: its update leaves its slot, nothing of it
/// is taken once the play is left, and a later notice finds nothing.
#[test]
fn a_deferred_entry_goes_with_the_next_screen_or_the_screen() {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;
    let cases = [
        "load", "attempt", "menu", "decision", "practice", "loading", "screen",
    ];
    for case in cases {
        let clock = input::QpcClock::start();
        let chart = Arc::new(
            bms_model::ChartBuilder::new(120_000)
                .tap(
                    bms_model::Lane::new(1).unwrap(),
                    bms_model::TimeUs(60_000_000),
                )
                .build()
                .unwrap(),
        );
        let fail = Arc::new(AtomicBool::new(false));
        let f = Arc::clone(&fail);
        let make: super::super::MakeScreen =
            Box::new(move |_| Ok(Box::new(Plays(Arc::clone(&f))) as Box<dyn Screen>));
        let link = super::super::spawn(
            make,
            Some(Arc::clone(&chart)),
            None,
            clock,
            super::super::view(),
            super::super::measure(clock),
            Box::new(crate::render_side::NoFrames),
        )
        .unwrap();
        let attempt = || super::super::attempt(&chart, None);
        let ready = link.prepare_attempt(attempt(), || false);
        assert_eq!(ready.unwrap(), Preparation::Ready, "{case}");
        let origin = bms_model::TimeSource::now(&clock);
        let mut initial = crate::render_common::view(0, 0);
        initial.origin = Some(origin);
        let (_sink, _writer, side) = game::render_link(16, &initial);
        link.send(RenderMsg::Play {
            state_origin: origin,
            side,
            gauge: 0,
            measure: super::super::play_measure(origin),
        });
        // The notice on a play frame: its update stays in its slot.
        *link.shared.selection_prefetch.lock().unwrap() = Some((7, entry(1, None), None));
        link.send(RenderMsg::SelectionPrefetch);
        assert!(link.fence(Duration::from_secs(60)), "{case}");
        let waiting = || link.shared.selection_prefetch.lock().unwrap().is_some();
        let taken = || link.shared.prefetch_taken.load(Ordering::SeqCst);
        assert!(waiting(), "{case}: taken in play");
        assert_eq!(taken(), 0, "{case}: taken in play");
        match case {
            "load" => {
                let (reply, answer) = std::sync::mpsc::sync_channel(1);
                link.send(RenderMsg::Load {
                    chart: Arc::clone(&chart),
                    section: None,
                    rearranged: false,
                    reply,
                });
                let _ = answer.recv_timeout(Duration::from_secs(60));
            }
            "attempt" => {
                let _ = link.prepare_attempt(attempt(), || false);
            }
            "menu" => link.send(RenderMsg::Menu(Box::default())),
            "decision" => link.send(RenderMsg::Decision {
                page: Box::default(),
                shown: None,
            }),
            "practice" => link.send(RenderMsg::PracticePage(Box::default())),
            "loading" => link.send(RenderMsg::Loading(1)),
            _ => {
                fail.store(true, Ordering::SeqCst);
                assert!(wait_until(|| !waiting()), "{case}: the screen kept");
                fail.store(false, Ordering::SeqCst);
            }
        }
        assert!(link.fence(Duration::from_secs(60)), "{case}");
        assert!(!waiting(), "{case}: still waiting");
        // Passes past the play, then a later notice: nothing is taken.
        link.send(RenderMsg::Menu(Box::default()));
        link.send(RenderMsg::SelectionPrefetch);
        assert!(link.fence(Duration::from_secs(60)), "{case}");
        std::thread::sleep(Duration::from_millis(200));
        assert_eq!(taken(), 0, "{case}: taken after it went");
        link.exit();
    }
}
