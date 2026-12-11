mod graph_support;

use bms_model::TimeUs;
use graph_support::{GFx, SOLID, inside, moving_element, near, ready, skin_with, source_element};
use rules::GaugeValue;
use skin_model::{
    GRAPH_COLUMNS, GaugeColumn, GaugeGraphColors, GaugeGraphDef, GaugeHistory, GaugeLook,
    ResultDefs, ResultStatus, ResultTimers, ResultView, Rgba8, Source, Unavailable, result_timer,
};

fn pct(p: f64) -> GaugeValue {
    GaugeValue((p * GaugeValue::PERCENT as f64).round() as i64)
}

fn col(low: f64, high: f64, last: f64) -> GaugeColumn {
    GaugeColumn {
        low: pct(low),
        high: pct(high),
        last: pct(last),
    }
}

fn flat(v: f64) -> GaugeColumn {
    col(v, v, v)
}

fn history(columns: [GaugeColumn; GRAPH_COLUMNS], look: GaugeLook) -> GaugeHistory {
    GaugeHistory {
        columns,
        max: pct(100.0),
        border: pct(80.0),
        look,
        reached: 288,
        no_input_from: None,
    }
}

fn view(gauge: GaugeHistory) -> ResultView {
    ResultView {
        gauge: Some(Box::new(gauge)),
        ..ready()
    }
}

fn surveyed() -> [GaugeGraphColors; GaugeLook::COUNT] {
    let t = |rgb| Rgba8::rgb(rgb, 0xaa);
    let backs = [
        0x44_0044, 0x00_4444, 0x00_4400, 0x44_0000, 0x44_4400, 0x44_4444,
    ];
    std::array::from_fn(|i| GaugeGraphColors {
        border_line: Rgba8::rgb(0xff_0000, 0xff),
        border_back: if i < 3 { t(0x44_0000) } else { t(backs[i]) },
        line: Rgba8::rgb(0x00_ff00, 0xff),
        back: t(backs[i]),
    })
}

fn translucent() -> [GaugeGraphColors; GaugeLook::COUNT] {
    surveyed().map(|c| GaugeGraphColors {
        border_line: Rgba8::rgb(0x00_00ff, 0x80),
        line: Rgba8::rgb(0xff_0000, 0x80),
        ..c
    })
}

fn fixture(graphs: Vec<[GaugeGraphColors; 6]>, elements: &[(u32, [i32; 4], i32)]) -> GFx {
    let elements = elements
        .iter()
        .map(|&(i, r, a)| source_element(Source::GaugeGraph(i), r, a, result_timer::FADEOUT))
        .collect();
    let gauge_graphs = graphs
        .into_iter()
        .map(|colors| GaugeGraphDef {
            colors,
            solid: SOLID,
        })
        .collect();
    let mut fx = GFx::new(skin_with(
        elements,
        ResultDefs {
            gauge_graphs,
            ..ResultDefs::default()
        },
    ));
    fx.timers = ResultTimers {
        screen: Some(TimeUs(0)),
        fadeout: Some(TimeUs(-700_000)),
    };
    fx
}

const STAGGERED: ResultTimers = ResultTimers {
    screen: Some(TimeUs(3_000_000)),
    fadeout: Some(TimeUs(2_250_000)),
};

fn at([x0, y0, _, h]: [i32; 4], x: f32, row: f32) -> [f32; 2] {
    [x0 as f32 + x, (y0 + h) as f32 - row]
}

fn units(c: [f32; 3]) -> [f32; 3] {
    c.map(|v| v * 255.0)
}

