#![allow(dead_code)]

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use bms_model::{Lane, Speed, TimeUs};
use bms_parser::{LoadOptions, load_bms};
use eval::{
    Binding, ControlId, InputKind, InputStart, PhysicalInputEvent, SourceId, SourceProfile,
};
use library::{Contribution, Ingested, Library, PlayId, ScanOptions, ScanReport, Score, Verified};
use replay::{
    BuildProvenance, ChartRecord, DeviceKind, DeviceRecord, EndStatus, Incomplete, PlayRecord,
    PlayType, PresetRecord, ReceiveMethod, SourceRecord, Status, TransformRecord, Versions,
};

pub const MS: i64 = 1_000;

pub const CHART: &str = "#BPM 120\n#LNTYPE 1\n#00111:01\n#00211:01\n#00152:0101\n";

pub const RANDOM_CHART: &str = "#BPM 120\n#00111:01\n#00211:01\n#RANDOM 2\n#IF 1\n#00113:01\n\
     #ENDIF\n#IF 2\n#00113:0101\n#ENDIF\n";

pub const TOTALS_CHART: &str = "#BPM 120\n#LNTYPE 1\n#00111:01010101\n#00252:0100000000000001\n";

pub fn totals_hits(taps: [Option<i64>; 4], long: Option<i64>) -> Vec<PhysicalInputEvent> {
    let mut events = Vec::new();
    for (at, offset) in [2_000, 2_500, 3_000, 3_500].into_iter().zip(taps) {
        if let Some(o) = offset {
            events.push(key(1, (at + o) * MS, 1));
            events.push(key(1, (at + o + 50) * MS, 0));
        }
    }
    if let Some(o) = long {
        events.push(key(2, (4_000 + o) * MS, 1));
        events.push(key(2, 5_760 * MS, 0));
    }
    events.sort_by_key(|e| e.received);
    events
}

pub struct Fixture {
    pub dir: tempfile::TempDir,
    pub charts: PathBuf,
    pub records: PathBuf,
}

impl Fixture {
    pub fn new() -> Self {
        let dir = tempfile::Builder::new().prefix("bests").tempdir().unwrap();
        let charts = dir.path().join("charts");
        let records = dir.path().join("records");
        fs::create_dir_all(&charts).unwrap();
        Self {
            dir,
            charts,
            records,
        }
    }

    pub fn db(&self) -> PathBuf {
        self.dir.path().join("library.db")
    }

    pub fn open(&self) -> Library {
        Library::open(&self.db()).unwrap().0
    }

    pub fn reopen(&self) -> Library {
        let begun = std::time::Instant::now();
        loop {
            match Library::open(&self.db()) {
                Ok((lib, _)) => return lib,
                Err(library::LibraryError::AlreadyOpen { .. }) => {
                    assert!(begun.elapsed() < Duration::from_secs(60), "never released");
                    std::thread::sleep(Duration::from_millis(5));
                }
                Err(e) => panic!("{e}"),
            }
        }
    }

    pub fn chart(&self, name: &str, text: &str) -> PathBuf {
        let path = self.charts.join(name);
        fs::write(&path, text).unwrap();
        path
    }

    pub fn options(&self) -> ScanOptions {
        ScanOptions {
            records: Some(self.records.clone()),
            ..ScanOptions::default()
        }
    }

    pub fn pass(&self, lib: &Library) -> ScanReport {
        self.pass_with(lib, self.options())
    }

    pub fn pass_with(&self, lib: &Library, options: ScanOptions) -> ScanReport {
        lib.scan(std::slice::from_ref(&self.charts), options)
            .unwrap()
            .finish()
            .unwrap()
    }

    pub fn save_bytes(&self, record: &PlayRecord, name: &str, bytes: &[u8]) -> (String, PathBuf) {
        let hex = hex(&record.chart.identity.sha256);
        let dir = self.records.join(&hex);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join(name);
        fs::write(&path, bytes).unwrap();
        (format!("{hex}/{name}"), path)
    }

    pub fn save(&self, record: &PlayRecord, name: &str) -> (String, PathBuf) {
        self.save_bytes(record, name, &replay::encode(record))
    }

    pub fn live(&self, lib: &Library, rel: &str, text: &str, record: &PlayRecord) -> Ingested {
        let c = contribution(&self.records, rel, text, record);
        lib.best_writer().unwrap().ingest(&c).unwrap()
    }
}

pub fn contribution(records: &Path, rel: &str, text: &str, record: &PlayRecord) -> Contribution {
    let dir = tempfile::tempdir().unwrap();
    let replay::verify::RecordedChart { chart, assisted } =
        replay::verify::load_recorded(record, text.as_bytes(), dir.path()).unwrap();
    let re = replay::verify::evaluate_record(record, &chart, None).unwrap();
    let meta = fs::metadata(records.join(rel)).unwrap();
    let (size, mtime) = stamp(&meta);
    let preset = replay::verify::check_record(record).unwrap();
    Contribution::of(
        PlayId::of(rel.to_owned(), record, size, mtime),
        record,
        &Verified {
            assisted,
            completed: re.evaluation.completed,
        },
        &re.evaluation,
        &chart,
        &preset,
    )
}

