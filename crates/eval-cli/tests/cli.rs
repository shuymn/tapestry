use std::fs;
use std::path::Path;
use std::process::{Command, Output};

use bms_model::{Lane, LnMode, TimeUs};
use bms_parser::{LoadOptions, load_bms};
use chart_transform::{ChartTransform as _, LaneOption};
use eval::{
    Binding, ControlId, InputKind, InputStart, PhysicalInputEvent, SourceId, SourceProfile,
};
use replay::{
    BuildProvenance, ChartRecord, DeviceKind, DeviceRecord, EndStatus, Incomplete, PlayRecord,
    PlayType, PresetRecord, ReceiveMethod, SourceRecord, Status, TransformRecord, Versions,
};
use rules::{RulePreset, Window};
use tempfile::TempDir;

const CHART: &str = "#BPM 120\n#WAV01 a.wav\n#00111:01\n#00211:01\n";

const OTHER_CHART: &str = "#BPM 120\n#WAV01 a.wav\n#00211:01\n#00311:01\n";

const MS: i64 = 1_000;

fn wide() -> RulePreset {
    let mut p = rules::tapestry();
    p.id = "wide".to_owned();
    p.tables.keys.windows.bad = Window::symmetric(220 * MS);
    p
}

fn press(at: i64, value: i32) -> PhysicalInputEvent {
    PhysicalInputEvent {
        received: TimeUs(at),
        source: SourceId(0),
        kind: InputKind::Control {
            control: ControlId(1),
            value,
        },
    }
}

fn played(chart: &str) -> PlayRecord {
    played_with(chart, 0)
}

