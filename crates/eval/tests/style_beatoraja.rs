mod common;

use bms_model::{Chart, ChartBuilder, JudgmentHeader, Lane, TimeUs};
use common::{MS, both_at, device, empty_poors, judged_on, judgments, lane, press, release};
use eval::{
    EvalError, EvalInput, Evaluation, Evaluator, InputStart, JudgeEventKind, PhysicalInputEvent,
    Section, evaluate,
};
use rules::Judgment::{self, Bad, Good, Great, Perfect, Poor};
use rules::{GaugeValue, JudgeWindows, LaneClass, LnEndWindows, RuleError, Side, Window};

const BPM: i64 = 150_000;
const T: i64 = 1_000 * MS;
const PCT: i64 = 100_000;
const MISSED: i64 = 280 * MS;

const ASSIST_EASY: usize = 0;
const EASY: usize = 1;
const NORMAL: usize = 2;
const HARD: usize = 3;
const EX_HARD: usize = 4;
const HAZARD: usize = 5;

fn with_rank(mut chart: Chart, rank: Option<JudgmentHeader>) -> Chart {
    chart.meta.judgment_headers = rank.into_iter().collect();
    chart
}

fn taps(times: &[i64]) -> Chart {
    taps_ranked(times, Some(common::rank(3)))
}

fn taps_ranked(times: &[i64], rank: Option<JudgmentHeader>) -> Chart {
    let mut b = ChartBuilder::new(BPM);
    for &t in times {
        b = b.tap(lane(1), TimeUs(t));
    }
    with_rank(b.build().unwrap(), rank)
}

fn long(length: i64, rank: Option<JudgmentHeader>) -> Chart {
    let chart = ChartBuilder::new(BPM)
        .long(lane(1), TimeUs(T), TimeUs(T + length))
        .build()
        .unwrap();
    with_rank(chart, rank)
}

fn play(chart: &Chart, events: Vec<PhysicalInputEvent>) -> Evaluation {
    let input = EvalInput {
        ln_mode: bms_model::LnMode::Ln,
        events,
        device: device(&[0]),
        start: InputStart::default(),
        finalized: None,
        section: None,
    };
    let e = evaluate(chart, &input, &rules::beatoraja_style()).unwrap();
    assert!(e.completed);
    e
}

fn tap_at(at: i64) -> Vec<PhysicalInputEvent> {
    vec![press(at, 0, 1), release(at + 10, 0, 1)]
}

fn taps_at(at: &[i64]) -> Vec<PhysicalInputEvent> {
    at.iter().flat_map(|&t| tap_at(t)).collect()
}

fn judge_tap(chart: &Chart, d: i64) -> Option<Judgment> {
    let e = play(chart, tap_at(T + d));
    judgments(&e.events)
        .into_iter()
        .find(|j| j.3.is_some())
        .map(|j| j.2)
}

fn judged_at(e: &Evaluation) -> Vec<(i64, Judgment)> {
    e.events
        .iter()
        .filter_map(|ev| match ev.kind {
            JudgeEventKind::Judged { judgment, .. } => Some((ev.time.0, judgment)),
            _ => None,
        })
        .collect()
}

fn gauge(e: &Evaluation, g: usize) -> i64 {
    e.gauges[g].value.0
}

#[test]
fn perfect_is_20_ms_each_side() {
    let chart = taps(&[T]);
    for (d, j) in [
        (-20 * MS, Perfect),
        (20 * MS, Perfect),
        (-20 * MS - 1, Great),
        (20 * MS + 1, Great),
    ] {
        assert_eq!(judge_tap(&chart, d), Some(j), "at {d}");
    }
}

#[test]
fn great_is_60_ms_each_side() {
    let chart = taps(&[T]);
    for (d, j) in [
        (-60 * MS, Great),
        (60 * MS, Great),
        (-60 * MS - 1, Good),
        (60 * MS + 1, Good),
    ] {
        assert_eq!(judge_tap(&chart, d), Some(j), "at {d}");
    }
}

#[test]
fn good_is_150_ms_each_side() {
    let chart = taps(&[T]);
    for (d, j) in [
        (-150 * MS, Good),
        (150 * MS, Good),
        (-150 * MS - 1, Bad),
        (150 * MS + 1, Bad),
    ] {
        assert_eq!(judge_tap(&chart, d), Some(j), "at {d}");
    }
}

#[test]
fn bad_is_220_ms_early_and_280_ms_late() {
    let chart = taps(&[T]);
    assert_eq!(judge_tap(&chart, -220 * MS), Some(Bad));
    assert_eq!(judge_tap(&chart, 280 * MS), Some(Bad));
    assert_eq!(judge_tap(&chart, 280 * MS + 1), None);
}

