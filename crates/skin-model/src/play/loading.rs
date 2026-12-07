//! The loading runtime: the play screen's state from a chart's choice to
//! its READY state, isolated from any attempt (stage3.md R3, "The loading
//! runtime"). It holds its own fields, timer starts and readings and text
//! lines, and no chart, notes, reducer or effects; a frame fills it from a
//! [`LoadingFrame`] and draws it with a play's own evaluation and drawing.

#![deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
#![deny(clippy::float_arithmetic, clippy::float_cmp)]

use bms_model::TimeUs;
use rules::GaugeValue;

use super::schema::{RATE_BASIS_POINTS, field, timer};
use super::timers::{
    ScoreInputs, app_fields, chart_fields, covers, gauge_permille, length_ms, level_fields,
    read_timers, remaining_s, score_figures, score_ratios, settings_fields, speed_fields,
};
use super::{
    AppReadouts, BpmRange, BuildError, ChartMetadata, CoverSettings, DurationRatio, GaugeDesc,
    LoadState,
};
use crate::chart_image::{ChartImage, ChartKey, ChartTable};
use crate::expr::{Program, State, TIMER_OFF};
use crate::layout::Layout;
use crate::selection::Ratio;
use crate::widget::Starts;
use crate::widget::gauge::GaugeLook;
use crate::widget::glyphs::{self, GlyphLine};
use crate::widget::lanes::{LaneView, Side};
use crate::widget::ratio_bar::ScoreRate;
use crate::widget::text::TextTable;

/// A field's class while the play screen loads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LoadingField {
    /// Read from the loading frame: `load.percent`, `autoplay`,
    /// `lane_option`, the application's readouts (`app.*`, `clock.*`) and
    /// the speed readouts (the tempo, the hi-speed, the duration and its
    /// variants, [`LoadingReadouts`]), each of those with its validity.
    Live,
    /// The frame's settings: its stored covers, display offset and
    /// hi-speed fix.
    Setting,
    /// Available while the frame gives a gauge descriptor: its start, its
    /// look and whether it is given.
    Descriptor,
    /// Available while the frame gives this datum of the chosen chart:
    /// its play level, its difficulty, whether it has a BGA, its images,
    /// its length, a full play's remaining time, or its best and target.
    Chosen,
    /// Known before the play starts: it reads its READY value, which a
    /// program may read: the counts, the score and its rates, the ranks
    /// and `time.progress_ppm`.
    Before,
    /// Not read: a program reading it is rejected for loading.
    Unavailable,
}

/// A built-in timer's class while the play screen loads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LoadingTimer {
    /// Started at the loading lifetime's origin: `loading` and `screen`.
    Live,
    /// Known off: it reads as off, which a program may read.
    Off,
}

