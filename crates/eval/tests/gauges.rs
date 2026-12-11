mod common;

use bms_model::{Chart, ChartBuilder, TimeUs};
use common::{MS, device, lane, press, release, total};
use eval::{EvalError, EvalInput, Evaluation, InputStart, JudgeEventKind, evaluate};
use rules::{GaugeDelta, GaugeValue, Judgment, RulePreset};

const BPM: i64 = 150_000;

#[derive(Debug, PartialEq, Eq)]
struct Summary {
    counts: [u32; 5],
    combo: u32,
    max_combo: u32,
    ex: u32,
    bp: u32,
    empty_poor: u32,
    normal: i64,
    survival: i64,
}

fn summary(e: &Evaluation) -> Summary {
    let t = &e.tally;
    let c = &t.counts;
    Summary {
        counts: [c.perfect, c.great, c.good, c.bad, c.poor],
        combo: t.combo,
        max_combo: t.max_combo,
        ex: t.ex_score,
        bp: t.bp,
        empty_poor: t.empty_poor,
        normal: e.gauges[0].value.0,
        survival: e.gauges[1].value.0,
    }
}

fn play(chart: &Chart, events: Vec<eval::PhysicalInputEvent>) -> Evaluation {
    play_with(chart, &rules::tapestry(), events)
}

fn play_with(
    chart: &Chart,
    rule: &RulePreset,
    events: Vec<eval::PhysicalInputEvent>,
) -> Evaluation {
    let input = EvalInput {
        ln_mode: bms_model::LnMode::Ln,
        events,
        device: device(&[0]),
        start: InputStart::default(),
        finalized: None,
        section: None,
    };
    let e = evaluate(chart, &input, rule).unwrap();
    assert!(e.completed);
    e
}

fn history(e: &Evaluation, gauge: usize) -> Vec<i64> {
    e.gauges[gauge].history.iter().map(|p| p.value.0).collect()
}

fn changed_at(e: &Evaluation, gauge: usize) -> Vec<i64> {
    e.gauges[gauge].history.iter().map(|p| p.time.0).collect()
}

type Row = (i64, Judgment, Option<i64>, Option<i64>, Option<i64>);

fn judged(e: &Evaluation) -> Vec<Row> {
    e.events
        .iter()
        .filter_map(|ev| match ev.kind {
            JudgeEventKind::Judged {
                judgment,
                deviation,
                release,
                ..
            } => Some((
                ev.time.0,
                judgment,
                deviation.map(|d| d.0),
                release.map(|d| d.0),
                ev.origin.map(|o| o.0),
            )),
            _ => None,
        })
        .collect()
}

#[test]
fn ln_early_release_grades_the_long_note_bad() {
    let chart = ChartBuilder::new(BPM)
        .long(lane(1), TimeUs(1_000 * MS), TimeUs(2_000 * MS))
        .tap(lane(1), TimeUs(2_100 * MS))
        .build()
        .unwrap();
    let e = play(
        &chart,
        vec![
            press(1_000 * MS, 0, 1),
            release(1_700 * MS, 0, 1),
            press(1_850 * MS, 0, 1),
            release(1_860 * MS, 0, 1),
            press(2_100 * MS, 0, 1),
        ],
    );
    assert_eq!(
        summary(&e),
        Summary {
            counts: [1, 0, 0, 1, 0],
            combo: 1,
            max_combo: 1,
            ex: 2,
            bp: 2,
            empty_poor: 1,
            normal: 9_500_000,
            survival: 9_066_000,
        }
    );
    assert_eq!(
        judged(&e),
        [
            (
                1_700 * MS,
                Judgment::Bad,
                Some(0),
                Some(-300 * MS),
                Some(1_700 * MS)
            ),
            (
                2_100 * MS,
                Judgment::Perfect,
                Some(0),
                None,
                Some(2_100 * MS)
            ),
        ]
    );
    assert_eq!(history(&e, 0), [1_800_000, 1_500_000, 9_500_000]);
    assert_eq!(changed_at(&e, 0), [1_700 * MS, 1_850 * MS, 2_100 * MS]);
}