#[test]
fn a_press_past_the_early_bad_edge_is_an_empty_poor() {
    let chart = taps(&[T]);
    let e = play(&chart, tap_at(T - 220 * MS - 1));
    assert_eq!(empty_poors(&e.events), 1);
    assert_eq!(judged_at(&e), vec![(T + MISSED, Poor)]);
}

#[test]
fn an_unpressed_note_is_a_poor_at_its_late_bad_edge() {
    let chart = taps(&[T]);
    let missed = play(&chart, Vec::new());
    assert_eq!(judged_at(&missed), vec![(T + MISSED, Poor)]);
    let on_edge = play(&chart, tap_at(T + 280 * MS));
    assert_eq!(judged_at(&on_edge), vec![(T + 280 * MS, Bad)]);
    let after = play(&chart, tap_at(T + 280 * MS + 1));
    assert_eq!(judged_at(&after), vec![(T + MISSED, Poor)]);
    assert_eq!(empty_poors(&after.events), 0);
}

#[test]
fn rank_2_scales_every_window_to_75_percent() {
    let chart = taps_ranked(&[T], Some(common::rank(2)));
    for (d, j) in [
        (15 * MS, Perfect),
        (15 * MS + 1, Great),
        (45 * MS, Great),
        (45 * MS + 1, Good),
        (-112_500, Good),
        (-112_501, Bad),
        (-165 * MS, Bad),
        (210 * MS, Bad),
    ] {
        assert_eq!(judge_tap(&chart, d), Some(j), "at {d}");
    }
    assert_eq!(
        judged_at(&play(&chart, Vec::new())),
        vec![(T + 210 * MS, Poor)]
    );
}

#[test]
fn absent_and_unknown_ranks_scale_to_75_percent() {
    for rank in [None, Some(common::rank(7)), Some(common::rank(-1))] {
        let chart = taps_ranked(&[T], rank);
        assert_eq!(judge_tap(&chart, 15 * MS), Some(Perfect), "{rank:?}");
        assert_eq!(judge_tap(&chart, 15 * MS + 1), Some(Great), "{rank:?}");
    }
}

#[test]
fn a_decimal_defexrank_counts_over_a_rank() {
    let defex = common::defexrank_decimal(120_500);
    for headers in [vec![common::rank(3), defex], vec![defex, common::rank(3)]] {
        let mut chart = taps_ranked(&[T], None);
        chart.meta.judgment_headers.clone_from(&headers);
        assert_eq!(judge_tap(&chart, 18_075), Some(Perfect), "{headers:?}");
        assert_eq!(judge_tap(&chart, 18_076), Some(Great), "{headers:?}");
    }
}

#[test]
fn ranks_0_and_1_scale_to_25_and_50_percent() {
    let very_hard = taps_ranked(&[T], Some(common::rank(0)));
    assert_eq!(judge_tap(&very_hard, 5 * MS), Some(Perfect));
    assert_eq!(judge_tap(&very_hard, 5 * MS + 1), Some(Great));
    assert_eq!(judge_tap(&very_hard, 70 * MS), Some(Bad));
    let hard = taps_ranked(&[T], Some(common::rank(1)));
    assert_eq!(judge_tap(&hard, -10 * MS), Some(Perfect));
    assert_eq!(judge_tap(&hard, -30 * MS - 1), Some(Good));
}

#[test]
fn empty_poor_distances_do_not_scale() {
    let chart = taps_ranked(&[T], Some(common::rank(0)));
    let e = play(&chart, tap_at(T - 500 * MS + 1));
    assert_eq!(empty_poors(&e.events), 1);
}

#[test]
fn empty_poor_reaches_500_ms_before_a_note() {
    let chart = taps(&[T]);
    assert_eq!(empty_poors(&play(&chart, tap_at(T - 500 * MS)).events), 1);
    assert_eq!(
        empty_poors(&play(&chart, tap_at(T - 500 * MS - 1)).events),
        0
    );
}

#[test]
fn empty_poor_reaches_150_ms_after_a_judged_note() {
    let chart = taps(&[T]);
    let at = |after: i64| empty_poors(&play(&chart, taps_at(&[T, T + after])).events);
    assert_eq!(at(150 * MS), 1);
    assert_eq!(at(150 * MS + 1), 0);
}

#[test]
fn empty_poor_keeps_the_combo_adds_bp_and_costs_two_percent() {
    let chart = taps(&[T, T + 1_000 * MS]);
    let e = play(&chart, taps_at(&[T, T + 600 * MS, T + 1_000 * MS]));
    let t = &e.tally;
    assert_eq!((t.empty_poor, t.bp, t.counts.poor), (1, 1, 0));
    assert_eq!((t.combo, t.max_combo), (2, 2));
    let history: Vec<i64> = e.gauges[NORMAL].history.iter().map(|p| p.value.0).collect();
    assert_eq!(history, vec![100 * PCT, 98 * PCT, 100 * PCT]);
}

