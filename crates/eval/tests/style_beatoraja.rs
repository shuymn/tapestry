//! Hand-written examples of the beatoraja-style preset
//! (`rules::beatoraja_style()`), each naming the public source it follows.
//!
//! Sources are files of beatoraja (<https://github.com/exch-bms2/beatoraja>
//! at `83574048ba489082eb46df7fe9806b464bf1f526`, under
//! `src/bms/player/beatoraja/`) and of jbms-parser
//! (<https://github.com/exch-bms2/jbms-parser> at
//! `8108cd54a19275810e1f5d2c9586f008eb6db95e`, under `src/bms/model/`),
//! cited as `file:line`. The behaviors the preset model cannot express yet
//! are listed in the preset's module, with the examples that would differ;
//! none of them is asserted here.
//!
//! The time of a miss is this evaluator's convention, [`MISSED`] after the
//! note (a known difference: when a miss is decided); the POOR itself
//! follows the source.
//!
//! Window values are at `#RANK 3` (100 %) unless a test says otherwise.
//! Gauges are in 1/100000 %, in the preset's order: ASSIST EASY, EASY,
//! NORMAL, HARD, EX HARD, HAZARD.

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
/// The first note's time.
const T: i64 = 1_000 * MS;
/// One percent of a gauge.
const PCT: i64 = 100_000;
/// When this evaluator decides a miss: at the late BAD edge (280 ms at
/// `#RANK 3`). beatoraja decides it at the first frame after the edge
/// (a known difference in the preset module), so this time is this evaluator's
/// convention, not the source's.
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

/// Taps on key 1 at `times` (µs), at `#RANK 3`.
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

/// One long note on key 1 from `T` lasting `length`, at `rank`.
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

/// A press at `at` released 10 µs later, on key 1.
fn tap_at(at: i64) -> Vec<PhysicalInputEvent> {
    vec![press(at, 0, 1), release(at + 10, 0, 1)]
}

/// Presses at each of `at`, each released 10 µs later.
fn taps_at(at: &[i64]) -> Vec<PhysicalInputEvent> {
    at.iter().flat_map(|&t| tap_at(t)).collect()
}

/// The judgment of the one note pressed at deviation `d` (press − note).
fn judge_tap(chart: &Chart, d: i64) -> Option<Judgment> {
    let e = play(chart, tap_at(T + d));
    judgments(&e.events)
        .into_iter()
        .find(|j| j.3.is_some())
        .map(|j| j.2)
}

/// Each judgment: (time, judgment).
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

// ------------------------------------------------------------ windows

/// Source: play/JudgeProperty.java:23 (PG {-20000, 20000}); both edges
/// inclusive, play/JudgeProperty.java:187.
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

/// Source: play/JudgeProperty.java:23 (GR {-60000, 60000}).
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

/// Source: play/JudgeProperty.java:23 (GD {-150000, 150000}).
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

/// Source: play/JudgeProperty.java:23 (BD {-280000, 220000}, as {late,
/// early} per :58-59, with note − press as the deviation,
/// play/JudgeManager.java:386).
#[test]
fn bad_is_220_ms_early_and_280_ms_late() {
    let chart = taps(&[T]);
    assert_eq!(judge_tap(&chart, -220 * MS), Some(Bad));
    assert_eq!(judge_tap(&chart, 280 * MS), Some(Bad));
    assert_eq!(judge_tap(&chart, 280 * MS + 1), None);
}

/// Source: play/JudgeManager.java:401 and play/JudgeProperty.java:23 (MS
/// {-150000, 500000}): a press just before the early BAD edge judges no
/// note and is an empty POOR, since the note is within 500 ms after it.
#[test]
fn a_press_past_the_early_bad_edge_is_an_empty_poor() {
    let chart = taps(&[T]);
    let e = play(&chart, tap_at(T - 220 * MS - 1));
    assert_eq!(empty_poors(&e.events), 1);
    // The note is then missed (at this evaluator's miss time).
    assert_eq!(judged_at(&e), vec![(T + MISSED, Poor)]);
}

/// Source: play/JudgeManager.java:594-598: a note is missed once its late
/// BAD edge has passed; a press on the edge still counts
/// (play/JudgeProperty.java:187, inclusive). The POOR's time is
/// [`MISSED`], this evaluator's convention.
#[test]
fn an_unpressed_note_is_a_poor_at_its_late_bad_edge() {
    let chart = taps(&[T]);
    let missed = play(&chart, Vec::new());
    assert_eq!(judged_at(&missed), vec![(T + MISSED, Poor)]);
    let on_edge = play(&chart, tap_at(T + 280 * MS));
    assert_eq!(judged_at(&on_edge), vec![(T + 280 * MS, Bad)]);
    // Just after it: missed, and the press is too far behind the note for
    // an empty POOR (150 ms).
    let after = play(&chart, tap_at(T + 280 * MS + 1));
    assert_eq!(judged_at(&after), vec![(T + MISSED, Poor)]);
    assert_eq!(empty_poors(&after.events), 0);
}