/// Every PLAY field's class while loading, in slot order (`field::*`).
const FIELDS: [LoadingField; field::COUNT] = {
    use LoadingField::{Before, Chosen, Descriptor, Live, Setting, Unavailable};
    [
        Before,      // combo
        Before,      // max_combo
        Before,      // ex_score
        Before,      // bp
        Before,      // count.perfect
        Before,      // count.great
        Before,      // count.good
        Before,      // count.bad
        Before,      // count.poor
        Before,      // count.empty_poor
        Unavailable, // notes
        Descriptor,  // gauge: the descriptor's start
        Live,        // load.percent
        Before,      // rate.current_bp: 10 000, READY's
        Before,      // rate.whole_bp
        Descriptor,  // gauge.kind
        Descriptor,  // gauge.valid
        Live,        // bpm.current_x100
        Live,        // bpm.min_x100
        Live,        // bpm.max_x100
        Live,        // bpm.current_valid
        Live,        // bpm.range_valid
        Chosen,      // time.remaining_s: a full play's, from the frame
        Unavailable, // time.elapsed_s
        Setting,     // cover.permille
        Setting,     // lift.permille
        Setting,     // hidden.permille
        Setting,     // cover.absolute_permille
        Setting,     // cover.enabled
        Setting,     // lift.enabled
        Setting,     // hidden.enabled
        Setting,     // cover.adjusting
        Live,        // hispeed.x100
        Live,        // hispeed.valid
        Live,        // duration.ms
        Live,        // duration.green
        Live,        // duration.valid
        Before,      // count.fast
        Before,      // count.slow
        Before,      // count.early.perfect
        Before,      // count.late.perfect
        Before,      // count.early.great
        Before,      // count.late.great
        Before,      // count.early.good
        Before,      // count.late.good
        Before,      // count.early.bad
        Before,      // count.late.bad
        Before,      // count.early.poor
        Before,      // count.late.poor
        Before,      // count.early.empty_poor
        Before,      // count.late.empty_poor
        // The duration variants, 51 to 74: the frame's speed readouts,
        // each with its validity (MAIN's unknown for a practice Start).
        Live, // duration.current.covered.ms
        Live, // duration.current.covered.green
        Live, // duration.current.covered.valid
        Live, // duration.current.uncovered.ms
        Live, // duration.current.uncovered.green
        Live, // duration.current.uncovered.valid
        Live, // duration.main.covered.ms
        Live, // duration.main.covered.green
        Live, // duration.main.covered.valid
        Live, // duration.main.uncovered.ms
        Live, // duration.main.uncovered.green
        Live, // duration.main.uncovered.valid
        Live, // duration.min.covered.ms
        Live, // duration.min.covered.green
        Live, // duration.min.covered.valid
        Live, // duration.min.uncovered.ms
        Live, // duration.min.uncovered.green
        Live, // duration.min.uncovered.valid
        Live, // duration.max.covered.ms
        Live, // duration.max.covered.green
        Live, // duration.max.covered.valid
        Live, // duration.max.uncovered.ms
        Live, // duration.max.uncovered.green
        Live, // duration.max.uncovered.valid
        // The native block, 75 to 85: the native HUD's values come from
        // the lanes' gain, which no loading frame carries (its lanes draw
        // no notes). The whites take the effective lift with the
        // configured covers; they are part of that HUD, not settings, so
        // they are unavailable too, and a loading skin reads the stored
        // covers through the `Setting` fields above instead.
        Unavailable, // native.hispeed.x100
        Unavailable, // native.hispeed.valid
        Unavailable, // native.duration.ms
        Unavailable, // native.duration.green
        Unavailable, // native.duration.valid
        Unavailable, // native.target.green
        Unavailable, // native.target.valid
        Unavailable, // native.sudden.white
        Unavailable, // native.lift.white
        Unavailable, // native.hidden.white
        Unavailable, // native.floating
        // The BPM-change fact, 86 and 87: a play context's, which no
        // loading frame carries.
        Unavailable, // bpm.change
        Unavailable, // bpm.change_valid
        // The play level, 88 and 89: the chosen chart's, from the frame.
        Chosen, // chart.level
        Chosen, // chart.level_valid
        // Whether the attempt is autoplay: the frame's.
        Live, // autoplay
        // The recent timing, 91 and 92: the reducer's, which a loading
        // state does not have.
        Unavailable, // judge.recent_ms
        Unavailable, // judge.recent_imperfect
        // The lanes' visual states, 93 to 100: the reducer's too.
        Unavailable, // judge.lane.0
        Unavailable, // judge.lane.1
        Unavailable, // judge.lane.2
        Unavailable, // judge.lane.3
        Unavailable, // judge.lane.4
        Unavailable, // judge.lane.5
        Unavailable, // judge.lane.6
        Unavailable, // judge.lane.7
        // The progress, 101: 0 until the play starts, as in READY.
        Before, // time.progress_ppm
        // The chart's metadata, 102 to 109: its difficulty and whether it
        // has a BGA are the chosen chart's, from the frame; its total and
        // its class come with the attempt, from the parsed chart, which a
        // loading frame does not have.
        Chosen,      // chart.difficulty
        Chosen,      // chart.difficulty_valid
        Unavailable, // chart.total
        Unavailable, // chart.total_valid
        Chosen,      // chart.bga
        Chosen,      // chart.bga_valid
        Unavailable, // chart.judge_class
        Unavailable, // chart.judge_class_valid
        // The point, 110: 0 until the first judgment, as the counts.
        Before, // point
        // The chart's images, 111 and 112: given once they are published.
        Chosen, // chart.stagefile
        Chosen, // chart.backbmp
        // The best and the target, 113 to 122, with their rates and the
        // flags that compare against them: the frame's `LoadingScore`.
        Chosen, // best.ex
        Chosen, // target.ex
        // The paced differences: 0 until the first judgment, as in READY.
        Before, // best.diff
        Before, // target.diff
        Chosen, // best.rate_bp
        Chosen, // target.rate_bp
        Chosen, // best.valid
        Chosen, // best.rate_ppm
        Chosen, // best.reached
        Chosen, // target.reached
        // The ranks, 123 to 138: false until the first judgment.
        Before, // rank.current.0
        Before, // rank.current.1
        Before, // rank.current.2
        Before, // rank.current.3
        Before, // rank.current.4
        Before, // rank.current.5
        Before, // rank.current.6
        Before, // rank.current.7
        Before, // rank.whole.0
        Before, // rank.whole.1
        Before, // rank.whole.2
        Before, // rank.whole.3
        Before, // rank.whole.4
        Before, // rank.whole.5
        Before, // rank.whole.6
        Before, // rank.whole.7
        // The settings, 139 and 140: the frame's, from the presentation
        // snapshot, as its covers.
        Setting, // display_offset.ms
        Setting, // settings.fix_hispeed
        // The application's, 141 to 150: the frame's, whatever the state.
        Live, // app.fps
        Live, // clock.year
        Live, // clock.month
        Live, // clock.day
        Live, // clock.hour
        Live, // clock.minute
        Live, // clock.second
        Live, // app.uptime_h
        Live, // app.uptime_m
        Live, // app.uptime_s
        // The whole chart's MAIN tempo, 151 and 152: no library main tempo
        // yet, so only the loaded chart knows it.
        Unavailable, // chart.main_bpm
        Unavailable, // chart.main_bpm_valid
        // The chart's 1× length, 153: the chosen chart's library length,
        // from the frame.
        Chosen, // chart.length_ms
        // The whole chart's note count, 154: the parsed chart's, as
        // `notes`.
        Unavailable, // chart.notes
        // The lane option, 155: the one the chart is loaded with, from the
        // frame.
        Live,        // lane_option
        Unavailable, // replay
    ]
};

