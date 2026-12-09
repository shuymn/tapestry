//! Whole sessions, headless: load → READY → play → tail → save →
//! result, with retries and aborts.

mod common;

use std::cell::RefCell;

use sha2::Digest;
use std::fs;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

use audio::{AudioEngine, MAX_VOICES, RecordingOutput, SimConfig, SimDevice, Sound, SoundBank};
use bms_model::{
    Chart, ChartBuilder, ChartTimeline, ModelError, NoteKind, PresentationError, SoundId, TimeUs,
    TimelineId, TimelinePoint,
};
use common::{MS, PERIOD, RATE, count_judged, judgments, lane, rewrite, tapestry_settings};
use eval::{ControlId, InputKind, SourceId};
use game::{
    AbortCause, ChartIngest, Command, DataRoot, DefaultPolicy, DeviceSettings, FailureAction,
    GaugeIndex, GaugeShiftFloor, IngestError, Ingested, Loaded, Parts, PlayEnd, PlayReport,
    PlayScript, PresetError, PresetFileCause, PresetFileError, ReEvaluate, RunnerAudio, SaveError,
    Session, SessionConfig, SessionError, SessionEvent, SessionEventSink, SessionPolicy, Settings,
    ShelfError, UnknownPreset, preset_to_toml,
};
use input::{Action, DeviceId, DeviceKind, Packet, ScriptItem, ScriptedInput, SourceSet};
use replay::{BuildProvenance, DecodeLimits, EndStatus, ReceiveMethod};
use rules::Judgment;

type Out = RecordingOutput<SimDevice>;

/// A data root in the build's temporary directory, never the real one.
fn temp_root() -> (tempfile::TempDir, DataRoot) {
    let dir = tempfile::Builder::new()
        .prefix("session")
        .tempdir_in(env!("CARGO_TARGET_TMPDIR"))
        .unwrap();
    let root = DataRoot::new(dir.path().to_owned());
    (dir, root)
}

/// The scan code the default key config binds to lane `n`.
fn code(n: u8) -> ControlId {
    let keys = DeviceSettings::default().keyboard;
    ControlId(keys.lanes.iter().find(|k| k.lane == n).unwrap().control)
}

/// Taps at `(lane, ms)`.
fn taps(notes: &[(u8, i64)]) -> Chart {
    let mut b = ChartBuilder::new(150_000);
    for &(l, t) in notes {
        b = b.tap(lane(l), TimeUs(t * MS));
    }
    b.build().unwrap()
}

/// Reads any `.chart` file as the chart it was built with.
struct Built(Chart);

impl ChartIngest for Built {
    fn max_bytes(&self) -> usize {
        1 << 20
    }

    fn accepts(&self, path: &Path) -> bool {
        path.extension().is_some_and(|e| e == "chart")
    }

    fn ingest(
        &self,
        _bytes: &[u8],
        _dir: &Path,
        _seed: u64,
        _speed: bms_model::Speed,
    ) -> Result<Ingested, IngestError> {
        Ok(Ingested {
            labels: game::ChartLabels::default(),
            profile: bms_model::ChartProfile::of(&self.0, &[]),
            chart: self.0.clone(),
            warnings: Vec::new(),
            seeded: false,
        })
    }
}

struct Drew(Chart);

impl ChartIngest for Drew {
    fn max_bytes(&self) -> usize {
        1 << 20
    }

    fn accepts(&self, path: &Path) -> bool {
        path.extension().is_some_and(|e| e == "chart")
    }

    fn ingest(
        &self,
        bytes: &[u8],
        dir: &Path,
        seed: u64,
        speed: bms_model::Speed,
    ) -> Result<Ingested, IngestError> {
        let ingested = Built(self.0.clone()).ingest(bytes, dir, seed, speed)?;
        Ok(Ingested {
            seeded: true,
            ..ingested
        })
    }
}

/// Collects session events.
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

fn parts(root: &DataRoot, chart: &Chart, events: &Events) -> Parts {
    Parts {
        ingest: Box::new(Built(chart.clone())),
        events: Box::new(events.clone()),
        ..Parts::standard(root, &tapestry_settings(root).player)
    }
}

fn chart_file(root: &DataRoot) -> PathBuf {
    fs::create_dir_all(root.path()).unwrap();
    let path = root.path().join("play.chart");
    fs::write(&path, b"built in code").unwrap();
    path
}

fn steady_audio(chart: &Chart, bank: Arc<SoundBank>) -> RunnerAudio<Out> {
    let engine = AudioEngine::new(bank, &chart.bgm, RATE, PERIOD, MAX_VOICES, 64).unwrap();
    let device = SimDevice::new(SimConfig::steady(RATE, PERIOD, TimeUs(0)));
    RunnerAudio::new(engine, RecordingOutput::new(device, 0))
}

fn session_with(root: &DataRoot, parts: Parts) -> Session<Out> {
    let settings = tapestry_settings(root);
    let loaded = Loaded::load(root.clone(), settings, &chart_file(root), config(), parts).unwrap();
    let audio = steady_audio(loaded.chart(), common::bank(loaded.chart()));
    loaded.start(audio, SourceSet::new(common::sources()).unwrap())
}

fn session(root: &DataRoot, chart: &Chart, events: &Events) -> Session<Out> {
    session_with(root, parts(root, chart, events))
}

fn item(at: i64, action: Action) -> ScriptItem {
    ScriptItem {
        at: TimeUs(at),
        action,
    }
}

/// Keyboard `d` sets lane `n`'s key to `value`.
fn key(at: i64, d: u64, n: u8, value: i32) -> ScriptItem {
    item(
        at,
        Action::Packet(Packet {
            device: DeviceId(d),
            control: code(n),
            value,
            background: false,
        }),
    )
}

fn connect(d: u64) -> ScriptItem {
    item(i64::MIN, Action::Connect(DeviceId(d), DeviceKind::Keyboard))
}

/// Keyboard 0 pressing each `(lane, ms)` and releasing 40 ms later.
fn presses(notes: &[(u8, i64)]) -> Vec<ScriptItem> {
    notes
        .iter()
        .flat_map(|&(n, t)| [key(t * MS, 0, n, 1), key(t * MS + 40 * MS, 0, n, 0)])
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
        commands: commands.iter().map(|&(at, c)| (TimeUs(at), c)).collect(),
    }
}

fn status(report: &PlayReport) -> (EndStatus, TimeUs) {
    let s = report.record.as_ref().unwrap().status;
    (s.end, s.finalized)
}

/// The number of the saved record's file, `<n>-<id>.tprl`.
fn number(report: &PlayReport) -> u64 {
    let saved = report.saved.as_ref().unwrap().as_ref().unwrap();
    let name = saved.path.file_name().unwrap().to_str().unwrap();
    let (n, id) = name.trim_end_matches(".tprl").split_once('-').unwrap();
    assert!(
        id.len() == 16 && u64::from_str_radix(id, 16).is_ok(),
        "{name}"
    );
    n.parse().unwrap()
}

const NOTES: [(u8, i64); 6] = [
    (1, 1_000),
    (2, 1_200),
    (3, 1_400),
    (4, 1_600),
    (5, 1_800),
    (6, 2_000),
];

#[test]
fn retry_resets_judgment_and_starts_a_new_log() {
    let (_dir, root) = temp_root();
    let chart = taps(&NOTES);
    let events = Events::default();
    let mut s = session(&root, &chart, &events);
    let mut first = vec![connect(0)];
    first.extend(presses(&NOTES));
    // Retry at 1.5 s: the notes at 1.0, 1.2 and 1.4 s are judged.
    let one = s
        .play(script(first, &[(1_500 * MS, Command::Retry)]))
        .unwrap();
    let two = s.play(script(presses(&NOTES), &[])).unwrap();

    assert_eq!(one.end, PlayEnd::Aborted(AbortCause::Retry));
    // The retry is seen at the step at 1.5 s, before it advances: the last
    // step, at 1.499 s, published 1 498 999.
    assert_eq!(status(&one), (EndStatus::EndedMidway, TimeUs(1_498_999)));
    assert_eq!(count_judged(&one.live, Judgment::Perfect), 3);
    assert_eq!(one.tally.counts.perfect, 3);
    assert_eq!(two.end, PlayEnd::Completed);
    assert_eq!(status(&two).0, EndStatus::PlayedToEnd);
    assert_eq!(count_judged(&two.live, Judgment::Perfect), 6);
    assert_eq!(two.tally.counts.perfect, 6);
    assert_eq!(two.live[0].seq, 0);
    // Two logs, numbered in order, each decoding to its record.
    assert_eq!((number(&one), number(&two)), (1, 2));
    for r in [&one, &two] {
        let path = &r.saved.as_ref().unwrap().as_ref().unwrap().path;
        let decoded = replay::decode(&fs::read(path).unwrap(), &DecodeLimits::STANDARD).unwrap();
        assert_eq!(Some(decoded), r.record);
    }
    assert_eq!(
        *events.0.borrow(),
        vec![
            SessionEvent::Load,
            SessionEvent::Start { attempt: 1 },
            SessionEvent::Retry { attempt: 1 },
            SessionEvent::End {
                attempt: 1,
                status: EndStatus::EndedMidway
            },
            SessionEvent::Start { attempt: 2 },
            SessionEvent::End {
                attempt: 2,
                status: EndStatus::PlayedToEnd
            },
        ]
    );
}

/// `Session::play` is one attempt (plan §2.4.1, the path table): a retry
/// during it ends that play, saved once, and returns its report without a
/// result or a second play; the next attempt is the next call's.
#[test]
fn session_play_keeps_its_one_attempt_wrapper() {
    let (_dir, root) = temp_root();
    let chart = taps(&NOTES);
    let events = Events::default();
    let mut s = session(&root, &chart, &events);
    let mut first = vec![connect(0)];
    first.extend(presses(&NOTES));
    let one = s
        .play(script(first, &[(1_500 * MS, Command::Retry)]))
        .unwrap();
    assert_eq!(one.end, PlayEnd::Aborted(AbortCause::Retry));
    assert_eq!(number(&one), 1);
    let saved: Vec<_> = fs::read_dir(root.records())
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert_eq!(saved.len(), 1, "{saved:?}");
    assert_eq!(
        *events.0.borrow(),
        vec![
            SessionEvent::Load,
            SessionEvent::Start { attempt: 1 },
            SessionEvent::Retry { attempt: 1 },
            SessionEvent::End {
                attempt: 1,
                status: EndStatus::EndedMidway
            },
        ]
    );
}

#[test]
fn held_control_across_retry_then_released() {
    let (_dir, root) = temp_root();
    let chart = taps(&[(3, 1_000), (3, 2_000)]);
    let events = Events::default();
    let mut s = session(&root, &chart, &events);
    // Lane 3's key goes down at 0.5 s and stays down through the retry.
    let first = vec![connect(0), key(500 * MS, 0, 3, 1)];
    let one = s
        .play(script(first, &[(600 * MS, Command::Retry)]))
        .unwrap();
    // In the second play it is released, then pressed for each note.
    let mut second = vec![key(300 * MS, 0, 3, 0)];
    second.extend(presses(&[(3, 1_000), (3, 2_000)]));
    let two = s.play(script(second, &[])).unwrap();

    assert_eq!(one.end, PlayEnd::Aborted(AbortCause::Retry));
    let rec = two.record.as_ref().unwrap();
    assert_eq!(rec.start.held, vec![(SourceId(0), code(3), 1)]);
    assert_eq!(rec.events[0].received, TimeUs(300 * MS));
    assert_eq!(
        rec.events[0].kind,
        InputKind::Control {
            control: code(3),
            value: 0
        }
    );
    // The release judged nothing; each press judged its note.
    assert_eq!(
        judgments(&two.live),
        vec![
            (3, 0, Judgment::Perfect, Some(0)),
            (3, 1, Judgment::Perfect, Some(0))
        ]
    );
    let result = two.result.as_ref().unwrap();
    assert!(result.matches_live);
    assert_eq!(result.evaluation.as_ref().unwrap().events, two.live);
}

#[test]
fn aborted_play_reevaluates_over_prefix() {
    let (_dir, root) = temp_root();
    let chart = taps(&[(2, 500), (1, 1_000)]);
    let events = Events::default();
    let mut s = session(&root, &chart, &events);
    let mut items = vec![connect(0)];
    // The press on the 1 s note arrives in the same step as the retry: it is
    // recorded, beyond the finalized watermark, and never evaluated.
    items.extend(presses(&[(2, 500), (1, 1_000)]));
    let one = s
        .play(script(items, &[(1_000 * MS, Command::Retry)]))
        .unwrap();

    assert_eq!(status(&one), (EndStatus::EndedMidway, TimeUs(998_999)));
    let rec = one.record.as_ref().unwrap();
    assert_eq!(
        rec.events.last().map(|e| e.received),
        Some(TimeUs(1_000 * MS))
    );
    assert_eq!(
        judgments(&one.live),
        vec![(2, 0, Judgment::Perfect, Some(0))]
    );
    let result = one.result.as_ref().unwrap();
    let evaluation = result.evaluation.as_ref().unwrap();
    assert_eq!(judgments(&evaluation.events), judgments(&one.live));
    assert!(result.matches_live);
    assert!(!evaluation.completed);
}

#[test]
fn last_device_removal_aborts() {
    let (_dir, root) = temp_root();
    let chart = taps(&NOTES);
    let events = Events::default();
    let mut s = session(&root, &chart, &events);
    let mut items = vec![connect(0)];
    items.extend(presses(&NOTES[..2]));
    items.push(item(1_300 * MS, Action::Disconnect(DeviceId(0))));
    let one = s.play(script(items, &[])).unwrap();

    assert_eq!(one.end, PlayEnd::Aborted(AbortCause::LastSourceRemoved));
    // The device's final watermark would have finalized 1.3 s; the play
    // ends at the step before, which published 1 298 999.
    assert_eq!(status(&one), (EndStatus::EndedMidway, TimeUs(1_298_999)));
    assert_eq!(count_judged(&one.live, Judgment::Perfect), 2);
    let rec = one.record.as_ref().unwrap();
    assert_eq!(rec.events.last().unwrap().kind, InputKind::Disconnected);
}

#[test]
fn suspend_abort_is_ended_midway_and_incomplete() {
    let (_dir, root) = temp_root();
    let chart = taps(&NOTES);
    let events = Events::default();
    let mut s = session(&root, &chart, &events);
    let mut items = vec![connect(0)];
    items.extend(presses(&NOTES));
    let one = s
        .play(script(items, &[(1_300 * MS, Command::Suspend)]))
        .unwrap();

    assert_eq!(one.end, PlayEnd::Aborted(AbortCause::Suspend));
    let rec = one.record.as_ref().unwrap();
    assert_eq!(rec.status.end, EndStatus::EndedMidway);
    assert!(rec.status.incomplete.suspend);
    assert!(!rec.status.incomplete.overflow);
    assert!(!rec.status.incomplete.source_limit);
    assert_eq!(count_judged(&one.live, Judgment::Perfect), 2);
}

/// The tapestry preset with PERFECT widened to 30 ms each side, named
/// `wide`, as `presets/wide.toml` loads it.
fn wide_perfect() -> rules::RulePreset {
    let mut p = named("wide", rules::tapestry());
    for t in p.tables.each_mut() {
        t.windows.perfect = rules::Window::symmetric(30 * MS);
    }
    p
}

/// `preset` named `name`, as a user preset file of it loads.
fn named(name: &str, preset: rules::RulePreset) -> rules::RulePreset {
    rules::RulePreset {
        id: name.to_owned(),
        ..preset
    }
}

/// `presets/<name>.toml` in `root`.
fn user_preset_path(root: &DataRoot, name: &str) -> PathBuf {
    root.presets().join(format!("{name}.toml"))
}

/// Writes `preset` to `presets/<name>.toml` in `root`.
fn write_user_preset(root: &DataRoot, name: &str, preset: &rules::RulePreset) -> PathBuf {
    fs::create_dir_all(root.presets()).unwrap();
    let path = user_preset_path(root, name);
    fs::write(&path, preset_to_toml(preset)).unwrap();
    path
}

/// A session whose `player.toml` names `preset`.
fn session_named(root: &DataRoot, chart: &Chart, events: &Events, preset: &str) -> Session<Out> {
    let mut settings = tapestry_settings(root);
    settings.player.preset = preset.to_owned();
    let parts = parts(root, chart, events);
    let loaded = Loaded::load(root.clone(), settings, &chart_file(root), config(), parts).unwrap();
    let audio = steady_audio(loaded.chart(), common::bank(loaded.chart()));
    loaded.start(audio, SourceSet::new(common::sources()).unwrap())
}

/// [`Loaded::load`] with `player.toml` naming `preset`.
fn load_named(root: &DataRoot, preset: &str) -> Result<Loaded, SessionError> {
    let chart = taps(&[(1, 1_000)]);
    let mut settings = tapestry_settings(root);
    settings.player.preset = preset.to_owned();
    let parts = parts(root, &chart, &Events::default());
    Loaded::load(root.clone(), settings, &chart_file(root), config(), parts)
}

/// Every file under `root`'s presets folder, by name; empty when the folder
/// does not exist.
fn presets_folder(root: &DataRoot) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(root.presets())
        .map(|d| {
            d.map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
                .collect()
        })
        .unwrap_or_default();
    names.sort();
    names
}

/// A preset file changed between two plays is used from the next one on,
/// never by the play already played.
#[test]
fn changed_preset_file_applies_from_next_play_only() {
    let (_dir, root) = temp_root();
    let chart = taps(&[(1, 1_000)]);
    let events = Events::default();
    let path = write_user_preset(&root, "wide", &rules::tapestry());
    let mut s = session_named(&root, &chart, &events, "wide");
    // A press 25 ms late: GREAT under the tapestry preset, PERFECT under the
    // changed one.
    let late = |items: Vec<ScriptItem>| {
        let mut v = items;
        v.push(key(1_025 * MS, 0, 1, 1));
        v.push(key(1_060 * MS, 0, 1, 0));
        v
    };
    let one = s.play(script(late(vec![connect(0)]), &[])).unwrap();
    rewrite(&path, &preset_to_toml(&wide_perfect()));
    let two = s.play(script(late(Vec::new()), &[])).unwrap();

    assert_eq!(
        judgments(&one.live),
        vec![(1, 0, Judgment::Great, Some(25_000))]
    );
    assert_eq!(
        judgments(&two.live),
        vec![(1, 0, Judgment::Perfect, Some(25_000))]
    );
    assert_eq!(
        one.record.as_ref().unwrap().preset.sha256,
        replay::preset_hash(&named("wide", rules::tapestry()))
    );
    assert_eq!(
        two.record.as_ref().unwrap().preset.sha256,
        replay::preset_hash(&wide_perfect())
    );
    assert_eq!(two.reload_error, None);
}

