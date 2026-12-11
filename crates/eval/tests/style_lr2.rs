mod common;

use bms_model::{Chart, ChartBuilder, JudgmentHeader, Lane, TimeUs};
use common::{MS, both_at, device, empty_poors, judged_on, lane, press, release};
use eval::{
    EvalError, EvalInput, Evaluation, Evaluator, InputStart, JudgeEventKind, PhysicalInputEvent,
    Section, evaluate,
};
use rules::Judgment::{Bad, Good, Great, Perfect, Poor};
use rules::{Assignment, GaugeValue, Judgment, RulePreset};

const BPM: i64 = 150_000;
const PCT: i64 = GaugeValue::PERCENT;
const TARGET: i64 = 11_000 * MS;
const BAD_AT: i64 = TARGET + 200 * MS;

const T: i64 = 1_000 * MS;
const MISSED: i64 = 200 * MS;

const NORMAL: usize = 2;
const HARD: usize = 3;
const EX_HARD: usize = 4;
const HAZARD: usize = 5;

fn preset() -> RulePreset {
    rules::lr2_style()
}

fn one_target(n: i64, total: Option<i64>, mine: Option<i32>) -> Chart {
    let mut b = ChartBuilder::new(BPM).tap(lane(1), TimeUs(TARGET));
    if let Some(damage) = mine {
        b = b.mine(lane(2), TimeUs(TARGET), damage);
    }
    for k in 0..n - 1 {
        b = b.tap(lane(3), TimeUs(30_000 * MS + k * 10 * MS));
    }
    let mut chart = b.build().unwrap();
    chart.meta.judgment_headers = vec![common::rank(3)];
    chart.meta.judgment_headers.extend(total.map(common::total));
    chart
}

fn from_values(
    preset: &RulePreset,
    chart: &Chart,
    set: &[(usize, i64)],
    mut events: Vec<PhysicalInputEvent>,
) -> Evaluation {
    events.sort_by_key(|e| e.received);
    let mut initial: Vec<GaugeValue> = preset.gauges.iter().map(|g| g.start).collect();
    for &(g, v) in set {
        initial[g] = GaugeValue(v);
    }
    let input = EvalInput {
        ln_mode: bms_model::LnMode::Ln,
        events,
        device: device(&[0]),
        start: InputStart::default(),
        finalized: None,
        section: Some(Section {
            start: TimeUs(10_000 * MS),
            end: TimeUs(20_000 * MS),
            lead_in: TimeUs(2_000 * MS),
            initial_gauges: initial,
        }),
    };
    let e = evaluate(chart, &input, preset).unwrap();
    assert!(e.completed);
    e
}

fn tap_at(at: i64) -> Vec<PhysicalInputEvent> {
    vec![press(at, 0, 1), release(at + 10, 0, 1)]
}

fn hold_mine() -> Vec<PhysicalInputEvent> {
    vec![
        press(TARGET - 100 * MS, 0, 2),
        release(TARGET + 100 * MS, 0, 2),
    ]
}

fn gauge(e: &Evaluation, g: usize) -> i64 {
    e.gauges[g].value.0
}

fn judged(e: &Evaluation) -> Vec<Judgment> {
    common::judgments(&e.events)
        .into_iter()
        .map(|j| j.2)
        .collect()
}

#[test]
fn lr2_default_total_matches_the_source() {
    let preset = preset();
    for (n, increase) in [
        (1, 98 * PCT),
        (399, 56_100),
        (400, 56_000),
        (401, 55_940),
        (599, 48_026),
        (600, 48_000),
        (601, 47_946),
        (1_000, 35_200),
    ] {
        let e = from_values(
            &preset,
            &one_target(n, None, None),
            &[(NORMAL, 2 * PCT)],
            tap_at(TARGET),
        );
        assert_eq!(judged(&e), [Perfect]);
        assert_eq!(gauge(&e, NORMAL) - 2 * PCT, increase, "{n} notes");
    }
    let e = from_values(
        &preset,
        &one_target(1_000, Some(300_000), None),
        &[(NORMAL, 2 * PCT)],
        tap_at(TARGET),
    );
    assert_eq!(gauge(&e, NORMAL), 2 * PCT + 30_000);
    let mines = ChartBuilder::new(BPM)
        .mine(lane(2), TimeUs(TARGET), 1)
        .build()
        .unwrap();
    let dev = device(&[0]);
    assert_eq!(
        Evaluator::new(
            &mines,
            &preset,
            bms_model::LnMode::Ln,
            &dev,
            &InputStart::default(),
            None,
            0
        )
        .map(|_| ()),
        Err(EvalError::NoJudgeableNotes)
    );
}

