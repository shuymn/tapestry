mod common;

use bms_model::{Chart, ChartBuilder, Lane, TimeUs};
use common::{Edge, MS, device, disconnect, lane, press, release};
use eval::{
    AxisBinding, AxisMode, Binding, ControlId, ConversionState, DeviceProfile, EvalError,
    EvalInput, Evaluator, InputKind, InputStart, JudgeEvent, JudgeEventKind, LaneEdge,
    PhysicalInputEvent, PushError, ScratchSettings, SourceId, evaluate, window_inputs,
};
use rules::Judgment::{self, Bad, Perfect};

const BPM: i64 = 150_000;
const AXIS: ControlId = ControlId(0x1_0030);
const SCRATCH: Lane = Lane::SCRATCH;

const TURNTABLE: ScratchSettings = ScratchSettings {
    mode: AxisMode::Absolute { wrap: 256 },
    ..ScratchSettings::DEFAULT
};

fn axis_device(scratch: ScratchSettings) -> DeviceProfile {
    let mut d = device(&[0]);
    d.sources[0].bindings.retain(|b| b.lane != SCRATCH);
    d.sources[0].axes.push(AxisBinding {
        control: AXIS,
        lane: SCRATCH,
        scratch,
    });
    d
}

fn report(received: i64, value: i32) -> PhysicalInputEvent {
    PhysicalInputEvent {
        received: TimeUs(received),
        source: SourceId(0),
        kind: InputKind::Control {
            control: AXIS,
            value,
        },
    }
}

struct Conv(ConversionState);

impl Conv {
    fn new(scratch: ScratchSettings) -> Self {
        Self::with_start(scratch, &InputStart::default())
    }

    fn with_start(scratch: ScratchSettings, start: &InputStart) -> Self {
        Self(ConversionState::init(&axis_device(scratch), start).unwrap())
    }

    fn step(&mut self, ev: PhysicalInputEvent) -> Vec<Edge> {
        common::edges(self.0.apply(&ev, ev.received).as_slice())
    }

    fn reports(&mut self, rs: &[(i64, i32)]) -> Vec<Vec<Edge>> {
        rs.iter().map(|&(t, v)| self.step(report(t, v))).collect()
    }

    fn deadline(&self) -> Option<i64> {
        self.0.next_release().map(|(t, _, _)| t.0)
    }
}

const P: Edge = Edge::Press(SCRATCH);
const R: Edge = Edge::Release(SCRATCH);

fn run(
    chart: &Chart,
    dev: &DeviceProfile,
    inputs: &[PhysicalInputEvent],
    to: i64,
) -> Vec<JudgeEvent> {
    let rule = rules::tapestry();
    let mut ev = Evaluator::new(
        chart,
        &rule,
        bms_model::LnMode::Ln,
        dev,
        &InputStart::default(),
        None,
        256,
    )
    .unwrap();
    for &i in inputs {
        ev.push_input(i).unwrap();
    }
    let mut out = Vec::new();
    ev.advance_to(TimeUs(to), &mut out).unwrap();
    out
}

fn ln_ends(events: &[JudgeEvent]) -> Vec<(i64, Judgment, Option<i64>, Option<i64>)> {
    let mut held = Vec::new();
    events
        .iter()
        .filter_map(|e| match e.kind {
            JudgeEventKind::LnHeld { lane, note, .. } => {
                held.push((lane, note));
                None
            }
            JudgeEventKind::Judged {
                lane,
                note,
                judgment,
                release,
                ..
            } if held.contains(&(lane, note)) => Some((
                e.time.0,
                judgment,
                release.map(|r| r.0),
                e.origin.map(|o| o.0),
            )),
            _ => None,
        })
        .collect()
}

fn judged(events: &[JudgeEvent]) -> Vec<(usize, usize, rules::Judgment, Option<i64>)> {
    common::judgments(events)
}

fn scratch_ln() -> Chart {
    ChartBuilder::new(BPM)
        .long(SCRATCH, TimeUs(1_000 * MS), TimeUs(2_000 * MS))
        .build()
        .unwrap()
}

