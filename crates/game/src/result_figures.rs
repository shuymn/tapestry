use bms_model::{Chart, LnMode, NoteKind, TimeUs};
use eval::{ComboLamp, Evaluation, JudgeEvent, JudgeEventKind, side_deviation};
use replay::verify::Coverage;
use rules::{GaugeValue, Judgment, RulePreset};

use crate::bests::BestLamp;
use crate::judge_bins::channel;

pub const TIMELINE_BIN_US: i64 = 1_000_000;

pub const MAX_TIMELINE_BINS: usize = 512;

pub const TIMELINE_CHANNELS: usize = 9;

pub const TIMING_RANGE_US: i64 = 150_000;

const RANK_LOW: [u128; 8] = [0, 6, 9, 12, 15, 18, 21, 24];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ResultBasis {
    pub notes: u32,
    pub timeline: TimelineAxis,
    pub notes_per_bin: [u32; MAX_TIMELINE_BINS],
    pub random: bool,
    pub sectioned: bool,
    pub assisted: bool,
}

impl ResultBasis {
    #[must_use]
    pub fn of(
        chart: &Chart,
        ln_mode: LnMode,
        section: Option<(TimeUs, TimeUs)>,
        seeded: bool,
    ) -> Self {
        let judged = |note: &&bms_model::Note| {
            !matches!(note.kind, NoteKind::Mine { .. })
                && section.is_none_or(|(start, end)| {
                    start <= note.time && note.time < end && note.end() < end
                })
        };
        let mut notes = 0_u32;
        let mut last = None;
        for note in chart.lanes.iter().flatten().filter(judged) {
            notes = notes.saturating_add(ln_mode.judgments(&note.kind));
            last = last.max(Some(note.time));
        }
        let origin = section.map_or(TimeUs(0), |(start, _)| start);
        let timeline = TimelineAxis::new(origin, last.unwrap_or(origin));
        let mut notes_per_bin = [0_u32; MAX_TIMELINE_BINS];
        for note in chart.lanes.iter().flatten().filter(judged) {
            if let Some(n) = timeline
                .bin(note.time)
                .and_then(|b| notes_per_bin.get_mut(usize::from(b)))
            {
                *n = n.saturating_add(ln_mode.judgments(&note.kind));
            }
        }
        Self {
            notes,
            timeline,
            notes_per_bin,
            random: seeded,
            sectioned: section.is_some(),
            assisted: false,
        }
    }

