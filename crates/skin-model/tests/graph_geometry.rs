mod graph_support;
mod play_support;

use bms_model::{Chart, ChartBuilder, ChartProfile, ChartSummary, Tempo, TimeUs};
use graph_support::{GFx, GRID, GRID_NO_GAPS, SOLID, ready, skin_with};
use proptest::prelude::*;
use proptest::test_runner::{TestCaseError, TestRunner};
use rules::GaugeValue;
use skin_model::bga::BgaStretch;
use skin_model::chart_image::{ChartImage, ChartStretch};
use skin_model::{
    Anchor, Blend, BpmColors, BpmGraphDef, DEVIATION_SLOTS, ElementDef, EmaMode, Filter, Fit,
    GRAPH_COLUMNS, GaugeColumn, GaugeGraphColors, GaugeGraphDef, GaugeHistory, GaugeLook, GraphFit,
    HitErrorDef, JudgeGraphDef, JudgeGraphKind, KeyDef, MAX_COORD, Place, PlayContext, PlayDefs,
    PlayScore, Region, RegionDef, ResultDefs, ResultView, Rgba8, Root, SheetBuilder, Skin, SkinDef,
    SolidImageDef, Source, Timelines, TimerRef, TimingGraphDef, TimingStats, TimingVisualizerDef,
    Track, bpm_columns, result_timer, timer,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Widget {
    JudgeGraph,
    GaugeGraph,
    TimingGraph,
    BpmGraph,
    TimingVisualizer,
    HitErrorVisualizer,
}

const NOT_A_GRAPH: &str =
    "not a graph widget: it draws images or text cells, not a graph's geometry";

fn plan(source: Source) -> Result<Widget, &'static str> {
    match source {
        Source::JudgeGraph(_) => Ok(Widget::JudgeGraph),
        Source::GaugeGraph(_) => Ok(Widget::GaugeGraph),
        Source::TimingGraph(_) => Ok(Widget::TimingGraph),
        Source::BpmGraph(_) => Ok(Widget::BpmGraph),
        Source::TimingVisualizer(_) => Ok(Widget::TimingVisualizer),
        Source::HitErrorVisualizer(_) => Ok(Widget::HitErrorVisualizer),
        Source::RatioBar(_) => Err(
            "its worst() is 0 (an image quad, not a widget quad) and its slider moves outside \
             the rect on purpose",
        ),
        Source::Image(_)
        | Source::ImageChoice(_)
        | Source::CoverPaint(_)
        | Source::ChartImage { .. }
        | Source::Bga { .. }
        | Source::Movie { .. }
        | Source::Lanes
        | Source::Number(_)
        | Source::Gauge(_)
        | Source::Judge(_)
        | Source::Text(_)
        | Source::SongList => Err(NOT_A_GRAPH),
    }
}

const SOURCES: [Source; 19] = [
    Source::Image(0),
    Source::Lanes,
    Source::Number(0),
    Source::Gauge(0),
    Source::Judge(0),
    Source::Text(0),
    Source::ImageChoice(0),
    Source::CoverPaint(0),
    Source::SongList,
    Source::RatioBar(0),
    Source::JudgeGraph(0),
    Source::GaugeGraph(0),
    Source::TimingGraph(0),
    Source::BpmGraph(0),
    Source::TimingVisualizer(0),
    Source::HitErrorVisualizer(0),
    Source::ChartImage {
        which: ChartImage::Stage,
        filter: Filter::Linear,
        stretch: ChartStretch::Fill,
    },
    Source::Bga {
        stretch: BgaStretch::Whole(ChartStretch::Fill),
    },
    Source::Movie {
        slot: 0,
        stretch: BgaStretch::Whole(ChartStretch::Fill),
    },
];

