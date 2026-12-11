mod common;

use common::result::{Res, folder, graph_json, graph_lua, import_result, lua_result, ready, sheet};
use rules::GaugeValue;
use skin_beatoraja::{ImportFacts, NoteKind, Object, Report, Severity};
use skin_model::{
    BestView, DEVIATION_SLOTS, GRAPH_COLUMNS, GaugeColumn, GaugeHistory, GaugeLook, Quad,
    ResultView, ScreenKind, Skin,
};

const GAUGE_DST: &str = r#""dst": [{"x": 100, "y": 600, "w": 576, "h": 200}]"#;
const TIMING_DST: &str = r#""dst": [{"x": 100, "y": 200, "w": 301, "h": 100}]"#;

struct Imported {
    _dir: tempfile::TempDir,
    skin: Skin,
    report: Report,
}

fn json(tables: &str, dsts: &str) -> Imported {
    let d = folder(&graph_json(tables, dsts));
    let i = import_result(d.path()).unwrap_or_else(|e| panic!("{e:?}"));
    Imported {
        _dir: d,
        skin: i.skin,
        report: i.report,
    }
}

fn lua(tables: &str, dsts: &str) -> Imported {
    let d = sheet();
    common::write(d.path(), "s.luaskin", graph_lua(tables, dsts).as_bytes());
    let i = lua_result(d.path(), &ImportFacts::unavailable(ScreenKind::Result))
        .unwrap()
        .imported;
    Imported {
        _dir: d,
        skin: i.skin,
        report: i.report,
    }
}

fn pct(p: i64) -> GaugeValue {
    GaugeValue(p * GaugeValue::PERCENT)
}

const AREAS: [[i16; 2]; 5] = [[-20, 20], [-60, 60], [-160, 160], [-220, 220], [-500, 150]];

fn view(look: GaugeLook) -> ResultView {
    let flat = GaugeColumn {
        low: pct(50),
        high: pct(50),
        last: pct(50),
    };
    ResultView {
        gauge: Some(Box::new(GaugeHistory {
            columns: [flat; GRAPH_COLUMNS],
            max: pct(100),
            border: pct(80),
            look,
            reached: 288,
            no_input_from: None,
        })),
        deviations: Some(Box::new([0; DEVIATION_SLOTS])),
        timing_areas: Some(AREAS),
        timing: None,
        ..ready(1_000, true, BestView::Unavailable)
    }
}

fn frame(imported: Imported, view: &ResultView, ms: i64) -> Vec<Quad> {
    let mut r = Res::new(imported.skin);
    r.view(view);
    r.frame(ms)
}

fn colour_at(quads: &[Quad], x: f32, y: f32) -> Option<[u8; 4]> {
    let mut hit = quads.iter().filter(|q| {
        let [qx, qy, qw, qh] = q.rect;
        x >= qx && x < qx + qw && y >= qy && y < qy + qh
    });
    let q = hit.next()?;
    hit.next()
        .is_none()
        .then(|| q.color.map(|c| (c * 255.0).round() as u8))
}

fn gauge_back(quads: &[Quad]) -> Option<[u8; 4]> {
    colour_at(quads, 101.0, 470.0)
}

fn perfect(quads: &[Quad]) -> Option<[u8; 4]> {
    colour_at(quads, 255.5, 830.0)
}

fn notes(r: &Report) -> Vec<(Severity, NoteKind)> {
    let mut n: Vec<_> = r
        .notes
        .iter()
        .filter(|n| {
            matches!(
                n.severity,
                Severity::Dropped | Severity::Ignored | Severity::Fallback
            )
        })
        .map(|n| (n.severity, n.kind))
        .collect();
    n.sort_by_key(|n| format!("{n:?}"));
    n
}

const BOTH_JSON: &str =
    r#""gaugegraph": [{"id": "gg"}], "timingdistributiongraph": [{"id": "td"}],"#;
const BOTH_LUA: &str = "skin.gaugegraph = { { id = \"gg\" } }\n\
                        skin.timingdistributiongraph = { { id = \"td\" } }";

