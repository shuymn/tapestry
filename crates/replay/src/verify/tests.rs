use bms_model::{Lane, LnMode, Speed, TimeUs};
use bms_parser::{LOADER_VERSION, LoadError, LoadOptions, load_bms};
use chart_transform::{ChartTransform, LaneOption, PASSTHROUGH, TransformId};
use eval::{
    Binding, ControlId, InputKind, InputStart, PhysicalInputEvent, SourceId, SourceProfile,
};
use rules::{CanonicalError, RulePreset, Window};
use sha2::{Digest, Sha256};
use tempfile::TempDir;

use super::{
    Coverage, VerifyError, admit, batch_bytes, check_record, evaluate_record, load_recorded,
    load_recorded_chart, transformed,
};
use crate::{
    BuildProvenance, ChartRecord, DecodeError, DecodeLimits, DeviceKind, DeviceRecord, EndStatus,
    Incomplete, PlayRecord, PlayType, PresetRecord, ReceiveMethod, SourceRecord, Status,
    TransformRecord, Versions, decode, encode,
};

const CHART: &str = "#BPM 120\n#WAV01 a.wav\n#00111:01\n#00211:01\n";

const MS: i64 = 1_000;

fn key(n: u32, at: i64, value: i32) -> PhysicalInputEvent {
    PhysicalInputEvent {
        received: TimeUs(at),
        source: SourceId(0),
        kind: InputKind::Control {
            control: ControlId(n),
            value,
        },
    }
}

fn press(at: i64, value: i32) -> PhysicalInputEvent {
    key(1, at, value)
}

fn played() -> (TempDir, PlayRecord) {
    played_from(CHART, 0, 0)
}

fn played_from(text: &str, seed: u64, offset: i64) -> (TempDir, PlayRecord) {
    let dir = tempfile::tempdir().unwrap();
    let opts = LoadOptions {
        seed,
        ..LoadOptions::default()
    };
    let chart = load_bms(text.as_bytes(), dir.path(), &opts).unwrap().chart;
    let record = PlayRecord {
        ln_mode: bms_model::LnMode::Ln,
        assist: bms_model::AssistOptions::NONE,
        start_tuning: Some(crate::StartTuning::default()),
        versions: Versions {
            evaluator: rules::Implementation::STANDARD_VERSION,
            app: "test".to_owned(),
            provenance: BuildProvenance::Development,
        },
        chart: ChartRecord {
            identity: chart.identity,
            random_seed: seed,
            transform: TransformRecord::from(PASSTHROUGH),
        },
        preset: PresetRecord::of(&rules::tapestry()),
        session_policy: "default".to_owned(),
        devices: DeviceRecord {
            sources: vec![SourceRecord {
                kind: DeviceKind::Keyboard,
                receive: ReceiveMethod::Scripted,
                profile: SourceProfile {
                    input_offset: TimeUs(offset),
                    bindings: (1..=7)
                        .map(|n| Binding {
                            control: ControlId(n),
                            lane: Lane::new(u8::try_from(n).unwrap()).unwrap(),
                        })
                        .collect(),
                    axes: Vec::new(),
                },
                axis_out_of_range: 0,
            }],
            audio_offset: TimeUs(0),
            display_offset: TimeUs(0),
            wake: crate::WakePolicy::Timer {
                heartbeat_us: 1_000,
            },
        },
        play_type: PlayType::Full,
        speed: Speed::NORMAL,
        start: InputStart {
            opened_at: TimeUs(0),
            held: Vec::new(),
        },
        events: vec![
            press(2_000 * MS + offset, 1),
            press(2_050 * MS + offset, 0),
            press(4_000 * MS + offset, 1),
            press(4_050 * MS + offset, 0),
        ],
        arrivals: Vec::new(),
        status: Status {
            end: EndStatus::PlayedToEnd,
            finalized: TimeUs(4_180 * MS),
            incomplete: Incomplete::default(),
        },
    };
    (dir, record)
}

fn with_preset_bytes(mut record: PlayRecord, bytes: Vec<u8>) -> PlayRecord {
    record.preset.sha256 = Sha256::digest(&bytes).into();
    record.preset.canonical_bytes = bytes;
    record
}

const UNLOADABLE: &[u8] = b"#LNTYPE 2\n#00111:01\n";

fn long_note(header: &str) -> String {
    format!("#BPM 120\n#LNTYPE 1\n{header}#WAV01 a.wav\n#00151:0101\n")
}

fn charge_play(header: &str, mode: LnMode) -> (TempDir, PlayRecord, String) {
    let text = long_note(header);
    let (dir, mut record) = played_from(&text, 0, 0);
    record.ln_mode = mode;
    record.events = vec![press(2_000 * MS, 1), press(3_000 * MS, 0)];
    record.status.finalized = TimeUs(3_250 * MS);
    (dir, record, text)
}