#[test]
fn late_head_after_short_ln_end() {
    let chart = ChartBuilder::new(BPM)
        .long(lane(2), TimeUs(1_000 * MS), TimeUs(1_050 * MS))
        .build()
        .unwrap();
    let e = play(
        &chart,
        vec![press(1_100 * MS, 0, 2), release(1_120 * MS, 0, 2)],
    );
    assert_eq!(
        summary(&e),
        Summary {
            counts: [0, 0, 1, 0, 0],
            combo: 1,
            max_combo: 1,
            ex: 0,
            bp: 0,
            empty_poor: 0,
            normal: 10_000_000,
            survival: 10_000_000,
        }
    );
    assert_eq!(
        judged(&e),
        [(
            1_100 * MS,
            Judgment::Good,
            Some(100 * MS),
            None,
            Some(1_100 * MS)
        )]
    );

    let e = play(&chart, vec![press(1_050 * MS, 0, 2)]);
    assert_eq!(e.tally.counts.good, 1);
    let at_end: Vec<_> = e
        .events
        .iter()
        .filter(|ev| ev.time == TimeUs(1_050 * MS))
        .map(|ev| (ev.kind, ev.origin))
        .collect();
    assert!(matches!(
        at_end[0].0,
        JudgeEventKind::Judged {
            judgment: Judgment::Good,
            release: None,
            ..
        }
    ));
    assert_eq!(at_end[0].1, Some(TimeUs(1_050 * MS)));
    assert!(matches!(
        at_end[1].0,
        JudgeEventKind::Gauge { gauge: 0, .. }
    ));
    assert!(matches!(
        at_end[2].0,
        JudgeEventKind::Gauge { gauge: 1, .. }
    ));
    assert_eq!(at_end.len(), 3);
}

#[test]
fn ln_held_through_its_end_is_scored_at_the_end() {
    let chart = ChartBuilder::new(BPM)
        .long(lane(3), TimeUs(1_000 * MS), TimeUs(2_000 * MS))
        .build()
        .unwrap();
    let e = play(&chart, vec![press(1_000 * MS, 0, 3)]);
    assert_eq!(
        summary(&e),
        Summary {
            counts: [1, 0, 0, 0, 0],
            combo: 1,
            max_combo: 1,
            ex: 2,
            bp: 0,
            empty_poor: 0,
            normal: 10_000_000,
            survival: 10_000_000,
        }
    );
    assert_eq!(
        judged(&e),
        [(2_000 * MS, Judgment::Perfect, Some(0), None, None)]
    );
    assert_eq!(changed_at(&e, 0), [2_000 * MS]);
    assert_eq!(changed_at(&e, 1), [2_000 * MS]);
}

#[test]
fn mine_damages_only_when_held() {
    let chart = ChartBuilder::new(BPM)
        .mine(lane(4), TimeUs(1_000 * MS), 10)
        .mine(lane(4), TimeUs(2_000 * MS), 10)
        .mine(lane(4), TimeUs(2_500 * MS), 10)
        .tap(lane(5), TimeUs(3_000 * MS))
        .build()
        .unwrap();
    let e = play(
        &chart,
        vec![
            press(1_000 * MS, 0, 4),
            release(1_200 * MS, 0, 4),
            press(1_500 * MS, 0, 4),
            release(2_000 * MS, 0, 4),
        ],
    );
    assert_eq!(
        summary(&e),
        Summary {
            counts: [0, 0, 0, 0, 1],
            combo: 0,
            max_combo: 0,
            ex: 0,
            bp: 1,
            empty_poor: 0,
            normal: 900_000,
            survival: 8_600_000,
        }
    );
    let hits: Vec<_> = e
        .events
        .iter()
        .filter(|ev| matches!(ev.kind, JudgeEventKind::MineHit { .. }))
        .map(|ev| ev.time.0)
        .collect();
    assert_eq!(hits, [1_000 * MS]);
}

