mod common;

use bms_model::{Chart, ChartBuilder, Lane, TimeUs};
use common::{MS, control, device, disconnect, lane, press, release};
use eval::{
    AxisBinding, AxisMode, Binding, ControlId, DeviceProfile, Evaluator, InputKind, InputStart,
    LaneInput, PhysicalInputEvent, ScratchSettings, Section, SourceId,
};

const AXIS: ControlId = ControlId(0x1_0030);

fn chart() -> Chart {
    ChartBuilder::new(150_000)
        .tap(lane(1), TimeUs(10_000 * MS))
        .build()
        .unwrap()
}

fn lane_input(held: bool, pressed: Option<i64>, released: Option<i64>) -> LaneInput {
    LaneInput {
        held,
        pressed: pressed.map(TimeUs),
        released: released.map(TimeUs),
        presses: u32::from(pressed.is_some()),
    }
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

fn bound() -> DeviceProfile {
    let mut d = device(&[0, 5 * MS]);
    d.sources[0].bindings.push(Binding {
        control: control(9),
        lane: lane(2),
    });
    d.sources[0].bindings.retain(|b| b.lane != Lane::SCRATCH);
    d.sources[0].axes.push(AxisBinding {
        control: AXIS,
        lane: Lane::SCRATCH,
        scratch: ScratchSettings {
            mode: AxisMode::Absolute { wrap: 256 },
            ..ScratchSettings::DEFAULT
        },
    });
    d
}

#[test]
fn every_edge_reaches_the_lane_facts() {
    let chart = chart();
    let dev = bound();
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
    assert_eq!(ev.input().converted(), None);
    for i in [
        press(1_000 * MS, 0, 3),
        press(1_030 * MS, 0, 3),
        release(1_100 * MS, 0, 3),
        press(1_200 * MS, 0, 2),
        press(1_250 * MS, 0, 9),
        release(1_300 * MS, 0, 2),
        report(1_400 * MS, 10),
        report(1_500 * MS, 12),
        report(1_560 * MS, 10),
        report(1_600 * MS, 9),
        press(1_700 * MS, 1, 5),
    ] {
        ev.push_input(i).unwrap();
    }
    let mut out = Vec::new();
    ev.advance_to(TimeUs(1_699 * MS), &mut out).unwrap();
    let f = *ev.input();
    assert_eq!(f.converted(), Some(TimeUs(1_699 * MS)));
    assert_eq!(
        f.lane(lane(3)),
        lane_input(false, Some(1_000 * MS), Some(1_100 * MS))
    );
    assert_eq!(f.lane(lane(2)), lane_input(true, Some(1_200 * MS), None));
    assert_eq!(
        f.lane(Lane::SCRATCH),
        lane_input(true, Some(1_560 * MS), Some(1_560 * MS))
    );
    assert_eq!(f.lane(lane(5)), lane_input(true, Some(1_695 * MS), None));
    assert_eq!(f.lane(lane(1)), LaneInput::default());
    ev.advance_to(TimeUs(1_700 * MS - 1), &mut out).unwrap();
    assert!(ev.input().lane(Lane::SCRATCH).held);
    ev.advance_to(TimeUs(1_700 * MS), &mut out).unwrap();
    assert_eq!(
        ev.input().lane(Lane::SCRATCH),
        lane_input(false, Some(1_560 * MS), Some(1_700 * MS))
    );
    ev.push_input(disconnect(1_800 * MS, 0)).unwrap();
    ev.advance_to(TimeUs(1_800 * MS), &mut out).unwrap();
    assert_eq!(
        ev.input().lane(lane(2)),
        lane_input(false, Some(1_200 * MS), Some(1_800 * MS))
    );
    assert!(ev.input().lane(lane(5)).held);
}

#[test]
fn input_at_the_deadline_extends_the_release() {
    let chart = chart();
    let dev = bound();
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
    for i in [
        report(900 * MS, 10),
        report(1_000 * MS, 12),
        report(1_100 * MS, 13),
    ] {
        ev.push_input(i).unwrap();
    }
    let mut out = Vec::new();
    ev.advance_to(TimeUs(1_199 * MS), &mut out).unwrap();
    assert_eq!(
        ev.input().lane(Lane::SCRATCH),
        lane_input(true, Some(1_000 * MS), None)
    );
    ev.advance_to(TimeUs(1_200 * MS), &mut out).unwrap();
    assert_eq!(
        ev.input().lane(Lane::SCRATCH),
        lane_input(false, Some(1_000 * MS), Some(1_200 * MS))
    );
}

#[test]
fn the_opening_holds_without_a_press() {
    let chart = chart();
    let dev = device(&[0]);
    let rule = rules::tapestry();
    let held = InputStart {
        opened_at: TimeUs(0),
        held: vec![(SourceId(0), control(4), 1)],
    };
    let section = Section {
        start: TimeUs(9_000 * MS),
        end: TimeUs(11_000 * MS),
        lead_in: TimeUs(1_000 * MS),
        initial_gauges: rule.gauges.iter().map(|g| g.start).collect(),
    };
    let mut ev = Evaluator::new(
        &chart,
        &rule,
        bms_model::LnMode::Ln,
        &dev,
        &held,
        Some(&section),
        8,
    )
    .unwrap();
    assert_eq!(ev.input().lane(lane(4)), lane_input(true, None, None));
    ev.push_input(release(500 * MS, 0, 4)).unwrap();
    ev.push_input(press(600 * MS, 0, 6)).unwrap();
    let mut out = Vec::new();
    ev.advance_to(TimeUs(700 * MS), &mut out).unwrap();
    assert!(out.is_empty(), "{out:?}");
    assert_eq!(
        ev.input().lane(lane(4)),
        lane_input(false, None, Some(500 * MS))
    );
    assert_eq!(
        ev.input().lane(lane(6)),
        lane_input(true, Some(600 * MS), None)
    );
}
