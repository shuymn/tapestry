mod play_support;

use bms_model::{BEAT, Chart, ChartBuilder, ScrollMap, TimeUs};
use eval::{EvalInput, JudgeEventKind, Section};
use play_support::{
    GAUGES, Harness, MS, bool_program, element, ev, full, judged, lane, load, pct, state, tally,
};
use rules::{GaugeValue, Judgment};
use skin_model::{
    Attempt, Blend, BpmRange, ClipId, CoverSettings, DurationRatio, Ease, ElementDef, End,
    ErrorKind, Export, FrameReadouts, GREEN_MAX, GaugeDesc, KeyDef, LaneView, LoadError,
    MAX_ELEMENTS, MAX_OPS, MAX_SKIN_KEYS, MAX_WHEN_TIMERS, NativeReadouts, PLAY, PlayContext,
    PrepareError, Prop, READOUT_MAX, Schema, Scope, Side, TIMER_OFF, TimerDef, TimerRef, Track, Ty,
    compile, field, timer,
};

const BPM_150: i64 = 150_000;

fn taps(times_ms: &[i64]) -> Chart {
    times_ms
        .iter()
        .fold(ChartBuilder::new(BPM_150), |b, &t| {
            b.tap(lane(1), TimeUs(t * MS))
        })
        .build()
        .unwrap()
}

fn section(start_ms: i64, end_ms: i64, lead_in_ms: i64) -> Section {
    Section {
        start: TimeUs(start_ms * MS),
        end: TimeUs(end_ms * MS),
        lead_in: TimeUs(lead_in_ms * MS),
        initial_gauges: vec![pct(50), GaugeValue::FULL],
    }
}

fn in_section(s: &Section) -> PlayContext<'_> {
    PlayContext {
        meta: skin_model::ChartMetadata::UNKNOWN,
        autoplay: false,
        gauges: &GAUGES,
        attempt: Attempt::Section(s),
        empty_poor_breaks_combo: false,
        empty_poor_counted: false,
        scratch: Side::Left,
        ln_mode: bms_model::LnMode::Ln,
        last_note_end: TimeUs(0),
        bpm_range: None,
        bpm_whole_change: None,
        play_level: None,
        score: skin_model::PlayScore::NONE,
        bga_shown: true,
        lane_option: 0,
        lane_assist: skin_model::LaneAssist::OFF,
        replay: false,
    }
}

#[test]
fn a_retry_starts_clean() {
    let chart = taps(&[1_000, 2_000]);
    let skin = || {
        load(
            vec![bool_program("on(judge)")],
            vec![
                element(TimerRef::When(0), 1),
                element(TimerRef::Builtin(timer::FULL_COMBO), 2),
            ],
        )
        .unwrap()
    };
    let mut h = Harness::new(skin(), &chart, &full(1_000));
    h.tally = tally(2);
    h.frame(
        2_000,
        &[
            ev(1_000, judged(1, 0, Judgment::Perfect, Some(0), None, 1)),
            ev(1_000, play_support::gauge(0, GaugeValue::FULL)),
            ev(2_000, judged(1, 1, Judgment::Perfect, Some(0), None, 2)),
            ev(2_100, JudgeEventKind::SongEnd),
        ],
    );
    assert!(h.start(timer::FULL_COMBO).is_some());
    assert_eq!(h.batch.quads().len(), 2);
    h.play = h.skin.prepare(&chart, &full(1_000)).unwrap();
    h.frame(2_200, &[]);
    let mut fresh = Harness::new(skin(), &chart, &full(1_000));
    fresh.tally = tally(2);
    fresh.frame(2_200, &[]);
    for slot in 0..timer::BUILTIN + 1 {
        assert_eq!(h.start(slot), fresh.start(slot), "slot {slot}");
    }
    assert_eq!(h.play.state().timers, fresh.play.state().timers);
    assert_eq!(h.play.state().fields, fresh.play.state().fields);
    assert_eq!(h.batch.quads(), fresh.batch.quads());
    assert_eq!(h.batch.runs(), fresh.batch.runs());
}

#[test]
fn a_mid_chart_ready_state() {
    let chart = taps(&[1_000, 31_000]);
    let s = section(30_000, 60_000, 1_000);
    let skin = load(Vec::new(), vec![element(TimerRef::Builtin(timer::PLAY), 1)]).unwrap();
    let mut h = Harness::new(skin, &chart, &in_section(&s));
    h.frame_us(28_999_999, &[]);
    assert_eq!(h.elapsed(timer::READY), TIMER_OFF);
    h.frame(29_000, &[]);
    assert_eq!(h.elapsed(timer::READY), 0);
    h.frame_us(29_999_500, &[]);
    assert_eq!(h.elapsed(timer::READY), 999);
    assert_eq!(h.elapsed(timer::PLAY), TIMER_OFF);
    assert!(h.batch.quads().is_empty());
    h.frame(30_000, &[]);
    assert_eq!(h.elapsed(timer::PLAY), 0);
    assert_eq!(h.batch.quads().len(), 1);
    assert_eq!(h.field(field::NOTES), 1);
}

fn screen_mover() -> ElementDef {
    let key = |at_ms: i64, x: i32| {
        let mut props = [None; 9];
        props[0] = Some(x);
        KeyDef {
            at: TimeUs(at_ms * MS),
            props,
        }
    };
    ElementDef {
        track: Track::new(&[key(0, 0), key(2_000, 2_000)], Ease::Linear, End::Hold).unwrap(),
        ..element(TimerRef::Builtin(timer::SCREEN), 0)
    }
}

#[test]
fn the_screen_runs_on_from_the_loading_origin_into_the_play() {
    let chart = taps(&[1_000, 31_000]);
    let skin = load(Vec::new(), vec![screen_mover()]).unwrap();
    let mut h = Harness::new(skin, &chart, &full(1_000));
    h.screen_from = (-1_000 - 1_234) * MS;
    h.frame(-1_000, &[]);
    assert_eq!(h.elapsed(timer::READY), 0);
    assert_eq!(h.elapsed(timer::SCREEN), 1_234);
    h.frame(-500, &[]);
    assert_eq!(h.elapsed(timer::SCREEN), 1_734);
    assert_eq!(h.batch.quads()[0].rect[0], 1_734.0);
    h.frame(500, &[]);
    assert_eq!(h.elapsed(timer::PLAY), 500);
    assert_eq!(h.elapsed(timer::SCREEN), 2_734);
    assert_eq!(h.batch.quads()[0].rect[0], 2_000.0);
    assert_eq!(h.elapsed(timer::LOADING), TIMER_OFF);
    assert_eq!(h.field(field::LOAD_PERCENT), 100);
}

#[test]
fn key_on_and_key_off_follow_the_lane_input() {
    use skin_model::{LaneTimer, lane_timer};
    let chart = taps(&[1_000, 31_000]);
    let mut h = Harness::empty(&chart, &full(2_000));
    let on = |l: u8| lane_timer(LaneTimer::Press, lane(l));
    let off = |l: u8| lane_timer(LaneTimer::Release, lane(l));
    let device = eval::DeviceProfile {
        sources: vec![eval::SourceProfile {
            input_offset: TimeUs(0),
            bindings: vec![eval::Binding {
                control: eval::ControlId(3),
                lane: lane(3),
            }],
            axes: Vec::new(),
        }],
    };
    let rule = rules::tapestry();
    let start = eval::InputStart {
        opened_at: TimeUs(0),
        held: vec![(eval::SourceId(0), eval::ControlId(3), 1)],
    };
    let ev = eval::Evaluator::new(
        &chart,
        &rule,
        bms_model::LnMode::Ln,
        &device,
        &start,
        None,
        4,
    )
    .unwrap();
    h.input = *ev.input();
    h.offset = TimeUs(150 * MS);
    h.playing = false;
    h.frame(-1_500, &[]);
    let ready_at = Some(-2_000 * MS);
    assert_eq!(h.start(timer::READY), ready_at);
    assert_eq!((h.start(on(3)), h.start(off(3))), (ready_at, None));
    assert_eq!(h.elapsed(on(3)), 500);
    assert_eq!((h.start(on(0)), h.start(off(0))), (None, None));
    h.input.release(lane(3), TimeUs(-1_000 * MS));
    h.frame(-900, &[]);
    assert_eq!((h.start(on(3)), h.start(off(3))), (None, Some(-1_000 * MS)));
    assert_eq!(h.elapsed(off(3)), 100);
    h.playing = true;
    h.input.press(lane(3), TimeUs(500 * MS));
    h.frame(700, &[]);
    assert_eq!((h.start(on(3)), h.start(off(3))), (Some(500 * MS), None));
    assert_eq!(h.elapsed(on(3)), 200);
    h.input.release(lane(3), TimeUs(800 * MS + 1));
    h.input.press(lane(3), TimeUs(800 * MS + 1));
    h.frame(900, &[]);
    assert_eq!(
        (h.start(on(3)), h.start(off(3))),
        (Some(800 * MS + 1), None)
    );
    h.playing = false;
    h.input.release(lane(3), TimeUs(1_000 * MS));
    h.frame(5_000, &[]);
    assert_eq!((h.start(on(3)), h.start(off(3))), (None, Some(1_000 * MS)));
    assert_eq!(h.elapsed(off(3)), 4_000);
}

fn crossing(map: &ScrollMap, k: i128) -> i64 {
    let target = k * BEAT;
    let ceil_div = |a: i128, b: i128| -((-a).div_euclid(b));
    if target <= 0 {
        return i64::try_from(ceil_div(target, map.initial_rate())).unwrap();
    }
    let segments = map.segments();
    for (i, s) in segments.iter().enumerate() {
        let next = segments.get(i + 1).map(|n| i128::from(n.start.0));
        let at = if s.anchor.0 >= target {
            i128::from(s.start.0)
        } else if s.slope > 0 {
            i128::from(s.start.0) + ceil_div(target - s.anchor.0, s.slope)
        } else {
            continue;
        };
        if next.is_none_or(|n| at < n) {
            return i64::try_from(at).unwrap();
        }
    }
    unreachable!()
}

#[test]
fn beat_follows_the_display_clock() {
    let chart = taps(&[1_000]);
    let map = chart.scroll.clone();
    let mut h = Harness::empty(&chart, &full(1_000));
    h.frame(-1_500, &[]);
    assert_eq!(h.start(timer::BEAT), None);
    h.frame(-500, &[]);
    assert_eq!(h.start(timer::BEAT), Some(crossing(&map, -2)));
    h.frame(1_000, &[]);
    let c2 = crossing(&map, 2);
    assert!((800 * MS..=800 * MS + 1).contains(&c2));
    assert_eq!(h.start(timer::BEAT), Some(c2));
    h.offset = TimeUs(50 * MS);
    h.frame(1_200, &[]);
    let c3 = crossing(&map, 3);
    assert_eq!(h.start(timer::BEAT), Some(c3 - 50 * MS));
    assert_eq!(i64::from(h.elapsed(timer::BEAT)), (1_250 * MS - c3) / MS);
    h.offset = TimeUs(30 * MS);
    h.frame(1_250, &[]);
    assert_eq!(h.start(timer::BEAT), Some(c3 - 30 * MS));
    assert_eq!(i64::from(h.elapsed(timer::BEAT)), (1_280 * MS - c3) / MS);
}

