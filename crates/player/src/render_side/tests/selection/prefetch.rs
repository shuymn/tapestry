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
/// quads, the views the skin had taken on the screen so far, the lines its
/// text asked for and how many of them its preparation rasterized.
#[derive(Clone, Debug)]
struct Built {
    lifetime: u64,
    quads: usize,
    views: u64,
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
/// screen that never drew selection (a zero-dwell choice): no view taken
/// and no line rasterized, the rows' lines asked for. An entry whose first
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
        let views = entries.0.lock().unwrap().last().unwrap().views;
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
