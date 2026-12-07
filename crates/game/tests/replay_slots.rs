mod common;

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use audio::{AudioEngine, MAX_VOICES, RecordingOutput, SimConfig, SimDevice};
use bms_model::{Speed, TimeUs};
use common::{MS, PERIOD, RATE};
use game::{
    DataRoot, LaneOptionSetting, Loaded, Parts, PlayReport, PlayScript, ReplaySlot, ReplaySlots,
    RunnerAudio, SessionConfig, SessionError, SlotError, SlotState,
};
use input::{ScriptedInput, SourceSet};
use replay::{
    BuildProvenance, ChartRecord, DeviceKind, DeviceRecord, EndStatus, Incomplete, PlayRecord,
    PlayType, PresetRecord, ReceiveMethod, SourceRecord, Status, Versions, WakePolicy,
};
use rules::Implementation;

const CHART: [u8; 32] = [0xab; 32];

fn one_name(_: &Path) -> Option<u64> {
    Some(1)
}

fn record(chart: [u8; 32]) -> PlayRecord {
    let preset = rules::tapestry();
    let profile = game::DeviceSettings::default().profile(&[input::DeviceKind::Keyboard], &[]);
    let mut chart_record = ChartRecord::default();
    chart_record.identity.sha256 = chart;
    chart_record.identity.loader_version = bms_parser::LOADER_VERSION;
    chart_record.transform = chart_transform::LaneOption::Random.transform_id().into();
    PlayRecord {
        start_tuning: Some(replay::StartTuning::default()),
        versions: Versions {
            evaluator: Implementation::STANDARD_VERSION,
            app: "0.0.0-test".to_owned(),
            provenance: BuildProvenance::Development,
        },
        chart: chart_record,
        preset: PresetRecord::of(&preset),
        session_policy: "default".to_owned(),
        devices: DeviceRecord {
            sources: vec![SourceRecord {
                kind: DeviceKind::Keyboard,
                receive: ReceiveMethod::RawInput,
                profile: profile.sources[0].clone(),
                axis_out_of_range: 0,
            }],
            audio_offset: TimeUs(0),
            display_offset: TimeUs(0),
            wake: WakePolicy::Timer {
                heartbeat_us: 1_000,
            },
        },
        play_type: PlayType::Full,
        speed: bms_model::Speed::NORMAL,
        start: eval::InputStart {
            opened_at: TimeUs(-1_000_000),
            held: Vec::new(),
        },
        events: Vec::new(),
        arrivals: Vec::new(),
        status: Status {
            end: EndStatus::PlayedToEnd,
            finalized: TimeUs(1_000_000),
            incomplete: Incomplete::default(),
        },
    }
}

fn store(root: &Path) -> ReplaySlots {
    ReplaySlots::new(DataRoot::new(root.to_owned()).replays(), one_name)
}

fn folder(root: &Path) -> PathBuf {
    root.join("replays").join("ab".repeat(32))
}

fn link_dir(link: &Path, target: &Path) {
    #[cfg(windows)]
    {
        let status = std::process::Command::new("cmd")
            .arg("/C")
            .arg("mklink")
            .arg("/J")
            .arg(link)
            .arg(target)
            .stdout(std::process::Stdio::null())
            .status()
            .unwrap();
        assert!(status.success());
    }
    #[cfg(unix)]
    std::os::unix::fs::symlink(target, link).unwrap();
}

fn link_file(link: &Path, target: &Path) -> Option<()> {
    #[cfg(windows)]
    let made = std::os::windows::fs::symlink_file(target, link);
    #[cfg(unix)]
    let made = std::os::unix::fs::symlink(target, link);
    match made {
        Ok(()) => Some(()),
        Err(e) if e.kind() == io::ErrorKind::PermissionDenied => None,
        Err(e) if cfg!(windows) && e.raw_os_error() == Some(1314) => None,
        Err(e) => panic!("cannot create a file link: {e}"),
    }
}