fn played_with(chart: &str, seed: u64) -> PlayRecord {
    let dir = tempfile::tempdir().unwrap();
    let opts = LoadOptions {
        seed,
        ..LoadOptions::default()
    };
    let chart = load_bms(chart.as_bytes(), dir.path(), &opts).unwrap().chart;
    PlayRecord {
        assist: Default::default(),
        ln_mode: LnMode::Ln,
        start_tuning: Some(replay::StartTuning::default()),
        versions: Versions {
            evaluator: rules::Implementation::STANDARD_VERSION,
            app: "test".to_owned(),
            provenance: BuildProvenance::Development,
        },
        chart: ChartRecord {
            identity: chart.identity,
            random_seed: seed,
            transform: TransformRecord::from(chart_transform::PASSTHROUGH),
        },
        preset: PresetRecord::of(&rules::tapestry()),
        session_policy: "default".to_owned(),
        devices: DeviceRecord {
            sources: vec![SourceRecord {
                kind: DeviceKind::Keyboard,
                receive: ReceiveMethod::Scripted,
                profile: SourceProfile {
                    input_offset: TimeUs(0),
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
            wake: replay::WakePolicy::Timer {
                heartbeat_us: 1_000,
            },
        },
        play_type: PlayType::Full,
        speed: bms_model::Speed::NORMAL,
        start: InputStart {
            opened_at: TimeUs(0),
            held: Vec::new(),
        },
        events: vec![
            press(2_000 * MS, 1),
            press(2_050 * MS, 0),
            press(4_000 * MS, 1),
            press(4_050 * MS, 0),
        ],
        arrivals: Vec::new(),
        status: Status {
            end: EndStatus::PlayedToEnd,
            finalized: TimeUs(4_180 * MS),
            incomplete: Incomplete::default(),
        },
    }
}

fn folder() -> TempDir {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("chart.bms"), CHART).unwrap();
    let own = rules_toml::preset_to_toml(&rules::tapestry());
    fs::write(dir.path().join("own.toml"), own).unwrap();
    fs::write(
        dir.path().join("wide.toml"),
        rules_toml::preset_to_toml(&wide()),
    )
    .unwrap();
    dir
}

fn save(dir: &Path, name: &str, record: &PlayRecord) {
    fs::write(dir.join(name), replay::encode(record)).unwrap();
}

fn run(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_eval-cli"))
        .current_dir(dir)
        .args(args)
        .output()
        .unwrap()
}

fn stdout(o: &Output) -> String {
    String::from_utf8(o.stdout.clone()).unwrap()
}

const TAPESTRY_TOTALS: &str = "perfect 2 great 0 good 0 bad 0 poor 0 | ex 4 | bp 0 | max combo 2 \
                             | normal 100.000% cleared | survival 100.000% cleared";

#[test]
fn prints_as_played_and_what_if() {
    let dir = folder();
    save(dir.path(), "play.tprl", &played(CHART));
    let o = run(
        dir.path(),
        &[
            "--chart",
            "chart.bms",
            "--preset",
            "tapestry",
            "--preset",
            "wide.toml",
            "play.tprl",
        ],
    );
    assert_eq!(o.status.code(), Some(0), "{o:?}");
    assert!(o.stderr.is_empty(), "{o:?}");
    assert_eq!(
        stdout(&o),
        format!(
            "play.tprl | preset tapestry | as played | {TAPESTRY_TOTALS}\n\
             play.tprl | preset wide.toml | what-if, no input after 4.180 s | {TAPESTRY_TOTALS}\n"
        )
    );
    let o = run(dir.path(), &["--chart", "chart.bms", "play.tprl"]);
    assert_eq!(o.status.code(), Some(0), "{o:?}");
    assert_eq!(
        stdout(&o),
        format!("play.tprl | recorded preset | as played | {TAPESTRY_TOTALS}\n")
    );
}

fn played_under(option: LaneOption, seed: u64) -> PlayRecord {
    let mut record = played_with(CHART, seed);
    let dir = tempfile::tempdir().unwrap();
    let opts = LoadOptions {
        seed,
        ..LoadOptions::default()
    };
    let chart = option.apply(
        load_bms(CHART.as_bytes(), dir.path(), &opts).unwrap().chart,
        seed,
    );
    for event in &mut record.events {
        let at = event.received.0;
        let key = chart
            .lanes
            .iter()
            .position(|l| l.iter().any(|n| (0..=50 * MS).contains(&(at - n.time.0))))
            .unwrap();
        if let InputKind::Control { control, .. } = &mut event.kind {
            *control = ControlId(u32::try_from(key).unwrap());
        }
    }
    record.chart.transform = TransformRecord::from(option.id());
    record
}

#[test]
fn verifies_a_record_of_each_lane_option() {
    let dir = folder();
    let mut names = Vec::new();
    for option in LaneOption::ALL {
        for seed in [0, 5] {
            let name = format!("{}-{seed}.tprl", option.id().id);
            save(dir.path(), &name, &played_under(option, seed));
            names.push(name);
        }
    }
    let mut unknown = played_under(LaneOption::Mirror, 0);
    unknown.chart.transform.version = 2;
    save(dir.path(), "unknown.tprl", &unknown);
    let mut args = vec!["--chart", "chart.bms"];
    args.extend(names.iter().map(String::as_str));
    args.push("unknown.tprl");
    let o = run(dir.path(), &args);
    assert_eq!(o.status.code(), Some(1), "{o:?}");
    let mut expected: String = names
        .iter()
        .map(|name| format!("{name} | recorded preset | as played | {TAPESTRY_TOTALS}\n"))
        .collect();
    expected.push_str(
        "unknown.tprl | recorded preset | refused: the record's chart transform \"mirror\" \
         version 2 is unknown\n",
    );
    assert_eq!(stdout(&o), expected);
}

const LONG_CHART: &str = "#BPM 120\n#LNTYPE 1\n#WAV01 a.wav\n#00151:0101\n";

fn long_played(mode: LnMode) -> PlayRecord {
    let mut record = played(LONG_CHART);
    record.ln_mode = mode;
    record.events = vec![press(2_000 * MS, 1), press(3_000 * MS, 0)];
    record.status.finalized = TimeUs(3_250 * MS);
    record
}

#[test]
fn verifies_charge_note_records_in_their_mode() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("long.bms"), LONG_CHART).unwrap();
    for (name, mode) in [
        ("ln.tprl", LnMode::Ln),
        ("cn.tprl", LnMode::Cn),
        ("hcn.tprl", LnMode::Hcn),
    ] {
        save(dir.path(), name, &long_played(mode));
    }
    let o = run(
        dir.path(),
        &["--chart", "long.bms", "ln.tprl", "cn.tprl", "hcn.tprl"],
    );
    assert_eq!(o.status.code(), Some(0), "{o:?}");
    let out = stdout(&o);
    let perfects: Vec<&str> = out
        .lines()
        .map(|l| l.split(" | ").nth(3).unwrap())
        .collect();
    assert_eq!(
        perfects,
        [
            "perfect 1 great 0 good 0 bad 0 poor 0",
            "perfect 2 great 0 good 0 bad 0 poor 0",
            "perfect 2 great 0 good 0 bad 0 poor 0"
        ],
        "{out}"
    );
}

