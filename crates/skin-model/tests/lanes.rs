//! The lanes widget on the simple skin's geometry at 1920×1080 with the
//! author's layout: the simple skin's tests ported with their literal
//! values (crates/render/src/simple.rs), then cropping, the covers, the
//! scratch side, the lane width, section targets, the ring-out, both
//! budgets and the load errors. Parts are told apart by their uv.

mod lanes_support;
mod play_support;

use bms_model::{Chart, ChartBuilder, Lane, TimeUs};
use eval::{JudgeEvent, JudgeEventKind, Section};
use lanes_support::{
    BAR, BODY_OFF, BODY_ON, COVER, HEAD, HIDDEN, LIFT, LINE, MINE, NOTE, TAIL, WHITE, bar_group,
    bound, cover_image, image, in_column, in_lane, in_region, lanes_element, lanes_skin, moving,
    paint, quads_of, rects, simple, skin_with, skin_with_widgets, still,
};
use play_support::{GAUGES, Harness, MS, REGIONS, ev, full, hold_ended, judged, lane, ln_held};
use rules::Judgment;
use skin_model::{
    Attempt, Bind, Canvas, CoverMotion, CoverTrim, Fill, Fit, Follow, Gain, LANE_QUADS,
    LANE_RESERVED, LANE_VISITS, LanePart, LaneView, LanesDef, LanesError, Layout, LoadError,
    MAX_COORD, Place, PlayContext, QuadBatch, Region, Scale, Side, Skin, SkinDef,
};

/// 150 BPM, in thousandths.
const BPM: i64 = 150_000;

fn harness(chart: &Chart) -> Harness {
    Harness::new(lanes_skin(simple()), chart, &full(0))
}

#[test]
fn note_on_the_line_and_at_the_top() {
    // 150 BPM over 600 ms: 1.5 beats on 800 px. A note at the line is
    // centered on y = 880; one exactly 600 ms ahead is centered on the
    // lane top (80) and shows its lower half, 80..88.
    let chart = ChartBuilder::new(BPM)
        .tap(lane(3), TimeUs(1_000 * MS))
        .build()
        .unwrap();
    let mut h = harness(&chart);
    h.frame(1_000, &[]);
    assert_eq!(in_lane(&h, NOTE, lane(3)), [[384.0, 872.0, 64.0, 16.0]]);
    h.frame(400, &[]);
    assert_eq!(in_lane(&h, NOTE, lane(3)), [[384.0, 80.0, 64.0, 8.0]]);
    // 6 ms earlier the note sits 8 px higher (800 px / 600 ms), wholly
    // above the lane.
    h.frame(394, &[]);
    assert_eq!(in_lane(&h, NOTE, lane(3)), Vec::<[f32; 4]>::new());
}

#[test]
fn the_lane_assists_draw_bands_marks_and_guides_only_when_on() {
    let chart = ChartBuilder::new(BPM)
        .tap(lane(3), TimeUs(1_000 * MS))
        .bpm(TimeUs(2_000 * MS), 300_000)
        .stop(TimeUs(2_500 * MS), TimeUs(200 * MS))
        .build()
        .unwrap();
    let on = PlayContext {
        lane_assist: lanes_support::ASSISTED,
        ..full(0)
    };
    let run = |ctx: &PlayContext<'_>| {
        let mut h = Harness::new(
            lanes_skin(lanes_support::assisted(simple(), 879)),
            &chart,
            ctx,
        );
        h.notes.set_done(lane(3), 0);
        h
    };
    let (mut h, mut off) = (run(&on), run(&full(0)));
    let bands = |h: &Harness| -> Vec<skin_model::Quad> {
        quads_of(h, WHITE)
            .into_iter()
            .filter(|q| skin_model::AREA_COLORS.contains(&q.color))
            .collect()
    };
    h.frame(500, &[]);
    off.frame(500, &[]);
    let drawn = bands(&h);
    assert_eq!(drawn.len(), 40);
    assert!(bands(&off).is_empty());
    let lane3: Vec<_> = drawn.iter().filter(|q| q.rect[0] == 384.0).collect();
    let colors: Vec<_> = lane3.iter().map(|q| q.color).collect();
    let mut wide_first = skin_model::AREA_COLORS;
    wide_first.reverse();
    assert_eq!(colors, wide_first);
    let near = |a: [f32; 4], b: [f32; 4]| a.iter().zip(b).all(|(x, y)| (x - y).abs() < 1e-3);
    let perfect = lane3[4].rect;
    assert!(
        near(perfect, [384.0, 880.0 - 80.0 / 3.0, 64.0, 160.0 / 3.0]),
        "{perfect:?}"
    );
    let empty_poor = lane3[0].rect;
    assert!(
        near(
            empty_poor,
            [384.0, 880.0 - 1_000.0 / 3.0, 64.0, 80.0 + 1_000.0 / 3.0]
        ),
        "{empty_poor:?}"
    );
    // The judged tap stays drawn, dimmed, until its time.
    h.frame(950, &[]);
    off.frame(950, &[]);
    let dim = skin_model::MARK_DIM;
    let marked = quads_of(&h, NOTE);
    assert_eq!(marked.len(), 1);
    assert_eq!(marked[0].color, [dim, dim, dim, 1.0]);
    assert!(quads_of(&off, NOTE).is_empty());
    h.frame(1_001, &[]);
    assert!(quads_of(&h, NOTE).is_empty());
    // The BPM change's and the STOP's guides; the chart has no bar lines.
    for at in [2_000, 2_600] {
        h.frame(at, &[]);
        off.frame(at, &[]);
        assert!(rects(&h, BAR).contains(&[160.0, 879.0, 544.0, 2.0]), "{at}");
        assert!(rects(&off, BAR).is_empty(), "{at}");
    }
}

/// A long note's parts in `l`: active body, inactive body, tail and head.
fn long_parts(h: &Harness, l: Lane) -> [Vec<[f32; 4]>; 3] {
    let mut caps = in_lane(h, TAIL, l);
    caps.extend(in_lane(h, HEAD, l));
    [in_lane(h, BODY_ON, l), in_lane(h, BODY_OFF, l), caps]
}

fn event(at: i64, kind: JudgeEventKind) -> JudgeEvent {
    JudgeEvent {
        seq: 0,
        time: TimeUs(at),
        origin: None,
        kind,
    }
}

/// A long note on key 2 from 1 s to 1.3 s.
fn long_note() -> Chart {
    ChartBuilder::new(BPM)
        .long(lane(2), TimeUs(1_000 * MS), TimeUs(1_300 * MS))
        .build()
        .unwrap()
}

#[test]
fn a_long_note_stays_drawn_whatever_its_judgment_in_its_state() {
    // Displayed at 1.15 s, 800 px per 600 ms: the head 150 ms past the
    // line is pinned to it (y 880), the tail 150 ms ahead at y 680. The
    // body from 680 to 880 is active only while its head was pressed and
    // the lane stays held, whatever the judgment.
    let chart = long_note();
    let caps = vec![[320.0, 672.0, 64.0, 16.0], [320.0, 872.0, 64.0, 16.0]];
    let body = vec![[320.0, 680.0, 64.0, 200.0]];
    let none = Vec::<[f32; 4]>::new();
    let ln = |at: i64, judgment, deviation, release| {
        ev(at, judged(2, 0, judgment, deviation, release, 1))
    };
    let cases: [(&str, Vec<JudgeEvent>, bool); 6] = [
        ("never pressed", vec![], false),
        (
            "head missed",
            vec![ln(1_180, Judgment::Poor, None, None)],
            false,
        ),
        (
            "held",
            vec![ev(1_000, ln_held(2, 0, Judgment::Great))],
            true,
        ),
        (
            "released early",
            vec![
                ev(1_000, ln_held(2, 0, Judgment::Great)),
                ev(1_100, hold_ended(2, 0)),
                ln(1_100, Judgment::Bad, Some(0), Some(-200)),
            ],
            false,
        ),
        (
            "a BAD head decided at its press",
            vec![ln(850, Judgment::Bad, Some(-150), None)],
            true,
        ),
        (
            "a BAD head released",
            vec![
                ln(850, Judgment::Bad, Some(-150), None),
                ev(1_100, hold_ended(2, 0)),
            ],
            false,
        ),
    ];
    for (name, effects, active) in cases {
        let mut h = harness(&chart);
        h.frame(1_150, &effects);
        let expected = if active {
            [body.clone(), none.clone(), caps.clone()]
        } else {
            [none.clone(), body.clone(), caps.clone()]
        };
        assert_eq!(long_parts(&h, lane(2)), expected, "{name}");
    }
    // Before its head reaches the line, the head is drawn where it is:
    // at 0.85 s the head is 150 ms ahead (y 680) and the tail 450 ms
    // (y 280).
    let mut h = harness(&chart);
    h.frame(850, &[]);
    assert_eq!(
        long_parts(&h, lane(2)),
        [
            none.clone(),
            vec![[320.0, 280.0, 64.0, 400.0]],
            vec![[320.0, 272.0, 64.0, 16.0], [320.0, 672.0, 64.0, 16.0]]
        ]
    );
    // A tap still disappears when judged.
    let tap = ChartBuilder::new(BPM)
        .tap(lane(3), TimeUs(1_000 * MS))
        .build()
        .unwrap();
    let mut h = harness(&tap);
    h.frame(
        1_000,
        &[ev(1_000, judged(3, 0, Judgment::Great, Some(0), None, 1))],
    );
    assert!(in_lane(&h, NOTE, lane(3)).is_empty());
}

