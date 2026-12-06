mod common;

use bms_model::{Chart, ChartBuilder, TimeUs};
use common::{MS, control, device, lane};
use eval::{EvalInput, InputKind, PhysicalInputEvent, SourceId, evaluate};
use game::{BestLamp, ResultFigures};

const NOTES: i64 = 40;

fn chart() -> Chart {
    (0..NOTES)
        .fold(ChartBuilder::new(150_000), |b, i| {
            b.tap(lane(1), TimeUs(1_000 * MS + i * 250 * MS))
        })
        .build()
        .unwrap()
}

fn set(at: i64, value: i32) -> PhysicalInputEvent {
    PhysicalInputEvent {
        received: TimeUs(at),
        source: SourceId(0),
        kind: InputKind::Control {
            control: control(lane(1)),
            value,
        },
    }
}

fn lamp(deviation: impl Fn(i64) -> Option<i64>) -> BestLamp {
    let chart = chart();
    let preset = rules::tapestry();
    let events = (0..NOTES)
        .filter_map(|i| deviation(i).map(|d| 1_000 * MS + i * 250 * MS + d))
        .flat_map(|at| [set(at, 1), set(at + 10 * MS, 0)])
        .collect();
    let input = EvalInput {
        events,
        device: device(&[0]),
        ..EvalInput::default()
    };
    let e = evaluate(&chart, &input, &preset).unwrap();
    let notes = u32::try_from(NOTES).unwrap();
    ResultFigures::of(&e, &chart, &preset, notes, None).clear
}

#[test]
fn the_result_lamp_ranks_max_over_perfect_over_full_combo_over_a_gauge() {
    assert_eq!(lamp(|_| Some(0)), BestLamp::Max);
    assert_eq!(
        lamp(|i| Some(if i == 7 { 30 * MS } else { 0 })),
        BestLamp::Perfect
    );
    assert_eq!(
        lamp(|i| Some(if i == 7 { 60 * MS } else { 0 })),
        BestLamp::FullCombo
    );
    assert!(matches!(
        lamp(|i| (i != 7).then_some(0)),
        BestLamp::Cleared { .. }
    ));
}