#[test]
fn refuses_with_the_reason_and_exits_one() {
    let dir = folder();
    save(dir.path(), "play.tprl", &played(CHART));
    save(dir.path(), "other.tprl", &played(OTHER_CHART));
    let mut old = played(CHART);
    old.versions.evaluator = rules::Implementation::STANDARD_VERSION + 1;
    save(dir.path(), "old.tprl", &old);
    fs::write(dir.path().join("junk.tprl"), b"not a record").unwrap();
    let o = run(
        dir.path(),
        &[
            "--chart",
            "chart.bms",
            "other.tprl",
            "play.tprl",
            "old.tprl",
            "junk.tprl",
            "missing.tprl",
        ],
    );
    assert_eq!(o.status.code(), Some(1), "{o:?}");
    assert!(o.stderr.is_empty(), "{o:?}");
    let out = stdout(&o);
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(lines.len(), 5, "{out}");
    assert_eq!(
        lines[0],
        "other.tprl | recorded preset | refused: the chart resolves to another chart than the \
         record's"
    );
    assert!(
        lines[1].starts_with("play.tprl | recorded preset | as played | "),
        "{out}"
    );
    assert_eq!(
        lines[2],
        format!(
            "old.tprl | recorded preset | refused: the record was made by evaluator version {}, \
             which this build does not run",
            old.versions.evaluator
        )
    );
    assert!(
        lines[3].starts_with("junk.tprl | recorded preset | refused: "),
        "{out}"
    );
    assert!(
        lines[4].starts_with("missing.tprl | recorded preset | refused: "),
        "{out}"
    );
}

fn random_chart(bad: u32) -> String {
    let good = 3 - bad;
    format!(
        "#BPM 120\n#WAV01 a.wav\n#RANDOM 2\n#IF {good}\n#00111:01\n#00211:01\n#ENDIF\n\
         #IF {bad}\n#100011:01\n#ENDIF\n#ENDRANDOM\n"
    )
}

fn loads(text: &str, seed: u64) -> bool {
    let opts = LoadOptions {
        seed,
        ..LoadOptions::default()
    };
    load_bms(text.as_bytes(), Path::new("."), &opts).is_ok()
}

fn random_failing_at_default_seed() -> (String, u64, u64) {
    let text = [random_chart(1), random_chart(2)]
        .into_iter()
        .find(|t| !loads(t, 0))
        .unwrap();
    let good = (1..64).find(|&s| loads(&text, s)).unwrap();
    let bad = (1..64).find(|&s| !loads(&text, s)).unwrap();
    (text, good, bad)
}