fn both_dsts_json() -> String {
    format!(r#"{{"id": "gg", {GAUGE_DST}}}, {{"id": "td", {TIMING_DST}}}"#)
}
const BOTH_DSTS_LUA: &str = "{ id = \"gg\", dst = { { x = 100, y = 600, w = 576, h = 200 } } },\n\
     { id = \"td\", dst = { { x = 100, y = 200, w = 301, h = 100 } } }";

#[test]
fn json_and_lua_graphs_draw_the_same_frames_with_the_defaults() {
    let v = view(GaugeLook::Normal);
    let j = json(BOTH_JSON, &both_dsts_json());
    let l = lua(BOTH_LUA, BOTH_DSTS_LUA);
    assert_eq!(notes(&j.report), notes(&l.report));
    assert!(!notes(&j.report).iter().any(|(_, k)| matches!(
        k,
        NoteKind::Unsupported {
            object: Object::GaugeGraph | Object::TimingDistribution
        } | NoteKind::InvalidColour { .. }
    )));
    let mut a = Res::new(j.skin);
    let mut b = Res::new(l.skin);
    a.view(&v);
    b.view(&v);
    for ms in [0, 750, 2_000] {
        assert_eq!(a.frame(ms), b.frame(ms), "{ms} ms");
    }
    let q = a.frame(2_000);
    assert_eq!(gauge_back(&q), Some([0x00, 0x44, 0x00, 0xff]));
    assert_eq!(perfect(&q), Some([0x00, 0x00, 0x88, 0xff]));
    assert_eq!(colour_at(&q, 120.5, 830.0), Some([0x88, 0x88, 0x00, 0xff]));
    assert_eq!(colour_at(&q, 250.5, 781.0).map(|c| c[3]), Some(0xff));
}

#[test]
fn the_gauge_graph_reads_its_colours() {
    let dst = format!(r#"{{"id": "gg", {GAUGE_DST}}}"#);
    let named = json(
        r#""gaugegraph": [{"id": "gg", "grooveFailBGColor": "123456", "exHardBGColor": "abcdef80"}],"#,
        &dst,
    );
    let q = frame(named, &view(GaugeLook::Normal), 2_000);
    assert_eq!(gauge_back(&q), Some([0x12, 0x34, 0x56, 0xff]));
    let named = json(
        r#""gaugegraph": [{"id": "gg", "exHardBGColor": "abcdef80"}],"#,
        &dst,
    );
    let q = frame(named, &view(GaugeLook::ExHard), 2_000);
    assert_eq!(gauge_back(&q), Some([0xab, 0xcd, 0xef, 0x80]));
    let entries = (0..12)
        .map(|i| {
            if i == 11 {
                "\"zzzzzz\"".to_owned()
            } else {
                format!("\"{:02x}0000\"", i + 1)
            }
        })
        .collect::<Vec<_>>()
        .join(", ");
    let array = |look| {
        let imported = json(
            &format!(r#""gaugegraph": [{{"id": "gg", "color": [{entries}]}}],"#),
            &dst,
        );
        let n = notes(&imported.report);
        (frame(imported, &view(look), 2_000), n)
    };
    let (q, n) = array(GaugeLook::Easy);
    assert_eq!(gauge_back(&q), Some([0x08, 0x00, 0x00, 0xff]));
    let (q, _) = array(GaugeLook::Normal);
    assert_eq!(gauge_back(&q), Some([0xff, 0x00, 0x00, 0xff]));
    assert!(n.contains(&(
        Severity::Fallback,
        NoteKind::InvalidColour { field: "color" }
    )));
    let (q, _) = array(GaugeLook::Hard);
    assert_eq!(gauge_back(&q), Some([0x00, 0x00, 0x00, 0xff]));
}

#[test]
fn a_colour_is_plain_hex_or_red_with_a_note() {
    let cases: [(&str, [u8; 4]); 7] = [
        ("ff00ff", [0xff, 0x00, 0xff, 0xff]),
        ("#ff00ff80", [0xff, 0x00, 0xff, 0x80]),
        ("ff00", [0xff, 0x00, 0x00, 0xff]),
        ("ff00ff8", [0xff, 0x00, 0x00, 0xff]),
        ("+10000", [0xff, 0x00, 0x00, 0xff]),
        ("zzzzzz", [0xff, 0x00, 0x00, 0xff]),
        ("ff00ffaabb", [0xff, 0x00, 0x00, 0xff]),
    ];
    let note = (
        Severity::Fallback,
        NoteKind::InvalidColour { field: "PGColor" },
    );
    let dst = format!(r#"{{"id": "td", {TIMING_DST}}}"#);
    let lua_dst = "{ id = \"td\", dst = { { x = 100, y = 200, w = 301, h = 100 } } }";
    for (i, (s, want)) in cases.into_iter().enumerate() {
        let valid = i < 2;
        let j = json(
            &format!(r#""timingdistributiongraph": [{{"id": "td", "PGColor": "{s}"}}],"#),
            &dst,
        );
        assert_eq!(notes(&j.report).contains(&note), !valid, "{s}");
        let l = lua(
            &format!("skin.timingdistributiongraph = {{ {{ id = \"td\", PGColor = \"{s}\" }} }}"),
            lua_dst,
        );
        assert_eq!(notes(&l.report).contains(&note), !valid, "{s} (Lua)");
        let v = view(GaugeLook::Normal);
        let (qj, ql) = (frame(j, &v, 0), frame(l, &v, 0));
        assert_eq!(qj, ql, "{s}");
        assert_eq!(perfect(&qj), Some(want), "{s}");
    }
}

#[test]
fn a_distribution_past_4096_columns_drops_with_a_note() {
    let dst = format!(r#"{{"id": "td", {TIMING_DST}}}"#);
    let note = (
        Severity::Dropped,
        NoteKind::UnsupportedField { field: "width" },
    );
    for (width, line, kept) in [
        (4_096, 1, true),
        (8_192, 2, true),
        (4_097, 1, false),
        (8_194, 2, false),
    ] {
        let j = json(
            &format!(
                r#""timingdistributiongraph": [{{"id": "td", "width": {width}, "lineWidth": {line}}}],"#
            ),
            &dst,
        );
        assert_eq!(notes(&j.report).contains(&note), !kept, "{width} / {line}");
        let q = frame(j, &view(GaugeLook::Normal), 0);
        assert_eq!(
            perfect(&q).is_some() || colour_at(&q, 250.5, 830.0).is_some(),
            kept,
            "{width} / {line}"
        );
    }
}

#[test]
fn a_filter_keeps_either_graph_with_a_note() {
    let dsts = |filter: i32| {
        format!(
            r#"{{"id": "gg", "filter": {filter}, {GAUGE_DST}}}, {{"id": "td", "filter": {filter}, {TIMING_DST}}}"#
        )
    };
    let (plain, filtered) = (json(BOTH_JSON, &dsts(0)), json(BOTH_JSON, &dsts(1)));
    let note = (Severity::Ignored, NoteKind::Ignored { field: "filter" });
    assert_eq!(
        notes(&plain.report).iter().filter(|&&n| n == note).count(),
        0
    );
    assert_eq!(
        notes(&filtered.report)
            .iter()
            .filter(|&&n| n == note)
            .count(),
        2
    );
    let v = view(GaugeLook::Normal);
    let (a, b) = (frame(plain, &v, 2_000), frame(filtered, &v, 2_000));
    assert_eq!(a, b);
    assert!(gauge_back(&a).is_some() && perfect(&a).is_some());
}

fn bounds(quads: &[Quad], [x0, y0, x1, y1]: [f32; 4]) -> [f32; 4] {
    quads
        .iter()
        .filter(|q| q.rect[0] >= x0 && q.rect[1] >= y0 && q.rect[0] < x1 && q.rect[1] < y1)
        .fold(
            [f32::MAX, f32::MAX, f32::MIN, f32::MIN],
            |[a, b, c, d], q| {
                let [x, y, w, h] = q.rect;
                [a.min(x), b.min(y), c.max(x + w), d.max(y + h)]
            },
        )
}

#[test]
fn a_distributions_stretch_fits_it_and_a_gauge_graphs_changes_nothing() {
    let td = |stretch: i32| {
        let dst = format!(
            r#"{{"id": "td", "stretch": {stretch}, "dst": [{{"x": 100, "y": 200, "w": 602, "h": 200}}]}}"#
        );
        let q = frame(
            json(r#""timingdistributiongraph": [{"id": "td"}],"#, &dst),
            &view(GaugeLook::Normal),
            0,
        );
        bounds(&q, [50.0, 600.0, 1_000.0, 1_000.0])
    };
    let near = |got: [f32; 4], want: [f32; 4]| {
        assert!(
            got.iter().zip(want).all(|(g, w)| (g - w).abs() < 0.01),
            "{got:?}, expected {want:?}"
        );
    };
    near(td(0), [100.0, 680.0, 702.0, 880.0]);
    near(td(9), [250.5, 775.0, 551.5, 785.0]);
    near(td(3), [100.0, 680.0, 702.0, 880.0]);
    let gg = |stretch: i32| {
        let dst = format!(r#"{{"id": "gg", "stretch": {stretch}, {GAUGE_DST}}}"#);
        frame(
            json(r#""gaugegraph": [{"id": "gg"}],"#, &dst),
            &view(GaugeLook::Normal),
            2_000,
        )
    };
    let plain = gg(0);
    for stretch in 1..=10 {
        assert_eq!(gg(stretch), plain, "stretch {stretch}");
    }
}

fn opaque(r: u8, g: u8, b: u8) -> [u8; 4] {
    [r, g, b, 0xff]
}

fn hex([r, g, b, a]: [u8; 4]) -> String {
    format!("{r:02x}{g:02x}{b:02x}{a:02x}")
}

fn fields(fields: &[(&str, [u8; 4])]) -> (String, String) {
    let join = |f: &dyn Fn(&str, String) -> String| {
        fields
            .iter()
            .map(|&(n, c)| f(n, hex(c)))
            .collect::<Vec<_>>()
            .join(", ")
    };
    (
        join(&|n, c| format!(r#""{n}": "{c}""#)),
        join(&|n, c| format!("{n} = \"{c}\"")),
    )
}

const GAUGE_LUA_DST: &str = "{ id = \"gg\", dst = { { x = 100, y = 600, w = 576, h = 200 } } }";

fn gauge_case(json_members: &str, lua_members: &str, look: GaugeLook) -> Roles {
    let dst = format!(r#"{{"id": "gg", {GAUGE_DST}}}"#);
    let j = json(
        &format!(r#""gaugegraph": [{{"id": "gg", {json_members}}}],"#),
        &dst,
    );
    let l = lua(
        &format!("skin.gaugegraph = {{ {{ id = \"gg\", {lua_members} }} }}"),
        GAUGE_LUA_DST,
    );
    let v = split_view(look);
    let (qj, ql) = (frame(j, &v, 2_000), frame(l, &v, 2_000));
    assert_eq!(qj, ql, "{look:?}");
    gauge_roles(&qj)
}

fn split_view(look: GaugeLook) -> ResultView {
    let at = |p| GaugeColumn {
        low: pct(p),
        high: pct(p),
        last: pct(p),
    };
    let mut columns = [at(50); GRAPH_COLUMNS];
    for c in &mut columns[144..] {
        *c = at(90);
    }
    columns[144].low = pct(50);
    let mut v = view(look);
    v.gauge.as_mut().unwrap().columns = columns;
    v
}

type Roles = ([u8; 4], [u8; 4], Vec<[u8; 4]>, Vec<[u8; 4]>);

fn gauge_roles(quads: &[Quad]) -> Roles {
    let rgb = |q: &Quad| q.color.map(|c| (c * 255.0).round() as u8);
    let inside = |q: &&Quad| q.rect[0] >= 99.0 && q.rect[1] >= 279.0 && q.rect[1] < 481.0;
    let backs: Vec<&Quad> = quads
        .iter()
        .filter(inside)
        .filter(|q| q.rect[2] == 576.0)
        .collect();
    let low = backs
        .iter()
        .max_by(|a, b| a.rect[1].total_cmp(&b.rect[1]))
        .unwrap();
    let high = backs
        .iter()
        .min_by(|a, b| a.rect[1].total_cmp(&b.rect[1]))
        .unwrap();
    let yb = 480.0 - 0.8 * 198.0;
    let mut below = Vec::new();
    let mut above = Vec::new();
    for q in quads.iter().filter(inside).filter(|q| q.rect[2] < 576.0) {
        let c = rgb(q);
        if q.rect[1] >= yb - 1e-3 {
            below.push(c);
        } else if q.rect[1] + q.rect[3] <= yb + 1e-3 {
            above.push(c);
        }
    }
    for v in [&mut below, &mut above] {
        v.sort_unstable();
        v.dedup();
    }
    (rgb(low), rgb(high), below, above)
}

#[test]
fn every_gauge_graph_colour_reaches_its_role() {
    let named: Vec<(&str, [u8; 4])> = [
        "assistClearBGColor",
        "assistAndEasyFailBGColor",
        "grooveFailBGColor",
        "grooveClearAndHardBGColor",
        "exHardBGColor",
        "hazardBGColor",
        "assistClearLineColor",
        "assistAndEasyFailLineColor",
        "grooveFailLineColor",
        "grooveClearAndHardLineColor",
        "exHardLineColor",
        "hazardLineColor",
        "borderlineColor",
        "borderColor",
    ]
    .into_iter()
    .zip(0_u8..)
    .map(|(n, i)| (n, opaque(10 + i, 100 + i, 200 + i)))
    .collect();
    let (json_fields, lua_fields) = fields(&named);
    let c = |i: usize| named[i].1;
    for (i, look) in GaugeLook::ALL.into_iter().enumerate() {
        let (back, border_back, line, border_line) = if i < 3 {
            (c(i), c(13), c(6 + i), c(12))
        } else {
            (c(i), c(i), c(6 + i), c(6 + i))
        };
        assert_eq!(
            gauge_case(&json_fields, &lua_fields, look),
            (back, border_back, vec![line], vec![border_line]),
            "{look:?}"
        );
    }
    let entries: Vec<[u8; 4]> = (0..24_u8)
        .map(|i| opaque(10 + i, 60 + i, 110 + i))
        .collect();
    let array = entries
        .iter()
        .map(|&e| format!("\"{}\"", hex(e)))
        .collect::<Vec<_>>()
        .join(", ");
    for (i, look) in GaugeLook::ALL.into_iter().enumerate() {
        let e = |k: usize| entries[4 * i + k];
        assert_eq!(
            gauge_case(
                &format!(r#""color": [{array}]"#),
                &format!("color = {{ {array} }}"),
                look
            ),
            (e(3), e(1), vec![e(2)], vec![e(0)]),
            "{look:?}"
        );
    }
}

const SMALL_AREAS: [[i16; 2]; 5] = [[-10, 10], [-20, 20], [-30, 30], [-40, 40], [-60, 60]];

fn stats_view() -> ResultView {
    let mut d = [0; DEVIATION_SLOTS];
    d[80] = 5;
    ResultView {
        deviations: Some(Box::new(d)),
        timing_areas: Some(SMALL_AREAS),
        timing: Some(skin_model::TimingStats {
            samples: 5,
            mean_x100: -149,
            sd_x100: 1_234,
        }),
        ..view(GaugeLook::Normal)
    }
}

fn at_ms(quads: &[Quad], ms: i32, row: f32) -> Option<[u8; 4]> {
    colour_at(quads, 250.5 + ms as f32, 780.0 + row * 10.0 + 5.0)
}

fn timing_fields() -> Vec<(&'static str, [u8; 4])> {
    [
        "graphColor",
        "averageColor",
        "devColor",
        "PGColor",
        "GRColor",
        "GDColor",
        "BDColor",
        "PRColor",
    ]
    .into_iter()
    .zip(0_u8..)
    .map(|(n, i)| (n, opaque(20 + i, 120 + i, 220 - i)))
    .collect()
}

fn timing_records(
    colours: &[(&str, [u8; 4])],
    more_json: &str,
    more_lua: &str,
) -> (String, String) {
    let (j, l) = fields(colours);
    (
        format!(r#""timingdistributiongraph": [{{"id": "td", {j}{more_json}}}],"#),
        format!("skin.timingdistributiongraph = {{ {{ id = \"td\", {l}{more_lua} }} }}"),
    )
}

const TIMING_LUA_DST: &str = "{ id = \"td\", dst = { { x = 100, y = 200, w = 301, h = 100 } } }";

#[test]
fn every_distribution_colour_reaches_its_role() {
    let fields = timing_fields();
    let (tj, tl) = timing_records(&fields, "", "");
    let dst = format!(r#"{{"id": "td", {TIMING_DST}}}"#);
    let v = stats_view();
    let qj = frame(json(&tj, &dst), &v, 0);
    let ql = frame(lua(&tl, TIMING_LUA_DST), &v, 0);
    assert_eq!(qj, ql);
    let c = |i: usize| Some(fields[i].1);
    assert_eq!(at_ms(&qj, -70, 9.0), c(0), "bar");
    assert_eq!(at_ms(&qj, -1, 5.0), c(1), "average");
    assert_eq!(at_ms(&qj, 11, 5.0), c(2), "σ");
    for (k, ms) in [5, 15, 25, 35, 55].into_iter().enumerate() {
        assert_eq!(at_ms(&qj, ms, 5.0), c(3 + k), "area {k}");
    }
}

#[test]
fn the_line_flags_are_on_only_at_one() {
    let fields = timing_fields();
    let c = |i: usize| Some(fields[i].1);
    let dst = format!(r#"{{"id": "td", {TIMING_DST}}}"#);
    let v = stats_view();
    for flag in [-1, 0, 1, 2] {
        for (name, ms, line, area) in [("drawAverage", -1, 1, 3), ("drawDev", 11, 2, 4)] {
            let other = if name == "drawAverage" {
                "drawDev"
            } else {
                "drawAverage"
            };
            let (tj, tl) = timing_records(
                &fields,
                &format!(r#", "{name}": {flag}, "{other}": 0"#),
                &format!(", {name} = {flag}, {other} = 0"),
            );
            let qj = frame(json(&tj, &dst), &v, 0);
            let ql = frame(lua(&tl, TIMING_LUA_DST), &v, 0);
            assert_eq!(qj, ql, "{name} {flag}");
            let want = if flag == 1 { c(line) } else { c(area) };
            assert_eq!(at_ms(&qj, ms, 5.0), want, "{name} {flag}");
        }
    }
}

#[test]
fn the_columns_divide_and_clamp_as_the_source() {
    let fields = timing_fields();
    let c = |i: usize| Some(fields[i].1);
    let dst = format!(r#"{{"id": "td", {TIMING_DST}}}"#);
    let mut v = stats_view();
    v.timing = None;
    let case = |line: i32| {
        let (tj, _) = timing_records(&fields, &format!(r#", "lineWidth": {line}"#), "");
        let j = json(&tj, &dst);
        let charge = j.report.usage.widget_quads;
        (frame(j, &v, 0), charge)
    };
    let (q, charge) = case(2);
    assert_eq!(charge, 4 + 5 * 150 + 11);
    let col = |j: f32| 100.0 + 301.0 * (j + 0.5) / 150.0;
    assert_eq!(colour_at(&q, col(85.0), 830.0), c(3));
    assert_eq!(colour_at(&q, col(86.0), 830.0), c(4));
    for line in [0, -5] {
        let (q, charge) = case(line);
        assert_eq!(charge, 4 + 1_516, "{line}");
        assert_eq!(at_ms(&q, 10, 5.0), c(3), "{line}");
        assert_eq!(at_ms(&q, 11, 5.0), c(4), "{line}");
    }
    let (q, charge) = case(1_000);
    assert_eq!(charge, 4 + 5 + 11);
    assert_eq!(colour_at(&q, 101.0, 830.0), c(3));
    assert_eq!(colour_at(&q, 400.0, 830.0), c(3));
}

#[test]
fn a_graphs_keys_move_it() {
    let dsts = r#"{"id": "gg", "dst": [{"time": 0, "x": 100, "y": 600, "w": 576, "h": 200}, {"time": 1000, "x": 300, "y": 600, "w": 576, "h": 200}]},
        {"id": "td", "dst": [{"time": 0, "x": 100, "y": 200, "w": 301, "h": 100}, {"time": 1000, "x": 300, "y": 200, "w": 301, "h": 100}]}"#;
    let q = frame(json(BOTH_JSON, dsts), &view(GaugeLook::Normal), 500);
    let left = |top: f32| {
        q.iter()
            .filter(|q| q.rect[1] >= top && q.rect[1] < top + 100.0)
            .map(|q| q.rect[0])
            .fold(f32::MAX, f32::min)
    };
    assert_eq!(left(280.0), 200.0);
    assert_eq!(left(780.0), 200.0);
}