/// Score rate `rate`'s class while loading, as a ratio bar reads it: the
/// best's and the target's own rates are [`LoadingField::Chosen`] as their
/// fields are; the others are [`LoadingField::Before`] at 0, their READY
/// value.
#[must_use]
pub const fn loading_rate(rate: ScoreRate) -> LoadingField {
    match rate {
        ScoreRate::Best | ScoreRate::Target => LoadingField::Chosen,
        ScoreRate::Current | ScoreRate::Judged | ScoreRate::PacedBest | ScoreRate::PacedTarget => {
            LoadingField::Before
        }
    }
}

/// Field `slot`'s class while loading; `None` past the PLAY schema.
#[must_use]
pub fn loading_field(slot: u16) -> Option<LoadingField> {
    FIELDS.get(usize::from(slot)).copied()
}

/// The chosen chart's data a loading frame may give, as bits of
/// [`Need::chosen`]: its play level, its difficulty, whether it has a BGA,
/// its images, which the state gives once they are published, and its
/// length, a full play's remaining time, and its best and target.
const CHOSEN_LEVEL: u8 = 1;
const CHOSEN_DIFFICULTY: u8 = 2;
const CHOSEN_BGA: u8 = 4;
const CHOSEN_IMAGES: u8 = 8;
const CHOSEN_LENGTH: u8 = 16;
const CHOSEN_REMAINING: u8 = 32;
pub(crate) const CHOSEN_SCORE: u8 = 64;

/// The chosen chart's datum [`LoadingField::Chosen`] field `slot` reads.
const fn chosen_bit(slot: u16) -> u8 {
    match slot {
        field::CHART_LEVEL | field::CHART_LEVEL_VALID => CHOSEN_LEVEL,
        field::CHART_DIFFICULTY | field::CHART_DIFFICULTY_VALID => CHOSEN_DIFFICULTY,
        field::CHART_STAGEFILE | field::CHART_BACKBMP => CHOSEN_IMAGES,
        field::CHART_LENGTH_MS => CHOSEN_LENGTH,
        field::TIME_REMAINING_S => CHOSEN_REMAINING,
        field::BEST_EX
        | field::TARGET_EX
        | field::BEST_RATE_BP
        | field::TARGET_RATE_BP
        | field::BEST_VALID
        | field::BEST_RATE_PPM
        | field::BEST_REACHED
        | field::TARGET_REACHED => CHOSEN_SCORE,
        _ => CHOSEN_BGA,
    }
}

/// Built-in timer `slot`'s class while loading: `loading` and `screen`
/// run from the lifetime's origin, every other built-in is off; `None`
/// past the built-in timers (a `when` timer is live).
#[must_use]
pub const fn loading_timer(slot: u16) -> Option<LoadingTimer> {
    match slot {
        timer::LOADING | timer::SCREEN => Some(LoadingTimer::Live),
        s if s < timer::BUILTIN => Some(LoadingTimer::Off),
        _ => None,
    }
}

/// What a program needs to be evaluated while loading, from its read set.
/// It reads only live fields and settings when it needs nothing.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Need {
    /// It reads a descriptor field: evaluated while a descriptor is given.
    descriptor: bool,
    /// The chosen chart's data it reads ([`CHOSEN_LEVEL`] and the others):
    /// evaluated while the frame gives each.
    chosen: u8,
    /// It reads an unavailable field: never evaluated while loading.
    never: bool,
}

impl Need {
    /// What `p` needs; nothing for no program.
    pub(crate) fn of(p: Option<&Program>) -> Self {
        p.into_iter()
            .flat_map(Program::fields)
            .fold(Self::default(), |need, slot| {
                need.and(Self::of_class(loading_field(slot), chosen_bit(slot)))
            })
    }

    /// What reading a value of `class` needs, `chosen` the chosen chart's
    /// datum a [`LoadingField::Chosen`] one reads; never met for no class.
    pub(crate) const fn of_class(class: Option<LoadingField>, chosen: u8) -> Self {
        let none = Self {
            descriptor: false,
            chosen: 0,
            never: false,
        };
        match class {
            Some(LoadingField::Live | LoadingField::Setting | LoadingField::Before) => none,
            Some(LoadingField::Descriptor) => Self {
                descriptor: true,
                ..none
            },
            Some(LoadingField::Chosen) => Self { chosen, ..none },
            Some(LoadingField::Unavailable) | None => Self {
                never: true,
                ..none
            },
        }
    }

    /// What it and `other` need together.
    pub(crate) const fn and(self, other: Self) -> Self {
        Self {
            descriptor: self.descriptor || other.descriptor,
            chosen: self.chosen | other.chosen,
            never: self.never || other.never,
        }
    }

    /// Whether it is met in a frame that gives a descriptor or not, and
    /// the chosen chart's data `chosen` ([`LoadingFrame::chosen`]).
    pub(crate) const fn met(self, descriptor: bool, chosen: u8) -> bool {
        !self.never && (descriptor || !self.descriptor) && self.chosen & !chosen == 0
    }
}