// ------------------------------------------------------------ rank

/// Source: play/JudgeProperty.java:210 (NORMAL rate 75 for #RANK 2),
/// play/BMSPlayerRule.java:62, play/JudgeProperty.java:234 (edge × rate /
/// 100).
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

/// Source: jbms-parser BMSModel.java:67,71 (rank 2 when none is declared)
/// and BMSDecoder.java:702-713 (an out-of-range #RANK is ignored), then
/// play/BMSPlayerRule.java:62: both scale by 75 %.
#[test]
fn absent_and_unknown_ranks_scale_to_75_percent() {
    for rank in [None, Some(common::rank(7)), Some(common::rank(-1))] {
        let chart = taps_ranked(&[T], rank);
        assert_eq!(judge_tap(&chart, 15 * MS), Some(Perfect), "{rank:?}");
        assert_eq!(judge_tap(&chart, 15 * MS + 1), Some(Great), "{rank:?}");
    }
}

/// Source: jbms-parser BMSDecoder.java:716-727 (`#DEFEXRANK` read as a
/// number above 0) and jbms-parser a7a0729 (a #DEFEXRANK counts over
/// #RANK), then play/BMSPlayerRule.java:63 (`n × 75 / 100` %). `120.5`
/// scales by 90.375 %, before or after `#RANK 3`. Known differences (the
/// preset module): the source parses `120.5` with `Integer.parseInt`, which
/// throws, and since jbms-parser d0fba6d a later `#RANK` replaces a
/// `#DEFEXRANK`; so it plays #RANK 3 (PERFECT ±20 ms) here.
#[test]
fn a_decimal_defexrank_counts_over_a_rank() {
    let defex = common::defexrank_decimal(120_500);
    for headers in [vec![common::rank(3), defex], vec![defex, common::rank(3)]] {
        let mut chart = taps_ranked(&[T], None);
        chart.meta.judgment_headers.clone_from(&headers);
        // 20 ms × 0.90375 = 18.075 ms.
        assert_eq!(judge_tap(&chart, 18_075), Some(Perfect), "{headers:?}");
        assert_eq!(judge_tap(&chart, 18_076), Some(Great), "{headers:?}");
    }
}

/// Source: play/JudgeProperty.java:210 (rates 25 and 50 for #RANK 0 and 1).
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

/// Source: play/JudgeProperty.java:210 (`fixjudge` holds MS at 100): the
/// empty POOR distances do not scale with the rank.
#[test]
fn empty_poor_distances_do_not_scale() {
    let chart = taps_ranked(&[T], Some(common::rank(0)));
    let e = play(&chart, tap_at(T - 500 * MS + 1));
    assert_eq!(empty_poors(&e.events), 1);
}

// ------------------------------------------------------------ empty POOR

/// Source: play/JudgeProperty.java:23 (MS early 500000) and
/// play/JudgeManager.java:401 (the MS pair's edges inclusive). A note
/// exactly 500 ms after the press counts here; the source's note scan stops
/// short of it while no early BAD edge passes 500 ms (a known difference,
/// [`a_note_500_ms_ahead_makes_an_empty_poor_at_every_scale`]).
#[test]
fn empty_poor_reaches_500_ms_before_a_note() {
    let chart = taps(&[T]);
    assert_eq!(empty_poors(&play(&chart, tap_at(T - 500 * MS)).events), 1);
    assert_eq!(
        empty_poors(&play(&chart, tap_at(T - 500 * MS - 1)).events),
        0
    );
}

/// Source: play/JudgeProperty.java:23 (MS late -150000) and
/// play/JudgeManager.java:400-401 (a judged note still makes an empty
/// POOR).
#[test]
fn empty_poor_reaches_150_ms_after_a_judged_note() {
    let chart = taps(&[T]);
    let at = |after: i64| empty_poors(&play(&chart, taps_at(&[T, T + after])).events);
    assert_eq!(at(150 * MS), 1);
    assert_eq!(at(150 * MS + 1), 0);
}

/// Source: play/JudgeProperty.java:29 (MS keeps the combo),
/// play/JudgeManager.java:660-668, BMSPlayer.java:915 (MS adds to BP),
/// ScoreData.java:278 (MS has its own count), play/GaugeProperty.java:89
/// (NORMAL MS −2 %).
#[test]
fn empty_poor_keeps_the_combo_adds_bp_and_costs_two_percent() {
    let chart = taps(&[T, T + 1_000 * MS]);
    let e = play(&chart, taps_at(&[T, T + 600 * MS, T + 1_000 * MS]));
    let t = &e.tally;
    assert_eq!((t.empty_poor, t.bp, t.counts.poor), (1, 1, 0));
    assert_eq!((t.combo, t.max_combo), (2, 2));
    // Two PERFECTs at TOTAL 260 / 2 notes = +130 % each, capped at 100 %,
    // with −2 % in between.
    let history: Vec<i64> = e.gauges[NORMAL].history.iter().map(|p| p.value.0).collect();
    assert_eq!(history, vec![100 * PCT, 98 * PCT, 100 * PCT]);
}

