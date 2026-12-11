mod common;

use bms_model::TimeUs;
use common::decision::{
    Dec, folder, import_decision, lua_decision, lua_folder, lua_folder_with, lua_outcome,
};
use skin_beatoraja::{
    Fact, FactId, ImportError, ImportFacts, JudgeClass, LuaOutcome, NoteKind, Object, PropertyKind,
    Report, Severity,
};
use skin_model::{DecisionTimers, DecisionTiming, MAX_DECISION_PHASE, ScreenKind, Skin};
use tempfile::TempDir;

fn top(y: i32, h: i32) -> f32 {
    (1_080 - y - h) as f32
}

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

fn both(json_body: &str, lua_body: &str) -> [(Skin, Report, TempDir); 2] {
    both_with(json_body, "", lua_body)
}

fn both_with(json_body: &str, header: &str, lua_body: &str) -> [(Skin, Report, TempDir); 2] {
    let j = folder(json_body);
    let json = import_decision(j.path()).unwrap_or_else(|e| panic!("json: {e}"));
    let l = lua_folder_with(header, "", lua_body);
    let lua = lua_decision(l.path()).unwrap_or_else(|e| panic!("lua: {e}"));
    [
        (json.skin, json.report, j),
        (lua.imported.skin, lua.imported.report, l),
    ]
}

const TEXT_IDS: [i32; 8] = [10, 11, 12, 13, 14, 15, 16, 1_003];

