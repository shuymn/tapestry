mod common;

use bms_model::{Chart, ChartBuilder, LnMode, TimeUs};
use common::{MS, device, judgments, lane, press, release};
use eval::{
    Conditions, EvalInput, Evaluation, Evaluator, InputStart, JudgeAssist, PhysicalInputEvent,
    evaluate, evaluate_with,
};
use rules::Judgment::{self, Bad, Good, Great, Perfect};

const LATE_MS: [i64; 5] = [14, 50, 70, 150, 190];

fn chart() -> Chart {
    (1..=5u8)
        .fold(ChartBuilder::new(150_000), |b, l| {
            b.tap(lane(l), TimeUs(i64::from(l) * 1_000 * MS))
        })
        .build()
        .unwrap()
}

fn input() -> EvalInput {
    let mut events: Vec<PhysicalInputEvent> = Vec::new();
    for (l, late) in (1..=5u8).zip(LATE_MS) {
        let at = i64::from(l) * 1_000 * MS + late * MS;
        events.push(press(at, 0, l));
        events.push(release(at + 10 * MS, 0, l));
    }
    EvalInput {
        events,
        device: device(&[0]),
        start: InputStart::default(),
        finalized: None,
        section: None,
        ln_mode: LnMode::Ln,
    }
}

fn graded(e: &Evaluation) -> Vec<Judgment> {
    judgments(&e.events)
        .into_iter()
        .map(|(_, _, j, _)| j)
        .collect()
}

#[test]
fn expand_judge_grades_by_the_widened_windows_in_batch_and_live() {
    let (chart, input, preset) = (chart(), input(), rules::beatoraja_style());
    let plain = evaluate(&chart, &input, &preset).unwrap();
    assert_eq!(graded(&plain), [Perfect, Good, Good, Bad, Bad]);
    let off = evaluate_with(&chart, &input, &preset, JudgeAssist::Off).unwrap();
    assert_eq!(off, plain);
    let expanded = evaluate_with(&chart, &input, &preset, JudgeAssist::Expanded).unwrap();
    assert_eq!(graded(&expanded), [Perfect, Perfect, Great, Great, Bad]);

    let conditions = Conditions {
        ln_mode: LnMode::Ln,
        judge: JudgeAssist::Expanded,
    };
    let mut live = Evaluator::new(
        &chart,
        &preset,
        conditions,
        &input.device,
        &input.start,
        None,
        input.events.len(),
    )
    .unwrap();
    let windows = live.table(lane(1)).windows;
    assert_eq!(windows.great.late, TimeUs(180 * MS));
    assert_eq!(windows.bad.late, TimeUs(210 * MS));
    for e in &input.events {
        live.push_input(*e).unwrap();
    }
    let mut events = Vec::with_capacity(live.max_events(input.events.len()));
    live.advance_to(TimeUs(10_000 * MS), &mut events).unwrap();
    assert_eq!(events, expanded.events);
}