#[test]
fn a_random_chart_is_checked_under_the_recorded_seeds() {
    let (text, good, bad) = random_failing_at_default_seed();
    let dir = folder();
    fs::write(dir.path().join("random.bms"), &text).unwrap();
    save(dir.path(), "good.tprl", &played_with(&text, good));
    let mut failing = played_with(&text, good);
    failing.chart.random_seed = bad;
    save(dir.path(), "bad.tprl", &failing);
    let presets = ["--preset", "tapestry", "--preset", "wide.toml"];
    let with = |records: &[&str]| {
        let mut args = vec!["--chart", "random.bms"];
        args.extend(presets);
        args.extend(records);
        run(dir.path(), &args)
    };
    let o = with(&["good.tprl"]);
    assert_eq!(o.status.code(), Some(0), "{o:?}");
    assert_eq!(
        stdout(&o),
        format!(
            "good.tprl | preset tapestry | as played | {TAPESTRY_TOTALS}\n\
             good.tprl | preset wide.toml | what-if, no input after 4.180 s | {TAPESTRY_TOTALS}\n"
        )
    );
    let o = with(&["bad.tprl", "good.tprl"]);
    assert_eq!(o.status.code(), Some(1), "{o:?}");
    assert!(o.stderr.is_empty(), "{o:?}");
    let reason = "refused: the chart cannot be loaded: line 9: measure 1000 is out of range";
    let out = stdout(&o);
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(
        lines[..2],
        [
            format!("bad.tprl | preset tapestry | {reason}"),
            format!("bad.tprl | preset wide.toml | {reason}"),
        ],
        "{out}"
    );
    assert_eq!(lines.len(), 4, "{out}");
    fs::write(dir.path().join("junk.tprl"), b"not a record").unwrap();
    let o = with(&["junk.tprl", "bad.tprl"]);
    assert_eq!(o.status.code(), Some(1), "{o:?}");
    assert!(o.stdout.is_empty(), "{o:?}");
    assert_eq!(
        String::from_utf8(o.stderr).unwrap(),
        "eval-cli: random.bms: line 9: measure 1000 is out of range\n"
    );
    let o = with(&["junk.tprl"]);
    assert_eq!(o.status.code(), Some(1), "{o:?}");
    assert!(o.stdout.is_empty(), "{o:?}");
    let o = run(dir.path(), &["--chart", "chart.bms", "junk.tprl"]);
    assert_eq!(o.status.code(), Some(1), "{o:?}");
    assert!(
        stdout(&o).starts_with("junk.tprl | recorded preset | refused: "),
        "{o:?}"
    );
}

#[test]
fn incomplete_record_is_refused() {
    type Set = fn(&mut Incomplete);
    let reasons: [(Set, &str); 4] = [
        (|i| i.overflow = true, "overflow"),
        (|i| i.source_limit = true, "source limit"),
        (|i| i.suspend = true, "suspend"),
        (|i| i.input_failed = true, "input failed"),
    ];
    let dir = folder();
    for (set, why) in reasons {
        let mut record = played(CHART);
        set(&mut record.status.incomplete);
        save(dir.path(), "play.tprl", &record);
        let o = run(dir.path(), &["--chart", "chart.bms", "play.tprl"]);
        assert_eq!(o.status.code(), Some(1), "{why}: {o:?}");
        assert_eq!(
            stdout(&o),
            format!(
                "play.tprl | recorded preset | refused: the record's input is incomplete ({why})\n"
            )
        );
    }
    let mut record = played(OTHER_CHART);
    for (set, _) in reasons {
        set(&mut record.status.incomplete);
    }
    save(dir.path(), "play.tprl", &record);
    let o = run(dir.path(), &["--chart", "chart.bms", "play.tprl"]);
    assert_eq!(o.status.code(), Some(1), "{o:?}");
    assert_eq!(
        stdout(&o),
        "play.tprl | recorded preset | refused: the record's input is incomplete (overflow, \
         source limit, suspend, input failed)\n"
    );
}

#[test]
fn usage_error_exits_two() {
    let dir = folder();
    save(dir.path(), "play.tprl", &played(CHART));
    for args in [
        &[][..],
        &["play.tprl"],
        &["--chart", "chart.bms"],
        &["--chart", "chart.bms", "--preset"],
        &["--chart", "chart.bms", "--chart", "chart.bms", "play.tprl"],
        &["--chart", "chart.bms", "--verbose", "play.tprl"],
        &["preset"],
        &["preset", "export", "tapestry"],
    ] {
        let o = run(dir.path(), args);
        assert_eq!(o.status.code(), Some(2), "{args:?}: {o:?}");
        assert!(o.stdout.is_empty(), "{args:?}: {o:?}");
        let err = String::from_utf8(o.stderr).unwrap();
        assert!(
            err.trim_end().ends_with(
                "usage: eval-cli --chart <chart> [--preset <built-in|file.toml>]... \
                 <record.tprl>...\n       eval-cli preset export <built-in> <file.toml>"
            ),
            "{args:?}: {err}"
        );
    }
}

fn padded(text: &str, len: usize) -> String {
    let mut s = format!("{text}#");
    s.push_str(&"x".repeat(len - s.len()));
    s
}