fn fit_stays_inside(fit: GraphFit) -> Result<(), &'static str> {
    match fit {
        GraphFit::Stretch
        | GraphFit::Inner
        | GraphFit::NoLarger
        | GraphFit::Outer { trim: true }
        | GraphFit::Width { trim: true }
        | GraphFit::Height { trim: true }
        | GraphFit::Exact { trim: true } => Ok(()),
        GraphFit::Outer { trim: false }
        | GraphFit::Width { trim: false }
        | GraphFit::Height { trim: false }
        | GraphFit::Exact { trim: false } => Err(
            "an untrimmed fit draws the fitted graph past the element's rect on purpose; only a \
             trimmed one cuts each quad to it",
        ),
    }
}

const FITS: [GraphFit; 11] = [
    GraphFit::Stretch,
    GraphFit::Inner,
    GraphFit::NoLarger,
    GraphFit::Outer { trim: false },
    GraphFit::Outer { trim: true },
    GraphFit::Width { trim: false },
    GraphFit::Width { trim: true },
    GraphFit::Height { trim: false },
    GraphFit::Height { trim: true },
    GraphFit::Exact { trim: false },
    GraphFit::Exact { trim: true },
];

#[derive(Clone, Debug)]
struct Geometry {
    first: [i32; 4],
    then: Option<(i64, [i32; 4])>,
}

impl Geometry {
    const fn still(r: [i32; 4]) -> Self {
        Self {
            first: r,
            then: None,
        }
    }

    fn keys(&self) -> Vec<KeyDef> {
        let key = |ms: i64, r: [i32; 4]| {
            let mut props = [None; 9];
            for (p, v) in props.iter_mut().zip(r) {
                *p = Some(v);
            }
            props[4] = Some(255);
            props[8] = Some(0);
            KeyDef {
                at: TimeUs(ms * 1_000),
                props,
            }
        };
        let mut keys = vec![key(0, self.first)];
        keys.extend(self.then.map(|(ms, r)| key(ms, r)));
        keys
    }

    fn track(&self) -> Track {
        Track::new(
            &self.keys(),
            skin_model::Ease::Linear,
            skin_model::End::Hold,
        )
        .unwrap()
    }

    fn frames_ms(&self) -> Vec<i64> {
        match self.then {
            None => vec![0, 500],
            Some((d, _)) => vec![0, d / 4, d / 2, 3 * d / 4, d.saturating_sub(1), d, d + 1],
        }
    }
}

fn coordinate() -> impl Strategy<Value = i32> {
    prop_oneof![
        -4..=4_i32,
        -2_000..=2_000_i32,
        -MAX_COORD..=MAX_COORD,
        Just(MAX_COORD),
        Just(-MAX_COORD),
    ]
}

fn rect() -> impl Strategy<Value = [i32; 4]> {
    [coordinate(), coordinate(), coordinate(), coordinate()]
}

fn geometry() -> impl Strategy<Value = Geometry> {
    (rect(), prop::option::of((1..=2_000_i64, rect())))
        .prop_map(|(first, then)| Geometry { first, then })
}

fn fixed_geometries() -> Vec<Geometry> {
    let through = |a: [i32; 4], b: [i32; 4]| Geometry {
        first: a,
        then: Some((1_000, b)),
    };
    vec![
        Geometry::still([10, 10, 0, 0]),
        Geometry::still([10, 10, 0, 100]),
        Geometry::still([10, 10, 300, 0]),
        Geometry::still([310, 10, -300, 100]),
        Geometry::still([10, 110, 300, -100]),
        Geometry::still([310, 110, -300, -100]),
        Geometry::still([10, 10, 1, 1]),
        Geometry::still([10, 10, 1, 100]),
        Geometry::still([10, 10, 300, 1]),
        through([10, 400, 301, 4], [10, 400, 301, -4]),
        through([10, 400, 4, 100], [10, 400, -4, 100]),
        through([10, 400, -3, -3], [10, 400, 5, 5]),
    ]
}

fn element(source: Source, timer: u16, g: &Geometry) -> ElementDef {
    ElementDef {
        source,
        track: g.track(),
        timer: TimerRef::Builtin(timer),
        visible: None,
        blend: Blend::Alpha,
        clip: None,
        place: Place {
            pivot: Anchor::TopLeft,
            ..Place::SCREEN
        },
    }
}

