mod common;

use std::cell::RefCell;
use std::fs;
use std::path::PathBuf;
use std::rc::Rc;

use bms_model::{Chart, ChartBuilder, SoundId, TimeUs};
use common::{Built, MS, PERIOD, RATE, count_judged, lane, tapestry_settings};
use eval::{ControlId, InputKind, PhysicalInputEvent};
use game::{
    AbortCause, AdjustmentConfig, Command, DataRoot, DeviceSettings, HiSpeedSettings, KeyConfigs,
    Loaded, Parts, PlayEnd, PlayOptions, PlayReport, PlayScript, Ratio, RunnerAudio, Session,
    SessionConfig, SessionEvent, SessionEventSink, SpeedMode,
};
use input::{Action, DeviceId, DeviceKind, Packet, ScriptItem, ScriptedInput, SourceSet};
use replay::{BuildProvenance, CancelReason, DecodeLimits, EndStatus, PlayRecord, ReceiveMethod};
use rules::Judgment;

type Out = audio::RecordingOutput<audio::SimDevice>;

const E: ControlId = ControlId(0x12);
const W: ControlId = ControlId(0x11);
const F1: ControlId = ControlId(0x3B);

fn temp_root() -> (tempfile::TempDir, DataRoot) {
    let dir = tempfile::Builder::new()
        .prefix("start-gate")
        .tempdir_in(env!("CARGO_TARGET_TMPDIR"))
        .unwrap();
    let root = DataRoot::new(dir.path().to_owned());
    (dir, root)
}

fn code(n: u8) -> ControlId {
    let keys = DeviceSettings::default().keyboard;
    ControlId(keys.lanes.iter().find(|k| k.lane == n).unwrap().control)
}

fn chart() -> Chart {
    ChartBuilder::new(150_000)
        .sound("bgm.wav")
        .tap(lane(1), TimeUs(1_000 * MS))
        .tap(lane(2), TimeUs(1_200 * MS))
        .tap(lane(3), TimeUs(1_400 * MS))
        .bgm(TimeUs(0), SoundId(0))
        .build()
        .unwrap()
}

#[derive(Clone, Default)]
struct Events(Rc<RefCell<Vec<SessionEvent>>>);

impl SessionEventSink for Events {
    fn on_event(&mut self, ev: &SessionEvent) {
        self.0.borrow_mut().push(*ev);
    }
}

fn config() -> SessionConfig {
    SessionConfig {
        lead_in: TimeUs(1_000 * MS),
        step: TimeUs(MS),
        start: TimeUs(0),
        effects: 4_096,
        seed: 7,
        speed: bms_model::Speed::NORMAL,
        app_version: "0.0.0-test".to_owned(),
        provenance: BuildProvenance::Development,
        receive: ReceiveMethod::Scripted,
        autoplay: None,
    }
}

fn chart_file(root: &DataRoot) -> PathBuf {
    fs::create_dir_all(root.path()).unwrap();
    let path = root.path().join("play.chart");
    fs::write(&path, b"built in code").unwrap();
    path
}

fn options() -> PlayOptions {
    PlayOptions::new(
        HiSpeedSettings {
            mode: SpeedMode::Classic,
            ..HiSpeedSettings::default()
        },
        game::Covers::default(),
    )
    .unwrap()
}

fn session(root: &DataRoot, events: &Events) -> Session<Out> {
    session_with_sources(root, events, common::sources())
}

fn session_with_sources(
    root: &DataRoot,
    events: &Events,
    sources: input::SourceConfig,
) -> Session<Out> {
    let device = audio::SimDevice::new(audio::SimConfig::steady(RATE, PERIOD, TimeUs(0)));
    let out = audio::RecordingOutput::new(device, 0);
    session_of(root, events, &chart(), sources, out, true)
}