pub fn stamp(meta: &fs::Metadata) -> (i64, i64) {
    let mtime = meta
        .modified()
        .unwrap()
        .duration_since(std::time::SystemTime::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    (
        i64::try_from(meta.len()).unwrap(),
        i64::try_from(mtime).unwrap(),
    )
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

pub fn key(n: u32, at: i64, value: i32) -> PhysicalInputEvent {
    PhysicalInputEvent {
        received: TimeUs(at),
        source: SourceId(0),
        kind: InputKind::Control {
            control: ControlId(n),
            value,
        },
    }
}

pub fn record_of(text: &str, seed: u64, events: Vec<PhysicalInputEvent>) -> PlayRecord {
    let dir = tempfile::tempdir().unwrap();
    let opts = LoadOptions {
        seed,
        ..LoadOptions::default()
    };
    let chart = load_bms(text.as_bytes(), dir.path(), &opts).unwrap().chart;
    let ln_mode = chart.ln_mode_in_effect(bms_model::LnMode::Ln);
    let finalized = eval::Evaluator::new(
        &chart,
        &rules::tapestry(),
        ln_mode,
        &profile(),
        &InputStart::default(),
        None,
        0,
    )
    .unwrap()
    .final_deadline();
    PlayRecord {
        assist: Default::default(),
        ln_mode,
        start_tuning: Some(replay::StartTuning::default()),
        versions: Versions {
            evaluator: rules::Implementation::STANDARD_VERSION,
            app: "test".to_owned(),
            provenance: BuildProvenance::Development,
        },
        chart: ChartRecord {
            identity: chart.identity,
            random_seed: seed,
            transform: TransformRecord {
                id: "passthrough".to_owned(),
                version: 1,
            },
        },
        preset: PresetRecord::of(&rules::tapestry()),
        session_policy: "default".to_owned(),
        devices: DeviceRecord {
            sources: vec![SourceRecord {
                kind: DeviceKind::Keyboard,
                receive: ReceiveMethod::Scripted,
                profile: profile().sources[0].clone(),
                axis_out_of_range: 0,
            }],
            audio_offset: TimeUs(0),
            display_offset: TimeUs(0),
            wake: replay::WakePolicy::Timer {
                heartbeat_us: 1_000,
            },
        },
        play_type: PlayType::Full,
        speed: Speed::NORMAL,
        start: InputStart {
            opened_at: TimeUs(0),
            held: Vec::new(),
        },
        events,
        arrivals: Vec::new(),
        status: Status {
            end: EndStatus::PlayedToEnd,
            finalized,
            incomplete: Incomplete::default(),
        },
    }
}

pub fn profile() -> eval::DeviceProfile {
    eval::DeviceProfile {
        sources: vec![SourceProfile {
            input_offset: TimeUs(0),
            bindings: (1..=7)
                .map(|n| Binding {
                    control: ControlId(n),
                    lane: Lane::new(u8::try_from(n).unwrap()).unwrap(),
                })
                .collect(),
            axes: Vec::new(),
        }],
    }
}

pub fn hits(late_ms: i64) -> Vec<PhysicalInputEvent> {
    let late = late_ms * MS;
    vec![
        key(1, 2_000 * MS + late, 1),
        key(2, 2_000 * MS + late, 1),
        key(1, 2_050 * MS + late, 0),
        key(2, 3_010 * MS, 0),
        key(1, 4_000 * MS + late, 1),
        key(1, 4_050 * MS + late, 0),
    ]
}

pub fn played(late_ms: i64) -> PlayRecord {
    record_of(CHART, 0, hits(late_ms))
}

pub fn score_of(lib: &Library, record: &PlayRecord) -> Option<Score> {
    lib.bests(&record.preset.sha256, bms_model::LnMode::Ln)
        .unwrap()
        .remove(&record.chart.identity.sha256)
}

pub type CountedRow = (String, Vec<u8>);
pub type ScoreRow = (Vec<u8>, i64, Option<i64>);

pub fn tables(db: &Path) -> (Vec<CountedRow>, Vec<ScoreRow>) {
    let conn = rusqlite::Connection::open(db).unwrap();
    let counted = conn
        .prepare("SELECT path, body_sha256 FROM counted ORDER BY path, body_sha256")
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    let scores = conn
        .prepare("SELECT chart_sha256, plays, best_ex FROM scores ORDER BY chart_sha256")
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    (counted, scores)
}

pub fn refused(db: &Path) -> Vec<String> {
    let conn = rusqlite::Connection::open(db).unwrap();
    conn.prepare("SELECT path FROM refused ORDER BY path")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
}

pub fn sql(db: &Path, sql: &str) {
    let conn = rusqlite::Connection::open(db).unwrap();
    conn.busy_timeout(Duration::from_secs(5)).unwrap();
    conn.execute_batch(sql).unwrap();
}
