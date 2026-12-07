//! The result importer (docs/stage3.md §3, Result; S10-09g): a result
//! skin's ids through the result profile, JSON and Lua alike, into
//! `build_result` frames under shown, hidden and unavailable values (C15);
//! its essential parts (C16); and the values a Lua skin reads while it
//! loads (C17).

mod common;

use bms_model::TimeUs;
use common::result::{
    Res, best, facts, folder, import_result, lua_outcome, lua_result, ready, sheet, unavailable,
};
use common::selection::{B0, B1, BAR, DIGITS, DOT, LABEL as LAB, LAMP, lua_images};
use skin_beatoraja::{
    Cancel, Config, EssentialPart, Fact, FactId, FactRead, FactValue, ImportError, ImportFacts,
    JudgeClass, LuaOutcome, LuaWhy, NoteKind, Object, Report, Severity, read_lua_header,
};
use skin_model::{
    BestView, MAX_RESULT_OUTRO, ResultFields, ResultNumber, ResultTiming, ResultView, ScreenKind,
};

/// The top of a quad drawn from a source rect at `y` of height `h`.
fn top(y: f32, h: f32) -> f32 {
    1_080.0 - y - h
}

/// The digit rows' tops.
const EX: f32 = 1_080.0 - 100.0 - 8.0;
const EX3: f32 = 1_080.0 - 150.0 - 8.0;
const BPD: f32 = 1_080.0 - 200.0 - 8.0;
const LV: f32 = 1_080.0 - 250.0 - 8.0;
const NR: f32 = 1_080.0 - 260.0 - 8.0;
const MN: f32 = 1_080.0 - 270.0 - 8.0;

/// The image set of the clear type: entry `k` is the clear type `k`'s.
const CLEAR_SET: &str = r#"["b0", "b1", "b5", "lamp", "lab", "bar"]"#;

/// The JSON skin: numbers by id (71, 178, 96, 154) and by name (`score3`,
/// 171), an image under option 90, one under `draw` by name
/// (`update_score`, 330), an image set by image index 370 and one by 451,
/// images on the fade-out and the IR timer, and a gauge graph.
fn json_body() -> String {
    format!(
        r#""imageset": [{{"id": "clr", "ref": 370, "images": {CLEAR_SET}}},
                        {{"id": "lane", "ref": 451, "images": ["b0", "b1"]}}],
           "value": [{{"id": "ex", {DIGITS}, "digit": 4, "ref": 71}},
                     {{"id": "ex3", {DIGITS}, "digit": 4, "value": "score3"}},
                     {{"id": "bpd", {DIGITS}, "digit": 4, "ref": 178}},
                     {{"id": "lv", {DIGITS}, "digit": 2, "ref": 96}},
                     {{"id": "nr", {DIGITS}, "digit": 4, "ref": 154}},
                     {{"id": "mn", {DIGITS}, "digit": 3, "ref": 374}}],
           "gaugegraph": [{{"id": "gg"}}],
           "destination": [
               {{"id": "ex", "dst": [{{"x": 0, "y": 100, "w": 4, "h": 8}}]}},
               {{"id": "ex3", "dst": [{{"x": 0, "y": 150, "w": 4, "h": 8}}]}},
               {{"id": "bpd", "dst": [{{"x": 0, "y": 200, "w": 4, "h": 8}}]}},
               {{"id": "lv", "dst": [{{"x": 0, "y": 250, "w": 4, "h": 8}}]}},
               {{"id": "nr", "dst": [{{"x": 0, "y": 260, "w": 4, "h": 8}}]}},
               {{"id": "mn", "dst": [{{"x": 0, "y": 270, "w": 4, "h": 8}}]}},
               {{"id": "dot", "op": [90], "dst": [{{"x": 0, "y": 300, "w": 8, "h": 8}}]}},
               {{"id": "lab", "draw": "update_score", "dst": [{{"x": 0, "y": 400, "w": 8, "h": 8}}]}},
               {{"id": "clr", "dst": [{{"x": 0, "y": 500, "w": 8, "h": 8}}]}},
               {{"id": "lane", "dst": [{{"x": 0, "y": 550, "w": 8, "h": 8}}]}},
               {{"id": "bar", "timer": 2, "dst": [{{"x": 0, "y": 700, "w": 8, "h": 8}}]}},
               {{"id": "lamp", "timer": 173, "dst": [{{"x": 0, "y": 750, "w": 8, "h": 8}}]}},
               {{"id": "gg", "dst": [{{"x": 0, "y": 800, "w": 8, "h": 8}}]}}]"#
    )
}

/// A Lua result skin: `pre` statements after the images, then `values`,
/// `sets` and `dsts` as the tables' entries.
fn lua_skin(pre: &str, values: &str, sets: &str, dsts: &str) -> String {
    format!(
        "local skin = {{ type = 7, name = \"t\", w = 1920, h = 1080 }}\n\
         if not skin_config then return skin end\n\
         local ms = require(\"main_state\")\n\
         skin.source = {{ {{ id = \"s\", path = \"s.png\" }} }}\n\
         skin.font = {{ {{ id = \"f\", path = \"f.ttf\" }} }}\n\
         skin.image = {{ {images} }}\n\
         {pre}\n\
         skin.imageset = {{ {sets} }}\n\
         skin.value = {{ {values} }}\n\
         skin.gaugegraph = {{ {{ id = \"gg\" }} }}\n\
         skin.destination = {{ {dsts} }}\n\
         return skin\n",
        images = lua_images()
    )
}

/// A digit strip value of `digit` cells and `more` fields.
fn lua_value(id: &str, digit: u32, more: &str) -> String {
    format!(
        "{{ id = \"{id}\", src = \"s\", x = 0, y = 32, w = 40, h = 8, divx = 10, \
         digit = {digit}, {more} }}"
    )
}

/// A destination of `id` at `y` with `more` fields.
fn lua_dst(id: &str, y: i32, w: i32, more: &str) -> String {
    format!("{{ id = \"{id}\", {more} dst = {{ {{ x = 0, y = {y}, w = {w}, h = 8 }} }} }}")
}

/// The Lua skin of [`json_body`]'s elements, each id read through
/// `main_state` where JSON reads it by id, by name where JSON does; and a
/// `draw` `number(178) ~= 0` at y 600, which JSON cannot write.
fn lua_entry() -> String {
    let values = [
        lua_value("ex", 4, "value = function() return ms.number(71) end"),
        lua_value("ex3", 4, "value = \"score3\""),
        lua_value("bpd", 4, "value = function() return ms.number(178) end"),
        lua_value("lv", 2, "value = function() return ms.number(96) end"),
        lua_value("nr", 4, "ref = 154"),
        lua_value("mn", 3, "value = function() return ms.number(374) end"),
    ]
    .join(", ");
    let sets = "{ id = \"clr\", value = function() return ms.event_index(370) end, \
                images = { \"b0\", \"b1\", \"b5\", \"lamp\", \"lab\", \"bar\" } }, \
                { id = \"lane\", ref = 451, images = { \"b0\", \"b1\" } }";
    let dsts = [
        lua_dst("ex", 100, 4, ""),
        lua_dst("ex3", 150, 4, ""),
        lua_dst("bpd", 200, 4, ""),
        lua_dst("lv", 250, 4, ""),
        lua_dst("nr", 260, 4, ""),
        lua_dst("mn", 270, 4, ""),
        lua_dst(
            "dot",
            300,
            8,
            "op = { function() return ms.option(90) end },",
        ),
        lua_dst(
            "lab",
            400,
            8,
            "draw = function() return ms.option(330) end,",
        ),
        lua_dst("clr", 500, 8, ""),
        lua_dst("lane", 550, 8, ""),
        lua_dst(
            "b1",
            600,
            8,
            "draw = function() return ms.number(178) ~= 0 end,",
        ),
        lua_dst("bar", 700, 8, "timer = 2,"),
        lua_dst("lamp", 750, 8, "timer = 173,"),
        lua_dst("gg", 800, 8, ""),
    ]
    .join(", ");
    lua_skin("", &values, sets, &dsts)
}

/// The Lua-only element's top: [`lua_entry`]'s `draw` at y 600.
const DIFF: f32 = 1_080.0 - 600.0 - 8.0;

/// The views of C14 through the importer: ready, then the best's BP
/// hidden, then the best unavailable, then no result, then ready again.
fn views() -> Vec<ResultView> {
    let shown = ready(1_000, true, best(ResultNumber::Shown(-3)));
    vec![
        shown.clone(),
        ready(1_000, true, best(ResultNumber::Hidden)),
        ready(1_000, false, BestView::Unavailable),
        unavailable(),
        shown,
    ]
}

/// The dropped and ignored notes of a report, by kind.
fn notes(r: &Report) -> Vec<(Severity, NoteKind)> {
    let mut n: Vec<_> = r
        .notes
        .iter()
        .filter(|n| matches!(n.severity, Severity::Dropped | Severity::Ignored))
        .map(|n| (n.severity, n.kind))
        .collect();
    n.sort_by_key(|n| format!("{n:?}"));
    n
}

