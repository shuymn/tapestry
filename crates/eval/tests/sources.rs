mod common;

use bms_model::{ChartBuilder, TimeUs};
use common::{Edge, MS, device, disconnect, judgments, lane, press, release};
use eval::{
    Binding, ControlId, ConversionState, Evaluator, InputKind, InputStart, PhysicalInputEvent,
    Published, SourceId, SourceState, StageError, Staged, merge, watermark,
};
use rules::Judgment::{Great, Perfect, Poor};

fn staged(source: u16, events: &[PhysicalInputEvent]) -> Staged {
    let mut s = Staged::with_capacity(SourceId(source), 16);
    for &e in events {
        s.push(e).unwrap();
    }
    s
}

#[test]
fn merge_tie_breaks_by_source_then_seq() {
    let dev = device(&[5 * MS, 0]);
    let a = [
        press(10 * MS, 0, 1),
        press(15 * MS, 0, 2),
        release(15 * MS, 0, 1),
        press(40 * MS, 0, 3),
    ];
    let b = [
        press(5 * MS, 1, 4),
        press(7 * MS, 1, 5),
        press(10 * MS, 1, 6),
        press(30 * MS, 1, 7),
    ];
    let mut stages = [staged(1, &b), staged(0, &a)];
    let mut out = Vec::new();
    merge(&mut stages, &dev, TimeUs(30 * MS), &mut out);
    assert_eq!(
        out,
        [a[0], b[0], b[1], a[1], a[2], b[2], b[3]],
        "order is (evaluation time, source, order within source)"
    );
    assert_eq!((stages[0].len(), stages[1].len()), (0, 1));
    merge(&mut stages, &dev, TimeUs(35 * MS), &mut out);
    assert_eq!(out.last(), Some(&a[3]));
    assert!(stages.iter().all(Staged::is_empty));
}

#[test]
fn staging_refuses_rather_than_grows_or_mixes() {
    let mut s = Staged::with_capacity(SourceId(0), 1);
    assert_eq!(s.push(press(0, 1, 1)), Err(StageError::OtherSource));
    assert_eq!(s.push(press(0, 0, 1)), Ok(()));
    assert_eq!(s.push(press(1, 0, 1)), Err(StageError::Full));
}

#[test]
fn watermark_with_every_source_retired_is_none() {
    let dev = device(&[3 * MS, 0]);
    let mut published = [
        Published::open(TimeUs(20 * MS)),
        Published::closed(TimeUs(10 * MS)),
    ];
    assert_eq!(watermark(&published, &dev), Some(TimeUs(10 * MS)));
    published[1].state = SourceState::Retired;
    assert_eq!(watermark(&published, &dev), Some(TimeUs(17 * MS)));
    published[0].state = SourceState::Retired;
    assert_eq!(watermark(&published, &dev), None);
}

#[test]
fn removed_source_is_drained_before_retiring() {
    let chart = ChartBuilder::new(150_000)
        .tap(lane(1), TimeUs(1_000 * MS))
        .tap(lane(2), TimeUs(2_000 * MS))
        .build()
        .unwrap();
    let preset = rules::tapestry();
    let dev = device(&[0, 0]);
    let mut ev = Evaluator::new(
        &chart,
        &preset,
        bms_model::LnMode::Ln,
        &dev,
        &InputStart::default(),
        None,
        8,
    )
    .unwrap();
    let mut out = Vec::new();
    let mut merged = Vec::with_capacity(8);

    let mut stages = [
        staged(0, &[]),
        staged(1, &[press(1_000 * MS, 1, 1), disconnect(1_050 * MS, 1)]),
    ];
    let mut published = [
        Published::open(TimeUs(3_000 * MS)),
        Published::closed(TimeUs(1_050 * MS)),
    ];

    published[1].retire_if_drained(true, &stages[1]);
    assert_eq!(published[1].state, SourceState::Closed);
    let w = watermark(&published, &dev).unwrap();
    assert_eq!(w, TimeUs(1_050 * MS));
    merge(&mut stages, &dev, w, &mut merged);
    assert_eq!(merged.len(), 2);
    for e in merged.drain(..) {
        ev.push_input(e).unwrap();
    }
    ev.advance_to(w, &mut out).unwrap();
    assert_eq!(judgments(&out), [(1, 0, Perfect, Some(0))]);

    published[1].retire_if_drained(false, &stages[1]);
    assert_eq!(published[1].state, SourceState::Closed);
    published[0].retire_if_drained(true, &stages[0]);
    assert_eq!(published[0].state, SourceState::Open);
    published[1].retire_if_drained(true, &stages[1]);
    assert_eq!(published[1].state, SourceState::Retired);
    let w = watermark(&published, &dev).unwrap();
    assert_eq!(w, TimeUs(3_000 * MS));
    ev.advance_to(w, &mut out).unwrap();
    assert_eq!(
        judgments(&out),
        [(1, 0, Perfect, Some(0)), (2, 0, Poor, None)]
    );
}