#[test]
fn a_held_long_notes_judgment_leaves_it_drawn_inactive() {
    // The lane parts of the simple skin's test of the same name (its
    // feedback is the reducer's, tests/reducer.rs).
    let chart = long_note();
    let mut h = harness(&chart);
    h.frame(1_000, &[ev(1_000, ln_held(2, 0, Judgment::Great))]);
    let [active, _, _] = long_parts(&h, lane(2));
    assert_eq!(active.len(), 1);
    let released = ev(1_250, hold_ended(2, 0));
    let judged = ev(1_250, judged(2, 0, Judgment::Good, Some(0), Some(-50), 1));
    h.frame(1_250, &[released, judged]);
    let [active, inactive, caps] = long_parts(&h, lane(2));
    assert!(active.is_empty());
    assert_eq!(inactive.len(), 1);
    assert_eq!(caps.len(), 2);
}

/// The long note's parts drawn at `now` (µs) with `offset`, after
/// `effects`.
fn drawn(chart: &Chart, now: i64, offset: i64, effects: &[JudgeEvent]) -> usize {
    let mut h = harness(chart);
    h.offset = TimeUs(offset);
    h.frame_us(now, effects);
    long_parts(&h, lane(2)).iter().map(Vec::len).sum()
}

/// The events the evaluator emits up to logic time `to` for key 2
/// pressed at `press` and released at `release` (µs), with the tapestry
/// preset and one keyboard source.
fn evaluated(chart: &Chart, press: i64, release: i64, to: i64) -> Vec<JudgeEvent> {
    let device = eval::DeviceProfile {
        sources: vec![eval::SourceProfile {
            input_offset: TimeUs(0),
            bindings: vec![eval::Binding {
                control: eval::ControlId(2),
                lane: lane(2),
            }],
            axes: Vec::new(),
        }],
    };
    let preset = rules::tapestry();
    let key = |at: i64, value: i32| eval::PhysicalInputEvent {
        received: TimeUs(at),
        source: eval::SourceId(0),
        kind: eval::InputKind::Control {
            control: eval::ControlId(2),
            value,
        },
    };
    let mut ev = eval::Evaluator::new(
        chart,
        &preset,
        bms_model::LnMode::Ln,
        &device,
        &eval::InputStart::default(),
        None,
        4,
    )
    .unwrap();
    ev.push_input(key(press, 1)).unwrap();
    ev.push_input(key(release, 0)).unwrap();
    let mut out = Vec::new();
    ev.advance_to(TimeUs(to), &mut out).unwrap();
    out
}

#[test]
fn a_long_note_turns_inactive_at_its_logic_end_while_its_tail_still_shows() {
    // The long note from 1 s to 1.3 s, drawn with a display offset of
    // −100 ms, so its tail is still 100 ms ahead of the line when its
    // logic end passes. A GOOD-or-better head (on time) and a BAD head
    // (150 ms early), each released exactly at the end or held through
    // it (released at 1.5 s, judged by the end deadline): the body is
    // active at logic 1.29 s, and inactive from the logic end on, with
    // the tail drawn (at 1.31 s, 90 ms ahead: y 760).
    let chart = long_note();
    let end = 1_300 * MS;
    let tail = [320.0, 752.0, 64.0, 16.0];
    for press in [1_000 * MS, 850 * MS] {
        for release in [end, 1_500 * MS] {
            for (now, active) in [(end - 10 * MS, true), (end, false), (end + 10 * MS, false)] {
                let effects = evaluated(&chart, press, release, now);
                let mut h = harness(&chart);
                h.offset = TimeUs(-100 * MS);
                h.frame_us(now, &effects);
                let [on, off, caps] = long_parts(&h, lane(2));
                let case = format!("press {press}, release {release}, at {now}");
                assert_eq!(
                    (on.len(), off.len()),
                    (usize::from(active), usize::from(!active)),
                    "{case}"
                );
                if now == end + 10 * MS {
                    assert_eq!(caps[0], tail, "{case}");
                }
            }
        }
    }
}

/// The long notes' parts in `l` drawn at `now` (µs), after the events the
/// evaluator emits up to then for key 2 pressed at `press` and released at
/// `release`.
fn played(chart: &Chart, l: u8, press: i64, release: i64, now: i64) -> [Vec<[f32; 4]>; 3] {
    let effects = evaluated(chart, press, release, now);
    let mut h = harness(chart);
    h.frame_us(now, &effects);
    long_parts(&h, lane(l))
}

#[test]
fn a_long_note_is_drawn_until_its_end_active_only_while_held() {
    // Key 2's long note from 1 s to 2 s, and key 3's from 1.3 s to 2.3 s,
    // never pressed. Played with real evaluator events, key 2's body is
    // drawn at each check time, active or inactive, whatever its judgment.
    let chart = ChartBuilder::new(BPM)
        .long(lane(2), TimeUs(1_000 * MS), TimeUs(2_000 * MS))
        .long(lane(3), TimeUs(1_300 * MS), TimeUs(2_300 * MS))
        .build()
        .unwrap();
    let end = 2_000 * MS;
    // (case, press, release, [(at, active)]), in ms.
    type Case = (&'static str, i64, i64, &'static [(i64, bool)]);
    let cases: [Case; 6] = [
        (
            "a missed head",
            2_500,
            2_550,
            &[(1_170, false), (1_200, false), (1_900, false)],
        ),
        (
            "a BAD head released before the end",
            850,
            1_400,
            &[
                (849, false),
                (850, true),
                (1_399, true),
                (1_400, false),
                (1_900, false),
            ],
        ),
        (
            "a BAD head held through its end",
            850,
            2_500,
            &[(850, true), (1_999, true)],
        ),
        (
            "a release before the end",
            1_000,
            1_400,
            &[(1_399, true), (1_400, false), (1_900, false)],
        ),
        (
            "released at its end",
            1_000,
            2_000,
            &[(1_000, true), (1_999, true)],
        ),
        (
            "held through its end",
            1_000,
            2_500,
            &[(1_000, true), (1_999, true)],
        ),
    ];
    for (name, press, release, checks) in cases {
        let (press, release) = (press * MS, release * MS);
        for &(at, active) in checks {
            let at = at * MS;
            let [on, off, caps] = played(&chart, 2, press, release, at);
            assert_eq!(
                (on.len(), off.len()),
                (usize::from(active), usize::from(!active)),
                "{name} at {at}"
            );
            assert!(!caps.is_empty(), "{name} at {at}");
            // Key 3's long note is drawn as without any effect.
            let mut h = harness(&chart);
            h.frame_us(at, &[]);
            let plain = long_parts(&h, lane(3));
            assert!(!plain[1].is_empty(), "{name} at {at}");
            assert_eq!(
                played(&chart, 3, press, release, at),
                plain,
                "{name} at {at}"
            );
        }
        // At its end the tail is on the line with both caps and no body;
        // once the end passes the line nothing is drawn.
        let [on, off, caps] = played(&chart, 2, press, release, end);
        assert_eq!((on.len(), off.len(), caps.len()), (0, 0, 2), "{name}");
        let past = played(&chart, 2, press, release, end + 1);
        assert_eq!(past, <[Vec<[f32; 4]>; 3]>::default(), "{name}");
    }
}

#[test]
fn a_long_note_is_culled_once_its_tail_passes_below_the_line() {
    let chart = long_note();
    let end = 1_300 * MS;
    // Before the crossing: body and caps; at it, the tail on the line and
    // no body left: both caps; 1 µs after: nothing, judged or not.
    assert_eq!(drawn(&chart, end - 1, 0, &[]), 3);
    assert_eq!(drawn(&chart, end, 0, &[]), 2);
    assert_eq!(drawn(&chart, end + 1, 0, &[]), 0);
    let held = [ev(1_000, ln_held(2, 0, Judgment::Great))];
    assert_eq!(drawn(&chart, end, 0, &held), 2);
    assert_eq!(drawn(&chart, end + 1, 0, &held), 0);
    // The display offset moves the crossing: 150 ms later on screen, so
    // 150 ms earlier on the frame's clock.
    let offset = 150 * MS;
    assert_eq!(drawn(&chart, end - offset, offset, &[]), 2);
    assert_eq!(drawn(&chart, end - offset + 1, offset, &[]), 0);
    // A STOP of 200 ms at the end holds the tail on the line for it.
    let stopped = ChartBuilder::new(BPM)
        .long(lane(2), TimeUs(1_000 * MS), TimeUs(end))
        .stop(TimeUs(end), TimeUs(200 * MS))
        .build()
        .unwrap();
    assert_eq!(drawn(&stopped, end - 1, 0, &[]), 3);
    assert_eq!(drawn(&stopped, end + 100 * MS, 0, &[]), 2);
    assert_eq!(drawn(&stopped, end + 200 * MS, 0, &[]), 2);
    assert_eq!(drawn(&stopped, end + 200 * MS + 1, 0, &[]), 0);
}

