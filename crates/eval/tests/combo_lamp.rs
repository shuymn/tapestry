mod common;

use bms_model::{Chart, ChartBuilder, TimeUs};
use common::{MS, device, lane, press, release};
use eval::{ComboLamp, EvalError, EvalInput, PhysicalInputEvent, evaluate};
use rules::RulePreset;

const BPM: i64 = 150_000;
const NOTES: [i64; 3] = [1_000 * MS, 2_000 * MS, 3_000 * MS];

fn chart() -> Chart {
    NOTES
        .iter()
        .fold(ChartBuilder::new(BPM), |b, &t| b.tap(lane(1), TimeUs(t)))
        .build()
        .unwrap()
}

fn hits(offsets: &[i64]) -> Vec<PhysicalInputEvent> {
    NOTES
        .iter()
        .zip(offsets)
        .flat_map(|(&t, &d)| [press(t + d, 0, 1), release(t + d + 10 * MS, 0, 1)])
        .collect()
}

fn lamp_of(chart: &Chart, preset: &RulePreset, events: Vec<PhysicalInputEvent>) -> ComboLamp {
    let input = EvalInput {
        events,
        device: device(&[0]),
        ..EvalInput::default()
    };
    evaluate(chart, &input, preset).unwrap().combo_lamp(preset)
}

#[test]
fn the_combo_lamp_ranks_a_full_combo_by_its_worst_judgment() {
    let (chart, preset) = (chart(), rules::tapestry());
    let lamp = |offsets: &[i64]| lamp_of(&chart, &preset, hits(offsets));
    assert_eq!(lamp(&[0, 5 * MS, -5 * MS]), ComboLamp::Max);
    assert_eq!(lamp(&[0, 30 * MS, 0]), ComboLamp::Perfect);
    assert_eq!(lamp(&[0, 30 * MS, 60 * MS]), ComboLamp::FullCombo);
    assert_eq!(lamp(&[0, 0, 150 * MS]), ComboLamp::None);
    assert_eq!(lamp(&[0, 0]), ComboLamp::None);
}

#[test]
fn an_empty_poor_lowers_the_lamp_as_the_preset_counts_it() {
    let chart = chart();
    let mut events = hits(&[0, 0, 0]);
    events.splice(2..2, [press(1_700 * MS, 0, 1), release(1_710 * MS, 0, 1)]);
    for (breaks_combo, counted, want) in [
        (false, false, ComboLamp::Max),
        (false, true, ComboLamp::FullCombo),
        (true, false, ComboLamp::None),
    ] {
        let mut preset = rules::tapestry();
        preset.empty_poor.breaks_combo = breaks_combo;
        preset.empty_poor.counted = counted;
        assert_eq!(
            lamp_of(&chart, &preset, events.clone()),
            want,
            "{breaks_combo} {counted}"
        );
    }
}

#[test]
fn a_chart_without_notes_is_refused_before_any_lamp() {
    let chart = ChartBuilder::new(BPM).build().unwrap();
    let input = EvalInput {
        device: device(&[0]),
        ..EvalInput::default()
    };
    assert_eq!(
        evaluate(&chart, &input, &rules::tapestry()).err(),
        Some(EvalError::NoJudgeableNotes)
    );
}

#[test]
fn an_incomplete_evaluation_has_no_combo_lamp() {
    let (chart, preset) = (chart(), rules::tapestry());
    let input = EvalInput {
        events: hits(&[0, 0, 0]),
        device: device(&[0]),
        finalized: Some(TimeUs(2_500 * MS)),
        ..EvalInput::default()
    };
    let e = evaluate(&chart, &input, &preset).unwrap();
    assert!(!e.completed);
    assert_eq!(e.combo_lamp(&preset), ComboLamp::None);
}