#[test]
fn a_charge_note_record_verifies_and_evaluates_in_its_mode() {
    for mode in [LnMode::Cn, LnMode::Hcn] {
        let (dir, record, text) = charge_play("", mode);
        let chart = load_recorded_chart(&record, text.as_bytes(), dir.path()).unwrap();
        let r = evaluate_record(&record, &chart, None).unwrap();
        assert_eq!(r.coverage, Coverage::Recorded, "{mode:?}");
        assert!(r.evaluation.completed, "{mode:?}");
        assert_eq!(r.evaluation.tally.counts.perfect, 2, "{mode:?}");
    }
    let (dir, record, text) = charge_play("", LnMode::Ln);
    let chart = load_recorded_chart(&record, text.as_bytes(), dir.path()).unwrap();
    let r = evaluate_record(&record, &chart, None).unwrap();
    assert_eq!(r.evaluation.tally.counts.perfect, 1);
}

#[test]
fn a_record_whose_ln_mode_the_chart_contradicts_is_refused() {
    let (dir, record, text) = charge_play("#LNMODE 3\n", LnMode::Cn);
    assert_eq!(
        load_recorded_chart(&record, text.as_bytes(), dir.path()),
        Err(VerifyError::LnModeMismatch {
            recorded: LnMode::Cn,
            in_effect: LnMode::Hcn
        })
    );
    let (dir, mut record) = played();
    record.ln_mode = LnMode::Hcn;
    assert_eq!(
        load_recorded_chart(&record, CHART.as_bytes(), dir.path()),
        Err(VerifyError::LnModeMismatch {
            recorded: LnMode::Hcn,
            in_effect: LnMode::Ln
        })
    );
}

#[test]
fn a_recorded_play_verifies_and_evaluates_as_played() {
    let (dir, record) = played();
    let chart = load_recorded_chart(&record, CHART.as_bytes(), dir.path()).unwrap();
    let r = evaluate_record(&record, &chart, None).unwrap();
    assert!(r.as_played);
    assert_eq!(r.coverage, Coverage::Recorded);
    assert!(r.evaluation.completed);
    assert_eq!(r.evaluation.tally.counts.perfect, 2);
}

#[test]
fn decode_checks_precede_verify_checks() {
    let (_dir, record) = played();
    let mut other = record.clone();
    other.versions.evaluator = 6;
    let decoded = decode(&encode(&other), &DecodeLimits::STANDARD).unwrap();
    assert_eq!(
        load_recorded_chart(&decoded, UNLOADABLE, std::path::Path::new("missing")),
        Err(VerifyError::UnsupportedEvaluator(6))
    );
    other.preset.sha256[0] ^= 1;
    assert_eq!(
        decode(&encode(&other), &DecodeLimits::STANDARD),
        Err(DecodeError::PresetHashMismatch)
    );
}

#[test]
fn refuses_another_evaluator_before_loading() {
    let (dir, record) = played();
    let chart = load_recorded_chart(&record, CHART.as_bytes(), dir.path()).unwrap();
    for version in [4, 6] {
        let mut other = record.clone();
        other.versions.evaluator = version;
        other.preset.canonical_bytes.clear();
        other.chart.identity.loader_version = LOADER_VERSION + 1;
        let refused = VerifyError::UnsupportedEvaluator(version);
        assert_eq!(
            load_recorded_chart(&other, UNLOADABLE, dir.path()),
            Err(refused.clone())
        );
        assert_eq!(
            evaluate_record(&other, &chart, Some(&rules::tapestry())).map(|_| ()),
            Err(refused)
        );
    }
}

#[test]
fn old_preset_copy_is_refused_even_with_an_override() {
    let (dir, record) = played();
    let chart = load_recorded_chart(&record, CHART.as_bytes(), dir.path()).unwrap();
    let mut bytes = record.preset.canonical_bytes.clone();
    bytes[0] -= 1;
    let old = u64::from(bytes[0]);
    let other = with_preset_bytes(record, bytes);
    let refused = VerifyError::PresetCopy(CanonicalError::UnsupportedVersion(old));
    let tapestry = rules::tapestry();
    for preset_override in [None, Some(&tapestry)] {
        assert_eq!(
            evaluate_record(&other, &chart, preset_override).map(|_| ()),
            Err(refused.clone())
        );
    }
    let mut other = other;
    other.chart.identity.loader_version = LOADER_VERSION + 1;
    assert_eq!(
        load_recorded_chart(&other, UNLOADABLE, dir.path()),
        Err(refused)
    );
}

fn encoding_4(bytes: &[u8]) -> Vec<u8> {
    let mut other = rules::tapestry();
    other.headers = rules::HeaderPolicy::DefExRankFirst;
    let tag = bytes
        .iter()
        .zip(other.canonical_bytes())
        .position(|(&a, b)| a != b)
        .unwrap();
    let mut old = bytes.to_vec();
    old.remove(tag);
    assert_eq!(
        u64::from(old[0]),
        rules::CANONICAL_VERSION,
        "the current encoding"
    );
    old[0] = 4;
    old
}

fn verify(
    record: &PlayRecord,
    dir: &std::path::Path,
    preset_override: Option<&RulePreset>,
) -> Result<(), VerifyError> {
    let chart = load_recorded_chart(record, CHART.as_bytes(), dir)?;
    evaluate_record(record, &chart, preset_override).map(|_| ())
}