#[test]
fn dense_notes_below_a_pixel_stay_bounded_by_the_batch() {
    // 3 000 taps 100 µs apart in each of two lanes: at 800 px per 600 ms
    // they are 0.1333 px apart, and 6 000 are visible.
    let mut b = ChartBuilder::new(BPM);
    for i in 0..3_000 {
        b = b.tap(lane(1), TimeUs(1_000 * MS + i * 100));
        b = b.tap(lane(7), TimeUs(1_000 * MS + i * 100));
    }
    let chart = b.build().unwrap();
    let mut h = harness(&chart);
    h.batch = QuadBatch::with_capacity(4_000, 4_000);
    h.frame(1_000, &[]);
    assert!(h.batch.is_full());
    assert!(h.batch.dropped() >= 1);
    let lane1 = in_lane(&h, NOTE, lane(1));
    assert_eq!(lane1.len(), 3_000);
    let gap = lane1[0][1] - lane1[1][1];
    assert!((gap - 800.0 / 6_000.0).abs() < 1e-3, "gap {gap}");
    // The skin's own capacity holds the lane budget.
    h.batch = QuadBatch::with_capacity(h.skin.quad_capacity(), h.skin.run_capacity());
    h.frame(1_000, &[]);
    assert_eq!(h.batch.dropped(), 0);
    assert_eq!(in_lane(&h, NOTE, lane(7)).len(), 3_000);
}

/// Loads BMS `text` as a session does: the loader, then the validation of
/// its output (the session's transform at 1× is the identity).
fn loaded(text: &str) -> Chart {
    let dir = tempfile::tempdir().unwrap();
    let opts = bms_parser::LoadOptions::default();
    let chart = bms_parser::load_bms(text.as_bytes(), dir.path(), &opts)
        .unwrap()
        .chart;
    chart.validate().unwrap();
    chart
}

/// The bar lines wholly inside the lanes (y from 80 to 960).
fn bars(h: &Harness) -> Vec<[f32; 4]> {
    rects(h, BAR)
        .into_iter()
        .filter(|r| r[1] >= 80.0 && r[1] + r[3] <= 960.0)
        .collect()
}

#[test]
fn loaded_notes_and_bar_lines_sit_at_their_exact_beats() {
    // 1/32-beat measures at 1,248,800 BPM: measure k starts at beat
    // k/32, k × 1.5014416... µs, so its notes sound on floored µs (1, 3,
    // 4, ...). Taps on key 1 at measures 1-6, a long note on key 2 from
    // measure 2 to 5, a last tap on key 3 at measure 9.
    let mut text = String::from("#BPM 1248800\n#LNTYPE 1\n#WAV01 a.wav\n");
    for m in 0..=9 {
        text.push_str(&format!("#{m:03}02:0.0078125\n"));
    }
    for m in 1..=6 {
        text.push_str(&format!("#{m:03}11:01\n"));
    }
    text.push_str("#00252:01\n#00552:01\n#00913:01\n");
    let chart = loaded(&text);
    let mut h = harness(&chart);
    // The playhead at 1 µs, H 20: the 800 px lane holds 4 / 20 beat, so
    // a measure (1/32 beat) is 125 px.
    h.view.gain = Gain::new(20, 1);
    h.frame_us(1, &[]);
    // By hand: the exact playhead meets measure 1's note at its judgment
    // µs, its floored time 1 µs, so measure 1 is on the line, where
    // sampling the scroll map at 1 µs would put it 0.5014 µs of scroll
    // above; measure k is k - 1 measures, 125 px each, above it.
    let y = |k: i32| 880.0 - 125.0 * f64::from(k - 1);
    assert!((y(2) - 755.0).abs() < 1e-9);
    let centers = |rects: Vec<[f32; 4]>| -> Vec<f64> {
        rects.iter().map(|r| f64::from(r[1] + r[3] / 2.0)).collect()
    };
    let close = |got: Vec<f64>, want: Vec<f64>| {
        assert_eq!(got.len(), want.len(), "{got:?} vs {want:?}");
        for (g, w) in got.iter().zip(&want) {
            assert!((g - w).abs() < 1e-3, "{got:?} vs {want:?}");
        }
    };
    close(
        centers(in_lane(&h, NOTE, lane(1))),
        (1..=6).map(y).collect(),
    );
    // The long note's end cap (measure 5), then its head (measure 2).
    let mut caps = in_lane(&h, TAIL, lane(2));
    caps.extend(in_lane(&h, HEAD, lane(2)));
    close(centers(caps), vec![y(5), y(2)]);
    // Bar lines 1-7 lie wholly inside the lanes (y from 80 to 960).
    close(centers(bars(&h)), (1..=7).map(y).collect());
}

#[test]
fn bar_lines_of_equal_measures_are_drawn_evenly() {
    // 1/32-beat measures at 1,248,800 BPM last 1.5014... µs each, so
    // their floored times step by 1 or 2 µs; their positions are exactly
    // a 32nd of a beat apart, 125 px at H 20 on the 800 px lane.
    let mut text = String::from("#BPM 1248800\n#WAV01 a.wav\n");
    for m in 0..=64 {
        text.push_str(&format!("#{m:03}02:0.0078125\n"));
    }
    text.push_str("#06411:01\n");
    let chart = loaded(&text);
    let mut h = harness(&chart);
    h.view.gain = Gain::new(20, 1);
    h.frame_us(40, &[]);
    let ys: Vec<f32> = bars(&h).iter().map(|r| r[1]).collect();
    assert!(ys.len() >= 6, "{ys:?}");
    for w in ys.windows(2) {
        let gap = w[0] - w[1];
        assert!((gap - 125.0).abs() < 1e-2, "{ys:?}");
    }
}

#[test]
fn drawn_notes_are_those_whose_span_meets_the_visible_range() {
    // 150 BPM: a beat is 400 ms, 1.5 beats over 800 px at 600 ms. Taps
    // every sixteenth beat on key 1 for 8 measures; a long note on key 2
    // from measure 1 to measure 6; a tap on key 3 in measure 7.
    let mut text = String::from("#BPM 150\n#LNTYPE 1\n#WAV01 a.wav\n");
    let sixteenths = "01".repeat(64);
    for m in 0..8 {
        text.push_str(&format!("#{m:03}11:{sixteenths}\n"));
    }
    text.push_str("#00152:01\n#00652:01\n#00713:01\n");
    let chart = loaded(&text);
    let mut h = harness(&chart);
    // Display at 3.31 s, beat 8.275: the judgment line is past measure
    // 2's start and the long note covers the lanes.
    h.frame(3_310, &[]);
    // Independently: tap k sits at k/16 beat; its center is drawn 800 px
    // per 1.5 beats above the line for each beat ahead, and it shows
    // while its center is within half a note of the lanes.
    let playhead = 8.275;
    let expected = (0..8 * 64)
        .filter(|&k| {
            let ahead = f64::from(k) / 16.0 - playhead;
            let y = 880.0 - ahead * 800.0 / 1.5;
            y > 80.0 - 8.0 && y < 960.0 + 8.0
        })
        .count();
    assert!(expected > 20);
    assert_eq!(in_lane(&h, NOTE, lane(1)).len(), expected);
    // The long note's head has passed the line, so it is pinned there:
    // its body runs from the lane top to the line, under its head cap.
    assert_eq!(in_lane(&h, BODY_OFF, lane(2)), [[320.0, 80.0, 64.0, 800.0]]);
    assert_eq!(
        in_lane(&h, HEAD, lane(2)),
        [[320.0, 880.0 - 8.0, 64.0, 16.0]]
    );
    assert!(in_lane(&h, NOTE, lane(3)).is_empty());
}

/// The gain scales the original lane: at `H` a measure of four beats
/// takes `1 / H` of it, whatever the tempo.
#[test]
fn the_gain_scales_the_original_lane() {
    let chart = ChartBuilder::new(BPM).build().unwrap();
    let at = chart.scroll.position_at(TimeUs(0));
    let beat = (1_u128 << 80) as f64;
    for (num, den, px_per_beat) in [(1, 1, 200.0), (20, 1, 4_000.0), (1, 100, 2.0)] {
        let s = Scale::from_gain(at, Gain::new(num, den).unwrap(), 800.0, 880.0);
        assert!(
            (s.px_per_pos * beat - px_per_beat).abs() < 1e-9,
            "{num}/{den}"
        );
        assert_eq!(s.at_line, at);
    }
}