#[test]
fn empty_poor_is_part_of_the_scan() {
    let chart = taps(&[T]);
    for (before, poor) in [(221, 1), (500, 1)] {
        let e = play(&chart, tap_at(T - before * MS));
        assert_eq!(empty_poors(&e.events), poor, "{before} ms before");
        assert_eq!(judged_at(&e), vec![(T + MISSED, Poor)]);
    }
    let again = |before: i64| {
        let e = play(&chart, taps_at(&[T - 200 * MS, T - before]));
        assert_eq!(judged_at(&e), vec![(T - 200 * MS, Bad)]);
        empty_poors(&e.events)
    };
    assert_eq!(again(190 * MS), 1);
    let behind = |after: i64| empty_poors(&play(&chart, taps_at(&[T, T + after])).events);
    assert_eq!(behind(150 * MS), 1);
    assert_eq!(behind(150 * MS + 1), 0);
    assert_eq!(empty_poors(&play(&chart, tap_at(T)).events), 0);
    assert_eq!(empty_poors(&play(&chart, tap_at(T - 501 * MS)).events), 0);
}

#[test]
fn empty_poor_after_the_last_hit_note() {
    let chart = taps(&[T - 400 * MS, T]);
    for preset in [rules::beatoraja_style(), rules::tapestry()] {
        let run = |after: i64| {
            let input = EvalInput {
                ln_mode: bms_model::LnMode::Ln,
                events: taps_at(&[T - 400 * MS, T, T + after]),
                device: device(&[0]),
                start: InputStart::default(),
                finalized: None,
                section: None,
            };
            let e = evaluate(&chart, &input, &preset).unwrap();
            assert_eq!(e.tally.counts.perfect, 2, "{}", preset.id);
            empty_poors(&e.events)
        };
        assert_eq!(run(150 * MS), 1, "{}", preset.id);
        assert_eq!(run(150 * MS + 1), 0, "{}", preset.id);
    }
}

#[test]
fn combo_priority_assigns_like_the_source_and_passed_notes_are_poor() {
    let two = taps(&[T, T + 200 * MS]);
    let e = play(&two, tap_at(T + 120 * MS));
    assert_eq!(
        judged_at(&e),
        vec![(T + 120 * MS, Good), (T + 200 * MS + MISSED, Poor)]
    );
    let e = play(&two, tap_at(T + 150 * MS));
    assert_eq!(judged_at(&e)[0], (T + 150 * MS, Good));
    let e = play(&two, tap_at(T + 170 * MS));
    assert_eq!(
        judged_at(&e),
        vec![(T + 170 * MS, Poor), (T + 170 * MS, Great)]
    );
    let far = taps(&[T, T + 350 * MS]);
    let e = play(&far, tap_at(T + 190 * MS));
    assert_eq!(judged_at(&e)[0], (T + 190 * MS, Bad));
    let e = play(&far, tap_at(T + 200 * MS));
    assert_eq!(
        judged_at(&e),
        vec![(T + 200 * MS, Poor), (T + 200 * MS, Good)]
    );
    let chain = taps(&[T, T + 100 * MS, T + 260 * MS]);
    let e = play(&chain, tap_at(T + 255 * MS));
    assert_eq!(
        judged_at(&e),
        vec![
            (T + 255 * MS, Poor),
            (T + 255 * MS, Poor),
            (T + 255 * MS, Perfect)
        ]
    );
}

#[test]
fn press_emission_order_is_fixed() {
    let mut chart = taps(&[T, T + 100 * MS, T + 260 * MS]);
    for (k, note) in chart.lanes[1].iter_mut().enumerate() {
        note.sound = Some(bms_model::SoundId(u16::try_from(k).unwrap()));
    }
    let e = play(&chart, tap_at(T + 255 * MS));
    let at_press: Vec<_> = e
        .events
        .iter()
        .filter(|ev| ev.time.0 == T + 255 * MS)
        .filter_map(|ev| match ev.kind {
            JudgeEventKind::PlaySound { sound, .. } => Some(format!("sound {}", sound.0)),
            JudgeEventKind::Judged { note, judgment, .. } => Some(format!("{judgment:?} {note}")),
            _ => None,
        })
        .collect();
    assert_eq!(at_press, ["sound 2", "Poor 0", "Poor 1", "Perfect 2"]);
}

#[test]
fn ex_score_combo_and_bp() {
    let chart = taps(&[T, T + 1_000 * MS, T + 2_000 * MS, T + 3_000 * MS]);
    let e = play(&chart, taps_at(&[T, T + 1_040 * MS, T + 2_200 * MS]));
    assert_eq!(
        judgments(&e.events)
            .into_iter()
            .map(|j| j.2)
            .collect::<Vec<_>>(),
        vec![Perfect, Great, Bad, Poor]
    );
    let t = &e.tally;
    assert_eq!((t.ex_score, t.bp, t.combo, t.max_combo), (3, 2, 0, 2));
}