#[test]
fn lr2_damage_correction_matches_the_source() {
    let preset = preset();
    let bad = |n, total| {
        let e = from_values(
            &preset,
            &one_target(n, Some(total), None),
            &[],
            tap_at(BAD_AT),
        );
        assert_eq!(judged(&e), [Bad]);
        gauge(&e, EX_HARD)
    };
    for (n, total, after) in [
        (1_000, 240_000, 88 * PCT),
        (1_000, 239_999, 8_666_666),
        (1_000, 112_000, 40 * PCT),
        (1_000, 111_999, 0),
        (20, 300_000, 0),
        (60, 300_000, 40 * PCT),
        (125, 300_000, 52 * PCT),
        (250, 300_000, 64 * PCT),
        (400, 300_000, 7_120_000),
        (500, 300_000, 76 * PCT),
        (999, 300_000, 8_797_600),
        (400, 224_000, 7_120_000),
        (999, 224_000, 8_666_666),
    ] {
        assert_eq!(bad(n, total), after, "{n} notes, #TOTAL {total}");
    }
    let chart = one_target(20, Some(300_000), None);
    let e = from_values(&preset, &chart, &[], tap_at(TARGET - 400 * MS));
    let first = |g: usize| e.gauges[g].history[0].value.0;
    assert_eq!([first(EX_HARD), first(HAZARD)], [80 * PCT, 90 * PCT]);
    let e = from_values(&preset, &chart, &[(EX_HARD, 50 * PCT)], tap_at(TARGET));
    assert_eq!(gauge(&e, EX_HARD), 50 * PCT + 10_000);
}

#[test]
fn survival_below_two_percent_fails_including_mines() {
    let preset = preset();
    let chart = one_target(1_000, Some(240_000), None);
    let e = from_values(&preset, &chart, &[(EX_HARD, 14 * PCT)], tap_at(BAD_AT));
    assert_eq!(gauge(&e, EX_HARD), 2 * PCT);
    assert_eq!(e.gauges[EX_HARD].failed_at, None);
    assert!(e.gauges[EX_HARD].cleared);
    let e = from_values(&preset, &chart, &[(EX_HARD, 1_399_999)], tap_at(BAD_AT));
    assert_eq!(gauge(&e, EX_HARD), 0);
    assert_eq!(e.gauges[EX_HARD].reference.0, 199_999);
    assert_eq!(e.gauges[EX_HARD].failed_at, Some(TimeUs(BAD_AT)));
    assert!(!e.gauges[EX_HARD].cleared);
    let e = from_values(&preset, &chart, &[(HARD, 560_000)], tap_at(BAD_AT));
    assert_eq!(gauge(&e, HARD), 2 * PCT);
    let e = from_values(&preset, &chart, &[(HARD, 559_999)], tap_at(BAD_AT));
    assert_eq!(e.gauges[HARD].failed_at, Some(TimeUs(BAD_AT)));
    let chart = one_target(1_000, Some(240_000), Some(10));
    let mut events = hold_mine();
    events.extend(tap_at(TARGET + 10 * MS));
    let set = [(HARD, 12 * PCT), (EX_HARD, 1_199_999), (HAZARD, 12 * PCT)];
    let e = from_values(&preset, &chart, &set, events);
    let at_mine: Vec<(i64, Option<TimeUs>)> = [HARD, EX_HARD, HAZARD]
        .map(|g| (e.gauges[g].history[0].value.0, e.gauges[g].failed_at))
        .to_vec();
    assert_eq!(
        at_mine,
        [(2 * PCT, None), (0, Some(TimeUs(TARGET))), (2 * PCT, None)]
    );
}