/// The readouts are fields only: a frame with every source projection,
/// variant and native value known draws the same quads, drops the same
/// and holds the same bytes as one with none known.
#[test]
fn readout_fields_add_no_visits_or_quads() {
    use skin_model::{DurationRatio, FrameReadouts, NativeReadouts};
    let chart = ChartBuilder::new(BPM)
        .tap(lane(3), TimeUs(1_000 * MS))
        .long(lane(2), TimeUs(1_000 * MS), TimeUs(1_300 * MS))
        .bar(TimeUs(1_200 * MS))
        .build()
        .unwrap();
    let run = |readouts: FrameReadouts| {
        let mut h = harness(&chart);
        h.readouts = Some(readouts);
        h.frame(900, &[]);
        let drawn = [NOTE, HEAD, BODY_OFF, BAR, LINE].map(|p| rects(&h, p).len());
        let quads = h.batch.quads().to_vec();
        (drawn, quads, h.batch.dropped(), h.play.resident_bytes())
    };
    let d = Some(DurationRatio {
        numerator: 1_005,
        denominator: 2,
    });
    let known = FrameReadouts {
        bpm_current_x100: Some(15_000),
        hispeed_x100: Some(320),
        duration: d,
        duration_variants: [d; 8],
        native: NativeReadouts {
            duration: d,
            target_green: Some(300),
            floating: true,
        },
        ..FrameReadouts::UNAVAILABLE
    };
    let none = run(FrameReadouts::UNAVAILABLE);
    assert!(none.0.iter().all(|&n| n > 0), "{:?}", none.0);
    assert_eq!(run(known), none);
    // At the visit budget exactly: `LANE_VISITS` judged taps in view, all
    // visited and none drawn, end the visits with nothing dropped, and one
    // tap more is dropped once; a readout spending a visit or a quad of the
    // lanes would drop one more either way.
    let per_lane = i64::from(LANE_VISITS) / 8;
    let mut effects = Vec::new();
    for l in Lane::all() {
        for n in 0..per_lane {
            let n = usize::try_from(n).unwrap();
            let l = u8::try_from(l.index()).unwrap();
            effects.push(ev(0, judged(l, n, Judgment::Great, Some(0), None, 1)));
        }
    }
    for (extra, dropped) in [(0, 0), (1, 1)] {
        for readouts in [FrameReadouts::UNAVAILABLE, known] {
            let mut h = Harness::new(budget_skin(), &taps(per_lane, 250, extra), &full(0));
            h.readouts = Some(readouts);
            h.frame(1_000, &effects);
            assert!(rects(&h, NOTE).is_empty());
            assert_eq!(h.batch.dropped(), dropped, "{extra} more, {readouts:?}");
        }
    }
}

#[test]
fn effects_for_unknown_notes_are_ignored() {
    let chart = ChartBuilder::new(BPM)
        .tap(lane(5), TimeUs(1_000 * MS))
        .build()
        .unwrap();
    let mut h = harness(&chart);
    let stray = event(
        500 * MS,
        JudgeEventKind::MineHit {
            lane: lane(5),
            note: 4_000,
        },
    );
    h.frame(700, &[stray]);
    assert_eq!(in_lane(&h, NOTE, lane(5)).len(), 1);
}

#[test]
fn display_offset_moves_notes() {
    // The lane 3 note is 200 ms ahead of 1 s but 50 ms ahead of the
    // display time: 66.67 px above the line.
    let chart = ChartBuilder::new(BPM)
        .tap(lane(3), TimeUs(1_200 * MS))
        .tap(lane(6), TimeUs(1_000 * MS))
        .build()
        .unwrap();
    let mut h = harness(&chart);
    h.offset = TimeUs(150 * MS);
    h.frame(1_000, &[]);
    let note = in_lane(&h, NOTE, lane(3));
    assert_eq!(note.len(), 1);
    assert!((note[0][1] + 8.0 - (880.0 - 200.0 / 3.0)).abs() < 1e-3);
}

// Source: SF-029
#[test]
fn the_lanes_stand_still_through_ready_where_play_starts() {
    // 150 BPM: a tap 200 ms in, measure 0's bar line at 0 and measure 1's
    // at 1.6 s, with a 15 ms display offset. Before chart time 0 the notes
    // and bar lines draw as at chart time 0, plus the offset, while the
    // beat keeps the display time's own sample; they move on from there.
    // READY lasts the 1 s lead-in.
    let chart = loaded("#BPM 150\n#WAV01 a.wav\n#00011:0001000000000000\n");
    let mut h = Harness::new(lanes_skin(simple()), &chart, &full(1_000));
    h.offset = TimeUs(15 * MS);
    let mut drawn = |now: i64| {
        h.frame_us(now, &[]);
        (
            h.play.lane_position(),
            h.play.display_position(),
            in_lane(&h, NOTE, lane(1)),
            rects(&h, BAR),
        )
    };
    let start = drawn(0);
    assert_eq!(start.0, playhead_at(&chart, 15 * MS));
    assert_eq!(start.0, start.1);
    assert_eq!(start.2.len(), 1);
    assert!(!start.3.is_empty());
    for now in [-1_000 * MS, -500 * MS, -1] {
        let ready = drawn(now);
        assert_eq!(
            (ready.0, &ready.2, &ready.3),
            (start.0, &start.2, &start.3),
            "{now}"
        );
        assert!(
            ready.1 < start.0,
            "{now}: the beat's sample is the display time's"
        );
    }
    // 16 ms in, the tap has come 16 ms of 600 nearer the line on the 800
    // px lane: no jump at the start.
    let moved = drawn(16 * MS);
    let dy = moved.2[0][1] - start.2[0][1];
    assert!((dy - 16.0 * 800.0 / 600.0).abs() < 1e-3, "{dy}");
}

/// The exact playhead's position for `chart` at `at` µs.
fn playhead_at(chart: &Chart, at: i64) -> bms_model::Position {
    skin_model::ExactPlayhead::prepare(chart, None)
        .unwrap()
        .position_at(TimeUs(at))
}

#[test]
fn the_culling_range_follows_the_tallest_part() {
    // A tap, a mine and a bar line 615 ms ahead: at 800 px per 600 ms
    // their centres are 20 px above the top (80). Made 64 tall, each
    // reaches 12 px into the lanes, so a note is drawn cut to [80, 92],
    // though a padding of half the default note (8) would have culled it,
    // and the bar whole: its window is its own, not the notes'.
    let at = TimeUs(1_600 * MS);
    let chart = ChartBuilder::new(BPM)
        .tap(lane(3), at)
        .mine(lane(5), at, 10)
        .bar(at)
        .build()
        .unwrap();
    let tall = |set: fn(&mut LanesDef)| {
        let mut def = simple();
        set(&mut def);
        let mut h = Harness::new(lanes_skin(def), &chart, &full(0));
        h.frame(985, &[]);
        h
    };
    let h = tall(|d| d.note_h = 64);
    assert_eq!(in_lane(&h, NOTE, lane(3)), [[384.0, 80.0, 64.0, 12.0]]);
    let h = tall(|d| d.mine_h = 64);
    assert_eq!(in_lane(&h, MINE, lane(5)), [[512.0, 80.0, 64.0, 12.0]]);
    let h = tall(|d| d.bar_groups = vec![bar_group(848, 64)]);
    assert_eq!(rects(&h, BAR), [[160.0, 28.0, 544.0, 64.0]]);
    // At the default heights all three are culled there.
    let h = tall(|_| {});
    assert!(in_lane(&h, NOTE, lane(3)).is_empty());
    assert!(in_lane(&h, MINE, lane(5)).is_empty());
    assert!(rects(&h, BAR).is_empty());
}

#[test]
fn caps_are_cropped_with_their_images_not_squashed() {
    // A note 600 ms ahead is centred on the top (80): its lower half shows,
    // and the uv keeps exactly the lower half of its 16-texel image.
    let chart = ChartBuilder::new(BPM)
        .tap(lane(3), TimeUs(1_000 * MS))
        .build()
        .unwrap();
    let mut h = harness(&chart);
    h.frame(400, &[]);
    let [q] = quads_of(&h, NOTE)[..] else {
        panic!("one note");
    };
    assert_eq!(q.rect, [384.0, 80.0, 64.0, 8.0]);
    let whole = h.uvs.get(NOTE).unwrap().uv;
    let half = (whole[1] + whole[3]) / 2.0;
    assert_eq!(q.uv, [whole[0], half, whole[2], whole[3]]);
    // Whole caps keep the whole uv, bit for bit.
    h.frame(1_000, &[]);
    assert_eq!(quads_of(&h, NOTE)[0].uv, whole);
}

/// The note centres in lane 3 at `now` with `cover` and `lift`.
fn centres(chart: &Chart, now: i64, cover: u16, lift: u16) -> Vec<f32> {
    let mut h = harness(chart);
    h.view.cover = cover;
    h.view.lift = lift;
    h.frame(now, &[]);
    in_lane(&h, NOTE, lane(3))
        .iter()
        .map(|r| r[1] + r[3] / 2.0)
        .collect()
}