#[test]
fn record_before_the_header_model_is_refused_at_its_first_failing_check() {
    let (dir, record) = played();
    let chart = load_recorded_chart(&record, CHART.as_bytes(), dir.path()).unwrap();
    let bytes = encoding_4(&record.preset.canonical_bytes);
    let mut old = with_preset_bytes(record, bytes);
    old.chart.identity.loader_version = 6;
    old.chart.identity.resolved_hash[0] ^= 1;
    let old = decode(&encode(&old), &DecodeLimits::STANDARD).unwrap();
    let refused = VerifyError::PresetCopy(CanonicalError::UnsupportedVersion(4));
    let style = rules::beatoraja_style();
    for preset_override in [None, Some(&rules::tapestry()), Some(&style)] {
        assert_eq!(
            verify(&old, dir.path(), preset_override),
            Err(refused.clone())
        );
        assert_eq!(
            evaluate_record(&old, &chart, preset_override).map(|_| ()),
            Err(refused.clone())
        );
    }
    assert_eq!(
        load_recorded_chart(&old, UNLOADABLE, dir.path()),
        Err(refused)
    );
}

#[test]
fn refuses_loader_version_6_with_current_fields() {
    let (dir, record) = played();
    let mut old = record;
    old.chart.identity.loader_version = 6;
    let refused = VerifyError::UnsupportedLoader(6);
    let style = rules::beatoraja_style();
    for preset_override in [None, Some(&rules::tapestry()), Some(&style)] {
        assert_eq!(
            verify(&old, dir.path(), preset_override),
            Err(refused.clone())
        );
    }
    assert_eq!(
        load_recorded_chart(&old, UNLOADABLE, dir.path()),
        Err(refused)
    );
}

#[test]
fn refuses_another_loader_version() {
    let (dir, record) = played();
    for version in [LOADER_VERSION - 1, LOADER_VERSION + 1] {
        let mut other = record.clone();
        other.chart.identity.loader_version = version;
        assert_eq!(
            load_recorded_chart(&other, CHART.as_bytes(), dir.path()),
            Err(VerifyError::UnsupportedLoader(version))
        );
        assert_eq!(
            load_recorded_chart(&other, UNLOADABLE, dir.path()),
            Err(VerifyError::UnsupportedLoader(version))
        );
    }
}

#[test]
fn refuses_a_chart_that_does_not_load() {
    let (dir, mut record) = played();
    record.chart.identity.resolved_hash[0] ^= 1;
    record.chart.transform.id = "flip".to_owned();
    let refused = load_recorded_chart(&record, UNLOADABLE, dir.path());
    assert!(
        matches!(
            refused,
            Err(VerifyError::Load(LoadError::Unsupported { .. }))
        ),
        "{refused:?}"
    );
}

#[test]
fn refuses_another_resolved_chart() {
    let (dir, record) = played();
    let moved = "#BPM 120\n#WAV01 a.wav\n#00111:01\n#00311:01\n";
    assert_eq!(
        load_recorded_chart(&record, moved.as_bytes(), dir.path()),
        Err(VerifyError::ResolvedChartMismatch)
    );
    let mut other = record;
    other.chart.transform.id = "flip".to_owned();
    assert_eq!(
        load_recorded_chart(&other, moved.as_bytes(), dir.path()),
        Err(VerifyError::ResolvedChartMismatch)
    );
}

#[test]
fn refuses_an_unknown_transform() {
    let (dir, record) = played();
    for (id, version) in [
        ("flip", 1),
        ("mirror", 2),
        ("s-random", 0),
        ("passthrough", 2),
        ("passthrough", 0),
    ] {
        let mut other = record.clone();
        other.chart.transform = TransformRecord {
            id: id.to_owned(),
            version,
        };
        assert_eq!(
            load_recorded_chart(&other, CHART.as_bytes(), dir.path()),
            Err(VerifyError::UnknownTransform {
                id: id.to_owned(),
                version
            })
        );
    }
}

struct ReversesKey1;

impl ChartTransform for ReversesKey1 {
    fn id(&self) -> TransformId {
        TransformId {
            id: "reverses-key-1",
            version: 1,
        }
    }

    fn apply(&self, mut chart: bms_model::Chart, _seed: u64) -> bms_model::Chart {
        chart.lanes[Lane::new(1).unwrap().index()].reverse();
        chart
    }
}

#[test]
fn refuses_a_transformed_chart_that_breaks_an_invariant() {
    let dir = tempfile::tempdir().unwrap();
    let chart = load_bms(CHART.as_bytes(), dir.path(), &LoadOptions::default())
        .unwrap()
        .chart;
    assert!(transformed(&LaneOption::Mirror, chart.clone(), 0).is_ok());
    assert!(matches!(
        transformed(&ReversesKey1, chart, 0),
        Err(VerifyError::InvalidTransformedChart(_))
    ));
}

const KEYS_CHART: &str = "#BPM 120\n#WAV01 a.wav\n#00111:01\n#00212:01\n#00311:01\n#00313:01\n";

