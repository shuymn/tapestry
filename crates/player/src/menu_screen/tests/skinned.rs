//! A selection skin on a WARP menu screen at set times (dev-tools): the
//! strip's search line, composition and caret and its notice, nothing
//! over the skin otherwise, a preset step included; a frame's app work
//! allocating nothing; and the cost of a cursor move's text.

use std::time::{Duration, Instant};

use bms_model::TimeUs;
use render::text::Fonts;
use skin_model::{RowKey, RowKind, RowScore, RowView, ScreenKind, SelectionPlace, SelectionView};

use super::{MenuScreen, Sent, searching, warp};
use crate::render_side::Screen;
use crate::select::SelectScreen;
use crate::selection_skin::{SelectionLogic, SelectionUpdate, SkinFeed};

/// The application's readouts a frame is given: 59 presents at
/// 2026-10-12 21:47:58, 1 h 2 min 5 s after launch.
const APP: skin_model::AppReadouts = skin_model::AppReadouts {
    fps: 59,
    uptime_us: 3_725_999_000,
    local: skin_model::LocalTime {
        year: 2_026,
        month: 10,
        day: 12,
        hour: 21,
        minute: 47,
        second: 58,
    },
};

/// The readouts of frame `k`: each part moving with it.
fn app(k: i64) -> skin_model::AppReadouts {
    let k = u8::try_from(k.rem_euclid(60)).unwrap();
    skin_model::AppReadouts {
        fps: u16::from(k) * 17,
        uptime_us: APP.uptime_us + i64::from(k) * 16_667,
        local: skin_model::LocalTime {
            month: 1 + k % 12,
            minute: k,
            second: 59 - k,
            ..APP.local
        },
    }
}

/// A WARP screen with the fixture selection skin committed, its skin
/// state, and what it sent the window.
fn skinned() -> (tempfile::TempDir, MenuScreen, SelectionLogic, Sent) {
    skinned_on(warp())
}

/// [`skinned`] on `r`.
fn skinned_on(r: render::Renderer) -> (tempfile::TempDir, MenuScreen, SelectionLogic, Sent) {
    skinned_with(r, crate::selection_skin::fixture(), "s.json")
}

/// [`skinned_on`] with the skin `entry` of `dir`.
fn skinned_with(
    mut r: render::Renderer,
    dir: tempfile::TempDir,
    entry: &str,
) -> (tempfile::TempDir, MenuScreen, SelectionLogic, Sent) {
    let b = crate::selection_skin::fixture_bundle(&r, dir.path(), entry);
    let token = r.install(ScreenKind::Selection, &b, 1).unwrap();
    r.commit(token).unwrap();
    let sent = Sent::default();
    let screen =
        MenuScreen::new(r, Some(Fonts::runtime().unwrap())).with_sink(Box::new(sent.clone()));
    (dir, screen, SelectionLogic::new(&b, 1), sent)
}

/// The update of `screen` at `now` through a feed for the fixture's list.
fn update(feed: &mut SkinFeed, screen: &SelectScreen, now: i64) -> SelectionUpdate {
    feed.window = Some((3, 7));
    let page = screen.page("");
    feed.update(screen, page, TimeUs(now))
}

/// The quads of the selection frame of `u` drawn at `now`.
fn drawn(
    screen: &mut MenuScreen,
    logic: &mut SelectionLogic,
    u: &SelectionUpdate,
    changed: bool,
    now: i64,
) -> usize {
    let d = screen
        .selection(u, Some(logic), changed, TimeUs(now), APP)
        .unwrap();
    assert_eq!(d.refused, None);
    screen.renderer.selection_quads().unwrap().len()
}

/// While the search box has focus, the strip shows the query and the
/// composition, underlined, and sends the caret's area on its line; the
/// skin's search text shows the committed query; a notice adds its line.
/// The strip stages a band per line and the underline: 1, 2, then 3, and
/// none once focus is gone.
#[test]
fn the_strip_shows_the_search_and_its_composition_over_the_skin() {
    let (_dir, mut screen, mut logic, sent) = skinned();
    let mut feed = SkinFeed::default();
    feed.enter(TimeUs(0));
    let typed = searching("abc", "");
    let plain = drawn(
        &mut screen,
        &mut logic,
        &update(&mut feed, &typed, 0),
        true,
        0,
    );
    assert_eq!(screen.selection_strip_staged(), 1, "the search line's band");
    let composing = searching("abc", "かな");
    let u = update(&mut feed, &composing, 0);
    let with = drawn(&mut screen, &mut logic, &u, true, 0);
    // The underline, one sprite more.
    assert_eq!(with, plain + 1);
    assert_eq!(screen.selection_strip_staged(), 2);
    let (asked, _) = screen.renderer.selection_requests();
    assert!(asked.iter().any(|a| a == "abc"), "{asked:?}");
    let area = sent.0.lock().unwrap().last().copied().flatten().unwrap();
    let [x, y, w, h] = area;
    assert_eq!((y, h), (super::line_top(0), super::LINE_STEP));
    assert!(x > super::super::LEFT && w > 30.0, "{area:?}");
    let mut noticed = searching("abc", "かな");
    noticed.set_notice(Some("refused".to_owned()));
    let u = update(&mut feed, &noticed, 0);
    assert_eq!(drawn(&mut screen, &mut logic, &u, true, 0), with + 1);
    assert_eq!(screen.selection_strip_staged(), 3);
    // Focus gone: no caret, no strip.
    let mut idle = searching("abc", "");
    idle.input(crate::select::MenuInput::Key(crate::select::MenuKey::Tab));
    assert!(!idle.searching());
    let u = update(&mut feed, &idle, 0);
    assert_eq!(drawn(&mut screen, &mut logic, &u, true, 0), plain - 1);
    assert_eq!(screen.selection_strip_staged(), 0);
    assert_eq!(screen.selection_strip(), (Vec::new(), false));
    assert_eq!(sent.0.lock().unwrap().last(), Some(&None));
}

fn panel_view() -> crate::select::PanelView {
    crate::select::PanelView {
        values: game::PanelValues {
            assist: bms_model::AssistOptions::NONE,
            ln_mode: game::LnModeSetting::Ln,
            options: game::PlayOptions::default(),
            lane_option: game::LaneOptionSetting::Off,
            gauge: 0,
            gauges: 2,
            target: game::ScoreTarget::Max,
            on_failure: game::FailureAction::Close,
            gauge_shift_floor: game::GaugeShiftFloor::Normal,
            bga: game::BgaSettings::default(),
            cover: game::CoverKind::Sudden,
        },
        gauge: Some("normal".to_owned()),
        order: crate::ui_text::Label::SortArtist,
    }
}

fn with_panel_open(
    feed: &mut SkinFeed,
    view: &crate::select::PanelView,
    panel: usize,
) -> SelectionUpdate {
    let mut u = update(feed, &SelectScreen::new(Vec::new()), 0);
    u.events.panels[panel] = Some(TimeUs(0));
    u.strip.panel = Some((panel, crate::select::panel_lines(panel, view)));
    u
}

#[test]
fn a_skin_drawing_no_panel_shows_the_open_panels_items_over_it() {
    let (_dir, mut screen, mut logic, _) = skinned();
    let mut feed = SkinFeed::default();
    feed.enter(TimeUs(0));
    let mut view = panel_view();
    let before = crate::select::panel_lines(0, &view);
    drawn(
        &mut screen,
        &mut logic,
        &with_panel_open(&mut feed, &view, 0),
        true,
        0,
    );
    assert_eq!(screen.selection_strip(), (before.clone(), true));
    assert_eq!(screen.selection_strip_staged(), 1, "one band under them");
    let edit = game::panel_edit(0, game::PanelControl::Key(5)).unwrap();
    assert!(view.values.apply(edit));
    let after = crate::select::panel_lines(0, &view);
    assert!(
        after.iter().any(|l| l.ends_with("[hispeed] mode: classic")),
        "{after:?}"
    );
    assert_ne!(after, before);
    drawn(
        &mut screen,
        &mut logic,
        &with_panel_open(&mut feed, &view, 0),
        true,
        0,
    );
    assert_eq!(screen.selection_strip(), (after, true));
    drawn(
        &mut screen,
        &mut logic,
        &with_panel_open(&mut feed, &view, 1),
        true,
        0,
    );
    assert_eq!(
        screen.selection_strip(),
        (crate::select::panel_lines(1, &view), true)
    );
}