#[test]
fn the_covers_keep_the_original_lane_scale() {
    // L = 800, a tenth 80, and the gain puts 600 ms of 150 BPM over the
    // whole lane: 4/3 px per ms, whatever covers it. At 850 ms the taps
    // are 150 and 450 ms ahead, 200 and 600 px above the line (880) under
    // cover 250 ‰. Lift 100 ‰ raises the line 80 to 800 and both notes
    // with it.
    let chart = ChartBuilder::new(BPM)
        .tap(lane(3), TimeUs(1_000 * MS))
        .tap(lane(3), TimeUs(1_300 * MS))
        .build()
        .unwrap();
    assert_eq!(centres(&chart, 850, 0, 0), [680.0, 280.0]);
    assert_eq!(centres(&chart, 850, 250, 0), [680.0, 280.0]);
    assert_eq!(centres(&chart, 850, 250, 100), [600.0, 200.0]);
    let mut h = harness(&chart);
    h.view.cover = 250;
    h.view.lift = 100;
    h.frame(700, &[]);
    // The judgment line follows the lift; the lanes paint no cover of
    // their own.
    assert_eq!(rects(&h, LINE), [[160.0, 797.0, 544.0, 6.0]]);
    for part in [COVER, LIFT, HIDDEN] {
        assert!(rects(&h, part).is_empty(), "part {part}");
    }
    // Lift 500 ‰ raises the line 400 to 480: the nearer tap is 200 px
    // above it, the farther past the lanes' top.
    assert_eq!(centres(&chart, 850, 500, 500), [280.0]);
    let mut h = harness(&chart);
    h.frame(700, &[]);
    assert_eq!(rects(&h, LINE), [[160.0, 877.0, 544.0, 6.0]]);
}

/// A harness over `chart` on the simple lanes changed by `set`, its view
/// set to `[cover, lift, hidden]`, at `now` ms.
fn covered(
    chart: &Chart,
    set: impl FnOnce(&mut LanesDef),
    [cover, lift, hidden]: [u16; 3],
    now: i64,
) -> Harness {
    let mut def = simple();
    set(&mut def);
    let mut h = Harness::new(lanes_skin(def), chart, &full(0));
    h.view.cover = cover;
    h.view.lift = lift;
    h.view.hidden = hidden;
    h.frame(now, &[]);
    h
}

#[test]
fn the_covers_may_hide_the_whole_lane() {
    // Top 200, line and bottom 800: the lane is 600 long, 600 ms of 150
    // BPM over it. A cover of 900 ‰ takes 540, leaving a 60 px span, and
    // the scale stays the lane's: a note 300 ms ahead is 300 px above the
    // line, under the cover.
    let chart = ChartBuilder::new(BPM)
        .tap(lane(3), TimeUs(1_000 * MS))
        .tap(lane(3), TimeUs(1_300 * MS))
        .build()
        .unwrap();
    let anchors = |d: &mut LanesDef| {
        (d.top, d.line, d.bottom) = (200, 800, 800);
    };
    let h = covered(&chart, anchors, [900, 0, 0], 1_000);
    let centres: Vec<f32> = in_lane(&h, NOTE, lane(3))
        .iter()
        .map(|r| r[1] + r[3] / 2.0)
        .collect();
    assert_eq!(centres[1..], [500.0]);
    // With no scroll left, by the lift, the cover or both, nothing is
    // divided by it: no note is drawn, only the line.
    for (cover, lift, line) in [(0, 1_000, 200.0), (1_000, 0, 800.0), (1_000, 1_000, 200.0)] {
        let h = covered(&chart, anchors, [cover, lift, 0], 1_000);
        let case = format!("cover {cover}, lift {lift}");
        assert!(rects(&h, NOTE).is_empty(), "{case}");
        assert!(rects(&h, BAR).is_empty(), "{case}");
        assert_eq!(rects(&h, LINE), [[160.0, line - 3.0, 544.0, 6.0]], "{case}");
    }
}

#[test]
fn a_mine_leaves_at_its_time_hit_or_not() {
    // A mine at 1 s: drawn 1 ms before it, gone 1 ms after it although
    // nobody hit it.
    let chart = ChartBuilder::new(BPM)
        .mine(lane(5), TimeUs(1_000 * MS), 10)
        .mine(lane(6), TimeUs(1_300 * MS), 10)
        .build()
        .unwrap();
    let mut h = harness(&chart);
    h.frame(999, &[]);
    assert_eq!(in_lane(&h, MINE, lane(5)).len(), 1);
    h.frame(1_001, &[]);
    assert!(in_lane(&h, MINE, lane(5)).is_empty());
    // A mine hit early is gone at once.
    h.frame(1_002, &[]);
    assert_eq!(in_lane(&h, MINE, lane(6)).len(), 1);
    h.frame(1_010, &[event(1_005 * MS, play_support::mine(6, 0))]);
    assert!(in_lane(&h, MINE, lane(6)).is_empty());
}

/// A tap on every lane at 1 s.
fn chord() -> Chart {
    Lane::all()
        .fold(ChartBuilder::new(BPM), |b, l| b.tap(l, TimeUs(1_000 * MS)))
        .build()
        .unwrap()
}

/// The x of each lane's note, by lane index.
fn note_xs(h: &Harness) -> Vec<f32> {
    let mut xs: Vec<f32> = rects(h, NOTE).iter().map(|r| r[0]).collect();
    xs.sort_by(f32::total_cmp);
    xs
}

#[test]
fn the_scratch_side_moves_the_scratch_and_the_key_block() {
    // A bomb bound to the scratch lane, authored 8 px left of it.
    let bomb = image(
        WHITE,
        [152, 824, 112, 112],
        bound(Bind::Lane(Lane::SCRATCH)),
    );
    let skin = skin_with(REGIONS, Some(simple()), vec![lanes_element(), bomb]).unwrap();
    let right = PlayContext {
        scratch: Side::Right,
        ..full(0)
    };
    let mut h = Harness::new(skin, &chord(), &right);
    h.frame(1_000, &[]);
    // Keys at 160, 224, ..., 544, the scratch at 160 + 704 − 160 − 96.
    let scratch = in_column(&h, NOTE, 608.0);
    assert_eq!(scratch, [[608.0, 872.0, 96.0, 16.0]]);
    let keys: Vec<f32> = (0..7).map(|k| 160.0 + 64.0 * k as f32).collect();
    let mut want = keys.clone();
    want.push(608.0);
    assert_eq!(note_xs(&h), want);
    // The bomb keeps its offset from its lane: 600 to 712, past the span.
    let bombs = rects(&h, WHITE);
    assert_eq!(bombs, [[600.0, 824.0, 112.0, 112.0]]);
    // The playfield's box moves with it: [152, 704] as authored, [160, 712]
    // with the scratch on the right. Pushed right as far as it goes, the
    // box keeps 64 px on the canvas from its current left edge: a
    // translation of 1920 − 64 − 160 = 1696 (the authored box would allow
    // 1704), so the judgment line starts at 160 + 1696 = 1856.
    h.layout
        .set(
            Region::Playfield,
            skin_model::Adjust {
                x: 4_320,
                ..skin_model::Adjust::IDENTITY
            },
        )
        .unwrap();
    h.frame(1_000, &[]);
    let p = h.skin.placement(
        &Canvas::new([1920, 1080], Fit::Adapt),
        &h.layout,
        Side::Right,
    );
    assert_eq!(p.region(Region::Playfield).affine.offset, [1_696.0, 0.0]);
    assert_eq!(rects(&h, LINE)[0][0], 1_856.0);
    assert_eq!(rects(&h, WHITE)[0][0], 600.0 + 1_696.0);
    // On the author's side nothing moves.
    let skin = skin_with(
        REGIONS,
        Some(simple()),
        vec![
            lanes_element(),
            image(
                WHITE,
                [152, 824, 112, 112],
                bound(Bind::Lane(Lane::SCRATCH)),
            ),
        ],
    )
    .unwrap();
    let mut h = Harness::new(skin, &chord(), &full(0));
    h.frame(1_000, &[]);
    assert_eq!(rects(&h, WHITE), [[152.0, 824.0, 112.0, 112.0]]);
    assert_eq!(note_xs(&h)[0], 160.0);

    // Lanes with gaps: the scratch [100, 150), keys 40 wide every 50 from
    // 200 to 540. On the right the scratch is at 100 + 540 − 100 − 50 =
    // 490 and the key block [200, 540) moves to [100, 440), each key at
    // its own offset.
    let mut gaps = simple();
    gaps.lanes[0] = [100, 50];
    for k in 1..8 {
        gaps.lanes[k] = [200 + 50 * (k as i32 - 1), 40];
    }
    let skin = skin_with(REGIONS, Some(gaps), vec![lanes_element()]).unwrap();
    let canvas = Canvas::new([1920, 1080], Fit::Adapt);
    let p = skin.placement(&canvas, &Layout::AUTHOR, Side::Right);
    assert_eq!(p.lane(Lane::SCRATCH), [490.0, 50.0]);
    for k in 1..8_u8 {
        let x = 100.0 + 50.0 * f32::from(k - 1);
        assert_eq!(p.lane(lane(k)), [x, 40.0], "key {k}");
    }
    let p = skin.placement(&canvas, &Layout::AUTHOR, Side::Left);
    assert_eq!(p.lane(lane(7)), [500.0, 40.0]);
}

