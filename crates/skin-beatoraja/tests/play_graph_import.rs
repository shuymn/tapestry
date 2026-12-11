mod common;

use bms_model::{Chart, ChartBuilder, ChartProfile, ChartSummary, Lane, Tempo, TimeUs};
use common::import_sized;
use common::play::{Drawn, MS};
use skin_beatoraja::{Cancel, Config, NoteKind, Report, Severity, read_lua_header};
use skin_model::{Filter, PlayScore, Quad, Skin};
use tempfile::TempDir;

const AREAS: [[i16; 2]; 5] = [[-20, 20], [-60, 60], [-100, 100], [-120, 120], [-150, 150]];

fn json(tables: &str, dsts: &str) -> (TempDir, Skin, Report) {
    let l = import_sized(
        [1_920, 1_080],
        &format!("{tables} \"destination\": [{dsts}]"),
        &[],
    );
    let i = match l.result {
        Ok(i) => i,
        Err(e) => panic!("{e:?}"),
    };
    (l.dir, i.skin, i.report)
}

fn lua(tables: &str, dsts: &str) -> (TempDir, Skin, Report) {
    let d = tempfile::tempdir().unwrap();
    let entry = format!(
        "local skin = {{ type = 0, name = \"t\", w = 1920, h = 1080 }}\n\
         if not skin_config then return skin end\n\
         skin.source = {{ {{ id = \"a\", path = \"a.png\" }} }}\n\
         {tables}\n\
         skin.destination = {{ {dsts} }}\n\
         return skin\n"
    );
    common::write(d.path(), "s.luaskin", entry.as_bytes());
    common::png(d.path(), "a.png", 64, 64);
    let cancel = Cancel::new();
    let h = read_lua_header(d.path(), "s.luaskin", &cancel).unwrap();
    let i = common::lua_play(&h, &Config::default(), &cancel)
        .unwrap()
        .imported;
    (d, i.skin, i.report)
}

fn taps() -> Chart {
    common::play::chart(100)
}

fn top(quads: &[Quad], x: f32, y: f32) -> Option<[u8; 4]> {
    quads
        .iter()
        .rev()
        .find(|q| {
            let [qx, qy, qw, qh] = q.rect;
            x >= qx && x < qx + qw && y >= qy && y < qy + qh
        })
        .map(|q| q.color.map(|c| (c * 255.0).round() as u8))
}

fn middle(quads: &[Quad]) -> f32 {
    let lo = quads.iter().map(|q| q.rect[1]).fold(f32::MAX, f32::min);
    let hi = quads
        .iter()
        .map(|q| q.rect[1] + q.rect[3])
        .fold(f32::MIN, f32::max);
    f32::midpoint(lo, hi)
}

fn rgba(v: u32) -> [u8; 4] {
    v.to_be_bytes()
}

fn notes(r: &Report) -> Vec<(Severity, NoteKind)> {
    r.notes
        .iter()
        .filter(|n| {
            matches!(
                n.severity,
                Severity::Dropped | Severity::Ignored | Severity::Fallback
            )
        })
        .map(|n| (n.severity, n.kind))
        .collect()
}

fn visualized(skin: Skin, offsets: &[i32]) -> Vec<Quad> {
    let score = PlayScore {
        areas: Some(AREAS),
        ..PlayScore::NONE
    };
    let mut d = Drawn::over_score(skin, &taps(), score);
    for &v in offsets {
        d.record(v);
    }
    d.frame(2_000, &[])
}

#[test]
fn a_timing_visualizer_draws_the_source_defaults_in_json_and_lua() {
    let (_j, json_skin, json_report) = json(
        r#""timingvisualizer": [{"id": "tv"}],"#,
        r#"{"id": "tv", "dst": [{"x": 100, "y": 1000, "w": 301, "h": 20}]}"#,
    );
    let (_l, lua_skin, lua_report) = lua(
        "skin.timingvisualizer = { { id = \"tv\" } }",
        "{ id = \"tv\", dst = { { x = 100, y = 1000, w = 301, h = 20 } } }",
    );
    assert_eq!(notes(&json_report), []);
    assert_eq!(notes(&lua_report), []);
    let q = visualized(json_skin, &[40]);
    assert_eq!(q, visualized(lua_skin, &[40]));
    let y = middle(&q);
    let x0 = 100.0;
    for (texel, want) in [
        (25.0, 0x0000_00ff),
        (35.0, 0x8800_00ff),
        (55.0, 0x8888_00ff),
        (95.0, 0x0088_00ff),
        (135.0, 0x0000_88ff),
        (265.0, 0x8800_00ff),
        (285.0, 0x0000_00ff),
    ] {
        assert_eq!(top(&q, x0 + texel + 0.5, y), Some(rgba(want)), "{texel}");
    }
    assert_eq!(top(&q, x0 + 190.5, y), Some(rgba(0x00ff_00ff)));
}

