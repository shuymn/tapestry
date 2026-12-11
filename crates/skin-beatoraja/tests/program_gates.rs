mod common;

#[cfg(feature = "dev-tools")]
use bms_model::TimeUs;
use common::play::{Drawn, tally};
#[cfg(feature = "dev-tools")]
use rules::{GaugeValue, Judgment};
use skin_beatoraja::lua::{Disposition, Unsupported};
use skin_beatoraja::{Cancel, Config, ImportError, LuaImported, read_lua_header};
use skin_model::present::Val;
use tempfile::TempDir;

fn folder(entry: &str) -> TempDir {
    let d = tempfile::tempdir().unwrap();
    common::write(d.path(), "s.luaskin", entry.as_bytes());
    common::png(d.path(), "a.png", 64, 64);
    d
}

fn skin(body: &str) -> String {
    format!(
        "local skin = {{ type = 0, name = \"t\", w = 1920, h = 1080,\n\
           property = {{ {{ name = \"fc\", item = {{ {{ name = \"off\", op = 905 }}, {{ name = \"on\", op = 906 }} }} }} }},\n\
           filepath = {{ {{ name = \"mv\", path = \"mv/*\", def = \"clip.mp4\" }} }} }}\n\
         if not skin_config then return skin end\n\
         local ms = require(\"main_state\")\n\
         skin.source = {{ {{ id = \"a\", path = \"a.png\" }} }}\n\
         skin.image = {{ {{ id = \"i\", src = \"a\", x = 0, y = 0, w = 64, h = 64 }} }}\n\
         for k = 0, 6 do table.insert(skin.image, {{ id = \"g\" .. k, src = \"a\", x = 0, y = 0, w = 8, h = 8 }}) end\n\
         local function latch(n)\n\
           local state = ms.timer_off_value\n\
           return function()\n\
             if state == ms.timer_off_value and ms.number(100) >= n then state = ms.time() end\n\
             return state\n\
           end\n\
         end\n\
         local function clock() return ms.time() end\n\
         skin.destination = {{}}\n\
         {body}\n\
         return skin\n"
    )
}

thread_local! {
    static FOLDERS: std::cell::RefCell<Vec<TempDir>> = const { std::cell::RefCell::new(Vec::new()) };
}

fn import(body: &str) -> Result<LuaImported, ImportError> {
    import_files(body, &[])
}

fn import_files(body: &str, files: &[(&str, &[u8])]) -> Result<LuaImported, ImportError> {
    import_in(body, files, skin_beatoraja::Bga::default())
}

fn import_in(
    body: &str,
    files: &[(&str, &[u8])],
    bga: skin_beatoraja::Bga,
) -> Result<LuaImported, ImportError> {
    let d = folder(&skin(body));
    for (name, bytes) in files {
        common::write(d.path(), name, bytes);
    }
    let cancel = Cancel::new();
    let h = read_lua_header(d.path(), "s.luaskin", &cancel)?;
    FOLDERS.with(|f| f.borrow_mut().push(d));
    let config = Config {
        options: vec![Some(905)],
        bga,
        ..Config::default()
    };
    common::lua_play(&h, &config, &cancel)
}

fn refused(r: &Result<LuaImported, ImportError>, why: &'static str) -> bool {
    matches!(r, Err(ImportError::Lua {
        why: skin_beatoraja::LuaWhy::Critical { why: Unsupported::Construct(w), .. },
        ..
    }) if *w == why)
}

fn played(body: &str) -> Drawn {
    let i = import(body).unwrap_or_else(|e| panic!("{e:?}"));
    Drawn::new(i.imported.skin, 4)
}

fn dst(id: &str, fields: &str) -> String {
    format!(
        "table.insert(skin.destination, {{ id = \"{id}\", {fields} dst = {{ {{ x = 0, y = 0, w = 8, h = 8 }} }} }})\n"
    )
}

#[cfg(feature = "dev-tools")]
fn invoked(p: &mut Drawn, ms: i64, effects: &[eval::JudgeEvent]) -> u64 {
    let before = skin_model::present::invocations();
    p.frame(ms, effects);
    skin_model::present::invocations() - before
}

fn perfects(p: &mut Drawn, k: u32) {
    p.tally = tally(0, k);
    p.tally.counts.perfect = k;
}

fn construct(why: &'static str) -> Disposition {
    Disposition::Replaced(Unsupported::Construct(why))
}

const NEGATIVE_SET: &str = "skin.imageset = { { id = \"s\", images = { \"i\", \"i\" },\n\
       value = function() if ms.number(100) < 100000 then return -1 end return 0 end } }\n";

#[test]
fn a_latch_under_a_negative_selector_is_refused() {
    let i = import(&format!(
        "{NEGATIVE_SET}table.insert(skin.destination, {{ id = \"s\", timer = latch(1), loop = 2000,\n\
           dst = {{ {{ time = 0, x = 0, y = 0, w = 10, h = 10 }}, {{ time = 2000, x = 100, y = 0, w = 10, h = 10 }} }} }})"
    ))
    .unwrap();
    assert!(
        i.callbacks.contains(&construct(
            "a slot writer the program does not run on every play frame"
        )),
        "{:?}",
        i.callbacks
    );
    assert!(!i.callbacks.contains(&Disposition::Compiled));
}

#[cfg(feature = "dev-tools")]
#[test]
fn a_negative_selector_skips_its_timer() {
    let mut p = played(&format!("{NEGATIVE_SET}{}", dst("s", "timer = clock,")));
    perfects(&mut p, 1);
    p.state_us = 1_000_000;
    assert_eq!(invoked(&mut p, 1_000, &[]), 0);
    perfects(&mut p, 2);
    p.state_us = 2_000_000;
    assert_eq!(invoked(&mut p, 2_000, &[]), 1);
}