#[test]
fn the_lane_width_scales_the_lanes_about_the_anchor() {
    // A key beam bound to key 1, 8 px into it and 48 wide.
    let beam = image(WHITE, [264, 100, 48, 780], bound(Bind::Lane(lane(1))));
    let skin = skin_with(REGIONS, Some(simple()), vec![lanes_element(), beam]).unwrap();
    let mut h = Harness::new(skin, &chord(), &full(0));
    h.layout.set_lane_width(150).unwrap();
    h.frame(1_000, &[]);
    // Anchored left: the span keeps its left edge at 160; each lane's x
    // is 160 + (x − 160)·1.5 and its width 1.5 times.
    let mut want = vec![160.0];
    want.extend((0..7).map(|k| 304.0 + 96.0 * k as f32));
    assert_eq!(note_xs(&h), want);
    assert_eq!(in_column(&h, NOTE, 160.0), [[160.0, 872.0, 144.0, 16.0]]);
    assert_eq!(in_column(&h, NOTE, 304.0), [[304.0, 872.0, 96.0, 16.0]]);
    // The beam: 304 + 8·1.5, 48·1.5 wide.
    assert_eq!(rects(&h, WHITE), [[316.0, 100.0, 72.0, 780.0]]);
    // The line spans the scaled lanes: 160 to 160 + 544·1.5.
    assert_eq!(rects(&h, LINE), [[160.0, 877.0, 816.0, 6.0]]);
    // Anchored at the centre, the span keeps its centre, 432.
    let skin = skin_with(
        lanes_support::anchored(skin_model::Anchor::Center),
        Some(simple()),
        vec![lanes_element()],
    )
    .unwrap();
    let mut layout = Layout::AUTHOR;
    layout.set_lane_width(150).unwrap();
    let p = skin.placement(&Canvas::new([1920, 1080], Fit::Adapt), &layout, Side::Left);
    assert_eq!(p.lane(Lane::SCRATCH), [24.0, 144.0]);
    assert_eq!(p.lane(lane(7)), [744.0, 96.0]);
    assert_eq!((24.0 + 744.0 + 96.0) / 2.0, 432.0);
}

fn section(start_ms: i64, end_ms: i64) -> Section {
    Section {
        start: TimeUs(start_ms * MS),
        end: TimeUs(end_ms * MS),
        lead_in: TimeUs(2_000 * MS),
        initial_gauges: vec![GAUGES[0].start, GAUGES[1].start],
    }
}

/// Whether `chart`'s only note, on key 1, is drawn in a practice round of
/// `[10 s, 20 s)` when it is 300 ms ahead.
fn drawn_in_round(chart: &Chart) -> bool {
    let round = section(10_000, 20_000);
    let ctx = PlayContext {
        attempt: Attempt::Section(&round),
        ..full(0)
    };
    let mut h = Harness::new(lanes_skin(simple()), chart, &ctx);
    let at = chart.lanes[1][0].time.0;
    h.frame_us(at - 300 * MS, &[]);
    let parts = [NOTE, HEAD, TAIL, BODY_ON, BODY_OFF, MINE];
    parts.iter().any(|&p| !in_lane(&h, p, lane(1)).is_empty())
}

#[test]
fn a_practice_round_draws_only_its_targets() {
    let ms = |t: i64| TimeUs(t * MS);
    let tap = |t| ChartBuilder::new(BPM).tap(lane(1), ms(t));
    let long = |t, e| ChartBuilder::new(BPM).long(lane(1), ms(t), ms(e));
    let mine = |t| ChartBuilder::new(BPM).mine(lane(1), ms(t), 10);
    let cases = [
        ("a tap at the start", tap(10_000), true),
        ("a tap inside", tap(15_000), true),
        ("a tap 1 ms before the end", tap(19_999), true),
        ("a tap 1 ms before the start", tap(9_999), false),
        ("a tap at the end", tap(20_000), false),
        ("a long note inside", long(12_000, 14_000), true),
        ("a long note ending at the end", long(19_000, 20_000), false),
        ("a long note crossing the end", long(19_500, 20_500), false),
        ("a long note crossing the start", long(9_500, 10_500), false),
        ("a mine at the start", mine(10_000), true),
        ("a mine 1 ms before the end", mine(19_999), true),
        ("a mine at the end", mine(20_000), false),
        ("a mine before the start", mine(9_999), false),
    ];
    for (name, chart, want) in cases {
        let chart = chart.build().unwrap();
        assert_eq!(drawn_in_round(&chart), want, "{name}");
    }
    // A whole-chart attempt draws all of them.
    let chart = tap(9_999).build().unwrap();
    let mut h = harness(&chart);
    h.frame(9_699, &[]);
    assert_eq!(in_lane(&h, NOTE, lane(1)).len(), 1);
}

#[test]
fn a_finished_round_rings_out_without_notes() {
    // The round's last long note, drawn 200 ms behind the clock: its tail
    // is still ahead of the line when evaluation completes. No `SongEnd`
    // is delivered.
    let chart = ChartBuilder::new(BPM)
        .long(lane(2), TimeUs(18_000 * MS), TimeUs(19_500 * MS))
        .build()
        .unwrap();
    let round = section(10_000, 20_000);
    let ctx = PlayContext {
        attempt: Attempt::Section(&round),
        ..full(0)
    };
    let mut h = Harness::new(lanes_skin(simple()), &chart, &ctx);
    h.offset = TimeUs(-200 * MS);
    h.frame(19_600, &[]);
    assert_eq!(long_parts(&h, lane(2))[2].len(), 2);
    h.complete = true;
    h.frame(19_600, &[]);
    assert_eq!(
        long_parts(&h, lane(2)).iter().map(Vec::len).sum::<usize>(),
        0
    );
    // The line still draws.
    assert_eq!(rects(&h, LINE).len(), 1);
    // A whole-chart attempt keeps drawing until its notes pass.
    let mut h = Harness::new(lanes_skin(simple()), &chart, &full(0));
    h.offset = TimeUs(-200 * MS);
    h.complete = true;
    h.frame(19_600, &[]);
    assert_eq!(long_parts(&h, lane(2))[2].len(), 2);
}

/// Taps `per_lane` on every lane every `step` µs from 1 s, and `extra`
/// more on key 7 after them.
fn taps(per_lane: i64, step: i64, extra: i64) -> Chart {
    let mut b = ChartBuilder::new(BPM);
    for l in Lane::all() {
        let n = per_lane + if l == lane(7) { extra } else { 0 };
        for i in 0..n {
            b = b.tap(l, TimeUs(1_000 * MS + i * step));
        }
    }
    b.build().unwrap()
}

/// The simple lanes without bar lines, two image elements beside them and
/// the paints of SUDDEN+, HIDDEN+ and LIFT after them, each trimmed one at
/// the line, rising with it.
fn budget_skin() -> Skin {
    let mut def = simple();
    def.bar_groups.clear();
    let screen = Place::SCREEN;
    let trim = CoverTrim::Lift(880);
    skin_with_widgets(
        REGIONS,
        Some(def),
        vec![
            image(WHITE, [0, 0, 10, 10], screen),
            lanes_element(),
            paint(0, [160, -720, 544, 800], Follow::COVER),
            paint(1, [160, 880, 544, 800], Follow::NONE),
            paint(2, [160, 960, 544, 80], Follow::NONE),
            image(WHITE, [20, 0, 10, 10], screen),
        ],
        skin_model::WidgetDefs {
            cover_paints: vec![
                cover_image(None),
                moving(HIDDEN, CoverMotion::Hidden, trim),
                moving(LIFT, CoverMotion::Lift, CoverTrim::Fixed(960)),
            ],
            ..skin_model::WidgetDefs::default()
        },
    )
    .unwrap()
}

#[test]
fn the_quad_budget_fills_exactly_and_keeps_the_reserved_quads() {
    // 1 024 taps per lane, 0.5 ms apart: 8 192 in 512 ms, all visible.
    let per_lane = i64::from(LANE_QUADS) / 8;
    let run = |extra: i64| {
        let mut h = Harness::new(budget_skin(), &taps(per_lane, 500, extra), &full(0));
        h.view.cover = 100;
        h.view.lift = 100;
        h.view.hidden = 100;
        h.frame(1_000, &[]);
        h
    };
    let h = run(0);
    assert_eq!(rects(&h, NOTE).len(), LANE_QUADS as usize);
    assert_eq!(h.batch.dropped(), 0);
    for part in [LINE, HIDDEN, LIFT, COVER] {
        assert_eq!(rects(&h, part).len(), 1, "part {part}");
    }
    // Every image element and paint drew too: the batch is exactly full.
    // The reservation is the line; each paint is an image of its own.
    assert_eq!(rects(&h, WHITE).len(), 2);
    assert_eq!(LANE_RESERVED, 1);
    assert_eq!(h.skin.quad_capacity(), 5 + LANE_QUADS + LANE_RESERVED);
    assert_eq!(h.batch.quads().len(), h.skin.quad_capacity() as usize);
    assert!(h.batch.is_full());
    // One more: still the budget's notes, one drop, the covers and the
    // later paint kept.
    let h = run(1);
    assert_eq!(rects(&h, NOTE).len(), LANE_QUADS as usize);
    assert_eq!(h.batch.dropped(), 1);
    for part in [LINE, HIDDEN, LIFT, COVER] {
        assert_eq!(rects(&h, part).len(), 1, "part {part}");
    }
    assert_eq!(rects(&h, WHITE).len(), 2);
}