#[test]
fn malformed_preset_at_retry_keeps_the_old_one() {
    let (_dir, root) = temp_root();
    let chart = taps(&[(1, 1_000)]);
    let events = Events::default();
    let path = write_user_preset(&root, "mine", &rules::tapestry());
    let mut s = session_named(&root, &chart, &events, "mine");
    let one = s
        .play(script(vec![connect(0)], &[(-500 * MS, Command::Retry)]))
        .unwrap();
    rewrite(&path, "windows = [");
    let two = s
        .play(script(Vec::new(), &[(-500 * MS, Command::Retry)]))
        .unwrap();
    fs::remove_file(&path).unwrap();
    let three = s.play(script(Vec::new(), &[])).unwrap();

    assert_eq!(one.reload_error, None);
    let e = two.reload_error.as_ref().unwrap();
    assert_eq!(e.path, path);
    assert!(
        matches!(&e.cause, PresetFileCause::Preset(PresetError::Parse(_))),
        "{e:?}"
    );
    assert_eq!(
        three.reload_error,
        Some(PresetFileError::io(path, std::io::ErrorKind::NotFound))
    );
    for r in [&two, &three] {
        assert_eq!(
            r.record.as_ref().unwrap().preset.sha256,
            replay::preset_hash(&named("mine", rules::tapestry()))
        );
    }
    assert_eq!(three.end, PlayEnd::Completed);
}

/// One play of a tap at 1 s pressed 17 ms late, with the settings in
/// `root`: PERFECT under the tapestry preset (±20 ms), GREAT under
/// beatoraja-style (±15 ms at a chart's default rank).
fn play_17_ms_late(root: &DataRoot) -> PlayReport {
    let chart = taps(&[(1, 1_000)]);
    let settings = Settings::load(root).unwrap();
    let parts = parts(root, &chart, &Events::default());
    let loaded = Loaded::load(root.clone(), settings, &chart_file(root), config(), parts).unwrap();
    let audio = steady_audio(loaded.chart(), common::bank(loaded.chart()));
    let mut s = loaded.start(audio, SourceSet::new(common::sources()).unwrap());
    let items = vec![
        connect(0),
        key(1_017 * MS, 0, 1, 1),
        key(1_060 * MS, 0, 1, 0),
    ];
    s.play(script(items, &[])).unwrap()
}

/// The judgment of the one tap, and the hash of the preset recorded.
fn played_under(report: &PlayReport) -> (Judgment, [u8; 32]) {
    let judged = judgments(&report.live);
    assert_eq!(judged.len(), 1, "{judged:?}");
    (judged[0].2, report.record.as_ref().unwrap().preset.sha256)
}

#[test]
fn default_preset_is_beatoraja_style() {
    let (_dir, root) = temp_root();
    assert!(!root.player_settings().exists());
    let report = play_17_ms_late(&root);
    assert_eq!(
        played_under(&report),
        (
            Judgment::Great,
            replay::preset_hash(&rules::beatoraja_style())
        )
    );
}

/// No `player.toml` and an empty presets folder: the first play is
/// evaluated and recorded under the built-in beatoraja-style, and nothing
/// is written to the folder.
#[test]
fn built_ins_are_never_written() {
    let (_dir, root) = temp_root();
    assert!(!root.player_settings().exists());
    fs::create_dir_all(root.presets()).unwrap();
    let report = play_17_ms_late(&root);
    assert_eq!(
        played_under(&report),
        (
            Judgment::Great,
            replay::preset_hash(&rules::beatoraja_style())
        )
    );
    assert_eq!(report.record.as_ref().unwrap().preset.id, "beatoraja-style");
    assert!(presets_folder(&root).is_empty());
}

/// Each built-in is chosen by its name, without reading the presets
/// folder: files there named like the built-ins, or not presets at all,
/// change nothing. The shelf lists the three, and saving keeps the name.
#[test]
fn built_ins_are_chosen_by_name() {
    let (_dir, root) = temp_root();
    fs::create_dir_all(root.presets()).unwrap();
    for name in rules::BUILT_IN_PRESETS {
        fs::write(user_preset_path(&root, name), "not a preset").unwrap();
    }
    for (name, preset) in [
        ("tapestry", rules::tapestry()),
        ("beatoraja-style", rules::beatoraja_style()),
        ("lr2-style", rules::lr2_style()),
    ] {
        let mut settings = Settings::load(&root).unwrap();
        settings.player.preset = name.to_owned();
        settings.save(&root).unwrap();
        let report = play_17_ms_late(&root);
        assert_eq!(report.preset, preset, "{name}");
        assert_eq!(
            report.record.as_ref().unwrap().preset.sha256,
            replay::preset_hash(&preset)
        );
        let loaded = load_named(&root, name).unwrap();
        let built_ins: Vec<&str> = loaded
            .shelf()
            .entries()
            .into_iter()
            .filter(|e| e.built_in)
            .map(|e| e.name)
            .collect();
        assert_eq!(built_ins, rules::BUILT_IN_PRESETS);
        assert_eq!(loaded.shelf().chosen_name(), name);
        Settings::load(&root).unwrap().save(&root).unwrap();
        let saved = fs::read_to_string(root.player_settings()).unwrap();
        assert!(saved.contains(&format!("preset = \"{name}\"")), "{saved}");
    }
    // The files were never replaced.
    for name in rules::BUILT_IN_PRESETS {
        let text = fs::read_to_string(user_preset_path(&root, name)).unwrap();
        assert_eq!(text, "not a preset");
    }
    // A file named like the chosen built-in changing or going away changes
    // nothing for it.
    let mut shelf = game::Shelf::open(root.presets(), "tapestry").unwrap();
    let path = user_preset_path(&root, "tapestry");
    rewrite(&path, &preset_to_toml(&rules::lr2_style()));
    assert_eq!(shelf.check(), None);
    fs::remove_file(&path).unwrap();
    assert_eq!(shelf.check(), None);
    assert_eq!(shelf.chosen(), &rules::tapestry());
}

/// The chosen entry's name and whether it is a built-in.
fn chosen_entry(shelf: &game::Shelf) -> (String, bool) {
    let entries = shelf.entries();
    let e = entries.iter().find(|e| e.chosen).unwrap();
    (e.name.to_owned(), e.built_in)
}

/// Steps go through the shelf's list, the built-ins in their order and
/// then the user files by name, wrapping at both ends; each change bumps
/// the revision, and the chosen preset is the entry's.
#[test]
fn step_cycles_built_ins_then_user_files_and_wraps() {
    let (_dir, root) = temp_root();
    write_user_preset(&root, "b", &rules::lr2_style());
    write_user_preset(&root, "a", &rules::tapestry());
    let mut shelf = game::Shelf::open(root.presets(), "tapestry").unwrap();
    let mut seen = Vec::new();
    for _ in 0..5 {
        let before = shelf.revision();
        assert!(shelf.step(game::PresetStep::Next));
        assert!(shelf.revision() > before);
        seen.push(chosen_entry(&shelf));
        assert_eq!(shelf.chosen_name(), seen.last().unwrap().0);
    }
    let names: Vec<(&str, bool)> = seen.iter().map(|(n, b)| (n.as_str(), *b)).collect();
    assert_eq!(
        names,
        [
            ("beatoraja-style", true),
            ("lr2-style", true),
            ("a", false),
            ("b", false),
            ("tapestry", true),
        ]
    );
    assert_eq!(shelf.chosen(), &rules::tapestry());
    assert!(shelf.step(game::PresetStep::Prev));
    assert_eq!(chosen_entry(&shelf), ("b".to_owned(), false));
    assert_eq!(shelf.chosen(), &named("b", rules::lr2_style()));
    assert!(shelf.step(game::PresetStep::Prev));
    assert_eq!(shelf.chosen(), &named("a", rules::tapestry()));
}

/// A step passes over every entry that does not load now: a malformed
/// file, a file named like a built-in, a stem that is not a name, and a
/// file that broke after it loaded. A chosen file that breaks stays chosen
/// with its last good version and its error until a step leaves it; gone,
/// it is dropped at the first check after.
#[test]
fn step_passes_over_presets_that_do_not_load() {
    let (_dir, root) = temp_root();
    write_user_preset(&root, "a", &rules::tapestry());
    write_user_preset(&root, "c", &rules::lr2_style());
    write_user_preset(&root, "tapestry", &rules::lr2_style());
    write_user_preset(&root, "Bad Name", &rules::tapestry());
    fs::write(user_preset_path(&root, "mal"), "not a preset").unwrap();
    let mut shelf = game::Shelf::open(root.presets(), "lr2-style").unwrap();
    // `a` breaks after it loaded: the step's check sees it.
    rewrite(&user_preset_path(&root, "a"), "not a preset");
    assert!(shelf.step(game::PresetStep::Next));
    assert_eq!(chosen_entry(&shelf), ("c".to_owned(), false));
    assert!(shelf.step(game::PresetStep::Next));
    assert_eq!(chosen_entry(&shelf), ("tapestry".to_owned(), true));
    assert_eq!(shelf.chosen(), &rules::tapestry());

    // The chosen `c` breaks: it keeps its last good version and its error.
    let mut shelf = game::Shelf::open(root.presets(), "c").unwrap();
    let c = user_preset_path(&root, "c");
    rewrite(&c, "not a preset");
    let _ = shelf.check();
    assert!(shelf.chosen_error().is_some());
    assert_eq!(shelf.chosen(), &named("c", rules::lr2_style()));
    // Gone, it is still chosen, until a step leaves it.
    fs::remove_file(&c).unwrap();
    let _ = shelf.check();
    assert_eq!(chosen_entry(&shelf), ("c".to_owned(), false));
    assert!(shelf.step(game::PresetStep::Next));
    assert_eq!(chosen_entry(&shelf), ("tapestry".to_owned(), true));
    assert_eq!(shelf.chosen_error(), None);
    assert!(shelf.entries().iter().any(|e| e.name == "c"));
    let _ = shelf.check();
    assert!(!shelf.entries().iter().any(|e| e.name == "c"));
    // Back the other way, only lr2-style loads before it.
    assert!(shelf.step(game::PresetStep::Prev));
    assert_eq!(chosen_entry(&shelf), ("lr2-style".to_owned(), true));
}

/// While the presets folder cannot be listed, a step chooses only among
/// the built-ins: a user file could not be opened again at the next
/// launch. The chosen user preset keeps its last good version until left.
#[test]
fn a_step_while_the_folder_cannot_be_listed_chooses_built_ins() {
    let (_dir, root) = temp_root();
    write_user_preset(&root, "a", &rules::tapestry());
    write_user_preset(&root, "b", &rules::lr2_style());
    let mut shelf = game::Shelf::open(root.presets(), "a").unwrap();
    let kept = root.presets().with_extension("kept");
    fs::rename(root.presets(), &kept).unwrap();
    // A file where the folder was: listing it fails.
    fs::write(root.presets(), b"").unwrap();
    let _ = shelf.check();
    assert!(shelf.listing_error().is_some());
    assert_eq!(shelf.chosen(), &named("a", rules::tapestry()));
    // `b` is passed over: the step wraps to the first built-in.
    assert!(shelf.step(game::PresetStep::Next));
    assert_eq!(chosen_entry(&shelf), ("tapestry".to_owned(), true));
    assert!(shelf.step(game::PresetStep::Prev));
    assert_eq!(chosen_entry(&shelf), ("lr2-style".to_owned(), true));
    // Listed again, the user files are choices again.
    fs::remove_file(root.presets()).unwrap();
    fs::rename(&kept, root.presets()).unwrap();
    assert!(shelf.step(game::PresetStep::Next));
    assert_eq!(chosen_entry(&shelf), ("a".to_owned(), false));
}

/// A user preset is `presets/<name>.toml`, its stem its preset ID; the
/// shelf lists it beside the built-ins.
#[test]
fn user_preset_is_named_by_its_stem() {
    let (_dir, root) = temp_root();
    write_user_preset(&root, "my-rules_2", &rules::tapestry());
    write_user_preset(&root, "other", &rules::lr2_style());
    let mut settings = Settings::load(&root).unwrap();
    settings.player.preset = "my-rules_2".to_owned();
    settings.save(&root).unwrap();
    let report = play_17_ms_late(&root);
    let mine = named("my-rules_2", rules::tapestry());
    assert_eq!(report.preset, mine);
    assert_eq!(
        played_under(&report),
        (Judgment::Perfect, replay::preset_hash(&mine))
    );
    assert_eq!(report.record.as_ref().unwrap().preset.id, "my-rules_2");
    let loaded = load_named(&root, "my-rules_2").unwrap();
    let listed: Vec<(&str, bool)> = loaded
        .shelf()
        .entries()
        .into_iter()
        .map(|e| (e.name, e.built_in))
        .collect();
    assert_eq!(
        listed,
        [
            ("tapestry", true),
            ("beatoraja-style", true),
            ("lr2-style", true),
            ("my-rules_2", false),
            ("other", false),
        ]
    );
}

/// A stem that is not a name cannot be chosen or loaded: reading it is
/// refused with an error naming the file, and the shelf lists it with it.
#[test]
fn user_preset_stem_must_be_a_name() {
    let (_dir, root) = temp_root();
    let long = "a".repeat(65);
    let stems = ["Mine", "my.rules", "my rules", "my+rules", long.as_str()];
    for stem in stems {
        write_user_preset(&root, stem, &rules::tapestry());
    }
    let loaded = load_named(&root, "beatoraja-style").unwrap();
    let entries = loaded.shelf().entries();
    for stem in stems {
        let path = user_preset_path(&root, stem);
        let e = rules_toml::read_preset_file(&path).unwrap_err();
        assert_eq!(e.path, path);
        assert_eq!(
            e.cause,
            PresetFileCause::Preset(PresetError::Name(game::NameError::NotAName(
                stem.to_owned()
            )))
        );
        assert!(e.to_string().contains(&path.display().to_string()), "{e}");
        let entry = entries.iter().find(|e| e.name == stem).unwrap();
        assert_eq!(entry.error, Some(&e));
        assert_eq!(entry.preset, None);
        // Not a name either in `player.toml`.
        assert!(matches!(
            load_named(&root, stem),
            Err(SessionError::Preset(ShelfError::Unknown(_)))
        ));
    }
}

/// A file whose stem is a built-in's cannot pass for it: the shelf lists it
/// with an error naming the file and the built-in, and reading it is
/// refused the same way.
#[test]
fn user_preset_named_like_a_built_in_is_refused() {
    let (_dir, root) = temp_root();
    let path = write_user_preset(&root, "tapestry", &rules::lr2_style());
    let e = rules_toml::read_preset_file(&path).unwrap_err();
    assert_eq!(
        game::Chain(&e).to_string(),
        format!(
            "the preset file {} cannot be used: `tapestry` is the name of a built-in preset",
            path.display()
        )
    );
    let loaded = load_named(&root, "tapestry").unwrap();
    assert_eq!(loaded.preset(), &rules::tapestry());
    let refused: Vec<_> = loaded
        .shelf()
        .entries()
        .into_iter()
        .filter(|e| !e.built_in)
        .map(|e| (e.name, e.error.cloned()))
        .collect();
    assert_eq!(refused, [("tapestry", Some(e))]);
}

/// A value that names neither a built-in nor an existing user preset is
/// refused naming it and the built-ins, an older file name included even
/// beside a file it would name, and nothing is written.
#[test]
fn unknown_preset_name_is_refused() {
    let (_dir, root) = temp_root();
    write_user_preset(&root, "custom.toml", &rules::tapestry());
    let before = presets_folder(&root);
    assert_eq!(before, ["custom.toml.toml"]);
    for name in ["custom.toml", "beatoraja-style.toml", "missing", "custom"] {
        let e = load_named(&root, name).unwrap_err();
        assert_eq!(
            e,
            SessionError::Preset(ShelfError::Unknown(UnknownPreset(name.to_owned())))
        );
        assert_eq!(
            e.to_string(),
            format!(
                "`{name}` is neither a built-in preset (tapestry, beatoraja-style, lr2-style) \
                 nor a user preset in the presets folder"
            )
        );
    }
    // `player.toml` refuses a value that cannot be a name as it is read.
    let text = "version = 2\npreset = \"custom.toml\"\n";
    fs::write(root.player_settings(), text).unwrap();
    let e = Settings::load(&root).unwrap_err();
    assert_eq!(
        e,
        game::SettingsError::InvalidPlayer(game::PlayerSettingsError::Preset(UnknownPreset(
            "custom.toml".to_owned()
        )))
    );
    assert_eq!(fs::read_to_string(root.player_settings()).unwrap(), text);
    assert_eq!(presets_folder(&root), before);
    assert!(!root.records().exists());
}

#[test]
fn missing_preset_key_takes_the_new_default() {
    let (_dir, root) = temp_root();
    fs::create_dir_all(root.path()).unwrap();
    fs::write(root.player_settings(), "version = 2\ndisplayed_gauge = 0\n").unwrap();
    let report = play_17_ms_late(&root);
    assert_eq!(
        played_under(&report),
        (
            Judgment::Great,
            replay::preset_hash(&rules::beatoraja_style())
        )
    );
}

#[test]
fn reevaluation_matches_live_summary() {
    let (_dir, root) = temp_root();
    // 40 notes 150 ms apart over lanes 1-7, pressed 4 ms late each.
    let notes: Vec<(u8, i64)> = (0..40)
        .map(|i| ((i % 7) as u8 + 1, 1_000 + i * 150))
        .collect();
    let chart = taps(&notes);
    let events = Events::default();
    let mut s = session(&root, &chart, &events);
    let mut items = vec![connect(0)];
    for &(n, t) in &notes {
        items.push(key(t * MS + 4 * MS, 0, n, 1));
        items.push(key(t * MS + 44 * MS, 0, n, 0));
    }
    let one = s.play(script(items, &[])).unwrap();

    assert_eq!(one.end, PlayEnd::Completed);
    let result = one.result.as_ref().unwrap();
    let evaluation = result.evaluation.as_ref().unwrap();
    assert_eq!(count_judged(&one.live, Judgment::Perfect), 40);
    assert!(result.matches_live);
    assert_eq!(evaluation.tally, one.tally);
    assert!(evaluation.completed);
    let offset = result.recommended_offset.unwrap();
    assert_eq!(
        (offset.median, offset.spread, offset.samples),
        (TimeUs(4_000), TimeUs(0), 40)
    );
    assert_eq!(one.displayed_gauge, GaugeIndex(0));
}

