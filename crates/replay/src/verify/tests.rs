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
    Coverage, VerifyError, admit, batch_bytes, check_record, evaluate_record, load_recorded_chart,
    transformed,
};
use crate::{
    BuildProvenance, ChartRecord, DecodeError, DecodeLimits, DeviceKind, DeviceRecord, EndStatus,
    Incomplete, PlayRecord, PlayType, PresetRecord, ReceiveMethod, SourceRecord, Status,
    TransformRecord, Versions, decode, encode,
};

/// Taps on key 1 at 2 s and 4 s (120 BPM, a measure is 2 s).
const CHART: &str = "#BPM 120\n#WAV01 a.wav\n#00111:01\n#00211:01\n";

const MS: i64 = 1_000;

/// Key `n` (bound to lane `n`) set to `value`, received at `at`.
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

/// A completed play of `CHART` under the tapestry preset, both notes hit on
/// time, with the folder its chart loads from.
fn played() -> (TempDir, PlayRecord) {
    played_from(CHART, 0, 0)
}

/// A play of `text` loaded with `seed`, from one keyboard whose keys 1-7
/// are bound to lanes 1-7 with input offset `offset`. Its input hits
/// `CHART`'s notes on time (received `offset` later), and it completed at
/// 4.180 s.
fn played_from(text: &str, seed: u64, offset: i64) -> (TempDir, PlayRecord) {
    let dir = tempfile::tempdir().unwrap();
    let opts = LoadOptions {
        seed,
        ..LoadOptions::default()
    };
    let chart = load_bms(text.as_bytes(), dir.path(), &opts).unwrap().chart;
    let record = PlayRecord {
        ln_mode: bms_model::LnMode::Ln,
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

/// `record` with its preset copy replaced by `bytes`, hashed so that it
/// decodes.
fn with_preset_bytes(mut record: PlayRecord, bytes: Vec<u8>) -> PlayRecord {
    record.preset.sha256 = Sha256::digest(&bytes).into();
    record.preset.canonical_bytes = bytes;
    record
}

/// Bytes the loader refuses.
const UNLOADABLE: &[u8] = b"#LNTYPE 2\n#00111:01\n";

/// A long note on key 1 from 2 s to 3 s, with `header` before it.
fn long_note(header: &str) -> String {
    format!("#BPM 120\n#LNTYPE 1\n{header}#WAV01 a.wav\n#00151:0101\n")
}

/// A play of [`long_note`] judged in `mode`, the note held from its head to
/// its end, completed at its end's late BAD edge under the tapestry preset.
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
    // Under LN the same input is one judgment.
    let (dir, record, text) = charge_play("", LnMode::Ln);
    let chart = load_recorded_chart(&record, text.as_bytes(), dir.path()).unwrap();
    let r = evaluate_record(&record, &chart, None).unwrap();
    assert_eq!(r.evaluation.tally.counts.perfect, 1);
}

#[test]
fn a_record_whose_ln_mode_the_chart_contradicts_is_refused() {
    // The chart declares HCN.
    let (dir, record, text) = charge_play("#LNMODE 3\n", LnMode::Cn);
    assert_eq!(
        load_recorded_chart(&record, text.as_bytes(), dir.path()),
        Err(VerifyError::LnModeMismatch {
            recorded: LnMode::Cn,
            in_effect: LnMode::Hcn
        })
    );
    // A chart without long notes is LN.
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
    // With only the evaluator version wrong, the record decodes and
    // verification refuses it.
    let decoded = decode(&encode(&other), &DecodeLimits::STANDARD).unwrap();
    assert_eq!(
        load_recorded_chart(&decoded, UNLOADABLE, std::path::Path::new("missing")),
        Err(VerifyError::UnsupportedEvaluator(6))
    );
    // With the preset hash wrong too, decoding refuses it first.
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
        // Every later check would fail too: the preset copy, the loader
        // version and the load.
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
    // The copy in an older canonical encoding: its version is the first
    // byte, a varint below 128.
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
    // Before the loader version and the load.
    let mut other = other;
    other.chart.identity.loader_version = LOADER_VERSION + 1;
    assert_eq!(
        load_recorded_chart(&other, UNLOADABLE, dir.path()),
        Err(refused)
    );
}

/// `bytes` (a current preset copy) labeled canonical encoding 4, the layout
/// before the judgment-header model, and without the header policy's tag.
/// The decoder refuses it at the version byte, before any other field.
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

/// Verifies as `eval-cli` does: loads the chart, then evaluates the record
/// under `preset_override` or its own preset.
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
    // As made before the judgment-header model: the preset copy in encoding
    // 4, loader version 6 and that loader's resolved-chart hash.
    let bytes = encoding_4(&record.preset.canonical_bytes);
    let mut old = with_preset_bytes(record, bytes);
    old.chart.identity.loader_version = 6;
    old.chart.identity.resolved_hash[0] ^= 1;
    // It decodes: the preset hash matches its bytes.
    let old = decode(&encode(&old), &DecodeLimits::STANDARD).unwrap();
    // The copy fails to decode before the loader version is compared, on
    // every path and under any override.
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
    // The evaluator version and the preset copy are current.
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
    // Before the load and the resolved-chart hash.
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
        // Before the load.
        assert_eq!(
            load_recorded_chart(&other, UNLOADABLE, dir.path()),
            Err(VerifyError::UnsupportedLoader(version))
        );
    }
}

