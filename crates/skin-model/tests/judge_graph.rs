mod graph_support;

use graph_support::{
    GFx, GRID, GRID_NO_GAP_X, GRID_NO_GAP_Y, GRID_NO_GAPS, composite, element, graph, level, lod,
    moving_element, near, over_backdrop, screen_element, skin, view,
};
use skin_model::{
    ElementDef, Filter, JudgeGraphKind, LoadError, ResultDefs, ScreenKind, Skin, Source, TimerRef,
    result_timer,
};

const PG: [f32; 3] = [0.0, 136.0, 255.0];

fn perfects(perfect: u32) -> [u32; 9] {
    [perfect, 0, 0, 0, 0, 0, 0, 0, 0]
}

fn cells(fx: &GFx, q: &skin_model::Quad) -> Vec<String> {
    let side = fx.atlas.side() as f32;
    let [l, t, r, b] = q.uv.map(|v| (v * side).round() as u32);
    let page = usize::from(q.layer - 1);
    let px = fx.atlas.pages()[page].level(0).unwrap();
    let at = |x: u32, y: u32| {
        let i = ((y * fx.atlas.side() + x) * 4) as usize;
        let texel = &px[i..i + 4];
        match texel {
            [255, 255, 255, 255] => '#',
            [0, 0, 0, 0] => '.',
            other => panic!("texel {other:?} at ({x}, {y})"),
        }
    };
    (t..b).map(|y| (l..r).map(|x| at(x, y)).collect()).collect()
}

fn mask(x: usize, y: usize) -> Vec<String> {
    let lit = "#".repeat(x) + &".".repeat(5 - x);
    let cell = (0..5).map(|row| {
        if row >= 5 - y {
            lit.clone()
        } else {
            ".....".to_owned()
        }
    });
    cell.clone().chain(cell.clone()).chain(cell).collect()
}

#[test]
fn the_chip_grid_has_the_sources_cells() {
    let cases = [
        (GRID, mask(4, 4)),
        (GRID_NO_GAP_X, mask(5, 4)),
        (GRID_NO_GAP_Y, mask(4, 5)),
        (GRID_NO_GAPS, mask(5, 5)),
    ];
    assert_eq!(
        mask(4, 4)[..5],
        [".....", "####.", "####.", "####.", "####."]
    );
    for (grid, want) in cases {
        let s = skin(
            vec![screen_element(0, [0, 0, 100, 100], 255)],
            vec![graph(JudgeGraphKind::Judgment, grid, false, 0)],
        );
        let mut fx = GFx::new(s);
        fx.view(&view(vec![perfects(3)]));
        fx.frame(0);
        let chips = fx.chips();
        assert_eq!(chips.len(), 1, "grid {grid}");
        assert_eq!(cells(&fx, &chips[0]), want, "grid {grid}");
    }
}

