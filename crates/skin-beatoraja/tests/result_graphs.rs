mod common;

use bms_model::TimeUs;
use common::result::{Res, folder, graph_json, graph_lua, import_result, lua_result, ready, sheet};
use skin_beatoraja::{ImportFacts, NoteKind, Object, Report, Severity};
use skin_model::{BestView, Filter, Quad, ResultView, ScreenKind, Timelines};

fn json_skin(graphs: &str, more: &str, dsts: &str) -> String {
    graph_json(&format!(r#""judgegraph": [{graphs}], {more}"#), dsts)
}

fn lua_skin(graphs: &str, dsts: &str) -> String {
    graph_lua(&format!("skin.judgegraph = {{ {graphs} }}"), dsts)
}

fn view() -> ResultView {
    let bins: Vec<[u32; 9]> = (0..70).map(|i| [i % 7; 9]).collect();
    let notes = bins.iter().map(|b| b.iter().sum::<u32>() + 2).collect();
    ResultView {
        timelines: Some(Timelines::new(TimeUs(1_000_000), bins, notes, None).unwrap()),
        ..ready(1_000, true, BestView::Unavailable)
    }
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

fn graph_quads(r: &mut Res, ms: i64) -> (Vec<Quad>, Vec<Quad>) {
    let quads = r.frame(ms);
    let chips = quads
        .iter()
        .filter(|q| q.filter == Filter::NearestBase)
        .copied()
        .collect();
    let back = quads
        .iter()
        .filter(|q| q.filter == Filter::Nearest && q.rect[0] >= 50.0)
        .copied()
        .collect();
    (chips, back)
}

const GRAPHS_JSON: &str = r#"{"id": "g1", "type": 1, "backTexOff": 0, "delay": 300, "orderReverse": 1, "noGap": 1, "noGapX": 0},
    {"id": "g2", "type": 2, "orderReverse": 2},
    {"id": "g0", "type": 0},
    {"id": "g3", "type": 3}"#;
const GRAPHS_LUA: &str = "{ id = \"g1\", type = 1, backTexOff = 0, delay = 300, orderReverse = 1, \
                          noGap = 1, noGapX = 0 }, { id = \"g2\", type = 2, orderReverse = 2 }, \
                          { id = \"g0\", type = 0 }, { id = \"g3\", type = 3 }";
const DSTS_JSON: &str = r#"{"id": "g1", "dst": [{"x": 100, "y": 200, "w": 520, "h": 82}]},
    {"id": "g2", "dst": [{"x": 100, "y": 400, "w": 520, "h": 82, "a": 200}]},
    {"id": "g0", "dst": [{"x": 100, "y": 600, "w": 520, "h": 82}]},
    {"id": "g3", "dst": [{"x": 100, "y": 700, "w": 520, "h": 82}]}"#;
const DSTS_LUA: &str = "{ id = \"g1\", dst = { { x = 100, y = 200, w = 520, h = 82 } } },\n\
     { id = \"g2\", dst = { { x = 100, y = 400, w = 520, h = 82, a = 200 } } },\n\
     { id = \"g0\", dst = { { x = 100, y = 600, w = 520, h = 82 } } },\n\
     { id = \"g3\", dst = { { x = 100, y = 700, w = 520, h = 82 } } }";

#[test]
fn json_and_lua_judge_graphs_draw_the_same_frames() {
    let j = folder(&json_skin(GRAPHS_JSON, "", DSTS_JSON));
    let json = import_result(j.path()).unwrap_or_else(|e| panic!("{e:?}"));
    let l = sheet();
    common::write(
        l.path(),
        "s.luaskin",
        lua_skin(GRAPHS_LUA, DSTS_LUA).as_bytes(),
    );
    let lua = lua_result(l.path(), &ImportFacts::unavailable(ScreenKind::Result)).unwrap();
    let type_note = (
        Severity::Dropped,
        NoteKind::UnsupportedField { field: "type" },
    );
    for report in [&json.report, &lua.imported.report] {
        let n = notes(report);
        assert_eq!(n.iter().filter(|&&n| n == type_note).count(), 2, "{n:?}");
        assert!(!n.iter().any(|(_, k)| matches!(
            k,
            NoteKind::Unsupported {
                object: Object::JudgeGraph
            }
        )));
    }
    let mut a = Res::new(json.skin);
    let mut b = Res::new(lua.imported.skin);
    a.view(&view());
    b.view(&view());
    for ms in [0, 150, 300, 450, 600] {
        assert_eq!(a.frame(ms), b.frame(ms), "{ms} ms");
    }
    let top = |y: f32| 1_080.0 - y - 82.0;
    let right = |q: &[Quad], y: f32| {
        q.iter()
            .filter(|q| q.rect[1] >= top(y) && q.rect[1] < top(y) + 82.0)
            .map(|q| q.rect[0] + q.rect[2])
            .fold(0.0_f32, f32::max)
    };
    let (chips, back) = graph_quads(&mut a, 150);
    assert!(!back.is_empty());
    assert!((right(&chips, 200.0) - 360.0).abs() <= 520.0 / 70.0);
    assert!((right(&chips, 400.0) - 256.0).abs() <= 520.0 / 70.0);
    let (chips, _) = graph_quads(&mut a, 500);
    assert_eq!(right(&chips, 200.0), 620.0);
    assert_eq!(right(&chips, 400.0), 620.0);
    let bin1 = |y: f32| {
        let mut c: Vec<Quad> = chips
            .iter()
            .filter(|q| q.rect[0] > 107.0 && q.rect[0] < 108.0)
            .filter(|q| q.rect[1] >= top(y) && q.rect[1] < top(y) + 82.0)
            .copied()
            .collect();
        c.sort_by(|a, b| b.rect[1].total_cmp(&a.rect[1]));
        c.iter()
            .map(|q| (q.color[0] * 255.0).round() as u8)
            .collect::<Vec<_>>()
    };
    assert_eq!(bin1(400.0).first(), Some(&0x55));
    assert_eq!(bin1(200.0).last(), Some(&0x55));
    assert!(
        chips
            .iter()
            .filter(|q| q.rect[1] >= top(400.0) && q.rect[1] < top(400.0) + 82.0)
            .all(|q| (q.color[3] - 200.0 / 255.0).abs() < 1e-3)
    );
}

#[test]
fn a_shared_id_is_the_first_table_s() {
    let dst = |id: &str| {
        format!(r#"{{"id": "{id}", "dst": [{{"x": 100, "y": 200, "w": 520, "h": 82}}]}}"#)
    };
    let graph = |id: &str| format!(r#"{{"id": "{id}", "type": 1}}"#);
    let cases: [(&str, &str, Option<Object>); 4] = [
        ("b0", "", None),
        (
            "x",
            r#""bpmgraph": [{"id": "x"}], "timingdistributiongraph": [{"id": "x"}],"#,
            Some(Object::JudgeGraph),
        ),
        (
            "x",
            r#""gauge": {"id": "x", "nodes": ["b0"]},"#,
            Some(Object::JudgeGraph),
        ),
        ("x", "", Some(Object::JudgeGraph)),
    ];
    for (id, more, want) in cases {
        let d = folder(&json_skin(&graph(id), more, &dst(id)));
        let imported = import_result(d.path()).unwrap_or_else(|e| panic!("{e:?}"));
        let unsupported: Vec<Object> = imported
            .report
            .notes
            .iter()
            .filter_map(|n| match n.kind {
                NoteKind::Unsupported { object } => Some(object),
                _ => None,
            })
            .collect();
        let mut r = Res::new(imported.skin);
        r.view(&view());
        let (chips, _) = graph_quads(&mut r, 1_000);
        match want {
            None => {
                assert!(chips.is_empty());
                assert!(unsupported.is_empty(), "{unsupported:?}");
                assert_eq!(
                    r.frame(1_000).iter().filter(|q| q.rect[2] == 520.0).count(),
                    1
                );
            }
            Some(_) => {
                assert!(!chips.is_empty(), "{more}");
                assert!(unsupported.is_empty(), "{more}: {unsupported:?}");
            }
        }
    }
}

#[test]
fn a_filter_keeps_the_graph_with_a_note() {
    let dst = |filter: i32| {
        format!(
            r#"{{"id": "g", "filter": {filter}, "dst": [{{"x": 100, "y": 200, "w": 520, "h": 82}}]}}"#
        )
    };
    let frame = |filter| {
        let d = folder(&json_skin(r#"{"id": "g", "type": 2}"#, "", &dst(filter)));
        let imported = import_result(d.path()).unwrap_or_else(|e| panic!("{e:?}"));
        let n = notes(&imported.report);
        let mut r = Res::new(imported.skin);
        r.view(&view());
        (r.frame(1_000), n)
    };
    let (plain, plain_notes) = frame(0);
    let (filtered, filtered_notes) = frame(1);
    assert_eq!(plain, filtered);
    assert!(plain.iter().any(|q| q.filter == Filter::NearestBase));
    let note = (Severity::Ignored, NoteKind::Ignored { field: "filter" });
    assert!(!plain_notes.contains(&note));
    assert!(filtered_notes.contains(&note));
}

#[test]
fn the_stretch_fits_the_whole_graph() {
    let bounds = |stretch: i32| {
        let dst = format!(
            r#"{{"id": "g", "stretch": {stretch}, "dst": [{{"x": 100, "y": 200, "w": 520, "h": 300}}]}}"#
        );
        let d = folder(&json_skin(r#"{"id": "g", "type": 1}"#, "", &dst));
        let imported = import_result(d.path()).unwrap_or_else(|e| panic!("{e:?}"));
        let mut r = Res::new(imported.skin);
        let mut v = view();
        let bins = vec![[1; 9]; 70];
        v.timelines = Some(Timelines::new(TimeUs(1_000_000), bins, vec![9; 70], None).unwrap());
        r.view(&v);
        let (_, back) = graph_quads(&mut r, 1_000);
        back.iter().fold(
            [f32::MAX, f32::MAX, f32::MIN, f32::MIN],
            |[x0, y0, x1, y1], q| {
                let [x, y, w, h] = q.rect;
                [x0.min(x), y0.min(y), x1.max(x + w), y1.max(y + h)]
            },
        )
    };
    let near = |got: [f32; 4], want: [f32; 4]| {
        assert!(
            got.iter().zip(want).all(|(g, w)| (g - w).abs() < 0.01),
            "{got:?}, expected {want:?}"
        );
    };
    near(bounds(0), [100.0, 580.0, 620.0, 880.0]);
    near(bounds(9), [185.0, 680.0, 535.0, 780.0]);
    near(bounds(1), [100.0, 655.714, 620.0, 804.286]);
    near(bounds(3), [100.0, 580.0, 620.0, 880.0]);
}

fn mask(r: &Res, q: &Quad) -> Vec<String> {
    let side = r.atlas.side();
    let [l, t, rr, b] = q.uv.map(|v| (v * side as f32).round() as u32);
    let px = r.atlas.pages()[usize::from(q.layer - 1)].level(0).unwrap();
    (t..b)
        .map(|y| {
            (l..rr)
                .map(|x| {
                    let i = ((y * side + x) * 4) as usize;
                    if px[i + 3] == 0 { '.' } else { '#' }
                })
                .collect()
        })
        .collect()
}

fn cells(x: usize, y: usize) -> Vec<String> {
    let lit = "#".repeat(x) + &".".repeat(5 - x);
    let cell: Vec<String> = (0..5)
        .map(|row| {
            if row >= 5 - y {
                lit.clone()
            } else {
                ".....".to_owned()
            }
        })
        .collect();
    cell.iter().chain(&cell).chain(&cell).cloned().collect()
}

#[test]
fn the_gap_flags_are_read_on_their_own() {
    let graphs = r#"{"id": "a", "type": 1, "noGap": 1, "noGapX": 0},
        {"id": "b", "type": 1, "noGap": 0, "noGapX": 1},
        {"id": "c", "type": 1, "noGap": 2, "noGapX": 2}"#;
    let dsts = r#"{"id": "a", "dst": [{"x": 100, "y": 200, "w": 100, "h": 100}]},
        {"id": "b", "dst": [{"x": 300, "y": 200, "w": 100, "h": 100}]},
        {"id": "c", "dst": [{"x": 500, "y": 200, "w": 100, "h": 100}]}"#;
    let d = folder(&json_skin(graphs, "", dsts));
    let imported = import_result(d.path()).unwrap_or_else(|e| panic!("{e:?}"));
    let mut r = Res::new(imported.skin);
    let v = ResultView {
        timelines: Some(
            Timelines::new(
                TimeUs(1_000_000),
                vec![[3, 0, 0, 0, 0, 0, 0, 0, 0]],
                vec![3],
                None,
            )
            .unwrap(),
        ),
        ..ready(1_000, true, BestView::Unavailable)
    };
    r.view(&v);
    let (chips, _) = graph_quads(&mut r, 1_000);
    let at = |x: f32| chips.iter().find(|q| q.rect[0] == x).copied().unwrap();
    assert_eq!(mask(&r, &at(100.0)), cells(4, 5));
    assert_eq!(mask(&r, &at(300.0)), cells(5, 4));
    assert_eq!(mask(&r, &at(500.0)), cells(4, 4));
}