#[test]
fn ln_release_edges_are_120_160_and_200_ms_before_the_end() {
    let length = 1_000 * MS;
    let chart = long(length, Some(common::rank(3)));
    let end = T + length;
    for (before, j) in [
        (120 * MS, Perfect),
        (120 * MS + 1, Great),
        (160 * MS, Great),
        (160 * MS + 1, Good),
        (200 * MS, Good),
        (200 * MS + 1, Bad),
        (900 * MS, Bad),
    ] {
        let e = play(&chart, vec![press(T, 0, 1), release(end - before, 0, 1)]);
        assert_eq!(judged_at(&e), vec![(end - before, j)], "{before} before");
    }
}

#[test]
fn ln_release_edges_scale_with_the_rank() {
    let length = 1_000 * MS;
    let chart = long(length, None);
    let end = T + length;
    for (before, j) in [
        (90 * MS, Perfect),
        (90 * MS + 1, Great),
        (120 * MS + 1, Good),
        (150 * MS + 1, Bad),
    ] {
        let e = play(&chart, vec![press(T, 0, 1), release(end - before, 0, 1)]);
        assert_eq!(judged_at(&e), vec![(end - before, j)], "{before} before");
    }
}

#[test]
fn ln_takes_the_worse_of_head_and_release() {
    let length = 1_000 * MS;
    let chart = long(length, Some(common::rank(3)));
    let end = T + length;
    for (head, before, j) in [
        (40 * MS, 50 * MS, Great),
        (0, 180 * MS, Good),
        (-100 * MS, 150 * MS, Good),
    ] {
        let e = play(
            &chart,
            vec![press(T + head, 0, 1), release(end - before, 0, 1)],
        );
        assert_eq!(judged_at(&e), vec![(end - before, j)], "head {head}");
    }
}

#[test]
fn ln_held_through_its_end_keeps_the_head_judgment() {
    let length = 500 * MS;
    let chart = long(length, Some(common::rank(3)));
    let e = play(
        &chart,
        vec![press(T + 50 * MS, 0, 1), release(T + 900 * MS, 0, 1)],
    );
    assert_eq!(judged_at(&e), vec![(T + length, Great)]);
    assert_eq!(e.tally.combo, 1);
}

#[test]
fn a_missed_ln_head_is_one_poor() {
    let chart = long(1_000 * MS, Some(common::rank(3)));
    let e = play(&chart, Vec::new());
    assert_eq!(judged_at(&e), vec![(T + MISSED, Poor)]);
    assert_eq!(e.tally.bp, 1);
}

fn three_taps() -> Chart {
    let mut chart = taps(&[T, T + 1_000 * MS, T + 2_000 * MS]);
    chart.meta.judgment_headers.push(common::total(90_000));
    chart
}

fn all_gauges(e: &Evaluation) -> [i64; 6] {
    [ASSIST_EASY, EASY, NORMAL, HARD, EX_HARD, HAZARD].map(|g| gauge(e, g))
}

#[test]
fn normal_clears_at_exactly_80_percent() {
    let chart = three_taps();
    let e = play(
        &chart,
        taps_at(&[T + 100 * MS, T + 1_100 * MS, T + 2_000 * MS]),
    );
    assert_eq!(gauge(&e, NORMAL), 80 * PCT);
    assert!(e.gauges[NORMAL].cleared);
    let e = play(
        &chart,
        taps_at(&[T + 100 * MS, T + 1_100 * MS, T + 2_200 * MS]),
    );
    assert_eq!(gauge(&e, NORMAL), 47 * PCT);
    assert!(!e.gauges[NORMAL].cleared);
}

#[test]
fn a_bad_after_two_perfects_on_every_gauge() {
    let e = play(&three_taps(), taps_at(&[T, T + 1_000 * MS, T + 2_200 * MS]));
    assert_eq!(
        all_gauges(&e),
        [7_850_000, 7_850_000, 77 * PCT, 95 * PCT, 92 * PCT, 0]
    );
    let cleared: Vec<bool> = e.gauges.iter().map(|g| g.cleared).collect();
    assert_eq!(cleared, [true, false, false, true, true, false]);
    assert_eq!(e.gauges[HAZARD].failed_at, Some(TimeUs(T + 2_200 * MS)));
}

#[test]
fn a_poor_after_two_perfects_on_every_gauge() {
    let e = play(&three_taps(), taps_at(&[T, T + 1_000 * MS]));
    assert_eq!(
        all_gauges(&e),
        [77 * PCT, 7_550_000, 74 * PCT, 90 * PCT, 84 * PCT, 0]
    );
}