#[test]
fn a_minified_chip_grid_reads_level_zero() {
    let s = skin(
        vec![
            screen_element(0, [0, 0, 10, 82], 255),
            screen_element(0, [100, 0, 10, 82], 255),
        ],
        vec![graph(JudgeGraphKind::Judgment, GRID, false, 0)],
    );
    let mut fx = GFx::new(s);
    for (count, x, lod_want, level_want) in [(35, 5.5, 1.29, 1), (150, 105.5, 2.61, 3)] {
        fx.view(&view(vec![perfects(count)]));
        fx.frame(0);
        let chips = fx.chips();
        let q = chips
            .iter()
            .find(|q| q.rect[0] <= x && x < q.rect[0] + q.rect[2])
            .unwrap();
        assert!((lod(q, fx.atlas.side()) - lod_want).abs() < 0.01, "{count}");
        assert_eq!(level(q, fx.atlas.side(), Filter::Nearest), level_want);
        assert_eq!(level(q, fx.atlas.side(), q.filter), 0);
        let [_, top, _, h] = q.rect;
        let (mut lit, mut gaps, mut blended) = (0, 0, 0);
        for row in top.ceil() as i32..(top + h).floor() as i32 {
            let y = row as f32 + 0.5;
            let got = fx.pixel([x, y]).0;
            if got.iter().zip(PG).all(|(g, w)| (g - w).abs() <= 1.0) {
                lit += 1;
            } else if got.iter().all(|g| (g - 128.0).abs() <= 1.0) {
                gaps += 1;
            } else {
                panic!("row {row} of {count}: {got:?}");
            }
            let nearest = composite(fx.quads(), &fx.atlas, x, y, Some(Filter::Nearest)).0;
            let pure = |c: [f32; 3]| {
                c.iter().zip(PG).all(|(g, w)| (g - w).abs() <= 1.0)
                    || c.iter().all(|g| (g - 128.0).abs() <= 1.0)
            };
            if !pure(nearest) {
                blended += 1;
            }
        }
        assert!(lit > 0 && gaps > 0, "{count}: {lit} lit, {gaps} gaps");
        assert!(blended > 0, "{count}: the nearest level shows no blend");
    }
}

#[test]
fn the_background_is_the_sources_and_whole_during_the_reveal() {
    let s = skin(
        vec![
            screen_element(0, [0, 0, 700, 300], 255),
            screen_element(0, [0, 400, 700, 300], 200),
        ],
        vec![graph(JudgeGraphKind::Judgment, GRID, true, 500)],
    );
    let mut fx = GFx::new(s);
    let mut bins = vec![[0; 9]; 70];
    bins[3] = perfects(25);
    fx.view(&view(bins));
    fx.frame(0);
    assert!(fx.chips().is_empty());
    for (top, alpha) in [(0.0, 1.0), (400.0, 200.0 / 255.0)] {
        let cases = [
            (155.0, 245.0, [0.0; 3], 0.8),
            (155.0, 145.0, [17.0, 17.0, 0.0], 1.0),
            (155.0, 45.0, [35.0, 35.0, 0.0], 1.0),
            (101.0, 245.0, [31.0; 3], 1.0),
            (201.0, 45.0, [31.0; 3], 1.0),
            (1.0, 145.0, [63.0; 3], 1.0),
            (601.0, 5.0, [63.0; 3], 1.0),
            (102.5, 245.0, [0.0; 3], 0.8),
            (0.5, 299.5, [63.0; 3], 1.0),
            (699.5, 0.5, [35.0, 35.0, 0.0], 1.0),
        ];
        for (x, y, rgb, a) in cases {
            let (got, covered) = fx.pixel([x, top + y]);
            near(got, over_backdrop(rgb, a * alpha), 2.0);
            assert_eq!(covered, 1, "({x}, {y})");
        }
        let (_, covered) = fx.pixel([700.5, top + 150.0]);
        assert_eq!(covered, 0);
    }
    fx.frame(500);
    let (got, covered) = fx.pixel([31.0, 245.0]);
    near(got, PG, 2.0);
    assert_eq!(covered, 2);
}

#[test]
fn the_scale_is_the_step_of_the_largest_bin() {
    let s = skin(
        vec![screen_element(0, [0, 0, 100, 400], 255)],
        vec![graph(JudgeGraphKind::Judgment, GRID, false, 0)],
    );
    let mut fx = GFx::new(s);
    let cases: [(&[u32], u32); 7] = [
        (&[20], 20),
        (&[21], 30),
        (&[30], 40),
        (&[95], 100),
        (&[150], 100),
        (&[21, 30], 40),
        (&[30, 21], 40),
    ];
    for (counts, scale) in cases {
        fx.view(&view(counts.iter().map(|&c| perfects(c)).collect()));
        fx.frame(0);
        let first = fx.chips()[0];
        let k = counts[0].min(scale);
        let cell = 400.0 / scale as f32;
        assert!(
            (first.rect[3] - cell * k as f32).abs() < 1e-3,
            "{counts:?}: {:?}",
            first.rect
        );
        assert!((first.rect[1] + first.rect[3] - 400.0).abs() < 1e-3);
    }
}