/// The shown gauge as the loading state knows it, from the chosen play
/// preset: its rule's start, never a value the evaluator gave.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LoadingGauge {
    /// Which of the preset's gauges it is: the selection's identity.
    pub index: usize,
    /// The images a `gauge` widget draws it with, and `gauge.kind`.
    pub look: GaugeLook,
    /// The value a whole-chart attempt starts it at, which `gauge` reads
    /// and a `gauge` widget draws while loading.
    pub start: GaugeValue,
    /// Its maximum, against which its segments are cut.
    pub max: GaugeValue,
    /// Where its segments change from below the border to at or above it.
    pub border: GaugeValue,
}

impl LoadingGauge {
    /// Gauge `index` of a preset, from its descriptor.
    #[must_use]
    pub const fn of(index: usize, desc: &GaugeDesc) -> Self {
        Self {
            index,
            look: desc.look,
            start: desc.start,
            max: desc.max,
            border: desc.border,
        }
    }
}

/// The speed readouts of a loading frame (design.md "Rendering and
/// Skins", the loading frame's speed readouts): the chosen chart's tempo
/// and the hi-speed and durations its attempt's preparation would give,
/// as a play's [`FrameReadouts`](crate::FrameReadouts) and
/// [`PlayContext::bpm_range`](crate::PlayContext::bpm_range) give them;
/// `None` where unknown.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LoadingReadouts {
    /// The initial tempo at the practice speed, in floored hundredths of
    /// a BPM, as
    /// [`FrameReadouts::bpm_current_x100`](crate::FrameReadouts::bpm_current_x100)
    /// gives it before chart time 0.
    pub bpm_current_x100: Option<u32>,
    /// The chosen chart's original tempo range, as
    /// [`PlayContext::bpm_range`](crate::PlayContext::bpm_range); one out
    /// of order or past the maximum refuses the build.
    pub bpm_range: Option<BpmRange>,
    /// The source hi-speed, as
    /// [`FrameReadouts::hispeed_x100`](crate::FrameReadouts::hispeed_x100).
    pub hispeed_x100: Option<u32>,
    /// The current duration, as
    /// [`FrameReadouts::duration`](crate::FrameReadouts::duration).
    pub duration: Option<DurationRatio>,
    /// The duration variants, as
    /// [`FrameReadouts::duration_variants`](crate::FrameReadouts::duration_variants).
    pub duration_variants: [Option<DurationRatio>; 8],
}

impl LoadingReadouts {
    /// Every speed readout unknown: a frame without settings or tempos.
    pub const UNAVAILABLE: Self = Self {
        bpm_current_x100: None,
        bpm_range: None,
        hispeed_x100: None,
        duration: None,
        duration_variants: [None; 8],
    };
}

/// The best and the target a loading frame shows (design.md "Rendering and
/// Skins", score figures): the values READY's first frame gives them, for
/// a play whose target count is known before its chart is read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LoadingScore {
    /// The best EX score, 0 without one.
    pub best: u32,
    /// The target EX score.
    pub target: u32,
    /// The attempt's targets, the rates' `n`.
    pub targets: u32,
}

impl LoadingScore {
    const NONE: Self = Self {
        best: 0,
        target: 0,
        targets: 0,
    };

    fn inputs(self) -> ScoreInputs<'static> {
        ScoreInputs {
            ex: 0,
            judged: 0,
            targets: u64::from(self.targets),
            updated: false,
            best: self.best,
            pace: None,
            target: self.target,
            random: false,
        }
    }
}

/// What one loading frame gives the skin.
#[derive(Clone, Copy, Debug)]
pub struct LoadingFrame<'a> {
    /// The frame's time on the loading clock: timers age on it.
    pub now: TimeUs,
    /// The load: its origin, from which `loading` and `screen` run, and
    /// its progress in %, clamped to 0..=100.
    pub load: LoadState,
    /// The render target's size in pixels.
    pub target: [u32; 2],
    /// The player's layout.
    pub layout: &'a Layout,
    /// The hi-speed and the effective covers the lanes and paint follow.
    pub lanes: LaneView,
    /// The stored cover settings: each effective amount in `lanes` must be
    /// its setting while that cover is on and 0 while it is off, else the
    /// build is refused.
    pub covers: CoverSettings,
    /// The display offset, as [`SkinFrame::display_offset`](crate::SkinFrame::display_offset).
    pub display_offset: TimeUs,
    /// The speed policy's hi-speed fix, as
    /// [`FrameReadouts::fix_hispeed`](crate::FrameReadouts::fix_hispeed):
    /// above 4 the build is refused.
    pub fix_hispeed: u8,
    /// The speed readouts: out of range, the build is refused.
    pub readouts: LoadingReadouts,
    /// The shown gauge's descriptor; `None` leaves what depends on it
    /// undrawn.
    pub gauge: Option<LoadingGauge>,
    /// The chosen chart's play level, never a previous attempt's; `None`
    /// leaves what depends on it undrawn.
    pub play_level: Option<i32>,
    /// The chosen chart's difficulty, from 1 to 5 and 0 for any other or
    /// none, as [`ChartMetadata::difficulty`]; `None` leaves what depends on
    /// it undrawn.
    pub difficulty: Option<u8>,
    /// Whether the chosen chart has a BGA, as [`ChartMetadata::bga`];
    /// `None` leaves what depends on it undrawn.
    pub bga: Option<bool>,
    /// The chosen chart's length at 1×, as its library entry summarizes
    /// it (`chart.length_ms`); `None` leaves what depends on it undrawn.
    pub length: Option<TimeUs>,
    /// A full play's length from chart time 0 to its finish point, as far
    /// as the chosen chart's library entry gives it: the time READY holds
    /// `time.remaining_s` at, which the frame gives rounded up to whole
    /// seconds as a play's frame does (design.md "Rendering and Skins",
    /// play readouts). `None` (a practice Start, a chart without a library
    /// length) leaves what depends on it undrawn.
    pub remaining: Option<TimeUs>,
    /// The best and the target; `None` leaves what depends on them
    /// undrawn.
    pub score: Option<LoadingScore>,
    /// Whether the attempt being loaded is autoplay.
    pub autoplay: bool,
    /// The lane option the chart is loaded with, as
    /// [`PlayContext::lane_option`](crate::PlayContext::lane_option).
    pub lane_option: u8,
    /// The application's readouts, as [`SkinFrame::app`](crate::SkinFrame::app).
    pub app: AppReadouts,
    /// The turntable's angle, as [`SkinFrame::turntable`](crate::SkinFrame::turntable).
    pub turntable: i32,
}