/// Source: play/JudgeManager.java:385-419: one scan over the lane's notes,
/// judged and unjudged, decides an empty POOR when no note is taken: a
/// judged note inside the MS pair (`:400-401`), or an unjudged one inside
/// it but outside every window (`:403-404`, judge 4 becomes 5); the MS pair
/// is the same range for both (play/JudgeProperty.java:23, {-150000,
/// 500000}).
#[test]
fn empty_poor_is_part_of_the_scan() {
    let chart = taps(&[T]);
    // An unjudged note ahead, past the early BAD edge (220 ms), up to
    // 500 ms.
    for (before, poor) in [(221, 1), (500, 1)] {
        let e = play(&chart, tap_at(T - before * MS));
        assert_eq!(empty_poors(&e.events), poor, "{before} ms before");
        assert_eq!(judged_at(&e), vec![(T + MISSED, Poor)]);
    }
    // A judged note ahead: taken BAD 200 ms early, then pressed again
    // 190 ms early.
    let again = |before: i64| {
        let e = play(&chart, taps_at(&[T - 200 * MS, T - before]));
        assert_eq!(judged_at(&e), vec![(T - 200 * MS, Bad)]);
        empty_poors(&e.events)
    };
    assert_eq!(again(190 * MS), 1);
    // A judged note behind: within 150 ms of the press.
    let behind = |after: i64| empty_poors(&play(&chart, taps_at(&[T, T + after])).events);
    assert_eq!(behind(150 * MS), 1);
    assert_eq!(behind(150 * MS + 1), 0);
    // A press that takes a note is never an empty POOR, and one that
    // judges no note far from every note is nothing.
    assert_eq!(empty_poors(&play(&chart, tap_at(T)).events), 0);
    assert_eq!(empty_poors(&play(&chart, tap_at(T - 501 * MS)).events), 0);
}

/// Source: play/JudgeManager.java:385-419 (the scan finds the judged note
/// behind the press) and play/JudgeProperty.java:23 (MS late -150000); the
/// tapestry preset's range is 150 ms behind too (design.md "The tapestry Preset").
/// The scan is located by time, not started at the first unjudged note,
/// which no longer exists once the lane's last note is hit.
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

// ------------------------------------------------------------ assignment

