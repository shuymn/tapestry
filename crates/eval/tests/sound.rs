mod common;

use bms_model::{Chart, ChartBuilder, SoundId, TimeUs};
use common::{MS, device, empty_poors, judgments, lane, press, release, run_with};
use eval::{InputStart, JudgeEventKind, PhysicalInputEvent};
use rules::Judgment::{Good, Perfect, Poor};
use rules::RulePreset;

const BPM: i64 = 150_000;
const T: i64 = 1_000 * MS;

fn taps(times: &[i64]) -> Chart {
    let mut b = ChartBuilder::new(BPM);
    for k in 0..times.len() {
        b = b.sound(&format!("s{k}.wav"));
    }
    for &t in times {
        b = b.tap(lane(1), TimeUs(t));
    }
    let mut chart = b.build().unwrap();
    for (k, note) in chart.lanes[1].iter_mut().enumerate() {
        note.sound = Some(SoundId(u16::try_from(k).unwrap()));
    }
    chart
}

fn presses(times: &[i64]) -> Vec<PhysicalInputEvent> {
    times
        .iter()
        .flat_map(|&t| [press(t, 0, 1), release(t + MS, 0, 1)])
        .collect()
}

fn sounds(chart: &Chart, preset: &RulePreset, times: &[i64]) -> Vec<(i64, u16)> {
    sounds_and_events(chart, preset, times).0
}

fn sounds_and_events(
    chart: &Chart,
    preset: &RulePreset,
    times: &[i64],
) -> (Vec<(i64, u16)>, Vec<eval::JudgeEvent>) {
    let (events, _) = run_with(
        chart,
        preset,
        &device(&[0]),
        &InputStart::default(),
        &presses(times),
        T + 20_000 * MS,
    );
    let played = events
        .iter()
        .filter_map(|e| match e.kind {
            JudgeEventKind::PlaySound { sound, .. } => Some((e.time.0, sound.0)),
            _ => None,
        })
        .collect();
    (played, events)
}

fn presets() -> [RulePreset; 2] {
    [rules::tapestry(), rules::beatoraja_style()]
}

#[test]
fn a_judged_press_plays_its_note() {
    let chart = taps(&[T, T + 1_000 * MS, T + 1_100 * MS]);
    let expected = [(Poor, 2), (Good, 1)];
    for (preset, (passed, taken)) in presets().into_iter().zip(expected) {
        let (played, events) = sounds_and_events(&chart, &preset, &[T, T + 1_100 * MS]);
        assert_eq!(played, [(T, 0), (T + 1_100 * MS, taken)], "{}", preset.id);
        let at_press: Vec<_> = judgments(&events)
            .into_iter()
            .filter(|j| j.1 == 1)
            .map(|j| j.2)
            .collect();
        assert_eq!(at_press, [passed], "{}", preset.id);
    }
}

#[test]
fn an_empty_poor_plays_the_note_it_is_against() {
    let preset = rules::tapestry();
    let chart = taps(&[T, T + 2_000 * MS]);
    let (played, events) = sounds_and_events(&chart, &preset, &[T, T + 100 * MS]);
    assert_eq!(played, [(T, 0), (T + 100 * MS, 0)]);
    assert_eq!(empty_poors(&events), 1);

    let (played, events) = sounds_and_events(&chart, &preset, &[T, T + 1_600 * MS]);
    assert_eq!(played, [(T, 0), (T + 1_600 * MS, 1)]);
    assert_eq!(empty_poors(&events), 1);

    let chart = taps(&[T, T + 200 * MS, T + 2_000 * MS]);
    let times = [T + 50 * MS, T + 60 * MS, T + 100 * MS, T + 110 * MS];
    let (played, events) = sounds_and_events(&chart, &preset, &times);
    assert_eq!(
        played,
        [
            (T + 50 * MS, 0),
            (T + 60 * MS, 1),
            (T + 100 * MS, 0),
            (T + 110 * MS, 1)
        ]
    );
    assert_eq!(empty_poors(&events), 2);
}

#[test]
fn a_press_on_nothing_plays_the_latest_earlier_note() {
    let preset = rules::tapestry();
    let chart = taps(&[T, T + 2_000 * MS, T + 4_000 * MS]);
    let times = [
        T - 1_000 * MS,
        T + 1_000 * MS,
        T + 2_000 * MS,
        T + 3_000 * MS,
        T + 6_000 * MS,
    ];
    let (played, events) = sounds_and_events(&chart, &preset, &times);
    assert_eq!(
        played,
        [
            (T - 1_000 * MS, 0),
            (T + 1_000 * MS, 0),
            (T + 2_000 * MS, 1),
            (T + 3_000 * MS, 1),
            (T + 6_000 * MS, 2)
        ]
    );
    assert_eq!(empty_poors(&events), 0);

    let played = sounds(&chart, &preset, &[T, T + 170 * MS]);
    assert_eq!(played, [(T, 0), (T + 170 * MS, 0)]);
}

#[test]
fn the_fallback_sound_is_the_same_under_every_preset() {
    let chart = taps(&[T, T + 2_000 * MS, T + 4_000 * MS]);
    let times = [
        T - 1_000 * MS,
        T + 1_000 * MS,
        T + 2_000 * MS,
        T + 3_000 * MS,
        T + 6_000 * MS,
    ];
    let [tapestry, beatoraja] = presets();
    let (played, events) = sounds_and_events(&chart, &tapestry, &times);
    assert_eq!(empty_poors(&events), 0);
    let (other, events) = sounds_and_events(&chart, &beatoraja, &times);
    assert_eq!(empty_poors(&events), 0);
    assert_eq!(
        judgments(&events)
            .iter()
            .filter(|j| j.2 != Poor)
            .collect::<Vec<_>>(),
        [&(1, 1, Perfect, Some(0))]
    );
    assert_eq!(played, other);
    assert_eq!(
        played.iter().map(|p| p.1).collect::<Vec<_>>(),
        [0, 0, 1, 1, 2]
    );
}