#[test]
fn mine_damage_skips_judgment_modifiers() {
    let preset = preset();
    let chart = one_target(20, Some(300_000), Some(5));
    let mut events = hold_mine();
    events.extend(tap_at(TARGET + 10 * MS));
    let e = from_values(&preset, &chart, &[(HARD, 30 * PCT)], events.clone());
    let at_mine = |e: &Evaluation, g: usize| e.gauges[g].history[0].value.0;
    assert_eq!(at_mine(&e, HARD), 25 * PCT);
    assert_eq!(at_mine(&e, EX_HARD), 95 * PCT);
    let e = from_values(&preset, &chart, &[(HARD, 30 * PCT)], tap_at(BAD_AT));
    assert_eq!(gauge(&e, HARD), 0);
    assert_eq!(e.gauges[HARD].reference.0, 0);
    let e = from_values(&preset, &chart, &[(HARD, 650_000)], events.clone());
    assert_eq!(e.gauges[HARD].failed_at, Some(TimeUs(TARGET)));
    assert_eq!(e.gauges[HARD].history[0].reference.0, 150_000);
    let lethal = one_target(20, Some(300_000), Some(200));
    let e = from_values(&preset, &lethal, &[], events);
    assert_eq!(e.gauges[EX_HARD].history[0].reference.0, 0);
    assert_eq!(e.gauges[EX_HARD].failed_at, Some(TimeUs(TARGET)));
    let style = rules::beatoraja_style();
    let chart = one_target(20, None, Some(10));
    let mut events = hold_mine();
    events.extend(tap_at(TARGET + 10 * MS));
    let e = from_values(&style, &chart, &[(HARD, 15 * PCT)], events);
    assert_eq!(e.gauges[HARD].history[0].value.0, 5 * PCT);
}

#[test]
fn gauge_effect_order_is_fixed() {
    let preset = preset();
    let chart = one_target(1_000, Some(224_000), None);
    let poor = |before: i64| {
        let e = from_values(&preset, &chart, &[(HARD, before)], Vec::new());
        assert_eq!(judged(&e), [Poor]);
        let g = &e.gauges[HARD];
        (g.value.0, g.reference.0, g.failed_at.is_some())
    };
    assert_eq!(poor(3_200_000), (2_088_888, 2_088_888, false));
    assert_eq!(poor(3_199_999), (2_533_332, 2_533_332, false));
    assert_eq!(poor(800_000), (0, 133_333, true));
    assert_eq!(poor(250_000), (0, 0, true));
    let e = from_values(&preset, &chart, &[(HARD, 3_199_999)], tap_at(TARGET));
    assert_eq!(gauge(&e, HARD), 3_209_999);
}

#[test]
fn a_practiced_section_reads_the_whole_charts_note_count() {
    let preset = preset();
    let chart = one_target(1_000, None, None);
    let e = from_values(&preset, &chart, &[(NORMAL, 2 * PCT)], tap_at(TARGET));
    assert_eq!(gauge(&e, NORMAL), 2 * PCT + 35_200);
    let e = from_values(&preset, &chart, &[], tap_at(BAD_AT));
    assert_eq!(gauge(&e, EX_HARD), 88 * PCT);
    assert_eq!(gauge(&e, HARD), 94 * PCT);
    let alone = one_target(1, None, None);
    let e = from_values(&preset, &alone, &[(NORMAL, 2 * PCT)], tap_at(TARGET));
    assert_eq!(gauge(&e, NORMAL), 100 * PCT);
    let e = from_values(&preset, &alone, &[], tap_at(BAD_AT));
    assert_eq!(gauge(&e, EX_HARD), 0);
}

fn chart(build: impl FnOnce(ChartBuilder) -> ChartBuilder) -> Chart {
    let mut chart = build(ChartBuilder::new(BPM)).build().unwrap();
    chart.meta.judgment_headers = vec![common::rank(3)];
    chart
}

fn play_with(chart: &Chart, preset: &RulePreset, events: Vec<PhysicalInputEvent>) -> Evaluation {
    let input = EvalInput {
        ln_mode: bms_model::LnMode::Ln,
        events,
        device: device(&[0]),
        start: InputStart::default(),
        finalized: None,
        section: None,
    };
    let e = evaluate(chart, &input, preset).unwrap();
    assert!(e.completed);
    e
}