fn played_under(option: LaneOption, seed: u64) -> (TempDir, PlayRecord, bms_model::Chart) {
    let (dir, mut record) = played_from(KEYS_CHART, seed, 0);
    let loaded = load_bms(
        KEYS_CHART.as_bytes(),
        dir.path(),
        &LoadOptions {
            seed,
            ..LoadOptions::default()
        },
    )
    .unwrap()
    .chart;
    let chart = option.apply(loaded, seed);
    let mut events = Vec::new();
    for (n, notes) in chart.lanes.iter().enumerate().skip(1) {
        for note in notes {
            let n = u32::try_from(n).unwrap();
            events.push(key(n, note.time.0, 1));
            events.push(key(n, note.time.0 + 50 * MS, 0));
        }
    }
    events.sort_by_key(|e| e.received);
    record.events = events;
    record.chart.transform = TransformRecord::from(option.id());
    record.status.finalized = TimeUs(6_180 * MS);
    (dir, record, chart)
}

#[test]
fn a_lane_option_s_record_verifies_on_its_transformed_chart() {
    for option in LaneOption::ALL {
        for seed in [0, 1, 7, u64::MAX] {
            let (dir, record, played) = played_under(option, seed);
            let chart = load_recorded_chart(&record, KEYS_CHART.as_bytes(), dir.path()).unwrap();
            assert_eq!(chart, played, "{option:?} seed {seed}");
            let r = evaluate_record(&record, &chart, None).unwrap();
            assert!(r.as_played);
            assert_eq!(
                r.evaluation.tally.counts.perfect, 4,
                "{option:?} seed {seed}"
            );
        }
    }
    let (_, _, mirrored) = played_under(LaneOption::Mirror, 0);
    assert_eq!(mirrored.lanes[7].len(), 2);
    assert!(mirrored.lanes[1].is_empty());
}

const ASSIST_CHART: &str = "#BPM 120
#LNTYPE 1
#WAV01 a.wav
#00151:0101
#00203:F0
#002D2:0001
#00313:01
";

fn assisted_play(assist: bms_model::AssistOptions) -> (TempDir, PlayRecord) {
    let (dir, mut record) = played_from(ASSIST_CHART, 0, 0);
    record.ln_mode = LnMode::Cn;
    record.assist = assist;
    record.events = vec![
        press(2_000 * MS, 1),
        press(2_050 * MS, 0),
        key(3, 5_000 * MS, 1),
        key(3, 5_050 * MS, 0),
    ];
    record.status.finalized = TimeUs(5_400 * MS);
    (dir, record)
}

#[test]
fn an_assisted_record_verifies_on_its_assisted_chart() {
    let assist = bms_model::AssistOptions {
        legacy_note: true,
        no_mine: true,
        constant: true,
        ..bms_model::AssistOptions::NONE
    };
    let (dir, record) = assisted_play(assist);
    let loaded = load_bms(ASSIST_CHART.as_bytes(), dir.path(), &LoadOptions::default())
        .unwrap()
        .chart;
    let recorded = load_recorded(&record, ASSIST_CHART.as_bytes(), dir.path()).unwrap();
    assert!(recorded.assisted);
    assert_eq!(recorded.chart, assist.apply(loaded).unwrap());
    let chart = &recorded.chart;
    assert!(
        chart
            .lanes
            .iter()
            .flatten()
            .all(|n| n.kind == bms_model::NoteKind::Tap)
    );
    let meta = chart.timeline.meta();
    assert_eq!(meta.min, meta.max);
    let r = evaluate_record(&record, chart, None).unwrap();
    assert!(r.as_played && r.evaluation.completed);
    assert_eq!(r.evaluation.tally.counts.perfect, 2);
    assert_eq!(r.evaluation.tally.counts.poor, 0);

    let (dir, plain) = assisted_play(bms_model::AssistOptions::NONE);
    let recorded = load_recorded(&plain, ASSIST_CHART.as_bytes(), dir.path()).unwrap();
    assert!(!recorded.assisted);
    let r = evaluate_record(&plain, &recorded.chart, None).unwrap();
    assert_eq!(r.evaluation.tally.counts.perfect, 2);
    assert_eq!(r.evaluation.tally.counts.poor, 1);
}

#[test]
fn an_expand_judge_record_evaluates_with_the_widened_windows() {
    let graded = |expand_judge| {
        let (dir, mut record) = played();
        record.assist.expand_judge = expand_judge;
        for e in &mut record.events {
            e.received.0 += 70 * MS;
        }
        let recorded = load_recorded(&record, CHART.as_bytes(), dir.path()).unwrap();
        assert_eq!(recorded.assisted, expand_judge);
        assert!(batch_bytes(&record, &recorded.chart, &rules::tapestry()).is_ok());
        let counts = evaluate_record(&record, &recorded.chart, None)
            .unwrap()
            .evaluation
            .tally
            .counts;
        (counts.perfect, counts.good)
    };
    assert_eq!(graded(false), (0, 2));
    assert_eq!(graded(true), (2, 0));
}

#[test]
fn edited_file_resolving_the_same_chart_verifies() {
    let (dir, record) = played();
    let edited = format!("; edited\r\n{CHART}\n\n");
    let chart = load_recorded_chart(&record, edited.as_bytes(), dir.path()).unwrap();
    assert_ne!(chart.identity.sha256, record.chart.identity.sha256);
    assert_eq!(
        chart.identity.resolved_hash,
        record.chart.identity.resolved_hash
    );
    assert!(evaluate_record(&record, &chart, None).unwrap().as_played);
}

