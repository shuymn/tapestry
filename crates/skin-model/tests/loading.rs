//! The loading runtime: the play screen's state from a chart's choice to
//! its READY state, built without a chart (stage3.md R3, "The loading
//! runtime").
//!
//! Unless stated: the loading lifetime's origin at 0, its progress 0, a
//! 1 920 × 1 080 target, the author's layout, no covers.

mod image_support;
mod lanes_support;
mod play_support;
mod widget_support;

use bms_model::TimeUs;
use skin_model::{
    Align, BarGroupDef, BuildError, CoverSettings, ElementDef, Fit, GaugeLook, GlyphSet,
    ImageChoiceDef, ImageChoicePart, ImageSpan, JudgeSlot, LaneParts, LanesDef, Layout, LoadState,
    Loading, LoadingFrame, LoadingGauge, Motion, NumberDef, PLAY, Pad, Place, Program, Quad,
    QuadBatch, Region, Skin, SkinDef, Source, TextDef, TextField, TextImage, TextSlots, TextTable,
    TextValue, TimerRef, UvTable, WidgetDefs, field, timer,
};

use lanes_support::{bar_group, simple};
use play_support::{Harness, MS, VIEW, readouts_for, uvs};
use widget_support::{
    GAUGE, GRADE, TEN, boolean, desc, digits, empty_judge, frame_of, frames_of, gauge, grade, int,
    sheet,
};

/// Image 0 is the background; the grade images past the first one stand
/// for the lanes' notes, judgment line and bars and for plain elements.
const BACKGROUND: u32 = 0;
const NOTES: u32 = GRADE + 1;
const LINE: u32 = GRADE + 2;
const BARS: u32 = GRADE + 3;
const MARK: u32 = GRADE + 4;
const OTHER: u32 = GRADE + 5;
/// The gauge's first look set: front, back and tip, each at or above then
/// below the border.
const FRONT: [u32; 2] = [GAUGE, GAUGE + 1];
const BACK: [u32; 2] = [GAUGE + 2, GAUGE + 3];
const TIP: [u32; 2] = [GAUGE + 4, GAUGE + 5];

/// An element on `screen` drawing `source` over `r` in `place`.
fn untimed(source: Source, r: [i32; 4], place: Place) -> ElementDef {
    ElementDef {
        timer: TimerRef::Builtin(timer::SCREEN),
        ..widget_support::element(source, r, place)
    }
}

/// [`untimed`] image `image` at `r`, shown while `visible`.
fn shown_when(image: u32, r: [i32; 4], visible: &str) -> ElementDef {
    ElementDef {
        visible: Some(boolean(visible)),
        ..untimed(Source::Image(image), r, Place::SCREEN)
    }
}

/// The simple lanes drawing [`NOTES`], [`LINE`] and [`BARS`].
fn lanes() -> LanesDef {
    LanesDef {
        parts: LaneParts {
            note: [NOTES; 8],
            head: [NOTES; 8],
            tail: [NOTES; 8],
            body_on: [NOTES; 8],
            body_off: [NOTES; 8],
            mine: [NOTES; 8],
            line: Some(LINE),
            hcn: None,
            processed: [None; 8],
            area: None,
        },
        bar_groups: vec![BarGroupDef {
            image: BARS,
            ..bar_group(879, 2)
        }],
        ..simple()
    }
}

/// A skin over the widget sheet with `whens`, `lanes`, `elements` and
/// `widgets`.
fn skin(
    whens: Vec<Program>,
    lanes: Option<LanesDef>,
    elements: Vec<ElementDef>,
    widgets: WidgetDefs,
) -> Skin {
    Skin::new(SkinDef {
        fit: Fit::Adapt,
        regions: play_support::REGIONS,
        whens,
        sheet: sheet(),
        lanes,
        elements,
        widgets,
        bomb_up_to: Some(skin_model::Grade::Bad),
        close: None,
        loadend: None,
        present: None,
    })
    .unwrap()
}

/// The descriptor of a preset's gauge 0 with `look`, its border at 80 %.
fn descriptor(look: GaugeLook) -> Option<LoadingGauge> {
    Some(LoadingGauge::of(0, &desc(look, 80)))
}

/// A skin's loading state, the frame it is built with and a batch.
struct Loader {
    skin: Skin,
    uvs: UvTable,
    loading: Loading,
    batch: QuadBatch,
    since: TimeUs,
    percent: i32,
    gauge: Option<LoadingGauge>,
    play_level: Option<i32>,
    remaining: Option<TimeUs>,
    covers: CoverSettings,
    display_offset: TimeUs,
    fix_hispeed: u8,
    readouts: skin_model::LoadingReadouts,
    app: skin_model::AppReadouts,
}

impl Loader {
    fn new(skin: Skin) -> Self {
        let loading = skin.prepare_loading(skin_model::Side::Left);
        let batch = QuadBatch::with_capacity(skin.quad_capacity(), skin.run_capacity());
        Self {
            uvs: uvs(&skin),
            skin,
            loading,
            batch,
            since: TimeUs(0),
            percent: 0,
            gauge: None,
            play_level: None,
            remaining: None,
            covers: readouts_for(VIEW).covers,
            display_offset: TimeUs(0),
            fix_hispeed: 0,
            readouts: skin_model::LoadingReadouts::UNAVAILABLE,
            app: skin_model::AppReadouts::LAUNCH,
        }
    }

    fn try_build_us(&mut self, now_us: i64) -> Result<(), BuildError> {
        self.batch.clear();
        let layout = Layout::AUTHOR;
        let frame = LoadingFrame {
            app: self.app,
            display_offset: self.display_offset,
            fix_hispeed: self.fix_hispeed,
            readouts: self.readouts,
            difficulty: None,
            bga: None,
            length: None,
            remaining: self.remaining,
            score: None,
            autoplay: false,
            now: TimeUs(now_us),
            load: LoadState {
                since: self.since,
                percent: self.percent,
            },
            target: [1_920, 1_080],
            layout: &layout,
            turntable: 0,
            lanes: VIEW,
            covers: self.covers,
            gauge: self.gauge,
            play_level: self.play_level,
            lane_option: 0,
        };
        self.skin
            .build_loading(&mut self.loading, &frame, &self.uvs, &mut self.batch)
    }