#[test]
fn mine_after_unhit_tap_uses_chronological_deadlines() {
    let chart = ChartBuilder::new(BPM)
        .tap(lane(6), TimeUs(1_000 * MS))
        .mine(lane(6), TimeUs(1_100 * MS), 10)
        .build()
        .unwrap();
    let e = play(
        &chart,
        vec![press(450 * MS, 0, 6), release(1_150 * MS, 0, 6)],
    );
    assert_eq!(
        summary(&e),
        Summary {
            counts: [0, 0, 0, 0, 1],
            combo: 0,
            max_combo: 0,
            ex: 0,
            bp: 1,
            empty_poor: 0,
            normal: 900_000,
            survival: 8_600_000,
        }
    );
}

#[test]
fn empty_poor_full_result() {
    let chart = ChartBuilder::new(BPM)
        .tap(lane(7), TimeUs(1_000 * MS))
        .tap(lane(7), TimeUs(2_000 * MS))
        .build()
        .unwrap();
    let e = play(
        &chart,
        vec![
            press(1_000 * MS, 0, 7),
            release(1_010 * MS, 0, 7),
            press(1_700 * MS, 0, 7),
            release(1_710 * MS, 0, 7),
            press(2_000 * MS, 0, 7),
        ],
    );
    assert_eq!(
        summary(&e),
        Summary {
            counts: [2, 0, 0, 0, 0],
            combo: 2,
            max_combo: 2,
            ex: 4,
            bp: 1,
            empty_poor: 1,
            normal: 10_000_000,
            survival: 9_566_000,
        }
    );
    assert_eq!(history(&e, 0), [10_000_000, 9_700_000, 10_000_000]);
    assert_eq!(history(&e, 1), [10_000_000, 9_550_000, 9_566_000]);
}

#[test]
fn ln_end_tap_miss_and_held_mine_at_one_time() {
    let chart = ChartBuilder::new(BPM)
        .long(lane(2), TimeUs(300 * MS), TimeUs(2_180 * MS))
        .mine(lane(1), TimeUs(500 * MS), 132)
        .tap(lane(3), TimeUs(2_000 * MS))
        .mine(lane(4), TimeUs(2_180 * MS), 10)
        .build()
        .unwrap();
    let e = play(
        &chart,
        vec![
            press(300 * MS, 0, 2),
            press(400 * MS, 0, 1),
            release(600 * MS, 0, 1),
            press(2_100 * MS, 0, 4),
        ],
    );
    assert_eq!(
        summary(&e),
        Summary {
            counts: [1, 0, 0, 0, 1],
            combo: 0,
            max_combo: 1,
            ex: 2,
            bp: 1,
            empty_poor: 0,
            normal: 7_100_000,
            survival: 2_016_000,
        }
    );
    let at: Vec<_> = e
        .events
        .iter()
        .filter(|ev| ev.time == TimeUs(2_180 * MS))
        .map(|ev| ev.kind)
        .collect();
    let g = |gauge, value| JudgeEventKind::Gauge {
        gauge,
        value: GaugeValue(value),
        reference: GaugeValue(value),
    };
    assert_eq!(
        at,
        [
            JudgeEventKind::LnHoldEnded {
                lane: lane(2),
                note: 0,
            },
            JudgeEventKind::Judged {
                end: false,
                lane: lane(2),
                note: 0,
                judgment: Judgment::Perfect,
                deviation: Some(TimeUs(0)),
                release: None,
                combo: 1,
                presses: 0,
            },
            g(0, 8_200_000),
            g(1, 3_416_000),
            JudgeEventKind::Judged {
                end: false,
                lane: lane(3),
                note: 0,
                judgment: Judgment::Poor,
                deviation: None,
                release: None,
                combo: 0,
                presses: 0,
            },
            g(0, 7_600_000),
            g(1, 2_516_000),
            JudgeEventKind::MineHit {
                lane: lane(4),
                note: 0,
            },
            g(0, 7_100_000),
            g(1, 2_016_000),
            JudgeEventKind::SongEnd,
        ]
    );
}

