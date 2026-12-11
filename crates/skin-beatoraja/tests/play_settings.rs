mod common;

use bms_model::TimeUs;
use common::play::{Drawn, Loader, readouts_for, round};
use common::{has, import_body, write};
use skin_beatoraja::lua::Disposition;
use skin_beatoraja::{Cancel, Config, DeviationId, LuaImported, NoteKind, read_lua_header};
use skin_model::{FrameReadouts, LaneView};

fn fixed(fix: u8) -> FrameReadouts {
    FrameReadouts {
        fix_hispeed: fix,
        ..readouts_for(LaneView::NONE)
    }
}

fn frames(uvs: &skin_model::UvTable, quads: &[skin_model::Quad]) -> Vec<usize> {
    quads
        .iter()
        .map(|q| {
            uvs.frames()
                .iter()
                .position(|f| f.uv == q.uv && f.layer == q.layer)
                .expect("a frame of the sheet")
        })
        .collect()
}

fn group(index: i32) -> common::Loaded {
    import_body(&format!(
        r#""image": [{{"id": "g", "src": "a", "w": 50, "h": 20, "divx": 5, "divy": 2,
                      "len": 5, "ref": {index}}}],
           "destination": [{{"id": "g", "dst": [{{"w": 10, "h": 10}}]}}]"#
    ))
}

fn dropped(l: &common::Loaded) -> bool {
    l.report()
        .notes
        .iter()
        .any(|n| matches!(n.kind, NoteKind::UnsupportedProperty { .. }))
}

#[test]
fn index_55_selects_the_frames_hispeed_fix() {
    let l = group(55);
    assert!(!dropped(&l), "{:?}", l.report().notes);
    assert!(has(l.report(), NoteKind::Deviation(DeviationId::D4)));
    let mut d = l.drawn();
    let mut loader: Loader = group(55).loading();
    for fix in 0..=4 {
        d.readouts = Some(fixed(fix));
        let q = d.frame(1_000, &[]);
        assert_eq!(frames(&d.uvs, &q), [2 * usize::from(fix)], "play {fix}");
        loader.fix_hispeed = fix;
        let q = loader.frame(100);
        assert_eq!(
            frames(&loader.uvs, &q),
            [2 * usize::from(fix)],
            "loading {fix}"
        );
    }
}

#[test]
fn index_75_selects_off() {
    let l = group(75);
    assert!(l.report().notes.is_empty(), "{:?}", l.report().notes);
    let mut d = l.drawn();
    for fix in [0, 4] {
        d.readouts = Some(fixed(fix));
        let q = d.frame(1_000, &[]);
        assert_eq!(frames(&d.uvs, &q), [0], "{fix}");
    }
}

fn offset_number(prop: &str) -> common::Loaded {
    import_body(&format!(
        r#""value": [
             {{"id": "ex", "src": "n", "w": 120, "h": 20, "divx": 10, "digit": 1, "ref": 71}},
             {{"id": "v", "src": "n", "w": 120, "h": 20, "divx": 10, "digit": 4, {prop}}}],
           "destination": [
             {{"id": "ex", "dst": [{{"x": 0, "y": 0, "w": 12, "h": 20}}]}},
             {{"id": "v", "dst": [{{"x": 0, "y": 50, "w": 12, "h": 20}}]}}]"#
    ))
}

fn digits_of(
    glyph: &std::collections::HashMap<[u32; 4], char>,
    quads: &[skin_model::Quad],
) -> String {
    let mut cells: Vec<_> = quads
        .iter()
        .filter(|q| round(q.rect)[1] == 1_010)
        .map(|q| (round(q.rect)[0], glyph[&q.uv.map(f32::to_bits)]))
        .collect();
    cells.sort_unstable();
    cells.into_iter().map(|(_, c)| c).collect()
}