    /// Builds the frame at `now_ms`, which must build.
    fn build(&mut self, now_ms: i64) {
        self.try_build_us(now_ms * MS)
            .expect("the loading frame builds");
    }

    /// The image and frame of each quad drawn from the sheet, in draw
    /// order; text lines are left out.
    fn drawn(&self) -> Vec<(u32, u16, Quad)> {
        self.batch
            .quads()
            .iter()
            .filter_map(|q| frame_of(&self.uvs, q).map(|(i, f)| (i, f, *q)))
            .collect()
    }

    /// How many quads of `image` drew.
    fn count(&self, image: u32) -> usize {
        self.drawn().iter().filter(|(i, ..)| *i == image).count()
    }

    /// The rects of `image`'s quads.
    fn rects(&self, image: u32) -> Vec<[f32; 4]> {
        self.drawn()
            .iter()
            .filter(|(i, ..)| *i == image)
            .map(|(.., q)| q.rect)
            .collect()
    }

    /// The glyph frames of [`TEN`] drawn, in draw order.
    fn digits(&self) -> Vec<u16> {
        self.drawn()
            .iter()
            .filter(|(i, ..)| *i == TEN)
            .map(|(_, f, _)| *f)
            .collect()
    }

    fn start(&self, slot: u16) -> Option<i64> {
        self.loading.timer(slot).map(|t| t.0)
    }

    fn reading(&self, slot: u16) -> i32 {
        self.loading.state().timers[usize::from(slot)]
    }

    fn field(&self, slot: u16) -> i32 {
        self.loading.state().fields[usize::from(slot)]
    }
}

/// A number of [`TEN`] in four right-aligned cells reading `src` at `x`.
fn number(src: &str) -> NumberDef {
    NumberDef {
        digits: digits(TEN, GlyphSet::Ten, 4, Align::Right, Pad::Blank),
        value: int(src),
    }
}

/// The background, the lanes, the gauge and the judge, untimed; an
/// element on `ready`; the gauge in 50 segments at y = 100.
fn structural() -> Skin {
    let mut judge = empty_judge();
    judge.grades[JudgeSlot::ALL[0].index()] = Some(grade(GRADE, [0, 0, 10, 10]));
    let mut ready = untimed(Source::Image(MARK), [0, 0, 10, 10], Place::SCREEN);
    ready.timer = TimerRef::Builtin(timer::READY);
    skin(
        Vec::new(),
        Some(lanes()),
        vec![
            untimed(
                Source::Image(BACKGROUND),
                [0, 0, 1_920, 1_080],
                Place::SCREEN,
            ),
            untimed(
                Source::Lanes,
                [0; 4],
                Place {
                    region: Region::Playfield,
                    ..Place::SCREEN
                },
            ),
            untimed(Source::Gauge(0), [0, 100, 500, 20], Place::SCREEN),
            untimed(
                Source::Judge(0),
                [0; 4],
                Place {
                    region: Region::Judge,
                    ..Place::SCREEN
                },
            ),
            ready,
        ],
        WidgetDefs {
            gauges: vec![gauge(50, Motion::Still)],
            judges: vec![judge],
            ..WidgetDefs::default()
        },
    )
}

/// While an untimed structural skin loads, its background, its lanes'
/// judgment line where a play draws it and its gauge at the descriptor's
/// start draw, the gauge as a play's READY frame draws it at that start,
/// with both background images on either side of the border; the element
/// on `ready`, notes, bars and the judge stay absent. Without a
/// descriptor the gauge draws nothing.
#[test]
fn a_structural_skin_draws_its_frame_while_loading() {
    let mut l = Loader::new(structural());
    l.gauge = descriptor(GaugeLook::Normal);
    l.build(250);
    assert_eq!(l.count(BACKGROUND), 1);
    // The gauge's 50 segments at its start of 20 %: 11 at or above the
    // border at 80 %, 39 below, of which 10 lit: 9 and the tip.
    assert_eq!((l.count(BACK[0]), l.count(BACK[1])), (11, 29));
    assert_eq!((l.count(FRONT[0]), l.count(FRONT[1])), (0, 9));
    assert_eq!((l.count(TIP[0]), l.count(TIP[1])), (0, 1));
    assert_eq!(l.field(field::GAUGE), 200);
    for image in [NOTES, BARS, MARK, GRADE] {
        assert_eq!(l.count(image), 0, "image {image}");
    }
    // The judgment line, where a play over a chart without notes draws it,
    // and the gauge as that play draws it at its start.
    let mut play = Harness::new(
        structural(),
        &widget_support::chart(),
        &play_support::full(0),
    );
    play.frame(250, &[]);
    let played_of = |image: u32| -> Vec<[f32; 4]> {
        play.batch
            .quads()
            .iter()
            .filter(|q| frame_of(&l.uvs, q).is_some_and(|(i, _)| i == image))
            .map(|q| q.rect)
            .collect()
    };
    for image in FRONT.into_iter().chain(BACK).chain(TIP) {
        assert_eq!(l.rects(image), played_of(image), "gauge image {image}");
    }
    let line = l.rects(LINE);
    assert_eq!(line.len(), 1);
    let played: Vec<_> = play
        .batch
        .quads()
        .iter()
        .filter(|q| {
            l.uvs
                .get(frame_index(LINE))
                .is_some_and(|u| u.uv == q.uv && u.layer == q.layer)
        })
        .map(|q| q.rect)
        .collect();
    assert_eq!(line, played);

    l.gauge = None;
    l.build(266);
    assert_eq!(l.count(BACKGROUND), 1);
    assert_eq!(l.count(LINE), 1);
    for image in FRONT.into_iter().chain(BACK).chain(TIP) {
        assert_eq!(l.count(image), 0, "gauge image {image}");
    }
}

/// The first frame index of `image` in the uv table.
fn frame_index(image: u32) -> u32 {
    (0..image).map(|i| u32::from(frames_of(i))).sum()
}