#[test]
fn reduced_odd_damage_floors_with_its_sign() {
    let mut rule = rules::tapestry();
    rule.gauges[1].change.poor = GaugeDelta::Fixed(GaugeValue(-3));
    let chart = ChartBuilder::new(BPM)
        .mine(lane(1), TimeUs(500 * MS), 141)
        .tap(lane(1), TimeUs(1_000 * MS))
        .build()
        .unwrap();
    let e = play_with(
        &chart,
        &rule,
        vec![press(400 * MS, 0, 1), release(600 * MS, 0, 1)],
    );
    assert_eq!(history(&e, 1), [2_950_000, 2_949_998]);
}

#[test]
fn non_positive_total_counts_as_absent() {
    let mut chart = ChartBuilder::new(BPM)
        .tap(lane(1), TimeUs(1_000 * MS))
        .tap(lane(1), TimeUs(2_000 * MS))
        .tap(lane(1), TimeUs(3_000 * MS))
        .tap(lane(1), TimeUs(4_000 * MS))
        .tap(lane(1), TimeUs(5_000 * MS))
        .build()
        .unwrap();
    for declared in [None, Some(0), Some(-1), Some(-160_000)] {
        chart.meta.judgment_headers = declared.map(total).into_iter().collect();
        let e = play(&chart, vec![press(1_000 * MS, 0, 1)]);
        assert_eq!(history(&e, 0)[0], 5_200_000, "{declared:?}");
    }
}

fn mine_then_poor(units: i32) -> Evaluation {
    let chart = ChartBuilder::new(BPM)
        .mine(lane(1), TimeUs(500 * MS), units)
        .tap(lane(1), TimeUs(1_000 * MS))
        .build()
        .unwrap();
    play(&chart, vec![press(400 * MS, 0, 1), release(600 * MS, 0, 1)])
}

#[test]
fn survival_damage_halves_below_30_percent() {
    let poor_only = |normal, survival| Summary {
        counts: [0, 0, 0, 0, 1],
        combo: 0,
        max_combo: 0,
        ex: 0,
        bp: 1,
        empty_poor: 0,
        normal,
        survival,
    };
    assert_eq!(summary(&mine_then_poor(140)), poor_only(200_000, 2_100_000));
    assert_eq!(summary(&mine_then_poor(141)), poor_only(200_000, 2_500_000));
}

#[test]
fn gauge_rounding_is_floor_in_i128() {
    let mut chart = ChartBuilder::new(BPM)
        .tap(lane(1), TimeUs(1_000 * MS))
        .tap(lane(1), TimeUs(2_000 * MS))
        .tap(lane(1), TimeUs(3_000 * MS))
        .build()
        .unwrap();
    chart.meta.judgment_headers = vec![total(100_001)];
    let e = play(
        &chart,
        vec![
            press(1_030 * MS, 0, 1),
            release(1_040 * MS, 0, 1),
            press(2_060 * MS, 0, 1),
        ],
    );
    assert_eq!(
        summary(&e),
        Summary {
            counts: [0, 1, 1, 0, 1],
            combo: 0,
            max_combo: 2,
            ex: 1,
            bp: 1,
            empty_poor: 0,
            normal: 6_400_049,
            survival: 9_100_000,
        }
    );

    chart.meta.judgment_headers = vec![total(999_999_999_999_999)];
    let e = play(&chart, vec![press(1_030 * MS, 0, 1)]);
    assert_eq!(e.gauges[0].history[0].value, GaugeValue::FULL);
}

