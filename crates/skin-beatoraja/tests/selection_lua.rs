mod common;

use common::selection::{DIGITS, IMAGES, SET, Sel, TEXT_T, best, chart, folder_row, view};
use skin_beatoraja::lua::Disposition;
use skin_beatoraja::{
    Cancel, Config, ImportFacts, LuaOutcome, NoteKind, PropertyKind, read_lua_header,
};
use skin_model::ScreenKind;

fn json_body() -> String {
    format!(
        r#""imageset": [{SET}], "text": [{TEXT_T}],
           "value": [{{"id": "ex", {DIGITS}, "digit": 4, "ref": 71}},
                     {{"id": "ep", {DIGITS}, "digit": 4, "ref": 354}}],
           "songlist": {{"id": "list", "center": 0,
               "liston": [{{"id": "set", "dst": [{{"x": 0, "y": 900, "w": 300, "h": 40}}]}}],
               "listoff": [{{"id": "set", "dst": [{{"x": 0, "y": 900, "w": 300, "h": 40}}]}}],
               "text": [{{"id": "t", "dst": [{{"x": 0, "y": 0, "w": 100, "h": 10}}]}}]}},
           "destination": [{{"id": "list", "dst": [{{"x": 0, "y": 0, "w": 0, "h": 0}}]}},
               {{"id": "ex", "dst": [{{"x": 0, "y": 100, "w": 4, "h": 8}}]}},
               {{"id": "ep", "dst": [{{"x": 0, "y": 200, "w": 4, "h": 8}}]}},
               {{"id": "dot", "op": [2], "dst": [{{"x": 500, "y": 0, "w": 8, "h": 8}}]}},
               {{"id": "lab", "draw": 625, "dst": [{{"x": 600, "y": 0, "w": 8, "h": 8}}]}}]"#
    )
}

fn lua_entry() -> String {
    let images: String = [
        ("b0", 0),
        ("b1", 8),
        ("b5", 16),
        ("lamp", 24),
        ("lab", 32),
        ("bar", 40),
        ("dot", 48),
    ]
    .iter()
    .map(|(id, x)| format!("{{ id = \"{id}\", src = \"s\", x = {x}, y = 0, w = 8, h = 8 }}"))
    .collect::<Vec<_>>()
    .join(", ");
    let _ = IMAGES;
    format!(
        "local skin = {{ type = 5, name = \"t\", w = 1920, h = 1080 }}\n\
         if not skin_config then return skin end\n\
         local ms = require(\"main_state\")\n\
         skin.source = {{ {{ id = \"s\", path = \"s.png\" }} }}\n\
         skin.font = {{ {{ id = \"f\", path = \"f.ttf\" }} }}\n\
         skin.image = {{ {images} }}\n\
         skin.imageset = {{ {{ id = \"set\", images = {{ \"b0\", \"b1\", \"b0\", \"b0\", \"b0\", \"b5\" }} }} }}\n\
         skin.text = {{ {{ id = \"t\", font = \"f\", size = 10, ref = 10 }} }}\n\
         skin.value = {{\n\
           {{ id = \"ex\", src = \"s\", x = 0, y = 32, w = 40, h = 8, divx = 10, digit = 4,\n\
             value = function() return ms.number(71) end }},\n\
           {{ id = \"ep\", src = \"s\", x = 0, y = 32, w = 40, h = 8, divx = 10, digit = 4,\n\
             value = function() return ms.number(354) end }} }}\n\
         skin.songlist = {{ id = \"list\", center = 0,\n\
           liston = {{ {{ id = \"set\", dst = {{ {{ x = 0, y = 900, w = 300, h = 40 }} }} }} }},\n\
           listoff = {{ {{ id = \"set\", dst = {{ {{ x = 0, y = 900, w = 300, h = 40 }} }} }} }},\n\
           text = {{ {{ id = \"t\", dst = {{ {{ x = 0, y = 0, w = 100, h = 10 }} }} }} }} }}\n\
         skin.destination = {{\n\
           {{ id = \"list\", dst = {{ {{ x = 0, y = 0, w = 0, h = 0 }} }} }},\n\
           {{ id = \"ex\", dst = {{ {{ x = 0, y = 100, w = 4, h = 8 }} }} }},\n\
           {{ id = \"ep\", dst = {{ {{ x = 0, y = 200, w = 4, h = 8 }} }} }},\n\
           {{ id = \"dot\", op = {{ function() return ms.option(2) end }},\n\
             dst = {{ {{ x = 500, y = 0, w = 8, h = 8 }} }} }},\n\
           {{ id = \"lab\", draw = function() return ms.option(625) end,\n\
             dst = {{ {{ x = 600, y = 0, w = 8, h = 8 }} }} }} }}\n\
         return skin\n"
    )
}