fn judge(fields: &[(usize, &str)], outer: &str, slots: usize) -> String {
    let images: String = (0..slots)
        .map(|k| {
            let f = fields.iter().find(|(g, _)| *g == k).map_or("", |(_, f)| *f);
            if f.contains("dst =") {
                format!("{{ id = \"g{k}\", {f} }},")
            } else {
                format!("{{ id = \"g{k}\", {f} dst = {{ {{ x = 0, y = 0, w = 8, h = 8 }} }} }},")
            }
        })
        .collect();
    format!(
        "skin.judge = {{ {{ id = \"j\", index = 0, images = {{ {images} }}, numbers = {{}} }} }}\n{}",
        dst("j", outer)
    )
}

#[cfg(feature = "dev-tools")]
fn at(ms: i64, j: Judgment) -> eval::JudgeEvent {
    use common::play::judged;
    judged(ms, j, 1)
}

#[cfg(feature = "dev-tools")]
const PROGRAM_DRAW: &str = "draw = function() return ms.time() >= 0 end,";

#[cfg(feature = "dev-tools")]
#[test]
fn only_the_selected_grade_runs() {
    let mut p = played(&judge(&[(1, PROGRAM_DRAW)], "", 7));
    assert_eq!(invoked(&mut p, 1_000, &[at(1_000, Judgment::Perfect)]), 0);
    assert_eq!(invoked(&mut p, 2_000, &[at(2_000, Judgment::Great)]), 1);
    assert_eq!(invoked(&mut p, 2_100, &[]), 1);
}

#[cfg(feature = "dev-tools")]
#[test]
fn no_judgment_runs_no_outer_callback() {
    let mut p = played(&judge(
        &[],
        "draw = function() return ms.time() >= 0 end,",
        1,
    ));
    assert_eq!(invoked(&mut p, 500, &[]), 0);
    assert_eq!(invoked(&mut p, 1_000, &[at(1_000, Judgment::Great)]), 1);
}

#[cfg(feature = "dev-tools")]
#[test]
fn installation_removes_a_number_s_value() {
    let number = "skin.value = { { id = \"m\", src = \"a\", x = 0, y = 0, w = 60, h = 6, divx = 10, digit = 4,\n\
         value = function() return ms.number(100) / 2 end } }\n";
    let body = format!(
        "{number}{}{}table.insert(skin.destination, {{ id = \"m\", dst = {{}} }})\n{}",
        dst("m", "op = { 906 },"),
        dst("m", "op = { -950 },"),
        dst("m", "op = { 905 },"),
    );
    let mut p = played(&body);
    assert_eq!(invoked(&mut p, 1_000, &[]), 1);
}

#[cfg(feature = "dev-tools")]
#[test]
fn a_removed_site_does_not_hide_a_drop() {
    let body = format!(
        "skin.imageset = {{ {{ id = \"h\", images = {{ \"nope\", \"none\" }} }} }}\n\
         local l = latch(100000)\n{}{}",
        dst("h", "timer = l, blend = 9,"),
        dst("i", "timer = l,")
    );
    let i = import(&body).unwrap();
    assert_eq!(i.callbacks, [Disposition::Compiled]);
    let mut p = Drawn::new(i.imported.skin, 4);
    assert_eq!(invoked(&mut p, 1_000, &[]), 1);
}

#[test]
fn interleaved_latches_keep_their_own_slots() {
    let factory = |n: u32| {
        format!(
            "(function() local s = ms.timer_off_value return function()\n\
               if s == ms.timer_off_value and ms.number(100) >= {n} then s = ms.time() end return s end end)()"
        )
    };
    let body = format!(
        "local a = {}\nlocal b = {}\n{}{}{}",
        factory(200_000),
        factory(100_000),
        dst("i", "timer = a, op = { 906 },"),
        dst("i", "timer = b,"),
        dst("i", "timer = a,")
    );
    let mut p = played(&body);
    let bank = |p: &Drawn| p.play.bank().values().to_vec();
    p.state_us = 1_000_000;
    perfects(&mut p, 2);
    p.frame(1_000, &[]);
    assert_eq!(bank(&p), [Val::Int(1_000_000), skin_model::present::OFF]);
    p.state_us = 2_000_000;
    perfects(&mut p, 4);
    p.frame(2_000, &[]);
    assert_eq!(bank(&p), [Val::Int(1_000_000), Val::Int(2_000_000)]);
}

#[cfg(feature = "dev-tools")]
#[test]
fn a_judge_without_keys_is_installed_its_callbacks_inert() {
    let body = "skin.judge = { { id = \"j\", index = 0, images = { { id = \"g0\", dst = { { x = 0, y = 0, w = 8, h = 8 } } } }, numbers = {} } }\n\
         table.insert(skin.destination, { id = \"j\", op = { 906 }, draw = function() return ms.time() >= 0 end, dst = {} })";
    let mut p = played(body);
    assert_eq!(invoked(&mut p, 1_000, &[at(1_000, Judgment::Perfect)]), 0);
    assert!(!p.rects(1_001).is_empty());
}

#[cfg(feature = "dev-tools")]
#[test]
fn a_chart_static_condition_gates_the_value() {
    let body = "skin.value = { { id = \"m\", src = \"a\", x = 0, y = 0, w = 60, h = 6, divx = 10, digit = 4,\n\
         value = function() return ms.number(100) / 2 end } }\n"
        .to_owned()
        + &dst("m", "op = { 151 },");
    let skin = import(&body).unwrap().imported.skin;
    let chart = common::play::chart(4);
    for (difficulty, want) in [(Some(1), 1), (Some(2), 0)] {
        let meta = skin_model::ChartMetadata {
            difficulty,
            ..skin_model::ChartMetadata::UNKNOWN
        };
        let mut p = Drawn::over_meta(skin.clone(), &chart, meta);
        assert_eq!(invoked(&mut p, 1_000, &[]), want, "{difficulty:?}");
        assert_eq!(invoked(&mut p, 1_016, &[]), want, "{difficulty:?}");
    }
}