#[test]
fn a_hit_error_visualizer_draws_the_source_defaults_in_json_and_lua() {
    let (_j, json_skin, json_report) = json(
        r#""hiterrorvisualizer": [{"id": "he"}],"#,
        r#"{"id": "he", "dst": [{"x": 100, "y": 800, "w": 301, "h": 60}]}"#,
    );
    let (_l, lua_skin, lua_report) = lua(
        "skin.hiterrorvisualizer = { { id = \"he\" } }",
        "{ id = \"he\", dst = { { x = 100, y = 800, w = 301, h = 60 } } }",
    );
    assert_eq!(notes(&json_report), []);
    assert_eq!(notes(&lua_report), []);
    let q = visualized(json_skin, &[40]);
    assert_eq!(q, visualized(lua_skin, &[40]));
    let y = middle(&q);
    let x0 = 100.0;
    assert_eq!(top(&q, x0 + 110.5, y), Some(rgba(0xf2cb_3080)));
    assert_eq!(top(&q, x0 + 146.5, y), Some(rgba(0xff00_00ff)));
    assert_eq!(top(&q, x0 + 150.5, y), Some(rgba(0xffff_ffff)));
    assert_eq!(top(&q, x0 + 120.5, y), None);
}

#[test]
fn hit_error_fields_clamp_as_the_source_does() {
    let (_d, skin, report) = json(
        r#""hiterrorvisualizer": [{"id": "he", "lineWidth": 6, "emaMode": 0}],"#,
        r#"{"id": "he", "dst": [{"x": 100, "y": 800, "w": 301, "h": 60}]}"#,
    );
    assert_eq!(notes(&report), []);
    let q = visualized(skin, &[40]);
    let y = middle(&q);
    let line = Some(rgba(0xf2cb_3080));
    assert_eq!(top(&q, 100.0 + 107.5, y), None);
    assert_eq!(top(&q, 100.0 + 108.5, y), line);
    assert_eq!(top(&q, 100.0 + 111.5, y), line);
    assert_eq!(top(&q, 100.0 + 112.5, y), None);
    for window in [0, 101] {
        let (_d, skin, report) = json(
            &format!(
                r#""hiterrorvisualizer": [{{"id": "he", "windowLength": {window}, "colorMode": 2, "lineColor": "00FF00FF", "emaMode": 0}}],"#
            ),
            r#"{"id": "he", "dst": [{"x": 100, "y": 800, "w": 301, "h": 60}]}"#,
        );
        assert_eq!(notes(&report), [], "{window}");
        let q = visualized(skin, &[40]);
        let y = middle(&q);
        assert_eq!(
            top(&q, 100.0 + 110.5, y),
            Some(rgba(0x00ff_00ff)),
            "{window}"
        );
    }
}