/// `loading` and `screen` run from the lifetime's origin, every other
/// built-in timer is off, and `load.percent` reads the frame's progress,
/// clamped to 0..=100.
#[test]
fn the_loading_timer_and_progress_follow_the_frame() {
    let mut l = Loader::new(skin(Vec::new(), None, Vec::new(), WidgetDefs::default()));
    l.since = TimeUs(-5_250 * MS);
    l.percent = 40;
    l.build(-5_000);
    for slot in [timer::LOADING, timer::SCREEN] {
        assert_eq!(l.start(slot), Some(-5_250 * MS), "{slot}");
        assert_eq!(l.reading(slot), 250, "{slot}");
    }
    for (slot, t) in (0..).zip(PLAY.timers) {
        if slot != timer::LOADING && slot != timer::SCREEN {
            assert_eq!(l.start(slot), None, "{}", t.name);
        }
    }
    assert_eq!(l.field(field::LOAD_PERCENT), 40);
    l.percent = 140;
    l.build(-4_900);
    assert_eq!(l.field(field::LOAD_PERCENT), 100);
    l.percent = -3;
    l.build(-4_800);
    assert_eq!(l.field(field::LOAD_PERCENT), 0);
}

/// A play keeps `loading` off and `load.percent` at 100, before and
/// after `ready`.
#[test]
fn a_play_keeps_loading_off_and_progress_full() {
    let mut h = Harness::empty(&widget_support::chart(), &play_support::full(1_000));
    for ms in [-500, 0, 500, 2_000] {
        h.frame(ms, &[]);
        assert_eq!(h.start(timer::LOADING), None, "{ms}");
        assert_eq!(h.field(field::LOAD_PERCENT), 100, "{ms}");
    }
}

/// While frames advance with unchanged progress, an animation on
/// `loading` moves and a condition on its reading turns on; when the
/// progress becomes 40 a number reads 40 and a `when` on it starts once
/// and keeps aging.
#[test]
fn loading_animations_progress_and_whens_advance() {
    let mut anim = untimed(Source::Image(BACKGROUND), [0, 0, 10, 10], Place::SCREEN);
    anim.timer = TimerRef::Builtin(timer::LOADING);
    anim.track = skin_model::Track::new(
        &[0, 1_000].map(|ms| skin_model::KeyDef {
            at: TimeUs(ms * MS),
            props: {
                let mut p = [None; 9];
                p[0] = Some(i32::try_from(ms).unwrap());
                p[1] = Some(0);
                p[2] = Some(10);
                p[3] = Some(10);
                p
            },
        }),
        skin_model::Ease::Linear,
        skin_model::End::Hold,
    )
    .unwrap();
    let mut on_when = untimed(Source::Image(OTHER), [0, 0, 10, 10], Place::SCREEN);
    on_when.timer = TimerRef::When(0);
    let mut l = Loader::new(skin(
        vec![boolean("load.percent >= 40")],
        None,
        vec![
            anim,
            shown_when(MARK, [0, 0, 10, 10], "elapsed(loading) >= 500"),
            untimed(Source::Number(0), [0, 200, 80, 20], Place::SCREEN),
            on_when,
        ],
        WidgetDefs {
            numbers: vec![number("load.percent")],
            ..WidgetDefs::default()
        },
    ));
    l.percent = 10;
    l.build(100);
    assert_eq!(l.rects(BACKGROUND)[0][0], 100.0);
    assert_eq!(l.count(MARK), 0);
    assert_eq!(l.digits(), [1, 0]);
    assert_eq!(l.start(timer::BUILTIN), None);
    l.build(600);
    assert_eq!(l.rects(BACKGROUND)[0][0], 600.0);
    assert_eq!(l.count(MARK), 1);
    assert_eq!(l.digits(), [1, 0]);
    l.percent = 40;
    l.build(700);
    assert_eq!(l.digits(), [4, 0]);
    assert_eq!(l.start(timer::BUILTIN), Some(700 * MS));
    assert_eq!(l.count(OTHER), 1);
    l.build(800);
    assert_eq!(l.start(timer::BUILTIN), Some(700 * MS));
    assert_eq!(l.reading(timer::BUILTIN), 100);
    l.percent = 55;
    l.build(900);
    assert_eq!(l.start(timer::BUILTIN), Some(700 * MS));
    assert_eq!(l.reading(timer::BUILTIN), 200);
}

/// A program reading the note count, the elapsed time, the native block,
/// or the best without a frame that gives it, in either arm of a
/// conditional, draws nothing while loading: its number, its condition
/// (negated too), its selector and its `when`. A program on live fields
/// alone draws.
#[test]
fn programs_reading_unavailable_fields_draw_nothing() {
    let reads = [
        "notes",
        "chart.notes",
        "best.ex",
        "time.elapsed_s",
        "native.hispeed.x100",
        "if load.percent > 50 then 1 else notes",
        "if load.percent > 50 then judge.recent_ms else 1",
    ];
    for src in reads {
        let choice = ImageChoiceDef {
            value: int(src),
            past_table: skin_model::PastTable::Hide,
            choices: vec![Some(ImageChoicePart {
                span: ImageSpan {
                    image: OTHER,
                    first: 0,
                    frames: 1,
                },
                cycle: None,
                track: None,
                native: None,
            })],
        };
        let mut on_when = untimed(Source::Image(GRADE), [0, 0, 10, 10], Place::SCREEN);
        on_when.timer = TimerRef::When(0);
        let mut l = Loader::new(skin(
            vec![boolean(&format!("({src}) == 0"))],
            None,
            vec![
                untimed(Source::Number(0), [0, 200, 80, 20], Place::SCREEN),
                shown_when(MARK, [0, 0, 10, 10], &format!("({src}) == 0")),
                shown_when(MARK, [0, 0, 10, 10], &format!("!(({src}) != 0)")),
                untimed(Source::ImageChoice(0), [0, 0, 10, 10], Place::SCREEN),
                on_when,
            ],
            WidgetDefs {
                numbers: vec![number(src)],
                image_choices: vec![choice],
                ..WidgetDefs::default()
            },
        ));
        l.percent = 60;
        l.gauge = descriptor(GaugeLook::Normal);
        l.build(100);
        assert!(l.batch.quads().is_empty(), "{src}: {:?}", l.drawn());
        assert_eq!(l.start(timer::BUILTIN), None, "{src}");
    }
    // A conditional on live fields alone draws.
    let mut l = Loader::new(skin(
        Vec::new(),
        None,
        vec![untimed(Source::Number(0), [0, 200, 80, 20], Place::SCREEN)],
        WidgetDefs {
            numbers: vec![number("if load.percent > 50 then 1 else cover.permille")],
            ..WidgetDefs::default()
        },
    ));
    l.percent = 60;
    l.build(100);
    assert_eq!(l.digits(), [1]);
}