fn runs(fx: &GFx, scale: f32, h: f32) -> Vec<([u8; 3], u32)> {
    let mut chips = fx.chips();
    chips.sort_by(|a, b| b.rect[1].total_cmp(&a.rect[1]));
    let cell = h / scale;
    let mut bottom = h;
    chips
        .iter()
        .map(|q| {
            let [_, top, _, height] = q.rect;
            assert!(
                (top + height - bottom).abs() < 1e-3,
                "{:?} not on {bottom}",
                q.rect
            );
            bottom = top;
            let k = (height / cell).round();
            assert!((height - k * cell).abs() < 1e-3, "{:?}", q.rect);
            let rgb = [0, 1, 2].map(|c| (q.color[c] * 255.0).round() as u8);
            (rgb, k as u32)
        })
        .collect()
}

#[test]
fn each_bin_stacks_as_the_source_and_cuts_at_the_scale() {
    let def = |kind, reverse| skin_model::JudgeGraphDef {
        reverse,
        ..graph(kind, GRID, false, 0)
    };
    let s = skin(
        vec![screen_element(0, [0, 0, 10, 500], 255)],
        vec![def(JudgeGraphKind::Judgment, false)],
    );
    let mut fx = GFx::new(s);
    let bin = [60, 10, 4, 2, 3, 20, 6, 3, 5];
    fx.view(&view(vec![bin]));
    fx.frame(0);
    let blue = [0x00, 0x88, 0xff];
    let green = [0x00, 0xff, 0x88];
    let yellow = [0xff, 0xff, 0x00];
    let orange = [0xff, 0x88, 0x00];
    let red = [0xff, 0x00, 0x00];
    assert_eq!(
        runs(&fx, 100.0, 500.0),
        [(blue, 60), (green, 30), (yellow, 10)]
    );
    let s = skin(
        vec![screen_element(0, [0, 0, 10, 500], 255)],
        vec![def(JudgeGraphKind::Judgment, true)],
    );
    let mut fx = GFx::new(s);
    fx.view(&view(vec![bin]));
    fx.frame(0);
    assert_eq!(
        runs(&fx, 100.0, 500.0),
        [(red, 8), (orange, 5), (yellow, 10), (green, 30), (blue, 47)]
    );
    let s = skin(
        vec![screen_element(0, [0, 0, 10, 500], 255)],
        vec![def(JudgeGraphKind::EarlyLate, true)],
    );
    let mut fx = GFx::new(s);
    fx.view(&view(vec![[2, 1, 0, 0, 1, 2, 0, 1, 3]]));
    fx.frame(0);
    assert_eq!(
        runs(&fx, 20.0, 500.0),
        [
            ([0x44, 0x22, 0x00], 3),
            ([0x88, 0x44, 0x00], 1),
            ([0xff, 0x88, 0x00], 2),
            ([0x00, 0x22, 0x44], 1),
            ([0x00, 0x88, 0xff], 1),
            ([0x44, 0xff, 0x44], 2),
        ]
    );
}