fn hold_at(at: i64, hold: i64) -> Vec<PhysicalInputEvent> {
    vec![press(at, 0, 1), release(at + hold, 0, 1)]
}

fn judged_at(e: &Evaluation) -> Vec<(i64, usize, rules::Judgment, Option<i64>)> {
    let times = e.events.iter().filter_map(|ev| match ev.kind {
        JudgeEventKind::Judged { .. } => Some(ev.time.0),
        _ => None,
    });
    times
        .zip(common::judgments(&e.events))
        .map(|(t, (_, note, j, d))| (t, note, j, d))
        .collect()
}

#[test]
fn late_bad_ln_head_is_taken_like_a_tap() {
    let alone = |head: bool| {
        chart(|b| {
            if head {
                b.long(lane(1), TimeUs(T), TimeUs(T + 500 * MS))
            } else {
                b.tap(lane(1), TimeUs(T))
            }
        })
    };
    for assignment in [Assignment::ComboPriority, Assignment::NearestTiesEarlier] {
        let mut p = preset();
        p.assignment = assignment;
        for late in [150 * MS, MISSED] {
            let at = T + late;
            for head in [true, false] {
                let e = play_with(&alone(head), &p, hold_at(at, 10));
                assert_eq!(
                    judged_at(&e),
                    [(at, 0, Bad, Some(late))],
                    "{assignment:?}, {late}, head {head}"
                );
                assert_eq!(empty_poors(&e.events), 0);
            }
        }
    }
    let later_tap = |head: bool| {
        chart(|b| {
            let b = if head {
                b.long(lane(1), TimeUs(T), TimeUs(T + 50 * MS))
            } else {
                b.tap(lane(1), TimeUs(T))
            };
            b.tap(lane(1), TimeUs(T + 300 * MS))
        })
    };
    let earlier_tap = |head: bool| {
        chart(|b| {
            let b = b.tap(lane(1), TimeUs(T));
            if head {
                b.long(lane(1), TimeUs(T + 30 * MS), TimeUs(T + 80 * MS))
            } else {
                b.tap(lane(1), TimeUs(T + 30 * MS))
            }
        })
    };
    for head in [true, false] {
        let at = T + 160 * MS;
        let e = play_with(&later_tap(head), &preset(), hold_at(at, 10));
        assert_eq!(
            judged_at(&e),
            [
                (at, 0, Bad, Some(160 * MS)),
                (T + 300 * MS + MISSED, 1, Poor, None)
            ],
            "head {head}"
        );
        let at = T + 190 * MS;
        let e = play_with(&earlier_tap(head), &preset(), hold_at(at, 10));
        assert_eq!(
            judged_at(&e),
            [(at, 0, Poor, None), (at, 1, Bad, Some(160 * MS))],
            "head {head}"
        );
    }
}

#[test]
fn unpressed_ln_head_is_poor_at_the_late_bad_edge() {
    let two_lanes = chart(|b| {
        b.long(lane(1), TimeUs(T), TimeUs(T + 50 * MS))
            .tap(lane(2), TimeUs(T + 150 * MS))
    });
    let at = T + 150 * MS;
    let e = play_with(
        &two_lanes,
        &preset(),
        vec![press(at, 0, 2), release(at + 10, 0, 2)],
    );
    let order: Vec<_> = e
        .events
        .iter()
        .filter_map(|ev| match ev.kind {
            JudgeEventKind::Judged { lane, judgment, .. } => {
                Some((ev.time.0, lane.index(), judgment))
            }
            _ => None,
        })
        .collect();
    assert_eq!(order, [(at, 2, Perfect), (T + MISSED, 1, Poor)]);
    let alone = chart(|b| b.long(lane(1), TimeUs(T), TimeUs(T + 500 * MS)));
    let e = play_with(&alone, &preset(), hold_at(T + MISSED + 1, 10));
    assert_eq!(judged_at(&e), [(T + MISSED, 0, Poor, None)]);
    assert_eq!(empty_poors(&e.events), 0);
}