#[test]
fn a_skin_drawing_the_open_panel_shows_no_overlay() {
    let (_dir, mut screen, mut logic, _) =
        skinned_with(warp(), crate::selection_skin::panels_fixture(), "s.json");
    let mut feed = SkinFeed::default();
    feed.enter(TimeUs(0));
    let view = panel_view();
    for panel in 0..3 {
        drawn(
            &mut screen,
            &mut logic,
            &with_panel_open(&mut feed, &view, panel),
            true,
            0,
        );
        assert_eq!(screen.selection_strip(), (Vec::new(), false), "{panel}");
        assert_eq!(screen.selection_strip_staged(), 0, "{panel}");
    }
}

/// A refused frame with the search box focused draws the page prepared
/// with the update, and sends the caret's area on the page's search line,
/// not the strip's.
#[test]
fn a_refused_frame_sends_the_pages_caret() {
    for text in [false, true] {
        let (_dir, mut screen, mut logic, sent) = skinned();
        let mut feed = SkinFeed::default();
        feed.enter(TimeUs(0));
        let u = update(&mut feed, &searching("abc", "かな"), 0);
        drawn(&mut screen, &mut logic, &u, true, 0);
        let strip = sent.0.lock().unwrap().last().copied().flatten().unwrap();
        assert_eq!(strip[1], super::line_top(0));
        let line = u.page.caret.unwrap().line;
        assert_ne!(line, 0);
        screen.renderer.refuse_next_selection(text);
        let d = screen
            .selection(&u, Some(&mut logic), text, TimeUs(0), APP)
            .unwrap();
        assert!(d.refused.is_some(), "{text}");
        let page = sent.0.lock().unwrap().last().copied().flatten().unwrap();
        assert_eq!(page[1], super::line_top(line), "{text}: {page:?}");
        assert!(page[2] > 30.0, "{text}: {page:?}");
    }
}

/// A selection frame submits the skin's frame from the selection
/// installation's own staging, every quad it built, and the strip's
/// text over it: the notice's words change the pixels drawn, its band
/// staying.
#[test]
fn a_selection_frame_draws_the_skins_staging_and_the_strips_text() {
    let (_dir, mut screen, mut logic, _) = skinned();
    let mut feed = SkinFeed::default();
    feed.enter(TimeUs(0));
    let mut s = SelectScreen::new(Vec::new());
    s.set_notice(Some("ベータ".to_owned()));
    let t = 5_000_000;
    let first = update(&mut feed, &s, t);
    let d = screen
        .selection(&first, Some(&mut logic), true, TimeUs(t), APP)
        .unwrap();
    let quads = screen.renderer.selection_quads().unwrap().len();
    assert!(quads > 0);
    assert_eq!(d.timing.sprites, quads);
    let with_first = screen.read_back().unwrap();
    s.set_notice(Some("Alpha".to_owned()));
    let second = update(&mut feed, &s, t);
    screen
        .selection(&second, Some(&mut logic), true, TimeUs(t), APP)
        .unwrap();
    let with_second = screen.read_back().unwrap();
    assert_eq!(screen.renderer.selection_quads().unwrap().len(), quads);
    assert_ne!(with_first.2, with_second.2);
}

/// A preset step the flow takes draws nothing over the skin: the update
/// after it carries no strip text, and its frames at the step's time
/// `t`, `t + 1 000 µs` and `t + 2 999 999 µs` stage no strip sprite and
/// submit no strip text, the chosen preset having changed.
#[test]
fn a_preset_step_draws_nothing_over_the_skin() {
    use bms_model::TimeSource as _;
    use game::AppRig as _;
    let dir = tempfile::tempdir().unwrap();
    let (sel, _) = crate::selection::tests::tree(dir.path(), &[&["a.bms"]]);
    let presets = dir.path().join("presets");
    std::fs::create_dir_all(&presets).unwrap();
    let mut shelf = game::Shelf::open(presets, "tapestry").unwrap();
    let screens = crate::render_side::tests::Installers::default();
    let render = screens.spawn_bare();
    let (u, t) = crate::selection::tests::on_selection(sel, &screens, render, |rig| {
        let latest = || screens.updates.lock().unwrap().last().cloned();
        assert!(crate::render_side::tests::wait_until(|| latest().is_some()));
        let revision = latest().unwrap().revision;
        rig.selection
            .as_mut()
            .unwrap()
            .preset_steps
            .push_back(game::PresetStep::Next);
        let step = rig.take_preset_step().unwrap();
        let t = rig.clock.now();
        shelf.step(step);
        rig.presets_changed(Ok(&shelf));
        assert!(rig.choose().is_none());
        assert!(crate::render_side::tests::wait_until(|| latest()
            .unwrap()
            .revision
            > revision));
        (latest().unwrap(), t)
    });
    assert_ne!(shelf.chosen_name(), "tapestry");
    assert_eq!(u.strip, crate::selection_skin::StripText::default());
    let (_dir, mut screen, mut logic, _) = skinned();
    for (k, at) in [t.0, t.0 + 1_000, t.0 + 2_999_999].into_iter().enumerate() {
        drawn(&mut screen, &mut logic, &u, k == 0, at);
        assert_eq!(screen.selection_strip_staged(), 0, "{at}");
        assert_eq!(screen.selection_strip(), (Vec::new(), false), "{at}");
    }
}

/// A preset step the flow takes gives the next update the newly chosen
/// preset's displayed gauge, as an attempt resolves it.
#[test]
fn a_preset_step_gives_the_update_the_new_presets_gauge() {
    use game::AppRig as _;
    let dir = tempfile::tempdir().unwrap();
    let (sel, _) = crate::selection::tests::tree(dir.path(), &[&["a.bms"]]);
    let presets = dir.path().join("presets");
    std::fs::create_dir_all(&presets).unwrap();
    let mut shelf = game::Shelf::open(presets, "tapestry").unwrap();
    let screens = crate::render_side::tests::Installers::default();
    let render = screens.spawn_bare();
    let gauge_of = |p: &rules::RulePreset, displayed: usize| {
        let policy = game::DefaultPolicy {
            displayed,
            on_failure: game::FailureAction::default(),
            floor: game::GaugeShiftFloor::default(),
        };
        skin_model::GaugeLook::of(&p.gauges[game::resolve_displayed(&policy, p).0])
    };
    let (first, stepped, displayed) =
        crate::selection::tests::on_selection(sel, &screens, render, |rig| {
            // The second gauge shows: the tapestry preset's survival gauge,
            // the next preset's assist-easy one.
            rig.gauge = 1;
            rig.presets_changed(Ok(&shelf));
            let latest = || screens.updates.lock().unwrap().last().cloned().unwrap();
            assert!(crate::render_side::tests::wait_until(|| latest()
                .settings
                .is_some_and(|s| s.gauge.is_some())));
            let first = latest();
            rig.selection
                .as_mut()
                .unwrap()
                .preset_steps
                .push_back(game::PresetStep::Next);
            let step = rig.take_preset_step().unwrap();
            shelf.step(step);
            rig.presets_changed(Ok(&shelf));
            let revision = first.revision;
            assert!(crate::render_side::tests::wait_until(
                || latest().revision > revision
            ));
            (first, latest(), rig.gauge)
        });
    assert_ne!(shelf.chosen_name(), "tapestry");
    let was = gauge_of(&rules::tapestry(), displayed);
    let now = gauge_of(shelf.chosen(), displayed);
    assert_eq!(first.settings.unwrap().gauge, Some(was));
    assert_eq!(stepped.settings.unwrap().gauge, Some(now));
    assert_ne!(was, now, "the step must change the gauge shown");
}