#[test]
fn axis_wraparound_is_continuous() {
    let mut c = Conv::new(TURNTABLE);
    let fwd = c.reports(&[(0, 254), (1, 255), (2, 0), (3, 1), (4, 2)]);
    assert_eq!(fwd, [vec![], vec![], vec![P], vec![], vec![]]);
    assert_eq!(c.deadline(), Some(4 + 100 * MS), "each step held it");
    let back = c.reports(&[(11, 1), (12, 0), (13, 255), (14, 254)]);
    assert_eq!(back, [vec![], vec![R, P], vec![], vec![]]);
    assert_eq!(c.deadline(), Some(14 + 100 * MS));

    let no_wrap = ScratchSettings {
        mode: AxisMode::Absolute { wrap: 0 },
        ..TURNTABLE
    };
    let mut c = Conv::new(no_wrap);
    let edges = c.reports(&[(0, 254), (1, 255), (2, 256), (3, 0)]);
    assert_eq!(edges, [vec![], vec![], vec![P], vec![R, P]]);

    let mut c = Conv::new(TURNTABLE);
    assert_eq!(
        c.reports(&[(0, 0), (1, 128), (2, 130)]),
        [vec![], vec![P], vec![]]
    );
    let mut c = Conv::new(TURNTABLE);
    assert_eq!(
        c.reports(&[(0, 0), (1, 129), (2, 131)]),
        [vec![], vec![P], vec![R, P]]
    );
}

#[test]
fn reversal_is_a_new_press() {
    let chart = ChartBuilder::new(BPM)
        .tap(SCRATCH, TimeUs(1_000 * MS))
        .tap(SCRATCH, TimeUs(1_060 * MS))
        .build()
        .unwrap();
    let dev = axis_device(TURNTABLE);
    let inputs = [
        report(900 * MS, 100),
        report(1_000 * MS, 102),
        report(1_030 * MS, 101),
        report(1_060 * MS, 100),
    ];
    let events = run(&chart, &dev, &inputs, 2_000 * MS);
    assert_eq!(
        judged(&events),
        [(0, 0, Perfect, Some(0)), (0, 1, Perfect, Some(0))]
    );

    let mut c = Conv::new(TURNTABLE);
    let edges: Vec<_> = inputs.iter().map(|&e| c.step(e)).collect();
    assert_eq!(edges, [vec![], vec![P], vec![], vec![R, P]]);
}

#[test]
fn release_after_stop_is_a_deadline_not_a_frame() {
    let chart = scratch_ln();
    let dev = axis_device(TURNTABLE);
    let rule = rules::tapestry();
    let mut ev = Evaluator::new(
        &chart,
        &rule,
        bms_model::LnMode::Ln,
        &dev,
        &InputStart::default(),
        None,
        8,
    )
    .unwrap();
    ev.push_input(report(900 * MS, 10)).unwrap();
    ev.push_input(report(1_000 * MS, 12)).unwrap();
    let mut out = Vec::new();
    ev.advance_to(TimeUs(1_100 * MS - 1), &mut out).unwrap();
    assert!(
        out.iter()
            .any(|e| matches!(e.kind, JudgeEventKind::LnHeld { .. }))
    );
    assert_eq!(judged(&out), [], "the release waits for the watermark");
    ev.advance_to(TimeUs(1_900 * MS), &mut out).unwrap();
    assert_eq!(ln_ends(&out), [(1_100 * MS, Bad, Some(-900 * MS), None)]);
    assert_eq!(judged(&out), [(0, 0, Bad, Some(0))]);
    assert_eq!((ev.tally().counts.bad, ev.tally().bp), (1, 1));
    let ended: Vec<_> = out
        .iter()
        .filter(|e| matches!(e.kind, JudgeEventKind::LnHoldEnded { .. }))
        .map(|e| (e.time.0, e.origin))
        .collect();
    assert_eq!(ended, [(1_100 * MS, None)]);
}