/// The progress reads 0 while loading, as in READY (stage3.md R3; the
/// source's `TIMER_PLAY` is off, `skin/property/FloatPropertyFactory.java:
/// 128-136`): a program reading it is evaluated, and a progress slider
/// draws where it stands, not moved.
#[test]
fn the_progress_reads_zero_while_loading() {
    let slider = skin_model::CoverPaintDef {
        image: skin_model::CoverImage::Image(MARK),
        slider: Some(skin_model::Slider {
            range: skin_model::Ratio {
                numerator: 400,
                denominator: 1,
            },
            rate: skin_model::SliderRate::Progress,
            direction: skin_model::SliderDirection::Right,
        }),
        motion: skin_model::CoverMotion::None,
        trim: skin_model::CoverTrim::None,
        gate_track: None,
    };
    let mut l = Loader::new(skin(
        Vec::new(),
        None,
        vec![
            untimed(Source::CoverPaint(0), [100, 300, 20, 10], Place::SCREEN),
            untimed(Source::Number(0), [0, 200, 80, 20], Place::SCREEN),
            shown_when(OTHER, [0, 0, 10, 10], "time.progress_ppm == 0"),
        ],
        WidgetDefs {
            numbers: vec![number("time.progress_ppm")],
            cover_paints: vec![slider],
            ..WidgetDefs::default()
        },
    ));
    l.build(100);
    assert_eq!(l.rects(MARK), [[100.0, 300.0, 20.0, 10.0]]);
    assert_eq!(l.digits(), [0]);
    assert_eq!(l.count(OTHER), 1);
}

/// The family conditions an imported skin's gauge-type images use.
const GROOVE: &str = "gauge.valid && (gauge.kind == assist_easy || gauge.kind == easy \
                      || gauge.kind == normal)";
const HARD: &str =
    "gauge.valid && (gauge.kind == hard || gauge.kind == ex_hard || gauge.kind == hazard)";

/// A descriptor arriving after preparation lets the programs reading it
/// draw from that frame on, following its look; without one they draw
/// nothing, negated included, and a `when` on a negated condition that
/// started clears.
#[test]
fn descriptor_programs_follow_the_frame() {
    let mut on_when = untimed(Source::Image(GRADE), [0, 0, 10, 10], Place::SCREEN);
    on_when.timer = TimerRef::When(0);
    let mut l = Loader::new(skin(
        vec![boolean(&format!("!({GROOVE})"))],
        None,
        vec![
            shown_when(MARK, [0, 0, 10, 10], GROOVE),
            shown_when(OTHER, [0, 0, 10, 10], HARD),
            shown_when(NOTES, [0, 0, 10, 10], &format!("!({GROOVE})")),
            on_when,
        ],
        WidgetDefs::default(),
    ));
    let shown = |l: &Loader| [MARK, OTHER, NOTES, GRADE].map(|i| l.count(i));
    l.build(100);
    assert_eq!(shown(&l), [0; 4]);
    l.gauge = descriptor(GaugeLook::Normal);
    l.build(200);
    assert_eq!(shown(&l), [1, 0, 0, 0]);
    assert_eq!(l.field(field::GAUGE_VALID), 1);
    l.gauge = descriptor(GaugeLook::Hard);
    l.build(300);
    assert_eq!(shown(&l), [0, 1, 1, 1]);
    assert_eq!(l.start(timer::BUILTIN), Some(300 * MS));
    l.gauge = None;
    l.build(400);
    assert_eq!(shown(&l), [0; 4]);
    assert_eq!(l.start(timer::BUILTIN), None);
}

/// The chosen chart's play level: the programs reading it draw while the
/// frame gives one, following it; without one, or with what a number
/// reserves, they draw nothing, negated and unguarded included, and a `when`
/// on it clears. One reading the descriptor too needs both.
#[test]
fn play_level_programs_follow_the_frame() {
    let mut on_when = untimed(Source::Image(GRADE), [0, 0, 10, 10], Place::SCREEN);
    on_when.timer = TimerRef::When(0);
    let mut l = Loader::new(skin(
        vec![boolean("chart.level == 0")],
        None,
        vec![
            untimed(Source::Number(0), [0, 200, 80, 20], Place::SCREEN),
            shown_when(MARK, [0, 0, 10, 10], "chart.level_valid"),
            shown_when(OTHER, [0, 0, 10, 10], "!chart.level_valid"),
            shown_when(NOTES, [0, 0, 10, 10], "gauge.valid && chart.level_valid"),
            on_when,
        ],
        WidgetDefs {
            numbers: vec![number("chart.level")],
            ..WidgetDefs::default()
        },
    ));
    let shown = |l: &Loader| [MARK, OTHER, NOTES, GRADE].map(|i| l.count(i));
    l.build(100);
    assert_eq!(shown(&l), [0; 4]);
    assert_eq!(l.digits(), [0; 0]);
    l.play_level = Some(12);
    l.build(200);
    assert_eq!(shown(&l), [1, 0, 0, 0]);
    assert_eq!(l.digits(), [1, 2]);
    assert_eq!(l.field(field::CHART_LEVEL), 12);
    l.gauge = descriptor(GaugeLook::Normal);
    l.build(300);
    assert_eq!(shown(&l), [1, 0, 1, 0]);
    l.play_level = Some(0);
    l.build(400);
    assert_eq!(shown(&l), [1, 0, 1, 1]);
    assert_eq!(l.start(timer::BUILTIN), Some(400 * MS));
    for reserved in [None, Some(i32::MIN), Some(i32::MAX)] {
        l.play_level = reserved;
        l.build(500);
        assert_eq!(shown(&l), [0; 4], "{reserved:?}");
        assert_eq!(l.digits(), [0; 0], "{reserved:?}");
        assert_eq!(l.start(timer::BUILTIN), None, "{reserved:?}");
    }
}