#[test]
fn beat_inside_a_stop_keeps_the_latest_crossing() {
    let chart = ChartBuilder::new(120_000)
        .stop(TimeUs(250 * MS), TimeUs(300 * MS))
        .tap(lane(1), TimeUs(2_000 * MS))
        .build()
        .unwrap();
    let mut h = Harness::empty(&chart, &full(0));
    h.frame(400, &[]);
    assert_eq!(h.start(timer::BEAT), Some(0));
    assert_eq!(h.elapsed(timer::BEAT), 400);
    h.frame(549, &[]);
    assert_eq!(h.start(timer::BEAT), Some(0));
    h.frame(900, &[]);
    let c1 = crossing(&chart.scroll, 1);
    assert!((800 * MS..=800 * MS + 1).contains(&c1));
    assert_eq!(h.start(timer::BEAT), Some(c1));

    let aligned = ChartBuilder::new(120_000)
        .stop(TimeUs(500 * MS), TimeUs(300 * MS))
        .tap(lane(1), TimeUs(2_000 * MS))
        .build()
        .unwrap();
    let mut h = Harness::empty(&aligned, &full(0));
    h.frame(700, &[]);
    assert_eq!(h.start(timer::BEAT), Some(500 * MS));
    assert_eq!(crossing(&aligned.scroll, 1), 500 * MS);
}

#[test]
fn the_beat_follows_the_exact_playhead_at_a_fractional_boundary() {
    let dir = tempfile::tempdir().unwrap();
    let text = "#BPM 9375000\n#WAV01 a.wav\n#00011:00010000\n";
    let chart = bms_parser::load_bms(text.as_bytes(), dir.path(), &Default::default())
        .unwrap()
        .chart;
    assert_eq!(chart.lanes[1][0].time, TimeUs(6));
    assert_eq!(crossing(&chart.scroll, 1), 7);
    let mut h = Harness::empty(&chart, &full(0));
    h.frame_us(5, &[]);
    assert_eq!(h.start(timer::BEAT), Some(0));
    h.frame_us(6, &[]);
    assert_eq!(h.start(timer::BEAT), Some(6));
    assert_eq!(h.play.display_position(), chart.lanes[1][0].pos);
}

#[test]
fn an_element_ages_without_overflow() {
    let chart = taps(&[1_000]);
    let mut first = [None; 9];
    first[Prop::X as usize] = Some(1);
    let mut last = [None; 9];
    last[Prop::X as usize] = Some(2);
    let track = Track::new(
        &[
            KeyDef {
                at: TimeUs(0),
                props: first,
            },
            KeyDef {
                at: TimeUs(1_000 * MS),
                props: last,
            },
        ],
        Ease::Linear,
        End::Hold,
    )
    .unwrap();
    let skin = load(
        Vec::new(),
        vec![ElementDef {
            track,
            ..element(TimerRef::Builtin(timer::READY), 0)
        }],
    )
    .unwrap();
    let ctx = PlayContext {
        attempt: Attempt::Full {
            lead_in: TimeUs(i64::MAX),
            finish: play_support::NO_FINISH,
        },
        ..full(0)
    };
    let mut h = Harness::new(skin, &chart, &ctx);
    h.frame_us(i64::MIN + 1, &[]);
    assert_eq!(h.batch.quads()[0].rect[0], 1.0);
    h.frame_us(i64::MAX, &[]);
    assert_eq!(h.start(timer::READY), Some(i64::MIN + 1));
    assert_eq!(h.batch.quads().len(), 1);
    assert_eq!(h.batch.quads()[0].rect[0], 2.0);
}

#[test]
fn time_extremes_neither_panic_nor_wrap() {
    let chart = taps(&[1_000]);
    let mut h = Harness::empty(&chart, &full(1_000));
    h.frame_us(i64::MAX, &[]);
    assert_eq!(h.elapsed(timer::PLAY), i32::MAX);
    let b = h.start(timer::BEAT).unwrap();
    assert!(b <= bms_model::DOMAIN);
    h.frame_us(i64::MAX - 1, &[]);
    assert_eq!(h.start(timer::BEAT), Some(b));
    let mut h = Harness::empty(
        &chart,
        &PlayContext {
            attempt: Attempt::Full {
                lead_in: TimeUs(i64::MAX),
                finish: play_support::NO_FINISH,
            },
            ..full(0)
        },
    );
    h.offset = TimeUs(i64::MAX - 1);
    h.frame_us(i64::MIN + 1, &[]);
    assert_eq!(h.start(timer::READY), Some(i64::MIN + 1));
    assert_eq!(h.elapsed(timer::READY), 0);
    assert_eq!(h.start(timer::BEAT), None);
    h.offset = TimeUs(-1);
    h.frame_us(i64::MIN + 1, &[]);
    let b = h.start(timer::BEAT).unwrap();
    assert!(
        (-bms_model::DOMAIN + 1..=bms_model::DOMAIN + 1).contains(&b),
        "{b}"
    );
    let skin = load(Vec::new(), Vec::new()).unwrap();
    let early = Section {
        start: TimeUs(i64::MIN),
        ..section(0, 1, 1)
    };
    assert_eq!(
        skin.prepare(&chart, &in_section(&early)).err(),
        Some(PrepareError::Overflow)
    );
    let negative = Section {
        lead_in: TimeUs(-1),
        ..section(0, 1, 0)
    };
    assert_eq!(
        skin.prepare(&chart, &in_section(&negative)).err(),
        Some(PrepareError::NegativeLeadIn)
    );
    assert_eq!(
        skin.prepare(
            &chart,
            &PlayContext {
                attempt: Attempt::Full {
                    lead_in: TimeUs(-1),
                    finish: play_support::NO_FINISH
                },
                ..full(0)
            }
        )
        .err(),
        Some(PrepareError::NegativeLeadIn)
    );
    let one_gauge = Section {
        initial_gauges: vec![pct(50)],
        ..section(0, 1, 0)
    };
    assert_eq!(
        skin.prepare(&chart, &in_section(&one_gauge)).err(),
        Some(PrepareError::InitialGauges {
            expected: 2,
            got: 1
        })
    );
    assert!(skin.prepare(&chart, &in_section(&section(5, 5, 0))).is_ok());
}

fn practice_chart() -> Chart {
    ChartBuilder::new(BPM_150)
        .tap(lane(1), TimeUs(5_000 * MS))
        .tap(lane(1), TimeUs(10_000 * MS))
        .tap(lane(1), TimeUs(15_000 * MS))
        .tap(lane(1), TimeUs(20_000 * MS))
        .tap(lane(1), TimeUs(25_000 * MS))
        .long(lane(2), TimeUs(16_000 * MS), TimeUs(19_000 * MS))
        .long(lane(3), TimeUs(18_000 * MS), TimeUs(21_000 * MS))
        .mine(lane(4), TimeUs(12_000 * MS), 10)
        .build()
        .unwrap()
}

#[test]
fn a_practice_round() {
    let chart = practice_chart();
    let s = section(10_000, 20_000, 2_000);
    for round in 0..2 {
        let mut h = Harness::empty(&chart, &in_section(&s));
        h.frame_us(7_999_999, &[]);
        assert_eq!(h.start(timer::READY), None, "round {round}");
        h.frame(8_000, &[]);
        assert_eq!(h.field(field::NOTES), 3);
        assert_eq!(h.field(field::CHART_NOTES), 7);
        assert_eq!(h.start(timer::READY), Some(8_000 * MS));
        assert_eq!(h.start(timer::PLAY), None);
        h.frame(
            10_000,
            &[ev(
                10_000,
                judged(1, 1, Judgment::Perfect, Some(0), None, 1),
            )],
        );
        assert_eq!(h.start(timer::PLAY), Some(10_000 * MS));
        h.frame(
            16_000,
            &[
                ev(15_000, judged(1, 2, Judgment::Great, Some(0), None, 2)),
                ev(16_000, play_support::ln_held(2, 0, Judgment::Perfect)),
            ],
        );
        h.frame(
            19_000,
            &[
                ev(19_000, play_support::hold_ended(2, 0)),
                ev(19_000, judged(2, 0, Judgment::Perfect, Some(0), None, 3)),
            ],
        );
        assert_eq!(h.start(timer::FULL_COMBO), None);
    }
}

fn judge_in_order(h: &mut Harness, from: usize, combos: &[u32]) {
    let notes: [(i64, u8, usize, Option<i64>); 7] = [
        (5_000, 1, 0, None),
        (10_000, 1, 1, None),
        (15_000, 1, 2, None),
        (19_000, 2, 0, Some(16_000)),
        (20_000, 1, 3, None),
        (21_000, 3, 0, Some(18_000)),
        (25_000, 1, 4, None),
    ];
    let mut events = Vec::new();
    for (&(ms, l, note, head), &combo) in notes.iter().skip(from).zip(combos) {
        let (judgment, deviation) = if combo == 0 {
            (Judgment::Poor, None)
        } else {
            (Judgment::Perfect, Some(0))
        };
        if let Some(head) = head.filter(|_| combo > 0) {
            events.push(ev(head, play_support::ln_held(l, note, judgment)));
            events.push(ev(ms, play_support::hold_ended(l, note)));
        }
        events.push(ev(ms, judged(l, note, judgment, deviation, None, combo)));
    }
    events.sort_by_key(|e| e.time);
    for moment in events.chunk_by(|a, b| a.time == b.time) {
        let us = moment[0].time.0;
        h.frame_us(us - MS, &[]);
        assert_eq!(h.start(timer::FULL_COMBO), None, "before {us} us");
        h.frame_us(us, moment);
    }
}

// Source: SF-019
#[test]
fn the_full_combo_needs_the_whole_charts_count() {
    let chart = practice_chart();
    let s = section(10_000, 20_000, 2_000);
    let mut h = Harness::empty(&chart, &in_section(&s));
    h.frame(8_000, &[]);
    assert_eq!(h.field(field::NOTES), 3);
    judge_in_order(&mut h, 1, &[1, 2, 3]);
    for ms in [19_500, 20_000, 21_000] {
        h.frame(ms, &[]);
        assert_eq!(h.start(timer::FULL_COMBO), None, "partial at {ms} ms");
    }
    let s = section(4_000, 30_000, 2_000);
    let mut h = Harness::empty(&chart, &in_section(&s));
    h.frame(2_000, &[]);
    assert_eq!(h.field(field::NOTES), 7);
    judge_in_order(&mut h, 0, &[1, 2, 3, 4, 5, 6, 7]);
    assert_eq!(h.start(timer::FULL_COMBO), Some(25_000 * MS));
    let mut h = Harness::empty(&chart, &in_section(&s));
    h.frame(2_000, &[]);
    judge_in_order(&mut h, 0, &[1, 2, 3, 0, 1, 2, 3]);
    h.frame(30_000, &[]);
    assert_eq!(h.start(timer::FULL_COMBO), None);
    let s = section(7_000, 30_000, 2_000);
    let mut h = Harness::empty(&chart, &in_section(&s));
    h.frame(5_000, &[]);
    assert_eq!(h.field(field::NOTES), 6);
    judge_in_order(&mut h, 1, &[1, 2, 3, 4, 5, 6]);
    h.frame(30_000, &[]);
    assert_eq!(h.start(timer::FULL_COMBO), None);
    let mut h = Harness::empty(&chart, &full(0));
    h.frame(0, &[]);
    judge_in_order(&mut h, 0, &[1, 2, 3, 4, 5, 6, 7]);
    assert_eq!(h.start(timer::FULL_COMBO), Some(25_000 * MS));
}

