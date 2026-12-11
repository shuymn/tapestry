//! The play's progress a play skin reads (docs/stage3.md R3): a `slider`
//! of type 6 (`musicprogress`, `skin/property/FloatPropertyFactory.java:
//! 128-136`), moved by its range times the progress toward its angle
//! (`skin/SkinSlider.java:116-120`), its range scaled to the reference
//! canvas across or down (`skin/json/JsonSkinObjectLoader.java:398-415`),
//! with a D4 note: the progress runs to the play's finish point, its share
//! in floored parts per million where the source divides in `float`, and
//! over a practice round's own section.

mod common;

use bms_model::{Chart, ChartBuilder, Lane, TimeUs};
use common::play::{Drawn, MS, context};
use common::{Loaded, import_sized, write};
use skin_beatoraja::{Cancel, Config, DeviationId, NoteKind, Object, Severity, read_lua_header};
use skin_model::{Attempt, PlayContext, Skin};

fn chart() -> Chart {
    ChartBuilder::new(150_000)
        .tap(Lane::new(1).unwrap(), TimeUs(2_000 * MS))
        .build()
        .unwrap()
}

const SLIDERS: &str = r#""slider": [
    {"id": "u", "src": "a", "w": 8, "h": 8, "type": 6, "angle": 0, "range": 200},
    {"id": "r", "src": "a", "w": 8, "h": 8, "type": 6, "angle": 1, "range": 300},
    {"id": "d", "src": "a", "w": 8, "h": 8, "type": 6, "angle": 2, "range": 200},
    {"id": "l", "src": "a", "w": 8, "h": 8, "type": 6, "angle": 3, "range": 300}],
  "destination": [
    {"id": "u", "dst": [{"x": 100, "y": 300, "w": 20, "h": 10}]},
    {"id": "r", "dst": [{"x": 100, "y": 300, "w": 20, "h": 10}]},
    {"id": "d", "dst": [{"x": 100, "y": 300, "w": 20, "h": 10}]},
    {"id": "l", "dst": [{"x": 100, "y": 300, "w": 20, "h": 10}]}]"#;

fn sliders() -> Loaded {
    import_sized([1_280, 720], SLIDERS, &[])
}

fn moved(p: f64) -> Vec<[i32; 4]> {
    let (down, across) = ((300.0 * p).round() as i32, (450.0 * p).round() as i32);
    vec![
        [150, 615 - down, 30, 15],
        [150 + across, 615, 30, 15],
        [150, 615 + down, 30, 15],
        [150 - across, 615, 30, 15],
    ]
}

#[test]
fn a_type_six_slider_is_kept_with_a_d4_note() {
    let l = sliders();
    let kinds: Vec<(Severity, NoteKind)> = l
        .report()
        .notes
        .iter()
        .map(|n| (n.severity, n.kind))
        .collect();
    assert_eq!(
        kinds,
        [(Severity::Deviation, NoteKind::Deviation(DeviationId::D4)); 4]
    );
}

const FINISH: TimeUs = TimeUs(7_000 * MS);

fn finishing(skin: Skin, lead_in_ms: i64) -> Drawn {
    let mut d = Drawn::over(skin.clone(), &chart());
    let ctx = PlayContext {
        attempt: Attempt::Full {
            lead_in: TimeUs(lead_in_ms * MS),
            finish: FINISH,
        },
        ..context()
    };
    d.play = skin.prepare(&d.chart, &ctx).unwrap();
    d
}

#[test]
fn the_sliders_follow_the_progress() {
    let l = sliders();
    let mut d = finishing(l.ok().skin.clone(), 1_000);
    for (ms, p) in [
        (-500, 0.0),
        (0, 0.0),
        (1_400, 0.2),
        (2_100, 0.3),
        (3_500, 0.5),
        (7_000, 1.0),
        (9_000, 1.0),
    ] {
        assert_eq!(d.rects(ms), moved(p), "{ms} ms");
    }
}

#[test]
fn loading_draws_the_sliders_unmoved() {
    let mut l = sliders().loading();
    for ms in [0, 2_000] {
        assert_eq!(l.rects(ms), moved(0.0), "{ms} ms");
    }
}