/// A full play's remaining time (design.md "Rendering and Skins", play
/// readouts): from the first frame that gives it, `time.remaining_s`
/// reads it in whole seconds rounded up, READY's value, and the TIME LEFT
/// numbers and a condition on it draw; without it they draw nothing.
#[test]
fn remaining_time_programs_follow_the_frame() {
    let mut l = Loader::new(skin(
        Vec::new(),
        None,
        vec![
            untimed(Source::Number(0), [0, 200, 80, 20], Place::SCREEN),
            untimed(Source::Number(1), [0, 300, 80, 20], Place::SCREEN),
            shown_when(MARK, [0, 0, 10, 10], "time.remaining_s > 0"),
        ],
        WidgetDefs {
            numbers: vec![
                number("time.remaining_s / 60"),
                number("time.remaining_s % 60"),
            ],
            ..WidgetDefs::default()
        },
    ));
    l.build(100);
    assert_eq!((l.digits(), l.count(MARK)), (vec![], 0));
    // 18.2 s of chart and the 5 s finish margin: 23.2 s, shown as 0:24.
    l.remaining = Some(TimeUs(23_200 * MS));
    l.build(116);
    assert_eq!(l.field(field::TIME_REMAINING_S), 24);
    assert_eq!((l.digits(), l.count(MARK)), (vec![0, 2, 4], 1));
    // Whole seconds read as they are.
    l.remaining = Some(TimeUs(83_000 * MS));
    l.build(132);
    assert_eq!(l.field(field::TIME_REMAINING_S), 83);
    assert_eq!(l.digits(), [1, 2, 3]);
    l.remaining = None;
    l.build(148);
    assert_eq!((l.digits(), l.count(MARK)), (vec![], 0));
}

/// The test lines' uv, apart from every sheet frame.
const UV: skin_model::FrameUv = skin_model::FrameUv {
    uv: [0.125, 0.25, 0.375, 0.5],
    layer: 3,
};

/// Installed text lines draw until their slots are cleared, a composite
/// cleared with its parts, and draw again once installed; neither touches
/// a timer: a `when` started before keeps its start and ages.
#[test]
fn loading_text_draws_until_cleared() {
    let text = |value: TextValue| TextDef {
        value,
        font: skin_model::FontRef::Default,
        align: Align::Left,
        overflow: skin_model::Overflow::Spill,
    };
    let values = [
        TextValue::Field(TextField::Title),
        TextValue::Field(TextField::FullTitle),
        TextValue::Field(TextField::Artist),
        TextValue::Literal("X".to_owned()),
    ];
    let elements = (0..4)
        .map(|i| {
            untimed(
                Source::Text(i),
                [100 * i32::try_from(i).unwrap(), 0, 90, 20],
                Place::SCREEN,
            )
        })
        .collect();
    let mut l = Loader::new(skin(
        vec![boolean("load.percent >= 0")],
        None,
        elements,
        WidgetDefs {
            texts: values.map(text).to_vec(),
            ..WidgetDefs::default()
        },
    ));
    let line = || Some(TextImage::new(UV, [0.0, 0.0, 1.0, 1.0], 1.0).unwrap());
    let table = TextTable::new(vec![line(); 4]);
    let lines = |l: &Loader| {
        let mut x: Vec<_> = l
            .batch
            .quads()
            .iter()
            .filter(|q| q.uv == UV.uv)
            .map(|q| (q.rect[0] / 100.0) as i32)
            .collect();
        x.sort_unstable();
        x
    };
    // The `when` on the progress starts with the first build.
    let when = |l: &Loader| (l.start(timer::BUILTIN), l.reading(timer::BUILTIN));
    l.build(100);
    assert_eq!(lines(&l), [] as [i32; 0]);
    assert_eq!(when(&l), (Some(100 * MS), 0));
    l.skin
        .install_loading_text(&mut l.loading, TextSlots::ALL, &table)
        .unwrap();
    l.build(200);
    assert_eq!(lines(&l), [0, 1, 2, 3]);
    assert_eq!(when(&l), (Some(100 * MS), 100));
    let start = l.start(timer::LOADING);
    l.skin
        .clear_loading_text(&mut l.loading, TextSlots::field(TextField::Title));
    l.build(300);
    assert_eq!(lines(&l), [2, 3]);
    assert_eq!(when(&l), (Some(100 * MS), 200));
    l.skin
        .clear_loading_text(&mut l.loading, TextSlots::LITERALS);
    l.build(400);
    assert_eq!(lines(&l), [2]);
    assert_eq!(when(&l), (Some(100 * MS), 300));
    l.skin
        .install_loading_text(
            &mut l.loading,
            TextSlots::field(TextField::FullTitle),
            &table,
        )
        .unwrap();
    l.build(500);
    assert_eq!(lines(&l), [1, 2]);
    assert_eq!(l.start(timer::LOADING), start);
    assert_eq!(l.reading(timer::LOADING), 500);
    assert_eq!(when(&l), (Some(100 * MS), 400));
    // A table of another length is refused and installs nothing.
    assert!(
        l.skin
            .install_loading_text(
                &mut l.loading,
                TextSlots::ALL,
                &TextTable::new(vec![line()])
            )
            .is_err()
    );
    l.build(600);
    assert_eq!(lines(&l), [1, 2]);
}

/// A skin of a title and a full title in bitmap font 0 of `sheet`
/// ([`image_support::ab_fonts`]: "A", falling back to "B", each glyph 8 px
/// apart).
fn bitmap_text_skin(sheet: skin_model::Sheet) -> Skin {
    let text = |f| TextDef {
        value: TextValue::Field(f),
        font: skin_model::FontRef::Bitmap(0),
        align: Align::Left,
        overflow: skin_model::Overflow::Spill,
    };
    Skin::new(SkinDef {
        fit: Fit::Adapt,
        regions: play_support::REGIONS,
        whens: vec![boolean("load.percent >= 0")],
        sheet,
        lanes: None,
        elements: vec![
            untimed(Source::Text(0), [0, 0, 200, 20], Place::SCREEN),
            untimed(Source::Text(1), [0, 100, 200, 20], Place::SCREEN),
        ],
        widgets: WidgetDefs {
            texts: vec![text(TextField::Title), text(TextField::FullTitle)],
            ..WidgetDefs::default()
        },
        bomb_up_to: Some(skin_model::Grade::Bad),
        close: None,
        loadend: None,
        present: None,
    })
    .unwrap()
}