#[test]
fn targets_match_the_evaluators() {
    let chart = practice_chart();
    let preset = rules::tapestry();
    let skin = load(Vec::new(), Vec::new()).unwrap();
    let gauges: Vec<_> = preset
        .gauges
        .iter()
        .map(skin_model::GaugeDesc::from_rule)
        .collect();
    let edge = Section {
        initial_gauges: preset.gauges.iter().map(|g| g.start).collect(),
        ..section(10_000, 20_000, 2_000)
    };
    let full_ctx = PlayContext {
        meta: skin_model::ChartMetadata::UNKNOWN,
        autoplay: false,
        gauges: &gauges,
        attempt: Attempt::Full {
            lead_in: TimeUs(0),
            finish: play_support::NO_FINISH,
        },
        empty_poor_breaks_combo: preset.empty_poor.breaks_combo,
        empty_poor_counted: preset.empty_poor.counted,
        scratch: Side::Left,
        ln_mode: bms_model::LnMode::Ln,
        last_note_end: TimeUs(0),
        bpm_range: None,
        bpm_whole_change: None,
        play_level: None,
        score: skin_model::PlayScore::NONE,
        bga_shown: true,
        lane_option: 0,
        lane_assist: skin_model::LaneAssist::OFF,
        replay: false,
    };
    let section_ctx = PlayContext {
        attempt: Attempt::Section(&edge),
        ..full_ctx
    };
    for (section, ctx) in [(None, full_ctx), (Some(edge.clone()), section_ctx)] {
        let evaluation = eval::evaluate(
            &chart,
            &EvalInput {
                section,
                ..EvalInput::default()
            },
            &preset,
        )
        .unwrap();
        let judged = evaluation
            .events
            .iter()
            .filter(|e| matches!(e.kind, JudgeEventKind::Judged { .. }))
            .count();
        let mut h = Harness::new(skin.clone(), &chart, &ctx);
        h.gauges = evaluation.gauges.iter().map(|g| state(g.value)).collect();
        h.frame(0, &[]);
        assert_eq!(usize::try_from(h.field(field::NOTES)).unwrap(), judged);
    }
}

#[test]
fn two_elements_share_one_when_timer() {
    let chart = taps(&[1_000]);
    let mut b_props = [None; 9];
    b_props[Prop::X as usize] = Some(2);
    let b_track = Track::new(
        &[
            KeyDef {
                at: TimeUs(100 * MS),
                props: b_props,
            },
            KeyDef {
                at: TimeUs(300 * MS),
                props: [None; 9],
            },
        ],
        Ease::Linear,
        End::Hide,
    )
    .unwrap();
    let skin = load(
        vec![bool_program("combo >= 2")],
        vec![
            element(TimerRef::When(0), 1),
            ElementDef {
                track: b_track,
                ..element(TimerRef::When(0), 0)
            },
        ],
    )
    .unwrap();
    let mut h = Harness::new(skin, &chart, &full(0));
    let drawn = |h: &Harness| -> Vec<f32> { h.batch.quads().iter().map(|q| q.rect[0]).collect() };
    let w = timer::BUILTIN;
    h.tally = tally(1);
    h.frame(900, &[]);
    assert_eq!(h.start(w), None);
    assert!(drawn(&h).is_empty());
    h.tally = tally(2);
    h.frame(1_000, &[]);
    assert_eq!(h.start(w), Some(1_000 * MS));
    assert_eq!(drawn(&h), [1.0]);
    h.tally = tally(3);
    h.frame(1_100, &[]);
    assert_eq!(h.start(w), Some(1_000 * MS));
    assert_eq!(h.elapsed(w), 100);
    assert_eq!(drawn(&h), [1.0, 2.0]);
    h.tally = tally(0);
    h.frame(1_500, &[]);
    assert_eq!(h.start(w), None);
    assert_eq!(h.elapsed(w), TIMER_OFF);
    assert!(drawn(&h).is_empty());
    h.tally = tally(2);
    h.frame(2_000, &[]);
    assert_eq!(h.start(w), Some(2_000 * MS));
    assert_eq!(drawn(&h), [1.0]);
    h.frame(2_100, &[]);
    assert_eq!(drawn(&h), [1.0, 2.0]);
}

#[test]
fn no_when_reads_a_when() {
    let err = compile("on(w0)", &Scope::new(&PLAY), Ty::Bool).unwrap_err();
    assert!(matches!(err.kind, ErrorKind::UnknownTimer { .. }));
    let mut timers = PLAY.timers.to_vec();
    timers.push(TimerDef {
        name: "w0",
        export: Export::TapestryOnly,
    });
    let extended: &'static Schema = Box::leak(Box::new(Schema {
        timers: timers.leak(),
        ..PLAY
    }));
    let reads_when = compile("on(w0)", &Scope::new(extended), Ty::Bool).unwrap();
    let chart = taps(&[1_000]);
    let skin = load(
        vec![bool_program("on(play)"), reads_when.clone()],
        vec![
            element(TimerRef::When(0), 1),
            element(TimerRef::When(1), 2),
            ElementDef {
                visible: Some(reads_when),
                ..element(TimerRef::Builtin(timer::PLAY), 3)
            },
        ],
    )
    .unwrap();
    let mut h = Harness::new(skin, &chart, &full(0));
    for now in [0, 16] {
        h.frame(now, &[]);
        assert_eq!(h.start(timer::BUILTIN), Some(0), "at {now}");
        assert_eq!(h.start(timer::BUILTIN + 1), None, "at {now}");
        assert_eq!(h.elapsed(timer::BUILTIN + 1), TIMER_OFF, "at {now}");
        let xs: Vec<f32> = h.batch.quads().iter().map(|q| q.rect[0]).collect();
        assert_eq!(xs, [1.0, 3.0], "at {now}");
    }
}

#[test]
fn elements_draw_in_order_with_their_keys_and_visibility() {
    let chart = taps(&[1_000]);
    let mut hidden = element(TimerRef::Builtin(timer::PLAY), 9);
    hidden.visible = Some(bool_program("combo > 0"));
    let added = ElementDef {
        blend: Blend::Add,
        clip: Some(ClipId(3)),
        ..element(TimerRef::Builtin(timer::PLAY), 2)
    };
    let skin = load(
        Vec::new(),
        vec![element(TimerRef::Builtin(timer::READY), 1), hidden, added],
    )
    .unwrap();
    assert_eq!(skin.quad_capacity(), 3);
    assert_eq!(skin.run_capacity(), 3);
    let mut h = Harness::new(skin, &chart, &full(0));
    h.frame(0, &[]);
    let quads = h.batch.quads();
    assert_eq!(quads.len(), 2);
    assert_eq!(quads[0].rect[0], 1.0);
    assert_eq!(quads[1].rect[0], 2.0);
    let texel = [8.0 / 256.0, 8.0 / 256.0, 9.0 / 256.0, 9.0 / 256.0];
    assert_eq!(quads[1].uv, texel);
    assert_eq!(quads[1].layer, 1);
    assert_eq!(h.batch.runs().len(), 2);
    assert_eq!(h.batch.runs()[1].key.clip, Some(ClipId(3)));
    h.tally = tally(1);
    h.frame(10, &[]);
    assert_eq!(h.batch.quads().len(), 3);
    let other = load(vec![bool_program("true")], Vec::new()).unwrap();
    h.play = other.prepare(&chart, &full(0)).unwrap();
    h.frame(20, &[]);
    assert!(h.batch.quads().is_empty());
}

fn int_program(src: &str) -> skin_model::Program {
    compile(src, &Scope::new(&PLAY), Ty::Int).unwrap()
}

fn sized_program(ops: usize) -> skin_model::Program {
    fn sum(n: usize) -> String {
        if n == 1 {
            "bp".to_owned()
        } else {
            format!("({}+{})", sum(n / 2), sum(n - n / 2))
        }
    }
    let sum = sum((ops - 1) / 2);
    let src = if ops % 2 == 1 {
        format!("{sum} >= 0")
    } else {
        format!("!({sum} >= 0)")
    };
    let p = compile(&src, &Scope::new(&PLAY), Ty::Bool).unwrap();
    assert_eq!(p.op_count(), ops);
    p
}

#[test]
fn load_errors() {
    let el = || element(TimerRef::Builtin(timer::PLAY), 0);
    assert!(matches!(
        load(Vec::new(), vec![el(); MAX_ELEMENTS + 1]),
        Err(LoadError::TooManyElements { n }) if n == MAX_ELEMENTS + 1
    ));
    assert!(matches!(
        load(vec![bool_program("true"); MAX_WHEN_TIMERS + 1], Vec::new()),
        Err(LoadError::TooManyWhenTimers { n }) if n == MAX_WHEN_TIMERS + 1
    ));
    let keys: Vec<_> = (0..256)
        .map(|i| KeyDef {
            at: TimeUs(i),
            props: [None; 9],
        })
        .collect();
    let long = ElementDef {
        track: Track::new(&keys, Ease::Linear, End::Hold).unwrap(),
        ..el()
    };
    let at_limit = vec![long.clone(); MAX_SKIN_KEYS / 256];
    assert!(load(Vec::new(), at_limit.clone()).is_ok());
    let mut over = at_limit;
    over.push(el());
    assert!(matches!(
        load(Vec::new(), over),
        Err(LoadError::TooManyKeys { n }) if n == MAX_SKIN_KEYS + 1
    ));
    assert!(matches!(
        load(vec![bool_program("true"), int_program("combo")], Vec::new()),
        Err(LoadError::WhenNotBool { when: 1 })
    ));
    let not_bool = ElementDef {
        visible: Some(int_program("combo")),
        ..el()
    };
    assert!(matches!(
        load(Vec::new(), vec![el(), not_bool]),
        Err(LoadError::VisibleNotBool { element: 1 })
    ));
    for bad in [TimerRef::Builtin(timer::BUILTIN), TimerRef::When(1)] {
        assert!(matches!(
            load(vec![bool_program("true")], vec![el(), element(bad, 0)]),
            Err(LoadError::UnknownTimer { element: 1 })
        ));
    }
}

#[test]
fn operations_are_charged_once_per_program() {
    let whens = vec![sized_program(MAX_OPS); 256];
    assert_eq!(256 * MAX_OPS, skin_model::MAX_SKIN_OPS);
    let shared = load(
        whens.clone(),
        vec![element(TimerRef::When(0), 0), element(TimerRef::When(0), 0)],
    )
    .unwrap();
    assert_eq!(shared.ops().total(), skin_model::MAX_SKIN_OPS);
    let one = ElementDef {
        visible: Some(bool_program("true")),
        ..element(TimerRef::When(0), 0)
    };
    assert_eq!(one.visible.as_ref().unwrap().op_count(), 1);
    assert!(matches!(
        load(whens.clone(), vec![one.clone()]),
        Err(LoadError::Ops(_))
    ));
    let mut fewer = whens;
    fewer.truncate(255);
    assert_eq!(
        load(fewer, vec![one]).unwrap().ops().total(),
        255 * MAX_OPS + 1
    );
}