/// START and SELECT held together over notes (design.md "Controller Play
/// Loop", hold to quit): the holds are recorded physical input with no
/// lane binding, so the live result is the one without them, and the
/// record holding them re-evaluates to it.
#[test]
fn start_and_select_holds_change_no_result() {
    let (_dir, root) = temp_root();
    let notes: Vec<(u8, i64)> = (0..20)
        .map(|i| ((i % 7) as u8 + 1, 1_000 + i * 150))
        .collect();
    let chart = taps(&notes);
    let events = Events::default();
    let keys = DeviceSettings::default().keyboard;
    let (start, select) = (
        ControlId(keys.start.unwrap()),
        ControlId(keys.select.unwrap()),
    );
    let role = |at: i64, control: ControlId, value: i32| {
        item(
            at,
            Action::Packet(Packet {
                device: DeviceId(0),
                control,
                value,
                background: false,
            }),
        )
    };
    let mut plain = vec![connect(0)];
    for &(n, t) in &notes {
        plain.push(key(t * MS + 4 * MS, 0, n, 1));
        plain.push(key(t * MS + 44 * MS, 0, n, 0));
    }
    let mut held = plain.clone();
    // Two holds of both, each well past the default quit hold time, the
    // first released before the second starts; lane presses go on under
    // them.
    for (from, to) in [(1_100, 2_300), (2_400, 3_900)] {
        held.push(role(from * MS, start, 1));
        held.push(role(from * MS + 30 * MS, select, 1));
        held.push(role(to * MS, select, 0));
        held.push(role(to * MS + 20 * MS, start, 0));
    }
    held.sort_by_key(|i| i.at);
    let mut s = session(&root, &chart, &events);
    let without = s.play(script(plain, &[])).unwrap();
    let with = s.play(script(held, &[])).unwrap();
    assert_eq!(with.end, PlayEnd::Completed);
    assert_eq!(with.tally, without.tally);
    let recorded = with.record.as_ref().unwrap();
    let roles = recorded
        .events
        .iter()
        .filter(|e| {
            matches!(e.kind, InputKind::Control { control, .. } if control == start || control == select)
        })
        .count();
    assert_eq!(roles, 8, "every press and release of both is recorded");
    let result = with.result.as_ref().unwrap();
    assert!(result.matches_live);
    assert_eq!(result.evaluation.as_ref().unwrap().tally, without.tally);
}

/// FAST and SLOW through the whole path: a live play with presses on both
/// sides of their notes, its saved file decoded and re-evaluated as
/// played, gives the live stream, totals and final gauges; a preset with
/// a wider PERFECT counts its own; and a re-evaluation whose totals
/// differ from the live ones is flagged though the streams agree.
#[test]
fn fast_and_slow_survive_the_record_and_its_reevaluation() {
    let (_dir, root) = temp_root();
    // Pressed 25 ms early (GREAT, FAST), 25 ms late (GREAT, SLOW), 60 ms
    // late (GOOD, SLOW), 150 ms early (BAD, FAST), on time, and not at all
    // (POOR), in turn.
    let offsets = [Some(-25), Some(25), Some(60), Some(-150), Some(0), None];
    let notes: Vec<(u8, i64)> = (0..12)
        .map(|i| ((i % 7) as u8 + 1, 1_000 + i * 400))
        .collect();
    let chart = taps(&notes);
    let mut s = session(&root, &chart, &Events::default());
    let mut items = vec![connect(0)];
    for (i, &(n, t)) in notes.iter().enumerate() {
        if let Some(d) = offsets[i % offsets.len()] {
            items.push(key((t + d) * MS, 0, n, 1));
            items.push(key((t + d + 40) * MS, 0, n, 0));
        }
    }
    let one = s.play(script(items, &[])).unwrap();
    assert_eq!(one.end, PlayEnd::Completed);
    // FAST: the GREAT and BAD presses before their notes; SLOW: the GREAT
    // and GOOD presses after theirs and the misses. The presses on time
    // are early PERFECTs.
    assert_eq!((one.tally.fast(), one.tally.slow()), (4, 6));
    assert_eq!((one.tally.early.perfect, one.tally.late.poor), (2, 2));
    assert_eq!(one.tally.counts.poor, 2);

    let path = &one.saved.as_ref().unwrap().as_ref().unwrap().path;
    let decoded = replay::decode(&fs::read(path).unwrap(), &DecodeLimits::STANDARD).unwrap();
    assert_eq!(Some(&decoded), one.record.as_ref());
    let preset = rules::tapestry();
    let ctx = game::ResultContext {
        record: &decoded,
        chart: &chart,
        preset: &preset,
        live: &one.live,
        tally: &one.tally,
    };
    let again = ReEvaluate::under(&ctx, &preset).unwrap().evaluation;
    assert_eq!(again.events, one.live);
    assert_eq!(again.tally, one.tally);
    // Each gauge's final value is its last report in the live stream.
    for (i, g) in again.gauges.iter().enumerate() {
        let live = one.live.iter().rev().find_map(|e| match e.kind {
            eval::JudgeEventKind::Gauge {
                gauge,
                value,
                reference,
            } if gauge == i => Some((value, reference)),
            _ => None,
        });
        assert_eq!(live, Some((g.value, g.reference)), "gauge {i}");
    }
    assert!(game::ResultExtension::on_play_end(&mut ReEvaluate, &ctx).matches_live);

    // PERFECT at ±30 ms takes in the 25 ms presses.
    let wide = ReEvaluate::under(&ctx, &wide_perfect()).unwrap().evaluation;
    assert_eq!((wide.tally.fast(), wide.tally.slow()), (2, 4));

    let mut other = one.tally;
    other.late.good += 1;
    let summary = game::ResultExtension::on_play_end(
        &mut ReEvaluate,
        &game::ResultContext {
            tally: &other,
            ..ctx
        },
    );
    assert_eq!(summary.evaluation.unwrap().events, one.live);
    assert!(!summary.matches_live);
}

/// A chart with two taps on lane 1 at 1.0 and 1.1 s and a BGM sound at
/// 1.0 s that lasts 3 s, and a bank where sound 0 is that long sound.
fn tail_chart() -> (Chart, Arc<SoundBank>) {
    let chart = ChartBuilder::new(150_000)
        .sound("long.wav")
        .tap(lane(1), TimeUs(1_000 * MS))
        .tap(lane(1), TimeUs(1_100 * MS))
        .bgm(TimeUs(1_000 * MS), SoundId(0))
        .build()
        .unwrap();
    let frames = 3 * RATE as usize;
    let bank = Arc::new(SoundBank::from_sounds(
        RATE,
        vec![Sound::mono(vec![900; frames])],
    ));
    (chart, bank)
}

fn tail_session(root: &DataRoot, events: &Events) -> Session<Out> {
    let (chart, bank) = tail_chart();
    let settings = tapestry_settings(root);
    let parts = parts(root, &chart, events);
    let loaded = Loaded::load(root.clone(), settings, &chart_file(root), config(), parts).unwrap();
    loaded.start(
        steady_audio(&chart, bank),
        SourceSet::new(common::sources()).unwrap(),
    )
}

/// The two notes pressed, and lane 7 (no notes) tapped every 20 ms from
/// READY to 5 s: a source that reports continuously.
fn busy_items() -> Vec<ScriptItem> {
    let mut items = vec![connect(0)];
    items.extend(presses(&[(1, 1_000), (1, 1_100)]));
    for k in 0..300 {
        let t = -999 * MS + k * 20 * MS;
        items.push(key(t, 0, 7, 1));
        items.push(key(t + 5 * MS, 0, 7, 0));
    }
    items
}

#[test]
fn session_waits_for_audio_tail_after_completion() {
    let (_dir, root) = temp_root();
    let events = Events::default();
    let mut s = tail_session(&root, &events);
    let one = s.play(script(busy_items(), &[])).unwrap();

    assert_eq!((one.end, one.tail_cut), (PlayEnd::Completed, None));
    // Evaluation completes when the watermark passes the last miss
    // deadline, 1.28 s: at the step at 1.281 s (watermark 1 280 999).
    // Recording closes at that step, so the record holds nothing received
    // after it; the press received at 1.281 s is in it, unevaluated.
    assert_eq!(status(&one), (EndStatus::PlayedToEnd, TimeUs(1_280_999)));
    let rec = one.record.as_ref().unwrap();
    assert!(rec.events.iter().all(|e| e.received.0 <= 1_281_000));
    // Lane 7 from -0.999 s to 1.281 s: 115 presses (k = 0..=114, 20 ms
    // apart) and the 114 releases 5 ms after the first 114; plus the four
    // note inputs.
    assert_eq!(rec.events.len(), 4 + 115 + 114);
    // The session waited for the 3 s BGM sound started at chart 1.0 s
    // (session time 2.0 s), which plays until 5.0 s, and for the full
    // play's hold, 5 s past its last note's end at chart 1.1 s, which ends
    // later: at session time 7.1 s.
    assert_eq!(s.now(), TimeUs(7_100 * MS));

    // Retry during the next play's tail: it still restarts.
    let two = s
        .play(script(busy_items(), &[(2_500 * MS, Command::Retry)]))
        .unwrap();
    assert_eq!(two.tail_cut, Some(AbortCause::Retry));
    assert_eq!(status(&two).0, EndStatus::PlayedToEnd);
    let three = s
        .play(script(Vec::new(), &[(-900 * MS, Command::Quit)]))
        .unwrap();
    assert_eq!(three.attempt, 3);
    assert!(
        events
            .0
            .borrow()
            .contains(&SessionEvent::Retry { attempt: 2 })
    );
}

#[test]
fn retry_in_ready() {
    let (_dir, root) = temp_root();
    let chart = taps(&NOTES);
    let events = Events::default();
    let mut s = session(&root, &chart, &events);
    // At the first step nothing was finalized yet: no record.
    let one = s
        .play(script(vec![connect(0)], &[(-999 * MS, Command::Retry)]))
        .unwrap();
    // Later in READY it ends midway with nothing judged.
    let two = s
        .play(script(Vec::new(), &[(-500 * MS, Command::Retry)]))
        .unwrap();

    assert_eq!(one.end, PlayEnd::Aborted(AbortCause::Retry));
    assert_eq!((one.record.as_ref(), one.saved.as_ref()), (None, None));
    assert_eq!(status(&two), (EndStatus::EndedMidway, TimeUs(-501_001)));
    assert!(judgments(&two.live).is_empty());
    assert_eq!(number(&two), 1);
}

#[test]
fn retry_in_the_step_of_song_end_ends_midway() {
    let (_dir, root) = temp_root();
    let chart = taps(&[(1, 1_000), (1, 1_100)]);
    let events = Events::default();
    let mut s = session(&root, &chart, &events);
    let mut items = vec![connect(0)];
    items.extend(presses(&[(1, 1_000), (1, 1_100)]));
    // The song would end at the step at 1.281 s; the retry comes first.
    let one = s
        .play(script(items, &[(1_281 * MS, Command::Retry)]))
        .unwrap();

    assert_eq!(one.end, PlayEnd::Aborted(AbortCause::Retry));
    assert_eq!(status(&one), (EndStatus::EndedMidway, TimeUs(1_279_999)));
    assert_eq!(count_judged(&one.live, Judgment::Perfect), 2);
}

#[test]
fn unwritable_records_still_complete_and_report() {
    let (_dir, root) = temp_root();
    // `records` is a file, so no directory can be made under it.
    fs::create_dir_all(root.path()).unwrap();
    fs::write(root.records(), b"not a directory").unwrap();
    let chart = taps(&[(1, 1_000)]);
    let events = Events::default();
    let mut s = session(&root, &chart, &events);
    let mut items = vec![connect(0)];
    items.extend(presses(&[(1, 1_000)]));
    let one = s.play(script(items, &[])).unwrap();

    assert_eq!(one.end, PlayEnd::Completed);
    assert!(matches!(one.saved, Some(Err(SaveError::Io { .. }))));
    assert!(one.result.as_ref().unwrap().matches_live);
}

/// A policy that ends the play when a survival gauge fails.
struct Strict;

impl SessionPolicy for Strict {
    fn id(&self) -> &str {
        "strict"
    }
    fn initial_gauge(&self, _rules: &[rules::GaugeRule]) -> GaugeIndex {
        GaugeIndex(1)
    }
    fn displayed_gauge(
        &self,
        rules: &[rules::GaugeRule],
        _gauges: &[eval::GaugeState],
    ) -> GaugeIndex {
        self.initial_gauge(rules)
    }
    fn on_survival_failure(&self) -> FailureAction {
        FailureAction::Close
    }
}

#[test]
fn policy_decides_what_a_survival_failure_does() {
    // Sixteen unpressed notes 100 ms apart. The survival gauge loses 9 % per
    // miss, halved below 30 %: 100, 91, ... 37, 28 after eight misses, then
    // 23.5, 19, 14.5, 10, 5.5, 1 and 0 at the fifteenth, at 2.58 s.
    let notes: Vec<(u8, i64)> = (0..16).map(|i| (1, 1_000 + i * 100)).collect();
    let chart = taps(&notes);
    let (_dir, root) = temp_root();
    let events = Events::default();
    let strict = Parts {
        policy: Box::new(Strict),
        ..parts(&root, &chart, &events)
    };
    let mut s = session_with(&root, strict);
    let one = s.play(script(vec![connect(0)], &[])).unwrap();
    assert_eq!(one.end, PlayEnd::Aborted(AbortCause::GaugeFailed));
    assert_eq!(count_judged(&one.live, Judgment::Poor), 15);
    assert_eq!(one.displayed_gauge, GaugeIndex(1));
    assert_eq!(one.record.as_ref().unwrap().session_policy, "strict");

    // The default policy keeps playing to the end.
    let (_dir2, root2) = temp_root();
    let mut s = session(&root2, &chart, &events);
    let two = s.play(script(vec![connect(0)], &[])).unwrap();
    assert_eq!(two.end, PlayEnd::Completed);
    assert_eq!(count_judged(&two.live, Judgment::Poor), 16);
}

#[test]
fn a_failure_in_the_completing_advance_leaves_the_play_complete() {
    // Fifteen unpressed notes: the fifteenth miss, at 2.58 s, fails the
    // survival gauge and is the chart's last deadline, so SongEnd comes in
    // the same advance. Completion wins over the policy's end.
    let notes: Vec<(u8, i64)> = (0..15).map(|i| (1, 1_000 + i * 100)).collect();
    let chart = taps(&notes);
    let (_dir, root) = temp_root();
    let strict = Parts {
        policy: Box::new(Strict),
        ..parts(&root, &chart, &Events::default())
    };
    let mut s = session_with(&root, strict);
    let one = s.play(script(vec![connect(0)], &[])).unwrap();
    assert_eq!(one.end, PlayEnd::Completed);
    assert_eq!(status(&one), (EndStatus::PlayedToEnd, TimeUs(2_580_999)));
    assert_eq!(count_judged(&one.live, Judgment::Poor), 15);
    let survival = &one
        .result
        .as_ref()
        .unwrap()
        .evaluation
        .as_ref()
        .unwrap()
        .gauges[1];
    assert_eq!(survival.failed_at, Some(TimeUs(2_580_000)));
}

#[test]
fn default_policy_shows_the_chosen_gauge_or_the_first() {
    let preset = rules::tapestry();
    let gauges = vec![
        eval::GaugeState {
            value: rules::GaugeValue(1),
            reference: rules::GaugeValue(2),
            failed_at: None,
        };
        2
    ];
    for on_failure in [FailureAction::Close, FailureAction::PlayToEnd] {
        let shown = |displayed| DefaultPolicy {
            displayed,
            on_failure,
            floor: GaugeShiftFloor::Normal,
        };
        assert_eq!(shown(1).initial_gauge(&preset.gauges), GaugeIndex(1));
        assert_eq!(
            shown(1).displayed_gauge(&preset.gauges, &gauges),
            GaugeIndex(1)
        );
        assert_eq!(shown(2).initial_gauge(&preset.gauges), GaugeIndex(0));
        assert_eq!(
            shown(2).displayed_gauge(&preset.gauges, &gauges),
            GaugeIndex(0)
        );
    }
}

fn shifting(displayed: usize, floor: GaugeShiftFloor) -> DefaultPolicy {
    DefaultPolicy {
        displayed,
        on_failure: FailureAction::AutoShift,
        floor,
    }
}

/// Each gauge at `percent` %, failed where it is 0.
fn at(percent: &[i64]) -> Vec<eval::GaugeState> {
    percent
        .iter()
        .map(|&p| eval::GaugeState {
            value: rules::GaugeValue(p * rules::GaugeValue::PERCENT),
            reference: rules::GaugeValue(p * rules::GaugeValue::PERCENT),
            failed_at: (p == 0).then_some(TimeUs(1)),
        })
        .collect()
}

/// beatoraja-style lists ASSIST EASY (clear 60 %), EASY and NORMAL (80 %),
/// HARD, EX HARD and HAZARD: auto-shift shows the highest qualifying gauge
/// from the floor to the selected one, else the floor.
#[test]
fn auto_shift_steps_down_to_the_highest_qualifying_gauge_above_the_floor() {
    use GaugeShiftFloor::{AssistEasy, Easy, Normal};
    let rules = rules::beatoraja_style().gauges;
    let shown = |displayed, floor, percent: &[i64]| {
        shifting(displayed, floor)
            .displayed_gauge(&rules, &at(percent))
            .0
    };
    // Every gauge alive: the selected one.
    for selected in 0..6 {
        assert_eq!(shown(selected, Normal, &[100; 6]), selected);
    }
    // HARD fails to NORMAL, cleared or not: the floor.
    assert_eq!(shown(3, Normal, &[90, 90, 90, 0, 0, 0]), 2);
    assert_eq!(shown(3, Normal, &[50, 50, 50, 0, 0, 0]), 2);
    // EX HARD to HARD, then to the floor of each kind.
    assert_eq!(shown(4, Normal, &[90, 90, 90, 40, 0, 0]), 3);
    assert_eq!(shown(4, Normal, &[90, 90, 90, 0, 0, 0]), 2);
    assert_eq!(shown(4, Easy, &[50, 50, 50, 0, 0, 0]), 1);
    assert_eq!(shown(4, AssistEasy, &[50, 50, 50, 0, 0, 0]), 0);
    // Above the floor, a cleared end-threshold gauge is shown.
    assert_eq!(shown(4, AssistEasy, &[70, 70, 50, 0, 0, 0]), 0);
    assert_eq!(shown(4, AssistEasy, &[90, 85, 50, 0, 0, 0]), 1);
    assert_eq!(shown(4, AssistEasy, &[90, 85, 85, 0, 0, 0]), 2);
    // HAZARD to EX HARD to HARD to the floor.
    assert_eq!(shown(5, Normal, &[90, 90, 90, 40, 30, 0]), 4);
    assert_eq!(shown(5, Normal, &[90, 90, 90, 40, 0, 0]), 3);
    assert_eq!(shown(5, Normal, &[10, 10, 10, 0, 0, 0]), 2);
}

