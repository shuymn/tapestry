#![deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]

use std::collections::VecDeque;

use bms_model::{Chart, DOMAIN, LANE_COUNT, Lane, LnMode, NoteKind, SoundId, TimeUs};
use rules::{
    Assignment, Denominator, GaugeValue, JudgeWindows, Judgment, LaneTable, LateHeadRule, MissRule,
    PerJudgment, PerLaneClass, RulePreset, SameTimeOrder, TotalMode,
};

use crate::EvalError;
use crate::batch::{GaugePoint, GaugeResult};
use crate::convert::{ConversionState, LaneEdge, PressInput};
use crate::gauge::{Cause, GaugeState, Gauges};
use crate::input::{
    ControlId, DeviceProfile, InputStart, PhysicalInputEvent, Section, SourceId, evaluation_time,
};
use crate::notes::{HcnBodyState, InputFacts, NoteFacts, NoteHold};

pub const EVENT_BYTES: usize = size_of::<JudgeEvent>();
pub const INPUT_BYTES: usize = size_of::<PhysicalInputEvent>();
pub const HELD_BYTES: usize = size_of::<(SourceId, ControlId, i32)>();
pub const RING_SLOT_BYTES: usize = size_of::<(TimeUs, PhysicalInputEvent)>();
pub const TABLE_BYTES_PER_OBJECT: usize = 64;
pub const GAUGE_BYTES: usize = 256;
pub const BATCH_SMALL_BYTES: usize = 64 << 10;
const MIN_HISTORY_CAPACITY: usize = 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct JudgeEvent {
    pub seq: u64,
    pub time: TimeUs,
    pub origin: Option<TimeUs>,
    pub kind: JudgeEventKind,
}