#[test]
fn normal_floors_at_2_percent() {
    let chart = taps(&[T, T + 1_000 * MS, T + 2_000 * MS, T + 3_000 * MS]);
    let e = play(&chart, Vec::new());
    let history: Vec<i64> = e.gauges[NORMAL].history.iter().map(|p| p.value.0).collect();
    assert_eq!(history, vec![14 * PCT, 8 * PCT, 2 * PCT, 2 * PCT]);
}

#[test]
fn survival_increases_per_judgment() {
    let mut chart = taps(&[T, T + 1_000 * MS, T + 2_000 * MS, T + 3_000 * MS]);
    chart.meta.judgment_headers.push(common::total(300_000));
    let e = play(
        &chart,
        taps_at(&[T + 1_000 * MS, T + 2_040 * MS, T + 3_100 * MS]),
    );
    assert_eq!(gauge(&e, HARD), 90 * PCT + 15_000 + 12_000 + 3_000);
    assert_eq!(gauge(&e, EX_HARD), 84 * PCT + 15_000 + 6_000);
    assert_eq!(e.gauges[HAZARD].failed_at, Some(TimeUs(T + MISSED)));
}

#[test]
fn ex_hard_fails_at_the_seventh_poor_and_hazard_at_the_first() {
    let times: Vec<i64> = (0..10).map(|k| T + k * 1_000 * MS).collect();
    let chart = taps(&times);
    let miss = |k: i64| Some(TimeUs(T + k * 1_000 * MS + MISSED));
    let e = play(&chart, Vec::new());
    assert_eq!(e.gauges[EX_HARD].failed_at, miss(6));
    assert_eq!(e.gauges[HAZARD].failed_at, miss(0));
    let hard: Vec<i64> = e.gauges[HARD].history.iter().map(|p| p.value.0).collect();
    assert_eq!(
        hard,
        [90, 80, 70, 60, 50, 40, 32, 25, 19, 14].map(|p| p * PCT)
    );
    assert!(e.gauges[HARD].cleared);
    let e = play(&chart, tap_at(T + 9_000 * MS));
    for g in [EX_HARD, HAZARD] {
        assert_eq!(gauge(&e, g), 0, "{g}");
        assert!(!e.gauges[g].cleared, "{g}");
    }
}

#[test]
fn a_lethal_mine_fails_every_survival_gauge_for_good() {
    let chart = with_rank(
        ChartBuilder::new(BPM)
            .mine(lane(1), TimeUs(T), 100)
            .tap(lane(1), TimeUs(T + 1_000 * MS))
            .tap(lane(1), TimeUs(T + 2_000 * MS))
            .build()
            .unwrap(),
        Some(common::rank(3)),
    );
    let mut events = vec![press(T - 100 * MS, 0, 1), release(T + 100 * MS, 0, 1)];
    events.extend(taps_at(&[T + 1_000 * MS, T + 2_000 * MS]));
    let e = play(&chart, events);
    for g in [HARD, EX_HARD, HAZARD] {
        assert_eq!(gauge(&e, g), 0, "{g}");
        assert!(e.gauges[g].failed_at.is_some(), "{g}");
        assert!(!e.gauges[g].cleared, "{g}");
    }
    assert_eq!(gauge(&e, NORMAL), 100 * PCT);
}

#[test]
fn empty_poor_damage_on_every_gauge() {
    let chart = taps(&[T]);
    let e = play(&chart, tap_at(T - 400 * MS));
    assert_eq!(empty_poors(&e.events), 1);
    let first: Vec<i64> = e.gauges.iter().map(|g| g.history[0].value.0).collect();
    assert_eq!(
        first,
        [1_950_000, 19 * PCT, 18 * PCT, 95 * PCT, 92 * PCT, 90 * PCT]
    );
}

#[test]
fn a_held_mine_damages_one_percent_per_unit() {
    let chart = with_rank(
        ChartBuilder::new(BPM)
            .mine(lane(1), TimeUs(T), 10)
            .tap(lane(1), TimeUs(T + 1_000 * MS))
            .build()
            .unwrap(),
        Some(common::rank(3)),
    );
    let mut events = vec![press(T - 100 * MS, 0, 1), release(T + 100 * MS, 0, 1)];
    events.extend(tap_at(T + 1_000 * MS));
    let e = play(&chart, events);
    let first: Vec<i64> = e.gauges.iter().map(|g| g.history[0].value.0).collect();
    assert_eq!(
        first,
        [10 * PCT, 10 * PCT, 10 * PCT, 90 * PCT, 90 * PCT, 90 * PCT]
    );
    let e = play(&chart, tap_at(T + 1_000 * MS));
    assert_eq!(gauge(&e, HARD), 100 * PCT);
}