fn scored(counts: [u32; 5], empty: u32, ex: u32) -> eval::Tally {
    let [perfect, great, good, bad, poor] = counts;
    eval::Tally {
        counts: rules::PerJudgment {
            perfect,
            great,
            good,
            bad,
            poor,
        },
        ex_score: ex,
        empty_poor: empty,
        ..tally(0)
    }
}

fn rates(h: &Harness) -> (i32, i32) {
    (
        h.field(field::RATE_CURRENT_BP),
        h.field(field::RATE_WHOLE_BP),
    )
}

fn portions(h: &Harness, field: &str) -> (i32, i32) {
    let int = |src: String| {
        compile(&src, &Scope::new(&PLAY), Ty::Int)
            .unwrap()
            .eval(&h.play.state())
    };
    (int(format!("{field} / 100")), int(format!("{field} % 100")))
}

#[test]
fn rates_divide_the_ex_score_by_twice_the_targets() {
    let chart = taps(&[1_000, 2_000, 3_000, 4_000]);
    let mut h = Harness::empty(&chart, &full(0));
    h.frame(0, &[]);
    assert_eq!(rates(&h), (10_000, 0));
    assert_eq!(portions(&h, "rate.current_bp"), (100, 0));
    assert_eq!(portions(&h, "rate.whole_bp"), (0, 0));
    h.tally = scored([1, 1, 0, 0, 0], 0, 3);
    h.frame(2_000, &[]);
    assert_eq!(rates(&h), (7_500, 3_750));
    assert_eq!(portions(&h, "rate.current_bp"), (75, 0));
    assert_eq!(portions(&h, "rate.whole_bp"), (37, 50));
    h.tally = eval::Tally {
        bp: 7,
        combo: 5,
        max_combo: 5,
        ..scored([0; 5], 3, 0)
    };
    h.frame(2_100, &[]);
    assert_eq!(rates(&h), (10_000, 0));
    let none = ChartBuilder::new(BPM_150)
        .mine(lane(4), TimeUs(1_000 * MS), 10)
        .build()
        .unwrap();
    let mut h = Harness::empty(&none, &full(0));
    h.frame(0, &[]);
    assert_eq!(rates(&h), (10_000, 10_000));
}

#[test]
fn a_rate_floors_one_basis_point_value() {
    let times: Vec<i64> = (1..=100).map(|i| i * 100).collect();
    let mut h = Harness::empty(&taps(&times), &full(0));
    h.tally = scored([39, 0, 0, 0, 61], 0, 39);
    h.frame(0, &[]);
    assert_eq!(rates(&h), (1_950, 1_950));
    assert_eq!(portions(&h, "rate.current_bp"), (19, 50));
    assert_eq!(portions(&h, "rate.whole_bp"), (19, 50));
    let source = 39.0_f32 / 200.0;
    #[expect(clippy::cast_possible_truncation, reason = "the source's casts")]
    let source = ((source * 100.0) as i32, ((source * 10_000.0) as i32) % 100);
    assert_eq!(source, (19, 49));
}

fn point_after(h: &mut Harness, [pg, gr, gd]: [u32; 3], max: u32) -> i32 {
    h.tally = eval::Tally {
        max_combo: max,
        ..scored([pg, gr, gd, 0, 0], 0, 0)
    };
    h.frame(0, &[]);
    h.field(field::POINT)
}

#[test]
fn the_point_is_exact_and_saturates() {
    let chart = |n: i64| taps(&(1..=n).map(|i| i * 10).collect::<Vec<_>>());
    let mut four = Harness::empty(&chart(4), &full(0));
    assert_eq!(point_after(&mut four, [4, 0, 0], 4), 200_000);
    four.tally = eval::Tally {
        combo: 1,
        max_combo: 3,
        ..scored([4, 0, 0, 0, 0], 0, 0)
    };
    four.frame(0, &[]);
    assert_eq!(four.field(field::POINT), 187_500);
    let mut seven = Harness::empty(&chart(7), &full(0));
    assert_eq!(point_after(&mut seven, [1, 1, 1], 1), 45_713);
    let mut many = Harness::empty(&chart(22_000), &full(0));
    assert_eq!(point_after(&mut many, [0, 22_000, 0], 22_000), 150_000);
    assert_eq!(point_after(&mut many, [0, 0, 107_375], 0), 97_613);
    let mut one = Harness::empty(&chart(1), &full(0));
    assert_eq!(point_after(&mut one, [14_316, 0, 0], 1), 2_147_450_000);
    assert_eq!(point_after(&mut one, [14_316, 0, 0], 2), i32::MAX);
    assert_eq!(point_after(&mut one, [0, 0, 0], 50_000), i32::MAX);
    let none = ChartBuilder::new(BPM_150)
        .mine(lane(4), TimeUs(1_000 * MS), 10)
        .build()
        .unwrap();
    let mut none = Harness::empty(&none, &full(0));
    assert_eq!(point_after(&mut none, [3, 2, 1], 3), 0);
}

#[test]
fn a_sections_point_is_over_its_targets() {
    let chart = taps(&[1_000, 31_000, 32_000, 61_000]);
    let s = section(30_000, 60_000, 1_000);
    let mut h = Harness::empty(&chart, &in_section(&s));
    assert_eq!(point_after(&mut h, [2, 0, 0], 2), 200_000);
    assert_eq!(h.field(field::NOTES), 2);
    assert_eq!(h.field(field::CHART_NOTES), 4);
}

#[test]
fn a_rate_is_not_capped_and_never_overflows() {
    let mut h = Harness::empty(&taps(&[1_000]), &full(0));
    h.tally = scored([1, 0, 0, 0, 0], 0, 3);
    h.frame(0, &[]);
    assert_eq!(rates(&h), (15_000, 15_000));
    assert_eq!(portions(&h, "rate.current_bp"), (150, 0));
    h.tally = scored([u32::MAX; 5], 0, u32::MAX);
    h.frame(16, &[]);
    assert_eq!(rates(&h), (1_000, i32::MAX));
    h.tally = scored([1, 0, 0, 0, 0], 0, u32::MAX);
    h.frame(32, &[]);
    assert_eq!(rates(&h), (i32::MAX, i32::MAX));
    assert_eq!(portions(&h, "rate.current_bp"), (i32::MAX / 100, 47));
}

#[test]
fn the_empty_poor_policy_leaves_the_judged_targets_alone() {
    let chart = taps(&[1_000, 2_000]);
    let device = eval::DeviceProfile {
        sources: vec![eval::SourceProfile {
            input_offset: TimeUs(0),
            bindings: vec![eval::Binding {
                control: eval::ControlId(1),
                lane: lane(1),
            }],
            axes: Vec::new(),
        }],
    };
    let key = |ms: i64, value: i32| eval::PhysicalInputEvent {
        received: TimeUs(ms * MS),
        source: eval::SourceId(0),
        kind: eval::InputKind::Control {
            control: eval::ControlId(1),
            value,
        },
    };
    let mut seen = Vec::new();
    for counted in [false, true] {
        let mut preset = rules::tapestry();
        preset.empty_poor.counted = counted;
        let evaluation = eval::evaluate(
            &chart,
            &EvalInput {
                events: vec![key(1_000, 1), key(1_050, 0), key(1_600, 1), key(1_650, 0)],
                device: device.clone(),
                ..EvalInput::default()
            },
            &preset,
        )
        .unwrap();
        let t = evaluation.tally;
        assert_eq!(t.empty_poor, 1, "counted {counted}");
        assert_eq!(t.counts.poor, 1 + u32::from(counted));
        let ctx = PlayContext {
            empty_poor_counted: counted,
            ..full(0)
        };
        let mut h = Harness::empty(&chart, &ctx);
        h.tally = t;
        h.frame(3_000, &[]);
        seen.push((t.ex_score, rates(&h)));
    }
    assert_eq!(seen[0], seen[1]);
    let (ex, (current, whole)) = seen[0];
    let want = i32::try_from(10_000 * u64::from(ex) / 4).unwrap();
    assert_eq!((current, whole), (want, want));
}

#[test]
fn the_rates_read_the_snapshot_in_the_same_frame() {
    let chart = taps(&[1_000, 2_000]);
    let skin = load(
        vec![bool_program(
            "rate.current_bp >= 5000 && rate.whole_bp < 5000",
        )],
        vec![element(TimerRef::When(0), 1)],
    )
    .unwrap();
    let mut h = Harness::new(skin, &chart, &full(0));
    h.tally = scored([0, 1, 0, 0, 0], 0, 1);
    h.frame(1_000, &[]);
    assert_eq!(rates(&h), (5_000, 2_500));
    assert_eq!(h.start(timer::BUILTIN), Some(1_000 * MS));
    assert_eq!(h.batch.quads().len(), 1);
}

#[test]
fn the_attempt_targets_are_prepared_per_attempt() {
    let chart = practice_chart();
    let mut h = Harness::empty(&chart, &full(0));
    h.tally = scored([1, 0, 0, 0, 0], 0, 2);
    h.frame(0, &[]);
    assert_eq!(rates(&h), (10_000, 1_428));
    assert_eq!(h.field(field::CHART_NOTES), 7);
    let s = section(10_000, 20_000, 2_000);
    h.play = h.skin.prepare(&chart, &in_section(&s)).unwrap();
    h.frame(0, &[]);
    assert_eq!(h.field(field::NOTES), 3);
    assert_eq!(h.field(field::CHART_NOTES), 7);
    assert_eq!(rates(&h), (10_000, 3_333));
}

#[test]
fn the_note_count_fact_is_the_plays_field() {
    let chart = practice_chart();
    assert_eq!(skin_model::chart_notes(&chart, bms_model::LnMode::Ln), 7);
    let mut h = Harness::empty(&chart, &full(0));
    h.frame(0, &[]);
    assert_eq!(
        h.field(field::CHART_NOTES),
        skin_model::chart_notes(&chart, bms_model::LnMode::Ln)
    );
    let s = section(10_000, 20_000, 2_000);
    h.play = h.skin.prepare(&chart, &in_section(&s)).unwrap();
    h.frame(0, &[]);
    assert_eq!(h.field(field::NOTES), 3);
    assert_eq!(
        h.field(field::CHART_NOTES),
        skin_model::chart_notes(&chart, bms_model::LnMode::Ln)
    );
}