/// The memory witness counts the selection screen's lines held in its
/// text layer and the skin's state its owner keeps beside the renderer
/// (design §6): the lines once prepared, none once the installation is
/// removed; the state as it reports itself, only when given.
#[test]
fn the_memory_witness_counts_the_selection_lines_and_state() {
    let (_dir, mut screen, mut logic, _) = skinned();
    let before = screen.renderer.memory_with(Some(&logic.sel), &[]);
    assert_eq!(before.selection_text, 0);
    assert_eq!(before.selection_state, logic.sel.resident_bytes());
    let mut feed = SkinFeed::default();
    feed.enter(TimeUs(0));
    let s = SelectScreen::new(Vec::new());
    let mut u = update(&mut feed, &s, 0);
    u.view = rows_at(3, 10);
    drawn(&mut screen, &mut logic, &u, true, 0);
    let without = screen.renderer.memory();
    let with = screen.renderer.memory_with(Some(&logic.sel), &[]);
    assert!(with.selection_text > 0, "{with:?}");
    assert_eq!(without.selection_text, with.selection_text);
    assert!(with.selection_state > 0);
    assert_eq!(with.selection_state, logic.sel.resident_bytes());
    assert_eq!(without.selection_state, 0);
    assert_eq!(with.total(), without.total() + with.selection_state);
    screen.renderer.remove(ScreenKind::Selection);
    assert_eq!(screen.renderer.memory().selection_text, 0);
}

/// A selection frame's app work (the readouts and timers, the skin's
/// build and the strip's sprites, all five shown, the open panel's
/// overlay among them) allocates nothing,
/// the readouts moving every frame: the first build after the update's
/// preparation, each later one, the first after a resize prepared
/// outside the count, and refused, with the fallback page's own build;
/// each is counted apart from the GPU submission that follows it. An
/// allocation put into that work (the probe) is counted. The skin draws
/// the chart's stage file and banner, its table changing between frames
/// (none, a slot resident in its pool, absent).
#[test]
fn selection_frame_alloc() {
    let _warp = crate::warp_turn::take();
    let (_dir, mut screen, mut logic, _) = skinned_with(
        warp(),
        crate::selection_skin::chart_fixture(),
        "chart.luaskin",
    );
    let tables = chart_tables(&mut screen);
    let mut feed = SkinFeed::default();
    feed.enter(TimeUs(0));
    let mut s = searching("abc", "かな");
    s.set_notice(Some("refused".to_owned()));
    // The settings, applied each frame with the settings keys' values.
    let tuning = crate::tuning::LiveTuning::new(game::Tuning {
        system: game::Volume {
            percent: 100,
            intent: false,
        },
        key: game::Volume {
            percent: 50,
            intent: false,
        },
        background: game::Volume {
            percent: 50,
            intent: false,
        },
        display_offset_us: 0,
        input_offset_us: 0,
    });
    feed.settings = crate::selection_skin::settings_of(
        Some(game::PlayerSettings::default().options().unwrap()),
        Some(&rules::tapestry()),
        0,
        game::FailureAction::PlayToEnd,
        s.order_view(),
        &tuning,
    );
    let mut u = update(&mut feed, &s, 0);
    assert!(u.settings.is_some());
    // The list-cut line too (a list past its bound is set apart in
    // `a_short_list_fills_every_slot_around_the_cursor`).
    u.strip.cut = Some(
        crate::ui_text::Message::ListCut {
            limit: crate::select::LIMIT,
        }
        .text(),
    );
    u.events.panels[0] = Some(TimeUs(0));
    let panel = crate::select::panel_lines(0, &panel_view());
    u.strip.panel = Some((0, panel.clone()));
    let counted = |f: &mut dyn FnMut()| {
        let before = crate::alloc_count::this_thread();
        f();
        crate::alloc_count::this_thread() - before
    };
    let build = |screen: &mut MenuScreen, logic: &mut SelectionLogic, k: i64| {
        // F4 and F6 between frames.
        if k % 2 == 0 {
            tuning.adjust(game::Adjust::VolumeUp);
        } else {
            tuning.adjust(game::Adjust::DisplayOffsetUp);
        }
        let n = counted(&mut || {
            logic.apply_settings(u.settings.as_ref(), Some(&tuning));
            logic.sel.set_chart_images(chart_table(screen, tables, k));
            logic.sel.write_chart_fields();
            screen
                .build_selection_frame(&u, logic, TimeUs(k * 16_667), app(k))
                .unwrap();
        });
        screen.renderer.submit_selection(&[]).unwrap();
        n
    };
    let prepare = |screen: &mut MenuScreen, logic: &mut SelectionLogic, changed: bool| {
        screen
            .prepare_selection(&u, logic, changed)
            .unwrap()
            .unwrap();
    };
    prepare(&mut screen, &mut logic, true);
    assert_eq!(build(&mut screen, &mut logic, 0), 0, "first");
    assert_eq!(screen.selection_strip().0.len(), 3 + panel.len());
    assert_eq!(screen.selection_strip_staged(), 5);
    const { assert!(render::STRIP_SPRITES == 5) };
    for k in 1..100 {
        assert_eq!(build(&mut screen, &mut logic, k), 0, "{k}");
        let q = screen.renderer.selection_quads().unwrap();
        assert_eq!(
            has(&q, crate::selection_skin::STAGE_DST, Some(true)),
            k % 3 == 1,
            "{k}: the stage file drawn"
        );
    }
    screen.resize(1_280, 720);
    prepare(&mut screen, &mut logic, false);
    assert_eq!(build(&mut screen, &mut logic, 0), 0, "after the resize");
    // Refused: the skin's build, then the page's own.
    screen.renderer.refuse_next_selection(false);
    let mut refused = Ok(());
    let n = counted(&mut || refused = screen.build_selection_frame(&u, &mut logic, TimeUs(0), APP));
    assert!(refused.is_err());
    assert_eq!(n, 0, "refused");
    let mut start = None;
    let n = counted(&mut || start = Some(screen.build_page_frame()));
    assert_eq!(n, 0, "the page");
    let text = screen.text.as_ref().unwrap();
    screen.renderer.submit_menu(start.unwrap(), text).unwrap();
    // The positive control: the same work with an allocation in it.
    screen.alloc_probe = true;
    assert!(build(&mut screen, &mut logic, 0) > 0);
    assert!(
        counted(&mut || {
            screen.build_page_frame();
        }) > 0
    );
}

/// A skinned selection frame while the fill writes the rows near the
/// cursor into the pool (design.md "Rendering and Skins", chart images;
/// AC-S11): between frames, each frame boundary writes one neighbour's
/// cell pair into the next slot, as the render thread applies the fill's
/// writes, and each frame draws a row resident in a slot just written,
/// its table read from the pool. The frame's build (design.md "Scope of
/// No Allocation") allocates nothing; the writes are outside the count.
/// An allocation put into that work (the probe) is counted.
#[test]
fn selection_frame_during_fill_alloc() {
    let _warp = crate::warp_turn::take();
    let (_dir, mut screen, mut logic, _) = skinned_with(
        warp(),
        crate::selection_skin::chart_fixture(),
        "chart.luaskin",
    );
    let pool = screen.pool().expect("the selection skin has a pool");
    let mut feed = SkinFeed::default();
    feed.enter(TimeUs(0));
    let s = searching("abc", "かな");
    let u = update(&mut feed, &s, 0);
    let counted = |f: &mut dyn FnMut()| {
        let before = crate::alloc_count::this_thread();
        f();
        crate::alloc_count::this_thread() - before
    };
    let build = |screen: &mut MenuScreen, logic: &mut SelectionLogic, slot: u16, k: i64| {
        let mut resident = false;
        // The table is built each frame, as the render thread builds it.
        let n = counted(&mut || {
            let table = screen.pool_table(pool.generation, slot);
            resident = table.is_some();
            logic.sel.set_chart_images(table);
            logic.sel.write_chart_fields();
            screen
                .build_selection_frame(&u, logic, TimeUs(k * 16_667), app(k))
                .unwrap();
        });
        assert!(resident, "slot {slot} not resident");
        screen.renderer.submit_selection(&[]).unwrap();
        n
    };
    screen
        .prepare_selection(&u, &mut logic, true)
        .unwrap()
        .unwrap();
    // The cursor's row in slot 0, then one neighbour per boundary.
    let fill = |screen: &mut MenuScreen, slot: u16| {
        let shade = u8::try_from(slot * 20 % 200).unwrap();
        let (_images, set) = crate::selection_skin::selection_images(
            pool.cells,
            [shade, 10, 10],
            Some([10, shade, 10]),
        );
        let [stage, _, banner] = set.fitted();
        screen
            .write_pool_slot(pool.generation, slot, [stage, banner])
            .unwrap();
    };
    fill(&mut screen, 0);
    assert_eq!(build(&mut screen, &mut logic, 0, 0), 0, "the cursor's row");
    let slots = pool.slots.min(9);
    assert!(slots > 1, "a pool of {} slots", pool.slots);
    let mut k = 1;
    for slot in 1..slots {
        fill(&mut screen, slot);
        for drawn in [slot, 0] {
            assert_eq!(
                build(&mut screen, &mut logic, drawn, k),
                0,
                "{slot}/{drawn}"
            );
            let q = screen.renderer.selection_quads().unwrap();
            assert!(
                has(&q, crate::selection_skin::STAGE_DST, Some(true)),
                "{slot}/{drawn}"
            );
            k += 1;
        }
    }
    // The positive control: the same work with an allocation in it.
    screen.alloc_probe = true;
    assert!(build(&mut screen, &mut logic, 0, k) > 0);
}

