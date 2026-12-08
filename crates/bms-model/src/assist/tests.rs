use super::{AssistOptions, assist_applied};
use crate::{Chart, ChartBuilder, Lane, Note, NoteKind, Position, SoundId, TimeUs};

fn lane(i: u8) -> Lane {
    Lane::new(i).unwrap()
}

fn base() -> ChartBuilder {
    ChartBuilder::new(120_000)
        .sound("a")
        .bar(TimeUs(0))
        .bar(TimeUs(2_000_000))
        .tap(lane(1), TimeUs(500_000))
        .tap(lane(2), TimeUs(3_000_000))
}

fn plain() -> Chart {
    base().build().unwrap()
}

fn only(f: impl FnOnce(&mut AssistOptions)) -> AssistOptions {
    let mut o = AssistOptions::NONE;
    f(&mut o);
    o
}

#[test]
fn every_option_set_round_trips_through_its_byte_and_bit_7_is_refused() {
    for bits in 0..=u8::MAX {
        match AssistOptions::from_bits(bits) {
            Some(o) => {
                assert!(bits < 0x80);
                assert_eq!(o.bits(), bits);
            }
            None => assert!(bits >= 0x80),
        }
    }
    assert_eq!(only(|o| o.expand_judge = true).bits(), 1);
    assert_eq!(only(|o| o.no_mine = true).bits(), 1 << 6);
}

#[test]
fn each_chart_dependent_option_applies_only_when_the_chart_has_what_it_changes() {
    let tempo = base().bpm(TimeUs(1_000_000), 150_000).build().unwrap();
    let same_tempo = base().bpm(TimeUs(1_000_000), 120_000).build().unwrap();
    let stop = base()
        .stop(TimeUs(1_000_000), TimeUs(250_000))
        .build()
        .unwrap();
    let long = base()
        .long(lane(3), TimeUs(1_000_000), TimeUs(1_500_000))
        .build()
        .unwrap();
    let mine = base().mine(lane(4), TimeUs(1_000_000), 10).build().unwrap();
    let cases: [(AssistOptions, &[&Chart], &[&Chart]); 4] = [
        (
            only(|o| o.constant = true),
            &[&tempo, &stop],
            &[&plain(), &same_tempo, &long, &mine],
        ),
        (
            only(|o| o.bpm_guide = true),
            &[&tempo, &stop],
            &[&plain(), &same_tempo, &long, &mine],
        ),
        (
            only(|o| o.legacy_note = true),
            &[&long],
            &[&plain(), &tempo, &stop, &mine],
        ),
        (
            only(|o| o.no_mine = true),
            &[&mine],
            &[&plain(), &tempo, &stop, &long],
        ),
    ];
    for (options, applies, not) in cases {
        for chart in applies {
            assert!(assist_applied(options, chart), "{options:?}");
        }
        for chart in not {
            assert!(!assist_applied(options, chart), "{options:?}");
        }
    }
}

#[test]
fn expand_judge_always_applies_and_the_visual_options_never_do() {
    let everything = base()
        .bpm(TimeUs(1_000_000), 150_000)
        .stop(TimeUs(2_500_000), TimeUs(100_000))
        .long(lane(3), TimeUs(1_000_000), TimeUs(1_500_000))
        .mine(lane(4), TimeUs(1_000_000), 10)
        .build()
        .unwrap();
    assert!(assist_applied(only(|o| o.expand_judge = true), &plain()));
    let visual = only(|o| {
        o.judge_area = true;
        o.mark_note = true;
    });
    assert!(!assist_applied(visual, &everything));
    assert!(!assist_applied(AssistOptions::NONE, &everything));
}

#[test]
fn no_option_leaves_the_chart_as_it_was() {
    let chart = base()
        .long(lane(3), TimeUs(1_000_000), TimeUs(1_500_000))
        .mine(lane(4), TimeUs(1_000_000), 10)
        .stop(TimeUs(2_500_000), TimeUs(100_000))
        .build()
        .unwrap();
    let visual = only(|o| {
        o.expand_judge = true;
        o.judge_area = true;
        o.mark_note = true;
        o.bpm_guide = true;
    });
    assert_eq!(visual.apply(chart.clone()).unwrap(), chart);
}