#[cfg(feature = "dev-tools")]
#[test]
fn a_chart_image_condition_gates_the_value() {
    use skin_model::chart_image::{ChartKey, ChartTable, ChartUv};
    const KEY: ChartKey = ChartKey {
        renderer: 1,
        installation: 2,
        atlas: 3,
        generation: 4,
    };
    let stage = ChartUv {
        uv: skin_model::FrameUv {
            uv: [0.0, 0.0, 0.25, 0.25],
            layer: 9,
        },
        native: [640, 480],
    };
    let body = "skin.value = { { id = \"m\", src = \"a\", x = 0, y = 0, w = 60, h = 6, divx = 10, digit = 4,
         value = function() return ms.number(100) / 2 end } }
"
        .to_owned()
        + &dst("m", "op = { 191 },");
    let skin = import(&body).unwrap().imported.skin;
    for (present, want) in [(true, 1), (false, 0)] {
        let mut p = Drawn::new(skin.clone(), 4);
        p.play.set_chart_live(Some(KEY));
        p.play
            .set_chart_images(ChartTable::new(present.then_some(stage), None, None).keyed(KEY));
        assert_eq!(invoked(&mut p, 1_000, &[]), want, "{present}");
        assert_eq!(invoked(&mut p, 1_016, &[]), want, "{present}");
    }
}

#[cfg(feature = "dev-tools")]
#[test]
fn static_folds_remove_the_object() {
    let number = "skin.value = { { id = \"m\", src = \"a\", x = 0, y = 0, w = 60, h = 6, divx = 10, digit = 4,\n\
         value = function() return ms.number(100) / 2 end } }\n";
    for (fields, want) in [
        ("op = { 1008 },", 0),
        ("op = { \"table_song\" },", 0),
        ("op = { -1008 },", 1),
        ("op = { \"!table_song\" },", 1),
        ("draw = 290,", 0),
        ("op = { 281 },", 0),
        ("op = { \"course_stage_final\" },", 0),
        ("op = { -289 },", 1),
    ] {
        let mut p = played(&format!("{number}{}", dst("m", fields)));
        assert_eq!(invoked(&mut p, 1_000, &[]), want, "{fields}");
    }
}

#[cfg(feature = "dev-tools")]
#[test]
fn dynamic_constants_keep_the_value_callback() {
    let number = "skin.value = { { id = \"m\", src = \"a\", x = 0, y = 0, w = 60, h = 6, divx = 10, digit = 4,\n\
         value = function() return ms.number(100) / 2 end } }\n";
    for fields in [
        "op = { 84 },",
        "op = { -84 },",
        "op = { 400 },",
        "op = { -400 },",
    ] {
        let mut p = played(&format!("{number}{}", dst("m", fields)));
        assert_eq!(invoked(&mut p, 1_000, &[]), 1, "{fields}");
        assert_eq!(invoked(&mut p, 1_016, &[]), 1, "{fields}");
    }
}

#[cfg(feature = "dev-tools")]
#[test]
fn a_system_image_is_removed_too() {
    let mut p = played(&dst(
        "-110",
        "op = { function() return ms.time() >= 0 end, \"table_song\" },",
    ));
    assert_eq!(invoked(&mut p, 1_000, &[]), 0);
    let mut p = played(&dst(
        "-110",
        "op = { function() return ms.time() >= 0 end },",
    ));
    assert_eq!(invoked(&mut p, 1_000, &[]), 1);
}

#[cfg(feature = "dev-tools")]
#[test]
fn an_image_under_a_false_bga_option_is_removed() {
    use skin_beatoraja::BgaMode::{Autoplay, Off, On};
    use skin_beatoraja::lua::survey::{Choice, survey_with};
    use skin_beatoraja::{Bga, NoteKind};
    let program = "function() return ms.time() >= 0 end";
    for (mode, autoplay, shown) in [
        (On, false, true),
        (Off, true, false),
        (Autoplay, true, true),
        (Autoplay, false, false),
    ] {
        let bga = Bga {
            mode,
            autoplay,
            ..Bga::default()
        };
        for (fields, holds) in [
            (format!("op = {{ {program}, \"bgaon\" }},"), shown),
            (format!("op = {{ {program} }}, draw = 41,"), shown),
            (format!("op = {{ {program}, \"bgaoff\" }},"), !shown),
            (format!("op = {{ {program} }}, draw = 40,"), !shown),
        ] {
            let at = format!("{mode:?} {autoplay}: {fields}");
            let body = dst("i", &fields);
            let i = import_in(&body, &[], bga).unwrap_or_else(|e| panic!("{at}: {e:?}"));
            let d = folder(&skin(&body));
            let facts = skin_beatoraja::ImportFacts::unavailable(skin_model::ScreenKind::Play);
            let choice = Choice {
                bga,
                ..Choice::default()
            };
            let s = survey_with(
                d.path(),
                "s.luaskin",
                &facts,
                &Cancel::new(),
                false,
                &choice,
                skin_beatoraja::lua::runtime::FrameBudget::Unlimited,
            );
            let ops: Vec<(String, Option<String>)> = s
                .consumers
                .iter()
                .filter(|c| c.field == "op")
                .map(|c| (c.disposition.clone(), c.reason.clone()))
                .collect();
            assert_eq!(ops.len(), 1, "{at}: {ops:?}");
            let removed = ops[0]
                .0
                .contains("an object the source removes at installation");
            assert_eq!(removed, !holds, "{at}: {ops:?}");
            if !holds {
                assert_eq!(i.callbacks, [Disposition::ClassifiedOnly], "{at}");
                let kinds = common::kinds(&i.imported.report);
                assert!(
                    !kinds.iter().any(|k| matches!(k, NoteKind::Schedule { .. })),
                    "{at}: {kinds:?}"
                );
            }
            let mut p = Drawn::new(i.imported.skin, 4);
            assert_eq!(invoked(&mut p, 1_000, &[]), u64::from(holds), "{at}");
        }
    }
}

