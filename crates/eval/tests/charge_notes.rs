mod common;

use bms_model::{Chart, ChartBuilder, Lane, LnMode, TimeUs};
use common::{MS, device, lane, press, release};
use eval::{
    AxisBinding, AxisMode, Binding, ControlId, DeviceProfile, EvalError, EvalInput, Evaluation,
    Evaluator, InputKind, InputStart, JudgeEventKind, PhysicalInputEvent, ScratchSettings, Section,
    SourceId, SourceProfile, evaluate,
};
use rules::GaugeValue;
use rules::Judgment::{self, Bad, Good, Great, Perfect, Poor};

const BPM: i64 = 150_000;
const T: i64 = 1_000 * MS;
const END: i64 = T + 1_000 * MS;
const AFTER: i64 = 10_000 * MS;
const SCRATCH: Lane = Lane::SCRATCH;
const AXIS: ControlId = ControlId(0x1_0030);
const OTHER: ControlId = ControlId(100);

fn long_on(l: Lane, mode: Option<LnMode>) -> Chart {
    let mut chart = ChartBuilder::new(BPM)
        .long(l, TimeUs(T), TimeUs(END))
        .build()
        .unwrap();
    chart.meta.ln_mode = mode;
    chart
}

fn play(
    chart: &Chart,
    mode: LnMode,
    device: DeviceProfile,
    events: Vec<PhysicalInputEvent>,
) -> Evaluation {
    let input = EvalInput {
        events,
        device,
        start: InputStart::default(),
        finalized: None,
        section: None,
        ln_mode: mode,
    };
    evaluate(chart, &input, &rules::tapestry()).unwrap()
}

fn judged(e: &Evaluation) -> Vec<(i64, Judgment, Option<i64>, bool)> {
    e.events
        .iter()
        .filter_map(|ev| match ev.kind {
            JudgeEventKind::Judged {
                judgment,
                deviation,
                end,
                ..
            } => Some((ev.time.0, judgment, deviation.map(|d| d.0), end)),
            _ => None,
        })
        .collect()
}

fn ticks(e: &Evaluation) -> Vec<(i64, bool)> {
    e.events
        .iter()
        .filter_map(|ev| match ev.kind {
            JudgeEventKind::HcnTick { gain, .. } => Some((ev.time.0, gain)),
            _ => None,
        })
        .collect()
}

fn key_end(d: i64) -> Vec<(i64, Judgment, Option<i64>, bool)> {
    let chart = long_on(lane(1), None);
    let events = vec![press(T, 0, 1), release(END + d, 0, 1)];
    judged(&play(&chart, LnMode::Cn, device(&[0]), events))
}

#[test]
fn a_keys_end_is_its_release_graded_on_both_sides() {
    let head = (T, Perfect, Some(0), false);
    for (d, judgment) in [
        (0, Perfect),
        (-100 * MS, Perfect),
        (100 * MS, Perfect),
        (-150 * MS, Great),
        (150 * MS + 1, Good),
        (-200 * MS - 1, Bad),
        (250 * MS, Bad),
        (-250 * MS, Bad),
    ] {
        assert_eq!(
            key_end(d),
            [head, (END + d, judgment, Some(d), true)],
            "released at end {d:+}"
        );
    }
}

#[test]
fn a_release_before_the_early_bad_edge_is_a_poor_end() {
    let d = -250 * MS - 1;
    assert_eq!(
        key_end(d),
        [(T, Perfect, Some(0), false), (END + d, Poor, Some(d), true)]
    );
}

#[test]
fn an_end_not_released_by_the_late_bad_edge_is_missed() {
    let chart = long_on(lane(1), None);
    let e = play(&chart, LnMode::Cn, device(&[0]), vec![press(T, 0, 1)]);
    assert_eq!(
        judged(&e),
        [
            (T, Perfect, Some(0), false),
            (END + 250 * MS, Poor, None, true)
        ]
    );
    assert!(e.completed);
}