#[test]
fn the_chips_reveal_on_the_screen_timer() {
    let s = skin(
        vec![element(0, [0, 0, 400, 100], 255, result_timer::FADEOUT)],
        vec![graph(JudgeGraphKind::Judgment, GRID, true, 500)],
    );
    let mut fx = GFx::new(s);
    fx.timers.screen = Some(bms_model::TimeUs(3_000_000));
    fx.timers.fadeout = Some(bms_model::TimeUs(5_000_000));
    let full = view(vec![perfects(5); 4]);
    fx.view(&full);
    let right = |fx: &GFx| {
        fx.chips()
            .iter()
            .map(|q| q.rect[0] + q.rect[2])
            .fold(0.0_f32, f32::max)
    };
    fx.frame(5_250);
    assert_eq!(right(&fx), 400.0);
    assert!(!fx.back().is_empty());
    fx.timers.fadeout = Some(bms_model::TimeUs(3_000_000));
    fx.frame(3_250);
    assert!((right(&fx) - 200.0).abs() < 1e-3, "{}", right(&fx));
    let other = view(vec![perfects(7); 4]);
    fx.view(&other);
    fx.frame(3_250);
    assert!((right(&fx) - 200.0).abs() < 1e-3);
    fx.frame(3_375);
    assert!((right(&fx) - 300.0).abs() < 1e-3);
    fx.frame(3_300);
    let chips = fx.chips();
    let whole = chips.iter().find(|q| q.rect[0] == 0.0).unwrap();
    let cut = chips.iter().find(|q| q.rect[0] == 200.0).unwrap();
    assert!((cut.rect[2] - 40.0).abs() < 1e-3, "{:?}", cut.rect);
    let width = |q: &skin_model::Quad| q.uv[2] - q.uv[0];
    assert!((width(cut) - 0.4 * width(whole)).abs() < 1e-6);
    assert_eq!(
        (cut.uv[0], cut.uv[1], cut.uv[3]),
        (whole.uv[0], whole.uv[1], whole.uv[3])
    );
    fx.frame(3_500);
    assert_eq!(right(&fx), 400.0);
    let s = skin(
        vec![screen_element(0, [0, 0, 400, 100], 255)],
        vec![graph(JudgeGraphKind::Judgment, GRID, false, 0)],
    );
    let mut fx = GFx::new(s);
    fx.view(&full);
    fx.frame(0);
    assert_eq!(right(&fx), 400.0);
}

#[test]
fn a_judge_graph_is_checked_and_charged_at_load() {
    let base = skin(Vec::new(), Vec::new()).quad_capacity();
    for (kind, back, charge) in [
        (JudgeGraphKind::Judgment, false, 3_072),
        (JudgeGraphKind::Judgment, true, 3_654),
        (JudgeGraphKind::EarlyLate, false, 5_120),
        (JudgeGraphKind::EarlyLate, true, 5_702),
    ] {
        let s = skin(
            vec![screen_element(0, [0, 0, 10, 10], 255)],
            vec![graph(kind, GRID, back, 0)],
        );
        assert_eq!(s.quad_capacity() - base, charge, "{kind:?} {back}");
    }
    let dir = tempfile::tempdir().unwrap();
    let def = |elements: Vec<ElementDef>| skin_model::SkinDef {
        fit: skin_model::Fit::Fixed,
        regions: [skin_model::RegionDef {
            anchor: skin_model::Anchor::TopLeft,
            optional: false,
        }; skin_model::Region::COUNT],
        whens: Vec::new(),
        sheet: graph_support::sheet_builder(dir.path()).finish(),
        lanes: None,
        elements,
        widgets: skin_model::WidgetDefs::default(),
        bomb_up_to: None,
        close: None,
        loadend: None,
        present: None,
    };
    let el = || screen_element(0, [0, 0, 10, 10], 255);
    let graphs = |g| ResultDefs {
        judge_graphs: vec![g],
        ..ResultDefs::default()
    };
    let ok = graph(JudgeGraphKind::Judgment, GRID, true, 0);
    let play = ElementDef {
        timer: TimerRef::Builtin(0),
        ..el()
    };
    assert!(matches!(
        Skin::new(def(vec![play])),
        Err(LoadError::SourceKind {
            element: 0,
            kind: ScreenKind::Play
        })
    ));
    let missing = ElementDef {
        source: Source::JudgeGraph(1),
        ..el()
    };
    assert!(matches!(
        Skin::new_result(def(vec![missing]), graphs(ok)),
        Err(LoadError::UnknownWidget { element: 0 })
    ));
    for g in [
        skin_model::JudgeGraphDef { chips: 9, ..ok },
        skin_model::JudgeGraphDef { solid: 9, ..ok },
    ] {
        assert!(matches!(
            Skin::new_result(def(vec![el()]), graphs(g)),
            Err(LoadError::JudgeGraphImage { graph: 0 })
        ));
    }
}