#[test]
fn release_deadline_is_on_the_evaluation_timeline() {
    let chart = scratch_ln();
    let mut dev = axis_device(TURNTABLE);
    dev.sources[0].input_offset = TimeUs(5 * MS);
    let events = run(
        &chart,
        &dev,
        &[report(905 * MS, 10), report(1_005 * MS, 12)],
        1_900 * MS,
    );
    assert_eq!(judged(&events), [(0, 0, Bad, Some(0))]);
    assert_eq!(ln_ends(&events), [(1_100 * MS, Bad, Some(-900 * MS), None)]);
}

#[test]
fn movement_moves_pending_release_deadline() {
    let chart = scratch_ln();
    let dev = axis_device(TURNTABLE);
    let rule = rules::tapestry();
    let mut ev = Evaluator::new(
        &chart,
        &rule,
        bms_model::LnMode::Ln,
        &dev,
        &InputStart::default(),
        None,
        8,
    )
    .unwrap();
    for e in [
        report(900 * MS, 10),
        report(1_000 * MS, 12),
        report(1_050 * MS, 13),
        report(1_140 * MS, 14),
        report(1_240 * MS, 15),
    ] {
        ev.push_input(e).unwrap();
    }
    let mut out = Vec::new();
    ev.advance_to(TimeUs(1_340 * MS - 1), &mut out).unwrap();
    assert_eq!(judged(&out), [], "no release at any earlier deadline");
    ev.advance_to(TimeUs(1_340 * MS), &mut out).unwrap();
    assert_eq!(ln_ends(&out), [(1_340 * MS, Bad, Some(-660 * MS), None)]);
}

#[test]
fn hid_disconnect_releases_scratch_and_buttons() {
    let chart = ChartBuilder::new(BPM)
        .long(SCRATCH, TimeUs(1_000 * MS), TimeUs(2_000 * MS))
        .long(lane(3), TimeUs(1_000 * MS), TimeUs(2_000 * MS))
        .build()
        .unwrap();
    let slow = ScratchSettings {
        release_after_us: 1_000_000,
        ..TURNTABLE
    };
    let dev = axis_device(slow);
    let inputs = [
        report(900 * MS, 10),
        report(1_000 * MS, 12),
        press(1_000 * MS, 0, 3),
        report(1_450 * MS, 13),
        disconnect(1_500 * MS, 0),
    ];
    let events = run(&chart, &dev, &inputs, 3_000 * MS);
    assert_eq!(judged(&events).len(), 2);
    assert_eq!(
        ln_ends(&events),
        [
            (1_500 * MS, Bad, Some(-500 * MS), Some(1_500 * MS)),
            (1_500 * MS, Bad, Some(-500 * MS), Some(1_500 * MS)),
        ]
    );

    let mut c = Conv::new(slow);
    let edges: Vec<_> = inputs.iter().map(|&e| c.step(e)).collect();
    assert_eq!(
        edges,
        [
            vec![],
            vec![P],
            vec![Edge::Press(lane(3))],
            vec![],
            vec![R, Edge::Release(lane(3))]
        ]
    );
    assert_eq!(c.deadline(), None);
    assert_eq!(c.reports(&[(1_600 * MS, 200)]), [vec![]]);
}