#[test]
fn the_budget_can_end_inside_a_long_note() {
    // `LANE_QUADS − left` taps, then a long note on key 7 drawn body, tail,
    // head: with 1 quad left only its body fits, with 2 its body and tail,
    // and the rest is dropped as one; with 3 it is whole.
    let per_lane = i64::from(LANE_QUADS) / 8;
    for (left, parts, dropped) in [(1, [1, 0, 0], 1), (2, [1, 1, 0], 1), (3, [1, 1, 1], 0)] {
        let mut b = ChartBuilder::new(BPM);
        let mut taps = 0;
        for l in Lane::all() {
            let n = if l == lane(7) {
                per_lane - left
            } else {
                per_lane
            };
            for i in 0..n {
                b = b.tap(l, TimeUs(1_000 * MS + i * 500));
                taps += 1;
            }
        }
        let at = 1_000 * MS + per_lane * 500;
        let chart = b
            .long(lane(7), TimeUs(at), TimeUs(at + 20 * MS))
            .build()
            .unwrap();
        let mut h = Harness::new(budget_skin(), &chart, &full(0));
        h.frame(1_000, &[]);
        assert_eq!(rects(&h, NOTE).len(), taps, "{left} left");
        let got = [BODY_OFF, TAIL, HEAD].map(|p| rects(&h, p).len());
        assert_eq!(got, parts, "{left} left");
        assert_eq!(h.batch.dropped(), dropped, "{left} left");
    }
}

#[test]
fn skipped_candidates_spend_the_visit_budget() {
    // 2 048 judged taps per lane, 0.25 ms apart (512 ms, all visible):
    // `LANE_VISITS` candidates, none drawn. Key 7's next tap is never
    // visited.
    let per_lane = i64::from(LANE_VISITS) / 8;
    let chart = taps(per_lane, 250, 1);
    let mut effects = Vec::new();
    for l in Lane::all() {
        for n in 0..per_lane {
            let n = usize::try_from(n).unwrap();
            let l = u8::try_from(l.index()).unwrap();
            effects.push(ev(0, judged(l, n, Judgment::Great, Some(0), None, 1)));
        }
    }
    let mut h = Harness::new(budget_skin(), &chart, &full(0));
    h.frame(1_000, &effects);
    assert!(rects(&h, NOTE).is_empty());
    assert_eq!(h.batch.dropped(), 1);
    assert_eq!(rects(&h, LINE).len(), 1);
    // Without the extra tap the visits end exactly with the candidates:
    // nothing is dropped.
    let mut h = Harness::new(budget_skin(), &taps(per_lane, 250, 0), &full(0));
    h.frame(1_000, &effects);
    assert!(rects(&h, NOTE).is_empty());
    assert_eq!(h.batch.dropped(), 0);

    // Culled candidates: long notes of 10 µs every 20 µs whose ends have
    // passed the line but lie within the culling range below it.
    let mut b = ChartBuilder::new(BPM);
    for l in Lane::all() {
        for i in 0..per_lane {
            let t = 1_000 * MS - 50 * MS + i * 20;
            b = b.long(l, TimeUs(t), TimeUs(t + 10));
        }
    }
    let chart = b.tap(lane(7), TimeUs(1_200 * MS)).build().unwrap();
    let mut h = Harness::new(budget_skin(), &chart, &full(0));
    h.frame(1_000, &[]);
    assert!(rects(&h, NOTE).is_empty());
    assert!(rects(&h, HEAD).is_empty());
    assert_eq!(h.batch.dropped(), 1);
}

fn def_with(elements: Vec<skin_model::ElementDef>, lanes: Option<LanesDef>) -> SkinDef {
    SkinDef {
        fit: Fit::Adapt,
        regions: REGIONS,
        whens: Vec::new(),
        sheet: lanes_support::sheet(),
        elements,
        lanes,
        widgets: skin_model::WidgetDefs::default(),
        bomb_up_to: Some(skin_model::Grade::Bad),
        close: None,
        loadend: None,
        present: None,
    }
}

#[test]
fn places_and_lanes_are_checked_at_load() {
    let err = |def: SkinDef| Skin::new(def).unwrap_err();
    let screen = |r| image(WHITE, r, Place::SCREEN);
    // A fixed canvas holds `screen` only.
    let mut fixed = def_with(
        vec![screen([0; 4]), image(WHITE, [0; 4], in_region(Region::Top))],
        None,
    );
    fixed.fit = Fit::Fixed;
    assert!(matches!(
        err(fixed),
        LoadError::RegionInFixed { element: 1 }
    ));
    let cover = Place {
        region: Region::Top,
        fill: Fill::Cover,
        ..Place::SCREEN
    };
    assert!(matches!(
        err(def_with(vec![image(WHITE, [0; 4], cover)], None)),
        LoadError::FillOutsideScreen { element: 0 }
    ));
    // Keys within ±2^20.
    let far = MAX_COORD;
    assert!(Skin::new(def_with(vec![screen([-far, far, far, -far])], None)).is_ok());
    assert!(matches!(
        err(def_with(
            vec![screen([0; 4]), screen([0, far + 1, 0, 0])],
            None
        )),
        LoadError::Coordinates { element: 1 }
    ));
    // A widget track gives color and alpha only.
    for prop in [0, 1, 2, 3, 8] {
        let mut props = [None; 9];
        props[prop] = Some(1);
        let moved = skin_model::ElementDef {
            track: still(props),
            ..lanes_element()
        };
        assert!(
            matches!(
                err(def_with(vec![moved], Some(simple()))),
                LoadError::WidgetGeometry { element: 0 }
            ),
            "prop {prop}"
        );
    }
    let mut alpha = [None; 9];
    alpha[4] = Some(10);
    let faded = skin_model::ElementDef {
        track: still(alpha),
        ..lanes_element()
    };
    assert!(Skin::new(def_with(vec![faded], Some(simple()))).is_ok());
    assert!(matches!(
        err(def_with(
            vec![lanes_element(), lanes_element()],
            Some(simple())
        )),
        LoadError::LanesTwice
    ));
    let elsewhere = skin_model::ElementDef {
        place: in_region(Region::Screen),
        ..lanes_element()
    };
    assert!(matches!(
        err(def_with(vec![elsewhere.clone()], Some(simple()))),
        LoadError::LanesRegion
    ));
    // Under a fixed canvas the lanes sit in `screen`, and only there,
    // their bar groups with them.
    let mut screen_lanes = simple();
    screen_lanes.bar_groups[0].place.region = Region::Screen;
    let mut fixed = def_with(vec![elsewhere], Some(screen_lanes));
    fixed.fit = Fit::Fixed;
    assert!(Skin::new(fixed).is_ok());
    let beam = |region| {
        image(
            WHITE,
            [0; 4],
            Place {
                region,
                bind: Bind::Lanes,
                ..Place::SCREEN
            },
        )
    };
    assert!(matches!(
        err(def_with(vec![beam(Region::Playfield)], None)),
        LoadError::Unbound { element: 0 }
    ));
    assert!(matches!(
        err(def_with(
            vec![lanes_element(), beam(Region::Top)],
            Some(simple())
        )),
        LoadError::Unbound { element: 1 }
    ));
    assert!(
        Skin::new(def_with(
            vec![lanes_element(), beam(Region::Playfield)],
            Some(simple())
        ))
        .is_ok()
    );

    let lanes_err = |lanes: LanesDef| match err(def_with(vec![lanes_element()], Some(lanes))) {
        LoadError::Lanes(e) => e,
        other => panic!("{other:?}"),
    };
    assert!(matches!(
        err(def_with(Vec::new(), Some(simple()))),
        LoadError::Lanes(LanesError::MissingElement)
    ));
    assert!(matches!(
        err(def_with(vec![lanes_element()], None)),
        LoadError::Lanes(LanesError::MissingDef)
    ));
    let mut bad = simple();
    bad.lanes[3][1] = 0;
    assert_eq!(lanes_err(bad), LanesError::LaneWidth { lane: 3 });
    let mut bad = simple();
    bad.lanes[7] = [MAX_COORD - 63, 64];
    assert_eq!(lanes_err(bad), LanesError::Span);
    let mut ok = simple();
    ok.lanes[7] = [MAX_COORD - 64, 64];
    assert!(Skin::new(def_with(vec![lanes_element()], Some(ok))).is_ok());
    for (top, line, bottom) in [
        (880, 880, 960),
        (80, 961, 960),
        (-MAX_COORD - 1, 880, 960),
        (80, 880, MAX_COORD + 1),
    ] {
        let mut bad = simple();
        (bad.top, bad.line, bad.bottom) = (top, line, bottom);
        assert_eq!(lanes_err(bad), LanesError::Heights, "{top} {line} {bottom}");
    }
    // The lift's reach here would move the following bar group out.
    let mut edge = simple();
    edge.bar_groups.clear();
    (edge.top, edge.line, edge.bottom) = (-MAX_COORD, 880, 880);
    assert!(Skin::new(def_with(vec![lanes_element()], Some(edge))).is_ok());
    let mut bad = simple();
    bad.mine_h = 0;
    assert_eq!(lanes_err(bad), LanesError::Heights);
    // Authored on the right: the scratch is left of a key.
    let mut bad = simple();
    bad.scratch = Side::Right;
    assert_eq!(lanes_err(bad), LanesError::ScratchNotAtSide);
    let mut bad = simple();
    bad.lanes[4] = [100, 64];
    assert_eq!(lanes_err(bad), LanesError::ScratchNotAtSide);
    let mut bad = simple();
    bad.parts.head[5] = 12;
    assert_eq!(
        lanes_err(bad),
        LanesError::UnknownPart {
            part: LanePart::Head
        }
    );
    let mut bad = simple();
    bad.parts.line = Some(99);
    assert_eq!(
        lanes_err(bad),
        LanesError::UnknownPart {
            part: LanePart::Line
        }
    );
}

