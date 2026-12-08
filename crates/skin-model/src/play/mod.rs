#![deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
#![deny(clippy::float_arithmetic, clippy::float_cmp)]

pub(crate) mod bga;
pub(crate) mod loading;
pub(crate) mod playhead;
pub(crate) mod reducer;
pub(crate) mod rhythm;
pub(crate) mod schema;
pub(crate) mod timers;

use bms_model::{
    Chart, ChartProfile, LANE_COUNT, Lane, LnMode, NOTE_CATEGORIES, Note, Position,
    PresentationError, Speed, Tempo, TimeUs, TimelineId,
};
use eval::{GaugeState, HcnBodyState, InputFacts, JudgeEvent, NoteFacts, NoteHold, Section, Tally};
use rules::GaugeValue;

use self::playhead::ExactPlayhead;
use self::reducer::Reducer;
use self::rhythm::Rhythm;
use self::schema::{field, timer};
use crate::chart_image::{ChartKey, ChartTable};
use crate::expr::{State, TIMER_OFF};
use crate::layout::Layout;
use crate::selection::Ratio;
use crate::skin::GraphPlan;
use crate::widget::Starts;
use crate::widget::bar::BarScratch;
use crate::widget::bpm_graph::{BpmInput, BpmRaster};
use crate::widget::compose::Run;
use crate::widget::gauge::GaugeLook;
use crate::widget::glyphs::{self, GlyphLine};
use crate::widget::hit_error::HitErrorState;
use crate::widget::lanes::{LaneView, Side};
use crate::widget::ratio_bar::ScoreRate;
use crate::widget::text::TextTable;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GaugeDesc {
    pub start: GaugeValue,
    pub max: GaugeValue,
    pub look: GaugeLook,
    pub border: GaugeValue,
}

#[derive(Clone, Copy, Debug)]
pub enum Attempt<'a> {
    Full { lead_in: TimeUs, finish: TimeUs },
    Section(&'a Section),
}

#[must_use]
pub fn attempt_targets(chart: &Chart, ln_mode: LnMode, attempt: &Attempt<'_>) -> u32 {
    let section = match attempt {
        Attempt::Full { .. } => None,
        Attempt::Section(s) => Some((s.start, s.end)),
    };
    reducer::count_targets(chart, section, ln_mode)
}

#[must_use]
pub fn chart_notes(chart: &Chart, ln_mode: LnMode) -> i32 {
    timers::chart_notes(reducer::count_targets(chart, None, ln_mode))
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ScoreBasis {
    pub best: u32,
    pub best_known: bool,
    pub target: u32,
    pub seeded: bool,
}

#[derive(Clone, Copy, Debug)]
pub struct PlayScore<'a> {
    pub basis: ScoreBasis,
    pub pace: Option<&'a [u32]>,
    pub profile: Option<&'a ChartProfile>,
    pub main: Option<Tempo>,
    pub areas: Option<[[i16; 2]; 5]>,
    pub speed: Speed,
}

impl PlayScore<'static> {
    pub const NONE: Self = Self {
        basis: ScoreBasis {
            best: 0,
            best_known: false,
            target: 0,
            seeded: false,
        },
        pace: None,
        profile: None,
        main: None,
        areas: None,
        speed: Speed::NORMAL,
    };
}

pub const OFFSET_SLOTS: usize = 100;

#[derive(Clone, Copy, Debug)]
pub struct Offsets<'a> {
    pub slots: &'a [i32; OFFSET_SLOTS],
    pub count: u32,
}

#[expect(clippy::cast_possible_truncation, reason = "100")]
const SLOTS_U32: u32 = OFFSET_SLOTS as u32;

impl Offsets<'static> {
    pub const NONE: Self = Self {
        slots: &[0; OFFSET_SLOTS],
        count: 0,
    };
}

impl Offsets<'_> {
    pub(crate) fn since(self, seen: u32) -> impl Iterator<Item = i32> {
        let new = self.count.wrapping_sub(seen).min(SLOTS_U32);
        let first = self.count.wrapping_sub(new);
        let slots = self.slots;
        (0..new).filter_map(move |i| {
            let at = first.wrapping_add(i) % SLOTS_U32;
            slots.get(usize::try_from(at).ok()?).copied()
        })
    }

    pub(crate) fn back(self, age: u32) -> Option<i32> {
        if age >= self.count.min(SLOTS_U32) {
            return None;
        }
        let at = self.count.wrapping_sub(1).wrapping_sub(age) % SLOTS_U32;
        self.slots.get(usize::try_from(at).ok()?).copied()
    }
}

#[derive(Clone, Copy, Debug)]
pub struct PlayContext<'a> {
    pub gauges: &'a [GaugeDesc],
    pub attempt: Attempt<'a>,
    pub empty_poor_breaks_combo: bool,
    pub empty_poor_counted: bool,
    pub scratch: Side,
    pub ln_mode: LnMode,
    pub last_note_end: TimeUs,
    pub bpm_range: Option<BpmRange>,
    pub bpm_whole_change: Option<bool>,
    pub play_level: Option<i32>,
    pub autoplay: bool,
    pub bga_shown: bool,
    pub lane_option: u8,
    pub replay: bool,
    pub lane_assist: crate::LaneAssist,
    pub meta: ChartMetadata,
    pub score: PlayScore<'a>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ChartMetadata {
    pub difficulty: Option<u8>,
    pub judge_class: Option<u8>,
    pub total: Option<i32>,
    pub bga: Option<bool>,
}