fn session_of<O: audio::AudioOutput + game::Wakes>(
    root: &DataRoot,
    events: &Events,
    chart: &Chart,
    sources: input::SourceConfig,
    out: O,
    gated: bool,
) -> Session<O> {
    let chart = chart.clone();
    let parts = Parts {
        ingest: Box::new(Built(chart.clone())),
        events: Box::new(events.clone()),
        ..Parts::standard(root, &tapestry_settings(root).player)
    };
    let loaded = Loaded::load(
        root.clone(),
        tapestry_settings(root),
        &chart_file(root),
        config(),
        parts,
    )
    .unwrap();
    let engine = audio::AudioEngine::new(
        common::bank(&chart),
        &chart.bgm,
        RATE,
        PERIOD,
        audio::MAX_VOICES,
        64,
    )
    .unwrap();
    let audio = RunnerAudio::new(engine, out);
    let mut s = loaded.start(audio, SourceSet::new(sources).unwrap());
    if !gated {
        return s;
    }
    let d = DeviceSettings::default();
    let keys = KeyConfigs {
        keyboard: d.keyboard,
        controller: d.controller,
        controller_device: None,
    };
    let plan = AdjustmentConfig::default().plan(&keys, None, None).unwrap();
    s.with_start_gate(&plan, options()).unwrap();
    s
}

fn item(at: i64, action: Action) -> ScriptItem {
    ScriptItem {
        at: TimeUs(at),
        action,
    }
}

fn raw(at: i64, d: u64, control: ControlId, value: i32) -> ScriptItem {
    item(
        at * MS,
        Action::Packet(Packet {
            device: DeviceId(d),
            control,
            value,
            background: false,
        }),
    )
}

fn connect(d: u64) -> ScriptItem {
    item(i64::MIN, Action::Connect(DeviceId(d), DeviceKind::Keyboard))
}

fn tap(n: u8, at: i64) -> [ScriptItem; 2] {
    [raw(at, 0, code(n), 1), raw(at + 40, 0, code(n), 0)]
}

fn notes_from(zero: i64) -> Vec<ScriptItem> {
    [(1, 1_000), (2, 1_200), (3, 1_400)]
        .into_iter()
        .flat_map(|(n, t)| tap(n, zero + t))
        .collect()
}

fn script(items: Vec<ScriptItem>, commands: &[(i64, Command)]) -> PlayScript {
    let recorded = DeviceSettings::default().keyboard.recorded();
    let mut input = ScriptedInput::new(items);
    for d in 0..2 {
        input = input.with_recorded(DeviceId(d), recorded.clone());
    }
    PlayScript {
        input,
        commands: commands
            .iter()
            .map(|&(at, c)| (TimeUs(at * MS), c))
            .collect(),
    }
}

fn record(report: &PlayReport) -> &PlayRecord {
    report.record.as_ref().unwrap()
}

fn saved_decodes(report: &PlayReport) {
    let path = &report.saved.as_ref().unwrap().as_ref().unwrap().path;
    let decoded = replay::decode(&fs::read(path).unwrap(), &DecodeLimits::STANDARD).unwrap();
    assert_eq!(Some(&decoded), report.record.as_ref());
}

fn bgm_starts<O: audio::AudioOutput + game::Wakes>(s: &mut Session<O>) -> usize {
    let mut n = 0;
    s.drain_scheduled(|e| n += usize::from(matches!(e.kind, audio::ScheduledKind::Bgm { .. })));
    n
}

fn lane_events(events: &[PhysicalInputEvent]) -> Vec<(i64, u32, i32)> {
    events
        .iter()
        .filter_map(|e| match e.kind {
            InputKind::Control { control, value } => Some((e.received.0 / MS, control.0, value)),
            InputKind::Disconnected => None,
        })
        .collect()
}

#[test]
fn released_ready_commits_once_and_plays() {
    let (_dir, root) = temp_root();
    let events = Events::default();
    let mut s = session(&root, &events);
    let mut items = vec![connect(0)];
    items.extend(notes_from(0));
    let report = s.play(script(items, &[])).unwrap();

    assert_eq!(report.end, PlayEnd::Completed);
    let r = record(&report);
    assert_eq!(r.status.end, EndStatus::PlayedToEnd);
    assert_eq!(count_judged(&report.live, Judgment::Perfect), 3);
    assert!(report.result.as_ref().unwrap().matches_live);
    assert_eq!(bgm_starts(&mut s), 1, "the transport started once");
    saved_decodes(&report);
}