/// A list shorter than the song list's slots fills every slot around the
/// cursor on the list's ring: the selected placement (x 1010) at the
/// center slot only, the unselected one (x 1000) elsewhere, the copies of
/// the cursor's row in slots 0 and 6 included. While the list is cut at
/// its bound, the strip over the skin says so on a band of its own, under
/// the notice or a stopped script's notice.
// Source: SF-016
#[test]
fn a_short_list_fills_every_slot_around_the_cursor() {
    use std::path::PathBuf;
    let entry = |name: &str| library::ChartEntry {
        ln_mode: None,
        path: PathBuf::from(format!(r"C:\charts\a\{name}.bms")),
        size: 0,
        mtime_ns: 0,
        sha256: [0; 32],
        md5: [0; 16],
        header: library::Header {
            title: Some(name.to_owned()),
            ..library::Header::default()
        },
        random: false,
        bga: false,
        summary: None,
        tempo_main: None,
        facts: None,
        rank: None,
        images: None,
        info: None,
        difficulty: 0,
    };
    let (_dir, mut screen, mut logic, _sent) =
        skinned_with(warp(), crate::selection_skin::ring_fixture(), "s.json");
    let mut feed = SkinFeed::default();
    feed.enter(TimeUs(0));
    let mut s = SelectScreen::new(vec![PathBuf::from(r"C:\charts")]);
    s.set_entries(["x", "y", "z"].map(entry).to_vec());
    s.input(crate::select::MenuInput::Key(crate::select::MenuKey::Down));
    let u = update(&mut feed, &s, 0);
    drawn(&mut screen, &mut logic, &u, true, 0);
    let bars: Vec<(f32, f32)> = screen
        .selection_quads()
        .unwrap()
        .iter()
        .filter(|q| q.rect[2] == 800.0 && q.rect[3] == 80.0)
        .map(|q| (q.rect[0], q.rect[1]))
        .collect();
    let want: Vec<(f32, f32)> = (0..7_u8)
        .map(|i| {
            let x = if i == 3 { 1_010.0 } else { 1_000.0 };
            (x, 100.0 + 100.0 * f32::from(i))
        })
        .collect();
    assert_eq!(bars, want);
    assert_eq!(screen.selection_strip().0, Vec::<String>::new());
    // Past the bound: the cut line, under the notice.
    let charts = (0..=crate::select::LIMIT)
        .map(|i| entry(&format!("{i:04}")))
        .collect();
    s.set_top(
        library::Level {
            charts,
            ..library::Level::default()
        },
        5_001,
    );
    s.set_notice(Some("refused".to_owned()));
    let u = update(&mut feed, &s, 10);
    drawn(&mut screen, &mut logic, &u, true, 10);
    let cut = crate::ui_text::Message::ListCut {
        limit: crate::select::LIMIT,
    }
    .text();
    assert_eq!(
        screen.selection_strip().0,
        ["refused".to_owned(), cut.clone()]
    );
    assert_eq!(screen.selection_strip_staged(), 2, "a band under each line");
    // A stopped script's notice, with no notice of the strip's own, sits
    // above the cut line.
    let strip = crate::selection_skin::StripText {
        cut: Some(cut.clone()),
        ..Default::default()
    };
    screen.prepare_strip(&strip, Some("stopped"), None).unwrap();
    assert_eq!(screen.selection_strip().0, ["stopped".to_owned(), cut]);
}

/// The rows a cursor at `at` shows: seven around it of `n`, each a long
/// title of its own.
fn rows_at(at: usize, n: usize) -> SelectionView {
    let kana: Vec<char> = ('あ'..='ん').collect();
    let title = |i: usize| -> String {
        (0..48)
            .map(|k| kana[(i * 7 + k * 3) % kana.len()])
            .collect()
    };
    let start = at.saturating_sub(3);
    let end = (at + 4).min(n);
    let rows = (start..end)
        .map(|i| RowView {
            key: RowKey::Chart(std::path::PathBuf::from(format!("{i}.bms"))),
            kind: RowKind::Chart,
            index: None,
            title: title(i),
            subtitle: String::new(),
            artist: String::new(),
            level: String::new(),
            level_value: 0,
            difficulty: None,
            score: RowScore::Unplayed,
            features: None,
            random: false,
        })
        .collect();
    SelectionView {
        rows,
        cursor: Some(at - start),
        position: None,
        place: SelectionPlace::All,
        query: String::new(),
        selected: None,
        list_revision: 0,
        totals: Default::default(),
        ln_mode: bms_model::LnMode::Ln,
    }
}

/// The text preparation of a cursor move (design §6, C19's gate): each
/// move down a list of long titles prepares the skin's lines again, the
/// rows not cached rasterized. Prints the slowest and the mean move; a
/// measurement, run by hand in release.
#[test]
#[ignore = "a measurement, run by hand"]
fn measure_a_cursor_moves_text_preparation() {
    for adapter in [
        render::AdapterChoice::Warp,
        render::AdapterChoice::HighPerformance,
    ] {
        println!("{adapter:?}");
        measure_on(adapter);
    }
}

fn measure_on(adapter: render::AdapterChoice) {
    let target = render::Target::Offscreen {
        width: 1_920,
        height: 1_080,
    };
    let (_dir, mut screen, mut logic, _) =
        skinned_on(render::Renderer::new(target, adapter).unwrap());
    let mut feed = SkinFeed::default();
    feed.enter(TimeUs(0));
    let s = SelectScreen::new(Vec::new());
    let mut u = update(&mut feed, &s, 0);
    let mut times = Vec::new();
    let mut skin_times = Vec::new();
    let mut rasterized = Vec::new();
    for at in 0..120 {
        u.revision += 1;
        u.view = rows_at(at, 120);
        // The fallback page and the strip, laid out with glyphon.
        let begun = Instant::now();
        screen.prepare_page(&u.page, 60.0, 30.0).unwrap();
        screen.prepare_strip(&u.strip, None, None).unwrap();
        times.push(begun.elapsed());
        // The skin's lines: the rows not cached rasterized and uploaded.
        let skin = std::sync::Arc::clone(logic.bundle.skin());
        skin.update_selection(&mut logic.sel, &u.view, &u.labels)
            .unwrap();
        let begun = Instant::now();
        screen
            .renderer
            .prepare_selection_text(&mut logic.sel)
            .unwrap();
        skin_times.push(begun.elapsed());
        rasterized.push(screen.renderer.selection_requests().1);
    }
    let stats = |t: &[Duration]| {
        let max = t.iter().max().copied().unwrap_or(Duration::ZERO);
        let mean = t.iter().sum::<Duration>() / u32::try_from(t.len()).unwrap();
        (max, mean)
    };
    println!(
        "selection text (max, mean) per move: page and strip {:?}; the skin's lines {:?} \
         (first {:?})",
        stats(&times[1..]),
        stats(&skin_times[1..]),
        skin_times[0],
    );
    println!("rasterized per move {:?}", &rasterized[1..8]);
}