#[test]
fn a_shared_destination_without_a_source_compiles_nothing() {
    use skin_beatoraja::{CriticalPart, NoteKind, Object};
    let image =
        "table.insert(skin.image, { id = \"x\", src = \"nope\", x = 0, y = 0, w = 8, h = 8 })\n";
    let draw = "draw = function() return ms.time() >= 0 end,";
    let value = "skin.value = { { id = \"x\", src = \"a\", x = 0, y = 0, w = 60, h = 6, divx = 10, digit = 1, ref = 71 } }\n";
    let i = import(&format!("{image}{value}{}", dst("x", draw))).unwrap();
    assert_eq!(i.callbacks, [Disposition::ClassifiedOnly]);
    let kinds = common::kinds(&i.imported.report);
    assert!(kinds.contains(&NoteKind::UndefinedSource), "{kinds:?}");
    assert!(
        !kinds.iter().any(|k| matches!(k, NoteKind::Schedule { .. })),
        "{kinds:?}"
    );
    let judge = judge(&[], "", 1).replace("id = \"j\"", "id = \"x\"");
    let r = import(&format!("{image}{judge}{}", dst("x", draw)));
    assert!(
        matches!(
            r,
            Err(ImportError::IdTaken {
                part: CriticalPart::Judge,
                by: Object::Image,
                ..
            })
        ),
        "{r:?}"
    );
}

#[test]
fn a_removed_shared_destination_keeps_another_use() {
    let shared = "table.insert(skin.image, { id = \"x\", src = \"nope\", x = 0, y = 0, w = 8, h = 8 })\n\
         skin.value = { { id = \"x\", src = \"a\", x = 0, y = 0, w = 60, h = 6, divx = 10, digit = 1, ref = 71 } }\n\
         local function f() return ms.time() >= 0 end\n";
    for body in [
        format!("{shared}{}{}", dst("x", "draw = f,"), dst("i", "draw = f,")),
        format!("{shared}{}{}", dst("i", "draw = f,"), dst("x", "draw = f,")),
    ] {
        let i = import(&body).unwrap();
        assert_eq!(i.callbacks, [Disposition::Compiled], "{body}");
        #[cfg(feature = "dev-tools")]
        {
            let mut p = played(&body);
            assert_eq!(invoked(&mut p, 1_000, &[]), 1, "{body}");
        }
    }
}

#[test]
fn a_kept_use_keeps_its_outcome() {
    for body in [
        dst("i", "timer = clock,") + &dst("i", "timer = clock, op = { 906 },"),
        dst("i", "timer = clock, op = { 906 },") + &dst("i", "timer = clock,"),
    ] {
        let i = import(&body).unwrap();
        assert_eq!(i.callbacks, [Disposition::Compiled], "{body}");
    }
}

#[test]
fn an_uncertain_dropped_site_refuses_its_latch() {
    let body = format!(
        "table.insert(skin.source, {{ id = \"m\", path = \"missing.png\" }})\n\
         table.insert(skin.image, {{ id = \"x\", src = \"m\", x = 0, y = 0, w = 8, h = 8 }})\n\
         local l = latch(100000)\n{}{}",
        dst("x", "timer = l,"),
        dst("i", "timer = l,")
    );
    let i = import(&body).unwrap();
    assert!(
        i.callbacks
            .contains(&construct("a slot writer a dropped destination calls")),
        "{:?}",
        i.callbacks
    );
}

#[test]
fn a_plain_image_ignores_its_ref() {
    let i = import(
        &("table.insert(skin.image, { id = \"r\", src = \"a\", x = 0, y = 0, w = 8, h = 8, ref = 40 })\n".to_owned()
            + &dst("r", "timer = latch(100000),")),
    )
    .unwrap();
    assert_eq!(i.callbacks, [Disposition::Compiled]);
}

#[test]
fn a_grouped_image_gates_on_its_selector() {
    for (r, want) in [(40, false), (330, true)] {
        let i = import(&format!(
            "table.insert(skin.image, {{ id = \"r\", src = \"a\", x = 0, y = 0, w = 64, h = 8, divx = 8, len = 2, ref = {r} }})\n{}",
            dst("r", "timer = latch(100000),")
        ))
        .unwrap();
        assert_eq!(
            i.callbacks == [Disposition::Compiled],
            want,
            "{r}: {:?}",
            i.callbacks
        );
    }
}

#[test]
fn an_image_set_gates_on_value_then_ref() {
    for (fields, want) in [
        ("ref = 330", true),
        ("value = 525, ref = 330", false),
        ("value = \"judge_timing\", ref = 330", false),
    ] {
        let i = import(&format!(
            "skin.imageset = {{ {{ id = \"s\", images = {{ \"i\" }}, {fields} }} }}\n{}",
            dst("s", "timer = latch(100000),")
        ))
        .unwrap();
        assert_eq!(
            i.callbacks == [Disposition::Compiled],
            want,
            "{fields}: {:?}",
            i.callbacks
        );
    }
}

#[cfg(feature = "dev-tools")]
#[test]
fn selecting_a_hole_still_runs_its_callbacks() {
    let mut p = played(&format!(
        "skin.imageset = {{ {{ id = \"s\", images = {{ \"nope\", \"i\" }}, value = function() return 0 end }} }}\n{}",
        dst("s", "timer = clock,")
    ));
    assert_eq!(invoked(&mut p, 1_000, &[]), 1);
    assert!(p.rects(1_001).is_empty());
}

#[test]
fn a_start_after_the_clock_is_not_drawn() {
    for (offset, shown) in [("+ 500", false), ("- 500", true)] {
        let mut p = played(&dst(
            "i",
            &format!("timer = function() return ms.time() {offset} end,"),
        ));
        p.state_us = 2_000;
        assert_eq!(!p.rects(1_000).is_empty(), shown, "{offset}");
    }
}