#[test]
fn an_inconsistent_snapshot_poisons_the_play() {
    use skin_model::{BuildError, LaneTimer, lane_timer};
    let chart = ChartBuilder::new(BPM_150)
        .long(lane(2), TimeUs(1_000 * MS), TimeUs(1_300 * MS))
        .build()
        .unwrap();
    let skin = || {
        load(
            Vec::new(),
            vec![element(TimerRef::Builtin(timer::READY), 1)],
        )
        .unwrap()
    };
    let ctx = PlayContext {
        empty_poor_counted: true,
        ..full(0)
    };
    let hold = lane_timer(LaneTimer::Hold, lane(2));
    let mut h = Harness::new(skin(), &chart, &ctx);
    h.frame(
        1_000,
        &[ev(1_000, play_support::ln_held(2, 0, Judgment::Great))],
    );
    assert_eq!(h.start(hold), Some(1_000 * MS));
    let state = |h: &Harness| {
        let s = h.play.state();
        (s.fields.to_vec(), s.timers.to_vec())
    };
    let before = state(&h);
    let quads = h.batch.quads().to_vec();
    assert_eq!(quads.len(), 1);
    let frame = |h: &mut Harness, now: i64, effects: &[eval::JudgeEvent]| {
        let tally = h.tally;
        let layout = h.layout;
        let f = skin_model::SkinFrame {
            judgments: None,
            app: skin_model::AppReadouts::LAUNCH,
            state_us: 0,
            screen_us: 0,
            now: TimeUs(now * MS),
            display_offset: TimeUs(0),
            tally: &tally,
            gauges: &h.gauges,
            gauge: 0,
            effects,
            notes: &h.notes,
            offsets: skin_model::Offsets::NONE,
            input: &eval::InputFacts::NONE,
            complete: false,
            playing: true,
            closing: None,
            fading: None,
            target: h.target,
            layout: &layout,
            turntable: 0,
            lanes: h.view,
            readouts: play_support::readouts_for(h.view),
        };
        h.skin.build(&mut h.play, &f, &h.uvs, &mut h.batch)
    };
    h.tally = scored([0, 1, 0, 0, 1], 2, 2);
    let ended = [ev(1_100, play_support::hold_ended(2, 0))];
    assert_eq!(
        frame(&mut h, 1_100, &ended),
        Err(BuildError::InconsistentTally)
    );
    assert_eq!(state(&h), before);
    assert_eq!(h.batch.quads(), &quads[..]);
    h.tally = scored([0, 1, 0, 0, 2], 2, 2);
    assert_eq!(
        frame(&mut h, 1_150, &ended),
        Err(BuildError::InconsistentTally)
    );
    assert_eq!(state(&h), before);
    assert_eq!(h.start(hold), Some(1_000 * MS));
    assert_eq!(h.batch.quads(), &quads[..]);
    h.play = h.skin.prepare(&chart, &ctx).unwrap();
    h.tally = scored([0, 1, 0, 0, 2], 2, 2);
    h.batch.clear();
    assert_eq!(frame(&mut h, 1_200, &[]), Ok(()));
    assert_eq!(h.batch.quads().len(), 1);
    assert_eq!(rates(&h), (10_000, 10_000));
}

const COVERS_OFF: CoverSettings = CoverSettings {
    cover: 0,
    lift: 0,
    hidden: 0,
    cover_enabled: false,
    lift_enabled: false,
    hidden_enabled: false,
    adjusting: false,
};

const UNKNOWN: FrameReadouts = FrameReadouts {
    covers: COVERS_OFF,
    ..FrameReadouts::UNAVAILABLE
};

fn ratio(numerator: u128, denominator: u128) -> Option<DurationRatio> {
    Some(DurationRatio {
        numerator,
        denominator,
    })
}

fn readout_fields(h: &Harness) -> &[i32] {
    let fields = h.play.state().fields;
    &fields[usize::from(field::BPM_CURRENT_X100)..=usize::from(field::DURATION_VALID)]
}

fn finishing(lead_in_ms: i64, finish_ms: i64) -> PlayContext<'static> {
    PlayContext {
        attempt: Attempt::Full {
            lead_in: TimeUs(lead_in_ms * MS),
            finish: TimeUs(finish_ms * MS),
        },
        ..full(lead_in_ms)
    }
}

fn clocks(h: &Harness) -> (i32, i32) {
    (
        h.field(field::TIME_REMAINING_S),
        h.field(field::TIME_ELAPSED_S),
    )
}

#[test]
fn the_hispeed_fix_reads_the_frame() {
    let chart = ChartBuilder::new(BPM_150)
        .tap(lane(1), TimeUs(1_000 * MS))
        .build()
        .unwrap();
    let mut h = Harness::empty(&chart, &full(0));
    for (t, fix) in (0..=4).enumerate() {
        h.readouts = Some(FrameReadouts {
            fix_hispeed: fix,
            ..UNKNOWN
        });
        h.frame(100 * i64::try_from(t).unwrap(), &[]);
        assert_eq!(h.field(field::SETTINGS_FIX_HISPEED), i32::from(fix));
    }
    h.readouts = Some(FrameReadouts {
        fix_hispeed: 5,
        ..UNKNOWN
    });
    assert_eq!(
        h.try_frame_us(600 * MS, &[]),
        Err(skin_model::BuildError::InvalidReadouts)
    );
}

#[test]
fn the_display_offset_reads_whole_ms_truncated_and_live() {
    let chart = ChartBuilder::new(BPM_150)
        .tap(lane(1), TimeUs(1_000 * MS))
        .build()
        .unwrap();
    let mut h = Harness::empty(&chart, &full(0));
    let cases = [
        (-15_600, -15),
        (-15_000, -15),
        (-999, 0),
        (0, 0),
        (1_000, 1),
        (1_500, 1),
        (15_000, 15),
        (i64::MAX, i32::MAX - 1),
        (i64::MIN, -(i32::MAX - 1)),
    ];
    for (t, (us, ms)) in cases.into_iter().enumerate() {
        h.offset = TimeUs(us);
        h.frame(100 * i64::try_from(t).unwrap(), &[]);
        assert_eq!(h.field(field::DISPLAY_OFFSET_MS), ms, "{us}");
    }
}

fn two_tempos() -> Chart {
    let b = (0..10).fold(ChartBuilder::new(120_000), |b, i| {
        b.tap(lane(1), TimeUs((1_000 + 100 * i) * MS))
    });
    (0..11)
        .fold(b.bpm(TimeUs(5_000 * MS), 180_000), |b, i| {
            b.tap(lane(2), TimeUs((6_000 + 100 * i) * MS))
        })
        .bpm(TimeUs(9_000 * MS), 200_000)
        .build()
        .unwrap()
}

#[test]
fn the_main_bpm_reads_the_whole_charts_main_truncated() {
    let chart = two_tempos();
    let bpm = |milli| bms_model::Tempo::from_milli(milli);
    let read = |ctx: &PlayContext<'_>| {
        let mut h = Harness::empty(&chart, ctx);
        h.readouts = Some(FrameReadouts {
            bpm_current_x100: Some(12_000),
            ..UNKNOWN
        });
        h.frame(1_200, &[]);
        let first = (
            h.field(field::CHART_MAIN_BPM),
            h.field(field::CHART_MAIN_BPM_VALID),
        );
        h.frame(7_000, &[]);
        let later = (
            h.field(field::CHART_MAIN_BPM),
            h.field(field::CHART_MAIN_BPM_VALID),
        );
        assert_eq!(first, later, "constant over the attempt");
        first
    };
    let with_main = |main, ctx: PlayContext<'static>| PlayContext {
        bpm_range: Some(BpmRange {
            min_x100: 12_000,
            max_x100: 20_000,
        }),
        score: skin_model::PlayScore {
            main,
            ..skin_model::PlayScore::NONE
        },
        ..ctx
    };
    assert_eq!(read(&with_main(bpm(180_000), full(0))), (180, 1));
    assert_eq!(read(&with_main(bpm(180_700), full(0))), (180, 1));
    assert_eq!(read(&with_main(bpm(150_700), full(0))), (150, 1));
    assert_eq!(read(&with_main(bpm(150_000), full(0))), (150, 1));
    let s = section(500, 3_000, 0);
    let in_round = PlayContext {
        score: skin_model::PlayScore {
            main: bpm(180_000),
            speed: bms_model::Speed::from_twentieths(10).unwrap(),
            ..skin_model::PlayScore::NONE
        },
        ..in_section(&s)
    };
    let mut h = Harness::empty(&chart, &in_round);
    h.frame(1_200, &[]);
    assert_eq!(
        (
            h.field(field::CHART_MAIN_BPM),
            h.field(field::CHART_MAIN_BPM_VALID)
        ),
        (180, 1)
    );
    assert_eq!(read(&with_main(None, full(0))), (0, 0));
    let past = bms_model::Tempo::from_units(
        (u128::from(READOUT_MAX.unsigned_abs()) + 1) * bms_model::Tempo::UNITS_PER_BPM,
    );
    assert_eq!(read(&with_main(past, full(0))), (0, 0));
    let last = bms_model::Tempo::from_units(
        u128::from(READOUT_MAX.unsigned_abs()) * bms_model::Tempo::UNITS_PER_BPM,
    );
    assert_eq!(read(&with_main(last, full(0))), (READOUT_MAX, 1));
}

#[test]
fn the_clocks_count_to_the_finish() {
    let chart = ChartBuilder::new(BPM_150)
        .sound("bgm.wav")
        .tap(lane(1), TimeUs(17_000 * MS))
        .bgm(TimeUs(19_000 * MS), bms_model::SoundId(0))
        .build()
        .unwrap();
    let mut h = Harness::empty(&chart, &finishing(1_000, 22_000));
    h.readouts = Some(UNKNOWN);
    h.frame(-500, &[]);
    assert_eq!(clocks(&h), (22, 0), "READY");
    for (ms, want) in [
        (0, (22, 0)),
        (10_000, (12, 10)),
        (17_000, (5, 17)),
        (20_000, (2, 20)),
    ] {
        h.frame(ms, &[]);
        assert_eq!(clocks(&h), want, "{ms} ms");
    }
    h.complete = true;
    h.frame(21_500, &[]);
    assert_eq!(clocks(&h), (1, 21));
    h.frame(22_000, &[]);
    assert_eq!(clocks(&h), (0, 22));
    h.frame(30_000, &[]);
    assert_eq!(clocks(&h), (0, 30));
    for chart in [
        ChartBuilder::new(BPM_150)
            .tap(lane(1), TimeUs(3_000 * MS))
            .mine(lane(2), TimeUs(12_000 * MS), 10)
            .build()
            .unwrap(),
        ChartBuilder::new(BPM_150)
            .long(lane(2), TimeUs(1_000 * MS), TimeUs(12_000 * MS))
            .tap(lane(1), TimeUs(5_000 * MS))
            .build()
            .unwrap(),
    ] {
        let mut h = Harness::empty(&chart, &finishing(0, 9_000));
        h.frame(0, &[]);
        assert_eq!(clocks(&h), (9, 0));
        h.frame(9_000, &[]);
        assert_eq!(clocks(&h), (0, 9));
    }
}

#[test]
fn the_clocks_round_at_whole_seconds() {
    let chart = taps(&[17_000]);
    let mut h = Harness::empty(&chart, &finishing(0, 22_000));
    let end = 22_000 * MS;
    for (left_us, want) in [(0, 0), (1, 1), (999_999, 1), (1_000_000, 1), (1_000_001, 2)] {
        h.frame_us(end - left_us, &[]);
        assert_eq!(h.field(field::TIME_REMAINING_S), want, "{left_us} µs left");
    }
    for (now_us, want) in [(999_999, 0), (1_000_000, 1), (1_999_999, 1)] {
        h.frame_us(now_us, &[]);
        assert_eq!(h.field(field::TIME_ELAPSED_S), want, "{now_us} µs");
    }
}