impl LoadingFrame<'_> {
    /// The chosen chart's data this frame gives, as [`Need`] reads them.
    pub(crate) const fn chosen(&self) -> u8 {
        let [_, difficulty, _, _, _, bga, _, _] = chart_fields(self.meta());
        let level = if level_fields(self.play_level).1 != 0 {
            CHOSEN_LEVEL
        } else {
            0
        };
        level
            | if difficulty != 0 {
                CHOSEN_DIFFICULTY
            } else {
                0
            }
            | if bga != 0 { CHOSEN_BGA } else { 0 }
            | if self.length.is_some() {
                CHOSEN_LENGTH
            } else {
                0
            }
            | if self.remaining.is_some() {
                CHOSEN_REMAINING
            } else {
                0
            }
            | if self.score.is_some() {
                CHOSEN_SCORE
            } else {
                0
            }
    }

    /// The chosen chart's metadata as the frame gives it: no total and no
    /// class, which come with the attempt.
    const fn meta(&self) -> ChartMetadata {
        ChartMetadata {
            difficulty: self.difficulty,
            bga: self.bga,
            ..ChartMetadata::UNKNOWN
        }
    }
}

/// The loading runtime's state as of its last build: every timer's start
/// and reading, the fields, and the installed text lines.
/// [`Skin::prepare_loading`](crate::Skin::prepare_loading) makes a fresh
/// one.
#[derive(Clone, Debug)]
pub struct Loading {
    /// The error of a refused build, which every later build returns.
    poisoned: Option<BuildError>,
    /// Per timer slot (built-in, then `when`): its start, `None` while off.
    starts: Box<[Option<TimeUs>]>,
    /// Per timer slot: elapsed ms, or [`TIMER_OFF`].
    ms: Box<[i32]>,
    fields: [i32; field::COUNT],
    /// The score rates its ratio bars draw, in [`ScoreRate::ALL`]'s order.
    ratios: [Option<Ratio>; 6],
    scratch: Side,
    /// The installed rasterized lines, one per text slot.
    text: TextTable,
    /// The installed bitmap lines, one per text slot.
    bitmap: Box<[Option<GlyphLine>]>,
    /// The chart images published for this state's installation; `None`
    /// while they are unavailable. Kept by [`reset`](Self::reset): they
    /// belong to the installation, and the caller replaces them.
    chart: Option<ChartTable>,
    /// The live key of the array its frames draw from, set by the frame's
    /// renderer before each build.
    chart_live: Option<ChartKey>,
    /// What each skin movie's destinations show, set by the frame's
    /// renderer before each build.
    movies: crate::movie::MovieShows,
}

impl Loading {
    /// A state with no timer and no text slot, which a selection skin
    /// gives: every build of it is refused.
    pub(crate) fn inert(scratch: Side) -> Self {
        Self {
            poisoned: None,
            starts: Box::default(),
            ms: Box::default(),
            fields: [0; field::COUNT],
            ratios: [None; 6],
            scratch,
            text: TextTable::new(Vec::new()),
            bitmap: Box::default(),
            chart: None,
            chart_live: None,
            movies: crate::movie::MovieShows::default(),
        }
    }

    /// A fresh state with `whens` `when` timers and `text_slots` empty
    /// text slots, its lanes laid out for `scratch`.
    pub(crate) fn new(whens: usize, text_slots: usize, scratch: Side) -> Self {
        let slots = usize::from(timer::BUILTIN).saturating_add(whens);
        Self {
            poisoned: None,
            starts: vec![None; slots].into_boxed_slice(),
            ms: vec![TIMER_OFF; slots].into_boxed_slice(),
            fields: [0; field::COUNT],
            ratios: [None; 6],
            scratch,
            text: TextTable::new(vec![None; text_slots]),
            bitmap: vec![None; text_slots].into_boxed_slice(),
            chart: None,
            chart_live: None,
            movies: crate::movie::MovieShows::default(),
        }
    }

    /// Sets the chart images its frames draw and whose fields they give:
    /// `None` makes them unavailable (S10-12 design §5.3, the first step
    /// of a publication), `Some` available, an absent entry drawing nothing
    /// and reading false. Allocates nothing.
    pub fn set_chart_images(&mut self, table: Option<ChartTable>) {
        self.chart = table;
    }