#[test]
fn number_12_shows_the_display_offset() {
    for prop in [r#""ref": 12"#, r#""value": "notesdisplaytiming""#] {
        let l = offset_number(prop);
        assert!(
            l.report().notes.is_empty(),
            "{prop}: {:?}",
            l.report().notes
        );
        let mut d = l.drawn();
        let glyph = d.ex_glyphs(1_000);
        for (us, want) in [(0, "0"), (1_000, "1"), (1_500, "1"), (15_600, "15")] {
            d.display_offset = TimeUs(us);
            assert_eq!(digits_of(&glyph, &d.frame(1_000, &[])), want, "{prop} {us}");
        }
        let mut loader: Loader = offset_number(prop).loading();
        loader.display_offset = TimeUs(15_600);
        assert_eq!(digits_of(&glyph, &loader.frame(100)), "15", "{prop}");
    }
}

fn drawn_under(ops: &[(String, i32)]) -> common::Loaded {
    let dsts: Vec<String> = ops
        .iter()
        .map(|(op, w)| format!(r#"{{"id": "i", "op": [{op}], "dst": [{{"w": {w}, "h": 10}}]}}"#))
        .collect();
    import_body(&format!(
        r#""image": [{{"id": "i", "src": "a", "w": 64, "h": 64}}],
           "destination": [{}]"#,
        dsts.join(", ")
    ))
}

fn widths(rects: &[[i32; 4]]) -> Vec<i32> {
    let mut w: Vec<i32> = rects.iter().map(|r| r[2]).collect();
    w.sort_unstable();
    w
}

const CONSTANTS: [(i32, &str); 6] = [
    (280, "course_stage1"),
    (281, "course_stage2"),
    (282, "course_stage3"),
    (283, "course_stage4"),
    (289, "course_stage_final"),
    (400, "constant"),
];

#[test]
fn play_constants_fold_false() {
    for (id, name) in CONSTANTS {
        for (on, off) in [
            (format!("{id}"), format!("-{id}")),
            (format!(r#""{name}""#), format!(r#""!{name}""#)),
        ] {
            let ops = [(on.clone(), 10), (off, 11)];
            let l = drawn_under(&ops);
            assert!(!dropped(&l), "{on}: {:?}", l.report().notes);
            assert_eq!(widths(&l.drawn().rects(1_000)), [11], "{on}");
            let mut loader: Loader = drawn_under(&ops).loading();
            assert_eq!(widths(&loader.rects(100)), [11], "{on} loading");
        }
    }
}

#[test]
fn text_1003_is_empty() {
    let text = |r: i32| {
        import_body(&format!(
            r#""font": [{{"id": "f", "path": "f.ttf"}}],
               "text": [{{"id": "t", "font": "f", "size": 20, "ref": {r}}}],
               "destination": [{{"id": "t", "dst": [{{"w": 100, "h": 20}}]}}]"#
        ))
    };
    let l = text(1_003);
    assert!(!dropped(&l), "{:?}", l.report().notes);
    assert!(has(l.report(), NoteKind::Ignored { field: "value" }));
    assert!(l.drawn().rects(1_000).is_empty());
    let l = text(1_002);
    assert!(l.report().notes.iter().any(|n| matches!(
        n.kind,
        NoteKind::UnsupportedProperty {
            id: Some(1_002),
            ..
        }
    )));
}

fn lua_skin(draws: &[String]) -> (tempfile::TempDir, skin_beatoraja::LuaHeader) {
    let d = tempfile::tempdir().unwrap();
    let dsts: Vec<String> = draws
        .iter()
        .enumerate()
        .map(|(k, draw)| {
            format!(
                "{{ id = \"i\", draw = function() {draw} end, dst = {{ {{ w = {}, h = 10 }} }} }}",
                10 + k
            )
        })
        .collect();
    let lua = format!(
        "local skin = {{ type = 0, name = \"t\", w = 1920, h = 1080 }}\n\
         if not skin_config then return skin end\n\
         local ms = require(\"main_state\")\n\
         skin.source = {{ {{ id = \"a\", path = \"a.png\" }} }}\n\
         skin.image = {{ {{ id = \"i\", src = \"a\", x = 0, y = 0, w = 8, h = 8 }} }}\n\
         skin.destination = {{ {} }}\n\
         return skin\n",
        dsts.join(",\n")
    );
    write(d.path(), "s.luaskin", lua.as_bytes());
    common::png(d.path(), "a.png", 64, 64);
    let h = read_lua_header(d.path(), "s.luaskin", &Cancel::new()).unwrap();
    (d, h)
}

fn lua_import(h: &skin_beatoraja::LuaHeader) -> LuaImported {
    common::lua_play(h, &Config::default(), &Cancel::new()).unwrap()
}

#[test]
fn a_lua_callback_reads_index_55() {
    let draws: Vec<String> = (0..5)
        .map(|k| format!("return ms.event_index(55) == {k}"))
        .collect();
    let (_d, h) = lua_skin(&draws);
    let i = lua_import(&h);
    assert_eq!(i.callbacks, [Disposition::Lowered; 5]);
    let mut p = Drawn::new(i.imported.skin, 10);
    for fix in 0..=4 {
        p.readouts = Some(fixed(fix));
        assert_eq!(widths(&p.rects(1_000)), [10 + i32::from(fix)], "{fix}");
    }
}

#[test]
fn lua_callbacks_read_the_offset_and_the_constants() {
    let draws = [
        "return ms.number(12) == -15",
        "return ms.number(12) == -16",
        "return ms.number(12) == 1",
    ]
    .map(str::to_owned);
    let (_d, h) = lua_skin(&draws);
    let i = lua_import(&h);
    assert_eq!(i.callbacks, [Disposition::Lowered; 3]);
    let mut p = Drawn::new(i.imported.skin, 10);
    p.display_offset = TimeUs(-15_600);
    assert_eq!(widths(&p.rects(1_000)), [10]);
    p.display_offset = TimeUs(1_500);
    assert_eq!(widths(&p.rects(1_100)), [12]);

    let draws: Vec<String> = CONSTANTS
        .iter()
        .flat_map(|(id, _)| {
            [
                format!("return ms.option({id})"),
                format!("return ms.option(-{id})"),
            ]
        })
        .collect();
    let (_d, h) = lua_skin(&draws);
    let i = lua_import(&h);
    assert!(
        i.callbacks.iter().all(|c| *c == Disposition::Lowered),
        "{:?}",
        i.callbacks
    );
    let mut p = Drawn::new(i.imported.skin, 10);
    let want: Vec<i32> = (0..CONSTANTS.len())
        .map(|k| 11 + 2 * i32::try_from(k).unwrap())
        .collect();
    assert_eq!(widths(&p.rects(1_000)), want);
}

#[test]
fn the_configured_pass_reads_the_constants_false() {
    let d = tempfile::tempdir().unwrap();
    let reads: Vec<String> = CONSTANTS
        .iter()
        .map(|(id, _)| format!("ms.option({id}) or not ms.option(-{id})"))
        .collect();
    let lua = format!(
        "local skin = {{ type = 0, name = \"t\", w = 1920, h = 1080 }}
         if not skin_config then return skin end
         local ms = require(\"main_state\")
         skin.source = {{ {{ id = \"a\", path = \"a.png\" }} }}
         skin.image = {{ {{ id = \"i\", src = \"a\", x = 0, y = 0, w = 8, h = 8 }} }}
         local w = 10
         if {} then w = 20 end
         skin.destination = {{ {{ id = \"i\", dst = {{ {{ w = w, h = 10 }} }} }} }}
         return skin
",
        reads.join(" or ")
    );
    write(d.path(), "s.luaskin", lua.as_bytes());
    common::png(d.path(), "a.png", 64, 64);
    let h = read_lua_header(d.path(), "s.luaskin", &Cancel::new()).unwrap();
    let i = lua_import(&h);
    let mut p = Drawn::new(i.imported.skin, 10);
    assert_eq!(widths(&p.rects(1_000)), [10]);
}

#[test]
fn the_replay_options_follow_a_playback() {
    for (on, off) in [("84", "82"), (r#""replay_playing""#, r#""replay_off""#)] {
        let l = drawn_under(&[(on.to_owned(), 10), (off.to_owned(), 11)]);
        assert!(!dropped(&l), "{on}: {:?}", l.report().notes);
        let mut d = l.drawn();
        assert_eq!(widths(&d.rects(1_000)), [11], "{on}");
        let ctx = skin_model::PlayContext {
            replay: true,
            ..common::play::context()
        };
        d.play = d.skin.prepare(&common::play::chart(100), &ctx).unwrap();
        assert_eq!(widths(&d.rects(1_000)), [10], "{on} in a playback");
    }
}