/// Bitmap lines draw what was installed, are replaced by other text and
/// draw nothing once cleared, a composite with its parts; a `when`
/// started before keeps its start and ages.
#[test]
fn loading_bitmap_text_is_replaced_and_cleared() {
    let (_dir, sheet) = image_support::ab_fonts();
    let mut l = Loader::new(bitmap_text_skin(sheet));
    // Glyphs per line, by the line's y: the title, then the full title.
    let glyphs = |l: &Loader| {
        let q = l.batch.quads();
        [0.0, 100.0].map(|y| {
            q.iter()
                .filter(|q| q.rect[1] >= y && q.rect[1] < y + 20.0)
                .count()
        })
    };
    let when = |l: &Loader| (l.start(timer::BUILTIN), l.reading(timer::BUILTIN));
    let chart = |title| skin_model::ChartText {
        title,
        subtitle: "B",
        ..skin_model::ChartText::default()
    };
    l.build(100);
    assert_eq!(glyphs(&l), [0, 0]);
    assert_eq!(when(&l), (Some(100 * MS), 0));
    l.skin
        .install_loading_bitmap_text(&mut l.loading, TextSlots::ALL, &chart("AB"));
    l.build(200);
    // "AB", and "AB" and "B" joined by a space the fonts lack.
    let first = glyphs(&l);
    assert_eq!(first[0], 2);
    assert!(first[1] > first[0], "{first:?}");
    assert_eq!(when(&l), (Some(100 * MS), 100));
    l.skin.install_loading_bitmap_text(
        &mut l.loading,
        TextSlots::field(TextField::Title),
        &chart("ABAB"),
    );
    l.build(300);
    assert_eq!(glyphs(&l), [4, first[1] + 2]);
    assert_eq!(when(&l), (Some(100 * MS), 200));
    l.skin
        .clear_loading_text(&mut l.loading, TextSlots::field(TextField::Subtitle));
    l.build(400);
    assert_eq!(glyphs(&l), [4, 0]);
    l.skin
        .clear_loading_text(&mut l.loading, TextSlots::field(TextField::Title));
    l.build(500);
    assert_eq!(glyphs(&l), [0, 0]);
    assert_eq!(when(&l), (Some(100 * MS), 400));
}

/// A field's string for when it is empty belongs to the field's slot: the
/// field names it, and a composite's parts, the literals do not; it draws
/// while the field is empty, an unavailable one included, and gives way to
/// the field's text when that comes.
#[test]
fn a_fields_empty_string_is_the_fields_loading_slot() {
    let (_dir, sheet) = image_support::ab_fonts();
    let value = TextValue::FieldOr {
        field: TextField::FullTitle,
        empty: "A".to_owned(),
    };
    let def = TextDef {
        value,
        font: skin_model::FontRef::Bitmap(0),
        align: Align::Left,
        overflow: skin_model::Overflow::Spill,
    };
    let mut l = Loader::new(
        Skin::new(SkinDef {
            fit: Fit::Adapt,
            regions: play_support::REGIONS,
            whens: Vec::new(),
            sheet,
            lanes: None,
            elements: vec![untimed(Source::Text(0), [0, 0, 200, 20], Place::SCREEN)],
            widgets: WidgetDefs {
                texts: vec![def],
                ..WidgetDefs::default()
            },
            bomb_up_to: Some(skin_model::Grade::Bad),
            close: None,
            loadend: None,
            present: None,
        })
        .unwrap(),
    );
    for (which, named) in [
        (TextSlots::field(TextField::FullTitle), true),
        (TextSlots::field(TextField::Title), true),
        (TextSlots::field(TextField::Subtitle), true),
        (TextSlots::field(TextField::Genre), false),
        (TextSlots::LITERALS, false),
    ] {
        assert_eq!(l.skin.names_text_slot(which, 0), named, "{which:?}");
    }
    let title = TextSlots::field(TextField::Title);
    let install = |l: &mut Loader, title_text| {
        let chart = skin_model::ChartText {
            title: title_text,
            ..skin_model::ChartText::default()
        };
        l.skin
            .install_loading_bitmap_text(&mut l.loading, title, &chart);
    };
    install(&mut l, "");
    l.build(100);
    assert_eq!(l.batch.quads().len(), 1, "the string");
    install(&mut l, "AB");
    l.build(200);
    assert_eq!(l.batch.quads().len(), 2, "the field");
    l.skin.clear_loading_text(&mut l.loading, title);
    l.build(300);
    assert_eq!(l.batch.quads().len(), 0, "cleared");
}

/// Bitmap lines laid out ahead (`loading_bitmap_lines`) draw nothing until
/// installed, then only in the slots named, the others kept; their
/// storage is counted while they wait; lines of another length install
/// nothing.
#[test]
fn staged_bitmap_lines_install_into_the_named_slots() {
    let (_dir, sheet) = image_support::ab_fonts();
    let mut l = Loader::new(bitmap_text_skin(sheet));
    let glyphs = |l: &Loader| {
        let q = l.batch.quads();
        [0.0, 100.0].map(|y| {
            q.iter()
                .filter(|q| q.rect[1] >= y && q.rect[1] < y + 20.0)
                .count()
        })
    };
    let chart = |title| skin_model::ChartText {
        title,
        subtitle: "B",
        ..skin_model::ChartText::default()
    };
    l.build(100);
    let ab = l.skin.loading_bitmap_lines(TextSlots::ALL, &chart("AB"));
    assert_eq!(ab.len(), 2);
    assert!(ab.heap_bytes() > 2 * size_of::<usize>(), "{ab:?}");
    l.build(200);
    assert_eq!(glyphs(&l), [0, 0], "laid out, not installed");
    l.skin
        .install_loading_bitmap_lines(&mut l.loading, TextSlots::ALL, ab)
        .unwrap();
    l.build(300);
    let first = glyphs(&l);
    assert_eq!(first[0], 2);
    assert!(first[1] > first[0], "{first:?}");
    // Only the full title's slot named: the title keeps its line.
    let full = TextSlots::field(TextField::FullTitle);
    let abab = l.skin.loading_bitmap_lines(full, &chart("ABAB"));
    l.skin
        .install_loading_bitmap_lines(&mut l.loading, full, abab)
        .unwrap();
    l.build(400);
    assert_eq!(glyphs(&l), [2, first[1] + 2]);
    // Lines of another skin's length change nothing.
    let short = Loader::new(structural())
        .skin
        .loading_bitmap_lines(TextSlots::ALL, &chart("A"));
    assert!(
        l.skin
            .install_loading_bitmap_lines(&mut l.loading, TextSlots::ALL, short)
            .is_err()
    );
    l.build(500);
    assert_eq!(glyphs(&l), [2, first[1] + 2]);
}