#[test]
fn bad_ln_head_is_scored_at_the_press() {
    let chart = chart(|b| b.long(lane(1), TimeUs(T), TimeUs(T + 500 * MS)));
    let at = T - 150 * MS;
    let e = play_with(&chart, &preset(), hold_at(at, 600 * MS));
    assert_eq!(judged_at(&e), [(at, 0, Bad, Some(-150 * MS))]);
    let ended: Vec<_> = e
        .events
        .iter()
        .filter(|ev| matches!(ev.kind, JudgeEventKind::LnHoldEnded { .. }))
        .map(|ev| ev.time.0)
        .collect();
    assert_eq!(ended, [at + 600 * MS], "released 50 ms before the end");
}

fn ranked(rank: Option<JudgmentHeader>, build: impl FnOnce(ChartBuilder) -> ChartBuilder) -> Chart {
    let mut chart = build(ChartBuilder::new(BPM)).build().unwrap();
    chart.meta.judgment_headers = rank.into_iter().collect();
    chart
}

fn judge_tap(rank: Option<JudgmentHeader>, d: i64) -> Option<Judgment> {
    let chart = ranked(rank, |b| b.tap(lane(1), TimeUs(T)));
    let e = play_with(&chart, &preset(), hold_at(T + d, 10));
    judged_at(&e)
        .into_iter()
        .find(|j| j.0 == T + d)
        .map(|j| j.2)
}

fn judge_release(rank: Option<JudgmentHeader>, head: i64, before_end: i64) -> Vec<Judgment> {
    let end = T + 1_000 * MS;
    let chart = ranked(rank, |b| b.long(lane(1), TimeUs(T), TimeUs(end)));
    let events = vec![press(T + head, 0, 1), release(end - before_end, 0, 1)];
    judged(&play_with(&chart, &preset(), events))
}

fn prepared(rank: Option<JudgmentHeader>) -> [rules::LaneTable; 2] {
    let chart = ranked(rank, |b| b.tap(lane(1), TimeUs(T)));
    let preset = preset();
    let dev = device(&[0]);
    let ev = Evaluator::new(
        &chart,
        &preset,
        bms_model::LnMode::Ln,
        &dev,
        &InputStart::default(),
        None,
        0,
    )
    .unwrap();
    [*ev.table(lane(1)), *ev.table(Lane::SCRATCH)]
}

fn assert_windows(rank: Option<JudgmentHeader>, [pg, gr, gd]: [i64; 3]) {
    let at = |d| judge_tap(rank, d);
    let msg = format!("{rank:?}");
    for side in [-1, 1] {
        assert_eq!(at(side * pg), Some(Perfect), "{msg}");
        assert_eq!(at(side * (pg + 1)), Some(Great), "{msg}");
        assert_eq!(at(side * gr), Some(Great), "{msg}");
        assert_eq!(at(side * (gr + 1)), Some(Good), "{msg}");
        assert_eq!(at(side * gd), Some(Good), "{msg}");
        assert_eq!(at(side * (gd + 1)), Some(Bad), "{msg}");
        assert_eq!(at(side * 200 * MS), Some(Bad), "{msg}");
    }
    assert_eq!(at(-200 * MS - 1), None, "{msg}");
    assert_eq!(judge_release(rank, 0, gd), [Perfect], "{msg}");
    assert_eq!(judge_release(rank, 0, gd + 1), [Bad], "{msg}");
}

#[test]
fn windows_at_rank_3_match_the_source() {
    assert_windows(Some(common::rank(3)), [21 * MS, 60 * MS, 120 * MS]);
    for table in prepared(Some(common::rank(3))) {
        assert_eq!(table, preset().tables.keys);
    }
}

#[test]
fn windows_interpolate_like_the_source() {
    let defex = |n| Some(common::defexrank(n));
    for (rank, edges) in [
        (Some(common::rank(0)), [8 * MS, 24 * MS, 40 * MS]),
        (Some(common::rank(1)), [15 * MS, 30 * MS, 60 * MS]),
        (Some(common::rank(2)), [18 * MS, 40 * MS, 100 * MS]),
        (Some(common::rank(4)), [18 * MS, 40 * MS, 100 * MS]),
        (None, [18 * MS, 40 * MS, 100 * MS]),
        (defex(100), [18 * MS, 40 * MS, 100 * MS]),
        (defex(50), [11_500, 27 * MS, 50 * MS]),
        (defex(80), [16_200, 34 * MS, 76 * MS]),
    ] {
        assert_windows(rank, edges);
    }
}