#[test]
fn a_hold_in_ready_cancels_nothing_and_keeps_the_timeline() {
    let (_dir, root) = temp_root();
    let mut plain = session(&root, &Events::default());
    let mut items = vec![connect(0)];
    items.extend(notes_from(0));
    plain.play(script(items, &[])).unwrap();
    let generation = plain.presentation().unwrap().generation;

    let (_dir, root) = temp_root();
    let events = Events::default();
    let mut s = session(&root, &events);
    let mut items = vec![connect(0)];
    items.extend(tap(4, -500));
    items.push(raw(-300, 0, E, 1));
    items.extend(tap(5, -200));
    items.push(raw(-100, 0, E, 0));
    items.extend(notes_from(0));
    let report = s.play(script(items, &[])).unwrap();

    assert_eq!(report.end, PlayEnd::Completed);
    let r = record(&report);
    assert_eq!(r.status.end, EndStatus::PlayedToEnd);
    assert_eq!(r.start.opened_at, TimeUs(-1_000 * MS));
    assert_eq!(count_judged(&report.live, Judgment::Perfect), 3);
    assert!(report.result.as_ref().unwrap().matches_live);
    assert_eq!(s.presentation().unwrap().generation, generation);
    let (l4, l5) = (code(4).0, code(5).0);
    assert_eq!(
        lane_events(&r.events)[..6],
        [
            (-500, l4, 1),
            (-460, l4, 0),
            (-300, E.0, 1),
            (-200, l5, 1),
            (-160, l5, 0),
            (-100, E.0, 0)
        ]
    );
    assert_eq!(bgm_starts(&mut s), 1, "the transport started once");
    assert_eq!(
        *events.0.borrow(),
        vec![
            SessionEvent::Load,
            SessionEvent::Start { attempt: 1 },
            SessionEvent::End {
                attempt: 1,
                status: EndStatus::PlayedToEnd
            },
        ]
    );
    saved_decodes(&report);
}

#[test]
fn a_hold_across_the_commit_cancels_nothing() {
    let (_dir, root) = temp_root();
    let mut s = session(&root, &Events::default());
    let mut items = vec![connect(0), raw(-50, 0, E, 1), raw(100, 0, E, 0)];
    items.extend(notes_from(0));
    let report = s.play(script(items, &[])).unwrap();

    let r = record(&report);
    assert_eq!(r.status.end, EndStatus::PlayedToEnd);
    assert_eq!(count_judged(&report.live, Judgment::Perfect), 3);
    assert_eq!(bgm_starts(&mut s), 1);
}

#[test]
fn a_hold_after_the_commit_is_an_ordinary_adjustment() {
    let (_dir, root) = temp_root();
    let mut s = session(&root, &Events::default());
    let mut items = vec![connect(0), raw(1, 0, E, 1)];
    items.extend(notes_from(0));
    items.push(raw(500, 0, F1, 1));
    items.push(raw(520, 0, F1, 0));
    let report = s.play(script(items, &[])).unwrap();

    let r = record(&report);
    assert_eq!(r.status.end, EndStatus::PlayedToEnd);
    assert_eq!(count_judged(&report.live, Judgment::Perfect), 3);
    let snap = s.presentation().unwrap();
    assert_eq!(snap.hispeed, Some(Ratio::from_hundredths(50)));
    assert!(snap.adjusting, "START is still held");
}

#[test]
fn f1_and_f2_go_through_the_reducer() {
    let (_dir, root) = temp_root();
    let mut s = session(&root, &Events::default());
    let mut items = vec![connect(0)];
    for at in [-800, -700, -600] {
        let key = if at == -600 { F1 } else { ControlId(0x3C) };
        items.push(raw(at, 0, key, 1));
        items.push(raw(at + 20, 0, key, 0));
    }
    items.extend(notes_from(0));
    s.play(script(items, &[])).unwrap();
    let snap = s.presentation().unwrap();
    assert_eq!(snap.hispeed, Some(Ratio::from_hundredths(125)));
    assert!(!snap.adjusting);
}

fn assert_cancelled(report: &PlayReport, reason: CancelReason) {
    let r = record(report);
    assert_eq!(r.status.end, EndStatus::CancelledBeforePlayback(reason));
    assert!(!report.played());
    assert_eq!(r.start.opened_at, TimeUs(-1_000 * MS));
    assert!(report.result.is_none() && report.best.is_none());
    assert_eq!(r.start_tuning, None);
    saved_decodes(report);
}