#[test]
fn lua_reads_and_json_fields_draw_the_same_frames() {
    let j = common::selection::folder(&json_body());
    let json = common::selection::import_selection(j.path()).unwrap();
    let l = common::selection::folder("");
    common::write(l.path(), "s.luaskin", lua_entry().as_bytes());
    let cancel = Cancel::new();
    let h = read_lua_header(l.path(), "s.luaskin", &cancel).unwrap();
    let facts = ImportFacts::unavailable(ScreenKind::Selection);
    let lua = match h
        .import(&Config::defaults(h.header()), &facts, &cancel)
        .unwrap()
    {
        LuaOutcome::Imported(i) => i,
        LuaOutcome::Pending(p) => panic!("{p:?}"),
    };
    let lowered = lua
        .callbacks
        .iter()
        .filter(|d| **d == Disposition::Lowered)
        .count();
    assert_eq!(lowered, 3, "{:?}", lua.callbacks);
    let dropped = |r: &skin_beatoraja::Report| -> Vec<_> {
        r.notes
            .iter()
            .filter(|n| n.severity == skin_beatoraja::Severity::Dropped)
            .map(|n| n.kind)
            .collect()
    };
    let note = NoteKind::UnsupportedProperty {
        kind: PropertyKind::Integer,
        id: Some(354),
    };
    assert_eq!(dropped(&json.report), [note]);
    assert_eq!(dropped(&lua.imported.report), [note]);
    let mut a = Sel::new(json.skin);
    let mut b = Sel::new(lua.imported.skin);
    let mut row = chart("a");
    row.score = best(321, 0, 1);
    for v in [
        view(vec![row], Some(0), Some(500), None),
        view(vec![folder_row("f", 2)], Some(0), None, None),
    ] {
        a.view(&v);
        b.view(&v);
        assert_eq!(a.frame(0), b.frame(0));
        assert_eq!(a.batch.runs(), b.batch.runs());
    }
    let mut row = chart("a");
    row.score = best(321, 0, 1);
    a.view(&view(vec![row], Some(0), Some(500), None));
    assert_eq!(a.digits(0), "321");
}

fn import_lua_in(
    l: &tempfile::TempDir,
    entry: &str,
) -> Result<skin_beatoraja::LuaImported, skin_beatoraja::ImportError> {
    common::write(l.path(), "s.luaskin", entry.as_bytes());
    let cancel = Cancel::new();
    let h = read_lua_header(l.path(), "s.luaskin", &cancel)?;
    let facts = ImportFacts::unavailable(ScreenKind::Selection);
    match h.import(&Config::defaults(h.header()), &facts, &cancel)? {
        LuaOutcome::Imported(i) => Ok(i),
        LuaOutcome::Pending(p) => panic!("{p:?}"),
    }
}

fn import_lua(entry: &str) -> Result<skin_beatoraja::LuaImported, skin_beatoraja::ImportError> {
    import_lua_in(&common::selection::folder(""), entry)
}

fn lua_skin(on: &str, more: &str) -> String {
    format!(
        "local skin = {{ type = 5, name = \"t\", w = 1920, h = 1080 }}\n\
         if not skin_config then return skin end\n\
         local ms = require(\"main_state\")\n\
         skin.source = {{ {{ id = \"s\", path = \"s.png\" }} }}\n\
         skin.font = {{ {{ id = \"f\", path = \"f.ttf\" }} }}\n\
         skin.image = {{ {{ id = \"b0\", src = \"s\", x = 0, y = 0, w = 8, h = 8 }},\n\
           {{ id = \"b1\", src = \"s\", x = 8, y = 0, w = 8, h = 8 }} }}\n\
         skin.imageset = {{ {{ id = \"set\", images = {{ \"b0\" }} }} }}\n\
         skin.text = {{ {{ id = \"t\", font = \"f\", size = 10, ref = 10 }} }}\n\
         skin.songlist = {{ id = \"list\", center = 0,\n\
           liston = {{ {{ id = \"set\", {on} dst = {{ {{ x = 0, y = 900, w = 300, h = 40 }} }} }} }},\n\
           listoff = {{ {{ id = \"set\", dst = {{ {{ x = 0, y = 900, w = 300, h = 40 }} }} }} }},\n\
           text = {{ {{ id = \"t\", dst = {{ {{ x = 0, y = 0, w = 100, h = 10 }} }} }} }} }}\n\
         skin.destination = {{ {{ id = \"list\", dst = {{ {{ x = 0, y = 0, w = 0, h = 0 }} }} }} }}\n\
         {more}\n\
         return skin\n"
    )
}