    #[must_use]
    pub fn notes_used(&self) -> &[u32] {
        self.notes_per_bin
            .get(..usize::from(self.timeline.count))
            .unwrap_or(&self.notes_per_bin)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rate {
    pub rate_bp: u32,
    pub grade: u8,
}

impl Rate {
    #[must_use]
    pub fn of(ex: u32, max_ex: u32) -> Option<Self> {
        if max_ex == 0 {
            return None;
        }
        let (e, m) = (u128::from(ex), u128::from(max_ex));
        let grade = RANK_LOW
            .iter()
            .rposition(|&low| 27 * e >= low * m)
            .unwrap_or(0);
        Some(Self {
            rate_bp: u32::try_from(10_000 * e / m).unwrap_or(u32::MAX),
            grade: u8::try_from(grade).unwrap_or(0),
        })
    }
}

#[must_use]
pub fn next_rank(ex: u32, max_ex: u32) -> u32 {
    let (e, m) = (u128::from(ex), u128::from(max_ex));
    let next = RANK_LOW
        .iter()
        .skip(1)
        .find(|&&low| 27 * e < low * m)
        .map_or(m.saturating_sub(e), |&low| {
            (low * m).div_ceil(27).saturating_sub(e)
        });
    u32::try_from(next).unwrap_or(u32::MAX)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ResultFigures {
    pub notes: u32,
    pub max_ex: u32,
    pub rate: Option<Rate>,
    pub next_rank: u32,
    pub clear: BestLamp,
    pub cleared: bool,
    pub gauge_permille: u16,
    pub timing: Option<TimingStats>,
    pub duration_us: Option<u32>,
    pub areas: [[i16; 2]; 5],
}

impl ResultFigures {
    #[must_use]
    pub const fn assisted(mut self, assisted: bool) -> Self {
        if assisted {
            self.clear = if self.cleared {
                BestLamp::Assist
            } else {
                BestLamp::Failed
            };
        }
        self
    }

    #[must_use]
    pub fn of(
        e: &Evaluation,
        chart: &Chart,
        preset: &RulePreset,
        notes: u32,
        emphasized: Option<usize>,
    ) -> Self {
        let w = preset.score.ex;
        let weight = [w.perfect, w.great, w.good, w.bad, w.poor]
            .into_iter()
            .max()
            .unwrap_or(0);
        let max_ex = u32::try_from(u64::from(notes) * u64::from(weight)).unwrap_or(u32::MAX);
        let ex = e.tally.ex_score;
        let shown = emphasized.and_then(|i| e.gauges.get(i));
        let clear = lamp(e, preset);
        Self {
            notes,
            max_ex,
            rate: Rate::of(ex, max_ex),
            next_rank: next_rank(ex, max_ex),
            clear,
            cleared: clear != BestLamp::Failed,
            gauge_permille: shown.map_or(0, |g| permille(g.value)),
            timing: TimingStats::of(&e.events),
            duration_us: mean_duration(&e.events, notes),
            areas: judge_areas(chart, preset),
        }
    }
}

#[must_use]
pub fn judge_areas(chart: &Chart, preset: &RulePreset) -> [[i16; 2]; 5] {
    let headers = preset.headers.read(&chart.meta.judgment_headers);
    let Some(tables) = preset.window_policy.prepare(&preset.tables, headers.rank) else {
        return [[0; 2]; 5];
    };
    let ms = |t: TimeUs| {
        let v = (t.0 / 1_000).clamp(i64::from(i16::MIN), i64::from(i16::MAX));
        i16::try_from(v).unwrap_or(0)
    };
    let k = &tables.keys;
    let area = |late: TimeUs, early: TimeUs| [ms(TimeUs(late.0.saturating_neg())), ms(early)];
    let w = &k.windows;
    [
        area(w.perfect.late, w.perfect.early),
        area(w.great.late, w.great.early),
        area(w.good.late, w.good.early),
        area(w.bad.late, w.bad.early),
        area(k.empty_poor.behind, k.empty_poor.ahead),
    ]
}

pub(crate) fn permille(v: GaugeValue) -> u16 {
    let tenth = GaugeValue::PERCENT / 10;
    let p = v.0.max(0) / tenth;
    let p = if p == 0 && v.0 > 0 { 1 } else { p };
    u16::try_from(p).unwrap_or(u16::MAX)
}

fn lamp(e: &Evaluation, preset: &RulePreset) -> BestLamp {
    match e.combo_lamp(preset) {
        ComboLamp::Max => return BestLamp::Max,
        ComboLamp::Perfect => return BestLamp::Perfect,
        ComboLamp::FullCombo => return BestLamp::FullCombo,
        ComboLamp::None => {}
    }
    preset
        .gauges
        .iter()
        .zip(&e.gauges)
        .enumerate()
        .filter(|(_, (_, g))| g.cleared)
        .max_by_key(|(_, (rule, _))| rule.lamp)
        .and_then(|(i, _)| u16::try_from(i).ok())
        .map_or(BestLamp::Failed, |gauge| BestLamp::Cleared { gauge })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TimingStats {
    pub samples: u32,
    pub mean_x100: i32,
    pub sd_x100: u32,
}

impl TimingStats {
    #[must_use]
    pub fn of(events: &[JudgeEvent]) -> Option<Self> {
        let (mut n, mut sum, mut squares) = (0_u32, 0_i64, 0_i128);
        for s in events.iter().filter_map(timing_sample) {
            n = n.saturating_add(1);
            sum = sum.saturating_add(s);
            squares = squares.saturating_add(i128::from(s) * i128::from(s));
        }
        if n == 0 {
            return None;
        }
        let count = i128::from(n);
        let mean_x100 = i128::from(sum) / (10 * count);
        let variance = (count * squares - i128::from(sum) * i128::from(sum)).max(0);
        let sd_x100 = variance.unsigned_abs().isqrt() / (10 * count.unsigned_abs());
        Some(Self {
            samples: n,
            mean_x100: i32::try_from(mean_x100).unwrap_or(0),
            sd_x100: u32::try_from(sd_x100).unwrap_or(u32::MAX),
        })
    }
}

#[must_use]
pub fn timing_sample(e: &JudgeEvent) -> Option<i64> {
    let JudgeEventKind::Judged {
        deviation: Some(head),
        release,
        ..
    } = e.kind
    else {
        return None;
    };
    let d = side_deviation(Some(head), release).unwrap_or(head);
    let s = d.0.saturating_neg();
    (s.unsigned_abs() <= TIMING_RANGE_US.unsigned_abs()).then_some(s)
}

pub const MISSED_DURATION_US: u64 = 1_000_000;

#[must_use]
pub fn mean_duration(events: &[JudgeEvent], notes: u32) -> Option<u32> {
    if notes == 0 {
        return None;
    }
    let (mut judged, mut sum) = (0_u32, 0_u64);
    for e in events {
        let JudgeEventKind::Judged {
            judgment,
            deviation,
            release,
            ..
        } = e.kind
        else {
            continue;
        };
        judged = judged.saturating_add(1);
        let pressed = matches!(
            judgment,
            Judgment::Perfect | Judgment::Great | Judgment::Good | Judgment::Bad
        );
        let d = deviation.map(|head| side_deviation(Some(head), release).unwrap_or(head));
        let add = match (pressed, d) {
            (true, Some(d)) => d.0.unsigned_abs(),
            _ => MISSED_DURATION_US,
        };
        sum = sum.saturating_add(add);
    }
    let unjudged = u64::from(notes.saturating_sub(judged));
    sum = sum.saturating_add(unjudged.saturating_mul(MISSED_DURATION_US));
    u32::try_from(sum / u64::from(notes)).ok()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TimelineAxis {
    pub origin: TimeUs,
    pub width: TimeUs,
    pub count: u16,
}

impl TimelineAxis {
    #[must_use]
    pub fn new(origin: TimeUs, last: TimeUs) -> Self {
        let span = last.0.saturating_sub(origin.0).max(0).unsigned_abs();
        let bin = TIMELINE_BIN_US.unsigned_abs();
        let max = MAX_TIMELINE_BINS as u64;
        let width = if span / bin < max {
            bin
        } else {
            span.div_ceil(max - 1).div_ceil(bin) * bin
        };
        let (span, width) = (
            i64::try_from(span).unwrap_or(i64::MAX),
            i64::try_from(width).unwrap_or(i64::MAX),
        );
        Self {
            origin,
            width: TimeUs(width),
            count: u16::try_from(span / width + 1).unwrap_or(u16::MAX),
        }
    }

    #[must_use]
    pub fn bin(self, t: TimeUs) -> Option<u16> {
        let at = t.0.checked_sub(self.origin.0)?;
        if at < 0 {
            return None;
        }
        let b = (at / self.width.0.max(1)).min(i64::from(self.count) - 1);
        u16::try_from(b).ok()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Timelines {
    pub axis: TimelineAxis,
    pub bins: [[u32; TIMELINE_CHANNELS]; MAX_TIMELINE_BINS],
    pub uncovered_from: Option<u16>,
}

impl Timelines {
    pub const EMPTY: Self = Self {
        axis: TimelineAxis {
            origin: TimeUs(0),
            width: TimeUs(TIMELINE_BIN_US),
            count: 1,
        },
        bins: [[0; TIMELINE_CHANNELS]; MAX_TIMELINE_BINS],
        uncovered_from: None,
    };

    pub fn fill(
        &mut self,
        events: &[JudgeEvent],
        chart: &Chart,
        axis: TimelineAxis,
        coverage: Coverage,
    ) {
        *self = Self::EMPTY;
        self.axis = axis;
        let end = match coverage {
            Coverage::Recorded => None,
            Coverage::NoInputAfter(t) | Coverage::EndedMidway(t) => Some(t),
        };
        let mut last: Option<u16> = None;
        for e in events {
            let JudgeEventKind::Judged {
                lane,
                note,
                judgment,
                deviation,
                release,
                ..
            } = e.kind
            else {
                continue;
            };
            if end.is_some_and(|t| e.time > t) {
                continue;
            }
            let Some(at) = chart
                .lanes
                .get(lane.index())
                .and_then(|l| l.get(note))
                .and_then(|n| axis.bin(n.time))
            else {
                continue;
            };
            let Some(slot) = self
                .bins
                .get_mut(usize::from(at))
                .and_then(|b| b.get_mut(channel(judgment, deviation, release)))
            else {
                continue;
            };
            *slot = slot.saturating_add(1);
            last = last.max(Some(at));
        }
        self.uncovered_from = end.and_then(|t| {
            let from = axis.bin(t).max(last).map_or(0, |b| b.saturating_add(1));
            (from < axis.count).then_some(from)
        });
    }

    #[must_use]
    pub fn used(&self) -> &[[u32; TIMELINE_CHANNELS]] {
        self.bins
            .get(..usize::from(self.axis.count))
            .unwrap_or(&self.bins)
    }
}

#[cfg(test)]
#[path = "result_figures_tests.rs"]
mod tests;