#[test]
fn axis_capacity_holds_a_song_of_1khz_reports() {
    let mut b = ChartBuilder::new(BPM).tap(SCRATCH, TimeUs(500 * MS));
    for s in 1..=180 {
        b = b.tap(lane(1), TimeUs(s * 1_000 * MS));
    }
    let chart = b.build().unwrap();
    let dev = axis_device(TURNTABLE);
    let rule = rules::tapestry();
    let probe = Evaluator::new(
        &chart,
        &rule,
        bms_model::LnMode::Ln,
        &dev,
        &InputStart::default(),
        None,
        0,
    )
    .unwrap();
    assert_eq!(probe.final_deadline(), TimeUs(180_180 * MS));
    let lead_in = 1_000 * MS;
    let span = TimeUs(lead_in + probe.final_deadline().0);
    let capacity = window_inputs(span, &[(9, 1)]);
    assert_eq!(capacity, 225_680);

    let mut ev = Evaluator::new(
        &chart,
        &rule,
        bms_model::LnMode::Ln,
        &dev,
        &InputStart::default(),
        None,
        capacity,
    )
    .unwrap();
    let mut pushed = 0;
    let mut t = -lead_in;
    let mut value = 0;
    while t <= probe.final_deadline().0 {
        ev.push_input(report(t, value)).unwrap();
        pushed += 1;
        t += MS;
        value = (value + 1) % 256;
    }
    assert_eq!(pushed, 181_181);
    let mut t = probe.final_deadline().0 + 1;
    while pushed < capacity {
        let e = if pushed % 2 == 0 {
            press(t, 0, 1)
        } else {
            release(t, 0, 1)
        };
        ev.push_input(e).unwrap();
        pushed += 1;
        t += 1;
    }
    assert_eq!(ev.push_input(report(t, 0)), Err(PushError::Full));
    let mut out = Vec::with_capacity(ev.max_events(capacity));
    ev.advance_to(TimeUs(t), &mut out).unwrap();
    let j = judged(&out);
    assert_eq!(
        j.iter().filter(|j| j.0 == 0).collect::<Vec<_>>(),
        [&(0, 0, rules::Judgment::Poor, None)]
    );
    assert_eq!(j.len(), 181);
    assert!(ev.is_complete());
}

#[test]
fn window_inputs_rounds_up_and_saturates() {
    assert_eq!(window_inputs(TimeUs(2_000_001), &[(1, 0)]), 3 * 60);
    assert_eq!(window_inputs(TimeUs(2_000_000), &[(0, 1)]), 2 * 1000);
    assert_eq!(window_inputs(TimeUs(1_000_000), &[(4, 0)]), 240);
    assert_eq!(window_inputs(TimeUs(1_000_000), &[(5, 0)]), 240);
    assert_eq!(
        window_inputs(TimeUs(1_000_000), &[(5, 0), (3, 2)]),
        240 + 180 + 2000
    );
    assert_eq!(window_inputs(TimeUs(0), &[(5, 5)]), 0);
    assert_eq!(window_inputs(TimeUs(-1), &[(5, 5)]), 0);
    assert_eq!(
        window_inputs(TimeUs(i64::MAX), &[(1, usize::MAX)]),
        usize::MAX
    );
    assert_eq!(
        window_inputs(TimeUs(1), &[(0, usize::MAX), (0, 1)]),
        usize::MAX
    );
}

#[test]
fn small_movement_and_pauses_do_not_press() {
    let mut c = Conv::new(TURNTABLE);
    let edges = c.reports(&[(0, 50), (1, 51), (2, 50), (3, 51), (4, 50)]);
    assert!(edges.iter().all(Vec::is_empty), "{edges:?}");
    let edges = c.reports(&[(10 * MS, 51), (110 * MS + 1, 52), (210 * MS + 1, 53)]);
    assert_eq!(edges, [vec![], vec![], vec![P]]);
    let mut c = Conv::new(TURNTABLE);
    let edges = c.reports(&[(0, 50), (1, 51), (2, 49)]);
    assert_eq!(edges, [vec![], vec![], vec![P]]);
}

#[test]
fn hold_threshold_and_reversal_threshold() {
    let s = ScratchSettings {
        press_threshold: 4,
        hold_threshold: 2,
        ..TURNTABLE
    };
    let mut c = Conv::new(s);
    assert_eq!(c.reports(&[(0, 0), (10, 4)]), [vec![], vec![P]]);
    assert_eq!(c.deadline(), Some(10 + 100 * MS));
    c.reports(&[(20, 5)]);
    assert_eq!(c.deadline(), Some(10 + 100 * MS));
    c.reports(&[(30, 6)]);
    assert_eq!(c.deadline(), Some(30 + 100 * MS));
    assert_eq!(c.reports(&[(40, 3)]), [vec![]]);
    assert_eq!(c.deadline(), Some(30 + 100 * MS));
    let (_, l, axis) = c.0.next_release().unwrap();
    assert_eq!(l, SCRATCH);
    assert_eq!(c.0.release_due(axis), Some(LaneEdge::Release(SCRATCH)));
    assert_eq!(c.deadline(), None);
    assert_eq!(c.0.release_due(axis), None);
    assert_eq!(c.0.release_due(axis + 1), None);
    assert!(!c.0.is_held(SCRATCH));

    let zero = ScratchSettings {
        press_threshold: 0,
        hold_threshold: 0,
        ..TURNTABLE
    };
    let mut c = Conv::new(zero);
    assert_eq!(
        c.reports(&[(0, 0), (1, 0), (2, 1)]),
        [vec![], vec![], vec![P]]
    );
}