    /// The chart images set for it; `None` while unavailable.
    #[must_use]
    pub fn chart_images(&self) -> Option<&ChartTable> {
        self.chart.as_ref()
    }

    /// Sets the live key of the array its next frames draw from: the
    /// frame's renderer sets it before each build, from its own state.
    /// Allocates nothing.
    pub fn set_chart_live(&mut self, live: Option<ChartKey>) {
        self.chart_live = live;
    }

    /// Sets what each skin movie's destinations show in its next frames:
    /// the frame's renderer sets it before each build, from the movies'
    /// preparation. Allocates nothing.
    pub fn set_movies(&mut self, movies: crate::movie::MovieShows) {
        self.movies = movies;
    }

    /// What each skin movie's destinations show.
    pub(crate) const fn movies(&self) -> &crate::movie::MovieShows {
        &self.movies
    }

    /// The chart images its frames draw: the table set for it when it
    /// describes the live array ([`ChartTable::drawable`]); `None`, which
    /// is unavailable, otherwise.
    pub(crate) fn drawable_chart(&self) -> Option<&ChartTable> {
        self.chart.as_ref().filter(|t| t.drawable(self.chart_live))
    }

    /// The chosen chart's data `frame` gives, and its images once they
    /// are available ([`Need::met`]).
    pub(crate) fn chosen(&self, frame: &LoadingFrame<'_>) -> u8 {
        frame.chosen()
            | if self.drawable_chart().is_some() {
                CHOSEN_IMAGES
            } else {
                0
            }
    }

    /// Starts the state afresh in place, as
    /// [`Skin::prepare_loading`](crate::Skin::prepare_loading) makes it:
    /// no refusal, every timer off, every field 0 and every text slot
    /// empty, its lanes still laid out for the same scratch side. Its
    /// buffers are kept, so it allocates nothing.
    pub fn reset(&mut self) {
        self.poisoned = None;
        self.starts.iter_mut().for_each(|s| *s = None);
        self.ms.iter_mut().for_each(|m| *m = TIMER_OFF);
        self.fields = [0; field::COUNT];
        self.ratios = [None; 6];
        self.text.clear();
        self.bitmap.iter_mut().for_each(|b| *b = None);
    }

    /// The bytes this state holds, itself and every buffer it owns. For a
    /// memory witness; it allocates nothing.
    #[must_use]
    pub fn resident_bytes(&self) -> u64 {
        let bytes = size_of::<Self>()
            + size_of_val(&*self.starts)
            + size_of_val(&*self.ms)
            + self.text.heap_bytes()
            + glyphs::lines_bytes(&self.bitmap);
        u64::try_from(bytes).unwrap_or(u64::MAX)
    }

    /// Timer `slot`'s start as of the last build, `None` while off.
    #[must_use]
    pub fn timer(&self, slot: u16) -> Option<TimeUs> {
        self.starts().at(usize::from(slot))
    }