#[test]
fn a_quit_before_the_commit_saves_the_capture_and_leaves_without_a_result() {
    let (_dir, root) = temp_root();
    let events = Events::default();
    let mut s = session(&root, &events);
    let mut items = vec![connect(0)];
    items.extend(tap(4, -500));
    let report = s.play(script(items, &[(-200, Command::Quit)])).unwrap();

    assert_eq!(report.end, PlayEnd::Aborted(AbortCause::Quit));
    assert_cancelled(&report, CancelReason::Quit);
    let r = record(&report);
    let l4 = code(4).0;
    assert_eq!(lane_events(&r.events), vec![(-500, l4, 1), (-460, l4, 0)]);
    assert_eq!(bgm_starts(&mut s), 0, "no transport ran");
    assert_eq!(
        events.0.borrow().last(),
        Some(&SessionEvent::End {
            attempt: 1,
            status: EndStatus::CancelledBeforePlayback(CancelReason::Quit)
        })
    );
}

#[test]
fn a_quit_with_start_held_in_ready_saves_its_opening_and_input() {
    let (_dir, root) = temp_root();
    let mut s = session(&root, &Events::default());
    let mut items = vec![connect(0), raw(-800, 0, E, 1)];
    items.extend(tap(4, -500));
    let report = s.play(script(items, &[(-200, Command::Quit)])).unwrap();

    assert_eq!(report.end, PlayEnd::Aborted(AbortCause::Quit));
    assert_cancelled(&report, CancelReason::Quit);
    let r = record(&report);
    let l4 = code(4).0;
    assert_eq!(
        lane_events(&r.events),
        vec![(-800, E.0, 1), (-500, l4, 1), (-460, l4, 0)]
    );
    assert_eq!(bgm_starts(&mut s), 0);
}

#[test]
fn a_retry_before_the_commit_goes_on_to_the_next_attempt() {
    let (_dir, root) = temp_root();
    let events = Events::default();
    let mut s = session(&root, &events);
    let one = s
        .play(script(vec![connect(0)], &[(-500, Command::Retry)]))
        .unwrap();
    assert_eq!(one.end, PlayEnd::Aborted(AbortCause::Retry));
    assert_cancelled(&one, CancelReason::Retry);
    let two = s.play(script(notes_from(0), &[])).unwrap();
    assert_eq!(record(&two).status.end, EndStatus::PlayedToEnd);
    assert_eq!(two.attempt, 2);
}

#[test]
fn a_close_before_the_commit_saves_the_capture() {
    let (_dir, root) = temp_root();
    let mut s = session(&root, &Events::default());
    let report = s
        .play_until(script(vec![connect(0)], &[]), Some(TimeUs(-400 * MS)))
        .unwrap()
        .unwrap();
    assert_eq!(report.end, PlayEnd::Aborted(AbortCause::Quit));
    assert_cancelled(&report, CancelReason::Close);
}

#[test]
fn focus_loss_before_the_commit_saves_the_capture() {
    let (_dir, root) = temp_root();
    let mut s = session(&root, &Events::default());
    let items = vec![connect(0), item(-400 * MS, Action::FocusLoss)];
    let report = s.play(script(items, &[])).unwrap();
    assert_eq!(report.end, PlayEnd::Aborted(AbortCause::FocusLoss));
    assert_cancelled(&report, CancelReason::FocusLost);
}

#[test]
fn a_failure_with_select_held_in_ready_saves_the_capture() {
    let (_dir, root) = temp_root();
    let mut s = session(&root, &Events::default());
    let items = vec![connect(0), raw(-300, 0, W, 1)];
    let report = s.play(script(items, &[(-100, Command::Suspend)])).unwrap();
    assert_eq!(report.end, PlayEnd::Aborted(AbortCause::Suspend));
    assert_cancelled(&report, CancelReason::Failed);
    assert!(record(&report).status.incomplete.suspend);
}