#[test]
fn the_gauge_graph_layers_its_colours_as_the_source() {
    let big = |x| [x, 0, 519, 259];
    let small = |y| [0, y, 1_152, 50];
    let mut fx = fixture(
        vec![surveyed(), translucent()],
        &[
            (0, big(0), 200),
            (0, big(600), 255),
            (1, small(300), 200),
            (1, small(400), 255),
        ],
    );
    let mut columns = [flat(50.0); GRAPH_COLUMNS];
    columns[10] = col(20.0, 90.0, 90.0);
    columns[20] = col(78.125, 95.0, 78.125);
    columns[200] = flat(80.0);
    fx.view(&view(history(columns, GaugeLook::Normal)));
    fx.frame(1_500);
    let x519 = |c: f32| 519.0 * (c + 0.5) / 288.0;
    let cases_200 = [
        (x519(150.0), 50.5, [0.2395, 0.3789, 0.2395]),
        (x519(150.0), 230.5, [0.2914, 0.1985, 0.1520]),
        (x519(150.0), 258.5, [0.2914, 0.1985, 0.1520]),
        (x519(100.0), 129.5, [0.0517, 0.8660, 0.0517]),
        (x519(200.0), 206.5, [0.8360, 0.0817, 0.0517]),
    ];
    for (x, row, want) in cases_200 {
        near(fx.pixel(at(big(0), x, row)).0, units(want), 2.0);
    }
    near(
        fx.pixel(at(big(600), x519(150.0), 230.5)).0,
        units([0.2336, 0.1150, 0.0558]),
        2.0,
    );
    let cases = [
        (
            41.0,
            43.5,
            [0.1196, 0.0814, 0.6521],
            [0.0579, 0.0285, 0.7658],
        ),
        (
            41.0,
            44.5,
            [0.1196, 0.0814, 0.6521],
            [0.0579, 0.0285, 0.7658],
        ),
        (
            81.0,
            37.75,
            [0.6880, 0.1554, 0.0982],
            [0.7935, 0.0856, 0.0415],
        ),
        (
            81.0,
            38.5,
            [0.4919, 0.1554, 0.2943],
            [0.5435, 0.0856, 0.2915],
        ),
        (
            81.0,
            39.75,
            [0.1452, 0.2297, 0.5389],
            [0.0833, 0.1719, 0.5853],
        ),
        (
            83.0,
            38.5,
            [0.5389, 0.2297, 0.1452],
            [0.5853, 0.1719, 0.0833],
        ),
    ];
    for (x, row, at_200, at_255) in cases {
        near(fx.pixel(at(small(300), x, row)).0, units(at_200), 2.0);
        near(fx.pixel(at(small(400), x, row)).0, units(at_255), 2.0);
    }
    fx.view(&view(history(columns, GaugeLook::Hard)));
    fx.frame(1_500);
    near(
        fx.pixel(at(big(0), x519(150.0), 230.5)).0,
        units([0.3379, 0.1520, 0.1520]),
        2.0,
    );
}

#[test]
fn a_stroke_takes_one_colour_unless_it_crosses() {
    let r = [0, 0, 1_152, 259];
    let mut fx = fixture(vec![surveyed()], &[(0, r, 255)]);
    let mut columns = [flat(0.0); GRAPH_COLUMNS];
    columns[10] = col(70.0, 79.5, 70.0);
    columns[20] = col(79.0, 81.0, 81.0);
    fx.view(&view(history(columns, GaugeLook::Normal)));
    fx.frame(1_500);
    let green = [0.0, 255.0, 0.0];
    let red = [255.0, 0.0, 0.0];
    for row in [190.0, 205.0, 205.9, 206.2] {
        near(fx.pixel(at(r, 41.0, row)).0, green, 1.0);
    }
    near(fx.pixel(at(r, 81.0, 205.0)).0, green, 1.0);
    near(fx.pixel(at(r, 81.0, 205.8)).0, red, 1.0);
    near(fx.pixel(at(r, 83.0, 209.0)).0, red, 1.0);
}

#[test]
fn the_line_stays_in_its_columns_and_stops_at_the_end() {
    let r = [0, 0, 519, 259];
    let mut fx = fixture(vec![surveyed()], &[(0, r, 255)]);
    let columns: [GaugeColumn; GRAPH_COLUMNS] = std::array::from_fn(|i| {
        if i % 2 == 0 {
            col(10.0, 90.0, 90.0)
        } else {
            col(10.0, 90.0, 10.0)
        }
    });
    fx.view(&view(history(columns, GaugeLook::Normal)));
    fx.frame(1_500);
    let rows = [20.3, 25.9, 100.5, 150.2, 231.6, 232.5];
    let mut lined = 0;
    for step in 0..(519 * 4) {
        let x = step as f32 / 4.0 + 0.125;
        for row in rows {
            let (_, covered) = fx.pixel(at(r, x, row));
            assert!((1..=2).contains(&covered), "({x}, {row}): {covered}");
            lined += usize::from(covered == 2);
        }
    }
    assert!(lined > 519 * 4, "{lined}");
    let mut aborted = history(columns, GaugeLook::Normal);
    aborted.reached = 100;
    fx.view(&view(aborted));
    fx.frame(1_500);
    let end = 519.0 * 100.0 / 288.0;
    let covered = |x: f32, row: f32| fx.pixel(at(r, x, row)).1;
    assert_eq!(covered(end - 0.5, 100.5), 2);
    for step in 0..400 {
        let x = end + 0.01 + step as f32;
        if x >= 519.0 {
            break;
        }
        for row in rows {
            assert_eq!(covered(x, row), 1, "({x}, {row})");
        }
    }
}