#[test]
fn auto_shift_climbs_back_from_the_floor() {
    let rules = rules::beatoraja_style().gauges;
    let policy = shifting(3, GaugeShiftFloor::AssistEasy);
    let mut path = Vec::new();
    for percent in [
        [50, 50, 50, 0, 0, 0],
        [70, 70, 70, 0, 0, 0],
        [85, 85, 70, 0, 0, 0],
        [90, 90, 85, 0, 0, 0],
        [70, 75, 75, 0, 0, 0],
    ] {
        path.push(policy.displayed_gauge(&rules, &at(&percent)).0);
    }
    assert_eq!(path, [0, 0, 1, 2, 0]);
}

/// A selected end-threshold gauge at or below the floor is its own floor
/// and never moves, up or down.
#[test]
fn auto_shift_keeps_a_selected_gauge_below_the_floor() {
    let rules = rules::beatoraja_style().gauges;
    for (selected, floor) in [
        (1, GaugeShiftFloor::Normal),
        (0, GaugeShiftFloor::Easy),
        (1, GaugeShiftFloor::Easy),
        (2, GaugeShiftFloor::Normal),
    ] {
        for percent in [[100; 6], [10, 10, 10, 0, 0, 0], [0; 6]] {
            assert_eq!(
                shifting(selected, floor)
                    .displayed_gauge(&rules, &at(&percent))
                    .0,
                selected,
                "{selected} {floor:?} {percent:?}"
            );
        }
    }
}

/// The tapestry preset (`normal`, `survival`): every floor is `normal`.
#[test]
fn auto_shift_on_the_tapestry_preset_falls_to_normal() {
    let rules = rules::tapestry().gauges;
    for floor in GaugeShiftFloor::ALL {
        let policy = shifting(1, floor);
        assert_eq!(policy.initial_gauge(&rules), GaugeIndex(1));
        assert_eq!(
            policy.displayed_gauge(&rules, &at(&[50, 40])),
            GaugeIndex(1)
        );
        assert_eq!(policy.displayed_gauge(&rules, &at(&[50, 0])), GaugeIndex(0));
        assert_eq!(policy.displayed_gauge(&rules, &at(&[90, 0])), GaugeIndex(0));
    }
}

/// A preset of survival gauges only has no floor rank: the floor is its
/// first gauge.
#[test]
fn auto_shift_on_survival_gauges_only_falls_to_the_first() {
    let all = rules::beatoraja_style().gauges;
    let rules = all.get(3..).unwrap().to_vec();
    let policy = shifting(2, GaugeShiftFloor::Normal);
    assert_eq!(
        policy.displayed_gauge(&rules, &at(&[50, 40, 30])),
        GaugeIndex(2)
    );
    assert_eq!(
        policy.displayed_gauge(&rules, &at(&[50, 40, 0])),
        GaugeIndex(1)
    );
    assert_eq!(
        policy.displayed_gauge(&rules, &at(&[0, 0, 0])),
        GaugeIndex(0)
    );
    assert_eq!(policy.displayed_gauge(&rules, &[]), GaugeIndex(0));
    assert_eq!(policy.displayed_gauge(&[], &[]), GaugeIndex(0));
}

/// Each policy's id is what a record names it by.
#[test]
fn each_failure_action_has_its_policy_id() {
    for (on_failure, id) in [
        (FailureAction::Close, "close-on-failure"),
        (FailureAction::PlayToEnd, "play-to-end"),
        (FailureAction::AutoShift, "auto-shift"),
    ] {
        let policy = DefaultPolicy {
            displayed: 0,
            on_failure,
            floor: GaugeShiftFloor::Normal,
        };
        assert_eq!(policy.id(), id);
        assert_eq!(policy.on_survival_failure(), on_failure);
    }
}

#[test]
fn load_refuses_what_it_cannot_use() {
    let (_dir, root) = temp_root();
    let chart = taps(&[(1, 1_000)]);
    let events = Events::default();
    let load = |path: &Path| {
        let settings = tapestry_settings(&root);
        Loaded::load(
            root.clone(),
            settings,
            path,
            config(),
            parts(&root, &chart, &events),
        )
    };
    let other = root.path().join("play.txt");
    assert_eq!(
        load(&other).err(),
        Some(SessionError::UnsupportedChart(other.clone()))
    );
    let missing = root.path().join("missing.chart");
    assert!(matches!(
        load(&missing),
        Err(SessionError::Io {
            kind: std::io::ErrorKind::NotFound,
            ..
        })
    ));
    // A user preset file that does not load, or a larger file than any
    // preset, read no further than one byte past the limit.
    let path = write_user_preset(&root, "mine", &rules::tapestry());
    fs::write(&path, "id = 3").unwrap();
    let refused = |cause: PresetFileCause| {
        Err(SessionError::Preset(ShelfError::Preset(PresetFileError {
            path: path.clone(),
            cause,
        })))
    };
    let e = load_named(&root, "mine").map(|_| ());
    assert!(
        matches!(
            &e,
            Err(SessionError::Preset(ShelfError::Preset(PresetFileError {
                cause: PresetFileCause::Preset(PresetError::Parse(_)),
                ..
            })))
        ),
        "{e:?}"
    );
    let text = preset_to_toml(&rules::tapestry());
    let limit = rules_toml::MAX_PRESET_FILE_BYTES;
    fs::write(&path, format!("{text}#{}", "x".repeat(limit - text.len()))).unwrap();
    assert_eq!(
        load_named(&root, "mine").map(|_| ()),
        refused(PresetFileCause::TooLarge)
    );
    fs::write(&path, [0xff_u8, b'\n']).unwrap();
    assert_eq!(
        load_named(&root, "mine").map(|_| ()),
        refused(PresetFileCause::NotUtf8)
    );
    // A folder where the presets folder should be: a chosen user preset
    // is refused, a built-in still loads.
    fs::remove_dir_all(root.presets()).unwrap();
    fs::write(root.presets(), "not a folder").unwrap();
    assert!(matches!(
        load_named(&root, "mine"),
        Err(SessionError::Preset(ShelfError::Io { .. }))
    ));
    assert!(load_named(&root, "beatoraja-style").is_ok());
}

#[test]
fn bad_key_config_refuses_to_play_and_closes_recording() {
    let (_dir, root) = temp_root();
    let chart = taps(&[(1, 1_000)]);
    let mut settings = tapestry_settings(&root);
    // Lanes 1 and 2 on one key: loading the file refuses it, and a
    // session given it all the same refuses to play.
    settings.device.keyboard.lanes[2].control = settings.device.keyboard.lanes[1].control;
    settings.save(&root).unwrap();
    assert!(matches!(
        Settings::load(&root),
        Err(game::SettingsError::InvalidDevice(
            game::DeviceSettingsError::KeyboardKeys(game::KeyError::Overlap { .. })
        ))
    ));
    let events = Events::default();
    let parts = Parts {
        ingest: Box::new(Built(chart.clone())),
        events: Box::new(events.clone()),
        ..Parts::standard(&root, &settings.player)
    };
    let loaded = Loaded::load(root.clone(), settings, &chart_file(&root), config(), parts).unwrap();
    let audio = steady_audio(loaded.chart(), common::bank(loaded.chart()));
    let mut s = loaded.start(audio, SourceSet::new(common::sources()).unwrap());
    let err = s.play(script(vec![connect(0)], &[])).unwrap_err();
    assert!(matches!(
        err,
        game::SessionPlayError::Logic(game::LogicError::Eval(
            eval::EvalError::DuplicateBinding { .. }
        ))
    ));
}