#[test]
fn refuses_a_chart_that_does_not_load() {
    let (dir, mut record) = played();
    // Before the resolved-chart hash and the transform.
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
    // The second note a measure later.
    let moved = "#BPM 120\n#WAV01 a.wav\n#00111:01\n#00311:01\n";
    assert_eq!(
        load_recorded_chart(&record, moved.as_bytes(), dir.path()),
        Err(VerifyError::ResolvedChartMismatch)
    );
    // Before the transform.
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

/// Taps on key 1 at 2 s, key 2 at 4 s, and keys 1 and 3 at 6 s.
const KEYS_CHART: &str = "#BPM 120\n#WAV01 a.wav\n#00111:01\n#00212:01\n#00311:01\n#00313:01\n";

/// A play of `KEYS_CHART` under `option` with `seed`, hitting every note
/// of the transformed chart on time with the key of its lane: what a
/// session records, its chart transformed with the attempt's seed.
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
    // MIRROR moves key 1's notes to key 7: the untransformed chart would
    // miss every press.
    let (_, _, mirrored) = played_under(LaneOption::Mirror, 0);
    assert_eq!(mirrored.lanes[7].len(), 2);
    assert!(mirrored.lanes[1].is_empty());
}

#[test]
fn edited_file_resolving_the_same_chart_verifies() {
    let (dir, record) = played();
    let edited = format!("; edited\r\n{CHART}\n\n");
    let chart = load_recorded_chart(&record, edited.as_bytes(), dir.path()).unwrap();
    // Another file, the same resolved chart.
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
    // The 4 s note is missed at 4.180 s, where the play completes; a press
    // 200 ms late was recorded after it and never evaluated.
    record.events.truncate(2);
    record
        .events
        .extend([press(4_200 * MS, 1), press(4_250 * MS, 0)]);
    let as_played = evaluate_record(&record, &chart, None).unwrap();
    assert_eq!(as_played.evaluation.tally.counts.poor, 1);
    // Under a 220 ms BAD edge the press would be a BAD: it is not input of
    // the play, so the note is still missed.
    let mut wide = rules::tapestry();
    wide.tables.keys.windows.bad = Window::symmetric(220 * MS);
    let r = evaluate_record(&record, &chart, Some(&wide)).unwrap();
    assert_eq!(r.coverage, Coverage::NoInputAfter(TimeUs(4_180 * MS)));
    let counts = r.evaluation.tally.counts;
    assert_eq!((counts.perfect, counts.bad, counts.poor), (1, 0, 1));
}

/// The tapestry preset with the BAD window `ms` each side.
fn bad_edge(ms: i64) -> RulePreset {
    let mut p = rules::tapestry();
    p.tables.keys.windows.bad = Window::symmetric(ms * MS);
    p
}