#[test]
fn the_clocks_follow_the_attempt_not_the_display() {
    let chart = practice_chart();
    let mut h = Harness::empty(&chart, &finishing(3_000, 30_000));
    h.frame(-2_000, &[]);
    assert_eq!(clocks(&h), (30, 0));
    h.offset = TimeUs(-400 * MS);
    h.frame(2_000, &[]);
    assert_eq!(clocks(&h), (28, 2));
    let s = section(20_000, 40_000, 2_000);
    for _round in 0..2 {
        h.play = h.skin.prepare(&chart, &in_section(&s)).unwrap();
        h.offset = TimeUs(0);
        h.frame(18_500, &[]);
        assert_eq!(clocks(&h), (20, 0));
        h.offset = TimeUs(700 * MS);
        h.frame(20_000, &[]);
        assert_eq!(clocks(&h), (20, 0));
        h.frame(29_500, &[]);
        assert_eq!(clocks(&h), (11, 9));
        h.frame(45_000, &[]);
        assert_eq!(clocks(&h), (0, 25));
    }
    let empty = section(5_000, 5_000, 0);
    h.play = h.skin.prepare(&chart, &in_section(&empty)).unwrap();
    h.frame(5_000, &[]);
    assert_eq!(clocks(&h), (0, 0));
}

/// The progress (stage3.md R3, `skin/property/FloatPropertyFactory.java:
/// 128-136`) runs over the remaining time's own span, from the attempt's
/// start to the play's finish point, 22 s here, past the tap at 17 s and
/// the background sound at 19 s: 0 in READY and at the start, the share
/// rounded down in between, the whole at and after the finish; neither the
/// display offset nor completion moves it.
#[test]
fn the_progress_runs_to_the_finish() {
    let chart = ChartBuilder::new(BPM_150)
        .sound("bgm.wav")
        .tap(lane(1), TimeUs(17_000 * MS))
        .bgm(TimeUs(19_000 * MS), bms_model::SoundId(0))
        .build()
        .unwrap();
    let mut h = Harness::empty(&chart, &finishing(2_000, 22_000));
    let progress = |h: &Harness| h.field(field::TIME_PROGRESS_PPM);
    for (now_us, want) in [
        (-2_000 * MS, 0),
        (-1, 0),
        (0, 0),
        (21, 0),
        (22, 1),
        (10_000 * MS, 454_545),
        (17_000 * MS, 772_727),
        (19_000 * MS, 863_636),
        (20_000 * MS, 909_090),
        (22_000 * MS - 1, 999_999),
        (22_000 * MS, 1_000_000),
        (30_000 * MS, 1_000_000),
    ] {
        h.frame_us(now_us, &[]);
        assert_eq!(progress(&h), want, "{now_us} µs");
    }
    h.offset = TimeUs(-700 * MS);
    h.complete = true;
    h.frame(11_000, &[]);
    assert_eq!(progress(&h), 500_000);
}

#[test]
fn a_sections_progress_runs_over_its_real_time() {
    let chart = practice_chart();
    let s = section(20_000, 40_000, 2_000);
    let mut h = Harness::empty(&chart, &full(0));
    let progress = |h: &Harness| h.field(field::TIME_PROGRESS_PPM);
    for _round in 0..2 {
        h.play = h.skin.prepare(&chart, &in_section(&s)).unwrap();
        for (now_ms, want) in [
            (18_500, 0),
            (20_000, 0),
            (25_000, 250_000),
            (30_000, 500_000),
            (40_000, 1_000_000),
            (45_000, 1_000_000),
        ] {
            h.frame(now_ms, &[]);
            assert_eq!(progress(&h), want, "{now_ms} ms");
        }
    }
    let empty = section(5_000, 5_000, 1_000);
    h.play = h.skin.prepare(&chart, &in_section(&empty)).unwrap();
    h.frame(4_500, &[]);
    assert_eq!(progress(&h), 0);
    h.frame(5_000, &[]);
    assert_eq!(progress(&h), 1_000_000);
}

#[test]
fn prepare_refuses_inverted_ranges() {
    let chart = taps(&[1_000]);
    let skin = load(Vec::new(), Vec::new()).unwrap();
    let inverted = section(5_000, 4_999, 0);
    assert_eq!(
        skin.prepare(&chart, &in_section(&inverted)).err(),
        Some(PrepareError::InvalidSectionRange)
    );
    let both = section(5_000, 4_999, -1);
    assert_eq!(
        skin.prepare(&chart, &in_section(&both)).err(),
        Some(PrepareError::NegativeLeadIn)
    );
    let top = READOUT_MAX.unsigned_abs();
    let with = |min_x100, max_x100| PlayContext {
        bpm_range: Some(BpmRange { min_x100, max_x100 }),
        ..full(0)
    };
    for (min, max, ok) in [
        (15_000, 15_000, true),
        (0, top, true),
        (15_001, 15_000, false),
        (0, top + 1, false),
        (top + 1, top + 1, false),
    ] {
        let got = skin.prepare(&chart, &with(min, max)).err();
        let want = (!ok).then_some(PrepareError::InvalidBpmRange);
        assert_eq!(got, want, "{min}..{max}");
    }
    let ctx = PlayContext {
        bpm_range: Some(BpmRange {
            min_x100: 2,
            max_x100: 1,
        }),
        ..in_section(&inverted)
    };
    assert_eq!(
        skin.prepare(&chart, &ctx).err(),
        Some(PrepareError::InvalidSectionRange)
    );
}

#[test]
fn readouts_show_what_the_frame_supplies() {
    let chart = ChartBuilder::new(BPM_150)
        .tap(lane(1), TimeUs(1_000 * MS))
        .stop(TimeUs(2_000 * MS), TimeUs(1_000 * MS))
        .build()
        .unwrap();
    let ctx = PlayContext {
        bpm_range: Some(BpmRange {
            min_x100: 7_500,
            max_x100: 30_000,
        }),
        ..finishing(0, 6_000)
    };
    let mut h = Harness::empty(&chart, &ctx);
    h.readouts = Some(FrameReadouts {
        bpm_current_x100: Some(15_000),
        hispeed_x100: Some(105),
        duration: ratio(600, 1),
        covers: COVERS_OFF,
        ..UNKNOWN
    });
    h.frame(0, &[]);
    #[rustfmt::skip]
    assert_eq!(
        readout_fields(&h),
        [15_000, 7_500, 30_000, 1, 1, 6, 0, 0, 0, 0, 0, 0, 0, 0, 0, 105, 1, 600, 360, 1]
    );
    h.readouts = Some(FrameReadouts {
        bpm_current_x100: Some(0),
        hispeed_x100: Some(0),
        duration: ratio(0, 1),
        covers: COVERS_OFF,
        ..UNKNOWN
    });
    h.frame(2_500, &[]);
    assert_eq!(h.field(field::BPM_CURRENT_X100), 0);
    assert_eq!(h.field(field::BPM_CURRENT_VALID), 1);
    assert_eq!(h.field(field::HISPEED_VALID), 1);
    assert_eq!(h.field(field::DURATION_VALID), 1);
    h.readouts = Some(FrameReadouts {
        hispeed_x100: None,
        duration: ratio(6_675, 10),
        ..UNKNOWN
    });
    h.frame(2_600, &[]);
    assert_eq!(h.field(field::HISPEED_X100), 0);
    assert_eq!(h.field(field::HISPEED_VALID), 0);
    assert_eq!(h.field(field::BPM_CURRENT_VALID), 0);
    assert_eq!(
        (
            h.field(field::DURATION_MS),
            h.field(field::DURATION_GREEN),
            h.field(field::DURATION_VALID)
        ),
        (668, 400, 1)
    );
    let mut h = Harness::empty(&chart, &finishing(0, 6_000));
    h.frame(0, &[]);
    #[rustfmt::skip]
    assert_eq!(
        readout_fields(&h),
        [0, 0, 0, 0, 0, 6, 0, 0, 0, 0, 0, 1, 1, 1, 0, 0, 0, 0, 0, 0]
    );
}

#[test]
fn the_duration_rounds_half_up_before_the_green_number() {
    let chart = taps(&[1_000]);
    let mut h = Harness::empty(&chart, &full(0));
    let top = READOUT_MAX.unsigned_abs();
    for (n, d, ms, green) in [
        (6_675, 10, 668, 400),
        (6_674_999, 10_000, 667, 400),
        (3, 2, 2, 1),
        (4, 3, 1, 0),
        (5, 3, 2, 1),
        (u128::MAX, u128::MAX, 1, 0),
        (1, u128::MAX, 0, 0),
        (u128::MAX / 2, u128::MAX, 0, 0),
        (u128::MAX / 2 + 1, u128::MAX, 1, 0),
        (u128::from(top) * 2 - 1, 2, READOUT_MAX, GREEN_MAX),
    ] {
        h.readouts = Some(FrameReadouts {
            duration: ratio(n, d),
            ..UNKNOWN
        });
        h.frame(0, &[]);
        assert_eq!(
            (h.field(field::DURATION_MS), h.field(field::DURATION_GREEN)),
            (ms, green),
            "{n}/{d}"
        );
    }
}

#[test]
fn covers_show_as_stored_and_the_cover_over_the_lane() {
    let chart = taps(&[1_000]);
    let mut h = Harness::empty(&chart, &full(0));
    let covers = |h: &Harness| {
        assert_eq!(
            h.field(field::COVER_ABSOLUTE_PERMILLE),
            h.field(field::NATIVE_SUDDEN_WHITE),
            "the native white"
        );
        [
            field::COVER_PERMILLE,
            field::LIFT_PERMILLE,
            field::HIDDEN_PERMILLE,
            field::COVER_ABSOLUTE_PERMILLE,
            field::COVER_ENABLED,
            field::LIFT_ENABLED,
            field::HIDDEN_ENABLED,
            field::COVER_ADJUSTING,
        ]
        .map(|f| h.field(f))
    };
    for (ms, sudden, lift, over) in [
        (0, false, false, 500),
        (4, true, false, 500),
        (8, false, true, 375),
        (12, true, true, 375),
    ] {
        h.view = LaneView {
            cover: if sudden { 500 } else { 0 },
            lift: if lift { 250 } else { 0 },
            ..h.view
        };
        h.readouts = Some(FrameReadouts {
            covers: CoverSettings {
                cover: 500,
                lift: 250,
                cover_enabled: sudden,
                lift_enabled: lift,
                ..COVERS_OFF
            },
            ..UNKNOWN
        });
        h.frame(ms, &[]);
        let (s, l) = (i32::from(sudden), i32::from(lift));
        assert_eq!(
            covers(&h),
            [500, 250, 0, over, s, l, 0, 0],
            "SUDDEN+ {sudden}, LIFT {lift}"
        );
    }
    h.view = LaneView {
        cover: 0,
        lift: 0,
        ..h.view
    };
    h.readouts = Some(FrameReadouts {
        covers: CoverSettings {
            hidden_enabled: true,
            adjusting: true,
            ..COVERS_OFF
        },
        ..UNKNOWN
    });
    h.frame(16, &[]);
    assert_eq!(covers(&h), [0, 0, 0, 0, 0, 0, 1, 1]);
    h.view = LaneView {
        cover: 1_000,
        lift: 1_000,
        hidden: 1_000,
        ..h.view
    };
    h.readouts = None;
    h.frame(32, &[]);
    assert_eq!(covers(&h), [1_000, 1_000, 1_000, 0, 1, 1, 1, 0]);
    h.view = LaneView {
        cover: 1_500,
        lift: 0,
        hidden: 0,
        ..h.view
    };
    h.readouts = Some(FrameReadouts {
        covers: CoverSettings {
            cover: 1_000,
            cover_enabled: true,
            ..COVERS_OFF
        },
        ..UNKNOWN
    });
    h.frame(48, &[]);
    assert_eq!(covers(&h), [1_000, 0, 0, 1_000, 1, 0, 0, 0]);
}