#[test]
fn absent_total_is_260() {
    let chart = taps(&[T, T + 1_000 * MS, T + 2_000 * MS, T + 3_000 * MS]);
    let e = play(&chart, tap_at(T + 100 * MS));
    assert_eq!(e.gauges[NORMAL].history[0].value.0, 5_250_000);
}

#[test]
fn zero_total_after_a_total() {
    let mut chart = taps(&[T, T + 1_000 * MS, T + 2_000 * MS, T + 3_000 * MS]);
    chart
        .meta
        .judgment_headers
        .extend([common::total(200_000), common::total(0)]);
    let e = play(&chart, tap_at(T));
    assert_eq!(e.gauges[NORMAL].history[0].value.0, 70 * PCT);
    let input = EvalInput {
        ln_mode: bms_model::LnMode::Ln,
        events: tap_at(T),
        device: device(&[0]),
        start: InputStart::default(),
        finalized: None,
        section: None,
    };
    let tapestry = evaluate(&chart, &input, &rules::tapestry()).unwrap();
    assert_eq!(tapestry.gauges[0].history[0].value.0, 60 * PCT);
}

const TARGET: i64 = 11_000 * MS;

fn one_target(n: i64, total: Option<i64>) -> Chart {
    let mut b = ChartBuilder::new(BPM).tap(lane(1), TimeUs(TARGET));
    for k in 0..n - 1 {
        b = b.tap(lane(3), TimeUs(30_000 * MS + k * 10 * MS));
    }
    let mut chart = with_rank(b.build().unwrap(), Some(common::rank(3)));
    chart.meta.judgment_headers.extend(total.map(common::total));
    chart
}

fn from_values(chart: &Chart, set: &[(usize, i64)], events: Vec<PhysicalInputEvent>) -> Evaluation {
    let preset = rules::beatoraja_style();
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
    let e = evaluate(chart, &input, &preset).unwrap();
    assert!(e.completed);
    e
}

#[test]
fn hard_guts_bands_match_the_source() {
    let chart = one_target(2, None);
    for (before, after) in [
        (5_000_000, 4_500_000),
        (4_999_999, 4_599_999),
        (4_000_000, 3_600_000),
        (3_999_999, 3_649_999),
        (3_000_000, 2_650_000),
        (2_999_999, 2_699_999),
        (2_000_000, 1_700_000),
        (1_999_999, 1_749_999),
        (1_000_000, 750_000),
        (999_999, 799_999),
    ] {
        let e = from_values(&chart, &[(HARD, before)], tap_at(TARGET + 200 * MS));
        assert_eq!(judged_at(&e), [(TARGET + 200 * MS, Bad)]);
        assert_eq!(gauge(&e, HARD), after, "from {before}");
    }
    let e = from_values(&chart, &[(HARD, 999_999)], Vec::new());
    assert_eq!(judged_at(&e), [(TARGET + MISSED, Poor)]);
    assert_eq!(gauge(&e, HARD), 599_999);
    let e = from_values(&chart, &[(HARD, 999_999)], tap_at(TARGET - 400 * MS));
    assert_eq!(empty_poors(&e.events), 1);
    assert_eq!(e.gauges[HARD].history[0].value.0, 799_999);
    let e = from_values(&chart, &[(EX_HARD, 999_999)], tap_at(TARGET + 200 * MS));
    assert_eq!(gauge(&e, EX_HARD), 199_999);
    let e = from_values(&chart, &[(HARD, PCT)], tap_at(TARGET + 200 * MS));
    assert_eq!(gauge(&e, HARD), 0);
    assert_eq!(e.gauges[HARD].failed_at, Some(TimeUs(TARGET + 200 * MS)));
}