#[test]
fn a_horizontally_minified_chip_grid_reads_level_zero() {
    let s = skin(
        vec![screen_element(0, [0, 0, 1, 1_000], 255)],
        vec![graph(JudgeGraphKind::Judgment, GRID, false, 0)],
    );
    let mut fx = GFx::new(s);
    fx.view(&view(vec![perfects(3)]));
    fx.frame(0);
    let q = fx.chips()[0];
    assert!((lod(&q, fx.atlas.side()) - 5.0_f32.log2()).abs() < 0.01);
    assert_eq!(level(&q, fx.atlas.side(), Filter::Nearest), 2);
    let [_, top, _, h] = q.rect;
    let (mut lit, mut gaps, mut blended) = (0, 0, 0);
    for row in top.ceil() as i32..(top + h).floor() as i32 {
        let y = row as f32 + 0.5;
        let got = fx.pixel([0.5, y]).0;
        if got.iter().zip(PG).all(|(g, w)| (g - w).abs() <= 1.0) {
            lit += 1;
        } else if got.iter().all(|g| (g - 128.0).abs() <= 1.0) {
            gaps += 1;
        } else {
            panic!("row {row}: {got:?}");
        }
        let nearest = composite(fx.quads(), &fx.atlas, 0.5, y, Some(Filter::Nearest)).0;
        if !nearest.iter().zip(PG).all(|(g, w)| (g - w).abs() <= 1.0)
            && !nearest.iter().all(|g| (g - 128.0).abs() <= 1.0)
        {
            blended += 1;
        }
    }
    assert!(lit > 0 && gaps > 0, "{lit} lit, {gaps} gaps");
    assert!(blended > 0);
}

fn rotation_view() -> skin_model::ResultView {
    let mut bins = vec![[0; 9]; 20];
    bins[3] = perfects(5);
    bins[12] = [2, 1, 0, 0, 0, 0, 0, 0, 0];
    view(bins)
}

#[test]
fn the_angle_turns_the_whole_graph_about_its_pivot() {
    use skin_model::Anchor;
    let def = || vec![graph(JudgeGraphKind::Judgment, GRID, true, 0)];
    let frame = |angle| {
        let e = graph_support::placed_element(0, [400, 300, 200, 100], angle, Anchor::Center);
        let mut fx = GFx::new(skin(vec![e], def()));
        fx.view(&rotation_view());
        fx.frame(0);
        fx
    };
    let (flat, turned) = (frame(0), frame(90));
    assert_eq!(turned.quads().len(), 2 * 2 + 2 + 3);
    for q in turned.quads() {
        assert_eq!(q.pivot, [500.0, 350.0]);
        assert!((q.angle - std::f32::consts::FRAC_PI_2).abs() < 1e-6);
    }
    let mut checked = 0;
    for i in 0..40 {
        for j in 0..20 {
            let (x, y) = (400.3 + 5.0 * i as f32, 300.3 + 5.0 * j as f32);
            let want = flat.pixel([x, y]).0;
            let (dx, dy) = (x - 500.0, y - 350.0);
            let got = turned.pixel([500.0 - dy, 350.0 + dx]).0;
            near(got, want, 0.5);
            checked += 1;
        }
    }
    assert_eq!(checked, 800);
}