#[test]
fn crossing_offsets_judge_in_evaluation_order() {
    let chart = ChartBuilder::new(150_000)
        .tap(lane(1), TimeUs(1_000 * MS))
        .tap(lane(1), TimeUs(1_040 * MS))
        .build()
        .unwrap();
    let preset = rules::tapestry();
    let dev = device(&[0, 30 * MS]);
    let mut stages = [
        staged(0, &[press(1_019 * MS, 0, 1), release(1_025 * MS, 0, 1)]),
        staged(1, &[press(1_030 * MS, 1, 1), release(1_031 * MS, 1, 1)]),
    ];
    let mut merged = Vec::new();
    merge(&mut stages, &dev, TimeUs(2_000 * MS), &mut merged);
    let mut ev = Evaluator::new(
        &chart,
        &preset,
        bms_model::LnMode::Ln,
        &dev,
        &InputStart::default(),
        None,
        8,
    )
    .unwrap();
    for e in merged {
        ev.push_input(e).unwrap();
    }
    let mut out = Vec::new();
    ev.advance_to(TimeUs(2_000 * MS), &mut out).unwrap();
    assert_eq!(
        judgments(&out),
        [(1, 0, Perfect, Some(0)), (1, 1, Great, Some(-21 * MS))]
    );
}

#[test]
fn lane_stays_held_while_any_control_holds_it() {
    let mut dev = device(&[0, 0]);
    dev.sources[0].bindings.push(Binding {
        control: ControlId(100),
        lane: lane(1),
    });
    let extra = |received, value| {
        let mut e = press(received, 0, 1);
        e.kind = InputKind::Control {
            control: ControlId(100),
            value,
        };
        e
    };
    let mut c = ConversionState::init(&dev, &InputStart::default()).unwrap();
    let l1 = lane(1);
    let mut step = |e: PhysicalInputEvent| common::edges(c.apply(&e, e.received).as_slice());
    assert_eq!(step(press(1, 0, 1)), [Edge::Press(l1)]);
    assert_eq!(step(extra(2, 1)), [Edge::Turn(l1)]);
    assert_eq!(step(release(3, 0, 1)), []);
    assert_eq!(step(extra(4, 0)), [Edge::Release(l1)]);
    assert_eq!(step(press(5, 1, 1)), [Edge::Press(l1)]);
    assert_eq!(step(press(6, 0, 1)), [Edge::Turn(l1)]);
    assert_eq!(step(disconnect(7, 1)), []);
    assert_eq!(step(press(8, 0, 1)), []);
    assert_eq!(step(release(9, 0, 1)), [Edge::Release(l1)]);
    assert!(!c.is_held(l1));
}

#[test]
fn two_scratch_controls_held_across_a_retry_combine() {
    let mut dev = device(&[0]);
    dev.sources[0].bindings.push(Binding {
        control: ControlId(100),
        lane: lane(0),
    });
    let start = InputStart {
        opened_at: TimeUs(0),
        held: vec![
            (SourceId(0), ControlId(0), 1),
            (SourceId(0), ControlId(100), 1),
        ],
    };
    let mut c = ConversionState::init(&dev, &start).unwrap();
    let s = lane(0);
    assert!(c.is_held(s));
    let set = |control, value| PhysicalInputEvent {
        received: TimeUs(1),
        source: SourceId(0),
        kind: InputKind::Control {
            control: ControlId(control),
            value,
        },
    };
    let mut step = |e: PhysicalInputEvent| common::edges(c.apply(&e, e.received).as_slice());
    assert_eq!(step(set(100, 0)), [], "the other direction still holds it");
    assert_eq!(step(set(0, 0)), [Edge::Release(s)]);
    assert_eq!(step(set(100, 1)), [Edge::Press(s)]);
}