#[test]
fn after_the_commit_every_end_is_ended_midway() {
    let (_dir, root) = temp_root();
    let mut s = session(&root, &Events::default());
    let mut items = vec![connect(0)];
    items.extend(notes_from(0));
    let report = s.play(script(items, &[(1_100, Command::Quit)])).unwrap();
    assert_eq!(report.end, PlayEnd::Aborted(AbortCause::Quit));
    let r = record(&report);
    assert_eq!(r.status.end, EndStatus::EndedMidway);
    assert!(report.result.is_some());
}

#[test]
fn a_hold_before_the_opening_defers_it_to_its_release() {
    let (_dir, root) = temp_root();
    let mut s = session(&root, &Events::default());
    let mut items = vec![connect(0), raw(-2_000, 0, W, 1), raw(-600, 0, W, 0)];
    items.extend(notes_from(400));
    let report = s.play(script(items, &[])).unwrap();
    let r = record(&report);
    assert_eq!(r.status.end, EndStatus::PlayedToEnd);
    assert_eq!(count_judged(&report.live, Judgment::Perfect), 3);
}

#[test]
fn a_close_while_deferred_opens_nothing_and_saves_nothing() {
    let (_dir, root) = temp_root();
    let mut s = session(&root, &Events::default());
    let items = vec![connect(0), raw(-2_000, 0, E, 1)];
    let report = s.play_until(script(items, &[]), Some(TimeUs(0))).unwrap();
    assert!(report.is_none());
}

#[test]
fn an_ending_in_the_commits_step_is_settled_by_the_gate() {
    let (mut played, mut unplayed) = (0, 0);
    for at in -40..=5 {
        let (_dir, root) = temp_root();
        let mut s = session(&root, &Events::default());
        let report = s
            .play(script(vec![connect(0)], &[(at, Command::Quit)]))
            .unwrap();
        let started = bgm_starts(&mut s) > 0;
        assert_eq!(record(&report).played(), started, "quit at {at} ms");
        if started {
            played += 1;
        } else {
            unplayed += 1;
        }
    }
    assert!(played > 0 && unplayed > 0, "the quits straddle the commit");
}

struct FailsAfterSounding {
    inner: audio::SimDevice,
    failed: bool,
}

impl audio::AudioOutput for FailsAfterSounding {
    fn rate(&self) -> u32 {
        self.inner.rate()
    }

    fn period(&self) -> u32 {
        self.inner.period()
    }

    fn wait(&mut self) -> audio::Wake {
        self.inner.wait()
    }

    fn write(&mut self, f: impl FnOnce(&mut [f32])) -> Result<(), audio::OutputError> {
        let mut sounded = false;
        self.inner.write(|buf| {
            f(buf);
            sounded = buf.iter().any(|&s| s != 0.0);
        })?;
        if sounded && !self.failed {
            self.failed = true;
            return Err(audio::OutputError::DeviceLost);
        }
        Ok(())
    }
}

impl game::Wakes for FailsAfterSounding {
    fn next_wake(&self) -> TimeUs {
        self.inner.next_wake()
    }
}

#[test]
fn a_failure_after_the_committing_block_leaves_a_played_attempt() {
    let (_dir, root) = temp_root();
    let device = audio::SimDevice::new(audio::SimConfig::steady(RATE, PERIOD, TimeUs(0)));
    let out = FailsAfterSounding {
        inner: device,
        failed: false,
    };
    let mut s = session_of(
        &root,
        &Events::default(),
        &chart(),
        common::sources(),
        out,
        true,
    );
    let report = s.play(script(vec![connect(0)], &[])).unwrap();
    assert_eq!(report.end, PlayEnd::Aborted(AbortCause::OutputFailed));
    assert!(report.played());
    assert_eq!(record(&report).status.end, EndStatus::EndedMidway);
}

#[test]
fn a_quit_at_the_release_of_a_deferred_opening_leaves_before_it_opens() {
    let (_dir, root) = temp_root();
    let mut s = session(&root, &Events::default());
    let items = vec![connect(0), raw(-2_000, 0, E, 1), raw(-600, 0, E, 0)];
    let ran = s.play(script(
        items,
        &[(-600, Command::Retry), (-600, Command::Quit)],
    ));
    assert!(matches!(ran, Err(game::SessionPlayError::Left)), "{ran:?}");
    assert_eq!(bgm_starts(&mut s), 0);
}