#[test]
fn every_fit_sizes_the_whole_graph() {
    use skin_model::{Anchor, GraphFit};
    let mut bins = vec![[0; 9]; 70];
    bins[3] = perfects(25);
    let frame = |r, fit| {
        let e = graph_support::placed_element(0, r, 0, Anchor::TopLeft);
        let def = skin_model::JudgeGraphDef {
            fit,
            ..graph(JudgeGraphKind::Judgment, GRID, true, 0)
        };
        let mut fx = GFx::new(skin(vec![e], vec![def]));
        fx.view(&view(bins.clone()));
        fx.frame(0);
        fx
    };
    let wide = [400, 100, 700, 200];
    let cases: [([i32; 4], GraphFit, [f32; 4]); 12] = [
        (
            [0, 0, 700, 300],
            GraphFit::Stretch,
            [0.0, 0.0, 700.0, 300.0],
        ),
        (
            [0, 0, 700, 600],
            GraphFit::Inner,
            [0.0, 150.0, 700.0, 450.0],
        ),
        (
            [0, 0, 1_000, 300],
            GraphFit::Inner,
            [150.0, 0.0, 850.0, 300.0],
        ),
        (
            wide,
            GraphFit::Outer { trim: false },
            [400.0, 50.0, 1_100.0, 350.0],
        ),
        (
            wide,
            GraphFit::Outer { trim: true },
            [400.0, 100.0, 1_100.0, 300.0],
        ),
        (
            wide,
            GraphFit::Width { trim: false },
            [400.0, 50.0, 1_100.0, 350.0],
        ),
        (
            wide,
            GraphFit::Width { trim: true },
            [400.0, 100.0, 1_100.0, 300.0],
        ),
        (
            wide,
            GraphFit::Height { trim: false },
            [516.67, 100.0, 983.33, 300.0],
        ),
        (
            wide,
            GraphFit::Height { trim: true },
            [516.67, 100.0, 983.33, 300.0],
        ),
        (
            [0, 0, 100, 300],
            GraphFit::NoLarger,
            [0.0, 128.57, 100.0, 171.43],
        ),
        (
            [0, 0, 700, 300],
            GraphFit::Exact { trim: false },
            [175.0, 75.0, 525.0, 225.0],
        ),
        (
            [400, 100, 200, 100],
            GraphFit::Exact { trim: true },
            [400.0, 100.0, 600.0, 200.0],
        ),
    ];
    for (r, fit, [x0, y0, x1, y1]) in cases {
        let fx = frame(r, fit);
        let covered = |x: f32, y: f32| composite(fx.quads(), &fx.atlas, x, y, None).1;
        let (xm, ym) = ((x0 + x1) / 2.0 + 3.3, (y0 + y1) / 2.0);
        for (x, y, inside) in [
            (x0 + 0.5, ym, true),
            (x0 - 0.5, ym, false),
            (x1 - 0.5, ym, true),
            (x1 + 0.5, ym, false),
            (xm, y0 + 0.5, true),
            (xm, y0 - 0.5, false),
            (xm, y1 - 0.5, true),
            (xm, y1 + 0.5, false),
        ] {
            assert_eq!(covered(x, y) > 0, inside, "{fit:?} at ({x}, {y})");
        }
    }
    let fx = frame(wide, GraphFit::Outer { trim: true });
    let at = |x: f32, y: f32| composite(fx.quads(), &fx.atlas, x, y, None).0;
    near(at(500.5, 200.0), [31.0; 3], 2.0);
    near(at(605.0, 275.0), over_backdrop([0.0; 3], 0.8), 2.0);
    near(at(605.0, 245.0), [17.0, 17.0, 0.0], 2.0);
    near(at(435.5, 108.5), PG, 2.0);
}