fn invalid_readouts() -> Vec<(FrameReadouts, LaneView)> {
    let top = READOUT_MAX.unsigned_abs();
    let on = |cover, lift, hidden| CoverSettings {
        cover,
        lift,
        hidden,
        cover_enabled: true,
        lift_enabled: true,
        hidden_enabled: true,
        adjusting: false,
    };
    let stored = |cover, lift, hidden| CoverSettings {
        cover,
        lift,
        hidden,
        ..COVERS_OFF
    };
    let view = |cover, lift, hidden| LaneView {
        cover,
        lift,
        hidden,
        ..play_support::VIEW
    };
    let none = view(0, 0, 0);
    let with = |covers| FrameReadouts { covers, ..UNKNOWN };
    vec![
        (
            FrameReadouts {
                bpm_current_x100: Some(top + 1),
                ..UNKNOWN
            },
            none,
        ),
        (
            FrameReadouts {
                hispeed_x100: Some(top + 1),
                ..UNKNOWN
            },
            none,
        ),
        (
            FrameReadouts {
                duration: ratio(1, 0),
                ..UNKNOWN
            },
            none,
        ),
        (
            FrameReadouts {
                duration: ratio(u128::from(top) * 2 + 1, 2),
                ..UNKNOWN
            },
            none,
        ),
        (
            FrameReadouts {
                duration: ratio(u128::MAX, 1),
                ..UNKNOWN
            },
            none,
        ),
        (with(stored(1_001, 0, 0)), none),
        (with(stored(0, 1_001, 0)), none),
        (with(stored(0, 0, 1_001)), none),
        (with(on(300, 0, 0)), view(301, 0, 0)),
        (with(on(0, 300, 0)), view(0, 0, 0)),
        (with(on(0, 0, 999)), view(0, 0, 1_000)),
        (with(stored(0, 0, 300)), view(0, 0, 300)),
        (with(stored(300, 0, 0)), view(300, 0, 0)),
        (with(stored(0, 300, 0)), view(0, 300, 0)),
        (variant(7, ratio(1, 0)), none),
        (variant(0, ratio(u128::from(top) * 2 + 1, 2)), none),
        (variant(3, ratio(u128::MAX, 1)), none),
        (native(ratio(1, 0), None, false), none),
        (native(ratio(u128::from(top) * 2 + 1, 2), None, false), none),
        (native(None, Some(0), true), none),
        (native(None, Some(6_001), true), none),
        (native(None, Some(300), false), none),
    ]
}

fn variant(i: usize, d: Option<DurationRatio>) -> FrameReadouts {
    let mut r = UNKNOWN;
    r.duration_variants[i] = d;
    r
}

fn native(
    duration: Option<DurationRatio>,
    target_green: Option<u32>,
    floating: bool,
) -> FrameReadouts {
    FrameReadouts {
        native: NativeReadouts {
            duration,
            target_green,
            floating,
        },
        ..UNKNOWN
    }
}

fn appended_fields(h: &Harness) -> (&[i32], &[i32]) {
    let fields = h.play.state().fields;
    let first = usize::from(field::DURATION_VARIANTS);
    let native = usize::from(field::NATIVE_HISPEED_X100);
    let end = usize::from(field::NATIVE_FLOATING) + 1;
    (&fields[first..native], &fields[native..end])
}

#[test]
fn variants_round_half_up_from_the_exact_ratio() {
    let chart = taps(&[1_000]);
    let mut h = Harness::new(load(Vec::new(), Vec::new()).unwrap(), &chart, &full(0));
    let half = ratio(1_005, 2);
    let mut variants = [None; 8];
    for (v, d) in variants.iter_mut().zip([
        half,
        ratio(1_875, 2),
        ratio(1, 3),
        ratio(0, 1),
        None,
        None,
        ratio(2_000_000, 1),
        ratio(5, 6),
    ]) {
        *v = d;
    }
    h.view = LaneView {
        gain: skin_model::Gain::new(16, 5),
        cover: 0,
        lift: 300,
        hidden: 0,
    };
    h.readouts = Some(FrameReadouts {
        duration: half,
        covers: CoverSettings {
            cover: 200,
            lift: 300,
            hidden: 500,
            cover_enabled: false,
            lift_enabled: true,
            hidden_enabled: false,
            adjusting: false,
        },
        duration_variants: variants,
        native: NativeReadouts {
            duration: half,
            target_green: Some(300),
            floating: true,
        },
        ..UNKNOWN
    });
    h.frame(0, &[]);
    let (variants, native) = appended_fields(&h);
    #[rustfmt::skip]
    assert_eq!(
        variants,
        [
            503, 302, 1,
            938, 563, 1,
            0, 0, 1,
            0, 0, 1,
            0, 0, 0,
            0, 0, 0,
            2_000_000, 1_200_000, 1,
            1, 1, 1,
        ]
    );
    assert_eq!(native, [320, 1, 503, 302, 1, 300, 1, 140, 300, 350, 1]);
    assert_eq!(
        (h.field(field::DURATION_MS), h.field(field::DURATION_GREEN)),
        (503, 301)
    );
    h.view.gain = None;
    h.readouts = Some(FrameReadouts {
        covers: CoverSettings {
            cover: 200,
            lift: 300,
            hidden: 500,
            cover_enabled: false,
            lift_enabled: true,
            hidden_enabled: false,
            adjusting: false,
        },
        ..UNKNOWN
    });
    h.frame(10, &[]);
    let (variants, native) = appended_fields(&h);
    assert!(variants.iter().all(|&v| v == 0));
    assert_eq!(native, [0, 0, 0, 0, 0, 0, 0, 140, 300, 350, 0]);
}

#[test]
fn invalid_readouts_poison_the_play() {
    use skin_model::{BuildError, LaneTimer, lane_timer};
    let chart = ChartBuilder::new(BPM_150)
        .long(lane(2), TimeUs(1_000 * MS), TimeUs(1_300 * MS))
        .build()
        .unwrap();
    let hold = lane_timer(LaneTimer::Hold, lane(2));
    let skin = load(
        Vec::new(),
        vec![element(TimerRef::Builtin(timer::READY), 1)],
    )
    .unwrap();
    let ctx = PlayContext {
        empty_poor_counted: true,
        ..full(0)
    };
    let state = |h: &Harness| {
        let s = h.play.state();
        (s.fields.to_vec(), s.timers.to_vec())
    };
    for (i, (bad, bad_view)) in invalid_readouts().into_iter().enumerate() {
        let mut first = Harness::new(skin.clone(), &chart, &ctx);
        first.tally = scored([0, 0, 0, 0, 0], 1, 0);
        first.readouts = Some(bad);
        first.view = bad_view;
        assert_eq!(
            first.try_frame_us(0, &[]),
            Err(BuildError::InconsistentTally),
            "case {i}"
        );
        let mut h = Harness::new(skin.clone(), &chart, &ctx);
        h.frame(
            1_000,
            &[ev(1_000, play_support::ln_held(2, 0, Judgment::Great))],
        );
        assert_eq!(h.start(hold), Some(1_000 * MS));
        let before = state(&h);
        let ended = [ev(1_100, play_support::hold_ended(2, 0))];
        h.readouts = Some(bad);
        h.view = bad_view;
        assert_eq!(
            h.try_frame_us(1_100 * MS, &ended),
            Err(BuildError::InvalidReadouts),
            "case {i}"
        );
        assert_eq!(state(&h), before, "case {i}");
        assert_eq!(h.start(hold), Some(1_000 * MS));
        h.readouts = None;
        h.view = play_support::VIEW;
        assert_eq!(
            h.try_frame_us(1_200 * MS, &ended),
            Err(BuildError::InvalidReadouts)
        );
        assert_eq!(state(&h), before, "case {i}");
        h.play = h.skin.prepare(&chart, &ctx).unwrap();
        assert_eq!(h.try_frame_us(1_200 * MS, &[]), Ok(()));
    }
}

#[test]
fn a_skin_counts_the_clips_its_elements_name() {
    let clipped = |id: Option<u16>| ElementDef {
        clip: id.map(ClipId),
        ..element(TimerRef::Builtin(timer::READY), 0)
    };
    let skin = load(Vec::new(), vec![clipped(None)]).unwrap();
    assert_eq!(skin.clip_count(), 0);
    let skin = load(
        Vec::new(),
        vec![clipped(Some(2)), clipped(None), clipped(Some(0))],
    )
    .unwrap();
    assert_eq!(skin.clip_count(), 3);
}

#[test]
fn an_attempts_state_counts_its_buffers() {
    let empty = ChartBuilder::new(BPM_150).build().unwrap();
    let mut b = ChartBuilder::new(BPM_150);
    for k in 0..100 {
        b = b.tap(lane(1), TimeUs(1_000 * MS + k * 10 * MS));
    }
    let full_chart = b.build().unwrap();
    let base = Harness::empty(&empty, &full(1_000)).play.resident_bytes();
    let notes = Harness::empty(&full_chart, &full(1_000))
        .play
        .resident_bytes();
    assert!(base >= size_of::<skin_model::Play>() as u64, "{base}");
    assert!(notes >= base + 100 * 16, "{base} {notes}");
}

#[test]
fn an_attempts_state_counts_each_gauge() {
    let chart = ChartBuilder::new(BPM_150).build().unwrap();
    let bytes = |gauges: &[GaugeDesc]| {
        let ctx = PlayContext {
            gauges,
            ..full(1_000)
        };
        Harness::empty(&chart, &ctx).play.resident_bytes()
    };
    let one = bytes(&GAUGES[..1]);
    let three = bytes(&[GAUGES[0], GAUGES[1], GAUGES[0]]);
    let each = size_of::<GaugeDesc>() + size_of::<Option<TimeUs>>() + size_of::<GaugeValue>();
    assert_eq!(three - one, 2 * each as u64);
}

fn app_fields(h: &Harness) -> [i32; 10] {
    std::array::from_fn(|k| h.field(field::APP_FPS + u16::try_from(k).unwrap()))
}

fn app_at(uptime_ms: i64) -> skin_model::AppReadouts {
    skin_model::AppReadouts {
        fps: 59,
        uptime_us: uptime_ms * MS,
        local: skin_model::LocalTime {
            year: 2_026,
            month: 11,
            day: 11,
            hour: 23,
            minute: 59,
            second: 58,
        },
    }
}

#[test]
fn the_application_fields_read_the_frame() {
    let chart = ChartBuilder::new(BPM_150)
        .tap(lane(1), TimeUs(1_000 * MS))
        .build()
        .unwrap();
    let mut h = Harness::empty(&chart, &full(0));
    h.readouts = Some(UNKNOWN);
    h.app = app_at(3_725_999);
    for (t, playing, closing) in [
        (-500, false, None),
        (500, true, None),
        (900, false, Some(800)),
    ] {
        h.playing = playing;
        h.closing = closing.map(|c| TimeUs(c * MS));
        h.frame(t, &[]);
        assert_eq!(
            app_fields(&h),
            [59, 2_026, 11, 11, 23, 59, 58, 1, 2, 5],
            "{t}"
        );
    }
    h.app.fps = 1_024;
    h.app.local.year = 30_827;
    h.app.local.second = 0;
    h.frame(1_000, &[]);
    assert_eq!(app_fields(&h)[..7], [1_024, 30_827, 11, 11, 23, 59, 0]);
}