fn mix(seed: u32, i: u32) -> u32 {
    let x = seed ^ i.wrapping_mul(0x9e37_79b9);
    let x = (x ^ (x >> 16)).wrapping_mul(0x85eb_ca6b);
    let x = (x ^ (x >> 13)).wrapping_mul(0xc2b2_ae35);
    x ^ (x >> 16)
}

fn pct(p: u32) -> GaugeValue {
    GaugeValue(i64::from(p) * GaugeValue::PERCENT)
}

#[derive(Clone, Debug)]
struct ResultData {
    bins: Vec<[u32; 9]>,
    uncovered: Option<u16>,
    gauge_seed: u32,
    gauge_max: u32,
    border: u32,
    look: usize,
    reached: u16,
    no_input_from: Option<u16>,
    deviation_seed: u32,
    stats: Option<(i32, u32)>,
    areas: bool,
}

fn result_data() -> impl Strategy<Value = ResultData> {
    (
        prop::collection::vec(prop::array::uniform9(0_u32..=5), 1..=80),
        prop::option::of(0_u16..=80),
        any::<u32>(),
        0_u32..=100,
        0_u32..=100,
        0..GaugeLook::COUNT,
        0..=GRAPH_COLUMNS as u16,
        prop::option::of(0..=GRAPH_COLUMNS as u16),
        any::<u32>(),
        prop::option::of((-15_000..=15_000_i32, 0_u32..=20_000)),
        any::<bool>(),
    )
        .prop_map(
            |(
                bins,
                uncovered,
                gauge_seed,
                gauge_max,
                border,
                look,
                reached,
                no_input_from,
                deviation_seed,
                stats,
                areas,
            )| ResultData {
                bins,
                uncovered,
                gauge_seed,
                gauge_max,
                border,
                look,
                reached,
                no_input_from,
                deviation_seed,
                stats,
                areas,
            },
        )
}

fn rich_result() -> ResultData {
    ResultData {
        bins: (0..70_u32)
            .map(|i| std::array::from_fn(|c| (i + u32::try_from(c).unwrap()) % 4 + 1))
            .collect(),
        uncovered: None,
        gauge_seed: 7,
        gauge_max: 100,
        border: 80,
        look: 2,
        reached: 288,
        no_input_from: Some(200),
        deviation_seed: 11,
        stats: Some((140, 1_260)),
        areas: true,
    }
}

impl ResultData {
    fn view(&self) -> ResultView {
        let notes: Vec<u32> = self
            .bins
            .iter()
            .enumerate()
            .map(|(i, b)| b.iter().sum::<u32>() + u32::try_from(i % 3).unwrap())
            .collect();
        let n = u16::try_from(self.bins.len()).unwrap();
        let timelines = Timelines::new(
            TimeUs(1_000_000),
            self.bins.clone(),
            notes,
            self.uncovered.map(|u| u.min(n)),
        )
        .unwrap();
        let columns = std::array::from_fn(|i| {
            let i = u32::try_from(i).unwrap();
            let max = self.gauge_max + 1;
            let mut v = [0, 1, 2].map(|k| mix(self.gauge_seed, 3 * i + k) % max);
            v.sort_unstable();
            GaugeColumn {
                low: pct(v[0]),
                high: pct(v[2]),
                last: pct(v[1]),
            }
        });
        let gauge = GaugeHistory {
            columns,
            max: pct(self.gauge_max),
            border: pct(self.border.min(self.gauge_max)),
            look: GaugeLook::ALL[self.look],
            reached: self.reached,
            no_input_from: self.no_input_from,
        };
        let deviations = std::array::from_fn(|i| {
            let h = mix(self.deviation_seed, u32::try_from(i).unwrap());
            if h.is_multiple_of(3) { 0 } else { h % 41 }
        });
        ResultView {
            timing: self.stats.map(|(mean_x100, sd_x100)| TimingStats {
                samples: 1,
                mean_x100,
                sd_x100,
            }),
            deviations: Some(Box::new(deviations)),
            timing_areas: self.areas.then_some([
                [-20, 20],
                [-60, 60],
                [-160, 160],
                [-220, 220],
                [-500, 150],
            ]),
            timelines: Some(timelines),
            gauge: Some(Box::new(gauge)),
            ..ready()
        }
    }
}

