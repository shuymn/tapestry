mod common;

use bms_model::ChartBuilder;
use common::play::Drawn;
use common::{import_with, skin_with};
use skin_beatoraja::BgaMode::{Autoplay, Off, On};
use skin_beatoraja::{
    Bga, BgaExpand, Cancel, Config, Imported, NoteKind, read_header, read_lua_header,
};
use skin_model::{ChartMetadata, ScreenKind};

const SETTINGS: [(Bga, bool); 4] = [
    (
        Bga {
            mode: On,
            autoplay: false,
            expand: BgaExpand::Full,
        },
        true,
    ),
    (
        Bga {
            mode: Off,
            autoplay: true,
            expand: BgaExpand::Full,
        },
        false,
    ),
    (
        Bga {
            mode: Autoplay,
            autoplay: true,
            expand: BgaExpand::Full,
        },
        true,
    ),
    (
        Bga {
            mode: Autoplay,
            autoplay: false,
            expand: BgaExpand::Full,
        },
        false,
    ),
];

fn play_json(rest: &str) -> String {
    format!(
        "{{\"type\": 0, \"w\": 1920, \"h\": 1080,\n\
         \"source\": [{{\"id\": \"a\", \"path\": \"a.png\"}}],\n\
         \"image\": [{{\"id\": \"i\", \"src\": \"a\", \"w\": 64, \"h\": 64}}],\n\
         {rest}}}"
    )
}

fn imported_in(json: &str, bga: Bga) -> (tempfile::TempDir, Imported) {
    let d = skin_with(json, &[("a.png", 64, 64)]);
    let i = import_with(d.path(), |c| c.bga = bga).unwrap_or_else(|e| panic!("{e:?}"));
    (d, i)
}

fn widths(skin: skin_model::Skin, bga: Option<bool>) -> Vec<i32> {
    let chart = ChartBuilder::new(150_000).build().unwrap();
    let meta = ChartMetadata {
        bga,
        ..ChartMetadata::UNKNOWN
    };
    let mut d = Drawn::over_meta(skin, &chart, meta);
    let mut w: Vec<i32> = d.rects(0).iter().map(|r| r[2]).collect();
    w.sort_unstable();
    w
}

fn under(op: &str, w: i32) -> String {
    format!("{{\"id\": \"i\", \"op\": [{op}], \"dst\": [{{\"w\": {w}, \"h\": 10}}]}}")
}

const PLAY_OPS: [(&str, i32); 10] = [
    ("41", 10),
    ("40", 11),
    ("-40", 12),
    ("-41", 13),
    ("\"bgaon\"", 14),
    ("\"!bgaon\"", 15),
    ("\"bgaoff\"", 16),
    ("171", 17),
    ("170", 18),
    ("-171", 19),
];

#[test]
fn options_40_41_follow_mode() {
    let dsts: Vec<String> = PLAY_OPS.iter().map(|&(op, w)| under(op, w)).collect();
    let json = play_json(&format!("\"destination\": [{}]", dsts.join(",")));
    for (bga, shown) in SETTINGS {
        let at = format!("{:?} {}", bga.mode, bga.autoplay);
        let setting: &[i32] = if shown {
            &[10, 12, 14]
        } else {
            &[11, 13, 15, 16]
        };
        for (flag, chart) in [
            (Some(true), &[17][..]),
            (Some(false), &[18, 19][..]),
            (None, &[19][..]),
        ] {
            let (_d, i) = imported_in(&json, bga);
            let mut want = [setting, chart].concat();
            want.sort_unstable();
            assert_eq!(widths(i.skin, flag), want, "{at}, chart BGA {flag:?}");
        }
        assert_eq!(decision_tops(bga), decision_want(shown), "decision {at}");
        assert_eq!(result_drawn(bga), result_want(shown), "result {at}");
    }
}

const SCREEN_OPS: [(&str, &str, i32); 4] = [
    ("40", "lamp", 100),
    ("-40", "lab", 200),
    ("41", "bar", 300),
    ("-41", "b0", 400),
];