#[test]
fn a_quit_while_the_opening_is_deferred_plays_nothing() {
    let (_dir, root) = temp_root();
    let mut s = session(&root, &Events::default());
    let items = vec![connect(0), raw(-2_000, 0, E, 1)];
    let ran = s.play(script(items, &[(-500, Command::Quit)]));
    assert!(matches!(ran, Err(game::SessionPlayError::Left)), "{ran:?}");
}

#[test]
fn a_second_attempt_numbers_its_candidate_after_the_first() {
    let (_dir, root) = temp_root();
    let mut s = session(&root, &Events::default());
    let one = s
        .play(script(vec![connect(0)], &[(-500, Command::Retry)]))
        .unwrap();
    assert_cancelled(&one, CancelReason::Retry);
    assert_eq!(s.presentation().unwrap().generation, 1);
    let two = s.play(script(notes_from(0), &[])).unwrap();
    assert!(two.played());
    assert_eq!(s.presentation().unwrap().generation, 2);
}

#[test]
fn pre_zero_bgm_waits_for_the_commit_in_a_gated_play() {
    let chart = ChartBuilder::new(150_000)
        .sound("bgm.wav")
        .tap(lane(1), TimeUs(1_000 * MS))
        .bgm(TimeUs(-300 * MS), SoundId(0))
        .build()
        .unwrap();
    let mut frames = Vec::new();
    for gated in [false, true] {
        let (_dir, root) = temp_root();
        let device = audio::SimDevice::new(audio::SimConfig::steady(RATE, PERIOD, TimeUs(0)));
        let out = audio::RecordingOutput::new(device, 0);
        let mut s = session_of(
            &root,
            &Events::default(),
            &chart,
            common::sources(),
            out,
            gated,
        );
        let mut items = vec![connect(0)];
        items.extend(tap(1, 1_000));
        s.play(script(items, &[])).unwrap();
        let mut frame = None;
        s.drain_scheduled(|e| {
            if matches!(e.kind, audio::ScheduledKind::Bgm { .. }) {
                frame = Some(e.frame);
            }
        });
        frames.push(frame.unwrap());
    }
    let late = frames[1] - frames[0];
    assert!(
        (14_400 - u64::from(PERIOD)..=14_400 + u64::from(PERIOD)).contains(&late),
        "{frames:?}"
    );
}

#[test]
fn a_practice_round_commits_at_its_lead_in_start() {
    let chart = ChartBuilder::new(150_000)
        .sound("bgm.wav")
        .tap(lane(1), TimeUs(10_000 * MS))
        .tap(lane(1), TimeUs(12_000 * MS))
        .bgm(TimeUs(0), SoundId(0))
        .build()
        .unwrap();
    let round = |root: &DataRoot| {
        let device = audio::SimDevice::new(audio::SimConfig::steady(RATE, PERIOD, TimeUs(0)));
        let out = audio::RecordingOutput::new(device, 0);
        let mut s = session_of(
            root,
            &Events::default(),
            &chart,
            common::sources(),
            out,
            true,
        );
        let practice = game::Practice {
            start: TimeUs(10_000 * MS),
            end: TimeUs(13_000 * MS),
            lead_in: game::LEAD_IN,
            initial_gauges: s.preset().gauges.iter().map(|g| g.start).collect(),
            repeat: false,
        };
        s.set_practice(Some(practice)).unwrap();
        s
    };
    let notes = |zero: i64| [tap(1, zero + 10_000), tap(1, zero + 12_000)].concat();

    let (_dir, root) = temp_root();
    let mut s = round(&root);
    let mut items = vec![connect(0), raw(8_050, 0, E, 1), raw(10_500, 0, E, 0)];
    items.extend(notes(0));
    let report = s.play(script(items, &[])).unwrap();
    let r = record(&report);
    assert!(matches!(r.play_type, replay::PlayType::MidChartStart(_)));
    assert_eq!(r.status.end, EndStatus::PlayedToEnd);
    assert_eq!(count_judged(&report.live, Judgment::Perfect), 2);

    let (_dir, root) = temp_root();
    let mut s = round(&root);
    let mut items = vec![connect(0), raw(7_950, 0, E, 1), raw(8_200, 0, E, 0)];
    items.extend(notes(0));
    let report = s.play(script(items, &[])).unwrap();
    let r = record(&report);
    assert_eq!(r.status.end, EndStatus::PlayedToEnd);
    assert_eq!(count_judged(&report.live, Judgment::Perfect), 2);
}