const _: () = assert!(DEVIATION_SLOTS == 301);

const KINDS: [JudgeGraphKind; 3] = [
    JudgeGraphKind::Judgment,
    JudgeGraphKind::EarlyLate,
    JudgeGraphKind::Notes,
];

#[derive(Clone, Copy, Debug)]
struct ResultDef {
    kind: JudgeGraphKind,
    chips: u32,
    back: bool,
    reverse: bool,
    delay_ms: i64,
    fit: GraphFit,
    gx: u16,
    average: bool,
    dev: bool,
}

fn result_def() -> impl Strategy<Value = ResultDef> {
    (
        prop::sample::select(KINDS.to_vec()),
        GRID..=GRID_NO_GAPS,
        any::<bool>(),
        any::<bool>(),
        prop_oneof![Just(0_i64), -500..=2_000_i64],
        prop::sample::select(FITS.to_vec()),
        prop_oneof![0_u16..=4, 0_u16..=4_096],
        any::<bool>(),
        any::<bool>(),
    )
        .prop_map(
            |(kind, chips, back, reverse, delay_ms, fit, gx, average, dev)| ResultDef {
                kind,
                chips,
                back,
                reverse,
                delay_ms,
                fit,
                gx,
                average,
                dev,
            },
        )
}

const RICH_RESULT_DEF: ResultDef = ResultDef {
    kind: JudgeGraphKind::Notes,
    chips: GRID,
    back: true,
    reverse: false,
    delay_ms: 0,
    fit: GraphFit::Stretch,
    gx: 301,
    average: true,
    dev: true,
};

fn colors(rgb: [u32; 8]) -> [Rgba8; 8] {
    rgb.map(|c| Rgba8::rgb(c, 0xc0))
}

fn result_skin(widget: Widget, d: ResultDef, g: &Geometry) -> (Skin, Option<GraphFit>, u32) {
    let (source, defs, fit) = match widget {
        Widget::JudgeGraph => (
            Source::JudgeGraph(0),
            ResultDefs {
                judge_graphs: vec![JudgeGraphDef {
                    kind: match d.kind {
                        JudgeGraphKind::Notes => JudgeGraphKind::EarlyLate,
                        k @ (JudgeGraphKind::Judgment | JudgeGraphKind::EarlyLate) => k,
                    },
                    delay: TimeUs(d.delay_ms * 1_000),
                    reverse: d.reverse,
                    back: d.back,
                    chips: d.chips,
                    solid: SOLID,
                    fit: d.fit,
                }],
                ..ResultDefs::default()
            },
            Some(d.fit),
        ),
        Widget::GaugeGraph => (
            Source::GaugeGraph(0),
            ResultDefs {
                gauge_graphs: vec![GaugeGraphDef {
                    colors: [GaugeGraphColors {
                        border_line: Rgba8::rgb(0xff_0000, 0xff),
                        border_back: Rgba8::rgb(0x44_0000, 0xaa),
                        line: Rgba8::rgb(0x00_ff00, 0x80),
                        back: Rgba8::rgb(0x00_4444, 0xaa),
                    }; GaugeLook::COUNT],
                    solid: SOLID,
                }],
                ..ResultDefs::default()
            },
            None,
        ),
        Widget::TimingGraph => (
            Source::TimingGraph(0),
            ResultDefs {
                timing_graphs: vec![TimingGraphDef {
                    gx: d.gx,
                    colors: colors([
                        0xf5_f5f5, 0xff_ffff, 0xff_ffff, 0x00_0088, 0x00_8800, 0x88_8800,
                        0x88_0000, 0x00_0000,
                    ]),
                    average: d.average,
                    dev: d.dev,
                    solid: SOLID,
                    fit: d.fit,
                }],
                ..ResultDefs::default()
            },
            Some(d.fit),
        ),
        Widget::BpmGraph | Widget::TimingVisualizer | Widget::HitErrorVisualizer => {
            unreachable!("{widget:?} is a play visualizer")
        }
    };
    let worst = defs
        .judge_graphs
        .iter()
        .map(JudgeGraphDef::quads)
        .chain(defs.gauge_graphs.iter().map(GaugeGraphDef::quads))
        .chain(defs.timing_graphs.iter().map(TimingGraphDef::quads))
        .sum();
    let skin = skin_with(vec![element(source, result_timer::SCREEN, g)], defs);
    (skin, fit, worst)
}

