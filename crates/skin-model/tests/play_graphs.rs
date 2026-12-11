mod graph_support;
mod play_support;

use bms_model::{
    Chart, ChartBuilder, ChartProfile, ChartSummary, Speed, Tempo, TimeUs, TimelineId,
};
use eval::Section;
use skin_model::{
    Anchor, Atlas, Attempt, Blend, BpmColors, BpmGraphDef, ElementDef, EmaMode, Filter, Fit,
    HitErrorDef, JudgeGraphDef, JudgeGraphKind, KeyDef, Place, PlayContext, PlayDefs, PlayScore,
    Region, RegionDef, Rgba8, Root, SheetBuilder, Skin, SkinDef, SolidImageDef, Source, TimerRef,
    TimingVisualizerDef, Track, Variant, timer,
};

use graph_support::{BACKDROP, composite_runs, near, over_backdrop};
use play_support::{GAUGES, Harness, MS, full, lane};

const SOLID: u32 = 0;

fn sheet() -> skin_model::Sheet {
    let dir = tempfile::tempdir().unwrap();
    let mut b = SheetBuilder::new(&Root::new(dir.path()).unwrap());
    let i = b
        .add_solid_image(SolidImageDef {
            size: [8, 8],
            color: [255; 4],
            filter: Filter::Nearest,
            grid: None,
        })
        .unwrap();
    assert_eq!(i, SOLID);
    b.finish()
}

fn el_with(source: Source, r: [i32; 4], alpha: i32, rgb: [i32; 3], angle: i32) -> ElementDef {
    let mut props = [None; 9];
    for (p, v) in props.iter_mut().zip(r) {
        *p = Some(v);
    }
    props[4] = Some(alpha);
    props[5] = Some(rgb[0]);
    props[6] = Some(rgb[1]);
    props[7] = Some(rgb[2]);
    props[8] = Some(angle);
    ElementDef {
        source,
        track: Track::new(
            &[KeyDef {
                at: TimeUs(0),
                props,
            }],
            skin_model::Ease::Linear,
            skin_model::End::Hold,
        )
        .unwrap(),
        timer: TimerRef::Builtin(timer::SCREEN),
        visible: None,
        blend: Blend::Alpha,
        clip: None,
        place: Place {
            pivot: Anchor::TopLeft,
            ..Place::SCREEN
        },
    }
}

fn el(source: Source, r: [i32; 4]) -> ElementDef {
    el_with(source, r, 255, [255; 3], 0)
}

fn skin(elements: Vec<ElementDef>, defs: PlayDefs) -> Skin {
    Skin::new_play(
        SkinDef {
            fit: Fit::Fixed,
            regions: [RegionDef {
                anchor: Anchor::TopLeft,
                optional: false,
            }; Region::COUNT],
            whens: Vec::new(),
            sheet: sheet(),
            lanes: None,
            elements,
            widgets: skin_model::WidgetDefs::default(),
            bomb_up_to: None,
            close: None,
            loadend: None,
            present: None,
        },
        defs,
    )
    .unwrap()
}

struct Fx {
    h: Harness,
    atlas: Atlas,
}

impl Fx {
    fn new(skin: Skin, chart: &Chart, ctx: &PlayContext<'_>) -> Self {
        let atlas = skin
            .sheet()
            .atlas(Variant::Lo, play_support::LIMITS, &|| false)
            .unwrap();
        let mut h = Harness::new(skin, chart, ctx);
        h.uvs = atlas.uvs().clone();
        Self { h, atlas }
    }

    fn frame(&mut self, ms: i64) {
        self.h.frame(ms, &[]);
    }

    fn px(&self, x: f32, y: f32) -> ([f32; 3], u32) {
        composite_runs(&self.h.batch, &self.atlas, [x, y])
    }

    #[track_caller]
    fn is(&self, x: f32, y: f32, rgb: [f32; 3]) {
        near(self.px(x, y).0, rgb, 1.0);
    }

    #[track_caller]
    fn empty(&self, x: f32, y: f32) {
        assert_eq!(self.px(x, y).1, 0, "({x}, {y}) is drawn");
    }
}

fn rgb(c: u32) -> [f32; 3] {
    let [_, r, g, b] = c.to_be_bytes();
    [r, g, b].map(f32::from)
}