#[test]
fn total_scaling_matches_the_source() {
    let set = [(HARD, 50 * PCT), (EX_HARD, 50 * PCT)];
    let rise = |e: &Evaluation, g: usize| gauge(e, g) - 50 * PCT;
    for (n, total, increase) in [
        (1_000, Some(90_000), 0),
        (1_000, Some(159_999), 0),
        (1_000, Some(160_000), 0),
        (1_000, Some(200_000), 8_000),
        (2_133, Some(320_000), 15_000),
        (2_134, Some(320_000), 14_995),
        (1_000, None, 15_000),
        (7_164, None, 14_998),
    ] {
        let e = from_values(&one_target(n, total), &set, tap_at(TARGET));
        assert_eq!(judged_at(&e), [(TARGET, Perfect)]);
        assert_eq!(
            [rise(&e, HARD), rise(&e, EX_HARD)],
            [increase; 2],
            "{n} notes, #TOTAL {total:?}"
        );
    }
    let chart = one_target(1_000, Some(200_000));
    let e = from_values(&chart, &set, tap_at(TARGET + 40 * MS));
    assert_eq!([rise(&e, HARD), rise(&e, EX_HARD)], [6_400, 3_200]);
    let e = from_values(&chart, &set, tap_at(TARGET + 100 * MS));
    assert_eq!([rise(&e, HARD), rise(&e, EX_HARD)], [1_600, 0]);
    let e = from_values(
        &one_target(1_000, Some(90_000)),
        &[],
        tap_at(TARGET + 200 * MS),
    );
    assert_eq!([gauge(&e, HARD), gauge(&e, EX_HARD)], [95 * PCT, 92 * PCT]);
    for (n, total, increase) in [
        (337, None, 77_151),
        (338, None, 76_973),
        (1_000, None, 46_090),
        (1_000, Some(90_000), 9_000),
    ] {
        let e = from_values(&one_target(n, total), &[], tap_at(TARGET));
        assert_eq!(gauge(&e, NORMAL) - 20 * PCT, increase, "{n} notes");
    }
}

fn scratch_and_key(rank: Option<JudgmentHeader>) -> Chart {
    let chart = ChartBuilder::new(BPM)
        .tap(lane(0), TimeUs(T))
        .tap(lane(1), TimeUs(T))
        .build()
        .unwrap();
    with_rank(chart, rank)
}

#[test]
fn scratch_uses_its_own_windows() {
    let chart = scratch_and_key(None);
    let e = play(&chart, both_at(T + 20 * MS));
    assert_eq!(judged_on(&e, 0), [Perfect]);
    assert_eq!(judged_on(&e, 1), [Great]);
    let e = play(&chart, both_at(T + 215 * MS));
    assert_eq!(judged_on(&e, 0), [Bad]);
    assert_eq!(judged_on(&e, 1), [Poor]);
    let mut presses = both_at(T);
    presses.extend(both_at(T + 155 * MS));
    let e = play(&chart, presses);
    let empty: Vec<_> = e
        .events
        .iter()
        .filter_map(|ev| match ev.kind {
            JudgeEventKind::EmptyPoor {
                lane,
                deviation,
                presses: _,
            } => Some((lane.index(), deviation)),
            _ => None,
        })
        .collect();
    assert_eq!(empty, [(0, TimeUs(155 * MS))]);
    let end = T + 1_000 * MS;
    let chart = ChartBuilder::new(BPM)
        .long(lane(0), TimeUs(T), TimeUs(end))
        .long(lane(1), TimeUs(T), TimeUs(end))
        .build()
        .unwrap();
    let held = vec![
        press(T, 0, 0),
        press(T, 0, 1),
        release(end - 95 * MS, 0, 0),
        release(end - 95 * MS, 0, 1),
    ];
    let e = play(&with_rank(chart, None), held);
    assert_eq!(judged_on(&e, 0), [Perfect]);
    assert_eq!(judged_on(&e, 1), [Great]);
}

#[test]
fn defexrank_and_rank_4_scale_like_the_source() {
    for (rank, edge) in [
        (common::rank(4), 25_000),
        (common::defexrank(100), 15_000),
        (common::defexrank(102), 15_300),
        (common::defexrank(200), 30_000),
        (common::defexrank_decimal(120_500), 18_075),
    ] {
        let chart = taps_ranked(&[T], Some(rank));
        assert_eq!(judge_tap(&chart, edge), Some(Perfect), "{rank:?}");
        assert_eq!(judge_tap(&chart, edge + 1), Some(Great), "{rank:?}");
    }
    let chart = scratch_and_key(Some(common::rank(4)));
    let e = play(&chart, both_at(T + 37_500));
    assert_eq!(
        (judged_on(&e, 0), judged_on(&e, 1)),
        (vec![Perfect], vec![Great])
    );
    let e = play(&chart, both_at(T + 37_501));
    assert_eq!(judged_on(&e, 0), [Great]);
}

#[test]
fn defexrank_scales_by_its_exact_percentage() {
    let chart = scratch_and_key(Some(common::defexrank(1)));
    let e = play(&chart, both_at(T + 150));
    assert_eq!(
        (judged_on(&e, 0), judged_on(&e, 1)),
        (vec![Perfect], vec![Perfect])
    );
    let e = play(&chart, both_at(T + 151));
    assert_eq!(
        (judged_on(&e, 0), judged_on(&e, 1)),
        (vec![Perfect], vec![Great])
    );
    let e = play(&chart, both_at(T + 226));
    assert_eq!(judged_on(&e, 0), [Great]);
    let chart = taps_ranked(&[T], Some(common::defexrank(101)));
    assert_eq!(judge_tap(&chart, 15_150), Some(Perfect));
    assert_eq!(judge_tap(&chart, 15_151), Some(Great));
}