/// A selection frame's build allocates nothing with the skin's runtime
/// present and running each frame before it, outside the counted build
/// (docs/stage3.md S7-07; design.md "Scope of No Allocation"): the
/// skin's callbacks read the chart image options, and it draws the stage
/// file and banner, their table changing between frames.
#[test]
fn selection_runtime_frame_alloc() {
    let _warp = crate::warp_turn::take();
    let _serial = crate::imports::tests::serial();
    let mut r = warp();
    let dir = crate::selection_skin::chart_fixture();
    let (b, script) = crate::selection_skin::fixture_scripted(
        r.atlas_limits(),
        dir.path(),
        "chart.luaskin",
        crate::screens::ScriptBudget::Unlimited,
    );
    let token = r.install(ScreenKind::Selection, &b, 1).unwrap();
    r.commit(token).unwrap();
    let key = std::sync::Arc::as_ptr(&b).addr();
    let scripts = crate::screens::Scripts::new();
    scripts.commit(ScreenKind::Selection, key, script);
    let mut screen = MenuScreen::new(r, Some(Fonts::runtime().unwrap()));
    let mut logic =
        SelectionLogic::new(&b, 1).with_script(scripts.slot(ScreenKind::Selection, key));
    let mut feed = SkinFeed::default();
    feed.enter(TimeUs(0));
    let u = update(&mut feed, &searching("", ""), 0);
    let tables = chart_tables(&mut screen);
    screen
        .prepare_selection(&u, &mut logic, true)
        .unwrap()
        .unwrap();
    for k in 0..50 {
        let now = TimeUs(k * 16_667);
        logic.sel.set_chart_images(chart_table(&screen, tables, k));
        crate::screens::selection_visit(
            &mut logic.script,
            logic.bundle.skin(),
            &mut logic.sel,
            now,
            &u.events.timers(),
            &APP,
        )
        .unwrap();
        let before = crate::alloc_count::this_thread();
        screen
            .build_selection_frame(&u, &mut logic, now, APP)
            .unwrap();
        assert_eq!(crate::alloc_count::this_thread() - before, 0, "frame {k}");
        let q = screen.renderer.selection_quads().unwrap();
        // The callbacks read 191 as the frame draws the stage file.
        let drawn = k % 3 == 1;
        assert_eq!(
            has(&q, crate::selection_skin::STAGE_DST, Some(true)),
            drawn,
            "{k}"
        );
        assert_eq!(
            has(&q, crate::selection_skin::chart_mark(1, 1), None),
            drawn,
            "{k}: 191 in a callback"
        );
        screen.renderer.submit_selection(&[]).unwrap();
    }
    logic.script.park();
    assert_eq!(
        scripts.parked(ScreenKind::Selection),
        Some((50 * 12, false)),
        "the runtime ran its twelve callbacks each frame"
    );
}

/// The whole frames' build mark (dev-tools, the S7-07d gate) is set
/// before the selection skin's build begins, where the frame's `cpu`
/// starts counting: the preparation span never holds the build.
#[test]
fn the_build_mark_precedes_the_selection_build() {
    let _serial = crate::imports::tests::serial();
    let mut r = warp();
    let dir = crate::selection_skin::runtime_fixture();
    let (b, script) = crate::selection_skin::fixture_scripted(
        r.atlas_limits(),
        dir.path(),
        "rt.luaskin",
        crate::screens::ScriptBudget::Unlimited,
    );
    let token = r.install(ScreenKind::Selection, &b, 1).unwrap();
    r.commit(token).unwrap();
    let key = std::sync::Arc::as_ptr(&b).addr();
    let scripts = crate::screens::Scripts::new();
    scripts.commit(ScreenKind::Selection, key, script);
    let mut screen = MenuScreen::new(r, Some(Fonts::runtime().unwrap()));
    let mut logic =
        SelectionLogic::new(&b, 1).with_script(scripts.slot(ScreenKind::Selection, key));
    let mut feed = SkinFeed::default();
    feed.enter(TimeUs(0));
    let u = update(&mut feed, &searching("", ""), 0);
    screen
        .prepare_selection(&u, &mut logic, true)
        .unwrap()
        .unwrap();
    for k in 0..5 {
        let now = TimeUs(k * 16_667);
        let _ = crate::dev::take_build_mark();
        let _ = render::take_build_start();
        screen
            .build_selection_frame(&u, &mut logic, now, APP)
            .unwrap();
        screen.renderer.submit_selection(&[]).unwrap();
        let mark = crate::dev::take_build_mark().expect("the build marked");
        let start = render::take_build_start().expect("the build began");
        assert!(mark <= start, "frame {k}: the build began before its mark");
    }
}

/// The chart fixture's images written into slot 0 of the screen's pool:
/// the pool's generation, the slot and the pool's key.
fn chart_tables(screen: &mut MenuScreen) -> (u64, u16, skin_model::chart_image::ChartKey) {
    let pool = screen.pool().expect("the selection skin has a pool");
    let (_images, set) =
        crate::selection_skin::selection_images(pool.cells, [200, 10, 10], Some([10, 200, 10]));
    let [stage, _, banner] = set.fitted();
    screen
        .write_pool_slot(pool.generation, 0, [stage, banner])
        .unwrap();
    let key = screen
        .pool_table(pool.generation, 0)
        .and_then(|t| t.key())
        .expect("the slot is resident");
    (pool.generation, 0, key)
}

/// The table frame `k` is given in turn, as a frame takes it: none (the
/// cursor's row pending), the resident slot of [`chart_tables`] read from
/// the pool, and absent for the pool.
fn chart_table(
    screen: &MenuScreen,
    (generation, slot, key): (u64, u16, skin_model::chart_image::ChartKey),
    k: i64,
) -> Option<skin_model::chart_image::ChartTable> {
    match k.rem_euclid(3) {
        0 => None,
        1 => screen.pool_table(generation, slot),
        _ => Some(skin_model::chart_image::ChartTable::ABSENT.keyed(key)),
    }
}

/// Whether `q` holds a quad on `rect`, rounded, drawn from the pool if
/// `pool`, from the atlas if not, from either if not given.
fn has(q: &[skin_model::Quad], rect: [f32; 4], pool: Option<bool>) -> bool {
    q.iter().any(|q| {
        q.rect.map(f32::round) == rect
            && pool.is_none_or(|p| (q.layer & skin_model::chart_image::POOL_LAYER != 0) == p)
    })
}

/// The chart fixture's skin with its runtime on a WARP screen, and its
/// state; the selection keeps no chart layer and draws from its pool.
fn chart_skinned(
    scripts: &crate::screens::Scripts,
) -> (tempfile::TempDir, MenuScreen, SelectionLogic) {
    let mut r = warp();
    let dir = crate::selection_skin::chart_fixture();
    let (b, script) = crate::selection_skin::fixture_scripted(
        r.atlas_limits(),
        dir.path(),
        "chart.luaskin",
        crate::screens::ScriptBudget::Unlimited,
    );
    assert!(script.holds(), "the callbacks are the runtime's");
    assert!(
        b.chart_layer().is_none(),
        "the selection keeps a chart layer"
    );
    let token = r.install(ScreenKind::Selection, &b, 1).unwrap();
    r.commit(token).unwrap();
    let key = std::sync::Arc::as_ptr(&b).addr();
    scripts.commit(ScreenKind::Selection, key, script);
    let screen = MenuScreen::new(r, Some(Fonts::runtime().unwrap()));
    let logic = SelectionLogic::new(&b, 1).with_script(scripts.slot(ScreenKind::Selection, key));
    (dir, screen, logic)
}