#[test]
fn a_lua_draw_known_false_folds_as_json_does() {
    let entry = lua_skin("draw = function() return ms.option(625) end,", "");
    match import_lua(&entry) {
        Err(skin_beatoraja::ImportError::Essential {
            part: skin_beatoraja::EssentialPart::SelectedRow,
            ..
        }) => {}
        other => panic!("{:?}", other.map(|i| i.callbacks)),
    }
    import_lua(&lua_skin("draw = function() return ms.option(2) end,", "")).unwrap();
    let composed = "function() return not ms.option(50) end";
    for (on, more, part) in [
        (
            format!("draw = {composed},"),
            String::new(),
            skin_beatoraja::EssentialPart::SelectedRow,
        ),
        (
            String::new(),
            format!("skin.songlist.text[1].draw = {composed}"),
            skin_beatoraja::EssentialPart::RowTitle,
        ),
        (
            String::new(),
            format!("skin.destination[1].draw = {composed}"),
            skin_beatoraja::EssentialPart::SongList,
        ),
    ] {
        match import_lua(&lua_skin(&on, &more)) {
            Err(skin_beatoraja::ImportError::Essential { part: p, .. }) => assert_eq!(p, part),
            other => panic!("{part:?}: {:?}", other.map(|i| i.callbacks)),
        }
    }
}

#[test]
fn lua_timer_reads_take_the_selection_timers() {
    let more = "table.insert(skin.destination, { id = \"b1\",\n\
                  draw = function() return ms.timer(11) ~= ms.timer_off_value end,\n\
                  dst = { { x = 700, y = 0, w = 8, h = 8 } } })";
    let l = common::selection::folder("");
    let i = import_lua_in(&l, &lua_skin("", more)).unwrap();
    assert_eq!(
        i.callbacks
            .iter()
            .filter(|d| **d == Disposition::Lowered)
            .count(),
        1,
        "{:?}",
        i.callbacks
    );
    let mut s = Sel::new(i.imported.skin);
    s.view(&view(vec![chart("a")], Some(0), None, None));
    let drawn = |s: &mut Sel| s.drawn(0).iter().any(|(_, r)| r[0] == 700.0);
    assert!(!drawn(&mut s));
    s.timers.change = Some(bms_model::TimeUs(0));
    assert!(drawn(&mut s));
}