fn decision_tops(bga: Bga) -> Vec<f32> {
    let dsts: Vec<String> = SCREEN_OPS
        .iter()
        .map(|(op, id, y)| {
            format!(
                r#"{{"id": "{id}", "op": [{op}], "dst": [{{"x": 0, "y": {y}, "w": 8, "h": 8}}]}}"#
            )
        })
        .collect();
    let d = common::decision::folder(&format!(r#""destination": [{}]"#, dsts.join(",")));
    let (mut def, h) = read_header(d.path(), "s.json").unwrap();
    let config = Config {
        bga,
        ..Config::defaults(&h)
    };
    let i = skin_beatoraja::import(&mut def, &h, &config, ScreenKind::Decision)
        .unwrap_or_else(|e| panic!("{e:?}"));
    let mut tops = common::decision::Dec::new(i.skin).tops(0);
    tops.sort_by(f32::total_cmp);
    tops
}

fn decision_want(shown: bool) -> Vec<f32> {
    let mut want: Vec<f32> = SCREEN_OPS
        .iter()
        .filter(|(op, ..)| matches!(*op, "41" | "-40") == shown)
        .map(|(.., y)| (1_080 - y - 8) as f32)
        .collect();
    want.sort_by(f32::total_cmp);
    want
}

fn result_drawn(bga: Bga) -> Vec<[u8; 2]> {
    use common::result::{Res, best, folder, graph_json, ready};
    let dsts: Vec<String> = SCREEN_OPS
        .iter()
        .map(|(op, id, y)| {
            format!(
                r#"{{"id": "{id}", "op": [{op}], "dst": [{{"x": 0, "y": {y}, "w": 8, "h": 8}}]}}"#
            )
        })
        .collect();
    let d = folder(&graph_json("", &dsts.join(",")));
    let (mut def, h) = read_header(d.path(), "s.json").unwrap();
    let config = Config {
        bga,
        ..Config::defaults(&h)
    };
    let i = skin_beatoraja::import(&mut def, &h, &config, ScreenKind::Result)
        .unwrap_or_else(|e| panic!("{e:?}"));
    let mut r = Res::new(i.skin);
    r.view(&ready(10, true, best(skin_model::ResultNumber::Shown(3))));
    let ours = result_images(&[true, true]);
    let mut drawn: Vec<[u8; 2]> = r
        .drawn(0)
        .into_iter()
        .map(|(t, _)| t)
        .filter(|t| ours.contains(t))
        .collect();
    drawn.sort_unstable();
    drawn
}

fn result_want(shown: bool) -> Vec<[u8; 2]> {
    result_images(&[!shown, shown])
}

fn result_images(which: &[bool; 2]) -> Vec<[u8; 2]> {
    use common::selection::{B0, BAR, LABEL, LAMP};
    let mut v = Vec::new();
    if which[0] {
        v.extend([LAMP, B0]);
    }
    if which[1] {
        v.extend([LABEL, BAR]);
    }
    v.sort_unstable();
    v
}

#[test]
fn no_note_names_the_setting() {
    let json = play_json(
        "\"destination\": [\n\
         {\"id\": \"i\", \"op\": [41], \"dst\": [{\"w\": 8, \"h\": 8}]},\n\
         {\"id\": \"i\", \"op\": [-40, \"bgaon\"], \"dst\": [{\"w\": 9, \"h\": 8}]},\n\
         {\"id\": \"i\", \"draw\": \"!bgaoff\", \"dst\": [{\"w\": 10, \"h\": 8}]},\n\
         {\"id\": \"i\", \"draw\": 40, \"dst\": [{\"w\": 11, \"h\": 8}]}]",
    );
    for (bga, shown) in SETTINGS {
        let (_d, i) = imported_in(&json, bga);
        let removed = if shown { 1 } else { 3 };
        assert_eq!(
            common::kinds(&i.report),
            vec![NoteKind::Ignored { field: "op" }; removed],
            "{bga:?}"
        );
    }
}

fn lua_play_text(prelude: &str, dsts: &str) -> String {
    format!(
        "local skin = {{ type = 0, name = \"t\", w = 1920, h = 1080 }}\n\
         if not skin_config then return skin end\n\
         local ms = require(\"main_state\")\n\
         {prelude}\n\
         skin.source = {{ {{ id = \"a\", path = \"a.png\" }} }}\n\
         skin.image = {{ {{ id = \"i\", src = \"a\", x = 0, y = 0, w = 8, h = 8 }} }}\n\
         skin.destination = {{\n\
         {dsts}\n\
         }}\n\
         return skin\n"
    )
}

fn lua_play(text: &str, bga: Bga) -> (tempfile::TempDir, skin_beatoraja::LuaImported) {
    let d = common::skin(&[("s.luaskin", text)]);
    common::png(d.path(), "a.png", 64, 64);
    let cancel = Cancel::new();
    let h = read_lua_header(d.path(), "s.luaskin", &cancel).unwrap();
    let config = Config {
        bga,
        ..Config::default()
    };
    let i = common::lua_play(&h, &config, &cancel).unwrap_or_else(|e| panic!("{e:?}"));
    (d, i)
}

#[test]
fn a_lua_play_skin_reads_the_setting() {
    let dsts = "{ id = \"i\", dst = { { w = w, h = 10 } } },\n\
        { id = \"i\", draw = function() return ms.option(41) end, dst = { { w = 20, h = 10 } } },\n\
        { id = \"i\", draw = function() return on(40) end, dst = { { w = 21, h = 10 } } },\n\
        { id = \"i\", draw = function() return ms.option(39 + 2) end, dst = { { w = 22, h = 10 } } },\n\
        { id = \"i\", draw = function() return not ms.option(41) end, dst = { { w = 23, h = 10 } } },";
    let text = lua_play_text(
        "local function on(k) return ms.option(k) end\n\
         local w = 10\n\
         if ms.option(40) then w = w + 1 end\n\
         if ms.option(41) then w = w + 100 end\n\
         if ms.option(-41) then w = w + 2 end",
        dsts,
    );
    for (bga, shown) in SETTINGS {
        let at = format!("{:?} {}", bga.mode, bga.autoplay);
        let (_d, i) = lua_play(&text, bga);
        assert!(
            i.callbacks
                .iter()
                .all(|d| *d == skin_beatoraja::lua::Disposition::Lowered),
            "{at}: {:?}",
            i.callbacks
        );
        assert!(
            i.imported.report.notes.is_empty(),
            "{at}: {:?}",
            common::kinds(&i.imported.report)
        );
        let want: &[i32] = if shown { &[20, 22, 110] } else { &[13, 21, 23] };
        assert_eq!(widths(i.imported.skin, Some(true)), want, "{at}");
    }
}