#[test]
fn an_unusable_chart_or_preset_exits_one_before_any_line() {
    let dir = folder();
    save(dir.path(), "play.tprl", &played(CHART));
    fs::write(dir.path().join("bad.toml"), "id = 1\n").unwrap();
    let own = rules_toml::preset_to_toml(&rules::tapestry());
    let limit = rules_toml::MAX_PRESET_FILE_BYTES;
    fs::write(dir.path().join("big.toml"), padded(&own, limit + 1)).unwrap();
    fs::write(dir.path().join("bad.bms"), "#LNTYPE 2\n#00111:01\n").unwrap();
    let chart_limit = LoadOptions::default().limits.max_file_bytes;
    fs::write(dir.path().join("big.bms"), padded(CHART, chart_limit + 1)).unwrap();
    for (args, reason) in [
        (&["--chart", "missing.bms", "play.tprl"][..], None),
        (
            &["--chart", "bad.bms", "play.tprl"],
            Some("eval-cli: bad.bms: line 1: unsupported #LNTYPE 2"),
        ),
        (
            &["--chart", "big.bms", "play.tprl"],
            Some(
                "eval-cli: big.bms: the file is larger than 16777216 bytes, the largest chart \
                 accepted",
            ),
        ),
        (
            &[
                "--chart",
                "chart.bms",
                "--preset",
                "missing.toml",
                "play.tprl",
            ],
            None,
        ),
        (
            &[
                "--chart",
                "chart.bms",
                "--preset",
                "own.toml",
                "--preset",
                "bad.toml",
                "play.tprl",
            ],
            None,
        ),
        (
            &["--chart", "chart.bms", "--preset", "big.toml", "play.tprl"],
            Some(
                "eval-cli: big.toml: the file is larger than 1048576 bytes, the largest preset \
                 file accepted",
            ),
        ),
    ] {
        let o = run(dir.path(), args);
        assert_eq!(o.status.code(), Some(1), "{args:?}: {o:?}");
        assert!(o.stdout.is_empty(), "{args:?}: {o:?}");
        let err = String::from_utf8(o.stderr).unwrap();
        let named = args
            .iter()
            .find(|a| ["missing", "bad", "big"].iter().any(|n| a.contains(n)))
            .unwrap();
        assert!(err.starts_with(&format!("eval-cli: {named}: ")), "{err}");
        if let Some(reason) = reason {
            assert_eq!(err.trim_end(), reason);
        }
    }
    fs::write(dir.path().join("big.toml"), padded(&own, limit)).unwrap();
    let o = run(
        dir.path(),
        &["--chart", "chart.bms", "--preset", "big.toml", "play.tprl"],
    );
    assert_eq!(o.status.code(), Some(0), "{o:?}");
    assert_eq!(
        stdout(&o),
        format!("play.tprl | preset big.toml | what-if | {TAPESTRY_TOTALS}\n")
    );
}

#[test]
fn output_is_deterministic() {
    let dir = folder();
    save(dir.path(), "a.tprl", &played(CHART));
    let mut aborted = played(CHART);
    aborted.status.end = EndStatus::EndedMidway;
    aborted.status.finalized = TimeUs(3_000 * MS);
    save(dir.path(), "b.tprl", &aborted);
    save(dir.path(), "c.tprl", &played(OTHER_CHART));
    let args = [
        "--chart",
        "chart.bms",
        "--preset",
        "wide.toml",
        "--preset",
        "tapestry",
        "a.tprl",
        "b.tprl",
        "c.tprl",
    ];
    let first = run(dir.path(), &args);
    let second = run(dir.path(), &args);
    assert_eq!(first.status.code(), Some(1), "{first:?}");
    assert_eq!(first.stdout, second.stdout);
    assert_eq!(first.status, second.status);
    let out = stdout(&first);
    let heads: Vec<Vec<&str>> = out
        .lines()
        .map(|l| l.splitn(4, " | ").take(3).collect())
        .collect();
    let refused = "refused: the chart resolves to another chart than the record's";
    assert_eq!(
        heads,
        [
            [
                "a.tprl",
                "preset wide.toml",
                "what-if, no input after 4.180 s"
            ],
            ["a.tprl", "preset tapestry", "as played"],
            [
                "b.tprl",
                "preset wide.toml",
                "what-if, ended midway at 3.000 s"
            ],
            [
                "b.tprl",
                "preset tapestry",
                "as played, ended midway at 3.000 s"
            ],
            ["c.tprl", "preset wide.toml", refused],
            ["c.tprl", "preset tapestry", refused],
        ],
        "{out}"
    );
}