#[test]
fn lua_reads_take_the_selection_text_and_index_bridges() {
    let more = "table.insert(skin.text, { id = \"q\", font = \"f\", size = 10,\n\
                  value = function() return ms.text(30) end })\n\
                table.insert(skin.text, { id = \"pl\", font = \"f\", size = 10,\n\
                  value = function() return ms.text(1000) end })\n\
                table.insert(skin.destination, { id = \"pl\", dst = { { x = 0, y = 20, w = 100, h = 10 } } })\n\
                table.insert(skin.text, { id = \"tn\", font = \"f\", size = 10,\n\
                  value = function() return ms.text(205) end })\n\
                table.insert(skin.destination, { id = \"tn\", dst = { { x = 0, y = 40, w = 100, h = 10 } } })\n\
                table.insert(skin.imageset, { id = \"ct\",\n\
                  images = { \"b0\", \"b0\", \"b0\", \"b0\", \"b0\", \"b1\" },\n\
                  value = function() return ms.event_index(370) end })\n\
                table.insert(skin.destination, { id = \"q\", dst = { { x = 0, y = 0, w = 100, h = 10 } } })\n\
                table.insert(skin.destination, { id = \"ct\", dst = { { x = 700, y = 0, w = 8, h = 8 } } })";
    let l = common::selection::folder("");
    let i = import_lua_in(&l, &lua_skin("", more)).unwrap();
    assert_eq!(
        i.callbacks
            .iter()
            .filter(|d| **d == Disposition::Lowered)
            .count(),
        4,
        "{:?}",
        i.callbacks
    );
    let mut s = Sel::new(i.imported.skin);
    let mut row = chart("a");
    row.score = best(1, 0, 1);
    let mut v = view(vec![row], Some(0), None, None);
    v.query = "Q".to_owned();
    v.place = skin_model::SelectionPlace::Folder(vec!["X".to_owned()]);
    s.view(&v);
    let (texts, _) = s.requests();
    assert!(texts.iter().any(|(_, t)| t == "Q"), "{texts:?}");
    assert!(texts.iter().any(|(_, t)| t == "X > "), "{texts:?}");
    assert!(texts.iter().any(|(_, t)| t == "P5"), "{texts:?}");
    let at_700: Vec<[u8; 2]> = s
        .drawn(0)
        .into_iter()
        .filter(|(_, r)| r[0] == 700.0)
        .map(|(t, _)| t)
        .collect();
    assert_eq!(at_700, [common::selection::B1]);
    s.view(&view(vec![chart("u")], Some(0), None, None));
    assert!(s.drawn(0).iter().all(|(_, r)| r[0] != 700.0));
}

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