#[must_use]
pub fn side_deviation(deviation: Option<TimeUs>, release: Option<TimeUs>) -> Option<TimeUs> {
    match (deviation, release) {
        (Some(head), Some(r)) if head.0.unsigned_abs() > r.0.unsigned_abs() => Some(head),
        (_, Some(r)) => Some(r),
        (head, None) => head,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JudgeEventKind {
    Judged {
        lane: Lane,
        note: usize,
        judgment: Judgment,
        deviation: Option<TimeUs>,
        release: Option<TimeUs>,
        combo: u32,
        presses: u32,
        end: bool,
    },
    HcnTick {
        lane: Lane,
        note: usize,
        gain: bool,
    },
    LnHeld {
        lane: Lane,
        note: usize,
        judgment: Judgment,
        deviation: TimeUs,
        presses: u32,
    },
    LnHoldEnded {
        lane: Lane,
        note: usize,
    },
    EmptyPoor {
        lane: Lane,
        deviation: TimeUs,
        presses: u32,
    },
    PlaySound {
        lane: Lane,
        sound: SoundId,
    },
    MineHit {
        lane: Lane,
        note: usize,
    },
    Gauge {
        gauge: usize,
        value: GaugeValue,
        reference: GaugeValue,
    },
    SongEnd,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Tally {
    pub counts: PerJudgment<u32>,
    pub ex_score: u32,
    pub bp: u32,
    pub combo: u32,
    pub max_combo: u32,
    pub empty_poor: u32,
    pub early: PerJudgment<u32>,
    pub late: PerJudgment<u32>,
    pub empty_poor_early: u32,
    pub empty_poor_late: u32,
}

impl Default for Tally {
    fn default() -> Self {
        Self::new()
    }
}

impl Tally {
    const fn new() -> Self {
        Self {
            counts: ZERO_COUNTS,
            ex_score: 0,
            bp: 0,
            combo: 0,
            max_combo: 0,
            empty_poor: 0,
            early: ZERO_COUNTS,
            late: ZERO_COUNTS,
            empty_poor_early: 0,
            empty_poor_late: 0,
        }
    }

    #[must_use]
    pub const fn fast(&self) -> u32 {
        Self::without_perfect(&self.early, self.empty_poor_early)
    }

    #[must_use]
    pub const fn slow(&self) -> u32 {
        Self::without_perfect(&self.late, self.empty_poor_late)
    }

    const fn without_perfect(side: &PerJudgment<u32>, empty: u32) -> u32 {
        side.great
            .saturating_add(side.good)
            .saturating_add(side.bad)
            .saturating_add(side.poor)
            .saturating_add(empty)
    }

    const fn count_mut(&mut self, j: Judgment) -> &mut u32 {
        per_mut(&mut self.counts, j)
    }

    fn apply(&mut self, breaks_combo: bool, counts_bp: bool) {
        if breaks_combo {
            self.combo = 0;
        } else {
            self.combo = self.combo.saturating_add(1);
            self.max_combo = self.max_combo.max(self.combo);
        }
        if counts_bp {
            self.bp = self.bp.saturating_add(1);
        }
    }
}

const ZERO_COUNTS: PerJudgment<u32> = PerJudgment {
    perfect: 0,
    great: 0,
    good: 0,
    bad: 0,
    poor: 0,
};

const fn per_mut(p: &mut PerJudgment<u32>, j: Judgment) -> &mut u32 {
    match j {
        Judgment::Perfect => &mut p.perfect,
        Judgment::Great => &mut p.great,
        Judgment::Good => &mut p.good,
        Judgment::Bad => &mut p.bad,
        Judgment::Poor => &mut p.poor,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum DeadlineKind {
    ScratchRelease,
    HcnTick,
    LnEnd,
    ChargeEnd,
    Miss,
    Mine,
    SongEnd,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Deadline {
    time: TimeUs,
    kind: DeadlineKind,
    index: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Held {
    target: usize,
    judgment: Judgment,
    deviation: TimeUs,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Charge {
    target: usize,
    end: TimeUs,
    missed: TimeUs,
    pressed_by: Option<PressInput>,
}

impl Charge {
    fn ended_by(self, input: PressInput) -> bool {
        self.pressed_by.is_some_and(|by| {
            by.directional
                && input.source == by.source
                && (input.control, input.direction) != (by.control, by.direction)
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Body {
    target: usize,
    end: TimeUs,
    acc: i64,
    since: TimeUs,
    kept: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Scan {
    primary: Option<(i128, usize)>,
    against: Option<usize>,
    before: Option<usize>,
}

#[derive(Clone, Debug, Default)]
struct LaneState {
    targets: Vec<usize>,
    judged: Vec<bool>,
    holding: Option<Held>,
    charge: Option<Charge>,
    bodies: Vec<Body>,
    visual: Option<usize>,
    cursor: usize,
    deadlines: Vec<Deadline>,
    next: usize,
}

impl LaneState {
    fn mark_judged(&mut self, target: usize) {
        #[expect(
            clippy::indexing_slicing,
            reason = "callers pass a position in `targets`, and `judged` has one entry per target"
        )]
        {
            self.judged[target] = true;
        }
        while self.judged.get(self.cursor) == Some(&true) {
            self.cursor += 1;
        }
    }

    fn head(&mut self) -> Option<Deadline> {
        while let Some(&d) = self.deadlines.get(self.next) {
            #[expect(
                clippy::indexing_slicing,
                reason = "miss and LN end deadlines hold a position in `targets`, which `judged` matches in length"
            )]
            let skip = match d.kind {
                DeadlineKind::Miss => self.judged[d.index],
                DeadlineKind::LnEnd => {
                    self.judged[d.index]
                        && self.holding.map(|h| h.target) != Some(d.index)
                        && self.visual != Some(d.index)
                        && !self.bodies.iter().any(|b| b.target == d.index)
                }
                DeadlineKind::Mine
                | DeadlineKind::ScratchRelease
                | DeadlineKind::HcnTick
                | DeadlineKind::ChargeEnd
                | DeadlineKind::SongEnd => false,
            };
            if !skip {
                return Some(d);
            }
            self.next += 1;
        }
        None
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Bounds {
    lead_in: TimeUs,
    start: TimeUs,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Acceptance {
    Judged,
    LeadIn,
    ConversionOnly,
}

#[derive(Debug)]
pub struct Evaluator<'a> {
    chart: &'a Chart,
    rule: &'a RulePreset,
    device: &'a DeviceProfile,
    ln_mode: LnMode,
    charge_events: usize,
    tables: PerLaneClass<LaneTable>,
    lanes: [LaneState; LANE_COUNT],
    conversion: ConversionState,
    inputs: VecDeque<(TimeUs, PhysicalInputEvent)>,
    input_capacity: usize,
    finalized: Option<TimeUs>,
    final_deadline: TimeUs,
    section: Option<Bounds>,
    ended: bool,
    gauges: Gauges,
    seq: u64,
    tally: Tally,
    notes: NoteFacts,
    input: InputFacts,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PushError {
    Full,
    Finalized { time: TimeUs, finalized: TimeUs },
    OutOfOrder { time: TimeUs, last: TimeUs },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AdvanceError {
    Backward {
        watermark: TimeUs,
        finalized: TimeUs,
    },
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum JudgeAssist {
    #[default]
    Off,
    Expanded,
}

impl JudgeAssist {
    #[must_use]
    pub const fn of(expand_judge: bool) -> Self {
        if expand_judge {
            Self::Expanded
        } else {
            Self::Off
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Conditions {
    pub ln_mode: LnMode,
    pub judge: JudgeAssist,
}

impl From<LnMode> for Conditions {
    fn from(ln_mode: LnMode) -> Self {
        Self {
            ln_mode,
            judge: JudgeAssist::Off,
        }
    }
}

impl<'a> Evaluator<'a> {
    pub fn new(
        chart: &'a Chart,
        rule: &'a RulePreset,
        conditions: impl Into<Conditions>,
        device: &'a DeviceProfile,
        start: &InputStart,
        section: Option<&Section>,
        input_capacity: usize,
    ) -> Result<Self, EvalError> {
        let Conditions { ln_mode, judge } = conditions.into();
        rule.validate().map_err(EvalError::InvalidPreset)?;
        let bounds = match section {
            None => None,
            Some(s) => {
                let invalid = |field| EvalError::InvalidSection { field };
                if s.end < s.start {
                    return Err(invalid("range"));
                }
                if s.lead_in.0 < 0 {
                    return Err(invalid("lead_in"));
                }
                if !Gauges::accepts(&rule.gauges, &s.initial_gauges) {
                    return Err(invalid("initial_gauges"));
                }
                let lead_in = s.start.checked_sub(s.lead_in).ok_or(invalid("lead_in"))?;
                Some(Bounds {
                    lead_in,
                    start: s.start,
                })
            }
        };
        let in_section = |n: &bms_model::Note| section.is_none_or(|s| s.is_target(n));
        let headers = rule.headers.read(&chart.meta.judgment_headers);
        let tables = rule
            .window_policy
            .prepare(&rule.tables, headers.rank)
            .ok_or(EvalError::InvalidRank)?;
        let tables = match judge {
            JudgeAssist::Off => tables,
            JudgeAssist::Expanded => tables.expanded(),
        };
        let in_domain = |t: TimeUs| (-DOMAIN..=DOMAIN).contains(&t.0);
        if chart
            .lanes
            .iter()
            .flatten()
            .any(|n| !in_domain(n.time) || !in_domain(n.end()))
        {
            return Err(EvalError::TimeOverflow);
        }
        let in_effect = chart.ln_mode_in_effect(ln_mode);
        if in_effect != ln_mode {
            return Err(EvalError::LnModeMismatch {
                given: ln_mode,
                in_effect,
            });
        }
        let charge = ln_mode != LnMode::Ln;
        let judgeable =
            |n: &bms_model::Note| matches!(n.kind, NoteKind::Tap | NoteKind::Long { .. });
        let mut charge_events = 0_usize;
        let mut charge_final: Option<TimeUs> = None;
        let mut lanes: [LaneState; LANE_COUNT] = Default::default();
        for (lane, (state, notes)) in lanes.iter_mut().zip(&chart.lanes).enumerate() {
            let judgeable = |n: &bms_model::Note| judgeable(n) && in_section(n);
            let miss_after = match rule.miss {
                MissRule::PoorAfterLateBadOrOvertaken => {
                    tables.of_lane(lane_of(lane)).windows.bad.late
                }
            };
            state.targets = Vec::with_capacity(notes.iter().filter(|n| judgeable(n)).count());
            state.targets.extend(
                notes
                    .iter()
                    .enumerate()
                    .filter(|(_, n)| judgeable(n))
                    .map(|(i, _)| i),
            );
            state.judged = vec![false; state.targets.len()];
            if ln_mode == LnMode::Hcn {
                let longs = state
                    .targets
                    .iter()
                    .filter_map(|&i| notes.get(i))
                    .filter(|n| matches!(n.kind, NoteKind::Long { .. }))
                    .count();
                state.bodies = Vec::with_capacity(longs);
            }
            let table = tables.of_lane(lane_of(lane));
            let mut deadlines = Vec::with_capacity(notes.len() * 2);
            for (target, &i) in state.targets.iter().enumerate() {
                #[expect(
                    clippy::indexing_slicing,
                    reason = "construction: `targets` holds indices into this lane's notes"
                )]
                let note = notes[i];
                let miss = note
                    .time
                    .checked_add(miss_after)
                    .ok_or(EvalError::TimeOverflow)?;
                deadlines.push(Deadline {
                    time: miss,
                    kind: DeadlineKind::Miss,
                    index: target,
                });
                if let NoteKind::Long { end, .. } = note.kind {
                    deadlines.push(Deadline {
                        time: end,
                        kind: DeadlineKind::LnEnd,
                        index: target,
                    });
                    if charge {
                        let missed = end
                            .checked_add(table.ln_end.bad.late)
                            .ok_or(EvalError::TimeOverflow)?
                            .max(miss);
                        charge_final = charge_final.max(Some(missed));
                        charge_events = charge_events.saturating_add(1);
                    }
                    if ln_mode == LnMode::Hcn {
                        let body = end.0 - note.time.0 + table.windows.bad.early.0;
                        let ticks = body / rule.hcn.interval.0.max(1);
                        charge_events =
                            charge_events.saturating_add(usize::try_from(ticks).unwrap_or(0));
                    }
                }
            }
            for (i, note) in notes.iter().enumerate() {
                if matches!(note.kind, NoteKind::Mine { .. }) && in_section(note) {
                    deadlines.push(Deadline {
                        time: note.time,
                        kind: DeadlineKind::Mine,
                        index: i,
                    });
                }
            }
            deadlines.sort_unstable();
            state.deadlines = deadlines;
        }
        let notes = match rule.denominator {
            Denominator::Judgments => chart
                .lanes
                .iter()
                .flatten()
                .map(|n| match n.kind {
                    NoteKind::Tap => 1,
                    NoteKind::Long { .. } if charge => 2,
                    NoteKind::Long { .. } => 1,
                    NoteKind::Mine { .. } => 0,
                })
                .sum(),
        };
        if notes == 0 {
            return Err(EvalError::NoJudgeableNotes);
        }
        let final_deadline = lanes
            .iter()
            .filter_map(|l| l.deadlines.last().map(|d| d.time))
            .chain(charge_final)
            .max()
            .or(section.map(|s| s.start))
            .unwrap_or(TimeUs(0));
        let total_milli = match rule.total_mode {
            TotalMode::ScalesIncrease => headers
                .total_milli
                .unwrap_or_else(|| rule.default_total.milli(notes)),
        };
        let conversion = ConversionState::init(device, start)?;
        let mut input = InputFacts::NONE;
        input.open(|l| conversion.is_held(l));
        Ok(Self {
            chart,
            rule,
            device,
            ln_mode,
            charge_events,
            tables,
            lanes,
            conversion,
            inputs: VecDeque::with_capacity(input_capacity),
            input_capacity,
            finalized: None,
            final_deadline,
            section: bounds,
            ended: false,
            gauges: Gauges::new(
                &rule.gauges,
                total_milli,
                notes,
                section.map(|s| s.initial_gauges.as_slice()),
            ),
            seq: 0,
            tally: Tally::new(),
            notes: NoteFacts::new(chart),
            input,
        })
    }

    #[must_use]
    pub fn table(&self, lane: Lane) -> &LaneTable {
        self.tables.of_lane(lane)
    }

    fn lane_table(&self, index: usize) -> &LaneTable {
        self.tables.of_lane(lane_of(index))
    }

    #[must_use]
    pub const fn ln_mode(&self) -> LnMode {
        self.ln_mode
    }

    #[must_use]
    pub const fn tally(&self) -> &Tally {
        &self.tally
    }

    #[must_use]
    pub const fn notes(&self) -> &NoteFacts {
        &self.notes
    }

    #[must_use]
    pub const fn input(&self) -> &InputFacts {
        &self.input
    }

    #[must_use]
    pub fn gauges(&self) -> &[GaugeState] {
        self.gauges.states()
    }

    #[must_use]
    pub const fn final_deadline(&self) -> TimeUs {
        self.final_deadline
    }

    #[must_use]
    pub const fn is_complete(&self) -> bool {
        self.ended
    }

    #[must_use]
    pub fn max_events(&self, inputs: usize) -> usize {
        let g = self.gauges.states().len();
        let (notes, mines) = self.targets_and_mines();
        notes
            .saturating_mul(3 + g)
            .saturating_add(inputs.saturating_mul(2 + g))
            .saturating_add(mines.saturating_mul(1 + g))
            .saturating_add(self.charge_events.saturating_mul(1 + g))
            .saturating_add(1)
    }

    fn targets_and_mines(&self) -> (usize, usize) {
        let notes = self.lanes.iter().map(|l| l.targets.len()).sum();
        let mines = self
            .lanes
            .iter()
            .flat_map(|l| &l.deadlines)
            .filter(|d| d.kind == DeadlineKind::Mine)
            .count();
        (notes, mines)
    }

    #[must_use]
    pub fn table_bytes(&self) -> usize {
        let objects: usize = self.chart.lanes.iter().map(Vec::len).sum();
        let bodies: usize = self.lanes.iter().map(|l| l.bodies.capacity()).sum();
        objects
            .saturating_mul(TABLE_BYTES_PER_OBJECT)
            .saturating_add(self.note_bytes())
            .saturating_add(bodies.saturating_mul(size_of::<Body>()))
    }

    #[must_use]
    pub fn note_bytes(&self) -> usize {
        NoteFacts::heap_bytes_for(self.chart)
    }

    #[must_use]
    pub fn batch_bytes(&self, inputs: usize, held: usize) -> usize {
        let g = self.gauges.states().len();
        let (notes, mines) = self.targets_and_mines();
        let points = notes
            .saturating_add(inputs)
            .saturating_add(mines)
            .saturating_add(self.charge_events);
        let history = points
            .saturating_mul(2)
            .max(MIN_HISTORY_CAPACITY)
            .saturating_mul(size_of::<GaugePoint>());
        let per_gauge = history
            .saturating_add(size_of::<Vec<GaugePoint>>())
            .saturating_add(size_of::<GaugeResult>())
            .saturating_add(GAUGE_BYTES);
        let snapshot = held.saturating_mul(2 * HELD_BYTES);
        inputs
            .saturating_mul(4 * INPUT_BYTES + RING_SLOT_BYTES)
            .saturating_add(self.max_events(inputs).saturating_mul(EVENT_BYTES))
            .saturating_add(g.saturating_mul(per_gauge))
            .saturating_add(history)
            .saturating_add(self.table_bytes())
            .saturating_add(BATCH_SMALL_BYTES)
            .saturating_add(snapshot)
    }

    pub fn push_input(&mut self, ev: PhysicalInputEvent) -> Result<(), PushError> {
        let time = evaluation_time(&ev, self.device);
        if let Some(finalized) = self.finalized
            && time <= finalized
        {
            return Err(PushError::Finalized { time, finalized });
        }
        if let Some(&(last, _)) = self.inputs.back()
            && time < last
        {
            return Err(PushError::OutOfOrder { time, last });
        }
        if self.inputs.len() >= self.input_capacity {
            return Err(PushError::Full);
        }
        self.inputs.push_back((time, ev));
        Ok(())
    }

    pub fn advance_to(
        &mut self,
        watermark: TimeUs,
        out: &mut Vec<JudgeEvent>,
    ) -> Result<(), AdvanceError> {
        if let Some(finalized) = self.finalized
            && watermark < finalized
        {
            return Err(AdvanceError::Backward {
                watermark,
                finalized,
            });
        }
        self.finalized = Some(watermark);
        loop {
            let input = self
                .inputs
                .front()
                .map(|&(t, _)| t)
                .filter(|&t| t <= watermark);
            let deadline = self.next_deadline().filter(|(d, _)| d.time <= watermark);
            match (input, deadline) {
                (None, None) => {
                    self.input.convert_to(watermark);
                    return Ok(());
                }
                (Some(t), Some((d, lane))) => {
                    let deadline_first = match self.rule.same_time_order {
                        SameTimeOrder::InputsFirst => d.time < t,
                    };
                    if deadline_first {
                        self.process_deadline(d, lane, out);
                        self.sync_hcn(d.time);
                    } else {
                        self.process_input(out);
                        self.sync_hcn(t);
                    }
                }
                (Some(t), None) => {
                    self.process_input(out);
                    self.sync_hcn(t);
                }
                (None, Some((d, lane))) => {
                    self.process_deadline(d, lane, out);
                    self.sync_hcn(d.time);
                }
            }
        }
    }

    fn sync_hcn(&mut self, t: TimeUs) {
        if self.ln_mode != LnMode::Hcn {
            return;
        }
        for (lane, state) in self.lanes.iter().enumerate() {
            let l = lane_of(lane);
            let held = self.conversion.is_held(l);
            let next = state.bodies.first().map(|b| {
                let note = state.targets.get(b.target).copied().unwrap_or(0);
                let gaining = held || b.kept;
                let since = match self.notes.hcn(l) {
                    Some(p) if p.gaining == gaining => p.since,
                    _ => t,
                };
                HcnBodyState {
                    note,
                    end: b.end,
                    gaining,
                    since,
                }
            });
            self.notes.set_hcn(l, next);
        }
    }

    pub fn feedback_to(
        &mut self,
        inputs: &[PhysicalInputEvent],
        watermark: TimeUs,
        mut sound: impl FnMut(Lane, SoundId, TimeUs),
    ) {
        for ev in inputs {
            let t = evaluation_time(ev, self.device).min(watermark);
            self.feedback_releases(|d| d < t);
            let edges = self.conversion.apply(ev, t);
            for &edge in edges.as_slice() {
                match edge {
                    LaneEdge::Turn(..) => {}
                    LaneEdge::Press(lane, _) => {
                        self.input.press(lane, t);
                        let table = *self.lane_table(lane.index());
                        let scan = self.scan(lane.index(), t, &table);
                        if let Some(s) = self.sound_of(lane.index(), &scan) {
                            sound(lane, s, ev.received);
                        }
                    }
                    LaneEdge::Release(lane) => self.input.release(lane, t),
                }
            }
        }
        self.feedback_releases(|d| d <= watermark);
        self.input.convert_to(watermark);
    }

    fn feedback_releases(&mut self, due: impl Fn(TimeUs) -> bool) {
        while let Some((at, _, axis)) = self.conversion.next_release().filter(|&(d, ..)| due(d)) {
            if let Some(LaneEdge::Release(lane)) = self.conversion.release_due(axis) {
                self.input.release(lane, at);
            }
        }
    }

    fn next_deadline(&mut self) -> Option<(Deadline, usize)> {
        let mut best: Option<(Deadline, usize)> = None;
        let mut offer = |d: Deadline, lane: usize| {
            if best.is_none_or(|(b, bl)| (d.time, d.kind, lane) < (b.time, b.kind, bl)) {
                best = Some((d, lane));
            }
        };
        for (lane, state) in self.lanes.iter_mut().enumerate() {
            if let Some(d) = state.head() {
                offer(d, lane);
            }
        }
        let interval = self.rule.hcn.interval.0;
        for (lane, state) in self.lanes.iter().enumerate() {
            if let Some(charge) = state.charge {
                let d = Deadline {
                    time: charge.missed,
                    kind: DeadlineKind::ChargeEnd,
                    index: lane,
                };
                offer(d, lane);
            }
            let held = self.conversion.is_held(lane_of(lane));
            for body in &state.bodies {
                let left = if body.acc >= interval || body.acc <= -interval {
                    0
                } else if body.kept || held {
                    interval - body.acc
                } else {
                    interval + body.acc
                };
                let time = TimeUs(body.since.0.saturating_add(left));
                if time <= body.end {
                    let d = Deadline {
                        time,
                        kind: DeadlineKind::HcnTick,
                        index: lane,
                    };
                    offer(d, lane);
                }
            }
        }
        if let Some((time, lane, axis)) = self.conversion.next_release() {
            let d = Deadline {
                time,
                kind: DeadlineKind::ScratchRelease,
                index: axis,
            };
            offer(d, lane.index());
        }
        if !self.ended {
            let end = Deadline {
                time: self.final_deadline,
                kind: DeadlineKind::SongEnd,
                index: 0,
            };
            offer(end, 0);
        }
        best
    }

    fn process_deadline(&mut self, d: Deadline, lane: usize, out: &mut Vec<JudgeEvent>) {
        match d.kind {
            DeadlineKind::SongEnd => {
                self.ended = true;
                self.emit(d.time, None, JudgeEventKind::SongEnd, out);
                return;
            }
            DeadlineKind::ScratchRelease => {
                self.accrue_bodies(d.time);
                if let Some(LaneEdge::Release(lane)) = self.conversion.release_due(d.index) {
                    self.input.release(lane, d.time);
                    self.release(lane.index(), d.time, None, out);
                }
                self.end_released_charge(d.time, None, out);
                return;
            }
            DeadlineKind::HcnTick => {
                self.settle(lane, d.time, out);
                return;
            }
            DeadlineKind::ChargeEnd => {
                if let Some(charge) = self.lanes.get_mut(lane).and_then(|s| s.charge.take()) {
                    self.end_visual(lane, charge.target, d.time, None, out);
                    let (t, target) = (d.time, charge.target);
                    self.score(lane, target, Judgment::Poor, None, None, true, t, None, out);
                }
                return;
            }
            DeadlineKind::Miss | DeadlineKind::LnEnd | DeadlineKind::Mine => {}
        }
        #[expect(
            clippy::indexing_slicing,
            reason = "`lane` comes from `Lane::index`, below LANE_COUNT"
        )]
        let state = &mut self.lanes[lane];
        state.next += 1;
        #[expect(
            clippy::indexing_slicing,
            reason = "`lane` is below LANE_COUNT; a miss or LN end deadline holds a position in `targets`, a mine one an index into the chart lane"
        )]
        match d.kind {
            DeadlineKind::Miss => self.miss(lane, d.index, d.time, None, out),
            DeadlineKind::LnEnd => {
                self.settle(lane, d.time, out);
                let state = &mut self.lanes[lane];
                let visual = state.visual == Some(d.index);
                let held = state.holding.filter(|h| h.target == d.index);
                let note = state.targets[d.index];
                if visual {
                    state.visual = None;
                    self.notes.set_hold(lane_of(lane), None);
                }
                if held.is_some() {
                    state.holding = None;
                }
                if visual {
                    let kind = JudgeEventKind::LnHoldEnded {
                        lane: lane_of(lane),
                        note,
                    };
                    self.emit(d.time, None, kind, out);
                }
                if let Some(held) = held {
                    self.score(
                        lane,
                        d.index,
                        held.judgment,
                        Some(held.deviation),
                        None,
                        false,
                        d.time,
                        None,
                        out,
                    );
                }
            }
            DeadlineKind::Mine => {
                if self.conversion.is_held(lane_of(lane)) {
                    let damage = match self.chart.lanes[lane][d.index].kind {
                        NoteKind::Mine { damage } => damage,
                        NoteKind::Tap | NoteKind::Long { .. } => 0,
                    };
                    self.notes.set_done(lane_of(lane), d.index);
                    let kind = JudgeEventKind::MineHit {
                        lane: lane_of(lane),
                        note: d.index,
                    };
                    self.emit(d.time, None, kind, out);
                    self.change_gauges(Cause::Mine(damage), d.time, None, out);
                }
            }
            DeadlineKind::ScratchRelease
            | DeadlineKind::HcnTick
            | DeadlineKind::ChargeEnd
            | DeadlineKind::SongEnd => {}
        }
    }

    fn accrue_bodies(&mut self, t: TimeUs) {
        for lane in 0..LANE_COUNT {
            self.accrue(lane, t);
        }
    }

    fn accrue(&mut self, lane: usize, t: TimeUs) {
        let held = self.conversion.is_held(lane_of(lane));
        let Some(state) = self.lanes.get_mut(lane) else {
            return;
        };
        for body in &mut state.bodies {
            let t = t.min(body.end);
            if t <= body.since {
                continue;
            }
            let dt = t.0 - body.since.0;
            body.acc = if held || body.kept {
                body.acc.saturating_add(dt)
            } else {
                body.acc.saturating_sub(dt)
            };
            body.since = t;
        }
    }

    fn settle(&mut self, lane: usize, t: TimeUs, out: &mut Vec<JudgeEvent>) {
        self.accrue(lane, t);
        let interval = self.rule.hcn.interval.0;
        loop {
            let Some(state) = self.lanes.get_mut(lane) else {
                return;
            };
            let Some(body) = state
                .bodies
                .iter_mut()
                .find(|b| b.acc >= interval || b.acc <= -interval)
            else {
                break;
            };
            let gain = body.acc > 0;
            body.acc = 0;
            let (at, target) = (body.since, body.target);
            let note = state.targets.get(target).copied().unwrap_or(0);
            let kind = JudgeEventKind::HcnTick {
                lane: lane_of(lane),
                note,
                gain,
            };
            self.emit(at, None, kind, out);
            let hcn = self.rule.hcn;
            let cause = Cause::HcnTick {
                gain,
                num: hcn.num,
                den: hcn.den,
            };
            self.change_gauges(cause, at, None, out);
        }
        if let Some(state) = self.lanes.get_mut(lane) {
            state.bodies.retain(|b| b.end > t);
        }
    }

    fn miss(
        &mut self,
        lane: usize,
        k: usize,
        t: TimeUs,
        origin: Option<TimeUs>,
        out: &mut Vec<JudgeEvent>,
    ) {
        self.judge(lane, k, Judgment::Poor, None, t, origin, out);
        // Source: SF-030
        if let Some(end) = self.charge_end(lane, k) {
            self.score(lane, k, Judgment::Poor, None, None, true, t, origin, out);
            self.start_body(lane, k, end, t);
        }
    }

    fn charge_end(&self, lane: usize, k: usize) -> Option<TimeUs> {
        if self.ln_mode == LnMode::Ln {
            return None;
        }
        let state = self.lanes.get(lane)?;
        let &i = state.targets.get(k)?;
        match self.chart.lanes.get(lane)?.get(i)?.kind {
            NoteKind::Long { end, .. } => Some(end),
            NoteKind::Tap | NoteKind::Mine { .. } => None,
        }
    }

    fn start_body(&mut self, lane: usize, k: usize, end: TimeUs, t: TimeUs) {
        if self.ln_mode != LnMode::Hcn || t >= end {
            return;
        }
        if let Some(state) = self.lanes.get_mut(lane) {
            state.bodies.push(Body {
                target: k,
                end,
                acc: 0,
                since: t,
                kept: false,
            });
        }
    }

    fn end_visual(
        &mut self,
        lane: usize,
        k: usize,
        t: TimeUs,
        origin: Option<TimeUs>,
        out: &mut Vec<JudgeEvent>,
    ) {
        let Some(state) = self.lanes.get_mut(lane) else {
            return;
        };
        if state.visual != Some(k) {
            return;
        }
        state.visual = None;
        let note = state.targets.get(k).copied().unwrap_or(0);
        self.notes.set_hold(lane_of(lane), None);
        let kind = JudgeEventKind::LnHoldEnded {
            lane: lane_of(lane),
            note,
        };
        self.emit(t, origin, kind, out);
    }

    fn end_charge(
        &mut self,
        lane: usize,
        t: TimeUs,
        origin: Option<TimeUs>,
        out: &mut Vec<JudgeEvent>,
    ) {
        let Some(charge) = self.lanes.get_mut(lane).and_then(|s| s.charge.take()) else {
            return;
        };
        let d = TimeUs(t.0 - charge.end.0);
        let judgment = self.lane_table(lane).ln_end.judgment_of(d);
        if judgment <= Judgment::Good
            && let Some(body) = self
                .lanes
                .get_mut(lane)
                .and_then(|s| s.bodies.iter_mut().find(|b| b.target == charge.target))
        {
            body.kept = true;
        }
        self.end_visual(lane, charge.target, t, origin, out);
        self.score(
            lane,
            charge.target,
            judgment,
            Some(d),
            None,
            true,
            t,
            origin,
            out,
        );
    }

    fn turn(
        &mut self,
        lane: usize,
        t: TimeUs,
        origin: TimeUs,
        input: PressInput,
        out: &mut Vec<JudgeEvent>,
    ) {
        let ends = self
            .lanes
            .get(lane)
            .and_then(|s| s.charge)
            .is_some_and(|c| c.ended_by(input));
        if ends {
            self.end_charge(lane, t, Some(origin), out);
        }
    }

    fn end_released_charge(
        &mut self,
        t: TimeUs,
        origin: Option<TimeUs>,
        out: &mut Vec<JudgeEvent>,
    ) {
        let lane = Lane::SCRATCH.index();
        let Some(charge) = self.lanes.get(lane).and_then(|s| s.charge) else {
            return;
        };
        let Some(by) = charge.pressed_by else {
            return;
        };
        if self.conversion.is_pressed(by) {
            return;
        }
        let early = charge.end.0 - self.lane_table(lane).ln_end.bad.early.0;
        // Source: SF-031
        if !by.directional || t.0 < early {
            self.end_charge(lane, t, origin, out);
        }
    }

    fn process_input(&mut self, out: &mut Vec<JudgeEvent>) {
        let Some((t, ev)) = self.inputs.pop_front() else {
            return;
        };
        self.accrue_bodies(t);
        let edges = self.conversion.apply(&ev, t);
        let acceptance = self.acceptance(t);
        let lead_in = acceptance == Acceptance::LeadIn;
        for &edge in edges.as_slice() {
            match edge {
                LaneEdge::Press(lane, _) => self.input.press(lane, t),
                LaneEdge::Release(lane) => self.input.release(lane, t),
                LaneEdge::Turn(..) => {}
            }
            if acceptance == Acceptance::ConversionOnly {
                continue;
            }
            match edge {
                LaneEdge::Press(lane, input) => {
                    self.press(lane.index(), t, ev.received, lead_in, input, out);
                }
                LaneEdge::Release(lane) => self.release(lane.index(), t, Some(ev.received), out),
                LaneEdge::Turn(lane, input) => {
                    self.turn(lane.index(), t, ev.received, input, out);
                }
            }
        }
        if acceptance != Acceptance::ConversionOnly {
            self.end_released_charge(t, Some(ev.received), out);
        }
    }

    fn acceptance(&self, t: TimeUs) -> Acceptance {
        match self.section {
            None => Acceptance::Judged,
            Some(b) if t < b.lead_in || t > self.final_deadline => Acceptance::ConversionOnly,
            Some(b) if t < b.start => Acceptance::LeadIn,
            Some(_) => Acceptance::Judged,
        }
    }

    fn scan(&self, lane: usize, t: TimeUs, table: &LaneTable) -> Scan {
        let (bad, good) = (table.windows.bad, table.windows.good);
        let range = table.empty_poor;
        #[expect(
            clippy::indexing_slicing,
            reason = "`lane` comes from `Lane::index`, below LANE_COUNT"
        )]
        let (notes, state) = (&self.chart.lanes[lane], &self.lanes[lane]);
        let at = i128::from(t.0);
        let late = i128::from(bad.late.0.max(range.behind.0));
        #[expect(
            clippy::indexing_slicing,
            reason = "`targets` holds indices into the lane's notes"
        )]
        let start = state
            .targets
            .partition_point(|&i| i128::from(notes[i].time.0) < at - late);
        let mut primary: Option<(i128, usize)> = None;
        let mut against: Option<(i128, usize)> = None;
        let mut before = start.checked_sub(1);
        let targets = state.targets.iter().skip(start);
        let judged = state.judged.iter().skip(start);
        for (k, (&i, &judged)) in (start..).zip(targets.zip(judged)) {
            #[expect(
                clippy::indexing_slicing,
                reason = "`targets` holds indices into the lane's notes"
            )]
            let d = at - i128::from(notes[i].time.0);
            if d > 0 {
                before = Some(k);
            }
            let past_bad = d < -i128::from(bad.early.0);
            if past_bad && primary.is_some() {
                break;
            }
            let near = -i128::from(range.ahead.0) <= d && d <= i128::from(range.behind.0);
            if near && against.is_none_or(|(c, _)| d.abs() < c.abs()) {
                against = Some((d, k));
            }
            if past_bad && (against.is_some() || d < -i128::from(range.ahead.0)) {
                break;
            }
            if judged || past_bad || d > i128::from(bad.late.0) {
                continue;
            }
            let replaces = match (self.rule.assignment, primary) {
                (_, None) => true,
                (Assignment::NearestTiesEarlier, Some((c, _))) => d.abs() < c.abs(),
                (Assignment::ComboPriority, Some((c, _))) => {
                    c > i128::from(good.late.0) && d >= -i128::from(good.early.0)
                }
            };
            if replaces {
                primary = Some((d, k));
            }
        }
        Scan {
            primary,
            against: against.map(|(_, k)| k),
            before,
        }
    }

    fn sound_of(&self, lane: usize, scan: &Scan) -> Option<SoundId> {
        let state = self.lanes.get(lane)?;
        let k = scan
            .primary
            .map(|(_, k)| k)
            .or(scan.against)
            .or(scan.before)
            .or((!state.targets.is_empty()).then_some(0))?;
        let &i = state.targets.get(k)?;
        self.chart.lanes.get(lane)?.get(i)?.sound
    }

    fn press(
        &mut self,
        lane: usize,
        t: TimeUs,
        origin: TimeUs,
        lead_in: bool,
        input: PressInput,
        out: &mut Vec<JudgeEvent>,
    ) {
        if let Some(charge) = self.lanes.get(lane).and_then(|s| s.charge) {
            if charge.ended_by(input) {
                self.end_charge(lane, t, Some(origin), out);
            }
            return;
        }
        let table = *self.lane_table(lane);
        #[expect(
            clippy::indexing_slicing,
            reason = "`lane` comes from `Lane::index`, below LANE_COUNT"
        )]
        let notes = &self.chart.lanes[lane];
        #[expect(
            clippy::indexing_slicing,
            reason = "`lane` comes from `Lane::index`, below LANE_COUNT"
        )]
        let state = &self.lanes[lane];
        let scan = self.scan(lane, t, &table);
        let Scan {
            primary: best,
            against,
            ..
        } = scan;
        if lead_in && best.is_none() {
            return;
        }
        let empty_poor = against
            .filter(|_| best.is_none())
            .and_then(|k| state.targets.get(k))
            .and_then(|&i| notes.get(i))
            .map(|n| TimeUs(t.0.saturating_sub(n.time.0)));
        let rule = self.rule.empty_poor;
        if let Some(sound) = self.sound_of(lane, &scan) {
            self.emit(
                t,
                Some(origin),
                JudgeEventKind::PlaySound {
                    lane: lane_of(lane),
                    sound,
                },
                out,
            );
        }
        if let Some((deviation, k)) = best {
            match self.rule.miss {
                MissRule::PoorAfterLateBadOrOvertaken =>
                {
                    #[expect(
                        clippy::indexing_slicing,
                        reason = "`lane` comes from `Lane::index`, below LANE_COUNT"
                    )]
                    for j in self.lanes[lane].cursor..k {
                        self.miss(lane, j, t, Some(origin), out);
                    }
                }
            }
            #[expect(
                clippy::indexing_slicing,
                reason = "`lane` is below LANE_COUNT, `k` is a candidate below `targets.len()`, and `targets` indexes the lane's notes"
            )]
            let (index, note) = {
                let i = self.lanes[lane].targets[k];
                (i, self.chart.lanes[lane][i])
            };
            let deviation = TimeUs(i64::try_from(deviation).unwrap_or(i64::MAX));
            let judgment = judgment_of(&table.windows, deviation);
            if let Some(end) = self.charge_end(lane, k) {
                self.take_charge_head(
                    lane, k, index, end, judgment, deviation, t, origin, input, out,
                );
                return;
            }
            let before_end = match note.kind {
                NoteKind::Long { end, .. } => match self.rule.ln_mode.late_head {
                    LateHeadRule::CompletesAtPress => (t < end).then_some(end),
                },
                NoteKind::Tap | NoteKind::Mine { .. } => None,
            };
            let Some(end) = before_end else {
                self.judge(lane, k, judgment, Some(deviation), t, Some(origin), out);
                return;
            };
            #[expect(
                clippy::indexing_slicing,
                reason = "`lane` comes from `Lane::index`, below LANE_COUNT"
            )]
            let state = &mut self.lanes[lane];
            state.visual = Some(k);
            let hold = NoteHold {
                note: index,
                start: t,
                end,
            };
            self.notes.set_hold(lane_of(lane), Some(hold));
            if judgment == Judgment::Bad {
                self.judge(lane, k, judgment, Some(deviation), t, Some(origin), out);
                return;
            }
            state.mark_judged(k);
            self.notes.set_done(lane_of(lane), index);
            state.holding = Some(Held {
                target: k,
                judgment,
                deviation,
            });
            let kind = JudgeEventKind::LnHeld {
                lane: lane_of(lane),
                note: index,
                judgment,
                deviation,
                presses: self.presses_at(lane, t),
            };
            self.emit(t, Some(origin), kind, out);
            return;
        }
        if let Some(deviation) = empty_poor {
            self.tally.empty_poor = self.tally.empty_poor.saturating_add(1);
            let side = if deviation.0 <= 0 {
                &mut self.tally.empty_poor_early
            } else {
                &mut self.tally.empty_poor_late
            };
            *side = side.saturating_add(1);
            if rule.counted {
                let c = self.tally.count_mut(Judgment::Poor);
                *c = c.saturating_add(1);
            }
            if rule.breaks_combo {
                self.tally.combo = 0;
            }
            if rule.counts_bp {
                self.tally.bp = self.tally.bp.saturating_add(1);
            }
            self.emit(
                t,
                Some(origin),
                JudgeEventKind::EmptyPoor {
                    lane: lane_of(lane),
                    deviation,
                    presses: self.presses_at(lane, t),
                },
                out,
            );
            self.change_gauges(Cause::EmptyPoor, t, Some(origin), out);
        }
    }

    fn release(
        &mut self,
        lane: usize,
        t: TimeUs,
        origin: Option<TimeUs>,
        out: &mut Vec<JudgeEvent>,
    ) {
        #[expect(
            clippy::indexing_slicing,
            reason = "`lane` comes from `Lane::index`, below LANE_COUNT"
        )]
        let state = &mut self.lanes[lane];
        let visual = state.visual.take();
        let held = state.holding.take();
        #[expect(
            clippy::indexing_slicing,
            reason = "the visual hold is a position in `targets`"
        )]
        let visual = visual.map(|k| state.targets[k]);
        if let Some(note) = visual {
            self.notes.set_hold(lane_of(lane), None);
            let kind = JudgeEventKind::LnHoldEnded {
                lane: lane_of(lane),
                note,
            };
            self.emit(t, origin, kind, out);
        }
        if self
            .lanes
            .get(lane)
            .and_then(|s| s.charge)
            .is_some_and(|c| c.pressed_by.is_none())
        {
            self.end_charge(lane, t, origin, out);
        }
        let Some(held) = held else {
            return;
        };
        #[expect(
            clippy::indexing_slicing,
            reason = "`lane` is below LANE_COUNT, `held.target` is a position in `targets`, and `targets` indexes the lane's notes"
        )]
        let end = self.chart.lanes[lane][self.lanes[lane].targets[held.target]].end();
        let before = TimeUs(t.0 - end.0);
        let judgment = held
            .judgment
            .max(self.lane_table(lane).ln_end.early_judgment(before));
        self.score(
            lane,
            held.target,
            judgment,
            Some(held.deviation),
            Some(before),
            false,
            t,
            origin,
            out,
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn take_charge_head(
        &mut self,
        lane: usize,
        k: usize,
        index: usize,
        end: TimeUs,
        judgment: Judgment,
        deviation: TimeUs,
        t: TimeUs,
        origin: TimeUs,
        input: PressInput,
        out: &mut Vec<JudgeEvent>,
    ) {
        let scratch = lane_of(lane) == Lane::SCRATCH;
        let table = *self.lane_table(lane);
        let head_miss = t.0 - deviation.0 + table.windows.bad.late.0;
        let missed = TimeUs((end.0 + table.ln_end.bad.late.0).max(head_miss));
        if let Some(state) = self.lanes.get_mut(lane) {
            state.charge = Some(Charge {
                target: k,
                end,
                missed,
                pressed_by: scratch.then_some(input),
            });
            if t < end {
                state.visual = Some(k);
                let hold = NoteHold {
                    note: index,
                    start: t,
                    end,
                };
                self.notes.set_hold(lane_of(lane), Some(hold));
            }
        }
        self.judge(lane, k, judgment, Some(deviation), t, Some(origin), out);
        self.start_body(lane, k, end, t);
    }

    #[allow(clippy::too_many_arguments)]
    fn judge(
        &mut self,
        lane: usize,
        target: usize,
        judgment: Judgment,
        deviation: Option<TimeUs>,
        time: TimeUs,
        origin: Option<TimeUs>,
        out: &mut Vec<JudgeEvent>,
    ) {
        #[expect(
            clippy::indexing_slicing,
            reason = "`lane` comes from `Lane::index`, below LANE_COUNT"
        )]
        let state = &mut self.lanes[lane];
        state.mark_judged(target);
        if let Some(&note) = state.targets.get(target) {
            self.notes.set_done(lane_of(lane), note);
        }
        self.score(
            lane, target, judgment, deviation, None, false, time, origin, out,
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn score(
        &mut self,
        lane: usize,
        target: usize,
        judgment: Judgment,
        deviation: Option<TimeUs>,
        release: Option<TimeUs>,
        end: bool,
        time: TimeUs,
        origin: Option<TimeUs>,
        out: &mut Vec<JudgeEvent>,
    ) {
        #[expect(
            clippy::indexing_slicing,
            reason = "`lane` comes from `Lane::index`, below LANE_COUNT, and callers pass a position in `targets`"
        )]
        let note = self.lanes[lane].targets[target];
        let score = &self.rule.score;
        let c = self.tally.count_mut(judgment);
        *c = c.saturating_add(1);
        self.tally.ex_score = self.tally.ex_score.saturating_add(*score.ex.get(judgment));
        self.tally.apply(
            *score.breaks_combo.get(judgment),
            *score.counts_bp.get(judgment),
        );
        let side = if side_deviation(deviation, release).is_some_and(|d| d.0 <= 0) {
            &mut self.tally.early
        } else {
            &mut self.tally.late
        };
        let n = per_mut(side, judgment);
        *n = n.saturating_add(1);
        let kind = JudgeEventKind::Judged {
            lane: lane_of(lane),
            note,
            judgment,
            deviation,
            release,
            combo: self.tally.combo,
            presses: self.presses_at(lane, time),
            end,
        };
        self.emit(time, origin, kind, out);
        self.change_gauges(Cause::Judged(judgment), time, origin, out);
    }

    fn change_gauges(
        &mut self,
        cause: Cause,
        time: TimeUs,
        origin: Option<TimeUs>,
        out: &mut Vec<JudgeEvent>,
    ) {
        self.gauges
            .apply(&self.rule.gauges, &self.rule.mine, cause, time);
        for gauge in 0..self.gauges.states().len() {
            #[expect(
                clippy::indexing_slicing,
                reason = "the loop keeps `gauge` below the number of states"
            )]
            let s = self.gauges.states()[gauge];
            let kind = JudgeEventKind::Gauge {
                gauge,
                value: s.value,
                reference: s.reference,
            };
            self.emit(time, origin, kind, out);
        }
    }

    fn presses_at(&self, lane: usize, t: TimeUs) -> u32 {
        self.input.lane(lane_of(lane)).presses_at(t)
    }

    fn emit(
        &mut self,
        time: TimeUs,
        origin: Option<TimeUs>,
        kind: JudgeEventKind,
        out: &mut Vec<JudgeEvent>,
    ) {
        out.push(JudgeEvent {
            seq: self.seq,
            time,
            origin,
            kind,
        });
        self.seq += 1;
    }
}

fn judgment_of(windows: &JudgeWindows, deviation: TimeUs) -> Judgment {
    windows
        .table()
        .into_iter()
        .find(|(_, w)| -w.early.0 <= deviation.0 && deviation.0 <= w.late.0)
        .map_or(Judgment::Poor, |(j, _)| j)
}

fn lane_of(index: usize) -> Lane {
    u8::try_from(index)
        .ok()
        .and_then(Lane::new)
        .unwrap_or(Lane::SCRATCH)
}

#[cfg(tapestry_lint_fixtures)]
#[path = "../lint-fixtures/in_play/mod.rs"]
mod lint_fixtures;