// Source: SF-030
#[test]
fn a_missed_head_is_two_poors() {
    let chart = long_on(lane(1), None);
    let e = play(&chart, LnMode::Cn, device(&[0]), vec![]);
    let miss = T + 180 * MS;
    assert_eq!(
        judged(&e),
        [(miss, Poor, None, false), (miss, Poor, None, true)]
    );
    assert_eq!(e.tally.counts.poor, 2);
}

#[test]
fn a_bad_head_still_holds_for_its_end() {
    let chart = long_on(lane(1), None);
    let late = 150 * MS;
    let events = vec![press(T + late, 0, 1), release(END, 0, 1)];
    let e = play(&chart, LnMode::Cn, device(&[0]), events);
    assert_eq!(
        judged(&e),
        [
            (T + late, Bad, Some(late), false),
            (END, Perfect, Some(0), true)
        ]
    );
}

#[test]
fn a_head_taken_after_its_end_is_still_ended() {
    let mut chart = ChartBuilder::new(BPM)
        .long(lane(1), TimeUs(T), TimeUs(T + 100 * MS))
        .build()
        .unwrap();
    chart.meta.ln_mode = None;
    let events = vec![press(T + 170 * MS, 0, 1), release(T + 200 * MS, 0, 1)];
    let e = play(&chart, LnMode::Cn, device(&[0]), events);
    assert_eq!(
        judged(&e),
        [
            (T + 170 * MS, Bad, Some(170 * MS), false),
            (T + 200 * MS, Perfect, Some(100 * MS), true)
        ]
    );
}

#[test]
fn ln_cn_and_hcn_count_their_judgments() {
    let chart = ChartBuilder::new(BPM)
        .tap(lane(2), TimeUs(T))
        .long(lane(1), TimeUs(T), TimeUs(END))
        .build()
        .unwrap();
    let events = vec![
        press(T, 0, 1),
        press(T, 0, 2),
        release(T + 10, 0, 2),
        release(END, 0, 1),
    ];
    for (mode, judgments, ex) in [(LnMode::Ln, 2, 4), (LnMode::Cn, 3, 6), (LnMode::Hcn, 3, 6)] {
        let e = play(&chart, mode, device(&[0]), events.clone());
        assert_eq!(e.tally.counts.perfect, judgments, "{mode:?}");
        assert_eq!(e.tally.ex_score, ex, "{mode:?}");
        assert_eq!(e.tally.max_combo, judgments, "{mode:?}");
    }
}

#[test]
fn the_mode_given_must_be_the_one_in_effect() {
    let dev = device(&[0]);
    let start = InputStart::default();
    let preset = rules::tapestry();
    let new = |chart: &Chart, mode| {
        Evaluator::new(chart, &preset, mode, &dev, &start, None, 0).map(|_| ())
    };
    let declared = long_on(lane(1), Some(LnMode::Hcn));
    assert_eq!(new(&declared, LnMode::Hcn), Ok(()));
    assert_eq!(
        new(&declared, LnMode::Ln),
        Err(EvalError::LnModeMismatch {
            given: LnMode::Ln,
            in_effect: LnMode::Hcn
        })
    );
    let open = long_on(lane(1), None);
    for mode in LnMode::ALL {
        assert_eq!(new(&open, mode), Ok(()));
    }
    let mut taps = ChartBuilder::new(BPM)
        .tap(lane(1), TimeUs(T))
        .build()
        .unwrap();
    taps.meta.ln_mode = Some(LnMode::Cn);
    assert_eq!(new(&taps, LnMode::Ln), Ok(()));
    assert_eq!(
        new(&taps, LnMode::Cn),
        Err(EvalError::LnModeMismatch {
            given: LnMode::Cn,
            in_effect: LnMode::Ln
        })
    );
}

fn two_scratch_buttons() -> DeviceProfile {
    let mut d = device(&[0]);
    d.sources[0].bindings.push(Binding {
        control: OTHER,
        lane: SCRATCH,
    });
    d
}