#[test]
fn export_writes_lamp_ranks() {
    let dir = folder();
    let o = run(
        dir.path(),
        &["preset", "export", "beatoraja-style", "x.toml"],
    );
    assert_eq!(o.status.code(), Some(0), "{o:?}");
    let path = dir.path().join("x.toml");
    let text = std::fs::read_to_string(&path).unwrap();
    let lamps: Vec<&str> = text
        .lines()
        .filter(|l| l.trim_start().starts_with("lamp"))
        .collect();
    assert_eq!(
        lamps,
        [
            "lamp = 0", "lamp = 1", "lamp = 2", "lamp = 3", "lamp = 4", "lamp = 5"
        ],
        "{text}"
    );
    let (preset, _) = rules_toml::read_preset_file(&path).unwrap();
    assert_eq!(
        preset,
        RulePreset {
            id: "x".to_owned(),
            ..rules::beatoraja_style()
        }
    );
}

#[test]
fn export_writes_a_user_preset() {
    let dir = folder();
    let o = run(
        dir.path(),
        &["preset", "export", "beatoraja-style", "my-rules.toml"],
    );
    assert_eq!(o.status.code(), Some(0), "{o:?}");
    assert!(o.stdout.is_empty() && o.stderr.is_empty(), "{o:?}");
    let path = dir.path().join("my-rules.toml");
    let (preset, _) = rules_toml::read_preset_file(&path).unwrap();
    assert_eq!(
        preset,
        RulePreset {
            id: "my-rules".to_owned(),
            ..rules::beatoraja_style()
        }
    );
    let o = run(dir.path(), &["preset", "export", "tapestry", "mine.toml"]);
    assert_eq!(o.status.code(), Some(0), "{o:?}");
    save(dir.path(), "play.tprl", &played(CHART));
    let o = run(
        dir.path(),
        &[
            "--chart",
            "chart.bms",
            "--preset",
            "tapestry",
            "--preset",
            "mine.toml",
            "play.tprl",
        ],
    );
    assert_eq!(o.status.code(), Some(0), "{o:?}");
    assert_eq!(
        stdout(&o),
        format!(
            "play.tprl | preset tapestry | as played | {TAPESTRY_TOTALS}\n\
             play.tprl | preset mine.toml | what-if | {TAPESTRY_TOTALS}\n"
        )
    );
}

#[test]
fn export_refuses_a_built_in_name_and_an_existing_file() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("taken.toml"), "kept").unwrap();
    for (args, reason) in [
        (
            ["preset", "export", "beatoraja-style", "tapestry.toml"],
            "`tapestry` is the name of a built-in preset",
        ),
        (
            ["preset", "export", "beatoraja-style", "lr2-style.toml"],
            "`lr2-style` is the name of a built-in preset",
        ),
        (
            ["preset", "export", "tapestry", "My Rules.toml"],
            "`My Rules` is not a preset name",
        ),
        (
            ["preset", "export", "tapestry", "custom.toml.toml"],
            "`custom.toml` is not a preset name",
        ),
        (["preset", "export", "tapestry", "taken.toml"], ""),
        (
            ["preset", "export", "custom", "new.toml"],
            "`custom` is not a built-in preset (tapestry, beatoraja-style, lr2-style)",
        ),
    ] {
        let o = run(dir.path(), &args);
        assert_eq!(o.status.code(), Some(1), "{args:?}: {o:?}");
        assert!(o.stdout.is_empty(), "{args:?}: {o:?}");
        let err = String::from_utf8(o.stderr).unwrap();
        assert!(
            err.starts_with(&format!("eval-cli: {}: {reason}", args[3])),
            "{args:?}: {err}"
        );
    }
    let mut left: Vec<String> = fs::read_dir(dir.path())
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    left.sort();
    assert_eq!(left, ["taken.toml"]);
    assert_eq!(
        fs::read_to_string(dir.path().join("taken.toml")).unwrap(),
        "kept"
    );
}