    /// The fields and timer readings as of the last build.
    #[must_use]
    pub fn state(&self) -> State<'_> {
        State {
            fields: &self.fields,
            timers: &self.ms,
        }
    }

    /// The error a build refused with, which every later build returns.
    #[must_use]
    pub fn refused(&self) -> Option<BuildError> {
        self.poisoned
    }

    /// Score rate `rate` as of the last build.
    pub(crate) fn score_ratio(&self, rate: ScoreRate) -> Option<Ratio> {
        self.ratios.get(rate.index()).copied().flatten()
    }

    pub(crate) fn starts(&self) -> Starts<'_> {
        Starts(&self.starts)
    }

    pub(crate) fn slots(&self) -> usize {
        self.ms.len()
    }

    pub(crate) fn scratch(&self) -> Side {
        self.scratch
    }

    pub(crate) fn text(&self) -> &TextTable {
        &self.text
    }

    pub(crate) fn text_mut(&mut self) -> &mut TextTable {
        &mut self.text
    }

    pub(crate) fn bitmap(&self) -> &[Option<GlyphLine>] {
        &self.bitmap
    }

    pub(crate) fn bitmap_mut(&mut self) -> &mut [Option<GlyphLine>] {
        &mut self.bitmap
    }

    /// Fills this frame's fields and timers: the frame's progress,
    /// settings, speed readouts and descriptor into the fields, `loading` and `screen` from
    /// the origin with every other built-in off, then each `when` timer,
    /// whose condition reads false while `whens_need` is not met.
    ///
    /// A refused state, or covers, a hi-speed fix, speed readouts or
    /// application readouts [`Play::build`](crate::Skin::build) would
    /// refuse, is refused before
    /// anything changes, and the state is refused with that error from
    /// then on.
    pub(crate) fn fill(
        &mut self,
        frame: &LoadingFrame<'_>,
        whens: &[Program],
        whens_need: &[Need],
    ) -> Result<(), BuildError> {
        if let Some(e) = self.poisoned {
            return Err(e);
        }
        let r = &frame.readouts;
        let (Some(c), Some(settings), Some(app), Some(sp)) = (
            covers(&frame.lanes, &frame.covers),
            settings_fields(frame.display_offset, frame.fix_hispeed),
            app_fields(&frame.app),
            speed_fields(
                r.bpm_current_x100,
                r.bpm_range,
                r.hispeed_x100,
                r.duration,
                &r.duration_variants,
            ),
        ) else {
            self.poisoned = Some(BuildError::InvalidReadouts);
            return Err(BuildError::InvalidReadouts);
        };
        let gauge = frame.gauge;
        // Unavailable fields are never read (`Need`); they hold 0.
        let mut fields = [0; field::COUNT];
        let mut set = |slot: u16, v: i32| {
            if let Some(f) = fields.get_mut(usize::from(slot)) {
                *f = v;
            }
        };
        set(field::LOAD_PERCENT, frame.load.percent.clamp(0, 100));
        set(field::RATE_CURRENT_BP, RATE_BASIS_POINTS);
        if let Some(s) = frame.score {
            for (slot, v) in (field::BEST_EX..).zip(score_figures(s.inputs())) {
                set(slot, v);
            }
        }
        let look = gauge.map_or(GaugeLook::Normal, |g| g.look);
        set(field::GAUGE, gauge.map_or(0, |g| gauge_permille(g.start)));
        set(field::GAUGE_KIND, look.schema_value());
        set(field::GAUGE_VALID, i32::from(gauge.is_some()));
        for (slot, v) in (field::BPM_CURRENT_X100..).zip([
            sp.bpm_current,
            sp.bpm_min,
            sp.bpm_max,
            sp.bpm_current_valid,
            sp.bpm_range_valid,
        ]) {
            set(slot, v);
        }
        for (slot, v) in (field::HISPEED_X100..).zip([
            sp.hispeed,
            sp.hispeed_valid,
            sp.duration_ms,
            sp.green,
            sp.duration_valid,
        ]) {
            set(slot, v);
        }
        for (slot, v) in (field::DURATION_VARIANTS..).zip(sp.variants.into_iter().flatten()) {
            set(slot, v);
        }
        set(field::COVER_PERMILLE, c.cover);
        set(field::LIFT_PERMILLE, c.lift);
        set(field::HIDDEN_PERMILLE, c.hidden);
        set(field::COVER_ABSOLUTE_PERMILLE, c.absolute);
        set(field::COVER_ENABLED, c.cover_enabled);
        set(field::LIFT_ENABLED, c.lift_enabled);
        set(field::HIDDEN_ENABLED, c.hidden_enabled);
        set(field::COVER_ADJUSTING, c.adjusting);
        let (level, level_valid) = level_fields(frame.play_level);
        set(field::CHART_LEVEL, level);
        set(field::CHART_LEVEL_VALID, level_valid);
        set(field::AUTOPLAY, i32::from(frame.autoplay));
        set(
            field::LANE_OPTION,
            i32::from(frame.lane_option).min(crate::LANE_OPTION_MAX),
        );
        for (slot, v) in (field::CHART_DIFFICULTY..).zip(chart_fields(frame.meta())) {
            set(slot, v);
        }
        for (slot, v) in (field::DISPLAY_OFFSET_MS..).zip(settings) {
            set(slot, v);
        }
        for (slot, v) in (field::APP_FPS..).zip(app) {
            set(slot, v);
        }
        if let Some(l) = frame.length {
            set(field::CHART_LENGTH_MS, length_ms(l));
        }
        if let Some(r) = frame.remaining {
            set(field::TIME_REMAINING_S, remaining_s(r));
        }
        if let Some(t) = self.drawable_chart() {
            set(
                field::CHART_STAGEFILE,
                i32::from(t.present(ChartImage::Stage)),
            );
            set(field::CHART_BACKBMP, i32::from(t.present(ChartImage::Back)));
        }
        self.fields = fields;
        self.ratios = score_ratios(frame.score.unwrap_or(LoadingScore::NONE).inputs());
        for (slot, start) in (0..timer::BUILTIN).zip(self.starts.iter_mut()) {
            *start = match loading_timer(slot) {
                Some(LoadingTimer::Live) => Some(frame.load.since),
                Some(LoadingTimer::Off) | None => None,
            };
        }
        let descriptor = gauge.is_some();
        let chosen = self.chosen(frame);
        read_timers(
            frame.now,
            &self.fields,
            &mut self.starts,
            &mut self.ms,
            whens,
            |i| whens_need.get(i).is_some_and(|n| n.met(descriptor, chosen)),
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::{FIELDS, LoadingField, LoadingTimer, loading_field, loading_timer};
    use crate::play::schema::{PLAY, field, timer};

    /// The table classes every field and timer of the schema, and the
    /// classes are the ones stage3.md R3 lists.
    #[test]
    fn every_field_and_timer_has_a_loading_class() {
        assert_eq!(FIELDS.len(), PLAY.fields.len());
        let class = |name: &str| PLAY.field(name).and_then(|(s, _)| loading_field(s));
        let live = [
            "load.percent",
            "autoplay",
            "lane_option",
            "app.fps",
            "clock.year",
            "clock.month",
            "clock.day",
            "clock.hour",
            "clock.minute",
            "clock.second",
            "app.uptime_h",
            "app.uptime_m",
            "app.uptime_s",
            "bpm.current_x100",
            "bpm.min_x100",
            "bpm.max_x100",
            "bpm.current_valid",
            "bpm.range_valid",
            "hispeed.x100",
            "hispeed.valid",
            "duration.ms",
            "duration.green",
            "duration.valid",
        ];
        for name in live {
            assert_eq!(class(name), Some(LoadingField::Live), "{name}");
        }
        // The duration variants are the frame's speed readouts too.
        let variant = |f: &str| f.starts_with("duration.") && f.matches('.').count() == 3;
        let variants: Vec<&str> = PLAY
            .fields
            .iter()
            .map(|f| f.name)
            .filter(|f| variant(f))
            .collect();
        assert_eq!(variants.len(), 24);
        for name in &variants {
            assert_eq!(class(name), Some(LoadingField::Live), "{name}");
        }
        let chosen = [
            "chart.level",
            "chart.level_valid",
            "chart.difficulty",
            "chart.difficulty_valid",
            "chart.bga",
            "chart.bga_valid",
            "chart.stagefile",
            "chart.backbmp",
            "chart.length_ms",
            "time.remaining_s",
            "best.ex",
            "target.ex",
            "best.rate_bp",
            "target.rate_bp",
            "best.valid",
            "best.rate_ppm",
            "best.reached",
            "target.reached",
        ];
        for name in chosen {
            assert_eq!(class(name), Some(LoadingField::Chosen), "{name}");
        }
        for name in ["gauge", "gauge.kind", "gauge.valid"] {
            assert_eq!(class(name), Some(LoadingField::Descriptor), "{name}");
        }
        let settings = [
            "cover.permille",
            "lift.permille",
            "hidden.permille",
            "cover.absolute_permille",
            "cover.enabled",
            "lift.enabled",
            "hidden.enabled",
            "cover.adjusting",
            "display_offset.ms",
            "settings.fix_hispeed",
        ];
        for name in settings {
            assert_eq!(class(name), Some(LoadingField::Setting), "{name}");
        }
        assert_eq!(class("time.progress_ppm"), Some(LoadingField::Before));
        // The values a play starts at read their READY value.
        let mut before: Vec<String> = [
            "combo",
            "max_combo",
            "ex_score",
            "bp",
            "point",
            "rate.current_bp",
            "rate.whole_bp",
            "count.fast",
            "count.slow",
            "best.diff",
            "target.diff",
        ]
        .map(str::to_owned)
        .into();
        for k in ["perfect", "great", "good", "bad", "poor", "empty_poor"] {
            before.push(format!("count.{k}"));
            before.push(format!("count.early.{k}"));
            before.push(format!("count.late.{k}"));
        }
        for k in 0..8 {
            before.push(format!("rank.current.{k}"));
            before.push(format!("rank.whole.{k}"));
        }
        for name in &before {
            assert_eq!(class(name), Some(LoadingField::Before), "{name}");
        }
        for name in ["notes", "chart.notes", "time.elapsed_s"] {
            assert_eq!(class(name), Some(LoadingField::Unavailable), "{name}");
        }
        for f in PLAY.fields {
            let named = ["gauge", "gauge.kind", "gauge.valid", "time.progress_ppm"]
                .contains(&f.name)
                || live.contains(&f.name)
                || variants.contains(&f.name)
                || before.iter().any(|b| b == f.name)
                || chosen.contains(&f.name)
                || settings.contains(&f.name);
            if !named {
                assert_eq!(class(f.name), Some(LoadingField::Unavailable), "{}", f.name);
            }
        }
        assert_eq!(loading_field(field::GAUGE), Some(LoadingField::Descriptor));
        for slot in [
            field::BPM_CHANGE,
            field::BPM_CHANGE_VALID,
            field::JUDGE_RECENT_MS,
            field::JUDGE_RECENT_IMPERFECT,
            field::CHART_TOTAL,
            field::CHART_TOTAL_VALID,
            field::CHART_JUDGE_CLASS,
            field::CHART_JUDGE_CLASS_VALID,
            field::CHART_MAIN_BPM,
            field::CHART_MAIN_BPM_VALID,
        ] {
            assert_eq!(loading_field(slot), Some(LoadingField::Unavailable));
        }
        assert_eq!(loading_field(u16::try_from(field::COUNT).unwrap()), None);
        for (i, t) in PLAY.timers.iter().enumerate() {
            let slot = u16::try_from(i).unwrap();
            let want = if matches!(t.name, "loading" | "screen") {
                LoadingTimer::Live
            } else {
                LoadingTimer::Off
            };
            assert_eq!(loading_timer(slot), Some(want), "{}", t.name);
        }
        assert_eq!(loading_timer(timer::FADEOUT), Some(LoadingTimer::Off));
        assert_eq!(loading_timer(timer::BUILTIN), None);
    }

    /// A ratio bar's score rate reads as its fields do while loading: the
    /// best's and the target's own rates are the frame's, the others are
    /// 0 until the first judgment.
    #[test]
    fn score_rates_have_their_fields_loading_classes() {
        use crate::widget::ratio_bar::ScoreRate;
        for (rate, want) in [
            (ScoreRate::Current, LoadingField::Before),
            (ScoreRate::Judged, LoadingField::Before),
            (ScoreRate::PacedBest, LoadingField::Before),
            (ScoreRate::Best, LoadingField::Chosen),
            (ScoreRate::PacedTarget, LoadingField::Before),
            (ScoreRate::Target, LoadingField::Chosen),
        ] {
            assert_eq!(super::loading_rate(rate), want, "{rate:?}");
        }
    }
}