#[test]
fn relative_axis_uses_reports_as_movement() {
    let s = ScratchSettings {
        mode: AxisMode::Relative,
        ..TURNTABLE
    };
    let start = InputStart {
        opened_at: TimeUs(0),
        held: vec![(SourceId(0), AXIS, 90)],
    };
    let mut c = Conv::with_start(s, &start);
    let edges = c.reports(&[(1, -1), (2, -1), (3, 0), (4, 2)]);
    assert_eq!(edges, [vec![], vec![P], vec![], vec![R, P]]);
}

#[test]
fn snapshot_sets_where_an_absolute_axis_starts() {
    let start = InputStart {
        opened_at: TimeUs(0),
        held: vec![(SourceId(0), AXIS, 200)],
    };
    let mut c = Conv::with_start(TURNTABLE, &start);
    assert!(!c.0.is_held(SCRATCH));
    assert_eq!(c.reports(&[(5, 202)]), [vec![P]]);
    let mut c = Conv::new(TURNTABLE);
    assert_eq!(c.reports(&[(5, 202), (6, 203)]), [vec![], vec![]]);
}

#[test]
fn button_and_axis_on_one_lane_combine() {
    let mut dev = axis_device(TURNTABLE);
    dev.sources[0].bindings.push(Binding {
        control: ControlId(100),
        lane: SCRATCH,
    });
    let button = |t, value| PhysicalInputEvent {
        received: TimeUs(t),
        source: SourceId(0),
        kind: InputKind::Control {
            control: ControlId(100),
            value,
        },
    };
    let mut c = ConversionState::init(&dev, &InputStart::default()).unwrap();
    let mut step = |e: PhysicalInputEvent| common::edges(c.apply(&e, e.received).as_slice());
    assert_eq!(step(report(0, 0)), []);
    assert_eq!(step(report(1, 2)), [P]);
    assert_eq!(
        step(button(2, 1)),
        [Edge::Turn(SCRATCH)],
        "already held by the axis"
    );
    assert_eq!(step(report(3, 0)), [Edge::Turn(SCRATCH)]);
    let (_, _, axis) = c.next_release().unwrap();
    assert_eq!(c.release_due(axis), None, "the button still holds it");
    assert!(c.is_held(SCRATCH));
    assert_eq!(
        common::edges(c.apply(&button(4, 0), TimeUs(4)).as_slice()),
        [R]
    );
}

#[test]
fn one_control_bound_twice_is_refused() {
    let mut dev = axis_device(TURNTABLE);
    dev.sources[0].bindings.push(Binding {
        control: AXIS,
        lane: lane(4),
    });
    let refused = Err(EvalError::DuplicateBinding {
        source: SourceId(0),
        control: AXIS,
    });
    assert_eq!(
        ConversionState::init(&dev, &InputStart::default()).map(|_| ()),
        refused
    );
    let mut dev = axis_device(TURNTABLE);
    let again = dev.sources[0].axes[0];
    dev.sources[0].axes.push(again);
    assert_eq!(
        ConversionState::init(&dev, &InputStart::default()).map(|_| ()),
        refused
    );
}

#[test]
fn scratch_release_comes_before_a_mine_at_the_same_time() {
    let chart = ChartBuilder::new(BPM)
        .tap(lane(1), TimeUs(2_000 * MS))
        .mine(SCRATCH, TimeUs(1_100 * MS), 10)
        .mine(SCRATCH, TimeUs(1_099 * MS), 10)
        .build()
        .unwrap();
    let dev = axis_device(TURNTABLE);
    let events = run(
        &chart,
        &dev,
        &[report(900 * MS, 0), report(1_000 * MS, 2)],
        3_000 * MS,
    );
    let hits: Vec<_> = events
        .iter()
        .filter(|e| matches!(e.kind, JudgeEventKind::MineHit { .. }))
        .map(|e| e.time.0)
        .collect();
    assert_eq!(hits, [1_099 * MS]);
}