/// Source: play/JudgeAlgorithm.java:17-20 (`Combo`: the later note is taken
/// when the earlier is past `ptime + GOOD late` and the later is not past
/// `ptime + GOOD early`), the default `PlayConfig.java:103`, applied in
/// time order by the candidate loop play/JudgeManager.java:396-411. The
/// notes the press passes are POOR at the press here (a known difference
/// in the preset module: the source keeps them hittable).
#[test]
fn combo_priority_assigns_like_the_source_and_passed_notes_are_poor() {
    let two = taps(&[T, T + 200 * MS]);
    // 120 ms late on the first note: still GOOD, so it is taken, though
    // the second (80 ms early) is nearer.
    let e = play(&two, tap_at(T + 120 * MS));
    assert_eq!(
        judged_at(&e),
        vec![(T + 120 * MS, Good), (T + 200 * MS + MISSED, Poor)]
    );
    // Exactly on the first note's late GOOD edge: still the first.
    let e = play(&two, tap_at(T + 150 * MS));
    assert_eq!(judged_at(&e)[0], (T + 150 * MS, Good));
    // Past it: the second (GREAT, 30 ms early), and the first is POOR at
    // the press.
    let e = play(&two, tap_at(T + 170 * MS));
    assert_eq!(
        judged_at(&e),
        vec![(T + 170 * MS, Poor), (T + 170 * MS, Great)]
    );
    // The later note must not be before its early GOOD edge: with notes
    // at 0 and 350 ms, a press at 190 ms (160 ms before the second) is BAD
    // on the first, and one at 200 ms (150 ms before it) GOOD on the
    // second.
    let far = taps(&[T, T + 350 * MS]);
    let e = play(&far, tap_at(T + 190 * MS));
    assert_eq!(judged_at(&e)[0], (T + 190 * MS, Bad));
    let e = play(&far, tap_at(T + 200 * MS));
    assert_eq!(
        judged_at(&e),
        vec![(T + 200 * MS, Poor), (T + 200 * MS, Good)]
    );
    // In a chain: 0, 100 and 260 ms, pressed at 255 ms. The first is past
    // its GOOD edge, so the second takes over; the second is past its own,
    // so the third does: both earlier notes are POOR at the press.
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

/// Source: play/JudgeManager.java:419-458 (the sound of the note taken is
/// played as it is judged). Here a press's events come in the order of
/// design.md "Evaluation Stages": the sound, the passed notes' POORs in
/// note order, then the note taken.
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

// ------------------------------------------------------------ score

/// Source: ScoreData.java:421-422 (EX = PG × 2 + GR), play/JudgeProperty.java:29
/// (BAD and POOR break the combo), BMSPlayer.java:915 (BAD and POOR add to
/// BP).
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

// ------------------------------------------------------------ long notes

/// Source: play/JudgeProperty.java:25 (LN end PG {-120000, 120000}, GR
/// 160000, GD 200000), play/JudgeManager.java:534 (the worse of head and
/// release), :538-541 (an early release past every edge is BAD).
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

/// Source: play/JudgeProperty.java:234 applied to the LN-end table
/// (play/JudgeProperty.java:112, :171): at the absent rank's 75 % the edges
/// are 90, 120 and 150 ms.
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

/// Source: play/JudgeManager.java:534: the long note takes the worse of its
/// head's and its release's judgments.
#[test]
fn ln_takes_the_worse_of_head_and_release() {
    let length = 1_000 * MS;
    let chart = long(length, Some(common::rank(3)));
    let end = T + length;
    for (head, before, j) in [
        // A GREAT head, a PERFECT release.
        (40 * MS, 50 * MS, Great),
        // A PERFECT head, a GOOD release.
        (0, 180 * MS, Good),
        // A GOOD head, a GREAT release.
        (-100 * MS, 150 * MS, Good),
    ] {
        let e = play(
            &chart,
            vec![press(T + head, 0, 1), release(end - before, 0, 1)],
        );
        assert_eq!(judged_at(&e), vec![(end - before, j)], "head {head}");
    }
}

/// Source: play/JudgeManager.java:572-573: held past its end, a long note
/// takes its head's judgment at the end.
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

/// Source: play/JudgeManager.java:608-611: a missed head is one POOR, and
/// the long note counts once toward the gauge (jbms-parser
/// TimeLine.java:143-148).
#[test]
fn a_missed_ln_head_is_one_poor() {
    let chart = long(1_000 * MS, Some(common::rank(3)));
    let e = play(&chart, Vec::new());
    assert_eq!(judged_at(&e), vec![(T + MISSED, Poor)]);
    assert_eq!(e.tally.bp, 1);
}

// ------------------------------------------------------------ gauges

/// Three taps 1 s apart with `#TOTAL 90`: a PERFECT or GREAT adds 30 % to
/// the gauges decided at the end, a GOOD 15 %.
fn three_taps() -> Chart {
    let mut chart = taps(&[T, T + 1_000 * MS, T + 2_000 * MS]);
    chart.meta.judgment_headers.push(common::total(90_000));
    chart
}

/// Every gauge's value, in the preset's order.
fn all_gauges(e: &Evaluation) -> [i64; 6] {
    [ASSIST_EASY, EASY, NORMAL, HARD, EX_HARD, HAZARD].map(|g| gauge(e, g))
}

/// Source: play/GaugeProperty.java:89 (NORMAL: start 20, border 80; PG and
/// GR 1.0, GD 0.5), play/GrooveGauge.java:260 (increases × TOTAL / notes),
/// :246-248 (cleared at or above the border).
#[test]
fn normal_clears_at_exactly_80_percent() {
    let chart = three_taps();
    // GOOD, GOOD, PERFECT: 20 + 15 + 15 + 30 = 80 %.
    let e = play(
        &chart,
        taps_at(&[T + 100 * MS, T + 1_100 * MS, T + 2_000 * MS]),
    );
    assert_eq!(gauge(&e, NORMAL), 80 * PCT);
    assert!(e.gauges[NORMAL].cleared);
    // GOOD, GOOD, BAD: 20 + 15 + 15 − 3 = 47 %.
    let e = play(
        &chart,
        taps_at(&[T + 100 * MS, T + 1_100 * MS, T + 2_200 * MS]),
    );
    assert_eq!(gauge(&e, NORMAL), 47 * PCT);
    assert!(!e.gauges[NORMAL].cleared);
}

/// Source: play/GaugeProperty.java:87-89 (BAD −1.5 % on ASSIST EASY and
/// EASY, −3 % on NORMAL; borders 60, 80, 80), :90-92 (HARD BAD −5 %, EX
/// HARD −8 %, HAZARD −100 %), play/GrooveGauge.java:218-222 (clamped to
/// max 100 %).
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

/// Source: play/GaugeProperty.java:87-92 (POOR: NORMAL −6, ASSIST EASY −3,
/// EASY −4.5, HARD −10, EX HARD −16, HAZARD −100 %).
#[test]
fn a_poor_after_two_perfects_on_every_gauge() {
    let e = play(&three_taps(), taps_at(&[T, T + 1_000 * MS]));
    assert_eq!(
        all_gauges(&e),
        [77 * PCT, 7_550_000, 74 * PCT, 90 * PCT, 84 * PCT, 0]
    );
}

/// Source: play/GaugeProperty.java:89 (NORMAL min 2 %),
/// play/GrooveGauge.java:218-222 (clamped to min).
#[test]
fn normal_floors_at_2_percent() {
    let chart = taps(&[T, T + 1_000 * MS, T + 2_000 * MS, T + 3_000 * MS]);
    let e = play(&chart, Vec::new());
    let history: Vec<i64> = e.gauges[NORMAL].history.iter().map(|p| p.value.0).collect();
    assert_eq!(history, vec![14 * PCT, 8 * PCT, 2 * PCT, 2 * PCT]);
}

/// Source: play/GaugeProperty.java:90-92 (PG, GR, GD: HARD +0.15, +0.12,
/// +0.03 %; EX HARD and HAZARD +0.15, +0.06, 0).
#[test]
fn survival_increases_per_judgment() {
    let mut chart = taps(&[T, T + 1_000 * MS, T + 2_000 * MS, T + 3_000 * MS]);
    chart.meta.judgment_headers.push(common::total(300_000));
    // POOR, PERFECT, GREAT, GOOD.
    let e = play(
        &chart,
        taps_at(&[T + 1_000 * MS, T + 2_040 * MS, T + 3_100 * MS]),
    );
    assert_eq!(gauge(&e, HARD), 90 * PCT + 15_000 + 12_000 + 3_000);
    assert_eq!(gauge(&e, EX_HARD), 84 * PCT + 15_000 + 6_000);
    assert_eq!(e.gauges[HAZARD].failed_at, Some(TimeUs(T + MISSED)));
}

/// Source: play/GaugeProperty.java:91-92 (EX HARD POOR −16 %, HAZARD
/// POOR −100 %, neither reduced while low), play/GrooveGauge.java:218-222
/// (a gauge at 0 never changes again), :246-248 (a survival gauge clears
/// above 0); :90, :229-238 (HARD's damage shrinks below 50 %). The failure
/// times are [`MISSED`] after the note, this evaluator's convention.
#[test]
fn ex_hard_fails_at_the_seventh_poor_and_hazard_at_the_first() {
    let times: Vec<i64> = (0..10).map(|k| T + k * 1_000 * MS).collect();
    let chart = taps(&times);
    let miss = |k: i64| Some(TimeUs(T + k * 1_000 * MS + MISSED));
    let e = play(&chart, Vec::new());
    assert_eq!(e.gauges[EX_HARD].failed_at, miss(6));
    assert_eq!(e.gauges[HAZARD].failed_at, miss(0));
    // HARD survives the ten: −10 % down to 40 %, then −8 % (× 0.8 below
    // 50 %), −7 %, −6 % and −5 %.
    let hard: Vec<i64> = e.gauges[HARD].history.iter().map(|p| p.value.0).collect();
    assert_eq!(
        hard,
        [90, 80, 70, 60, 50, 40, 32, 25, 19, 14].map(|p| p * PCT)
    );
    assert!(e.gauges[HARD].cleared);
    // A PERFECT on the last note does not bring them back.
    let e = play(&chart, tap_at(T + 9_000 * MS));
    for g in [EX_HARD, HAZARD] {
        assert_eq!(gauge(&e, g), 0, "{g}");
        assert!(!e.gauges[g].cleared, "{g}");
    }
}

/// Source: play/JudgeManager.java:244-246 and play/GrooveGauge.java:63-66
/// (a held mine subtracts its value in percent, not reduced while low),
/// :218-222 (clamped; a gauge at 0 never changes again), :246-248.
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
    // NORMAL floors at 2 % and recovers: two PERFECTs of 260 / 2 notes.
    assert_eq!(gauge(&e, NORMAL), 100 * PCT);
}