#[test]
fn a_latch_ages_from_its_one_result() {
    let mut p = played(
        "local state = ms.timer_off_value\n\
         local function seta()\n\
           if state == ms.timer_off_value and ms.number(100) > 0 then state = ms.time() return 0 end\n\
           return state\n\
         end\n\
         table.insert(skin.destination, { id = \"i\", timer = seta, loop = 2000,\n\
           dst = { { time = 0, x = 0, y = 0, w = 8, h = 8 }, { time = 2000, x = 200, y = 0, w = 8, h = 8 } } })\n",
    );
    p.state_us = 1_000_000;
    assert!(p.rects(1_000).is_empty());
    perfects(&mut p, 1);
    p.state_us = 1_500_000;
    assert_eq!(p.rects(1_500).first().map(|r| r[0]), Some(150));
    p.state_us = 1_516_000;
    assert_eq!(p.rects(1_516).first().map(|r| r[0]), Some(2));
}

#[test]
fn sentinel_reads_drop_later_program_callbacks() {
    let draw = "draw = function() return ms.time() >= 0 end,";
    let sentinel = construct("a program callback behind a pre-judgment sentinel");
    for body in [
        format!(
            "skin.value = {{ {{ id = \"m\", src = \"a\", x = 0, y = 0, w = 60, h = 6, divx = 10, digit = 4, ref = 102 }} }}\n{}",
            dst("m", draw)
        ),
        format!(
            "skin.value = {{ {{ id = \"m\", src = \"a\", x = 0, y = 0, w = 60, h = 6, divx = 10, digit = 4,\n\
               value = function() return ms.number(115) / 1 end }} }}\n{}",
            dst("m", draw)
        ),
        format!(
            "skin.imageset = {{ {{ id = \"s\", images = {{ \"i\" }}, value = 155 }} }}\n{}",
            dst("s", "timer = clock,")
        ),
        format!(
            "local function rate() return ms.number(102) end\n\
             skin.imageset = {{ {{ id = \"s\", images = {{ \"i\" }}, value = function() if rate() > 50 then return 0 end return 0 end }} }}\n{}",
            dst("s", "timer = clock,")
        ),
    ] {
        let i = import(&body).unwrap();
        assert!(i.callbacks.contains(&sentinel), "{body}: {:?}", i.callbacks);
    }
    assert!(refused(
        &import(&format!(
            "skin.value = {{ {{ id = \"m\", src = \"a\", x = 0, y = 0, w = 60, h = 6, divx = 10, digit = 4, ref = 101 }} }}\n{}",
            dst("m", draw)
        )),
        "a program callback behind a pre-judgment sentinel"
    ));
    let i = import(&format!(
        "skin.value = {{ {{ id = \"m\", src = \"a\", x = 0, y = 0, w = 60, h = 6, divx = 10, digit = 4, ref = 102 }} }}\n{}",
        dst("m", "draw = function() return ms.number(100) > 0 end,")
    ))
    .unwrap();
    assert!(!i.callbacks.contains(&sentinel));
    let i = import(&judge(
        &[(0, "op = { function() return ms.number(71) > 0 end }, draw = function() return ms.time() >= 0 end,")],
        "",
        1,
    ))
    .unwrap();
    assert!(
        i.callbacks.contains(&Disposition::Compiled),
        "{:?}",
        i.callbacks
    );
}

#[cfg(feature = "dev-tools")]
#[test]
fn a_false_outer_visibility_keeps_the_grade() {
    let mut p = played(&judge(
        &[(0, PROGRAM_DRAW)],
        "draw = function() return ms.number(100) < 0 end,",
        1,
    ));
    assert_eq!(invoked(&mut p, 1_000, &[at(1_000, Judgment::Perfect)]), 1);
}

#[cfg(feature = "dev-tools")]
#[test]
fn perfect_at_max_selects_slot_six_or_perfect() {
    let never = "loop = 50, dst = { { time = 100, x = 0, y = 0, w = 8, h = 8 } }";
    for (slots, six, want) in [(1, "", 1), (7, "", 0), (7, never, 0)] {
        let mut fields = vec![(0, PROGRAM_DRAW)];
        if !six.is_empty() {
            fields.push((6, six));
        }
        let mut p = played(&judge(&fields, "", slots));
        p.gauges[0].value = GaugeValue::FULL;
        let max = eval::JudgeEvent {
            seq: 0,
            time: TimeUs(900_000),
            origin: None,
            kind: eval::JudgeEventKind::Gauge {
                gauge: 0,
                value: GaugeValue::FULL,
                reference: GaugeValue::FULL,
            },
        };
        p.frame(900, &[max]);
        assert_eq!(
            invoked(&mut p, 1_000, &[at(1_000, Judgment::Perfect)]),
            want,
            "{slots} {six}"
        );
    }
}

#[test]
fn a_judge_combo_program_callback_refuses() {
    let body = "skin.value = { { id = \"c\", src = \"a\", x = 0, y = 0, w = 60, h = 6, divx = 10, digit = 2 } }\n\
         skin.judge = { { id = \"j\", index = 0, images = { { id = \"g0\", dst = { { x = 0, y = 0, w = 8, h = 8 } } } },\n\
           numbers = { { id = \"c\", draw = function() return ms.time() >= 0 end, dst = { { x = 0, y = 0, w = 4, h = 8 } } } } } }\n"
        .to_owned()
        + &dst("j", "");
    assert!(refused(
        &import(&body),
        "a judge combo's callback the program cannot gate"
    ));
}

fn slider(fields: &str, keys: &str) -> String {
    format!(
        "skin.slider = {{ {{ id = \"v\", src = \"a\", x = 0, y = 0, w = 8, h = 8, angle = 1, range = 100,\n\
           value = function() return ms.time() / 1000000 end }} }}\n\
         table.insert(skin.destination, {{ id = \"v\", {fields} dst = {{ {keys} }} }})\n"
    )
}

const KEY0: &str = "{ x = 0, y = 0, w = 8, h = 8 }";