#[test]
fn the_line_reveals_on_the_screen_timer() {
    let r = [0, 0, 576, 259];
    let mut fx = fixture(vec![surveyed()], &[(0, r, 255)]);
    fx.timers = STAGGERED;
    fx.view(&view(history(
        [flat(50.0); GRAPH_COLUMNS],
        GaugeLook::Normal,
    )));
    let line = |fx: &GFx, x: f32| fx.pixel(at(r, x, 129.5)).1 == 2;
    fx.frame(3_000);
    assert!(!line(&fx, 0.5));
    for [x, row] in [[0.5, 0.5], [575.5, 0.5], [0.5, 258.5], [575.5, 258.5]] {
        assert_eq!(fx.pixel(at(r, x, row)).1, 1);
    }
    fx.frame(3_750);
    assert!(line(&fx, 0.5) && line(&fx, 287.5));
    assert!(!line(&fx, 288.5));
    fx.view(&view(history(
        [flat(60.0); GRAPH_COLUMNS],
        GaugeLook::Normal,
    )));
    fx.frame(3_750);
    let new_line = |fx: &GFx, x: f32| fx.pixel(at(r, x, 154.7)).1 == 2;
    assert!(new_line(&fx, 287.5) && !new_line(&fx, 288.5));
    fx.frame(4_500);
    assert!(new_line(&fx, 575.5));
}

#[test]
fn the_no_input_mark_sits_at_its_column() {
    let r = [0, 0, 576, 259];
    let mut fx = fixture(vec![surveyed()], &[(0, r, 255)]);
    let mut g = history([flat(50.0); GRAPH_COLUMNS], GaugeLook::Normal);
    let white = [255.0; 3];
    let is_white = |fx: &GFx, x: f32| {
        let got = fx.pixel(at(r, x, 50.5)).0;
        got.iter().all(|&c| (c - 255.0).abs() <= 1.0)
    };
    g.no_input_from = Some(72);
    fx.view(&view(g));
    fx.timers = STAGGERED;
    for (ms, shown) in [(3_000, false), (3_375, false), (3_750, true), (4_500, true)] {
        fx.frame(ms);
        assert_eq!(is_white(&fx, 144.5), shown, "{ms} ms");
        assert!(!is_white(&fx, 145.5), "{ms} ms");
    }
    fx.timers = ResultTimers {
        screen: Some(TimeUs(0)),
        fadeout: Some(TimeUs(-700_000)),
    };
    g.no_input_from = Some(144);
    fx.view(&view(g));
    fx.frame(1_500);
    for row in [0.5, 129.5, 230.5, 258.5] {
        near(fx.pixel(at(r, 288.5, row)).0, white, 1.0);
    }
    for x in [287.5, 289.5] {
        let got = fx.pixel(at(r, x, 50.5)).0;
        assert!(got.iter().any(|&c| c < 200.0), "{x}: {got:?}");
    }
    g.no_input_from = None;
    fx.view(&view(g));
    fx.frame(1_500);
    assert!(fx.pixel(at(r, 288.5, 50.5)).0.iter().any(|&c| c < 200.0));
}