#[test]
fn song_end_does_not_wait_for_a_pending_release() {
    let chart = ChartBuilder::new(BPM)
        .tap(lane(1), TimeUs(1_000 * MS))
        .build()
        .unwrap();
    let dev = axis_device(TURNTABLE);
    let events = run(
        &chart,
        &dev,
        &[report(1_100 * MS, 0), report(1_150 * MS, 2)],
        1_180 * MS,
    );
    let ends: Vec<_> = events
        .iter()
        .filter(|e| e.kind == JudgeEventKind::SongEnd)
        .map(|e| e.time.0)
        .collect();
    assert_eq!(ends, [1_180 * MS]);
}

#[test]
fn deadline_saturates_at_the_end_of_time() {
    let mut c = Conv::new(TURNTABLE);
    c.reports(&[(i64::MAX - 10, 0), (i64::MAX - 5, 2)]);
    assert_eq!(c.deadline(), Some(i64::MAX));
}

#[test]
fn aborted_and_incremental_scratch_match_batch() {
    let chart = ChartBuilder::new(BPM)
        .long(SCRATCH, TimeUs(1_000 * MS), TimeUs(1_500 * MS))
        .tap(SCRATCH, TimeUs(2_000 * MS))
        .tap(lane(2), TimeUs(2_000 * MS))
        .build()
        .unwrap();
    let dev = axis_device(TURNTABLE);
    let mut events = vec![report(800 * MS, 30)];
    for (i, t) in (1_000..=1_480).step_by(40).enumerate() {
        events.push(report(t * MS, 32 + i32::try_from(i).unwrap()));
    }
    events.push(report(2_000 * MS, 41));
    events.push(press(2_000 * MS, 0, 2));
    events.push(report(2_001 * MS, 40));
    events.push(release(2_050 * MS, 0, 2));
    let input = EvalInput {
        ln_mode: bms_model::LnMode::Ln,
        events: events.clone(),
        device: dev.clone(),
        start: InputStart::default(),
        finalized: None,
        section: None,
    };
    let rule = rules::tapestry();
    let batch = evaluate(&chart, &input, &rule).unwrap();
    assert_eq!(
        judged(&batch.events),
        [
            (0, 0, Perfect, Some(0)),
            (0, 1, Perfect, Some(0)),
            (2, 0, Perfect, Some(0))
        ]
    );
    assert_eq!(ln_ends(&batch.events), [(1_500 * MS, Perfect, None, None)]);
    for step in [MS, 7 * MS] {
        let rule = rules::tapestry();
        let mut ev = Evaluator::new(
            &chart,
            &rule,
            bms_model::LnMode::Ln,
            &dev,
            &InputStart::default(),
            None,
            64,
        )
        .unwrap();
        let mut out = Vec::new();
        let mut next = 0;
        let mut t = 0;
        while t < 3_000 * MS {
            while next < events.len() && events[next].received.0 <= t {
                ev.push_input(events[next]).unwrap();
                next += 1;
            }
            ev.advance_to(TimeUs(t), &mut out).unwrap();
            t += step;
        }
        ev.advance_to(TimeUs(3_000 * MS), &mut out).unwrap();
        assert_eq!(out, batch.events, "step {step}");
    }

    let aborted = evaluate(
        &chart,
        &EvalInput {
            finalized: Some(TimeUs(1_050 * MS)),
            ..input
        },
        &rule,
    )
    .unwrap();
    assert_eq!(judged(&aborted.events), []);
    assert_eq!(aborted.tally.counts.perfect, 0);
    assert_eq!(ln_ends(&aborted.events), []);
    assert_eq!(&batch.events[..aborted.events.len()], aborted.events);
}