#[test]
fn an_override_is_a_what_if_and_its_own_copy_is_as_played() {
    let (dir, record) = played();
    let chart = load_recorded_chart(&record, CHART.as_bytes(), dir.path()).unwrap();
    let mut wide = rules::tapestry();
    wide.tables.keys.windows.bad = Window::symmetric(220 * MS);
    let r = evaluate_record(&record, &chart, Some(&wide)).unwrap();
    assert!(!r.as_played);
    assert_eq!(r.coverage, Coverage::NoInputAfter(TimeUs(4_180 * MS)));
    let own = RulePreset::from_canonical_bytes(&record.preset.canonical_bytes).unwrap();
    assert!(
        evaluate_record(&record, &chart, Some(&own))
            .unwrap()
            .as_played
    );
}

#[test]
fn verify_errors_say_what_was_refused() {
    let cases = [
        (
            VerifyError::UnsupportedEvaluator(5),
            "the record was made by evaluator version 5, which this build does not run",
        ),
        (
            VerifyError::UnsupportedLoader(7),
            "the record was made by loader version 7, which this build does not run",
        ),
        (
            VerifyError::ResolvedChartMismatch,
            "the chart resolves to another chart than the record's",
        ),
        (
            VerifyError::UnknownTransform {
                id: "mirror".to_owned(),
                version: 2,
            },
            "the record's chart transform \"mirror\" version 2 is unknown",
        ),
        (
            VerifyError::InvalidTransformedChart(bms_model::ModelError::Overflow),
            "the transformed chart is invalid",
        ),
    ];
    for (e, message) in cases {
        assert_eq!(e.to_string(), message);
    }
}

#[test]
fn what_if_ignores_input_recorded_after_the_watermark() {
    let (dir, mut record) = played();
    let chart = load_recorded_chart(&record, CHART.as_bytes(), dir.path()).unwrap();
    record.events.truncate(2);
    record
        .events
        .extend([press(4_200 * MS, 1), press(4_250 * MS, 0)]);
    let as_played = evaluate_record(&record, &chart, None).unwrap();
    assert_eq!(as_played.evaluation.tally.counts.poor, 1);
    let mut wide = rules::tapestry();
    wide.tables.keys.windows.bad = Window::symmetric(220 * MS);
    let r = evaluate_record(&record, &chart, Some(&wide)).unwrap();
    assert_eq!(r.coverage, Coverage::NoInputAfter(TimeUs(4_180 * MS)));
    let counts = r.evaluation.tally.counts;
    assert_eq!((counts.perfect, counts.bad, counts.poor), (1, 0, 1));
}

fn bad_edge(ms: i64) -> RulePreset {
    let mut p = rules::tapestry();
    p.tables.keys.windows.bad = Window::symmetric(ms * MS);
    p
}

#[test]
fn what_if_stops_at_its_own_final_deadline() {
    let (dir, mut record) = played();
    let chart = load_recorded_chart(&record, CHART.as_bytes(), dir.path()).unwrap();
    record
        .events
        .extend([press(4_120 * MS, 1), press(4_140 * MS, 0)]);
    let as_played = evaluate_record(&record, &chart, None).unwrap();
    assert_eq!(as_played.evaluation.tally.empty_poor, 1);
    let r = evaluate_record(&record, &chart, Some(&bad_edge(110))).unwrap();
    assert!(r.evaluation.completed);
    assert_eq!(r.coverage, Coverage::Recorded);
    let tally = r.evaluation.tally;
    assert_eq!(
        (tally.counts.perfect, tally.empty_poor, tally.bp),
        (2, 0, 0)
    );
    assert!(
        r.evaluation
            .events
            .iter()
            .all(|e| e.time <= TimeUs(4_110 * MS))
    );
}