fn check_result(
    widget: Widget,
    d: ResultDef,
    data: &ResultData,
    g: &Geometry,
) -> Result<(), TestCaseError> {
    let (skin, fit, worst) = result_skin(widget, d, g);
    prop_assert_eq!(skin.quad_capacity(), worst, "{:?}'s charge", widget);
    let inside = fit.is_none_or(|f| fit_stays_inside(f).is_ok());
    let track = g.track();
    let mut fx = GFx::new(skin);
    fx.view(&data.view());
    for ms in g.frames_ms() {
        fx.frame(ms);
        rect_promise(widget, fx.quads(), &track, ms, inside)?;
    }
    Ok(())
}

fn rect_promise(
    widget: Widget,
    quads: &[skin_model::Quad],
    track: &Track,
    ms: i64,
    inside: bool,
) -> Result<(), TestCaseError> {
    let rect = track.sample(ms * 1_000).unwrap().rect;
    let [.., w, h] = rect;
    if !(w > 0.0 && h > 0.0) {
        prop_assert!(
            quads.is_empty(),
            "{widget:?} drew {} quads over {rect:?} at {ms} ms",
            quads.len()
        );
    } else if inside {
        quads_inside(quads, rect)
            .map_err(|e| TestCaseError::fail(format!("{widget:?} at {ms} ms: {e}")))?;
    }
    Ok(())
}

fn quads_inside(quads: &[skin_model::Quad], outer: [f32; 4]) -> Result<(), String> {
    for q in quads {
        if !corners_inside(q.rect, outer) {
            return Err(format!("{:?} outside {outer:?}", q.rect));
        }
    }
    Ok(())
}

fn corners_inside([qx, qy, qw, qh]: [f32; 4], [x, y, w, h]: [f32; 4]) -> bool {
    let magnitude = [x, y, x + w, y + h]
        .iter()
        .fold(1.0_f32, |m, v| m.max(v.abs()));
    let eps = 1e-3 + 8.0 * f32::EPSILON * magnitude;
    let within = |v: f32, low: f32, high: f32| v >= low - eps && v <= high + eps;
    within(qx, x, x + w)
        && within(qx + qw, x, x + w)
        && within(qy, y, y + h)
        && within(qy + qh, y, y + h)
}

#[test]
fn a_quad_is_inside_only_with_both_corners() {
    let outer = [0.0, 0.0, 10.0, 10.0];
    for inside in [
        [0.0, 0.0, 10.0, 10.0],
        [2.0, 3.0, 4.0, 5.0],
        [9.0, 9.0, -3.0, -3.0],
    ] {
        assert!(corners_inside(inside, outer), "{inside:?}");
    }
    for outside in [
        [11.0, 2.0, 1.0, 3.0],
        [11.0, 2.0, -3.0, 3.0],
        [2.0, 11.0, 3.0, -3.0],
        [2.0, 2.0, -3.0, 3.0],
        [2.0, 2.0, 3.0, -3.0],
        [8.0, 2.0, 3.0, 3.0],
    ] {
        assert!(!corners_inside(outside, outer), "{outside:?}");
    }
}

fn tempo(bpm: u128) -> Tempo {
    Tempo::from_units(bpm * Tempo::UNITS_PER_BPM).unwrap()
}