/// A state started afresh in place builds as a fresh one: its text slots
/// empty, its `when` started again at its next frame, and a refusal gone.
#[test]
fn a_reset_loading_state_builds_as_a_fresh_one() {
    let (_dir, sheet) = image_support::ab_fonts();
    let mut l = Loader::new(bitmap_text_skin(sheet));
    let lines = |l: &Loader| l.batch.quads().len();
    let when = |l: &Loader| (l.start(timer::BUILTIN), l.reading(timer::BUILTIN));
    l.build(100);
    let bare = lines(&l);
    let chart = skin_model::ChartText {
        title: "AB",
        ..skin_model::ChartText::default()
    };
    l.skin
        .install_loading_bitmap_text(&mut l.loading, TextSlots::ALL, &chart);
    l.build(200);
    assert!(lines(&l) > bare);
    l.loading.reset();
    l.build(300);
    assert_eq!(lines(&l), bare);
    assert_eq!(when(&l), (Some(300 * MS), 0));

    let mut l = Loader::new(structural());
    l.build(100);
    l.covers.cover = 300;
    assert_eq!(l.try_build_us(200 * MS), Err(BuildError::InvalidReadouts));
    l.covers = readouts_for(VIEW).covers;
    l.loading.reset();
    assert_eq!(l.loading.refused(), None);
    assert_eq!(l.try_build_us(300 * MS), Ok(()));
    assert_eq!(l.count(BACKGROUND), 1);
}

/// C2, C3: the display offset and the hi-speed fix are settings while
/// loading: the frame's, read from the presentation snapshot, so a program
/// reading them draws, the offset in ms truncated toward zero as on a play
/// frame; a fix above 4 refuses the state.
#[test]
fn the_settings_read_the_loading_frame() {
    let mut l = Loader::new(skin(
        Vec::new(),
        None,
        vec![
            untimed(Source::Number(0), [0, 200, 80, 20], Place::SCREEN),
            shown_when(MARK, [0, 0, 10, 10], "settings.fix_hispeed == 3"),
            shown_when(OTHER, [0, 0, 10, 10], "display_offset.ms == -15"),
        ],
        WidgetDefs {
            numbers: vec![number("settings.fix_hispeed")],
            ..WidgetDefs::default()
        },
    ));
    l.build(100);
    assert_eq!([l.count(MARK), l.count(OTHER)], [0, 0]);
    assert_eq!(l.digits(), [0]);
    for fix in 0..=4 {
        l.fix_hispeed = fix;
        l.display_offset = TimeUs(-15_600);
        l.build(200);
        assert_eq!(l.field(field::SETTINGS_FIX_HISPEED), i32::from(fix));
        assert_eq!(l.field(field::DISPLAY_OFFSET_MS), -15, "{fix}");
        assert_eq!(l.digits(), [u16::from(fix)], "{fix}");
        assert_eq!([l.count(MARK), l.count(OTHER)], [usize::from(fix == 3), 1]);
    }
    l.display_offset = TimeUs(1_500);
    l.build(300);
    assert_eq!(l.field(field::DISPLAY_OFFSET_MS), 1);
    l.fix_hispeed = 5;
    assert_eq!(l.try_build_us(400 * MS), Err(BuildError::InvalidReadouts));
}

/// The speed readouts are the loading frame's own: the tempo, its range,
/// the hi-speed, the duration rounded half up with its green number three
/// fifths of the rounded ms, and each variant with its validity, as a
/// play's frame reads them; unknown, each reads 0 and invalid, and one out
/// of range refuses the state.
#[test]
fn the_speed_readouts_read_the_loading_frame() {
    let mut l = Loader::new(skin(
        Vec::new(),
        None,
        vec![
            untimed(Source::Number(0), [0, 200, 80, 20], Place::SCREEN),
            shown_when(MARK, [0, 0, 10, 10], "duration.valid && cover.adjusting"),
        ],
        WidgetDefs {
            numbers: vec![number("duration.green")],
            ..WidgetDefs::default()
        },
    ));
    l.build(100);
    for slot in [
        field::BPM_CURRENT_VALID,
        field::BPM_RANGE_VALID,
        field::HISPEED_VALID,
        field::DURATION_VALID,
    ] {
        assert_eq!(l.field(slot), 0, "{slot}");
    }
    assert_eq!(l.digits(), [0]);
    let ratio = |numerator: u128, denominator: u128| skin_model::DurationRatio {
        numerator,
        denominator,
    };
    // 1000/3 ms: 333 ms, green 199 by the rounded ms and 200 by the
    // exact ratio for a variant.
    l.readouts = skin_model::LoadingReadouts {
        bpm_current_x100: Some(12_000),
        bpm_range: Some(skin_model::BpmRange {
            min_x100: 6_000,
            max_x100: 24_000,
        }),
        hispeed_x100: Some(280),
        duration: Some(ratio(500, 1)),
        duration_variants: [
            Some(ratio(500, 1)),
            Some(ratio(1_000, 3)),
            None,
            None,
            Some(ratio(1_000, 1)),
            None,
            Some(ratio(250, 1)),
            None,
        ],
    };
    l.covers.adjusting = true;
    l.build(200);
    let fields = |slots: std::ops::Range<u16>| slots.map(|s| l.field(s)).collect::<Vec<_>>();
    assert_eq!(
        fields(field::BPM_CURRENT_X100..field::BPM_RANGE_VALID + 1),
        [12_000, 6_000, 24_000, 1, 1]
    );
    assert_eq!(
        fields(field::HISPEED_X100..field::DURATION_VALID + 1),
        [280, 1, 500, 300, 1]
    );
    assert_eq!(
        fields(field::DURATION_VARIANTS..field::DURATION_VARIANTS + 24),
        [
            500, 300, 1, 333, 200, 1, 0, 0, 0, 0, 0, 0, 1_000, 600, 1, 0, 0, 0, 250, 150, 1, 0, 0,
            0
        ]
    );
    assert_eq!(l.digits(), [3, 0, 0]);
    assert_eq!(l.count(MARK), 1);
    l.readouts.bpm_current_x100 = Some(u32::MAX);
    assert_eq!(l.try_build_us(300 * MS), Err(BuildError::InvalidReadouts));
}