#[test]
fn json_numbers_20_to_29_read_the_application_readouts() {
    for (prop, want) in [
        (r#""ref": 27"#, "1"),
        (r#""value": "boottime_minute""#, "2"),
        (r#""ref": 29"#, "5"),
        (r#""ref": 21"#, "2026"),
        (r#""value": "current_fps""#, "59"),
        (r#""ref": 26"#, "58"),
    ] {
        let body = format!(
            r#""imageset": [{SET}], "text": [{TEXT_T}],
               "value": [{{"id": "v", {DIGITS}, "digit": 4, {prop}}}],
               "songlist": {{"id": "list", "center": 0,
                   "liston": [{{"id": "set", "dst": [{{"x": 0, "y": 900, "w": 300, "h": 40}}]}}],
                   "listoff": [{{"id": "set", "dst": [{{"x": 0, "y": 900, "w": 300, "h": 40}}]}}],
                   "text": [{{"id": "t", "dst": [{{"x": 0, "y": 0, "w": 100, "h": 10}}]}}]}},
               "destination": [{{"id": "list", "dst": [{{"x": 0, "y": 0, "w": 0, "h": 0}}]}},
                   {{"id": "v", "dst": [{{"x": 0, "y": 100, "w": 4, "h": 8}}]}}]"#
        );
        let d = common::selection::folder(&body);
        let imported = common::selection::import_selection(d.path()).unwrap();
        assert!(
            imported.report.notes.is_empty(),
            "{prop}: {:?}",
            imported.report.notes
        );
        let mut s = Sel::new(imported.skin);
        s.view(&view(vec![chart("a")], Some(0), None, None));
        s.app = APP;
        assert_eq!(s.digits(0), want, "{prop}");
    }
}

#[test]
fn a_lua_number_27_lowers_to_the_uptime_hours() {
    let more = "table.insert(skin.destination, { id = \"b1\",\n\
                  draw = function() return ms.number(27) == 1 end,\n\
                  dst = { { x = 700, y = 0, w = 8, h = 8 } } })\n\
                table.insert(skin.destination, { id = \"b1\",\n\
                  draw = function() return ms.number(354) == 0 end,\n\
                  dst = { { x = 800, y = 0, w = 8, h = 8 } } })";
    let l = common::selection::folder("");
    let i = import_lua_in(&l, &lua_skin("", more)).unwrap();
    assert_eq!(
        i.callbacks
            .iter()
            .filter(|d| **d == Disposition::Lowered)
            .count(),
        1,
        "{:?}",
        i.callbacks
    );
    let omitted = NoteKind::UnsupportedProperty {
        kind: PropertyKind::Integer,
        id: Some(354),
    };
    assert!(
        i.imported.report.notes.iter().any(|n| n.kind == omitted),
        "{:?}",
        i.imported.report.notes
    );
    let mut s = Sel::new(i.imported.skin);
    s.view(&view(vec![chart("a")], Some(0), None, None));
    let drawn = |s: &mut Sel| s.drawn(0).iter().any(|(_, r)| r[0] == 700.0);
    s.app = APP;
    assert!(drawn(&mut s));
    s.app.uptime_us = 7_200_000_000;
    assert!(!drawn(&mut s));
}

#[test]
fn lua_actions_take_the_json_import() {
    use skin_model::{Button, PointerHit};
    let more = "table.insert(skin.image, { id = \"a\", src = \"s\", x = 48, y = 0, w = 8, h = 8, act = 15, click = 2 })\n\
                table.insert(skin.image, { id = \"t\", src = \"s\", x = 48, y = 0, w = 8, h = 8, act = 12, click = 3 })\n\
                table.insert(skin.image, { id = \"x\", src = \"s\", x = 48, y = 0, w = 8, h = 8,\n\
                  act = function() ms.event_exec(15) end })\n\
                table.insert(skin.imageset, { id = \"is\", images = { \"b0\", \"b1\" }, act = 315, click = 1 })\n\
                table.insert(skin.destination, { id = \"a\", dst = { { x = 0, y = 0, w = 100, h = 100 } } })\n\
                table.insert(skin.destination, { id = \"t\", dst = { { x = 200, y = 0, w = 100, h = 100 } } })\n\
                table.insert(skin.destination, { id = \"x\", dst = { { x = 400, y = 0, w = 100, h = 100 } } })\n\
                table.insert(skin.destination, { id = \"is\", dst = { { x = 600, y = 0, w = 100, h = 100 } } })\n\
                table.insert(skin.destination, { id = \"b1\", mouseRect = { x = 0, y = 0, w = 100, h = 50 },\n\
                  dst = { { x = 800, y = 0, w = 100, h = 100 } } })\n\
                table.insert(skin.destination, { id = \"b1\",\n\
                  draw = function() ms.event_exec(15) return true end,\n\
                  dst = { { x = 1000, y = 0, w = 100, h = 100 } } })";
    let l = common::selection::folder("");
    let i = import_lua_in(&l, &lua_skin("", more)).unwrap();
    let notes: Vec<NoteKind> = i.imported.report.notes.iter().map(|n| n.kind).collect();
    assert!(
        notes.contains(&NoteKind::Ignored { field: "act" }),
        "{notes:?}"
    );
    assert!(
        !notes.contains(&NoteKind::UnsupportedField { field: "mouseRect" }),
        "{notes:?}"
    );
    let mut s = Sel::new(i.imported.skin);
    s.view(&view(vec![chart("a")], Some(0), None, None));
    s.frame(0);
    let hit = |s: &Sel, at| s.skin.hit_at(&s.sel, at, [1_920, 1_080], Button::Left).hit;
    let action = |event, arg| Some(PointerHit::Action { event, arg });
    assert_eq!(hit(&s, [10.0, 1_030.0]), action(15, -1));
    assert_eq!(hit(&s, [90.0, 1_030.0]), action(15, 1));
    assert_eq!(hit(&s, [250.0, 990.0]), action(12, 1));
    assert_eq!(hit(&s, [250.0, 1_070.0]), action(12, -1));
    assert_eq!(hit(&s, [650.0, 1_030.0]), action(315, -1));
    assert_eq!(hit(&s, [450.0, 1_030.0]), None);
    assert_eq!(hit(&s, [1_050.0, 1_030.0]), None);
    let b1_at_800 = |s: &mut Sel, at| {
        s.pointer = Some(at);
        s.drawn(0).iter().any(|(_, r)| r[0] == 800.0)
    };
    assert!(b1_at_800(&mut s, [850.0, 1_060.0]));
    assert!(!b1_at_800(&mut s, [850.0, 1_000.0]));
}

#[test]
fn a_lua_missing_bar_image_takes_the_json_rule() {
    let missing = "table.insert(skin.source, { id = \"m\", path = \"m.png\" })\n\
                   table.insert(skin.image, { id = \"x0\", src = \"m\", x = 0, y = 0, w = 8, h = 8 })\n\
                   table.insert(skin.imageset, { id = \"gone\", images = { \"x0\" } })\n";
    let slot = "table.insert(skin.songlist.liston, { id = \"gone\", dst = { { x = 0, y = 800, w = 300, h = 40 } } })\n\
                table.insert(skin.songlist.listoff, { id = \"gone\", dst = { { x = 0, y = 800, w = 300, h = 40 } } })";
    let l = common::selection::folder("");
    let i = import_lua_in(&l, &lua_skin("", &format!("{missing}{slot}"))).unwrap();
    let holes = i
        .imported
        .report
        .notes
        .iter()
        .filter(|n| n.kind == NoteKind::MissingAsset)
        .count();
    assert_eq!(holes, 2, "{:?}", i.imported.report);
    let mut s = Sel::new(i.imported.skin);
    s.view(&view(vec![chart("a"), chart("b")], Some(0), None, None));
    let bars: Vec<f32> = s.drawn(0).into_iter().map(|(_, r)| r[1]).collect();
    assert_eq!(bars, [140.0]);
    let center = format!("{missing}skin.imageset[1].images = {{ \"x0\" }}");
    match import_lua(&lua_skin("", &center)) {
        Err(skin_beatoraja::ImportError::Essential {
            part: skin_beatoraja::EssentialPart::SelectedRow,
            why: Some(NoteKind::MissingAsset),
            ..
        }) => {}
        other => panic!("{:?}", other.map(|i| i.imported.report)),
    }
}

#[test]
fn a_selection_concatenation_keeps_its_outcome() {
    let more = "table.insert(skin.text, { id = \"c\", font = \"f\", size = 10,\n\
                  value = function() return \"x\" .. 50.5 end })\n\
                table.insert(skin.destination, { id = \"c\", dst = { { x = 0, y = 40, w = 100, h = 10 } } })";
    let i = import_lua(&lua_skin("", more)).unwrap();
    assert_eq!(
        i.callbacks,
        [Disposition::Replaced(
            skin_beatoraja::lua::Unsupported::Construct("..")
        )]
    );
}

fn panels(skin: &skin_model::Skin) -> [bool; 3] {
    [0, 1, 2].map(|p| skin.draws_panel(p))
}

#[test]
fn json_panel_ops_draw_their_panels_when_positive() {
    let body = |ops: &[&str]| {
        let dsts: String = ops
            .iter()
            .map(|op| {
                format!(r#", {{"id": "dot", "op": [{op}], "dst": [{{"x": 500, "y": 0, "w": 8, "h": 8}}]}}"#)
            })
            .collect();
        format!(
            r#""imageset": [{SET}], "text": [{TEXT_T}],
               "songlist": {{"id": "list", "center": 0,
                   "liston": [{{"id": "set", "dst": [{{"x": 0, "y": 900, "w": 300, "h": 40}}]}}],
                   "listoff": [{{"id": "set", "dst": [{{"x": 0, "y": 900, "w": 300, "h": 40}}]}}],
                   "text": [{{"id": "t", "dst": [{{"x": 0, "y": 0, "w": 100, "h": 10}}]}}]}},
               "destination": [{{"id": "list", "dst": [{{"x": 0, "y": 0, "w": 0, "h": 0}}]}}{dsts}]"#
        )
    };
    for (ops, want) in [
        (&["21"][..], [true, false, false]),
        (&["2, 23"][..], [false, false, true]),
        (&["-22"][..], [false; 3]),
        (&["21, -22"][..], [true, false, false]),
        (&["-21, -23"][..], [false; 3]),
    ] {
        let d = common::selection::folder(&body(ops));
        let i = common::selection::import_selection(d.path()).unwrap();
        assert_eq!(panels(&i.skin), want, "{ops:?}");
    }
}

#[test]
fn lua_panel_ops_draw_their_panels_when_positive() {
    let el = |cond: &str| {
        format!(
            "table.insert(skin.destination, {{ id = \"b1\", {cond},\n\
               dst = {{ {{ x = 700, y = 0, w = 8, h = 8 }} }} }})\n"
        )
    };
    for (cond, want) in [
        ("op = { 22 }".to_owned(), [false, true, false]),
        (
            "draw = function() return ms.option(21) end".to_owned(),
            [true, false, false],
        ),
        (
            "draw = function() return not ms.option(23) end".to_owned(),
            [false; 3],
        ),
        ("op = { -21 }".to_owned(), [false; 3]),
    ] {
        let i = import_lua(&lua_skin("", &el(&cond))).unwrap();
        assert_eq!(panels(&i.imported.skin), want, "{cond}");
    }
}