#[test]
fn a_fitted_graph_turns_about_its_drawn_regions_pivot() {
    use skin_model::{Anchor, GraphFit};
    let mut bins = vec![[0; 9]; 70];
    bins[3] = perfects(25);
    let frame = |r, fit, angle| {
        let e = graph_support::placed_element(0, r, angle, Anchor::TopLeft);
        let def = skin_model::JudgeGraphDef {
            fit,
            ..graph(JudgeGraphKind::Judgment, GRID, true, 0)
        };
        let mut fx = GFx::new(skin(vec![e], vec![def]));
        fx.view(&view(bins.clone()));
        fx.frame(0);
        fx
    };
    let exact = GraphFit::Exact { trim: false };
    let (flat, turned) = (
        frame([0, 0, 700, 300], exact, 0),
        frame([0, 0, 700, 300], exact, 90),
    );
    assert!(turned.quads().iter().all(|q| q.pivot == [175.0, 75.0]));
    for i in 0..35 {
        for j in 0..15 {
            let (x, y) = (175.3 + 10.0 * i as f32, 75.3 + 10.0 * j as f32);
            let want = composite(flat.quads(), &flat.atlas, x, y, None).0;
            let (dx, dy) = (x - 175.0, y - 75.0);
            let got = composite(turned.quads(), &turned.atlas, 175.0 - dy, 75.0 + dx, None).0;
            near(got, want, 0.5);
        }
    }
    let trimmed = frame([400, 100, 700, 200], GraphFit::Outer { trim: true }, 90);
    assert!(trimmed.quads().iter().all(|q| q.pivot == [400.0, 100.0]));
}

#[test]
fn a_judge_graph_element_takes_no_native_size() {
    use skin_model::{Anchor, Native};
    let mut e = graph_support::placed_element(0, [0, 0, 10, 10], 0, Anchor::TopLeft);
    e.place.native = Some(Native::Exact([1, 1]));
    let graphs = ResultDefs {
        judge_graphs: vec![graph(JudgeGraphKind::Judgment, GRID, true, 0)],
        ..ResultDefs::default()
    };
    assert!(matches!(
        graph_support::load_with(vec![e], graphs),
        Err(LoadError::GraphNative { element: 0 })
    ));
}

fn timelines_of(
    width_s: i64,
    bins: Vec<[u32; 9]>,
    notes: Vec<u32>,
    uncovered: Option<u16>,
) -> skin_model::ResultView {
    skin_model::ResultView {
        timelines: Some(
            skin_model::Timelines::new(
                bms_model::TimeUs(width_s * 1_000_000),
                bins,
                notes,
                uncovered,
            )
            .unwrap(),
        ),
        ..graph_support::ready()
    }
}

fn runs_at(fx: &GFx, x: f32, scale: f32, [top, h]: [f32; 2]) -> Vec<([u8; 3], u32)> {
    let mut chips: Vec<_> = fx
        .chips()
        .into_iter()
        .filter(|q| q.rect[0] == x && q.rect[1] >= top && q.rect[1] < top + h)
        .collect();
    chips.sort_by(|a, b| b.rect[1].total_cmp(&a.rect[1]));
    let cell = h / scale;
    let mut bottom = top + h;
    chips
        .iter()
        .map(|q| {
            assert!(
                (q.rect[1] + q.rect[3] - bottom).abs() < 1e-3,
                "{:?}",
                q.rect
            );
            bottom = q.rect[1];
            let rgb = [0, 1, 2].map(|c| (q.color[c] * 255.0).round() as u8);
            (rgb, (q.rect[3] / cell).round() as u32)
        })
        .collect()
}

const GREY: [u8; 3] = [0x55; 3];

