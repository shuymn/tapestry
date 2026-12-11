mod common;

use bms_model::{Chart, ChartBuilder, TimeUs};
use common::{MS, device, judgments, lane, offset_taps, press, release, tap_offset_ms, tap_time};
use eval::{InputStart, JudgeEventKind, PhysicalInputEvent};
use game::{Logic, LogicConfig, OFFSET_SLOTS, OffsetRing, RenderSide};
use input::{SourceReader, SourceWriter, source_queue};
use rules::{Judgment, RulePreset};

fn play<'a>(
    chart: &'a Chart,
    rule: &'a RulePreset,
    dev: &'a eval::DeviceProfile,
    effects: usize,
) -> (Logic<'a, SourceReader>, RenderSide, SourceWriter) {
    let (writer, reader) = source_queue(1_024);
    let (logic, side) = Logic::new(
        chart,
        rule,
        dev,
        &InputStart::default(),
        vec![reader],
        LogicConfig {
            judge: eval::JudgeAssist::Off,
            ln_mode: bms_model::LnMode::Ln,
            inputs: 1_024,
            effects,
        },
        Vec::new(),
    )
    .unwrap();
    (logic, side, writer)
}

fn feed(
    logic: &mut Logic<'_, SourceReader>,
    writer: &mut SourceWriter,
    events: &mut Vec<PhysicalInputEvent>,
    until: i64,
) {
    let n = events.iter().take_while(|e| e.received.0 < until).count();
    for ev in events.drain(..n) {
        writer.push(ev).unwrap();
    }
    writer.publish(TimeUs(until));
    logic.advance_to(TimeUs(until));
}

fn recorded(ring: &OffsetRing) -> Vec<i32> {
    ring.recorded().collect()
}

fn ms(values: impl IntoIterator<Item = i64>) -> Vec<i32> {
    values
        .into_iter()
        .map(|v| i32::try_from(v).unwrap())
        .collect()
}

#[test]
fn counted_judgments_record_their_offsets_and_nothing_else_does() {
    let chart = ChartBuilder::new(150_000)
        .tap(lane(1), TimeUs(1_000 * MS))
        .tap(lane(2), TimeUs(2_000 * MS))
        .tap(lane(3), TimeUs(3_000 * MS))
        .tap(lane(4), TimeUs(4_000 * MS))
        .tap(lane(5), TimeUs(5_000 * MS))
        .tap(lane(6), TimeUs(6_000 * MS))
        .build()
        .unwrap();
    let rule = rules::tapestry();
    let dev = device(&[0]);
    let (mut logic, mut side, mut writer) = play(&chart, &rule, &dev, 64);
    let mut events = vec![
        press(1_000 * MS - 12_345, 0, lane(1)),
        release(1_100 * MS, 0, lane(1)),
        press(2_000 * MS + 999, 0, lane(2)),
        release(2_100 * MS, 0, lane(2)),
        press(3_700 * MS, 0, lane(4)),
        release(3_750 * MS, 0, lane(4)),
        press(5_000 * MS + 50_500, 0, lane(5)),
        release(5_100 * MS, 0, lane(5)),
        press(6_000 * MS - 150_900, 0, lane(6)),
        release(6_100 * MS, 0, lane(6)),
    ];
    let mut stream = Vec::new();
    for until in (500..=7_000).step_by(500) {
        feed(&mut logic, &mut writer, &mut events, until * MS);
        stream.extend_from_slice(logic.events());
    }
    assert!(events.is_empty());
    let judged: Vec<_> = judgments(&stream)
        .into_iter()
        .map(|(l, _, j, d)| (l, j, d))
        .collect();
    assert_eq!(
        judged,
        [
            (1, Judgment::Perfect, Some(-12_345)),
            (2, Judgment::Perfect, Some(999)),
            (3, Judgment::Poor, None),
            (4, Judgment::Poor, None),
            (5, Judgment::Good, Some(50_500)),
            (6, Judgment::Bad, Some(-150_900)),
        ]
    );
    let empty = stream
        .iter()
        .filter(|e| matches!(e.kind, JudgeEventKind::EmptyPoor { .. }))
        .count();
    assert_eq!(empty, 1);
    let view = logic.view();
    assert_eq!(view.tally.counts.poor, 2);
    assert_eq!(view.tally.empty_poor, 1);
    assert_eq!(recorded(&view.offsets), [12, 0, -50, 150]);
    assert_eq!(view.offsets.count(), 4);
    assert_eq!(side.view().offsets, view.offsets);
}