#[test]
fn a_visualizer_past_its_caps_drops_with_a_note() {
    let dropped = |field| vec![(Severity::Dropped, NoteKind::UnsupportedField { field })];
    let dst =
        |id: &str| format!(r#"{{"id": "{id}", "dst": [{{"x": 0, "y": 0, "w": 100, "h": 20}}]}}"#);
    for (table, fields, want) in [
        ("timingvisualizer", r#""judgeWidthMillis": 1000"#, vec![]),
        (
            "timingvisualizer",
            r#""judgeWidthMillis": 1001"#,
            dropped("judgeWidthMillis"),
        ),
        (
            "timingvisualizer",
            r#""judgeWidthMillis": 0"#,
            dropped("judgeWidthMillis"),
        ),
        ("timingvisualizer", r#""width": 0"#, dropped("width")),
        ("hiterrorvisualizer", r#""judgeWidthMillis": 1000"#, vec![]),
        (
            "hiterrorvisualizer",
            r#""judgeWidthMillis": 1001"#,
            dropped("judgeWidthMillis"),
        ),
        ("hiterrorvisualizer", r#""width": 4096"#, vec![]),
        ("hiterrorvisualizer", r#""width": 4097"#, dropped("width")),
        ("hiterrorvisualizer", r#""width": 0"#, dropped("width")),
    ] {
        let (_d, skin, report) = json(
            &format!(r#""{table}": [{{"id": "v", {fields}}}],"#),
            &dst("v"),
        );
        assert_eq!(notes(&report), want, "{table} {fields}");
        let drawn = !visualized(skin, &[40]).is_empty();
        assert_eq!(drawn, want.is_empty(), "{table} {fields}");
    }
}

#[test]
fn an_infinite_average_weight_imports() {
    let (_d, skin, report) = json(
        r#""hiterrorvisualizer": [{"id": "he", "alpha": 1e999}],"#,
        r#"{"id": "he", "dst": [{"x": 100, "y": 800, "w": 301, "h": 60}]}"#,
    );
    assert_eq!(notes(&report), []);
    let q = visualized(skin, &[40]);
    let y = middle(&q);
    assert_eq!(top(&q, 100.0 + 0.5, y), Some(rgba(0xff00_00ff)));
}

fn tempo_chart() -> (Chart, ChartProfile) {
    let lane = |l| Lane::new(l).unwrap();
    let mut b = ChartBuilder::new(150_000).bpm(TimeUs(1_000 * MS), 300_000);
    for k in 1..=5 {
        b = b.tap(lane(1), TimeUs(100 * k * MS));
    }
    let mut chart = b
        .tap(lane(2), TimeUs(1_500 * MS))
        .tap(lane(3), TimeUs(2_000 * MS))
        .build()
        .unwrap();
    chart.meta.length = ChartSummary::of(&chart).length;
    let profile = ChartProfile::of(&chart, &[]);
    (chart, profile)
}

fn colours(quads: &[Quad]) -> Vec<[u8; 4]> {
    let mut c: Vec<[u8; 4]> = quads
        .iter()
        .map(|q| q.color.map(|c| (c * 255.0).round() as u8))
        .collect();
    c.sort_unstable();
    c.dedup();
    c
}

#[test]
fn a_bpm_graph_reads_its_colours_as_the_source() {
    let tables = r##""bpmgraph": [{"id": "bg", "mainBPMColor": "#12ab34", "maxBPMColor": "ff000080", "otherBPMColor": "ff00"}],"##;
    let (_d, skin, report) = json(
        tables,
        r#"{"id": "bg", "dst": [{"x": 0, "y": 0, "w": 200, "h": 100}]}"#,
    );
    assert_eq!(
        notes(&report),
        [(
            Severity::Fallback,
            NoteKind::InvalidColour {
                field: "otherBPMColor"
            }
        )]
    );
    let (chart, profile) = tempo_chart();
    let main = Tempo::from_units(150 * Tempo::UNITS_PER_BPM).unwrap();
    let score = PlayScore {
        profile: Some(&profile),
        main: Some(main),
        ..PlayScore::NONE
    };
    let q = Drawn::over_score(skin, &chart, score).frame(0, &[]);
    assert_eq!(
        colours(&q),
        [rgba(0x12ab_34ff), rgba(0x7f7f_7fff), rgba(0xff00_00ff)]
    );
}

#[test]
fn a_bpm_graph_draws_line_widths_past_16_at_16() {
    let (chart, profile) = tempo_chart();
    let main = Tempo::from_units(150 * Tempo::UNITS_PER_BPM).unwrap();
    let score = PlayScore {
        profile: Some(&profile),
        main: Some(main),
        ..PlayScore::NONE
    };
    let dst = r#"{"id": "bg", "dst": [{"x": 0, "y": 0, "w": 200, "h": 100}]}"#;
    let (_d, skin, report) = json(r#""bpmgraph": [{"id": "bg", "lineWidth": 16}],"#, dst);
    assert_eq!(notes(&report), []);
    let q = Drawn::over_score(skin, &chart, score).frame(0, &[]);
    assert_eq!(colours(&q), [rgba(0x00ff_00ff), rgba(0xff00_00ff)]);
    assert_eq!(tallest(&q), 16.0);
    let (_d, skin, _) = json(r#""bpmgraph": [{"id": "bg", "lineWidth": 15}],"#, dst);
    let fifteen = Drawn::over_score(skin, &chart, score).frame(0, &[]);
    assert_eq!(tallest(&fifteen), 15.0);
    let clamped = [(
        Severity::Deviation,
        NoteKind::LineWidthClamped { declared: 40 },
    )];
    let (_d, skin, report) = json(r#""bpmgraph": [{"id": "bg", "lineWidth": 40}],"#, dst);
    assert_eq!(notes(&report), []);
    assert_eq!(deviations(&report), clamped);
    let wide = Drawn::over_score(skin, &chart, score).frame(0, &[]);
    assert_eq!(tallest(&wide), 16.0);
    assert_eq!(wide, q);
    let failed = r#"{"id": "bg", "timer": 3, "dst": [{"x": 0, "y": 0, "w": 200, "h": 100}]}"#;
    let (_d, _, report) = json(r#""bpmgraph": [{"id": "bg", "lineWidth": 40}],"#, failed);
    assert_eq!(deviations(&report), clamped);
}

fn tallest(quads: &[Quad]) -> f32 {
    quads.iter().map(|q| q.rect[3]).fold(0.0, f32::max)
}

fn deviations(r: &Report) -> Vec<(Severity, NoteKind)> {
    r.notes
        .iter()
        .filter(|n| n.severity == Severity::Deviation)
        .map(|n| (n.severity, n.kind))
        .collect()
}

#[test]
fn a_bpm_graph_drops_a_stretch_other_than_the_default() {
    let (_d, _skin, report) = json(
        r#""bpmgraph": [{"id": "bg"}],"#,
        r#"{"id": "bg", "stretch": 9, "dst": [{"x": 0, "y": 0, "w": 200, "h": 100}]}"#,
    );
    assert_eq!(notes(&report), [(Severity::Dropped, NoteKind::Stretch(9))]);
    let (_d, _skin, report) = json(
        r#""bpmgraph": [{"id": "bg"}],"#,
        r#"{"id": "bg", "stretch": 0, "dst": [{"x": 0, "y": 0, "w": 200, "h": 100}]}"#,
    );
    assert_eq!(notes(&report), []);
}

#[test]
fn a_null_colour_is_noted() {
    let (_d, _skin, report) = json(
        r#""bpmgraph": [{"id": "bg", "mainBPMColor": null}],"#,
        r#"{"id": "bg", "dst": [{"x": 0, "y": 0, "w": 200, "h": 100}]}"#,
    );
    assert_eq!(
        notes(&report),
        [(
            Severity::Fallback,
            NoteKind::InvalidColour {
                field: "mainBPMColor"
            }
        )]
    );
    let (_d, skin, report) = json(
        r#""timingvisualizer": [{"id": "tv", "PGColor": null, "PRColor": null}],"#,
        r#"{"id": "tv", "dst": [{"x": 100, "y": 1000, "w": 301, "h": 20}]}"#,
    );
    assert_eq!(
        notes(&report),
        [
            (
                Severity::Fallback,
                NoteKind::InvalidColour { field: "PGColor" }
            ),
            (
                Severity::Fallback,
                NoteKind::InvalidColour { field: "PRColor" }
            ),
        ]
    );
    let q = visualized(skin, &[40]);
    let y = middle(&q);
    assert_eq!(top(&q, 100.0 + 135.5, y), Some(rgba(0xff00_00ff)));
    assert_eq!(top(&q, 100.0 + 25.5, y), Some(rgba(0xff00_00ff)));
}

#[test]
fn a_lua_alpha_string_is_a_numeral() {
    let dst = "{ id = \"he\", dst = { { x = 100, y = 800, w = 301, h = 60 } } }";
    for (alpha, column) in [
        ("18446744073709551616", 0.5),
        (" 0.5 ", 130.5),
        ("\\t0.5", 130.5),
        ("0x[", 150.5),
    ] {
        let (_d, skin, report) = lua(
            &format!("skin.hiterrorvisualizer = {{ {{ id = \"he\", alpha = \"{alpha}\" }} }}"),
            dst,
        );
        assert_eq!(notes(&report), [], "{alpha}");
        let q = visualized(skin, &[40]);
        assert_eq!(
            top(&q, 100.0 + column, middle(&q)),
            Some(rgba(0xff00_00ff)),
            "{alpha}"
        );
    }
    let (_d, skin, _) = json(
        r#""hiterrorvisualizer": [{"id": "he", "alpha": "18446744073709551616"}],"#,
        r#"{"id": "he", "dst": [{"x": 100, "y": 800, "w": 301, "h": 60}]}"#,
    );
    let q = visualized(skin, &[40]);
    assert_eq!(top(&q, 100.0 + 0.5, middle(&q)), Some(rgba(0xff00_00ff)));
}

#[test]
fn a_json_alpha_string_is_a_decimal_numeral() {
    let dst = r#"{"id": "he", "dst": [{"x": 100, "y": 800, "w": 301, "h": 60}]}"#;
    for alpha in ["0.5", " 0.5 "] {
        let (_d, skin, report) = json(
            &format!(r#""hiterrorvisualizer": [{{"id": "he", "alpha": "{alpha}"}}],"#),
            dst,
        );
        assert_eq!(notes(&report), [], "{alpha}");
        let q = visualized(skin, &[40]);
        assert_eq!(
            top(&q, 100.0 + 130.5, middle(&q)),
            Some(rgba(0xff00_00ff)),
            "{alpha}"
        );
    }
    for alpha in [
        "0.5f",
        " 0.5D ",
        "0x1p-1",
        "NaN",
        "Infinity",
        "\\u0001 0.5",
        "0.5ff",
    ] {
        let l = import_sized(
            [1_920, 1_080],
            &format!(
                r#""hiterrorvisualizer": [{{"id": "he", "alpha": "{alpha}"}}], "destination": [{dst}]"#
            ),
            &[],
        );
        assert!(
            matches!(
                l.err(),
                skin_beatoraja::ImportError::Type { field: "alpha", .. }
            ),
            "{alpha}"
        );
    }
}

#[test]
fn a_bpm_graph_notes_its_filter_and_keeps_hard_edges() {
    let (chart, profile) = tempo_chart();
    let main = Tempo::from_units(150 * Tempo::UNITS_PER_BPM).unwrap();
    let score = PlayScore {
        profile: Some(&profile),
        main: Some(main),
        ..PlayScore::NONE
    };
    let (_d, skin, report) = json(
        r#""bpmgraph": [{"id": "bg"}],"#,
        r#"{"id": "bg", "filter": 1, "dst": [
            {"time": 0, "x": 0, "y": 0, "w": 100, "h": 100},
            {"time": 1000, "x": 0, "y": 0, "w": 200, "h": 100},
            {"time": 2000, "x": 0, "y": 0, "w": 200, "h": 100}]}"#,
    );
    assert_eq!(
        notes(&report),
        [(Severity::Ignored, NoteKind::Ignored { field: "filter" })]
    );
    let q = Drawn::over_score(skin, &chart, score).frame(1_000, &[]);
    assert_eq!(
        colours(&q),
        [rgba(0x00ff_00ff), rgba(0x7f7f_7fff), rgba(0xff00_00ff)]
    );
    let right = q
        .iter()
        .map(|q| q.rect[0] + q.rect[2])
        .fold(f32::MIN, f32::max);
    let left = q.iter().map(|q| q.rect[0]).fold(f32::MAX, f32::min);
    assert!((right - left - 200.0).abs() < 1e-3, "{left} {right}");
}

#[test]
fn a_timing_visualizer_hides_whole_with_hidden_plus_off() {
    let l = common::lanes::with(
        r#""timingvisualizer": [{"id": "tv"}]"#,
        &[r#"{"id": "tv", "offset": 5, "dst": [{"x": 500, "y": 1000, "w": 301, "h": 20}]}"#],
    );
    assert!(
        !l.report()
            .notes
            .iter()
            .any(|n| matches!(n.kind, NoteKind::RuntimeOffset(_)))
    );
    let frame = |enabled: bool| {
        let score = PlayScore {
            areas: Some(AREAS),
            ..PlayScore::NONE
        };
        let mut d = Drawn::over_score(l.ok().skin.clone(), &taps(), score);
        d.record(40);
        d.view.hidden = if enabled { 100 } else { 0 };
        let mut readouts = common::play::readouts_for(d.view);
        (readouts.covers.hidden, readouts.covers.hidden_enabled) = (100, enabled);
        d.readouts = Some(readouts);
        d.frame(2_000, &[])
    };
    let band = |q: &[Quad]| colours(q).contains(&rgba(0x0000_88ff));
    let line = |q: &[Quad]| colours(q).contains(&rgba(0x00ff_00ff));
    let on = frame(true);
    assert!(band(&on) && line(&on));
    let off = frame(false);
    assert!(
        !band(&off) && !line(&off),
        "HIDDEN+ off: {:?}",
        colours(&off)
    );
}

#[test]
fn a_notes_graph_is_type_0_revealed_over_500_ms() {
    let dst = r#"{"id": "ng", "dst": [{"x": 0, "y": 0, "w": 300, "h": 100}]}"#;
    let chart = taps();
    let mut chart = chart;
    chart.meta.length = ChartSummary::of(&chart).length;
    let profile = ChartProfile::of(&chart, &[]);
    let score = PlayScore {
        profile: Some(&profile),
        ..PlayScore::NONE
    };
    let frame = |fields: &str, ms: i64| {
        let (_d, skin, report) = json(&format!(r#""judgegraph": [{{"id": "ng"{fields}}}],"#), dst);
        assert_eq!(notes(&report), [], "{fields}");
        Drawn::over_score(skin, &chart, score).frame(ms, &[])
    };
    let chips = |q: Vec<Quad>| -> Vec<Quad> {
        q.into_iter()
            .filter(|q| q.filter == Filter::NearestBase)
            .collect()
    };
    let late = chips(frame("", 1_000));
    assert!(!late.is_empty());
    assert_eq!(chips(frame("", 100)), []);
    assert_eq!(chips(frame(r#", "delay": 0"#, 100)), late);
}

const BIN_1: [u32; 9] = [10, 5, 0, 0, 2, 3, 4, 1, 6];

fn judged(skin: Skin, ms: i64) -> Vec<Quad> {
    let mut chart = (0..100)
        .fold(ChartBuilder::new(150_000).sound("bgm.wav"), |b, i| {
            b.tap(Lane::new(1).unwrap(), TimeUs((1_000 + 10 * i) * MS))
        })
        .bgm(TimeUs(2_500 * MS), bms_model::SoundId(0))
        .build()
        .unwrap();
    chart.meta.length = ChartSummary::of(&chart).length;
    let profile = ChartProfile::of(&chart, &[]);
    assert_eq!(profile.bins().len(), 4);
    let score = PlayScore {
        profile: Some(&profile),
        ..PlayScore::NONE
    };
    let mut d = Drawn::over_score(skin, &chart, score);
    let mut bins = vec![[0; 9]; 512];
    bins[1] = BIN_1;
    d.judgments = Some(bins);
    d.frame(ms, &[])
}

fn cell(quads: &[Quad], c: u32) -> Option<[u8; 4]> {
    top(quads, 140.0, 1_080.0 - 5.0 * c as f32 - 2.5)
}

fn stacked(runs: &[(u32, u32)]) -> Vec<Option<[u8; 4]>> {
    let cells: Vec<_> = runs
        .iter()
        .flat_map(|&(n, c)| std::iter::repeat_n(Some(rgba(c)), n as usize))
        .collect();
    assert_eq!(cells.len(), 100);
    cells
}

fn clear_rows(skin: &Skin, quads: &[Quad]) -> usize {
    let atlas = skin
        .atlas(skin_model::Variant::Lo, common::play::LIMITS, &|| false)
        .unwrap();
    let q = quads
        .iter()
        .filter(|q| q.filter == Filter::NearestBase)
        .find(|q| q.rect[0] <= 140.0 && q.rect[0] + q.rect[2] > 140.0 && q.rect[3] == 69.0 * 5.0)
        .expect("bin 1's grey run");
    let rows = 69 * 5;
    (0..rows)
        .filter(|&r| {
            let fv = (r as f32 + 0.5) / rows as f32;
            common::play::texel_at(&atlas, q, 0.3, fv)[3] == 0
        })
        .count()
}

#[test]
fn play_judge_graph_types_1_and_2_are_imported() {
    let dst_json = r#"{"id": "g", "dst": [{"x": 0, "y": 0, "w": 300, "h": 500}]}"#;
    let dst_lua = "{ id = \"g\", dst = { { x = 0, y = 0, w = 300, h = 500 } } }";
    let grey = 0x5555_55ff;
    let judgment = [
        (69, grey),
        (10, 0x0088_ffff),
        (8, 0x00ff_88ff),
        (4, 0xffff_00ff),
        (1, 0xff88_00ff),
        (8, 0xff00_00ff),
    ];
    let early_late = [
        (69, grey),
        (10, 0x44ff_44ff),
        (5, 0x0088_ffff),
        (2, 0x0022_44ff),
        (3, 0xff88_00ff),
        (4, 0xcc66_00ff),
        (1, 0x8844_00ff),
        (6, 0x4422_00ff),
    ];
    for (ty, runs) in [(1, &judgment[..]), (2, &early_late[..])] {
        let reversed: Vec<_> = runs.iter().rev().copied().collect();
        let (_j, set, report) = json(
            &format!(
                r#""judgegraph": [{{"id": "g", "type": {ty}, "orderReverse": 1, "noGap": 1,
                    "delay": 250, "backTexOff": 1}}],"#
            ),
            dst_json,
        );
        assert_eq!(notes(&report), [], "type {ty}");
        let (_l, set_lua, report) = lua(
            &format!(
                "skin.judgegraph = {{ {{ id = \"g\", type = {ty}, orderReverse = 1, noGap = 1, \
                 delay = 250, backTexOff = 1 }} }}"
            ),
            dst_lua,
        );
        assert_eq!(notes(&report), [], "type {ty}");
        for ms in [0, 125, 250, 3_000] {
            assert_eq!(
                judged(set.clone(), ms),
                judged(set_lua.clone(), ms),
                "type {ty} at {ms} ms"
            );
        }
        let full = judged(set.clone(), 3_000);
        assert_eq!(clear_rows(&set, &full), 0, "type {ty}: noGap");
        let got: Vec<_> = (0..100).map(|c| cell(&full, c)).collect();
        assert_eq!(got, stacked(&reversed), "type {ty}: reversed");
        assert_eq!(top(&full, 85.0, 1_077.5), None, "type {ty}: no background");
        assert_eq!(
            cell(&judged(set, 125), 0),
            Some(rgba(reversed[0].1)),
            "type {ty}: revealed by 125 ms"
        );
        let (_d, plain, report) = json(
            &format!(r#""judgegraph": [{{"id": "g", "type": {ty}}}],"#),
            dst_json,
        );
        assert_eq!(notes(&report), [], "type {ty}");
        let full = judged(plain.clone(), 3_000);
        assert_eq!(clear_rows(&plain, &full), 69, "type {ty}: gaps");
        let got: Vec<_> = (0..100).map(|c| cell(&full, c)).collect();
        assert_eq!(got, stacked(runs), "type {ty}: from grey");
        assert!(
            top(&full, 85.0, 1_077.5).is_some(),
            "type {ty}: the background"
        );
        let early = judged(plain.clone(), 125);
        assert_eq!(
            cell(&early, 0),
            top(&early, 85.0, 1_077.5),
            "type {ty}: 125 ms"
        );
        assert_eq!(
            cell(&judged(plain, 250), 0),
            Some(rgba(grey)),
            "type {ty}: 250 ms"
        );
    }
    let type_note = (
        Severity::Dropped,
        NoteKind::UnsupportedField { field: "type" },
    );
    let (_d, _skin, report) = json(r#""judgegraph": [{"id": "g", "type": 3}],"#, dst_json);
    assert_eq!(notes(&report), [type_note]);
    let d = common::result::folder(&common::result::graph_json(
        r#""judgegraph": [{"id": "g", "type": 0}],"#,
        r#"{"id": "g", "dst": [{"x": 100, "y": 200, "w": 520, "h": 82}]}"#,
    ));
    let imported = common::result::import_result(d.path()).unwrap_or_else(|e| panic!("{e:?}"));
    assert!(
        imported
            .report
            .notes
            .iter()
            .any(|n| (n.severity, n.kind) == type_note),
        "result type 0"
    );
}

#[test]
fn a_play_judge_graph_is_charged_its_cursors_at_import() {
    let play = |n: usize| {
        let dsts: Vec<String> = (0..n)
            .map(|_| r#"{"id": "g", "dst": [{"x": 0, "y": 0, "w": 300, "h": 500}]}"#.to_owned())
            .collect();
        import_sized(
            [1_920, 1_080],
            &format!(
                r#""judgegraph": [{{"id": "g", "type": 2}}], "destination": [{}]"#,
                dsts.join(", ")
            ),
            &[],
        )
        .result
    };
    let quads = |r: &Result<skin_beatoraja::Imported, skin_beatoraja::ImportError>| match r {
        Ok(i) => i.report.usage.widget_quads,
        Err(e) => panic!("{e:?}"),
    };
    let base = quads(&play(0));
    assert_eq!(quads(&play(1)) - base, 5_708);
    assert_eq!(quads(&play(5)) - base, 5 * 5_708);
    match play(6) {
        Err(skin_beatoraja::ImportError::Limit { limit, .. }) => {
            assert_eq!(limit, skin_beatoraja::ImportLimit::WidgetQuads);
        }
        other => panic!("{:?}", other.map(|i| i.report.usage)),
    }
    let result = |graphs: &str| {
        let d = common::result::folder(&common::result::graph_json(
            &format!(r#""judgegraph": [{graphs}],"#),
            r#"{"id": "g", "dst": [{"x": 100, "y": 200, "w": 520, "h": 82}]}"#,
        ));
        common::result::import_result(d.path())
            .unwrap_or_else(|e| panic!("{e:?}"))
            .report
            .usage
            .widget_quads
    };
    assert_eq!(
        result(r#"{"id": "g", "type": 2}"#) - result(r#"{"id": "h", "type": 2}"#),
        5_702
    );
}

#[test]
fn visualizer_colours_read_as_the_graphs_do() {
    let red = Some(0xff00_00ff);
    for (s, want) in [
        ("\"123\"", red),
        ("\"#123\"", red),
        ("\"20ff40\"", Some(0x20ff_40ff)),
        ("\"#20ff40\"", Some(0x20ff_40ff)),
        ("\"20ff408\"", red),
        ("\"#20ff408\"", red),
        ("\"20ff4080\"", Some(0x20ff_4080)),
        ("\"#20ff4080\"", Some(0x20ff_4080)),
        ("\"20ff4080aa\"", red),
        ("\"+10000\"", red),
        ("\"-10000\"", red),
        ("\"#+10000\"", red),
        ("\"+10000ff\"", red),
        ("\"20ff4g\"", red),
        ("\"\"", red),
        ("null", red),
    ] {
        let invalid = want == red;
        let (_d, skin, report) = json(
            &format!(r#""timingvisualizer": [{{"id": "tv", "lineColor": {s}, "PRColor": {s}}}],"#),
            r#"{"id": "tv", "dst": [{"x": 100, "y": 1000, "w": 301, "h": 20}]}"#,
        );
        let expected: &[_] = if invalid {
            &[
                (
                    Severity::Fallback,
                    NoteKind::InvalidColour { field: "lineColor" },
                ),
                (
                    Severity::Fallback,
                    NoteKind::InvalidColour { field: "PRColor" },
                ),
            ]
        } else {
            &[]
        };
        assert_eq!(notes(&report), expected, "timing {s}");
        let q = visualized(skin, &[40]);
        let y = middle(&q);
        assert_eq!(top(&q, 100.0 + 190.5, y), want.map(rgba), "line {s}");
        assert_eq!(top(&q, 100.0 + 25.5, y), want.map(rgba), "POOR {s}");
        let (_d, _, report) = json(
            &format!(
                r#""hiterrorvisualizer": [{{"id": "he", "lineColor": {s}, "PRColor": {s}}}],"#
            ),
            r#"{"id": "he", "dst": [{"x": 100, "y": 800, "w": 301, "h": 60}]}"#,
        );
        assert_eq!(notes(&report), expected, "hit error {s}");
    }
    let (_d, skin, report) = json(
        r#""timingvisualizer": [{"id": "tv", "transparent": 1, "PRColor": "zz"}],"#,
        r#"{"id": "tv", "dst": [{"x": 100, "y": 1000, "w": 301, "h": 20}]}"#,
    );
    assert_eq!(notes(&report), []);
    let q = visualized(skin, &[40]);
    let y = middle(&q);
    assert_eq!(top(&q, 100.0 + 25.5, y), None);
    assert_eq!(top(&q, 100.0 + 35.5, y), Some(rgba(0x8800_00ff)));
}

#[test]
fn hit_error_lines_and_weight_read_as_the_source() {
    let dst = r#"{"id": "he", "dst": [{"x": 100, "y": 800, "w": 301, "h": 60}]}"#;
    let (_d, skin, _) = json(
        r#""hiterrorvisualizer": [{"id": "he", "hiterrorMode": 0}],"#,
        dst,
    );
    let q = visualized(skin, &[40]);
    assert_eq!(top(&q, 100.0 + 110.5, middle(&q)), None);
    let weighted = |q: &[Quad]| top(q, 100.0 + 130.5, middle(q));
    for alpha in ["0.5", "\"0.5\""] {
        let (_d, skin, report) = json(
            &format!(r#""hiterrorvisualizer": [{{"id": "he", "alpha": {alpha}}}],"#),
            dst,
        );
        assert_eq!(notes(&report), [], "{alpha}");
        assert_eq!(
            weighted(&visualized(skin, &[40])),
            Some(rgba(0xff00_00ff)),
            "{alpha}"
        );
    }
    let (_d, skin, _) = lua(
        "skin.hiterrorvisualizer = { { id = \"he\", alpha = 0.5 } }",
        "{ id = \"he\", dst = { { x = 100, y = 800, w = 301, h = 60 } } }",
    );
    assert_eq!(weighted(&visualized(skin, &[40])), Some(rgba(0xff00_00ff)));
}

#[test]
fn a_visualizer_notes_its_stretch_and_filter() {
    let (_d, _skin, report) = json(
        r#""hiterrorvisualizer": [{"id": "he"}],"#,
        r#"{"id": "he", "stretch": 1, "filter": 1, "dst": [{"x": 100, "y": 800, "w": 301, "h": 60}]}"#,
    );
    assert_eq!(
        notes(&report),
        [
            (Severity::Ignored, NoteKind::Ignored { field: "stretch" }),
            (Severity::Ignored, NoteKind::Ignored { field: "filter" }),
        ]
    );
}

#[test]
fn a_failure_visualizer_past_its_caps_refuses() {
    let l = import_sized(
        [1_920, 1_080],
        r#""timingvisualizer": [{"id": "tv", "judgeWidthMillis": 0}],
           "destination": [{"id": "tv", "timer": 3, "dst": [{"x": 0, "y": 0, "w": 100, "h": 20}]}]"#,
        &[],
    );
    assert!(matches!(
        l.err(),
        skin_beatoraja::ImportError::Critical {
            why: NoteKind::UnsupportedField {
                field: "judgeWidthMillis"
            },
            ..
        }
    ));
}

#[test]
fn a_timing_visualizer_clamps_its_line_width() {
    let (_d, skin, report) = json(
        r#""timingvisualizer": [{"id": "tv", "lineWidth": 6}],"#,
        r#"{"id": "tv", "dst": [{"x": 100, "y": 1000, "w": 301, "h": 20}]}"#,
    );
    assert_eq!(notes(&report), []);
    let q = visualized(skin, &[40]);
    let y = middle(&q);
    let green = Some(rgba(0x00ff_00ff));
    assert_eq!(top(&q, 100.0 + 188.6, y), green);
    assert_eq!(top(&q, 100.0 + 192.4, y), green);
    assert_ne!(top(&q, 100.0 + 192.6, y), green);
    assert_ne!(top(&q, 100.0 + 188.4, y), green);
}

#[test]
fn graphs_and_visualizers_follow_the_covers() {
    for (table, id) in [
        ("hiterrorvisualizer", "v"),
        ("timingvisualizer", "v"),
        ("bpmgraph", "v"),
        ("judgegraph", "v"),
    ] {
        let (_d, skin, report) = json(
            &format!(r#""{table}": [{{"id": "{id}"}}],"#),
            r#"{"id": "v", "offsets": [3, 4, 5], "dst": [{"x": 100, "y": 800, "w": 301, "h": 60}]}"#,
        );
        assert!(
            !report
                .notes
                .iter()
                .any(|n| matches!(n.kind, NoteKind::RuntimeOffset(_))),
            "{table}: {:?}",
            notes(&report)
        );
        assert_eq!(skin.kind(), skin_model::ScreenKind::Play, "{table}");
        if table.ends_with("visualizer") {
            assert!(!visualized(skin, &[40]).is_empty(), "{table}");
        }
    }
}
