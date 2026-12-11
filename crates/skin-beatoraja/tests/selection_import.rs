mod common;

use common::selection::{
    B0, B1, B5, BAR, IMAGES, SET, Sel, TEXT_T, TITLE, all_row, chart, folder, folder_row,
    import_selection, import_selection_with, minimal, ratio, song_list, view,
};
use skin_beatoraja::{EssentialPart, ImportError, NoteKind, PropertyKind, Severity};

fn at(x: i32, y: i32, w: i32, h: i32) -> String {
    format!(r#"{{"x": {x}, "y": {y}, "w": {w}, "h": {h}}}"#)
}

fn with_option(list: &str, texts: &str) -> String {
    format!(
        r#""property": [{{"name": "p", "item": [{{"name": "a", "op": 900}}, {{"name": "b", "op": 901}}]}}],
           "imageset": [{SET}], "text": [{texts}], {list},
           "destination": [{{"id": "list", "dst": [{{"x": 0, "y": 0, "w": 0, "h": 0}}]}}]"#
    )
}

#[track_caller]
fn refused(r: Result<skin_beatoraja::Imported, ImportError>) -> EssentialPart {
    match r {
        Err(ImportError::Essential { part, .. }) => part,
        other => panic!("{:?}", other.map(|i| i.report)),
    }
}

#[test]
fn inactive_arms_and_decorative_styles_fail_with_notes() {
    let bad = r#"{"x": 0, "y": 900, "w": 300, "h": 40}], "stretch": 1, "dummy": [0"#;
    let list = song_list(
        &[&at(0, 900, 300, 40), bad],
        &[bad, &at(0, 800, 300, 40)],
        0,
        &format!(
            r#"{TITLE}, "lamp": [{{"id": "nothing", "dst": [{}]}}]"#,
            at(0, 0, 8, 8)
        ),
    );
    let d = folder(&with_option(&list, TEXT_T));
    let i = import_selection(d.path()).unwrap();
    let stretched = i
        .report
        .notes
        .iter()
        .filter(|n| n.kind == NoteKind::Stretch(1))
        .count();
    assert_eq!(stretched, 2);
    assert!(common::has(&i.report, NoteKind::UndefinedObject));
    let mut s = Sel::new(i.skin);
    s.view(&view(vec![chart("a"), chart("b")], Some(0), None, None));
    assert_eq!(s.images(0).len(), 2);
}

#[test]
fn an_active_arm_that_cannot_be_reproduced_refuses() {
    let bad = r#"{"x": 0, "y": 900, "w": 300, "h": 40}], "stretch": 1, "dummy": [0"#;
    let list = song_list(&[bad], &[&at(0, 900, 300, 40)], 0, TITLE);
    let d = folder(&with_option(&list, TEXT_T));
    assert_eq!(
        refused(import_selection(d.path())),
        EssentialPart::SelectedRow
    );
    let list = song_list(
        &[&at(0, 900, 300, 40), &at(0, 800, 300, 40)],
        &[&at(0, 900, 300, 40), bad],
        0,
        TITLE,
    );
    let d = folder(&with_option(&list, TEXT_T));
    assert_eq!(refused(import_selection(d.path())), EssentialPart::SongList);
}

#[test]
fn title_styles_follow_their_chains_or_refuse() {
    let place = at(0, 900, 300, 40);
    let texts = format!(r#"{TEXT_T}, {{"id": "m", "font": "missing", "ref": 10}}"#);
    let entry = |id: &str| format!(r#"{{"id": "{id}", "dst": [{}]}}"#, at(0, 0, 100, 10));
    let none = r#"{"id": "none", "dst": []}"#;
    let styles = format!(
        r#""text": [{}, {none}, {none}, {none}, {}]"#,
        entry("t"),
        entry("m")
    );
    let list = song_list(&[&place], &[&place], 0, &styles);
    let d = folder(&with_option(&list, &texts));
    assert_eq!(refused(import_selection(d.path())), EssentialPart::RowTitle);
    let styles = format!(r#""text": [{none}, {none}, {}]"#, entry("t"));
    let list = song_list(&[&place], &[&place], 0, &styles);
    let d = folder(&with_option(&list, &texts));
    assert_eq!(refused(import_selection(d.path())), EssentialPart::RowTitle);
}

#[test]
fn the_selected_row_must_draw_after_folding() {
    let on = r#"{"x": 0, "y": 900, "w": 300, "h": 40}], "op": [901], "dummy": [0"#;
    let list = song_list(&[on], &[&at(0, 900, 300, 40)], 0, TITLE);
    let d = folder(&with_option(&list, TEXT_T));
    assert_eq!(
        refused(import_selection(d.path())),
        EssentialPart::SelectedRow
    );
    import_selection_with(d.path(), |c| c.options = vec![Some(901)]).unwrap();
}

#[test]
fn a_bar_cut_past_its_file_s_edge_repeats_its_edge() {
    let body = format!(
        r#""source": [{{"id": "s", "path": "s.png"}}, {{"id": "w", "path": "w.png"}}],
           "image": [{{"id": "wide", "src": "w", "w": 810, "h": 60}}],
           "imageset": [{{"id": "set", "images": ["wide"]}}], "text": [{TEXT_T}],
           {},
           "destination": [{{"id": "list", "dst": [{{"x": 0, "y": 0, "w": 0, "h": 0}}]}}]"#,
        song_list(&[&at(0, 500, 810, 60)], &[&at(0, 500, 810, 60)], 0, TITLE)
    );
    let d = folder(&body);
    common::png(d.path(), "w.png", 800, 300);
    let i = import_selection(d.path()).unwrap_or_else(|e| panic!("{e:?}"));
    assert!(
        !i.report
            .notes
            .iter()
            .any(|n| matches!(n.kind, NoteKind::Deviation(_))),
        "{:?}",
        i.report
    );
    common::png_with(d.path(), "w.png", 800, 300, |x, _| {
        if x >= 790 {
            [255, 0, 0, 255]
        } else {
            [0, 0, 255, 255]
        }
    });
    let mut s = Sel::new(i.skin);
    s.view(&view(vec![chart("a")], Some(0), None, None));
    let quads = s.frame(0);
    let rects: Vec<[f32; 4]> = quads.iter().map(|q| q.rect).collect();
    assert_eq!(rects, [[0.0, 520.0, 810.0, 60.0]]);
    let q = quads[0];
    let at = |fu| common::play::texel_at(&s.atlas, &q, fu, 0.5)[0];
    assert_eq!((at(0.5), at(0.995), at(791.0 / 810.0)), (0, 255, 255));
}

#[test]
fn a_play_table_sharing_the_list_s_id_is_not_looked_up() {
    let list = song_list(&[&at(0, 900, 300, 40)], &[&at(0, 900, 300, 40)], 0, TITLE);
    for play in [
        r#""hiddenCover": [{"id": "list", "src": "s"}]"#,
        r#""judge": [{"id": "list", "index": 0, "images": [], "numbers": []}]"#,
        r#""pmchara": [{"id": "list", "src": "s"}]"#,
        r#""note": {"id": "list"}"#,
    ] {
        let d = folder(&with_option(&format!("{list}, {play}"), TEXT_T));
        let i = import_selection(d.path()).unwrap_or_else(|e| panic!("{play}: {e:?}"));
        let mut s = Sel::new(i.skin);
        s.view(&view(vec![chart("a")], Some(0), None, None));
        assert!(!s.images(0).is_empty(), "{play}");
    }
}

#[test]
fn a_missing_bar_image_refuses_the_selected_row() {
    let d = folder(&minimal(""));
    std::fs::remove_file(d.path().join("s.png")).unwrap();
    match import_selection(d.path()) {
        Err(ImportError::Essential {
            part: EssentialPart::SelectedRow,
            why: Some(NoteKind::MissingAsset),
            at: Some(_),
        }) => {}
        other => panic!("{:?}", other.map(|i| i.report)),
    }
}

#[test]
fn a_skin_without_a_drawn_list_refuses() {
    let d = folder(&format!(r#""imageset": [{SET}], "text": [{TEXT_T}]"#));
    assert_eq!(refused(import_selection(d.path())), EssentialPart::SongList);
    let list = song_list(&[&at(0, 900, 300, 40)], &[&at(0, 900, 300, 40)], 0, TITLE);
    let d = folder(&format!(
        r#""imageset": [{SET}], "text": [{TEXT_T}], {list}"#
    ));
    assert_eq!(refused(import_selection(d.path())), EssentialPart::SongList);
    let list = song_list(&[&at(0, 900, 300, 40)], &[&at(0, 900, 300, 40)], 1, TITLE);
    let d = folder(&with_option(&list, TEXT_T));
    assert_eq!(
        refused(import_selection(d.path())),
        EssentialPart::SelectedRow
    );
}

#[test]
fn ratio_bars_draw_their_ratios() {
    let d = folder(&minimal(
        r#""graph": [{"id": "g", "src": "s", "x": 40, "y": 0, "w": 8, "h": 8, "type": 147, "angle": 0},
                     {"id": "gv", "src": "s", "x": 40, "y": 0, "w": 8, "h": 8, "type": 147},
                     {"id": "dist", "src": "s", "x": 40, "y": 0, "w": 8, "h": 8, "type": -1}],
           "slider": [{"id": "pos", "src": "s", "x": 40, "y": 0, "w": 8, "h": 8, "type": 1, "angle": 1, "range": 200},
                      {"id": "vol", "src": "s", "x": 40, "y": 0, "w": 8, "h": 8, "type": 17}],
           "destination": [{"id": "list", "dst": [{"x": 0, "y": 0, "w": 0, "h": 0}]},
               {"id": "g", "dst": [{"x": 0, "y": 0, "w": 90, "h": 10}]},
               {"id": "gv", "dst": [{"x": 300, "y": 0, "w": 10, "h": 90}]},
               {"id": "dist", "dst": [{"x": 0, "y": 0, "w": 90, "h": 10}]},
               {"id": "pos", "dst": [{"x": 0, "y": 100, "w": 10, "h": 10}]},
               {"id": "vol", "dst": [{"x": 0, "y": 200, "w": 10, "h": 10}]}]"#,
    ));
    let i = import_selection(d.path()).unwrap();
    assert!(!common::has(
        &i.report,
        NoteKind::Unavailable {
            kind: PropertyKind::Slider,
            id: 17
        }
    ));
    assert!(common::has(
        &i.report,
        NoteKind::UnsupportedProperty {
            kind: PropertyKind::Graph,
            id: Some(-1)
        }
    ));
    let mut s = Sel::new(i.skin);
    let mut row = chart("a");
    row.score = common::selection::best(50, 0, 1);
    let mut v = view(vec![row, chart("b"), chart("c")], Some(0), Some(150), None);
    v.position = ratio(1, 2);
    s.view(&v);
    let bars: Vec<[f32; 4]> = s
        .drawn(0)
        .into_iter()
        .filter(|(t, _)| t[1] < 8 && (40..48).contains(&t[0]))
        .map(|(_, r)| r)
        .collect();
    // 90 × 50/150 wide from the left; with no `angle` a graph is vertical
    // (`JsonSkin.java:236`), 90 × 50/150 high from the bottom; the slider
    // 200 × 1/2 to the right.
    assert_eq!(
        bars,
        [
            [0.0, 1070.0, 30.0, 10.0],
            [300.0, 1050.0, 10.0, 30.0],
            [100.0, 970.0, 10.0, 10.0]
        ]
    );
    let _ = BAR;
    let hit = s
        .skin
        .drag_at(&s.sel, [150.0, 975.0], [1_920, 1_080])
        .unwrap();
    assert_eq!(hit.source, skin_model::RatioSource::ListPosition);
    assert_eq!(4 * hit.value.numerator, 3 * hit.value.denominator);
}

#[test]
fn a_selection_slider_range_is_exact() {
    let body = minimal(
        r#""slider": [{"id": "across", "src": "s", "x": 40, "y": 0, "w": 8, "h": 8, "type": 1, "angle": 1, "range": 1},
                      {"id": "up", "src": "s", "x": 40, "y": 0, "w": 8, "h": 8, "type": 1, "angle": 0, "range": 1}],
           "destination": [{"id": "list", "dst": [{"x": 0, "y": 0, "w": 0, "h": 0}]},
               {"id": "across", "dst": [{"x": 0, "y": 100, "w": 10, "h": 10}]},
               {"id": "up", "dst": [{"x": 0, "y": 100, "w": 10, "h": 10}]}]"#,
    );
    let d = folder("");
    let json =
        common::selection::json(&body).replace(r#""w": 1920, "h": 1080"#, r#""w": 1280, "h": 720"#);
    common::write(d.path(), "s.json", json.as_bytes());
    let i = import_selection(d.path()).unwrap();
    let mut s = Sel::new(i.skin);
    let mut v = view(
        vec![chart("a"), chart("b"), chart("c")],
        Some(0),
        None,
        None,
    );
    v.position = ratio(1, 2);
    s.view(&v);
    let sliders: Vec<[f32; 4]> = s
        .drawn(0)
        .into_iter()
        .filter(|(t, _)| t[1] < 8 && (40..48).contains(&t[0]))
        .map(|(_, r)| r)
        .collect();
    assert_eq!(
        sliders,
        [[0.75, 915.0, 15.0, 15.0], [0.0, 914.25, 15.0, 15.0]]
    );
}

#[test]
fn a_missing_active_listoff_refuses() {
    let place = [at(0, 900, 300, 40), at(0, 800, 300, 40)];
    let list = song_list(&[&place[0], &place[1]], &[&place[0]], 0, TITLE);
    let d = folder(&with_option(&list, TEXT_T));
    assert_eq!(refused(import_selection(d.path())), EssentialPart::SongList);
    let list = song_list(&[&place[0], &place[1]], &[&place[0]], 1, TITLE);
    let d = folder(&with_option(&list, TEXT_T));
    let i = import_selection(d.path()).unwrap();
    assert!(common::has(
        &i.report,
        NoteKind::Ignored { field: "listoff" }
    ));
}

/// A placement's images run on the set's timing, as the source takes it
/// (`JsonSelectSkinObjectLoader.java:47-66`): the first loadable image's cycle
/// and the first timer given, here image 1's timer 11 for image 0's two frames.
// Source: SF-005
#[test]
fn placements_take_their_set_s_timing() {
    let images = r#""image": [
        {"id": "b0", "src": "s", "x": 0, "y": 0, "w": 8, "h": 8},
        {"id": "m0", "src": "s", "x": 0, "y": 16, "w": 16, "h": 8, "divx": 2, "cycle": 100},
        {"id": "m1", "src": "s", "x": 16, "y": 16, "w": 8, "h": 8, "timer": 11}]"#;
    let list = song_list(&[&at(0, 900, 300, 40)], &[&at(0, 900, 300, 40)], 0, TITLE);
    for first in [true, false] {
        let plain = r#"{"id": "m0", "dst": [{"x": 500, "y": 0, "w": 8, "h": 8}]}"#;
        let listed = r#"{"id": "list", "dst": [{"x": 0, "y": 0, "w": 0, "h": 0}]}"#;
        let dsts = if first {
            format!("{plain}, {listed}")
        } else {
            format!("{listed}, {plain}")
        };
        let body = format!(
            r#""imageset": [{{"id": "set", "images": ["m0", "m1"]}}], "text": [{TEXT_T}], {list},
               "destination": [{dsts}], {images}"#
        );
        let d = folder(&body);
        let mut s = Sel::of(d.path());
        s.view(&view(vec![chart("a")], Some(0), None, None));
        s.timers.change = Some(bms_model::TimeUs(125_000));
        let mut frames: Vec<(f32, [u8; 2])> =
            s.drawn(150).into_iter().map(|(t, r)| (r[0], t)).collect();
        frames.sort_by(|a, b| a.0.total_cmp(&b.0));
        assert_eq!(frames, [(0.0, [4, 20]), (500.0, [12, 20])], "{first}");
    }
}

/// A negative timer id is no timer (`TimerPropertyFactory.java:7-8`) and
/// a cycle of -1 none: the set's search passes both, so image 0's two
/// frames run on image 1's timer 11 and its 100 ms cycle.
#[test]
fn a_set_s_timing_passes_absent_timers_and_cycles() {
    let images = r#""image": [
        {"id": "m0", "src": "s", "x": 0, "y": 16, "w": 16, "h": 8, "divx": 2, "timer": -1, "cycle": -1},
        {"id": "m1", "src": "s", "x": 16, "y": 16, "w": 8, "h": 8, "timer": 11, "cycle": 100}]"#;
    let list = song_list(&[&at(0, 900, 300, 40)], &[&at(0, 900, 300, 40)], 0, TITLE);
    let body = format!(
        r#""imageset": [{{"id": "set", "images": ["m0", "m1"]}}], "text": [{TEXT_T}], {list},
           "destination": [{{"id": "list", "dst": [{{"x": 0, "y": 0, "w": 0, "h": 0}}]}}], {images}"#
    );
    let d = folder(&body);
    let mut s = Sel::of(d.path());
    s.view(&view(vec![chart("a")], Some(0), None, None));
    s.timers.change = Some(bms_model::TimeUs(125_000));
    assert_eq!(s.images(150), [[4, 20]]);
    assert_eq!(s.images(180), [[12, 20]]);
}

fn with_missing(more: &str) -> String {
    format!(
        r#""source": [{{"id": "s", "path": "s.png"}}, {{"id": "m", "path": "m.png"}},
                      {{"id": "c", "path": "c.png"}}],
           "image": [{IMAGES},
               {{"id": "x0", "src": "m", "x": 0, "y": 0, "w": 8, "h": 8}},
               {{"id": "x1", "src": "m", "x": 8, "y": 0, "w": 8, "h": 8}},
               {{"id": "x5", "src": "m", "x": 16, "y": 0, "w": 8, "h": 8}},
               {{"id": "c1", "src": "c", "x": 8, "y": 0, "w": 8, "h": 8}},
               {{"id": "ct", "src": "c", "x": 8, "y": 0, "w": 8, "h": 8, "timer": 21, "cycle": 100}}{more}]"#
    )
}

fn corrupt(root: &std::path::Path) {
    common::png_with(root, "c.png", 64, 64, |x, y| {
        [u8::try_from(x).unwrap(), u8::try_from(y).unwrap(), 0, 255]
    });
    let path = root.join("c.png");
    let bytes = std::fs::read(&path).unwrap();
    std::fs::write(&path, &bytes[..bytes.len() / 2]).unwrap();
}

fn odd_slot(slots: usize, center: usize, odd: usize, odd_set: &str) -> String {
    let arms: Vec<String> = (0..slots)
        .map(|k| {
            let set = if k == odd { "odd" } else { "set" };
            let y = 900 - 100 * i32::try_from(k).unwrap();
            format!(r#"{{"id": "{set}", "dst": [{}]}}"#, at(0, y, 300, 40))
        })
        .collect();
    let arms = arms.join(",");
    format!(
        r#""imageset": [{SET}, {{"id": "odd", "images": {odd_set}}}], "text": [{TEXT_T}],
           "songlist": {{"id": "list", "center": {center}, "liston": [{arms}], "listoff": [{arms}], {TITLE}}},
           "destination": [{{"id": "list", "dst": [{{"x": 0, "y": 0, "w": 0, "h": 0}}]}}]"#
    )
}

fn per_slot(s: &mut Sel, tops: &[f32]) -> Vec<usize> {
    let line = skin_model::TextImage::new(
        skin_model::FrameUv {
            uv: [0.0, 0.0, 0.5, 0.5],
            layer: 0,
        },
        [0.0, 0.0, 1.0, 1.0],
        1.0,
    );
    let texts = skin_model::TextTable::new(vec![None; s.skin.text_slots()]);
    let rows = skin_model::TextTable::new(vec![line; s.skin.song_list_slots()]);
    s.skin
        .attach_selection_text(&mut s.sel, texts, rows)
        .unwrap();
    let quads = s.frame(0);
    tops.iter()
        .map(|&top| {
            quads
                .iter()
                .filter(|q| (top..top + 40.0).contains(&q.rect[1]))
                .count()
        })
        .collect()
}

fn dropped(r: &skin_beatoraja::Report, kind: NoteKind) -> usize {
    r.notes
        .iter()
        .filter(|n| n.severity == Severity::Dropped && n.kind == kind)
        .count()
}

/// A non-center slot whose image 0's file is missing draws nothing, as
/// the source's (`select/BarRenderer.java:250-290`): the skin imports
/// with the hole noted, and the other slots, the center's included, draw
/// their bars and titles.
#[test]
fn a_missing_non_center_bar_image_hides_its_slot() {
    let body = format!(
        "{}, {}",
        with_missing(""),
        odd_slot(4, 1, 3, r#"["x0", "b1"]"#)
    );
    let d = folder(&body);
    let i = import_selection(d.path()).unwrap();
    assert_eq!(
        dropped(&i.report, NoteKind::MissingAsset),
        2,
        "{:?}",
        i.report
    );
    let mut s = Sel::new(i.skin);
    let rows = vec![chart("a"), chart("b"), chart("c"), chart("d")];
    s.view(&view(rows, Some(1), None, None));
    let bars: Vec<([u8; 2], f32)> = s.drawn(0).into_iter().map(|(t, r)| (t, r[1])).collect();
    assert_eq!(bars, [(B0, 140.0), (B0, 240.0), (B0, 340.0)]);
    assert_eq!(
        per_slot(&mut s, &[140.0, 240.0, 340.0, 440.0]),
        [2, 2, 2, 0]
    );
}

/// A row kind's image inside the set whose file is missing, or does not
/// decode, draws that row with its title and no bar, as the source's slot
/// image with no region (`SkinImage.java:133-139`,
/// `select/SkinBar.java:266-274`); a row kind's index (chart 0, folder 1,
/// "all charts" 5) past the set's end takes image 0, as the source's
/// (`SkinImage.java:133-135`), whatever image 1 is.
#[test]
fn a_missing_row_kind_image_draws_its_row_without_a_bar() {
    let place = [
        at(0, 900, 300, 40),
        at(0, 800, 300, 40),
        at(0, 700, 300, 40),
    ];
    let refs: Vec<&str> = place.iter().map(String::as_str).collect();
    let list = song_list(&refs, &refs, 1, TITLE);
    for (set, bars, holes, quads) in [
        (
            r#"["b0", "x1", "b0", "b0", "b0", "b5"]"#,
            vec![B0, B5],
            1,
            [2, 1, 2],
        ),
        (
            r#"["b0", "b1", "b0", "b0", "b0", "x5"]"#,
            vec![B0, B1],
            1,
            [2, 2, 1],
        ),
        (
            r#"["b0", "c1", "b0", "b0", "b0", "b5"]"#,
            vec![B0, B5],
            1,
            [2, 1, 2],
        ),
        (r#"["b0", "x1"]"#, vec![B0, B0], 1, [2, 1, 2]),
        (r#"["b0", "b1"]"#, vec![B0, B1, B0], 0, [2, 2, 2]),
        (r#"["b0"]"#, vec![B0, B0, B0], 0, [2, 2, 2]),
    ] {
        let body = format!(
            r#"{}, "imageset": [{{"id": "set", "images": {set}}}], "text": [{TEXT_T}], {list},
               "destination": [{{"id": "list", "dst": [{{"x": 0, "y": 0, "w": 0, "h": 0}}]}}]"#,
            with_missing("")
        );
        let d = folder(&body);
        corrupt(d.path());
        let i = import_selection(d.path()).unwrap();
        assert_eq!(
            dropped(&i.report, NoteKind::MissingAsset),
            6 * holes,
            "{set}"
        );
        let mut s = Sel::new(i.skin);
        s.view(&view(
            vec![chart("c"), folder_row("f", 3), all_row(9)],
            Some(1),
            None,
            None,
        ));
        assert_eq!(s.images(0), bars, "{set}");
        assert_eq!(per_slot(&mut s, &[140.0, 240.0, 340.0]), quads, "{set}");
    }
}

#[test]
fn a_set_s_timing_passes_images_that_do_not_load() {
    let list = song_list(&[&at(0, 900, 300, 40)], &[&at(0, 900, 300, 40)], 0, TITLE);
    let timed = r#",
        {"id": "a0", "src": "s", "x": 0, "y": 16, "w": 16, "h": 8, "divx": 2, "cycle": -1},
        {"id": "c0", "src": "s", "x": 0, "y": 16, "w": 16, "h": 8, "divx": 2, "cycle": 300},
        {"id": "t1", "src": "m", "x": 8, "y": 0, "w": 8, "h": 8, "timer": 21, "cycle": 100},
        {"id": "t5", "src": "s", "x": 16, "y": 16, "w": 8, "h": 8, "timer": 22, "cycle": 200},
        {"id": "cx", "src": "c", "x": -1, "y": 0, "w": 8, "h": 8, "timer": 21, "cycle": 100},
        {"id": "w0", "src": "w", "x": 0, "y": 0, "w": 8, "h": 1}"#;
    let skin = |set: &str| {
        format!(
            r#"{}, "imageset": [{{"id": "set", "images": {set}}}], "text": [{TEXT_T}], {list},
               "destination": [{{"id": "list", "dst": [{{"x": 0, "y": 0, "w": 0, "h": 0}}]}}]"#,
            with_missing(timed)
        )
    };
    let start = |s: &mut Sel| {
        s.timers.panels = [
            Some(bms_model::TimeUs(0)),
            Some(bms_model::TimeUs(1_000_000)),
            None,
        ];
    };
    let d = folder(&skin(r#"["a0", "t1", "a0", "a0", "a0", "t5"]"#));
    let mut s = Sel::of(d.path());
    start(&mut s);
    s.view(&view(vec![chart("a")], Some(0), None, None));
    assert_eq!(s.images(1_050), [[4, 20]]);
    assert_eq!(s.images(1_120), [[12, 20]]);
    for two in ["ct", "cx"] {
        let d = folder(&skin(&format!(
            r#"["a0", "a0", "{two}", "a0", "a0", "t5"]"#
        )));
        corrupt(d.path());
        let mut s = Sel::of(d.path());
        start(&mut s);
        s.view(&view(vec![chart("a")], Some(0), None, None));
        assert_eq!(s.images(1_050), [[4, 20]], "{two}");
        assert_eq!(s.images(1_120), [[12, 20]], "{two}");
    }
    let d = folder(&skin(r#"["c0", "a0", "a0", "a0", "a0", "t5"]"#));
    let mut s = Sel::of(d.path());
    start(&mut s);
    s.view(&view(vec![chart("a")], Some(0), None, None));
    assert_eq!(s.images(1_100), [[4, 20]]);
    assert_eq!(s.images(1_200), [[12, 20]]);
    for (odd, part) in [
        (0, EssentialPart::SelectedRow),
        (1, EssentialPart::SongList),
    ] {
        let body = format!(
            "{}, {}",
            with_missing(timed),
            odd_slot(2, 0, odd, r#"["w0"]"#)
        )
        .replacen(
            r#"{"id": "m", "path": "m.png"}"#,
            r#"{"id": "m", "path": "m.png"}, {"id": "w", "path": "w.png"}"#,
            1,
        );
        let d = folder(&body);
        common::png(d.path(), "w.png", 1_100_000, 1);
        match import_selection(d.path()) {
            Err(ImportError::Essential {
                part: p,
                why: Some(NoteKind::OverCap { .. }),
                ..
            }) => assert_eq!(p, part),
            other => panic!("{:?}", other.map(|i| i.report)),
        }
    }
}