#[test]
fn axes_are_found_by_source_and_control() {
    let mut dev = device(&[0, 0]);
    for s in &mut dev.sources {
        s.bindings.clear();
    }
    let bind = |control, l| AxisBinding {
        control: ControlId(control),
        lane: lane(l),
        scratch: TURNTABLE,
    };
    dev.sources[0].axes = vec![bind(0x1_0035, 2), bind(0x1_0030, 5)];
    dev.sources[1].axes = vec![bind(0x1_0030, 6)];
    let mut c = ConversionState::init(&dev, &InputStart::default()).unwrap();
    let mut turn = |source, control, t, value| {
        let e = PhysicalInputEvent {
            received: TimeUs(t),
            source: SourceId(source),
            kind: InputKind::Control {
                control: ControlId(control),
                value,
            },
        };
        common::edges(c.apply(&e, e.received).as_slice())
    };
    for (source, control) in [(1, 0x1_0030), (0, 0x1_0035), (0, 0x1_0030)] {
        assert_eq!(turn(source, control, 1, 0), []);
    }
    assert_eq!(turn(1, 0x1_0030, 2, 2), [Edge::Press(lane(6))]);
    assert_eq!(turn(0, 0x1_0030, 3, 2), [Edge::Press(lane(5))]);
    assert_eq!(turn(0, 0x1_0035, 4, 2), [Edge::Press(lane(2))]);
    assert_eq!(turn(0, 0x1_0031, 5, 50), []);
    assert_eq!(turn(7, 0x1_0030, 6, 50), []);
    let gone = PhysicalInputEvent {
        received: TimeUs(7),
        source: SourceId(0),
        kind: InputKind::Disconnected,
    };
    assert_eq!(
        common::edges(c.apply(&gone, gone.received).as_slice()),
        [Edge::Release(lane(5)), Edge::Release(lane(2))]
    );
    assert!(c.is_held(lane(6)));
}

#[test]
fn profiles_beyond_the_binding_limits_are_refused() {
    let axis = |i: usize| AxisBinding {
        control: ControlId(0x1_0000 + u32::try_from(i).unwrap()),
        lane: SCRATCH,
        scratch: TURNTABLE,
    };
    let key = |i: usize| Binding {
        control: ControlId(u32::try_from(i).unwrap()),
        lane: lane(1),
    };
    let profile = |sources: usize, keys: usize, axes: usize| {
        let mut d = device(&vec![0; sources]);
        for s in &mut d.sources {
            s.bindings = (0..keys).map(key).collect();
            s.axes = (0..axes).map(axis).collect();
        }
        ConversionState::init(&d, &InputStart::default()).map(|_| ())
    };
    let refused = Err(EvalError::TooManyBindings);
    assert_eq!(profile(1, 256, 8), Ok(()));
    assert_eq!(profile(1, 256, 9), refused);
    assert_eq!(profile(1, 257, 8), refused);
    assert_eq!(profile(2, 0, 8), Ok(()));
    assert_eq!(profile(3, 0, 6), refused);
    assert_eq!(profile(4, 256, 0), Ok(()));
    assert_eq!(profile(5, 205, 0), refused);
}

#[test]
fn signed_axis_jitter_at_its_wrap_is_one_position() {
    let mut c = Conv::new(TURNTABLE);
    let flicker = c.reports(&[(0, 127), (1, -128), (2, 127), (3, -128), (4, 127)]);
    assert!(flicker.iter().all(Vec::is_empty), "{flicker:?}");
    let turn = c.reports(&[(10, -128), (11, -127)]);
    assert_eq!(turn, [vec![], vec![P]]);
    let mut c = Conv::new(TURNTABLE);
    assert_eq!(
        c.reports(&[(0, 127), (1, -128), (2, -127)]),
        [vec![], vec![], vec![P]]
    );
    let short = ScratchSettings {
        mode: AxisMode::Absolute { wrap: 255 },
        ..TURNTABLE
    };
    let mut c = Conv::new(short);
    let edges = c.reports(&[(0, 127), (1, -128), (2, -127)]);
    assert!(edges.iter().all(Vec::is_empty), "{edges:?}");
}