#[test]
fn legacy_note_turns_each_long_note_into_a_tap_at_its_head_with_its_head_sound() {
    let mut chart = base()
        .long(lane(3), TimeUs(1_000_000), TimeUs(1_500_000))
        .tap(lane(3), TimeUs(2_000_000))
        .build()
        .unwrap();
    let NoteKind::Long { .. } = chart.lanes[3][0].kind else {
        panic!("a long note");
    };
    chart.lanes[3][0].sound = Some(SoundId(0));
    if let NoteKind::Long { end_sound, .. } = &mut chart.lanes[3][0].kind {
        *end_sound = Some(SoundId(0));
    }
    let head = chart.lanes[3][0];
    let out = only(|o| o.legacy_note = true).apply(chart.clone()).unwrap();
    let tap = out.lanes[3][0];
    assert_eq!(tap.kind, NoteKind::Tap);
    assert_eq!(
        (tap.time, tap.pos, tap.sound),
        (head.time, head.pos, head.sound)
    );
    assert_eq!(tap.anchors.end, head.anchors.head);
    assert_eq!(out.lanes[3][1], chart.lanes[3][1]);
    assert_eq!(out.lanes[1], chart.lanes[1]);
    assert_eq!(out.timeline, chart.timeline);
    out.validate().unwrap();
    out.validate_presentation_links().unwrap();
}

#[test]
fn no_mine_removes_every_mine_and_nothing_else() {
    let chart = base()
        .mine(lane(4), TimeUs(1_000_000), 10)
        .tap(lane(4), TimeUs(1_500_000))
        .mine(lane(4), TimeUs(2_000_000), 10)
        .build()
        .unwrap();
    let out = only(|o| o.no_mine = true).apply(chart.clone()).unwrap();
    let kept: Vec<_> = chart.lanes[4]
        .iter()
        .filter(|n| !matches!(n.kind, NoteKind::Mine { .. }))
        .copied()
        .collect();
    assert_eq!(out.lanes[4], kept);
    assert_eq!(out.lanes[4].len(), 1);
    assert_eq!(out.lanes[1], chart.lanes[1]);
    out.validate().unwrap();
    out.validate_presentation_links().unwrap();
}

#[test]
fn constant_scrolls_at_the_initial_rate_and_keeps_every_time() {
    let chart = base()
        .bpm(TimeUs(1_000_000), 240_000)
        .stop(TimeUs(2_500_000), TimeUs(400_000))
        .long(lane(3), TimeUs(1_200_000), TimeUs(2_800_000))
        .build()
        .unwrap();
    let rate = chart.scroll.initial_rate();
    let out = only(|o| o.constant = true).apply(chart.clone()).unwrap();
    for t in [0, 999_999, 1_000_000, 2_500_000, 2_700_000, 3_000_000] {
        assert_eq!(
            out.scroll.position_at(TimeUs(t)),
            Position(rate * i128::from(t))
        );
    }
    assert_eq!(out.scroll.position_at(TimeUs(-5)), Position(-5 * rate));
    let long = |n: &Note| matches!(n.kind, NoteKind::Long { .. });
    for (a, b) in out.lanes.iter().flatten().zip(chart.lanes.iter().flatten()) {
        assert_eq!((a.time, a.end(), long(a)), (b.time, b.end(), long(b)));
        assert_eq!(a.pos, Position(rate * i128::from(a.time.0)));
        assert_eq!(a.end_pos(), Position(rate * i128::from(a.end().0)));
    }
    assert_eq!(out.bar_lines, vec![Position(0), Position(rate * 2_000_000)]);
    let meta = out.timeline.meta();
    assert_eq!((meta.min, meta.max), (meta.initial, meta.initial));
    assert_eq!(meta.initial, chart.timeline.meta().initial);
    assert!(
        out.timeline
            .points()
            .iter()
            .all(|p| p.tempo == meta.initial)
    );
    assert_eq!(out.timeline.points().len(), chart.timeline.points().len());
    assert!(!assist_applied(only(|o| o.constant = true), &out));
    out.validate().unwrap();
    out.validate_presentation().unwrap();
}