#[test]
fn a_withdrawn_attempt_re_solves_with_a_new_epoch() {
    let (_dir, root) = temp_root();
    let mut s = session(&root, &Events::default());
    let items = vec![connect(0), raw(-2_000, 0, E, 1)];
    let ran = s.play(script(items, &[(-500, Command::Quit)]));
    assert!(matches!(ran, Err(game::SessionPlayError::Left)), "{ran:?}");
    let first = s.presentation().unwrap().epoch;
    let driver = s.adjustments().unwrap();
    assert_eq!((driver.active(), driver.has_pending()), (None, false));
    let mut items = vec![raw(-1_500, 0, E, 0)];
    items.extend(notes_from(0));
    let played = s.play(script(items, &[])).unwrap();
    assert!(played.played());
    let second = s.presentation().unwrap().epoch;
    assert!(second > first, "{first} then {second}");
    assert_eq!(s.adjustments().unwrap().active(), Some(second));
}

fn f2(at: i64) -> [ScriptItem; 2] {
    let key = ControlId(0x3C);
    [raw(at, 0, key, 1), raw(at + 20, 0, key, 0)]
}

fn h(hundredths: u32) -> Option<replay::HiSpeedRatio> {
    let r = Ratio::from_hundredths(hundredths);
    Some(replay::HiSpeedRatio {
        num: r.num(),
        den: r.den(),
    })
}

#[test]
fn the_record_starts_with_its_single_openings_tuning() {
    let (_dir, root) = temp_root();
    let mut s = session(&root, &Events::default());
    let mut items = vec![connect(0)];
    items.extend(f2(500));
    items.extend(notes_from(0));
    let report = s.play(script(items, &[])).unwrap();

    let t = record(&report).start_tuning.unwrap();
    assert_eq!(t.mode, replay::TuningMode::Classic);
    assert_eq!(t.hispeed, h(100));
    assert_eq!(t.classic_hispeed_x100, 100);
    assert_eq!(
        s.presentation().unwrap().hispeed,
        Some(Ratio::from_hundredths(125))
    );
    saved_decodes(&report);
}

#[test]
fn adjustments_under_start_in_ready_follow_the_opening() {
    let (_dir, root) = temp_root();
    let mut s = session(&root, &Events::default());
    let mut items = vec![connect(0), raw(-300, 0, E, 1)];
    items.extend(f2(-250));
    items.extend(f2(-150));
    items.push(raw(-50, 0, E, 0));
    items.extend(f2(500));
    items.extend(notes_from(0));
    let report = s.play(script(items, &[])).unwrap();

    let r = record(&report);
    assert_eq!(r.status.end, EndStatus::PlayedToEnd);
    let t = r.start_tuning.unwrap();
    assert_eq!(t.hispeed, h(100));
    assert_eq!(t.classic_hispeed_x100, 100);
    assert_eq!(
        s.presentation().unwrap().hispeed,
        Some(Ratio::from_hundredths(175))
    );
    saved_decodes(&report);
}

#[test]
fn a_session_without_the_gate_starts_with_the_settings_options() {
    let (_dir, root) = temp_root();
    let device = audio::SimDevice::new(audio::SimConfig::steady(RATE, PERIOD, TimeUs(0)));
    let out = audio::RecordingOutput::new(device, 0);
    let mut s = session_of(
        &root,
        &Events::default(),
        &chart(),
        common::sources(),
        out,
        false,
    );
    let mut items = vec![connect(0)];
    items.extend(notes_from(0));
    let report = s.play(script(items, &[])).unwrap();

    let options = tapestry_settings(&root).player.options().unwrap();
    let t = record(&report).start_tuning.unwrap();
    assert_eq!(t, options.start_tuning(None, None));
    assert_eq!((t.hispeed, t.target), (None, None));
    saved_decodes(&report);
}