#[test]
fn a_long_note_records_once_by_its_judgments_side() {
    let chart = ChartBuilder::new(150_000)
        .long(lane(1), TimeUs(1_000 * MS), TimeUs(2_000 * MS))
        .long(lane(2), TimeUs(3_000 * MS), TimeUs(4_000 * MS))
        .long(lane(3), TimeUs(5_000 * MS), TimeUs(6_000 * MS))
        .build()
        .unwrap();
    let rule = rules::tapestry();
    let dev = device(&[0]);
    let (mut logic, _side, mut writer) = play(&chart, &rule, &dev, 64);
    let mut events = vec![
        press(970 * MS, 0, lane(1)),
        release(1_880 * MS, 0, lane(1)),
        press(3_007 * MS, 0, lane(2)),
        release(4_300 * MS, 0, lane(2)),
        press(5_080 * MS, 0, lane(3)),
        release(5_980 * MS, 0, lane(3)),
    ];
    let mut stream = Vec::new();
    for until in (500..=7_000).step_by(500) {
        feed(&mut logic, &mut writer, &mut events, until * MS);
        stream.extend_from_slice(logic.events());
    }
    let held = stream
        .iter()
        .filter(|e| matches!(e.kind, JudgeEventKind::LnHeld { .. }))
        .count();
    assert_eq!(held, 3);
    let judged: Vec<_> = stream
        .iter()
        .filter_map(|e| match e.kind {
            JudgeEventKind::Judged {
                judgment,
                deviation,
                release,
                ..
            } => Some((judgment, deviation.map(|d| d.0), release.map(|r| r.0))),
            _ => None,
        })
        .collect();
    assert_eq!(
        judged,
        [
            (Judgment::Great, Some(-30_000), Some(-120_000)),
            (Judgment::Perfect, Some(7_000), None),
            (Judgment::Good, Some(80_000), Some(-20_000)),
        ]
    );
    let view = logic.view();
    assert_eq!(recorded(&view.offsets), [120, -7, -80]);
    assert_eq!(view.offsets.count(), 3);
}

#[test]
fn the_ring_keeps_the_newest_100_whatever_effects_are_lost() {
    let (chart, all) = offset_taps(130);
    let rule = rules::tapestry();
    let dev = device(&[0]);
    let (mut logic, mut side, mut writer) = play(&chart, &rule, &dev, 1);
    let mut events = all.clone();

    let empty = side.view().offsets;
    assert_eq!(empty.count(), 0);
    assert_eq!(empty.head(), 0);
    assert_eq!(recorded(&empty), Vec::<i32>::new());
    assert_eq!(empty.since(0).count(), 0);

    feed(&mut logic, &mut writer, &mut events, tap_time(29) + 50 * MS);
    let read = side.view().offsets.count();
    assert_eq!(read, 30);
    feed(&mut logic, &mut writer, &mut events, tap_time(36) + 50 * MS);
    let partial = side.view().offsets;
    assert_eq!(partial.count(), 37);
    assert_eq!(partial.head(), 37);
    assert_eq!(recorded(&partial), ms((0..37).map(tap_offset_ms)));

    feed(
        &mut logic,
        &mut writer,
        &mut events,
        tap_time(129) + 200 * MS,
    );
    assert!(events.is_empty());
    let full = side.view().offsets;
    assert!(side.dropped() > 0, "the effect queue never filled");
    let counts = logic.view().tally.counts;
    assert_eq!((counts.perfect + counts.great, counts.poor), (130, 0));
    assert_eq!(full.count(), 130);
    assert_eq!(recorded(&full), ms((30..130).map(tap_offset_ms)));
    assert_eq!(full.head(), 30);
    assert_eq!(
        full.since(read).collect::<Vec<_>>(),
        ms((30..130).map(tap_offset_ms))
    );
    assert_eq!(
        full.since(partial.count()).collect::<Vec<_>>(),
        ms((37..130).map(tap_offset_ms))
    );
    assert_eq!(full.since(0).count(), OFFSET_SLOTS);
}