#[test]
fn derived_edges_may_tie() {
    let style = rules::beatoraja_style();
    let dev = device(&[0]);
    let mut tiny = style.clone();
    tiny.tables.keys.windows = JudgeWindows {
        perfect: Window::symmetric(1),
        great: Window::symmetric(2),
        good: Window::symmetric(3),
        bad: Window::symmetric(4),
    };
    tiny.tables.keys.ln_end = LnEndWindows {
        perfect: Window::symmetric(1),
        great: Window::symmetric(2),
        good: Window::symmetric(3),
        bad: Window::symmetric(4),
    };
    assert_eq!(tiny.validate(), Ok(()));
    let chart = taps_ranked(&[T], Some(common::rank(0)));
    let judge = |at: i64| {
        let input = EvalInput {
            ln_mode: bms_model::LnMode::Ln,
            events: tap_at(at),
            device: device(&[0]),
            start: InputStart::default(),
            finalized: None,
            section: None,
        };
        let e = evaluate(&chart, &input, &tiny).unwrap();
        judgments(&e.events).first().map(|j| j.2)
    };
    assert_eq!(judge(T), Some(Perfect));
    assert_eq!(judge(T + 1), Some(Bad));
    let mut tied = style.clone();
    tied.tables.scratch.windows.great = tied.tables.scratch.windows.perfect;
    let refused = RuleError::WindowsNotAscending {
        class: LaneClass::Scratch,
        side: Side::Early,
        judgment: Great,
    };
    assert_eq!(tied.validate(), Err(refused.clone()));
    assert_eq!(
        Evaluator::new(
            &chart,
            &tied,
            bms_model::LnMode::Ln,
            &dev,
            &InputStart::default(),
            None,
            0
        )
        .map(|_| ()),
        Err(EvalError::InvalidPreset(refused))
    );
}

#[test]
fn a_note_500_ms_ahead_makes_an_empty_poor_at_every_scale() {
    let scratch = |n| {
        let chart = ChartBuilder::new(BPM)
            .tap(lane(0), TimeUs(T))
            .build()
            .unwrap();
        with_rank(chart, Some(common::defexrank(n)))
    };
    let presses = vec![
        press(T - 501 * MS, 0, 0),
        release(T - 501 * MS + 10, 0, 0),
        press(T - 500 * MS, 0, 0),
        release(T - 500 * MS + 10, 0, 0),
    ];
    let e = play(&scratch(292), presses.clone());
    assert_eq!(judged_at(&e), [(T - 501 * MS, Bad)]);
    assert_eq!(empty_poors(&e.events), 1);
    let e = play(&scratch(288), presses);
    assert!(judgments(&e.events).iter().all(|j| j.3.is_none()));
    assert_eq!(empty_poors(&e.events), 1);
    for n in [288, 292] {
        let chart = taps_ranked(&[T], Some(common::defexrank(n)));
        assert_eq!(
            empty_poors(&play(&chart, tap_at(T - 500 * MS)).events),
            1,
            "#DEFEXRANK {n}"
        );
    }
}

#[test]
fn a_scratch_press_on_its_early_bad_edge_at_219_percent_is_bad() {
    let chart = scratch_and_key(Some(common::defexrank(292)));
    let first = |presses: Vec<PhysicalInputEvent>| {
        let e = play(&chart, presses);
        let pressed: Vec<_> = judgments(&e.events)
            .into_iter()
            .filter(|j| j.3.is_some())
            .map(|j| (j.0, j.2, j.3))
            .collect();
        (pressed, empty_poors(&e.events))
    };
    let scratch_at = |d: i64| vec![press(T + d, 0, 0), release(T + d + 10, 0, 0)];
    assert_eq!(
        first(scratch_at(-503_700)),
        (vec![(0, Bad, Some(-503_700))], 0)
    );
    assert_eq!(first(scratch_at(-503_701)), (Vec::new(), 0));
    let key_at = vec![press(T - 481_800, 0, 1), release(T - 481_790, 0, 1)];
    assert_eq!(first(key_at), (vec![(1, Bad, Some(-481_800))], 0));
}

#[test]
fn a_defexrank_past_2_pow_32_is_refused() {
    let style = rules::beatoraja_style();
    let dev = device(&[0]);
    let late = |n| {
        let chart = taps_ranked(&[T], Some(common::defexrank(n)));
        Evaluator::new(
            &chart,
            &style,
            bms_model::LnMode::Ln,
            &dev,
            &InputStart::default(),
            None,
            0,
        )
        .map(|ev| ev.table(Lane::SCRATCH).windows.bad.late)
    };
    assert_eq!(late(1_974_697), Ok(TimeUs(4_294_965_975)));
    assert_eq!(late(1_974_698), Err(EvalError::InvalidRank));
}
