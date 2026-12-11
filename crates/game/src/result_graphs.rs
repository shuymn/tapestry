use bms_model::{Chart, TimeUs};
use eval::{Evaluation, GaugeResult, JudgeEvent};
use replay::verify::Coverage;
use rules::{GaugeKind, GaugeValue};

use crate::result_figures::{TIMING_RANGE_US, TimelineAxis, Timelines, timing_sample};
use crate::result_screen::SHOWN_GAUGES;
use crate::results::press_deviations;

pub const GRAPH_COLUMNS: usize = 288;

pub const TIMING_BIN_US: i64 = 2_000;

pub const TIMING_BINS: usize = 64;

pub const DEVIATION_SLOTS: usize = 301;

const _: () = assert!(DEVIATION_SLOTS as i64 == 2 * (TIMING_RANGE_US / 1_000) + 1);

const TIMING_LOW_US: i64 = -(TIMING_BIN_US * TIMING_BINS as i64 / 2);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Axis {
    pub origin: TimeUs,
    pub end: TimeUs,
}

impl Axis {
    #[must_use]
    pub fn column(self, t: TimeUs) -> u16 {
        let span = i128::from(self.end.0.saturating_sub(self.origin.0).max(0));
        let at = i128::from(t.0).saturating_sub(i128::from(self.origin.0));
        let n = GRAPH_COLUMNS as i128;
        let c = (at.clamp(0, span) * n / span.max(1)).min(n - 1);
        u16::try_from(c).unwrap_or(u16::MAX)
    }