/// Source: play/GaugeProperty.java:87-92 (MS: NORMAL −2, ASSIST EASY −0.5,
/// EASY −1, HARD −5, EX HARD −8, HAZARD −10 %), play/JudgeManager.java:401.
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

/// Source: play/JudgeManager.java:244-246 (a mine damages while its lane is
/// held as it passes), play/GrooveGauge.java:63-66 (by its value in
/// percent, not reduced like a judgment), jbms-parser Section.java:513 and
/// MineNote.java (the value is the chart's number).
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
    // Not held as it passes: no damage.
    let e = play(&chart, tap_at(T + 1_000 * MS));
    assert_eq!(gauge(&e, HARD), 100 * PCT);
}

/// Source: play/BMSPlayerRule.java:68-78, :85 and jbms-parser
/// BMSModel.java:75,79: without `#TOTAL` it is `max(260, 7.605 N / (0.01 N
/// + 6.5))`, 260 for 4 notes (more in `total_scaling_matches_the_source`).
#[test]
fn absent_total_is_260() {
    // 260 % over 4 notes: a GOOD adds 32.5 %.
    let chart = taps(&[T, T + 1_000 * MS, T + 2_000 * MS, T + 3_000 * MS]);
    let e = play(&chart, tap_at(T + 100 * MS));
    assert_eq!(e.gauges[NORMAL].history[0].value.0, 5_250_000);
}

