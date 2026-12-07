//! Helpers shared by the evaluator's integration tests.

#![allow(dead_code)]

use bms_model::{Chart, HeaderValue, JudgmentHeader, JudgmentHeaderName, Lane, TimeUs};
use eval::{
    Binding, ControlId, DeviceProfile, Evaluation, Evaluator, InputKind, InputStart, JudgeEvent,
    JudgeEventKind, LaneEdge, PhysicalInputEvent, SourceId, SourceProfile, Tally,
};
use rules::{Judgment, RulePreset};

pub const MS: i64 = 1_000;

/// A lane edge without the input that caused it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Edge {
    Press(Lane),
    Release(Lane),
    Turn(Lane),
}

/// `edges` without their inputs.
pub fn edges(edges: &[LaneEdge]) -> Vec<Edge> {
    edges
        .iter()
        .map(|e| match *e {
            LaneEdge::Press(lane, _) => Edge::Press(lane),
            LaneEdge::Release(lane) => Edge::Release(lane),
            LaneEdge::Turn(lane, _) => Edge::Turn(lane),
        })
        .collect()
}

/// The declaration `#RANK n`, an integer token.
pub fn rank(n: i64) -> JudgmentHeader {
    JudgmentHeader {
        name: JudgmentHeaderName::Rank,
        value: HeaderValue::integer(n),
    }
}

/// The declaration `#DEFEXRANK n`, an integer token.
pub fn defexrank(n: i64) -> JudgmentHeader {
    JudgmentHeader {
        name: JudgmentHeaderName::DefExRank,
        value: HeaderValue::integer(n),
    }
}

/// The declaration `#DEFEXRANK` of `milli` thousandths, written as a
/// decimal (`120.5`).
pub fn defexrank_decimal(milli: i64) -> JudgmentHeader {
    JudgmentHeader {
        name: JudgmentHeaderName::DefExRank,
        value: HeaderValue::decimal_milli(milli),
    }
}

/// The declaration `#TOTAL` of `milli` thousandths, written as a decimal.
pub fn total(milli: i64) -> JudgmentHeader {
    JudgmentHeader {
        name: JudgmentHeaderName::Total,
        value: HeaderValue::decimal_milli(milli),
    }
}

/// Key lane `n` (1-7); 0 is the scratch.
pub fn lane(n: u8) -> Lane {
    Lane::new(n).unwrap()
}

/// The control each source binds to lane `n`: control `n`.
pub fn control(n: u8) -> ControlId {
    ControlId(u32::from(n))
}

/// One source per offset (µs), each binding control `n` to lane `n`.
pub fn device(offsets: &[i64]) -> DeviceProfile {
    DeviceProfile {
        sources: offsets
            .iter()
            .map(|&o| SourceProfile {
                input_offset: TimeUs(o),
                bindings: Lane::all()
                    .map(|l| Binding {
                        control: control(u8::try_from(l.index()).unwrap()),
                        lane: l,
                    })
                    .collect(),
                axes: Vec::new(),
            })
            .collect(),
    }
}

pub fn set(received: i64, source: u16, n: u8, value: i32) -> PhysicalInputEvent {
    PhysicalInputEvent {
        received: TimeUs(received),
        source: SourceId(source),
        kind: InputKind::Control {
            control: control(n),
            value,
        },
    }
}

pub fn press(received: i64, source: u16, n: u8) -> PhysicalInputEvent {
    set(received, source, n, 1)
}

pub fn release(received: i64, source: u16, n: u8) -> PhysicalInputEvent {
    set(received, source, n, 0)
}

pub fn disconnect(received: i64, source: u16) -> PhysicalInputEvent {
    PhysicalInputEvent {
        received: TimeUs(received),
        source: SourceId(source),
        kind: InputKind::Disconnected,
    }
}

/// Evaluates `inputs` (already in merge order) with the tapestry preset up to
/// `watermark`, in one step.
pub fn run(
    chart: &Chart,
    device: &DeviceProfile,
    start: &InputStart,
    inputs: &[PhysicalInputEvent],
    watermark: i64,
) -> (Vec<JudgeEvent>, Tally) {
    let preset = rules::tapestry();
    run_with(chart, &preset, device, start, inputs, watermark)
}

pub fn run_with(
    chart: &Chart,
    preset: &RulePreset,
    device: &DeviceProfile,
    start: &InputStart,
    inputs: &[PhysicalInputEvent],
    watermark: i64,
) -> (Vec<JudgeEvent>, Tally) {
    let mut ev = Evaluator::new(
        chart,
        preset,
        bms_model::LnMode::Ln,
        device,
        start,
        None,
        64,
    )
    .unwrap();
    for &i in inputs {
        ev.push_input(i).unwrap();
    }
    let mut out = Vec::new();
    ev.advance_to(TimeUs(watermark), &mut out).unwrap();
    (out, *ev.tally())
}

/// The judgments in `events`: (lane index, note index, judgment, deviation
/// in µs).
pub fn judgments(events: &[JudgeEvent]) -> Vec<(usize, usize, Judgment, Option<i64>)> {
    events
        .iter()
        .filter_map(|e| match e.kind {
            JudgeEventKind::Judged {
                lane,
                note,
                judgment,
                deviation,
                ..
            } => Some((lane.index(), note, judgment, deviation.map(|d| d.0))),
            _ => None,
        })
        .collect()
}

pub fn empty_poors(events: &[JudgeEvent]) -> usize {
    events
        .iter()
        .filter(|e| matches!(e.kind, JudgeEventKind::EmptyPoor { .. }))
        .count()
}

/// Presses on the scratch and key 1 at `at`, each released 10 µs later.
pub fn both_at(at: i64) -> Vec<PhysicalInputEvent> {
    vec![
        press(at, 0, 0),
        press(at, 0, 1),
        release(at + 10, 0, 0),
        release(at + 10, 0, 1),
    ]
}

/// The judgments on lane `l`, in order.
pub fn judged_on(e: &Evaluation, l: usize) -> Vec<Judgment> {
    judgments(&e.events)
        .into_iter()
        .filter(|j| j.0 == l)
        .map(|j| j.2)
        .collect()
}
