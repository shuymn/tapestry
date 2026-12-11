mod graph_support;
mod play_support;

use bms_model::{Chart, ChartBuilder, TimeUs};
use eval::{Section, Tally};
use rules::PerJudgment;
use skin_model::{
    Atlas, Attempt, ElementDef, Loading, LoadingField, LoadingScore, PLAY, PlayContext, PlayDefs,
    PlayScore, QuadBatch, RatioBarDef, RatioForm, RatioSource, ScoreBasis, ScoreRate, Skin, Source,
    TimerRef, Variant, field, loading_field, timer,
};

use play_support::{GAUGES, Harness, MS, bool_program, def, full, lane, white_sheet};

const LONG: f32 = 168.0;

fn bar(rate: ScoreRate, vertical: bool) -> RatioBarDef {
    RatioBarDef {
        image: 0,
        form: RatioForm::Bar { vertical },
        source: RatioSource::Score(rate),
    }
}

fn bar_rect(i: usize, vertical: bool) -> [i32; 4] {
    let at = 30 * i32::try_from(i).unwrap();
    if vertical {
        [400 + at, 100, 20, 168]
    } else {
        [100, 100 + at, 168, 20]
    }
}

fn screen(source: Source, r: [i32; 4]) -> ElementDef {
    graph_support::source_element(source, r, 255, timer::SCREEN)
}

fn skin() -> Skin {
    let mut elements = Vec::new();
    let mut bars = Vec::new();
    for vertical in [false, true] {
        for (i, rate) in ScoreRate::ALL.into_iter().enumerate() {
            let n = u32::try_from(bars.len()).unwrap();
            bars.push(bar(rate, vertical));
            elements.push(screen(Source::RatioBar(n), bar_rect(i, vertical)));
        }
    }
    elements.push(ElementDef {
        visible: Some(bool_program("best.valid")),
        ..screen(Source::Image(0), [700, 100, 10, 10])
    });
    for (w, x) in [(0, 720), (1, 740)] {
        elements.push(ElementDef {
            timer: TimerRef::When(w),
            ..screen(Source::Image(0), [x, 100, 10, 10])
        });
    }
    let whens = vec![bool_program("best.reached"), bool_program("target.reached")];
    Skin::new_play(
        def(whens, white_sheet(), elements),
        PlayDefs {
            ratio_bars: bars,
            ..PlayDefs::default()
        },
    )
    .unwrap()
}

fn chart(n: usize, random: bool) -> Chart {
    let mut b = ChartBuilder::new(150_000);
    for i in 0..n {
        let at = 1_000 + 100 * i64::try_from(i).unwrap();
        b = b.tap(lane(1), TimeUs(at * MS));
    }
    let mut chart = b.build().unwrap();
    if random {
        chart.identity.random_results = vec![1];
    }
    chart
}

fn ctx(basis: ScoreBasis) -> PlayContext<'static> {
    PlayContext {
        score: PlayScore {
            basis,
            ..PlayScore::NONE
        },
        ..full(0)
    }
}