#[test]
fn passthrough_transform_is_recorded() {
    let (_dir, root) = temp_root();
    let path = common::write_bms(&root.path().join("charts"));
    let bytes = fs::read(&path).unwrap();
    let settings = tapestry_settings(&root);
    let parts = Parts::standard(&root, &settings.player);
    let loaded = Loaded::load(root.clone(), settings, &path, config(), parts).unwrap();
    // The chart is the loader's, unchanged.
    let direct = bms_parser::load_bms(
        &bytes,
        path.parent().unwrap(),
        &bms_parser::LoadOptions {
            seed: 7,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(*loaded.chart(), direct.chart);
    assert_eq!(common::judgeable(loaded.chart()), 8);
    let chart = loaded.chart().clone();
    let audio = steady_audio(&chart, common::bank(&chart));
    let mut s = loaded.start(audio, SourceSet::new(common::sources()).unwrap());
    let profile = DeviceSettings::default().profile(&[DeviceKind::Keyboard], &[]);
    let events = input::autoplay(&chart, &profile.sources[0]).unwrap();
    let input = ScriptedInput::from_log(&Default::default(), &events, &[DeviceKind::Keyboard]);
    let one = s
        .play(PlayScript {
            input,
            commands: Vec::new(),
        })
        .unwrap();

    assert_eq!(count_judged(&one.live, Judgment::Perfect), 8);
    let saved = &one.saved.as_ref().unwrap().as_ref().unwrap().path;
    let rec = replay::decode(&fs::read(saved).unwrap(), &DecodeLimits::STANDARD).unwrap();
    assert_eq!(
        rec.chart.transform,
        replay::TransformRecord {
            id: "passthrough".to_owned(),
            version: 1
        }
    );
    assert_eq!(rec.session_policy, "close-on-failure");
    assert_eq!(rec.chart.random_seed, 7);
    let sha: [u8; 32] = sha2::Sha256::digest(&bytes).into();
    assert_eq!(rec.chart.identity.sha256, sha);
}

/// A steady simulated device whose writes fail from the wake at `fail_from`
/// on.
struct Failing {
    inner: SimDevice,
    last: TimeUs,
    fail_from: TimeUs,
}

impl audio::AudioOutput for Failing {
    fn rate(&self) -> u32 {
        self.inner.rate()
    }
    fn period(&self) -> u32 {
        self.inner.period()
    }
    fn wait(&mut self) -> audio::Wake {
        let w = self.inner.wait();
        self.last = w.at;
        w
    }
    fn write(&mut self, f: impl FnOnce(&mut [f32])) -> Result<(), audio::OutputError> {
        if self.last >= self.fail_from {
            return Err(audio::OutputError::DeviceLost);
        }
        self.inner.write(f)
    }
}

impl game::Wakes for Failing {
    fn next_wake(&self) -> TimeUs {
        self.inner.next_wake()
    }
}

/// A session over `chart` and `bank` whose output fails from `fail_from`
/// (session time), stepping `step`.
fn failing_session(
    root: &DataRoot,
    chart: &Chart,
    bank: Arc<SoundBank>,
    fail_from: i64,
    step: i64,
) -> Session<Failing> {
    let settings = tapestry_settings(root);
    let config = SessionConfig {
        step: TimeUs(step),
        ..config()
    };
    let parts = parts(root, chart, &Events::default());
    let loaded = Loaded::load(root.clone(), settings, &chart_file(root), config, parts).unwrap();
    let engine = AudioEngine::new(bank, &chart.bgm, RATE, PERIOD, MAX_VOICES, 0).unwrap();
    let out = Failing {
        inner: SimDevice::new(SimConfig::steady(RATE, PERIOD, TimeUs(0))),
        last: TimeUs(i64::MIN),
        fail_from: TimeUs(fail_from),
    };
    loaded.start(
        RunnerAudio::new(engine, out),
        SourceSet::new(common::sources()).unwrap(),
    )
}

#[test]
fn audio_failure_ends_the_play_where_it_is_seen() {
    let chart = taps(&NOTES);
    let bank = common::bank(&chart);
    // Steps of 3 ms and wakes every 10 ms; play 1's chart time 0 is at
    // session time 1 s. The wake at 1.51 s falls between the steps at
    // 1.509 and 1.512 s, so the step at 1.512 s runs it before advancing:
    // the play ends at the watermark of the step at 1.509 s,
    // 1 509 000 − 1 000 000 − 1.
    let (_dir, root) = temp_root();
    let mut s = failing_session(&root, &chart, bank.clone(), 1_510 * MS, 3 * MS);
    let one = s.play(script(vec![connect(0)], &[])).unwrap();
    assert_eq!(one.end, PlayEnd::Aborted(AbortCause::OutputFailed));
    assert_eq!(one.output_error, Some(audio::OutputError::DeviceLost));
    assert_eq!(status(&one), (EndStatus::EndedMidway, TimeUs(508_999)));
    assert_eq!(s.now(), TimeUs(1_512 * MS));

    // The wake at 1.5 s falls on a step: it runs after that step advanced,
    // and the play ends in that same step.
    let (_dir, root) = temp_root();
    let mut s = failing_session(&root, &chart, bank, 1_500 * MS, 3 * MS);
    let two = s.play(script(vec![connect(0)], &[])).unwrap();
    assert_eq!(two.end, PlayEnd::Aborted(AbortCause::OutputFailed));
    assert_eq!(status(&two), (EndStatus::EndedMidway, TimeUs(499_999)));
    assert_eq!(s.now(), TimeUs(1_500 * MS));
}

#[test]
fn a_play_aborted_while_a_long_note_is_held_reevaluates_to_live() {
    // The output fails at session 1.5 s, stepping 1 ms: the play ends at
    // watermark 499 999. A long note on key 1 from 300 ms is pressed on
    // time and released at 700 ms, after the abort. Ending at 500 000, it
    // is still held at the watermark (its end − 1): not judged or counted.
    // Ending at 499 999, its end deadline judges it PERFECT at the
    // watermark. A tap at 2 s keeps the play going. The re-evaluation of
    // the record matches live either way.
    for (end, judged) in [(500_000, 0), (499_999, 1)] {
        let chart = ChartBuilder::new(150_000)
            .long(lane(1), TimeUs(300 * MS), TimeUs(end))
            .tap(lane(2), TimeUs(2_000 * MS))
            .build()
            .unwrap();
        let bank = common::bank(&chart);
        let (_dir, root) = temp_root();
        let mut s = failing_session(&root, &chart, bank, 1_500 * MS, MS);
        let items = vec![connect(0), key(300 * MS, 0, 1, 1), key(700 * MS, 0, 1, 0)];
        let one = s.play(script(items, &[])).unwrap();
        assert_eq!(one.end, PlayEnd::Aborted(AbortCause::OutputFailed));
        assert_eq!(status(&one), (EndStatus::EndedMidway, TimeUs(499_999)));
        let count =
            |f: fn(&eval::JudgeEventKind) -> bool| one.live.iter().filter(|e| f(&e.kind)).count();
        assert_eq!(
            count(|k| matches!(k, eval::JudgeEventKind::LnHeld { .. })),
            1
        );
        assert_eq!(
            count(|k| matches!(k, eval::JudgeEventKind::Judged { .. })),
            judged,
            "end {end}"
        );
        let summary = one.result.as_ref().unwrap();
        assert!(summary.matches_live, "end {end}");
        let evaluation = summary.evaluation.as_ref().unwrap();
        assert_eq!(
            evaluation.tally.counts.perfect,
            u32::try_from(judged).unwrap()
        );
        assert_eq!(evaluation.tally, one.tally);
    }
}

#[test]
fn audio_failure_in_the_tail_keeps_the_play_complete() {
    let (chart, bank) = tail_chart();
    let (_dir, root) = temp_root();
    // The BGM plays until 5.0 s; the device fails at 3.0 s.
    let mut s = failing_session(&root, &chart, bank, 3_000 * MS, MS);
    let mut items = vec![connect(0)];
    items.extend(presses(&[(1, 1_000), (1, 1_100)]));
    let one = s.play(script(items, &[])).unwrap();
    assert_eq!(one.end, PlayEnd::Completed);
    assert_eq!(status(&one).0, EndStatus::PlayedToEnd);
    assert_eq!(one.output_error, Some(audio::OutputError::DeviceLost));
    assert_eq!(s.now(), TimeUs(3_000 * MS));
}

#[test]
fn reevaluation_refuses_a_record_of_another_preset() {
    let (_dir, root) = temp_root();
    let chart = taps(&[(1, 1_000)]);
    let mut s = session(&root, &chart, &Events::default());
    let mut items = vec![connect(0)];
    items.extend(presses(&[(1, 1_000)]));
    let one = s.play(script(items, &[])).unwrap();
    let other = wide_perfect();
    let summary = game::ResultExtension::on_play_end(
        &mut ReEvaluate,
        &game::ResultContext {
            record: one.record.as_ref().unwrap(),
            chart: &chart,
            preset: &other,
            live: &one.live,
            tally: &one.tally,
        },
    );
    assert_eq!(
        summary.evaluation,
        Err(game::ReEvaluationError::PresetMismatch)
    );
    assert!(!summary.matches_live);
    assert_eq!(summary.recommended_offset, None);
}

#[test]
fn reevaluation_refuses_a_record_of_another_evaluator_version() {
    let (_dir, root) = temp_root();
    let chart = taps(&[(1, 1_000)]);
    let mut s = session(&root, &chart, &Events::default());
    let mut items = vec![connect(0)];
    items.extend(presses(&[(1, 1_000)]));
    let one = s.play(script(items, &[])).unwrap();
    let preset = rules::tapestry();
    let record = one.record.as_ref().unwrap();
    // The session records the version the preset runs on, and its preset.
    assert_eq!(record.versions.evaluator, 5);
    assert_eq!(record.preset.sha256, replay::preset_hash(&preset));
    let reevaluate = |record: &replay::PlayRecord| {
        game::ResultExtension::on_play_end(
            &mut ReEvaluate,
            &game::ResultContext {
                record,
                chart: &chart,
                preset: &preset,
                live: &one.live,
                tally: &one.tally,
            },
        )
    };
    assert!(reevaluate(record).matches_live);
    // The same record under another evaluator version, its preset hash
    // still matching: refused before the hash is compared.
    for version in [4, 6] {
        let mut other = record.clone();
        other.versions.evaluator = version;
        let summary = reevaluate(&other);
        assert_eq!(
            summary.evaluation,
            Err(game::ReEvaluationError::UnsupportedEvaluator(version))
        );
        assert!(!summary.matches_live);
        // With its preset hash not matching either, the version is still
        // what is reported: it is checked first.
        other.preset.sha256[0] ^= 1;
        assert_eq!(
            reevaluate(&other).evaluation,
            Err(game::ReEvaluationError::UnsupportedEvaluator(version))
        );
    }
    // A supported version with a hash that does not match is the preset
    // mismatch.
    let mut other = record.clone();
    other.preset.sha256[0] ^= 1;
    assert_eq!(
        reevaluate(&other).evaluation,
        Err(game::ReEvaluationError::PresetMismatch)
    );
}

/// Accepts any `.chart` file up to `max` bytes and records how many bytes
/// it was handed.
struct Capped {
    chart: Chart,
    max: usize,
    seen: std::sync::Arc<std::sync::Mutex<Option<usize>>>,
}

impl ChartIngest for Capped {
    fn max_bytes(&self) -> usize {
        self.max
    }

    fn accepts(&self, path: &Path) -> bool {
        path.extension().is_some_and(|e| e == "chart")
    }

    fn ingest(
        &self,
        bytes: &[u8],
        _dir: &Path,
        _seed: u64,
        _speed: bms_model::Speed,
    ) -> Result<Ingested, IngestError> {
        *self.seen.lock().unwrap() = Some(bytes.len());
        Ok(Ingested {
            labels: game::ChartLabels::default(),
            profile: bms_model::ChartProfile::of(&self.chart, &[]),
            chart: self.chart.clone(),
            warnings: Vec::new(),
            seeded: false,
        })
    }
}

#[test]
fn chart_is_read_one_byte_past_the_adapter_limit_at_most() {
    let (_dir, root) = temp_root();
    let chart = taps(&[(1, 1_000)]);
    let path = chart_file(&root);
    fs::write(&path, vec![b'x'; 1_000]).unwrap();
    for (max, expected) in [(10, 11), (999, 1_000), (1_000, 1_000)] {
        let seen = std::sync::Arc::new(std::sync::Mutex::new(None));
        let parts = Parts {
            ingest: Box::new(Capped {
                chart: chart.clone(),
                max,
                seen: std::sync::Arc::clone(&seen),
            }),
            ..parts(&root, &chart, &Events::default())
        };
        let settings = tapestry_settings(&root);
        Loaded::load(root.clone(), settings, &path, config(), parts).unwrap();
        assert_eq!(*seen.lock().unwrap(), Some(expected), "limit {max}");
    }
    // The BMS adapter refuses the cut file as too large.
    let big = root.path().join("big.bms");
    let limit = game::BmsIngest.max_bytes();
    fs::write(&big, vec![b'*'; limit + 5]).unwrap();
    let settings = tapestry_settings(&root);
    let parts = Parts::standard(&root, &settings.player);
    assert_eq!(
        Loaded::load(root.clone(), settings, &big, config(), parts).err(),
        Some(SessionError::Ingest(IngestError::Load(
            bms_parser::LoadError::FileTooLarge { bytes: limit + 1 }
        )))
    );
}

#[test]
fn every_listed_chart_extension_loads_as_the_same_chart() {
    let (_dir, root) = temp_root();
    let load = |name: &str| {
        let path = root.path().join(name);
        fs::write(&path, "#BPM 120\n#WAV01 kick.wav\n#00111:01\n").unwrap();
        let settings = tapestry_settings(&root);
        let parts = Parts::standard(&root, &settings.player);
        Loaded::load(root.clone(), settings, &path, config(), parts)
            .unwrap()
            .chart_at(bms_model::Speed::NORMAL)
            .unwrap()
    };
    let bms = load("a.bms");
    for name in ["a.bme", "a.bml", "a.BML"] {
        assert_eq!(load(name).identity, bms.identity, "{name}");
    }
}

#[test]
fn a_step_that_does_not_move_the_clock_is_refused() {
    let (_dir, root) = temp_root();
    let chart = taps(&[(1, 1_000)]);
    for step in [0, -1] {
        let config = SessionConfig {
            step: TimeUs(step),
            ..config()
        };
        let settings = tapestry_settings(&root);
        let parts = parts(&root, &chart, &Events::default());
        assert_eq!(
            Loaded::load(root.clone(), settings, &chart_file(&root), config, parts).err(),
            Some(SessionError::InvalidStep(TimeUs(step)))
        );
    }
}

#[test]
fn audio_failure_at_the_completing_step_keeps_the_play_complete() {
    // The last miss deadline is 0.999 + 0.18 s: evaluation completes at the
    // step at 1.18 s of play time, session time 2.18 s, where a wake falls.
    let chart = taps(&[(1, 999)]);
    let (_dir, root) = temp_root();
    let mut s = failing_session(&root, &chart, common::bank(&chart), 2_180 * MS, MS);
    let one = s.play(script(vec![connect(0)], &[])).unwrap();
    assert_eq!(one.end, PlayEnd::Completed);
    assert_eq!(status(&one), (EndStatus::PlayedToEnd, TimeUs(1_179_999)));
    assert_eq!(one.tail_cut, Some(AbortCause::OutputFailed));
    assert_eq!(one.output_error, Some(audio::OutputError::DeviceLost));
    assert!(
        one.result
            .as_ref()
            .unwrap()
            .evaluation
            .as_ref()
            .unwrap()
            .completed
    );
    assert_eq!(s.now(), TimeUs(2_180 * MS));
}

#[test]
fn focus_loss_and_device_removal_cut_the_tail() {
    let gone = Action::Disconnect(DeviceId(0));
    let back = Action::Connect(DeviceId(0), DeviceKind::Keyboard);
    for (actions, cause) in [
        (vec![Action::FocusLoss], AbortCause::FocusLoss),
        (vec![gone], AbortCause::LastSourceRemoved),
        // Removed and back in one poll: still a removal.
        (vec![gone, back], AbortCause::LastSourceRemoved),
    ] {
        let (_dir, root) = temp_root();
        let mut s = tail_session(&root, &Events::default());
        let mut items = busy_items();
        // At 2.0 s of play time, inside the BGM tail (it plays to 4.0 s).
        items.extend(actions.into_iter().map(|a| item(2_000 * MS, a)));
        let one = s.play(script(items, &[])).unwrap();
        assert_eq!(one.end, PlayEnd::Completed);
        assert_eq!(one.tail_cut, Some(cause));
        assert_eq!(status(&one), (EndStatus::PlayedToEnd, TimeUs(1_280_999)));
        // Play time 2.0 s is session time 3.0 s, and the audio stops there.
        assert_eq!(s.now(), TimeUs(3_000 * MS));
        assert_eq!(s.audio().engine().mixer().sounding(), 0);
    }
}

/// The quit key in the tail skips it to the result: the engine's voices
/// stop in that step, and the play stays complete.
#[test]
fn quit_in_the_tail_skips_it_and_stops_the_audio() {
    let (_dir, root) = temp_root();
    let mut s = tail_session(&root, &Events::default());
    // At 2.0 s of play time, inside the BGM tail (it plays to 4.0 s).
    let one = s
        .play(script(busy_items(), &[(2_000 * MS, Command::Quit)]))
        .unwrap();
    assert_eq!((one.end, one.tail_cut), (PlayEnd::Completed, None));
    assert!(one.tail_skipped);
    assert_eq!(status(&one), (EndStatus::PlayedToEnd, TimeUs(1_280_999)));
    // Play time 2.0 s is session time 3.0 s, and the audio stops there.
    assert_eq!(s.now(), TimeUs(3_000 * MS));
    assert_eq!(s.audio().engine().mixer().sounding(), 0);
}

#[test]
fn a_reconnect_during_play_does_not_hide_a_removal_in_the_tail() {
    let (_dir, root) = temp_root();
    let mut s = tail_session(&root, &Events::default());
    let mut items = busy_items();
    items.push(connect(1));
    // Keyboard 0 is removed and connected again during play: from then on
    // it is a new connection, not the one that took part.
    items.push(item(500 * MS, Action::Disconnect(DeviceId(0))));
    items.push(item(
        500 * MS,
        Action::Connect(DeviceId(0), DeviceKind::Keyboard),
    ));
    // Keyboard 1, the last participant still connected, goes in the tail.
    items.push(item(2_000 * MS, Action::Disconnect(DeviceId(1))));
    let one = s.play(script(items, &[])).unwrap();
    assert_eq!(one.end, PlayEnd::Completed);
    assert_eq!(one.tail_cut, Some(AbortCause::LastSourceRemoved));
    // Play time 2.0 s is session time 3.0 s, and the audio stops there.
    assert_eq!(s.now(), TimeUs(3_000 * MS));
}

/// Moves every note 500 ms later, its display positions with it, and
/// links its endpoints to new timeline rows at their new times and
/// positions.
struct Later;

impl game::ChartTransform for Later {
    fn id(&self) -> game::TransformId {
        game::TransformId {
            id: "later",
            version: 3,
        }
    }

    fn apply(&self, mut chart: Chart, _seed: u64) -> Chart {
        let later = |t: TimeUs| TimeUs(t.0 + 500 * MS);
        let timeline = &chart.timeline;
        // The old rows stay, for the bar lines; each moved endpoint gets a
        // row of its own after them. All are then numbered in time order,
        // the order they were added in among equals.
        let mut rows: Vec<TimelinePoint> = timeline.points().to_vec();
        let mut row = |at: TimeUs| {
            rows.push(TimelinePoint {
                at,
                pos: chart.scroll.position_at(at),
                tempo: timeline.tempo_at(at),
            });
            rows.len() - 1
        };
        let mut added = Vec::new();
        for note in chart.lanes.iter_mut().flatten() {
            note.time = later(note.time);
            note.pos = chart.scroll.position_at(note.time);
            let head = row(note.time);
            let mut end = head;
            if let NoteKind::Long {
                end: t, end_pos, ..
            } = &mut note.kind
            {
                *t = later(*t);
                *end_pos = chart.scroll.position_at(*t);
                end = row(*t);
            }
            added.push((head, end));
        }
        let mut order: Vec<usize> = (0..rows.len()).collect();
        order.sort_by_key(|&i| (rows[i].at, rows[i].pos));
        let mut id = vec![TimelineId(0); rows.len()];
        for (n, &i) in order.iter().enumerate() {
            id[i] = TimelineId(u32::try_from(n).unwrap());
        }
        for (note, (head, end)) in chart.lanes.iter_mut().flatten().zip(added) {
            note.anchors.head = id[head];
            note.anchors.end = id[end];
        }
        let bar_ids = timeline.bar_ids().iter().map(|b| id[b.index()]).collect();
        let meta = *timeline.meta();
        let points = order.iter().map(|&i| rows[i]).collect();
        chart.timeline = ChartTimeline::new(points, bar_ids, meta.initial, meta.speed).unwrap();
        chart
    }
}

/// Moves every note 500 ms later, display positions included, but leaves
/// its anchors on the rows of its old time: the links go stale.
struct LaterUnlinked;

impl game::ChartTransform for LaterUnlinked {
    fn id(&self) -> game::TransformId {
        game::TransformId {
            id: "later-unlinked",
            version: 1,
        }
    }

    fn apply(&self, mut chart: Chart, _seed: u64) -> Chart {
        for note in chart.lanes.iter_mut().flatten() {
            note.time = TimeUs(note.time.0 + 500 * MS);
            note.pos = chart.scroll.position_at(note.time);
        }
        chart
    }
}

/// Moves the first note of lane 1 past the second's display position but
/// keeps its time: the lane's positions run backwards.
struct Backwards;

impl game::ChartTransform for Backwards {
    fn id(&self) -> game::TransformId {
        game::TransformId {
            id: "backwards",
            version: 1,
        }
    }

    fn apply(&self, mut chart: Chart, _seed: u64) -> Chart {
        let lane = &mut chart.lanes[1];
        lane[0].pos = lane[1].pos;
        lane[0].pos.0 += 1;
        chart
    }
}

#[test]
fn a_transformed_chart_that_breaks_an_invariant_is_refused() {
    let (_dir, root) = temp_root();
    let chart = taps(&[(1, 1_000), (1, 2_000)]);
    let load = |transform: Box<dyn game::ChartTransform>| {
        let parts = Parts {
            transform,
            ..parts(&root, &chart, &Events::default())
        };
        let settings = tapestry_settings(&root);
        Loaded::load(root.clone(), settings, &chart_file(&root), config(), parts).err()
    };
    assert_eq!(
        load(Box::new(Backwards)),
        Some(SessionError::Transform(ModelError::PositionsUnsorted {
            lane: lane(1),
            index: 1
        }))
    );
    // The same chart moved whole, times, positions and rows together,
    // loads; moved without its rows, its links are stale.
    assert_eq!(load(Box::new(Later)), None);
    assert_eq!(
        load(Box::new(LaterUnlinked)),
        Some(SessionError::TransformLinks(Box::new(
            PresentationError::Link {
                endpoint: bms_model::EndpointLocation {
                    lane: lane(1),
                    index: 0,
                    part: bms_model::EndpointPart::Head,
                    timeline_id: TimelineId(1),
                },
            }
        )))
    );
}

#[test]
fn the_transformed_chart_is_played_and_recorded() {
    let (_dir, root) = temp_root();
    let chart = taps(&[(1, 1_000)]);
    let parts = Parts {
        transform: Box::new(Later),
        ..parts(&root, &chart, &Events::default())
    };
    let mut s = session_with(&root, parts);
    let mut items = vec![connect(0)];
    items.extend(presses(&[(1, 1_500)]));
    let one = s.play(script(items, &[])).unwrap();

    assert_eq!(
        judgments(&one.live),
        vec![(1, 0, Judgment::Perfect, Some(0))]
    );
    let rec = one.record.as_ref().unwrap();
    assert_eq!(
        rec.chart.transform,
        replay::TransformRecord {
            id: "later".to_owned(),
            version: 3
        }
    );
    assert!(one.result.as_ref().unwrap().matches_live);
}

#[test]
fn key_sounds_and_bgm_follow_each_play_across_a_retry() {
    let (_dir, root) = temp_root();
    // A sounded tap at 1.0 s, an unsounded one at 2.0 s that keeps play 1
    // going past its retry, and a BGM event at 1.2 s, with a 3 ms input
    // offset and a 5 ms audio offset.
    let mut chart = ChartBuilder::new(150_000)
        .sound("k.wav")
        .tap(lane(1), TimeUs(1_000 * MS))
        .tap(lane(2), TimeUs(2_000 * MS))
        .bgm(TimeUs(1_200 * MS), SoundId(0))
        .build()
        .unwrap();
    chart.lanes[1][0].sound = Some(SoundId(0));
    let mut settings = tapestry_settings(&root);
    settings.device.input_offset_us = 3 * MS;
    settings.device.audio_offset_us = 5 * MS;
    settings.save(&root).unwrap();
    let mut s = session(&root, &chart, &Events::default());
    let press = |items: Vec<ScriptItem>| {
        let mut v = items;
        v.push(key(1_003 * MS, 0, 1, 1));
        v.push(key(1_043 * MS, 0, 1, 0));
        v
    };
    // Play 1's time 0 is session time 1.0 s. The retry at 1.5 s of play
    // time (session 2.5 s) starts play 2, whose time 0 is session 3.5 s.
    let one = s
        .play(script(
            press(vec![connect(0)]),
            &[(1_500 * MS, Command::Retry)],
        ))
        .unwrap();
    let mut first = Vec::new();
    s.drain_scheduled(|x| first.push(*x));
    let two = s.play(script(press(Vec::new()), &[])).unwrap();
    let mut second = Vec::new();
    s.drain_scheduled(|x| second.push(*x));

    for (report, scheduled, origin) in [(&one, &first, 1_000 * MS), (&two, &second, 3_500 * MS)] {
        assert_eq!(
            judgments(&report.live)[0],
            (1, 0, Judgment::Perfect, Some(0))
        );
        let keys: Vec<_> = scheduled
            .iter()
            .filter_map(|x| match x.kind {
                audio::ScheduledKind::Key { origin } => Some((origin, x.at.unwrap())),
                audio::ScheduledKind::Bgm { .. } => None,
            })
            .collect();
        // The press, received 1.003 s into the play, on the session clock;
        // its sound starts two to three 10 ms periods later.
        assert_eq!(keys.len(), 1);
        let (key_origin, key_at) = keys[0];
        assert_eq!(key_origin, TimeUs(origin + 1_003 * MS));
        let delay = key_at.0 - key_origin.0;
        assert!(
            (20 * MS..=30 * MS).contains(&delay),
            "key sound {delay} us late"
        );
        // The BGM at 1.2 s, 5 ms early for the output latency, within a
        // frame (1/48 000 s).
        let bgm: Vec<_> = scheduled
            .iter()
            .filter(|x| matches!(x.kind, audio::ScheduledKind::Bgm { .. }))
            .map(|x| x.at.unwrap().0)
            .collect();
        assert_eq!(bgm.len(), 1);
        let expected = origin + 1_195 * MS;
        assert!(
            (bgm[0] - expected).abs() <= 21,
            "BGM at {} not {expected}",
            bgm[0]
        );
    }
}

#[test]
fn plan_sizes_axes_at_1khz_and_buttons_per_source() {
    let (_dir, root) = temp_root();
    // The final deadline is 1180 ms; with the 1 s lead-in the window is
    // 2.18 s, 3 whole seconds.
    let chart = taps(&[(1, 1_000)]);
    let mut settings = tapestry_settings(&root);
    settings.device.controller.lanes = vec![
        game::LaneKey {
            control: 7,
            lane: 1,
        },
        game::LaneKey {
            control: 0x1_0030,
            lane: 0,
        },
    ];
    let parts = Parts {
        ingest: Box::new(Built(chart)),
        ..Parts::standard(&root, &settings.player)
    };
    let loaded = Loaded::load(root.clone(), settings, &chart_file(&root), config(), parts).unwrap();
    // The keyboard records its 8 lanes, capped at 240 edges a second
    // together, and retry and quit, a press and a release each in all. The
    // controller records a button (60) and the axis it declares (1000
    // reports a second). Over 3 s.
    let kinds = [DeviceKind::Keyboard, DeviceKind::Controller];
    let plan = loaded.plan(&kinds, &[vec![], vec![x_axis()]]).unwrap();
    assert_eq!(plan.device.sources[1].axes.len(), 1);
    assert_eq!(plan.logic.inputs, 3 * (240 + 60 + 1000) + 2 * 2);
    // An axis the controller does not declare is never read: no room.
    let plan = loaded.plan(&kinds, &[]).unwrap();
    assert_eq!(plan.logic.inputs, 3 * (240 + 60) + 2 * 2);
}

/// The X axis, declared absolute 0..=255 in 8 bits.
fn x_axis() -> input::hid::AxisCap {
    input::hid::axis_cap(ControlId(0x1_0030), true, 0, 255, 8).unwrap()
}

#[test]
fn keyboards_bound_only_to_retry_and_quit_add_no_rate() {
    let (_dir, root) = temp_root();
    // The controller plays: 7 buttons (min(7 × 60, 240) = 240 edges a
    // second) and the axis (1000 reports a second). Keyboards bind only
    // retry and quit: a press and a release each per keyboard, whatever
    // the window's length.
    let window = |chart: Chart, keyboards: usize| {
        let mut settings = tapestry_settings(&root);
        settings.device.keyboard.lanes = Vec::new();
        settings.device.controller.lanes = (1..=7)
            .map(|lane| game::LaneKey {
                control: u32::from(lane),
                lane,
            })
            .chain([game::LaneKey {
                control: 0x1_0030,
                lane: 0,
            }])
            .collect();
        let parts = Parts {
            ingest: Box::new(Built(chart)),
            ..Parts::standard(&root, &settings.player)
        };
        let loaded =
            Loaded::load(root.clone(), settings, &chart_file(&root), config(), parts).unwrap();
        let mut kinds = vec![DeviceKind::Controller];
        kinds.extend(vec![DeviceKind::Keyboard; keyboards]);
        let mut axes = vec![vec![x_axis()]];
        axes.extend(vec![vec![]; keyboards]);
        loaded.plan(&kinds, &axes).unwrap().logic.inputs
    };
    // Final deadline 1.18 s, 3 whole seconds with the lead-in; 100.18 s,
    // 102 whole seconds.
    assert_eq!(window(taps(&[(1, 1_000)]), 1), 3 * 1240 + 4);
    assert_eq!(window(taps(&[(1, 1_000)]), 14), 3 * 1240 + 14 * 4);
    assert_eq!(window(taps(&[(1, 100_000)]), 1), 102 * 1240 + 4);
    assert_eq!(window(taps(&[(1, 100_000)]), 14), 102 * 1240 + 14 * 4);
}

/// A loaded session of `chart` whose controller binds `axes` axes.
fn loaded_with_axes(root: &DataRoot, chart: Chart, axes: u32) -> Loaded {
    let mut settings = tapestry_settings(root);
    settings.device.controller.lanes = (0..axes)
        .map(|i| game::LaneKey {
            control: 0x1_0030 + i,
            lane: u8::try_from(i).unwrap(),
        })
        .collect();
    let parts = Parts {
        ingest: Box::new(Built(chart)),
        ..Parts::standard(root, &settings.player)
    };
    Loaded::load(root.clone(), settings, &chart_file(root), config(), parts).unwrap()
}

#[test]
fn a_play_too_long_to_record_is_refused_before_it_starts() {
    let (_dir, root) = temp_root();
    // A 15-minute chart: final deadline 900.18 s, with the lead-in 902
    // whole seconds. The keyboard's 10 keys get 240 edges a second, the
    // controller's axis 1000 reports.
    let loaded = loaded_with_axes(&root, taps(&[(1, 900_000)]), 1);
    let both = [DeviceKind::Keyboard, DeviceKind::Controller];
    let axes = [vec![], vec![x_axis()]];
    let err = loaded.plan(&both, &axes).unwrap_err();
    let device = DeviceSettings {
        controller: loaded.settings().device.controller.clone(),
        ..DeviceSettings::default()
    }
    .profile(&both, &axes);
    let allowed = game::Reservation::of(
        loaded.chart(),
        loaded.preset(),
        bms_model::LnMode::Ln,
        &device,
        config().effects,
    )
    .unwrap()
    .capacity();
    assert_eq!(
        err,
        game::LogicError::RecordingTooLarge {
            needed: 902 * (240 + 1000) + 2 * 2,
            allowed,
            section: false,
        }
    );
    // The keyboard alone fits: its 902 × 240 + 4 inputs are reserved
    // whole.
    let plan = loaded.plan(&[DeviceKind::Keyboard], &[]).unwrap();
    assert_eq!(plan.logic.inputs, 902 * 240 + 4);
}

#[test]
fn recording_policy_fits_the_standard_decoder() {
    // For any number of sources the most a play may record, with each
    // source's disconnect, decodes under the standard limits.
    let chart = taps(&[(1, 1_000)]);
    let decodable = replay::max_record_events(&replay::DecodeLimits::STANDARD);
    for n in 1..=8 {
        let device = DeviceSettings::default().profile(&vec![DeviceKind::Keyboard; n], &[]);
        let r = game::Reservation::of(
            &chart,
            &rules::tapestry(),
            bms_model::LnMode::Ln,
            &device,
            config().effects,
        )
        .unwrap();
        assert!(r.capacity() + n <= decodable, "{n} sources");
        assert!(r.bytes(r.capacity()) <= game::RECORDING_MEMORY);
        assert!(r.bytes(r.capacity() + 1) > game::RECORDING_MEMORY);
    }
    // Indicator: how long a play one keyboard, and one keyboard with a
    // controller's axis, can record.
    let one = DeviceSettings::default().profile(&[DeviceKind::Keyboard], &[]);
    let r = game::Reservation::of(
        &chart,
        &rules::tapestry(),
        bms_model::LnMode::Ln,
        &one,
        config().effects,
    )
    .unwrap();
    println!(
        "indicator: {} bytes per input, {} inputs: {} s for a keyboard, {} s with an axis",
        r.per_input,
        r.capacity(),
        r.capacity() / 240,
        r.capacity() / 1240
    );
}

#[test]
fn fixed_costs_alone_can_refuse_a_play() {
    let r = game::Reservation {
        fixed: game::RECORDING_MEMORY - 10,
        per_input: 5,
        judge_bins: 0,
        note_bins: 0,
    };
    assert!(r.fits(0));
    assert!(r.fits(2));
    assert!(!r.fits(3));
    // A chart whose fixed part alone is beyond the budget fits nothing,
    // not even a play that records no input.
    let r = game::Reservation {
        fixed: game::RECORDING_MEMORY + 1,
        per_input: 5,
        judge_bins: 0,
        note_bins: 0,
    };
    assert!(!r.fits(0));
    assert_eq!(r.capacity(), 0);
}

#[test]
fn a_chart_too_large_to_reserve_is_refused_without_inputs() {
    let (_dir, root) = temp_root();
    // 600 thousand notes: their share of the output alone is beyond the
    // budget. No control is recorded, so the window needs no input.
    let mut b = ChartBuilder::new(150_000);
    for i in 0..600_000_i64 {
        b = b.tap(
            lane(u8::try_from(i % 7).unwrap() + 1),
            TimeUs(1_000 * MS + i * MS),
        );
    }
    let mut settings = tapestry_settings(&root);
    settings.device.keyboard = game::KeyConfig {
        lanes: Vec::new(),
        retry: None,
        quit: None,
        ..game::KeyConfig::default()
    };
    let parts = Parts {
        ingest: Box::new(Built(b.build().unwrap())),
        ..Parts::standard(&root, &settings.player)
    };
    let loaded = Loaded::load(root.clone(), settings, &chart_file(&root), config(), parts).unwrap();
    let err = loaded.plan(&[DeviceKind::Keyboard], &[]).unwrap_err();
    assert_eq!(
        err,
        game::LogicError::RecordingTooLarge {
            needed: 0,
            allowed: 0,
            section: false,
        }
    );
}

#[test]
fn bms_ingest_leaves_missing_sounds_to_the_sound_table() {
    let dir = tempfile::tempdir().unwrap();
    // The loader only resolves the path; the bytes need not be audio.
    fs::write(dir.path().join("kick.wav"), b"RIFF").unwrap();
    let text =
        "#BPM 120\n#WAV01 kick.wav\n#WAV02 snare.wav\n#WAV03 hat.wav\n#FOO 1\n#00111:010203\n";
    let ingested = game::BmsIngest
        .ingest(text.as_bytes(), dir.path(), 0, bms_model::Speed::NORMAL)
        .unwrap();
    // One warning, the unknown header; none per missing file.
    assert_eq!(ingested.warnings.len(), 1);
    assert!(ingested.warnings[0].contains("UnknownHeader"));
    let missing: Vec<&str> = ingested
        .chart
        .sounds
        .iter()
        .filter(|s| s.path.is_none())
        .map(|s| s.name.as_str())
        .collect();
    assert_eq!(missing, ["snare.wav", "hat.wav"]);
}

/// The tapestry preset with the BAD window `ms` each side: its final deadline
/// is the last note plus `ms`.
fn bad_edge(ms: i64) -> rules::RulePreset {
    let mut p = rules::tapestry();
    p.id = format!("bad-{ms}");
    for t in p.tables.each_mut() {
        t.windows.bad = rules::Window::symmetric(ms * MS);
    }
    p
}

/// Re-evaluates `report`'s record of `chart` under `preset`.
fn under(
    report: &PlayReport,
    chart: &Chart,
    preset: &rules::RulePreset,
) -> replay::verify::ReEvaluation {
    let tapestry = rules::tapestry();
    let ctx = game::ResultContext {
        record: report.record.as_ref().unwrap(),
        chart,
        preset: &tapestry,
        live: &report.live,
        tally: &report.tally,
    };
    ReEvaluate::under(&ctx, preset).unwrap()
}

/// When `events` reach the final deadline.
fn song_end(events: &[eval::JudgeEvent]) -> Option<TimeUs> {
    events
        .iter()
        .find(|e| e.kind == eval::JudgeEventKind::SongEnd)
        .map(|e| e.time)
}

fn all_cleared(e: &eval::Evaluation) -> bool {
    e.gauges.iter().all(|g| g.cleared)
}

#[test]
fn as_played_matches_live() {
    use replay::verify::Coverage;
    let chart = taps(&NOTES);
    // Played to the end, and retried at 1.5 s.
    for retry in [None, Some(1_500 * MS)] {
        let (_dir, root) = temp_root();
        let mut s = session(&root, &chart, &Events::default());
        let mut items = vec![connect(0)];
        items.extend(presses(&NOTES));
        let commands: Vec<_> = retry.map(|t| (t, Command::Retry)).into_iter().collect();
        let one = s.play(script(items, &commands)).unwrap();
        let (end, watermark) = status(&one);
        let r = under(&one, &chart, &rules::tapestry());
        assert!(r.as_played);
        assert_eq!(r.evaluation.events, one.live, "retry {retry:?}");
        assert_eq!(r.evaluation.tally, one.tally);
        if retry.is_none() {
            assert_eq!(end, EndStatus::PlayedToEnd);
            assert_eq!(r.coverage, Coverage::Recorded);
            assert!(r.evaluation.completed && all_cleared(&r.evaluation));
        } else {
            assert_eq!(end, EndStatus::EndedMidway);
            assert_eq!(r.coverage, Coverage::EndedMidway(watermark));
            assert!(!r.evaluation.completed);
        }
    }
}

/// A play of taps at 1 s and 60 s, both hit on time, under the tapestry
/// preset, played to the end.
fn sixty_seconds() -> (Chart, PlayReport) {
    let notes = [(1, 1_000), (2, 60_000)];
    let chart = taps(&notes);
    let (_dir, root) = temp_root();
    let mut s = session(&root, &chart, &Events::default());
    let mut items = vec![connect(0)];
    items.extend(presses(&notes));
    let one = s.play(script(items, &[])).unwrap();
    assert_eq!(one.end, PlayEnd::Completed);
    // The tapestry preset's late BAD edge, 180 ms, puts the final deadline
    // at 60.180 s, and the recording ends there, within a step.
    assert_eq!(song_end(&one.live), Some(TimeUs(60_180 * MS)));
    let (_, watermark) = status(&one);
    assert!(
        (TimeUs(60_180 * MS)..TimeUs(60_181 * MS)).contains(&watermark),
        "{watermark:?}"
    );
    (chart, one)
}

#[test]
fn what_if_with_a_later_final_deadline_completes_and_clears() {
    use replay::verify::Coverage;
    let (chart, one) = sixty_seconds();
    let (_, watermark) = status(&one);
    // A 220 ms edge: the final deadline is 60.220 s, after the recording.
    let r = under(&one, &chart, &bad_edge(220));
    assert!(!r.as_played);
    assert!(r.evaluation.completed);
    assert!(all_cleared(&r.evaluation));
    assert_eq!(song_end(&r.evaluation.events), Some(TimeUs(60_220 * MS)));
    assert_eq!(r.coverage, Coverage::NoInputAfter(watermark));
    assert_eq!(r.evaluation.tally.counts.perfect, 2);
}

#[test]
fn what_if_with_an_equal_or_earlier_final_deadline_is_covered_by_the_recording() {
    use replay::verify::Coverage;
    let (chart, one) = sixty_seconds();
    // Another preset with the same 180 ms edge, and one with 150 ms.
    let mut equal = bad_edge(180);
    for t in equal.tables.each_mut() {
        t.windows.great = rules::Window::symmetric(50 * MS);
    }
    for (preset, end) in [(equal, 60_180), (bad_edge(150), 60_150)] {
        let r = under(&one, &chart, &preset);
        assert!(!r.as_played);
        assert!(r.evaluation.completed && all_cleared(&r.evaluation));
        assert_eq!(song_end(&r.evaluation.events), Some(TimeUs(end * MS)));
        assert_eq!(r.coverage, Coverage::Recorded, "{}", preset.id);
    }
}

#[test]
fn what_if_of_an_aborted_play_stops_at_the_watermark() {
    use replay::verify::Coverage;
    // Taps at 1 s and 2 s hit on time; retried at 2.170 s, before the
    // tapestry preset's final deadline at 2.180 s.
    let notes = [(1, 1_000), (2, 2_000)];
    let chart = taps(&notes);
    let (_dir, root) = temp_root();
    let mut s = session(&root, &chart, &Events::default());
    let mut items = vec![connect(0)];
    items.extend(presses(&notes));
    let one = s
        .play(script(items, &[(2_170 * MS, Command::Retry)]))
        .unwrap();
    let (end, watermark) = status(&one);
    assert_eq!(end, EndStatus::EndedMidway);
    assert!(
        (TimeUs(2_150 * MS)..TimeUs(2_170 * MS)).contains(&watermark),
        "{watermark:?}"
    );
    // Under 220 ms the final deadline (2.220 s) is beyond the watermark:
    // not complete. Under 150 ms it (2.150 s) is before it: complete, but
    // an aborted play still clears nothing.
    for (ms, completed) in [(220, false), (150, true)] {
        let r = under(&one, &chart, &bad_edge(ms));
        assert!(!r.as_played);
        assert_eq!(r.coverage, Coverage::EndedMidway(watermark));
        assert_eq!(r.evaluation.completed, completed, "{ms} ms");
        assert!(r.evaluation.gauges.iter().all(|g| !g.cleared), "{ms} ms");
        assert!(r.evaluation.events.iter().all(|e| e.time <= watermark));
        assert_eq!(r.evaluation.tally.counts.perfect, 2);
    }
}

#[test]
fn under_checks_the_evaluator_version_first() {
    let chart = taps(&NOTES);
    let (_dir, root) = temp_root();
    let mut s = session(&root, &chart, &Events::default());
    let mut items = vec![connect(0)];
    items.extend(presses(&NOTES));
    let one = s.play(script(items, &[])).unwrap();
    let mut record = one.record.clone().unwrap();
    record.versions.evaluator = 6;
    let tapestry = rules::tapestry();
    let ctx = game::ResultContext {
        record: &record,
        chart: &chart,
        preset: &tapestry,
        live: &one.live,
        tally: &one.tally,
    };
    for preset in [tapestry.clone(), bad_edge(220)] {
        assert_eq!(
            ReEvaluate::under(&ctx, &preset).map(|_| ()),
            Err(game::ReEvaluationError::UnsupportedEvaluator(6))
        );
    }
    // A capture cancelled before playback is refused before that: it has
    // no played attempt, and the result extension gives it no score.
    record.status.end = replay::EndStatus::CancelledBeforePlayback(replay::CancelReason::Quit);
    record.status.finalized = TimeUs(0);
    let ctx = game::ResultContext {
        record: &record,
        chart: &chart,
        preset: &tapestry,
        live: &one.live,
        tally: &one.tally,
    };
    for preset in [tapestry.clone(), bad_edge(220)] {
        assert_eq!(
            ReEvaluate::under(&ctx, &preset).map(|_| ()),
            Err(game::ReEvaluationError::NoPlayedAttempt)
        );
    }
    assert_eq!(
        game::ResultExtension::on_play_end(&mut ReEvaluate, &ctx).evaluation,
        Err(game::ReEvaluationError::NoPlayedAttempt)
    );
}

/// The chosen preset fails to load and is then restored to the same rules:
/// the restore is reported, so the failure shown can be cleared.
#[test]
fn a_restored_preset_is_reported_after_a_failure() {
    let (_dir, root) = temp_root();
    let path = write_user_preset(&root, "mine", &rules::tapestry());
    let mut shelf = game::Shelf::open(root.presets(), "mine").unwrap();
    rewrite(&path, "windows = [");
    assert!(matches!(
        shelf.check(),
        Some(game::PresetChange::Failed(PresetFileError { .. }))
    ));
    assert_eq!(shelf.check(), None, "reported once");
    rewrite(&path, &preset_to_toml(&rules::tapestry()));
    assert_eq!(shelf.check(), Some(game::PresetChange::Reloaded));
    assert_eq!(shelf.chosen(), &named("mine", rules::tapestry()));
    assert_eq!(shelf.check(), None);
}

/// A user preset that is a symbolic link is refused naming the file, both
/// as the chosen preset and in the shelf's list, so no preset is read from
/// outside the folder. On Windows, making the link needs the right to make
/// symbolic links (Developer Mode); without that right alone the test says
/// so and checks nothing, and any other failure to make it fails the test.
#[test]
fn user_preset_links_are_refused() {
    let (_dir, root) = temp_root();
    fs::create_dir_all(root.presets()).unwrap();
    let outside = root.path().join("outside.toml");
    fs::write(&outside, preset_to_toml(&rules::tapestry())).unwrap();
    let link = user_preset_path(&root, "mine");
    #[cfg(windows)]
    {
        // ERROR_PRIVILEGE_NOT_HELD: no right to make symbolic links.
        const PRIVILEGE_NOT_HELD: i32 = 1314;
        match std::os::windows::fs::symlink_file(&outside, &link) {
            Ok(()) => {}
            Err(e) if e.raw_os_error() == Some(PRIVILEGE_NOT_HELD) => {
                println!("skipped: no right to make a symbolic link here ({e})");
                return;
            }
            Err(e) => panic!("the symbolic link cannot be made: {e}"),
        }
    }
    #[cfg(unix)]
    std::os::unix::fs::symlink(&outside, &link).unwrap();
    let refused = PresetFileError {
        path: link.clone(),
        cause: PresetFileCause::Link,
    };
    assert_eq!(
        rules_toml::read_preset_file(&link).unwrap_err(),
        refused.clone()
    );
    assert_eq!(
        load_named(&root, "mine").map(|_| ()),
        Err(SessionError::Preset(ShelfError::Preset(refused.clone())))
    );
    let loaded = load_named(&root, "tapestry").unwrap();
    let entry = loaded
        .shelf()
        .entries()
        .into_iter()
        .find(|e| e.name == "mine")
        .unwrap();
    assert_eq!(entry.error, Some(&refused));
    assert_eq!(entry.preset, None);
}

/// What a sink heard after a play's result.
#[derive(Clone, Debug, PartialEq)]
struct Heard {
    saved: Option<PathBuf>,
    chart: [u8; 32],
    notes: usize,
    summary: game::ResultSummary,
}

/// Saves through local records and remembers each play it hears about,
/// answering with its count.
struct Listening {
    records: game::LocalRecords,
    heard: Rc<RefCell<Vec<Heard>>>,
}

impl game::RecordSink for Listening {
    fn save(&mut self, rec: &replay::PlayRecord) -> Result<game::RecordRef, SaveError> {
        self.records.save(rec)
    }

    fn after_result(&mut self, play: &game::SavedPlay<'_>) -> Option<game::BestView> {
        let mut heard = self.heard.borrow_mut();
        heard.push(Heard {
            saved: play.saved.ok().map(|r| r.path.clone()),
            chart: play.chart.identity.sha256,
            notes: play.chart.lanes.iter().map(Vec::len).sum(),
            summary: play.summary.clone(),
        });
        Some(game::BestView::NotCounted(game::BestMiss::unexpected(
            format!("heard {}", heard.len()),
        )))
    }
}

fn listening(
    root: &DataRoot,
    chart: &Chart,
    records: PathBuf,
) -> (Session<Out>, Rc<RefCell<Vec<Heard>>>) {
    let heard = Rc::default();
    let parts = Parts {
        records: Some(Box::new(Listening {
            records: game::LocalRecords::new(records),
            heard: Rc::clone(&heard),
        })),
        ..parts(root, chart, &Events::default())
    };
    (session_with(root, parts), heard)
}

/// Each recorded play reaches the sink once after its result, with its
/// saved path, the chart just played and the play's summary, and the
/// sink's answer is the report's; a play that recorded nothing does not.
#[test]
fn finish_play_hands_each_recorded_play_to_the_sink() {
    let (_dir, root) = temp_root();
    let chart = taps(&NOTES);
    let (mut s, heard) = listening(&root, &chart, root.records());
    // Retried at the first step: nothing recorded.
    let none = s
        .play(script(vec![connect(0)], &[(-999 * MS, Command::Retry)]))
        .unwrap();
    assert_eq!(none.record, None);
    assert_eq!(none.best, None);
    assert!(heard.borrow().is_empty());
    let mut first = presses(&NOTES[..3]);
    first.insert(0, connect(0));
    let one = s
        .play(script(first, &[(1_500 * MS, Command::Retry)]))
        .unwrap();
    let two = s.play(script(presses(&NOTES), &[])).unwrap();
    let heard = heard.borrow();
    assert_eq!(heard.len(), 2);
    for (i, (report, h)) in [&one, &two].into_iter().zip(heard.iter()).enumerate() {
        let saved = report.saved.as_ref().unwrap().as_ref().unwrap();
        assert_eq!(h.saved.as_ref(), Some(&saved.path));
        assert_eq!(h.chart, chart.identity.sha256);
        assert_eq!(h.notes, NOTES.len());
        assert_eq!(Some(&h.summary), report.result.as_ref());
        assert_eq!(
            report.best,
            Some(game::BestView::NotCounted(game::BestMiss::unexpected(
                format!("heard {}", i + 1)
            )))
        );
    }
}

/// A play whose record could not be saved still reaches the sink, with
/// why, and its summary.
#[test]
fn failed_save_reaches_the_sink_unsaved() {
    let (_dir, root) = temp_root();
    fs::create_dir_all(root.path()).unwrap();
    fs::write(root.records(), b"not a directory").unwrap();
    let chart = taps(&[(1, 1_000)]);
    let (mut s, heard) = listening(&root, &chart, root.records());
    let mut items = vec![connect(0)];
    items.extend(presses(&[(1, 1_000)]));
    let one = s.play(script(items, &[])).unwrap();
    assert!(matches!(one.saved, Some(Err(SaveError::Io { .. }))));
    let heard = heard.borrow();
    assert_eq!(heard.len(), 1);
    assert_eq!(heard[0].saved, None);
    assert_eq!(Some(&heard[0].summary), one.result.as_ref());
    assert_eq!(
        one.best,
        Some(game::BestView::NotCounted(game::BestMiss::unexpected(
            "heard 1"
        )))
    );
}

#[test]
fn a_session_round_restores_at_its_lead_in_start() {
    // A 60 s BGM sound at 5 s whose level counts its 10 ms blocks, and
    // targets at 10 and 12 s. The round of [10 s, 13 s) opens at 7.8 s and
    // its audio is restored at 8 s: the first frame that sounds is the
    // sound's 3.00 s block, and the BGM goes on from there.
    let (_dir, root) = temp_root();
    let chart = ChartBuilder::new(120_000)
        .sound("long.wav")
        .bgm(TimeUs(5_000 * MS), SoundId(0))
        .tap(lane(1), TimeUs(10_000 * MS))
        .tap(lane(1), TimeUs(12_000 * MS))
        .build()
        .unwrap();
    let level = |k: usize| i16::try_from(k / 480 % 1_000 + 1).unwrap();
    let bank = Arc::new(SoundBank::from_sounds(
        RATE,
        vec![Sound::mono((0..60 * RATE as usize).map(level).collect())],
    ));
    let settings = tapestry_settings(&root);
    let events = Events::default();
    let loaded = Loaded::load(
        root.clone(),
        settings,
        &chart_file(&root),
        config(),
        parts(&root, &chart, &events),
    )
    .unwrap();
    let engine = AudioEngine::new(bank, &chart.bgm, RATE, PERIOD, MAX_VOICES, 64).unwrap();
    let device = SimDevice::new(SimConfig::steady(RATE, PERIOD, TimeUs(0)));
    let audio = RunnerAudio::new(engine, RecordingOutput::new(device, 20 * RATE as usize));
    let mut session = loaded.start(audio, SourceSet::new(common::sources()).unwrap());
    let practice = game::Practice {
        start: TimeUs(10_000 * MS),
        end: TimeUs(13_000 * MS),
        lead_in: game::LEAD_IN,
        initial_gauges: session.preset().gauges.iter().map(|g| g.start).collect(),
        repeat: false,
    };
    session.set_practice(Some(practice)).unwrap();
    let report = session
        .play(script(vec![connect(0)], &[(9_000 * MS, Command::Quit)]))
        .unwrap();
    assert_eq!(report.end, PlayEnd::Aborted(AbortCause::Quit));
    assert_eq!(
        report.record.as_ref().unwrap().start.opened_at,
        TimeUs(7_800 * MS)
    );
    let left: Vec<f32> = session
        .audio()
        .output()
        .samples()
        .iter()
        .step_by(2)
        .copied()
        .collect();
    let first = left.iter().position(|&x| x != 0.0).unwrap();
    let at = |f: usize| (left[f] / audio::HEADROOM * 32_768.0).round();
    assert_eq!(at(first), 301.0);
    assert_eq!(at(first + 480), 302.0);
}

#[test]
fn a_practice_set_before_the_session_starts_is_checked_against_its_engine() {
    // The practice is set on the loaded chart, and the session started
    // with an engine playing the chart's BGM alone, not the round's
    // schedule, which also holds the key sound of the tap at 2 s outside
    // the section: the round is refused before recording opens.
    let (_dir, root) = temp_root();
    let mut chart = ChartBuilder::new(120_000)
        .sound("key.wav")
        .tap(lane(1), TimeUs(2_000 * MS))
        .tap(lane(1), TimeUs(10_000 * MS))
        .build()
        .unwrap();
    chart.lanes[1][0].sound = Some(SoundId(0));
    let events = Events::default();
    let mut loaded = Loaded::load(
        root.clone(),
        tapestry_settings(&root),
        &chart_file(&root),
        config(),
        parts(&root, &chart, &events),
    )
    .unwrap();
    let practice = game::Practice {
        start: TimeUs(9_000 * MS),
        end: TimeUs(11_000 * MS),
        lead_in: game::LEAD_IN,
        initial_gauges: loaded.preset().gauges.iter().map(|g| g.start).collect(),
        repeat: false,
    };
    loaded.set_practice(Some(practice.clone())).unwrap();
    assert_ne!(
        loaded.audio_schedule(),
        chart
            .bgm
            .iter()
            .map(|&e| e.into())
            .collect::<Vec<audio::ScheduledSound>>()
    );
    // A round's key sounds outside its section play at the background
    // volume, as its BGM does.
    assert!(
        loaded
            .audio_schedule()
            .iter()
            .all(|e| e.channel == audio::Channel::Background)
    );
    let audio = steady_audio(&chart, common::bank(&chart));
    let mut session = loaded.start(audio, SourceSet::new(common::sources()).unwrap());
    let err = session
        .play(script(vec![connect(0)], &[(12_000 * MS, Command::Quit)]))
        .unwrap_err();
    assert_eq!(
        err,
        game::SessionPlayError::Restore(game::RestoreError::Schedule)
    );
    assert!(
        !events
            .0
            .borrow()
            .iter()
            .any(|e| matches!(e, SessionEvent::Start { .. }))
    );
    assert!(!root.path().join("records").exists());
    // Set through the session, the engine takes the round's schedule and
    // the round plays.
    session.set_practice(Some(practice)).unwrap();
    let report = session
        .play(script(vec![connect(0)], &[(12_000 * MS, Command::Quit)]))
        .unwrap();
    assert!(report.record.is_some());
}

/// A record sink that saves locally and answers every best read with
/// `answer`, noting each key it is asked.
struct Lookup {
    local: game::LocalRecords,
    answer: game::BestLookup,
    asked: Arc<std::sync::Mutex<Vec<game::BestKey>>>,
}

impl game::RecordSink for Lookup {
    fn save(&mut self, rec: &replay::PlayRecord) -> Result<game::RecordRef, SaveError> {
        self.local.save(rec)
    }

    fn best_before(&mut self, key: &game::BestKey, _: &rules::RulePreset) -> game::BestLookup {
        self.asked.lock().unwrap().push(*key);
        self.answer.clone()
    }
}

/// `n` taps on key 1, 100 ms apart from 1 s, the file's SHA-256 all 7s.
fn taps_n(n: i64) -> Chart {
    let mut b = ChartBuilder::new(150_000);
    for i in 0..n {
        b = b.tap(lane(1), TimeUs((1_000 + 100 * i) * MS));
    }
    let mut chart = b.build().unwrap();
    chart.identity.sha256 = [7; 32];
    chart
}

/// The keys a [`Lookup`] was asked.
type Asked = Arc<std::sync::Mutex<Vec<game::BestKey>>>;

/// `chart` loaded with the player's `target`, its best reads answered with
/// `answer` (no record sink for `None`), an autoplay session when
/// `autoplay`; and the keys asked.
fn scored(
    root: &DataRoot,
    ingest: Box<dyn ChartIngest>,
    target: game::ScoreTarget,
    answer: Option<game::BestLookup>,
    autoplay: bool,
) -> (Loaded, Asked) {
    let mut settings = tapestry_settings(root);
    settings.player.target = target;
    let asked = Asked::default();
    let parts = Parts {
        ingest,
        records: answer.map(|answer| {
            Box::new(Lookup {
                local: game::LocalRecords::new(root.records()),
                answer,
                asked: Arc::clone(&asked),
            }) as Box<dyn game::RecordSink>
        }),
        ..Parts::standard(root, &settings.player)
    };
    let config = SessionConfig {
        autoplay: autoplay.then_some(game::AutoKeySounds::Scheduled),
        ..config()
    };
    let loaded = Loaded::load(root.clone(), settings, &chart_file(root), config, parts).unwrap();
    (loaded, asked)
}

/// C11 (stage 3, S10-10): a play reads its best once as it begins, under
/// the result's key (the chart file's and the play preset's SHA-256): a
/// known best gives its EX, a known-empty one 0, both known; a failed read
/// or no library gives 0, not known, the target still from the setting;
/// an autoplay reads as a play does; a chart a `#RANDOM` drew has
/// `"next"` at the maximum, its ranks over the drawn chart's notes, and a
/// chart whose values all come from `#SETRANDOM` reads as one without
/// `#RANDOM`. 27 notes: a maximum of 54, rank `k` at `2k`.
#[test]
fn a_play_begins_with_its_best_and_target_by_case() {
    use game::{BestLookup, ScoreBasis, ScoreTarget};
    let known = BestLookup::Known(game::BestScore {
        plays: 2,
        ex: Some(40),
        bp: Some(3),
        max_combo: None,
        clear: Some(game::BestLamp::Failed),
    });
    let basis = |best, best_known, target| ScoreBasis {
        best,
        best_known,
        target,
        setting: None,
        seeded: false,
    };
    let drawn = |best, target| ScoreBasis {
        seeded: true,
        ..basis(best, true, target)
    };
    let fixed = || {
        let mut chart = taps_n(27);
        chart.identity.random_results = vec![1];
        chart
    };
    let built = |chart| Box::new(Built(chart)) as Box<dyn ChartIngest>;
    let random = || Box::new(Drew(fixed())) as Box<dyn ChartIngest>;
    let next = ScoreTarget::Next;
    let cases = [
        // `"next"` above 40: rank 21, 42.
        (
            "known",
            built(taps_n(27)),
            Some(known.clone()),
            next,
            false,
            basis(40, true, 42),
            1,
        ),
        // `"next"` above 0: rank 15, 30.
        (
            "known empty",
            built(taps_n(27)),
            Some(BestLookup::KnownEmpty),
            next,
            false,
            basis(0, true, 30),
            1,
        ),
        (
            "failed read",
            built(taps_n(27)),
            Some(BestLookup::Unavailable),
            next,
            false,
            basis(0, false, 30),
            1,
        ),
        (
            "no library",
            built(taps_n(27)),
            None,
            ScoreTarget::AMinus,
            false,
            basis(0, false, 34),
            0,
        ),
        (
            "autoplay",
            built(taps_n(27)),
            Some(known.clone()),
            next,
            true,
            basis(40, true, 42),
            1,
        ),
        (
            "random next",
            random(),
            Some(known.clone()),
            next,
            false,
            drawn(40, 54),
            1,
        ),
        (
            "random rank",
            random(),
            Some(known.clone()),
            ScoreTarget::AMinus,
            false,
            drawn(40, 34),
            1,
        ),
        (
            "setrandom next",
            built(fixed()),
            Some(known),
            next,
            false,
            basis(40, true, 42),
            1,
        ),
    ];
    for (name, ingest, answer, target, autoplay, expected, reads) in cases {
        let (_dir, root) = temp_root();
        let (mut loaded, asked) = scored(&root, ingest, target, answer, autoplay);
        assert_eq!(
            loaded.attempt().score,
            ScoreBasis::default(),
            "{name}: before"
        );
        loaded.begin_play();
        // The play's choice is captured with its target, an autoplay's
        // too.
        let expected = ScoreBasis {
            setting: Some(target),
            ..expected
        };
        assert_eq!(loaded.attempt().score, expected, "{name}");
        let key = game::BestKey {
            ln_mode: bms_model::LnMode::Ln,
            chart_sha256: [7; 32],
            preset_sha256: replay::preset_hash(loaded.preset()),
        };
        assert_eq!(*asked.lock().unwrap(), vec![key; reads], "{name}");
    }
}

#[test]
fn a_practice_round_keeps_whether_a_random_drew() {
    use game::{BestLookup, ScoreBasis, ScoreTarget};
    let fixed = || {
        let mut chart = taps_n(27);
        chart.identity.random_results = vec![1];
        chart
    };
    for (ingest, seeded) in [
        (Box::new(Drew(fixed())) as Box<dyn ChartIngest>, true),
        (Box::new(Built(fixed())), false),
    ] {
        let (_dir, root) = temp_root();
        let (mut loaded, asked) = scored(
            &root,
            ingest,
            ScoreTarget::Max,
            Some(BestLookup::KnownEmpty),
            false,
        );
        let practice = game::Practice {
            start: TimeUs(0),
            end: TimeUs(2_000 * MS),
            lead_in: TimeUs(1_000 * MS),
            initial_gauges: loaded.preset().gauges.iter().map(|g| g.start).collect(),
            repeat: true,
        };
        loaded.set_practice(Some(practice)).unwrap();
        loaded.begin_play();
        assert_eq!(
            loaded.attempt().score,
            ScoreBasis {
                seeded,
                ..ScoreBasis::default()
            },
            "{seeded}"
        );
        assert!(asked.lock().unwrap().is_empty());
    }
}

/// C11: a practice round reads nothing and has neither a best nor a
/// target; the full play after it reads again.
#[test]
fn a_practice_round_reads_no_best() {
    use game::{BestLookup, ScoreBasis, ScoreTarget};
    let (_dir, root) = temp_root();
    let known = BestLookup::Known(game::BestScore {
        plays: 1,
        ex: Some(40),
        bp: Some(3),
        max_combo: None,
        clear: None,
    });
    let (mut loaded, asked) = scored(
        &root,
        Box::new(Built(taps_n(27))),
        ScoreTarget::Max,
        Some(known),
        false,
    );
    let practice = game::Practice {
        start: TimeUs(0),
        end: TimeUs(2_000 * MS),
        lead_in: TimeUs(1_000 * MS),
        initial_gauges: loaded.preset().gauges.iter().map(|g| g.start).collect(),
        repeat: true,
    };
    loaded.set_practice(Some(practice)).unwrap();
    loaded.begin_play();
    assert_eq!(loaded.attempt().score, ScoreBasis::default());
    assert!(asked.lock().unwrap().is_empty());
    loaded.set_practice(None).unwrap();
    loaded.begin_play();
    assert_eq!(
        loaded.attempt().score,
        ScoreBasis {
            best: 40,
            best_known: true,
            target: 54,
            setting: Some(ScoreTarget::Max),
            seeded: false,
        }
    );
    assert_eq!(asked.lock().unwrap().len(), 1);
}

/// A record sink that saves locally and answers each read of a play's
/// best and progress with the next of `answers` (the last one again once
/// they run out), noting each query; its `best_before` is never the
/// play's read, and counts its calls.
struct Paced {
    local: game::LocalRecords,
    answers: Vec<game::PlayBest>,
    asked: Arc<std::sync::Mutex<Vec<Option<game::ProgressQuery>>>>,
    before: Arc<std::sync::atomic::AtomicUsize>,
}

impl game::RecordSink for Paced {
    fn save(&mut self, rec: &replay::PlayRecord) -> Result<game::RecordRef, SaveError> {
        self.local.save(rec)
    }

    fn best_before(&mut self, _: &game::BestKey, _: &rules::RulePreset) -> game::BestLookup {
        self.before
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        game::BestLookup::Unavailable
    }

    fn play_best(
        &mut self,
        _: &game::BestKey,
        _: &rules::RulePreset,
        progress: Option<game::ProgressQuery>,
    ) -> game::PlayBest {
        let mut asked = self.asked.lock().unwrap();
        asked.push(progress);
        let i = (asked.len() - 1).min(self.answers.len() - 1);
        self.answers[i].clone()
    }
}

/// The queries a [`Paced`] sink was asked, and its `best_before` calls.
type PacedAsked = (
    Arc<std::sync::Mutex<Vec<Option<game::ProgressQuery>>>>,
    Arc<std::sync::atomic::AtomicUsize>,
);

/// `chart` loaded with its play reads answered by `answers` in turn.
fn paced(
    root: &DataRoot,
    ingest: Box<dyn ChartIngest>,
    answers: Vec<game::PlayBest>,
) -> (Loaded, PacedAsked) {
    let settings = tapestry_settings(root);
    let asked = PacedAsked::default();
    let parts = Parts {
        ingest,
        records: Some(Box::new(Paced {
            local: game::LocalRecords::new(root.records()),
            answers,
            asked: Arc::clone(&asked.0),
            before: Arc::clone(&asked.1),
        })),
        ..Parts::standard(root, &settings.player)
    };
    let loaded = Loaded::load(root.clone(), settings, &chart_file(root), config(), parts).unwrap();
    (loaded, asked)
}

/// A known best of EX `ex`.
fn known_best(ex: u32) -> game::BestLookup {
    game::BestLookup::Known(game::BestScore {
        plays: 3,
        ex: Some(ex),
        bp: Some(5),
        max_combo: Some(9),
        clear: Some(game::BestLamp::Failed),
    })
}

/// 27 judgments of EX 40 under the tapestry preset: `greats` GREATs first,
/// then PERFECTs and GREATs alternating while both remain, so the series
/// is not the line.
fn progress_40(greats_first: usize) -> Box<[rules::Judgment]> {
    use rules::Judgment::{Great, Perfect};
    // 13 PERFECTs and 14 GREATs: 26 + 14 = 40.
    let mut out = vec![Great; greats_first];
    let (mut p, mut g) = (13, 14 - greats_first);
    while p + g > 0 {
        if p > 0 {
            out.push(Perfect);
            p -= 1;
        }
        if g > 0 {
            out.push(Great);
            g -= 1;
        }
    }
    out.into_boxed_slice()
}

/// The cumulative EX of `judgments` under the tapestry weights, worked
/// from them one by one.
fn cumulative(judgments: &[rules::Judgment]) -> Vec<u32> {
    let mut out = vec![0];
    for j in judgments {
        let w = match j {
            rules::Judgment::Perfect => 2,
            rules::Judgment::Great => 1,
            _ => 0,
        };
        out.push(out.last().unwrap() + w);
    }
    out
}

/// A play reads its best and its progress in one read when it begins: a
/// known best with a known progress gives the attempt the progress's
/// series under the play preset; a chart a `#RANDOM` drew asks for no
/// progress, and one whose values all come from `#SETRANDOM` asks as one
/// without `#RANDOM`; a known-empty or unavailable best, a missing or refused
/// progress, or one that does not end at the best give none, the best
/// still read. A practice round reads nothing.
#[test]
fn the_play_reads_its_progress_with_its_best() {
    use game::{BestLookup, PlayBest, ProgressLookup, ProgressQuery};
    let progress = progress_40(6);
    let series = cumulative(&progress);
    assert_eq!((series.len(), series[27]), (28, 40));
    // Not the line: the GREATs first put the series below it at p = 6.
    assert!(series[6] < 40 * 6 / 27);
    let query = Some(ProgressQuery {
        targets: 27,
        empty_poor_counted: false,
    });
    let fixed = || {
        let mut chart = taps_n(27);
        chart.identity.random_results = vec![1];
        chart
    };
    let built = |chart| Box::new(Built(chart)) as Box<dyn ChartIngest>;
    let answer = |best, progress| PlayBest { best, progress };
    let known = || ProgressLookup::Known(progress.clone());
    let cases = [
        (
            "known",
            built(taps_n(27)),
            answer(known_best(40), known()),
            Some(series.clone()),
            40,
            query,
        ),
        (
            "random",
            Box::new(Drew(fixed())),
            answer(known_best(40), known()),
            None,
            40,
            None,
        ),
        (
            "setrandom",
            built(fixed()),
            answer(known_best(40), known()),
            Some(series.clone()),
            40,
            query,
        ),
        (
            "known empty",
            built(taps_n(27)),
            answer(BestLookup::KnownEmpty, ProgressLookup::Missing),
            None,
            0,
            query,
        ),
        (
            "unavailable",
            built(taps_n(27)),
            answer(BestLookup::Unavailable, ProgressLookup::Unavailable),
            None,
            0,
            query,
        ),
        (
            "missing",
            built(taps_n(27)),
            answer(known_best(40), ProgressLookup::Missing),
            None,
            40,
            query,
        ),
        (
            "refused",
            built(taps_n(27)),
            answer(known_best(40), ProgressLookup::Refused("why".to_owned())),
            None,
            40,
            query,
        ),
        (
            "another best",
            built(taps_n(27)),
            answer(known_best(41), known()),
            None,
            41,
            query,
        ),
    ];
    for (name, ingest, answer, pace, best, asked_query) in cases {
        let (_dir, root) = temp_root();
        let (mut loaded, (asked, before)) = paced(&root, ingest, vec![answer]);
        loaded.begin_play();
        let attempt = loaded.attempt();
        assert_eq!(attempt.pace.as_deref(), pace.as_deref(), "{name}");
        assert_eq!(attempt.score.best, best, "{name}");
        assert_eq!(*asked.lock().unwrap(), vec![asked_query], "{name}");
        assert_eq!(
            before.load(std::sync::atomic::Ordering::SeqCst),
            0,
            "{name}"
        );
    }
    // A practice round reads nothing; the full play after it does.
    let (_dir, root) = temp_root();
    let (mut loaded, (asked, _)) = paced(
        &root,
        Box::new(Built(taps_n(27))),
        vec![answer(known_best(40), known())],
    );
    let practice = game::Practice {
        start: TimeUs(0),
        end: TimeUs(2_000 * MS),
        lead_in: TimeUs(1_000 * MS),
        initial_gauges: loaded.preset().gauges.iter().map(|g| g.start).collect(),
        repeat: true,
    };
    loaded.set_practice(Some(practice)).unwrap();
    loaded.begin_play();
    assert_eq!(loaded.attempt().pace, None);
    assert!(asked.lock().unwrap().is_empty());
    loaded.set_practice(None).unwrap();
    loaded.begin_play();
    assert_eq!(loaded.attempt().pace.as_deref(), Some(&series[..]));
    assert_eq!(*asked.lock().unwrap(), vec![query]);
}

/// The best and its progress come from one read: a sink whose state
/// changes from play A to play B (equal EX, another progress) after each
/// read gives the attempt A's best and A's series, never B's, and is read
/// once.
#[test]
fn the_best_and_its_pace_come_from_one_read() {
    use game::{PlayBest, ProgressLookup};
    let a = progress_40(6);
    let b = progress_40(0);
    assert_ne!(cumulative(&a), cumulative(&b));
    let (_dir, root) = temp_root();
    let (mut loaded, (asked, before)) = paced(
        &root,
        Box::new(Built(taps_n(27))),
        vec![
            PlayBest {
                best: known_best(40),
                progress: ProgressLookup::Known(a.clone()),
            },
            PlayBest {
                best: known_best(40),
                progress: ProgressLookup::Known(b),
            },
        ],
    );
    loaded.begin_play();
    assert_eq!(loaded.attempt().pace.as_deref(), Some(&cumulative(&a)[..]));
    assert_eq!(asked.lock().unwrap().len(), 1);
    assert_eq!(before.load(std::sync::atomic::Ordering::SeqCst), 0);
}

/// C12: START held and released in READY cancels nothing and reads no
/// best again: the play's one read stands.
#[test]
fn a_hold_in_ready_reads_no_best_again() {
    const START: ControlId = ControlId(0x12);
    let start = |at: i64, value| {
        item(
            at * MS,
            Action::Packet(Packet {
                device: DeviceId(0),
                control: START,
                value,
                background: false,
            }),
        )
    };
    let (_dir, root) = temp_root();
    let chart = taps(&NOTES[..3]);
    let (loaded, asked) = scored(
        &root,
        Box::new(Built(chart.clone())),
        game::ScoreTarget::Max,
        Some(game::BestLookup::KnownEmpty),
        false,
    );
    let audio = steady_audio(&chart, common::bank(&chart));
    let mut s = loaded.start(audio, SourceSet::new(common::sources()).unwrap());
    let d = DeviceSettings::default();
    let keys = game::KeyConfigs {
        keyboard: d.keyboard,
        controller: d.controller,
        controller_device: None,
    };
    let plan = game::AdjustmentConfig::default()
        .plan(&keys, None, None)
        .unwrap();
    let options = game::PlayOptions::new(
        game::HiSpeedSettings {
            mode: game::SpeedMode::Classic,
            ..game::HiSpeedSettings::default()
        },
        game::Covers::default(),
    )
    .unwrap();
    s.with_start_gate(&plan, options).unwrap();
    // START held at −300 ms, released at −100 ms: READY goes on, its
    // chart time 0 where it was.
    let mut items = vec![connect(0), start(-300, 1), start(-100, 0)];
    for &(n, t) in &NOTES[..3] {
        items.push(key(t * MS, 0, n, 1));
        items.push(key((40 + t) * MS, 0, n, 0));
    }
    let report = s.play(script(items, &[])).unwrap();
    assert_eq!(report.end, PlayEnd::Completed);
    assert_eq!(asked.lock().unwrap().len(), 1);
}

/// C13: the parser's 1× profile reaches the attempt unchanged through the
/// production ingestion at ×1.5. The chart starts at 240 BPM with one note
/// at 0, changes to 120 BPM at 1 s with notes at exactly 1 000 000 µs,
/// 1.5 s, 2 s and 2.5 s, then has a 0.5 s STOP and a note at 3 s. The
/// profile keeps the notes in their 1× seconds (the remapped chart has the
/// first 120 BPM note at 666 666 µs, second 0) and the STOP's stopped row,
/// which the parser's own STOP lengths give. MAIN is the whole chart's,
/// 120, neither the initial tempo nor a practice section's (240 over the
/// first note alone). A speed change keeps the load's profile and MAIN.
#[test]
fn the_parsers_1x_profile_reaches_the_attempt_at_another_speed() {
    let (_dir, root) = temp_root();
    fs::create_dir_all(root.path()).unwrap();
    let path = root.path().join("second.bms");
    let text = "#BPM 240\n#WAV01 a.wav\n#STOP01 48\n#00011:01\n#00103:78\n\
                #00111:01010101\n#00209:01\n#00211:01\n";
    fs::write(&path, text).unwrap();
    let settings = tapestry_settings(&root);
    let parts = Parts::standard(&root, &settings.player);
    let speed = bms_model::Speed::from_twentieths(30).unwrap();
    let at_speed = SessionConfig { speed, ..config() };
    let mut loaded = Loaded::load(root.clone(), settings, &path, at_speed, parts).unwrap();
    let times: Vec<_> = loaded
        .chart()
        .lanes
        .iter()
        .flatten()
        .map(|n| n.time.0)
        .collect();
    assert_eq!(&times[..2], [0, 666_666]);
    let opts = bms_parser::LoadOptions {
        seed: config().seed,
        ..bms_parser::LoadOptions::default()
    };
    let parser = bms_parser::load_bms(text.as_bytes(), root.path(), &opts)
        .unwrap()
        .profile;
    let tap = |s: usize| parser.seconds()[s][bms_model::KEY_TAP];
    assert_eq!((tap(0), tap(1), tap(2), tap(3)), (1, 2, 2, 1));
    let bpm = |b: i64| bms_model::Tempo::from_milli(b * 1_000).unwrap();
    let rows: Vec<_> = parser.speeds().iter().map(|r| (r.ms, r.tempo)).collect();
    assert!(rows.contains(&(1_000, Some(bpm(120)))), "{rows:?}");
    assert!(rows.contains(&(3_000, None)), "{rows:?}");
    loaded.begin_play();
    let profile = loaded.attempt().profile.unwrap();
    assert_eq!(*profile, parser);
    assert_eq!(loaded.chart().timeline.meta().initial, bpm(240));
    assert_eq!(loaded.attempt().main, Some(bpm(120)));
    // The attempt carries the speed its chart is loaded at, which places a
    // play skin's cursors at 1× times, and the preset's judge areas.
    assert_eq!(loaded.attempt().speed, speed);
    assert_eq!(
        loaded.attempt().areas,
        game::judge_areas(loaded.chart(), &rules::tapestry())
    );
    // A practice round over the first note alone: its own MAIN is 240,
    // the attempt's stays the whole chart's.
    let practice = game::Practice {
        start: TimeUs(0),
        end: TimeUs(500 * MS),
        lead_in: TimeUs(1_000 * MS),
        initial_gauges: loaded.preset().gauges.iter().map(|g| g.start).collect(),
        repeat: true,
    };
    loaded.set_practice(Some(practice)).unwrap();
    loaded.begin_play();
    let round = loaded.attempt();
    let whole = game::AttemptTempo::prepare(loaded.chart(), None);
    assert_ne!(
        round.tempo.references().unwrap().main,
        whole.references().unwrap().main,
        "the section's MAIN is another"
    );
    assert_eq!(round.main, Some(bpm(120)));
    assert!(Arc::ptr_eq(&profile, round.profile.as_ref().unwrap()));
    loaded.set_speed(bms_model::Speed::NORMAL).unwrap();
    let again = loaded.attempt();
    assert_eq!(again.speed, bms_model::Speed::NORMAL);
    assert!(Arc::ptr_eq(&profile, again.profile.as_ref().unwrap()));
    assert_eq!(again.main, Some(bpm(120)));
}

/// The whole chart's MAIN tempo a play skin's main BPM reads, through the
/// production ingestion: 10 notes at 120 BPM in measure 1 and 11 at 180 BPM
/// in measure 2 give 180, neither the initial tempo nor the first notes'.
/// A practice round over measure 1 alone, whose own MAIN is 120, keeps 180,
/// and so does a load at k = 10 (50 %) and its rounds.
#[test]
fn the_attempts_main_is_the_whole_charts_in_a_section_and_at_any_speed() {
    let (_dir, root) = temp_root();
    fs::create_dir_all(root.path()).unwrap();
    let path = root.path().join("main.bms");
    let text = "#BPM 120
#WAV01 a.wav
#00111:01010101010101010101
                #00203:B4
#00212:0101010101010101010101
";
    fs::write(&path, text).unwrap();
    let bpm = |b: i64| bms_model::Tempo::from_milli(b * 1_000).unwrap();
    for twentieths in [20, 10] {
        let settings = tapestry_settings(&root);
        let parts = Parts::standard(&root, &settings.player);
        let speed = bms_model::Speed::from_twentieths(twentieths).unwrap();
        let at_speed = SessionConfig { speed, ..config() };
        let mut loaded = Loaded::load(root.clone(), settings, &path, at_speed, parts).unwrap();
        assert_eq!(loaded.chart().lanes.iter().flatten().count(), 21);
        assert_eq!(loaded.chart().timeline.meta().initial, bpm(120));
        loaded.begin_play();
        assert_eq!(loaded.attempt().main, Some(bpm(180)), "{twentieths}");
        // Measure 1, 2 s to 4 s in the chart's 1× time.
        let practice = game::Practice {
            start: TimeUs(1_900 * MS),
            end: TimeUs(3_950 * MS),
            lead_in: TimeUs(1_000 * MS),
            initial_gauges: loaded.preset().gauges.iter().map(|g| g.start).collect(),
            repeat: true,
        };
        loaded.set_practice(Some(practice)).unwrap();
        loaded.begin_play();
        let round = loaded.attempt();
        assert_eq!(
            round.tempo.references().unwrap().main,
            game::AttemptTempo::prepare(&chart_at_120(), None)
                .references()
                .unwrap()
                .main,
            "{twentieths}: the section's own MAIN is 120"
        );
        assert_eq!(round.main, Some(bpm(180)), "{twentieths}");
        assert_eq!(round.speed, speed);
    }
}

/// A chart whose MAIN is 120 BPM.
fn chart_at_120() -> bms_model::Chart {
    bms_model::ChartBuilder::new(120_000)
        .tap(bms_model::Lane::new(1).unwrap(), TimeUs(1_000 * MS))
        .build()
        .unwrap()
}