#[test]
fn mines_left_out_and_long_notes_counted_once_in_denominator() {
    let chart = ChartBuilder::new(BPM)
        .tap(lane(1), TimeUs(1_000 * MS))
        .tap(lane(2), TimeUs(2_000 * MS))
        .tap(lane(3), TimeUs(3_000 * MS))
        .long(lane(4), TimeUs(4_000 * MS), TimeUs(4_500 * MS))
        .long(lane(5), TimeUs(5_000 * MS), TimeUs(5_500 * MS))
        .mine(lane(6), TimeUs(6_000 * MS), 10)
        .mine(lane(6), TimeUs(6_100 * MS), 10)
        .mine(lane(7), TimeUs(6_000 * MS), 10)
        .mine(lane(7), TimeUs(6_100 * MS), 10)
        .build()
        .unwrap();
    let e = play(&chart, vec![press(1_000 * MS, 0, 1)]);
    assert_eq!(
        summary(&e),
        Summary {
            counts: [1, 0, 0, 0, 4],
            combo: 0,
            max_combo: 1,
            ex: 2,
            bp: 4,
            empty_poor: 0,
            normal: 2_800_000,
            survival: 6_400_000,
        }
    );
}

#[test]
fn zero_judgeable_notes_is_an_error() {
    let chart = ChartBuilder::new(BPM)
        .mine(lane(1), TimeUs(1_000 * MS), 10)
        .build()
        .unwrap();
    let input = EvalInput {
        device: device(&[0]),
        ..EvalInput::default()
    };
    assert_eq!(
        evaluate(&chart, &input, &rules::tapestry()),
        Err(EvalError::NoJudgeableNotes)
    );
}

#[test]
fn survival_gauge_never_recovers() {
    let chart = ChartBuilder::new(BPM)
        .mine(lane(1), TimeUs(1_000 * MS), 200)
        .tap(lane(2), TimeUs(2_000 * MS))
        .build()
        .unwrap();
    let e = play(
        &chart,
        vec![
            press(900 * MS, 0, 1),
            release(1_100 * MS, 0, 1),
            press(2_000 * MS, 0, 2),
        ],
    );
    let survival = &e.gauges[1];
    assert_eq!(survival.failed_at, Some(TimeUs(1_000 * MS)));
    assert_eq!(survival.value, GaugeValue::EMPTY);
    assert_eq!(survival.reference, GaugeValue(16_000));
    assert!(!survival.cleared);
    let after: Vec<_> = survival.history.iter().map(|p| p.value.0).collect();
    assert_eq!(after, [0, 0]);
    assert_eq!(e.gauges[0].value, GaugeValue::FULL);
    assert!(e.gauges[0].cleared);
}

#[test]
fn gauges_start_at_their_rule_and_final_deadline_is_the_evaluators() {
    let chart = ChartBuilder::new(BPM)
        .tap(lane(1), TimeUs(1_000 * MS))
        .tap(lane(1), TimeUs(2_000 * MS))
        .build()
        .unwrap();
    let preset = rules::tapestry();
    let e = play(&chart, vec![press(1_000 * MS, 0, 1)]);
    let starts: Vec<_> = e.gauges.iter().map(|g| g.start).collect();
    assert_eq!(starts, [GaugeValue(2_000_000), GaugeValue(10_000_000)]);
    assert_eq!(
        starts,
        preset.gauges.iter().map(|g| g.start).collect::<Vec<_>>()
    );
    let deadline = eval::Evaluator::new(
        &chart,
        &preset,
        bms_model::LnMode::Ln,
        &device(&[0]),
        &InputStart::default(),
        None,
        0,
    )
    .unwrap()
    .final_deadline();
    assert!(deadline > TimeUs(2_000 * MS));
    assert_eq!(e.final_deadline, deadline);
    let input = EvalInput {
        ln_mode: bms_model::LnMode::Ln,
        events: vec![press(1_000 * MS, 0, 1)],
        device: device(&[0]),
        start: InputStart::default(),
        finalized: Some(TimeUs(1_500 * MS)),
        section: None,
    };
    let aborted = evaluate(&chart, &input, &preset).unwrap();
    assert!(!aborted.completed);
    assert_eq!(aborted.final_deadline, deadline);
}