/// Options 190 to 193 read the selection table set for the frame, the
/// same in the frame's conditions (`op`), in the runtime's callbacks
/// (`option(n)`, `option(-n)`, `not option(m)`)
/// and in its draws of −100 and −102 from the pool (D4, SC2, SC3): while
/// no table is current 190 and 192 hold, 191 and 193 do not and neither
/// image draws; with one, 191 and 193 read each image's presence. The
/// fields are written after the view update and before the callbacks: a
/// frame whose view changed reads the table, and a frame whose table
/// changed reads it in its own callbacks, not the last frame's.
#[test]
fn the_selection_image_options_agree_in_frames_callbacks_and_conditions() {
    let _warp = crate::warp_turn::take();
    let _serial = crate::imports::tests::serial();
    let scripts = crate::screens::Scripts::new();
    let (_dir, mut screen, mut logic) = chart_skinned(&scripts);
    let pool = screen.pool().expect("the selection skin has a pool");
    let (_both, both) =
        crate::selection_skin::selection_images(pool.cells, [200, 10, 10], Some([10, 200, 10]));
    let (_stage, stage_only) =
        crate::selection_skin::selection_images(pool.cells, [10, 10, 200], None);
    let mut feed = SkinFeed::default();
    feed.enter(TimeUs(0));
    let mut u = update(&mut feed, &searching("", ""), 0);
    let frame = |screen: &mut MenuScreen,
                 logic: &mut SelectionLogic,
                 u: &SelectionUpdate,
                 changed: bool,
                 table: Option<skin_model::chart_image::ChartTable>,
                 k: i64| {
        logic.sel.set_chart_images(table);
        let d = screen
            .selection(u, Some(logic), changed, TimeUs(k * 16_667), APP)
            .unwrap();
        assert_eq!(d.refused, None);
        screen.renderer.selection_quads().unwrap()
    };
    // What each option of `CHART_OPTIONS` reads with the stage file's and
    // the banner's presence.
    let check = |q: &[skin_model::Quad], stage: bool, banner: bool, what: &str| {
        let reads = [!stage, stage, !banner, banner, !stage, !banner];
        for (i, (n, want)) in crate::selection_skin::CHART_OPTIONS
            .iter()
            .zip(reads)
            .enumerate()
        {
            for (row, how) in ["op", "callback", "callback not"].iter().enumerate() {
                assert_eq!(
                    has(q, crate::selection_skin::chart_mark(row, i), None),
                    want,
                    "{what}: option {n} by {how}"
                );
            }
        }
        assert_eq!(
            has(q, crate::selection_skin::STAGE_DST, Some(true)),
            stage,
            "{what}: −100"
        );
        assert_eq!(
            has(q, crate::selection_skin::BANNER_DST, Some(true)),
            banner,
            "{what}: −102"
        );
    };
    let write = |screen: &mut MenuScreen, set: &crate::chart_images::ChartImages, slot: u16| {
        let [stage, _, banner] = set.fitted();
        screen
            .write_pool_slot(pool.generation, slot, [stage, banner])
            .unwrap();
        screen.pool_table(pool.generation, slot).unwrap()
    };
    let table = write(&mut screen, &both, 0);
    assert_eq!(table.key(), screen.renderer.pool_chart_key());
    assert!(table.key().is_some());
    // Not current: the first frame of the view.
    let q = frame(&mut screen, &mut logic, &u, true, None, 0);
    check(&q, false, false, "not current");
    // Current from the next frame: its callbacks read this frame's table.
    let q = frame(&mut screen, &mut logic, &u, false, Some(table), 1);
    check(&q, true, true, "current");
    // A view update (a panel opened) resets the view's fields; the table
    // still reads in that frame's callbacks.
    u.revision += 1;
    let q = frame(&mut screen, &mut logic, &u, true, Some(table), 2);
    check(&q, true, true, "current, the view changed");
    // Not current again (a cursor move), in the same frame.
    let q = frame(&mut screen, &mut logic, &u, false, None, 3);
    check(&q, false, false, "not current again");
    // A slot without a banner: 193 does not hold, 192 does.
    let table = write(&mut screen, &stage_only, 1);
    let q = frame(&mut screen, &mut logic, &u, false, Some(table), 4);
    check(&q, true, false, "no banner");
    // An absent table keyed to the pool: neither.
    let absent = skin_model::chart_image::ChartTable::ABSENT.keyed(table.key().unwrap());
    let q = frame(&mut screen, &mut logic, &u, false, Some(absent), 5);
    check(&q, false, false, "absent");
}