#[test]
fn defexrank_interpolates_at_its_exact_percentage() {
    assert_windows(Some(common::defexrank(1)), [240, 720, 1_200]);
    assert_windows(Some(common::defexrank(133)), [20_970, 59_800, 119_800]);
}

#[test]
fn scaled_windows_clamp_to_the_next_wider() {
    let edges = |rank| {
        prepared(rank).map(|t| {
            let w = t.windows;
            let l = t.ln_end;
            (
                [w.perfect, w.great, w.good, w.bad].map(|w| (w.early.0, w.late.0)),
                [l.perfect, l.great, l.good].map(|w| (w.early.0, w.late.0)),
            )
        })
    };
    let clamped = |pg: i64, gr: i64| {
        (
            [
                (pg, pg),
                (gr, gr),
                (200 * MS, 200 * MS),
                (200 * MS, 200 * MS),
            ],
            [(200 * MS, 200 * MS); 3],
        )
    };
    let at_300 = Some(common::defexrank(400));
    assert_eq!(edges(at_300), [clamped(63 * MS, 180 * MS); 2]);
    let at_450 = Some(common::defexrank(600));
    assert_eq!(edges(at_450), [clamped(94_500, 200 * MS); 2]);
    let at = |d| judge_tap(at_300, d);
    assert_eq!(at(-63 * MS), Some(Perfect));
    assert_eq!(at(180 * MS), Some(Great));
    assert_eq!(at(180 * MS + 1), Some(Good));
    assert_eq!(at(-200 * MS), Some(Good));
    assert_eq!(at(-200 * MS - 1), None);
    assert_eq!(judge_release(at_300, 0, 200 * MS), [Perfect]);
    assert_eq!(judge_release(at_300, 0, 200 * MS + 1), [Bad]);
}

#[test]
fn release_within_good_width_keeps_head() {
    let rank = Some(common::rank(3));
    for (head, judgment) in [(0, Perfect), (30 * MS, Great), (-100 * MS, Good)] {
        for before_end in [1, 60 * MS, 120 * MS] {
            assert_eq!(
                judge_release(rank, head, before_end),
                [judgment],
                "head at {head}, released {before_end} before the end"
            );
        }
    }
}

#[test]
fn earlier_release_is_bad() {
    let rank = Some(common::rank(3));
    for head in [0, 30 * MS, -100 * MS] {
        for before_end in [120 * MS + 1, 150 * MS, 200 * MS + 1, 900 * MS] {
            assert_eq!(
                judge_release(rank, head, before_end),
                [Bad],
                "head at {head}, released {before_end} before the end"
            );
        }
    }
}

fn empty_poors_of(rank: Option<JudgmentHeader>, taps: &[i64], at: &[i64]) -> usize {
    let chart = ranked(rank, |mut b| {
        for &t in taps {
            b = b.tap(lane(1), TimeUs(t));
        }
        b
    });
    let events = at.iter().flat_map(|&a| hold_at(a, 10)).collect();
    empty_poors(&play_with(&chart, &preset(), events).events)
}

#[test]
fn empty_poor_ranges_match_the_source() {
    for rank in [Some(common::rank(3)), Some(common::rank(0))] {
        let unjudged = |at: i64| empty_poors_of(rank, &[T], &[at]);
        assert_eq!(unjudged(T - 200 * MS), 0);
        assert_eq!(unjudged(T - 200 * MS - 1), 1);
        assert_eq!(unjudged(T - 999 * MS), 1);
        assert_eq!(unjudged(T - 1_000 * MS), 1);
        assert_eq!(unjudged(T - 1_000 * MS - 1), 0);
        let judged = |at: i64| empty_poors_of(rank, &[T], &[T - 100 * MS, at]);
        assert_eq!(judged(T - 50 * MS), 1);
        assert_eq!(judged(T), 1);
        assert_eq!(judged(T + 1), 0);
        assert_eq!(judged(T + 150 * MS), 0);
        assert_eq!(empty_poors_of(rank, &[T], &[T + 300 * MS]), 0);
    }
}