#[test]
fn what_if_keeps_input_up_to_the_watermark_in_evaluation_time() {
    let text = format!("{CHART}#00212:01\n#00213:01\n#00214:01\n");
    let offset = 5 * MS;
    let (dir, mut record) = played_from(&text, 0, offset);
    let chart = load_recorded_chart(&record, text.as_bytes(), dir.path()).unwrap();
    let w = record.status.finalized.0;
    for (n, t) in [(2, w - 1), (3, w), (4, w + 1)] {
        record.events.push(key(n, t + offset, 1));
    }
    let r = evaluate_record(&record, &chart, Some(&bad_edge(220))).unwrap();
    let judged: Vec<_> = r
        .evaluation
        .events
        .iter()
        .filter_map(|e| match e.kind {
            eval::JudgeEventKind::Judged { lane, judgment, .. } if lane.index() >= 2 => {
                Some((lane.index(), judgment))
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        judged,
        [
            (2, rules::Judgment::Bad),
            (3, rules::Judgment::Bad),
            (4, rules::Judgment::Poor)
        ]
    );
}

#[test]
fn the_load_uses_the_recorded_seed() {
    let text = format!("{CHART}#RANDOM 2\n#IF 1\n#00112:01\n#ENDIF\n#IF 2\n#00113:01\n#ENDIF\n");
    let dir = tempfile::tempdir().unwrap();
    let resolved = |seed| {
        let opts = LoadOptions {
            seed,
            ..LoadOptions::default()
        };
        load_bms(text.as_bytes(), dir.path(), &opts)
            .unwrap()
            .chart
            .identity
            .resolved_hash
    };
    let seed = (1..64).find(|&s| resolved(s) != resolved(0)).unwrap();
    let other = (0..64).find(|&s| resolved(s) != resolved(seed)).unwrap();
    let (dir, record) = played_from(&text, seed, 0);
    let chart = load_recorded_chart(&record, text.as_bytes(), dir.path()).unwrap();
    assert_eq!(chart.identity.resolved_hash, resolved(seed));
    let mut reseeded = record;
    reseeded.chart.random_seed = other;
    assert_eq!(
        load_recorded_chart(&reseeded, text.as_bytes(), dir.path()),
        Err(VerifyError::ResolvedChartMismatch)
    );
}

#[test]
fn final_deadline_has_one_source() {
    let text = format!("{CHART}#00216:01\n");
    let (dir, record) = played_from(&text, 0, 0);
    let chart = load_recorded_chart(&record, text.as_bytes(), dir.path()).unwrap();
    let style = rules::beatoraja_style();
    let scratch_miss = TimeUs(4_217_500);
    let device = record.devices.profile();
    let song_end = |e: &eval::Evaluation| {
        e.events
            .iter()
            .filter(|ev| ev.kind == eval::JudgeEventKind::SongEnd)
            .map(|ev| ev.time)
            .collect::<Vec<_>>()
    };
    let input = eval::EvalInput {
        ln_mode: bms_model::LnMode::Ln,
        events: Vec::new(),
        device: device.clone(),
        start: InputStart::default(),
        finalized: None,
        section: None,
    };
    let done = eval::evaluate(&chart, &input, &style).unwrap();
    assert!(done.completed);
    assert_eq!(song_end(&done), [scratch_miss]);
    let r = evaluate_record(&record, &chart, Some(&style)).unwrap();
    assert!(r.evaluation.completed);
    assert_eq!(song_end(&r.evaluation), [scratch_miss]);
    assert_eq!(r.coverage, Coverage::NoInputAfter(TimeUs(4_180 * MS)));
    let section = eval::Section {
        start: TimeUs(0),
        end: TimeUs(5_000 * MS),
        lead_in: TimeUs(0),
        initial_gauges: style.gauges.iter().map(|g| g.start).collect(),
    };
    let start = InputStart::default();
    let probe = eval::Evaluator::new(
        &chart,
        &style,
        bms_model::LnMode::Ln,
        &device,
        &start,
        Some(&section),
        0,
    )
    .unwrap();
    assert_eq!(probe.final_deadline(), scratch_miss);
}

#[test]
fn what_if_under_lr2_style_completes() {
    let (dir, mut record) = played();
    record.preset = PresetRecord::of(&rules::beatoraja_style());
    let chart = load_recorded_chart(&record, CHART.as_bytes(), dir.path()).unwrap();
    let lr2 = rules::lr2_style();
    let song_end = |e: &eval::Evaluation| {
        e.events
            .iter()
            .filter(|ev| ev.kind == eval::JudgeEventKind::SongEnd)
            .map(|ev| ev.time)
            .collect::<Vec<_>>()
    };
    let r = evaluate_record(&record, &chart, Some(&lr2)).unwrap();
    assert!(!r.as_played);
    assert!(r.evaluation.completed);
    assert_eq!(song_end(&r.evaluation), [TimeUs(4_200 * MS)]);
    assert_eq!(r.coverage, Coverage::NoInputAfter(TimeUs(4_180 * MS)));
    assert_eq!(r.evaluation.tally.counts.perfect, 2);
}

#[test]
fn the_load_uses_the_recorded_speed() {
    let (dir, mut record) = played();
    let opts = LoadOptions {
        speed: Speed::SLOWEST,
        ..LoadOptions::default()
    };
    let half = load_bms(CHART.as_bytes(), dir.path(), &opts).unwrap().chart;
    assert_eq!(
        half.identity.resolved_hash,
        record.chart.identity.resolved_hash
    );
    assert_ne!(half.identity.played_hash, record.chart.identity.played_hash);
    record.chart.identity = half.identity;
    record.speed = Speed::SLOWEST;
    for e in &mut record.events {
        e.received = TimeUs(e.received.0 * 2);
    }
    record.status.finalized = TimeUs(8_180 * MS);
    let chart = load_recorded_chart(&record, CHART.as_bytes(), dir.path()).unwrap();
    let times: Vec<i64> = chart.lanes[1].iter().map(|n| n.time.0).collect();
    assert_eq!(times, [4_000 * MS, 8_000 * MS]);
    let r = evaluate_record(&record, &chart, None).unwrap();
    assert_eq!(r.evaluation.tally.counts.perfect, 2);
    record.speed = Speed::NORMAL;
    assert_eq!(
        load_recorded_chart(&record, CHART.as_bytes(), dir.path()),
        Err(VerifyError::PlayedChartMismatch)
    );
}

#[test]
fn refuses_a_chart_that_resolves_alike_but_plays_otherwise_at_the_speed() {
    let text = |slots: usize, index: usize| {
        let line: String = (0..slots)
            .map(|i| if i == index { "01" } else { "00" })
            .collect();
        format!(
            "#BPM 149.999999999789120000\n#WAV01 a.wav\n#00002:0.625003437499121328\n\
             #00102:0.000000000000000001\n#00111:{line}\n"
        )
    };
    let (played_text, edited) = (text(1500, 751), text(3751, 1878));
    let dir = tempfile::tempdir().unwrap();
    let load = |text: &str, speed| {
        let opts = LoadOptions {
            speed,
            ..LoadOptions::default()
        };
        load_bms(text.as_bytes(), dir.path(), &opts).unwrap().chart
    };
    let (one, edited_one) = (
        load(&played_text, Speed::NORMAL),
        load(&edited, Speed::NORMAL),
    );
    assert_eq!(
        one.identity.resolved_hash,
        edited_one.identity.resolved_hash
    );
    assert_eq!(one.scroll, edited_one.scroll);
    let (half, edited_half) = (
        load(&played_text, Speed::SLOWEST),
        load(&edited, Speed::SLOWEST),
    );
    assert_eq!(half.lanes[1][0].time, TimeUs(2_000_011));
    assert_eq!(edited_half.lanes[1][0].time, TimeUs(2_000_010));
    let (_, mut record) = played();
    record.speed = Speed::SLOWEST;
    record.chart.identity = half.identity.clone();
    record.events = vec![press(2_020_011, 1), press(2_070_011, 0)];
    record.status.finalized = TimeUs(2_400_000);
    let first = |chart: &bms_model::Chart| {
        let r = evaluate_record(&record, chart, None).unwrap();
        r.evaluation.events.iter().find_map(|e| match e.kind {
            eval::JudgeEventKind::Judged { judgment, .. } => Some(judgment),
            _ => None,
        })
    };
    assert_eq!(first(&half), Some(rules::Judgment::Perfect));
    assert_eq!(first(&edited_half), Some(rules::Judgment::Great));
    let chart = load_recorded_chart(&record, played_text.as_bytes(), dir.path()).unwrap();
    assert_eq!(chart, half);
    assert_eq!(
        load_recorded_chart(&record, edited.as_bytes(), dir.path()),
        Err(VerifyError::PlayedChartMismatch)
    );
}

fn as_round(
    mut record: PlayRecord,
    start: i64,
    end: i64,
    gauges: &[(&str, rules::GaugeValue)],
) -> PlayRecord {
    record.play_type = PlayType::SectionRepeat(crate::Practice {
        start: TimeUs(start),
        end: TimeUs(end),
        lead_in: TimeUs(1_000 * MS),
        attempt: 1,
        initial_gauges: gauges
            .iter()
            .map(|&(id, value)| crate::InitialGauge {
                id: id.to_owned(),
                value,
            })
            .collect(),
    });
    record
}

fn pct(n: i64) -> rules::GaugeValue {
    rules::GaugeValue(n * rules::GaugeValue::PERCENT)
}

#[test]
fn what_if_transfers_initial_gauges_by_id() {
    let (dir, record) = played();
    let held = [("normal", pct(50)), ("survival", pct(70))];
    let chart = load_recorded_chart(&record, CHART.as_bytes(), dir.path()).unwrap();
    let style = rules::beatoraja_style();
    let ids: Vec<&str> = style.gauges.iter().map(|g| g.id.as_str()).collect();
    let normal = 2;
    assert_eq!(ids[normal], "normal");
    assert!(!ids.contains(&"survival"));
    let empty = as_round(record.clone(), 500 * MS, 1_500 * MS, &held);
    let r = evaluate_record(&empty, &chart, Some(&style)).unwrap();
    assert!(!r.as_played);
    let started: Vec<_> = r.evaluation.gauges.iter().map(|g| g.value).collect();
    let mut expected: Vec<_> = style.gauges.iter().map(|g| g.start).collect();
    expected[normal] = pct(50);
    assert_eq!(started, expected);
    let mut defaulted = vec![true; style.gauges.len()];
    defaulted[normal] = false;
    assert_eq!(r.started_at_default, defaulted);
    let own = evaluate_record(&empty, &chart, None).unwrap();
    assert!(own.as_played);
    assert_eq!(own.started_at_default, [false, false]);
    let started: Vec<_> = own.evaluation.gauges.iter().map(|g| g.value).collect();
    assert_eq!(started, [pct(50), pct(70)]);
    let round = as_round(record, 1_000 * MS, 5_000 * MS, &held);
    let r = evaluate_record(&round, &chart, Some(&style)).unwrap();
    let section = eval::Section {
        start: TimeUs(1_000 * MS),
        end: TimeUs(5_000 * MS),
        lead_in: TimeUs(1_000 * MS),
        initial_gauges: expected,
    };
    let input = eval::EvalInput {
        ln_mode: bms_model::LnMode::Ln,
        events: round.events.clone(),
        device: round.devices.profile(),
        start: round.start.clone(),
        finalized: None,
        section: Some(section),
    };
    assert_eq!(
        r.evaluation,
        eval::evaluate(&chart, &input, &style).unwrap()
    );
    assert_eq!(r.evaluation.tally.counts.perfect, 2);
    let (_, full) = played();
    assert!(
        evaluate_record(&full, &chart, Some(&style))
            .unwrap()
            .started_at_default
            .is_empty()
    );
}

#[test]
fn out_of_bounds_initial_gauge_uses_the_default() {
    let mut bounded = rules::tapestry();
    bounded.id = "bounded".to_owned();
    bounded.gauges[0].min = pct(10);
    assert_eq!(bounded.gauges[0].start, pct(20));
    bounded.validate().unwrap();
    let (dir, record) = played();
    let chart = load_recorded_chart(&record, CHART.as_bytes(), dir.path()).unwrap();
    let starts = |held: &[(&str, rules::GaugeValue)]| {
        let round = as_round(record.clone(), 500 * MS, 1_500 * MS, held);
        let r = evaluate_record(&round, &chart, Some(&bounded)).unwrap();
        let values: Vec<_> = r.evaluation.gauges.iter().map(|g| g.value).collect();
        (values, r.started_at_default)
    };
    assert_eq!(
        starts(&[("normal", pct(5)), ("survival", pct(0))]),
        (vec![pct(20), pct(100)], vec![true, true])
    );
    assert_eq!(starts(&[]), (vec![pct(20), pct(100)], vec![true, true]));
    assert_eq!(
        starts(&[("normal", pct(10)), ("survival", rules::GaugeValue(1))]),
        (vec![pct(10), rules::GaugeValue(1)], vec![false, false])
    );
    bounded.gauges[1].kind = rules::GaugeKind::Survival {
        fails_below: pct(2),
    };
    bounded.validate().unwrap();
    let starts = |held: &[(&str, rules::GaugeValue)]| {
        let round = as_round(record.clone(), 500 * MS, 1_500 * MS, held);
        let r = evaluate_record(&round, &chart, Some(&bounded)).unwrap();
        let values: Vec<_> = r.evaluation.gauges.iter().map(|g| g.value).collect();
        (values, r.started_at_default)
    };
    assert_eq!(
        starts(&[("survival", pct(1))]),
        (vec![pct(20), pct(100)], vec![true, true])
    );
    assert_eq!(
        starts(&[("survival", pct(2))]),
        (vec![pct(20), pct(2)], vec![true, false])
    );
}

#[test]
fn check_record_runs_the_checks_before_the_chart() {
    let (_dir, record) = played();
    assert_eq!(check_record(&record), Ok(rules::tapestry()));
    let mut loader = record.clone();
    loader.chart.identity.loader_version = LOADER_VERSION + 1;
    assert_eq!(
        check_record(&loader),
        Err(VerifyError::UnsupportedLoader(LOADER_VERSION + 1))
    );
    let mut copy = with_preset_bytes(loader, vec![0, 1, 2]);
    assert!(matches!(
        check_record(&copy),
        Err(VerifyError::PresetCopy(_))
    ));
    copy.versions.evaluator += 1;
    assert_eq!(
        check_record(&copy),
        Err(VerifyError::UnsupportedEvaluator(copy.versions.evaluator))
    );
}

#[test]
fn admission_compares_the_estimate_with_the_budget() {
    let (dir, record) = played();
    let chart = load_recorded_chart(&record, CHART.as_bytes(), dir.path()).unwrap();
    let preset = rules::tapestry();
    let needed = batch_bytes(&record, &chart, &preset).unwrap();
    assert!(needed > record.events.len() * size_of::<PhysicalInputEvent>());
    assert_eq!(admit(&record, &chart, &preset, needed), Ok(()));
    assert_eq!(
        admit(&record, &chart, &preset, needed - 1),
        Err(VerifyError::TooLarge {
            needed,
            budget: needed - 1
        })
    );
    let mut more = record.clone();
    more.events.push(press(5_000 * MS, 1));
    assert!(batch_bytes(&more, &chart, &preset).unwrap() > needed);
}

fn cancelled() -> (TempDir, PlayRecord) {
    let (dir, mut record) = played();
    record.status.end = EndStatus::CancelledBeforePlayback(crate::CancelReason::Quit);
    record.start_tuning = None;
    record.status.finalized = TimeUs(0);
    (dir, record)
}

#[test]
fn a_capture_cancelled_before_playback_has_no_played_attempt() {
    let (dir, record) = cancelled();
    assert_eq!(
        decode(&encode(&record), &DecodeLimits::STANDARD),
        Ok(record.clone())
    );
    let mut other = record.clone();
    other.versions.evaluator += 1;
    for r in [&record, &other] {
        assert_eq!(check_record(r), Err(VerifyError::NoPlayedAttempt));
        assert_eq!(
            load_recorded_chart(r, UNLOADABLE, dir.path()).map(|_| ()),
            Err(VerifyError::NoPlayedAttempt)
        );
    }
    let (_, played) = played();
    let chart = load_recorded_chart(&played, CHART.as_bytes(), dir.path()).unwrap();
    assert_eq!(
        evaluate_record(&record, &chart, Some(&rules::tapestry())).map(|_| ()),
        Err(VerifyError::NoPlayedAttempt)
    );
    assert_eq!(
        VerifyError::NoPlayedAttempt.to_string(),
        "the record has no played attempt: it was cancelled before playback"
    );
}