fn ctx(score: PlayScore<'_>) -> PlayContext<'_> {
    PlayContext { score, ..full(0) }
}

fn ready(score: PlayScore<'_>) -> PlayContext<'_> {
    PlayContext {
        score,
        ..full(1_000)
    }
}

fn notes_chart() -> Chart {
    let mut b = ChartBuilder::new(150_000)
        .tap(lane(0), TimeUs(100 * MS))
        .tap(lane(0), TimeUs(200 * MS))
        .tap(lane(1), TimeUs(300 * MS))
        .mine(lane(2), TimeUs(400 * MS), 10);
    for k in 0..30_i64 {
        b = b.tap(
            lane(1 + u8::try_from(k % 7).unwrap()),
            TimeUs((1_000 + 30 * k) * MS),
        );
    }
    let mut chart = b.build().unwrap();
    chart.meta.length = TimeUs(1_500 * MS);
    chart
}

fn notes_graph(reverse: bool) -> JudgeGraphDef {
    JudgeGraphDef {
        kind: JudgeGraphKind::Notes,
        delay: TimeUs(0),
        reverse,
        back: false,
        chips: SOLID,
        solid: SOLID,
        fit: skin_model::GraphFit::Stretch,
    }
}

#[test]
fn the_notes_graph_stacks_its_categories() {
    let chart = notes_chart();
    let profile = ChartProfile::of(&chart, &[]);
    assert_eq!(
        profile.bins(),
        [[0, 0, 2, 0, 0, 1, 1], [0, 0, 0, 0, 0, 30, 0], [0; 7]]
    );
    let score = PlayScore {
        profile: Some(&profile),
        ..PlayScore::NONE
    };
    for reverse in [false, true] {
        let s = skin(
            vec![el(Source::JudgeGraph(0), [0, 0, 300, 400])],
            PlayDefs {
                judge_graphs: vec![notes_graph(reverse)],
                ..PlayDefs::default()
            },
        );
        let mut fx = Fx::new(s, &chart, &ready(score));
        fx.frame(-500);
        let cell = |k: f32| 400.0 - 10.0 * k - 5.0;
        let (scratch, key, mine) = (rgb(0xff_4444), rgb(0xcc_cccc), rgb(0x88_0000));
        let order = if reverse {
            [mine, key, scratch, scratch]
        } else {
            [scratch, scratch, key, mine]
        };
        for (k, want) in order.into_iter().enumerate() {
            fx.is(50.0, cell(k as f32), want);
        }
        fx.empty(50.0, cell(4.0));
        fx.is(150.0, cell(29.0), key);
        fx.empty(150.0, cell(30.0));
        fx.empty(250.0, cell(0.0));
    }
}

#[test]
fn a_graph_reveal_runs_on_the_screen() {
    let chart = notes_chart();
    let profile = ChartProfile::of(&chart, &[]);
    let score = PlayScore {
        profile: Some(&profile),
        ..PlayScore::NONE
    };
    let s = skin(
        vec![el(Source::JudgeGraph(0), [0, 0, 300, 400])],
        PlayDefs {
            judge_graphs: vec![JudgeGraphDef {
                delay: TimeUs(2_000 * MS),
                ..notes_graph(false)
            }],
            ..PlayDefs::default()
        },
    );
    let mut fx = Fx::new(s, &chart, &ready(score));
    fx.h.screen_from = (-1_000 - 1_234) * MS;
    fx.frame(-1_000);
    let key = rgb(0xcc_cccc);
    fx.is(150.0, 395.0, key);
    fx.is(180.0, 395.0, key);
    fx.empty(190.0, 395.0);
}

#[test]
fn the_notes_graph_scale_is_order_independent() {
    for (first, second) in [(21, 30), (30, 21)] {
        let mut b = ChartBuilder::new(150_000);
        for (s, n) in [(0, first), (1, second)] {
            for k in 0..i64::from(n) {
                let at = 1_000 * s + 30 * k;
                b = b.tap(lane(1 + u8::try_from(k % 7).unwrap()), TimeUs(at * MS));
            }
        }
        let mut chart = b.build().unwrap();
        chart.meta.length = TimeUs(1_500 * MS);
        let profile = ChartProfile::of(&chart, &[]);
        let s = skin(
            vec![el(Source::JudgeGraph(0), [0, 0, 300, 400])],
            PlayDefs {
                judge_graphs: vec![notes_graph(false)],
                ..PlayDefs::default()
            },
        );
        let score = PlayScore {
            profile: Some(&profile),
            ..PlayScore::NONE
        };
        let mut fx = Fx::new(s, &chart, &ready(score));
        fx.frame(-500);
        for (bin, n) in [(0.0, first), (1.0, second)] {
            let x = 100.0 * bin + 50.0;
            let top = 400.0 - 10.0 * f32::from(u8::try_from(n).unwrap());
            fx.is(x, top + 5.0, rgb(0xcc_cccc));
            fx.empty(x, top - 5.0);
        }
    }
}

#[test]
fn the_cursors_follow_the_1x_chart_time() {
    let chart = notes_chart();
    let profile = ChartProfile::of(&chart, &[]);
    let s = || {
        skin(
            vec![el(Source::JudgeGraph(0), [0, 500, 300, 100])],
            PlayDefs {
                judge_graphs: vec![notes_graph(false)],
                ..PlayDefs::default()
            },
        )
    };
    let score = PlayScore {
        profile: Some(&profile),
        ..PlayScore::NONE
    };
    let y = 505.0;
    let white = rgb(0xff_ffff);
    let mut fx = Fx::new(
        s(),
        &chart,
        &PlayContext {
            score,
            ..full(1_000)
        },
    );
    fx.frame(-500);
    fx.empty(130.0, y);
    fx.frame(1_000);
    fx.is(101.0, y, white);
    fx.is(159.0, y, white);
    fx.empty(99.0, y);
    fx.empty(161.0, y);
    fx.empty(90.0, y);
    fx.empty(30.0, y);

    let section = Section {
        start: TimeUs(400 * MS),
        end: TimeUs(1_200 * MS),
        lead_in: TimeUs(400 * MS),
        initial_gauges: GAUGES.iter().map(|g| g.start).collect(),
    };
    let practice = PlayContext {
        attempt: Attempt::Section(&section),
        score: PlayScore {
            speed: Speed::from_twentieths(30).unwrap(),
            ..score
        },
        ..full(0)
    };
    let mut fx = Fx::new(s(), &chart, &practice);
    fx.frame(1_000);
    fx.is(90.0, y, rgb(0x80_ff80));
    fx.empty(130.0, y);
    fx.is(151.0, y, white);
    fx.is(205.0, y, white);
    fx.is(215.0, y, rgb(0xff_8080));
    fx.is(239.0, y, rgb(0xff_8080));
    fx.empty(241.0, y);
}

#[test]
fn the_cursors_stay_inside_the_graph() {
    let chart = notes_chart();
    let profile = ChartProfile::of(&chart, &[]);
    let s = skin(
        vec![el(Source::JudgeGraph(0), [0, 500, 300, 100])],
        PlayDefs {
            judge_graphs: vec![notes_graph(false)],
            ..PlayDefs::default()
        },
    );
    let score = PlayScore {
        profile: Some(&profile),
        ..PlayScore::NONE
    };
    let mut fx = Fx::new(s, &chart, &ctx(score));
    let y = 505.0;
    fx.frame(2_900);
    fx.is(291.0, y, rgb(0xff_ffff));
    fx.is(299.5, y, rgb(0xff_ffff));
    fx.empty(300.5, y);
    fx.empty(340.0, y);
    let drawn = fx.h.batch.quads().len();
    fx.frame(3_500);
    fx.empty(355.0, y);
    assert_eq!(fx.h.batch.quads().len(), drawn - 1);
}

fn tempo(bpm: u128) -> Tempo {
    Tempo::from_units(bpm * Tempo::UNITS_PER_BPM).unwrap()
}

fn profile_of(chart: &mut Chart, stops: &[i64]) -> ChartProfile {
    chart.meta.length = ChartSummary::of(chart).length;
    let ids: Vec<TimelineId> = stops
        .iter()
        .map(|&at| {
            let i = chart
                .timeline
                .points()
                .iter()
                .position(|p| p.at == TimeUs(at))
                .unwrap();
            TimelineId(u32::try_from(i).unwrap())
        })
        .collect();
    ChartProfile::of(chart, &ids)
}

fn bpm_graph(line_width: u32) -> BpmGraphDef {
    BpmGraphDef {
        delay: TimeUs(0),
        line_width,
        colors: BpmColors::DEFAULT,
        solid: SOLID,
    }
}

fn tempo_chart() -> (Chart, ChartProfile) {
    let mut b = ChartBuilder::new(150_000)
        .bpm(TimeUs(1_000 * MS), 300_000)
        .stop(TimeUs(2_000 * MS), TimeUs(500 * MS))
        .bpm(TimeUs(3_000 * MS), 75_000);
    for k in 1..=5 {
        b = b.tap(lane(1), TimeUs(100 * k * MS));
    }
    b = b
        .tap(lane(2), TimeUs(1_500 * MS))
        .tap(lane(3), TimeUs(3_500 * MS))
        .tap(lane(3), TimeUs(4_000 * MS));
    let mut chart = b.build().unwrap();
    let profile = profile_of(&mut chart, &[2_000 * MS]);
    (chart, profile)
}

#[test]
fn the_bpm_graph_draws_the_sources_strokes() {
    let (chart, profile) = tempo_chart();
    let row = |ms, t| bms_model::SpeedRow {
        ms,
        tempo: t,
        scroll: bms_model::SCROLL_ONE,
    };
    assert_eq!(
        profile.speeds().to_vec(),
        [
            row(0, Some(tempo(150))),
            row(1_000, Some(tempo(300))),
            row(2_000, None),
            row(2_500, Some(tempo(300))),
            row(3_000, Some(tempo(75))),
            row(4_000, Some(tempo(75))),
        ]
    );
    let score = PlayScore {
        profile: Some(&profile),
        main: Some(tempo(150)),
        ..PlayScore::NONE
    };
    let s = |alpha| {
        skin(
            vec![el_with(
                Source::BpmGraph(0),
                [0, 0, 100, 100],
                alpha,
                [255; 3],
                0,
            )],
            PlayDefs {
                bpm_graphs: vec![bpm_graph(2)],
                ..PlayDefs::default()
            },
        )
    };
    let mut fx = Fx::new(s(255), &chart, &ctx(score));
    fx.frame(0);
    let at = |c: f32, r: f32| (c + 0.5, 99.5 - r);
    let check = |fx: &Fx, c, r, want: Option<u32>| {
        let (x, y) = at(c, r);
        match want {
            Some(w) => fx.is(x, y, rgb(w)),
            None => fx.empty(x, y),
        }
    };
    check(&fx, 10.0, 50.0, Some(0x00_ff00));
    check(&fx, 10.0, 60.0, None);
    check(&fx, 21.0, 58.0, Some(0x7f_7f7f));
    check(&fx, 30.0, 66.0, Some(0xff_0000));
    check(&fx, 41.0, 30.0, Some(0x7f_7f7f));
    check(&fx, 45.0, 1.0, Some(0xff_00ff));
    check(&fx, 50.0, 1.0, Some(0xff_00ff));
    check(&fx, 55.0, 1.0, None);
    check(&fx, 51.0, 30.0, Some(0x7f_7f7f));
    check(&fx, 55.0, 66.0, Some(0xff_0000));
    check(&fx, 61.0, 50.0, Some(0x7f_7f7f));
    check(&fx, 61.0, 20.0, None);
    check(&fx, 70.0, 33.0, Some(0x00_00ff));
    check(&fx, 90.0, 33.0, Some(0x00_00ff));
    check(&fx, 90.0, 35.0, None);

    let mut fx = Fx::new(s(128), &chart, &ctx(score));
    fx.frame(0);
    let half = 128.0 / 255.0;
    let (x, y) = at(80.0, 33.0);
    near(fx.px(x, y).0, over_backdrop(rgb(0x00_00ff), half), 1.0);
}

#[test]
fn the_bpm_graph_clamps_both_ends() {
    let mut b = ChartBuilder::new(150_000)
        .bpm(TimeUs(1_000 * MS), 173_000)
        .bpm(TimeUs(2_000 * MS), 1_500_000);
    for k in 1..=5 {
        b = b.tap(lane(1), TimeUs(100 * k * MS));
    }
    b = b.tap(lane(1), TimeUs(4_000 * MS));
    let mut chart = b.build().unwrap();
    let profile = profile_of(&mut chart, &[]);
    let score = PlayScore {
        profile: Some(&profile),
        main: Some(tempo(150)),
        ..PlayScore::NONE
    };
    let s = skin(
        vec![el(Source::BpmGraph(0), [0, 0, 100, 100])],
        PlayDefs {
            bpm_graphs: vec![bpm_graph(2)],
            ..PlayDefs::default()
        },
    );
    let mut fx = Fx::new(s, &chart, &ctx(score));
    fx.frame(0);
    let at = |c: f32, r: f32| (c + 0.5, 99.5 - r);
    let (x, y) = at(10.0, 49.0);
    fx.is(x, y, rgb(0x00_ff00));
    let (x, y) = at(21.0, 51.0);
    fx.is(x, y, rgb(0x7f_7f7f));
    let (x, y) = at(30.0, 52.0);
    fx.is(x, y, rgb(0xff_ff00));
    let (x, y) = at(30.0, 54.0);
    fx.empty(x, y);
    let (x, y) = at(41.0, 70.0);
    fx.is(x, y, rgb(0x7f_7f7f));
    let (x, y) = at(60.0, 98.0);
    fx.is(x, y, rgb(0xff_0000));
    let (x, y) = at(90.0, 99.0);
    fx.is(x, y, rgb(0xff_0000));
}

#[test]
fn a_busy_column_keeps_four_runs() {
    let mut b = ChartBuilder::new(150_000);
    for (k, bpm) in [200, 300, 600, 1_200].into_iter().enumerate() {
        let k = i64::try_from(k).unwrap();
        b = b.bpm(TimeUs((1_000 + 10 * k) * MS), bpm * 1_000);
    }
    for k in 1..=5 {
        b = b.tap(lane(1), TimeUs(100 * k * MS));
    }
    b = b.tap(lane(1), TimeUs(4_000 * MS));
    let mut chart = b.build().unwrap();
    let profile = profile_of(&mut chart, &[]);
    let score = PlayScore {
        profile: Some(&profile),
        main: Some(tempo(150)),
        ..PlayScore::NONE
    };
    let s = skin(
        vec![el(Source::BpmGraph(0), [0, 0, 100, 100])],
        PlayDefs {
            bpm_graphs: vec![bpm_graph(2)],
            ..PlayDefs::default()
        },
    );
    let mut fx = Fx::new(s, &chart, &ctx(score));
    fx.frame(0);
    let in_column = |c: f32| fx.h.batch.quads().iter().filter(|q| q.rect[0] == c).count();
    assert!(in_column(20.0) <= 4, "{}", in_column(20.0));
    assert_eq!(in_column(20.0), 4);
    fx.is(20.5, 99.5 - 98.0, rgb(0x7f_7f7f));
    fx.is(20.5, 99.5 - 55.0, rgb(0xff_ff00));
    fx.is(30.5, 99.5 - 98.0, rgb(0xff_0000));
}

#[test]
fn a_bpm_graph_needs_notes_and_rows() {
    let s = || {
        skin(
            vec![el(Source::BpmGraph(0), [0, 0, 100, 100])],
            PlayDefs {
                bpm_graphs: vec![bpm_graph(2)],
                ..PlayDefs::default()
            },
        )
    };
    let mines = ChartBuilder::new(150_000)
        .bpm(TimeUs(1_000 * MS), 300_000)
        .mine(lane(1), TimeUs(2_000 * MS), 10)
        .build()
        .unwrap();
    let one_row = ChartBuilder::new(150_000)
        .tap(lane(1), TimeUs(0))
        .build()
        .unwrap();
    for mut chart in [mines, one_row] {
        let profile = profile_of(&mut chart, &[]);
        let score = PlayScore {
            profile: Some(&profile),
            main: Some(tempo(150)),
            ..PlayScore::NONE
        };
        let mut fx = Fx::new(s(), &chart, &ctx(score));
        fx.frame(0);
        assert!(fx.h.batch.quads().is_empty());
    }
}

const RED: u32 = 0xff_0000;
const GREEN: u32 = 0x00_ff00;
const BLUE: u32 = 0x00_00ff;
const YELLOW: u32 = 0xff_ff00;
const CYAN: u32 = 0x00_ffff;

const AREAS: [[i16; 2]; 5] = [[-20, 20], [-60, 60], [-100, 100], [-150, 150], [-200, 200]];

fn timing_vis() -> TimingVisualizerDef {
    TimingVisualizerDef {
        judge_width: 150,
        width: 301,
        line_width: 1,
        line: Rgba8::rgb(CYAN, 0x80),
        center: Rgba8::rgb(0xff_ffff, 0xff),
        bands: [
            Rgba8::rgb(RED, 0xff),
            Rgba8::rgb(GREEN, 0xff),
            Rgba8::rgb(BLUE, 0xff),
            Rgba8::rgb(YELLOW, 0xff),
            Rgba8::rgb(0, 0),
        ],
        decay: false,
        solid: SOLID,
    }
}

fn areas_score() -> PlayScore<'static> {
    PlayScore {
        areas: Some(AREAS),
        ..PlayScore::NONE
    }
}

fn gridded(c: [f32; 3]) -> [f32; 3] {
    c.map(|v| v * 0.75)
}

fn line_over(line: [f32; 3], a: f32, under: [f32; 3]) -> [f32; 3] {
    std::array::from_fn(|i| line[i] * a + under[i] * (1.0 - a))
}

#[test]
fn the_timing_visualizer_bands_and_lines() {
    let chart = ChartBuilder::new(150_000).build().unwrap();
    let score = areas_score();
    let s = |rgb: [i32; 3], alpha| {
        skin(
            vec![el_with(
                Source::TimingVisualizer(0),
                [0, 200, 301, 20],
                alpha,
                rgb,
                0,
            )],
            PlayDefs {
                timing_visualizers: vec![timing_vis()],
                ..PlayDefs::default()
            },
        )
    };
    let mut fx = Fx::new(s([255; 3], 255), &chart, &ctx(score));
    fx.frame(0);
    let y = 210.0;
    fx.is(150.5, y, gridded(rgb(0xff_ffff)));
    fx.is(155.5, y, rgb(RED));
    fx.is(160.5, y, gridded(rgb(RED)));
    fx.is(131.5, y, rgb(RED));
    fx.is(125.5, y, rgb(GREEN));
    fx.is(51.5, y, rgb(BLUE));
    fx.is(1.5, y, rgb(YELLOW));
    fx.is(0.5, y, gridded(rgb(YELLOW)));
    let band_quads = fx.h.batch.quads().len();
    fx.h.record(5);
    fx.h.record(5);
    fx.frame(10);
    assert_eq!(fx.h.batch.quads().len(), band_quads + 2);
    let a = 128.0 / 255.0;
    let older = line_over(rgb(CYAN), a / 100.0 * 99.0, rgb(RED));
    fx.is(155.5, y, line_over(rgb(CYAN), a / 100.0 * 100.0, older));
    let mut order = Fx::new(s([255; 3], 255), &chart, &ctx(score));
    order.h.record(5);
    order.h.record(10);
    order.frame(0);
    let lines: Vec<(f32, f32)> = order.h.batch.quads()[band_quads..]
        .iter()
        .map(|q| (q.rect[0], q.color[3]))
        .collect();
    assert_eq!(lines.len(), 2);
    assert_eq!(lines[0].0, 155.0);
    assert!((lines[0].1 - 128.0 / 255.0 / 100.0 * 99.0).abs() < 1e-6);
    assert_eq!(lines[1].0, 160.0);
    assert!((lines[1].1 - 128.0 / 255.0).abs() < 1e-6);
    fx.h.record(151);
    fx.frame(20);
    assert_eq!(fx.h.batch.quads().len(), band_quads + 2);

    let mut fx = Fx::new(s([255, 0, 255], 255), &chart, &ctx(score));
    fx.h.record(5);
    fx.frame(0);
    fx.is(150.5, 205.0, gridded(rgb(0xff_00ff)));
    fx.is(155.5, y, line_over(rgb(CYAN), a, rgb(RED)));
    let mut fx = Fx::new(s([255; 3], 0), &chart, &ctx(score));
    fx.h.record(5);
    fx.frame(0);
    fx.is(155.5, y, line_over(rgb(CYAN), a, [BACKDROP; 3]));
    fx.empty(150.5, y);
}

#[test]
fn the_timing_band_turns_about_its_pivot_and_the_lines_do_not() {
    let chart = ChartBuilder::new(150_000).build().unwrap();
    let s = skin(
        vec![el_with(
            Source::TimingVisualizer(0),
            [400, 200, 301, 20],
            255,
            [255; 3],
            90,
        )],
        PlayDefs {
            timing_visualizers: vec![timing_vis()],
            ..PlayDefs::default()
        },
    );
    let mut fx = Fx::new(s, &chart, &ctx(areas_score()));
    fx.h.record(5);
    fx.frame(0);
    fx.is(390.0, 355.5, rgb(RED));
    fx.is(
        555.5,
        210.0,
        line_over(rgb(CYAN), 128.0 / 255.0, [BACKDROP; 3]),
    );
}

fn hit_error(f: impl FnOnce(&mut HitErrorDef)) -> HitErrorDef {
    let mut d = HitErrorDef {
        width: 201,
        judge_width: 100,
        line_width: 1,
        window: 10,
        lines: true,
        band_colors: false,
        ema_mode: EmaMode::Off,
        alpha: 0.5,
        line: Rgba8::rgb(RED, 0xff),
        center: Rgba8::rgb(0, 0),
        ema: Rgba8::rgb(GREEN, 0xff),
        bands: [Rgba8::rgb(0, 0); 5],
        decay: false,
        solid: SOLID,
    };
    f(&mut d);
    d
}

fn hit_fx(defs: Vec<HitErrorDef>, rects: &[[i32; 4]], alpha: i32, angle: i32) -> Fx {
    let chart = ChartBuilder::new(150_000).build().unwrap();
    let elements = (0..defs.len())
        .zip(rects)
        .map(|(i, &r)| {
            el_with(
                Source::HitErrorVisualizer(u32::try_from(i).unwrap()),
                r,
                alpha,
                [255; 3],
                angle,
            )
        })
        .collect();
    let s = skin(
        elements,
        PlayDefs {
            hit_errors: defs,
            ..PlayDefs::default()
        },
    );
    Fx::new(s, &chart, &ctx(areas_score()))
}

#[test]
fn overlapping_hit_lines_compose_under_the_destination() {
    let mut fx = hit_fx(vec![hit_error(|_| {})], &[[0, 300, 201, 20]], 128, 0);
    fx.h.record(5);
    fx.h.record(5);
    fx.frame(0);
    near(
        fx.px(95.5, 305.0).0,
        over_backdrop(rgb(RED), 128.0 / 255.0),
        1.0,
    );
}

#[test]
fn translucent_hit_lines_compose_older_over_newer() {
    let mut fx = hit_fx(
        vec![hit_error(|d| {
            d.width = 101;
            d.judge_width = 50;
            d.band_colors = true;
            d.bands = [
                Rgba8::rgb(RED, 0x80),
                Rgba8::rgb(RED, 0x80),
                Rgba8::rgb(BLUE, 0x80),
                Rgba8::rgb(YELLOW, 0x80),
                Rgba8::rgb(0, 0),
            ];
        })],
        &[[0, 300, 101, 20]],
        255,
        0,
    );
    fx.h.record(90);
    fx.h.record(140);
    fx.frame(0);
    let a = 128.0 / 255.0;
    let both = a + a * (1.0 - a);
    let c = std::array::from_fn(|i| (rgb(BLUE)[i] * a + rgb(YELLOW)[i] * a * (1.0 - a)) / both);
    near(fx.px(0.5, 305.0).0, line_over(c, both, [BACKDROP; 3]), 1.5);
}

#[test]
fn hit_lines_fade_and_shorten_with_age() {
    let mut fx = hit_fx(
        vec![hit_error(|d| d.decay = true)],
        &[[0, 300, 201, 20]],
        255,
        0,
    );
    for v in (-50..-40).rev() {
        fx.h.record(v);
    }
    fx.frame(0);
    fx.is(141.5, 310.0, line_over(rgb(RED), 0.2, [BACKDROP; 3]));
    fx.empty(141.5, 308.5);
    fx.is(150.5, 300.5, rgb(RED));
}

#[test]
fn hit_line_places_truncate_toward_zero() {
    let mut fx = hit_fx(
        vec![hit_error(|d| d.width = 200)],
        &[[0, 300, 200, 20]],
        255,
        0,
    );
    fx.h.record(3);
    fx.h.record(-3);
    fx.frame(0);
    fx.is(97.5, 305.0, rgb(RED));
    fx.empty(96.5, 305.0);
    fx.is(101.5, 305.0, rgb(RED));
}

#[test]
fn the_average_draws_its_line_and_triangle() {
    for mode in [EmaMode::Line, EmaMode::Triangle, EmaMode::Both] {
        let mut fx = hit_fx(
            vec![hit_error(|d| {
                d.lines = false;
                d.ema_mode = mode;
            })],
            &[[0, 300, 201, 20]],
            255,
            0,
        );
        fx.h.record(40);
        fx.frame(0);
        let line = matches!(mode, EmaMode::Line | EmaMode::Both);
        let triangle = matches!(mode, EmaMode::Triangle | EmaMode::Both);
        let lit = |fx: &Fx, x: f32, y: f32, on: bool| {
            if on {
                fx.is(x, y, rgb(GREEN));
            } else {
                fx.empty(x, y);
            }
        };
        lit(&fx, 80.5, 315.0, line);
        lit(&fx, 80.5, 306.5, line || triangle);
        lit(&fx, 79.5, 303.5, triangle);
        lit(&fx, 79.5, 304.5, false);
        lit(&fx, 78.5, 300.5, triangle);
        lit(&fx, 77.5, 300.5, false);
    }
}

#[test]
fn the_hit_error_pixmap_turns_under_the_destination() {
    let mut fx = hit_fx(vec![hit_error(|_| {})], &[[400, 300, 201, 20]], 255, 90);
    fx.h.record(5);
    fx.frame(0);
    fx.is(394.5, 395.5, rgb(RED));
    fx.empty(495.5, 305.0);
}

fn reference_ema(alpha: f32, values: impl IntoIterator<Item = i32>) -> i64 {
    let mut ema = 0.0_f64;
    for v in values {
        if -150 < v && v < 150 {
            ema += f64::from(alpha) * (f64::from(v) - ema);
        }
    }
    (ema * 2_001.0 / 2_001.0).trunc() as i64
}

fn ema_only(alpha: f32) -> HitErrorDef {
    hit_error(|d| {
        d.width = 2_001;
        d.judge_width = 1_000;
        d.lines = false;
        d.ema_mode = EmaMode::Line;
        d.alpha = alpha;
    })
}

fn shown_ema(fx: &Fx, k: usize) -> i64 {
    let q = fx.h.batch.quads()[k];
    1_000 - q.rect[0] as i64
}

#[test]
fn each_average_consumes_the_ring_once() {
    let values: Vec<i32> = (0..60)
        .map(|k| (k * 37 % 200) - 100)
        .filter(|&v| v != 0)
        .collect();
    let rects = [[0, 300, 2_001, 20], [0, 400, 2_001, 20]];
    let two = || hit_fx(vec![ema_only(0.5), ema_only(0.25)], &rects, 255, 0);
    let mut fx = two();
    fx.frame(0);
    assert_eq!((shown_ema(&fx, 0), shown_ema(&fx, 1)), (0, 0));
    for (i, &v) in values.iter().enumerate() {
        fx.h.record(v);
        fx.frame(i64::try_from(i).unwrap());
    }
    let want = [
        reference_ema(0.5, values.clone()),
        reference_ema(0.25, values.clone()),
    ];
    assert_eq!([shown_ema(&fx, 0), shown_ema(&fx, 1)], want);
    assert_ne!(want[0], want[1]);
    let mut batch = two();
    for &v in &values {
        batch.h.record(v);
    }
    batch.frame(0);
    assert_eq!([shown_ema(&batch, 0), shown_ema(&batch, 1)], want);
    let more: Vec<i32> = (0..100).map(|k| 90 - (k * 13 % 180)).collect();
    for &v in &more {
        fx.h.record(v);
    }
    fx.frame(100);
    let all = values.iter().chain(&more).copied();
    assert_eq!(shown_ema(&fx, 0), reference_ema(0.5, all));
    let many: Vec<i32> = (0..130).map(|k| (k * 29 % 260) - 130).collect();
    let mut fresh = two();
    for &v in &many {
        fresh.h.record(v);
    }
    fresh.frame(0);
    assert_eq!(
        shown_ema(&fresh, 0),
        reference_ema(0.5, many[30..].iter().copied())
    );
}

#[test]
fn the_average_moves_by_steps_below_one_ms() {
    let mut fx = hit_fx(vec![ema_only(0.1)], &[[0, 300, 2_001, 20]], 255, 0);
    for (n, want) in [(5, 2), (1, 2), (4, 3)] {
        for _ in 0..n {
            fx.h.record(5);
        }
        fx.frame(0);
        assert_eq!(shown_ema(&fx, 0), want);
    }
    let mut late = hit_fx(vec![ema_only(0.1)], &[[0, 300, 2_001, 20]], 255, 0);
    for _ in 0..10 {
        late.h.record(-5);
    }
    late.frame(0);
    assert_eq!(shown_ema(&late, 0), -3);
}

#[test]
fn extreme_weights_stay_finite() {
    for (alpha, values, want) in [(1e20_f32, vec![1, -2], -1_000), (-0.5, vec![40], -20)] {
        let mut fx = hit_fx(vec![ema_only(alpha)], &[[0, 300, 2_001, 20]], 255, 0);
        for v in values {
            fx.h.record(v);
            fx.frame(0);
        }
        assert_eq!(shown_ema(&fx, 0), want, "{alpha}");
    }
}

fn judged_chart() -> Chart {
    let mut b = ChartBuilder::new(150_000)
        .tap(lane(1), TimeUs(1_200 * MS))
        .tap(lane(2), TimeUs(1_500 * MS))
        .tap(lane(3), TimeUs(1_800 * MS));
    for i in 0..23_i64 {
        b = b.tap(
            lane(1 + u8::try_from(i % 7).unwrap()),
            TimeUs((2_000 + 40 * i) * MS),
        );
    }
    let mut chart = b
        .long(lane(4), TimeUs(3_200 * MS), TimeUs(3_800 * MS))
        .tap(lane(5), TimeUs(3_500 * MS))
        .mine(lane(6), TimeUs(3_400 * MS), 3)
        .build()
        .unwrap();
    chart.meta.length = ChartSummary::of(&chart).length;
    chart
}

fn judgment_graph(kind: JudgeGraphKind, reverse: bool, delay_ms: i64) -> JudgeGraphDef {
    JudgeGraphDef {
        kind,
        delay: TimeUs(delay_ms * MS),
        reverse,
        back: false,
        chips: SOLID,
        solid: SOLID,
        fit: skin_model::GraphFit::Stretch,
    }
}

fn bins(set: &[(usize, [u32; 9])]) -> Vec<[u32; 9]> {
    let mut v = vec![[0; 9]; 512];
    for &(i, b) in set {
        v[i] = b;
    }
    v
}

fn at_2300() -> Vec<[u32; 9]> {
    bins(&[
        (1, [1, 1, 0, 0, 0, 0, 0, 0, 1]),
        (2, [0, 0, 0, 1, 0, 0, 1, 0, 2]),
    ])
}

fn at_end() -> Vec<[u32; 9]> {
    bins(&[
        (1, [1, 1, 0, 0, 0, 0, 0, 0, 1]),
        (2, [0, 0, 0, 1, 0, 0, 1, 0, 21]),
        (3, [0, 1, 0, 0, 0, 0, 0, 0, 1]),
    ])
}

fn judged_fx(chart: &Chart, profile: &ChartProfile, def: JudgeGraphDef) -> Fx {
    let s = skin(
        vec![el(Source::JudgeGraph(0), [0, 0, 240, 100])],
        PlayDefs {
            judge_graphs: vec![def],
            ..PlayDefs::default()
        },
    );
    let score = PlayScore {
        profile: Some(profile),
        ..PlayScore::NONE
    };
    Fx::new(s, chart, &ready(score))
}

fn cell30(k: f32) -> f32 {
    100.0 - (k + 0.5) * 100.0 / 30.0
}

#[test]
fn a_judgment_graph_stacks_the_views_judgments_over_its_notes() {
    let chart = judged_chart();
    let profile = ChartProfile::of(&chart, &[]);
    let grey = rgb(0x55_5555);
    let (pg, gr, gd, bd, pr) = (
        rgb(0x00_88ff),
        rgb(0x00_ff88),
        rgb(0xff_ff00),
        rgb(0xff_8800),
        rgb(0xff_0000),
    );
    let judgment = |reverse| judgment_graph(JudgeGraphKind::Judgment, reverse, 0);
    let mut fx = judged_fx(&chart, &profile, judgment(false));
    fx.h.judgments = Some(at_2300());
    fx.frame(2_300);
    let x = 128.0;
    fx.is(x, cell30(0.0), grey);
    fx.is(x, cell30(18.0), grey);
    fx.is(x, cell30(19.0), gd);
    fx.is(x, cell30(20.0), bd);
    fx.is(x, cell30(21.0), pr);
    fx.is(x, cell30(22.0), pr);
    fx.is(90.0, cell30(0.0), pg);
    fx.is(90.0, cell30(1.0), gr);
    fx.is(90.0, cell30(2.0), pr);
    fx.is(210.0, cell30(1.0), grey);
    fx.empty(210.0, cell30(2.0));

    fx.h.judgments = Some(at_end());
    fx.frame(4_000);
    fx.is(x, cell30(0.0), gd);
    fx.is(x, cell30(1.0), bd);
    fx.is(x, cell30(2.0), pr);
    fx.is(x, cell30(22.0), pr);
    fx.empty(x, cell30(23.0));
    fx.is(210.0, cell30(0.0), gr);
    fx.is(210.0, cell30(1.0), pr);

    let mut fx = judged_fx(&chart, &profile, judgment(true));
    fx.h.judgments = Some(at_2300());
    fx.frame(2_300);
    fx.is(x, cell30(0.0), pr);
    fx.is(x, cell30(1.0), pr);
    fx.is(x, cell30(2.0), bd);
    fx.is(x, cell30(3.0), gd);
    fx.is(x, cell30(4.0), grey);
    fx.is(x, cell30(22.0), grey);

    let early_late = judgment_graph(JudgeGraphKind::EarlyLate, false, 0);
    let mut fx = judged_fx(&chart, &profile, early_late);
    fx.h.judgments = Some(at_end());
    fx.frame(4_000);
    fx.is(x, cell30(0.0), rgb(0x00_4488));
    fx.is(x, cell30(1.0), rgb(0xcc_6600));
    fx.is(x, cell30(2.0), rgb(0x44_2200));
    fx.is(x, cell30(22.0), rgb(0x44_2200));
    fx.is(210.0, cell30(0.0), rgb(0x00_88ff));
}

// Source: SF-022
#[test]
fn the_judgment_graphs_span_one_second_less_than_the_notes_graph() {
    let mut whole = ChartBuilder::new(150_000)
        .tap(lane(1), TimeUs(1_000 * MS))
        .tap(lane(2), TimeUs(4_000 * MS))
        .build()
        .unwrap();
    whole.meta.length = ChartSummary::of(&whole).length;
    assert_eq!(whole.meta.length, TimeUs(4_000 * MS));
    let white = rgb(0xff_ffff);
    for (chart, now, notes, judgments) in [
        (judged_chart(), 2_000, [120.0, 156.0], [150.0, 195.0]),
        (whole, 3_000, [150.0, 180.0], [180.0, 216.0]),
    ] {
        let profile = ChartProfile::of(&chart, &[]);
        for kind in [
            JudgeGraphKind::Notes,
            JudgeGraphKind::Judgment,
            JudgeGraphKind::EarlyLate,
        ] {
            let s = skin(
                vec![el(Source::JudgeGraph(0), [0, 0, 300, 100])],
                PlayDefs {
                    judge_graphs: vec![judgment_graph(kind, false, 0)],
                    ..PlayDefs::default()
                },
            );
            let score = PlayScore {
                profile: Some(&profile),
                ..PlayScore::NONE
            };
            let mut fx = Fx::new(s, &chart, &ready(score));
            fx.h.judgments = Some(bins(&[]));
            fx.frame(now);
            let [left, right] = if kind == JudgeGraphKind::Notes {
                notes
            } else {
                judgments
            };
            let y = 5.0;
            fx.empty(left - 2.0, y);
            fx.is(left + 2.0, y, white);
            fx.is(right - 2.0, y, white);
            fx.empty(right + 2.0, y);
        }
        if now == 3_000 {
            let s = skin(
                vec![el(Source::JudgeGraph(0), [0, 0, 300, 100])],
                PlayDefs {
                    judge_graphs: vec![judgment_graph(JudgeGraphKind::Judgment, false, 0)],
                    ..PlayDefs::default()
                },
            );
            let score = PlayScore {
                profile: Some(&profile),
                ..PlayScore::NONE
            };
            let mut fx = Fx::new(s, &chart, &ready(score));
            fx.h.judgments = Some(bins(&[]));
            fx.frame(-500);
            fx.is(270.0, 97.5, rgb(0x55_5555));
            fx.is(90.0, 97.5, rgb(0x55_5555));
            fx.empty(150.0, 97.5);
        }
    }
}

#[test]
fn unavailable_bins_draw_nothing_and_empty_ones_every_note_grey() {
    let chart = judged_chart();
    let profile = ChartProfile::of(&chart, &[]);
    let def = JudgeGraphDef {
        back: true,
        ..judgment_graph(JudgeGraphKind::Judgment, false, 250)
    };
    let mut fx = judged_fx(&chart, &profile, def);
    fx.h.screen_from = -1_000 * MS;
    fx.h.judgments = None;
    fx.frame(-700);
    for x in [30.0, 90.0, 150.0, 210.0] {
        fx.empty(x, cell30(0.0));
        fx.empty(x, 5.0);
    }
    fx.h.judgments = Some(bins(&[]));
    fx.frame(-900);
    fx.is(90.0, cell30(2.0), rgb(0x55_5555));
    assert_ne!(fx.px(150.0, cell30(0.0)).0, rgb(0x55_5555));
    fx.frame(-700);
    fx.is(150.0, cell30(22.0), rgb(0x55_5555));
    fx.is(210.0, cell30(1.0), rgb(0x55_5555));
    assert!(fx.px(30.0, cell30(0.0)).1 > 0);
}

#[test]
fn the_judgment_graphs_draw_the_cursors() {
    let chart = judged_chart();
    let profile = ChartProfile::of(&chart, &[]);
    let white = rgb(0xff_ffff);
    for kind in [JudgeGraphKind::Judgment, JudgeGraphKind::EarlyLate] {
        let mut fx = judged_fx(&chart, &profile, judgment_graph(kind, false, 0));
        fx.h.judgments = Some(at_2300());
        fx.frame(-500);
        fx.empty(150.0, 5.0);
        fx.frame(2_300);
        fx.is(140.0, 5.0, white);
        fx.is(172.0, 5.0, white);
        fx.empty(136.0, 5.0);
        fx.empty(176.0, 5.0);
    }
    let section = Section {
        start: TimeUs(2_000 * MS),
        end: TimeUs(3_000 * MS),
        lead_in: TimeUs(1_000 * MS),
        initial_gauges: GAUGES.iter().map(|g| g.start).collect(),
    };
    let s = skin(
        vec![el(Source::JudgeGraph(0), [0, 0, 240, 100])],
        PlayDefs {
            judge_graphs: vec![judgment_graph(JudgeGraphKind::Judgment, false, 0)],
            ..PlayDefs::default()
        },
    );
    let practice = PlayContext {
        attempt: Attempt::Section(&section),
        score: PlayScore {
            profile: Some(&profile),
            ..PlayScore::NONE
        },
        ..full(1_000)
    };
    let mut fx = Fx::new(s, &chart, &practice);
    fx.h.judgments = Some(bins(&[]));
    fx.frame(1_500);
    fx.is(130.0, 5.0, rgb(0x80_ff80));
    fx.is(200.0, 5.0, rgb(0xff_8080));
    fx.is(70.0, cell30(2.0), rgb(0x55_5555));
    fx.is(170.0, cell30(22.0), rgb(0x55_5555));
    fx.h.judgments = Some(bins(&[(2, [0, 0, 0, 0, 0, 0, 0, 0, 23])]));
    fx.frame(3_100);
    fx.is(170.0, cell30(0.0), rgb(0xff_0000));
    fx.is(70.0, cell30(0.0), rgb(0x55_5555));
}

#[test]
fn each_practice_round_draws_its_own_judgments_at_its_speed() {
    let chart = judged_chart();
    let profile = ChartProfile::of(&chart, &[]);
    let section = Section {
        start: TimeUs(1_400 * MS),
        end: TimeUs(2_000 * MS),
        lead_in: TimeUs(1_000 * MS),
        initial_gauges: GAUGES.iter().map(|g| g.start).collect(),
    };
    let practice = PlayContext {
        attempt: Attempt::Section(&section),
        score: PlayScore {
            profile: Some(&profile),
            speed: Speed::from_twentieths(30).unwrap(),
            ..PlayScore::NONE
        },
        ..full(1_000)
    };
    let round = || {
        let s = skin(
            vec![el(Source::JudgeGraph(0), [0, 0, 240, 100])],
            PlayDefs {
                judge_graphs: vec![judgment_graph(JudgeGraphKind::Judgment, false, 0)],
                ..PlayDefs::default()
            },
        );
        Fx::new(s, &chart, &practice)
    };
    let (grey, pg, gr, pr) = (
        rgb(0x55_5555),
        rgb(0x00_88ff),
        rgb(0x00_ff88),
        rgb(0xff_0000),
    );
    let white = rgb(0xff_ffff);
    let x = 123.0;
    let mut one = round();
    one.h.judgments = Some(bins(&[(2, [10, 3, 0, 0, 0, 0, 0, 0, 0])]));
    one.frame(1_800);
    one.is(x, cell30(9.0), grey);
    one.is(x, cell30(10.0), pg);
    one.is(x, cell30(19.0), pg);
    one.is(x, cell30(20.0), gr);
    one.is(x, cell30(22.0), gr);
    one.is(90.0, cell30(2.0), grey);
    one.is(190.0, 5.0, white);
    one.empty(110.0, 5.0);
    one.is(130.0, 5.0, rgb(0x80_ff80));
    one.is(214.0, 5.0, rgb(0xff_8080));

    let mut two = round();
    two.h.judgments = Some(bins(&[]));
    two.frame(-500);
    for k in [0.0, 10.0, 20.0, 22.0] {
        two.is(x, cell30(k), grey);
    }
    two.empty(x, cell30(23.0));
    two.h.judgments = Some(bins(&[(2, [0, 0, 0, 0, 0, 0, 0, 0, 5])]));
    two.frame(1_600);
    two.is(x, cell30(10.0), grey);
    two.is(x, cell30(17.0), grey);
    two.is(x, cell30(18.0), pr);
    two.is(x, cell30(22.0), pr);
    two.is(90.0, cell30(2.0), grey);
}

#[test]
fn a_widened_bin_holds_its_seconds_notes() {
    let mut chart = ChartBuilder::new(150_000)
        .tap(lane(1), TimeUs(510_000 * MS))
        .tap(lane(2), TimeUs(511_000 * MS))
        .build()
        .unwrap();
    chart.meta.length = ChartSummary::of(&chart).length;
    let profile = ChartProfile::of(&chart, &[]);
    assert_eq!(profile.bins().len(), 257);
    let s = skin(
        vec![el(Source::JudgeGraph(0), [0, 0, 1_280, 100])],
        PlayDefs {
            judge_graphs: vec![judgment_graph(JudgeGraphKind::Judgment, false, 0)],
            ..PlayDefs::default()
        },
    );
    let score = PlayScore {
        profile: Some(&profile),
        ..PlayScore::NONE
    };
    let mut fx = Fx::new(s, &chart, &ready(score));
    fx.h.judgments = Some(bins(&[(255, [1, 0, 0, 0, 0, 0, 0, 0, 0])]));
    fx.frame(-500);
    let x = 255.0 * 5.0 + 2.5;
    fx.is(x, 97.5, rgb(0x55_5555));
    fx.is(x, 92.5, rgb(0x00_88ff));
    fx.empty(x, 87.5);
}

/// C21, C37: with widened bins every column is `bin_seconds` wide, the
/// last one padded past the chart, so the cursors are placed on the axis
/// the columns represent, their count times their width (as the source
/// places a time at its second's column, `skin/SkinNoteDistributionGraph.java`
/// at `0.8.9`, lines 203-230 and 302). A tap at 513.5 s gives 515 seconds,
/// 2 s bins and 258 columns of 5 px: 516 s over 1 290 px, 2.5 px a second.
/// At 513.5 s the play cursor covers x 1 283.75 to 1 285.25, inside the
/// tap's column 256 (1 280 to 1 285), not 1 286.25 in the padding column
/// 257 as over the 515 seconds; the section's start at 506 s (green, 1 265
/// to 1 266.5) and end at 510 s (red, 1 275 to 1 276.5) likewise; on the
/// notes graph and, 1 285 px wide over their 514 s in 257 columns, both
/// judgment graphs.
#[test]
fn widened_columns_place_the_cursors_in_their_own_column() {
    let mut chart = ChartBuilder::new(150_000)
        .tap(lane(1), TimeUs(1_000 * MS))
        .tap(lane(1), TimeUs(513_500 * MS))
        .build()
        .unwrap();
    chart.meta.length = ChartSummary::of(&chart).length;
    let profile = ChartProfile::of(&chart, &[]);
    assert_eq!(
        (
            profile.seconds().len(),
            profile.bin_seconds(),
            profile.bins().len()
        ),
        (515, 2, 258)
    );
    let section = Section {
        start: TimeUs(506_000 * MS),
        end: TimeUs(510_000 * MS),
        lead_in: TimeUs(1_000 * MS),
        initial_gauges: GAUGES.iter().map(|g| g.start).collect(),
    };
    let practice = PlayContext {
        attempt: Attempt::Section(&section),
        score: PlayScore {
            profile: Some(&profile),
            ..PlayScore::NONE
        },
        ..full(1_000)
    };
    let (white, green, red) = (rgb(0xff_ffff), rgb(0x80_ff80), rgb(0xff_8080));
    for kind in [
        JudgeGraphKind::Notes,
        JudgeGraphKind::Judgment,
        JudgeGraphKind::EarlyLate,
    ] {
        let width = if kind == JudgeGraphKind::Notes {
            1_290
        } else {
            1_285
        };
        let s = skin(
            vec![el(Source::JudgeGraph(0), [0, 0, width, 100])],
            PlayDefs {
                judge_graphs: vec![judgment_graph(kind, false, 0)],
                ..PlayDefs::default()
            },
        );
        let mut fx = Fx::new(s, &chart, &practice);
        fx.h.judgments = Some(bins(&[]));
        fx.frame(513_500);
        let y = 5.0;
        fx.is(1_284.5, y, white);
        fx.empty(1_286.75, y);
        fx.is(1_265.75, y, green);
        fx.empty(1_268.0, y);
        fx.is(1_275.75, y, red);
        fx.empty(1_278.0, y);
        assert!(fx.px(1_281.0, 97.5).1 > 0, "{kind:?}");
        fx.empty(1_287.5, 97.5);
    }
}

#[test]
fn a_play_judgment_graph_is_charged_its_cursors() {
    let base = skin(Vec::new(), PlayDefs::default()).quad_capacity();
    let def = JudgeGraphDef {
        back: true,
        ..judgment_graph(JudgeGraphKind::EarlyLate, false, 0)
    };
    let defs = || PlayDefs {
        judge_graphs: vec![def],
        ..PlayDefs::default()
    };
    let one = skin(vec![el(Source::JudgeGraph(0), [0, 0, 300, 100])], defs());
    assert_eq!(one.quad_capacity() - base, 5_708);
    assert_eq!(def.play_quads(), 5_708);
    assert_eq!(def.quads(), 5_702);
    let six = Skin::new_play(
        SkinDef {
            fit: Fit::Fixed,
            regions: [RegionDef {
                anchor: Anchor::TopLeft,
                optional: false,
            }; Region::COUNT],
            whens: Vec::new(),
            sheet: sheet(),
            lanes: None,
            elements: (0..6)
                .map(|_| el(Source::JudgeGraph(0), [0, 0, 300, 100]))
                .collect(),
            widgets: skin_model::WidgetDefs::default(),
            bomb_up_to: None,
            close: None,
            loadend: None,
            present: None,
        },
        defs(),
    );
    assert!(
        matches!(
            six,
            Err(skin_model::LoadError::TooManyWidgetQuads { n: 34_248 })
        ),
        "{six:?}"
    );
}
