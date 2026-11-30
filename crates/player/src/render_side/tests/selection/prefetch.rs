//! The select screen's next entry prepared while a result shows (design.md
//! "Load Pipeline", Selection's own frame), on WARP through the render
//! thread and through the player's flow (dev-tools: the screen reports
//! what its selection frames built).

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

/// Two notices taken in one drain, as two result views shown while the
/// render thread is busy leave them: the first takes the newest update,
/// and the second, finding the slot empty, changes nothing, so the entry
/// still draws the update the first took as prepared.
#[test]
fn a_notice_finding_no_update_keeps_the_preparation() {
    let (_dir, link, entries) = skinned_link();
    *link.shared.selection_prefetch.lock().unwrap() = Some((7, entry(1, None)));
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
        *link.shared.selection_prefetch.lock().unwrap() = Some((7, entry(1, None)));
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