/// `gauge` reads the descriptor's start in ‰ while loading, and is not
/// evaluated without a descriptor.
#[test]
fn the_gauge_reads_the_descriptors_start() {
    let mut l = Loader::new(skin(
        Vec::new(),
        None,
        vec![untimed(Source::Number(0), [0, 200, 80, 20], Place::SCREEN)],
        WidgetDefs {
            numbers: vec![number("gauge")],
            ..WidgetDefs::default()
        },
    ));
    l.build(100);
    assert!(l.digits().is_empty());
    l.gauge = descriptor(GaugeLook::Hard);
    l.build(200);
    assert_eq!(l.field(field::GAUGE), 200);
    assert_eq!(l.digits(), [2, 0, 0]);
    l.gauge = None;
    l.build(300);
    assert!(l.digits().is_empty());
}

/// C7-C9 while loading: the application fields are Live, the loading
/// frame's own readouts, so a program reading them draws; readouts outside
/// their ranges refuse the state.
#[test]
fn the_application_fields_read_the_loading_frame() {
    let mut l = Loader::new(skin(
        Vec::new(),
        None,
        vec![
            untimed(Source::Number(0), [0, 200, 80, 20], Place::SCREEN),
            shown_when(
                MARK,
                [0, 0, 10, 10],
                "clock.month == 11 && clock.hour == 23",
            ),
            shown_when(OTHER, [0, 0, 10, 10], "app.uptime_h == 600"),
        ],
        WidgetDefs {
            numbers: vec![number("app.fps")],
            ..WidgetDefs::default()
        },
    ));
    l.build(100);
    assert_eq!([l.count(MARK), l.count(OTHER)], [0, 0]);
    assert_eq!(l.digits(), [0]);
    l.app = skin_model::AppReadouts {
        fps: 59,
        uptime_us: 2_160_061_999_000,
        local: skin_model::LocalTime {
            year: 2_026,
            month: 11,
            day: 11,
            hour: 23,
            minute: 59,
            second: 58,
        },
    };
    l.build(200);
    let fields: Vec<i32> = (field::APP_FPS..=field::APP_UPTIME_S)
        .map(|s| l.field(s))
        .collect();
    assert_eq!(fields, [59, 2_026, 11, 11, 23, 59, 58, 600, 1, 1]);
    assert_eq!(l.digits(), [5, 9]);
    assert_eq!([l.count(MARK), l.count(OTHER)], [1, 1]);
    l.app.local.month = 13;
    assert_eq!(l.try_build_us(300 * MS), Err(BuildError::InvalidReadouts));
}

/// A refused loading build leaves the state refused: later builds return
/// the same error, while a fresh state builds.
#[test]
fn a_refused_loading_state_builds_no_more() {
    let mut l = Loader::new(structural());
    l.build(100);
    l.covers.cover = 300;
    assert_eq!(l.try_build_us(200 * MS), Err(BuildError::InvalidReadouts));
    assert_eq!(l.loading.refused(), Some(BuildError::InvalidReadouts));
    l.covers = readouts_for(VIEW).covers;
    assert_eq!(l.try_build_us(300 * MS), Err(BuildError::InvalidReadouts));
    l.loading = l.skin.prepare_loading(skin_model::Side::Left);
    assert_eq!(l.try_build_us(400 * MS), Ok(()));
    assert_eq!(l.count(BACKGROUND), 1);
}

/// While loading the lanes draw no lift, so the lane cover over the lane
/// is the configured cover: 500 and 250 stored, both off, read 500.
#[test]
fn the_cover_over_the_lane_reads_the_lift_drawn_while_loading() {
    let mut l = Loader::new(structural());
    l.covers = CoverSettings {
        cover: 500,
        lift: 250,
        hidden: 0,
        cover_enabled: false,
        lift_enabled: false,
        hidden_enabled: false,
        adjusting: false,
    };
    l.build(100);
    assert_eq!(l.field(field::COVER_ABSOLUTE_PERMILLE), 500);
    assert_eq!(l.field(field::LIFT_PERMILLE), 250);
}

/// A loading number draws nothing for `i32::MIN` and `i32::MAX`, as a
/// play number does (`SkinNumber.java:135-146` at `0.8.9`).
#[test]
fn a_loading_number_leaves_out_the_i32_extremes() {
    let extremes = |src: &str| {
        let mut l = Loader::new(skin(
            Vec::new(),
            None,
            vec![untimed(
                Source::Number(0),
                [100, 100, 20, 20],
                Place::SCREEN,
            )],
            WidgetDefs {
                numbers: vec![NumberDef {
                    digits: digits(TEN, GlyphSet::Ten, 10, Align::Right, Pad::Blank),
                    value: int(src),
                }],
                ..WidgetDefs::default()
            },
        ));
        l.build(0);
        l.digits()
    };
    assert_eq!(extremes("2147483647"), [0_u16; 0]);
    assert_eq!(extremes("-2147483647 - 1"), [0_u16; 0]);
    assert_eq!(extremes("2147483646"), [2, 1, 4, 7, 4, 8, 3, 6, 4, 6]);
}

/// A play skin's declared `loadend` reaches the built skin unchanged:
/// none, 0, 500 ms and the largest the import makes (`i32::MAX` ms), with
/// no cap.
#[test]
fn the_built_skin_keeps_its_loadend() {
    for loadend in [
        None,
        Some(TimeUs(0)),
        Some(TimeUs(500_000)),
        Some(TimeUs(2_147_483_647_000)),
    ] {
        let built = Skin::new(SkinDef {
            fit: Fit::Adapt,
            regions: play_support::REGIONS,
            whens: Vec::new(),
            sheet: sheet(),
            lanes: None,
            elements: Vec::new(),
            widgets: WidgetDefs::default(),
            bomb_up_to: Some(skin_model::Grade::Bad),
            close: None,
            loadend,
            present: None,
        })
        .unwrap();
        assert_eq!(built.loadend(), loadend);
        assert_eq!(built.close(), None);
    }
}