#[test]
fn the_uptime_fields_split_the_launch_clock() {
    let chart = ChartBuilder::new(BPM_150)
        .tap(lane(1), TimeUs(1_000 * MS))
        .build()
        .unwrap();
    let mut h = Harness::empty(&chart, &full(0));
    h.readouts = Some(UNKNOWN);
    for (t, (u, want)) in [
        (3_725_999, [1, 2, 5]),
        (90_000_000, [25, 0, 0]),
        (2_160_000_000, [600, 0, 0]),
        (2_160_061_999, [600, 1, 1]),
    ]
    .into_iter()
    .enumerate()
    {
        h.app = app_at(u);
        h.frame(100 * i64::try_from(t).unwrap(), &[]);
        assert_eq!(app_fields(&h)[7..], want, "{u}");
    }
}

#[test]
fn malformed_application_readouts_are_refused() {
    let chart = ChartBuilder::new(BPM_150)
        .tap(lane(1), TimeUs(1_000 * MS))
        .build()
        .unwrap();
    let bad = [
        skin_model::AppReadouts {
            fps: 1_025,
            ..app_at(0)
        },
        skin_model::AppReadouts {
            uptime_us: -1,
            ..app_at(0)
        },
    ];
    let mut months = app_at(0);
    months.local.month = 0;
    let mut hours = app_at(0);
    hours.local.hour = 24;
    let mut seconds = app_at(0);
    seconds.local.second = 60;
    for app in bad.into_iter().chain([months, hours, seconds]) {
        let mut h = Harness::empty(&chart, &full(0));
        h.readouts = Some(UNKNOWN);
        h.app = app;
        assert_eq!(
            h.try_frame_us(0, &[]),
            Err(skin_model::BuildError::InvalidReadouts),
            "{app:?}"
        );
    }
}

fn rhythm_chart() -> Chart {
    ChartBuilder::new(120_000)
        .bar(TimeUs(0))
        .bar(TimeUs(2_000_000))
        .bpm(TimeUs(3_000_000), 180_000)
        .stop(TimeUs(3_333_333), TimeUs(500_000))
        .bar(TimeUs(4_166_666))
        .build()
        .unwrap()
}

fn at_speed(mut chart: Chart, k: u32) -> Chart {
    let speed = bms_model::Speed::from_twentieths(k).unwrap();
    let times: Vec<TimeUs> = chart
        .timeline
        .points()
        .iter()
        .map(|p| TimeUs(i64::try_from(speed.stretch(p.at.0.unsigned_abs())).unwrap()))
        .collect();
    chart.timeline.remap(&times, speed).unwrap();
    chart
}

fn rhythm_at(h: &mut Harness, now_us: i64) -> Option<i64> {
    h.frame_us(now_us, &[]);
    h.start(timer::RHYTHM).map(|s| now_us - s)
}

#[test]
fn the_rhythm_clock_runs_through_a_stop_and_restarts_at_bars() {
    let chart = rhythm_chart();
    let want = [
        (0, 0),
        (500_000, 1_000_000),
        (1_999_000, 3_998_000),
        (2_000_000, 0),
        (3_000_000, 2_000_000),
        (3_333_333, 2_999_999),
        (3_583_333, 3_749_999),
        (3_833_333, 4_499_999),
        (4_166_665, 5_499_995),
        (4_166_666, 0),
        (4_500_000, 1_000_002),
    ];
    let mut h = Harness::empty(&chart, &full(0));
    for (now, value) in want {
        assert_eq!(rhythm_at(&mut h, now), Some(value), "at {now}");
        let mut fresh = Harness::empty(&chart, &full(0));
        assert_eq!(rhythm_at(&mut fresh, now), Some(value), "fresh at {now}");
    }
    h.frame_us(3_583_333, &[]);
    assert_eq!(h.elapsed(timer::RHYTHM), 3_749);
}

#[test]
fn the_rhythm_clock_applies_the_speed_once() {
    let chart = at_speed(
        ChartBuilder::new(120_000).bar(TimeUs(0)).build().unwrap(),
        10,
    );
    let mut h = Harness::empty(&chart, &full(0));
    assert_eq!(rhythm_at(&mut h, 1_000_000), Some(1_000_000));
    let chart = at_speed(
        ChartBuilder::new(150_000).bar(TimeUs(0)).build().unwrap(),
        26,
    );
    let mut h = Harness::empty(&chart, &full(0));
    assert_eq!(rhythm_at(&mut h, 1_000_000), Some(3_250_000));
}

#[test]
fn the_rhythm_clock_is_off_before_play() {
    assert_eq!(
        skin_model::loading_timer(timer::RHYTHM),
        Some(skin_model::LoadingTimer::Off)
    );
    let chart = rhythm_chart();
    let mut h = Harness::empty(&chart, &full(1_000));
    assert_eq!(rhythm_at(&mut h, -500_000), None);
    assert_eq!(rhythm_at(&mut h, -1), None);
    assert_eq!(rhythm_at(&mut h, 0), Some(0));
    assert_eq!(rhythm_at(&mut h, 250_000), Some(500_000));
    let s = section(3_000, 6_000, 1_000);
    let mut h = Harness::empty(&chart, &in_section(&s));
    assert_eq!(rhythm_at(&mut h, 2_500_000), None);
    assert_eq!(rhythm_at(&mut h, 2_999_999), None);
    assert_eq!(rhythm_at(&mut h, 3_000_000), Some(2_000_000));
}

#[test]
fn the_rhythm_clock_runs_the_tail_then_holds() {
    let chart = ChartBuilder::new(150_000)
        .bar(TimeUs(0))
        .bar(TimeUs(8_000_000))
        .bar(TimeUs(10_500_000))
        .tap(lane(1), TimeUs(10_000_000))
        .build()
        .unwrap();
    let mut h = Harness::empty(&chart, &finishing(0, 13_500));
    assert_eq!(rhythm_at(&mut h, 10_000_000), Some(5_000_000));
    h.playing = false;
    h.complete = true;
    assert_eq!(rhythm_at(&mut h, 11_000_000), Some(1_250_000));
    assert_eq!(rhythm_at(&mut h, 13_499_000), Some(7_497_500));
    assert_eq!(rhythm_at(&mut h, 13_500_000), Some(7_498_500));
    assert_eq!(rhythm_at(&mut h, 14_000_000), Some(7_998_500));
}

#[test]
fn a_rounds_ring_out_keeps_the_rhythm() {
    let chart = (0..=10)
        .fold(ChartBuilder::new(150_000), |b, k| {
            b.bar(TimeUs(k * 1_600_000))
        })
        .tap(lane(1), TimeUs(4_000_000))
        .build()
        .unwrap();
    let s = section(3_000, 6_000, 1_000);
    let mut h = Harness::empty(&chart, &in_section(&s));
    assert_eq!(rhythm_at(&mut h, 5_000_000), Some(500_000));
    h.playing = false;
    h.complete = true;
    assert_eq!(rhythm_at(&mut h, 6_500_000), Some(250_000));
    assert_eq!(rhythm_at(&mut h, 10_900_000), Some(3_250_000));
    assert_eq!(rhythm_at(&mut h, 11_500_000), Some(750_000));
}

#[test]
fn the_rhythm_clock_holds_after_a_stop() {
    let chart = ChartBuilder::new(150_000)
        .bar(TimeUs(0))
        .bar(TimeUs(9_506_400))
        .tap(lane(1), TimeUs(20_000_000))
        .build()
        .unwrap();
    let mut h = Harness::empty(&chart, &full(0));
    assert_eq!(rhythm_at(&mut h, 10_000_000), Some(1_234_000));
    assert_eq!(h.start(timer::RHYTHM), Some(8_766_000));
    h.closing = Some(TimeUs(10_000_000));
    h.playing = false;
    assert_eq!(rhythm_at(&mut h, 10_500_000), Some(1_734_000));
    let mut h = Harness::empty(&chart, &full(0));
    assert_eq!(rhythm_at(&mut h, 10_000_000), Some(1_234_000));
    h.closing = Some(TimeUs(10_100_000));
    assert_eq!(rhythm_at(&mut h, 10_200_000), Some(1_434_000));
    let mut h = Harness::empty(&chart, &full(0));
    assert_eq!(rhythm_at(&mut h, 10_000_000), Some(1_234_000));
    h.playing = false;
    assert_eq!(rhythm_at(&mut h, 10_500_000), Some(1_734_000));
}

#[test]
fn the_rhythm_clock_rebuilds_when_now_goes_back() {
    let chart = rhythm_chart();
    let mut h = Harness::empty(&chart, &full(1_000));
    assert_eq!(rhythm_at(&mut h, 4_500_000), Some(1_000_002));
    assert_eq!(rhythm_at(&mut h, 2_500_000), Some(1_000_000));
}

#[test]
fn a_practice_round_starts_the_rhythm_clock_mid_bar() {
    let chart = at_speed(
        ChartBuilder::new(120_000)
            .bar(TimeUs(0))
            .bar(TimeUs(2_000_000))
            .build()
            .unwrap(),
        10,
    );
    let s = section(5_000, 8_000, 1_000);
    let mut h = Harness::empty(&chart, &in_section(&s));
    assert_eq!(rhythm_at(&mut h, 4_999_999), None);
    assert_eq!(rhythm_at(&mut h, 5_000_000), Some(1_000_000));
}

#[test]
fn an_overflowing_rhythm_is_off() {
    let mut chart = ChartBuilder::new(120_000).bar(TimeUs(0)).build().unwrap();
    let row = bms_model::TimelinePoint {
        at: TimeUs(0),
        pos: bms_model::Position(0),
        tempo: bms_model::Tempo::MAX,
    };
    chart.timeline = bms_model::ChartTimeline::new(
        vec![row],
        vec![bms_model::TimelineId(0)],
        bms_model::Tempo::MAX,
        bms_model::Speed::NORMAL,
    )
    .unwrap();
    let mut h = Harness::empty(&chart, &full(0));
    assert_eq!(rhythm_at(&mut h, 100), Some(1_666_666_666_666));
    assert_eq!(rhythm_at(&mut h, 10_000_000_000), None);
}

#[test]
fn the_length_field_is_the_1x_charts_length() {
    let mut chart = two_tempos();
    let read = |chart: &bms_model::Chart, ctx: &PlayContext<'_>, at: &[i64]| {
        let mut h = Harness::empty(chart, ctx);
        at.iter()
            .map(|&ms| {
                h.frame(ms, &[]);
                h.field(field::CHART_LENGTH_MS)
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(read(&chart, &full(0), &[0]), [0], "built in code");
    chart.meta.length = TimeUs(125_400_999);
    assert_eq!(
        read(&chart, &full(1_000), &[-500, 1_200, 60_000]),
        [125_400; 3]
    );
    let s = section(500, 3_000, 0);
    let in_round = PlayContext {
        score: skin_model::PlayScore {
            speed: bms_model::Speed::from_twentieths(10).unwrap(),
            ..skin_model::PlayScore::NONE
        },
        ..in_section(&s)
    };
    for _round in 0..2 {
        assert_eq!(read(&chart, &in_round, &[400, 1_200]), [125_400; 2]);
    }
    chart.meta.length = TimeUs(i64::MAX);
    assert_eq!(read(&chart, &full(0), &[0]), [i32::MAX]);
}