#[test]
fn each_slot_saves_its_record_atomically_under_the_replays_folder() {
    let dir = tempfile::tempdir().unwrap();
    let slots = store(dir.path());
    assert_eq!(slots.states(&CHART), [SlotState::Empty; 4]);
    let bytes = replay::encode(&record(CHART));
    for slot in ReplaySlot::ALL {
        slots.save(&CHART, slot, &bytes).unwrap();
        let path = folder(dir.path()).join(format!("slot-{}.tprl", slot.number()));
        assert_eq!(slots.path(&CHART, slot), path);
        assert_eq!(fs::read(&path).unwrap(), bytes);
    }
    let names: Vec<_> = fs::read_dir(folder(dir.path()))
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    assert_eq!(names.len(), 4, "no temporary file is left: {names:?}");
    assert_eq!(slots.states(&CHART), [SlotState::Held; 4]);
    let read = slots.read(&CHART, ReplaySlot::ALL[2]).unwrap();
    assert_eq!(read.record, record(CHART));
    assert_eq!(read.slot.number(), 3);

    let mut other = record(CHART);
    other.status.finalized = TimeUs(2_000_000);
    let replaced = replay::encode(&other);
    slots.save(&CHART, ReplaySlot::ALL[0], &replaced).unwrap();
    assert_eq!(
        fs::read(slots.path(&CHART, ReplaySlot::ALL[0])).unwrap(),
        replaced
    );
}

// Covers: T18
#[test]
fn a_link_at_a_slot_or_its_folder_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let slots = store(dir.path());
    let bytes = replay::encode(&record(CHART));
    let elsewhere = dir.path().join("elsewhere");
    fs::create_dir_all(&elsewhere).unwrap();
    let kept = elsewhere.join("kept.tprl");
    fs::write(&kept, b"kept").unwrap();

    fs::create_dir_all(folder(dir.path())).unwrap();
    let first = slots.path(&CHART, ReplaySlot::ALL[0]);
    link_dir(&first, &elsewhere);
    assert!(matches!(
        slots.save(&CHART, ReplaySlot::ALL[0], &bytes),
        Err(SlotError::Link(_))
    ));
    assert!(matches!(
        slots.read(&CHART, ReplaySlot::ALL[0]),
        Err(SlotError::Link(_))
    ));
    assert_eq!(slots.states(&CHART)[0], SlotState::Empty);

    let second = slots.path(&CHART, ReplaySlot::ALL[1]);
    if link_file(&second, &kept).is_some() {
        assert!(matches!(
            slots.save(&CHART, ReplaySlot::ALL[1], &bytes),
            Err(SlotError::Link(_))
        ));
        assert!(matches!(
            slots.read(&CHART, ReplaySlot::ALL[1]),
            Err(SlotError::Link(_))
        ));
    }
    assert_eq!(fs::read(&kept).unwrap(), b"kept");

    let other = [0xcd; 32];
    let other_folder = dir.path().join("replays").join("cd".repeat(32));
    link_dir(&other_folder, &elsewhere);
    assert!(matches!(
        slots.save(&other, ReplaySlot::ALL[0], &bytes),
        Err(SlotError::Link(_))
    ));
    assert!(!elsewhere.join("slot-1.tprl").exists());
    assert_eq!(slots.states(&other), [SlotState::Empty; 4]);
}

#[test]
fn a_slot_that_cannot_be_played_back_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let slots = store(dir.path());
    let [one, two, three, four] = ReplaySlot::ALL;
    assert_eq!(slots.read(&CHART, one).unwrap_err(), SlotError::Empty(1));

    slots.save(&CHART, one, b"TPRL not a record").unwrap();
    assert!(matches!(slots.read(&CHART, one), Err(SlotError::Decode(_))));

    slots
        .save(&CHART, two, &replay::encode(&record([0x11; 32])))
        .unwrap();
    assert_eq!(slots.read(&CHART, two).unwrap_err(), SlotError::OtherChart);

    let mut practice = record(CHART);
    practice.speed = bms_model::Speed::from_twentieths(30).unwrap();
    slots
        .save(&CHART, three, &replay::encode(&practice))
        .unwrap();
    assert_eq!(
        slots.read(&CHART, three).unwrap_err(),
        SlotError::NotFullPlay
    );

    let mut unknown = record(CHART);
    unknown.chart.transform.id = "sideways".to_owned();
    slots.save(&CHART, four, &replay::encode(&unknown)).unwrap();
    assert!(matches!(
        slots.read(&CHART, four),
        Err(SlotError::Verify(
            replay::verify::VerifyError::UnknownTransform { .. }
        ))
    ));
}

type Out = RecordingOutput<SimDevice>;