#[test]
fn decision_texts_show_the_chart_labels() {
    let mut texts = Vec::new();
    let mut dsts = Vec::new();
    let mut lua_texts = Vec::new();
    let mut lua_dsts = Vec::new();
    for (i, id) in TEXT_IDS.iter().enumerate() {
        let y = 100 + 20 * i32::try_from(i).unwrap();
        texts.push(format!(
            r#"{{"id": "t{id}", "font": "f", "size": 8, "ref": {id}}}"#
        ));
        dsts.push(format!(
            r#"{{"id": "t{id}", "dst": [{{"x": 200, "y": {y}, "w": 300, "h": 8}}]}}"#
        ));
        let source = if *id < 1_000 {
            format!("value = function() return ms.text({id}) end")
        } else {
            format!("ref = {id}")
        };
        lua_texts.push(format!(
            "{{ id = \"t{id}\", font = \"f\", size = 8, {source} }}"
        ));
        lua_dsts.push(format!(
            "{{ id = \"t{id}\", dst = {{ {{ x = 200, y = {y}, w = 300, h = 8 }} }} }}"
        ));
    }
    texts.push(r#"{"id": "bt", "font": "g", "size": 8, "ref": 10}"#.to_owned());
    dsts.push(r#"{"id": "bt", "dst": [{"x": 200, "y": 400, "w": 300, "h": 8}]}"#.to_owned());
    lua_texts.push("{ id = \"bt\", font = \"g\", size = 8, ref = 10 }".to_owned());
    lua_dsts.push("{ id = \"bt\", dst = { { x = 200, y = 400, w = 300, h = 8 } } }".to_owned());
    let json = format!(
        r#""text": [{}], "destination": [{}]"#,
        texts.join(", "),
        dsts.join(", ")
    );
    let lua = format!(
        "skin.text = {{ {} }}\nskin.destination = {{ {} }}",
        lua_texts.join(", "),
        lua_dsts.join(", ")
    );
    let dropped = vec![(
        Severity::Dropped,
        NoteKind::UnsupportedProperty {
            kind: PropertyKind::String,
            id: Some(1_003),
        },
    )];
    for (path, (skin, report, _dir)) in ["json", "lua"].into_iter().zip(both(&json, &lua)) {
        assert_eq!(notes(&report), dropped, "{path}");
        let mut d = Dec::new(skin);
        let want: Vec<(u16, String)> = ["AB", "B", "AB B", "AA", "A", "BB", "A BB"]
            .iter()
            .zip(0..)
            .map(|(t, slot)| (slot, (*t).to_owned()))
            .collect();
        assert_eq!(d.requests(), want, "{path}");
        assert!(d.frame(0).is_empty(), "{path}");
        d.attach_lines();
        assert_eq!(d.frame(0).len(), 7, "{path}: one quad per outline line");
        d.skin.attach_decision_bitmap_text(&mut d.dec);
        let quads = d.frame(0);
        assert_eq!(quads.len(), 9, "{path}: and the bitmap title's two glyphs");
    }
}

const OPTIONS: &[(i32, bool)] = &[
    (32, false),
    (-32, true),
    (33, false),
    (-33, true),
    (40, false),
    (-40, true),
    (41, true),
    (-41, false),
    (50, true),
    (-50, false),
    (51, false),
    (-51, true),
    (160, true),
    (-160, false),
    (161, false),
    (162, false),
    (163, false),
    (-163, true),
    (164, false),
    (-164, true),
    (280, false),
    (281, false),
    (282, false),
    (283, false),
    (289, false),
    (290, false),
    (-290, true),
    (1_008, false),
    (-1_008, true),
    (901, true),
    (-901, false),
];

const PROPERTY: &str =
    r#""property": [{"name": "mode", "item": [{"name": "on", "op": 901}], "def": "on"}],"#;

const LUA_PROPERTY: &str =
    "property = { { name = \"mode\", item = { { name = \"on\", op = 901 } }, def = \"on\" } },";

#[test]
fn decision_options_are_the_screen_s_constants() {
    let y = |i: usize| 100 + 10 * i32::try_from(i).unwrap();
    let json_dsts: Vec<String> = OPTIONS
        .iter()
        .enumerate()
        .map(|(i, (op, _))| {
            format!(
                r#"{{"id": "dot", "op": [{op}], "dst": [{{"x": 0, "y": {}, "w": 8, "h": 8}}]}}"#,
                y(i)
            )
        })
        .collect();
    let lua_dsts: Vec<String> = OPTIONS
        .iter()
        .enumerate()
        .map(|(i, &(op, _))| {
            let cond = match op {
                901 | -901 => format!("op = {{ {op} }}"),
                _ if op < 0 => format!("draw = function() return not ms.option({}) end", -op),
                _ => format!("draw = function() return ms.option({op}) end"),
            };
            format!(
                "{{ id = \"dot\", {cond}, dst = {{ {{ x = 0, y = {}, w = 8, h = 8 }} }} }}",
                y(i)
            )
        })
        .collect();
    let json = format!(r#"{PROPERTY} "destination": [{}]"#, json_dsts.join(", "));
    let lua = format!("skin.destination = {{ {} }}", lua_dsts.join(", "));
    let mut want: Vec<f32> = OPTIONS
        .iter()
        .enumerate()
        .filter(|(_, (_, on))| *on)
        .map(|(i, _)| top(y(i), 8))
        .collect();
    want.sort_by(f32::total_cmp);
    for (path, (skin, report, _dir)) in
        ["json", "lua"]
            .into_iter()
            .zip(both_with(&json, LUA_PROPERTY, &lua))
    {
        assert_eq!(Dec::new(skin).tops(0), want, "{path}");
        let off = OPTIONS.iter().filter(|(_, on)| !on).count();
        assert_eq!(
            notes(&report),
            vec![(Severity::Ignored, NoteKind::Ignored { field: "op" }); off],
            "{path}"
        );
    }
}

#[test]
fn other_built_in_options_are_unsupported() {
    for id in [180, 184, 190, 195] {
        let json = format!(
            r#""destination": [{{"id": "dot", "op": [{id}], "dst": [{{"x": 0, "y": 100, "w": 8, "h": 8}}]}},
                {{"id": "lab", "dst": [{{"x": 0, "y": 200, "w": 8, "h": 8}}]}}]"#
        );
        let lua = format!(
            "skin.destination = {{ {{ id = \"dot\", draw = function() return ms.option({id}) end, \
             dst = {{ {{ x = 0, y = 100, w = 8, h = 8 }} }} }}, \
             {{ id = \"lab\", dst = {{ {{ x = 0, y = 200, w = 8, h = 8 }} }} }} }}"
        );
        for (path, (skin, report, _dir)) in ["json", "lua"].into_iter().zip(both(&json, &lua)) {
            let unsupported = NoteKind::UnsupportedProperty {
                kind: PropertyKind::Boolean,
                id: Some(id),
            };
            assert!(
                report.notes.iter().any(|n| n.kind == unsupported),
                "{path} {id}: {:?}",
                report.notes
            );
            assert_eq!(Dec::new(skin).tops(0), [top(200, 8)], "{path} {id}");
        }
    }
}

#[test]
fn a_lua_decision_skin_reads_the_constants_while_it_loads() {
    let pre = "local x = 0\n\
               if ms.option(50) and not ms.option(51) and ms.option(160) \
               and not ms.option(161) and not ms.option(32) and not ms.option(33) \
               and not ms.option(290) and ms.option(-290) and not ms.option(1008) \
               and not ms.option(283) and not ms.option(289) and not ms.option(164) \
               and not ms.option(280) and ms.option(-51) then x = 300 end";
    let body =
        "skin.destination = { { id = \"dot\", dst = { { x = x, y = 100, w = 8, h = 8 } } } }";
    let d = lua_folder(pre, body);
    let i = lua_decision(d.path()).unwrap_or_else(|e| panic!("{e}"));
    assert!(i.facts.reads.is_empty(), "{:?}", i.facts.reads);
    let mut dec = Dec::new(i.imported.skin);
    let quads = dec.frame(0);
    assert_eq!(quads.len(), 1);
    assert_eq!(quads[0].rect[0], 300.0);
    let d = lua_folder("local c = ms.option(180)", body);
    let base = ImportFacts::base(ScreenKind::Decision, Fact::Known(false));
    match lua_outcome(d.path(), &base) {
        Ok(LuaOutcome::Pending(p)) => assert_eq!(p.pending, FactId::JudgeClass),
        other => panic!("{other:?}"),
    }
    let d = lua_folder(
        "local x = (ms.option(181) and not ms.option(180) and not ms.option(182) \
         and not ms.option(183) and not ms.option(184)) and 300 or 0",
        body,
    );
    let known = ImportFacts {
        judge_class: Fact::Known(Some(JudgeClass::Hard)),
        ..ImportFacts::unavailable(ScreenKind::Decision)
    };
    let Ok(LuaOutcome::Imported(i)) = lua_outcome(d.path(), &known) else {
        panic!("a known class imports");
    };
    assert!(
        !i.facts.reads.is_empty() && i.facts.reads.iter().all(|r| r.fact == FactId::JudgeClass),
        "{:?}",
        i.facts.reads
    );
    assert_eq!(Dec::new(i.imported.skin).frame(0)[0].rect[0], 300.0);
    let d = lua_folder("local c = ms.option(190)", body);
    let r = lua_outcome(d.path(), &base);
    assert!(r.is_err(), "{:?}", r.map(|_| ()));
}

fn timing(top: &str, lua: &str) -> [(DecisionTiming, Report); 2] {
    let body = format!(r#"{top} "destination": [{{"id": "dot", "dst": [{{"w": 8, "h": 8}}]}}]"#);
    let lua_body = format!(
        "{lua}\nskin.destination = {{ {{ id = \"dot\", dst = {{ {{ w = 8, h = 8 }} }} }} }}"
    );
    both(&body, &lua_body).map(|(s, r, _)| (s.decision_timing(), r))
}

fn clamps(r: &Report) -> Vec<(Severity, NoteKind)> {
    r.notes
        .iter()
        .filter(|n| matches!(n.kind, NoteKind::DecisionClamped { .. }))
        .map(|n| (n.severity, n.kind))
        .collect()
}

#[test]
fn a_decision_skin_declares_its_timing_clamped() {
    let ms = |n: i64| TimeUs(n * 1_000);
    let t = |scene, fadeout, input| DecisionTiming {
        scene,
        fadeout,
        input,
    };
    let clamped = |field, declared_ms| {
        (
            Severity::Deviation,
            NoteKind::DecisionClamped { field, declared_ms },
        )
    };
    let max = i32::MAX;
    for (json, lua, want, notes) in [
        ("", "", t(ms(0), ms(0), ms(0)), vec![]),
        (
            r#""scene": 2500, "fadeout": 500, "input": 500,"#,
            "skin.scene = 2500 skin.fadeout = 500 skin.input = 500",
            t(ms(2_500), ms(500), ms(500)),
            vec![],
        ),
        (
            r#""scene": -1, "fadeout": -5, "input": -9,"#,
            "skin.scene = -1 skin.fadeout = -5 skin.input = -9",
            t(ms(0), ms(0), ms(0)),
            vec![],
        ),
        (
            r#""scene": 10000, "fadeout": 10000, "input": 20000,"#,
            "skin.scene = 10000 skin.fadeout = 10000 skin.input = 20000",
            t(ms(10_000), ms(10_000), ms(20_000)),
            vec![],
        ),
        (
            r#""scene": 10001, "fadeout": 400,"#,
            "skin.scene = 10001 skin.fadeout = 400",
            t(ms(10_000), ms(400), ms(0)),
            vec![clamped("scene", 10_001)],
        ),
        (
            r#""scene": 300, "fadeout": 10001,"#,
            "skin.scene = 300 skin.fadeout = 10001",
            t(ms(300), ms(10_000), ms(0)),
            vec![clamped("fadeout", 10_001)],
        ),
        (
            &format!(r#""scene": {max}, "fadeout": {max},"#),
            &format!("skin.scene = {max} skin.fadeout = {max}"),
            t(ms(10_000), ms(10_000), ms(0)),
            vec![clamped("fadeout", max), clamped("scene", max)],
        ),
    ] {
        for (path, (got, report)) in ["json", "lua"].into_iter().zip(timing(json, lua)) {
            assert_eq!(got, want, "{path}: {json}");
            let mut c = clamps(&report);
            c.sort_by_key(|n| format!("{n:?}"));
            assert_eq!(c, notes, "{path}: {json}");
        }
    }
    assert_eq!(MAX_DECISION_PHASE, ms(10_000));
    let d = folder(r#""scene": "abc", "destination": []"#);
    assert!(matches!(
        import_decision(d.path()),
        Err(ImportError::Type { .. })
    ));
}

#[test]
fn what_the_decision_does_not_show_is_noted() {
    let json = r#""value": [{"id": "ex", "src": "s", "x": 0, "y": 32, "w": 40, "h": 8, "divx": 10, "digit": 4, "ref": 71}],
        "judgegraph": [{"id": "jg", "type": 0}],
        "judge": [{"id": "jd"}],
        "slider": [{"id": "sl", "src": "s", "x": 0, "y": 0, "w": 8, "h": 8, "angle": 0, "range": 10, "type": 0}],
        "imageset": [{"id": "clr", "ref": 370, "images": ["b0", "b1"]},
                     {"id": "set", "images": ["b5", "b1"]},
                     {"id": "acted", "act": 15, "images": ["lab"]}],
        "destination": [
            {"id": "ex", "dst": [{"x": 0, "y": 100, "w": 4, "h": 8}]},
            {"id": "jg", "dst": [{"x": 0, "y": 110, "w": 8, "h": 8}]},
            {"id": "sl", "dst": [{"x": 0, "y": 120, "w": 8, "h": 8}]},
            {"id": "clr", "dst": [{"x": 0, "y": 130, "w": 8, "h": 8}]},
            {"id": "set", "dst": [{"x": 0, "y": 140, "w": 8, "h": 8}]},
            {"id": "acted", "dst": [{"x": 0, "y": 150, "w": 8, "h": 8}]},
            {"id": "bar", "timer": 2, "dst": [{"x": 0, "y": 160, "w": 8, "h": 8}]},
            {"id": "b0", "timer": 1, "dst": [{"x": 0, "y": 170, "w": 8, "h": 8}]},
            {"id": "b1", "timer": 0, "dst": [{"x": 0, "y": 180, "w": 8, "h": 8}]},
            {"id": "lamp", "timer": 41, "dst": [{"x": 0, "y": 190, "w": 8, "h": 8}]},
            {"id": "dot", "timer": 2, "dst": [{"x": 0, "y": 200, "w": 8, "h": 8}]},
            {"id": "jd", "dst": [{"x": 0, "y": 210, "w": 8, "h": 8}]}]"#;
    let lua = "skin.value = { { id = \"ex\", src = \"s\", x = 0, y = 32, w = 40, h = 8, divx = 10, digit = 4, \
                 value = function() return ms.number(71) end } }\n\
               skin.judgegraph = { { id = \"jg\", type = 0 } }\n\
               skin.judge = { { id = \"jd\" } }\n\
               skin.slider = { { id = \"sl\", src = \"s\", x = 0, y = 0, w = 8, h = 8, angle = 0, range = 10, type = 0 } }\n\
               skin.imageset = { { id = \"clr\", value = function() return ms.event_index(370) end, images = { \"b0\", \"b1\" } }, \
                 { id = \"set\", images = { \"b5\", \"b1\" } }, \
                 { id = \"acted\", act = 15, images = { \"lab\" } } }\n\
               skin.destination = {\n\
                 { id = \"ex\", dst = { { x = 0, y = 100, w = 4, h = 8 } } },\n\
                 { id = \"jg\", dst = { { x = 0, y = 110, w = 8, h = 8 } } },\n\
                 { id = \"sl\", dst = { { x = 0, y = 120, w = 8, h = 8 } } },\n\
                 { id = \"clr\", dst = { { x = 0, y = 130, w = 8, h = 8 } } },\n\
                 { id = \"set\", dst = { { x = 0, y = 140, w = 8, h = 8 } } },\n\
                 { id = \"acted\", dst = { { x = 0, y = 150, w = 8, h = 8 } } },\n\
                 { id = \"bar\", timer = 2, dst = { { x = 0, y = 160, w = 8, h = 8 } } },\n\
                 { id = \"b0\", timer = 1, dst = { { x = 0, y = 170, w = 8, h = 8 } } },\n\
                 { id = \"b1\", timer = 0, dst = { { x = 0, y = 180, w = 8, h = 8 } } },\n\
                 { id = \"lamp\", timer = 41, dst = { { x = 0, y = 190, w = 8, h = 8 } } },\n\
                 { id = \"dot\", draw = function() return ms.timer(2) ~= ms.timer_off_value end, \
                   dst = { { x = 0, y = 200, w = 8, h = 8 } } },\n\
                 { id = \"jd\", dst = { { x = 0, y = 210, w = 8, h = 8 } } } }";
    let [(json_skin, json_report, _j), (lua_skin, lua_report, _l)] = both(json, lua);
    let dropped = |object| (Severity::Dropped, NoteKind::Unsupported { object });
    let n = notes(&json_report);
    for want in [
        dropped(Object::Value),
        dropped(Object::JudgeGraph),
        dropped(Object::Slider),
        (Severity::Ignored, NoteKind::Ignored { field: "act" }),
        (Severity::Ignored, NoteKind::UndefinedObject),
    ] {
        assert!(n.contains(&want), "{want:?} in {n:?}");
    }
    let mut frames = Vec::new();
    for skin in [json_skin, lua_skin] {
        let mut d = Dec::new(skin);
        let before = d.drawn(0);
        d.timers.fadeout = Some(TimeUs(0));
        let after = d.drawn(0);
        frames.push((before, after));
    }
    let (before, after) = &frames[0];
    let b5 = ([20_u8, 4_u8], top(140, 8));
    let lab = ([36, 4], top(150, 8));
    let bar = ([44, 4], top(160, 8));
    assert_eq!(before, &vec![b5, lab]);
    let dot = ([52, 4], top(200, 8));
    assert_eq!(after, &vec![b5, lab, bar, dot]);
    assert_eq!(frames[0], frames[1], "json and lua draw alike");
    let index = |r: &Report| {
        let (i, rest): (Vec<_>, Vec<_>) = notes(r).into_iter().partition(|(_, k)| {
            matches!(
                k,
                NoteKind::UnsupportedProperty {
                    kind: PropertyKind::ImageIndex,
                    id: Some(370),
                } | NoteKind::Callback {
                    field: "value",
                    why: skin_beatoraja::lua::Unsupported::Unmapped { id: 370, .. },
                }
            )
        });
        (i.len(), rest)
    };
    let (json_index, json_rest) = index(&json_report);
    let (lua_index, lua_rest) = index(&lua_report);
    assert_eq!((json_index, lua_index), (1, 1));
    assert_eq!(json_rest, lua_rest);
}

#[test]
fn a_built_in_wins_over_a_configured_option_of_its_id() {
    let json = r#""property": [{"name": "m", "item": [{"name": "on", "op": 32}], "def": "on"}],
        "destination": [
            {"id": "dot", "op": [32], "dst": [{"x": 0, "y": 100, "w": 8, "h": 8}]},
            {"id": "lab", "op": [-32], "dst": [{"x": 0, "y": 200, "w": 8, "h": 8}]}]"#;
    let header =
        "property = { { name = \"m\", item = { { name = \"on\", op = 32 } }, def = \"on\" } },";
    let lua = "skin.destination = { \
        { id = \"dot\", op = { 32 }, dst = { { x = 0, y = 100, w = 8, h = 8 } } }, \
        { id = \"lab\", op = { -32 }, dst = { { x = 0, y = 200, w = 8, h = 8 } } } }";
    for (path, (skin, _, _dir)) in ["json", "lua"]
        .into_iter()
        .zip(both_with(json, header, lua))
    {
        assert_eq!(Dec::new(skin).tops(0), [top(200, 8)], "{path}");
    }
}

#[test]
fn decision_timer_1_starts_at_input() {
    let choice = TimeUs(7_000_000);
    let timing = DecisionTiming {
        scene: TimeUs(2_500_000),
        fadeout: TimeUs(500_000),
        input: TimeUs(700_000),
    };
    let at = |us: i64| TimeUs(choice.0 + us);
    let check = |mut d: Dec, what: &str| {
        for (us, want) in [
            (0, vec![]),
            (699_999, vec![]),
            (700_000, vec![top(110, 8)]),
            (2_500_000, vec![top(110, 8), top(120, 8)]),
        ] {
            d.timers = DecisionTimers::at(choice, &timing, at(us));
            let mut want = want;
            want.sort_by(f32::total_cmp);
            assert_eq!(d.tops_at(at(us)), want, "{what} at {us} µs");
        }
        d.timers = DecisionTimers::at(choice, &timing, at(700_000));
        assert_eq!(d.timers.input, Some(at(700_000)), "{what}");
    };
    let json = r#""input": 700, "scene": 2500, "fadeout": 500,
        "customTimers": [{"id": 10000, "timer": 0}, {"id": 10001, "timer": 1},
                         {"id": 10002, "timer": 2}],
        "destination": [
            {"id": "b0", "timer": 10000, "dst": [{"x": 0, "y": 100, "w": 8, "h": 8}]},
            {"id": "b1", "timer": 10001, "dst": [{"x": 0, "y": 110, "w": 8, "h": 8}]},
            {"id": "bar", "timer": 10002, "dst": [{"x": 0, "y": 120, "w": 8, "h": 8}]}]"#;
    let d = folder(json);
    let imported = import_decision(d.path()).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(imported.skin.decision_timing(), timing);
    check(Dec::new(imported.skin), "json alias");
    let direct = r#""input": 700, "scene": 2500, "fadeout": 500,
        "destination": [
            {"id": "b0", "timer": 0, "dst": [{"x": 0, "y": 100, "w": 8, "h": 8}]},
            {"id": "b1", "timer": 1, "dst": [{"x": 0, "y": 110, "w": 8, "h": 8}]},
            {"id": "bar", "timer": 2, "dst": [{"x": 0, "y": 120, "w": 8, "h": 8}]}]"#;
    let d = folder(direct);
    check(
        Dec::new(
            import_decision(d.path())
                .unwrap_or_else(|e| panic!("{e}"))
                .skin,
        ),
        "json",
    );
    let lua = "skin.input = 700 skin.scene = 2500 skin.fadeout = 500 \
        skin.destination = { \
        { id = \"b0\", draw = function() return ms.timer(0) ~= ms.timer_off_value end, \
          dst = { { x = 0, y = 100, w = 8, h = 8 } } }, \
        { id = \"b1\", draw = function() return ms.timer(1) ~= ms.timer_off_value end, \
          dst = { { x = 0, y = 110, w = 8, h = 8 } } }, \
        { id = \"bar\", draw = function() return ms.timer(2) ~= ms.timer_off_value end, \
          dst = { { x = 0, y = 120, w = 8, h = 8 } } } }";
    let d = lua_folder("", lua);
    check(
        Dec::new(
            lua_decision(d.path())
                .unwrap_or_else(|e| panic!("{e}"))
                .imported
                .skin,
        ),
        "lua",
    );
}

#[test]
fn a_decision_concatenation_keeps_its_outcome() {
    let l = lua_folder_with(
        "",
        "",
        "skin.text = { { id = \"c\", font = \"f\", size = 8, value = function() return \"x\" .. 50.5 end } }\n\
         skin.destination = { { id = \"c\", dst = { { x = 200, y = 100, w = 300, h = 8 } } } }",
    );
    let i = lua_decision(l.path()).unwrap();
    assert_eq!(
        i.callbacks,
        [skin_beatoraja::lua::Disposition::Replaced(
            skin_beatoraja::lua::Unsupported::Construct("..")
        )]
    );
}