/// Source: jbms-parser BMSDecoder.java:730-743 (`if (total > 0)`, else a
/// warning and the earlier `#TOTAL` stays). The tapestry preset reads the same
/// declarations as loader version 6 did: the later `#TOTAL 0` counts, and a
/// `#TOTAL` that is not positive leaves its default, 160.
#[test]
fn zero_total_after_a_total() {
    let mut chart = taps(&[T, T + 1_000 * MS, T + 2_000 * MS, T + 3_000 * MS]);
    chart
        .meta
        .judgment_headers
        .extend([common::total(200_000), common::total(0)]);
    // 200 % over 4 notes: a PERFECT adds 50 %.
    let e = play(&chart, tap_at(T));
    assert_eq!(e.gauges[NORMAL].history[0].value.0, 70 * PCT);
    // Tapestry: 160 % over 4 notes adds 40 %.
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

// ------------------------------------------------- gauges from a set value

/// The one target of [`from_values`]'s section.
const TARGET: i64 = 11_000 * MS;

/// A chart of `n` judgeable notes, at `#RANK 3`: a tap on key 1 at
/// [`TARGET`], the one note of [`from_values`]'s section, and `n − 1` taps on
/// key 3 from 30 s, 10 ms apart, which no section reaches; with `#TOTAL` in
/// thousandths when given.
fn one_target(n: i64, total: Option<i64>) -> Chart {
    let mut b = ChartBuilder::new(BPM).tap(lane(1), TimeUs(TARGET));
    for k in 0..n - 1 {
        b = b.tap(lane(3), TimeUs(30_000 * MS + k * 10 * MS));
    }
    let mut chart = with_rank(b.build().unwrap(), Some(common::rank(3)));
    chart.meta.judgment_headers.extend(total.map(common::total));
    chart
}

/// The section [10 s, 20 s) of `chart` played from the preset's start
/// values, each `(gauge, value)` of `set` replacing one, with `events`.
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

/// Source: play/GaugeProperty.java:90 (HARD's guts `{10, 0.4}, {20, 0.5},
/// {30, 0.6}, {40, 0.7}, {50, 0.8}`), play/GrooveGauge.java:229-238 (a
/// negative change is multiplied by the first band whose bound the value
/// before it is strictly below), :207-211 (the six values include the MS),
/// :218-222 (then clamped; a gauge at 0 never changes again).
#[test]
fn hard_guts_bands_match_the_source() {
    let chart = one_target(2, None);
    // A BAD (−5 %) from each side of each band's bound.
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
    // A POOR (−10 %) and an empty POOR (−5 %) take the band too: × 0.4.
    let e = from_values(&chart, &[(HARD, 999_999)], Vec::new());
    assert_eq!(judged_at(&e), [(TARGET + MISSED, Poor)]);
    assert_eq!(gauge(&e, HARD), 599_999);
    let e = from_values(&chart, &[(HARD, 999_999)], tap_at(TARGET - 400 * MS));
    assert_eq!(empty_poors(&e.events), 1);
    assert_eq!(e.gauges[HARD].history[0].value.0, 799_999);
    // The other gauges have no bands: EX HARD at 9.99999 % loses the full
    // 8 % for a BAD.
    let e = from_values(&chart, &[(EX_HARD, 999_999)], tap_at(TARGET + 200 * MS));
    assert_eq!(gauge(&e, EX_HARD), 199_999);
    // 1 % less 2 % is clamped to 0, and HARD fails.
    let e = from_values(&chart, &[(HARD, PCT)], tap_at(TARGET + 200 * MS));
    assert_eq!(gauge(&e, HARD), 0);
    assert_eq!(e.gauges[HARD].failed_at, Some(TimeUs(TARGET + 200 * MS)));
}

/// Source: play/GaugeProperty.java:90-91 (HARD and EX HARD take
/// `LIMIT_INCREMENT`), play/GrooveGauge.java:264-270 (an increase × `max(0,
/// min(0.15, (2 × TOTAL − 320) / notes)) / 0.15`), :207-211 (once per
/// chart), play/BMSPlayerRule.java:68-78, :85 (`#TOTAL` absent: `max(260,
/// 7.605 × notes / (0.01 × notes + 6.5))`, from the whole chart's notes),
/// :260 (NORMAL's increases × `TOTAL / notes`). The gauge arithmetic is this
/// evaluator's (a known difference): each change rounded down to
/// 1/100000 %, the default `#TOTAL` to thousandths.
#[test]
fn total_scaling_matches_the_source() {
    let set = [(HARD, 50 * PCT), (EX_HARD, 50 * PCT)];
    let rise = |e: &Evaluation, g: usize| gauge(e, g) - 50 * PCT;
    // A PERFECT's increase on HARD and EX HARD: nothing up to #TOTAL 160,
    // 8/15 of it at #TOTAL 200 over 1000 notes, all of it while 2 × TOTAL −
    // 320 is at least 0.15 per note, and 3200/3201 of it just past that.
    for (n, total, increase) in [
        (1_000, Some(90_000), 0),
        (1_000, Some(159_999), 0),
        (1_000, Some(160_000), 0),
        (1_000, Some(200_000), 8_000),
        (2_133, Some(320_000), 15_000),
        (2_134, Some(320_000), 14_995),
        // Without #TOTAL: 460.909 over 1000 notes, 697.238 over 7164, the
        // fewest notes whose default limits the increase (268619/268650).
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
    // GREAT and GOOD scale alike: HARD +0.12 % and +0.03 %, EX HARD +0.06 %
    // and 0, × 8/15.
    let chart = one_target(1_000, Some(200_000));
    let e = from_values(&chart, &set, tap_at(TARGET + 40 * MS));
    assert_eq!([rise(&e, HARD), rise(&e, EX_HARD)], [6_400, 3_200]);
    let e = from_values(&chart, &set, tap_at(TARGET + 100 * MS));
    assert_eq!([rise(&e, HARD), rise(&e, EX_HARD)], [1_600, 0]);
    // Damage is not limited: a BAD at #TOTAL 90 is −5 % and −8 % from 100 %.
    let e = from_values(
        &one_target(1_000, Some(90_000)),
        &[],
        tap_at(TARGET + 200 * MS),
    );
    assert_eq!([gauge(&e, HARD), gauge(&e, EX_HARD)], [95 * PCT, 92 * PCT]);
    // NORMAL's PERFECT from 20 % adds the default #TOTAL over the notes:
    // 260 up to 337 notes, then 260.171 for 338, 460.909 for 1000; a
    // #TOTAL below 160 counts as it is.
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

// ------------------------------------------------------------ lane classes

/// A tap on the scratch and one on key 1, both at `T`, at `rank`.
fn scratch_and_key(rank: Option<JudgmentHeader>) -> Chart {
    let chart = ChartBuilder::new(BPM)
        .tap(lane(0), TimeUs(T))
        .tap(lane(1), TimeUs(T))
        .build()
        .unwrap();
    with_rank(chart, rank)
}

/// Source: play/JudgeProperty.java:24 (scratch notes: PG {-30000, 30000},
/// BD {-290000, 230000}, MS {-160000, 500000}), :27 (scratch LN ends: PG
/// 130 ms), :191-197 (the table per note type), and
/// play/JudgeManager.java:380, :494, :595 (a scratch press, release and
/// miss read the scratch's). At the absent rank's 75 %, the scratch's
/// PERFECT is ±22.5 ms, its late BAD edge 217.5 ms and its LN-end PERFECT
/// 97.5 ms, against the keys' 15, 210 and 90 ms; its empty POOR reaches
/// 160 ms behind (not scaled), the keys' 150 ms.
#[test]
fn scratch_uses_its_own_windows() {
    let chart = scratch_and_key(None);
    // A note pressed 20 ms late.
    let e = play(&chart, both_at(T + 20 * MS));
    assert_eq!(judged_on(&e, 0), [Perfect]);
    assert_eq!(judged_on(&e, 1), [Great]);
    // Its miss: 215 ms late is inside the scratch's late BAD edge and past
    // the keys'.
    let e = play(&chart, both_at(T + 215 * MS));
    assert_eq!(judged_on(&e, 0), [Bad]);
    assert_eq!(judged_on(&e, 1), [Poor]);
    // An empty POOR 155 ms after a judged note, carrying its deviation
    // from it.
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
    // A long note's end, released 95 ms before it.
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

/// Source: play/BMSPlayerRule.java:62 (`#RANK 4` takes NORMAL's fifth rate,
/// 125, play/JudgeProperty.java:210) and :63 (`#DEFEXRANK n` is
/// `n × 75 / 100` %, 75 being `#RANK 2`'s rate), then each edge
/// `edge × rate / 100` (play/JudgeProperty.java:234). The percentage is
/// not truncated to an integer here (a known difference,
/// [`defexrank_scales_by_its_exact_percentage`]).
#[test]
fn defexrank_and_rank_4_scale_like_the_source() {
    // The keys' PERFECT edge (20 ms) at 125, 75, 76.5, 150 and 90.375 %.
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
    // The scratch's PERFECT (30 ms) at #RANK 4: 37.5 ms, where the keys'
    // is 25 ms.
    let chart = scratch_and_key(Some(common::rank(4)));
    let e = play(&chart, both_at(T + 37_500));
    assert_eq!(
        (judged_on(&e, 0), judged_on(&e, 1)),
        (vec![Perfect], vec![Great])
    );
    let e = play(&chart, both_at(T + 37_501));
    assert_eq!(judged_on(&e, 0), [Great]);
}

/// Known difference (the preset module): `#DEFEXRANK n` scales every edge
/// by `n × 75 / 100` % as it is. The source stores that percentage as an
/// `int` (play/BMSPlayerRule.java:59-65, under a TODO), so it truncates it
/// first: `#DEFEXRANK 101` is 75 % there (PERFECT ±15 ms) and 75.75 % here
/// (±15.15 ms). `#DEFEXRANK 1` is 0.75 % here (the keys' PERFECT ±150 µs,
/// the scratch's ±225 µs); there its 0 becomes 100 % when the song data
/// validates the chart again (song/SongData.java:150).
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

/// Source: play/JudgeProperty.java:234: each edge scales on its own, so
/// flooring can tie two of them. Only a preset's own table must ascend
/// (design.md "Evaluation Stages").
#[test]
fn derived_edges_may_tie() {
    let style = rules::beatoraja_style();
    let dev = device(&[0]);
    // Edges of 1 to 4 µs at #RANK 0 (25 %): PERFECT, GREAT and GOOD floor
    // to 0, BAD to 1.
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
    // A preset's own table that does not ascend is refused.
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

/// Known difference (the preset module, the note scan's far end): a press
/// looks at the notes inside its lane class's own BAD window and empty POOR
/// range here. The source scans up to the farthest early edge of the scaled
/// note and scratch tables with their MS pairs and stops at a note exactly
/// that far (play/JudgeManager.java:189-196, :387-389). So when no note is
/// judged by the press, a note exactly 500 ms ahead makes an empty POOR
/// there only once a scaled early BAD edge passes 500 ms: at
/// `#DEFEXRANK 292` (219 %, the scratch's 503.7 ms) but not at
/// `#DEFEXRANK 288` (216 %, 496.8 ms). Here it does at both, judged or not.
#[test]
fn a_note_500_ms_ahead_makes_an_empty_poor_at_every_scale() {
    let scratch = |n| {
        let chart = ChartBuilder::new(BPM)
            .tap(lane(0), TimeUs(T))
            .build()
            .unwrap();
        with_rank(chart, Some(common::defexrank(n)))
    };
    // A judged scratch note: the first press judges it BAD 501 ms early, the
    // second is exactly 500 ms before it.
    let presses = vec![
        press(T - 501 * MS, 0, 0),
        release(T - 501 * MS + 10, 0, 0),
        press(T - 500 * MS, 0, 0),
        release(T - 500 * MS + 10, 0, 0),
    ];
    let e = play(&scratch(292), presses.clone());
    assert_eq!(judged_at(&e), [(T - 501 * MS, Bad)]);
    assert_eq!(empty_poors(&e.events), 1);
    // At 216 % no press 501 ms early judges it; the one 500 ms early is an
    // empty POOR on the unjudged note.
    let e = play(&scratch(288), presses);
    assert!(judgments(&e.events).iter().all(|j| j.3.is_none()));
    assert_eq!(empty_poors(&e.events), 1);
    // An unjudged key note exactly 500 ms ahead, outside its BAD window
    // (481.8 ms at 219 %), at either scale.
    for n in [288, 292] {
        let chart = taps_ranked(&[T], Some(common::defexrank(n)));
        assert_eq!(
            empty_poors(&play(&chart, tap_at(T - 500 * MS)).events),
            1,
            "#DEFEXRANK {n}"
        );
    }
}

/// Known difference (the preset module, the note scan's far end): at
/// `#DEFEXRANK 292` (219 %) the scratch's early BAD edge, 503.7 ms, is the
/// source's scan bound, at which it stops (play/JudgeManager.java:387-389,
/// the bound :189-196), so a scratch press exactly 503.7 ms early judges
/// nothing there. Here the scratch's own BAD window, edges included, makes
/// it BAD. The note is past the 500 ms empty POOR range either way.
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

/// Known difference (the preset module): the source plays any scale its
/// `int` arithmetic gives (play/BMSPlayerRule.java:63), while every edge
/// here stays within 2^32 µs. `#DEFEXRANK 1974697` scales by
/// 1 481 022.75 %, taking the scratch's 290 ms late edge to
/// 4 294 965 975 µs; `1974698` scales by 1 481 023.5 % and passes 2^32 µs.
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