/// One note on each key in measure 1, and a `#RANDOM` choosing key 1's
/// second note or a note on key 2 in measure 2.
const RANDOM: &str = "#PLAYER 1\n#TITLE random\n#BPM 120\n#WAV01 a.wav\n\
                      #00111:0100000000000000\n#00112:0001000000000000\n\
                      #00113:0000010000000000\n#00114:0000000100000000\n\
                      #00115:0000000001000000\n#00118:0000000000010000\n\
                      #00119:0000000000000100\n#00116:0100010000000000\n\
                      #RANDOM 2\n#IF 1\n#00211:0001000000000000\n#ENDIF\n\
                      #IF 2\n#00212:0000010000000000\n#ENDIF\n";

const PLAIN: &str = "#PLAYER 1\n#TITLE plain\n#BPM 120\n#WAV01 a.wav\n\
                     #00111:0100000000000000\n#00112:0001000000000000\n\
                     #00113:0000010000000000\n#00114:0000000100000000\n\
                     #00115:0000000001000000\n#00118:0000000000010000\n\
                     #00119:0000000000000100\n#00116:0100010000000000\n";

fn config(seed: u64) -> SessionConfig {
    SessionConfig {
        lead_in: TimeUs(1_000 * MS),
        step: TimeUs(MS),
        start: TimeUs(0),
        effects: 4_096,
        seed,
        speed: Speed::NORMAL,
        app_version: "0.0.0-test".to_owned(),
        provenance: replay::BuildProvenance::Development,
        receive: replay::ReceiveMethod::Scripted,
        autoplay: None,
    }
}

fn steady(loaded: &Loaded) -> RunnerAudio<Out> {
    let chart = loaded.chart();
    let engine = AudioEngine::new(
        common::bank(chart),
        &chart.bgm,
        RATE,
        PERIOD,
        MAX_VOICES,
        64,
    )
    .unwrap();
    let device = SimDevice::new(SimConfig::steady(RATE, PERIOD, TimeUs(0)));
    RunnerAudio::new(engine, RecordingOutput::new(device, 0))
}

fn chart_file(root: &DataRoot, text: &str) -> PathBuf {
    let charts = root.path().join("charts");
    fs::create_dir_all(&charts).unwrap();
    let path = charts.join("chart.bms");
    fs::write(&path, text).unwrap();
    path
}

/// The player's own play of the chart at `path` with `option` and an input
/// offset of 4 ms: every note pressed, every fourth 30 ms late. Its saved
/// record's bytes.
fn recorded_play(root: &DataRoot, path: &Path, option: LaneOptionSetting) -> Vec<u8> {
    let mut settings = common::tapestry_settings(root);
    settings.player.lane_option = option;
    settings.device.input_offset_us = 4_000;
    let parts = Parts::standard(root, &settings.player);
    let loaded = Loaded::load(root.clone(), settings.clone(), path, config(7), parts).unwrap();
    let profile = settings
        .device
        .profile(&[input::DeviceKind::Keyboard], &[])
        .sources
        .remove(0);
    let mut events = input::autoplay(loaded.chart(), &profile).unwrap();
    for (i, e) in events.iter_mut().enumerate() {
        if i % 4 == 0 {
            e.received = TimeUs(e.received.0 + 30 * MS);
        }
    }
    events.sort_by_key(|e| e.received);
    let audio = steady(&loaded);
    let mut session = loaded.start(audio, SourceSet::new(common::sources()).unwrap());
    let report = session
        .play(PlayScript {
            input: ScriptedInput::from_log(
                &eval::InputStart::default(),
                &events,
                &[input::DeviceKind::Keyboard],
            ),
            commands: Vec::new(),
        })
        .unwrap();
    let saved = report.saved.unwrap().unwrap().path;
    fs::read(saved).unwrap()
}

/// The record's input fed again, as the input thread feeds a playback.
fn played_back(record: &PlayRecord) -> PlayScript {
    let kinds: Vec<input::DeviceKind> = record
        .devices
        .sources
        .iter()
        .map(|s| match s.kind {
            DeviceKind::Keyboard => input::DeviceKind::Keyboard,
            DeviceKind::Controller => input::DeviceKind::Controller,
        })
        .collect();
    PlayScript {
        input: ScriptedInput::from_log(&record.start, &record.events, &kinds),
        commands: Vec::new(),
    }
}