#[test]
fn user_preset_named_like_a_built_in_is_refused() {
    let dir = folder();
    save(dir.path(), "play.tprl", &played(CHART));
    fs::write(
        dir.path().join("tapestry.toml"),
        rules_toml::preset_to_toml(&rules::tapestry()),
    )
    .unwrap();
    let o = run(
        dir.path(),
        &[
            "--chart",
            "chart.bms",
            "--preset",
            "tapestry.toml",
            "play.tprl",
        ],
    );
    assert_eq!(o.status.code(), Some(1), "{o:?}");
    assert!(o.stdout.is_empty(), "{o:?}");
    assert_eq!(
        String::from_utf8(o.stderr).unwrap().trim_end(),
        "eval-cli: tapestry.toml: `tapestry` is the name of a built-in preset"
    );
}

const BUDGET: usize = 512 << 20;

fn many_gauges(n: u16) -> RulePreset {
    let mut p = rules::tapestry();
    p.id = "many".to_owned();
    let first = p.gauges[0].clone();
    p.gauges = (0..n)
        .map(|i| {
            let mut g = first.clone();
            g.id = format!("g{i}");
            g.lamp = i;
            g
        })
        .collect();
    p
}

#[test]
fn a_record_over_the_memory_budget_is_refused() {
    let dir = folder();
    let preset = many_gauges(2_000);
    let mut record = played(CHART);
    record.events = (0..10_000)
        .map(|i| press(100 * (i + 1), i32::from(i % 2 == 0)))
        .collect();
    let chart = load_bms(CHART.as_bytes(), dir.path(), &LoadOptions::default())
        .unwrap()
        .chart;
    let needed = replay::verify::batch_bytes(&record, &chart, &preset).unwrap();
    assert!(needed > BUDGET, "{needed}");
    let refused =
        format!("refused: evaluating the record needs {needed} bytes, over the budget of {BUDGET}");

    let mut own = record.clone();
    own.preset = PresetRecord::of(&preset);
    save(dir.path(), "own.tprl", &own);
    save(dir.path(), "file.tprl", &record);
    fs::write(
        dir.path().join("many.toml"),
        rules_toml::preset_to_toml(&preset),
    )
    .unwrap();

    let o = run(dir.path(), &["--chart", "chart.bms", "own.tprl"]);
    assert_eq!(o.status.code(), Some(1), "{o:?}");
    assert!(o.stderr.is_empty(), "{o:?}");
    assert_eq!(
        stdout(&o),
        format!("own.tprl | recorded preset | {refused}\n")
    );
    let o = run(
        dir.path(),
        &[
            "--chart",
            "chart.bms",
            "--preset",
            "many.toml",
            "--preset",
            "tapestry",
            "file.tprl",
        ],
    );
    assert_eq!(o.status.code(), Some(1), "{o:?}");
    assert!(o.stderr.is_empty(), "{o:?}");
    let out = stdout(&o);
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(lines.len(), 2, "{out}");
    assert_eq!(
        lines[0],
        format!("file.tprl | preset many.toml | {refused}")
    );
    assert!(
        lines[1].starts_with("file.tprl | preset tapestry | as played"),
        "{out}"
    );
}

fn cancelled(chart: &str) -> PlayRecord {
    let mut record = played(chart);
    record.start_tuning = None;
    record.status.end = EndStatus::CancelledBeforePlayback(replay::CancelReason::Quit);
    record.status.finalized = TimeUs(0);
    record
}

#[test]
fn a_capture_cancelled_before_playback_has_no_played_attempt() {
    let dir = folder();
    let mut record = cancelled(OTHER_CHART);
    record.status.incomplete.overflow = true;
    save(dir.path(), "cancelled.tprl", &record);
    save(dir.path(), "play.tprl", &played(CHART));
    let o = run(
        dir.path(),
        &["--chart", "chart.bms", "cancelled.tprl", "play.tprl"],
    );
    assert_eq!(o.status.code(), Some(1), "{o:?}");
    assert_eq!(
        stdout(&o),
        format!(
            "cancelled.tprl | recorded preset | refused: the record has no played attempt: it \
             was cancelled before playback\n\
             play.tprl | recorded preset | as played | {TAPESTRY_TOTALS}\n"
        )
    );
}
