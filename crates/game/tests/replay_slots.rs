use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use bms_model::TimeUs;
use game::{DataRoot, ReplaySlot, ReplaySlots, SlotError, SlotState};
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