#[test]
fn no_gauge_draws_nothing() {
    let mut fx = fixture(vec![surveyed()], &[(0, [0, 0, 519, 259], 255)]);
    fx.view(&ready());
    fx.frame(1_500);
    assert!(fx.quads().is_empty());
    let mut v = view(history([flat(50.0); GRAPH_COLUMNS], GaugeLook::Normal));
    fx.view(&v);
    fx.frame(1_500);
    assert!(!fx.quads().is_empty());
    fx.view(&ready());
    fx.frame(1_500);
    assert!(fx.quads().is_empty());
    fx.view(&v);
    fx.frame(1_500);
    assert!(!fx.quads().is_empty());
    v.status = ResultStatus::Unavailable(Unavailable::Failed);
    fx.view(&v);
    fx.frame(1_500);
    assert!(fx.quads().is_empty());
}

#[test]
fn the_worst_frame_fits_the_charge() {
    let mut fx = fixture(vec![translucent()], &[(0, [0, 0, 1_152, 259], 200)]);
    let mut g = history([col(10.0, 95.0, 79.9); GRAPH_COLUMNS], GaugeLook::Normal);
    g.no_input_from = Some(287);
    fx.view(&view(g));
    fx.frame(1_500);
    assert_eq!(fx.quads().len(), 1_443);
}

#[test]
fn a_short_graph_stays_in_its_rect() {
    let mut fx = fixture(
        vec![surveyed()],
        &[(0, [0, 10, 576, 1], 255), (0, [0, 20, 576, 0], 255)],
    );
    fx.view(&view(history(
        [flat(50.0); GRAPH_COLUMNS],
        GaugeLook::Normal,
    )));
    fx.frame(1_500);
    for x in [0.5, 1.5, 287.5, 575.5] {
        let covered = |y: f32| fx.pixel([x, y]).1;
        assert!(covered(10.5) >= 1, "{x}");
        for y in [18.5, 19.5, 20.5, 21.5, 8.5, 9.5, 11.5, 12.5] {
            assert_eq!(covered(y), 0, "({x}, {y})");
        }
    }
}

#[test]
fn short_quads_are_non_empty_and_inside_the_rect() {
    let mut columns = [flat(50.0); GRAPH_COLUMNS];
    columns[10] = col(10.0, 95.0, 79.9);
    let mut g = history(columns, GaugeLook::Normal);
    g.no_input_from = Some(100);
    for angle in [0, 30] {
        let el = moving_element(
            Source::GaugeGraph(0),
            &[
                (1_500, [100, 100, 576, 2], angle),
                (2_500, [100, 100, 576, 0], angle),
            ],
        );
        let mut fx = GFx::new(skin_with(
            vec![el],
            ResultDefs {
                gauge_graphs: vec![GaugeGraphDef {
                    colors: translucent(),
                    solid: SOLID,
                }],
                ..ResultDefs::default()
            },
        ));
        fx.view(&view(g));
        for ms in [0, 125, 250, 375, 500, 625, 750, 875, 990] {
            fx.frame(1_500 + ms);
            let h = 2.0 * (1.0 - ms as f32 / 1_000.0);
            let rect = [100.0, 100.0, 576.0, h];
            inside(fx.quads(), rect, 1e-3);
            assert!(!fx.quads().is_empty(), "{ms} ms");
            for q in fx.quads() {
                assert!((q.angle - (angle as f32).to_radians()).abs() < 1e-5);
                assert_eq!(q.pivot, [100.0, 100.0]);
            }
        }
    }
}

#[test]
fn a_negative_size_draws_nothing() {
    let fixed = |r| moving_element(Source::GaugeGraph(0), &[(0, r, 0)]);
    let through = moving_element(
        Source::GaugeGraph(0),
        &[(0, [0, 400, 576, 4], 0), (1_000, [0, 400, 576, -4], 0)],
    );
    let cases = [
        (fixed([0, 10, 576, -1]), [0, 1_000]),
        (fixed([600, 10, -576, 100]), [0, 1_000]),
        (through, [750, 1_000]),
    ];
    for (el, frames) in cases {
        let mut fx = GFx::new(skin_with(
            vec![el],
            ResultDefs {
                gauge_graphs: vec![GaugeGraphDef {
                    colors: surveyed(),
                    solid: SOLID,
                }],
                ..ResultDefs::default()
            },
        ));
        fx.view(&view(history(
            [flat(50.0); GRAPH_COLUMNS],
            GaugeLook::Normal,
        )));
        for ms in frames {
            fx.frame(ms);
            assert!(fx.quads().is_empty(), "{ms} ms: {:?}", fx.quads().first());
        }
    }
}