fn busy_chart() -> (Chart, ChartProfile) {
    let mut b = ChartBuilder::new(150_000);
    for (k, bpm) in [200, 300, 600, 1_200, 90, 450].into_iter().enumerate() {
        let k = i64::try_from(k).unwrap();
        b = b.bpm(TimeUs((1_000 + 10 * k) * play_support::MS), bpm * 1_000);
    }
    b = b
        .stop(
            TimeUs(2_000 * play_support::MS),
            TimeUs(500 * play_support::MS),
        )
        .bpm(TimeUs(3_000 * play_support::MS), 75_000);
    for k in 1..=5 {
        b = b.tap(play_support::lane(1), TimeUs(100 * k * play_support::MS));
    }
    b = b.tap(play_support::lane(2), TimeUs(4_000 * play_support::MS));
    let mut chart = b.build().unwrap();
    chart.meta.length = ChartSummary::of(&chart).length;
    let profile = ChartProfile::of(&chart, &[]);
    (chart, profile)
}

#[derive(Clone, Debug)]
struct PlayDef {
    bpm_line_width: u32,
    delay_ms: i64,
    judge_width: u32,
    vis_width: u32,
    hit_width: u32,
    line_width: u32,
    window: u32,
    lines: bool,
    band_colors: bool,
    ema_mode: EmaMode,
    alpha: f32,
    decay: bool,
    offsets: Vec<i32>,
}

fn play_def() -> impl Strategy<Value = PlayDef> {
    (
        (
            1..=skin_model::MAX_BPM_LINE_WIDTH,
            prop_oneof![Just(0_i64), -500..=2_000_i64],
            prop_oneof![1_u32..=12, 1_u32..=1_000],
            prop_oneof![1_u32..=12, 1_u32..=4_000, 1..=MAX_COORD.unsigned_abs()],
            prop_oneof![1_u32..=12, 1..=skin_model::MAX_HIT_ERROR_WIDTH],
            1_u32..=4,
        ),
        (
            1..=skin_model::MAX_HIT_ERROR_WINDOW,
            any::<bool>(),
            any::<bool>(),
            prop::sample::select(vec![
                EmaMode::Off,
                EmaMode::Line,
                EmaMode::Triangle,
                EmaMode::Both,
            ]),
            prop_oneof![0.0_f32..=1.0, -1e6_f32..=1e6, Just(f32::MAX)],
            any::<bool>(),
            prop::collection::vec(
                prop_oneof![-30..=30_i32, -1_200..=1_200_i32, any::<i32>()],
                0..=130,
            ),
        ),
    )
        .prop_map(
            |(
                (bpm_line_width, delay_ms, judge_width, vis_width, hit_width, line_width),
                (window, lines, band_colors, ema_mode, alpha, decay, offsets),
            )| PlayDef {
                bpm_line_width,
                delay_ms,
                judge_width,
                vis_width,
                hit_width,
                line_width,
                window,
                lines,
                band_colors,
                ema_mode,
                alpha,
                decay,
                offsets,
            },
        )
}

fn rich_play() -> PlayDef {
    PlayDef {
        bpm_line_width: 2,
        delay_ms: 0,
        judge_width: 150,
        vis_width: 301,
        hit_width: 201,
        line_width: 2,
        window: 100,
        lines: true,
        band_colors: true,
        ema_mode: EmaMode::Both,
        alpha: 0.5,
        decay: true,
        offsets: (-60..60).map(|v| v * 3).collect(),
    }
}

fn bands() -> [Rgba8; 5] {
    [0xff_0000, 0x00_ff00, 0x00_00ff, 0xff_ff00, 0x00_ffff].map(|c| Rgba8::rgb(c, 0xc0))
}