#[cfg(feature = "dev-tools")]
#[test]
fn a_value_slider_reads_its_value_only_when_drawn() {
    let mut p = played(&slider("", KEY0));
    assert_eq!(invoked(&mut p, 1_000, &[]), 1);
    let mut p = played(&slider(
        "draw = function() return ms.number(100) > 0 end,",
        KEY0,
    ));
    assert_eq!(invoked(&mut p, 1_000, &[]), 0);
    perfects(&mut p, 1);
    assert_eq!(invoked(&mut p, 1_016, &[]), 1);
    let mut p = played(&slider(
        "draw = function() return ms.time() >= 2000000 end,",
        KEY0,
    ));
    p.state_us = 1_000_000;
    assert_eq!(invoked(&mut p, 1_000, &[]), 1);
    p.state_us = 2_000_000;
    assert_eq!(invoked(&mut p, 1_016, &[]), 2);
}

#[cfg(feature = "dev-tools")]
#[test]
fn a_value_slider_on_the_last_note() {
    let skin = import(&slider("timer = 143,", KEY0)).unwrap().imported.skin;
    let chart = common::play::chart(4);
    let mut p = Drawn::over_ending(skin, &chart, TimeUs(2_000_000));
    assert_eq!(invoked(&mut p, 1_999, &[]), 0);
    assert_eq!(invoked(&mut p, 2_000, &[]), 1);
}

#[test]
fn value_slider_shapes_without_a_gate_are_dropped() {
    let keys = construct("a slider value whose keys need the source's prepare clock");
    let timer = construct("a slider value on a timer the program cannot gate");
    for (fields, keys_, want) in [
        (
            "loop = -1,",
            "{ x = 0, y = 0, w = 8, h = 8 }, { time = 1000, x = 1, y = 0, w = 8, h = 8 }",
            &keys,
        ),
        (
            "timer = 46, loop = -1,",
            "{ x = 0, y = 0, w = 8, h = 8 }, { time = 1, x = 0, y = 0, w = 8, h = 8 }",
            &keys,
        ),
        (
            "timer = 41, loop = -1,",
            "{ x = 0, y = 0, w = 8, h = 8 }, { time = 14400000, x = 0, y = 0, w = 8, h = 8 }",
            &keys,
        ),
        (
            "loop = 200,",
            "{ time = 100, x = 0, y = 0, w = 8, h = 8 }, { time = 200, x = 0, y = 0, w = 8, h = 8 }",
            &keys,
        ),
        ("timer = 46,", KEY0, &timer),
        ("timer = 101,", KEY0, &timer),
        ("timer = clock,", KEY0, &timer),
    ] {
        let i = import(&slider(fields, keys_)).unwrap();
        assert!(i.callbacks.contains(want), "{fields}: {:?}", i.callbacks);
    }
}

#[test]
fn a_dropped_kind_compiles_no_callback() {
    let i = import(
        &("skin.graph = { { id = \"gr\", src = \"a\", x = 0, y = 0, w = 8, h = 8, type = 0 } }\n"
            .to_owned()
            + &dst("gr", "draw = function() return ms.time() >= 0 end,")),
    )
    .unwrap();
    assert!(
        !i.callbacks.contains(&Disposition::Compiled),
        "{:?}",
        i.callbacks
    );
}

#[cfg(feature = "dev-tools")]
#[test]
fn slot_six_exists_by_its_texture() {
    let never = "loop = 50, dst = { { time = 100, x = 0, y = 0, w = 8, h = 8 } }";
    for (src, want) in [("a", 0), ("m", 1)] {
        let images: String = (0..6)
            .map(|k| {
                let f = if k == 0 { PROGRAM_DRAW } else { "" };
                format!("{{ id = \"g{k}\", {f} dst = {{ {{ x = 0, y = 0, w = 8, h = 8 }} }} }},")
            })
            .collect();
        let body = format!(
            "table.insert(skin.source, {{ id = \"m\", path = \"missing.png\" }})\n\
             table.insert(skin.image, {{ id = \"six\", src = \"{src}\", x = 0, y = 0, w = 8, h = 8 }})\n\
             skin.judge = {{ {{ id = \"j\", index = 0, images = {{ {images} {{ id = \"six\", {never} }} }}, numbers = {{}} }} }}\n{}",
            dst("j", "")
        );
        let mut p = played(&body);
        full_gauge(&mut p);
        assert_eq!(
            invoked(&mut p, 1_000, &[at(1_000, Judgment::Perfect)]),
            want,
            "{src}"
        );
    }
}

#[cfg(feature = "dev-tools")]
fn full_gauge(p: &mut Drawn) {
    p.gauges[0].value = GaugeValue::FULL;
    let max = eval::JudgeEvent {
        seq: 0,
        time: TimeUs(900_000),
        origin: None,
        kind: eval::JudgeEventKind::Gauge {
            gauge: 0,
            value: GaugeValue::FULL,
            reference: GaugeValue::FULL,
        },
    };
    p.frame(900, &[max]);
}

#[test]
fn a_movie_grouped_image_is_not_removed() {
    let body = format!(
        "table.insert(skin.source, {{ id = \"v\", path = \"a.mp4\" }})\n\
         table.insert(skin.image, {{ id = \"mv\", src = \"v\", x = 0, y = 0, w = 8, h = 8, len = 2 }})\n\
         local l = latch(100000)\n{}{}",
        dst("mv", "timer = l,"),
        dst("i", "timer = l,")
    );
    let i = import(&body).unwrap();
    assert!(
        i.callbacks
            .contains(&construct("a slot writer a dropped destination calls")),
        "{:?}",
        i.callbacks
    );
}

#[test]
fn a_late_start_slider_refuses() {
    let body = "skin.slider = { { id = \"v\", src = \"a\", x = 0, y = 0, w = 8, h = 8, angle = 1, range = 100,\n\
           value = function() return ms.number(75) / 100 end } }\n\
         table.insert(skin.destination, { id = \"v\", loop = 2000,\n\
           dst = { { time = 1000, x = 0, y = 0, w = 8, h = 8 }, { time = 2000, x = 100, y = 0, w = 8, h = 8 } } })\n";
    assert!(refused(
        &import(body),
        "a slider value whose keys need the source's prepare clock"
    ));
}