fn other(received: i64, value: i32) -> PhysicalInputEvent {
    PhysicalInputEvent {
        received: TimeUs(received),
        source: SourceId(0),
        kind: InputKind::Control {
            control: OTHER,
            value,
        },
    }
}

fn scratch_cn(
    device: DeviceProfile,
    events: Vec<PhysicalInputEvent>,
) -> Vec<(i64, Judgment, Option<i64>, bool)> {
    let chart = long_on(SCRATCH, None);
    judged(&play(&chart, LnMode::Cn, device, events))
}

// Source: SF-031
#[test]
fn a_directional_scratch_end_is_the_other_input() {
    let head = (T, Perfect, Some(0), false);
    let events = vec![
        press(T, 0, 0),
        release(END - 120 * MS, 0, 0),
        other(END + 30 * MS, 1),
    ];
    assert_eq!(
        scratch_cn(two_scratch_buttons(), events),
        [head, (END + 30 * MS, Perfect, Some(30 * MS), true)]
    );
    let events = vec![
        press(T, 0, 0),
        release(END - 120 * MS, 0, 0),
        press(END - 50 * MS, 0, 0),
        release(END, 0, 0),
    ];
    assert_eq!(
        scratch_cn(two_scratch_buttons(), events),
        [head, (END + 250 * MS, Poor, None, true)]
    );
    let events = vec![press(T, 0, 0), other(END - 160 * MS, 1)];
    assert_eq!(
        scratch_cn(two_scratch_buttons(), events),
        [head, (END - 160 * MS, Good, Some(-160 * MS), true)]
    );
    let events = vec![press(T, 0, 0), release(END - 300 * MS, 0, 0)];
    assert_eq!(
        scratch_cn(two_scratch_buttons(), events),
        [head, (END - 300 * MS, Poor, Some(-300 * MS), true)]
    );
}

#[test]
fn a_single_scratch_button_ends_at_its_release() {
    let events = vec![press(T, 0, 0), release(END - 120 * MS, 0, 0)];
    assert_eq!(
        scratch_cn(device(&[0]), events),
        [
            (T, Perfect, Some(0), false),
            (END - 120 * MS, Great, Some(-120 * MS), true)
        ]
    );
}

const TURNTABLE: ScratchSettings = ScratchSettings {
    mode: AxisMode::Absolute { wrap: 256 },
    ..ScratchSettings::DEFAULT
};

fn turn(received: i64, source: u16, value: i32) -> PhysicalInputEvent {
    PhysicalInputEvent {
        received: TimeUs(received),
        source: SourceId(source),
        kind: InputKind::Control {
            control: AXIS,
            value,
        },
    }
}

fn keyboard_and_turntable() -> DeviceProfile {
    let mut d = device(&[0]);
    d.sources.push(SourceProfile {
        input_offset: TimeUs(0),
        bindings: Vec::new(),
        axes: vec![AxisBinding {
            control: AXIS,
            lane: SCRATCH,
            scratch: TURNTABLE,
        }],
    });
    d
}

// Source: SF-031
#[test]
fn each_head_ends_by_the_device_that_pressed_it() {
    let head = (T, Perfect, Some(0), false);
    let turning = |then: i32| {
        let mut events = vec![turn(0, 1, 0), turn(T, 1, 2)];
        events.extend((1..=17).map(|k| turn(T + k * 50 * MS, 1, 2 + i32::try_from(k).unwrap())));
        events.push(turn(END + 40 * MS, 1, then));
        events
    };
    assert_eq!(
        scratch_cn(keyboard_and_turntable(), turning(17)),
        [head, (END + 40 * MS, Perfect, Some(40 * MS), true)]
    );
    let events = turning(21);
    assert_eq!(
        scratch_cn(keyboard_and_turntable(), events),
        [head, (END + 250 * MS, Poor, None, true)]
    );
    let events = vec![turn(0, 1, 0), press(T, 0, 0), release(END + 60 * MS, 0, 0)];
    assert_eq!(
        scratch_cn(keyboard_and_turntable(), events),
        [head, (END + 60 * MS, Perfect, Some(60 * MS), true)]
    );
}