fn paced_ctx(basis: ScoreBasis, pace: &'static [u32]) -> PlayContext<'static> {
    PlayContext {
        score: PlayScore {
            basis,
            pace: Some(pace),
            ..PlayScore::NONE
        },
        ..full(0)
    }
}

const PACE: [u32; 8] = [0, 2, 4, 6, 8, 9, 11, 11];

const KNOWN: ScoreBasis = ScoreBasis {
    best: 11,
    best_known: true,
    target: 13,
    seeded: false,
};

const SEEDED: ScoreBasis = ScoreBasis {
    seeded: true,
    ..KNOWN
};

fn tally(perfect: u32, great: u32, poor: u32, empty_poor: u32) -> Tally {
    Tally {
        counts: PerJudgment {
            perfect,
            great,
            good: 0,
            bad: 0,
            poor,
        },
        ex_score: 2 * perfect + great,
        empty_poor,
        ..play_support::tally(0)
    }
}

struct Fx {
    h: Harness,
    atlas: Atlas,
}

impl Fx {
    fn new(chart: &Chart, ctx: &PlayContext<'_>) -> Self {
        let skin = skin();
        let atlas = skin
            .sheet()
            .atlas(Variant::Lo, graph_support::LIMITS, &|| false)
            .unwrap();
        let uvs = atlas.uvs().clone();
        let mut h = Harness::new(skin, chart, ctx);
        h.uvs = uvs;
        Self { h, atlas }
    }

    fn frame(&mut self, ms: i64, t: Tally) {
        self.h.tally = t;
        self.h.frame(ms, &[]);
    }

    fn field(&self, slot: u16) -> i32 {
        self.h.field(slot)
    }

    fn lit(&self, x: f32, y: f32) -> bool {
        let (rgb, covered) =
            graph_support::composite(self.h.batch.quads(), &self.atlas, x, y, None);
        if covered == 0 {
            return false;
        }
        graph_support::near(rgb, [255.0; 3], 0.5);
        true
    }

    #[track_caller]
    fn bar(&self, i: usize, ratio: Option<(u32, u32)>) {
        let [hx, hy, ..] = bar_rect(i, false).map(|v| v as f32);
        let [vx, vy, ..] = bar_rect(i, true).map(|v| v as f32);
        let Some((n, d)) = ratio else {
            assert!(!self.lit(hx + 0.5, hy + 10.0), "bar {i} drawn");
            assert!(!self.lit(vx + 10.0, vy + LONG - 0.5), "bar {i} drawn");
            return;
        };
        let len = LONG * n.min(d) as f32 / d as f32;
        if n > 0 {
            assert!(
                self.lit(hx + len - 0.5, hy + 10.0),
                "bar {i}: {n}/{d} short"
            );
            assert!(
                self.lit(vx + 10.0, vy + LONG - len + 0.5),
                "bar {i}: {n}/{d} short (vertical)"
            );
        }
        if n < d {
            assert!(
                !self.lit(hx + len + 0.5, hy + 10.0),
                "bar {i}: {n}/{d} long"
            );
            assert!(
                !self.lit(vx + 10.0, vy + LONG - len - 0.5),
                "bar {i}: {n}/{d} long (vertical)"
            );
        }
        if n > 0 && n < d {
            assert!(
                !self.lit(hx + LONG - 0.5, hy + 10.0),
                "bar {i} from the right"
            );
            assert!(!self.lit(vx + 10.0, vy + 0.5), "bar {i} from the top");
        }
    }

    fn figures(&self) -> Figures {
        figures(&|slot| self.field(slot))
    }
}

fn figures(field: &dyn Fn(u16) -> i32) -> Figures {
    let on = |base: u16| -> Vec<usize> {
        (0..8)
            .filter(|&k| field(base + k) != 0)
            .map(usize::from)
            .collect()
    };
    Figures {
        best: field(field::BEST_EX),
        target: field(field::TARGET_EX),
        best_diff: field(field::BEST_DIFF),
        target_diff: field(field::TARGET_DIFF),
        best_bp: field(field::BEST_RATE_BP),
        target_bp: field(field::TARGET_RATE_BP),
        valid: field(field::BEST_VALID) != 0,
        best_ppm: field(field::BEST_RATE_PPM),
        best_reached: field(field::BEST_REACHED) != 0,
        target_reached: field(field::TARGET_REACHED) != 0,
        current: on(field::RANK_CURRENT),
        whole: on(field::RANK_WHOLE),
    }
}

#[derive(Debug, PartialEq, Eq)]
struct Figures {
    best: i32,
    target: i32,
    best_diff: i32,
    target_diff: i32,
    best_bp: i32,
    target_bp: i32,
    valid: bool,
    best_ppm: i32,
    best_reached: bool,
    target_reached: bool,
    current: Vec<usize>,
    whole: Vec<usize>,
}

const fn before() -> Figures {
    Figures {
        best: 11,
        target: 13,
        best_diff: 0,
        target_diff: 0,
        best_bp: 7_857,
        target_bp: 9_285,
        valid: true,
        best_ppm: 785_714,
        best_reached: false,
        target_reached: false,
        current: Vec::new(),
        whole: Vec::new(),
    }
}

#[test]
fn the_figures_follow_the_best_and_the_target() {
    let mut fx = Fx::new(&chart(7, false), &ctx(KNOWN));
    fx.frame(0, tally(0, 0, 0, 0));
    assert_eq!(fx.figures(), before());
    fx.frame(1_300, tally(2, 1, 0, 0));
    assert_eq!(
        fx.figures(),
        Figures {
            best_diff: 1,
            target_diff: 0,
            current: vec![1],
            whole: vec![5, 6, 7],
            ..before()
        }
    );
    fx.frame(1_700, tally(5, 2, 0, 0));
    assert_eq!(
        fx.figures(),
        Figures {
            best_diff: 1,
            target_diff: -1,
            best_reached: true,
            current: vec![1],
            whole: vec![1, 2, 3, 4, 5, 6, 7],
            ..before()
        }
    );
    fx.frame(1_800, tally(3, 1, 3, 0));
    assert_eq!(fx.figures().best_diff, 7 - 11);
    assert_eq!(fx.figures().target_diff, 7 - 13);
}

#[test]
fn random_hides_the_comparisons_with_the_best() {
    let mut fx = Fx::new(&chart(7, true), &ctx(SEEDED));
    fx.frame(1_300, tally(2, 1, 0, 0));
    let f = fx.figures();
    assert!(!f.valid);
    assert_eq!(f.best_ppm, 0);
    assert_eq!((f.best, f.target, f.target_bp), (11, 13, 9_285));
    assert!(!fx.lit(705.0, 105.0));
    fx.bar(2, None);
    fx.bar(3, None);
    fx.bar(0, Some((5, 14)));
    fx.bar(4, Some((5, 14)));
    fx.bar(5, Some((13, 14)));
    let mut fx = Fx::new(&chart(7, true), &paced_ctx(SEEDED, &PACE));
    fx.frame(1_300, tally(2, 1, 0, 0));
    assert!(!fx.figures().valid);
    assert!(!fx.lit(705.0, 105.0));
    fx.bar(2, None);
    fx.bar(3, None);
    fx.bar(4, Some((5, 14)));
    let mut fx = Fx::new(&chart(7, true), &ctx(KNOWN));
    fx.frame(1_300, tally(2, 1, 0, 0));
    assert!(fx.figures().valid);
    assert!(fx.lit(705.0, 105.0));
    fx.bar(2, Some((4, 14)));
    fx.bar(3, Some((11, 14)));
}

#[test]
fn the_best_paces_by_its_play() {
    let mut fx = Fx::new(&chart(7, false), &paced_ctx(KNOWN, &PACE));
    fx.frame(0, tally(0, 0, 0, 0));
    assert_eq!(fx.figures(), before());
    fx.bar(2, Some((0, 14)));
    fx.frame(1_300, tally(2, 1, 0, 0));
    assert_eq!(
        fx.figures(),
        Figures {
            best_diff: -1,
            target_diff: 0,
            current: vec![1],
            whole: vec![5, 6, 7],
            ..before()
        }
    );
    fx.bar(2, Some((6, 14)));
    fx.bar(4, Some((5, 14)));
    fx.frame(1_500, tally(3, 2, 0, 0));
    assert_eq!(fx.figures().best_diff, -1);
    fx.bar(2, Some((9, 14)));
    fx.frame(1_700, tally(5, 2, 0, 0));
    assert_eq!(fx.figures().best_diff, 1);
    fx.bar(2, Some((11, 14)));
}

#[test]
fn a_series_not_of_this_attempt_paces_linearly() {
    const SHORT: [u32; 7] = [0, 2, 4, 6, 8, 9, 11];
    const OTHER_END: [u32; 8] = [0, 2, 4, 6, 8, 9, 10, 10];
    for pace in [&SHORT[..], &OTHER_END[..]] {
        let mut fx = Fx::new(&chart(7, false), &paced_ctx(KNOWN, pace));
        fx.frame(1_300, tally(2, 1, 0, 0));
        assert_eq!(fx.figures().best_diff, 1, "{pace:?}");
        fx.bar(2, Some((4, 14)));
    }
}

#[test]
fn an_unavailable_best_shows_as_the_empty_score() {
    for target in [14, 13] {
        let basis = ScoreBasis {
            best: 0,
            best_known: false,
            target,
            seeded: false,
        };
        let mut fx = Fx::new(&chart(7, false), &ctx(basis));
        fx.frame(1_300, tally(2, 1, 0, 0));
        let f = fx.figures();
        assert_eq!(
            (f.best, f.best_bp, f.best_ppm, f.best_diff, f.valid),
            (0, 0, 0, 5, true),
            "{target}"
        );
        assert!(fx.lit(705.0, 105.0));
        fx.bar(3, Some((0, 14)));
        fx.bar(2, Some((0, 14)));
    }
    let mut fx = Fx::new(&chart(0, false), &ctx(KNOWN));
    fx.frame(0, tally(0, 0, 0, 0));
    let f = fx.figures();
    assert_eq!((f.best_bp, f.target_bp, f.best_ppm), (0, 0, 0));
    assert_eq!((f.best_diff, f.target_diff), (0, 0));
    for i in 0..6 {
        fx.bar(i, Some((0, 1)));
    }
    fx.frame(900, tally(0, 0, 0, 1));
    assert!(fx.figures().current.is_empty());
    assert!(fx.figures().whole.is_empty());
}

#[test]
fn the_ranks_switch_at_their_edges() {
    let lows = [24, 21, 18, 15, 12, 9, 6, 0];
    let mut fx = Fx::new(&chart(27, false), &ctx(KNOWN));
    fx.frame(0, tally(0, 0, 0, 0));
    assert!(fx.figures().current.is_empty());
    assert!(fx.figures().whole.is_empty());
    for (k, &lo) in lows.iter().enumerate() {
        let t = tally(lo, 0, 27 - lo, 0);
        assert_eq!(t.ex_score, 2 * lo);
        fx.frame(2_000, t);
        assert_eq!(fx.figures().current, vec![k], "at {lo}/27");
        assert_eq!(fx.figures().whole, (k..8).collect::<Vec<_>>(), "at {lo}/27");
        if lo > 0 {
            let t = tally(lo - 1, 1, 27 - lo, 0);
            assert_eq!(t.ex_score, 2 * lo - 1);
            fx.frame(2_000, t);
            assert_eq!(fx.figures().current, vec![k + 1], "below {lo}/27");
            assert_eq!(
                fx.figures().whole,
                (k + 1..8).collect::<Vec<_>>(),
                "below {lo}/27"
            );
        }
    }
    let mut fx = Fx::new(&chart(7, false), &ctx(KNOWN));
    fx.frame(900, tally(0, 0, 0, 1));
    assert_eq!(fx.figures().current, vec![0]);
    assert_eq!(fx.figures().whole, vec![7]);
}

#[test]
fn the_pass_timers_start_where_the_score_reaches() {
    let basis = ScoreBasis {
        best: 0,
        best_known: true,
        target: 13,
        seeded: false,
    };
    let when = |fx: &Fx, w: u16| fx.h.start_ms(timer::BUILTIN + w);
    let mut fx = Fx::new(&chart(7, false), &ctx(basis));
    fx.frame(500, tally(0, 0, 0, 0));
    assert_eq!((when(&fx, 0), when(&fx, 1)), (None, None));
    fx.frame(900, tally(0, 0, 0, 1));
    assert_eq!((when(&fx, 0), when(&fx, 1)), (Some(900), None));
    assert!(fx.lit(725.0, 105.0));
    assert!(!fx.lit(745.0, 105.0));
    fx.frame(1_600, tally(6, 0, 0, 1));
    assert_eq!(when(&fx, 1), None);
    fx.frame(1_700, tally(6, 1, 0, 1));
    assert_eq!((when(&fx, 0), when(&fx, 1)), (Some(900), Some(1_700)));
    assert!(fx.lit(745.0, 105.0));
    let mut fx = Fx::new(&chart(7, false), &ctx(KNOWN));
    fx.frame(1_500, tally(5, 0, 0, 0));
    assert_eq!(when(&fx, 0), None);
    fx.frame(1_600, tally(5, 1, 0, 0));
    assert_eq!(when(&fx, 0), Some(1_600));
}

#[test]
fn the_bars_cut_to_the_exact_rates() {
    let mut fx = Fx::new(&chart(7, false), &ctx(KNOWN));
    fx.frame(0, tally(0, 0, 0, 0));
    let ready = [(0, 14), (0, 1), (0, 14), (11, 14), (0, 14), (13, 14)];
    for (i, r) in ready.into_iter().enumerate() {
        fx.bar(i, Some(r));
    }
    fx.frame(900, tally(0, 0, 0, 1));
    fx.bar(1, Some((1, 1)));
    fx.frame(1_300, tally(2, 1, 0, 0));
    let mid = [(5, 14), (5, 6), (4, 14), (11, 14), (5, 14), (13, 14)];
    for (i, r) in mid.into_iter().enumerate() {
        fx.bar(i, Some(r));
    }
    assert_eq!(fx.h.batch.quads().len(), 12 + 1);
}

#[test]
fn a_new_round_starts_its_projections_fresh() {
    let chart = chart(7, false);
    let section = Section {
        start: TimeUs(900 * MS),
        end: TimeUs(2_000 * MS),
        lead_in: TimeUs(500 * MS),
        initial_gauges: GAUGES.iter().map(|g| g.start).collect(),
    };
    let practice = PlayContext {
        attempt: Attempt::Section(&section),
        ..ctx(ScoreBasis::default())
    };
    let mut fx = Fx::new(&chart, &practice);
    fx.frame(1_300, tally(2, 1, 0, 0));
    assert_eq!(fx.figures().current, vec![1]);
    fx.bar(1, Some((5, 6)));
    let mut next = fx.h.skin.prepare(&chart, &practice).unwrap();
    std::mem::swap(&mut fx.h.play, &mut next);
    fx.frame(400, tally(0, 0, 0, 0));
    let fresh = Figures {
        best: 0,
        target: 0,
        best_bp: 0,
        target_bp: 0,
        best_ppm: 0,
        ..before()
    };
    assert_eq!(fx.figures(), fresh);
    for i in 0..6 {
        let r = if i == 1 { (0, 1) } else { (0, 14) };
        fx.bar(i, Some(r));
    }
}

const LOADING_KNOWN: LoadingScore = LoadingScore {
    best: 11,
    target: 13,
    targets: 7,
};

const MARKERS: [(&str, f32); 5] = [
    ("best.valid", 700.0),
    ("best.ex >= 0", 720.0),
    ("best.diff == 0", 740.0),
    ("rank.current.0 || !rank.whole.7", 760.0),
    (
        "combo == 0 && max_combo == 0 && ex_score == 0 && bp == 0 && point == 0 \
         && count.great == 0 && count.early.great == 0 && count.late.empty_poor == 0 \
         && rate.whole_bp == 0 && rate.current_bp == 10000",
        820.0,
    ),
];

fn loading_skin() -> Skin {
    let mut d = def(
        vec![bool_program("best.reached"), bool_program("target.reached")],
        white_sheet(),
        Vec::new(),
    );
    let mut bars = Vec::new();
    for vertical in [false, true] {
        for (i, rate) in ScoreRate::ALL.into_iter().enumerate() {
            let n = u32::try_from(bars.len()).unwrap();
            bars.push(bar(rate, vertical));
            d.elements
                .push(screen(Source::RatioBar(n), bar_rect(i, vertical)));
        }
    }
    for (src, x) in MARKERS {
        d.elements.push(ElementDef {
            visible: Some(bool_program(src)),
            ..screen(Source::Image(0), [x as i32, 300, 10, 10])
        });
    }
    for (w, x) in [(0, 780), (1, 800)] {
        d.elements.push(ElementDef {
            timer: TimerRef::When(w),
            ..screen(Source::Image(0), [x, 300, 10, 10])
        });
    }
    Skin::new_play(
        d,
        PlayDefs {
            ratio_bars: bars,
            ..PlayDefs::default()
        },
    )
    .unwrap()
}

struct LoadingFx {
    atlas: Atlas,
    loading: Loading,
    batch: QuadBatch,
}

impl LoadingFx {
    fn first(score: Option<LoadingScore>) -> Self {
        let skin = loading_skin();
        let atlas = skin
            .sheet()
            .atlas(Variant::Lo, graph_support::LIMITS, &|| false)
            .unwrap();
        let mut loading = skin.prepare_loading(skin_model::Side::Left);
        let mut batch = QuadBatch::with_capacity(skin.quad_capacity(), skin.run_capacity());
        let layout = skin_model::Layout::AUTHOR;
        let frame = skin_model::LoadingFrame {
            app: skin_model::AppReadouts::LAUNCH,
            display_offset: TimeUs(0),
            fix_hispeed: 0,
            readouts: skin_model::LoadingReadouts::UNAVAILABLE,
            difficulty: None,
            bga: None,
            length: None,
            remaining: None,
            score,
            autoplay: false,
            now: TimeUs(0),
            load: skin_model::LoadState {
                since: TimeUs(0),
                percent: 0,
            },
            target: [1_920, 1_080],
            layout: &layout,
            turntable: 0,
            lanes: play_support::VIEW,
            covers: play_support::readouts_for(play_support::VIEW).covers,
            gauge: None,
            play_level: None,
            lane_option: 0,
        };
        skin.build_loading(&mut loading, &frame, atlas.uvs(), &mut batch)
            .unwrap();
        Self {
            atlas,
            loading,
            batch,
        }
    }

    fn field(&self, slot: u16) -> i32 {
        self.loading.state().fields[usize::from(slot)]
    }

    fn lit(&self, x: f32, y: f32) -> bool {
        graph_support::composite(self.batch.quads(), &self.atlas, x, y, None).1 > 0
    }

    fn marker(&self, x: f32) -> bool {
        self.lit(x + 5.0, 305.0)
    }

    #[track_caller]
    fn bar(&self, i: usize, (n, d): (u32, u32)) {
        let [x, y, ..] = bar_rect(i, false).map(|v| v as f32);
        let len = LONG * n as f32 / d as f32;
        if n > 0 {
            assert!(self.lit(x + len - 0.5, y + 10.0), "bar {i}: {n}/{d} short");
        }
        assert!(!self.lit(x + len + 0.5, y + 10.0), "bar {i}: {n}/{d} long");
    }
}

#[test]
fn the_loading_frames_start_the_counts_where_ready_does() {
    let mut ready = Fx::new(&chart(7, false), &ctx(KNOWN));
    ready.frame(0, tally(0, 0, 0, 0));
    for score in [None, Some(LOADING_KNOWN)] {
        let l = LoadingFx::first(score);
        let mut compared = 0;
        for (slot, f) in (0..).zip(PLAY.fields) {
            if loading_field(slot) == Some(LoadingField::Before) {
                assert_eq!(l.field(slot), ready.field(slot), "{}: {score:?}", f.name);
                compared += 1;
            }
        }
        assert!(compared > 40, "{compared}");
        assert_eq!(l.field(field::RATE_CURRENT_BP), 10_000);
        assert!(l.marker(820.0), "{score:?}");
        assert!(l.marker(740.0) && l.marker(760.0), "{score:?}");
    }
}

#[test]
fn the_loading_frames_show_a_known_best_and_target_as_ready() {
    let mut ready = Fx::new(&chart(7, false), &ctx(KNOWN));
    ready.frame(0, tally(0, 0, 0, 0));
    let l = LoadingFx::first(Some(LOADING_KNOWN));
    let shown = figures(&|slot| l.field(slot));
    assert_eq!(shown, ready.figures());
    assert_eq!(shown, before());
    for (_, x) in MARKERS {
        assert!(l.marker(x), "marker at {x}");
    }
    assert!(!l.marker(780.0) && !l.marker(800.0));
    for (i, r) in ScoreRate::ALL.into_iter().enumerate() {
        let want = match r {
            ScoreRate::Best => (11, 14),
            ScoreRate::Target => (13, 14),
            ScoreRate::Judged => (0, 1),
            _ => (0, 14),
        };
        l.bar(i, want);
        ready.bar(i, Some(want));
    }
}

#[test]
fn the_loading_frames_leave_out_an_unknown_best_and_target() {
    let l = LoadingFx::first(None);
    let quads = l.batch.quads();
    assert_eq!(quads.len(), 8 + 3, "{quads:?}");
    for (i, r) in ScoreRate::ALL.into_iter().enumerate() {
        let [x, y, ..] = bar_rect(i, false).map(|v| v as f32);
        assert!(!l.lit(x + 0.5, y + 10.0), "{r:?}");
        let [x, y, ..] = bar_rect(i, true).map(|v| v as f32);
        assert!(!l.lit(x + 10.0, y + LONG - 0.5), "{r:?}");
    }
    for (x, shown) in [
        (700.0, false),
        (720.0, false),
        (740.0, true),
        (760.0, true),
        (780.0, false),
        (800.0, false),
        (820.0, true),
    ] {
        assert_eq!(l.marker(x), shown, "marker at {x}");
    }
}