#[test]
fn schedule_deviations_are_noted_at_their_callbacks() {
    use skin_beatoraja::{NoteKind, ScheduleWhy, Severity};
    let noted = |body: &str, field: &'static str, why: ScheduleWhy| {
        let i = import(body).unwrap();
        assert!(
            i.imported
                .report
                .notes
                .iter()
                .any(|n| n.severity == Severity::Deviation
                    && n.at.is_some()
                    && n.kind == NoteKind::Schedule { field, why }),
            "{body}: {:#?}",
            i.imported.report.notes
        );
    };
    noted(
        &format!(
            "table.insert(skin.source, {{ id = \"m\", path = \"missing.png\" }})\n\
             table.insert(skin.image, {{ id = \"x\", src = \"m\", x = 0, y = 0, w = 8, h = 8 }})\n{}",
            dst("x", "draw = function() return ms.time() >= 0 end,")
        ),
        "draw",
        ScheduleWhy::MayBeRemoved,
    );
    noted(
        &format!(
            "skin.imageset = {{ {{ id = \"s\", images = {{ \"i\" }}, value = function() if ms.number(90) > 100 then return 0 end return 0 end }} }}\n{}",
            dst("s", "timer = clock,")
        ),
        "timer",
        ScheduleWhy::Availability,
    );
    let i = import(&dst("i", "draw = function() return ms.time() >= 0 end,")).unwrap();
    assert!(
        !i.imported
            .report
            .notes
            .iter()
            .any(|n| matches!(n.kind, NoteKind::Schedule { .. }))
    );
}

#[cfg(feature = "dev-tools")]
#[test]
fn a_value_slider_on_ready_and_play() {
    for timer in ["timer = 40,", "timer = 41,"] {
        let mut p = played(&slider(timer, KEY0));
        assert_eq!(invoked(&mut p, -1, &[]), 0, "{timer}");
        assert_eq!(invoked(&mut p, 0, &[]), 1, "{timer}");
    }
}

#[test]
fn a_value_slider_on_a_custom_alias_is_dropped() {
    let body = "skin.customTimers = { { id = 10000, timer = 41 } }\n".to_owned()
        + &slider("timer = 10000,", KEY0);
    let i = import(&body).unwrap();
    assert!(
        i.callbacks.contains(&construct(
            "a slider value on a timer the program cannot gate"
        )),
        "{:?}",
        i.callbacks
    );
}

#[cfg(feature = "dev-tools")]
fn corrupt_png() -> Vec<u8> {
    let d = tempfile::tempdir().unwrap();
    common::png(d.path(), "p.png", 64, 64);
    let mut bytes = std::fs::read(d.path().join("p.png")).unwrap();
    let idat = bytes.windows(4).position(|w| w == b"IDAT").unwrap();
    for b in bytes.iter_mut().skip(idat + 4).take(16) {
        *b ^= 0x5a;
    }
    bytes
}

#[cfg(feature = "dev-tools")]
fn six_judge(src: &str) -> String {
    let images: String = (0..6)
        .map(|k| {
            let f = if k == 0 {
                "draw = function() return ms.time() >= 0 end,"
            } else {
                ""
            };
            format!("{{ id = \"g{k}\", {f} dst = {{ {{ x = 0, y = 0, w = 8, h = 8 }} }} }},")
        })
        .collect();
    format!(
        "table.insert(skin.source, {{ id = \"x\", path = \"{src}\" }})\n\
         table.insert(skin.image, {{ id = \"six\", src = \"x\", x = 0, y = 0, w = 8, h = 8 }})\n\
         skin.judge = {{ {{ id = \"j\", index = 0, images = {{ {images} {{ id = \"six\", loop = 50, dst = {{ {{ time = 100, x = 0, y = 0, w = 8, h = 8 }} }} }} }}, numbers = {{}} }} }}\n{}",
        dst("j", "")
    )
}

#[cfg(feature = "dev-tools")]
#[test]
fn slot_six_follows_its_texture() {
    let corrupt = corrupt_png();
    let mp4: &[u8] = b"not a video";
    for (src, files, want) in [
        ("a.png", vec![], 0),
        ("missing.png", vec![], 1),
        ("gone.mp4", vec![], 1),
        ("pics/*.png", vec![], 1),
        ("bad.png", vec![("bad.png", corrupt.as_slice())], 1),
    ] {
        let i = import_files(&six_judge(src), &files).unwrap_or_else(|e| panic!("{src}: {e:?}"));
        let mut p = Drawn::new(i.imported.skin, 4);
        full_gauge(&mut p);
        assert_eq!(
            invoked(&mut p, 1_000, &[at(1_000, Judgment::Perfect)]),
            want,
            "{src}"
        );
    }
    let png = std::fs::read(FOLDERS.with(|f| f.borrow()[0].path().join("a.png"))).unwrap();
    for (src, files) in [
        ("pics/*.png", vec![("pics/one.png", png.as_slice())]),
        ("clip.mp4", vec![("clip.mp4", mp4)]),
        ("clip.mp4", vec![("clip.mp4", png.as_slice())]),
        ("mv/*", vec![("mv/clip.mp4", mp4)]),
    ] {
        assert!(
            refused(
                &import_files(&six_judge(src), &files),
                "a judge whose slot-6 texture the import cannot prove"
            ),
            "{src}"
        );
    }
}

#[test]
fn a_movie_chosen_by_a_file_choice_is_not_removed() {
    let body = format!(
        "table.insert(skin.source, {{ id = \"v\", path = \"mv/*\" }})\n\
         table.insert(skin.image, {{ id = \"mv\", src = \"v\", x = 0, y = 0, w = 8, h = 8, len = 2 }})\n\
         local l = latch(100000)\n{}{}",
        dst("mv", "timer = l,"),
        dst("i", "timer = l,")
    );
    let i = import_files(&body, &[("mv/clip.mp4", b"not a video")]).unwrap();
    assert!(
        i.callbacks
            .contains(&construct("a slot writer a dropped destination calls")),
        "{:?}",
        i.callbacks
    );
}