#[test]
fn another_devices_press_does_not_end_a_turntable_head() {
    let mut events = vec![turn(0, 1, 0), turn(T, 1, 2)];
    events.extend((1..=17).map(|k| turn(T + k * 50 * MS, 1, 2 + i32::try_from(k).unwrap())));
    events.push(press(END - 100 * MS, 0, 0));
    events.push(turn(END + 40 * MS, 1, 17));
    assert_eq!(
        scratch_cn(keyboard_and_turntable(), events),
        [
            (T, Perfect, Some(0), false),
            (END + 40 * MS, Perfect, Some(40 * MS), true)
        ]
    );
}

#[test]
fn a_buttons_head_ends_at_its_release_while_another_device_holds() {
    let mut events = vec![turn(0, 1, 0), press(T, 0, 0)];
    events.extend((1..=20).map(|k| turn(T + k * 50 * MS, 1, 1 + i32::try_from(k).unwrap())));
    events.push(release(END - 120 * MS, 0, 0));
    events.sort_by_key(|e| e.received);
    assert_eq!(
        scratch_cn(keyboard_and_turntable(), events),
        [
            (T, Perfect, Some(0), false),
            (END - 120 * MS, Great, Some(-120 * MS), true)
        ]
    );
}

fn hcn(events: Vec<PhysicalInputEvent>, total_milli: Option<i64>) -> Evaluation {
    let mut chart = long_on(lane(1), None);
    if let Some(milli) = total_milli {
        chart.meta.judgment_headers = vec![common::total(milli)];
    }
    play(&chart, LnMode::Hcn, device(&[0]), events)
}

#[test]
fn a_held_body_gains_every_interval_up_to_its_end() {
    let e = hcn(vec![press(T, 0, 1), release(END, 0, 1)], Some(1_600));
    let gains: Vec<_> = (1..=5).map(|k| (T + k * 200 * MS, true)).collect();
    assert_eq!(ticks(&e), gains);
    assert_eq!(
        e.gauges[0].value,
        GaugeValue(2_000_000 + 80_000 * 2 + 40_000 * 5)
    );
}

#[test]
fn a_released_body_loses_and_a_good_end_keeps_gaining() {
    let e = hcn(vec![press(T, 0, 1), release(T + 300 * MS, 0, 1)], None);
    assert_eq!(
        ticks(&e),
        [
            (T + 200 * MS, true),
            (T + 600 * MS, false),
            (T + 800 * MS, false),
            (END, false)
        ]
    );
    let e = hcn(vec![press(T, 0, 1), release(END - 150 * MS, 0, 1)], None);
    assert_eq!(ticks(&e).len(), 5);
    assert!(ticks(&e).iter().all(|&(_, gain)| gain));
    let events = vec![
        press(T, 0, 1),
        release(T + 100 * MS, 0, 1),
        press(T + 300 * MS, 0, 1),
        release(END, 0, 1),
    ];
    let e = hcn(events, None);
    assert_eq!(judged(&e)[1], (T + 100 * MS, Poor, Some(-900 * MS), true));
    assert_eq!(
        ticks(&e),
        [(T + 600 * MS, true), (T + 800 * MS, true), (END, true)]
    );
}

#[test]
fn a_missed_heads_body_loses_at_half_a_bads_change() {
    let e = hcn(vec![], None);
    let miss = T + 180 * MS;
    assert_eq!(
        ticks(&e),
        (1..=4)
            .map(|k| (miss + k * 200 * MS, false))
            .collect::<Vec<_>>()
    );
    assert_eq!(
        e.gauges[0].value,
        GaugeValue(2_000_000 - 600_000 * 2 - 100_000 * 4)
    );
    assert_eq!(
        e.gauges[1].value,
        GaugeValue(10_000_000 - 900_000 * 2 - 250_000 * 4)
    );
}