#[test]
fn every_unjudged_note_draws_grey_and_counts_in_the_scale() {
    let blue = [0x00, 0x88, 0xff];
    let mut pg = [0; 9];
    pg[0] = 5;
    let v = timelines_of(1, vec![pg, [0; 9], [0; 9]], vec![7, 4, 25], Some(1));
    for (reverse, bin0) in [
        (false, vec![(GREY, 2), (blue, 5)]),
        (true, vec![(blue, 5), (GREY, 2)]),
    ] {
        let def = skin_model::JudgeGraphDef {
            reverse,
            ..graph(JudgeGraphKind::Judgment, GRID, false, 0)
        };
        let mut fx = GFx::new(skin(
            vec![screen_element(0, [0, 0, 30, 300], 255)],
            vec![def],
        ));
        fx.view(&v);
        fx.frame(0);
        assert_eq!(runs_at(&fx, 0.0, 30.0, [0.0, 300.0]), bin0);
        assert_eq!(runs_at(&fx, 10.0, 30.0, [0.0, 300.0]), [(GREY, 4)]);
        assert_eq!(runs_at(&fx, 20.0, 30.0, [0.0, 300.0]), [(GREY, 25)]);
    }
    let v = timelines_of(1, vec![pg, [0; 9], [0; 9]], vec![5, 0, 0], Some(1));
    let mut fx = GFx::new(skin(
        vec![screen_element(0, [0, 0, 30, 300], 255)],
        vec![graph(JudgeGraphKind::Judgment, GRID, false, 0)],
    ));
    fx.view(&v);
    fx.frame(0);
    assert_eq!(runs_at(&fx, 0.0, 20.0, [0.0, 300.0]), [(blue, 5)]);
    assert_eq!(fx.chips().len(), 1);
}

#[test]
fn a_dense_widened_timeline_builds_with_no_dropped_quad() {
    let v = timelines_of(2, vec![[9; 9]; 512], vec![100; 512], None);
    let s = skin(
        vec![
            screen_element(0, [0, 0, 1_024, 200], 255),
            screen_element(1, [0, 300, 1_024, 200], 255),
        ],
        vec![
            graph(JudgeGraphKind::Judgment, GRID, true, 0),
            graph(JudgeGraphKind::EarlyLate, GRID, true, 0),
        ],
    );
    assert_eq!(s.quad_capacity(), 3_654 + 5_702);
    let mut fx = GFx::new(s);
    fx.view(&v);
    fx.frame(0);
    assert_eq!(fx.batch.dropped(), 0);
    let back = 10 * 52 + 52;
    assert_eq!(fx.back().len(), 2 * back);
    assert_eq!(fx.chips().len(), 512 * 6 + 512 * 10);
    let one = runs_at(&fx, 0.0, 100.0, [0.0, 200.0]);
    assert_eq!(one.first(), Some(&(GREY, 19)));
    assert_eq!(
        one.iter().map(|r| r.1).collect::<Vec<_>>(),
        [19, 9, 18, 18, 18, 18]
    );
    let two = runs_at(&fx, 0.0, 100.0, [300.0, 200.0]);
    assert_eq!(two.first(), Some(&(GREY, 19)));
    assert_eq!(two.len(), 10);
}

#[test]
fn a_negative_size_draws_nothing() {
    let fixed = |r| moving_element(Source::JudgeGraph(0), &[(0, r, 0)]);
    let through = moving_element(
        Source::JudgeGraph(0),
        &[(0, [0, 400, 520, 4], 0), (1_000, [0, 400, 520, -4], 0)],
    );
    let cases = [
        (fixed([0, 10, 520, -1]), vec![(0, false), (1_000, false)]),
        (fixed([600, 10, -520, 82]), vec![(0, false), (1_000, false)]),
        (through, vec![(250, true), (750, false), (1_000, false)]),
    ];
    let fits = [
        skin_model::GraphFit::Stretch,
        skin_model::GraphFit::Outer { trim: true },
    ];
    for ((el, frames), fit) in cases
        .into_iter()
        .flat_map(|c| fits.map(|fit| (c.clone(), fit)))
    {
        let def = skin_model::JudgeGraphDef {
            fit,
            ..graph(JudgeGraphKind::EarlyLate, GRID, true, 0)
        };
        let mut fx = GFx::new(skin(vec![el], vec![def]));
        fx.view(&view(vec![[3, 1, 1, 1, 1, 1, 1, 1, 1]; 20]));
        for (ms, drawn) in frames {
            fx.frame(ms);
            assert_eq!(
                !fx.quads().is_empty(),
                drawn,
                "{fit:?} at {ms} ms: {:?}",
                fx.quads().first()
            );
        }
    }
}