#[test]
fn the_lanes_draw_in_one_run_with_the_widgets_color() {
    let chart = long_note();
    let mut alpha = [None; 9];
    alpha[4] = Some(51);
    let faded = skin_model::ElementDef {
        track: still(alpha),
        ..lanes_element()
    };
    let skin = skin_with(REGIONS, Some(simple()), vec![faded]).unwrap();
    let mut h = Harness::new(skin, &chart, &full(0));
    h.frame(1_150, &[]);
    assert_eq!(h.batch.runs().len(), 1);
    assert!(h.batch.quads().len() > 3);
    for q in h.batch.quads() {
        assert_eq!(q.color, [1.0, 1.0, 1.0, 0.2]);
        assert_eq!(q.angle, 0.0);
    }
}

/// A follower of `follow` showing white over `[x, 400, 10, 10]` in the
/// playfield.
fn follower(x: i32, follow: Follow) -> skin_model::ElementDef {
    let place = Place {
        follow,
        angle: skin_model::AngleFollow::None,
        ..in_region(Region::Playfield)
    };
    image(WHITE, [x, 400, 10, 10], place)
}

/// The white quads' `(x, y)`, sorted by x.
fn followers_at(h: &Harness) -> Vec<[f32; 2]> {
    let mut out: Vec<[f32; 2]> = rects(h, WHITE).iter().map(|r| [r[0], r[1]]).collect();
    out.sort_by(|a, b| a[0].total_cmp(&b[0]));
    out
}

fn view(lift: u16, cover: u16, hidden: u16) -> LaneView {
    LaneView {
        lift,
        cover,
        hidden,
        ..play_support::VIEW
    }
}

#[test]
fn followers_move_by_this_frames_cover_geometry() {
    // The source lanes are 600 high (H). A lift of 300 ‰ raises the line
    // by L = 180 and leaves 420; a cover of 500 ‰ takes C = 210 of it,
    // leaving a scroll of 210. A lift follower moves −L, a cover follower
    // +C, one following both C − L = +30. HIDDEN+ at 500 ‰ (K = 210)
    // moves none of them. Followers before and after the lanes, and with
    // the lanes' timer off, read the same frame.
    let off = skin_model::ElementDef {
        timer: skin_model::TimerRef::Builtin(skin_model::timer::FULL_COMBO),
        ..lanes_element()
    };
    let elements = |lanes: skin_model::ElementDef| {
        vec![
            follower(600, Follow::NONE),
            follower(620, Follow::LIFT),
            lanes,
            follower(640, Follow::COVER),
            follower(660, Follow::LIFT_AND_COVER),
        ]
    };
    let chart = long_note();
    for lanes in [lanes_element(), off] {
        let skin = skin_with(REGIONS, Some(lanes_support::source()), elements(lanes)).unwrap();
        let mut h = Harness::new(skin, &chart, &full(0));
        h.view = view(300, 500, 0);
        h.frame(0, &[]);
        let moved = [
            [600.0, 400.0],
            [620.0, 220.0],
            [640.0, 610.0],
            [660.0, 430.0],
        ];
        assert_eq!(followers_at(&h), moved);
        h.view = view(300, 500, 500);
        h.frame(16, &[]);
        assert_eq!(followers_at(&h), moved);
        // The next build uses its own amounts at once.
        h.view = view(0, 0, 0);
        h.frame(32, &[]);
        let still = [
            [600.0, 400.0],
            [620.0, 400.0],
            [640.0, 400.0],
            [660.0, 400.0],
        ];
        assert_eq!(followers_at(&h), still);
    }
}

#[test]
fn cover_amounts_cap_at_a_whole_lane() {
    // The simple lanes are 800 long (top 80, line 880). Amounts cap at
    // 1 000 ‰: a full lift raises the line 800 and leaves no cover
    // travel; a full cover with no lift travels 800; past 1 000 reads as
    // 1 000. Every follower stays finite, with no scroll left.
    let elements = vec![
        lanes_element(),
        follower(600, Follow::LIFT),
        follower(620, Follow::COVER),
        follower(640, Follow::LIFT_AND_COVER),
    ];
    let skin = skin_with(REGIONS, Some(simple()), elements).unwrap();
    let chart = long_note();
    let mut h = Harness::new(skin, &chart, &full(0));
    let cases = [
        (view(0, 0, 0), [400.0, 400.0, 400.0]),
        (view(1_000, 0, 0), [-400.0, 400.0, -400.0]),
        (view(65_535, 65_535, 65_535), [-400.0, 400.0, -400.0]),
        (view(0, 1_000, 0), [400.0, 1_200.0, 1_200.0]),
        (view(0, 5_000, 1_000), [400.0, 1_200.0, 1_200.0]),
        (view(500, 1_000, 0), [0.0, 800.0, 400.0]),
    ];
    for (i, (v, ys)) in cases.into_iter().enumerate() {
        h.view = v;
        h.frame(16 * i64::try_from(i).unwrap(), &[]);
        let got: Vec<f32> = followers_at(&h).iter().map(|p| p[1]).collect();
        assert_eq!(got, ys, "{v:?}");
    }
}

#[test]
fn only_drawing_widgets_follow_within_the_coordinate_range() {
    let lanes_following = skin_model::ElementDef {
        place: Place {
            follow: Follow::COVER,
            angle: skin_model::AngleFollow::None,
            ..in_region(Region::Playfield)
        },
        ..lanes_element()
    };
    assert!(matches!(
        skin_with(REGIONS, Some(simple()), vec![lanes_following]),
        Err(LoadError::UnsupportedFollow { element: 0 })
    ));
    // A follower's keys moved the lanes' 800 either way stay within
    // ±MAX_COORD: one more pixel refuses; without lanes nothing moves.
    let at = |y: i32| {
        let place = Place {
            follow: Follow::LIFT,
            angle: skin_model::AngleFollow::None,
            ..in_region(Region::Playfield)
        };
        image(WHITE, [0, y, 10, 10], place)
    };
    for (y, ok) in [
        (MAX_COORD - 800, true),
        (MAX_COORD - 799, false),
        (-MAX_COORD + 800, true),
        (-MAX_COORD + 799, false),
    ] {
        let r = skin_with(REGIONS, Some(simple()), vec![lanes_element(), at(y)]);
        assert_eq!(r.is_ok(), ok, "{y}");
        if !ok {
            assert!(matches!(r, Err(LoadError::Coordinates { element: 1 })));
        }
    }
    assert!(skin_with(REGIONS, None, vec![at(MAX_COORD)]).is_ok());
}

/// The lanes paint the effective amounts only: stored settings of covers
/// that are off, the adjustment mode and HIDDEN+ on at 0 draw exactly
/// what no cover draws.
#[test]
fn stored_cover_settings_do_not_paint() {
    use skin_model::{CoverSettings, FrameReadouts};
    let chart = ChartBuilder::new(BPM)
        .tap(lane(3), TimeUs(1_000 * MS))
        .build()
        .unwrap();
    let quads = |covers: CoverSettings| {
        let mut h = Harness::new(lanes_skin(simple()), &chart, &full(0));
        h.readouts = Some(FrameReadouts {
            covers,
            ..FrameReadouts::UNAVAILABLE
        });
        h.frame(700, &[]);
        h.batch.quads().to_vec()
    };
    let none = CoverSettings {
        cover: 0,
        lift: 0,
        hidden: 0,
        cover_enabled: false,
        lift_enabled: false,
        hidden_enabled: false,
        adjusting: false,
    };
    let reference = quads(none);
    assert!(!reference.is_empty());
    let stored = CoverSettings {
        cover: 500,
        lift: 250,
        hidden: 700,
        adjusting: true,
        ..none
    };
    assert_eq!(quads(stored), reference);
    let on_at_zero = CoverSettings {
        cover_enabled: true,
        lift_enabled: true,
        hidden_enabled: true,
        ..none
    };
    assert_eq!(quads(on_at_zero), reference);
}
