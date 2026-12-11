mod common;

use bms_model::{Chart, ChartBuilder, Lane, TimeUs};
use common::{MS, device, lane, press, release};
use eval::{
    AxisBinding, AxisMode, ControlId, EvalInput, Evaluator, InputKind, InputStart, JudgeEvent,
    JudgeEventKind, PhysicalInputEvent, ScratchSettings, Section, SourceId, evaluate,
};
use rules::Judgment;

fn chart() -> Chart {
    ChartBuilder::new(150_000)
        .tap(lane(1), TimeUs(1_000 * MS))
        .tap(lane(2), TimeUs(2_000 * MS))
        .tap(lane(2), TimeUs(2_000 * MS))
        .long(lane(3), TimeUs(3_000 * MS), TimeUs(3_500 * MS))
        .long(lane(3), TimeUs(4_000 * MS), TimeUs(4_500 * MS))
        .build()
        .unwrap()
}

fn lane_events(out: &[JudgeEvent]) -> Vec<(u8, i64, Option<Judgment>, u32)> {
    out.iter()
        .filter_map(|e| {
            let at = e.time.0 / MS;
            let l = |lane: Lane| u8::try_from(lane.index()).unwrap();
            match e.kind {
                JudgeEventKind::Judged {
                    lane,
                    judgment,
                    presses,
                    ..
                } => Some((l(lane), at, Some(judgment), presses)),
                JudgeEventKind::LnHeld { lane, presses, .. }
                | JudgeEventKind::EmptyPoor { lane, presses, .. } => {
                    Some((l(lane), at, None, presses))
                }
                _ => None,
            }
        })
        .collect()
}

#[test]
fn each_event_counts_the_presses_before_it_in_its_microsecond() {
    let chart = chart();
    let dev = device(&[0]);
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
    let t1 = 1_160 * MS;
    let t2 = 2_000 * MS;
    let t3 = 3_400 * MS;
    let t4 = 4_000 * MS;
    for i in [
        press(t1, 0, 1),
        release(t1, 0, 1),
        press(t1, 0, 1),
        release(t1 + 10 * MS, 0, 1),
        press(t2, 0, 2),
        release(t2, 0, 2),
        press(t2, 0, 2),
        release(t2 + 10 * MS, 0, 2),
        press(3_000 * MS, 0, 3),
        release(t3, 0, 3),
        press(t3, 0, 3),
        release(t3 + 10 * MS, 0, 3),
        press(t4, 0, 3),
        release(t4, 0, 3),
    ] {
        ev.push_input(i).unwrap();
    }
    let mut out = Vec::new();
    ev.advance_to(TimeUs(t1), &mut out).unwrap();
    assert_eq!(lane_events(&out), [(1, 1_160, Some(Judgment::Bad), 1)]);
    assert_eq!(ev.input().lane(lane(1)).presses, 2);
    out.clear();
    ev.advance_to(TimeUs(t2), &mut out).unwrap();
    assert_eq!(
        lane_events(&out),
        [
            (2, 2_000, Some(Judgment::Perfect), 1),
            (2, 2_000, Some(Judgment::Perfect), 2)
        ]
    );
    assert_eq!(ev.input().lane(lane(2)).presses, 2);
    out.clear();
    ev.advance_to(TimeUs(3_000 * MS), &mut out).unwrap();
    assert_eq!(lane_events(&out), [(3, 3_000, None, 1)]);
    out.clear();
    ev.advance_to(TimeUs(t3), &mut out).unwrap();
    let released = lane_events(&out);
    assert_eq!(released.len(), 1, "{released:?}");
    assert_eq!((released[0].0, released[0].1, released[0].3), (3, 3_400, 0));
    assert_eq!(ev.input().lane(lane(3)).presses, 1);
    out.clear();
    ev.advance_to(TimeUs(t4), &mut out).unwrap();
    assert_eq!(
        lane_events(&out),
        [(3, 4_000, None, 1), (3, 4_000, Some(Judgment::Bad), 1)]
    );
    ev.push_input(press(5_000 * MS, 0, 1)).unwrap();
    ev.advance_to(TimeUs(5_000 * MS), &mut out).unwrap();
    assert_eq!(ev.input().lane(lane(1)).presses, 1);
}

#[test]
fn a_section_counts_alike_from_its_full_log_and_its_opening() {
    let chart = chart();
    let rule = rules::tapestry();
    let section = Section {
        start: TimeUs(1_800 * MS),
        end: TimeUs(6_000 * MS),
        lead_in: TimeUs(500 * MS),
        initial_gauges: rule.gauges.iter().map(|g| g.start).collect(),
    };
    let t2 = 2_000 * MS;
    let later = vec![
        press(t2, 0, 2),
        release(t2, 0, 2),
        press(t2, 0, 2),
        release(t2 + 10 * MS, 0, 2),
        press(4_000 * MS, 0, 3),
        release(4_000 * MS, 0, 3),
    ];
    let mut earlier = vec![
        press(100 * MS, 0, 2),
        release(100 * MS, 0, 2),
        press(100 * MS, 0, 2),
        release(200 * MS, 0, 2),
        press(1_000 * MS, 0, 1),
        release(1_010 * MS, 0, 1),
    ];
    earlier.extend(later.iter().copied());
    let input = |events| EvalInput {
        events,
        device: device(&[0]),
        section: Some(section.clone()),
        ..EvalInput::default()
    };
    let full = evaluate(&chart, &input(earlier), &rule).unwrap();
    let opening = evaluate(&chart, &input(later), &rule).unwrap();
    assert_eq!(full, opening);
    let counted = lane_events(&full.events);
    assert!(
        counted.contains(&(2, 2_000, Some(Judgment::Perfect), 2)),
        "{counted:?}"
    );
}

const AXIS: ControlId = ControlId(0x1_0030);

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

#[test]
fn a_reversal_judges_its_release_before_its_press() {
    let chart = ChartBuilder::new(150_000)
        .long(Lane::SCRATCH, TimeUs(1_000 * MS), TimeUs(1_500 * MS))
        .build()
        .unwrap();
    let mut dev = device(&[0]);
    dev.sources[0].bindings.retain(|b| b.lane != Lane::SCRATCH);
    dev.sources[0].axes.push(AxisBinding {
        control: AXIS,
        lane: Lane::SCRATCH,
        scratch: ScratchSettings {
            mode: AxisMode::Absolute { wrap: 256 },
            ..ScratchSettings::DEFAULT
        },
    });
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
    let mut inputs = vec![report(900 * MS, 100), report(1_000 * MS, 102)];
    inputs.extend((0..6).map(|k| report((1_060 + 60 * k) * MS, 103 + i32::try_from(k).unwrap())));
    inputs.push(report(1_400 * MS, 106));
    for i in inputs {
        ev.push_input(i).unwrap();
    }
    let mut out = Vec::new();
    ev.advance_to(TimeUs(1_400 * MS), &mut out).unwrap();
    let events = lane_events(&out);
    assert_eq!(events.first(), Some(&(0, 1_000, None, 1)), "{events:?}");
    let last = events.last().copied().unwrap();
    assert_eq!((last.0, last.1, last.3), (0, 1_400, 0), "{events:?}");
    assert!(last.2.is_some(), "{events:?}");
    let facts = ev.input().lane(Lane::SCRATCH);
    assert_eq!(
        (facts.pressed, facts.presses),
        (Some(TimeUs(1_400 * MS)), 1)
    );
}