    #[must_use]
    pub fn reached(self, coverage: Coverage) -> u16 {
        match coverage {
            Coverage::EndedMidway(w) if w < self.origin => 0,
            Coverage::EndedMidway(w) => self.column(w) + 1,
            Coverage::Recorded | Coverage::NoInputAfter(_) => GRAPH_COLUMNS as u16,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GaugeColumn {
    pub low: GaugeValue,
    pub high: GaugeValue,
    pub last: GaugeValue,
}

impl GaugeColumn {
    const AT_ZERO: Self = Self {
        low: GaugeValue::EMPTY,
        high: GaugeValue::EMPTY,
        last: GaugeValue::EMPTY,
    };
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GaugeTrace {
    pub gauge: u16,
    pub columns: [GaugeColumn; GRAPH_COLUMNS],
    pub mark: GaugeKind,
    pub failed: Option<u16>,
}

impl GaugeTrace {
    const EMPTY: Self = Self {
        gauge: 0,
        columns: [GaugeColumn::AT_ZERO; GRAPH_COLUMNS],
        mark: GaugeKind::EndThreshold {
            clear: GaugeValue::EMPTY,
        },
        failed: None,
    };
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Timing {
    pub exact: u32,
    pub bins: [u32; TIMING_BINS],
    pub earlier: u32,
    pub later: u32,
}

impl Timing {
    pub const NONE: Self = Self {
        exact: 0,
        bins: [0; TIMING_BINS],
        earlier: 0,
        later: 0,
    };

    #[must_use]
    pub fn of(events: &[JudgeEvent]) -> Self {
        let mut t = Self::NONE;
        for (_, d) in press_deviations(events) {
            if d.0 == 0 {
                t.exact = t.exact.saturating_add(1);
            }
            let bin = d.0.saturating_sub(TIMING_LOW_US).div_euclid(TIMING_BIN_US);
            let slot = match usize::try_from(bin) {
                Err(_) => &mut t.earlier,
                Ok(i) => t.bins.get_mut(i).unwrap_or(&mut t.later),
            };
            *slot = slot.saturating_add(1);
        }
        t
    }

    #[must_use]
    pub fn samples(&self) -> u64 {
        self.bins
            .iter()
            .chain([&self.earlier, &self.later])
            .map(|&n| u64::from(n))
            .sum()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ResultGraphs {
    pub traces: [Option<GaugeTrace>; SHOWN_GAUGES],
    pub emphasized: Option<u8>,
    pub top: GaugeValue,
    pub reached: u16,
    pub no_input_from: Option<u16>,
    pub timing: Timing,
    pub deviations: [u32; DEVIATION_SLOTS],
    pub timelines: Timelines,
}

impl ResultGraphs {
    pub const EMPTY: Self = Self {
        traces: [None; SHOWN_GAUGES],
        emphasized: None,
        top: GaugeValue::FULL,
        reached: GRAPH_COLUMNS as u16,
        no_input_from: None,
        timing: Timing::NONE,
        deviations: [0; DEVIATION_SLOTS],
        timelines: Timelines::EMPTY,
    };

    #[expect(
        clippy::too_many_arguments,
        reason = "one call site, each a view's part"
    )]
    pub(crate) fn of(
        e: &Evaluation,
        chart: &Chart,
        rules: &[rules::GaugeRule],
        listed: &[usize],
        emphasized: Option<usize>,
        axis: Axis,
        timeline: TimelineAxis,
        coverage: Coverage,
    ) -> Self {
        let mut g = Self::EMPTY;
        g.timelines.fill(&e.events, chart, timeline, coverage);
        g.reached = axis.reached(coverage);
        g.no_input_from = match coverage {
            Coverage::NoInputAfter(t) => Some(axis.column(t)),
            Coverage::Recorded | Coverage::EndedMidway(_) => None,
        };
        g.timing = Timing::of(&e.events);
        deviations(&e.events, &mut g.deviations);
        let mut top = GaugeValue::FULL;
        for (slot, (trace, &i)) in g.traces.iter_mut().zip(listed).enumerate() {
            let (Some(rule), Some(result)) = (rules.get(i), e.gauges.get(i)) else {
                continue;
            };
            top = top.max(rule.max);
            let mut t = GaugeTrace::EMPTY;
            t.gauge = u16::try_from(i).unwrap_or(u16::MAX);
            condense(result, axis, &mut t.columns);
            t.mark = rule.kind;
            t.failed = result.failed_at.map(|f| axis.column(f));
            *trace = Some(t);
            if emphasized == Some(i) {
                g.emphasized = u8::try_from(slot).ok();
            }
        }
        g.top = top;
        g
    }
}

fn deviations(events: &[JudgeEvent], slots: &mut [u32; DEVIATION_SLOTS]) {
    let low = TIMING_RANGE_US / 1_000;
    for s in events.iter().filter_map(timing_sample) {
        let slot = usize::try_from((s + 500).div_euclid(1_000) + low)
            .ok()
            .and_then(|i| slots.get_mut(i));
        if let Some(n) = slot {
            *n = n.saturating_add(1);
        }
    }
}

pub fn condense(g: &GaugeResult, axis: Axis, columns: &mut [GaugeColumn; GRAPH_COLUMNS]) {
    let mut points = g.history.iter().peekable();
    let mut carried = g.start;
    for (c, col) in (0_u16..).zip(columns.iter_mut()) {
        let (mut low, mut high) = (carried, carried);
        while let Some(p) = points.next_if(|p| axis.column(p.time) <= c) {
            low = low.min(p.value);
            high = high.max(p.value);
            carried = p.value;
        }
        *col = GaugeColumn {
            low,
            high,
            last: carried,
        };
    }
}

#[must_use]
pub fn listed(count: usize, emphasized: Option<usize>) -> ([usize; SHOWN_GAUGES], usize) {
    let mut list: [usize; SHOWN_GAUGES] = std::array::from_fn(|i| i);
    if count <= SHOWN_GAUGES {
        return (list, count);
    }
    let n = SHOWN_GAUGES - 1;
    if let Some(e) = emphasized.filter(|&e| e >= n)
        && let Some(last) = list.get_mut(n - 1)
    {
        *last = e;
    }
    (list, n)
}