#[test]
fn empty_poor_keeps_the_combo_adds_bp_and_takes_its_gauge_damage() {
    let chart = chart(|b| {
        b.tap(lane(1), TimeUs(T))
            .tap(lane(1), TimeUs(T + 1_000 * MS))
    });
    let events = [T, T + 600 * MS, T + 1_000 * MS]
        .into_iter()
        .flat_map(|at| hold_at(at, 10))
        .collect();
    let e = play_with(&chart, &preset(), events);
    let t = &e.tally;
    assert_eq!((t.empty_poor, t.bp, t.counts.poor), (1, 1, 0));
    assert_eq!((t.combo, t.max_combo), (2, 2));
    let second = |g: usize| e.gauges[g].history[1].value.0;
    assert_eq!(
        [NORMAL, HARD, EX_HARD, HAZARD].map(second),
        [98 * PCT, 80 * PCT, 80 * PCT, 90 * PCT]
    );
    let chart = one_target(1_000, Some(240_000), None);
    let mut events = tap_at(TARGET - 400 * MS);
    events.extend(tap_at(TARGET));
    for (before, after) in [(32 * PCT, 30 * PCT), (3_199_999, 3_079_999)] {
        let e = from_values(&preset(), &chart, &[(HARD, before)], events.clone());
        assert_eq!(e.tally.empty_poor, 1);
        assert_eq!(e.gauges[HARD].history[0].value.0, after, "from {before}");
    }
}

#[test]
fn scratch_uses_the_key_windows() {
    let taps = chart(|b| b.tap(Lane::SCRATCH, TimeUs(T)).tap(lane(1), TimeUs(T)));
    for (d, judgment) in [
        (-21 * MS, Perfect),
        (-25 * MS, Great),
        (60 * MS, Great),
        (120 * MS, Good),
        (120 * MS + 1, Bad),
        (-200 * MS, Bad),
    ] {
        let e = play_with(&taps, &preset(), both_at(T + d));
        assert_eq!(judged_on(&e, 0), [judgment], "{d}");
        assert_eq!(judged_on(&e, 1), [judgment], "{d}");
    }
    let style = rules::beatoraja_style();
    let e = play_with(&taps, &style, both_at(T - 25 * MS));
    assert_eq!(judged_on(&e, 0), [Perfect]);
    let end = T + 1_000 * MS;
    let long = chart(|b| b.long(Lane::SCRATCH, TimeUs(T), TimeUs(end)));
    for (before_end, judgment) in [(120 * MS, Perfect), (120 * MS + 1, Bad)] {
        let events = vec![press(T, 0, 0), release(end - before_end, 0, 0)];
        let e = play_with(&long, &preset(), events);
        assert_eq!(judged_on(&e, 0), [judgment], "{before_end}");
    }
    let tap = chart(|b| b.tap(Lane::SCRATCH, TimeUs(T)));
    for (presses, empty) in [
        (vec![T - 1_000 * MS], 1),
        (vec![T - 1_000 * MS - 1], 0),
        (vec![T, T + 100 * MS], 0),
    ] {
        let events = presses
            .iter()
            .flat_map(|&at| [press(at, 0, 0), release(at + 10, 0, 0)])
            .collect();
        let e = play_with(&tap, &preset(), events);
        assert_eq!(empty_poors(&e.events), empty, "{presses:?}");
    }
}

