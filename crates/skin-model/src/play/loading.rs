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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LoadingField {
    Live,
    Setting,
    Descriptor,
    Chosen,
    Before,
    Unavailable,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LoadingTimer {
    Live,
    Off,
}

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
        Before,      // rate.current_bp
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
        Live,        // duration.current.covered.ms
        Live,        // duration.current.covered.green
        Live,        // duration.current.covered.valid
        Live,        // duration.current.uncovered.ms
        Live,        // duration.current.uncovered.green
        Live,        // duration.current.uncovered.valid
        Live,        // duration.main.covered.ms
        Live,        // duration.main.covered.green
        Live,        // duration.main.covered.valid
        Live,        // duration.main.uncovered.ms
        Live,        // duration.main.uncovered.green
        Live,        // duration.main.uncovered.valid
        Live,        // duration.min.covered.ms
        Live,        // duration.min.covered.green
        Live,        // duration.min.covered.valid
        Live,        // duration.min.uncovered.ms
        Live,        // duration.min.uncovered.green
        Live,        // duration.min.uncovered.valid
        Live,        // duration.max.covered.ms
        Live,        // duration.max.covered.green
        Live,        // duration.max.covered.valid
        Live,        // duration.max.uncovered.ms
        Live,        // duration.max.uncovered.green
        Live,        // duration.max.uncovered.valid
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
        Unavailable, // bpm.change
        Unavailable, // bpm.change_valid
        Chosen,      // chart.level
        Chosen,      // chart.level_valid
        Live,        // autoplay
        Unavailable, // judge.recent_ms
        Unavailable, // judge.recent_imperfect
        Unavailable, // judge.lane.0
        Unavailable, // judge.lane.1
        Unavailable, // judge.lane.2
        Unavailable, // judge.lane.3
        Unavailable, // judge.lane.4
        Unavailable, // judge.lane.5
        Unavailable, // judge.lane.6
        Unavailable, // judge.lane.7
        Before,      // time.progress_ppm
        Chosen,      // chart.difficulty
        Chosen,      // chart.difficulty_valid
        Unavailable, // chart.total
        Unavailable, // chart.total_valid
        Chosen,      // chart.bga
        Chosen,      // chart.bga_valid
        Unavailable, // chart.judge_class
        Unavailable, // chart.judge_class_valid
        Before,      // point
        Chosen,      // chart.stagefile
        Chosen,      // chart.backbmp
        Chosen,      // best.ex
        Chosen,      // target.ex
        Before,      // best.diff
        Before,      // target.diff
        Chosen,      // best.rate_bp
        Chosen,      // target.rate_bp
        Chosen,      // best.valid
        Chosen,      // best.rate_ppm
        Chosen,      // best.reached
        Chosen,      // target.reached
        Before,      // rank.current.0
        Before,      // rank.current.1
        Before,      // rank.current.2
        Before,      // rank.current.3
        Before,      // rank.current.4
        Before,      // rank.current.5
        Before,      // rank.current.6
        Before,      // rank.current.7
        Before,      // rank.whole.0
        Before,      // rank.whole.1
        Before,      // rank.whole.2
        Before,      // rank.whole.3
        Before,      // rank.whole.4
        Before,      // rank.whole.5
        Before,      // rank.whole.6
        Before,      // rank.whole.7
        Setting,     // display_offset.ms
        Setting,     // settings.fix_hispeed
        Live,        // app.fps
        Live,        // clock.year
        Live,        // clock.month
        Live,        // clock.day
        Live,        // clock.hour
        Live,        // clock.minute
        Live,        // clock.second
        Live,        // app.uptime_h
        Live,        // app.uptime_m
        Live,        // app.uptime_s
        Unavailable, // chart.main_bpm
        Unavailable, // chart.main_bpm_valid
        Chosen,      // chart.length_ms
        Unavailable, // chart.notes
        Live,        // lane_option
        Unavailable, // replay
    ]
};

#[must_use]
pub const fn loading_rate(rate: ScoreRate) -> LoadingField {
    match rate {
        ScoreRate::Best | ScoreRate::Target => LoadingField::Chosen,
        ScoreRate::Current | ScoreRate::Judged | ScoreRate::PacedBest | ScoreRate::PacedTarget => {
            LoadingField::Before
        }
    }
}

#[must_use]
pub fn loading_field(slot: u16) -> Option<LoadingField> {
    FIELDS.get(usize::from(slot)).copied()
}

const CHOSEN_LEVEL: u8 = 1;
const CHOSEN_DIFFICULTY: u8 = 2;
const CHOSEN_BGA: u8 = 4;
const CHOSEN_IMAGES: u8 = 8;
const CHOSEN_LENGTH: u8 = 16;
const CHOSEN_REMAINING: u8 = 32;
pub(crate) const CHOSEN_SCORE: u8 = 64;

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