/// C15: a JSON `ref` or name and a Lua read of the same id draw the same
/// frame under every view state, and each value follows its state: shown,
/// hidden (a number draws nothing, an expression reads `i32::MIN`) and
/// unavailable (nothing drawn under its validity); the chart's fields stay
/// with no result; the lane index is 0; the fade-out timer runs and the
/// IR's never does; the gauge graph is kept on both paths, with no note,
/// and draws a gauge history.
#[test]
fn json_and_lua_draw_the_same_result_frames() {
    let j = folder(&json_body());
    let json = import_result(j.path()).unwrap_or_else(|e| panic!("{e:?}"));
    let l = sheet();
    common::write(l.path(), "s.luaskin", lua_entry().as_bytes());
    let lua = lua_result(l.path(), &ImportFacts::unavailable(ScreenKind::Result)).unwrap();
    assert_eq!(notes(&json.report), notes(&lua.imported.report));
    let graph = NoteKind::Unsupported {
        object: Object::GaugeGraph,
    };
    assert!(!notes(&json.report).contains(&(Severity::Dropped, graph)));
    let mut a = Res::new(json.skin);
    let mut b = Res::new(lua.imported.skin);
    let lua_only = |q: &skin_model::Quad| q.rect[1] != DIFF;
    for (i, v) in views().iter().enumerate() {
        a.view(v);
        b.view(v);
        let ours: Vec<_> = b.frame(0).into_iter().filter(lua_only).collect();
        assert_eq!(a.frame(0), ours, "view {i}");
    }
    // The gauge graph is drawn on both paths: with a gauge history, its
    // back above the border spans its 8-wide rect from the top (y 272).
    let mut with_gauge = views()[0].clone();
    let flat = skin_model::GaugeColumn {
        low: rules::GaugeValue(50 * rules::GaugeValue::PERCENT),
        high: rules::GaugeValue(50 * rules::GaugeValue::PERCENT),
        last: rules::GaugeValue(50 * rules::GaugeValue::PERCENT),
    };
    with_gauge.gauge = Some(Box::new(skin_model::GaugeHistory {
        columns: [flat; skin_model::GRAPH_COLUMNS],
        max: rules::GaugeValue(100 * rules::GaugeValue::PERCENT),
        border: rules::GaugeValue(80 * rules::GaugeValue::PERCENT),
        look: skin_model::GaugeLook::Normal,
        reached: 288,
        no_input_from: None,
    }));
    for r in [&mut a, &mut b] {
        r.view(&with_gauge);
        let gauge = r
            .frame(2_000)
            .into_iter()
            .filter(|q| q.rect[0] == 0.0 && q.rect[1] == 272.0 && q.rect[2] == 8.0)
            .count();
        assert!(gauge > 0, "the gauge graph draws");
    }
    let mut frame = |v: &ResultView| {
        a.view(v);
        b.view(v);
        (
            [EX, EX3, BPD, LV, NR, MN].map(|t| a.digits(0, t)),
            [300.0, 400.0, 500.0, 550.0].map(|y| a.at(0, top(y, 8.0))),
            !b.at(0, DIFF).is_empty(),
        )
    };
    let [v1, v2, v3, v4, v5] = <[ResultView; 5]>::try_from(views()).unwrap();
    // Ready: EX 1000 by id and name, BP difference −3, level 12, 17 to the
    // next grade, the mean −1.49 ms in whole ms truncated toward 0 (its
    // magnitude 1); cleared, the score updated, NORMAL's clear type (5)
    // and lane index 0; `number(178) ~= 0` holds.
    let s = |d: &str| d.to_owned();
    let ready_frame = (
        [s("1000"), s("1000"), s("3"), s("12"), s("17"), s("1")],
        [vec![DOT], vec![LAB], vec![BAR], vec![B0]],
        true,
    );
    assert_eq!(frame(&v1), ready_frame);
    // Hidden: the number draws nothing; the Lua `draw` reads `i32::MIN`,
    // which is not 0, so it draws.
    assert_eq!(
        frame(&v2),
        (
            [s("1000"), s("1000"), s(""), s("12"), s("17"), s("1")],
            [vec![DOT], vec![LAB], vec![BAR], vec![B0]],
            true,
        )
    );
    // The best unavailable: the BP difference, the update mark and the
    // `draw` under its validity draw nothing; failed, FAILED's clear type.
    assert_eq!(
        frame(&v3),
        (
            [s("1000"), s("1000"), s(""), s("12"), s("17"), s("1")],
            [vec![], vec![], vec![B1], vec![B0]],
            false,
        )
    );
    // No result: the chart's level alone, and the constant lane index.
    assert_eq!(
        frame(&v4),
        (
            [s(""), s(""), s(""), s("12"), s(""), s("")],
            [vec![], vec![], vec![], vec![B0]],
            false,
        )
    );
    assert_eq!(frame(&v5), ready_frame);
    // The fade-out timer (2) runs its element; the IR's (173) never.
    assert!(a.at(0, top(700.0, 8.0)).is_empty());
    a.timers.fadeout = Some(bms_model::TimeUs(0));
    assert_eq!(a.at(0, top(700.0, 8.0)), [BAR]);
    assert!(a.at(0, top(750.0, 8.0)).is_empty());
    assert!(!a.drawn(0).iter().any(|(t, _)| *t == LAMP));
}

/// A result skin of `values`, `sets` and `dsts` (JSON members), imported.
fn essential(values: &str, sets: &str, dsts: &str) -> Result<Report, ImportError> {
    let d = folder(&format!(
        r#""imageset": [{sets}], "value": [{values}], "destination": [{dsts}]"#
    ));
    import_result(d.path()).map(|i| i.report)
}