/// V10 (design.md "Scope of No Allocation"): every selection frame's build
/// with the cursor's chart's graphs allocates and frees nothing, and each
/// owner of a chart's `Arc<ChartGraphs>` releases it at its own site,
/// outside any build. The game side is the real select screen over a
/// scanned library with charts A and B, its graph cache read through
/// [`update_of`](crate::selection::Selection::update_of); the updates pass
/// through a [`SelectionSlot`](crate::selection_skin::SelectionSlot), and
/// the render side's take (the held update replaced), view and build run on
/// a WARP menu screen. A `Weak` per chart witnesses its graphs:
///
/// - partial releases keep A alive: a pending update for A superseded
///   while A shows, and the skin's state made afresh (an installation
///   rebuilt) with the cursor still on A, whose old pixmaps are freed
///   outside the build and whose new ones are prepared from the same
///   graphs;
/// - retirements destroy them: the cursor moving from A to B, B's update
///   taken; from B to the all-charts row; and leaving selection.
///
/// The free counter's positive control: a `Box` dropped is one free.
#[test]
fn selection_previews_dealloc_alloc() {
    use std::sync::{Arc, Weak};

    use skin_model::ChartGraphs;

    use crate::alloc_count::{this_thread, this_thread_frees, watch_free, watched_freed};
    use crate::select::MenuKey;
    use crate::selection::Selection;
    use crate::selection::tests::{keys, over};
    use crate::selection_skin::SelectionSlot;

    /// The counts of `f` on this thread: allocations and frees.
    fn counts(f: impl FnOnce()) -> (u64, u64) {
        let before = (this_thread(), this_thread_frees());
        f();
        (this_thread() - before.0, this_thread_frees() - before.1)
    }

    /// The screen's update, offered to `slot`: its chart's graphs, if any.
    fn publish(sel: &mut Selection, slot: &mut SelectionSlot) -> Option<Weak<ChartGraphs>> {
        let page = sel.screen.page("");
        let u = sel.update_of(page, TimeUs(0));
        let graphs = u
            .view
            .selected
            .as_ref()
            .and_then(|c| c.graphs.as_ref())
            .map(Arc::downgrade);
        slot.offer(u);
        graphs
    }

    /// The render side's frame `k`: the take (the held update replaced)
    /// and the view, then the build, counted: none of either. Its quads.
    fn frame(
        screen: &mut MenuScreen,
        logic: &mut SelectionLogic,
        shown: &mut Option<Box<SelectionUpdate>>,
        slot: &mut SelectionSlot,
        k: i64,
    ) -> Vec<[f32; 4]> {
        let taken = slot.take();
        let changed = taken.is_some();
        if let Some(u) = taken {
            *shown = Some(u);
        }
        let u = shown.as_ref().unwrap();
        screen
            .prepare_selection(u, logic, changed)
            .unwrap()
            .unwrap();
        let built = counts(|| {
            screen
                .build_selection_frame(u, logic, TimeUs(k * 16_667), app(k))
                .unwrap();
        });
        assert_eq!(built, (0, 0), "frame {k}");
        let quads = screen.renderer.selection_quads().unwrap();
        screen.renderer.submit_selection(&[]).unwrap();
        quads.iter().map(|q| q.rect).collect()
    }

    /// The cursor's chart's file name.
    fn on(sel: &Selection) -> Option<String> {
        sel.screen
            .selected()
            .and_then(|e| e.path.file_name())
            .map(|n| n.to_string_lossy().into_owned())
    }

    let _warp = crate::warp_turn::take();
    let (_skin, mut screen, mut logic, _) =
        skinned_with(warp(), crate::selection_skin::graphs_fixture(), "s.json");
    let lib = tempfile::tempdir().unwrap();
    let root = lib.path().join("root");
    std::fs::create_dir_all(&root).unwrap();
    for (name, body) in [
        (
            "a.bms",
            "#TITLE a\n#BPM 120\n#00118:0101\n#00103:F0\n#00119:01\n",
        ),
        (
            "b.bms",
            "#TITLE b\n#BPM 150\n#00118:01\n#00103:64\n#00119:010101\n",
        ),
    ] {
        std::fs::write(root.join(name), body).unwrap();
    }
    let (mut sel, _) = over(lib.path(), vec![root]);
    sel.feed.window = Some((3, 7));
    sel.feed.enter(TimeUs(0));
    let mut slot = SelectionSlot::default();
    slot.enter(sel.feed.published().0);
    let mut shown: Option<Box<SelectionUpdate>> = None;
    // The cursor onto A.
    while on(&sel).as_deref() != Some("a.bms") {
        keys(&mut sel, &[MenuKey::Down]);
    }
    let a = publish(&mut sel, &mut slot).expect("A's graphs");
    let a_quads = frame(&mut screen, &mut logic, &mut shown, &mut slot, 1);
    assert!(a.upgrade().is_some());
    // A pending update for A superseded while A shows: the pending owner
    // goes at the offer, A stays. Its owners: the cache, the displayed
    // update, the skin's state and the pending update, whichever it is.
    assert!(publish(&mut sel, &mut slot).is_some_and(|w| w.ptr_eq(&a)));
    assert_eq!(a.strong_count(), 4);
    assert!(publish(&mut sel, &mut slot).is_some_and(|w| w.ptr_eq(&a)));
    assert_eq!(
        a.strong_count(),
        4,
        "the superseded update is released at the offer"
    );
    assert_eq!(
        frame(&mut screen, &mut logic, &mut shown, &mut slot, 2),
        a_quads
    );
    // The skin's state made afresh with the cursor on A, as an
    // installation rebuilt: the old BPM pixmap's runs, watched by their
    // address, are freed here, the new ones prepared from A's graphs at
    // the view, and A stays.
    let bundle = Arc::clone(&logic.bundle);
    let fresh = SelectionLogic::new(&bundle, 2);
    let runs = logic.sel.bpm_runs_addr(0).expect("A's BPM pixmap");
    watch_free(runs);
    logic = fresh;
    assert!(watched_freed(), "the old state's BPM pixmap is released");
    assert!(a.upgrade().is_some());
    assert_eq!(
        frame(&mut screen, &mut logic, &mut shown, &mut slot, 3),
        a_quads
    );
    assert!(
        logic.sel.bpm_runs_addr(0).is_some(),
        "A's pixmap prepared again"
    );
    assert!(a.upgrade().is_some());
    // A to B: the cache moves to B at the update; the displayed update
    // and the pixmaps' source go at B's take and view. A is gone, outside
    // the build.
    keys(&mut sel, &[MenuKey::Down]);
    assert_eq!(on(&sel).as_deref(), Some("b.bms"));
    let b = publish(&mut sel, &mut slot).expect("B's graphs");
    assert!(!b.ptr_eq(&a));
    assert!(a.upgrade().is_some(), "the displayed update still holds A");
    assert_ne!(
        frame(&mut screen, &mut logic, &mut shown, &mut slot, 4),
        a_quads
    );
    assert!(a.upgrade().is_none(), "A retired");
    assert!(b.upgrade().is_some());
    // B to the all-charts row: no chart, so no graphs anywhere.
    while on(&sel).is_some() {
        keys(&mut sel, &[MenuKey::Up]);
    }
    assert!(publish(&mut sel, &mut slot).is_none());
    assert!(b.upgrade().is_some(), "the displayed update still holds B");
    frame(&mut screen, &mut logic, &mut shown, &mut slot, 5);
    assert!(b.upgrade().is_none(), "B retired");
    // Back on A, then selection left: the cache clears, the slot empties
    // and the render side drops what it held. The game side's departure
    // is driven here by its parts; the production one is witnessed by
    // `selection::tests::previews::leaving_selection_retires_the_graphs`.
    while on(&sel).as_deref() != Some("a.bms") {
        keys(&mut sel, &[MenuKey::Down]);
    }
    let a = publish(&mut sel, &mut slot).expect("A's graphs again");
    frame(&mut screen, &mut logic, &mut shown, &mut slot, 6);
    assert!(a.upgrade().is_some());
    sel.graphs.clear();
    slot.leave();
    assert!(a.upgrade().is_some(), "the render side still holds A");
    shown = None;
    drop(logic);
    assert!(shown.is_none());
    assert!(a.upgrade().is_none(), "A retired on leaving");
    // The positive controls: a free counts, and the watch sees the watched
    // allocation's free and no other.
    let boxed = std::hint::black_box(Box::new(7_u64));
    assert_eq!(counts(|| drop(boxed)).1, 1);
    let kept = std::hint::black_box(Box::new(7_u64));
    let other = std::hint::black_box(Box::new(8_u64));
    watch_free(std::ptr::from_ref(&*kept).addr());
    drop(other);
    assert!(!watched_freed(), "another allocation's free");
    drop(kept);
    assert!(watched_freed(), "the watched allocation's free");
}

/// Steps the uploader's boundaries until the prepared entry's text is
/// published.
fn publish_prefetch(screen: &mut MenuScreen) {
    let begun = Instant::now();
    while !screen.selection_prefetch_ready() {
        assert!(
            begun.elapsed() < Duration::from_secs(120),
            "never published"
        );
        let _ = screen.renderer.upload_boundary();
    }
}

/// The first update of selection lifetime `lifetime`, its rows `view`,
/// naming the prepared entry 1.
fn entry_of(view: SelectionView, lifetime: u64) -> SelectionUpdate {
    let mut feed = SkinFeed::default();
    feed.enter(TimeUs(0));
    let mut u = update(&mut feed, &SelectScreen::new(Vec::new()), 0);
    u.lifetime = lifetime;
    u.view = view;
    u.prefetched = Some(1);
    u
}

/// What a selection frame of `u` built at the entry, as before the
/// preparation, draws on a fresh screen: its pixels and the lines its
/// text asked for.
fn built_entry(u: &SelectionUpdate) -> (Vec<u8>, Vec<String>) {
    let (_dir, mut screen, mut logic, _) = skinned();
    assert!(drawn(&mut screen, &mut logic, u, true, 0) > 0);
    assert_eq!(screen.selection_views(), 1, "a view taken at the entry");
    let (asked, rasterized) = screen.renderer.selection_requests();
    assert!(rasterized > 0, "the rows' lines rasterized at the entry");
    let asked = asked.to_vec();
    (screen.read_back().unwrap().2, asked)
}

/// The select screen's entry prepared while the result showed (design.md
/// "Load Pipeline", Selection's own frame) draws its first frame without
/// building its rows or its text, on a screen that never drew selection
/// (a zero-dwell choice): the frame takes no view, rasterizes no line,
/// asks for the lines a frame built at the entry asks for, and draws the
/// same picture. Built at the entry, as before, the same frame takes a
/// view and rasterizes the rows' lines ([`built_entry`]).
#[test]
fn a_prepared_entry_draws_without_building_its_rows_or_text() {
    let u = entry_of(rows_at(10, 40), 1);
    let (picture, lines) = built_entry(&u);
    let (_dir, mut screen, logic, _) = skinned();
    let mut ahead = SelectionLogic::new(&logic.bundle, 2);
    assert!(screen.begin_selection_prefetch(&u, &mut ahead));
    publish_prefetch(&mut screen);
    assert!(screen.adopt_selection_prefetch(&u, &mut ahead));
    assert!(drawn(&mut screen, &mut ahead, &u, true, 0) > 0);
    assert_eq!(screen.selection_views(), 0, "no view taken at the entry");
    let (asked, rasterized) = screen.renderer.selection_requests();
    assert_eq!(rasterized, 0, "no line rasterized at the entry");
    assert_eq!(asked, lines);
    assert!(screen.read_back().unwrap().2 == picture, "another picture");
    // The next update builds as before, over the adopted state.
    let mut next = u.clone();
    next.revision += 1;
    next.view = rows_at(11, 40);
    drawn(&mut screen, &mut ahead, &next, true, 0);
    assert_eq!(screen.selection_views(), 1);
}