impl ChartMetadata {
    pub const UNKNOWN: Self = Self {
        difficulty: None,
        judge_class: None,
        total: None,
        bga: None,
    };
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BpmRange {
    pub min_x100: u32,
    pub max_x100: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DurationRatio {
    pub numerator: u128,
    pub denominator: u128,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CoverSettings {
    pub cover: u16,
    pub lift: u16,
    pub hidden: u16,
    pub cover_enabled: bool,
    pub lift_enabled: bool,
    pub hidden_enabled: bool,
    pub adjusting: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FrameReadouts {
    pub bpm_current_x100: Option<u32>,
    pub hispeed_x100: Option<u32>,
    pub duration: Option<DurationRatio>,
    pub covers: CoverSettings,
    pub duration_variants: [Option<DurationRatio>; 8],
    pub native: NativeReadouts,
    pub fix_hispeed: u8,
}

impl FrameReadouts {
    pub const UNAVAILABLE: Self = Self {
        bpm_current_x100: None,
        hispeed_x100: None,
        duration: None,
        covers: CoverSettings {
            cover: 0,
            lift: 0,
            hidden: 0,
            cover_enabled: false,
            lift_enabled: false,
            hidden_enabled: false,
            adjusting: false,
        },
        duration_variants: [None; 8],
        native: NativeReadouts {
            duration: None,
            target_green: None,
            floating: false,
        },
        fix_hispeed: 0,
    };
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NativeReadouts {
    pub duration: Option<DurationRatio>,
    pub target_green: Option<u32>,
    pub floating: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RoundedDuration {
    pub ms: u32,
    pub green: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NativeValues {
    pub hispeed_x100: Option<u32>,
    pub duration: Option<RoundedDuration>,
    pub target_green: Option<u32>,
    pub sudden_white: u16,
    pub lift_white: u16,
    pub hidden_white: u16,
    pub floating: bool,
}

#[derive(Clone, Copy, Debug)]
pub struct SkinFrame<'a> {
    pub now: TimeUs,
    pub display_offset: TimeUs,
    pub state_us: i64,
    pub screen_us: i64,
    pub tally: &'a Tally,
    pub gauges: &'a [GaugeState],
    pub gauge: usize,
    pub effects: &'a [JudgeEvent],
    pub notes: &'a NoteFacts,
    pub offsets: Offsets<'a>,
    pub judgments: Option<&'a [[u32; crate::result::view::TIMELINE_CHANNELS]]>,
    pub input: &'a InputFacts,
    pub complete: bool,
    pub playing: bool,
    pub closing: Option<TimeUs>,
    pub fading: Option<TimeUs>,
    pub target: [u32; 2],
    pub layout: &'a Layout,
    pub lanes: LaneView,
    pub readouts: FrameReadouts,
    pub turntable: i32,
    pub app: AppReadouts,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AppReadouts {
    pub fps: u16,
    pub uptime_us: i64,
    pub local: LocalTime,
}

impl AppReadouts {
    pub const LAUNCH: Self = Self {
        fps: 0,
        uptime_us: 0,
        local: LocalTime {
            year: 1_970,
            month: 1,
            day: 1,
            hour: 0,
            minute: 0,
            second: 0,
        },
    };
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LocalTime {
    pub year: u16,
    pub month: u8,
    pub day: u8,
    pub hour: u8,
    pub minute: u8,
    pub second: u8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LoadState {
    pub since: TimeUs,
    pub percent: i32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum PrepareError {
    #[error("the skin is not a play skin")]
    Kind,
    #[error("the attempt's lead-in is negative")]
    NegativeLeadIn,
    #[error("the attempt gives {got} initial gauges for {expected} gauges")]
    InitialGauges { expected: usize, got: usize },
    #[error("the attempt's READY state starts outside the time range")]
    Overflow,
    #[error("the attempt's section ends before it starts")]
    InvalidSectionRange,
    #[error(
        "the BPM range's minimum is above its maximum, or its maximum above the readout maximum"
    )]
    InvalidBpmRange,
    #[error("the chart cannot be presented: {0}")]
    Presentation(PresentationError),
    #[error("timeline row {} at {} µs is outside the playhead's range", .row.0, .at.0)]
    TimeOutOfDomain { row: TimelineId, at: TimeUs },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum BuildError {
    #[error("the snapshot counts more empty POORs than POORs")]
    InconsistentTally,
    #[error("the frame's readouts are out of range or disagree with the lanes")]
    InvalidReadouts,
    #[error("the skin is not made for this screen")]
    Kind,
}

#[derive(Clone, Debug)]
pub struct Play {
    reducer: Reducer,
    movies: crate::movie::MovieShows,
    holds: [Option<NoteHold>; LANE_COUNT],
    hcn: [Option<HcnBodyState>; LANE_COUNT],
    empty_poor_counted: bool,
    poisoned: Option<BuildError>,
    starts: Box<[Option<TimeUs>]>,
    ms: Box<[i32]>,
    fields: Box<[i32]>,
    bank: crate::present::Bank,
    judged: bool,
    playhead: ExactPlayhead,
    display: Position,
    lanes: Position,
    line_time: TimeUs,
    lane_assist: crate::LaneAssist,
    beat: Option<(i128, i64)>,
    rhythm: Rhythm,
    ready_at: TimeUs,
    play_at: TimeUs,
    last_note_end: TimeUs,
    readout_end: TimeUs,
    bpm_range: Option<BpmRange>,
    bpm_whole_change: Option<bool>,
    play_level: Option<i32>,
    chart_fields: [i32; timers::CHART_FIELDS],
    main_bpm: [i32; 2],
    length_ms: i32,
    chart_notes: i32,
    lane_option: i32,
    replay: bool,
    pub(crate) autoplay: bool,
    score: ScoreBasis,
    pace: Option<Box<[u32]>>,
    random: bool,
    ratios: [Option<Ratio>; 6],
    scratch: Side,
    separate_end_judgment: bool,
    notes: Option<Box<Notes>>,
    gauges: Box<[GaugeDesc]>,
    text: TextTable,
    bitmap: Box<[Option<GlyphLine>]>,
    chart: ChartTable,
    chart_live: Option<ChartKey>,
    bga: bga::BgaClock,
    bga_show: bga::Show,
    bga_table: std::sync::Arc<crate::bga::BgaTable>,
    bga_live: Option<crate::bga::BgaKey>,
    chart_videos: Option<crate::bga::ChartVideos>,
    bars: Option<BarScratch>,
    graphs: Graphs,
}

#[derive(Clone, Debug, Default)]
struct Graphs {
    bins: Box<[[u16; NOTE_CATEGORIES]]>,
    seconds: u32,
    speed: (u32, u32),
    section: Option<[i64; 2]>,
    judge_notes: Box<[u32]>,
    judge_seconds: u32,
    bpm: Box<[BpmRaster]>,
    bands: Box<[Box<[Run]>]>,
    hits: Box<[HitErrorState]>,
    areas: [[i16; 2]; 5],
}

// Source: SF-022
fn judgment_span(profile: &ChartProfile) -> (usize, u32) {
    let width = profile.bin_seconds().max(1);
    let bins = profile
        .seconds()
        .len()
        .saturating_sub(1)
        .max(1)
        .div_ceil(usize::try_from(width).unwrap_or(usize::MAX))
        .min(profile.bins().len());
    (
        bins,
        u32::try_from(bins)
            .unwrap_or(u32::MAX)
            .saturating_mul(width),
    )
}

fn judge_notes(chart: &Chart, profile: &ChartProfile, bins: usize) -> Box<[u32]> {
    let rows = profile.row_bins();
    if rows.is_empty() {
        return Box::default();
    }
    let mut notes = vec![0_u32; bins];
    for n in chart
        .lanes
        .iter()
        .flatten()
        .filter(|n| !matches!(n.kind, bms_model::NoteKind::Mine { .. }))
    {
        if let Some(c) = rows
            .get(n.anchors.head.index())
            .and_then(|&b| notes.get_mut(usize::from(b)))
        {
            *c = c.saturating_add(1);
        }
    }
    notes.into_boxed_slice()
}

impl Graphs {
    fn new(plan: &GraphPlan, chart: &Chart, ctx: &PlayContext<'_>) -> Self {
        let score = ctx.score;
        let profile = score.profile;
        let (bins, seconds) = match profile.filter(|_| plan.notes) {
            Some(p) => (
                p.bins().into(),
                u32::try_from(p.bins().len())
                    .unwrap_or(u32::MAX)
                    .saturating_mul(p.bin_seconds().max(1)),
            ),
            None => (Box::default(), 0),
        };
        let (judge_notes, judge_seconds) = match profile.filter(|_| plan.judgments) {
            Some(p) => {
                let (n, seconds) = judgment_span(p);
                (judge_notes(chart, p, n), seconds)
            }
            None => (Box::default(), 0),
        };
        let speed = score.speed.ratio();
        let to_1x = |t: TimeUs| {
            let (n, d) = speed;
            let v = i128::from(t.0) * i128::from(n) / i128::from(d.max(1));
            i64::try_from(v).unwrap_or(0)
        };
        let section = match ctx.attempt {
            Attempt::Section(s) => Some([to_1x(s.start), to_1x(s.end)]),
            Attempt::Full { .. } => None,
        };
        let any_note = chart
            .lanes
            .iter()
            .flatten()
            .any(|n| !matches!(n.kind, bms_model::NoteKind::Mine { .. }));
        let bpm = plan
            .bpm
            .iter()
            .map(|(def, [cols, rows])| match (profile, score.main) {
                (Some(p), Some(main)) if any_note => {
                    let input = BpmInput {
                        rows: p.speeds(),
                        main,
                        length_ms: chart.meta.length.0 / 1_000,
                    };
                    def.prepare(&input, *cols, *rows)
                }
                _ => BpmRaster::default(),
            })
            .collect();
        Self {
            bins,
            seconds,
            speed,
            section,
            judge_notes,
            judge_seconds,
            bpm,
            bands: plan.timing.iter().map(|t| t.band(score.areas)).collect(),
            hits: plan.hit.iter().map(|&h| HitErrorState::new(h)).collect(),
            areas: score.areas.unwrap_or([[0; 2]; 5]),
        }
    }

    fn heap_bytes(&self) -> usize {
        size_of_val(&*self.bins)
            + size_of_val(&*self.judge_notes)
            + self
                .bpm
                .iter()
                .map(|b| size_of::<BpmRaster>() + size_of_val(&*b.runs))
                .sum::<usize>()
            + self
                .bands
                .iter()
                .map(|b| size_of::<Box<[Run]>>() + size_of_val(&**b))
                .sum::<usize>()
            + self
                .hits
                .iter()
                .map(|h| size_of::<HitErrorState>() + h.heap_bytes())
                .sum::<usize>()
    }
}

#[derive(Clone, Debug)]
pub(crate) struct Notes {
    pub(crate) lanes: [Box<[Note]>; LANE_COUNT],
    pub(crate) bars: Box<[Position]>,
    pub(crate) bpm: Box<[Position]>,
    pub(crate) stops: Box<[Position]>,
    pub(crate) range: [(usize, usize); LANE_COUNT],
    pub(crate) section: Option<(TimeUs, TimeUs)>,
}

impl Play {
    #[must_use]
    pub fn resident_bytes(&self) -> u64 {
        let notes = self.notes.as_deref().map_or(0, |n| {
            let lanes: usize = n.lanes.iter().map(|l| size_of_val(&**l)).sum();
            size_of::<Notes>()
                + lanes
                + size_of_val(&*n.bars)
                + size_of_val(&*n.bpm)
                + size_of_val(&*n.stops)
        });
        let bytes = size_of::<Self>()
            + self.reducer.heap_bytes()
            + size_of_val(&*self.fields)
            + size_of_val(&*self.starts)
            + size_of_val(&*self.ms)
            + size_of_val(self.bank.values())
            + self.playhead.heap_bytes()
            + notes
            + size_of_val(&*self.gauges)
            + self.text.heap_bytes()
            + glyphs::lines_bytes(&self.bitmap)
            + self.bars.as_ref().map_or(0, BarScratch::heap_bytes)
            + self.pace.as_deref().map_or(0, size_of_val)
            + self.graphs.heap_bytes();
        u64::try_from(bytes).unwrap_or(u64::MAX)
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "the skin's parts an attempt is prepared from"
    )]
    pub(crate) fn new(
        chart: &Chart,
        ctx: &PlayContext<'_>,
        present: Option<&crate::present::Present>,
        whens: usize,
        lanes: bool,
        bar_groups: usize,
        bomb_up_to: Option<schema::Grade>,
        plan: &GraphPlan,
    ) -> Result<Self, PrepareError> {
        let outputs = present.map_or(0, |p| crate::output::slots(p.len()));
        let timers = whens.saturating_add(present.map_or(0, crate::present::Present::timers));
        let bank =
            present.map_or_else(crate::present::Bank::default, crate::present::Present::bank);
        let (play_at, lead_in, section, readout_end) = match ctx.attempt {
            Attempt::Full { lead_in, finish } => (TimeUs(0), lead_in, None, finish),
            Attempt::Section(s) => (s.start, s.lead_in, Some(s), s.end),
        };
        if lead_in.0 < 0 {
            return Err(PrepareError::NegativeLeadIn);
        }
        let ready_at = play_at.checked_sub(lead_in).ok_or(PrepareError::Overflow)?;
        if let Some(s) = section
            && s.initial_gauges.len() != ctx.gauges.len()
        {
            return Err(PrepareError::InitialGauges {
                expected: ctx.gauges.len(),
                got: s.initial_gauges.len(),
            });
        }
        if section.is_some_and(|s| s.end < s.start) {
            return Err(PrepareError::InvalidSectionRange);
        }
        if ctx
            .bpm_range
            .is_some_and(|r| r.min_x100 > r.max_x100 || r.max_x100 > schema::READOUT_MAX_U32)
        {
            return Err(PrepareError::InvalidBpmRange);
        }
        let bounds = section.map(|s| (s.start, s.end));
        let playhead = ExactPlayhead::prepare(chart, bounds)?;
        let initial = ctx.gauges.iter().enumerate().map(|(i, g)| {
            let value = section
                .and_then(|s| s.initial_gauges.get(i).copied())
                .unwrap_or(g.start);
            (value, g.max)
        });
        let reducer = Reducer::new(
            chart,
            chart.ln_mode_in_effect(ctx.ln_mode),
            section,
            initial,
            play_at,
            ctx.empty_poor_breaks_combo,
            bomb_up_to,
        );
        let chart_notes = timers::chart_notes(reducer.whole());
        let entries = usize::try_from(reducer.targets())
            .ok()
            .and_then(|n| n.checked_add(1));
        let pace = ctx
            .score
            .pace
            .filter(|s| Some(s.len()) == entries && s.last() == Some(&ctx.score.basis.best))
            .map(Box::from);
        let slots = usize::from(timer::BUILTIN).saturating_add(timers);
        let notes = lanes.then(|| {
            let range = std::array::from_fn(|l| {
                chart.lanes.get(l).map_or((0, 0), |notes| match bounds {
                    None => (0, notes.len()),
                    Some((start, end)) => (
                        notes.partition_point(|n| n.time < start),
                        notes.partition_point(|n| n.time < end),
                    ),
                })
            });
            let (bpm, stops) = if ctx.lane_assist.bpm_guide {
                crate::guide_positions(chart)
            } else {
                (Vec::new(), Vec::new())
            };
            Box::new(Notes {
                lanes: chart.lanes.clone().map(Vec::into_boxed_slice),
                bars: chart.bar_lines.clone().into_boxed_slice(),
                bpm: bpm.into_boxed_slice(),
                stops: stops.into_boxed_slice(),
                range,
                section: bounds,
            })
        });
        Ok(Self {
            reducer,
            holds: [None; LANE_COUNT],
            hcn: [None; LANE_COUNT],
            movies: crate::movie::MovieShows::default(),
            empty_poor_counted: ctx.empty_poor_counted,
            poisoned: None,
            starts: vec![None; slots].into_boxed_slice(),
            ms: vec![TIMER_OFF; slots].into_boxed_slice(),
            fields: vec![0; field::COUNT.saturating_add(outputs)].into_boxed_slice(),
            bank,
            judged: false,
            playhead,
            display: Position(0),
            lanes: Position(0),
            line_time: TimeUs(0),
            lane_assist: ctx.lane_assist,
            beat: None,
            rhythm: Rhythm::new(chart.timeline.meta().speed.twentieths()),
            ready_at,
            play_at,
            last_note_end: ctx.last_note_end,
            readout_end,
            bpm_range: ctx.bpm_range,
            bpm_whole_change: ctx.bpm_whole_change,
            play_level: ctx.play_level,
            chart_fields: timers::chart_fields(ctx.meta),
            main_bpm: timers::main_bpm_fields(ctx.score.main),
            length_ms: timers::length_ms(chart.meta.length),
            chart_notes,
            lane_option: i32::from(ctx.lane_option).min(schema::LANE_OPTION_MAX),
            replay: ctx.replay,
            autoplay: ctx.autoplay,
            score: ctx.score.basis,
            pace,
            random: ctx.score.basis.seeded,
            ratios: [None; 6],
            scratch: ctx.scratch,
            separate_end_judgment: chart.ln_mode_in_effect(ctx.ln_mode) != LnMode::Ln,
            notes,
            gauges: ctx.gauges.into(),
            text: TextTable::default(),
            bitmap: Box::new([]),
            chart: ChartTable::ABSENT,
            chart_live: None,
            bga: bga::BgaClock::new(if ctx.bga_shown {
                chart.bga.clone()
            } else {
                None
            }),
            bga_show: bga::Show::Placeholder,
            bga_table: crate::bga::absent_table(),
            bga_live: None,
            chart_videos: None,
            bars: (lanes && bar_groups > 0).then(|| BarScratch::new(bar_groups)),
            graphs: Graphs::new(plan, chart, ctx),
        })
    }

    pub(crate) fn read_offsets(&mut self, offsets: Offsets<'_>) {
        let areas = self.graphs.areas;
        for h in &mut self.graphs.hits {
            h.update(offsets, areas);
        }
    }

    pub(crate) fn judgment_graph(
        &self,
        now: TimeUs,
    ) -> Option<(&[u32], crate::widget::judge_graph::Cursors)> {
        let g = &self.graphs;
        if g.judge_notes.is_empty() {
            return None;
        }
        Some((&g.judge_notes, self.cursors(now, g.judge_seconds)))
    }

    fn cursors(&self, now: TimeUs, seconds: u32) -> crate::widget::judge_graph::Cursors {
        let g = &self.graphs;
        let (n, d) = g.speed;
        let play = (now >= self.play_at).then(|| {
            let v = i128::from(now.0) * i128::from(n) / i128::from(d.max(1));
            i64::try_from(v).unwrap_or(0)
        });
        crate::widget::judge_graph::Cursors {
            seconds,
            play,
            section: g.section,
        }
    }

    pub(crate) fn notes_graph(
        &self,
        now: TimeUs,
    ) -> Option<(
        &[[u16; NOTE_CATEGORIES]],
        crate::widget::judge_graph::Cursors,
    )> {
        let g = &self.graphs;
        if g.bins.is_empty() {
            return None;
        }
        Some((&g.bins, self.cursors(now, g.seconds)))
    }

    pub(crate) fn bpm_raster(&self, slot: usize) -> Option<&BpmRaster> {
        self.graphs.bpm.get(slot)
    }

    pub(crate) fn timing_band(&self, slot: usize) -> Option<&[Run]> {
        self.graphs.bands.get(slot).map(|b| &**b)
    }

    pub(crate) fn hit_error(&self, slot: usize) -> Option<&HitErrorState> {
        self.graphs.hits.get(slot)
    }

    #[must_use]
    pub const fn score(&self) -> ScoreBasis {
        self.score
    }

    pub(crate) fn score_ratio(&self, rate: ScoreRate) -> Option<Ratio> {
        self.ratios.get(rate.index()).copied().flatten()
    }

    pub(crate) fn bar_capacity(&self) -> usize {
        self.bars.as_ref().map_or(0, |b| b.capacity())
    }

    pub(crate) fn take_bars(&mut self) -> Option<BarScratch> {
        self.bars.take()
    }

    pub(crate) fn restore_bars(&mut self, bars: Option<BarScratch>) {
        self.bars = bars;
    }

    pub(crate) fn field_count(&self) -> usize {
        self.fields.len()
    }

    #[must_use]
    pub fn bank(&self) -> &crate::present::Bank {
        &self.bank
    }

    pub(crate) fn slots(&self) -> usize {
        self.ms.len()
    }

    #[must_use]
    pub fn timer(&self, slot: u16) -> Option<TimeUs> {
        self.starts().at(usize::from(slot))
    }

    pub(crate) fn starts(&self) -> Starts<'_> {
        Starts(&self.starts)
    }

    #[must_use]
    pub fn state(&self) -> State<'_> {
        State {
            fields: &self.fields,
            timers: &self.ms,
        }
    }

    pub(crate) fn text(&self) -> &TextTable {
        &self.text
    }

    pub fn set_chart_images(&mut self, table: ChartTable) {
        self.chart = table;
    }

    #[must_use]
    pub fn chart_images(&self) -> &ChartTable {
        &self.chart
    }

    pub fn set_chart_live(&mut self, live: Option<ChartKey>) {
        self.chart_live = live;
    }

    pub fn set_bga_images(&mut self, table: std::sync::Arc<crate::bga::BgaTable>) {
        self.bga_table = table;
    }

    #[must_use]
    pub fn bga_images(&self) -> &crate::bga::BgaTable {
        &self.bga_table
    }

    pub fn set_chart_videos(&mut self, videos: crate::bga::ChartVideos) {
        self.chart_videos = Some(videos);
    }

    pub fn set_bga_live(&mut self, live: Option<crate::bga::BgaKey>) {
        self.bga_live = live;
    }

    pub fn set_movies(&mut self, movies: crate::movie::MovieShows) {
        self.movies = movies;
    }

    pub(crate) const fn movies(&self) -> &crate::movie::MovieShows {
        &self.movies
    }

    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    pub(crate) fn bga_frame(&self) -> (bga::Show, &crate::bga::BgaTable, bool, bga::Media<'_>) {
        let table = &*self.bga_table;
        let media = bga::Media {
            videos: self.chart_videos.as_ref(),
            shows: &self.movies,
        };
        if table.drawable(self.bga_live) {
            (self.bga_show, table, true, media)
        } else if table.published() && table.key().is_none() {
            (self.bga_show, table, false, media)
        } else {
            (bga::Show::Placeholder, &crate::bga::NO_TABLE, false, media)
        }
    }

    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    pub(crate) fn drawable_chart(&self) -> &ChartTable {
        if self.chart.drawable(self.chart_live) {
            &self.chart
        } else {
            &ChartTable::ABSENT
        }
    }

    pub(crate) fn set_text(&mut self, table: TextTable) {
        self.text = table;
    }

    pub(crate) fn bitmap(&self) -> &[Option<GlyphLine>] {
        &self.bitmap
    }

    pub(crate) fn set_bitmap(&mut self, lines: Box<[Option<GlyphLine>]>) {
        self.bitmap = lines;
    }

    pub(crate) fn gauge_desc(&self, i: usize) -> Option<&GaugeDesc> {
        self.gauges.get(i)
    }

    pub(crate) fn judge(&self) -> Option<schema::Grade> {
        self.reducer.judge.map(|(g, _)| g)
    }

    pub(crate) fn scratch(&self) -> Side {
        self.scratch
    }

    pub(crate) fn separate_end_judgment(&self) -> bool {
        self.separate_end_judgment
    }

    pub(crate) fn notes(&self) -> Option<&Notes> {
        self.notes.as_deref()
    }

    #[must_use]
    pub fn playhead(&self) -> &ExactPlayhead {
        &self.playhead
    }

    #[must_use]
    pub const fn display_position(&self) -> Position {
        self.display
    }

    #[must_use]
    pub const fn lane_position(&self) -> Position {
        self.lanes
    }

    pub(crate) const fn line_time(&self) -> TimeUs {
        self.line_time
    }

    #[must_use]
    pub const fn lane_assist(&self) -> crate::LaneAssist {
        self.lane_assist
    }

    fn hold(&self, lane: Lane) -> Option<NoteHold> {
        self.holds.get(lane.index()).copied().flatten()
    }

    pub(crate) fn take_holds(&mut self, notes: &NoteFacts, now: TimeUs) {
        for ((lane, slot), hcn) in Lane::all().zip(&mut self.holds).zip(&mut self.hcn) {
            *slot = notes.hold(lane).filter(|h| h.end > now);
            *hcn = notes.hcn(lane).filter(|h| h.end > now);
        }
    }

    pub(crate) fn hcn(&self, lane: Lane) -> Option<HcnBodyState> {
        self.hcn.get(lane.index()).copied().flatten()
    }

    #[cfg(test)]
    fn hold_note(&self, lane: Lane) -> Option<usize> {
        self.hold(lane).map(|h| h.note)
    }

    pub(crate) fn body(&self, lane: Lane, note: usize) -> reducer::BodyLook {
        let held = self.hold(lane).is_some_and(|h| h.note == note);
        let passing = self.hcn(lane).filter(|h| h.note == note).map(|h| h.gaining);
        reducer::body_look(self.reducer.ln_mode, held, passing)
    }

    pub(crate) const fn ln_mode(&self) -> LnMode {
        self.reducer.ln_mode
    }
}

#[cfg(test)]
mod tests {
    use bms_model::{ChartBuilder, Lane, TimeUs};
    use eval::{GaugeState, HcnBodyState, JudgeEvent, JudgeEventKind, NoteFacts, NoteHold, Tally};

    use super::reducer::BodyLook;
    use rules::{GaugeValue, PerJudgment};

    use super::{Attempt, FrameReadouts, GaugeDesc, PlayContext, SkinFrame};
    use crate::{
        AtlasLimits, Fit, Gain, LaneView, Layout, QuadBatch, Region, Sheet, Side, Skin, SkinDef,
        Variant,
    };

    const MS: i64 = 1_000;

    const OFF: FrameReadouts = FrameReadouts::UNAVAILABLE;

    const VIEW: LaneView = LaneView {
        gain: Some(Gain::ONE),
        cover: 0,
        lift: 0,
        hidden: 0,
    };

    fn lane(n: u8) -> Lane {
        Lane::new(n).unwrap()
    }

    fn ev(ms: i64, kind: JudgeEventKind) -> JudgeEvent {
        JudgeEvent {
            seq: 0,
            time: TimeUs(ms * MS),
            origin: None,
            kind,
        }
    }

    #[test]
    fn holds_follow_the_note_facts() {
        let chart = ChartBuilder::new(150_000)
            .long(lane(2), TimeUs(1_000 * MS), TimeUs(1_300 * MS))
            .long(lane(2), TimeUs(2_000 * MS), TimeUs(2_300 * MS))
            .long(lane(5), TimeUs(1_500 * MS), TimeUs(1_800 * MS))
            .tap(lane(5), TimeUs(3_000 * MS))
            .mine(lane(6), TimeUs(3_000 * MS), 10)
            .build()
            .unwrap();
        let region = crate::RegionDef {
            anchor: crate::Anchor::TopLeft,
            optional: false,
        };
        let skin = Skin::new(SkinDef {
            fit: Fit::Adapt,
            regions: [region; Region::COUNT],
            whens: Vec::new(),
            sheet: Sheet::empty(),
            lanes: None,
            elements: Vec::new(),
            widgets: crate::WidgetDefs::default(),
            bomb_up_to: Some(crate::Grade::Bad),
            close: None,
            loadend: None,
            present: None,
        })
        .unwrap();
        let limits = AtlasLimits {
            max_side: 256,
            max_layers: 2,
            reserved_layers: 1,
        };
        let (_, uvs) = skin
            .atlas(Variant::Lo, limits, &|| false)
            .unwrap()
            .into_parts();
        let gauges = [GaugeDesc {
            start: GaugeValue(0),
            max: GaugeValue::FULL,
            look: crate::GaugeLook::Normal,
            border: GaugeValue(80 * GaugeValue::PERCENT),
        }];
        let ctx = PlayContext {
            meta: crate::ChartMetadata::UNKNOWN,
            autoplay: false,
            gauges: &gauges,
            attempt: Attempt::Full {
                lead_in: TimeUs(0),
                finish: TimeUs(i64::MAX),
            },
            empty_poor_breaks_combo: false,
            empty_poor_counted: false,
            scratch: Side::Left,
            ln_mode: bms_model::LnMode::Ln,
            last_note_end: TimeUs(3_000 * MS),
            bpm_range: None,
            bpm_whole_change: None,
            play_level: None,
            score: crate::PlayScore::NONE,
            bga_shown: true,
            lane_option: 0,
            lane_assist: crate::LaneAssist::OFF,
            replay: false,
        };
        let mut play = skin.prepare(&chart, &ctx).unwrap();
        let zero = PerJudgment {
            perfect: 0,
            great: 0,
            good: 0,
            bad: 0,
            poor: 0,
        };
        let tally = Tally {
            counts: zero,
            ex_score: 0,
            bp: 0,
            combo: 0,
            max_combo: 0,
            empty_poor: 0,
            ..Default::default()
        };
        let snapshot = [GaugeState {
            value: GaugeValue(0),
            reference: GaugeValue(0),
            failed_at: None,
        }];
        let layout = Layout::AUTHOR;
        let mut batch = QuadBatch::with_capacity(0, 0);
        let mut frame =
            |play: &mut super::Play, now_ms: i64, effects: &[JudgeEvent], notes: &NoteFacts| {
                let frame = SkinFrame {
                    judgments: None,
                    app: crate::AppReadouts::LAUNCH,
                    state_us: 0,
                    screen_us: 0,
                    now: TimeUs(now_ms * MS),
                    display_offset: TimeUs(0),
                    tally: &tally,
                    gauges: &snapshot,
                    gauge: 0,
                    effects,
                    input: &eval::InputFacts::NONE,
                    notes,
                    offsets: crate::Offsets::NONE,
                    complete: false,
                    playing: true,
                    closing: None,
                    fading: None,
                    target: [1_920, 1_080],
                    layout: &layout,
                    turntable: 0,
                    lanes: VIEW,
                    readouts: OFF,
                };
                skin.build(play, &frame, &uvs, &mut batch).unwrap();
            };
        let ended = |n: u8, note: usize| JudgeEventKind::LnHoldEnded {
            lane: lane(n),
            note,
        };
        let hold = |note, start: i64, end: i64| NoteHold {
            note,
            start: TimeUs(start * MS),
            end: TimeUs(end * MS),
        };
        let hold_timer = |play: &super::Play, n: u8| {
            play.timer(super::schema::lane_timer(
                super::schema::LaneTimer::Hold,
                lane(n),
            ))
        };
        let mut notes = NoteFacts::new(&chart);
        notes.set_done(lane(2), 0);
        notes.set_hold(lane(2), Some(hold(0, 1_000, 1_300)));
        frame(&mut play, 1_000, &[], &notes);
        assert_eq!(play.hold_note(lane(2)), Some(0));
        assert_eq!(play.body(lane(2), 0), BodyLook::Held);
        assert_eq!(hold_timer(&play, 2), Some(TimeUs(1_000 * MS)));
        frame(&mut play, 1_100, &[ev(1_050, ended(2, 0))], &notes);
        assert_eq!(play.hold_note(lane(2)), Some(0));
        notes.set_hold(lane(2), None);
        frame(&mut play, 1_250, &[], &notes);
        assert_eq!(play.hold_note(lane(2)), None);
        assert_eq!(play.body(lane(2), 0), BodyLook::Inactive);
        assert_eq!(hold_timer(&play, 2), None);
        notes.set_done(lane(5), 0);
        notes.set_hold(lane(5), Some(hold(0, 1_400, 1_800)));
        frame(&mut play, 1_400, &[], &notes);
        assert_eq!(play.hold_note(lane(5)), Some(0));
        assert_eq!(play.body(lane(5), 0), BodyLook::Held);
        notes.set_hold(lane(2), Some(hold(1, 2_000, 2_300)));
        frame(&mut play, 2_299, &[], &notes);
        assert_eq!(play.hold_note(lane(2)), Some(1));
        frame(&mut play, 2_300, &[], &notes);
        assert_eq!(play.hold_note(lane(2)), None);
        assert_eq!(hold_timer(&play, 2), None);

        let hcn_ctx = PlayContext {
            ln_mode: bms_model::LnMode::Hcn,
            ..ctx
        };
        let mut play = skin.prepare(&chart, &hcn_ctx).unwrap();
        let mut notes = NoteFacts::new(&chart);
        let lane_timer =
            |play: &super::Play, kind| play.timer(super::schema::lane_timer(kind, lane(2)));
        let timers = |play: &super::Play| {
            use super::schema::LaneTimer::{HcnActive, HcnDamage, Hold};
            [Hold, HcnActive, HcnDamage].map(|k| lane_timer(play, k).map(|t| t.0 / MS))
        };
        let body = |gaining, since: i64| {
            Some(HcnBodyState {
                note: 0,
                end: TimeUs(1_300 * MS),
                gaining,
                since: TimeUs(since * MS),
            })
        };
        frame(&mut play, 900, &[], &notes);
        assert_eq!(play.body(lane(2), 0), BodyLook::Inactive);
        assert_eq!(timers(&play), [None; 3]);
        notes.set_hold(lane(2), Some(hold(0, 1_000, 1_300)));
        notes.set_hcn(lane(2), body(true, 1_000));
        frame(&mut play, 1_000, &[], &notes);
        assert_eq!(play.body(lane(2), 0), BodyLook::Held);
        assert_eq!(timers(&play), [Some(1_000), Some(1_000), None]);
        notes.set_hold(lane(2), None);
        notes.set_hcn(lane(2), body(false, 1_100));
        frame(&mut play, 1_100, &[], &notes);
        assert_eq!(play.body(lane(2), 0), BodyLook::Damage);
        assert_eq!(timers(&play), [None, None, Some(1_100)]);
        notes.set_hcn(lane(2), body(true, 1_200));
        frame(&mut play, 1_200, &[], &notes);
        assert_eq!(play.body(lane(2), 0), BodyLook::Reactive);
        assert_eq!(timers(&play), [Some(1_200), Some(1_200), None]);
        frame(&mut play, 1_300, &[], &notes);
        assert_eq!(play.body(lane(2), 0), BodyLook::Inactive);
        assert_eq!(timers(&play), [None; 3]);

        let counted = PlayContext {
            empty_poor_counted: true,
            ..ctx
        };
        let mut play = skin.prepare(&chart, &counted).unwrap();
        let mut notes = NoteFacts::new(&chart);
        notes.set_hold(lane(2), Some(hold(0, 1_000, 1_300)));
        frame(&mut play, 1_000, &[], &notes);
        assert_eq!(play.hold_note(lane(2)), Some(0));
        notes.set_hold(lane(2), None);
        let inconsistent = Tally {
            empty_poor: 1,
            ..tally
        };
        let refused = SkinFrame {
            judgments: None,
            app: crate::AppReadouts::LAUNCH,
            state_us: 0,
            screen_us: 0,
            now: TimeUs(1_250 * MS),
            display_offset: TimeUs(0),
            tally: &inconsistent,
            gauges: &snapshot,
            gauge: 0,
            effects: &[ev(1_250, ended(2, 0))],
            notes: &notes,
            offsets: crate::Offsets::NONE,
            input: &eval::InputFacts::NONE,
            complete: false,
            playing: true,
            closing: None,
            fading: None,
            target: [1_920, 1_080],
            layout: &layout,
            turntable: 0,
            lanes: VIEW,
            readouts: OFF,
        };
        assert_eq!(
            skin.build(&mut play, &refused, &uvs, &mut batch),
            Err(super::BuildError::InconsistentTally)
        );
        assert_eq!(play.hold_note(lane(2)), Some(0));
        assert_eq!(play.poisoned, Some(super::BuildError::InconsistentTally));
    }
}