fn assert_plays_as_verified(text: &str, option: LaneOptionSetting) {
    let dir = tempfile::tempdir().unwrap();
    let root = DataRoot::new(dir.path().to_owned());
    let path = chart_file(&root, text);
    let bytes = recorded_play(&root, &path, option);
    let original = replay::decode(&bytes, &replay::DecodeLimits::STANDARD).unwrap();
    let chart = original.chart.identity.sha256;
    let slots = ReplaySlots::new(root.replays(), one_name);
    slots.save(&chart, ReplaySlot::ALL[1], &bytes).unwrap();
    let playback = Arc::new(slots.read(&chart, ReplaySlot::ALL[1]).unwrap());

    let verified_chart =
        replay::verify::load_recorded_chart(&original, text.as_bytes(), path.parent().unwrap())
            .unwrap();
    let verified = replay::verify::evaluate_record(&original, &verified_chart, None)
        .unwrap()
        .evaluation;

    // The player's settings since: another lane option and input offset,
    // and another seed at the choice; the playback takes none of them.
    let mut settings = common::tapestry_settings(&root);
    settings.player.lane_option = LaneOptionSetting::Mirror;
    settings.device.input_offset_us = -25_000;
    let parts = Parts::standard(&root, &settings.player);
    let loaded = Loaded::load_playback(
        root.clone(),
        settings,
        &path,
        (config(999), parts),
        Arc::clone(&playback),
    )
    .unwrap();
    assert_eq!(*loaded.chart(), verified_chart);
    assert!(loaded.attempt().replay);
    let audio = steady(&loaded);
    let mut session = loaded.start(audio, SourceSet::new(common::sources()).unwrap());
    let check = |report: &PlayReport| {
        assert!(report.saved.is_none(), "a playback saves nothing");
        assert!(report.best.is_none());
        let live = report.result.as_ref().unwrap().evaluation.as_ref().unwrap();
        assert_eq!(*live, verified);
        assert_eq!(report.tally, verified.tally);
        assert_eq!(report.live, verified.events);
        let record = report.record.as_ref().unwrap();
        assert_eq!(record.events, original.events);
        assert_eq!(record.chart, original.chart);
        assert_eq!(record.devices.profile(), original.devices.profile());
        assert_eq!(record.preset, original.preset);
    };
    check(&session.play(played_back(&original)).unwrap());
    // A retry plays the record again.
    check(&session.play(played_back(&original)).unwrap());
    let saved: Vec<_> = walk(&root.records());
    assert_eq!(
        saved.len(),
        1,
        "only the player's own play is saved: {saved:?}"
    );
}

fn walk(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    entries
        .flat_map(|e| {
            let path = e.unwrap().path();
            if path.is_dir() {
                walk(&path)
            } else {
                vec![path]
            }
        })
        .collect()
}

#[test]
fn a_playback_of_a_random_chart_under_a_lane_option_equals_its_verification() {
    assert_plays_as_verified(RANDOM, LaneOptionSetting::Random);
}

#[test]
fn a_playback_of_a_plain_chart_equals_its_verification() {
    assert_plays_as_verified(PLAIN, LaneOptionSetting::Off);
}

#[test]
fn a_playback_refuses_another_chart_and_an_autoplay_session() {
    let dir = tempfile::tempdir().unwrap();
    let root = DataRoot::new(dir.path().to_owned());
    let path = chart_file(&root, PLAIN);
    let bytes = recorded_play(&root, &path, LaneOptionSetting::Off);
    let record = replay::decode(&bytes, &replay::DecodeLimits::STANDARD).unwrap();
    let chart = record.chart.identity.sha256;
    let playback = Arc::new(game::playback(ReplaySlot::ALL[0], record, &chart).unwrap());
    let load = |config: SessionConfig| {
        let settings = common::tapestry_settings(&root);
        let parts = Parts::standard(&root, &settings.player);
        Loaded::load_playback(
            root.clone(),
            settings,
            &path,
            (config, parts),
            Arc::clone(&playback),
        )
        .map(drop)
    };
    let mut auto = config(1);
    auto.autoplay = Some(game::AutoKeySounds::Scheduled);
    assert!(matches!(load(auto), Err(SessionError::ReplayInAutoplay)));
    fs::write(&path, RANDOM).unwrap();
    assert!(matches!(load(config(1)), Err(SessionError::ReplayChart)));
}