#[test]
fn an_input_comes_before_a_tick_at_its_time() {
    let at = |ms: i64| TimeUs(T + ms * MS);
    let mut chart = ChartBuilder::new(BPM)
        .long(lane(1), TimeUs(T), TimeUs(END))
        .tap(lane(2), at(250))
        .tap(lane(2), at(300))
        .tap(lane(2), at(380))
        .build()
        .unwrap();
    chart.meta.ln_mode = None;
    let events = [250, 300, 380]
        .into_iter()
        .flat_map(|ms| [press(T + ms * MS, 0, 2), release(T + (ms + 10) * MS, 0, 2)])
        .collect();
    let e = play(&chart, LnMode::Hcn, device(&[0]), events);
    let at_380: Vec<_> = e
        .events
        .iter()
        .filter(|ev| ev.time == at(380))
        .map(|ev| ev.kind)
        .filter_map(|kind| match kind {
            JudgeEventKind::Judged { .. } => Some("judged"),
            JudgeEventKind::HcnTick { gain: false, .. } => Some("loss"),
            JudgeEventKind::Gauge {
                gauge: 0, value, ..
            } => Some(if value == GaugeValue::FULL {
                "full"
            } else {
                "below"
            }),
            _ => None,
        })
        .collect();
    assert_eq!(at_380, ["judged", "full", "loss", "below"]);
    assert_eq!(e.gauges[0].value, GaugeValue(10_000_000 - 100_000 * 4));
}

fn next_head_taken_at(taken: i64) -> Vec<(i64, &'static str)> {
    let chart = ChartBuilder::new(BPM)
        .long(lane(1), TimeUs(T), TimeUs(END))
        .long(lane(1), TimeUs(END + 10 * MS), TimeUs(END + 1_000 * MS))
        .tap(lane(2), TimeUs(END))
        .build()
        .unwrap();
    let events = vec![
        press(T, 0, 1),
        release(END - 50 * MS, 0, 1),
        press(taken, 0, 1),
        press(END, 0, 2),
        release(END + 1_000 * MS, 0, 1),
    ];
    let e = play(&chart, LnMode::Hcn, device(&[0]), events);
    e.events
        .iter()
        .filter(|ev| (END - 10 * MS..=END).contains(&ev.time.0))
        .filter_map(|ev| {
            match ev.kind {
                JudgeEventKind::Judged { lane: l, .. } if l == lane(2) => Some("tap"),
                JudgeEventKind::HcnTick {
                    note: 0,
                    gain: true,
                    ..
                } => Some("first's tick"),
                _ => None,
            }
            .map(|what| (ev.time.0, what))
        })
        .collect()
}

#[test]
fn an_earlier_bodys_end_tick_follows_inputs_at_its_time() {
    assert_eq!(
        next_head_taken_at(END),
        [(END, "tap"), (END, "first's tick")]
    );
}

#[test]
fn an_earlier_bodys_end_tick_outlives_the_next_head() {
    assert_eq!(
        next_head_taken_at(END - MS),
        [(END, "tap"), (END, "first's tick")]
    );
}

#[test]
fn a_section_judges_its_charge_notes_twice() {
    let chart = long_on(lane(1), None);
    let input = EvalInput {
        events: vec![press(T, 0, 1), release(END, 0, 1)],
        device: device(&[0]),
        start: InputStart::default(),
        finalized: None,
        section: Some(Section {
            start: TimeUs(T),
            end: TimeUs(AFTER),
            lead_in: TimeUs(0),
            initial_gauges: vec![GaugeValue(2_000_000), GaugeValue::FULL],
        }),
        ln_mode: LnMode::Hcn,
    };
    let e = evaluate(&chart, &input, &rules::tapestry()).unwrap();
    assert!(e.completed);
    assert_eq!(
        judged(&e),
        [(T, Perfect, Some(0), false), (END, Perfect, Some(0), true)]
    );
    assert_eq!(ticks(&e).len(), 5);
}