#[test]
fn what_if_stops_at_its_own_final_deadline() {
    let (dir, mut record) = played();
    let chart = load_recorded_chart(&record, CHART.as_bytes(), dir.path()).unwrap();
    // A second press on key 1 at 4.120 s, before the recorded watermark
    // (4.180 s): 120 ms after the last note, an empty POOR in the play.
    record
        .events
        .extend([press(4_120 * MS, 1), press(4_140 * MS, 0)]);
    let as_played = evaluate_record(&record, &chart, None).unwrap();
    assert_eq!(as_played.evaluation.tally.empty_poor, 1);
    // A 110 ms edge ends the what-if at 4.110 s, before that press: it is
    // input of the play, but past the what-if's end, so it is not judged.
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
    // Notes on keys 2-4 at 4 s besides `CHART`'s; the source's input offset
    // is 5 ms, so each input is received 5 ms after its evaluation time.
    let text = format!("{CHART}#00212:01\n#00213:01\n#00214:01\n");
    let offset = 5 * MS;
    let (dir, mut record) = played_from(&text, 0, offset);
    let chart = load_recorded_chart(&record, text.as_bytes(), dir.path()).unwrap();
    let w = record.status.finalized.0;
    // Presses at evaluation times W - 1, W and W + 1 µs on keys 2, 3, 4.
    // The input thread publishes `fresh - 1 µs`: every event received at
    // or before it is already queued, and the watermark is that
    // publication less the offset. The live merge moves each input whose
    // evaluation time is at or before the watermark, and the evaluator
    // processes them, so the inputs at W - 1 and at W were judged in the
    // play and the one at W + 1 was not.
    for (n, t) in [(2, w - 1), (3, w), (4, w + 1)] {
        record.events.push(key(n, t + offset, 1));
    }
    // Under a 220 ms edge the first two are BADs (about 180 ms late); the
    // press on key 4 is not input of the play, so its note is missed.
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
    // `CHART` plus a 2 s note on key 2 or key 3, by the `#RANDOM` draw.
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
    // A nonzero seed resolving otherwise than seed 0, and one resolving
    // otherwise than it.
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

/// Source: beatoraja's scratch BAD late edge is 290 ms
/// (`play/JudgeProperty.java:24`), 217.5 ms at beatoraja-style's absent
/// rank (75 %), past the keys' 210 ms.
#[test]
fn final_deadline_has_one_source() {
    // `CHART` plus a scratch tap at 4 s, beside the key 1 tap there.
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
    // Completion: a play with no input ends at the scratch's miss.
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
    // The what-if of the play, recorded to 4.180 s, runs to it.
    let r = evaluate_record(&record, &chart, Some(&style)).unwrap();
    assert!(r.evaluation.completed);
    assert_eq!(song_end(&r.evaluation), [scratch_miss]);
    assert_eq!(r.coverage, Coverage::NoInputAfter(TimeUs(4_180 * MS)));
    // The section probe sizing a recording window.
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

/// A beatoraja-style record of `CHART` (no rank: 75 %, the keys' late BAD
/// edge 210 ms) re-evaluated under LR2-style, whose BAD edge is 200 ms at
/// every rank, runs to LR2-style's own final deadline, 4.200 s, past the
/// recording's 4.180 s and short of beatoraja-style's 4.210 s.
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
    // `CHART` played at 50 %: its notes at 2 s and 4 s are at 4 s and 8 s
    // in real time, where the input hits them.
    let (dir, mut record) = played();
    let opts = LoadOptions {
        speed: Speed::SLOWEST,
        ..LoadOptions::default()
    };
    let half = load_bms(CHART.as_bytes(), dir.path(), &opts).unwrap().chart;
    // The resolved hash is the 1× chart's; the played hash is the 50 %
    // chart's.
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
    // At another speed the chart plays otherwise than it was judged.
    record.speed = Speed::NORMAL;
    assert_eq!(
        load_recorded_chart(&record, CHART.as_bytes(), dir.path()),
        Err(VerifyError::PlayedChartMismatch)
    );
}

#[test]
fn refuses_a_chart_that_resolves_alike_but_plays_otherwise_at_the_speed() {
    // Measure 1 is 10^-18 measure long and starts just before
    // 1,000,005.5 µs. The played file's note sits at 751/1500 of it, at
    // exactly 1,000,005.5 µs; the edited file's at 1878/3751, a beat count
    // below 2^-80 beat less and a few 10^-14 µs earlier. At 1× both floor
    // to one µs and one display position on the same rows, so the resolved
    // hash is one; at 50 % the note floors to 2,000,011 µs and to
    // 2,000,010 µs.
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
    // A play at 50 % pressing 20.000 ms after its note: PERFECT under
    // tapestry, and GREAT 20.001 ms after the edited file's.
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

/// `record` as a round of section repeat of `[start, end)` with a 1 s
/// lead-in, holding `gauges` by ID.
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
    // A practice record made under the tapestry preset with `normal` at
    // 50 % and `survival` at 70 %.
    let (dir, record) = played();
    let held = [("normal", pct(50)), ("survival", pct(70))];
    let chart = load_recorded_chart(&record, CHART.as_bytes(), dir.path()).unwrap();
    let style = rules::beatoraja_style();
    let ids: Vec<&str> = style.gauges.iter().map(|g| g.id.as_str()).collect();
    let normal = 2;
    assert_eq!(ids[normal], "normal");
    assert!(!ids.contains(&"survival"));
    // A section with no note: every gauge stays where it started.
    let empty = as_round(record.clone(), 500 * MS, 1_500 * MS, &held);
    let r = evaluate_record(&empty, &chart, Some(&style)).unwrap();
    assert!(!r.as_played);
    let started: Vec<_> = r.evaluation.gauges.iter().map(|g| g.value).collect();
    let mut expected: Vec<_> = style.gauges.iter().map(|g| g.start).collect();
    expected[normal] = pct(50);
    assert_eq!(started, expected);
    // `normal` came from the record; every other gauge is marked as started
    // at beatoraja-style's start value.
    let mut defaulted = vec![true; style.gauges.len()];
    defaulted[normal] = false;
    assert_eq!(r.started_at_default, defaulted);
    // As played, both recorded values apply and none is marked.
    let own = evaluate_record(&empty, &chart, None).unwrap();
    assert!(own.as_played);
    assert_eq!(own.started_at_default, [false, false]);
    let started: Vec<_> = own.evaluation.gauges.iter().map(|g| g.value).collect();
    assert_eq!(started, [pct(50), pct(70)]);
    // Over the section [1 s, 5 s), the what-if is the section evaluated
    // from those starts.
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
    // A full play marks nothing.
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
    // A test preset whose `normal` starts at 20 % with bounds 10-100 %.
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
    // `normal` at 5 % is below its bounds, and `survival` at 0 would fail
    // at once: each starts at its start value, marked like a missing one.
    assert_eq!(
        starts(&[("normal", pct(5)), ("survival", pct(0))]),
        (vec![pct(20), pct(100)], vec![true, true])
    );
    assert_eq!(starts(&[]), (vec![pct(20), pct(100)], vec![true, true]));
    // Within the bounds, the recorded values apply.
    assert_eq!(
        starts(&[("normal", pct(10)), ("survival", rules::GaugeValue(1))]),
        (vec![pct(10), rules::GaugeValue(1)], vec![false, false])
    );
    // A survival gauge that fails below 2 % does not start at 1 %, which it
    // would fail at once, and starts at 2 %.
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

/// The checks made before the chart is read run in their order: the
/// evaluator, the preset copy, then the loader; a record passing them
/// returns its preset copy.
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

/// Admission compares the evaluation's peak estimate with the budget,
/// including it, and refuses one byte less without evaluating.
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
    // Each further input costs more.
    let mut more = record.clone();
    more.events.push(press(5_000 * MS, 1));
    assert!(batch_bytes(&more, &chart, &preset).unwrap() > needed);
}

/// [`played`] as a capture cancelled before playback: its one opening, quit
/// before its transport committed, holds the input.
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
    // Refused first, before the evaluator version, and with no chart read.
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