#[test]
fn one_press_judges_one_note() {
    let mixed = chart(|b| {
        b.tap(lane(1), TimeUs(T))
            .long(lane(1), TimeUs(T + 50 * MS), TimeUs(T + 100 * MS))
            .tap(lane(1), TimeUs(T + 160 * MS))
    });
    let at = T + 190 * MS;
    let e = play_with(&mixed, &preset(), hold_at(at, 10));
    assert_eq!(
        judged_at(&e),
        [
            (at, 0, Poor, None),
            (at, 1, Poor, None),
            (at, 2, Great, Some(30 * MS))
        ]
    );
    let chart = chart(|b| b.tap(lane(1), TimeUs(T)).tap(lane(1), TimeUs(T + 160 * MS)));
    let mut events = hold_at(T + 130 * MS, 10);
    events.extend(hold_at(T + 190 * MS, 10));
    let e = play_with(&chart, &preset(), events);
    assert_eq!(
        judged_at(&e),
        [
            (T + 130 * MS, 0, Poor, None),
            (T + 130 * MS, 1, Great, Some(-30 * MS))
        ]
    );
    assert_eq!(empty_poors(&e.events), 0);
}

#[test]
fn missed_head_leaves_an_empty_poor_to_a_later_note() {
    let chart = chart(|b| {
        b.long(lane(1), TimeUs(T), TimeUs(T + 50 * MS))
            .tap(lane(1), TimeUs(T + 900 * MS))
    });
    let at = T + 160 * MS;
    let e = play_with(&chart, &preset(), hold_at(at, 10));
    assert_eq!(empty_poors(&e.events), 0);
    assert_eq!(
        judged_at(&e),
        [
            (at, 0, Bad, Some(160 * MS)),
            (T + 900 * MS + MISSED, 1, Poor, None)
        ]
    );
    let e = play_with(&chart, &preset(), hold_at(T + 200 * MS, 10));
    assert_eq!(empty_poors(&e.events), 0, "the edge itself takes the head");
    let e = play_with(&chart, &preset(), hold_at(T + 200 * MS + 1, 10));
    assert_eq!(empty_poors(&e.events), 1);
    assert_eq!(
        judged_at(&e),
        [
            (T + MISSED, 0, Poor, None),
            (T + 900 * MS + MISSED, 1, Poor, None)
        ]
    );
    assert_eq!((e.tally.empty_poor, e.tally.bp), (1, 3));
}

#[test]
fn a_judged_note_ahead_makes_an_empty_poor() {
    let chart = chart(|b| b.tap(lane(1), TimeUs(T)));
    let mut events = hold_at(T - 170 * MS, 10);
    events.extend(hold_at(T - 100 * MS, 10));
    let e = play_with(&chart, &preset(), events);
    assert_eq!(judged_at(&e), [(T - 170 * MS, 0, Bad, Some(-170 * MS))]);
    assert_eq!(empty_poors(&e.events), 1);
}

#[test]
fn ln_timing_is_the_heads() {
    let end = T + 1_000 * MS;
    let chart = chart(|b| b.long(lane(1), TimeUs(T), TimeUs(end)));
    let events = vec![press(T + 30 * MS, 0, 1), release(end - 100 * MS, 0, 1)];
    let e = play_with(&chart, &preset(), events);
    let judged: Vec<_> = e
        .events
        .iter()
        .filter_map(|ev| match ev.kind {
            JudgeEventKind::Judged {
                judgment,
                deviation,
                release,
                ..
            } => Some((judgment, deviation, release)),
            _ => None,
        })
        .collect();
    assert_eq!(
        judged,
        [(Great, Some(TimeUs(30 * MS)), Some(TimeUs(-100 * MS)))]
    );
}

#[test]
fn an_empty_poor_plays_the_note_it_is_against() {
    let mut chart = chart(|b| {
        b.sound("a.wav")
            .sound("b.wav")
            .long(lane(1), TimeUs(T), TimeUs(T + 50 * MS))
            .tap(lane(1), TimeUs(T + 900 * MS))
    });
    for (k, note) in chart.lanes[1].iter_mut().enumerate() {
        note.sound = Some(bms_model::SoundId(u16::try_from(k).unwrap()));
    }
    let at = T + 300 * MS;
    let e = play_with(&chart, &preset(), hold_at(at, 10));
    assert_eq!(empty_poors(&e.events), 1);
    let played: Vec<_> = e
        .events
        .iter()
        .filter_map(|ev| match ev.kind {
            JudgeEventKind::PlaySound { sound, .. } => Some((ev.time.0, sound.0)),
            _ => None,
        })
        .collect();
    assert_eq!(played, [(at, 1)]);
}