fn play_skin(widget: Widget, input: &Input) -> (Skin, u32) {
    let (d, g) = (&input.play, &input.geometry);
    let (source, defs, worst) = match widget {
        Widget::JudgeGraph => {
            let r = input.result_def;
            let def = JudgeGraphDef {
                kind: r.kind,
                delay: TimeUs(r.delay_ms * 1_000),
                reverse: r.reverse,
                back: r.back,
                chips: SOLID,
                solid: SOLID,
                fit: r.fit,
            };
            (
                Source::JudgeGraph(0),
                PlayDefs {
                    judge_graphs: vec![def],
                    ..PlayDefs::default()
                },
                def.play_quads(),
            )
        }
        Widget::BpmGraph => {
            let def = BpmGraphDef {
                delay: TimeUs(d.delay_ms * 1_000),
                line_width: d.bpm_line_width,
                colors: BpmColors::DEFAULT,
                solid: SOLID,
            };
            (
                Source::BpmGraph(0),
                PlayDefs {
                    bpm_graphs: vec![def],
                    ..PlayDefs::default()
                },
                BpmGraphDef::quads(bpm_columns(g.first[2])),
            )
        }
        Widget::TimingVisualizer => {
            let def = TimingVisualizerDef {
                judge_width: d.judge_width,
                width: d.vis_width,
                line_width: d.line_width,
                line: Rgba8::rgb(0x00_ffff, 0x80),
                center: Rgba8::rgb(0xff_ffff, 0xff),
                bands: bands(),
                decay: d.decay,
                solid: SOLID,
            };
            (
                Source::TimingVisualizer(0),
                PlayDefs {
                    timing_visualizers: vec![def],
                    ..PlayDefs::default()
                },
                def.quads(),
            )
        }
        Widget::HitErrorVisualizer => {
            let def = HitErrorDef {
                width: d.hit_width,
                judge_width: d.judge_width,
                line_width: d.line_width,
                window: d.window,
                lines: d.lines,
                band_colors: d.band_colors,
                ema_mode: d.ema_mode,
                alpha: d.alpha,
                line: Rgba8::rgb(0xff_0000, 0xc0),
                center: Rgba8::rgb(0xff_ffff, 0xff),
                ema: Rgba8::rgb(0x00_ff00, 0xff),
                bands: bands(),
                decay: d.decay,
                solid: SOLID,
            };
            (
                Source::HitErrorVisualizer(0),
                PlayDefs {
                    hit_errors: vec![def],
                    ..PlayDefs::default()
                },
                def.quads(),
            )
        }
        Widget::GaugeGraph | Widget::TimingGraph => {
            unreachable!("{widget:?} is a result graph")
        }
    };
    let dir = tempfile::tempdir().unwrap();
    let mut sheet = SheetBuilder::new(&Root::new(dir.path()).unwrap());
    let solid = sheet
        .add_solid_image(SolidImageDef {
            size: [8, 8],
            color: [255; 4],
            filter: Filter::Nearest,
            grid: None,
        })
        .unwrap();
    assert_eq!(solid, SOLID);
    let skin = Skin::new_play(
        SkinDef {
            fit: Fit::Fixed,
            regions: [RegionDef {
                anchor: Anchor::TopLeft,
                optional: false,
            }; Region::COUNT],
            whens: Vec::new(),
            sheet: sheet.finish(),
            lanes: None,
            elements: vec![element(source, timer::SCREEN, g)],
            widgets: skin_model::WidgetDefs::default(),
            bomb_up_to: None,
            close: None,
            loadend: None,
            present: None,
        },
        defs,
    )
    .unwrap();
    (skin, worst)
}

fn check_play(
    widget: Widget,
    input: &Input,
    chart: &Chart,
    profile: &ChartProfile,
) -> Result<(), TestCaseError> {
    let g = &input.geometry;
    let (skin, worst) = play_skin(widget, input);
    prop_assert_eq!(skin.quad_capacity(), worst, "{:?}'s charge", widget);
    let graph = (widget == Widget::JudgeGraph)
        .then(|| (g.track(), fit_stays_inside(input.result_def.fit).is_ok()));
    let ctx = PlayContext {
        score: PlayScore {
            profile: Some(profile),
            main: Some(tempo(150)),
            areas: Some([[-20, 20], [-60, 60], [-100, 100], [-150, 150], [-200, 200]]),
            ..PlayScore::NONE
        },
        ..play_support::full(0)
    };
    let mut h = play_support::Harness::new(skin, chart, &ctx);
    let mut bins = input.result.bins.clone();
    bins.resize(skin_model::MAX_TIMELINE_BINS, [0; 9]);
    for round in 0..2 {
        if round == 1 {
            for &v in &input.play.offsets {
                h.record(v);
            }
            h.judgments = Some(bins.clone());
        }
        for ms in g.frames_ms().into_iter().chain([4_400, 4_900, 6_000]) {
            h.try_frame_us(ms * play_support::MS, &[])
                .map_err(|e| TestCaseError::fail(format!("{widget:?} at {ms} ms: {e:?}")))?;
            prop_assert_eq!(
                h.batch.dropped(),
                0,
                "{:?} pushed past its worst {} at {} ms",
                widget,
                worst,
                ms
            );
            prop_assert!(h.batch.quads().len() <= usize::try_from(worst).unwrap());
            if let Some((track, inside)) = &graph {
                rect_promise(widget, h.batch.quads(), track, ms, *inside)?;
            }
        }
    }
    Ok(())
}