fn value(id: &str, field: &str) -> String {
    format!(r#"{{"id": "{id}", {DIGITS}, "digit": 4, {field}}}"#)
}

fn dst(id: &str, more: &str) -> String {
    format!(r#"{{"id": "{id}", {more} "dst": [{{"x": 0, "y": 0, "w": 8, "h": 8}}]}}"#)
}

#[track_caller]
fn refused(r: Result<Report, ImportError>) -> (EssentialPart, Option<NoteKind>) {
    match r {
        Err(ImportError::Essential { part, why, .. }) => (part, why),
        other => panic!("{other:?}"),
    }
}

/// C16: a result skin needs a retained EX number (71 or 171) and a status
/// element (option 90 or 91 in its visibility, or image index or number
/// 370), judged after folding; an essential element that cannot be
/// reproduced refuses, any other is dropped with a note.
#[test]
fn a_result_skin_needs_its_score_and_status() {
    let ex = value("ex", r#""ref": 71"#);
    let ex3 = value("ex3", r#""value": "score3""#);
    let clear = value("clear", r#""ref": 370"#);
    let set = format!(r#"{{"id": "clr", "ref": 370, "images": {CLEAR_SET}}}"#);
    // Each way of showing each part imports.
    for (values, sets, dsts) in [
        (
            ex.clone(),
            "",
            dst("ex", "") + "," + &dst("dot", r#""op": [90],"#),
        ),
        (
            ex3.clone(),
            "",
            dst("ex3", "") + "," + &dst("dot", r#""op": [-91],"#),
        ),
        (
            ex.clone() + "," + &clear,
            "",
            dst("ex", "") + "," + &dst("clear", ""),
        ),
        (ex.clone(), &*set, dst("ex", "") + "," + &dst("clr", "")),
        (
            ex.clone(),
            "",
            dst("ex", "") + "," + &dst("dot", r#""draw": "result_clear","#),
        ),
    ] {
        essential(&values, sets, &dsts).unwrap_or_else(|e| panic!("{dsts}: {e:?}"));
    }
    // Missing, or folded away (160 is always true on a 7-key result).
    let status = dst("dot", r#""op": [90],"#);
    for (values, dsts, part) in [
        (ex.clone(), dst("ex", ""), EssentialPart::ResultStatus),
        (String::new(), status.clone(), EssentialPart::ResultScore),
        (
            ex.clone(),
            dst("ex", r#""op": [-160],"#) + "," + &status,
            EssentialPart::ResultScore,
        ),
        (
            ex.clone(),
            dst("ex", "") + "," + &dst("dot", r#""op": [90, -160],"#),
            EssentialPart::ResultStatus,
        ),
    ] {
        assert_eq!(
            refused(essential(&values, "", &dsts)),
            (part, None),
            "{dsts}"
        );
    }
    // An essential element that cannot be reproduced (blend 9) refuses;
    // another is dropped with a note.
    let blend = r#""blend": 9,"#;
    for (values, dsts, part) in [
        (
            ex.clone(),
            dst("ex", blend) + "," + &status,
            EssentialPart::ResultScore,
        ),
        (
            ex.clone() + "," + &clear,
            dst("ex", "") + "," + &dst("clear", blend),
            EssentialPart::ResultStatus,
        ),
    ] {
        assert_eq!(
            refused(essential(&values, "", &dsts)),
            (part, Some(NoteKind::Blend(9))),
            "{dsts}"
        );
    }
    let bp = value("bp", r#""ref": 76"#);
    let r = essential(
        &(ex + "," + &bp),
        "",
        &(dst("ex", "") + "," + &status + "," + &dst("bp", blend)),
    )
    .unwrap();
    assert!(
        r.notes
            .iter()
            .any(|n| n.severity == Severity::Dropped && n.kind == NoteKind::Blend(9))
    );
}

/// C16: an image group (`len` above 1) by image index 370 is the clear
/// status, the only one beside an EX number, JSON and Lua alike (the Lua as
/// the source's bundled result skin writes it, a numeric id in
/// `skin.image`).
#[test]
fn a_grouped_clear_image_is_the_status() {
    let group = r#"{"id": "grp", "src": "s", "x": 0, "y": 64, "w": 16, "h": 8, "divx": 2,
                    "len": 2, "ref": 370}"#;
    let d = sheet();
    let body = format!(
        r#"{{"type": 7, "w": 1920, "h": 1080,
            "source": [{{"id": "s", "path": "s.png"}}],
            "font": [{{"id": "f", "path": "f.ttf"}}],
            "image": [{group}],
            "value": [{ex}],
            "destination": [{dex}, {dgrp}]}}"#,
        ex = value("ex", r#""ref": 71"#),
        dex = dst("ex", ""),
        dgrp = dst("grp", ""),
    );
    common::write(d.path(), "s.json", body.as_bytes());
    import_result(d.path()).unwrap_or_else(|e| panic!("{e:?}"));
    let pre = "skin.image[#skin.image + 1] = { id = 100, src = \"s\", x = 0, y = 64, \
               w = 16, h = 8, divx = 2, len = 2, ref = 370 }";
    let ex = lua_value("ex", 4, "ref = 71");
    let dsts =
        lua_dst("ex", 100, 4, "") + ", { id = 100, dst = { { x = 0, y = 300, w = 8, h = 8 } } }";
    let l = sheet();
    common::write(
        l.path(),
        "s.luaskin",
        lua_skin(pre, &ex, "", &dsts).as_bytes(),
    );
    lua_result(l.path(), &ImportFacts::unavailable(ScreenKind::Result))
        .unwrap_or_else(|e| panic!("{e:?}"));
}

/// D7: a negated result option holds only while its value is available,
/// its validity joined outside the negation, JSON (`op` -90, -330, -300)
/// and Lua (`not ms.option(..)` in a `draw` callback) alike: on a view
/// without the result, or without the best, nothing under it draws.
#[test]
fn a_negated_result_option_needs_its_value() {
    let ex = value("ex", r#""ref": 71"#);
    let at = |id: &str, y: i32, more: &str| {
        format!(r#"{{"id": "{id}", {more} "dst": [{{"x": 0, "y": {y}, "w": 8, "h": 8}}]}}"#)
    };
    let dsts = [
        dst("ex", ""),
        at("dot", 300, r#""op": [90],"#),
        at("lab", 400, r#""op": [-90],"#),
        at("bar", 500, r#""op": [-330],"#),
        at("b5", 600, r#""op": [-300],"#),
    ]
    .join(",");
    let j = folder(&format!(r#""value": [{ex}], "destination": [{dsts}]"#));
    let json = import_result(j.path()).unwrap_or_else(|e| panic!("{e:?}"));
    let draw = |id: &str, y: i32, cond: &str| {
        lua_dst(id, y, 8, &format!("draw = function() return {cond} end,"))
    };
    let lua_dsts = [
        lua_dst("ex", 100, 4, ""),
        draw("dot", 300, "ms.option(90)"),
        draw("lab", 400, "not ms.option(90)"),
        draw("bar", 500, "not ms.option(330)"),
        draw("b5", 600, "not ms.option(300)"),
    ]
    .join(", ");
    let l = sheet();
    common::write(
        l.path(),
        "s.luaskin",
        lua_skin("", &lua_value("ex", 4, "ref = 71"), "", &lua_dsts).as_bytes(),
    );
    let lua = lua_result(l.path(), &ImportFacts::unavailable(ScreenKind::Result))
        .unwrap_or_else(|e| panic!("{e:?}"));
    for skin in [json.skin, lua.imported.skin] {
        let mut r = Res::new(skin);
        let mut shown = |v: &ResultView| {
            r.view(v);
            [300.0, 400.0, 500.0, 600.0].map(|y| !r.at(0, top(y, 8.0)).is_empty())
        };
        // Cleared, the score updated, AA (not AAA): 90 and !300 hold.
        let cleared = ready(1_000, true, best(ResultNumber::Shown(-3)));
        assert_eq!(shown(&cleared), [true, false, false, true]);
        // Failed with no best: !90 and !300; !330 needs the best.
        let failed = ready(1_000, false, BestView::Unavailable);
        assert_eq!(shown(&failed), [false, true, false, true]);
        // No result: nothing under a result option draws.
        assert_eq!(shown(&unavailable()), [false; 4]);
    }
}

/// The judgment class options on a result skin: JSON `op` 181, -181 and
/// 180, and Lua `draw` callbacks the import lowers reading
/// `ms.option(181)`, `not ms.option(181)` and `ms.option(180)`, keep their
/// images, drawn by the attempt's chart's class as play's are, on a ready
/// view and an unavailable one alike; 180 needs a known class.
#[test]
fn the_judgment_class_options_read_the_attempts_chart() {
    let ex = value("ex", r#""ref": 71"#);
    let at = |id: &str, y: i32, more: &str| {
        format!(r#"{{"id": "{id}", {more} "dst": [{{"x": 0, "y": {y}, "w": 8, "h": 8}}]}}"#)
    };
    let dsts = [
        dst("ex", ""),
        at("dot", 200, r#""op": [90],"#),
        at("lab", 300, r#""op": [181],"#),
        at("bar", 400, r#""op": [-181],"#),
        at("b5", 500, r#""op": [180],"#),
    ]
    .join(",");
    let j = folder(&format!(r#""value": [{ex}], "destination": [{dsts}]"#));
    let json = import_result(j.path()).unwrap_or_else(|e| panic!("{e:?}"));
    let draw = |id: &str, y: i32, cond: &str| {
        lua_dst(id, y, 8, &format!("draw = function() return {cond} end,"))
    };
    let lua_dsts = [
        lua_dst("ex", 100, 4, ""),
        draw("dot", 200, "ms.option(90)"),
        draw("lab", 300, "ms.option(181)"),
        draw("bar", 400, "not ms.option(181)"),
        draw("b5", 500, "ms.option(180)"),
    ]
    .join(", ");
    let l = sheet();
    common::write(
        l.path(),
        "s.luaskin",
        lua_skin("", &lua_value("ex", 4, "ref = 71"), "", &lua_dsts).as_bytes(),
    );
    let lua = lua_result(l.path(), &ImportFacts::unavailable(ScreenKind::Result))
        .unwrap_or_else(|e| panic!("{e:?}"));
    for skin in [json.skin, lua.imported.skin] {
        let mut r = Res::new(skin);
        let mut shown = |mut v: ResultView, class: Option<u8>| {
            v.chart.judge_class = class;
            r.view(&v);
            [300.0, 400.0, 500.0].map(|y| !r.at(0, top(y, 8.0)).is_empty())
        };
        let ready = || ready(1_000, true, BestView::Unavailable);
        assert_eq!(shown(ready(), Some(1)), [true, false, false]);
        assert_eq!(shown(ready(), Some(3)), [false, true, false]);
        assert_eq!(shown(ready(), Some(0)), [false, true, true]);
        assert_eq!(shown(ready(), None), [false, true, false]);
        assert_eq!(shown(unavailable(), Some(1)), [true, false, false]);
        assert_eq!(shown(unavailable(), Some(0)), [false, true, true]);
    }
}

/// C16: only a number shows the EX score; an image set choosing by 71 or
/// 171, by `value` or a Lua callback, beside a status and no EX number, is
/// refused for the missing score.
#[test]
fn an_image_set_is_not_the_score() {
    let status = dst("dot", r#""op": [90],"#);
    for set in [
        r#"{"id": "s", "value": 71, "images": ["b0", "b1"]}"#,
        r#"{"id": "s", "value": 171, "images": ["b0", "b1"]}"#,
    ] {
        assert_eq!(
            refused(essential("", set, &(dst("s", "") + "," + &status))),
            (EssentialPart::ResultScore, None),
            "{set}"
        );
    }
    let sets = "{ id = \"s\", value = function() return ms.number(71) end, \
                images = { \"b0\", \"b1\" } }";
    let dsts = lua_dst("s", 100, 8, "") + ", " + &lua_dst("dot", 300, 8, "op = { 90 },");
    let d = sheet();
    common::write(
        d.path(),
        "s.luaskin",
        lua_skin("", "", sets, &dsts).as_bytes(),
    );
    match lua_outcome(d.path(), &ImportFacts::unavailable(ScreenKind::Result)) {
        Err(ImportError::Essential { part, .. }) => assert_eq!(part, EssentialPart::ResultScore),
        other => panic!("{other:?}"),
    }
}

/// C16 and C15: a set whose `value` overrides `ref` 370 chooses by its
/// value, so it is not the status, in JSON and in Lua alike: with an EX
/// number and no other status, both refuse for the status.
#[test]
fn an_overridden_clear_ref_is_not_the_status() {
    let ex = value("ex", r#""ref": 71"#);
    let set = r#"{"id": "s", "ref": 370, "value": 71, "images": ["b0", "b1"]}"#;
    assert_eq!(
        refused(essential(&ex, set, &(dst("ex", "") + "," + &dst("s", "")))),
        (EssentialPart::ResultStatus, None)
    );
    let ex = lua_value("ex", 4, "ref = 71");
    let sets = "{ id = \"s\", ref = 370, value = function() return ms.number(71) end, \
                images = { \"b0\", \"b1\" } }";
    let dsts = lua_dst("ex", 100, 4, "") + ", " + &lua_dst("s", 300, 8, "");
    let d = sheet();
    common::write(
        d.path(),
        "s.luaskin",
        lua_skin("", &ex, sets, &dsts).as_bytes(),
    );
    match lua_outcome(d.path(), &ImportFacts::unavailable(ScreenKind::Result)) {
        Err(ImportError::Essential { part, .. }) => assert_eq!(part, EssentialPart::ResultStatus),
        other => panic!("{other:?}"),
    }
}

/// C16: an element that only reads option 90 in its visibility is status
/// when retained, but dropped with a note when it cannot be reproduced
/// (blend 9): the import refuses only when no status remains. An element
/// showing 370 that cannot be reproduced refuses.
#[test]
fn a_status_condition_alone_drops_when_not_reproduced() {
    let ex = value("ex", r#""ref": 71"#);
    let blended = dst("lab", r#""op": [90], "blend": 9,"#);
    let status = dst("dot", r#""op": [91],"#);
    let r = essential(&ex, "", &(dst("ex", "") + "," + &status + "," + &blended))
        .unwrap_or_else(|e| panic!("{e:?}"));
    assert!(
        r.notes
            .iter()
            .any(|n| n.severity == Severity::Dropped && n.kind == NoteKind::Blend(9))
    );
    assert_eq!(
        refused(essential(&ex, "", &(dst("ex", "") + "," + &blended))),
        (EssentialPart::ResultStatus, None)
    );
    let set = format!(r#"{{"id": "clr", "ref": 370, "images": {CLEAR_SET}}}"#);
    assert_eq!(
        refused(essential(
            &ex,
            &set,
            &(dst("ex", "") + "," + &status + "," + &dst("clr", r#""blend": 9,"#))
        )),
        (EssentialPart::ResultStatus, Some(NoteKind::Blend(9)))
    );
}

/// C16 on the Lua path: an EX score read by a callback and a status read
/// by a `draw` callback are the parts; without the score it refuses.
#[test]
fn a_lua_result_skin_needs_its_score_and_status() {
    let ex = lua_value("ex", 4, "value = function() return ms.number(71) end");
    let status = lua_dst("dot", 300, 8, "draw = function() return ms.option(91) end,");
    let d = sheet();
    let facts = ImportFacts::unavailable(ScreenKind::Result);
    common::write(
        d.path(),
        "s.luaskin",
        lua_skin("", &ex, "", &(lua_dst("ex", 100, 4, "") + ", " + &status)).as_bytes(),
    );
    lua_result(d.path(), &facts).unwrap();
    common::write(
        d.path(),
        "s.luaskin",
        lua_skin("", &ex, "", &status).as_bytes(),
    );
    match lua_outcome(d.path(), &facts) {
        Err(ImportError::Essential { part, .. }) => assert_eq!(part, EssentialPart::ResultScore),
        other => panic!("{other:?}"),
    }
}

/// The Lua skin of C17: it reads options 50 and 51, number 154 and number
/// 178 while it loads, placing its status image at x 10 when offline, then
/// 100 further when the BP difference is 0 and 200 further otherwise.
fn load_time() -> String {
    let pre = "local x = 0\n\
               if ms.option(50) and not ms.option(51) then x = 10 end\n\
               local nr = ms.number(154)\n\
               if ms.number(178) == 0 then x = x + 100 else x = x + 200 end";
    let ex = lua_value("ex", 4, "ref = 71");
    let dsts = lua_dst("ex", 100, 4, "")
        + ", { id = \"dot\", op = { 90 }, dst = { { x = x, y = 300, w = 8, h = 8 } } }";
    lua_skin(pre, &ex, "", &dsts)
}

/// Where the status image is drawn for `view`: its left edge.
fn status_x(i: skin_beatoraja::LuaImported, view: &ResultView) -> f32 {
    let mut r = Res::new(i.imported.skin);
    r.view(view);
    let quads = r.frame(0);
    let q: Vec<_> = quads
        .iter()
        .filter(|q| q.rect[1] == top(300.0, 8.0))
        .collect();
    assert_eq!(q.len(), 1, "{q:?}");
    q[0].rect[0]
}

/// D12: the play level (96) a result skin reads while it loads is the
/// one its frames read, the view's chart level, on a view with a result
/// and on one without.
#[test]
fn the_load_time_level_is_the_frames() {
    let pre = "local lv = ms.number(96)";
    let values = lua_value("ex", 4, "ref = 71")
        + ", "
        + &lua_value("lv", 2, "value = function() return ms.number(96) end");
    let dsts = lua_dst("ex", 100, 4, "")
        + ", "
        + &lua_dst("lv", 250, 4, "")
        + ", { id = \"dot\", op = { 90 }, dst = { { x = lv, y = 300, w = 8, h = 8 } } }";
    let d = sheet();
    common::write(
        d.path(),
        "s.luaskin",
        lua_skin(pre, &values, "", &dsts).as_bytes(),
    );
    let level = FactRead {
        fact: FactId::ResultNumber(96),
        value: FactValue::Int(12),
    };
    let v = ready(1_000, true, best(ResultNumber::Shown(-3)));
    let i = lua_result(d.path(), &facts(Some(&v))).unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!(i.facts.reads, [level]);
    let mut r = Res::new(i.imported.skin);
    r.view(&v);
    assert_eq!(r.digits(0, LV), "12");
    let q = r.frame(0);
    let dot: Vec<_> = q.iter().filter(|q| q.rect[1] == top(300.0, 8.0)).collect();
    assert_eq!(dot.len(), 1);
    assert_eq!(dot[0].rect[0], 12.0);
    let i = lua_result(d.path(), &facts(Some(&unavailable()))).unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!(i.facts.reads, [level]);
    let mut r = Res::new(i.imported.skin);
    r.view(&unavailable());
    assert_eq!(r.digits(0, LV), "12");
}

/// §A: the total notes (74) are the chart's, as the source reads them
/// (`IntegerPropertyFactory.java:562-576`): drawn on a view without a
/// result too, JSON and Lua, and readable while a Lua skin loads there.
#[test]
fn the_note_count_is_the_charts() {
    let j = folder(&format!(
        r#""value": [{ex}, {n}],
           "destination": [{dex}, {{"id": "n", "dst": [{{"x": 0, "y": 260, "w": 4, "h": 8}}]}},
                           {dot}]"#,
        ex = value("ex", r#""ref": 71"#),
        n = value("n", r#""ref": 74"#),
        dex = dst("ex", ""),
        dot = dst("dot", r#""op": [90],"#),
    ));
    let json = import_result(j.path()).unwrap_or_else(|e| panic!("{e:?}"));
    let pre = "local n = ms.number(74)";
    let values = lua_value("ex", 4, "ref = 71") + ", " + &lua_value("n", 4, "ref = 74");
    let dsts = lua_dst("ex", 100, 4, "")
        + ", "
        + &lua_dst("n", 260, 4, "")
        + ", { id = \"dot\", op = { 90 }, dst = { { x = n // 100, y = 300, w = 8, h = 8 } } }";
    let d = sheet();
    common::write(
        d.path(),
        "s.luaskin",
        lua_skin(pre, &values, "", &dsts).as_bytes(),
    );
    let none = unavailable();
    let lua = lua_result(d.path(), &facts(Some(&none))).unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!(
        lua.facts.reads,
        [FactRead {
            fact: FactId::ResultNumber(74),
            value: FactValue::Int(600),
        }]
    );
    let ready = ready(1_000, true, best(ResultNumber::Shown(-3)));
    for skin in [json.skin, lua.imported.skin] {
        let mut r = Res::new(skin);
        for v in [&ready, &none] {
            r.view(v);
            assert_eq!(r.digits(0, NR), "600");
        }
    }
    let mut r = Res::new(
        lua_result(d.path(), &facts(Some(&ready)))
            .unwrap()
            .imported
            .skin,
    );
    r.view(&ready);
    let q = r.frame(0);
    let dot: Vec<_> = q.iter().filter(|q| q.rect[1] == top(300.0, 8.0)).collect();
    assert_eq!(dot.len(), 1);
    assert_eq!(dot[0].rect[0], 6.0);
}

/// C17: while a skin loads, options 50 and 51 are the offline constants,
/// and a result value follows its state: shown as itself, hidden as
/// `i32::MIN` (imported, not refused), unavailable refused; each read is
/// recorded with its value, and a base snapshot ends pending on the first.
#[test]
fn a_lua_skin_reads_result_values_while_it_loads() {
    let d = sheet();
    common::write(d.path(), "s.luaskin", load_time().as_bytes());
    let read = |n, v| FactRead {
        fact: FactId::ResultNumber(n),
        value: FactValue::Int(v),
    };
    // A previous BP equal to this play's: 0, the moved position.
    let zero = ready(1_000, true, best(ResultNumber::Shown(0)));
    let i = lua_result(d.path(), &facts(Some(&zero))).unwrap();
    assert_eq!(i.facts.reads, [read(154, 17), read(178, 0)]);
    assert!(i.facts.holds(&facts(Some(&zero))));
    assert_eq!(status_x(i, &zero), 110.0);
    // No previous BP: hidden, read as `i32::MIN`, the other position.
    let first = ready(1_000, true, best(ResultNumber::Hidden));
    let i = lua_result(d.path(), &facts(Some(&first))).unwrap();
    assert_eq!(i.facts.reads, [read(154, 17), read(178, i32::MIN)]);
    assert!(!i.facts.holds(&facts(Some(&zero))));
    assert_eq!(status_x(i, &first), 210.0);
    // The best unavailable: the read of 178 refuses.
    let unknown = ready(1_000, true, BestView::Unavailable);
    match lua_outcome(d.path(), &facts(Some(&unknown))) {
        Err(ImportError::Lua {
            why: LuaWhy::Unavailable { id, .. },
            ..
        }) => assert_eq!(id, 178),
        other => panic!("{other:?}"),
    }
    // No result: 154 refuses first.
    match lua_outcome(d.path(), &facts(Some(&unavailable()))) {
        Err(ImportError::Lua {
            why: LuaWhy::Unavailable { id, .. },
            ..
        }) => assert_eq!(id, 154),
        other => panic!("{other:?}"),
    }
    // The base snapshot has the result pending: the pass ends there.
    let base = ImportFacts::base(ScreenKind::Result, Fact::Known(false));
    match lua_outcome(d.path(), &base) {
        Ok(LuaOutcome::Pending(p)) => assert_eq!(p.pending, FactId::ResultNumber(154)),
        other => panic!("{other:?}"),
    }
}

/// A result skin whose configured pass runs `read` while it loads, with
/// its essential parts.
fn reading(read: &str) -> tempfile::TempDir {
    let d = sheet();
    let ex = lua_value("ex", 4, "ref = 71");
    let dsts = lua_dst("ex", 100, 4, "") + ", " + &lua_dst("dot", 300, 8, "op = { 90 },");
    common::write(
        d.path(),
        "s.luaskin",
        lua_skin(&format!("local x = {read}"), &ex, "", &dsts).as_bytes(),
    );
    d
}

/// The snapshot of an attempt showing `view`: its result and attempt
/// inputs known, the chart's judgment class among them.
fn attempt(view: &ResultView) -> ImportFacts {
    ImportFacts {
        judge_class: Fact::Known(Some(JudgeClass::Normal)),
        ..facts(Some(view))
    }
}

/// The startup probe (design.md "beatoraja Lua Skins", the result skin's
/// preload): a read whose expression or validity names an attempt input
/// (the chart's level and notes, the play's target, the judgment class)
/// ends the import pending on it, while an attempt's snapshot of the same
/// fields reads each as before.
#[test]
fn the_startup_probe_stops_on_an_attempt_input() {
    let view = ready(1_000, true, best(ResultNumber::Shown(-3)));
    let probe = ImportFacts::result_probe(ResultFields::of(&view));
    for (read, fact) in [
        ("ms.number(96)", FactId::ResultNumber(96)),
        ("ms.number(74)", FactId::ResultNumber(74)),
        // The play's target.
        ("ms.number(151)", FactId::ResultNumber(151)),
        // The target's rate, valid with the chart's notes.
        ("ms.number(157)", FactId::ResultNumber(157)),
        ("ms.option(352)", FactId::ResultOption(352)),
        ("ms.option(353)", FactId::ResultOption(353)),
        ("ms.option(354)", FactId::ResultOption(354)),
        ("ms.option(180)", FactId::JudgeClass),
    ] {
        let d = reading(read);
        match lua_outcome(d.path(), &probe) {
            Ok(LuaOutcome::Pending(p)) => assert_eq!(p.pending, fact, "{read}"),
            other => panic!("{read}: {other:?}"),
        }
        let i = lua_result(d.path(), &attempt(&view)).unwrap_or_else(|e| panic!("{read}: {e:?}"));
        assert_eq!(
            i.facts.reads.iter().map(|r| r.fact).collect::<Vec<_>>(),
            [fact],
            "{read}"
        );
        assert!(i.facts.holds(&attempt(&view)), "{read}");
        assert!(!i.facts.holds(&probe), "{read}");
    }
}

/// The startup probe reads a result value that names no attempt input
/// (a count, the next rank, the best's BP difference) from its fields, as
/// an attempt's snapshot of the same fields does: the import completes
/// with the same reads, and holds for both.
#[test]
fn the_startup_probe_reads_the_result_s_own_values() {
    let view = ready(1_000, true, best(ResultNumber::Shown(-3)));
    let probe = ImportFacts::result_probe(ResultFields::of(&view));
    for n in [110, 154, 178] {
        let d = reading(&format!("ms.number({n})"));
        let p = lua_result(d.path(), &probe).unwrap_or_else(|e| panic!("{n}: {e:?}"));
        let a = lua_result(d.path(), &attempt(&view)).unwrap_or_else(|e| panic!("{n}: {e:?}"));
        assert_eq!(p.facts.reads, a.facts.reads, "{n}");
        assert!(
            matches!(
                p.facts.reads.as_slice(),
                [FactRead { fact: FactId::ResultNumber(m), value: FactValue::Int(_) }] if *m == n
            ),
            "{n}: {:?}",
            p.facts.reads
        );
        assert!(
            p.facts.holds(&probe) && p.facts.holds(&attempt(&view)),
            "{n}"
        );
    }
}

/// A result skin with its essential parts and the top-level fields `top`,
/// written as JSON (`"name": value, ...`, ending with a comma) and
/// imported; its timing and report.
fn json_timing(top: &str) -> (ResultTiming, Report) {
    let d = minimal_json(top);
    let i = import_result(d.path()).unwrap_or_else(|e| panic!("{top}: {e:?}"));
    (i.skin.result_timing(), i.report)
}

/// [`json_timing`] as a Lua skin, `top` its statements setting the
/// skin table's fields.
fn lua_timing(top: &str) -> (ResultTiming, Report) {
    let d = minimal_lua(top);
    let i = lua_result(d.path(), &ImportFacts::unavailable(ScreenKind::Result))
        .unwrap_or_else(|e| panic!("{top}: {e:?}"));
    (i.imported.skin.result_timing(), i.imported.report)
}

/// A JSON result skin with only its essential parts (an EX score and a
/// status image) and the top-level fields `top` (`"name": value, ...`,
/// ending with a comma).
fn minimal_json(top: &str) -> tempfile::TempDir {
    let values = value("ex", r#""ref": 71"#);
    let dsts = dst("ex", "") + "," + &dst("dot", r#""op": [90],"#);
    folder(&format!(
        r#"{top} "value": [{values}], "destination": [{dsts}]"#
    ))
}

/// [`minimal_json`] as a Lua skin, `pre` its statements run after the
/// images.
fn minimal_lua(pre: &str) -> tempfile::TempDir {
    let d = sheet();
    let values = lua_value("ex", 4, "ref = 71");
    let dsts = lua_dst("ex", 100, 4, "") + ", " + &lua_dst("dot", 300, 8, "op = { 90 },");
    common::write(
        d.path(),
        "s.luaskin",
        lua_skin(pre, &values, "", &dsts).as_bytes(),
    );
    d
}

/// The outro clamp notes of `r`.
fn clamps(r: &Report) -> Vec<(Severity, NoteKind)> {
    r.notes
        .iter()
        .filter(|n| matches!(n.kind, NoteKind::OutroClamped { .. }))
        .map(|n| (n.severity, n.kind))
        .collect()
}

/// C1 (S10-09i): a result skin's `fadeout`, `input` and `scene` are read
/// in µs from JSON and Lua alike: absent 0, negative 0, a `scene` of 0 or
/// below none, and a `fadeout` past 10 s clamped to it with a deviation
/// note naming the declaration.
#[test]
fn a_result_skin_declares_its_timing() {
    let ms = |n: i64| TimeUs(n * 1_000);
    let timing = |outro, input, scene| ResultTiming {
        outro,
        input,
        scene,
    };
    let clamped = |declared_ms| vec![(Severity::Deviation, NoteKind::OutroClamped { declared_ms })];
    for (json, lua, want, notes) in [
        ("", "", timing(ms(0), ms(0), None), vec![]),
        (
            r#""fadeout": 500, "input": 1000, "scene": 3600000,"#,
            "skin.fadeout = 500 skin.input = 1000 skin.scene = 3600000",
            timing(ms(500), ms(1_000), Some(ms(3_600_000))),
            vec![],
        ),
        (
            r#""fadeout": -5, "input": -1, "scene": -7,"#,
            "skin.fadeout = -5 skin.input = -1 skin.scene = -7",
            timing(ms(0), ms(0), None),
            vec![],
        ),
        (
            r#""fadeout": 1, "input": 1, "scene": 0,"#,
            "skin.fadeout = 1 skin.input = 1 skin.scene = 0",
            timing(ms(1), ms(1), None),
            vec![],
        ),
        (
            r#""fadeout": 10000,"#,
            "skin.fadeout = 10000",
            timing(MAX_RESULT_OUTRO, ms(0), None),
            vec![],
        ),
        (
            r#""fadeout": 10001,"#,
            "skin.fadeout = 10001",
            timing(MAX_RESULT_OUTRO, ms(0), None),
            clamped(10_001),
        ),
        (
            r#""fadeout": 2147483647, "input": 2147483647, "scene": 2147483647,"#,
            "skin.fadeout = 2147483647 skin.input = 2147483647 skin.scene = 2147483647",
            timing(MAX_RESULT_OUTRO, ms(2_147_483_647), Some(ms(2_147_483_647))),
            clamped(i32::MAX),
        ),
    ] {
        let (j, jr) = json_timing(json);
        assert_eq!(j, want, "json {json}");
        assert_eq!(clamps(&jr), notes, "json {json}");
        let (l, lr) = lua_timing(lua);
        assert_eq!(l, want, "lua {lua}");
        assert_eq!(clamps(&lr), notes, "lua {lua}");
    }
    assert_eq!(MAX_RESULT_OUTRO, ms(10_000));
}

/// S10-09i: number 152, the EX score's difference from the best, draws
/// the best's difference as 172 does (`IntegerPropertyFactory.java:197`,
/// `:232`, one function), and nothing without a best.
#[test]
fn number_152_is_the_best_difference() {
    let d = folder(&format!(
        r#""value": [{}, {}, {}],
           "destination": [{}, {}, {}, {}]"#,
        value("ex", r#""ref": 71"#),
        value("d152", r#""ref": 152"#),
        value("d172", r#""ref": 172"#),
        dst("ex", ""),
        r#"{"id": "d152", "dst": [{"x": 0, "y": 100, "w": 4, "h": 8}]}"#,
        r#"{"id": "d172", "dst": [{"x": 0, "y": 200, "w": 4, "h": 8}]}"#,
        dst("dot", r#""op": [90],"#),
    ));
    let i = import_result(d.path()).unwrap_or_else(|e| panic!("{e:?}"));
    let mut r = Res::new(i.skin);
    r.view(&ready(1_000, true, best(ResultNumber::Shown(-3))));
    assert_eq!(r.digits(1_000, top(100.0, 8.0)), "100");
    assert_eq!(r.digits(1_000, top(200.0, 8.0)), "100");
    r.view(&ready(1_000, true, BestView::Unavailable));
    assert_eq!(r.digits(1_000, top(100.0, 8.0)), "");
    assert_eq!(r.digits(1_000, top(200.0, 8.0)), "");
}

/// A [`minimal_lua`] skin that reads each of the result numbers `ids`
/// through `main_state.number` while it loads, in order.
fn reads(ids: &[i32]) -> tempfile::TempDir {
    let pre: String = ids
        .iter()
        .map(|id| format!("local n{id} = ms.number({id})\n"))
        .collect();
    minimal_lua(&pre)
}

/// The result numbers the fixture skin in `d` read under `view`, as (id, value) in read order.
#[track_caller]
fn read_values(d: &tempfile::TempDir, view: &ResultView) -> Vec<(i32, i32)> {
    let i = lua_result(d.path(), &facts(Some(view))).unwrap();
    i.facts
        .reads
        .iter()
        .map(|r| match (r.fact, r.value) {
            (FactId::ResultNumber(id), FactValue::Int(v)) => (id, v),
            other => panic!("{other:?}"),
        })
        .collect()
}

/// A ready view whose best's EX difference is `diff`.
fn ex_diff(diff: i32) -> ResultView {
    let BestView::Known(mut b) = best(ResultNumber::Shown(-3)) else {
        unreachable!()
    };
    b.ex_diff = diff;
    ready(1_000, true, BestView::Known(b))
}

/// S10-09i: number 152 reads the best's EX difference, signed, as 172
/// does: positive, negative and zero; and an unavailable best refuses the
/// read of either, its validity false.
#[test]
fn number_152_reads_the_signed_best_difference() {
    let d = reads(&[152, 172]);
    for diff in [37, -42, 0] {
        assert_eq!(
            read_values(&d, &ex_diff(diff)),
            [(152, diff), (172, diff)],
            "{diff}"
        );
    }
    for id in [152, 172] {
        let d = reads(&[id]);
        match lua_outcome(
            d.path(),
            &facts(Some(&ready(1_000, true, BestView::Unavailable))),
        ) {
            Err(ImportError::Lua {
                why: LuaWhy::Unavailable { id: got, .. },
                ..
            }) => assert_eq!(got, id),
            other => panic!("{id}: {other:?}"),
        }
    }
}

/// S10-09i: numbers 372 and 373, the mean absolute duration in whole ms
/// and its hundredths (`IntegerPropertyFactory.java:410-420`), read and
/// drawn from the view's duration; an all-miss view, with no timing
/// sample, shows them; a view with no duration or no result draws none.
#[test]
fn numbers_372_and_373_are_the_mean_duration() {
    let with = |us: Option<u32>, timing: bool| {
        let mut v = ready(1_000, true, BestView::Unavailable);
        v.score.duration_us = us;
        if !timing {
            v.timing = None;
        }
        v
    };
    let d = reads(&[372, 373]);
    assert_eq!(
        read_values(&d, &with(Some(123_456), true)),
        [(372, 123), (373, 45)]
    );
    assert_eq!(
        read_values(&d, &with(Some(1_000_000), false)),
        [(372, 1_000), (373, 0)]
    );
    assert_eq!(read_values(&d, &with(Some(9), true)), [(372, 0), (373, 0)]);
    // Past `i32::MAX` µs: a 40-minute long note released one second after
    // its head, as a BAD (`IntegerPropertyFactory.java:410-420`).
    assert_eq!(
        read_values(&d, &with(Some(2_399_000_000), true)),
        [(372, 2_399_000), (373, 0)]
    );
    assert_eq!(
        read_values(&d, &with(Some(u32::MAX), true)),
        [(372, 4_294_967), (373, 29)]
    );
    let j = folder(&format!(
        r#""value": [{}, {}, {}],
           "destination": [{}, {}, {}, {}]"#,
        value("ex", r#""ref": 71"#),
        value("dw", r#""ref": 372"#),
        value("dh", r#""ref": 373"#),
        dst("ex", ""),
        r#"{"id": "dw", "dst": [{"x": 0, "y": 100, "w": 4, "h": 8}]}"#,
        r#"{"id": "dh", "dst": [{"x": 0, "y": 200, "w": 4, "h": 8}]}"#,
        dst("dot", r#""op": [90],"#),
    ));
    let mut r = Res::new(import_result(j.path()).unwrap().skin);
    r.view(&with(Some(505_000), false));
    assert_eq!(r.digits(1_000, top(100.0, 8.0)), "505");
    assert_eq!(r.digits(1_000, top(200.0, 8.0)), "0");
    r.view(&with(None, true));
    assert_eq!(r.digits(1_000, top(100.0, 8.0)), "");
    assert_eq!(r.digits(1_000, top(200.0, 8.0)), "");
    r.view(&unavailable());
    assert_eq!(r.digits(1_000, top(100.0, 8.0)), "");
}

/// S10-09i: a timing field the skin reader takes as no 32-bit integer
/// refuses the import, as every other integer field of a skin does: in
/// JSON, `null`, a string that is no number and a value past either end of
/// `i32`; in Lua (which has no `null` field), a string that is no number
/// and a value past `i32`. A numeric string reads as its number, as for
/// the other fields.
#[test]
fn a_malformed_timing_field_refuses_the_import() {
    for field in ["fadeout", "input", "scene"] {
        for bad in ["null", r#""abc""#, "2147483648", "-2147483649"] {
            let d = minimal_json(&format!(r#""{field}": {bad},"#));
            let r = import_result(d.path());
            assert!(r.is_err(), "json {field}: {bad} imported");
        }
        for bad in ["\"abc\"", "2147483648"] {
            let d = minimal_lua(&format!("skin.{field} = {bad}"));
            let r = lua_outcome(d.path(), &ImportFacts::unavailable(ScreenKind::Result));
            assert!(r.is_err(), "lua {field} = {bad} imported");
        }
    }
    let (t, _) = json_timing(r#""fadeout": "500","#);
    assert_eq!(t.outro, TimeUs(500_000));
}

/// D11: a refusal carries the facts its run read before it, so the image
/// stage tells a refusal after a result fact (left to the layout stage)
/// from one before any (the built-in result).
#[test]
fn a_refusal_carries_the_facts_read_before_it() {
    let d = sheet();
    let ex = lua_value("ex", 4, "ref = 71");
    let pre = "local nr = ms.number(154)\nif nr == 1 then error(\"refused\") end";
    common::write(
        d.path(),
        "s.luaskin",
        lua_skin(pre, &ex, "", &lua_dst("ex", 100, 4, "")).as_bytes(),
    );
    let cancel = Cancel::new();
    let h = read_lua_header(d.path(), "s.luaskin", &cancel).unwrap();
    let mut v = ready(1_000, true, best(ResultNumber::Shown(-3)));
    v.score.next_rank = 1;
    let Err(refused) = h.import_reading(&Config::defaults(h.header()), &facts(Some(&v)), &cancel)
    else {
        panic!("refused")
    };
    assert_eq!(
        refused.1.reads,
        [FactRead {
            fact: FactId::ResultNumber(154),
            value: FactValue::Int(1),
        }]
    );
}

/// Options 190, 191 and 195 read the attempt's resolved
/// availability with no guard, and a negative id, a literal `not` and a
/// JSON `op` read the same value, on a ready view and an unavailable one
/// alike (the chart's facts hold under every status). A Lua skin reading
/// 191 while it loads records a chart-only fact, which holds only for the
/// same availability.
#[test]
fn the_image_options_read_the_attempts_availability_in_lua() {
    let ex = value("ex", r#""ref": 71"#);
    let at = |id: &str, y: i32, op: &str| {
        format!(r#"{{"id": "{id}", "op": [{op}], "dst": [{{"x": 0, "y": {y}, "w": 8, "h": 8}}]}}"#)
    };
    let dsts = [
        dst("ex", ""),
        at("dot", 700, "90"),
        at("dot", 300, "191"),
        at("lab", 400, "-191"),
        at("bar", 500, "190"),
        at("b5", 600, "195"),
    ]
    .join(",");
    let j = folder(&format!(r#""value": [{ex}], "destination": [{dsts}]"#));
    let json = import_result(j.path()).unwrap_or_else(|e| panic!("{e:?}"));
    let draw = |id: &str, y: i32, cond: &str| {
        lua_dst(id, y, 8, &format!("draw = function() return {cond} end,"))
    };
    let lua_dsts = [
        lua_dst("ex", 100, 4, ""),
        lua_dst("dot", 700, 8, "op = { 90 },"),
        draw("dot", 300, "ms.option(191)"),
        draw("lab", 400, "not ms.option(191)"),
        draw("bar", 500, "ms.option(-191)"),
        draw("b5", 600, "ms.option(195)"),
    ]
    .join(", ");
    let l = sheet();
    common::write(
        l.path(),
        "s.luaskin",
        lua_skin("", &lua_value("ex", 4, "ref = 71"), "", &lua_dsts).as_bytes(),
    );
    let lua = lua_result(l.path(), &ImportFacts::unavailable(ScreenKind::Result))
        .unwrap_or_else(|e| panic!("{e:?}"));
    let with = |mut v: ResultView, stage: bool, back: bool| {
        v.chart.images = skin_model::ImageFacts { stage, back };
        v
    };
    for skin in [json.skin, lua.imported.skin] {
        let mut r = Res::new(skin);
        let mut shown = |v: &ResultView| {
            r.view(v);
            [300.0, 400.0, 500.0, 600.0].map(|y| !r.at(0, top(y, 8.0)).is_empty())
        };
        let cleared = ready(1_000, true, best(ResultNumber::Shown(-3)));
        assert_eq!(
            shown(&with(cleared.clone(), true, false)),
            [true, false, false, false]
        );
        assert_eq!(
            shown(&with(cleared, false, true)),
            [false, true, true, true]
        );
        // The chart's facts hold whatever the view's status.
        assert_eq!(
            shown(&with(unavailable(), true, true)),
            [true, false, false, true]
        );
    }
    // Read while loading: a chart-only fact, held only by the same
    // availability.
    let d = sheet();
    common::write(
        d.path(),
        "s.luaskin",
        lua_skin(
            "local y = 300\nif ms.option(191) then y = 400 end\n",
            &lua_value("ex", 4, "ref = 71"),
            "",
            &format!(
                "{}, {}, {}",
                lua_dst("ex", 100, 4, ""),
                lua_dst("dot", 700, 8, "op = { 90 },"),
                "{ id = \"dot\", dst = { { x = 0, y = y, w = 8, h = 8 } } }"
            ),
        )
        .as_bytes(),
    );
    let with_stage = with(
        ready(1_000, true, best(ResultNumber::Shown(-3))),
        true,
        false,
    );
    let without = with(
        ready(1_000, true, best(ResultNumber::Shown(-3))),
        false,
        false,
    );
    let i = lua_result(d.path(), &facts(Some(&with_stage))).unwrap();
    assert_eq!(
        i.facts.reads,
        [FactRead {
            fact: FactId::ResultOption(191),
            value: FactValue::Int(1),
        }]
    );
    assert!(i.facts.holds(&facts(Some(&with_stage))));
    assert!(!i.facts.holds(&facts(Some(&without))));
}

/// Readouts whose every part is told apart: 1 024 presents, 30 827-12-31
/// 23:59:58 and 600 h of uptime exactly.
const APP: skin_model::AppReadouts = skin_model::AppReadouts {
    fps: 1_024,
    uptime_us: 2_160_000_000_000,
    local: skin_model::LocalTime {
        year: 30_827,
        month: 12,
        day: 31,
        hour: 23,
        minute: 59,
        second: 58,
    },
};

/// The top of the row number `id` of 20 to 29 draws at.
fn app_top(id: i32) -> f32 {
    top(
        400.0 + 10.0 * f32::from(u8::try_from(id - 20).unwrap()),
        8.0,
    )
}

/// A JSON result skin's numbers 20 to 29 by `ref` read the frame's
/// application readouts, as play and selection read them, with no note;
/// the uptime's split follows a later frame's readouts
/// (`skin/property/IntegerPropertyFactory.java:98-107`).
#[test]
fn a_json_result_skin_shows_numbers_20_to_29() {
    let mut values = vec![value("ex", r#""ref": 71"#)];
    let mut dsts = vec![dst("ex", ""), dst("dot", r#""op": [90],"#)];
    for id in 20..=29 {
        values.push(format!(
            r#"{{"id": "a{id}", {DIGITS}, "digit": 6, "ref": {id}}}"#
        ));
        dsts.push(format!(
            r#"{{"id": "a{id}", "dst": [{{"x": 0, "y": {}, "w": 4, "h": 8}}]}}"#,
            400 + 10 * (id - 20)
        ));
    }
    let d = folder(&format!(
        r#""value": [{}], "destination": [{}]"#,
        values.join(", "),
        dsts.join(", ")
    ));
    let i = import_result(d.path()).unwrap();
    assert!(
        !i.report.notes.iter().any(|n| matches!(
            n.kind,
            NoteKind::UnsupportedProperty {
                id: Some(20..=29),
                ..
            }
        )),
        "{:?}",
        i.report.notes
    );
    let mut r = Res::new(i.skin);
    r.view(&ready(1_000, true, BestView::Unavailable));
    r.app = APP;
    for (id, want) in [
        (20, "1024"),
        (21, "30827"),
        (22, "12"),
        (23, "31"),
        (24, "23"),
        (25, "59"),
        (26, "58"),
        (27, "600"),
        (28, "0"),
        (29, "0"),
    ] {
        assert_eq!(r.digits(0, app_top(id)), want, "{id}");
    }
    // 3 725 999 ms: 1 h, 2 min, 5 s.
    r.app.uptime_us = 3_725_999_000;
    for (id, want) in [(27, "1"), (28, "2"), (29, "5")] {
        assert_eq!(r.digits(16, app_top(id)), want, "{id}");
    }
}

/// A Lua result skin's callbacks reading 27 and 28 lower to the frame's
/// uptime: the value shows its whole hours and the `draw` holds at 2 min,
/// each following the next frame's readouts.
#[test]
fn a_lua_result_skin_lowers_its_uptime_reads() {
    let values = [
        lua_value("ex", 4, "ref = 71"),
        lua_value("up", 4, "value = function() return ms.number(27) end"),
    ]
    .join(", ");
    let dsts = [
        lua_dst("ex", 100, 4, ""),
        lua_dst("dot", 300, 8, "op = { 90 },"),
        lua_dst("up", 400, 4, ""),
        lua_dst(
            "dot",
            500,
            8,
            "draw = function() return ms.number(28) == 2 end,",
        ),
    ]
    .join(", ");
    let d = sheet();
    common::write(
        d.path(),
        "s.luaskin",
        lua_skin("", &values, "", &dsts).as_bytes(),
    );
    let i = lua_result(d.path(), &facts(None)).unwrap();
    assert_eq!(
        i.callbacks,
        [
            skin_beatoraja::lua::Disposition::Lowered,
            skin_beatoraja::lua::Disposition::Lowered
        ]
    );
    let mut r = Res::new(i.imported.skin);
    r.view(&ready(1_000, true, BestView::Unavailable));
    r.app.uptime_us = 3_725_999_000;
    assert_eq!(r.digits(0, top(400.0, 8.0)), "1");
    assert_eq!(r.at(0, top(500.0, 8.0)).len(), 1, "2 min");
    r.app.uptime_us = 7_200_000_000;
    assert_eq!(r.digits(16, top(400.0, 8.0)), "2");
    assert!(r.at(16, top(500.0, 8.0)).is_empty(), "0 min");
}

/// While a Lua result skin loads, a read of any of 20 to 29 is live state,
/// as on selection: the frame fills them, never the view, so the pass
/// refuses rather than answer the view's 0 (design.md "beatoraja Lua
/// Skins", import facts).
#[test]
fn a_load_time_read_of_20_to_29_is_live_state() {
    let view = ready(1_000, true, BestView::Unavailable);
    for id in 20..=29 {
        let d = minimal_lua(&format!("local x = ms.number({id})"));
        match lua_outcome(d.path(), &facts(Some(&view))) {
            Err(ImportError::Lua {
                why: LuaWhy::LiveState { .. },
                ..
            }) => {}
            other => panic!("{id}: {other:?}"),
        }
    }
}

/// Numbers 1163 and 1164 on the result screen are the chart's 1× length's
/// whole minutes and seconds within the minute: 3 690 000 ms (an hour, a
/// minute and a half) shows 61 and 30; 125 400 ms, 2 and 5.
#[test]
fn the_result_length_reads_whole_minutes() {
    let d = folder(&format!(
        r#""value": [{{"id": "ex", {DIGITS}, "digit": 4, "ref": 71}},
                     {{"id": "min", {DIGITS}, "digit": 3, "ref": 1163}},
                     {{"id": "sec", {DIGITS}, "digit": 2, "ref": 1164}}],
           "destination": [
               {{"id": "ex", "dst": [{{"x": 0, "y": 100, "w": 4, "h": 8}}]}},
               {{"id": "min", "dst": [{{"x": 0, "y": 150, "w": 4, "h": 8}}]}},
               {{"id": "sec", "dst": [{{"x": 0, "y": 200, "w": 4, "h": 8}}]}},
               {{"id": "dot", "op": [90], "dst": [{{"x": 0, "y": 300, "w": 8, "h": 8}}]}}]"#
    ));
    let skin = import_result(d.path())
        .unwrap_or_else(|e| panic!("{e:?}"))
        .skin;
    let mut r = Res::new(skin);
    for (ms, min, sec) in [(3_690_000, "61", "30"), (125_400, "2", "5")] {
        let mut v = ready(1_000, true, best(ResultNumber::Shown(-3)));
        v.chart.length = Some(TimeUs(ms * 1_000));
        r.view(&v);
        assert_eq!(
            (r.digits(0, EX3), r.digits(0, BPD)),
            (min.to_owned(), sec.to_owned()),
            "{ms}"
        );
    }
}

/// The player's totals' numbers, by `ref` on row `i` from y 400.
const PLAYER_NUMBERS: [i32; 12] = [17, 18, 19, 30, 31, 32, 33, 34, 35, 36, 37, 333];

/// [`ready`] and [`unavailable`] views carrying the player's totals: 7
/// plays, 3 clears, PERFECT to POOR 101 to 505, 12 345.9 s.
fn with_totals(mut v: ResultView) -> ResultView {
    v.totals = skin_model::PlayerTotals {
        plays: 7,
        clears: 3,
        counts: [101, 202, 303, 404, 505],
        play_us: 12_345_900_000,
    };
    v
}

/// C15: a JSON result skin reading numbers 17 to 19, 30 to 37 and 333
/// draws the player's totals, none unsupported, in a view with a result
/// and in one without (`IntegerPropertyFactory.java:94-120` at `0.8.9`).
#[test]
fn a_result_skin_draws_the_player_totals() {
    let mut values = vec![value("ex", r#""ref": 71"#)];
    let mut dsts = vec![dst("ex", ""), dst("dot", r#""op": [90],"#)];
    for (i, id) in PLAYER_NUMBERS.iter().enumerate() {
        values.push(format!(
            r#"{{"id": "p{id}", {DIGITS}, "digit": 6, "ref": {id}}}"#
        ));
        dsts.push(format!(
            r#"{{"id": "p{id}", "dst": [{{"x": 0, "y": {}, "w": 4, "h": 8}}]}}"#,
            400 + 10 * i
        ));
    }
    let d = folder(&format!(
        r#""value": [{}], "destination": [{}]"#,
        values.join(", "),
        dsts.join(", ")
    ));
    let i = import_result(d.path()).unwrap();
    assert!(
        !i.report.notes.iter().any(|n| matches!(
            n.kind,
            NoteKind::UnsupportedProperty { id: Some(id), .. } if PLAYER_NUMBERS.contains(&id)
        )),
        "{:?}",
        i.report.notes
    );
    let mut r = Res::new(i.skin);
    let want = [
        "3", "25", "45", "7", "3", "4", "101", "202", "303", "404", "505", "1010",
    ];
    for (what, v) in [
        (
            "ready",
            with_totals(ready(1_000, true, BestView::Unavailable)),
        ),
        ("unavailable", with_totals(unavailable())),
    ] {
        r.view(&v);
        for (i, want) in want.iter().enumerate() {
            let y = top(400.0 + 10.0 * f32::from(u8::try_from(i).unwrap()), 8.0);
            assert_eq!(r.digits(0, y), *want, "{what} {}", PLAYER_NUMBERS[i]);
        }
    }
}

/// C15: a Lua result skin reading the player's totals while it loads gets
/// the view's values, recorded as the result's facts, in a view without a
/// result too: 7 plays and 45 s place its image at 7 · 10 + 45.
#[test]
fn a_lua_result_skin_reads_the_totals_while_it_loads() {
    let pre = "local x = ms.number(30) * 10 + ms.number(19)";
    let ex = lua_value("ex", 4, "ref = 71");
    // The status image under op 90, and the image the reads place, drawn
    // in a view without a result too.
    let dsts = lua_dst("ex", 100, 4, "")
        + ", { id = \"dot\", op = { 90 }, dst = { { x = 0, y = 500, w = 8, h = 8 } } }"
        + ", { id = \"dot\", dst = { { x = x, y = 300, w = 8, h = 8 } } }";
    let d = sheet();
    common::write(
        d.path(),
        "s.luaskin",
        lua_skin(pre, &ex, "", &dsts).as_bytes(),
    );
    let read = |n, v| FactRead {
        fact: FactId::ResultNumber(n),
        value: FactValue::Int(v),
    };
    for v in [
        with_totals(ready(1_000, true, best(ResultNumber::Shown(0)))),
        with_totals(unavailable()),
    ] {
        let i = lua_result(d.path(), &facts(Some(&v))).unwrap_or_else(|e| panic!("{e:?}"));
        assert_eq!(i.facts.reads, [read(30, 7), read(19, 45)]);
        assert!(i.facts.holds(&facts(Some(&v))));
        assert_eq!(status_x(i, &v), 115.0);
    }
}

/// A view `v` with the play's target T 1 234 over 900 notes, whose rate
/// is `⌊12 340 000 / 1 800⌋` = 6 855 basis points.
fn with_target(mut v: ResultView) -> ResultView {
    v.chart.target = 1_234;
    v.chart.notes = Some(900);
    v
}

/// The signed digits drawn at `ms` whose top is `top`: each glyph of a
/// 12 by 2 grid (the second row the negative one) as its digit, a
/// leading `-` when any is from the negative row.
fn signed_digits(r: &mut Res, ms: i64, top: f32) -> String {
    let texels = r.at(ms, top);
    let digit = |t: [u8; 2]| (t[0] >= 2 && t[0] < 40).then(|| char::from(b'0' + (t[0] - 2) / 4));
    let negative = texels.iter().any(|t| t[1] == 44);
    let digits: String = texels
        .iter()
        .filter(|t| t[1] == 36 || t[1] == 44)
        .filter_map(|&t| digit(t))
        .collect();
    if negative {
        format!("-{digits}")
    } else {
        digits
    }
}

/// The play's target on the result (design.md "Personal Bests", Target):
/// number 151 draws T and 157 and 158 its rate's whole percent and
/// hundredths, under every status; 108, 128 and 153 the EX score less T,
/// signed, and options 352 to 354 the EX score above, below or equal to
/// T, only with a result (`IntegerPropertyFactory.java:186`, `:192`,
/// `:196-203`; `BooleanPropertyFactory.java:658-663`).
#[test]
fn the_target_numbers_draw_the_plays_target() {
    const SIGNED: &str = r#""src": "s", "x": 0, "y": 32, "w": 48, "h": 16, "divx": 12, "divy": 2"#;
    let signed =
        |id: &str, r: i32| format!(r#"{{"id": "{id}", {SIGNED}, "digit": 5, "ref": {r}}}"#);
    let at = |id: &str, y: i32, more: &str| {
        format!(r#"{{"id": "{id}", {more} "dst": [{{"x": 0, "y": {y}, "w": 4, "h": 8}}]}}"#)
    };
    let d = folder(&format!(
        r#""value": [{}, {}, {}, {}, {}, {}, {}],
           "destination": [{}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}]"#,
        value("ex", r#""ref": 71"#),
        value("t", r#""ref": 151"#),
        value("rate", r#""ref": 157"#),
        value("hund", r#""ref": 158"#),
        signed("d153", 153),
        signed("d108", 108),
        signed("d128", 128),
        dst("ex", ""),
        at("t", 400, ""),
        at("rate", 410, ""),
        at("hund", 420, ""),
        at("d153", 430, ""),
        at("d108", 440, ""),
        at("d128", 450, ""),
        dst("dot", r#""op": [90],"#),
        r#"{"id": "b0", "op": [352], "dst": [{"x": 0, "y": 600, "w": 8, "h": 8}]}"#,
        r#"{"id": "b1", "op": [353], "dst": [{"x": 0, "y": 610, "w": 8, "h": 8}]}"#,
        r#"{"id": "lamp", "op": [354], "dst": [{"x": 0, "y": 620, "w": 8, "h": 8}]}"#,
    ));
    let i = import_result(d.path()).unwrap_or_else(|e| panic!("{e:?}"));
    let mut r = Res::new(i.skin);
    let lit = |r: &mut Res| [600.0, 610.0, 620.0].map(|y| !r.at(1_000, top(y, 8.0)).is_empty());
    let shown = |r: &mut Res| [400.0, 410.0, 420.0].map(|y| r.digits(1_000, top(y, 8.0)));
    let diffs = |r: &mut Res| [430.0, 440.0, 450.0].map(|y| signed_digits(r, 1_000, top(y, 8.0)));
    for (ex, diff, win) in [
        (1_000, "-234", [false, true, false]),
        (1_234, "0", [false, false, true]),
        (1_300, "66", [true, false, false]),
    ] {
        r.view(&with_target(ready(ex, true, BestView::Unavailable)));
        assert_eq!(shown(&mut r), ["1234", "68", "55"], "{ex}");
        assert_eq!(diffs(&mut r), [diff; 3], "{ex}");
        assert_eq!(lit(&mut r), win, "{ex}");
    }
    // With no result: T and its rate still draw; the differences and the
    // comparisons do not.
    r.view(&with_target(unavailable()));
    assert_eq!(shown(&mut r), ["1234", "68", "55"]);
    assert_eq!(diffs(&mut r), [""; 3]);
    assert_eq!(lit(&mut r), [false; 3]);
}

/// The play's target read while a Lua skin loads: 151, 157 and 158 under
/// every status; 153, 108 and 128 signed, and options 352 to 354, only
/// with a result, an unavailable view refusing the read.
#[test]
fn the_target_reads_while_a_lua_skin_loads() {
    let ids = [151, 157, 158, 153, 108, 128];
    let d = reads(&ids);
    assert_eq!(
        read_values(&d, &with_target(ready(1_000, true, BestView::Unavailable))),
        [
            (151, 1_234),
            (157, 68),
            (158, 55),
            (153, -234),
            (108, -234),
            (128, -234)
        ]
    );
    let none = with_target(unavailable());
    assert_eq!(
        read_values(&reads(&[151, 157, 158]), &none),
        [(151, 1_234), (157, 68), (158, 55)]
    );
    for id in [153, 108, 128] {
        match lua_outcome(reads(&[id]).path(), &facts(Some(&none))) {
            Err(ImportError::Lua {
                why: LuaWhy::Unavailable { id: got, .. },
                ..
            }) => assert_eq!(got, id),
            other => panic!("{id}: {other:?}"),
        }
    }
    // The comparisons, each read as 0 or 1.
    let pre: String = (352..=354)
        .map(|id| format!("local o{id} = ms.option({id})\n"))
        .collect();
    let d = minimal_lua(&pre);
    let options = |v: &ResultView| -> Vec<(i32, i32)> {
        lua_result(d.path(), &facts(Some(v)))
            .unwrap()
            .facts
            .reads
            .iter()
            .map(|r| match (r.fact, r.value) {
                (FactId::ResultOption(id), FactValue::Int(v)) => (id, v),
                other => panic!("{other:?}"),
            })
            .collect()
    };
    for (ex, want) in [(1_000, [0, 1, 0]), (1_234, [0, 0, 1]), (1_300, [1, 0, 0])] {
        let got = options(&with_target(ready(ex, true, BestView::Unavailable)));
        assert_eq!(
            got,
            [(352, want[0]), (353, want[1]), (354, want[2])],
            "{ex}"
        );
    }
    assert!(
        matches!(
            lua_outcome(d.path(), &facts(Some(&none))),
            Err(ImportError::Lua {
                why: LuaWhy::Unavailable { .. },
                ..
            })
        ),
        "an unavailable view refuses the comparison"
    );
}

/// S10-44: text 3 on the result is the name of the play's target, the
/// result's labels' own, read by a Lua function as by `ref`; a practice
/// round's labels name none, so nothing is requested.
#[test]
fn result_text_3_is_the_plays_target_name() {
    let ex = lua_value("ex", 4, "value = function() return ms.number(71) end");
    let pre = "skin.text = { { id = \"t\", font = \"f\", size = 10,\n\
                 value = function() return ms.text(3) end },\n\
               { id = \"r\", font = \"f\", size = 10, ref = 3 } }";
    let dsts = lua_dst("ex", 100, 4, "")
        + ", "
        + &lua_dst("t", 400, 64, "")
        + ", "
        + &lua_dst("dot", 300, 8, "draw = function() return ms.option(91) end,")
        + ", "
        + &lua_dst("r", 500, 64, "");
    let d = sheet();
    common::write(
        d.path(),
        "s.luaskin",
        lua_skin(pre, &ex, "", &dsts).as_bytes(),
    );
    let lua = lua_result(d.path(), &ImportFacts::unavailable(ScreenKind::Result))
        .unwrap_or_else(|e| panic!("{e:?}"));
    let mut r = Res::new(lua.imported.skin);
    let view = ready(1_000, true, best(ResultNumber::Shown(-3)));
    let texts = |r: &Res| -> Vec<String> {
        r.skin
            .result_text_requests(&r.res, [1_920, 1_080], &skin_model::Layout::AUTHOR)
            .into_iter()
            .map(|t| t.text)
            .collect()
    };
    let named = skin_model::ResultLabels {
        target: "RANK AA".to_owned(),
        ..common::result::labels()
    };
    r.skin.update_result(&mut r.res, &view, &named).unwrap();
    assert_eq!(texts(&r), ["RANK AA", "RANK AA"]);
    r.skin
        .update_result(&mut r.res, &view, &common::result::labels())
        .unwrap();
    assert!(texts(&r).is_empty(), "{:?}", texts(&r));
}

/// A result skin's text reading the chart's gauge total and note count
/// keeps the record it has with those facts unavailable: the chart facts
/// are a play text's alone, and none is recorded.
#[test]
fn a_result_text_keeps_its_chart_reads() {
    let ex = lua_value("ex", 4, "value = function() return ms.number(71) end");
    let pre = "skin.text = { { id = \"t\", font = \"f\", size = 10, value = function()\n\
                 return ms.number(368) >= 300 and ms.number(74) > 1000 and \"high\" or \"low\" end } }";
    let dsts = lua_dst("ex", 100, 4, "")
        + ", "
        + &lua_dst("dot", 300, 8, "draw = function() return ms.option(91) end,")
        + ", "
        + &lua_dst("t", 400, 64, "");
    let d = sheet();
    common::write(
        d.path(),
        "s.luaskin",
        lua_skin(pre, &ex, "", &dsts).as_bytes(),
    );
    let view = ready(1_000, true, best(ResultNumber::Shown(-3)));
    let without = lua_result(d.path(), &facts(Some(&view))).unwrap();
    let with = lua_result(
        d.path(),
        &ImportFacts {
            total: Fact::Known(321),
            chart_notes: Fact::Known(1_234),
            ..facts(Some(&view))
        },
    )
    .unwrap();
    assert_eq!(with.callbacks, without.callbacks);
    assert_eq!(with.facts, without.facts);
    assert!(
        with.facts
            .reads
            .iter()
            .all(|r| !matches!(r.fact, FactId::ChartTotal | FactId::ChartNotes)),
        "{:?}",
        with.facts
    );
    assert_eq!(with.imported.report.notes, without.imported.report.notes);
}

/// Off play a text's `..` keeps its refusal before its operands, the
/// chart's facts known or not: no literal is folded (the play twin
/// folds, `lua_callbacks.rs`).
#[test]
fn a_result_concatenation_keeps_its_outcome() {
    let pre = "skin.text = { { id = \"c\", font = \"f\", size = 10,\n\
                 value = function() return \"x\" .. 50.5 end } }";
    // The score and the clear the result needs, then the text.
    let ex = lua_value("ex", 4, "value = function() return ms.number(71) end");
    let dsts = lua_dst("ex", 100, 4, "")
        + ", "
        + &lua_dst("dot", 300, 8, "draw = function() return ms.option(91) end,")
        + ", "
        + &lua_dst("c", 400, 64, "");
    let d = sheet();
    common::write(
        d.path(),
        "s.luaskin",
        lua_skin(pre, &ex, "", &dsts).as_bytes(),
    );
    let view = ready(1_000, true, best(ResultNumber::Shown(-3)));
    for facts in [
        facts(Some(&view)),
        ImportFacts {
            total: Fact::Known(321),
            chart_notes: Fact::Known(1_234),
            ..facts(Some(&view))
        },
    ] {
        let i = lua_result(d.path(), &facts).unwrap();
        use skin_beatoraja::lua::{Disposition, Unsupported};
        // The score's and the clear's callbacks lower; the text's alone
        // does not.
        let not_lowered: Vec<_> = i
            .callbacks
            .iter()
            .filter(|d| **d != Disposition::Lowered)
            .collect();
        assert_eq!(
            not_lowered,
            [&Disposition::Replaced(Unsupported::Construct(".."))],
            "{:?}",
            i.callbacks
        );
    }
}

#[test]
fn result_450_to_457_show_each_key_s_source_key() {
    let y = |k: u8| 600 + 20 * u16::from(k);
    let body = |expected: [u8; 8]| {
        let mut sets = Vec::new();
        let mut dsts = Vec::new();
        for (k, v) in (0..8).zip(expected) {
            let images: Vec<&str> = (0..8)
                .map(|i| if i == v { r#""dot""# } else { r#""b0""# })
                .collect();
            let (r, images, y) = (450 + u16::from(k), images.join(", "), y(k));
            sets.push(format!(
                r#"{{"id": "k{r}", "ref": {r}, "images": [{images}]}}"#
            ));
            dsts.push(format!(
                r#"{{"id": "k{r}", "dst": [{{"x": 0, "y": {y}, "w": 8, "h": 8}}]}}"#
            ));
        }
        format!(
            r#""imageset": [{}],
               "value": [{}],
               "destination": [{}, {}, {}]"#,
            sets.join(", "),
            value("ex", r#""ref": 71"#),
            dst("ex", ""),
            dst("dot", r#""op": [90],"#),
            dsts.join(", ")
        )
    };
    for sources in [[3, 1, 4, 7, 5, 2, 6], [4, 5, 6, 7, 1, 2, 3], [0; 7]] {
        let mut expected = [0; 8];
        expected[..7].copy_from_slice(&sources);
        let d = folder(&body(expected));
        let i = import_result(d.path()).unwrap_or_else(|e| panic!("{e:?}"));
        let mut r = Res::new(i.skin);
        for mut v in [
            ready(1_000, true, best(ResultNumber::Shown(1))),
            unavailable(),
        ] {
            v.chart.lane_sources = sources;
            r.view(&v);
            for k in 0..8 {
                assert_eq!(
                    r.at(0, top(f32::from(y(k)), 8.0)),
                    [DOT],
                    "index {} {sources:?} {:?}",
                    450 + u16::from(k),
                    v.status
                );
            }
        }
    }
}

/// Image index 42 shows the lane option the play was arranged by, as its
/// play skin read it (design.md "Lane Options"), under every status: the
/// result's chart facts carry it.
#[test]
fn result_42_shows_the_play_s_lane_option() {
    // With the essential EX number and status element.
    let d = folder(&format!(
        r#""imageset": [{{"id": "opt", "ref": 42, "images": ["b0", "b1", "b5", "lamp", "lab"]}}],
           "value": [{}],
           "destination": [{}, {}, {{"id": "opt", "dst": [{{"x": 0, "y": 600, "w": 8, "h": 8}}]}}]"#,
        value("ex", r#""ref": 71"#),
        dst("ex", ""),
        dst("dot", r#""op": [90],"#),
    ));
    let i = import_result(d.path()).unwrap_or_else(|e| panic!("{e:?}"));
    let mut r = Res::new(i.skin);
    let images = [B0, B1, common::selection::B5, LAMP, LAB];
    for (lane_option, image) in [3, 0, 4, 1, 2].map(|k| (k, images[usize::from(k)])) {
        for mut v in [
            ready(1_000, true, best(ResultNumber::Shown(1))),
            unavailable(),
        ] {
            v.chart.lane_option = lane_option;
            r.view(&v);
            assert_eq!(
                r.at(0, top(600.0, 8.0)),
                [image],
                "{lane_option} {:?}",
                v.status
            );
        }
    }
}

/// Options 196 to 198 and 1196 to 1204 follow each replay slot's state per
/// frame: empty, holding a record, or holding this play saved now
/// (design.md "Replay Slots").
#[test]
fn the_replay_slot_options_follow_each_slot() {
    let ids = [
        196, 197, 198, 1196, 1197, 1198, 1199, 1200, 1201, 1202, 1203, 1204,
    ];
    let y = |k: usize| 600.0 + 20.0 * k as f32;
    let dsts: Vec<String> = ids
        .iter()
        .enumerate()
        .map(|(k, id)| {
            format!(
                r#"{{"id": "dot", "op": [{id}], "dst": [{{"x": 0, "y": {}, "w": 8, "h": 8}}]}}"#,
                y(k)
            )
        })
        .collect();
    let d = folder(&format!(
        r#""value": [{}],
           "destination": [{}, {}, {}]"#,
        value("ex", r#""ref": 71"#),
        dst("ex", ""),
        dst("dot", r#""op": [90],"#),
        dsts.join(", "),
    ));
    let i = import_result(d.path()).unwrap_or_else(|e| panic!("{e:?}"));
    let mut r = Res::new(i.skin);
    r.view(&ready(1_000, true, best(ResultNumber::Shown(1))));
    for slots in [[0, 1, 2, 0], [2, 2, 1, 1], [1, 0, 0, 2]] {
        r.replay_slots = slots;
        for k in 0..ids.len() {
            let state = slots[k / 3];
            let drawn = !r.at(1_000, top(y(k), 8.0)).is_empty();
            assert_eq!(drawn, k % 3 == state as usize, "{slots:?} {}", ids[k]);
        }
    }
}