#[must_use]
pub const fn loading_timer(slot: u16) -> Option<LoadingTimer> {
    match slot {
        timer::LOADING | timer::SCREEN => Some(LoadingTimer::Live),
        s if s < timer::BUILTIN => Some(LoadingTimer::Off),
        _ => None,
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Need {
    descriptor: bool,
    chosen: u8,
    never: bool,
}

impl Need {
    pub(crate) fn of(p: Option<&Program>) -> Self {
        p.into_iter()
            .flat_map(Program::fields)
            .fold(Self::default(), |need, slot| {
                need.and(Self::of_class(loading_field(slot), chosen_bit(slot)))
            })
    }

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

    pub(crate) const fn and(self, other: Self) -> Self {
        Self {
            descriptor: self.descriptor || other.descriptor,
            chosen: self.chosen | other.chosen,
            never: self.never || other.never,
        }
    }

    pub(crate) const fn met(self, descriptor: bool, chosen: u8) -> bool {
        !self.never && (descriptor || !self.descriptor) && self.chosen & !chosen == 0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LoadingGauge {
    pub index: usize,
    pub look: GaugeLook,
    pub start: GaugeValue,
    pub max: GaugeValue,
    pub border: GaugeValue,
}

impl LoadingGauge {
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LoadingReadouts {
    pub bpm_current_x100: Option<u32>,
    pub bpm_range: Option<BpmRange>,
    pub hispeed_x100: Option<u32>,
    pub duration: Option<DurationRatio>,
    pub duration_variants: [Option<DurationRatio>; 8],
}

impl LoadingReadouts {
    pub const UNAVAILABLE: Self = Self {
        bpm_current_x100: None,
        bpm_range: None,
        hispeed_x100: None,
        duration: None,
        duration_variants: [None; 8],
    };
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LoadingScore {
    pub best: u32,
    pub target: u32,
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

#[derive(Clone, Copy, Debug)]
pub struct LoadingFrame<'a> {
    pub now: TimeUs,
    pub load: LoadState,
    pub target: [u32; 2],
    pub layout: &'a Layout,
    pub lanes: LaneView,
    pub covers: CoverSettings,
    pub display_offset: TimeUs,
    pub fix_hispeed: u8,
    pub readouts: LoadingReadouts,
    pub gauge: Option<LoadingGauge>,
    pub play_level: Option<i32>,
    pub difficulty: Option<u8>,
    pub bga: Option<bool>,
    pub length: Option<TimeUs>,
    pub remaining: Option<TimeUs>,
    pub score: Option<LoadingScore>,
    pub autoplay: bool,
    pub lane_option: u8,
    pub app: AppReadouts,
    pub turntable: i32,
}

impl LoadingFrame<'_> {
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

    const fn meta(&self) -> ChartMetadata {
        ChartMetadata {
            difficulty: self.difficulty,
            bga: self.bga,
            ..ChartMetadata::UNKNOWN
        }
    }
}

#[derive(Clone, Debug)]
pub struct Loading {
    poisoned: Option<BuildError>,
    starts: Box<[Option<TimeUs>]>,
    ms: Box<[i32]>,
    fields: [i32; field::COUNT],
    ratios: [Option<Ratio>; 6],
    scratch: Side,
    text: TextTable,
    bitmap: Box<[Option<GlyphLine>]>,
    chart: Option<ChartTable>,
    chart_live: Option<ChartKey>,
    movies: crate::movie::MovieShows,
}

impl Loading {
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

    pub fn set_chart_images(&mut self, table: Option<ChartTable>) {
        self.chart = table;
    }

    #[must_use]
    pub fn chart_images(&self) -> Option<&ChartTable> {
        self.chart.as_ref()
    }

    pub fn set_chart_live(&mut self, live: Option<ChartKey>) {
        self.chart_live = live;
    }

    pub fn set_movies(&mut self, movies: crate::movie::MovieShows) {
        self.movies = movies;
    }

    pub(crate) const fn movies(&self) -> &crate::movie::MovieShows {
        &self.movies
    }

    pub(crate) fn drawable_chart(&self) -> Option<&ChartTable> {
        self.chart.as_ref().filter(|t| t.drawable(self.chart_live))
    }

    pub(crate) fn chosen(&self, frame: &LoadingFrame<'_>) -> u8 {
        frame.chosen()
            | if self.drawable_chart().is_some() {
                CHOSEN_IMAGES
            } else {
                0
            }
    }

    pub fn reset(&mut self) {
        self.poisoned = None;
        self.starts.iter_mut().for_each(|s| *s = None);
        self.ms.iter_mut().for_each(|m| *m = TIMER_OFF);
        self.fields = [0; field::COUNT];
        self.ratios = [None; 6];
        self.text.clear();
        self.bitmap.iter_mut().for_each(|b| *b = None);
    }

    #[must_use]
    pub fn resident_bytes(&self) -> u64 {
        let bytes = size_of::<Self>()
            + size_of_val(&*self.starts)
            + size_of_val(&*self.ms)
            + self.text.heap_bytes()
            + glyphs::lines_bytes(&self.bitmap);
        u64::try_from(bytes).unwrap_or(u64::MAX)
    }

    #[must_use]
    pub fn timer(&self, slot: u16) -> Option<TimeUs> {
        self.starts().at(usize::from(slot))
    }

    #[must_use]
    pub fn state(&self) -> State<'_> {
        State {
            fields: &self.fields,
            timers: &self.ms,
        }
    }

    #[must_use]
    pub fn refused(&self) -> Option<BuildError> {
        self.poisoned
    }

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