fn covered() -> Vec<Widget> {
    SOURCES.iter().filter_map(|&s| plan(s).ok()).collect()
}

fn check(
    widget: Widget,
    input: &Input,
    chart: &Chart,
    profile: &ChartProfile,
) -> Result<(), TestCaseError> {
    match widget {
        Widget::JudgeGraph => {
            check_result(widget, input.result_def, &input.result, &input.geometry)?;
            check_play(widget, input, chart, profile)
        }
        Widget::GaugeGraph | Widget::TimingGraph => {
            check_result(widget, input.result_def, &input.result, &input.geometry)
        }
        Widget::BpmGraph | Widget::TimingVisualizer | Widget::HitErrorVisualizer => {
            check_play(widget, input, chart, profile)
        }
    }
}

#[derive(Clone, Debug)]
struct Input {
    geometry: Geometry,
    result_def: ResultDef,
    result: ResultData,
    play: PlayDef,
}

#[test]
fn every_source_is_covered_or_excluded_with_a_reason() {
    let mut seen = Vec::new();
    for s in SOURCES {
        match plan(s) {
            Ok(w) => seen.push(w),
            Err(reason) => assert!(!reason.is_empty(), "{s:?}"),
        }
    }
    assert_eq!(
        seen,
        [
            Widget::JudgeGraph,
            Widget::GaugeGraph,
            Widget::TimingGraph,
            Widget::BpmGraph,
            Widget::TimingVisualizer,
            Widget::HitErrorVisualizer,
        ]
    );
    for fit in FITS {
        if let Err(reason) = fit_stays_inside(fit) {
            assert!(!reason.is_empty(), "{fit:?}");
        }
    }
}

#[test]
fn fixed_sizes_hold_every_graph_s_promise() {
    let (chart, profile) = busy_chart();
    for widget in covered() {
        let fits = match widget {
            Widget::JudgeGraph | Widget::TimingGraph => &FITS[..],
            _ => &FITS[..1],
        };
        let kinds = match widget {
            Widget::JudgeGraph => &KINDS[..],
            _ => &KINDS[..1],
        };
        for geometry in fixed_geometries() {
            let pairs = fits
                .iter()
                .map(|&f| (f, kinds[0]))
                .chain(kinds[1..].iter().map(|&k| (fits[0], k)));
            for (fit, kind) in pairs {
                let input = Input {
                    geometry: geometry.clone(),
                    result_def: ResultDef {
                        fit,
                        kind,
                        ..RICH_RESULT_DEF
                    },
                    result: rich_result(),
                    play: rich_play(),
                };
                check(widget, &input, &chart, &profile).unwrap_or_else(|e| {
                    panic!("{widget:?} {kind:?} over {geometry:?} with {fit:?}: {e}")
                });
            }
        }
    }
}

#[test]
fn generated_sizes_hold_every_graph_s_promise() {
    let (chart, profile) = busy_chart();
    let input = (
        prop::sample::select(covered()),
        geometry(),
        result_def(),
        result_data(),
        play_def(),
    );
    let mut runner = TestRunner::deterministic();
    runner
        .run(&input, |(widget, geometry, result_def, result, play)| {
            let input = Input {
                geometry,
                result_def,
                result,
                play,
            };
            check(widget, &input, &chart, &profile)
        })
        .unwrap();
}