#[test]
fn other_type_six_sliders_are_dropped() {
    let one = |fields: &str| {
        import_sized(
            [1_920, 1_080],
            &format!(
                r#""slider": [{{"id": "s", "src": "a", "w": 8, "h": 8, "type": 6{fields}}}],
                   "destination": [{{"id": "s", "dst": [{{"x": 0, "y": 0, "w": 8, "h": 8}}]}}]"#
            ),
            &[],
        )
    };
    let field = |field| NoteKind::UnsupportedField { field };
    for (fields, why) in [
        (r#", "angle": 4, "range": 10"#, field("angle")),
        (r#", "angle": -1, "range": 10"#, field("angle")),
        (r#", "angle": 1, "range": -1"#, field("range")),
        (r#", "angle": 1, "range": 10, "value": 71"#, field("value")),
        (
            r#", "angle": 1, "range": 10, "isRefNum": true"#,
            field("isRefNum"),
        ),
    ] {
        let l = one(fields);
        let dropped: Vec<NoteKind> = l
            .report()
            .notes
            .iter()
            .filter(|n| n.severity == Severity::Dropped)
            .map(|n| n.kind)
            .collect();
        assert_eq!(dropped, [why], "{fields}");
        assert!(l.ok().skin.quad_capacity() <= 1, "{fields}");
    }
    let l = one(r#", "angle": 1, "range": 2000000000"#);
    match l.err() {
        skin_beatoraja::ImportError::Range { field, .. } => assert_eq!(field, "range"),
        e => panic!("{e:?}"),
    }
    let l = import_sized(
        [1_920, 1_080],
        r#""slider": [{"id": "s", "src": "a", "w": 8, "h": 8, "type": 7, "angle": 1, "range": 10}],
           "destination": [{"id": "s", "dst": [{"x": 0, "y": 0, "w": 8, "h": 8}]}]"#,
        &[],
    );
    assert!(l.report().notes.iter().any(|n| n.kind
        == NoteKind::Unsupported {
            object: Object::Slider
        }));
}

#[test]
fn a_progress_range_is_exact_at_900() {
    let l = import_sized(
        [1_600, 900],
        r#""slider": [{"id": "r", "src": "a", "w": 8, "h": 8, "type": 6, "angle": 1, "range": 7}],
           "destination": [{"id": "r", "dst": [{"x": 100, "y": 300, "w": 20, "h": 10}]}]"#,
        &[],
    );
    let mut d = Drawn::over_context(
        l.ok().skin.clone(),
        &chart(),
        &common::play::finishing(FINISH, None),
    );
    let mut x = |ms| d.frame(ms, &[]).first().unwrap().rect[0];
    let (still, moved) = (x(0), x(3_500));
    assert_eq!(still, 120.0);
    assert!((moved - still - 4.2).abs() < 1e-4, "{still} {moved}");
}

#[test]
fn a_lua_skins_slider_follows_the_progress() {
    let d = tempfile::tempdir().unwrap();
    write(
        d.path(),
        "s.luaskin",
        b"local skin = { type = 0, name = \"p\", w = 1280, h = 720 }\n\
          if not skin_config then return skin end\n\
          skin.source = { { id = \"a\", path = \"a.png\" } }\n\
          skin.slider = { { id = \"r\", src = \"a\", x = 0, y = 0, w = 8, h = 8, type = 6,\n\
            angle = 1, range = 300 } }\n\
          skin.destination = { { id = \"r\", dst = { { x = 100, y = 300, w = 20, h = 10 } } } }\n\
          return skin\n",
    );
    common::png(d.path(), "a.png", 64, 64);
    let cancel = Cancel::new();
    let h = read_lua_header(d.path(), "s.luaskin", &cancel).unwrap();
    let i = common::lua_play(&h, &Config::default(), &cancel).unwrap();
    let kinds: Vec<NoteKind> = i.imported.report.notes.iter().map(|n| n.kind).collect();
    assert_eq!(kinds, [NoteKind::Deviation(DeviationId::D4)]);
    let mut d = finishing(i.imported.skin, 0);
    assert_eq!(d.rects(3_500), [moved(0.5)[1]]);
    assert_eq!(d.rects(7_000), [moved(1.0)[1]]);
}