/// The first frame of a prepared entry (design.md "Load Pipeline",
/// Selection's own frame) lays out the strip alone: no fallback page, no
/// strip text made (the preparation made it, whatever lines the strip
/// has), no view and no line rasterized, whichever revision of the entry
/// it draws while that revision names the prepared entry (one taken after
/// the adoption, before the first frame, included, its strip given a line
/// the prepared one had not: the search box focused). A later revision
/// naming another generation builds as before.
// Revert: the adoption keyed by its revision -> the newer revision's
// first frame lays out the page and takes a view; the strip's text made
// at the frame, or made ahead only for a strip with lines -> one made at
// the entry.
#[test]
fn a_prepared_entrys_first_frame_lays_out_the_strip_alone() {
    use crate::selection_skin::StripText;
    let empty = StripText::default();
    let notice = StripText {
        notice: Some("ノート".to_owned()),
        ..Default::default()
    };
    // The search box focused, empty: its line, and nothing else changed.
    let focused = StripText {
        search: Some((String::new(), 0, 0)),
        ..Default::default()
    };
    let cases = [
        (&empty, false, &empty, 0),
        (&empty, true, &empty, 0),
        (&notice, false, &notice, 1),
        (&notice, true, &notice, 1),
        (&empty, true, &focused, 1),
    ];
    for (strip, newer, shows, lines) in cases {
        let what = format!("strip of {lines} lines, newer {newer}, {shows:?}");
        let mut u = entry_of(rows_at(10, 40), 1);
        u.strip = strip.clone();
        let (_dir, mut screen, logic, _) = skinned();
        let mut ahead = SelectionLogic::new(&logic.bundle, 2);
        assert!(screen.begin_selection_prefetch(&u, &mut ahead), "{what}");
        publish_prefetch(&mut screen);
        assert!(screen.adopt_selection_prefetch(&u, &mut ahead), "{what}");
        let first = if newer {
            // The entry's next update, the same rows and labels, taken
            // before its first frame: it still names the entry.
            let mut next = u.clone();
            next.revision += 1;
            next.strip = shows.clone();
            next
        } else {
            u.clone()
        };
        let before = screen.selection_layouts();
        assert!(
            drawn(&mut screen, &mut ahead, &first, true, 0) > 0,
            "{what}"
        );
        assert_eq!(
            screen.selection_layouts(),
            before,
            "{what}: page or strip text"
        );
        assert_eq!(screen.selection_views(), 0, "{what}: a view");
        assert_eq!(
            screen.renderer.selection_requests().1,
            0,
            "{what}: rasterized"
        );
        let (shown, drew) = screen.selection_strip();
        assert_eq!((shown.len(), drew), (lines, lines > 0), "{what}");
        // Another generation builds as before.
        let mut other = first.clone();
        other.revision += 1;
        other.prefetched = None;
        other.view = rows_at(11, 40);
        drawn(&mut screen, &mut ahead, &other, true, 0);
        assert_eq!(screen.selection_views(), 1, "{what}");
    }
}

/// A refusal of a prepared entry's first frame draws the fallback page,
/// laid out then: the page the entry did not lay out.
#[test]
fn a_refused_prepared_entry_lays_out_and_draws_its_page() {
    let u = entry_of(rows_at(10, 40), 1);
    let (_dir, mut screen, logic, _) = skinned();
    let mut ahead = SelectionLogic::new(&logic.bundle, 2);
    assert!(screen.begin_selection_prefetch(&u, &mut ahead));
    publish_prefetch(&mut screen);
    assert!(screen.adopt_selection_prefetch(&u, &mut ahead));
    let [pages, _] = screen.selection_layouts();
    screen.renderer.refuse_next_selection(false);
    let d = screen
        .selection(&u, Some(&mut ahead), true, TimeUs(0), APP)
        .unwrap();
    assert!(d.refused.is_some());
    assert!(!d.skinned);
    assert_eq!(
        screen.selection_layouts()[0],
        pages + 1,
        "the page laid out"
    );
    assert!(
        screen.read_back().unwrap().2.iter().any(|&b| b > 0),
        "nothing drawn"
    );
}

/// A prepared entry whose installation or target changed, or whose text
/// is still stepping, is not taken: the entry builds as before, drawing
/// its rows as a frame built at the entry does.
#[test]
fn a_prepared_entry_of_another_installation_or_target_is_built_again() {
    let u = entry_of(rows_at(10, 40), 1);
    let (picture, lines) = built_entry(&u);
    type Change = fn(&mut MenuScreen);
    let changes: [(&str, Change); 3] = [
        ("installation", |screen| {
            publish_prefetch(screen);
            let dir = crate::selection_skin::fixture();
            let b = crate::selection_skin::fixture_bundle(&screen.renderer, dir.path(), "s.json");
            let token = screen
                .renderer
                .install(ScreenKind::Selection, &b, 2)
                .unwrap();
            screen.renderer.commit(token).unwrap();
        }),
        ("target", |screen| {
            publish_prefetch(screen);
            screen.resize(1_280, 720);
            screen.resize(1_920, 1_080);
            screen.resize(1_600, 900);
        }),
        ("stepping", |screen| {
            // One step written, its completion held unseen.
            screen.renderer.delay_steps(Some(Duration::from_secs(600)));
            let _ = screen.renderer.upload_boundary();
            assert!(screen.renderer.step_in_flight());
            assert!(!screen.selection_prefetch_ready());
        }),
    ];
    for (what, change) in changes {
        let (_dir, mut screen, logic, _) = skinned();
        let mut ahead = SelectionLogic::new(&logic.bundle, 2);
        assert!(screen.begin_selection_prefetch(&u, &mut ahead), "{what}");
        change(&mut screen);
        assert!(!screen.adopt_selection_prefetch(&u, &mut ahead), "{what}");
        assert!(!screen.selection_prefetch_ready(), "{what}: dropped");
        screen.renderer.delay_steps(None);
        if what == "installation" {
            // The new installation's own state draws.
            let b = screen.renderer.selection_bundle().unwrap().clone();
            ahead = SelectionLogic::new(&b, 3);
        }
        if what == "target" {
            screen.resize(1_920, 1_080);
        }
        assert!(drawn(&mut screen, &mut ahead, &u, true, 0) > 0, "{what}");
        assert_eq!(screen.selection_views(), 1, "{what}: built at the entry");
        let (asked, _) = screen.renderer.selection_requests();
        assert_eq!(asked, lines, "{what}");
        if what != "installation" {
            assert!(screen.read_back().unwrap().2 == picture, "{what}");
        }
    }
}

/// An entry prepared on a skin drawing its text in a bitmap font has its
/// bitmap-font lines laid out with the preparation, during the result:
/// adopting it and drawing its first frame lay out none, and that frame
/// draws the glyphs and the picture a frame built at the entry draws.
#[test]
fn a_prepared_bitmap_font_entry_lays_out_nothing_at_the_entry() {
    let mut view = rows_at(3, 7);
    for (i, r) in view.rows.iter_mut().enumerate() {
        r.title = format!("title {i}");
    }
    let u = entry_of(view, 1);
    // Built at the entry, as before.
    let fixture = crate::selection_skin::bitmap_fixture;
    let (_d, mut built, mut logic, _) = skinned_with(warp(), fixture(), "s.json");
    let quads = drawn(&mut built, &mut logic, &u, true, 0);
    assert_eq!(built.renderer.selection_bitmap_layouts(), 1);
    let picture = built.read_back().unwrap().2;
    // Its glyphs are drawn: untitled rows draw fewer quads.
    let mut untitled = u.clone();
    untitled.revision += 1;
    for r in &mut untitled.view.rows {
        r.title.clear();
    }
    assert!(drawn(&mut built, &mut logic, &untitled, true, 0) < quads);
    // Prepared during the result.
    let (_d, mut screen, logic, _) = skinned_with(warp(), fixture(), "s.json");
    let mut ahead = SelectionLogic::new(&logic.bundle, 2);
    assert!(screen.begin_selection_prefetch(&u, &mut ahead));
    assert_eq!(screen.renderer.selection_bitmap_layouts(), 1);
    publish_prefetch(&mut screen);
    assert!(screen.adopt_selection_prefetch(&u, &mut ahead));
    assert_eq!(drawn(&mut screen, &mut ahead, &u, true, 0), quads);
    assert_eq!(
        screen.renderer.selection_bitmap_layouts(),
        1,
        "nothing laid out at the entry"
    );
    assert_eq!(screen.selection_views(), 0);
    assert!(screen.read_back().unwrap().2 == picture, "another picture");
}