#[test]
fn a_guarded_selector_is_noted_whatever_backs_it() {
    use skin_beatoraja::{NoteKind, ScheduleWhy};
    for value in [
        "90",
        "\"maxbpm\"",
        "function() if ms.number(90) > 100 then return 0 end return 0 end",
    ] {
        let i = import(&format!(
            "skin.imageset = {{ {{ id = \"s\", images = {{ \"i\" }}, value = {value} }} }}\n{}",
            dst("s", "timer = clock,")
        ))
        .unwrap();
        assert!(
            i.imported.report.notes.iter().any(|n| n.kind
                == NoteKind::Schedule {
                    field: "timer",
                    why: ScheduleWhy::Availability
                }),
            "{value}"
        );
    }
}

#[test]
fn a_judge_without_drawn_grades_is_not_noted() {
    use skin_beatoraja::NoteKind;
    let i = import(&format!(
        "skin.judge = {{ {{ id = \"j\", index = 0, images = {{ {{ id = \"g0\", loop = 50, dst = {{ {{ time = 100, x = 0, y = 0, w = 8, h = 8 }} }} }} }}, numbers = {{}} }} }}\n{}",
        dst("j", "draw = function() return ms.time() >= 0 end,")
    ))
    .unwrap();
    assert!(
        !i.imported
            .report
            .notes
            .iter()
            .any(|n| matches!(n.kind, NoteKind::Schedule { .. })),
        "{:#?}",
        i.imported.report.notes
    );
}

#[test]
fn a_refused_root_is_not_noted() {
    use skin_beatoraja::NoteKind;
    let body = format!(
        "table.insert(skin.source, {{ id = \"m\", path = \"missing.png\" }})\n\
         table.insert(skin.image, {{ id = \"x\", src = \"m\", x = 0, y = 0, w = 8, h = 8 }})\n\
         local l = latch(100000)\n{}{}",
        dst("x", "timer = l,"),
        dst("i", "timer = l,")
    );
    let i = import(&body).unwrap();
    assert!(
        !i.imported
            .report
            .notes
            .iter()
            .any(|n| matches!(n.kind, NoteKind::Schedule { .. })),
        "{:#?}",
        i.imported.report.notes
    );
}

#[test]
fn a_pattern_with_a_skipped_entry_is_not_removed() {
    let outside = tempfile::tempdir().unwrap();
    common::png(outside.path(), "far.png", 8, 8);
    let body = format!(
        "table.insert(skin.source, {{ id = \"g\", path = \"pics/*.png\" }})\n\
         table.insert(skin.image, {{ id = \"x\", src = \"g\", x = 0, y = 0, w = 8, h = 8 }})\n\
         local l = latch(100000)\n{}{}",
        dst("x", "timer = l,"),
        dst("i", "timer = l,")
    );
    let d = folder(&skin(&body));
    std::fs::create_dir_all(d.path().join("pics")).unwrap();
    let target = outside.path().join("far.png");
    let link = d.path().join("pics").join("near.png");
    #[cfg(windows)]
    std::os::windows::fs::symlink_file(&target, &link).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&target, &link).unwrap();
    let cancel = Cancel::new();
    let h = read_lua_header(d.path(), "s.luaskin", &cancel).unwrap();
    let config = Config {
        options: vec![Some(905)],
        ..Config::default()
    };
    let i = common::lua_play(&h, &config, &cancel).unwrap();
    assert!(
        i.callbacks
            .contains(&construct("a slot writer a dropped destination calls")),
        "{:?}",
        i.callbacks
    );
}

#[test]
fn pattern_listings_share_the_entry_bound() {
    use skin_beatoraja::{ImportError, InputLimit};
    let body = format!(
        "table.insert(skin.source, {{ id = \"p\", path = \"p/*.png\" }})\n\
         table.insert(skin.source, {{ id = \"q\", path = \"q/*.png\" }})\n\
         table.insert(skin.image, {{ id = \"x\", src = \"p\", x = 0, y = 0, w = 8, h = 8 }})\n\
         table.insert(skin.image, {{ id = \"y\", src = \"q\", x = 0, y = 0, w = 8, h = 8 }})\n{}{}",
        dst("x", ""),
        dst("y", "")
    );
    let d = folder(&skin(&body));
    for dir in ["p", "q"] {
        for k in 0..2_100 {
            common::write(d.path(), &format!("{dir}/{k}.txt"), b"");
        }
    }
    let cancel = Cancel::new();
    let h = read_lua_header(d.path(), "s.luaskin", &cancel).unwrap();
    let config = Config {
        options: vec![Some(905)],
        ..Config::default()
    };
    assert!(matches!(
        common::lua_play(&h, &config, &cancel),
        Err(ImportError::Input {
            limit: InputLimit::ListEntries,
            ..
        })
    ),);
}

#[test]
fn a_pattern_folder_is_listed_once() {
    let body = format!(
        "table.insert(skin.source, {{ id = \"p\", path = \"p/*.png\" }})\n\
         table.insert(skin.image, {{ id = \"x\", src = \"p\", x = 0, y = 0, w = 8, h = 8 }})\n{}{}",
        dst("x", ""),
        dst("x", "")
    );
    let d = folder(&skin(&body));
    for k in 0..2_100 {
        common::write(d.path(), &format!("p/{k}.txt"), b"");
    }
    let cancel = Cancel::new();
    let h = read_lua_header(d.path(), "s.luaskin", &cancel).unwrap();
    let config = Config {
        options: vec![Some(905)],
        ..Config::default()
    };
    common::lua_play(&h, &config, &cancel).unwrap();
}
