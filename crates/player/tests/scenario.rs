//! Scenario launch on the game's real threads (dev-tools): `tapestry
//! --dev-scenario <file>` over a library, input logs and sounds made here,
//! headless with a recording audio output and WARP offscreen.

#![cfg(feature = "dev-tools")]

use std::fs;
use std::io::{BufRead as _, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use bms_model::TimeUs;
use eval::{InputStart, PhysicalInputEvent};
use game::DeviceSettings;
use input::DeviceKind;
use replay::{
    BuildProvenance, ChartRecord, DecodeLimits, DeviceRecord, EndStatus, PlayRecord, PlayType,
    PresetRecord, ReceiveMethod, SourceRecord, Status, Versions,
};
use skin_model::media::ChromaLocation;

/// The exit scenario, as committed.
const EXIT: &str = include_str!("scenarios/exit.toml");

/// A chart's text: 120 BPM, `#WAV01` its folder's `key.wav`, four notes on
/// lane 1 at 2.0, 2.5, 3.0 and 3.5 s.
fn chart_text(title: &str) -> String {
    format!(
        "#PLAYER 1\n#TITLE {title}\n#ARTIST テスト\n#PLAYLEVEL 3\n#BPM 120\n\
         #WAV01 key.wav\n#00138:01\n#00111:01010101\n"
    )
}

/// A 50 ms mono 16-bit square wave at 44.1 kHz.
fn write_wav(path: &Path) {
    write_wav_at(path, 8_000);
}

/// [`write_wav`] of `amplitude`.
fn write_wav_at(path: &Path, amplitude: i16) {
    let samples: Vec<i16> = (0..2_205)
        .map(|i| if i % 50 < 25 { amplitude } else { -amplitude })
        .collect();
    let data = u32::try_from(samples.len() * 2).unwrap();
    let mut b = Vec::new();
    b.extend_from_slice(b"RIFF");
    b.extend_from_slice(&(36 + data).to_le_bytes());
    b.extend_from_slice(b"WAVEfmt ");
    b.extend_from_slice(&16_u32.to_le_bytes());
    b.extend_from_slice(&[1, 0, 1, 0]);
    b.extend_from_slice(&44_100_u32.to_le_bytes());
    b.extend_from_slice(&88_200_u32.to_le_bytes());
    b.extend_from_slice(&[2, 0, 16, 0]);
    b.extend_from_slice(b"data");
    b.extend_from_slice(&data.to_le_bytes());
    for s in samples {
        b.extend_from_slice(&s.to_le_bytes());
    }
    fs::write(path, b).unwrap();
}

/// Chart `name` titled `title` in its own folder of `library`.
fn write_chart(library: &Path, name: &str, title: &str) -> bms_model::Chart {
    let dir = library.join(name);
    fs::create_dir_all(&dir).unwrap();
    write_wav(&dir.join("key.wav"));
    let text = chart_text(title);
    fs::write(dir.join(format!("{name}.bms")), &text).unwrap();
    bms_parser::load_bms(text.as_bytes(), &dir, &Default::default())
        .unwrap()
        .chart
}

/// The refused chart `bad/bad.bms`: the loader does not read `#LNTYPE 2`.
fn write_refused(library: &Path) {
    let dir = library.join("bad");
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join("bad.bms"),
        "#TITLE 壊れた譜面\n#LNTYPE 2\n#00138:01\n#00111:01\n",
    )
    .unwrap();
}

/// The events that hit `chart`'s notes on time from one keyboard with the
/// default key config, kept where `keep` says by press time.
fn hits(chart: &bms_model::Chart, keep: impl Fn(TimeUs) -> bool) -> Vec<PhysicalInputEvent> {
    let profile = DeviceSettings::default().profile(&[DeviceKind::Keyboard], &[]);
    let all = input::autoplay(chart, &profile.sources[0]).unwrap();
    // Each note is a press and its release.
    all.chunks(2)
        .filter(|pair| keep(pair[0].received))
        .flatten()
        .copied()
        .collect()
}

/// An input log of `events` from `sources` keyboards, each with the
/// default key config.
fn write_log(path: &Path, events: &[PhysicalInputEvent], sources: usize) {
    let profile = DeviceSettings::default().profile(&[DeviceKind::Keyboard], &[]);
    let source = SourceRecord {
        kind: replay::DeviceKind::Keyboard,
        receive: ReceiveMethod::Scripted,
        profile: profile.sources[0].clone(),
        axis_out_of_range: 0,
    };
    let rec = PlayRecord {
        start_tuning: Some(replay::StartTuning::default()),
        versions: Versions {
            evaluator: 1,
            app: "test".to_owned(),
            provenance: BuildProvenance::Development,
        },
        chart: ChartRecord::default(),
        preset: PresetRecord::of(&rules::tapestry()),
        session_policy: "default".to_owned(),
        devices: DeviceRecord {
            sources: vec![source; sources],
            audio_offset: TimeUs(0),
            display_offset: TimeUs(0),
            wake: replay::WakePolicy::Timer {
                heartbeat_us: 1_000,
            },
        },
        play_type: PlayType::Full,
        speed: bms_model::Speed::NORMAL,
        start: InputStart {
            opened_at: TimeUs(-1_000_000),
            held: Vec::new(),
        },
        events: events.to_vec(),
        arrivals: Vec::new(),
        status: Status {
            end: EndStatus::PlayedToEnd,
            finalized: TimeUs(4_000_000),
            incomplete: replay::Incomplete::default(),
        },
    };
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, replay::encode(&rec)).unwrap();
}

/// A folder for a scenario file and what it names, and a data root.
struct Fixture {
    _dir: tempfile::TempDir,
    /// The scenario's folder.
    base: PathBuf,
    /// The data root's parent.
    appdata: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().join("scenario");
        fs::create_dir_all(base.join("library")).unwrap();
        let appdata = dir.path().join("appdata");
        Self {
            _dir: dir,
            base,
            appdata,
        }
    }

    fn library(&self) -> PathBuf {
        self.base.join("library")
    }

    fn data(&self) -> PathBuf {
        self.appdata.join("tapestry")
    }

    /// `tapestry --dev-scenario <file>` with `text` as the file, and a
    /// render bound that only catches a render thread that never answers.
    fn command(&self, text: &str) -> Command {
        let file = self.base.join("scenario.toml");
        fs::write(&file, text).unwrap();
        let mut command = Command::new(env!("CARGO_BIN_EXE_tapestry"));
        command
            .arg("--dev-scenario")
            .arg(&file)
            .args(["--dev-render-timeout", "600"])
            .env("LOCALAPPDATA", &self.appdata);
        command
    }

    fn run(&self, text: &str) -> (Output, String, String) {
        self.output(&mut self.command(text))
    }

    /// [`run`](Self::run) with the result's injected refusals `faults`
    /// (`TAPESTRY_DEV_RESULT_FAULTS`).
    fn run_with(&self, text: &str, faults: &str) -> (Output, String, String) {
        self.output(self.command(text).env("TAPESTRY_DEV_RESULT_FAULTS", faults))
    }

    /// [`run`](Self::run), stopped at `limit`: `None` when the run did
    /// not end by then, the child then killed and waited for.
    fn run_bounded(
        &self,
        text: &str,
        limit: std::time::Duration,
    ) -> Option<(Output, String, String)> {
        let mut child = self
            .command(text)
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let begun = std::time::Instant::now();
        while child.try_wait().unwrap().is_none() {
            if begun.elapsed() >= limit {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        let out = child.wait_with_output().unwrap();
        let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
        let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
        Some((out, stdout, stderr))
    }

    /// `command` run to its end within `limit`, both streams drained by a
    /// reader thread each while it runs; past `limit` the child is killed
    /// and reaped, and the test fails with what it printed so far.
    fn run_drained(
        &self,
        command: &mut Command,
        limit: std::time::Duration,
    ) -> (Output, String, String) {
        use std::io::Read as _;
        let mut child = command
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let drain = |mut r: Box<dyn std::io::Read + Send>| {
            let (tx, rx) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                let mut bytes = Vec::new();
                let _ = r.read_to_end(&mut bytes);
                let _ = tx.send(bytes);
            });
            rx
        };
        let out = drain(Box::new(child.stdout.take().unwrap()));
        let err = drain(Box::new(child.stderr.take().unwrap()));
        let begun = std::time::Instant::now();
        let status = loop {
            if let Some(status) = child.try_wait().unwrap() {
                break Some(status);
            }
            if begun.elapsed() >= limit {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        };
        let read = |rx: std::sync::mpsc::Receiver<Vec<u8>>| {
            let bytes = rx
                .recv_timeout(std::time::Duration::from_secs(10))
                .unwrap_or_default();
            String::from_utf8_lossy(&bytes).into_owned()
        };
        let (stdout, stderr) = (read(out), read(err));
        let Some(status) = status else {
            panic!("the run did not end within {limit:?}\n{stdout}\n{stderr}");
        };
        let output = Output {
            status,
            stdout: stdout.clone().into_bytes(),
            stderr: stderr.clone().into_bytes(),
        };
        (output, stdout, stderr)
    }

    fn output(&self, command: &mut Command) -> (Output, String, String) {
        let out = command.output().unwrap();
        let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
        let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
        (out, stdout, stderr)
    }

    /// The saved records of a played attempt, oldest first, and how many
    /// captures were cancelled before playback (a quit in READY saves
    /// one).
    fn played_records(&self) -> (Vec<PathBuf>, usize) {
        let all = self.records();
        let (played, cancelled): (Vec<PathBuf>, Vec<PathBuf>) = all.into_iter().partition(|p| {
            replay::decode(&fs::read(p).unwrap(), &DecodeLimits::default())
                .unwrap()
                .played()
        });
        (played, cancelled.len())
    }

    /// Every saved record, oldest first.
    fn records(&self) -> Vec<PathBuf> {
        let mut found = Vec::new();
        let Ok(charts) = fs::read_dir(self.data().join("records")) else {
            return found;
        };
        for chart in charts {
            for f in fs::read_dir(chart.unwrap().path()).unwrap() {
                let path = f.unwrap().path();
                if path.extension().is_some_and(|e| e == "tprl") {
                    found.push(path);
                }
            }
        }
        found.sort_by_key(|p| fs::metadata(p).unwrap().modified().unwrap());
        found
    }
}

/// The scenario of `steps`, over `library`, with `out` as its output.
fn scenario(steps: &[&str]) -> String {
    let mut text = "version = 9\noutput = \"out\"\n[library]\nroots = [\"library\"]\n".to_owned();
    for s in steps {
        text.push_str("[[step]]\n");
        text.push_str(s);
        text.push('\n');
    }
    text
}

/// The bound of a run whose test asserts its end.
const RUN_LIMIT: std::time::Duration = std::time::Duration::from_secs(600);

/// The number after `key ` in the record line `l`.
fn figure(l: &str, key: &str) -> i64 {
    l.split(&format!("{key} "))
        .nth(1)
        .and_then(|r| r.split(' ').next())
        .and_then(|n| n.trim_end_matches(',').parse().ok())
        .unwrap_or_else(|| panic!("no {key} in {l}"))
}

/// A fixture with chart A and the log `logs/k7.tprl` hitting a one-note
/// chart's key 7.
fn practice_fixture() -> Fixture {
    let fx = Fixture::new();
    write_chart(&fx.library(), "a", "譜面A");
    let key7 = bms_parser::load_bms(
        b"#BPM 120\n#00119:0000000000010000\n",
        &fx.base,
        &Default::default(),
    )
    .unwrap()
    .chart;
    write_log(
        &fx.base.join("logs").join("k7.tprl"),
        &hits(&key7, |_| true),
        1,
    );
    fx
}

/// One practice round of chart A with a 2.5 s lead-in, then quit.
fn practice_scenario() -> String {
    scenario(&[
        "practice = { path = \"library/a/a.bms\", from = 1, to = 2, speed = 100, \
         lead_in_ms = 2500, gauge = 20, repeat = true, input = \"logs/k7.tprl\", rounds = 1 }",
        "quit = {}",
    ])
}

/// The lines of `stdout` that start with `prefix`.
fn lines<'a>(stdout: &'a str, prefix: &str) -> Vec<&'a str> {
    stdout.lines().filter(|l| l.starts_with(prefix)).collect()
}

fn int(t: &toml::Table, table: &str, key: &str) -> Option<i64> {
    t.get(table)?.get(key)?.as_integer()
}

/// The exit scenario: chart A by autoplay and its result under each
/// preset, A again with an input log played to the end, retried from the
/// result, retried during the play, quit during the play to its result and
/// left there, then B found by search, then one practice round of A at
/// 75 % with the log, left before the next round opens; the steps run in
/// scene order, the log's plays are saved, re-evaluate equal and are
/// counted into the bests, the round is saved as a section repeat at 75 %
/// played to the end, and the capture is the log's first play's frame.
#[test]
fn exit_scenario_plays_select_result_retry_repeatedly() {
    let fx = Fixture::new();
    let a = write_chart(&fx.library(), "a", "譜面A");
    write_chart(&fx.library(), "b", "譜面B");
    write_refused(&fx.library());
    // Notes 1 and 3 hit, 2 and 4 missed.
    let first = |t: TimeUs| (2_000_000..2_250_000).contains(&t.0);
    let third = |t: TimeUs| (3_000_000..3_250_000).contains(&t.0);
    let log = hits(&a, |t| first(t) || third(t));
    assert_eq!(log.len(), 4);
    assert!(log.iter().all(|e| first(e.received) || third(e.received)));
    write_log(&fx.base.join("logs").join("a.tprl"), &log, 1);
    assert!(!fx.data().join("player.toml").exists());

    let (out, stdout, stderr) = fx.run(EXIT);
    assert_eq!(out.status.code(), Some(0), "{stdout}\n{stderr}");

    // The scene order: each step as it starts, among the choices, the
    // plays' starts and their reports.
    let scene: Vec<&str> = stdout
        .lines()
        .filter(|l| {
            (l.starts_with("dev: scenario: step ") && !l.contains("): wrote "))
                || l.starts_with("select: chose ")
                || *l == "play started"
                || l.starts_with("play ") && l.as_bytes().get(5).is_some_and(u8::is_ascii_digit)
        })
        .collect();
    let expected = [
        "dev: scenario: step 1 (select)",
        "select: chose a.bms",
        "dev: scenario: step 2 (play)",
        "play started",
        "play 1: Completed; perfect 4 great 0 good 0 bad 0 poor 0",
        "dev: scenario: step 3 (result)",
        "dev: scenario: step 4 (result)",
        "dev: scenario: step 5 (result)",
        "dev: scenario: step 6 (result)",
        "dev: scenario: step 7 (capture)",
        "dev: scenario: step 8 (select)",
        "select: chose a.bms",
        "dev: scenario: step 9 (play)",
        "play started",
        "play 1: Completed; perfect 2 great 0 good 0 bad 0 poor 2",
        "dev: scenario: step 10 (result)",
        "dev: scenario: step 11 (play)",
        "play started",
        // Where a cut lands depends on the machine's timing: what the
        // aborted plays judged is not pinned here (`until_fires_once_at_its_time`
        // pins the time a cut is sent).
        "play 2: Aborted(Retry); ",
        "dev: scenario: step 12 (play)",
        "play started",
        "play 3: Aborted(Quit); ",
        // The quit while the chart plays closes it, then shows its result.
        "dev: scenario: step 13 (result)",
        "dev: scenario: step 14 (select)",
        "select: chose b.bms",
        "dev: scenario: step 15 (play)",
        "play started",
        "play 1: Completed; perfect 4 great 0 good 0 bad 0 poor 0",
        "dev: scenario: step 16 (result)",
        "dev: scenario: step 17 (practice)",
        "select: chose a.bms to practice ",
        "play started",
        // The log's presses fall on 1× times: at 75 % they miss.
        "play 1: Completed; ",
        // The rounds are left before the next opens, back to the page.
        "dev: scenario: step 18 (quit)",
    ];
    assert_eq!(
        scene.len(),
        expected.len(),
        "{scene:#?}\n{stdout}\n{stderr}"
    );
    for (line, start) in scene.iter().zip(expected) {
        assert!(line.starts_with(start), "{line} is not {start}:\n{stdout}");
    }
    for play in lines(&stdout, "play ")
        .iter()
        .filter(|l| l.contains("; perfect "))
    {
        assert!(play.ends_with("re-evaluation matches live: true"), "{play}");
    }
    // The default preset, then the what-ifs, labelled and evaluated.
    let viewing = lines(&stdout, "result: viewing ");
    assert!(
        viewing[0].starts_with("result: viewing beatoraja-style (as played)"),
        "{stdout}"
    );
    for (line, name) in viewing[1..3].iter().zip(["tapestry", "lr2-style"]) {
        assert!(
            line.starts_with(&format!("result: viewing {name} (what-if, ")),
            "{line}"
        );
    }
    let evaluated = lines(&stdout, "result: evaluated ");
    assert!(evaluated.len() >= 2, "{stdout}");

    // The log's three plays, none of autoplay's: the completed one holds
    // the whole log, and each aborted one the log replayed from its first
    // event up to where it was cut; the figures of each were measured
    // with no allocation in the render thread's app region.
    let (records, cancelled) = fx.played_records();
    assert_eq!(records.len(), 4, "{records:?}");
    // The rounds are left before the next opens: no capture is cancelled.
    assert_eq!(cancelled, 0);
    let decoded: Vec<PlayRecord> = records
        .iter()
        .map(|r| replay::decode(&fs::read(r).unwrap(), &DecodeLimits::default()).unwrap())
        .collect();
    let statuses = [
        EndStatus::PlayedToEnd,
        EndStatus::EndedMidway,
        EndStatus::EndedMidway,
    ];
    assert_eq!(decoded[0].events, log);
    // Each starts with the tuning its opening took from the adjustment
    // controls: a solved multiplier, which only the reducer has.
    for rec in &decoded {
        let tuning = rec.start_tuning.expect("a played record's tuning");
        assert!(tuning.hispeed.is_some(), "{tuning:?}");
    }
    for ((rec, path), status) in decoded.iter().zip(&records).zip(statuses) {
        assert_eq!(rec.status.end, status, "{}", path.display());
        assert!(
            !rec.events.is_empty() && log.starts_with(&rec.events),
            "{}: {:?}",
            path.display(),
            rec.events
        );
    }
    // The practice round: a section repeat of the whole chart at 75 %,
    // played to the end, holding the log replayed from its start.
    let round = &decoded[3];
    let replay::PlayType::SectionRepeat(practice) = &round.play_type else {
        panic!("{:?}", round.play_type);
    };
    assert_eq!(practice.attempt, 1);
    assert_eq!(practice.lead_in, TimeUs(2_000_000));
    let twenty = rules::GaugeValue(20 * rules::GaugeValue::PERCENT);
    assert_eq!(practice.initial_gauges[0].value, twenty);
    assert_eq!(round.speed, bms_model::Speed::from_twentieths(15).unwrap());
    assert_eq!(round.status.end, EndStatus::PlayedToEnd);
    assert_eq!(round.events, log);
    for (rec, path) in decoded.iter().zip(&records) {
        assert_eq!(rec.devices.sources[0].receive, ReceiveMethod::Scripted);
        let m: toml::Table = fs::read_to_string(path.with_extension("measure.toml"))
            .unwrap()
            .parse()
            .unwrap();
        assert!(int(&m, "render_cpu_us", "count").unwrap() > 0, "{m:?}");
        assert_eq!(int(&m, "allocations", "render_app"), Some(0), "{m:?}");
    }

    // The bests: four plays of A counted live, the best set by the
    // completed full play (a round at 75 % sets none); B's autoplay counts
    // nothing.
    assert_eq!(
        lines(&stdout, "bests: the play was counted").len(),
        4,
        "{stdout}"
    );
    let (library, _) = library::Library::open(&fx.data().join("library.db")).unwrap();
    let scores = library
        .bests(&decoded[0].preset.sha256, library::LN_MODE)
        .unwrap();
    assert_eq!(scores.len(), 1, "{scores:?}");
    let score = scores.values().next().unwrap();
    assert_eq!(score.plays, 4);
    let best = score.best.as_ref().unwrap();
    assert_eq!((best.ex, best.bp, best.full_combo), (4, 2, false));

    // The capture: a PNG of the first play after its step, the log's.
    let png = fs::read(fx.base.join("out").join("a-log.png")).unwrap();
    assert!(png.starts_with(b"\x89PNG\r\n\x1a\n"));
    let all: Vec<&str> = stdout.lines().collect();
    let at = |pred: &dyn Fn(&str) -> bool, from: usize| {
        all.iter()
            .skip(from)
            .position(|l| pred(l))
            .map(|i| i + from)
    };
    let step9 = at(&|l| l == "dev: scenario: step 9 (play)", 0).unwrap();
    let wrote = at(
        &|l| l.starts_with("dev: scenario: step 7 (capture): wrote "),
        0,
    )
    .unwrap();
    let reported = at(&|l| l.starts_with("play 1: "), step9).unwrap();
    assert!(step9 < wrote && wrote < reported, "{stdout}");
}

/// Chart `tail/tail.bms`: [`chart_text`]'s four notes, and a 4 s BGM sound
/// from 2.0 s, so its audio tail sounds from completion (about 3.7 s) to
/// 6.0 s.
fn write_tail_chart(library: &Path) {
    let dir = library.join("tail");
    fs::create_dir_all(&dir).unwrap();
    write_wav(&dir.join("key.wav"));
    let samples: Vec<i16> = (0..4 * 44_100)
        .map(|i| if i % 100 < 50 { 2_000 } else { -2_000 })
        .collect();
    let data = u32::try_from(samples.len() * 2).unwrap();
    let mut b = Vec::new();
    b.extend_from_slice(b"RIFF");
    b.extend_from_slice(&(36 + data).to_le_bytes());
    b.extend_from_slice(b"WAVEfmt ");
    b.extend_from_slice(&16_u32.to_le_bytes());
    b.extend_from_slice(&[1, 0, 1, 0]);
    b.extend_from_slice(&44_100_u32.to_le_bytes());
    b.extend_from_slice(&88_200_u32.to_le_bytes());
    b.extend_from_slice(&[2, 0, 16, 0]);
    b.extend_from_slice(b"data");
    b.extend_from_slice(&data.to_le_bytes());
    for s in samples {
        b.extend_from_slice(&s.to_le_bytes());
    }
    fs::write(dir.join("bgm.wav"), b).unwrap();
    let text = format!("{}#WAV02 bgm.wav\n#00101:02\n", chart_text("余韻"));
    fs::write(dir.join("tail.bms"), text).unwrap();
}

/// The quit key timed after the play completes, its BGM still sounding
/// (`command = "skip"`), skips the tail to the play's result, which the
/// next step leaves; the play is complete and saved as played to the end.
#[test]
fn a_skip_after_completion_lands_on_the_result() {
    let fx = Fixture::new();
    write_tail_chart(&fx.library());
    let (out, stdout, stderr) = fx.run(&scenario(&[
        "select = { path = \"library/tail/tail.bms\" }",
        "play = { input = \"auto\", until = { at_ms = 4500, command = \"skip\" } }",
        "result = \"back\"",
        "quit = {}",
    ]));
    assert_eq!(out.status.code(), Some(0), "{stdout}\n{stderr}");
    let plays = lines(&stdout, "play 1: ");
    assert_eq!(plays.len(), 1, "{stdout}");
    assert!(plays[0].starts_with("play 1: Completed"), "{stdout}");
    assert!(!lines(&stdout, "result: viewing ").is_empty(), "{stdout}");
}

/// With the transition probe on (`TAPESTRY_LOOP_PROBE`), a scenario
/// prints its marks once, before its transition record.
#[test]
fn a_scenario_prints_the_transition_probes_marks_once() {
    let fx = Fixture::new();
    write_tail_chart(&fx.library());
    let (out, stdout, stderr) = fx.output(
        fx.command(&scenario(&[
            "select = { path = \"library/tail/tail.bms\" }",
            "play = { input = \"auto\", until = \"end\" }",
            "result = \"back\"",
            "quit = {}",
        ]))
        .env("TAPESTRY_LOOP_PROBE", "1"),
    );
    assert_eq!(out.status.code(), Some(0), "{stdout}\n{stderr}");
    let at = |prefix: &str| -> Vec<usize> {
        stdout
            .lines()
            .enumerate()
            .filter(|(_, l)| l.starts_with(prefix))
            .map(|(i, _)| i)
            .collect()
    };
    let dropped = at("dev: probe-dropped ");
    assert_eq!(dropped.len(), 1, "{stdout}");
    assert!(
        at("dev: probe ").iter().any(|&i| i < dropped[0]),
        "{stdout}"
    );
    let record = at("dev: transition");
    assert!(!record.is_empty(), "{stdout}");
    assert!(record.iter().all(|&i| i > dropped[0]), "{stdout}");
}

/// The quit key timed while the chart plays (`command = "quit"`) ends the
/// play midway on its result, which the next step leaves for selection.
#[test]
fn a_quit_while_playing_lands_on_the_result() {
    let fx = Fixture::new();
    write_tail_chart(&fx.library());
    let (out, stdout, stderr) = fx.run(&scenario(&[
        "select = { path = \"library/tail/tail.bms\" }",
        "play = { input = \"auto\", until = { at_ms = 2250, command = \"quit\" } }",
        "result = \"back\"",
        "select = { path = \"library/tail/tail.bms\" }",
        "play = { input = \"auto\", until = \"end\" }",
        "result = \"back\"",
        "quit = {}",
    ]));
    assert_eq!(out.status.code(), Some(0), "{stdout}\n{stderr}");
    let plays = lines(&stdout, "play 1: ");
    assert_eq!(plays.len(), 2, "{stdout}");
    assert!(plays[0].starts_with("play 1: Aborted(Quit)"), "{stdout}");
    assert!(plays[1].starts_with("play 1: Completed"), "{stdout}");
    let at = |prefix: &str| stdout.lines().position(|l| l.starts_with(prefix));
    let viewing = at("result: viewing ").unwrap();
    assert!(at("play 1: Aborted(Quit)").unwrap() < viewing, "{stdout}");
    assert!(
        viewing < at("dev: scenario: step 4 (select)").unwrap(),
        "{stdout}"
    );
}

/// A `quit` timed after the play completes lands on its result, as a skip
/// does, but the play is not ended midway: the run fails at that step,
/// naming `skip`.
#[test]
fn a_quit_after_completion_fails_naming_skip() {
    let fx = Fixture::new();
    write_tail_chart(&fx.library());
    let (out, stdout, stderr) = fx.run(&scenario(&[
        "select = { path = \"library/tail/tail.bms\" }",
        "play = { input = \"auto\", until = { at_ms = 4500, command = \"quit\" } }",
        "quit = {}",
    ]));
    assert_eq!(out.status.code(), Some(1), "{stdout}\n{stderr}");
    assert!(
        stderr.contains(
            "step 2 (play): the quit came after the play completed, which skips to its result"
        ),
        "{stderr}"
    );
}

/// A play whose chart was refused fails the run at that step: exit 1,
/// naming it and the choice, and no step after it runs.
#[test]
fn unrunnable_step_exits_one() {
    let fx = Fixture::new();
    write_refused(&fx.library());
    let (out, stdout, stderr) = fx.run(&scenario(&[
        "select = { path = \"library/bad/bad.bms\" }",
        "play = { input = \"auto\", until = \"end\" }",
        "quit = {}",
    ]));
    assert_eq!(out.status.code(), Some(1), "{stdout}\n{stderr}");
    assert!(
        stderr.contains("step 2 (play): the chart chosen at step 1 was refused"),
        "{stderr}"
    );
    assert!(lines(&stdout, "play started").is_empty(), "{stdout}");
    assert!(
        lines(&stdout, "dev: scenario: step 3").is_empty(),
        "{stdout}"
    );
    // The run's error leads; what else went wrong follows it.
    let at = |prefix: &str| stderr.lines().position(|l| l.starts_with(prefix));
    let primary = at("dev: scenario: step 2 (play): the chart chosen at step 1").unwrap();
    let also = at("dev: scenario: also: step 3 (quit) did not run").unwrap();
    assert!(primary < also, "{stderr}");
}

/// A render thread stuck writing a capture (stalled by the test hook) ends
/// the run with 1 within the render bound: the play's end is not
/// answered, the capture fails, and the thread is left to the process's
/// exit.
#[test]
fn a_stalled_capture_exits_one_within_the_bound() {
    use std::time::{Duration, Instant};
    let fx = Fixture::new();
    write_chart(&fx.library(), "a", "譜面A");
    let file = fx.base.join("scenario.toml");
    fs::write(
        &file,
        scenario(&[
            "capture = { at = 0, file = \"a.png\" }",
            "select = { path = \"library/a/a.bms\" }",
            "play = { input = \"auto\", until = \"end\" }",
            "result = \"back\"",
            "quit = {}",
        ]),
    )
    .unwrap();
    let begun = Instant::now();
    let mut child = Command::new(env!("CARGO_BIN_EXE_tapestry"))
        .arg("--dev-scenario")
        .arg(&file)
        .args(["--dev-render-timeout", "20"])
        .env("LOCALAPPDATA", &fx.appdata)
        .env("TAPESTRY_DEV_CAPTURE_STALL_MS", "600000")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // Far below the stall: the run must not wait for it.
    let bound = Duration::from_secs(300);
    while child.try_wait().unwrap().is_none() {
        if begun.elapsed() > bound {
            let _ = child.kill();
            panic!("the run did not end within {} s", bound.as_secs());
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    let out = child.wait_with_output().unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(1), "{stdout}\n{stderr}");
    assert!(
        stderr.contains("step 1 (capture): the render thread did not answer"),
        "{stderr}"
    );
    assert!(
        stderr.contains("the render thread did not end cleanly"),
        "{stderr}"
    );
    assert!(!fx.base.join("out").join("a.png").exists());
}

/// A file of another version is refused for its version, whatever else it
/// holds, before the library opens; one without a version too.
#[test]
fn other_scenario_version_is_refused() {
    let fx = Fixture::new();
    let (out, _, stderr) = fx.run("version = 10\nwhat_v10_adds = true\n");
    assert_eq!(out.status.code(), Some(1), "{stderr}");
    assert!(
        stderr.contains("version 10 is not supported; this build reads version 9"),
        "{stderr}"
    );
    assert!(!stderr.contains("what_v10_adds"), "{stderr}");
    assert!(!fx.data().join("library.db").exists());
    // The previous version too: its files are refused, never read.
    let old = scenario(&["quit = {}"]).replacen("version = 9", "version = 8", 1);
    let (out, _, stderr) = fx.run(&old);
    assert_eq!(out.status.code(), Some(1), "{stderr}");
    assert!(
        stderr.contains("version 8 is not supported; this build reads version 9"),
        "{stderr}"
    );
    assert!(!fx.data().join("library.db").exists());
    let (out, _, stderr) = fx.run("[library]\nroots = [\"library\"]\n");
    assert_eq!(out.status.code(), Some(1), "{stderr}");
    assert!(
        stderr.contains("no version; this build reads version 9"),
        "{stderr}"
    );
    assert!(!fx.data().join("library.db").exists());
}

/// A scenario's `size` sets the frames' size, and its captures keep their
/// axes: a loading frame, a READY frame by time since READY, two chart
/// times on one play, each with what its frame was beside it. A later
/// chart time sits on the play's own axis, past READY.
#[test]
fn a_sized_scenario_captures_on_each_axis() {
    let fx = Fixture::new();
    write_chart(&fx.library(), "a", "譜面A");
    let text = scenario(&[
        "capture = { loading = true, file = \"load.png\" }",
        "capture = { ready_at = 200, file = \"ready.png\" }",
        "capture = { at = 200, file = \"start.png\" }",
        "capture = { at = 2500, file = \"note.png\" }",
        "select = { path = \"library/a/a.bms\" }",
        "play = { input = \"auto\", until = \"end\" }",
        "result = \"back\"",
        "quit = {}",
    ])
    .replacen(
        "output = \"out\"\n",
        "output = \"out\"\nsize = [640, 360]\n",
        1,
    );
    let (out, stdout, stderr) = fx.run(&text);
    assert_eq!(out.status.code(), Some(0), "{stdout}\n{stderr}");
    let dir = fx.base.join("out");
    for (name, axis, phase) in [
        ("load", "loading", "loading"),
        ("ready", "ready", "ready"),
        ("start", "chart", "play"),
        ("note", "chart", "play"),
    ] {
        let png = fs::read(dir.join(format!("{name}.png"))).unwrap();
        assert_eq!(&png[..4], b"\x89PNG", "{name}");
        // 8-bit RGBA at the file's size.
        assert_eq!(
            (
                u32::from_be_bytes(png[16..20].try_into().unwrap()),
                u32::from_be_bytes(png[20..24].try_into().unwrap()),
                png[24],
                png[25]
            ),
            (640, 360, 8, 6),
            "{name}"
        );
        let side = fs::read_to_string(dir.join(format!("{name}.json"))).unwrap();
        assert_eq!(side_value(&side, "axis"), axis, "{side}");
        assert_eq!(side_value(&side, "phase"), phase, "{side}");
    }
    let side = |name: &str| fs::read_to_string(dir.join(format!("{name}.json"))).unwrap();
    assert!(side_num(&side("ready"), "ready_us") >= 200_000);
    assert!(side_num(&side("ready"), "chart_us") < 0);
    assert!(side_num(&side("start"), "chart_us") >= 0);
    let note = side("note");
    assert!(side_num(&note, "chart_us") >= 2_500_000);
    // Its view's own: the evaluator had passed a note by then, and judged
    // the notes at 2.0 s and later.
    let finalized = side_num(&note, "finalized_us");
    assert!(
        (1..=side_num(&note, "chart_us")).contains(&finalized),
        "{note}"
    );
    assert!(side_num(&note, "events") >= 1, "{note}");
    assert_ne!(side_num(&side("start"), "frame"), side_num(&note, "frame"));
}

/// `play --dev-headless --dev-size` writes its frames at that size.
#[test]
fn a_headless_play_takes_a_size() {
    let fx = Fixture::new();
    write_chart(&fx.library(), "a", "譜面A");
    let frames = fx.base.join("frames");
    fs::create_dir_all(&frames).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_tapestry"))
        .arg("play")
        .arg(fx.library().join("a").join("a.bms"))
        .args(["--auto", "--dev-headless", "--dev-size", "320x180"])
        .arg("--dev-frames")
        .arg(&frames)
        .args(["--dev-render-timeout", "600"])
        .env("LOCALAPPDATA", &fx.appdata)
        .output()
        .unwrap();
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let mut seen = 0;
    for entry in fs::read_dir(&frames).unwrap() {
        let png = fs::read(entry.unwrap().path()).unwrap();
        assert_eq!(u32::from_be_bytes(png[16..20].try_into().unwrap()), 320);
        assert_eq!(u32::from_be_bytes(png[20..24].try_into().unwrap()), 180);
        seen += 1;
    }
    assert!(seen > 0);
}

/// Each chart slot's lag in a capture's sidecar `side`: the chart time of
/// the play frame it was seen on and the lag, µs (`None` for none).
fn side_chart_lag(side: &str) -> Vec<Option<(i64, i64)>> {
    let key = "\"chart_lag\":[";
    let from = side
        .find(key)
        .unwrap_or_else(|| panic!("chart_lag in {side}"))
        + key.len();
    let mut out = Vec::new();
    let mut rest = &side[from..];
    loop {
        if let Some(r) = rest.strip_prefix("null") {
            out.push(None);
            rest = r;
        } else if let Some(r) = rest.strip_prefix('[') {
            let end = r.find(']').unwrap();
            let (at, lag) = r[..end].split_once(',').unwrap();
            out.push(Some((at.parse().unwrap(), lag.parse().unwrap())));
            rest = &r[end + 1..];
        }
        match rest.strip_prefix(',') {
            Some(r) => rest = r,
            None => break,
        }
    }
    assert!(rest.starts_with(']'), "chart_lag in {side}");
    out
}

/// A fixture's whole folder copied under the target's test temp folder,
/// named `name` and the time, when the test fails or
/// `TAPESTRY_SCENARIO_KEEP` is set: the run's captures, display lists,
/// measure and output stay to be read. Declared after its fixture, so it
/// copies before the fixture's folder is removed.
struct KeepOnFailure {
    root: PathBuf,
    name: &'static str,
}

impl KeepOnFailure {
    fn of(fx: &Fixture, name: &'static str) -> Self {
        Self {
            root: fx._dir.path().to_path_buf(),
            name,
        }
    }
}

impl Drop for KeepOnFailure {
    fn drop(&mut self) {
        if !std::thread::panicking() && std::env::var_os("TAPESTRY_SCENARIO_KEEP").is_none() {
            return;
        }
        fn copy(from: &Path, to: &Path) -> std::io::Result<()> {
            fs::create_dir_all(to)?;
            for e in fs::read_dir(from)? {
                let e = e?;
                let (path, into) = (e.path(), to.join(e.file_name()));
                // A link (a scenario's junction) is not followed.
                if e.file_type()?.is_symlink() {
                    continue;
                }
                if e.file_type()?.is_dir() {
                    copy(&path, &into)?;
                } else {
                    fs::copy(&path, &into)?;
                }
            }
            Ok(())
        }
        let ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_millis());
        let to = Path::new(env!("CARGO_TARGET_TMPDIR"))
            .join("kept")
            .join(format!("{}-{ms}", self.name));
        match copy(&self.root, &to) {
            Ok(()) => eprintln!("kept the fixture at {}", to.display()),
            Err(e) => eprintln!("keeping the fixture at {} failed: {e}", to.display()),
        }
    }
}

/// `key` of a sidecar's JSON, as written.
fn side_value(side: &str, key: &str) -> String {
    let rest = side
        .split(&format!("\"{key}\":"))
        .nth(1)
        .unwrap_or_else(|| panic!("no {key}: {side}"));
    rest.split([',', '}'])
        .next()
        .unwrap()
        .trim_matches('"')
        .to_owned()
}

/// A number of a sidecar's JSON.
fn side_num(side: &str, key: &str) -> i64 {
    side_value(side, key)
        .parse()
        .unwrap_or_else(|_| panic!("{key} in {side}"))
}

/// A READY capture in a practice round runs on that round's READY: its
/// lead-in of other than a second and its start at any chart time, at
/// chart time past 0 too, its elapsed time counted from its own origin.
#[test]
fn a_ready_capture_follows_a_practices_lead_in_and_start() {
    for (from, start) in [(1_i64, 0_i64), (2, 2_000_000)] {
        let fx = Fixture::new();
        write_chart(&fx.library(), "a", "譜面A");
        let key7 = bms_parser::load_bms(
            b"#BPM 120\n#00119:0000000000010000\n",
            &fx.base,
            &Default::default(),
        )
        .unwrap()
        .chart;
        write_log(
            &fx.base.join("logs").join("k7.tprl"),
            &hits(&key7, |_| true),
            1,
        );
        let practice = format!(
            "practice = {{ path = \"library/a/a.bms\", from = {from}, to = 2, speed = 100, \
             lead_in_ms = 2000, gauge = 20, repeat = true, input = \"logs/k7.tprl\", rounds = 1 }}"
        );
        let (out, stdout, stderr) = fx.run(&scenario(&[
            "select = { path = \"library/a/a.bms\" }",
            "play = { input = \"auto\", until = \"end\" }",
            "result = \"back\"",
            "capture = { ready_at = 1500, file = \"r.png\" }",
            &practice,
            "quit = {}",
        ]));
        assert_eq!(out.status.code(), Some(0), "{stdout}\n{stderr}");
        let side = fs::read_to_string(fx.base.join("out").join("r.json")).unwrap();
        assert_eq!(side_value(&side, "phase"), "ready", "{side}");
        // A round's READY begins 200 ms before its lead-in (design.md
        // "Mid-Chart Start and Section Repeat").
        let origin = start - 2_000_000 - 200_000;
        assert_eq!(side_num(&side, "ready_origin_us"), origin, "{side}");
        assert_eq!(side_num(&side, "play_at_us"), start, "{side}");
        let elapsed = side_num(&side, "ready_us");
        assert!((1_500_000..2_200_000).contains(&elapsed), "{side}");
        assert_eq!(elapsed, side_num(&side, "chart_us") - origin, "{side}");
    }
}

/// A frame of the audio tail says so, its chart time past the end of
/// evaluation; `completed_us` names when the frame's drawing ended.
#[test]
fn a_tail_frames_sidecar_says_tail() {
    let fx = Fixture::new();
    write_tail_chart(&fx.library());
    let (out, stdout, stderr) = fx.run(&scenario(&[
        "capture = { at = 1000, file = \"play.png\" }",
        "capture = { at = 4500, file = \"tail.png\" }",
        "select = { path = \"library/tail/tail.bms\" }",
        "play = { input = \"auto\", until = \"end\" }",
        "result = \"back\"",
        "quit = {}",
    ]));
    assert_eq!(out.status.code(), Some(0), "{stdout}\n{stderr}");
    let read = |n: &str| fs::read_to_string(fx.base.join("out").join(n)).unwrap();
    assert_eq!(side_value(&read("play.json"), "phase"), "play");
    let tail = read("tail.json");
    assert_eq!(side_value(&tail, "phase"), "tail", "{tail}");
    assert!(side_num(&tail, "completed_us") > 0, "{tail}");
}

/// A frame of Closing says so: a log that presses nothing fails the HAZARD
/// gauge at its first miss, and the first frame drawn from a view with
/// Closing's start names that phase. No frame of Closing is guaranteed: a
/// render thread starved through all of it draws none, and the capture
/// then fails the run, which still reports the play's Closing. Which
/// chart time first shows Closing is the real threads' timing; the phase
/// for each view is fixed in `a_phase_is_one_decision_over_its_inputs`
/// (src/dev/scenario.rs).
#[test]
fn a_closing_frames_sidecar_says_closing() {
    let fx = Fixture::new();
    write_chart(&fx.library(), "a", "譜面A");
    write_log(&fx.base.join("logs").join("none.tprl"), &[], 1);
    fs::create_dir_all(fx.data()).unwrap();
    fs::write(
        fx.data().join("player.toml"),
        "version = 2\ndisplayed_gauge = 5\non_failure = \"close\"\n",
    )
    .unwrap();
    let (out, stdout, stderr) = fx.run(&scenario(&[
        "capture = { closing_at = 0, file = \"c.png\" }",
        "select = { path = \"library/a/a.bms\" }",
        "play = { input = \"logs/none.tprl\", until = \"end\" }",
        "result = \"back\"",
        "quit = {}",
    ]));
    assert_eq!(lines(&stdout, "closing: ").len(), 1, "{stdout}");
    if out.status.code() == Some(1) {
        let missed = "dev: scenario: step 1 (capture): \
                      the play ended before a frame at 0 ms on its closing axis";
        assert!(
            stdout.lines().chain(stderr.lines()).any(|l| l == missed),
            "{stdout}\n{stderr}"
        );
        assert!(!fx.base.join("out").join("c.json").exists());
        return;
    }
    assert_eq!(out.status.code(), Some(0), "{stdout}\n{stderr}");
    let side = fs::read_to_string(fx.base.join("out").join("c.json")).unwrap();
    assert_eq!(side_value(&side, "phase"), "closing", "{side}");
}

/// A loading capture says where on its loading axis it was sampled: the
/// origin and the elapsed time agree, and the completion time comes later.
/// Without a pending skin it draws its presentation: settled.
#[test]
fn a_loading_frames_sidecar_has_its_sampled_time() {
    let fx = Fixture::new();
    write_chart(&fx.library(), "a", "譜面A");
    let (out, stdout, stderr) = fx.run(&scenario(&[
        "capture = { loading = true, file = \"l.png\" }",
        "select = { path = \"library/a/a.bms\" }",
        "play = { input = \"auto\", until = \"end\" }",
        "result = \"back\"",
        "quit = {}",
    ]));
    assert_eq!(out.status.code(), Some(0), "{stdout}\n{stderr}");
    let side = fs::read_to_string(fx.base.join("out").join("l.json")).unwrap();
    let elapsed = side_num(&side, "loading_us");
    let origin = side_num(&side, "loading_origin_us");
    assert!(elapsed >= 0, "{side}");
    assert!(origin > 0, "{side}");
    assert!(
        side_num(&side, "completed_us") >= origin + elapsed,
        "{side}"
    );
    assert_eq!(side_value(&side, "settled"), "true", "{side}");
}

/// With a negative input offset the evaluation's watermark passes chart
/// time 0 while the frames are still READY's, and the phase stays `ready`.
#[test]
fn a_negative_input_offset_keeps_a_ready_frame_ready() {
    let fx = Fixture::new();
    write_chart(&fx.library(), "a", "譜面A");
    write_log(&fx.base.join("logs").join("none.tprl"), &[], 1);
    fs::create_dir_all(fx.data()).unwrap();
    let device = DeviceSettings {
        input_offset_us: -900_000,
        ..DeviceSettings::default()
    };
    game::save_settings(&fx.data().join("device.toml"), &device).unwrap();
    let (out, stdout, stderr) = fx.run(&scenario(&[
        "capture = { ready_at = 300, file = \"r.png\" }",
        "select = { path = \"library/a/a.bms\" }",
        "play = { input = \"logs/none.tprl\", until = \"end\" }",
        "result = \"back\"",
        "quit = {}",
    ]));
    assert_eq!(out.status.code(), Some(0), "{stdout}\n{stderr}");
    let side = fs::read_to_string(fx.base.join("out").join("r.json")).unwrap();
    assert!(side_num(&side, "chart_us") < 0, "{side}");
    assert!(side_num(&side, "finalized_us") > 0, "{side}");
    assert_eq!(side_value(&side, "phase"), "ready", "{side}");
}

/// A file taken by a folder on a capture's sidecar fails the run, its PNG
/// written or not.
#[test]
fn a_sidecar_that_cannot_be_written_exits_one() {
    let fx = Fixture::new();
    write_chart(&fx.library(), "a", "譜面A");
    let mut child = fx
        .command(&scenario(&[
            "capture = { at = 0, file = \"a.png\" }",
            "select = { path = \"library/a/a.bms\" }",
            "play = { input = \"auto\", until = \"end\" }",
            "result = \"back\"",
            "quit = {}",
        ]))
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let target = fx.base.join("out").join("a.json");
    let mut stdout = String::new();
    for line in BufReader::new(child.stdout.take().unwrap()).lines() {
        let line = line.unwrap();
        if line == "dev: scenario: step 2 (select)" {
            fs::create_dir(&target).unwrap();
        }
        stdout.push_str(&line);
        stdout.push('\n');
    }
    let out = child.wait_with_output().unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(1), "{stdout}\n{stderr}");
    assert!(stderr.contains("a.png"), "{stderr}");
}

/// Without a `size`, frames keep the default offscreen target.
#[test]
fn a_scenario_without_a_size_captures_at_the_default() {
    let fx = Fixture::new();
    write_chart(&fx.library(), "a", "譜面A");
    let (out, stdout, stderr) = fx.run(&scenario(&[
        "capture = { at = 0, file = \"a.png\" }",
        "select = { path = \"library/a/a.bms\" }",
        "play = { input = \"auto\", until = \"end\" }",
        "result = \"back\"",
        "quit = {}",
    ]));
    assert_eq!(out.status.code(), Some(0), "{stdout}\n{stderr}");
    let png = fs::read(fx.base.join("out").join("a.png")).unwrap();
    assert_eq!(u32::from_be_bytes(png[16..20].try_into().unwrap()), 1280);
    assert_eq!(u32::from_be_bytes(png[20..24].try_into().unwrap()), 720);
}

/// A play frame of an imported skin has its display list beside it: the
/// frame's state, the skin's element with what the draw evaluated, and its
/// quad on the canvas with the file and rectangle it shows. A
/// loading frame and a frame of the built-in skin have none.
#[test]
fn a_captured_play_frame_of_a_skin_has_its_display_list() {
    let fx = Fixture::new();
    write_chart(&fx.library(), "a", "譜面A");
    let skin = fx.base.join("skin");
    fs::create_dir_all(&skin).unwrap();
    let file = fs::File::create(skin.join("blue.png")).unwrap();
    let mut e = png::Encoder::new(std::io::BufWriter::new(file), 16, 16);
    e.set_color(png::ColorType::Rgba);
    e.set_depth(png::BitDepth::Eight);
    let blue: Vec<u8> = (0..16 * 16).flat_map(|_| [0, 0, 255, 255]).collect();
    e.write_header().unwrap().write_image_data(&blue).unwrap();
    fs::write(
        skin.join("s.json"),
        r#"{"type": 0, "w": 1920, "h": 1080,
            "source": [{"id": "b", "path": "blue.png"}],
            "image": [{"id": "b", "src": "b", "x": 4, "y": 2, "w": 8, "h": 8}],
            "destination": [{"id": "b", "dst": [{"x": 0, "y": 0, "w": 1920, "h": 1080}]}]}"#,
    )
    .unwrap();
    fs::create_dir_all(fx.data()).unwrap();
    fs::write(
        fx.data().join("player.toml"),
        format!(
            "version = 2\n[skins.play]\nroot = '{}'\nentry = 's.json'\n",
            skin.display()
        ),
    )
    .unwrap();
    let text = scenario(&[
        "capture = { loading = true, file = \"load.png\" }",
        "capture = { at = 3200, file = \"note.png\" }",
        "select = { path = \"library/a/a.bms\" }",
        "play = { input = \"auto\", until = \"end\" }",
        "result = \"back\"",
        "quit = {}",
    ])
    .replacen(
        "output = \"out\"\n",
        "output = \"out\"\nsize = [640, 360]\n",
        1,
    );
    let (out, stdout, stderr) = fx.run(&text);
    assert_eq!(out.status.code(), Some(0), "{stdout}\n{stderr}");
    let dir = fx.base.join("out");
    assert!(!dir.join("load.jsonl").exists());
    let list = fs::read_to_string(dir.join("note.jsonl")).unwrap();
    let mut lines = list.lines();
    let state = lines.next().unwrap();
    assert_eq!(side_num(state, "element_count"), 1, "{state}");
    assert_eq!(side_num(state, "ex_score") % 2, 0, "{state}");
    assert!(side_num(state, "combo") >= 1, "{state}");
    assert_eq!(side_value(state, "look"), "Normal", "{state}");
    let element = lines.next().unwrap();
    assert_eq!(side_num(element, "element"), 0, "{element}");
    assert_eq!(side_value(element, "outcome"), "Sampled", "{element}");
    assert!(side_num(element, "t_us") > 3_200_000, "{element}");
    let quad = lines.next().unwrap();
    assert_eq!(side_num(quad, "element_of"), 0, "{quad}");
    // On the skin's canvas, whatever the frame's size.
    assert!(quad.contains("\"rect\":[0,0,1920,1080]"), "{quad}");
    assert!(quad.contains("\"file\":\"blue.png\""), "{quad}");
    assert!(quad.contains("\"src\":[4,2,8,8]"), "{quad}");
    assert!(quad.contains("\"blend\":\"alpha\""), "{quad}");
}

/// A chart with a BGA, `g/g.bms`: four notes in measure 1 (2.0 to 3.5 s)
/// and an invisible key-6 note that makes it a 7-key chart; its base
/// 640x480 from 0 s, switched at 3 s, its layer from 0 s and a poor
/// picture at 0 s, each written beside it.
fn write_bga_chart(library: &Path) -> bms_model::Chart {
    let dir = library.join("g");
    fs::create_dir_all(&dir).unwrap();
    write_wav(&dir.join("key.wav"));
    for (name, [w, h], rgba) in [
        ("base.png", [640, 480], [200, 0, 0, 255]),
        ("next.png", [300, 200], [0, 200, 0, 255]),
        ("layer.png", [256, 256], [0, 0, 0, 255]),
        ("poor.png", [128, 128], [0, 0, 200, 255]),
    ] {
        let file = fs::File::create(dir.join(name)).unwrap();
        let mut e = png::Encoder::new(std::io::BufWriter::new(file), w, h);
        e.set_color(png::ColorType::Rgba);
        e.set_depth(png::BitDepth::Eight);
        let texels: Vec<u8> = (0..w * h).flat_map(|_| rgba).collect();
        e.write_header().unwrap().write_image_data(&texels).unwrap();
    }
    let text = "#PLAYER 1\n#TITLE bga\n#BPM 120\n#WAV01 key.wav\n\
                #BMP01 base.png\n#BMP02 next.png\n#BMP03 layer.png\n#BMP04 poor.png\n\
                #00138:01\n#00004:01\n#00007:03\n#00006:04\n#00104:0002\n#00111:01010101\n";
    fs::write(dir.join("g.bms"), text).unwrap();
    bms_parser::load_bms(text.as_bytes(), &dir, &Default::default())
        .unwrap()
        .chart
}

/// A play skin whose only element is the chart's BGA filling the canvas,
/// cropping its pictures (stretch 3).
fn install_bga_skin(fx: &Fixture) {
    install_bga_skin_with(fx, "");
}

/// [`install_bga_skin`] with `settings` added to `player.toml`.
fn install_bga_skin_with(fx: &Fixture, settings: &str) {
    let skin = fx.base.join("skin");
    fs::create_dir_all(&skin).unwrap();
    fs::write(
        skin.join("s.json"),
        r#"{"type": 0, "w": 1920, "h": 1080,
            "bga": {"id": "g"},
            "destination": [{"id": "g", "stretch": 3,
                "dst": [{"x": 0, "y": 0, "w": 1920, "h": 1080}]}]}"#,
    )
    .unwrap();
    fs::create_dir_all(fx.data()).unwrap();
    fs::write(
        fx.data().join("player.toml"),
        format!(
            "version = 2\n{settings}[skins.play]\nroot = '{}'\nentry = 's.json'\n",
            skin.display()
        ),
    )
    .unwrap();
}

/// With `[bga] mode` off, a play of a chart with BGA draws the black
/// placeholder and no picture, the switched base under the layer and the
/// miss window after the first miss alike, and its render thread's app
/// region allocates nothing (design.md "Rendering and Skins", BGA;
/// "Settings Files").
#[test]
fn a_play_with_the_bga_off_draws_the_placeholder() {
    let fx = Fixture::new();
    write_bga_chart(&fx.library());
    install_bga_skin_with(&fx, "[bga]\nmode = 'off'\n");
    let (out, stdout, stderr) = fx.run(&scenario(&[
        "capture = { at = 3200, file = \"on.png\" }",
        "capture = { at = 2400, file = \"miss.png\" }",
        "select = { path = \"library/g/g.bms\" }",
        "play = { input = { miss = \"all\" }, until = \"end\" }",
        "result = \"back\"",
        "quit = {}",
    ]));
    assert_eq!(out.status.code(), Some(0), "{stdout}\n{stderr}");
    let (records, _) = fx.played_records();
    let m: toml::Table = fs::read_to_string(
        records
            .last()
            .expect("a played record")
            .with_extension("measure.toml"),
    )
    .unwrap()
    .parse()
    .unwrap();
    assert_eq!(int(&m, "allocations", "render_app"), Some(0), "{m:?}");
    for list in ["on", "miss"] {
        let list = fs::read_to_string(fx.base.join("out").join(format!("{list}.jsonl"))).unwrap();
        let quads: Vec<&str> = list.lines().filter(|l| l.contains("\"seq\":")).collect();
        let [q] = quads.as_slice() else {
            panic!("the placeholder alone: {list}");
        };
        assert!(
            q.contains("\"color\":[0,0,0,1]") && q.contains("\"filter\":\"Linear\""),
            "a black opaque placeholder, no picture: {list}"
        );
    }
}

/// The render thread's app region allocates nothing in any frame of a play
/// drawing the chart's BGA (design.md "Scope of No Allocation"): its
/// base, a switch and its layer under perfect input, and the poor picture
/// with every note missed, through a cropping stretch. Its positive
/// control: the BGA's draw made to allocate (dev-tools) is counted.
#[test]
fn render_app_zero_with_bga_events() {
    let fx = Fixture::new();
    let chart = write_bga_chart(&fx.library());
    install_bga_skin(&fx);
    write_log(
        &fx.base.join("logs").join("g.tprl"),
        &hits(&chart, |_| true),
        1,
    );
    // Each run its own output; a capture where the BGA draws: the switched
    // base under the layer, or the miss window after the first miss.
    let plays = |input: &str, at: u32, output: &str| {
        scenario(&[
            &format!("capture = {{ at = {at}, file = \"bga.png\" }}"),
            "select = { path = \"library/g/g.bms\" }",
            &format!("play = {{ input = {input}, until = \"end\" }}"),
            "result = \"back\"",
            "quit = {}",
        ])
        .replacen("output = \"out\"", &format!("output = \"{output}\""), 1)
    };
    let measured = |fx: &Fixture| -> toml::Table {
        let (records, _) = fx.played_records();
        let last = records.last().expect("a played record");
        fs::read_to_string(last.with_extension("measure.toml"))
            .unwrap()
            .parse()
            .unwrap()
    };
    for (input, at, output) in [
        ("\"logs/g.tprl\"", 3_200, "perfect"),
        ("{ miss = \"all\" }", 2_400, "miss"),
    ] {
        let (out, stdout, stderr) = fx.run(&plays(input, at, output));
        assert_eq!(out.status.code(), Some(0), "{input}: {stdout}\n{stderr}");
        let m = measured(&fx);
        assert!(int(&m, "render_cpu_us", "count").unwrap() > 0, "{m:?}");
        assert_eq!(
            int(&m, "allocations", "render_app"),
            Some(0),
            "{input}: {m:?}"
        );
        // The BGA drew: its element's quad, of the BGA's own filter.
        let list = fs::read_to_string(fx.base.join(output).join("bga.jsonl")).unwrap();
        assert!(
            list.lines().any(|l| l.contains("\"filter\":\"Bga\"")),
            "{input}: {list}"
        );
    }
    let (out, stdout, stderr) = fx.output(
        fx.command(&plays("\"logs/g.tprl\"", 3_200, "control"))
            .env("TAPESTRY_DEV_BGA_ALLOCATE", "1"),
    );
    assert_eq!(out.status.code(), Some(0), "{stdout}\n{stderr}");
    let m = measured(&fx);
    assert!(
        int(&m, "allocations", "render_app").unwrap() > 0,
        "the positive control is counted: {m:?}"
    );
}

/// A READY capture past READY's end fails the run rather than show play.
#[test]
fn a_ready_capture_past_ready_fails_the_run() {
    let fx = Fixture::new();
    write_chart(&fx.library(), "a", "譜面A");
    let (out, stdout, stderr) = fx.run(&scenario(&[
        "capture = { ready_at = 1500, file = \"late.png\" }",
        "select = { path = \"library/a/a.bms\" }",
        "play = { input = \"auto\", until = \"end\" }",
        "result = \"back\"",
        "quit = {}",
    ]));
    assert_eq!(out.status.code(), Some(1), "{stdout}\n{stderr}");
    assert!(stderr.contains("its READY state ended first"), "{stderr}");
    assert!(!fx.base.join("out").join("late.png").exists());
}

/// A skin with a 2 500 ms loading time, installed as the play skin.
fn install_slow_loading_skin(fx: &Fixture) {
    let skin = fx.base.join("skin");
    fs::create_dir_all(&skin).unwrap();
    fs::write(
        skin.join("s.json"),
        r#"{"type": 0, "w": 1920, "h": 1080, "loadend": 2500, "destination": []}"#,
    )
    .unwrap();
    fs::create_dir_all(fx.data()).unwrap();
    fs::write(
        fx.data().join("player.toml"),
        format!(
            "version = 2\n[skins.play]\nroot = '{}'\nentry = 's.json'\n",
            skin.display()
        ),
    )
    .unwrap();
}

/// A `loading_at` capture takes a frame on its loading state's clock, its
/// screen clock the same; the play's frames run that screen clock on
/// (docs/stage3.md D3). One past the loading state fails the run.
#[test]
fn a_loading_at_capture_runs_on_the_loading_clock() {
    let fx = Fixture::new();
    write_chart(&fx.library(), "a", "譜面A");
    install_slow_loading_skin(&fx);
    let (out, stdout, stderr) = fx.run(&scenario(&[
        "capture = { loading_at = 1500, file = \"mid.png\" }",
        "capture = { at = 0, file = \"start.png\" }",
        "select = { path = \"library/a/a.bms\" }",
        "play = { input = \"auto\", until = \"end\" }",
        "result = \"back\"",
        "quit = {}",
    ]));
    assert_eq!(out.status.code(), Some(0), "{stdout}\n{stderr}");
    let dir = fx.base.join("out");
    assert!(dir.join("mid.png").exists());
    let mid = fs::read_to_string(dir.join("mid.json")).unwrap();
    assert_eq!(side_value(&mid, "axis"), "loading_at", "{mid}");
    assert_eq!(side_value(&mid, "phase"), "loading", "{mid}");
    let loading_us = side_num(&mid, "loading_us");
    // At or after 1.5 s, and inside the 2.5 s loading state.
    assert!((1_500_000..2_500_000).contains(&loading_us), "{mid}");
    assert_eq!(side_num(&mid, "screen_us"), loading_us, "{mid}");
    // The play's screen clock runs on past the whole loading time.
    let start = fs::read_to_string(dir.join("start.json")).unwrap();
    assert!(side_num(&start, "screen_us") >= 2_500_000, "{start}");
    assert_eq!(side_value(&start, "loading_us"), "null", "{start}");

    let late = scenario(&[
        "capture = { loading_at = 60000, file = \"late.png\" }",
        "select = { path = \"library/a/a.bms\" }",
        "play = { input = \"auto\", until = \"end\" }",
        "result = \"back\"",
        "quit = {}",
    ])
    .replacen("output = \"out\"", "output = \"late\"", 1);
    let (out, stdout, stderr) = fx.run(&late);
    assert_eq!(out.status.code(), Some(1), "{stdout}\n{stderr}");
    assert!(stderr.contains("its loading state ended first"), "{stderr}");
}

/// The adapter lines of `stdout`.
fn adapter_lines(stdout: &str) -> Vec<&str> {
    stdout
        .lines()
        .filter(|l| l.starts_with("dev: adapter asked "))
        .collect()
}

/// A run asking for the hardware adapter builds its screen with that
/// choice and says what it got: a CPU adapter refuses the run, any other
/// draws it and names itself in each capture's sidecar. CI has no
/// hardware GPU, so either outcome is checked as it comes.
#[test]
fn a_hardware_scenario_builds_on_the_hardware_adapter() {
    let fx = Fixture::new();
    write_chart(&fx.library(), "a", "譜面A");
    let text = small(&[
        "capture = { at = 0, file = \"a.png\" }",
        "select = { path = \"library/a/a.bms\" }",
        "play = { input = \"auto\", until = \"end\" }",
        "result = \"back\"",
        "quit = {}",
    ])
    .replacen(
        "size = [640, 360]\n",
        "size = [640, 360]\nadapter = \"hardware\"\n",
        1,
    );
    let (out, stdout, stderr) = fx.run(&text);
    let lines = adapter_lines(&stdout);
    assert!(!lines.is_empty(), "{stdout}\n{stderr}");
    assert!(
        lines
            .iter()
            .all(|l| l.starts_with("dev: adapter asked hardware, got ")),
        "{lines:?}"
    );
    if lines[0].contains(" (Cpu, ") {
        assert_eq!(out.status.code(), Some(1), "{stdout}\n{stderr}");
        assert!(
            stderr.contains("hardware was asked for, and the adapter is a CPU adapter"),
            "{stderr}"
        );
        return;
    }
    assert_eq!(out.status.code(), Some(0), "{stdout}\n{stderr}");
    let name = lines[0]
        .trim_start_matches("dev: adapter asked hardware, got ")
        .rsplit_once(" (")
        .unwrap()
        .0;
    assert_eq!(side_value(&side_of(&fx, "a"), "adapter"), name);
}

/// Every build of the screen is admitted against the file's choice: a
/// hardware run whose screen, built again after a device loss on the
/// result, gets a CPU adapter (injected) is refused there, as at startup.
#[test]
fn a_rebuilt_screen_s_cpu_adapter_is_refused_on_a_hardware_choice() {
    let fx = Fixture::new();
    write_chart(&fx.library(), "a", "譜面A");
    let text = small(&[
        "select = { path = \"library/a/a.bms\" }",
        "play = { input = \"auto\", until = \"end\" }",
        "result = \"back\"",
        "quit = {}",
    ])
    .replacen(
        "size = [640, 360]\n",
        "size = [640, 360]\nadapter = \"hardware\"\n",
        1,
    );
    let (out, stdout, stderr) = fx.output(
        fx.command(&text)
            .env("TAPESTRY_DEV_RESULT_FAULTS", "lostresult1")
            .env("TAPESTRY_DEV_ADAPTER_FAULTS", "cpu2"),
    );
    let lines = adapter_lines(&stdout);
    assert!(!lines.is_empty(), "{stdout}\n{stderr}");
    let refusal = "hardware was asked for, and the adapter is a CPU adapter";
    // No hardware GPU (CI): refused at startup, before any loss.
    if lines[0].contains(" (Cpu, ") {
        assert_eq!(out.status.code(), Some(1), "{stdout}\n{stderr}");
        assert!(stderr.contains(refusal), "{stderr}");
        return;
    }
    assert_eq!(lines.len(), 2, "{lines:?}");
    assert!(
        lines[1].starts_with("dev: adapter asked hardware, got injected CPU adapter (Cpu, "),
        "{lines:?}"
    );
    assert_eq!(out.status.code(), Some(1), "{stdout}\n{stderr}");
    assert!(
        stderr.contains(&format!("{refusal}: injected CPU adapter")),
        "{stderr}"
    );
}

/// Every build of the screen takes the file's choice: the one after a
/// device loss on the result says so again.
#[test]
fn a_screen_built_again_keeps_the_adapter_choice() {
    let fx = Fixture::new();
    write_chart(&fx.library(), "a", "譜面A");
    let (out, stdout, stderr) = fx.run_with(
        &small(&[
            "select = { path = \"library/a/a.bms\" }",
            "play = { input = \"auto\", until = \"end\" }",
            "result = \"back\"",
            "quit = {}",
        ])
        .replacen(
            "size = [640, 360]\n",
            "size = [640, 360]\nadapter = \"warp\"\n",
            1,
        ),
        "lostresult1",
    );
    assert_eq!(out.status.code(), Some(0), "{stdout}\n{stderr}");
    assert!(stderr.contains("render: "), "no loss: {stderr}");
    let lines = adapter_lines(&stdout);
    assert_eq!(lines.len(), 2, "{lines:?}");
    assert!(
        lines
            .iter()
            .all(|l| l.starts_with("dev: adapter asked warp, got ")),
        "{lines:?}"
    );
}

/// A capture whose file is a folder when its frame comes fails the run,
/// naming the step and the file, and leaves the folder as it was.
#[test]
fn a_capture_onto_a_directory_exits_one() {
    let fx = Fixture::new();
    write_chart(&fx.library(), "a", "譜面A");
    let mut child = fx
        .command(&scenario(&[
            "capture = { at = 0, file = \"a.png\" }",
            "select = { path = \"library/a/a.bms\" }",
            "play = { input = \"auto\", until = \"end\" }",
            "result = \"back\"",
            "quit = {}",
        ]))
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // The run makes its output folder; once the chart is chosen, the
    // capture's file is taken by a folder before its frame comes.
    let target = fx.base.join("out").join("a.png");
    let mut stdout = String::new();
    for line in BufReader::new(child.stdout.take().unwrap()).lines() {
        let line = line.unwrap();
        if line == "dev: scenario: step 2 (select)" {
            fs::create_dir(&target).unwrap();
        }
        stdout.push_str(&line);
        stdout.push('\n');
    }
    let out = child.wait_with_output().unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(1), "{stdout}\n{stderr}");
    assert!(stderr.contains("step 1 (capture): "), "{stderr}");
    assert!(stderr.contains("a.png: "), "{stderr}");
    assert!(target.is_dir());
    assert_eq!(fs::read_dir(&target).unwrap().count(), 0);
}

/// An output folder that is a link (a junction, which needs no privilege)
/// is refused before anything opens.
#[test]
fn a_linked_output_is_refused() {
    let fx = Fixture::new();
    write_chart(&fx.library(), "a", "譜面A");
    let elsewhere = fx.base.join("elsewhere");
    fs::create_dir(&elsewhere).unwrap();
    let made = Command::new("cmd")
        .arg("/C")
        .arg("mklink")
        .arg("/J")
        .arg(fx.base.join("out"))
        .arg(&elsewhere)
        .output()
        .unwrap();
    assert!(made.status.success(), "{made:?}");
    let (out, stdout, stderr) = fx.run(&scenario(&[
        "capture = { at = 0, file = \"a.png\" }",
        "select = { path = \"library/a/a.bms\" }",
        "play = { input = \"auto\", until = \"end\" }",
        "quit = {}",
    ]));
    assert_eq!(out.status.code(), Some(1), "{stdout}\n{stderr}");
    assert!(stderr.contains("is a link"), "{stderr}");
    assert!(lines(&stdout, "dev: scenario: step").is_empty(), "{stdout}");
    assert!(!fx.data().join("library.db").exists());
    assert_eq!(fs::read_dir(&elsewhere).unwrap().count(), 0);
}

/// Chart A by autoplay, then a practice of A with a log that presses only
/// key 7, at 3.25 s: the practice's chart is set up with the log, not
/// autoplay, so the round's record holds exactly the log's events and none
/// generated. Autoplay's key sounds, which no BGM holds, play before the
/// practice: its four, and nothing else sounds in the run.
#[test]
fn practice_after_autoplay_plays_its_log() {
    let fx = Fixture::new();
    write_chart(&fx.library(), "a", "譜面A");
    let key7 = bms_parser::load_bms(
        b"#BPM 120\n#00119:0000000000010000\n",
        &fx.base,
        &Default::default(),
    )
    .unwrap()
    .chart;
    let log = hits(&key7, |_| true);
    assert_eq!(log.len(), 2);
    assert_eq!(log[0].received, TimeUs(3_250_000));
    write_log(&fx.base.join("logs").join("k7.tprl"), &log, 1);
    let (out, stdout, stderr) = fx.run(&scenario(&[
        "select = { path = \"library/a/a.bms\" }",
        "play = { input = \"auto\", until = \"end\" }",
        "result = \"back\"",
        "practice = { path = \"library/a/a.bms\", from = 1, to = 2, speed = 100, \
         lead_in_ms = 2000, gauge = 20, repeat = true, input = \"logs/k7.tprl\", rounds = 1 }",
        "quit = {}",
    ]));
    assert_eq!(out.status.code(), Some(0), "{stdout}\n{stderr}");
    let (records, cancelled) = fx.played_records();
    assert_eq!(records.len(), 1, "{records:?}");
    // The rounds are left at the boundary after the last: no round after
    // it opens, so no capture is cancelled.
    assert_eq!(cancelled, 0, "{stdout}");
    // Autoplay's play and the round: no second round reports.
    assert_eq!(lines(&stdout, "play 1: ").len(), 2, "{stdout}");
    assert!(lines(&stdout, "play 2: ").is_empty(), "{stdout}");
    let round = replay::decode(&fs::read(&records[0]).unwrap(), &DecodeLimits::default()).unwrap();
    assert!(
        matches!(round.play_type, PlayType::SectionRepeat(_)),
        "{:?}",
        round.play_type
    );
    assert_eq!(round.events, log);
    assert_eq!(round.status.end, EndStatus::PlayedToEnd);
    assert_eq!(
        lines(
            &stdout,
            "play 1: Completed; perfect 4 great 0 good 0 bad 0 poor 0"
        )
        .len(),
        1,
        "{stdout}"
    );
    // And the decision tone at each of the two choices.
    assert_eq!(lines(&stdout, "dev: audio onsets 6:").len(), 1, "{stdout}");
}

/// Skins are imported at startup only: with a Lua play skin configured,
/// a run of an autoplay, a retry from its result, a return to selection
/// and a practice Start with its round imports nothing more than
/// startup's one import (its two Lua passes).
#[test]
fn no_skin_is_imported_after_startup_through_practice() {
    let fx = Fixture::new();
    write_chart(&fx.library(), "a", "譜面A");
    let key7 = bms_parser::load_bms(
        b"#BPM 120\n#00119:0000000000010000\n",
        &fx.base,
        &Default::default(),
    )
    .unwrap()
    .chart;
    write_log(
        &fx.base.join("logs").join("k7.tprl"),
        &hits(&key7, |_| true),
        1,
    );
    let skin = fx.base.join("skin");
    fs::create_dir_all(&skin).unwrap();
    let file = fs::File::create(skin.join("blue.png")).unwrap();
    let mut e = png::Encoder::new(std::io::BufWriter::new(file), 16, 16);
    e.set_color(png::ColorType::Rgba);
    e.set_depth(png::BitDepth::Eight);
    let blue: Vec<u8> = (0..16 * 16).flat_map(|_| [0, 0, 255, 255]).collect();
    e.write_header().unwrap().write_image_data(&blue).unwrap();
    fs::write(
        skin.join("play.luaskin"),
        "local skin = { type = 0, name = \"blue\", w = 1920, h = 1080 }\n\
         if not skin_config then return skin end\n\
         skin.source = { { id = \"b\", path = \"blue.png\" } }\n\
         skin.image = { { id = \"b\", src = \"b\", x = 0, y = 0, w = 16, h = 16 } }\n\
         skin.destination = { { id = \"b\", dst = { { x = 0, y = 0, w = 1920, h = 1080 } } } }\n\
         return skin\n",
    )
    .unwrap();
    fs::create_dir_all(fx.data()).unwrap();
    fs::write(
        fx.data().join("player.toml"),
        format!(
            "version = 2\n[skins.play]\nroot = '{}'\nentry = 'play.luaskin'\n",
            skin.display()
        ),
    )
    .unwrap();
    let (out, stdout, stderr) = fx.run(&scenario(&[
        "select = { path = \"library/a/a.bms\" }",
        "play = { input = \"auto\", until = \"end\" }",
        "result = \"retry\"",
        "play = { input = \"auto\", until = \"end\" }",
        "result = \"back\"",
        "practice = { path = \"library/a/a.bms\", from = 1, to = 2, speed = 100, \
         lead_in_ms = 2000, gauge = 20, repeat = true, input = \"logs/k7.tprl\", rounds = 1 }",
        "quit = {}",
    ]));
    assert_eq!(out.status.code(), Some(0), "{stdout}\n{stderr}");
    assert_eq!(
        lines(&stdout, "skin:"),
        ["skin: play: installed"],
        "{stdout}"
    );
    assert!(
        !lines(&stdout, "practice: on the practice screen").is_empty(),
        "{stdout}"
    );
    // The two plays and the round.
    assert_eq!(lines(&stdout, "play started").len(), 3, "{stdout}");
    assert_eq!(
        lines(&stdout, "dev: skin imports "),
        ["dev: skin imports 1 lua passes 2"],
        "{stdout}"
    );
}

/// A practice Start with a pending play skin that cannot be built for the
/// chart (its configured pass, after reading the judgment class, loads a
/// missing module) returns to the practice page, which shows the reason;
/// no round opens and the skin in use never stands in. The scenario's
/// rounds then fail naming that refusal.
#[test]
fn a_refused_specialization_returns_to_the_practice_page() {
    let fx = Fixture::new();
    write_chart(&fx.library(), "a", "譜面A");
    let key7 = bms_parser::load_bms(
        b"#BPM 120\n#00119:0000000000010000\n",
        &fx.base,
        &Default::default(),
    )
    .unwrap()
    .chart;
    write_log(
        &fx.base.join("logs").join("k7.tprl"),
        &hits(&key7, |_| true),
        1,
    );
    let skin = fx.base.join("skin");
    fs::create_dir_all(&skin).unwrap();
    fs::write(
        skin.join("play.luaskin"),
        "local skin = { type = 0, name = \"class\", w = 1920, h = 1080 }\n\
         if not skin_config then return skin end\n\
         local ms = require(\"main_state\")\n\
         local easy = ms.option(183)\n\
         local m = require(\"missing\")\n\
         return skin\n",
    )
    .unwrap();
    fs::create_dir_all(fx.data()).unwrap();
    fs::write(
        fx.data().join("player.toml"),
        format!(
            "version = 2\n[skins.play]\nroot = '{}'\nentry = 'play.luaskin'\n",
            skin.display()
        ),
    )
    .unwrap();
    let (out, stdout, stderr) = fx.run(&scenario(&[
        "practice = { path = \"library/a/a.bms\", from = 1, to = 2, speed = 100, \
         lead_in_ms = 2000, gauge = 20, repeat = true, input = \"logs/k7.tprl\", rounds = 1 }",
        "quit = {}",
    ]));
    assert_eq!(out.status.code(), Some(1), "{stdout}\n{stderr}");
    assert!(
        stdout.contains("skin: play: pending: reads the chart's judgment class"),
        "{stdout}"
    );
    let reason = "the play skin cannot be built for this chart: ";
    let opened = stdout
        .find("practice: on the practice screen")
        .unwrap_or_else(|| panic!("{stdout}"));
    let refused = stdout
        .find(&format!("practice: refused: {reason}"))
        .unwrap_or_else(|| panic!("{stdout}"));
    assert!(opened < refused, "{stdout}");
    assert!(
        stdout[refused..]
            .lines()
            .next()
            .unwrap()
            .contains("missing"),
        "{stdout}"
    );
    assert!(
        format!("{stdout}{stderr}").contains(&format!("the practice was refused: {reason}")),
        "{stdout}\n{stderr}"
    );
    assert!(lines(&stdout, "play started").is_empty(), "{stdout}");
    assert!(fx.played_records().0.is_empty());
}

/// The quit key while a pending skin's specialization loops, started from
/// a practice Start, cancels it and returns to the practice page only once
/// the job's thread has ended (inside the child: no VM open, every job
/// started joined), with no round and no recording opened; the
/// scenario's rounds end there, and the run leaves the page and quits.
#[test]
fn the_quit_key_during_a_practice_specialization_returns_to_the_page() {
    let fx = Fixture::new();
    write_chart(&fx.library(), "a", "譜面A");
    let key7 = bms_parser::load_bms(
        b"#BPM 120\n#00119:0000000000010000\n",
        &fx.base,
        &Default::default(),
    )
    .unwrap()
    .chart;
    write_log(
        &fx.base.join("logs").join("k7.tprl"),
        &hits(&key7, |_| true),
        1,
    );
    let skin = fx.base.join("skin");
    fs::create_dir_all(&skin).unwrap();
    fs::write(
        skin.join("play.luaskin"),
        "local skin = { type = 0, name = \"class\", w = 1920, h = 1080 }\n\
         if not skin_config then return skin end\n\
         local easy = require(\"main_state\").option(183)\n\
         while true do end\n",
    )
    .unwrap();
    fs::create_dir_all(fx.data()).unwrap();
    fs::write(
        fx.data().join("player.toml"),
        format!(
            "version = 2\n[skins.play]\nroot = '{}'\nentry = 'play.luaskin'\n",
            skin.display()
        ),
    )
    .unwrap();
    let out = fx
        .command(&scenario(&[
            "practice = { path = \"library/a/a.bms\", from = 1, to = 2, speed = 100, \
             lead_in_ms = 2000, gauge = 20, repeat = true, input = \"logs/k7.tprl\", rounds = 1 }",
            "quit = {}",
        ]))
        .args(["--dev-specializing", "quit"])
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    assert_eq!(out.status.code(), Some(0), "{stdout}\n{stderr}");
    let at = |from: usize, line: &str| {
        stdout[from..]
            .find(line)
            .map(|i| i + from)
            .unwrap_or_else(|| panic!("no {line}:\n{stdout}"))
    };
    let page = at(0, "practice: on the practice screen");
    let quit = at(page, "dev: quit pressed while specializing");
    let left = at(quit, "dev: specialization wait left");
    let ended = at(left, "dev: specialization ended: live 0 joined 2 of 2");
    let back = at(ended, "practice: on the practice screen");
    at(
        back,
        "dev: the rounds ended at the Start's cancelled specialization",
    );
    assert!(lines(&stdout, "play started").is_empty(), "{stdout}");
    assert!(lines(&stdout, "dev: lua at open").is_empty(), "{stdout}");
    assert!(lines(&stdout, "skin: play: refused").is_empty(), "{stdout}");
    assert!(fx.records().is_empty());
}

/// The peaks the recording output found after each sound's onset.
fn onset_peaks(stdout: &str) -> Vec<f64> {
    let line = lines(stdout, "dev: audio onset peaks:")[0];
    line.trim_start_matches("dev: audio onset peaks:")
        .split_whitespace()
        .map(|p| p.parse().unwrap())
        .collect()
}

/// [`onset_peaks`] after the decision tones of the run's first `tones`
/// choices, which sound before any chart's sound.
fn chart_peaks(stdout: &str, tones: usize) -> Vec<f64> {
    onset_peaks(stdout).split_off(tones)
}

/// A practice at 75 % of a quiet chart the library misses measures the
/// chart once at 1×, on the practice page or during the Start's load
/// (whichever comes first), before the round's READY state, so its first
/// round plays at that gain, not the headroom; a later 1× play
/// finds that measurement by the chart's 1× key and measures nothing: its
/// sounds peak as loud as the round's, about four times the headroom's.
#[test]
fn a_practice_at_a_speed_measures_the_charts_1x_gain() {
    let fx = Fixture::new();
    let a = write_chart(&fx.library(), "a", "譜面A");
    write_wav_at(&fx.library().join("a").join("key.wav"), 1_000);
    write_log(&fx.base.join("logs").join("a.tprl"), &hits(&a, |_| true), 1);
    // The practice: measured on its page or at its Start, its round's four
    // presses at the gain.
    let (out, stdout, stderr) = fx.run(&scenario(&[
        "practice = { path = \"library/a/a.bms\", from = 1, to = 2, speed = 75, \
         lead_in_ms = 2000, gauge = 20, repeat = true, input = \"logs/a.tprl\", rounds = 1 }",
        "quit = {}",
    ]));
    assert_eq!(out.status.code(), Some(0), "{stdout}\n{stderr}");
    assert_eq!(
        lines(&stdout, "loudness: measuring a.bms").len(),
        1,
        "{stdout}"
    );
    let measured = lines(&stdout, "loudness: a.bms measured in ");
    assert_eq!(measured.len(), 1, "{stdout}");
    let db: f64 = measured[0]
        .split("; gain ")
        .nth(1)
        .and_then(|r| r.split(" dB").next())
        .unwrap()
        .parse()
        .unwrap();
    // The +6 dB cap: four times the headroom.
    assert!(db > 5.5, "{stdout}");
    // The Start left the practice page for the play screen's loading state,
    // which was drawn up to the round's READY state; the one measurement came
    // before the chart was ready, on the page or in that loading state.
    let all: Vec<&str> = stdout.lines().collect();
    let at = |from: usize, line: &str| {
        (from..all.len())
            .find(|&i| all[i].starts_with(line))
            .unwrap_or_else(|| panic!("no {line} after line {from}:\n{stdout}"))
    };
    let page = at(0, "practice: on the practice screen");
    let shown = at(page, "load: the play screen loads a.bms");
    let ready = at(shown, "load: the chart is ready ");
    let measured_at = at(0, "loudness: a.bms measured in ");
    assert!(
        measured_at < ready,
        "measured after the chart was ready:\n{stdout}"
    );
    // Measured by the Start (after the play screen began loading), the
    // loading state said so before the chart was ready.
    if measured_at > shown {
        let measuring = at(shown, "load: measuring the loudness");
        assert!(measuring < ready, "{stdout}");
    }
    at(ready, "play started");
    assert!(
        !lines(&stdout, "dev: loading frames ").is_empty(),
        "{stdout}"
    );
    let round = chart_peaks(&stdout, 1);
    assert_eq!(round.len(), 4, "{stdout}");
    // A 1× play in another run: the stored measurement, nothing measured.
    let root = game::DataRoot::new(fx.data());
    fs::create_dir_all(root.path()).unwrap();
    let device = DeviceSettings {
        library: game::LibrarySettings {
            roots: vec![fx.library().display().to_string()],
        },
        ..DeviceSettings::default()
    };
    game::save_settings(&root.device_settings(), &device).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_tapestry"))
        .args(["--auto", "--dev-headless", "--dev-select"])
        .arg("pick=a.bms,enter,back,close")
        .args(["--dev-render-timeout", "600"])
        .env("LOCALAPPDATA", &fx.appdata)
        .output()
        .unwrap();
    let played = String::from_utf8_lossy(&out.stdout).into_owned();
    assert_eq!(out.status.code(), Some(0), "{played}");
    assert!(lines(&played, "loudness: measuring").is_empty(), "{played}");
    assert_eq!(
        lines(&played, "loudness: a.bms: gain ").len(),
        1,
        "{played}"
    );
    let peaks = chart_peaks(&played, 1);
    assert_eq!(peaks.len(), 4, "{played}");
    for p in round {
        assert!(
            (p / peaks[0] - 1.0).abs() < 0.15,
            "{p} against {}: {stdout}",
            peaks[0]
        );
    }
}

/// A practice of the middle of a chart: measure 3, whose lead-in holds
/// measure 2's notes on key 2, which are not targets and sound a loud
/// sound. The round's schedule plays them as autoplay in the lead-in,
/// before the four quiet targets the log hits; the screen is given the
/// section and draws only its four targets of the eight notes.
#[test]
fn a_middle_measure_round_sounds_its_lead_in_and_draws_its_targets() {
    let fx = Fixture::new();
    let dir = fx.library().join("m");
    fs::create_dir_all(&dir).unwrap();
    write_wav_at(&dir.join("key.wav"), 1_000);
    write_wav_at(&dir.join("loud.wav"), 8_000);
    let text = "#PLAYER 1\n#TITLE 譜面M\n#BPM 120\n#WAV01 key.wav\n#WAV02 loud.wav\n\
                #00138:01\n#00112:02020202\n#00211:01010101\n";
    fs::write(dir.join("m.bms"), text).unwrap();
    let chart = bms_parser::load_bms(text.as_bytes(), &dir, &Default::default())
        .unwrap()
        .chart;
    let log = hits(&chart, |t| t.0 >= 4_000_000);
    assert_eq!(log.len(), 8);
    write_log(&fx.base.join("logs").join("m.tprl"), &log, 1);
    let (out, stdout, stderr) = fx.run(&scenario(&[
        "practice = { path = \"library/m/m.bms\", from = 3, to = 3, speed = 100, \
         lead_in_ms = 2500, gauge = 20, repeat = true, input = \"logs/m.tprl\", rounds = 1 }",
        "quit = {}",
    ]));
    assert_eq!(out.status.code(), Some(0), "{stdout}\n{stderr}");
    assert_eq!(
        lines(
            &stdout,
            "dev: render: a section's 4 targets of 8 notes are drawn"
        )
        .len(),
        1,
        "{stdout}"
    );
    assert_eq!(
        lines(
            &stdout,
            "play 1: Completed; perfect 4 great 0 good 0 bad 0 poor 0"
        )
        .len(),
        1,
        "{stdout}"
    );
    // The lead-in's four loud sounds, then the four targets' quiet ones.
    let peaks = chart_peaks(&stdout, 1);
    assert_eq!(peaks.len(), 8, "{peaks:?}\n{stdout}");
    let (loud, quiet) = peaks.split_at(4);
    let least_loud = loud.iter().copied().fold(f64::MAX, f64::min);
    let most_quiet = quiet.iter().copied().fold(0.0, f64::max);
    assert!(least_loud > most_quiet * 4.0, "{peaks:?}");
}

/// A log of as many keyboards as the input thread keeps devices for, then
/// another chart by autoplay: the input thread starts over for it, so its
/// generated keyboard plays every note.
#[test]
fn autoplay_after_a_full_log_chart_plays() {
    let fx = Fixture::new();
    let a = write_chart(&fx.library(), "a", "譜面A");
    write_chart(&fx.library(), "b", "譜面B");
    write_log(
        &fx.base.join("logs").join("a.tprl"),
        &hits(&a, |_| true),
        16,
    );
    let (out, stdout, stderr) = fx.run(&scenario(&[
        "select = { path = \"library/a/a.bms\" }",
        "play = { input = \"logs/a.tprl\", until = \"end\" }",
        "result = \"back\"",
        "select = { path = \"library/b/b.bms\" }",
        "play = { input = \"auto\", until = \"end\" }",
        "result = \"back\"",
        "quit = {}",
    ]));
    assert_eq!(out.status.code(), Some(0), "{stdout}\n{stderr}");
    let plays = lines(&stdout, "play 1: ");
    assert_eq!(plays.len(), 2, "{stdout}");
    assert!(
        plays[1].starts_with("play 1: Completed; perfect 4 great 0 good 0 bad 0 poor 0"),
        "{stdout}"
    );
}

/// A preset chosen on the select screen (F12, from the default
/// beatoraja-style) is the one the next launch plays: a scripted run
/// chooses it and closes, then a scenario on the same data root plays a
/// log, saved under lr2-style.
#[test]
fn restart_keeps_the_chosen_preset() {
    let fx = Fixture::new();
    let a = write_chart(&fx.library(), "a", "譜面A");
    write_log(&fx.base.join("logs").join("a.tprl"), &hits(&a, |_| true), 1);
    let out = Command::new(env!("CARGO_BIN_EXE_tapestry"))
        .args([
            "--auto",
            "--dev-headless",
            "--dev-select",
            "next-preset,sleep=300,close",
        ])
        .args(["--dev-render-timeout", "600"])
        .env("LOCALAPPDATA", &fx.appdata)
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert_eq!(out.status.code(), Some(0), "{stdout}");
    assert_eq!(
        lines(&stdout, "select: preset "),
        ["select: preset lr2-style"]
    );

    let (out, stdout, stderr) = fx.run(&scenario(&[
        "select = { path = \"library/a/a.bms\" }",
        "play = { input = \"logs/a.tprl\", until = \"end\" }",
        "result = \"back\"",
        "quit = {}",
    ]));
    assert_eq!(out.status.code(), Some(0), "{stdout}\n{stderr}");
    assert!(lines(&stdout, "select: preset ").is_empty(), "{stdout}");
    let records = fx.records();
    let [record] = &records[..] else {
        panic!("{records:?}\n{stdout}");
    };
    let decoded = replay::decode(&fs::read(record).unwrap(), &DecodeLimits::default()).unwrap();
    assert_eq!(decoded.preset.id, "lr2-style");
    assert_eq!(
        decoded.preset.sha256,
        replay::preset_hash(&rules::lr2_style())
    );
}

/// Input generated to press nothing, with the HAZARD gauge shown and a
/// failure closing the play, played and saved as a log's play is: one
/// keyboard, nothing held at the start, no press, its re-evaluation the
/// live result. Its outcome is any the real clock permits (design.md "Play
/// Lifecycle"): only POORs, as many as the notes missed by its end; the
/// gauge's failure aborts it and enters Closing, or a late wake completes
/// it first, all four notes missed and no Closing; or a pause before its
/// transport commits lets that wake cancel it before playback, nothing
/// recorded and no played record. The exact count and Closing are the unit
/// test's on a virtual clock
/// (`generated_no_press_input_misses_into_closing_on_the_play_path`); a
/// frame of Closing is not asserted: none is guaranteed to be presented.
#[test]
fn a_generated_no_press_play_misses_into_closing() {
    let fx = Fixture::new();
    write_chart(&fx.library(), "a", "譜面A");
    fs::create_dir_all(fx.data()).unwrap();
    fs::write(
        fx.data().join("player.toml"),
        "version = 2\ndisplayed_gauge = 5\non_failure = \"close\"\n",
    )
    .unwrap();
    let (out, stdout, stderr) = fx.run(&scenario(&[
        "select = { path = \"library/a/a.bms\" }",
        "play = { input = { miss = \"all\" }, until = \"end\" }",
        "result = \"back\"",
        "quit = {}",
    ]));
    assert_eq!(out.status.code(), Some(0), "{stdout}\n{stderr}");
    let [play] = lines(&stdout, "play 1: ")[..] else {
        panic!("{stdout}");
    };
    let (records, _) = fx.played_records();
    let closing = lines(&stdout, "closing: ").len();
    if play == "play 1: Completed; nothing recorded" {
        // Its first scoring wake came before its transport committed, so
        // the candidate was cancelled before playback.
        assert_eq!(closing, 0, "{stdout}");
        assert!(records.is_empty(), "{records:?}");
        return;
    }
    // Only misses, and the re-evaluation agrees.
    let poor: u32 = play
        .split_once("; perfect 0 great 0 good 0 bad 0 poor ")
        .and_then(|(_, rest)| rest.split_once(';'))
        .and_then(|(n, _)| n.parse().ok())
        .unwrap_or_else(|| panic!("{play}"));
    assert!(play.contains("re-evaluation matches live: true"), "{play}");
    if play.starts_with("play 1: Aborted(GaugeFailed);") {
        // Every miss the wake that failed it finalized, then Closing.
        assert!((1..=4).contains(&poor), "{play}");
        assert_eq!(closing, 1, "{stdout}");
    } else {
        assert!(play.starts_with("play 1: Completed;"), "{play}");
        assert_eq!(poor, 4, "{play}");
        assert_eq!(closing, 0, "{stdout}");
    }
    assert_eq!(records.len(), 1, "{records:?}");
    let rec = replay::decode(&fs::read(&records[0]).unwrap(), &DecodeLimits::default()).unwrap();
    assert!(
        rec.events
            .iter()
            .all(|e| !matches!(e.kind, eval::InputKind::Control { value, .. } if value != 0)),
        "{:?}",
        rec.events.first()
    );
    assert_eq!(rec.devices.sources.len(), 1);
    assert_eq!(rec.devices.sources[0].kind, replay::DeviceKind::Keyboard);
    assert!(rec.start.held.is_empty(), "{:?}", rec.start);
}

/// A chart with no judgeable note is refused, generated input or not
/// (design.md "The tapestry Preset", zero judgeable notes: nothing to
/// play): the library never lists it, so its `play` never starts and
/// nothing is saved.
#[test]
fn a_generated_no_press_play_of_a_chart_without_notes_is_refused() {
    let fx = Fixture::new();
    write_tail_chart(&fx.library());
    let dir = fx.library().join("tail");
    fs::write(
        dir.join("tail.bms"),
        "#PLAYER 1\n#TITLE none\n#BPM 120\n#WAV02 bgm.wav\n#00101:02\n",
    )
    .unwrap();
    let (out, stdout, stderr) = fx.run(&scenario(&[
        "select = { path = \"library/tail/tail.bms\" }",
        "play = { input = { miss = \"all\" }, until = \"end\" }",
        "result = \"back\"",
        "quit = {}",
    ]));
    assert_eq!(out.status.code(), Some(1), "{stdout}\n{stderr}");
    assert!(
        format!("{stdout}{stderr}").contains("tail.bms was not listed"),
        "{stdout}\n{stderr}"
    );
    assert!(lines(&stdout, "play started").is_empty(), "{stdout}");
    assert!(fx.records().is_empty());
}

/// A generated input is no input file: an unknown word is refused by its
/// line, and a `play` of it after one of autoplay needs the chart again.
#[test]
fn a_generated_input_is_checked() {
    let fx = Fixture::new();
    write_chart(&fx.library(), "a", "譜面A");
    let (out, _, stderr) = fx.run(&scenario(&[
        "select = { path = \"library/a/a.bms\" }",
        "play = { input = { miss = \"some\" }, until = \"end\" }",
        "quit = {}",
    ]));
    assert_eq!(out.status.code(), Some(1), "{stderr}");
    // The `play` step's own line.
    assert!(stderr.contains("line 8"), "{stderr}");
    let (out, _, stderr) = fx.run(&scenario(&[
        "select = { path = \"library/a/a.bms\" }",
        "play = { input = \"auto\", until = { at_ms = 1, command = \"retry\" } }",
        "play = { input = { miss = \"all\" }, until = \"end\" }",
        "result = \"back\"",
        "quit = {}",
    ]));
    assert_eq!(out.status.code(), Some(1), "{stderr}");
    assert!(stderr.contains("input differs from step 2's"), "{stderr}");
}

/// A log that presses nothing, played with the HAZARD gauge shown: its
/// first miss fails it. Under `on_failure = "close"` the play enters
/// Closing, which lasts at least the 1 s floor before the result; under
/// `"play-to-end"` it plays to its end.
#[test]
fn a_shown_survival_failure_closes_or_plays_to_the_end() {
    for (on_failure, closes) in [("close", true), ("play-to-end", false)] {
        let fx = Fixture::new();
        write_chart(&fx.library(), "a", "譜面A");
        write_log(&fx.base.join("logs").join("none.tprl"), &[], 1);
        fs::create_dir_all(fx.data()).unwrap();
        fs::write(
            fx.data().join("player.toml"),
            format!("version = 2\ndisplayed_gauge = 5\non_failure = \"{on_failure}\"\n"),
        )
        .unwrap();
        let (out, stdout, stderr) = fx.run(&scenario(&[
            "select = { path = \"library/a/a.bms\" }",
            "play = { input = \"logs/none.tprl\", until = \"end\" }",
            "result = \"back\"",
            "quit = {}",
        ]));
        assert_eq!(out.status.code(), Some(0), "{stdout}\n{stderr}");
        let closing = lines(&stdout, "closing: ");
        if closes {
            assert_eq!(
                lines(&stdout, "play 1: Aborted(GaugeFailed)").len(),
                1,
                "{stdout}"
            );
            let [line] = closing[..] else {
                panic!("{stdout}");
            };
            let lasted: i64 = line
                .split(", ")
                .nth(1)
                .and_then(|d| d.strip_suffix(" us"))
                .unwrap()
                .parse()
                .unwrap();
            assert!(lasted >= 1_000_000, "{line}");
            assert!(line.ends_with("ran out"), "{line}");
        } else {
            assert_eq!(lines(&stdout, "play 1: Completed").len(), 1, "{stdout}");
            assert!(closing.is_empty(), "{stdout}");
        }
        let (records, _) = fx.played_records();
        let record =
            replay::decode(&fs::read(&records[0]).unwrap(), &DecodeLimits::default()).unwrap();
        let (status, policy) = if closes {
            (EndStatus::EndedMidway, "close-on-failure")
        } else {
            (EndStatus::PlayedToEnd, "play-to-end")
        };
        assert_eq!(record.status.end, status);
        assert_eq!(record.session_policy, policy);
    }
}

/// The pixel at column `x`, row `y` of the 1280×720 capture at `path`.
fn pixel(path: &Path, x: usize, y: usize) -> [u8; 3] {
    let mut reader = png::Decoder::new(BufReader::new(fs::File::open(path).unwrap()))
        .read_info()
        .unwrap();
    let mut rgba = vec![0; reader.output_buffer_size().unwrap()];
    let info = reader.next_frame(&mut rgba).unwrap();
    let i = (y * info.width as usize + x) * 4;
    [rgba[i], rgba[i + 1], rgba[i + 2]]
}

/// A play skin with a full-canvas image on the last note's timer, a read of
/// the combo break its condition, opaque from 750 to 1250 ms on that timer:
/// the shape of a skin's end-of-play image, in blue, and an untimed red
/// corner on the same read. A play ends with its audio, so the chart's BGM lasts through
/// the captures. A frame shows the corner exactly when the view it drew
/// from holds the miss, its sidecar's event count: a frame may draw from a
/// view older than its time, so no time alone decides it, and none is
/// required to hold it here: the renderer's own test draws a view that
/// does. After a perfect play there is no corner. A
/// retry of the miss starts from a clean snapshot: its first READY frame
/// has no corner, with no tally set by hand. The blue window runs on the
/// last-note timer, which only a frame at an exact time shows for certain:
/// `lua_bridges` and the renderer's tests test it at those times.
#[test]
fn a_missed_note_draws_the_finish_window() {
    let fx = Fixture::new();
    write_tail_chart(&fx.library());
    let dir = fx.library().join("tail");
    let text = "#PLAYER 1\n#TITLE finish\n#BPM 120\n#WAV01 key.wav\n#WAV02 bgm.wav\n\
                #00138:01\n#00111:01000000\n#00101:02\n";
    fs::write(dir.join("tail.bms"), text).unwrap();
    let chart = bms_parser::load_bms(text.as_bytes(), &dir, &Default::default())
        .unwrap()
        .chart;
    write_log(&fx.base.join("logs").join("miss.tprl"), &[], 1);
    write_log(
        &fx.base.join("logs").join("hit.tprl"),
        &hits(&chart, |_| true),
        1,
    );
    let skin = fx.base.join("skin");
    fs::create_dir_all(&skin).unwrap();
    let file = fs::File::create(skin.join("white.png")).unwrap();
    let mut e = png::Encoder::new(std::io::BufWriter::new(file), 16, 16);
    e.set_color(png::ColorType::Rgba);
    e.set_depth(png::BitDepth::Eight);
    let white: Vec<u8> = (0..16 * 16).flat_map(|_| [255; 4]).collect();
    e.write_header().unwrap().write_image_data(&white).unwrap();
    fs::write(
        skin.join("play.luaskin"),
        "local skin = { type = 0, name = \"finish\", w = 1920, h = 1080 }\n\
         if not skin_config then return skin end\n\
         local ms = require(\"main_state\")\n\
         skin.source = { { id = \"b\", path = \"white.png\" } }\n\
         skin.image = { { id = \"b\", src = \"b\", x = 0, y = 0, w = 16, h = 16 } }\n\
         skin.destination = { { id = \"b\", timer = 143, loop = -1,\n\
           draw = function() local cb = ms.number(425) return cb > 0 end, dst = {\n\
             { time = 500, x = 0, y = 0, w = 1920, h = 1080, a = 0, r = 0, g = 0 },\n\
             { time = 750, a = 255 }, { time = 1250, a = 255 }, { time = 1450, a = 0 } } },\n\
           { id = \"b\", draw = function() return ms.number(425) > 0 end,\n\
             dst = { { x = 0, y = 0, w = 192, h = 108, g = 0, b = 0 } } } }\n\
         return skin\n",
    )
    .unwrap();
    fs::create_dir_all(fx.data()).unwrap();
    fs::write(
        fx.data().join("player.toml"),
        format!(
            "version = 2\n[skins.play]\nroot = '{}'\nentry = 'play.luaskin'\n",
            skin.display()
        ),
    )
    .unwrap();
    let (out, stdout, stderr) = fx.run(&scenario(&[
        "capture = { at = 2900, file = \"miss.png\" }",
        "capture = { at = 3600, file = \"miss2.png\" }",
        "capture = { at = 4300, file = \"miss3.png\" }",
        "select = { path = \"library/tail/tail.bms\" }",
        "play = { input = \"logs/miss.tprl\", until = \"end\" }",
        "capture = { ready_at = 0, file = \"retry.png\" }",
        "result = \"retry\"",
        "play = { input = \"logs/miss.tprl\", until = \"end\" }",
        "result = \"back\"",
        "capture = { at = 2900, file = \"hit.png\" }",
        "select = { path = \"library/tail/tail.bms\" }",
        "play = { input = \"logs/hit.tprl\", until = \"end\" }",
        "result = \"back\"",
        "quit = {}",
    ]));
    assert_eq!(out.status.code(), Some(0), "{stdout}\n{stderr}");
    let plays: Vec<&str> = stdout
        .lines()
        .filter(|l| l.starts_with("play ") && l.contains(": Completed"))
        .collect();
    let scores = [
        "perfect 0 great 0 good 0 bad 0 poor 1",
        "perfect 0 great 0 good 0 bad 0 poor 1",
        "perfect 1 great 0 good 0 bad 0 poor 0",
    ];
    assert_eq!(plays.len(), 3, "{stdout}");
    for (play, score) in plays.iter().zip(scores) {
        assert!(play.contains(score), "{stdout}");
    }
    let out = fx.base.join("out");
    let corner = |p: &Path| pixel(p, 20, 700);
    // The events the frame's view had published: the miss is the play's
    // only one.
    let events = |name: &str| {
        let side = fs::read_to_string(out.join(format!("{name}.json"))).unwrap();
        let rest = side.split("\"events\":").nth(1).unwrap();
        rest.split(['}', ','])
            .next()
            .unwrap()
            .parse::<u64>()
            .unwrap()
    };
    for name in ["miss", "miss2", "miss3"] {
        let expected = if events(name) > 0 {
            [255, 0, 0]
        } else {
            [0, 0, 0]
        };
        assert_eq!(corner(&out.join(format!("{name}.png"))), expected, "{name}");
    }
    assert_eq!(
        corner(&out.join("retry.png")),
        [0, 0, 0],
        "the retry's first frame"
    );
    assert_eq!(corner(&out.join("hit.png")), [0, 0, 0]);
}

/// A play skin reads the attempt's autoplay while loading and playing: a
/// full-canvas blue image on op 33 (autoplay) and a red corner on op 32
/// (not autoplay). An autoplay draws the blue, a log's play the corner.
#[test]
fn a_play_skin_reads_the_attempts_autoplay() {
    let fx = Fixture::new();
    write_chart(&fx.library(), "a", "譜面A");
    write_log(&fx.base.join("logs").join("none.tprl"), &[], 1);
    let skin = fx.base.join("skin");
    fs::create_dir_all(&skin).unwrap();
    let file = fs::File::create(skin.join("white.png")).unwrap();
    let mut e = png::Encoder::new(std::io::BufWriter::new(file), 16, 16);
    e.set_color(png::ColorType::Rgba);
    e.set_depth(png::BitDepth::Eight);
    let white: Vec<u8> = (0..16 * 16).flat_map(|_| [255; 4]).collect();
    e.write_header().unwrap().write_image_data(&white).unwrap();
    fs::write(
        skin.join("play.luaskin"),
        "local skin = { type = 0, name = \"autoplay\", w = 1920, h = 1080 }\n\
         if not skin_config then return skin end\n\
         skin.source = { { id = \"b\", path = \"white.png\" } }\n\
         skin.image = { { id = \"b\", src = \"b\", x = 0, y = 0, w = 16, h = 16 } }\n\
         skin.destination = {\n\
           { id = \"b\", op = { 33 }, dst = { { x = 0, y = 0, w = 1920, h = 1080, r = 0, g = 0 } } },\n\
           { id = \"b\", op = { 32 }, dst = { { x = 0, y = 0, w = 192, h = 108, g = 0, b = 0 } } } }\n\
         return skin\n",
    )
    .unwrap();
    fs::create_dir_all(fx.data()).unwrap();
    fs::write(
        fx.data().join("player.toml"),
        format!(
            "version = 2\n[skins.play]\nroot = '{}'\nentry = 'play.luaskin'\n",
            skin.display()
        ),
    )
    .unwrap();
    let (out, stdout, stderr) = fx.run(&scenario(&[
        "capture = { loading = true, file = \"auto_load.png\" }",
        "capture = { at = 200, file = \"auto_play.png\" }",
        "select = { path = \"library/a/a.bms\" }",
        "play = { input = \"auto\", until = \"end\" }",
        "result = \"back\"",
        "capture = { loading = true, file = \"log_load.png\" }",
        "capture = { at = 200, file = \"log_play.png\" }",
        "select = { path = \"library/a/a.bms\" }",
        "play = { input = \"logs/none.tprl\", until = \"end\" }",
        "result = \"back\"",
        "quit = {}",
    ]));
    assert_eq!(out.status.code(), Some(0), "{stdout}\n{stderr}");
    let out = fx.base.join("out");
    let (centre, corner) = (|p: &Path| pixel(p, 640, 360), |p: &Path| pixel(p, 20, 700));
    for name in ["auto_load", "auto_play"] {
        let png = out.join(format!("{name}.png"));
        assert_eq!(centre(&png), [0, 0, 255], "{name}");
        assert_eq!(corner(&png), [0, 0, 255], "{name}");
    }
    for name in ["log_load", "log_play"] {
        let png = out.join(format!("{name}.png"));
        assert_eq!(centre(&png), [0, 0, 0], "{name}");
        assert_eq!(corner(&png), [255, 0, 0], "{name}");
    }
}

/// The recent timing's chart at 120 BPM (a measure is 2 s): key 1 at
/// 125 ms, 4, 6 and 8 s, key 2's long note from 10 to 12 s, and a sound at
/// 14 s the play lasts to. Every capture is a second or more from the
/// next judgment, so a late frame still shows the one it names.
const TIMING_CHART: &str = "#PLAYER 1\n#TITLE timing\n#BPM 120\n#WAV01 key.wav\n#LNTYPE 1\n#00138:01\n\
    #00011:00010000000000000000000000000000\n#00211:01\n#00311:01\n#00411:01\n\
    #00552:01\n#00652:01\n#00701:01\n";

/// The held chart: key 2's long note from 0 to 3 s.
const HELD_CHART: &str = "#PLAYER 1\n#TITLE held\n#BPM 120\n#WAV01 key.wav\n#LNTYPE 1\n#00138:01\n\
    #00052:01\n#00152:00000100\n";

/// What a captured frame of the recent-timing skin shows, read from its
/// display list: number 525's value from its glyphs (`n.png`, 24 glyphs
/// 10 wide: digits, padding, a sign, then the same for a negative), `None`
/// when undrawn, and whether the 1242 (30 wide) and 1243 (40 wide)
/// images drew.
fn timing_shown(list: &str) -> (Option<i32>, bool, bool) {
    let nums = |line: &str, key: &str| -> Vec<i64> {
        let rest = line.split(&format!("\"{key}\":[")).nth(1).unwrap();
        rest.split(']')
            .next()
            .unwrap()
            .split(',')
            .map(|n| n.trim().parse::<f64>().unwrap().round() as i64)
            .collect()
    };
    let quads: Vec<&str> = list.lines().filter(|l| l.contains("\"src\":[")).collect();
    let mut cells: Vec<(i64, i64)> = quads
        .iter()
        .filter(|l| l.contains("\"file\":\"n.png\""))
        .map(|l| (nums(l, "rect")[0], nums(l, "src")[0] / 10))
        .collect();
    cells.sort_unstable();
    let ms = (!cells.is_empty()).then(|| {
        let (sign, digits) = cells.split_first().unwrap();
        assert_eq!(sign.1 % 12, 11, "{cells:?}");
        let magnitude = digits.iter().fold(0, |v, &(_, g)| {
            assert!(g % 12 < 10 && g / 12 == sign.1 / 12, "{cells:?}");
            v * 10 + i32::try_from(g % 12).unwrap()
        });
        if sign.1 >= 12 { -magnitude } else { magnitude }
    });
    let wide = |w: i64| {
        quads
            .iter()
            .any(|l| l.contains("\"file\":\"white.png\"") && nums(l, "rect")[2] == w)
    };
    (ms, wide(30), wide(40))
}

/// Writes chart `name` of `text` into the library, with its sound.
fn write_text_chart(fx: &Fixture, name: &str, text: &str) -> bms_model::Chart {
    let dir = fx.library().join(name);
    fs::create_dir_all(&dir).unwrap();
    write_wav(&dir.join("key.wav"));
    fs::write(dir.join(format!("{name}.bms")), text).unwrap();
    bms_parser::load_bms(text.as_bytes(), &dir, &Default::default())
        .unwrap()
        .chart
}

/// A play skin's recent timing agrees with the view each captured frame
/// drew, on the game's real threads (a consistency check: which judgment a
/// frame shows depends on when it acquired its view, so none is required):
/// number 525's digits and the images on ops 1242 (early) and 1243
/// (late), from a log's play under the default beatoraja-style preset.
///
/// The play: key 1's note at 125 ms missed (−210, its late BAD edge); 4 s
/// pressed 30 ms early (+30, early); 6 s on time, then a press 140 ms
/// after it, an empty POOR against it (−140, late); 8 s pressed 30 ms late
/// (−30, late); the long note's head 10 ms late, held, which leaves −30;
/// its release 40 ms before its end, PERFECT (+40, neither); the play is
/// retried. Then the held chart: its READY takes an empty POOR 480 ms
/// before the long note's head, then START held and released before chart
/// time 0, which cancels nothing (design.md "Play Lifecycle", the start
/// gate), and the long note is held: a held head leaves the timing, so the
/// play still reads the empty POOR's.
#[test]
fn a_play_skin_reads_the_recent_timing() {
    const E: u32 = 0x12;
    let fx = Fixture::new();
    let chart = write_text_chart(&fx, "t", TIMING_CHART);
    let held_chart = write_text_chart(&fx, "r", HELD_CHART);
    let at = |e: PhysicalInputEvent, ms: i64| PhysicalInputEvent {
        received: TimeUs(ms * 1_000),
        ..e
    };
    // Each note is a press and its release, in note order.
    let all = hits(&chart, |_| true);
    assert_eq!(all.len(), 10);
    let (key1, key2) = ((all[0], all[1]), (all[8], all[9]));
    let played = [
        at(key1.0, 3_970),
        at(key1.1, 3_990),
        at(key1.0, 6_000),
        at(key1.1, 6_020),
        at(key1.0, 6_140),
        at(key1.1, 6_150),
        at(key1.0, 8_030),
        at(key1.1, 8_050),
        at(key2.0, 10_010),
        at(key2.1, 11_960),
    ];
    write_log(&fx.base.join("logs").join("timing.tprl"), &played, 1);
    let q = |ms: i64, value: i32| PhysicalInputEvent {
        received: TimeUs(ms * 1_000),
        source: eval::SourceId(0),
        kind: eval::InputKind::Control {
            control: eval::ControlId(E),
            value,
        },
    };
    let held = hits(&held_chart, |_| true);
    assert_eq!(held.len(), 2);
    // START released 250 ms before chart time 0 moves nothing: the long
    // note is pressed at its head and held to its end.
    let held_play = [
        at(held[0], -480),
        at(held[1], -470),
        q(-450, 1),
        q(-250, 0),
        at(held[0], 0),
        at(held[1], 3_000),
    ];
    let path = fx.base.join("logs").join("held.tprl");
    write_log(&path, &held_play, 1);
    let skin = fx.base.join("skin");
    fs::create_dir_all(&skin).unwrap();
    let image = |name: &str, w: u32| {
        let file = fs::File::create(skin.join(name)).unwrap();
        let mut e = png::Encoder::new(std::io::BufWriter::new(file), w, 20);
        e.set_color(png::ColorType::Rgba);
        e.set_depth(png::BitDepth::Eight);
        let white: Vec<u8> = (0..w * 20).flat_map(|_| [255; 4]).collect();
        e.write_header().unwrap().write_image_data(&white).unwrap();
    };
    image("white.png", 16);
    image("n.png", 240);
    fs::write(
        skin.join("play.luaskin"),
        "local skin = { type = 0, name = \"timing\", w = 1920, h = 1080 }\n\
         if not skin_config then return skin end\n\
         local ms = require(\"main_state\")\n\
         skin.source = { { id = \"b\", path = \"white.png\" }, { id = \"n\", path = \"n.png\" } }\n\
         skin.image = { { id = \"b\", src = \"b\", x = 0, y = 0, w = 16, h = 16 } }\n\
         skin.value = { { id = \"v\", src = \"n\", x = 0, y = 0, w = 240, h = 20, divx = 24, digit = 4,\n\
           value = function() return ms.number(525) end } }\n\
         skin.destination = {\n\
           { id = \"v\", dst = { { x = 0, y = 500, w = 12, h = 20 } } },\n\
           { id = \"b\", op = { 1242 }, dst = { { x = 0, y = 100, w = 30, h = 10 } } },\n\
           { id = \"b\", draw = function() return ms.option(1243) end,\n\
             dst = { { x = 0, y = 200, w = 40, h = 10 } } } }\n\
         return skin\n",
    )
    .unwrap();
    fs::create_dir_all(fx.data()).unwrap();
    fs::write(
        fx.data().join("player.toml"),
        format!(
            "version = 2\n[skins.play]\nroot = '{}'\nentry = 'play.luaskin'\n",
            skin.display()
        ),
    )
    .unwrap();
    let captures = [
        ("miss", 1_000),
        ("early", 4_500),
        ("empty", 6_700),
        ("late", 8_500),
        ("held", 10_500),
        ("release", 12_500),
    ];
    let mut steps: Vec<String> = captures
        .iter()
        .map(|(name, ms)| format!("capture = {{ at = {ms}, file = \"{name}.png\" }}"))
        .collect();
    steps.extend(
        [
            "select = { path = \"library/t/t.bms\" }",
            "play = { input = \"logs/timing.tprl\", until = \"end\" }",
            "result = \"retry\"",
            "play = { input = \"logs/timing.tprl\", until = \"end\" }",
            "result = \"back\"",
            "capture = { at = 1500, file = \"held-start.png\" }",
            "select = { path = \"library/r/r.bms\" }",
            "play = { input = \"logs/held.tprl\", until = \"end\" }",
            "result = \"back\"",
            "quit = {}",
        ]
        .map(str::to_owned),
    );
    let steps: Vec<&str> = steps.iter().map(String::as_str).collect();
    let (out, stdout, stderr) = fx.run(&scenario(&steps));
    assert_eq!(out.status.code(), Some(0), "{stdout}\n{stderr}");
    let out = fx.base.join("out");
    let shown = |name: &str| {
        let list = fs::read_to_string(out.join(format!("{name}.jsonl")))
            .unwrap_or_else(|e| panic!("{name}: {e}"));
        timing_shown(&list)
    };
    let side = |name: &str| fs::read_to_string(out.join(format!("{name}.json"))).unwrap();
    // Each play's events, re-evaluated from its record: the main play,
    // its retry, then the held chart's.
    let (records, _) = fx.played_records();
    assert_eq!(records.len(), 3, "{records:?}");
    let played: Vec<(PlayRecord, Vec<eval::JudgeEvent>)> = records
        .iter()
        .zip([&chart, &chart, &held_chart])
        .map(|(path, chart)| {
            let rec = replay::decode(&fs::read(path).unwrap(), &DecodeLimits::default()).unwrap();
            let input = eval::EvalInput {
                events: rec.events.clone(),
                device: eval::DeviceProfile {
                    sources: rec
                        .devices
                        .sources
                        .iter()
                        .map(|s| s.profile.clone())
                        .collect(),
                },
                start: rec.start.clone(),
                ..eval::EvalInput::default()
            };
            let events = eval::evaluate(chart, &input, &rules::beatoraja_style())
                .unwrap()
                .events;
            (rec, events)
        })
        .collect();
    assert!(played[2].0.status.end.played(), "a cancelled capture");
    // What a frame shows after `events`' first `n` (docs/stage3.md R3, the
    // recent timing), each value from its own re-evaluated event, so a
    // play whose input landed elsewhere on its clock still agrees: a
    // press's deviation, negated, in ms truncated toward 0; a miss, its
    // note's time minus the miss's; a long note finished by a release, the
    // farther of its head and its release, the release on a tie, and the
    // release's when that one is early and the note BAD; an empty POOR,
    // its own deviation. A held head leaves it.
    let expected = |chart: &bms_model::Chart, events: &[eval::JudgeEvent], n: usize| {
        let ms = |us: i64| Some(i32::try_from(us / 1_000).unwrap());
        let mut want = (Some(0), false, false);
        for e in &events[..n] {
            let (us, imperfect) = match e.kind {
                eval::JudgeEventKind::Judged {
                    lane,
                    note,
                    judgment,
                    deviation,
                    release,
                    ..
                } => {
                    let us = match (deviation, release) {
                        (None, _) => chart.lanes[lane.index()][note].time.0 - e.time.0,
                        (Some(d), None) => -d.0,
                        (Some(d), Some(r)) => {
                            let chosen = if d.0.abs() > r.0.abs() { -d.0 } else { -r.0 };
                            if judgment >= rules::Judgment::Bad && chosen > 0 {
                                -r.0
                            } else {
                                chosen
                            }
                        }
                    };
                    (us, judgment != rules::Judgment::Perfect)
                }
                eval::JudgeEventKind::EmptyPoor { deviation, .. } => (-deviation.0, true),
                _ => continue,
            };
            want = (
                ms(us),
                imperfect && us / 1_000 > 0,
                imperfect && us / 1_000 < 0,
            );
        }
        want
    };
    // Every capture against what its own frame drew from: its play's
    // generation and candidate, and the events its view had published,
    // all of which the frame applied (the fixture's few events fit the
    // frame's effect buffer and queue, 2^14 each, so none is split or
    // dropped). No capture must show a judgment: a frame may draw a view
    // older than its time (the deterministic test,
    // `tests/recent_timing.rs`, checks each value).
    let charts = [&chart, &chart, &held_chart];
    let mut judged = 0;
    for name in [
        "miss",
        "early",
        "empty",
        "late",
        "held",
        "release",
        "held-start",
    ] {
        let s = side(name);
        let generation = usize::try_from(side_num(&s, "generation")).unwrap();
        let n = usize::try_from(side_num(&s, "events")).unwrap();
        let (_, events) = &played[generation - 1];
        assert!(n <= events.len() && n < 1 << 14, "{name}: {s}");
        if let Some(t) = events[..n].last() {
            assert!(t.time.0 <= side_num(&s, "finalized_us"), "{name}: {s}");
        }
        let want = expected(charts[generation - 1], events, n);
        assert_eq!(shown(name), want, "{name}: {s}");
        judged += usize::from(want != (Some(0), false, false));
    }
    println!("captures that showed a judgment: {judged}");
}

/// The S10-09i design's Q1 and Q2 through the real flow: a Lua result
/// skin that reads numbers 154 and 178 while it loads is laid out for the
/// own view once its best is compared (the request takes the compared
/// best, the play before's), on each play's result; and the result skin
/// settles once for each leaving command the result acts on, backs and a
/// retry, never on taking a command alone.
#[test]
fn the_result_layout_takes_the_compared_best() {
    let fx = Fixture::new();
    let a = write_chart(&fx.library(), "a", "譜面A");
    // The first play hits notes 1 and 3 (BP 2), the retry every note.
    let half =
        |t: TimeUs| (2_000_000..2_250_000).contains(&t.0) || (3_000_000..3_250_000).contains(&t.0);
    write_log(&fx.base.join("logs").join("half.tprl"), &hits(&a, half), 1);
    write_log(
        &fx.base.join("logs").join("all.tprl"),
        &hits(&a, |_| true),
        1,
    );
    let skin = fx.base.join("result");
    fs::create_dir_all(&skin).unwrap();
    let file = fs::File::create(skin.join("s.png")).unwrap();
    let mut e = png::Encoder::new(std::io::BufWriter::new(file), 64, 16);
    e.set_color(png::ColorType::Rgba);
    e.set_depth(png::BitDepth::Eight);
    let texels: Vec<u8> = (0..64 * 16).flat_map(|_| [9, 9, 9, 255]).collect();
    e.write_header().unwrap().write_image_data(&texels).unwrap();
    fs::write(
        skin.join("result.luaskin"),
        "local skin = { type = 7, name = \"r\", w = 1920, h = 1080 }\n\
         if not skin_config then return skin end\n\
         local ms = require(\"main_state\")\n\
         local nr = ms.number(154)\n\
         local y = 300\n\
         if ms.number(178) == 0 then y = 400 end\n\
         skin.source = { { id = \"s\", path = \"s.png\" } }\n\
         skin.image = { { id = \"dot\", src = \"s\", x = 0, y = 0, w = 8, h = 8 } }\n\
         skin.value = { { id = \"ex\", src = \"s\", x = 0, y = 8, w = 40, h = 8, divx = 10, digit = 4, ref = 71 } }\n\
         skin.destination = { { id = \"ex\", dst = { { x = 0, y = 100, w = 4, h = 8 } } },\n\
           { id = \"dot\", op = { 90 }, dst = { { x = 0, y = y, w = 8, h = 8 } } } }\n\
         return skin\n",
    )
    .unwrap();
    fs::create_dir_all(fx.data()).unwrap();
    fs::write(
        fx.data().join("player.toml"),
        format!(
            "version = 2\n[skins.result]\nroot = '{}'\nentry = 'result.luaskin'\n",
            skin.display()
        ),
    )
    .unwrap();
    let (out, stdout, stderr) = fx.run(&scenario(&[
        "select = { path = \"library/a/a.bms\" }",
        "play = { input = \"logs/half.tprl\", until = \"end\" }",
        "result = \"back\"",
        "select = { path = \"library/a/a.bms\" }",
        "play = { input = \"logs/all.tprl\", until = \"end\" }",
        "result = \"retry\"",
        "play = { input = \"logs/all.tprl\", until = \"end\" }",
        "result = \"back\"",
        "quit = {}",
    ]));
    assert_eq!(out.status.code(), Some(0), "{stdout}\n{stderr}");
    let skins = lines(&stdout, "skin: result:");
    assert!(
        skins
            .first()
            .is_some_and(|l| l.starts_with("skin: result: pending")),
        "{stdout}"
    );
    // Each play's P asked for its layout once, with the best compared; a
    // request before the comparison would see none.
    assert_eq!(
        lines(&stdout, "dev: result layout requested: "),
        ["dev: result layout requested: best known"; 3],
        "{stdout}"
    );
    // The layout read the compared view: the first play has no best
    // before it (178 hidden); the second's best is the first's BP 2, so
    // its BP 0 is 2 better; the retry's best is the second's.
    assert_eq!(
        lines(&stdout, "dev: result layout read:"),
        [
            "dev: result layout read: ResultNumber(154)=Int(1) ResultNumber(178)=Int(-2147483648)",
            "dev: result layout read: ResultNumber(154)=Int(0) ResultNumber(178)=Int(-2)",
            "dev: result layout read: ResultNumber(154)=Int(0) ResultNumber(178)=Int(0)",
        ],
        "{stdout}"
    );
    // The rig's whole path: each attempt's Preparing ran the image stage
    // and prepared the probe's images (prepare_attempt); each P laid the
    // own view out and published it (begin_result, the comparison,
    // poll_result); the result's showing asked again and reused that
    // layout (show_end, idle_wait).
    assert_eq!(
        lines(&stdout, "dev: result image stage: "),
        ["dev: result image stage: per view, images prepared"; 3],
        "{stdout}"
    );
    assert_eq!(
        lines(&stdout, "dev: result skin published: "),
        ["dev: result skin published: skin"; 6],
        "{stdout}"
    );
    // The result skin settles once for each leaving command acted on;
    // taking a command settles nothing.
    let settles = stdout
        .lines()
        .filter(|l| *l == "dev: result skin settle")
        .count();
    assert_eq!(settles, 3, "{stdout}");
    assert_eq!(
        lines(&stdout, "dev: result skin settled: "),
        ["dev: result skin settled: accepted"; 3],
        "{stdout}"
    );
}

/// What a self-made result skin reads while it loads.
#[derive(Clone, Copy, Debug)]
enum Reads {
    /// Nothing: fixed, installed at startup.
    Nothing,
    /// The chart's play level (number 96): one bundle for every view of
    /// the attempt, uploaded after its commit.
    Chart,
    /// The view's next-rank difference (number 154): each view laid out on
    /// the pages uploaded after the attempt's commit.
    View,
    /// The view's best-relative values (numbers 150, 152, 170, 172, 176,
    /// 178 and 371, options 330 and 332), raising an error unless each is
    /// the source's empty score's for a view that scored: EX 0, the
    /// difference the view's EX score (number 71), BP and its difference
    /// `i32::MIN`, no lamp, both beaten.
    EmptyBest,
}

/// A self-made Lua result skin under `fx`, chosen in `player.toml`: its EX
/// number and a status image, reading `reads` while it loads.
fn result_skin(fx: &Fixture, reads: Reads) {
    result_skin_with(fx, reads, "");
}

/// [`result_skin`] with `header` in its header table (its timing).
fn result_skin_with(fx: &Fixture, reads: Reads, header: &str) {
    let skin = fx.base.join("result");
    fs::create_dir_all(&skin).unwrap();
    let file = fs::File::create(skin.join("s.png")).unwrap();
    let mut e = png::Encoder::new(std::io::BufWriter::new(file), 64, 16);
    e.set_color(png::ColorType::Rgba);
    e.set_depth(png::BitDepth::Eight);
    let texels: Vec<u8> = (0..64 * 16).flat_map(|_| [9, 9, 9, 255]).collect();
    e.write_header().unwrap().write_image_data(&texels).unwrap();
    let reads = match reads {
        Reads::Nothing => "",
        Reads::Chart => "local ms = require(\"main_state\")\nlocal lv = ms.number(96)\n",
        Reads::View => "local ms = require(\"main_state\")\nlocal nr = ms.number(154)\n",
        Reads::EmptyBest => {
            "local ms = require(\"main_state\")\n\
             local ex = ms.number(71)\n\
             local min = -2147483648\n\
             if ex <= 0 or ms.number(150) ~= 0 or ms.number(170) ~= 0\n\
               or ms.number(152) ~= ex or ms.number(172) ~= ex\n\
               or ms.number(176) ~= min or ms.number(178) ~= min\n\
               or ms.number(371) ~= 0\n\
               or not ms.option(330) or not ms.option(332) then\n\
               error(\"not the empty score\")\n\
             end\n"
        }
    };
    fs::write(
        skin.join("result.luaskin"),
        format!(
            "local skin = {{ type = 7, name = \"r\", w = 1920, h = 1080{header} }}\n\
             if not skin_config then return skin end\n\
             {reads}\
             skin.source = {{ {{ id = \"s\", path = \"s.png\" }} }}\n\
             skin.image = {{ {{ id = \"dot\", src = \"s\", x = 0, y = 0, w = 8, h = 8 }} }}\n\
             skin.value = {{ {{ id = \"ex\", src = \"s\", x = 0, y = 8, w = 40, h = 8, divx = 10, digit = 4, ref = 71 }} }}\n\
             skin.destination = {{ {{ id = \"ex\", dst = {{ {{ x = 0, y = 100, w = 4, h = 8 }} }} }},\n\
               {{ id = \"dot\", op = {{ 90 }}, dst = {{ {{ x = 0, y = 300, w = 8, h = 8 }} }} }} }}\n\
             return skin\n"
        ),
    )
    .unwrap();
    fs::create_dir_all(fx.data()).unwrap();
    fs::write(
        fx.data().join("player.toml"),
        format!(
            "version = 2\n[skins.result]\nroot = '{}'\nentry = 'result.luaskin'\n",
            skin.display()
        ),
    )
    .unwrap();
}

/// The result's stagings and uploads printed at each point of the flow,
/// in order: `(point, stagings, uploads)`.
fn result_work(stdout: &str) -> Vec<(String, u64, u64)> {
    lines(stdout, "dev: result work at ")
        .iter()
        .map(|l| {
            let rest = l.strip_prefix("dev: result work at ").unwrap();
            let (at, counts) = rest.split_once(": ").unwrap();
            let n: Vec<u64> = counts
                .split_whitespace()
                .filter_map(|w| w.parse().ok())
                .collect();
            (at.to_owned(), n[0], n[1])
        })
        .collect()
}

/// The S10-09i design's C6 and C7 through the real flow, for a fixed, a
/// chart-only and a pending result skin: the result's texture is uploaded
/// once, at startup (fixed) or after the first attempt's commit; from
/// READY through the play's end and its Closing nothing of the result is
/// staged or uploaded; the views on the result stage with no upload; and
/// the retry, its atlas installed, stages and uploads nothing at its
/// commit (G4's warm reuse).
#[test]
fn the_result_uploads_once_and_never_in_play() {
    for reads in [Reads::Nothing, Reads::Chart, Reads::View] {
        let fx = Fixture::new();
        write_chart(&fx.library(), "a", "譜面A");
        result_skin(&fx, reads);
        let (out, stdout, stderr) = fx.run(&scenario(&[
            "select = { path = \"library/a/a.bms\" }",
            "play = { input = \"auto\", until = \"end\" }",
            "result = \"next-preset\"",
            "result = \"retry\"",
            "play = { input = \"auto\", until = \"end\" }",
            "result = \"back\"",
            "quit = {}",
        ]));
        assert_eq!(out.status.code(), Some(0), "{stdout}\n{stderr}");
        let work = result_work(&stdout);
        let at: Vec<&str> = work.iter().map(|(a, ..)| a.as_str()).collect();
        assert_eq!(
            at,
            [
                "commit", "ready", "ended", "left", "commit", "ready", "ended", "left"
            ],
            "{stdout}"
        );
        let (commit, ready, ended, left) = (&work[0], &work[1], &work[2], &work[3]);
        // One upload, before READY: the startup's selection, or the
        // attempt's pages after its commit.
        assert_eq!((commit.1, commit.2), (1, 1), "{reads:?}: {stdout}");
        // Nothing from READY through the play's end and its Closing.
        assert_eq!((ready.1, ready.2), (commit.1, commit.2), "{stdout}");
        assert_eq!((ended.1, ended.2), (ready.1, ready.2), "{stdout}");
        // The views staged on the result, with no upload.
        assert!(left.1 > ended.1, "P staged: {stdout}");
        assert_eq!(left.2, ended.2, "no upload on the result: {stdout}");
        // The retry: its atlas installed, its commit does nothing; nothing
        // in its play either.
        for w in &work[4..7] {
            assert_eq!((w.1, w.2), (left.1, left.2), "{} {reads:?}: {stdout}", w.0);
        }
        assert_eq!(work[7].2, left.2, "{stdout}");
        assert!(
            lines(&stdout, "dev: result shown: built-in").is_empty(),
            "{stdout}"
        );
    }
}

/// The S10-09i design's §8.1 probes through the real flow, one line per
/// sample: G1 at each upload of the result's pages (the first attempt's;
/// with `cold`, the retry's too, its installation removed and nothing
/// retained first), G2 at each opening with what the result step did, G3
/// at each result's first frame drawn with the skin, and G5 at the step's
/// first frame of the new view.
#[test]
fn the_probes_fire_once_per_sample() {
    for (faults, uploads, steps) in [
        ("", 1, ["uploaded", "reused"]),
        ("cold", 2, ["uploaded", "uploaded"]),
    ] {
        let fx = Fixture::new();
        write_chart(&fx.library(), "a", "譜面A");
        result_skin(&fx, Reads::View);
        let (out, stdout, stderr) = fx.run_with(
            &scenario(&[
                "select = { path = \"library/a/a.bms\" }",
                "play = { input = \"auto\", until = \"end\" }",
                "result = \"next-preset\"",
                "result = \"retry\"",
                "play = { input = \"auto\", until = \"end\" }",
                "result = \"back\"",
                "quit = {}",
            ]),
            faults,
        );
        assert_eq!(
            out.status.code(),
            Some(0),
            "{stdout}
{stderr}"
        );
        let g1 = lines(&stderr, "dev: probe G1 upload: ");
        assert_eq!(g1.len(), uploads, "{faults}: {stderr}");
        let cold = format!("cold {} retained 0 ", faults == "cold");
        for l in &g1 {
            assert!(l.contains(&cold), "{l}");
            assert!(!l.ends_with("done none"), "the queue's report: {l}");
        }
        let g2: Vec<&str> = lines(&stderr, "dev: probe G2 ready to open: ")
            .iter()
            .map(|l| l.rsplit(' ').next().unwrap())
            .collect();
        assert_eq!(g2, steps, "{faults}: {stderr}");
        assert_eq!(
            lines(&stderr, "dev: probe G3 save to first result: ").len(),
            2,
            "{faults}: {stderr}"
        );
        assert_eq!(
            lines(&stderr, "dev: probe G5 switch: ").len(),
            1,
            "{faults}: {stderr}"
        );
    }
}

/// C17a through the real flow: a view whose staging is refused shows the
/// built-in result with why, the next view the skin again; the run is not
/// disabled.
#[test]
fn a_refused_view_staging_shows_that_view_built_in() {
    let fx = Fixture::new();
    write_chart(&fx.library(), "a", "譜面A");
    result_skin(&fx, Reads::Nothing);
    let (out, stdout, stderr) = fx.run_with(
        &scenario(&[
            "select = { path = \"library/a/a.bms\" }",
            "play = { input = \"auto\", until = \"end\" }",
            "result = \"next-preset\"",
            "result = \"prev-preset\"",
            "result = \"back\"",
            "quit = {}",
        ]),
        "stage2",
    );
    assert_eq!(out.status.code(), Some(0), "{stdout}\n{stderr}");
    assert_eq!(
        lines(&stdout, "dev: result shown: "),
        [
            "dev: result shown: skin",
            "dev: result shown: built-in: dev: the view's staging was refused",
            "dev: result shown: skin",
        ],
        "{stdout}"
    );
    assert!(!stderr.contains("draws from now on"), "{stderr}");
}

/// C17b through the real flow: the after-commit upload
/// refused shows the built-in result for every view of the attempt, with
/// no layout asked for; the retry uploads again and shows the skin.
#[test]
fn a_refused_upload_shows_the_attempt_built_in() {
    let fx = Fixture::new();
    write_chart(&fx.library(), "a", "譜面A");
    result_skin(&fx, Reads::View);
    let (out, stdout, stderr) = fx.run_with(
        &scenario(&[
            "select = { path = \"library/a/a.bms\" }",
            "play = { input = \"auto\", until = \"end\" }",
            "result = \"next-preset\"",
            "result = \"retry\"",
            "play = { input = \"auto\", until = \"end\" }",
            "result = \"back\"",
            "quit = {}",
        ]),
        "select1",
    );
    assert_eq!(out.status.code(), Some(0), "{stdout}\n{stderr}");
    let why = "dev: result shown: built-in: dev: the result's upload was refused";
    assert_eq!(
        lines(&stdout, "dev: result shown: "),
        [why, why, "dev: result shown: skin"],
        "{stdout}"
    );
    // Only the retry's P asked for a layout.
    assert_eq!(
        lines(&stdout, "dev: result layout requested: ").len(),
        1,
        "{stdout}"
    );
    let work = result_work(&stdout);
    assert_eq!((work[0].0.as_str(), work[0].2), ("commit", 0), "{stdout}");
    assert_eq!((work[4].0.as_str(), work[4].2), ("commit", 1), "{stdout}");
}

/// The run's fallback through the real flow (C17c, P5): a view's text
/// refused disables the result skin for the run; the views of that result
/// and of the next attempt are still presented, each the built-in result
/// with why, and no skin work is done for the retry (no image stage, no
/// layout, no upload).
#[test]
fn the_run_fallback_keeps_presenting_the_built_in_result() {
    let fx = Fixture::new();
    write_chart(&fx.library(), "a", "譜面A");
    result_skin(&fx, Reads::View);
    let (out, stdout, stderr) = fx.run_with(
        &scenario(&[
            "select = { path = \"library/a/a.bms\" }",
            "play = { input = \"auto\", until = \"end\" }",
            "result = \"next-preset\"",
            "result = \"retry\"",
            "play = { input = \"auto\", until = \"end\" }",
            "result = \"next-preset\"",
            "result = \"back\"",
            "quit = {}",
        ]),
        "text1",
    );
    assert_eq!(out.status.code(), Some(0), "{stdout}\n{stderr}");
    let why = "dev: result shown: built-in: dev: the view's text was refused";
    assert_eq!(lines(&stdout, "dev: result shown: "), [why; 4], "{stdout}");
    // The retry did no skin work.
    assert_eq!(
        lines(&stdout, "dev: result image stage: ").len(),
        1,
        "{stdout}"
    );
    assert_eq!(
        lines(&stdout, "dev: result layout requested: ").len(),
        1,
        "{stdout}"
    );
    let work = result_work(&stdout);
    assert_eq!(work[4].0, "commit", "{stdout}");
    assert_eq!((work[4].1, work[4].2), (work[3].1, work[3].2), "{stdout}");
}

/// How long after its outro began each result was left (dev-tools'
/// line), in µs.
fn left_after_outro(stdout: &str) -> Vec<i64> {
    lines(stdout, "dev: result left ")
        .iter()
        .map(|l| {
            l.strip_prefix("dev: result left ")
                .and_then(|r| r.split_once(" us"))
                .unwrap()
                .0
                .parse()
                .unwrap()
        })
        .collect()
}

/// An autoplay's result, which has no best lookup (`Parts::unsaved`),
/// through the real flow: a result skin reading its best-relative values
/// while it loads reads the source's empty score for the own view and the
/// next preset's, and draws (design.md "Personal Bests", skin
/// projections).
#[test]
fn an_autoplay_result_skin_reads_the_empty_best() {
    let fx = Fixture::new();
    write_chart(&fx.library(), "a", "譜面A");
    result_skin(&fx, Reads::EmptyBest);
    let (out, stdout, stderr) = fx.run(&scenario(&[
        "select = { path = \"library/a/a.bms\" }",
        "play = { input = \"auto\", until = \"end\" }",
        "result = \"next-preset\"",
        "result = \"back\"",
        "quit = {}",
    ]));
    assert_eq!(out.status.code(), Some(0), "{stdout}\n{stderr}");
    let shown = lines(&stdout, "dev: result shown: ");
    assert!(shown.len() >= 2, "{stdout}");
    assert!(
        shown.iter().all(|l| *l == "dev: result shown: skin"),
        "{stdout}"
    );
}

/// C14 through the real flow (P4): a skin's declared `fadeout` delays back
/// and retry until its outro has played, never less; the view is pinned
/// when each is accepted.
#[test]
fn the_skins_outro_delays_back_and_retry() {
    let fx = Fixture::new();
    write_chart(&fx.library(), "a", "譜面A");
    result_skin_with(&fx, Reads::Nothing, ", fadeout = 400, input = 0");
    let (out, stdout, stderr) = fx.run(&scenario(&[
        "select = { path = \"library/a/a.bms\" }",
        "play = { input = \"auto\", until = \"end\" }",
        "result = \"retry\"",
        "play = { input = \"auto\", until = \"end\" }",
        "result = \"back\"",
        "quit = {}",
    ]));
    assert_eq!(out.status.code(), Some(0), "{stdout}\n{stderr}");
    let left = left_after_outro(&stdout);
    assert_eq!(left.len(), 2, "{stdout}");
    assert!(left.iter().all(|&us| us >= 400_000), "{left:?}");
    assert_eq!(
        lines(&stdout, "dev: result outro began, view Some(").len(),
        2,
        "{stdout}"
    );
}

/// A retry accepted with the result skin's outro ahead is prepared during
/// it (design.md "Play Lifecycle", Preparing each attempt, a retry from an
/// outro), for a fixed, a chart-only and a pending result skin: the run's
/// record says so once, the result is left only after its outro has
/// played, and the retry plays.
#[test]
fn a_retry_is_prepared_during_the_results_outro() {
    for reads in [Reads::Nothing, Reads::Chart, Reads::View] {
        let fx = Fixture::new();
        write_chart(&fx.library(), "a", "譜面A");
        result_skin_with(&fx, reads, ", fadeout = 400, input = 0");
        let (out, stdout, stderr) = fx.run(&scenario(&[
            "select = { path = \"library/a/a.bms\" }",
            "play = { input = \"auto\", until = \"end\" }",
            "result = \"retry\"",
            "play = { input = \"auto\", until = \"end\" }",
            "result = \"back\"",
            "quit = {}",
        ]));
        assert_eq!(out.status.code(), Some(0), "{stdout}\n{stderr}");
        assert_eq!(
            lines(&stdout, "retry: prepared during the result's outro").len(),
            1,
            "{reads:?}: {stdout}"
        );
        assert!(
            lines(&stdout, "retry: prepared after the result's outro").is_empty(),
            "{reads:?}: {stdout}"
        );
        let left = left_after_outro(&stdout);
        assert_eq!(left.len(), 2, "{stdout}");
        assert!(left.iter().all(|&us| us >= 400_000), "{left:?}");
        assert!(stdout.contains("play 2: "), "{stdout}");
    }
}

/// C16 through the real flow: a positive `scene` with no command leaves
/// the result (back) after its outro, so selection takes the next step.
#[test]
fn the_skins_scene_time_leaves_the_result() {
    let fx = Fixture::new();
    write_chart(&fx.library(), "a", "譜面A");
    result_skin_with(&fx, Reads::Nothing, ", fadeout = 200, scene = 1500");
    let (out, stdout, stderr) = fx.run(&scenario(&[
        "select = { path = \"library/a/a.bms\" }",
        "play = { input = \"auto\", until = \"end\" }",
        "result = \"stay\"",
        // Reached only once the first result left on its own.
        "select = { path = \"library/a/a.bms\" }",
        "play = { input = \"auto\", until = \"end\" }",
        "result = \"back\"",
        "quit = {}",
    ]));
    assert_eq!(out.status.code(), Some(0), "{stdout}\n{stderr}");
    let left = left_after_outro(&stdout);
    assert_eq!(left.len(), 2, "{stdout}");
    assert!(left.iter().all(|&us| us >= 200_000), "{left:?}");
}

/// C17f, C23 joined: a screen lost under a 5 s outro's barrier whose
/// result restore is refused falls back for the run, and the flow serves
/// back (accepted by the scene time) once, the result shown built-in. When
/// it is served (the first look after the rebuild, before the outro's
/// end, T16) is `game`'s fixed-clock test
/// `a_screen_lost_mid_outro_serves_back_after_its_refused_rebuild`: the
/// rebuild on WARP takes about 0.5 s idle and up to 5 s under load.
#[test]
fn a_screen_lost_mid_outro_with_its_restore_refused_serves_back() {
    let fx = Fixture::new();
    write_chart(&fx.library(), "a", "譜面A");
    result_skin_with(&fx, Reads::Nothing, ", fadeout = 5000, scene = 500");
    let (out, stdout, stderr) = fx.run_with(
        &scenario(&[
            "select = { path = \"library/a/a.bms\" }",
            "play = { input = \"auto\", until = \"end\" }",
            // Back is accepted by the scene time; the result shown again
            // after the rebuild takes no step.
            "result = \"stay\"",
            "quit = {}",
        ]),
        "lostpinned3",
    );
    assert_eq!(out.status.code(), Some(0), "{stdout}\n{stderr}");
    assert!(
        stderr.contains("dev: the result's restore was refused"),
        "the screen was built again, its result restore refused: {stderr}"
    );
    assert_eq!(left_after_outro(&stdout).len(), 1, "{stdout}");
    assert_eq!(
        lines(&stdout, "dev: result shown: built-in").len(),
        1,
        "{stdout}"
    );
}

/// C17f through the real flow (P5): a frame refused on a healthy device
/// while back waits on a 5 s outro disables the skin for the run, and back
/// is served once, the result shown built-in. When it is served (the next
/// look, not the outro's end) is `game`'s fixed-clock test
/// `a_fallback_during_an_outro_serves_the_command`.
#[test]
fn a_fallback_during_the_outro_serves_back_at_once() {
    let fx = Fixture::new();
    write_chart(&fx.library(), "a", "譜面A");
    result_skin_with(&fx, Reads::Nothing, ", fadeout = 5000");
    let (out, stdout, stderr) = fx.run_with(
        &scenario(&[
            "select = { path = \"library/a/a.bms\" }",
            "play = { input = \"auto\", until = \"end\" }",
            "result = \"back\"",
            "quit = {}",
        ]),
        "pinned3",
    );
    assert_eq!(out.status.code(), Some(0), "{stdout}\n{stderr}");
    assert_eq!(left_after_outro(&stdout).len(), 1, "{stdout}");
    assert_eq!(
        lines(&stdout, "dev: result shown: built-in").len(),
        1,
        "{stdout}"
    );
}

/// The sidecar of capture `name` under the run's output.
fn side_of(fx: &Fixture, name: &str) -> String {
    fs::read_to_string(fx.base.join("out").join(format!("{name}.json"))).unwrap()
}

/// [`scenario`] at 640×360.
fn small(steps: &[&str]) -> String {
    scenario(steps).replacen(
        "output = \"out\"\n",
        "output = \"out\"\nsize = [640, 360]\n",
        1,
    )
}

/// I1, I2: each holding selection capture takes a frame of the update its
/// own cursor step published, before the next step's: its revision is at
/// least its stamp's and below the next capture's stamp.
#[test]
fn held_select_captures_follow_their_own_cursor_steps() {
    let fx = Fixture::new();
    for (c, title) in [("a", "譜面A"), ("b", "譜面B"), ("c", "譜面C")] {
        write_chart(&fx.library(), c, title);
    }
    let (out, stdout, stderr) = fx.run(&small(&[
        "cursor = { path = \"library/b/b.bms\" }",
        "capture = { select_at = 250, file = \"b.png\" }",
        "cursor = { path = \"library/c/c.bms\" }",
        "capture = { select_at = 250, file = \"c.png\" }",
        "quit = {}",
    ]));
    assert_eq!(out.status.code(), Some(0), "{stdout}\n{stderr}");
    let (b, c) = (side_of(&fx, "b"), side_of(&fx, "c"));
    for side in [&b, &c] {
        assert_eq!(side_value(side, "screen"), "selection", "{side}");
        assert_eq!(side_value(side, "axis"), "select", "{side}");
        assert!(side_num(side, "select_us") >= 250_000, "{side}");
        assert!(
            side_num(side, "selection_revision") >= side_num(side, "stamp_revision"),
            "{side}"
        );
    }
    assert!(
        side_num(&b, "selection_revision") < side_num(&c, "stamp_revision"),
        "{b}\n{c}"
    );
    let png = |n: &str| fs::read(fx.base.join("out").join(format!("{n}.png"))).unwrap();
    assert_ne!(png("b"), png("c"));
}

/// A selection capture that does not hold fails when the selection is
/// left before its frame, saying so.
#[test]
fn a_select_capture_left_before_its_frame_fails() {
    let fx = Fixture::new();
    write_chart(&fx.library(), "a", "譜面A");
    let (out, stdout, stderr) = fx.run(&small(&[
        "capture = { select_at = 600000, hold = false, file = \"s.png\" }",
        "select = { path = \"library/a/a.bms\" }",
        "play = { input = \"auto\", until = \"end\" }",
        "result = \"back\"",
        "quit = {}",
    ]));
    assert_eq!(out.status.code(), Some(1), "{stdout}\n{stderr}");
    assert!(
        stderr.contains(
            "step 1 (capture): the selection left before a frame at 600000 ms on its select axis"
        ),
        "{stderr}"
    );
}

/// I2 on a result: back waits for a holding capture of the built-in
/// result, which is taken 400 ms after the result's first frame.
#[test]
fn held_result_capture_defers_back() {
    let fx = Fixture::new();
    write_chart(&fx.library(), "a", "譜面A");
    let (out, stdout, stderr) = fx.run(&small(&[
        "capture = { result_at = 400, file = \"r.png\" }",
        "select = { path = \"library/a/a.bms\" }",
        "play = { input = { miss = \"all\" }, until = { at_ms = 1500, command = \"quit\" } }",
        "result = \"back\"",
        "quit = {}",
    ]));
    assert_eq!(out.status.code(), Some(0), "{stdout}\n{stderr}");
    let side = side_of(&fx, "r");
    assert_eq!(side_value(&side, "phase"), "result", "{side}");
    assert_eq!(side_value(&side, "result_drawn"), "built-in", "{side}");
    assert!(side_num(&side, "result_us") >= 400_000, "{side}");
    assert_eq!(side_num(&side, "result_seq"), 1, "{side}");
}

/// I3: a result's origin is its first presented frame, whatever view it
/// shows later; a capture written on the result after a view command
/// takes a frame of the view that command made.
#[test]
fn a_result_origin_survives_a_view_change() {
    let fx = Fixture::new();
    write_chart(&fx.library(), "a", "譜面A");
    result_skin(&fx, Reads::Nothing);
    let (out, stdout, stderr) = fx.run(&small(&[
        "capture = { result_at = 0, file = \"r0.png\" }",
        "select = { path = \"library/a/a.bms\" }",
        "play = { input = \"auto\", until = \"end\" }",
        "result = \"next-preset\"",
        "capture = { result_at = 400, file = \"r1.png\" }",
        "result = \"back\"",
        "quit = {}",
    ]));
    assert_eq!(out.status.code(), Some(0), "{stdout}\n{stderr}");
    let (r0, r1) = (side_of(&fx, "r0"), side_of(&fx, "r1"));
    assert_eq!(
        side_num(&r0, "presented_us"),
        side_num(&r1, "result_origin_us"),
        "{r0}\n{r1}"
    );
    assert_eq!(side_num(&r0, "result_seq"), side_num(&r1, "result_seq"));
    assert!(
        side_num(&r1, "result_view") >= side_num(&r1, "stamp_view"),
        "{r1}"
    );
    assert!(
        side_num(&r1, "stamp_view") > side_num(&r0, "result_view"),
        "{r0}\n{r1}"
    );
    assert!(side_num(&r1, "result_us") >= 400_000, "{r1}");
    assert_eq!(side_value(&r0, "result_drawn"), "skin", "{r0}");
}

/// A capture that does not hold, past the skin's scene time, fails when
/// the result leaves on its own.
#[test]
fn a_result_capture_past_the_scene_fails() {
    let fx = Fixture::new();
    write_chart(&fx.library(), "a", "譜面A");
    result_skin_with(&fx, Reads::Nothing, ", fadeout = 200, scene = 1500");
    let (out, stdout, stderr) = fx.run(&small(&[
        "capture = { result_at = 600000, hold = false, file = \"r.png\" }",
        "select = { path = \"library/a/a.bms\" }",
        "play = { input = \"auto\", until = \"end\" }",
        "result = \"stay\"",
        "quit = {}",
    ]));
    assert_eq!(out.status.code(), Some(1), "{stdout}\n{stderr}");
    assert!(
        stderr.contains(
            "step 1 (capture): the result left before a frame at 600000 ms on its result axis"
        ),
        "{stderr}"
    );
}

/// `play --dev-frames` writes a skinned result's first frame as
/// `end.png`.
#[test]
fn the_frame_dump_writes_a_skinned_results_end_frame() {
    let fx = Fixture::new();
    write_chart(&fx.library(), "a", "譜面A");
    result_skin(&fx, Reads::Nothing);
    let frames = fx.base.join("frames");
    fs::create_dir_all(&frames).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_tapestry"))
        .arg("play")
        .arg(fx.library().join("a").join("a.bms"))
        .args(["--auto", "--dev-headless", "--dev-size", "320x180"])
        .arg("--dev-frames")
        .arg(&frames)
        .args(["--dev-render-timeout", "600"])
        .env("LOCALAPPDATA", &fx.appdata)
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(0), "{stdout}\n{stderr}");
    assert!(
        !lines(&stdout, "dev: result shown: skin").is_empty(),
        "{stdout}"
    );
    assert!(frames.join("end.png").exists(), "{stdout}");
    assert!(!frames.join("select.png").exists(), "{stdout}");
}

/// I3 through a device loss: a built-in result's screen lost and built
/// again keeps its identity and origin.
#[test]
fn a_built_in_result_keeps_its_identity_through_recovery() {
    let fx = Fixture::new();
    write_chart(&fx.library(), "a", "譜面A");
    let (out, stdout, stderr) = fx.run_with(
        &small(&[
            "capture = { result_at = 0, file = \"r0.png\" }",
            "capture = { result_at = 800, file = \"r1.png\" }",
            "select = { path = \"library/a/a.bms\" }",
            "play = { input = \"auto\", until = \"end\" }",
            "result = \"back\"",
            "quit = {}",
        ]),
        "lostresult2",
    );
    assert_eq!(out.status.code(), Some(0), "{stdout}\n{stderr}");
    assert!(stderr.contains("render: "), "no loss: {stderr}");
    let (r0, r1) = (side_of(&fx, "r0"), side_of(&fx, "r1"));
    assert_eq!(side_num(&r0, "result_seq"), side_num(&r1, "result_seq"));
    assert_eq!(
        side_num(&r0, "result_origin_us"),
        side_num(&r1, "result_origin_us")
    );
    assert!(side_num(&r1, "result_us") >= 800_000, "{r1}");
}

/// A refused result skin's built-in page names the same result.
#[test]
fn a_refused_result_skin_keeps_its_identity() {
    let fx = Fixture::new();
    write_chart(&fx.library(), "a", "譜面A");
    result_skin(&fx, Reads::Chart);
    let (out, stdout, stderr) = fx.run_with(
        &small(&[
            "capture = { result_at = 300, file = \"r.png\" }",
            "select = { path = \"library/a/a.bms\" }",
            "play = { input = \"auto\", until = \"end\" }",
            "result = \"back\"",
            "quit = {}",
        ]),
        "select1",
    );
    assert_eq!(out.status.code(), Some(0), "{stdout}\n{stderr}");
    let side = side_of(&fx, "r");
    assert_eq!(side_num(&side, "result_seq"), 1, "{side}");
    assert_ne!(side_value(&side, "result_drawn"), "skin", "{side}");
}

/// Two results of a run have two numbers and two origins.
#[test]
fn two_results_have_two_identities() {
    let fx = Fixture::new();
    write_chart(&fx.library(), "a", "譜面A");
    let (out, stdout, stderr) = fx.run(&small(&[
        "capture = { result_at = 0, file = \"r1.png\" }",
        "select = { path = \"library/a/a.bms\" }",
        "play = { input = \"auto\", until = \"end\" }",
        "result = \"back\"",
        "capture = { result_at = 0, file = \"r2.png\" }",
        "select = { path = \"library/a/a.bms\" }",
        "play = { input = \"auto\", until = \"end\" }",
        "result = \"back\"",
        "quit = {}",
    ]));
    assert_eq!(out.status.code(), Some(0), "{stdout}\n{stderr}");
    let (r1, r2) = (side_of(&fx, "r1"), side_of(&fx, "r2"));
    assert_eq!(side_num(&r1, "result_seq"), 1, "{r1}");
    assert_eq!(side_num(&r2, "result_seq"), 2, "{r2}");
    assert!(
        side_num(&r2, "result_origin_us") > side_num(&r1, "presented_us"),
        "{r1}\n{r2}"
    );
}

/// A close on a result fails its capture whose frame was not taken,
/// saying the run ended.
#[test]
fn a_close_on_a_result_fails_its_capture() {
    let fx = Fixture::new();
    write_chart(&fx.library(), "a", "譜面A");
    let (out, stdout, stderr) = fx.run(&small(&[
        "capture = { result_at = 600000, hold = false, file = \"r.png\" }",
        "select = { path = \"library/a/a.bms\" }",
        "play = { input = \"auto\", until = \"end\" }",
        "quit = {}",
    ]));
    assert_eq!(out.status.code(), Some(1), "{stdout}\n{stderr}");
    assert!(
        stderr.contains(
            "step 1 (capture): the run ended before a frame at 600000 ms on its result axis"
        ),
        "{stderr}"
    );
}

/// A scripted quit on a result waits for its holding capture.
#[test]
fn held_result_capture_defers_quit() {
    let fx = Fixture::new();
    write_chart(&fx.library(), "a", "譜面A");
    let (out, stdout, stderr) = fx.run(&small(&[
        "capture = { result_at = 400, file = \"r.png\" }",
        "select = { path = \"library/a/a.bms\" }",
        "play = { input = \"auto\", until = \"end\" }",
        "quit = {}",
    ]));
    assert_eq!(out.status.code(), Some(0), "{stdout}\n{stderr}");
    assert!(side_num(&side_of(&fx, "r"), "result_us") >= 400_000);
}

/// `stay` on a result with no scene time in force fails at once: it would
/// never leave.
#[test]
fn stay_without_scene_time_fails() {
    let fx = Fixture::new();
    write_chart(&fx.library(), "a", "譜面A");
    // Bounded: a stay that waits for good never ends the run.
    let (out, stdout, stderr) = fx
        .run_bounded(
            &small(&[
                "select = { path = \"library/a/a.bms\" }",
                "play = { input = \"auto\", until = \"end\" }",
                "result = \"stay\"",
                "quit = {}",
            ]),
            std::time::Duration::from_secs(300),
        )
        .expect("the run did not end within 300 s");
    assert_eq!(out.status.code(), Some(1), "{stdout}\n{stderr}");
    assert!(
        stderr.contains("stay needs a result skin's scene time; none is in force"),
        "{stderr}"
    );
}

/// The first and last presents of each result span in the run's
/// transition record, in order.
fn result_spans(stdout: &str) -> Vec<(i64, i64)> {
    lines(stdout, "dev: span result ")
        .iter()
        .map(|l| {
            let at = |key: &str| -> i64 {
                let rest = &l[l.find(key).unwrap() + key.len()..];
                rest[..rest.find(" us").unwrap()].parse().unwrap()
            };
            (at(", first "), at(", last "))
        })
        .collect()
}

/// Leaving and view commands written right after a play, before the result
/// skin's input time, are held until the result takes input and then acted
/// on, as a player's press must wait for it: the run leaves each result
/// instead of waiting for good, and none is left before its input time.
#[test]
fn result_commands_before_the_input_time_wait_for_it() {
    let fx = Fixture::new();
    write_chart(&fx.library(), "a", "譜面A");
    result_skin_with(&fx, Reads::Nothing, ", fadeout = 200, input = 1500");
    let (out, stdout, stderr) = fx.run_drained(
        &mut fx.command(&scenario(&[
            "select = { path = \"library/a/a.bms\" }",
            "play = { input = \"auto\", until = \"end\" }",
            "result = \"back\"",
            "select = { path = \"library/a/a.bms\" }",
            "play = { input = \"auto\", until = \"end\" }",
            "result = \"next-preset\"",
            "result = \"retry\"",
            "play = { input = \"auto\", until = \"end\" }",
            "result = \"back\"",
            "quit = {}",
        ])),
        std::time::Duration::from_secs(300),
    );
    assert_eq!(out.status.code(), Some(0), "{stdout}\n{stderr}");
    assert_eq!(
        lines(&stdout, "dev: result outro began, view Some(").len(),
        3,
        "{stdout}"
    );
    // Each result shows from its first frame for at least its input time:
    // no command left it before.
    let spans = result_spans(&stdout);
    assert_eq!(spans.len(), 3, "{stdout}");
    assert!(
        spans.iter().all(|&(first, last)| last - first >= 1_500_000),
        "{spans:?}"
    );
}

/// `stay` on a result skin whose scene time is longer than the render bound
/// (an hour here, as real result skins declare) fails at once, naming both,
/// rather than waiting for it.
#[test]
fn stay_on_a_scene_time_past_the_bound_fails() {
    let fx = Fixture::new();
    write_chart(&fx.library(), "a", "譜面A");
    result_skin_with(&fx, Reads::Nothing, ", fadeout = 200, scene = 3600000");
    let (out, stdout, stderr) = fx.run_drained(
        &mut fx.command(&small(&[
            "select = { path = \"library/a/a.bms\" }",
            "play = { input = \"auto\", until = \"end\" }",
            "result = \"stay\"",
            "quit = {}",
        ])),
        std::time::Duration::from_secs(300),
    );
    assert_eq!(out.status.code(), Some(1), "{stdout}\n{stderr}");
    assert!(
        stderr.contains(
            "step 3 (result): stay waits for the result skin's scene time, 3600000 ms, \
             longer than the render bound of 600000 ms"
        ),
        "{stderr}"
    );
}

/// `stay` keeps its deadline through the outro its scene time begins: an
/// outro still playing at the render bound fails the step then, the result
/// not left, rather than leaving after the outro. The scene time, 2 s, is
/// within the bound, 9 s; the outro, 10 s (the longest a skin's may be),
/// ends past it.
#[test]
fn stay_through_an_outro_past_the_bound_fails() {
    let fx = Fixture::new();
    write_chart(&fx.library(), "a", "譜面A");
    result_skin_with(&fx, Reads::Nothing, ", fadeout = 10000, scene = 2000");
    let file = fx.base.join("scenario.toml");
    fs::write(
        &file,
        small(&[
            "select = { path = \"library/a/a.bms\" }",
            "play = { input = \"auto\", until = \"end\" }",
            "result = \"stay\"",
            "quit = {}",
        ]),
    )
    .unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_tapestry"));
    command
        .arg("--dev-scenario")
        .arg(&file)
        .args(["--dev-render-timeout", "9"])
        .env("LOCALAPPDATA", &fx.appdata);
    let (out, stdout, stderr) = fx.run_drained(&mut command, std::time::Duration::from_secs(300));
    assert_eq!(out.status.code(), Some(1), "{stdout}\n{stderr}");
    assert!(
        stdout.contains("dev: result outro began"),
        "the scene time began no outro: {stdout}"
    );
    assert!(
        stderr.contains(
            "step 3 (result): the result did not leave by its scene time within the render \
             bound: its scene time 2000 ms, its outro begun, waited "
        ) && stderr.contains(" of 9000 ms"),
        "{stderr}"
    );
}

/// A capture whose frame is being written when its result is left is not
/// failed by the leaving.
#[test]
fn a_saving_capture_survives_departure() {
    let fx = Fixture::new();
    write_chart(&fx.library(), "a", "譜面A");
    let (out, stdout, stderr) = fx.output(
        fx.command(&small(&[
            "capture = { result_at = 0, hold = false, file = \"r.png\" }",
            "select = { path = \"library/a/a.bms\" }",
            "play = { input = \"auto\", until = \"end\" }",
            "result = \"back\"",
            "quit = {}",
        ]))
        .env("TAPESTRY_DEV_CAPTURE_STALL_MS", "2000"),
    );
    assert_eq!(out.status.code(), Some(0), "{stdout}\n{stderr}");
    assert!(fx.base.join("out").join("r.png").exists());
}

/// The console's choice → READY figure (`load: READY started …`) is the
/// load's `ready` stage in the play's `.measure.toml` (`[load_stages]`),
/// to the µs, both from the choice's time and READY's: for a chart chosen
/// and played, and for a practice's first round, whose choice is its
/// Start, accepted on the page after the decision screen and the chart's
/// read. The practice's second round, which no choice or Start leads, has
/// neither.
#[test]
fn the_console_s_ready_figure_is_the_load_s_ready_stage() {
    let fx = practice_fixture();
    let (out, stdout, stderr) = fx.run(&scenario(&[
        "select = { path = \"library/a/a.bms\" }",
        "play = { input = \"logs/k7.tprl\", until = \"end\" }",
        "result = \"back\"",
        "practice = { path = \"library/a/a.bms\", from = 1, to = 2, speed = 100, \
         lead_in_ms = 2500, gauge = 20, repeat = true, input = \"logs/k7.tprl\", rounds = 2 }",
        "quit = {}",
    ]));
    assert_eq!(out.status.code(), Some(0), "{stdout}\n{stderr}");
    let printed: Vec<(i64, i64)> = lines(&stdout, "load: READY started ")
        .iter()
        .map(|l| {
            let ms = l
                .strip_prefix("load: READY started ")
                .and_then(|r| r.split(' ').next())
                .and_then(|n| n.parse().ok())
                .unwrap_or_else(|| panic!("ms: {l}"));
            let us = l
                .rsplit_once('(')
                .and_then(|(_, r)| r.strip_suffix(" us)"))
                .and_then(|n| n.parse().ok())
                .unwrap_or_else(|| panic!("us: {l}"));
            (ms, us)
        })
        .collect();
    let records = fx.records();
    assert_eq!(records.len(), 3, "{records:?}");
    let stages: Vec<Option<i64>> = records
        .iter()
        .map(|r| {
            let m: toml::Table = fs::read_to_string(r.with_extension("measure.toml"))
                .unwrap()
                .parse()
                .unwrap();
            int(&m, "load_stages", "ready")
        })
        .collect();
    let [Some(chosen), Some(started), None] = stages[..] else {
        panic!("the choice's and the Start's plays staged, the round not: {stages:?}");
    };
    let stages = [chosen, started];
    let want: Vec<(i64, i64)> = stages.iter().map(|&us| (us / 1_000, us)).collect();
    assert_eq!(printed, want, "{stdout}");
}

/// The decision screen before a saved play reaches the play's
/// `.measure.toml` (design.md "Scope of No Allocation"): the stdout record
/// the render thread printed when it left the screen and the file's
/// `[decision]` table and `decision_app` say the same, whichever
/// presentation drew; a retry, which no decision screen leads, carries
/// none. Only consistency is checked, so no frame's timing decides it.
#[test]
fn a_saved_play_s_measure_carries_its_decision_screen() {
    let fx = Fixture::new();
    let chart = write_chart(&fx.library(), "a", "譜面A");
    write_log(
        &fx.base.join("logs").join("all.tprl"),
        &hits(&chart, |_| true),
        1,
    );
    let skin = fx.base.join("decision");
    fs::create_dir_all(&skin).unwrap();
    fs::write(
        skin.join("s.luaskin"),
        "local skin = { type = 6, name = \"d\", w = 1920, h = 1080 }\n\
         if not skin_config then return skin end\n\
         skin.scene = 20000 skin.input = 500 skin.fadeout = 500\n\
         return skin\n",
    )
    .unwrap();
    fs::create_dir_all(fx.data()).unwrap();
    fs::write(
        fx.data().join("player.toml"),
        format!(
            "version = 2\n[skins.decision]\nroot = '{}'\nentry = 's.luaskin'\n",
            skin.display()
        ),
    )
    .unwrap();
    let (out, stdout, stderr) = fx.run(&scenario(&[
        "select = { path = \"library/a/a.bms\" }",
        "play = { input = \"logs/all.tprl\", until = \"end\" }",
        "result = \"retry\"",
        "play = { input = \"logs/all.tprl\", until = \"end\" }",
        "result = \"back\"",
        "quit = {}",
    ]));
    assert_eq!(out.status.code(), Some(0), "{stdout}\n{stderr}");
    let left = lines(&stdout, "dev: decision ");
    let [left] = left[..] else {
        panic!("one decision screen left: {stdout}");
    };
    let records = fx.records();
    assert_eq!(records.len(), 2, "{records:?}");
    let measured = |path: &PathBuf| -> toml::Table {
        fs::read_to_string(path.with_extension("measure.toml"))
            .unwrap()
            .parse()
            .unwrap()
    };
    let (first, retry) = (measured(&records[0]), measured(&records[1]));
    let d = first.get("decision").expect("the decision screen's table");
    let n = |key: &str| d.get(key).and_then(toml::Value::as_integer).unwrap();
    let presentation = d.get("presentation").and_then(toml::Value::as_str).unwrap();
    let app = int(&first, "allocations", "decision_app").expect("decision_app");
    // The line ends with the clock the screen was left on, which the
    // measure file does not carry: the clock's origin on the host counter
    // and the time on it.
    let (left, clock) = left
        .rsplit_once(", clock origin ")
        .unwrap_or_else(|| panic!("the clock it was left on: {left}"));
    let (origin, at) = clock
        .split_once(", left at ")
        .unwrap_or_else(|| panic!("the time it was left at: {left}"));
    let (origin, at): (i64, i64) = (origin.parse().unwrap(), at.parse().unwrap());
    assert!(origin > 0 && at > 0, "{left}");
    // The built-in presentation chosen at the choice says why, as its own
    // item after the presentation; the measure file does not carry it.
    let why = if presentation == "built-in" {
        let item = left.split(", ").nth(1).unwrap_or_default();
        assert!(item.starts_with("at the choice "), "{left}");
        format!(", {item}")
    } else {
        String::new()
    };
    assert_eq!(
        left,
        format!(
            "dev: decision {}: {presentation}{why}, builds {}, skin frames {}, page frames {}, after its end {}, app allocations {app}",
            n("lifetime"),
            n("builds"),
            n("skin_frames"),
            n("page_frames"),
            n("ended_frames"),
        ),
        "{stdout}"
    );
    assert!(retry.get("decision").is_none(), "{retry:?}");
    assert_eq!(int(&retry, "allocations", "decision_app"), None);
}

/// A decision capture through the whole scenario run: written, its
/// sidecar names the presentation the stdout record of its screen gives;
/// or, if the screen was left first, the run fails naming the capture's
/// step, and that screen presented no frame the capture could take (at
/// `decision_at = 0` any would have). Only consistency is checked, so no
/// frame's timing decides it.
#[test]
fn a_decision_capture_agrees_with_its_screen_s_record() {
    let fx = Fixture::new();
    let chart = write_chart(&fx.library(), "a", "譜面A");
    write_log(
        &fx.base.join("logs").join("all.tprl"),
        &hits(&chart, |_| true),
        1,
    );
    let skin = fx.base.join("decision");
    fs::create_dir_all(&skin).unwrap();
    fs::write(
        skin.join("s.luaskin"),
        "local skin = { type = 6, name = \"d\", w = 1920, h = 1080 }\n\
         if not skin_config then return skin end\n\
         skin.scene = 20000 skin.input = 500 skin.fadeout = 500\n\
         return skin\n",
    )
    .unwrap();
    fs::create_dir_all(fx.data()).unwrap();
    fs::write(
        fx.data().join("player.toml"),
        format!(
            "version = 2\n[skins.decision]\nroot = '{}'\nentry = 's.luaskin'\n",
            skin.display()
        ),
    )
    .unwrap();
    let (out, stdout, stderr) = fx.run(&scenario(&[
        "capture = { decision_at = 0, file = \"d.png\" }",
        "select = { path = \"library/a/a.bms\" }",
        "play = { input = \"logs/all.tprl\", until = \"end\" }",
        "result = \"back\"",
        "quit = {}",
    ]));
    let left = lines(&stdout, "dev: decision ");
    let [left] = left[..] else {
        panic!("one decision screen left: {stdout}");
    };
    let side = fs::read_to_string(fx.base.join("out").join("d.json"));
    match side {
        Ok(side) => {
            assert_eq!(out.status.code(), Some(0), "{stdout}\n{stderr}");
            let drew = side_value(&side, "decision_presentation");
            // `dev: decision <lifetime>: <presentation>, builds …`.
            let presentation = left.split(": ").nth(2).unwrap().split(',').next().unwrap();
            let expected = match presentation {
                "skin" => "skin",
                "built-in" => "built-in",
                _ => "fallback",
            };
            assert_eq!(drew, expected, "{side}\n{left}");
            assert!(side_num(&side, "decision_us") >= 0, "{side}");
        }
        Err(_) => {
            assert_eq!(out.status.code(), Some(1), "{stdout}\n{stderr}");
            assert!(
                stderr.contains("its decision screen ended before a frame at 0 ms"),
                "{stderr}"
            );
            assert!(
                left.contains("skin frames 0, page frames 0"),
                "a frame it could take: {left}"
            );
        }
    }
}

/// Writes a `w`×`h` opaque grey PNG at `path`.
fn write_png(path: &Path, w: u32, h: u32) {
    let file = fs::File::create(path).unwrap();
    let mut e = png::Encoder::new(std::io::BufWriter::new(file), w, h);
    e.set_color(png::ColorType::Rgba);
    e.set_depth(png::BitDepth::Eight);
    let texels: Vec<u8> = (0..w * h).flat_map(|_| [9, 9, 9, 255]).collect();
    e.write_header().unwrap().write_image_data(&texels).unwrap();
}

/// The result skin whose runtime notes the scenario lists: its EX score
/// and its clear status's image (the profile's essentials), and four
/// runtime callbacks in this order: a number's value reading number 300
/// on its first call (78 after), a draw in `parts.lua` reading text 9001
/// and raising, a draw reading option 901, and a draw in `parts.lua`
/// calling an import-only capability. It reads nothing while it loads,
/// so it is installed once, its runtime kept for the run.
const NOTES_ENTRY: &str = "local skin = { type = 7, name = \"t\", w = 1920, h = 1080 }
if not skin_config then return skin end
local ms = require(\"main_state\")
local parts = require(\"parts\")
local n = 0
skin.source = { { id = \"a\", path = \"a.png\" } }
skin.image = { { id = \"dot\", src = \"a\", x = 0, y = 0, w = 8, h = 8 } }
skin.value = {
  { id = \"ex\", src = \"a\", x = 0, y = 0, w = 40, h = 8, divx = 10, digit = 4, ref = 71 },
  { id = \"r\", src = \"a\", x = 0, y = 0, w = 40, h = 8, divx = 10, digit = 4,
    value = function() n = n + 1 if n == 1 then return ms.number(300) end return ms.number(78) end },
}
skin.destination = {
  { id = \"ex\", dst = { { x = 0, y = 100, w = 4, h = 8 } } },
  { id = \"dot\", op = { 90 }, dst = { { x = 0, y = 300, w = 8, h = 8 } } },
  { id = \"r\", dst = { { x = 0, y = 120, w = 4, h = 8 } } },
  { id = \"dot\", draw = parts.raise, dst = { { x = 0, y = 310, w = 8, h = 8 } } },
  { id = \"dot\", dst = { { x = 0, y = 320, w = 8, h = 8 } },
    draw = function() n = n + 0 return ms.option(901) end },
  { id = \"dot\", draw = parts.import_only, dst = { { x = 0, y = 330, w = 8, h = 8 } } },
}
return skin
";

/// [`NOTES_ENTRY`]'s module.
const NOTES_PARTS: &str = "local ms = require(\"main_state\")
local k = 0
local M = {}
M.raise = function() local t = ms.text(9001) k = k + 1 error(\"s1032-marker\") end
M.import_only = function() k = k + 1 return skin_config.get_path(\"a.png\") ~= nil end
return M
";

/// `file`'s quoted name and the line and column (characters, from 1)
/// where `needle` starts in `text`, found once: a note's place as a
/// scenario run prints it.
fn place(file: &str, text: &str, needle: &str) -> String {
    assert_eq!(text.matches(needle).count(), 1, "{needle:?} once");
    let before = &text[..text.find(needle).unwrap()];
    format!(
        "{file:?}:{}:{}",
        before.matches('\n').count() + 1,
        before.rsplit('\n').next().unwrap().chars().count() + 1
    )
}

/// Chooses [`NOTES_ENTRY`] as the result skin of `fx`'s data root.
fn install_notes_result(fx: &Fixture) {
    let skin = fx.base.join("result");
    fs::create_dir_all(&skin).unwrap();
    write_png(&skin.join("a.png"), 64, 64);
    fs::write(skin.join("result.luaskin"), NOTES_ENTRY).unwrap();
    fs::write(skin.join("parts.lua"), NOTES_PARTS).unwrap();
    fs::create_dir_all(fx.data()).unwrap();
    fs::write(
        fx.data().join("player.toml"),
        format!(
            "version = 2\n[skins.result]\nroot = '{}'\nentry = 'result.luaskin'\n",
            skin.display()
        ),
    )
    .unwrap();
}

/// The books a run listed, in order: each owner with its summary and its
/// note lines (the part after `<owner>: `).
fn books<'a>(stdout: &'a str, owner: &str) -> Vec<(&'a str, &'a str, Vec<&'a str>)> {
    let head = format!("dev: runtime notes {owner} ");
    let note = format!("dev: runtime note {owner} ");
    let mut found: Vec<(&str, &str, Vec<&str>)> = Vec::new();
    for l in stdout.lines() {
        if let Some(rest) = l.strip_prefix(head.as_str()) {
            let (who, summary) = rest.split_once(": ").unwrap();
            found.push((who, summary, Vec::new()));
        } else if let Some(rest) = l.strip_prefix(note.as_str()) {
            let (who, what) = rest.split_once(": ").unwrap();
            let last = found.last_mut().unwrap();
            assert_eq!(last.0, who, "{stdout}");
            last.2.push(what);
        }
    }
    found
}

/// A scenario run lists each result lifetime's runtime notes once, when
/// the lifetime ends, each at its callback's file, line and column. The
/// fixed skin's runtime is kept across lifetimes, so the second
/// lifetime's book never sees number 300, read on the first call only;
/// no Lua error text is printed.
#[test]
fn a_scenario_lists_each_results_runtime_notes() {
    let fx = Fixture::new();
    write_chart(&fx.library(), "a", "譜面A");
    install_notes_result(&fx);
    let (out, stdout, stderr) = fx.run(&scenario(&[
        "select = { path = \"library/a/a.bms\" }",
        "play = { input = \"auto\", until = \"end\" }",
        "result = \"back\"",
        "select = { path = \"library/a/a.bms\" }",
        "play = { input = \"auto\", until = \"end\" }",
        "result = \"back\"",
        "quit = {}",
    ]));
    assert_eq!(out.status.code(), Some(0), "{stdout}\n{stderr}");
    let skins = lines(&stdout, "skin: result:");
    assert!(
        skins
            .first()
            .is_some_and(|l| l.starts_with("skin: result: installed")),
        "{stdout}"
    );
    let value = place("result.luaskin", NOTES_ENTRY, "function() n = n + 1");
    let raise = place("parts.lua", NOTES_PARTS, "function() local t");
    let option = place("result.luaskin", NOTES_ENTRY, "function() n = n + 0");
    let import_only = place("parts.lua", NOTES_PARTS, "function() k = k + 1 return");
    let rest = [
        format!("text 9001 unanswered (gave \"\") at {raise}"),
        format!("callback error at {raise}"),
        format!("option 901 unanswered (gave false) at {option}"),
        format!("import-only call at {import_only}"),
        format!("callback error at {import_only}"),
    ];
    let found = books(&stdout, "result");
    assert_eq!(found.len(), 2, "{stdout}");
    assert_ne!(found[0].0, found[1].0, "two lifetimes: {stdout}");
    // Number 78, read from the second call on, is the one note whose
    // place among the others depends on the frames run.
    let without_78 = |notes: &[&str]| -> Vec<String> {
        notes
            .iter()
            .filter(|n| !n.starts_with("number 78 "))
            .map(|n| (*n).to_owned())
            .collect()
    };
    let n78 = format!("number 78 unanswered (gave -2147483648) at {value}");
    let mut first = vec![format!(
        "number 300 unanswered (gave -2147483648) at {value}"
    )];
    first.extend(rest.iter().cloned());
    assert_eq!(without_78(&found[0].2), first, "{stdout}");
    assert!(
        found[0]
            .2
            .iter()
            .all(|n| !n.starts_with("number 78 ") || *n == n78),
        "{stdout}"
    );
    assert_eq!(without_78(&found[1].2), rest, "{stdout}");
    assert!(found[1].2.contains(&n78.as_str()), "{stdout}");
    for (_, summary, notes) in &found {
        assert_eq!(
            *summary,
            format!("{} kept, complete, stopped none", notes.len()),
            "{stdout}"
        );
    }
    assert!(!stdout.contains("s1032-marker"), "{stdout}");
}

/// A run that ends on a result lists that lifetime's notes once, at the
/// loop's end, the lifetime still live.
#[test]
fn a_scenario_ending_on_a_result_lists_it_once() {
    let fx = Fixture::new();
    write_chart(&fx.library(), "a", "譜面A");
    install_notes_result(&fx);
    let (out, stdout, stderr) = fx.run(&scenario(&[
        "select = { path = \"library/a/a.bms\" }",
        "play = { input = \"auto\", until = \"end\" }",
        "quit = {}",
    ]));
    assert_eq!(out.status.code(), Some(0), "{stdout}\n{stderr}");
    let found = books(&stdout, "result");
    assert_eq!(found.len(), 1, "{stdout}");
    let notes = &found[0].2;
    let mut seen = notes.clone();
    seen.sort_unstable();
    seen.dedup();
    assert_eq!(seen.len(), notes.len(), "each note once: {stdout}");
    assert!(
        notes.iter().any(|n| n.starts_with("number 300 ")),
        "{stdout}"
    );
}

/// The selection skin whose runtime notes the scenario lists: the
/// profile's essentials (the song list, its slots and its text, in a
/// self-made bitmap font) and one runtime `draw` that reads number 122
/// and raises.
const NOTES_SELECTION: &str = "local skin = { type = 5, name = \"t\", w = 1920, h = 1080 }
if not skin_config then return skin end
local ms = require(\"main_state\")
local k = 0
skin.source = { { id = \"s\", path = \"s.png\" } }
skin.font = { { id = \"f\", path = \"f.fnt\" } }
skin.image = { { id = \"b\", src = \"s\", x = 0, y = 0, w = 8, h = 8 } }
skin.imageset = { { id = \"set\", images = { \"b\", \"b\", \"b\", \"b\", \"b\", \"b\" } } }
skin.text = { { id = \"t\", font = \"f\", size = 30, ref = 10 } }
local function slots()
  local s = {}
  for i = 0, 6 do
    s[#s + 1] = { id = \"set\", dst = { { x = 1000, y = 900 - i * 100, w = 800, h = 80 } } }
  end
  return s
end
skin.songlist = { id = \"list\", center = 3, liston = slots(), listoff = slots(),
  text = { { id = \"t\", dst = { { x = 10, y = 10, w = 700, h = 40 } } } } }
skin.destination = {
  { id = \"list\", dst = { { x = 0, y = 0, w = 0, h = 0 } } },
  { id = \"b\", dst = { { x = 1500, y = 500, w = 16, h = 16 } },
    draw = function() k = k + 1 local v = ms.number(122) error(\"s1032-marker\") end },
}
return skin
";

/// A scenario run lists the selection installation's runtime notes once,
/// at the run's end: one book through both selection visits.
#[test]
fn a_scenario_lists_the_selection_runtimes_notes_once() {
    let fx = Fixture::new();
    write_chart(&fx.library(), "a", "譜面A");
    let skin = fx.base.join("selection");
    fs::create_dir_all(&skin).unwrap();
    write_png(&skin.join("s.png"), 64, 16);
    write_png(&skin.join("f.png"), 16, 16);
    let glyph = |id: u32| {
        format!(
            "char id={id} x=0 y=0 width=16 height=16 xoffset=0 yoffset=0 xadvance=16 page=0 chnl=15\n"
        )
    };
    fs::write(
        skin.join("f.fnt"),
        format!(
            "info face=\"t\" size=16 padding=0,0,0,0\n\
             common lineHeight=16 base=16 scaleW=16 scaleH=16 pages=1\n\
             page id=0 file=\"f.png\"\nchars count=2\n{}{}",
            glyph(97),
            glyph(98)
        ),
    )
    .unwrap();
    fs::write(skin.join("s.luaskin"), NOTES_SELECTION).unwrap();
    fs::create_dir_all(fx.data()).unwrap();
    fs::write(
        fx.data().join("player.toml"),
        format!(
            "version = 2\n[skins.selection]\nroot = '{}'\nentry = 's.luaskin'\n",
            skin.display()
        ),
    )
    .unwrap();
    let (out, stdout, stderr) = fx.run(&scenario(&[
        "select = { path = \"library/a/a.bms\" }",
        "play = { input = \"auto\", until = \"end\" }",
        "result = \"back\"",
        "cursor = { path = \"library/a/a.bms\" }",
        "quit = {}",
    ]));
    assert_eq!(out.status.code(), Some(0), "{stdout}\n{stderr}");
    assert!(
        lines(&stdout, "skin: selection:")
            .first()
            .is_some_and(|l| l.starts_with("skin: selection: installed")),
        "{stdout}"
    );
    let at = place("s.luaskin", NOTES_SELECTION, "function() k = k + 1 local v");
    let found = books(&stdout, "selection");
    assert_eq!(found.len(), 1, "{stdout}");
    assert_eq!(found[0].1, "2 kept, complete, stopped none", "{stdout}");
    assert_eq!(
        found[0].2,
        [
            format!("number 122 unanswered (gave 100) at {at}"),
            format!("callback error at {at}"),
        ],
        "{stdout}"
    );
    assert!(!stdout.contains("s1032-marker"), "{stdout}");
}

/// The transition record of a whole run: a decision skin, an autoplay
/// play to its built-in result, back, and one practice round with a
/// lead-in of 2.5 s. The record is printed after the render thread ends:
/// each transition leaves the state the one before it entered, each span
/// ends at the last present its transition names, the practice round's
/// READY is a state of its own, and with no capture nothing is marked
/// read back or labelled instrumented. The decision screen's span counts
/// the frames its own record counts. Only consistency is checked, so no
/// frame's timing decides it.
#[test]
fn a_scenario_records_each_change_with_its_first_frame() {
    let fx = Fixture::new();
    write_chart(&fx.library(), "a", "譜面A");
    let key7 = bms_parser::load_bms(
        b"#BPM 120\n#00119:0000000000010000\n",
        &fx.base,
        &Default::default(),
    )
    .unwrap()
    .chart;
    write_log(
        &fx.base.join("logs").join("k7.tprl"),
        &hits(&key7, |_| true),
        1,
    );
    let skin = fx.base.join("decision");
    fs::create_dir_all(&skin).unwrap();
    fs::write(
        skin.join("s.luaskin"),
        "local skin = { type = 6, name = \"d\", w = 1920, h = 1080 }\n\
         if not skin_config then return skin end\n\
         skin.scene = 20000 skin.input = 500 skin.fadeout = 500\n\
         return skin\n",
    )
    .unwrap();
    fs::create_dir_all(fx.data()).unwrap();
    fs::write(
        fx.data().join("player.toml"),
        format!(
            "version = 2\n[skins.decision]\nroot = '{}'\nentry = 's.luaskin'\n",
            skin.display()
        ),
    )
    .unwrap();
    let (out, stdout, stderr) = fx.run_drained(
        &mut fx.command(&capturing(&scenario(&[
            "select = { path = \"library/a/a.bms\" }",
            "play = { input = \"auto\", until = \"end\" }",
            "result = \"back\"",
            "practice = { path = \"library/a/a.bms\", from = 1, to = 2, speed = 100, \
         lead_in_ms = 2500, gauge = 20, repeat = true, input = \"logs/k7.tprl\", rounds = 1 }",
            "quit = {}",
        ]))),
        RUN_LIMIT,
    );
    assert_eq!(out.status.code(), Some(0), "{stdout}\n{stderr}");
    let record: Vec<&str> = stdout
        .lines()
        .filter(|l| {
            [
                "dev: transition ",
                "dev: presentation ",
                "dev: span ",
                "dev: mark ",
            ]
            .iter()
            .any(|p| l.starts_with(p))
        })
        .collect();
    let [summary] = lines(&stdout, "dev: transitions: ")[..] else {
        panic!("one summary: {stdout}");
    };
    assert!(summary.contains(", lost 0, "), "{summary}");
    assert_eq!(
        summary.split(' ').nth(2),
        Some(record.len().to_string().as_str()),
        "the summary counts the records printed: {summary}"
    );
    // Each change's first frame was read back: every line is
    // instrumented.
    for l in record.iter().chain([&summary]) {
        assert!(l.ends_with(", instrumented"), "{l}");
    }
    // `dev: transition <from> -> <to>: <n> us, last <a> us, first <b> us…`.
    let number = |l: &str, key: &str| -> i64 {
        l.split(&format!("{key} "))
            .nth(1)
            .and_then(|r| r.split(' ').next())
            .and_then(|n| n.trim_end_matches(',').parse().ok())
            .unwrap_or_else(|| panic!("no {key} in {l}"))
    };
    let mut entered: Option<&str> = None;
    let mut span: Option<(&str, i64)> = None;
    let mut chain = Vec::new();
    for l in &record {
        if let Some(rest) = l.strip_prefix("dev: span ") {
            span = Some((rest.split(' ').next().unwrap(), number(l, "last")));
        } else if let Some(rest) = l.strip_prefix("dev: transition ") {
            let (from, rest) = rest.split_once(" -> ").unwrap();
            let to = rest.split(':').next().unwrap();
            if let Some(entered) = entered {
                assert_eq!(from, entered, "{l}\n{stdout}");
            }
            let (state, last) = span.take().unwrap_or_else(|| panic!("no span before {l}"));
            assert_eq!((state, last), (from, number(l, "last")), "{l}\n{stdout}");
            entered = Some(to);
            chain.push((from, to));
        }
    }
    assert!(span.is_some(), "the last state's span: {stdout}");
    // Each transition and presentation line has its first frame's
    // capture, numbered in the record's order: that frame's present is
    // the line's first, and its JSON names the same change.
    let shots = fx.base.join("out").join("transitions");
    let mut taken = 0;
    for l in &record {
        let (kind, from, to, name) = if let Some(rest) = l.strip_prefix("dev: transition ") {
            let (from, rest) = rest.split_once(" -> ").unwrap();
            let to = rest.split(':').next().unwrap();
            ("transition", from, to, format!("{from}-{to}"))
        } else if let Some(rest) = l.strip_prefix("dev: presentation ") {
            // `<state> <lifetime>: <from> -> <to>: …`.
            let (head, rest) = rest.split_once(": ").unwrap();
            let state = head.split(' ').next().unwrap();
            let (from, rest) = rest.split_once(" -> ").unwrap();
            let to = rest.split(':').next().unwrap();
            ("presentation", from, to, format!("{state}-{from}-{to}"))
        } else {
            continue;
        };
        taken += 1;
        let png = shots.join(format!("{taken:02}-{name}.png"));
        assert!(png.is_file(), "{} for {l}", png.display());
        let side = fs::read_to_string(png.with_extension("json")).unwrap();
        let first = number(l, "first");
        for field in [
            format!("\"presented_us\":{first},"),
            format!("\"first_us\":{first},"),
            format!("\"last_us\":{},", number(l, "last")),
            format!("\"transition\":\"{kind}\""),
            format!("\"from\":\"{from}\""),
            format!("\"to\":\"{to}\""),
            "\"instrumented\":true".to_owned(),
        ] {
            assert!(side.contains(&field), "{field} for {l}: {side}");
        }
    }
    let pngs = fs::read_dir(&shots)
        .unwrap()
        .filter(|e| {
            e.as_ref()
                .unwrap()
                .path()
                .extension()
                .is_some_and(|x| x == "png")
        })
        .count();
    assert_eq!(pngs, taken, "one capture per change: {stdout}");
    // The final state's span is pushed at the render thread's end: printed
    // after it, it is the last record.
    assert!(
        record.last().is_some_and(|l| l.starts_with("dev: span ")),
        "the final span printed last: {stdout}"
    );
    // The states every run of these steps presents, whatever its pace
    // (a selection the scenario chooses from at once may present nothing).
    for edge in [
        ("decision", "loading"),
        ("loading", "ready"),
        ("ready", "play"),
        ("play", "tail"),
        ("tail", "result"),
        ("practice", "loading"),
    ] {
        assert!(chain.contains(&edge), "{edge:?} in {chain:?}");
    }
    // The play's end to its result taken: one preparation, its result's.
    assert_eq!(lines(&stdout, "dev: mark preparing ").len(), 1, "{stdout}");
    let decisions = lines(&stdout, "dev: decision ");
    assert_eq!(
        decisions.len(),
        2,
        "the select's and the practice's: {stdout}"
    );
    for decision in decisions {
        // `dev: decision <lifetime>: <presentation>, builds <n>, skin
        // frames <n>, page frames <n>, after its end <n>, app allocations
        // <n>`.
        let lifetime = decision["dev: decision ".len()..]
            .split(':')
            .next()
            .unwrap();
        let drawn =
            number(decision, "frames") + number(decision, "page frames") + number(decision, "end");
        let spans: Vec<i64> = record
            .iter()
            .filter(|l| l.starts_with(&format!("dev: span decision {lifetime}:")))
            .map(|l| number(l, "frames"))
            .collect();
        if drawn == 0 {
            assert!(spans.is_empty(), "{decision}\n{stdout}");
        } else {
            assert_eq!(spans, [drawn], "{decision}\n{stdout}");
        }
    }
}

/// `text` with each change's first frame captured (`[transitions] capture
/// = true`).
fn capturing(text: &str) -> String {
    text.replace("[library]", "[transitions]\ncapture = true\n[library]")
}

/// The record's lines of `stdout`: transitions, presentation changes,
/// spans and marks.
fn record_lines(stdout: &str) -> Vec<&str> {
    stdout
        .lines()
        .filter(|l| {
            [
                "dev: transition ",
                "dev: presentation ",
                "dev: span ",
                "dev: mark ",
            ]
            .iter()
            .any(|p| l.starts_with(p))
        })
        .collect()
}

/// The frames of each READY span in `record`.
fn ready_frames(record: &[&str]) -> Vec<i64> {
    record
        .iter()
        .filter(|l| l.starts_with("dev: span ready "))
        .map(|l| figure(l, "frames"))
        .collect()
}

/// The read-backs in `record` of `at_least` µs or more.
fn long_read_backs(record: &[&str], at_least: i64) -> usize {
    record
        .iter()
        .filter(|l| {
            l.starts_with("dev: mark read-back ")
                && figure(l, "to") - figure(l, "read-back") >= at_least
        })
        .count()
}

/// The practice round run with each change captured, the test stall of
/// 4 s on the captures of frames of `state` only.
fn stalled_at(state: &str) -> (Output, String, String) {
    let fx = practice_fixture();
    fx.run_drained(
        fx.command(&capturing(&practice_scenario()))
            .env("TAPESTRY_DEV_CAPTURE_STALL_MS", "4000")
            .env("TAPESTRY_DEV_CAPTURE_STALL_STATE", state),
        RUN_LIMIT,
    )
}

/// A capture's read-back stalls the render thread it times, so a short
/// state can lose its frames to it. One practice round with a 2.5 s
/// lead-in, run twice: recorded only, READY shows over several frames, no
/// frame is read back and no line is instrumented; with each change
/// captured and only READY's capture stalled 4 s, READY keeps only its
/// captured first frame, the interval from it into the play is covered by
/// that read-back of 4 s or more, and every line is instrumented.
#[test]
fn a_capture_s_read_back_can_erase_a_short_ready() {
    // Recorded only.
    let fx = practice_fixture();
    let (out, stdout, stderr) = fx.run_drained(&mut fx.command(&practice_scenario()), RUN_LIMIT);
    assert_eq!(out.status.code(), Some(0), "{stdout}\n{stderr}");
    let record = record_lines(&stdout);
    let summary = lines(&stdout, "dev: transitions: ");
    assert_eq!(summary.len(), 1, "{stdout}");
    for l in record.iter().chain(&summary) {
        assert!(!l.ends_with(", instrumented"), "{l}");
        assert!(!l.starts_with("dev: mark read-back"), "{l}");
    }
    assert!(
        record
            .iter()
            .any(|l| l.starts_with("dev: transition loading -> ready:")),
        "{stdout}"
    );
    let ready = ready_frames(&record);
    assert!(
        ready.first().is_some_and(|&n| n >= 2),
        "READY over several frames: {ready:?}\n{stdout}"
    );

    // Each change captured, READY's capture stalled 4 s.
    let (out, stdout, stderr) = stalled_at("ready");
    assert_eq!(out.status.code(), Some(0), "{stdout}\n{stderr}");
    let record = record_lines(&stdout);
    let summary = lines(&stdout, "dev: transitions: ");
    assert_eq!(summary.len(), 1, "{stdout}");
    for l in record.iter().chain(&summary) {
        assert!(l.ends_with(", instrumented"), "{l}");
    }
    let ready = ready_frames(&record);
    assert_eq!(
        ready.first(),
        Some(&1),
        "READY keeps only its captured first frame: {ready:?}\n{stdout}"
    );
    let into_play = record
        .iter()
        .find(|l| l.starts_with("dev: transition ready -> play:"))
        .unwrap_or_else(|| panic!("no ready -> play: {stdout}"));
    assert!(
        figure(into_play, "covered") >= 4_000_000,
        "the read-back covers the interval into the play: {into_play}"
    );
    assert!(
        long_read_backs(&record, 4_000_000) >= 1,
        "a read-back of 4 s or more: {stdout}"
    );
}

/// A stall at the loading state's captured first frame cannot erase READY:
/// the end of loading waits for the render thread's acknowledgement, so
/// READY begins after the stall. The loading state's read-back of 4 s or
/// more is the run's only long one, and READY is presented after it.
#[test]
fn a_stalled_loading_capture_delays_ready() {
    let (out, stdout, stderr) = stalled_at("loading");
    assert_eq!(out.status.code(), Some(0), "{stdout}\n{stderr}");
    let record = record_lines(&stdout);
    assert!(
        record
            .iter()
            .any(|l| l.starts_with("dev: transition loading -> ready:")),
        "READY is not erased: {stdout}"
    );
    let ready = ready_frames(&record);
    assert!(
        ready.first().is_some_and(|&n| n >= 1),
        "READY presented: {ready:?}\n{stdout}"
    );
    assert_eq!(
        long_read_backs(&record, 4_000_000),
        1,
        "only the loading state's capture stalls: {stdout}"
    );
    // Covered time of the interval into READY, or of a loading span's
    // longest gap (`longest gap <g> us (<a> to <b>, uncovered <u> us[, <c> to <d>])`).
    let into_ready = record
        .iter()
        .filter(|l| l.starts_with("dev: transition loading -> ready:"))
        .map(|l| figure(l, "covered"));
    let in_span = record
        .iter()
        .filter(|l| l.starts_with("dev: span loading "))
        .filter_map(|l| l.split("longest gap ").nth(1))
        .filter(|rest| !rest.starts_with("none"))
        .map(|rest| figure(&format!("gap {rest}"), "gap") - figure(rest, "uncovered"));
    let loading_stalled = into_ready
        .chain(in_span)
        .any(|covered| covered >= 4_000_000);
    assert!(
        loading_stalled,
        "the loading state's stall lies in its span or its interval into READY: {stdout}"
    );
}

/// The record's cap reaches the run's exit: with the cap lowered to 3
/// (`TAPESTRY_DEV_TRANSITION_CAP`), a practice round's record overflows,
/// its summary counts the records lost, and the run exits 1 naming the
/// same count; the same run within the cap exits 0 with none lost (the
/// control).
#[test]
fn a_run_past_the_record_s_cap_exits_1() {
    for cap in [None, Some(3)] {
        let fx = practice_fixture();
        let mut command = fx.command(&practice_scenario());
        if let Some(c) = cap {
            command.env("TAPESTRY_DEV_TRANSITION_CAP", c.to_string());
        }
        let (out, stdout, stderr) = fx.run_drained(&mut command, RUN_LIMIT);
        let [summary] = lines(&stdout, "dev: transitions: ")[..] else {
            panic!("one summary: {stdout}\n{stderr}");
        };
        let lost = figure(summary, "lost");
        match cap {
            None => {
                assert_eq!(out.status.code(), Some(0), "{stdout}\n{stderr}");
                assert_eq!(lost, 0, "{summary}");
            }
            Some(c) => {
                assert_eq!(out.status.code(), Some(1), "{stdout}\n{stderr}");
                assert!(lost > 0, "{summary}");
                let failure = format!("{lost} transition records were lost past the cap of {c}");
                assert!(stderr.contains(&failure), "{failure} in {stderr}");
            }
        }
    }
}

/// The media worker built beside the game, which makes the coded clips.
const WORKER: &str = env!("CARGO_BIN_EXE_tapestry-media");

/// A clip of `spec` (`--dev-gen-clip`'s codec, container, size, rate,
/// frames and group) at `path`: frame `i` shows `i` in the top row of its
/// 16 × 16 blocks, bit `b` in block `b`.
fn gen_clip(path: &Path, spec: &str) {
    let out = Command::new(WORKER)
        .arg("--dev-gen-clip")
        .arg(path)
        .args(spec.split(' '))
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "--dev-gen-clip {spec}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// A `w` × `h` PNG at `path`, `rgba` inside `rect` (x, y, w, h) and
/// opaque black elsewhere.
fn write_rect_png(path: &Path, [w, h]: [u32; 2], rect: [u32; 4], rgba: [u8; 4]) {
    let file = fs::File::create(path).unwrap();
    let mut e = png::Encoder::new(std::io::BufWriter::new(file), w, h);
    e.set_color(png::ColorType::Rgba);
    e.set_depth(png::BitDepth::Eight);
    let [rx, ry, rw, rh] = rect;
    let texels: Vec<u8> = (0..h)
        .flat_map(|y| (0..w).map(move |x| (x, y)))
        .flat_map(|(x, y)| {
            if (rx..rx + rw).contains(&x) && (ry..ry + rh).contains(&y) {
                rgba
            } else {
                [0, 0, 0, 255]
            }
        })
        .collect();
    e.write_header().unwrap().write_image_data(&texels).unwrap();
}

/// A play skin whose only element is the chart's BGA filling the canvas,
/// each picture stretched to it whole (stretch 0): a 4:3 video of 320 × 240
/// at a 320 × 180 capture is kept across and scaled 0.75 down.
fn install_video_skin(fx: &Fixture) {
    let skin = fx.base.join("skin");
    fs::create_dir_all(&skin).unwrap();
    fs::write(
        skin.join("s.json"),
        r#"{"type": 0, "w": 1920, "h": 1080,
            "bga": {"id": "g"},
            "destination": [{"id": "g", "stretch": 0,
                "dst": [{"x": 0, "y": 0, "w": 1920, "h": 1080}]}]}"#,
    )
    .unwrap();
    fs::create_dir_all(fx.data()).unwrap();
    fs::write(
        fx.data().join("player.toml"),
        format!(
            "version = 2\n[skins.play]\nroot = '{}'\nentry = 's.json'\n",
            skin.display()
        ),
    )
    .unwrap();
}

/// The captures of a video scenario: 320 × 180 (small, so each PNG encodes quickly), the BGA filling them.
const VIDEO_SIZE: [usize; 2] = [320, 180];

/// The RGB pixels of the PNG at `path`, `VIDEO_SIZE`.
fn rgb(path: &Path) -> Vec<[u8; 3]> {
    let mut reader = png::Decoder::new(BufReader::new(fs::File::open(path).unwrap()))
        .read_info()
        .unwrap();
    let mut rgba = vec![0; reader.output_buffer_size().unwrap()];
    let info = reader.next_frame(&mut rgba).unwrap();
    assert_eq!(
        [info.width as usize, info.height as usize],
        VIDEO_SIZE,
        "{}",
        path.display()
    );
    rgba.as_chunks::<4>()
        .0
        .iter()
        .map(|&[r, g, b, _]| [r, g, b])
        .collect()
}

/// The index a 320 × 240 coded clip's frame shows in a capture's pixels
/// `px`, its blocks kept across and scaled 0.75 down: bit `b` in the green of
/// block `b`'s centre (16 b + 8, 6), for `bits` bits; `None` when a block
/// is neither dark nor bright, or when the clip's pattern under its row,
/// never black, is black at (160, 60): no frame of the clip there (the
/// black placeholder's blocks would read as frame 0's).
fn coded_index(px: &[[u8; 3]], bits: usize) -> Option<u32> {
    if px[60 * VIDEO_SIZE[0] + 160].iter().all(|&c| c <= 24) {
        return None;
    }
    let mut index = 0;
    for b in 0..bits {
        let [_, g, _] = px[6 * VIDEO_SIZE[0] + 16 * b + 8];
        match g {
            0..64 => {}
            192.. => index |= 1 << b,
            _ => return None,
        }
    }
    Some(index)
}

/// Whether every pixel of `px` is black within 8 of 0.
fn all_black(px: &[[u8; 3]]) -> bool {
    px.iter().all(|p| p.iter().all(|&c| c <= 8))
}

/// The newest frame of a clip at `rate` frames a second whose stamp,
/// counted from its first, is at or before `media` µs: `None` before the
/// first. Frame `i`'s stamp is `i / rate` s to the nearest µs, as the
/// worker rescales its container's ticks.
fn due_frame(media: i64, rate: i64) -> Option<u32> {
    if media < 0 {
        return None;
    }
    let stamp = |i: i64| (i * 1_000_000 + rate / 2) / rate;
    let mut i = media * rate / 1_000_000;
    while stamp(i + 1) <= media {
        i += 1;
    }
    while stamp(i) > media {
        i -= 1;
    }
    Some(u32::try_from(i).unwrap())
}

/// Whether `got` is the frame `due`.
fn is_due(got: u32, due: u32) -> bool {
    got == due
}

/// The frame of a 10 fps coded clip started at `start` µs of chart time
/// that the capture `name` in `dir` shows, `px` its pixels: checked to be
/// exactly the frame the base's movie hook took on that capture's own frame,
/// the one stamped at the media time due less the lag its sidecar names,
/// and never one past the frame due at the capture's chart time. How late
/// the frame taken is belongs to the decoder's and the render thread's pace
/// on a loaded machine, which the design lets fall behind (a late frame,
/// the newest the ring holds: design.md "Rendering and Skins", BGA); which
/// frame is due on chart time is the movie hook's unit tests'
/// (`movie_frame/tests/chart.rs`). Fails when the hook took no frame of the
/// clip on that frame or the capture is before the start.
fn taken_frame(dir: &Path, name: &str, px: &[[u8; 3]], start: i64) -> u32 {
    let t = chart_us(dir, name);
    let side = fs::read_to_string(dir.join(format!("{name}.json"))).unwrap();
    let Some((_, lag)) = side_chart_lag(&side)[0].filter(|&(seen, _)| seen == t) else {
        panic!("{name} at {t}: no frame of the clip taken: {side}");
    };
    let media = t - start;
    let due = due_frame(media, 10).unwrap_or_else(|| panic!("{name} at {t}: before {start}"));
    let held = due_frame(media - lag, 10);
    assert!(
        lag >= 0 && held.is_some_and(|h| h <= due),
        "{name} at {t}: frame {held:?} taken, due {due}"
    );
    let got = coded_index(px, 7);
    assert_eq!(got, held, "{name} at {t}: the frame taken, due {due}");
    got.unwrap()
}

/// Checks that `frames`, the frames successive captures of a chart video
/// showed ([`taken_frame`]), never go back and advance: the video plays.
fn check_advances(what: &str, frames: &[u32]) {
    assert!(
        frames.windows(2).all(|w| w[0] <= w[1]),
        "{what}: {frames:?} go back"
    );
    assert!(
        frames.first() < frames.last(),
        "{what}: {frames:?} never advance"
    );
}

/// The capture `name`'s chart time, from its JSON beside it.
fn chart_us(dir: &Path, name: &str) -> i64 {
    side_num(
        &fs::read_to_string(dir.join(format!("{name}.json"))).unwrap(),
        "chart_us",
    )
}

/// The transition probe's marks `tag` in `stdout`: each one's time on
/// the game's clock and value.
fn probe_marks(stdout: &str, tag: &str) -> Vec<(i64, i64)> {
    lines(stdout, "dev: probe ")
        .iter()
        .filter_map(|l| {
            let mut w = l.split(' ').skip(2);
            let (t, g, v) = (w.next()?, w.next()?, w.next()?);
            (g == tag).then(|| (t.parse().unwrap(), v.parse().unwrap()))
        })
        .collect()
}

/// The id of the media worker the game process `parent` launched, waiting
/// up to `limit` for it: a child process of it named `tapestry-media.exe`.
fn worker_of(parent: u32, limit: std::time::Duration) -> u32 {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
        TH32CS_SNAPPROCESS,
    };
    let begun = std::time::Instant::now();
    loop {
        // SAFETY: a snapshot of the system's processes, closed below.
        let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) }.unwrap();
        let mut entry = PROCESSENTRY32W {
            dwSize: u32::try_from(std::mem::size_of::<PROCESSENTRY32W>()).unwrap(),
            ..Default::default()
        };
        let mut found = None;
        // SAFETY: the snapshot and an entry of its size.
        let mut more = unsafe { Process32FirstW(snapshot, &raw mut entry) }.is_ok();
        while more {
            let name = String::from_utf16_lossy(&entry.szExeFile);
            if entry.th32ParentProcessID == parent
                && name.trim_end_matches('\0') == "tapestry-media.exe"
            {
                found = Some(entry.th32ProcessID);
            }
            // SAFETY: as above.
            more = unsafe { Process32NextW(snapshot, &raw mut entry) }.is_ok();
        }
        // SAFETY: the snapshot, unused after this.
        let _ = unsafe { CloseHandle(snapshot) };
        if let Some(pid) = found {
            return pid;
        }
        assert!(begun.elapsed() < limit, "no media worker of {parent}");
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

/// Ends process `pid`, as a crash does: nobody asked it to. Returns the
/// QPC time just before the call that ends it, once its exit is confirmed
/// through the handle kept while it ended (termination is asynchronous).
fn crash(pid: u32) -> i64 {
    use windows::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0};
    use windows::Win32::System::Performance::QueryPerformanceCounter;
    use windows::Win32::System::Threading::{
        OpenProcess, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE, TerminateProcess, WaitForSingleObject,
    };
    // SAFETY: a process id; the handle is closed below.
    let process =
        unsafe { OpenProcess(PROCESS_TERMINATE | PROCESS_SYNCHRONIZE, false, pid) }.unwrap();
    let mut at = 0;
    // SAFETY: writes the local it is given.
    unsafe { QueryPerformanceCounter(&raw mut at) }.unwrap();
    // SAFETY: the process just opened to terminate.
    unsafe { TerminateProcess(process, 1) }.unwrap();
    // SAFETY: the process opened to wait on.
    let ended = unsafe { WaitForSingleObject(process, 10_000) };
    // SAFETY: the handle, unused after this.
    let _ = unsafe { CloseHandle(process) };
    assert_eq!(ended, WAIT_OBJECT_0, "{pid} ended");
    at
}

/// The game's probe clock time (µs) of `qpc`, a QPC time read in this
/// process: the game's `dev: probe origin <origin> <hz>` line in `stdout`
/// gives the clock's own conversion (`input::time::qpc_to_us`), QPC
/// being one counter across the machine's processes.
fn game_time_of(stdout: &str, qpc: i64) -> i64 {
    let line = lines(stdout, "dev: probe origin ")
        .first()
        .copied()
        .unwrap_or_else(|| panic!("no probe origin: {stdout}"));
    let v: Vec<i64> = line
        .split(' ')
        .skip(3)
        .map(|w| w.parse().unwrap())
        .collect();
    let [origin, frequency] = v[..] else {
        panic!("{line}");
    };
    let us = (i128::from(qpc) - i128::from(origin)) * 1_000_000;
    i64::try_from(us.div_euclid(i128::from(frequency))).unwrap()
}

/// Waits up to `limit` for the capture `name` in `dir` to be written whole
/// (its JSON, written after its PNG, ending its line) by the game process
/// `game`, failing at once when the game has ended first; when it is, the
/// time it was seen.
fn written(dir: &Path, name: &str, limit: std::time::Duration, game: u32) -> std::time::Instant {
    use windows::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0};
    use windows::Win32::System::Threading::{
        OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject,
    };
    // SAFETY: a handle to the game's process, closed below; a game already
    // gone fails here.
    let process = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, false, game) }
        .unwrap_or_else(|e| panic!("{name} not written: the game is gone ({e})"));
    let begun = std::time::Instant::now();
    let seen = loop {
        if fs::read_to_string(dir.join(format!("{name}.json"))).is_ok_and(|s| s.ends_with('\n')) {
            break Ok(std::time::Instant::now());
        }
        // SAFETY: the handle opened above, polled without waiting.
        if unsafe { WaitForSingleObject(process, 0) } == WAIT_OBJECT_0 {
            break Err("the game ended first");
        }
        if begun.elapsed() >= limit {
            break Err("past the limit");
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    };
    // SAFETY: the handle opened above, closed once.
    unsafe { CloseHandle(process) }.unwrap();
    seen.unwrap_or_else(|why| panic!("{name} not written: {why}"))
}

impl Fixture {
    /// `command` run to its end within `limit` as [`run_drained`] runs it,
    /// `during` given its process id while it runs; a failure of `during`
    /// ends the run and fails the test with what it printed.
    ///
    /// [`run_drained`]: Self::run_drained
    fn run_during(
        &self,
        command: &mut Command,
        limit: std::time::Duration,
        during: impl FnOnce(u32),
    ) -> (Output, String, String) {
        use std::io::Read as _;
        let mut child = command
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let drain = |mut r: Box<dyn std::io::Read + Send>| {
            let (tx, rx) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                let mut bytes = Vec::new();
                let _ = r.read_to_end(&mut bytes);
                let _ = tx.send(bytes);
            });
            rx
        };
        let out = drain(Box::new(child.stdout.take().unwrap()));
        let err = drain(Box::new(child.stderr.take().unwrap()));
        let begun = std::time::Instant::now();
        let ran = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| during(child.id())));
        let status = loop {
            if ran.is_err() {
                break None;
            }
            if let Some(status) = child.try_wait().unwrap() {
                break Some(status);
            }
            if begun.elapsed() >= limit {
                break None;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        };
        if status.is_none() {
            // Its worker, in a job the game closes with it, ends with it.
            let _ = child.kill();
            let _ = child.wait();
        }
        let read = |rx: std::sync::mpsc::Receiver<Vec<u8>>| {
            let bytes = rx
                .recv_timeout(std::time::Duration::from_secs(10))
                .unwrap_or_default();
            String::from_utf8_lossy(&bytes).into_owned()
        };
        let (stdout, stderr) = (read(out), read(err));
        if let Err(e) = ran {
            eprintln!("{stdout}\n{stderr}");
            std::panic::resume_unwind(e);
        }
        let Some(status) = status else {
            panic!("the run did not end within {limit:?}\n{stdout}\n{stderr}");
        };
        let output = Output {
            status,
            stdout: stdout.clone().into_bytes(),
            stderr: stderr.clone().into_bytes(),
        };
        (output, stdout, stderr)
    }
}

/// How long the session takes at most to see a crashed worker, from the
/// call that ended it: it looks at least every 100 ms (its tick), and the
/// allowance covers a loaded machine's scheduling of the session.
const CRASH_SEEN: i64 = 100_000 + 1_000_000;

/// A chart with a coded base video and a layer picture, `v/v.bms`: the
/// 10 s clip `clip.avi` (MJPEG, 320 × 240, 10 fps, frame `i` showing `i`) on the
/// base from 0 s, a layer picture over it, black but for a green block at
/// (200, 150) 100 × 80, from 0 s, and notes at 2.0 to 3.5 s and 6.0 to
/// 7.5 s (120 BPM) with an invisible key-6 note.
fn write_video_chart(library: &Path) -> bms_model::Chart {
    let dir = library.join("v");
    fs::create_dir_all(&dir).unwrap();
    write_wav(&dir.join("key.wav"));
    gen_clip(&dir.join("clip.avi"), "mjpeg avi 320x240 10 100 1");
    write_rect_png(
        &dir.join("layer.png"),
        [320, 240],
        [200, 150, 100, 80],
        [0, 200, 0, 255],
    );
    let text = "#PLAYER 1\n#TITLE video\n#BPM 120\n#WAV01 key.wav\n\
                #BMP01 clip.avi\n#BMP02 layer.png\n\
                #00138:01\n#00004:01\n#00007:02\n#00111:01010101\n#00311:01010101\n";
    fs::write(dir.join("v.bms"), text).unwrap();
    bms_parser::load_bms(text.as_bytes(), &dir, &Default::default())
        .unwrap()
        .chart
}

/// The scenario of a chart played twice in one run, at the video captures'
/// size, written to `output`: the first play (the steps `first`, `select`
/// and `play`, then the result left) launches the media worker, which the
/// session keeps for the run, so the second, captured at each of `ats`
/// (chart ms, `c<ms>.png`) and by the capture steps `more`, waits for no
/// launch. A launch slowed past the preparation deadline on a loaded
/// machine would otherwise play the captured chart without its videos, as
/// designed.
fn warmed_scenario(
    output: &str,
    first: &[&str],
    ats: &[i64],
    more: &[&str],
    select: &str,
    play: &str,
) -> String {
    let captures: Vec<String> = ats
        .iter()
        .map(|at| format!("capture = {{ at = {at}, file = \"c{at}.png\" }}"))
        .collect();
    let once = [select, play, "result = \"back\""];
    let mut steps: Vec<&str> = first.to_vec();
    steps.extend(once);
    steps.extend(captures.iter().map(String::as_str));
    steps.extend(more);
    steps.extend(once);
    steps.push("quit = {}");
    scenario(&steps).replacen(
        "output = \"out\"\n",
        &format!("output = \"{output}\"\nsize = [320, 180]\n"),
        1,
    )
}

/// A practice round's chart video lands at the round's lead-in start
/// (design.md "Rendering and Skins", BGA), through the practice page's
/// preparation and READY, the media worker and the renderer: a 20 s coded
/// clip (2 fps) started on the base at 2 s, in a round from 8 s with a
/// 2 s lead-in (its boundary at 6 s), shows nothing during READY, and
/// from the boundary on each capture shows the frame due at its chart time
/// counted from the start at 2 s (frame 8, 4 s of media, at the boundary),
/// never one counted from the boundary or from the clip's start.
#[test]
fn round_seeks_video_to_lead_in_media_time() {
    let fx = Fixture::new();
    let _keep = KeepOnFailure::of(&fx, "round_seeks_video_to_lead_in_media_time");
    let dir = fx.library().join("t");
    fs::create_dir_all(&dir).unwrap();
    write_wav(&dir.join("key.wav"));
    gen_clip(&dir.join("clip.avi"), "mjpeg avi 320x240 2 40 1");
    let text = "#PLAYER 1\n#TITLE landing\n#BPM 120\n#WAV01 key.wav\n#BMP01 clip.avi\n\
                #00138:01\n#00104:01\n#00411:01\n#00511:01\n";
    fs::write(dir.join("t.bms"), text).unwrap();
    let chart = bms_parser::load_bms(text.as_bytes(), &dir, &Default::default())
        .unwrap()
        .chart;
    install_video_skin(&fx);
    write_log(
        &fx.base.join("logs").join("t.tprl"),
        &hits(&chart, |_| true),
        1,
    );
    // READY opens 200 ms before the boundary: 100 ms into it is 100 ms
    // before the boundary.
    let ats = [6_000, 6_300, 7_000, 7_700];
    let mut steps = vec![
        "select = { path = \"library/t/t.bms\" }".to_owned(),
        "play = { input = \"auto\", until = \"end\" }".to_owned(),
        "result = \"back\"".to_owned(),
        "capture = { ready_at = 100, file = \"r.png\" }".to_owned(),
    ];
    steps.extend(
        ats.iter()
            .map(|at| format!("capture = {{ at = {at}, file = \"c{at}.png\" }}")),
    );
    steps.push(
        "practice = { path = \"library/t/t.bms\", from = 5, to = 5, speed = 100, \
         lead_in_ms = 2000, gauge = 20, repeat = true, input = \"logs/t.tprl\", rounds = 1 }"
            .to_owned(),
    );
    steps.push("quit = {}".to_owned());
    let steps: Vec<&str> = steps.iter().map(String::as_str).collect();
    let text = scenario(&steps).replacen(
        "output = \"out\"\n",
        "output = \"out\"\nsize = [320, 180]\n",
        1,
    );
    let (out, stdout, stderr) = fx.run_drained(&mut fx.command(&text), RUN_LIMIT);
    fs::write(fx.base.join("run.out.txt"), format!("{stdout}\n{stderr}")).unwrap();
    assert_eq!(out.status.code(), Some(0), "{stdout}\n{stderr}");
    let out_dir = fx.base.join("out");
    let b = 6_000_000;
    let t = chart_us(&out_dir, "r");
    assert!(t < b, "the READY capture at {t}");
    assert!(
        all_black(&rgb(&out_dir.join("r.png"))),
        "nothing before the boundary"
    );
    for at in ats {
        let name = format!("c{at}");
        let t = chart_us(&out_dir, &name);
        assert!(t >= b, "{name} at {t}");
        let due = due_frame(t - 2_000_000, 2).unwrap();
        let got = coded_index(&rgb(&out_dir.join(format!("{name}.png"))), 8);
        assert!(
            got.is_some_and(|g| is_due(g, due)),
            "{name} at {t}: {got:?}, due {due}"
        );
    }
}

/// A chart's coded base video plays on chart time through the media worker
/// (design.md "Rendering and Skins", BGA), on the chart's second play: each
/// capture shows the frame the movie hook took on its frame, never one past
/// the frame due at its chart time ([`taken_frame`]), the frames advancing,
/// the green block of the layer picture over it. The first play's launch
/// waits at the game's launch gate (dev-tools), shut until that play has
/// begun, so its videos are lost at its preparation deadline and its panel
/// draws black; the launch then completes and the session keeps the worker
/// for the second play.
/// The worker is then crashed after a capture read back so (design.md
/// "Threat Model" T02): the session sees it, from the call that ended it,
/// within its tick and an allowance, before the render side draws it, and
/// sees no other loss in that play; the first frame that draws the panel
/// lost reads back black over the whole panel, the layer picture too, as
/// does every capture after it, and the frames before it still show the
/// video. Play goes on to its end and its record is saved.
// Covers: T02
#[test]
fn a_chart_video_plays_and_a_crash_blacks_its_panel() {
    // The capture after which the worker is crashed.
    const KILL_AFTER: i64 = 12 * 237;
    let fx = Fixture::new();
    let _keep = KeepOnFailure::of(&fx, "a_chart_video_plays_and_a_crash_blacks_its_panel");
    let chart = write_video_chart(&fx.library());
    install_video_skin(&fx);
    write_log(
        &fx.base.join("logs").join("v.tprl"),
        &hits(&chart, |_| true),
        1,
    );
    // Every 237 ms, out of step with the clip's 100 ms frames, to 7.8 s, on
    // the chart's second play; the first launches the worker.
    let ats: Vec<i64> = (1..=33).map(|k| k * 237).collect();
    let text = warmed_scenario(
        "out",
        &["capture = { at = 0, file = \"warm.png\" }"],
        &ats,
        &["capture = { chart_lost = true, file = \"lost.png\" }"],
        "select = { path = \"library/v/v.bms\" }",
        "play = { input = \"logs/v.tprl\", until = \"end\" }",
    );
    let dir = fx.base.join("out");
    let mut killed = None;
    // The game's launch gate, shut until the first play has begun: a file
    // of this run's own, so nothing another process waits on is held.
    let gate = fx.base.join("launch.gate");
    fs::write(&gate, b"").unwrap();
    // Once the first play is captured, the preparation gate holds the
    // second play's deadline while the first launch is still under way.
    let hold = fx.base.join("launch.hold");
    let (out, stdout, stderr) = fx.run_during(
        fx.command(&text)
            .env("TAPESTRY_LOOP_PROBE", "1")
            .env("TAPESTRY_DEV_LAUNCH_GATE", &gate)
            .env("TAPESTRY_DEV_PREPARATION_GATE", &hold),
        RUN_LIMIT,
        |game| {
            written(&dir, "warm", RUN_LIMIT, game);
            fs::write(&hold, b"").unwrap();
            fs::remove_file(&gate).unwrap();
            // The video plays up to the crash: each capture to it shows the
            // frame taken, advancing.
            let frames: Vec<u32> = ats
                .iter()
                .take_while(|&&at| at <= KILL_AFTER)
                .map(|at| {
                    let name = format!("c{at}");
                    written(&dir, &name, RUN_LIMIT, game);
                    taken_frame(&dir, &name, &rgb(&dir.join(format!("{name}.png"))), 0)
                })
                .collect();
            check_advances("before the crash", &frames);
            let worker = worker_of(game, std::time::Duration::from_secs(10));
            killed = Some(crash(worker));
        },
    );
    fs::write(fx.base.join("run.out.txt"), format!("{stdout}\n{stderr}")).unwrap();
    assert_eq!(out.status.code(), Some(0), "{stdout}\n{stderr}");
    let crashed = game_time_of(&stdout, killed.unwrap());
    // The first play drew its panel lost from its start: the launch it
    // waited for came after its preparation deadline.
    let [(warm_chose, _), (chose, _)] = probe_marks(&stdout, "cur:chose")[..] else {
        panic!("two choices: {stdout}");
    };
    assert!(
        all_black(&rgb(&dir.join("warm.png"))),
        "the first play's panel, lost at its preparation deadline"
    );
    assert!(
        probe_marks(&stdout, "movies:chart_lost")
            .iter()
            .any(|m| (warm_chose..chose).contains(&m.0)),
        "the first play drew its panel lost: {stdout}"
    );
    // The marks of the second play, from its choice.
    let second = |tag: &str| -> Vec<(i64, i64)> {
        probe_marks(&stdout, tag)
            .into_iter()
            .filter(|m| m.0 >= chose)
            .collect()
    };
    // The session saw the chart video lost as its worker ended (`Ended`,
    // a chart video's), after the crash and within the bound, and no
    // other loss in that play; the render side then drew the panel lost.
    let ended = 8 + 256;
    let session = second("media:lost");
    assert_eq!(
        session.iter().map(|m| m.1).collect::<Vec<_>>(),
        [ended],
        "{stdout}"
    );
    let seen = session[0].0;
    assert!(
        (0..=CRASH_SEEN).contains(&(seen - crashed)),
        "seen at {seen}, crashed at {crashed}"
    );
    let [(drawn_at, lost_chart_us)] = second("movies:chart_lost")[..] else {
        panic!("one panel loss drawn: {stdout}");
    };
    assert!(seen <= drawn_at, "{session:?} {drawn_at}");
    // The first frame that drew the panel lost, captured.
    let lost_px = rgb(&dir.join("lost.png"));
    let lost_t = chart_us(&dir, "lost");
    assert!(
        lost_t >= lost_chart_us && all_black(&lost_px),
        "the frame at {lost_t}: black from {lost_chart_us}"
    );
    let mut frames = Vec::new();
    for at in &ats {
        let name = format!("c{at}");
        let px = rgb(&dir.join(format!("{name}.png")));
        let t = chart_us(&dir, &name);
        if t >= lost_chart_us {
            assert!(all_black(&px), "{name} at {t}: black from {lost_chart_us}");
            continue;
        }
        frames.push(taken_frame(&dir, &name, &px, 0));
        let [r, g, b] = px[142 * VIDEO_SIZE[0] + 250];
        assert!(
            g > 128 && r < 64 && b < 64,
            "{name}: the layer's green over the video"
        );
    }
    check_advances("before the loss", &frames);
    assert!(
        ats.iter()
            .any(|at| chart_us(&dir, &format!("c{at}")) >= lost_chart_us),
        "a capture after the loss"
    );
    let (records, _) = fx.played_records();
    let [_, record] = &records[..] else {
        panic!("two played records: {records:?}");
    };
    let rec = replay::decode(&fs::read(record).unwrap(), &DecodeLimits::default()).unwrap();
    assert_eq!(rec.status.end, EndStatus::PlayedToEnd);
}

/// The `[load_stages]` of the measure file beside `record`, in their order.
fn record_load_stages(record: &Path) -> Vec<(String, i64)> {
    let text = fs::read_to_string(record.with_extension("measure.toml")).unwrap();
    let section = text
        .split("[load_stages]\n")
        .nth(1)
        .unwrap_or_else(|| panic!("no load stages: {text}"));
    section
        .lines()
        .take_while(|l| !l.is_empty() && !l.starts_with('['))
        .map(|l| {
            let (k, v) = l.split_once(" = ").unwrap();
            (k.to_owned(), v.parse().unwrap())
        })
        .collect()
}

/// A 20 s coded clip (2 fps) started on the base at 1 s plays on chart
/// time through the media worker (design.md "Rendering and Skins", BGA):
/// every capture inside the clip shows exactly the frame the movie hook
/// took on that frame, a frame of the clip (never blank), never one whose
/// stamp, from the clip's first, is past its chart time less 1 s, and
/// never one older than an earlier capture's; the placeholder shows before
/// the start, and after the clip's end only once its last frame was taken
/// and has ended (its stamp plus its duration), a late frame of the clip
/// showing until then. How late the frame taken is belongs to the ring and the
/// render rate: a capture's read-back stalls the render thread, and after
/// a stall longer than the ring's lead the look takes the newest frame the
/// ring holds, late, as design.md allows; which frame is due on chart time
/// is the movie hook's unit tests'. Captures every 40 ms through the first
/// frame's interval (frame 0, told from the black placeholder) and the
/// last's (shown until its end, not its stamp) check those frames when a
/// presented frame lands there, which on WARP none has to (design.md
/// "Testing Strategy", scenario launch). Every frame shown carries its
/// exact stamp, none past the last frame's, and none is shown before it is
/// due. The chart is played twice: the first play's load stamps the
/// worker's launch, the second's, the one captured, its video's probe and
/// no launch, each in order before READY.
#[test]
fn chart_video_frames_follow_chart_time_in_a_scenario() {
    let fx = Fixture::new();
    let _keep = KeepOnFailure::of(&fx, "chart_video_frames_follow_chart_time_in_a_scenario");
    let dir = fx.library().join("t");
    fs::create_dir_all(&dir).unwrap();
    write_wav(&dir.join("key.wav"));
    gen_clip(&dir.join("clip.avi"), "mjpeg avi 320x240 2 40 1");
    // A last note at 40 s keeps the play going far past the last capture:
    // a render thread stalled near the clip's end (WARP on a loaded runner
    // has gone 17 s without a present) still finds a frame for each.
    let text = "#PLAYER 1\n#TITLE timing\n#BPM 120\n#WAV01 key.wav\n#BMP01 clip.avi\n\
                #00138:01\n#00004:0001\n#00111:01010101\n#01011:01010101\n#02011:01\n";
    fs::write(dir.join("t.bms"), text).unwrap();
    let chart = bms_parser::load_bms(text.as_bytes(), &dir, &Default::default())
        .unwrap()
        .chart;
    install_video_skin(&fx);
    write_log(
        &fx.base.join("logs").join("t.tprl"),
        &hits(&chart, |_| true),
        1,
    );
    // Every 237 ms, out of step with the clip's 500 ms frames, to 21.6 s
    // (the clip's last frame ends at 21 s), and every 40 ms through the
    // first frame's interval (1.0 to 1.5 s) and the last's (20.5 to 21 s).
    let mut ats: Vec<i64> = (1..=91).map(|k| k * 237).collect();
    ats.extend((0..12).map(|k| 1_020 + 40 * k));
    ats.extend((0..12).map(|k| 20_520 + 40 * k));
    ats.sort_unstable();
    ats.dedup();
    let (out, stdout, stderr) = fx.run_drained(
        &mut fx.command(&warmed_scenario(
            "out",
            &[],
            &ats,
            &[],
            "select = { path = \"library/t/t.bms\" }",
            "play = { input = \"logs/t.tprl\", until = \"end\" }",
        )),
        RUN_LIMIT,
    );
    fs::write(fx.base.join("run.out.txt"), format!("{stdout}\n{stderr}")).unwrap();
    assert_eq!(out.status.code(), Some(0), "{stdout}\n{stderr}");
    let out_dir = fx.base.join("out");
    let (mut shown, mut placeholder, mut newest) = (0, 0, 0);
    for at in &ats {
        let name = format!("c{at}");
        let px = rgb(&out_dir.join(format!("{name}.png")));
        let t = chart_us(&out_dir, &name);
        // The start at 1 s; the clip's 40 frames end at 20 s of media.
        let media = t - 1_000_000;
        // The frame the base's slot took on this frame, if it took one: its
        // stamp is the media time due less the lag seen on it.
        let side = fs::read_to_string(out_dir.join(format!("{name}.json"))).unwrap();
        let taken = side_chart_lag(&side)[0].filter(|&(seen, _)| seen == t);
        let Some((_, lag)) = taken.filter(|_| media >= 0) else {
            // Nothing before the start; past the clip's end only once its
            // last frame was taken and has ended.
            assert!(
                taken.is_none() && !(0..20_000_000).contains(&media),
                "{name} at {t}: a frame of the clip: {side}"
            );
            assert!(all_black(&px), "{name} at {t}: the placeholder");
            placeholder += 1;
            continue;
        };
        let due = due_frame(media, 2).unwrap().min(39);
        let held = due_frame(media - lag, 2);
        assert!(
            lag >= 0 && held.is_some_and(|h| h <= due),
            "{name} at {t}: frame {held:?} taken, due {due}"
        );
        let got = coded_index(&px, 8);
        assert_eq!(got, held, "{name} at {t}: the frame taken, due {due}");
        let got = got.unwrap();
        assert!(got >= newest, "{name} at {t}: {got} after {newest}");
        newest = got;
        shown += 1;
    }
    assert!(shown > 0 && placeholder > 0, "{shown} {placeholder}");
    let (records, _) = fx.played_records();
    let [warm, record] = &records[..] else {
        panic!("two played records: {records:?}");
    };
    // Every frame the second play showed carried its exact stamp, a multiple
    // of the clip's 500 ms period, none past the last frame's, and none was
    // shown before it was due: a stamp off the clip's time fails here
    // whatever the captures' phase.
    let measure: toml::Table = fs::read_to_string(record.with_extension("measure.toml"))
        .unwrap()
        .parse()
        .unwrap();
    let lag = &measure["chart_lag"];
    assert_eq!(lag["over"].as_integer(), Some(0), "{lag:?}");
    let samples: Vec<[i64; 4]> = lag["samples"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| {
            let s = s.as_array().unwrap();
            std::array::from_fn(|i| s[i].as_integer().unwrap())
        })
        .collect();
    assert!(samples.iter().all(|s| s[3] <= s[2]), "{samples:?}");
    let stamps: Vec<i64> = samples.iter().map(|s| s[3]).collect();
    assert!(
        !stamps.is_empty()
            && stamps
                .iter()
                .all(|s| s % 500_000 == 0 && (0..=19_500_000).contains(s)),
        "{stamps:?}"
    );
    let in_order = |stages: &[(String, i64)], order: &[&str]| {
        let at = |k: &str| {
            stages
                .iter()
                .find(|(n, _)| n == k)
                .unwrap_or_else(|| panic!("no {k}: {stages:?}"))
                .1
        };
        for pair in order.windows(2) {
            assert!(at(pair[0]) <= at(pair[1]), "{pair:?}: {stages:?}");
        }
        assert!(at(order[0]) >= 0, "{stages:?}");
    };
    // The first play's load stamps the worker's launch. Its end is there
    // when the launch ended by READY; a launch past the preparation
    // deadline ends after it, unstamped, and that play took no frame of
    // its video.
    let stages = record_load_stages(warm);
    if stages.iter().any(|(n, _)| n == "media_launch_end") {
        in_order(
            &stages,
            &["media_launch_start", "media_launch_end", "ready"],
        );
    } else {
        in_order(&stages, &["media_launch_start", "ready"]);
        let measure: toml::Table = fs::read_to_string(warm.with_extension("measure.toml"))
            .unwrap()
            .parse()
            .unwrap();
        assert_eq!(
            measure["movies"]["takes"][2].as_integer(),
            Some(0),
            "a launch unstamped by READY, yet its video played: {measure:?}"
        );
    }
    // The second's stamps its video's probe, and no launch: the worker was
    // kept.
    let stages = record_load_stages(record);
    in_order(
        &stages,
        &["video_probes_start", "video_probes_end", "ready"],
    );
    assert!(
        !stages.iter().any(|(n, _)| n.starts_with("media_launch")),
        "{stages:?}"
    );
}

/// The chroma column a chroma-step frame's Cb steps at (`--dev-gen-clip`'s
/// `paint=chroma-step` at 320 × 180): Cb 96 left of it and 160 from it.
const STEP_COLUMN: u32 = 80;

/// The chroma row a chroma-step frame's Cr steps at: Cr 96 above it and
/// 160 from it.
const STEP_ROW: u32 = 40;

/// The sample of plane `plane` (0 the luma, 1 Cb, 2 Cr) at `x`, `y` of the
/// H.264 chroma-step pictures, painted as `paint=chroma-step` paints.
fn chroma_step_sample(plane: usize, x: u32, y: u32) -> u8 {
    match plane {
        0 => 128,
        1 if x < STEP_COLUMN => 96,
        2 if y < STEP_ROW => 96,
        _ => 160,
    }
}

/// The schedule of the H.264 chroma-step fixture, at 2 frames a second:
/// four frames left-sited, then at each change an IDR with a new sequence
/// whose VUI declares the next location type (ITU-T H.264 E.2.1: 0 left, 2
/// top-left, 1 centre, 5 bottom) and four frames so.
const STEP_CHANGES: [(chroma::Vui, ChromaLocation, u64); 4] = [
    (chroma::Vui::Sited(0), ChromaLocation::Left, 4),
    (chroma::Vui::Sited(2), ChromaLocation::TopLeft, 4),
    (chroma::Vui::Sited(1), ChromaLocation::Centre, 4),
    (chroma::Vui::Sited(5), ChromaLocation::Bottom, 4),
];

/// Where the steps of a chroma-step frame sited at `location` rise when it
/// is drawn 1:1, in luma pixels from the frame's left and top edges: the
/// Cb column step's along a row, and the Cr row step's along a column.
///
/// The shader reads the chroma at luma `uv` at `cuv = (uv · dims(Y) / 2 −
/// shift) / dims(U)`, `shift` a quarter chroma sample against the centred
/// one: −¼ in x for the left-sited locations, −¼ in y for the top ones and
/// +¼ for the bottom ones (design.md "Rendering and Skins", video frames).
/// At a 1:1 draw, pixel `x`'s `uv · dims(Y)` is `x + ½`, so it reads the
/// plane at sample position `p = x / 2 − ¼ − shift` (sample `j` at `p =
/// j`), and bilinear sampling ramps a step between samples `J − 1` and `J`
/// linearly over `p` in `[J − 1, J]`: over `x` from `2J − 1.5 + 2 shift` to
/// `2J + 0.5 + 2 shift`. A ramp sampled at whole pixels has its rise centre
/// ([`chroma::rise_centre`]) at the ramp's centre, `2J − 0.5 + 2 shift`:
/// centred samples at `2J − 0.5`, left or top ones half a pixel before it
/// and bottom ones half a pixel after it.
fn step_rises(location: ChromaLocation) -> [f64; 2] {
    let (x, y) = match location {
        ChromaLocation::Left => (-0.25, 0.0),
        ChromaLocation::Centre => (0.0, 0.0),
        ChromaLocation::TopLeft => (-0.25, -0.25),
        ChromaLocation::Top => (0.0, -0.25),
        ChromaLocation::BottomLeft => (-0.25, 0.25),
        ChromaLocation::Bottom => (0.0, 0.25),
    };
    [
        2.0 * f64::from(STEP_COLUMN) - 0.5 + 2.0 * x,
        2.0 * f64::from(STEP_ROW) - 0.5 + 2.0 * y,
    ]
}

/// How far a measured rise centre may lie from [`step_rises`]: well under
/// the half pixel between two locations.
const RISE_TOLERANCE: f64 = 0.15;

/// The rise centres a capture `px` of a chroma-step frame drawn 1:1 shows:
/// the Cb step's along rows 30 and 150 in the blue channel, which the Cb
/// alone moves over flat luma, from column 150 to 169, and the Cr step's
/// along columns 40 and 280 in the red, which the Cr alone moves, from row
/// 70 to 89; each with the line it was read on, its axis (0 for x, 1 for
/// y) and its whole rise in levels.
fn measured_rises(px: &[[u8; 3]]) -> Vec<(String, usize, f64, f64)> {
    let w = VIDEO_SIZE[0];
    let mut out = Vec::new();
    for y in [30, 150] {
        let line: Vec<u8> = (150..170).map(|x| px[y * w + x][2]).collect();
        let rise = f64::from(line[19]) - f64::from(line[0]);
        let centre = 150.0 + chroma::rise_centre(&line);
        out.push((format!("row {y}"), 0, centre, rise));
    }
    for x in [40, 280] {
        let line: Vec<u8> = (70..90).map(|y| px[y * w + x][0]).collect();
        let rise = f64::from(line[19]) - f64::from(line[0]);
        let centre = 70.0 + chroma::rise_centre(&line);
        out.push((format!("column {x}"), 1, centre, rise));
    }
    out
}

/// Each chart-video frame's chroma is drawn at its chroma location through
/// the real media worker, the game's per-frame latch and the renderer
/// (design.md "Rendering and Skins", video frames): two charts, played
/// after a first play of the first launches the worker, show 320 × 180
/// clips drawn 1:1 into 320 × 180 captures, every frame luma 128 with a
/// step in Cb between chroma columns 79 and 80 and one in Cr between chroma
/// rows 39 and 40. The first chart shows an MPEG-1 clip from 2 s and an
/// MPEG-2 clip from 8 s, the second a full-range MJPEG clip from 2 s and,
/// from 8 s, an H.264 stream whose sequence changes location mid-stream
/// (left, top-left, centre, bottom, four 500 ms frames each). Each
/// capture's location is the one its frame was authored with, never what
/// the game latched: the codec's specification for the generated clips,
/// which report none (centre for MPEG-1, ISO/IEC 11172-2, and JPEG, ITU-T
/// T.871; left for MPEG-2, ITU-T H.262 6.1.1.8), and for the H.264 stream
/// the schedule's location of the frame due at the capture's chart time.
/// Each step's rise centre, read in the blue channel for Cb and the red for
/// Cr, lies within 0.15 pixel of where the shader's sampling puts that
/// location's step ([`step_rises`]), half a pixel from a neighbouring
/// location's.
// Covers: T02
#[test]
fn chart_video_chroma_is_drawn_at_each_frame_s_location() {
    let fx = Fixture::new();
    let _keep = KeepOnFailure::of(&fx, "chart_video_chroma_is_drawn_at_each_frame_s_location");
    // Chart `a`: m1.mpg on the base at 2 s, m2.mpg at 8 s; chart `b`:
    // mj.avi at 2 s, h.avi at 8 s; each with four notes from 16 s.
    for (name, first, second) in [("a", "m1.mpg", "m2.mpg"), ("b", "mj.avi", "h.avi")] {
        let dir = fx.library().join(name);
        fs::create_dir_all(&dir).unwrap();
        write_wav(&dir.join("key.wav"));
        let text = format!(
            "#PLAYER 1\n#TITLE chroma {name}\n#BPM 120\n#WAV01 key.wav\n\
             #BMP01 {first}\n#BMP02 {second}\n\
             #00138:01\n#00104:01\n#00404:02\n#00811:01010101\n"
        );
        fs::write(dir.join(format!("{name}.bms")), text).unwrap();
    }
    let a = fx.library().join("a");
    gen_clip(
        &a.join("m1.mpg"),
        "mpeg1video mpeg 320x180 24 192 1 paint=chroma-step",
    );
    gen_clip(
        &a.join("m2.mpg"),
        "mpeg2video mpeg 320x180 24 192 1 paint=chroma-step",
    );
    let b = fx.library().join("b");
    gen_clip(
        &b.join("mj.avi"),
        "mjpeg avi 320x180 10 80 1 paint=chroma-step",
    );
    // Coded 320 × 192 in I_PCM macroblocks, cropped to 320 × 180.
    let parts: Vec<(chroma::Vui, u64)> = STEP_CHANGES.iter().map(|&(v, _, n)| (v, n)).collect();
    let units = chroma::h264_sited((320, 192), (320, 180), &parts, &|_, p, x, y| {
        chroma_step_sample(p, x, y)
    });
    fs::write(b.join("h.avi"), chroma::avi((320, 180), 2, b"H264", &units)).unwrap();
    let schedule: Vec<ChromaLocation> = STEP_CHANGES
        .iter()
        .flat_map(|&(_, c, n)| std::iter::repeat_n(c, usize::try_from(n).unwrap()))
        .collect();
    install_video_skin(&fx);
    // Chart `a`: inside each clip's span. Chart `b`: the MJPEG clip's span,
    // then twice inside each of the H.264 stream's 500 ms frames.
    let a_ats: Vec<i64> = (0..14).map(|k| 2_500 + 1_000 * k).collect();
    let mut b_ats: Vec<i64> = (0..6).map(|k| 2_500 + 1_000 * k).collect();
    b_ats.extend((0..16).flat_map(|k| [8_100 + 500 * k, 8_300 + 500 * k]));
    let captures = |prefix: &str, ats: &[i64]| -> Vec<String> {
        ats.iter()
            .map(|at| format!("capture = {{ at = {at}, file = \"{prefix}{at}.png\" }}"))
            .collect()
    };
    let (a_caps, b_caps) = (captures("a", &a_ats), captures("b", &b_ats));
    let play = "play = { input = { miss = \"all\" }, until = \"end\" }";
    let select_a = "select = { path = \"library/a/a.bms\" }";
    let select_b = "select = { path = \"library/b/b.bms\" }";
    // The first play of `a` launches the worker, which the session keeps
    // for the run; the second play of `a` and the play of `b` are captured.
    let mut steps = vec![select_a, play, "result = \"back\""];
    steps.extend(a_caps.iter().map(String::as_str));
    steps.extend([select_a, play, "result = \"back\""]);
    steps.extend(b_caps.iter().map(String::as_str));
    steps.extend([select_b, play, "result = \"back\"", "quit = {}"]);
    let text = scenario(&steps).replacen(
        "output = \"out\"\n",
        "output = \"out\"\nsize = [320, 180]\n",
        1,
    );
    let (out, stdout, stderr) = fx.run_drained(&mut fx.command(&text), RUN_LIMIT);
    fs::write(fx.base.join("run.out.txt"), format!("{stdout}\n{stderr}")).unwrap();
    assert_eq!(out.status.code(), Some(0), "{stdout}\n{stderr}");
    let out_dir = fx.base.join("out");
    // Each capture's clip and its frame's authored location, by its chart
    // time; none outside the clips' spans.
    let expected = |chart: &str, t: i64| -> Option<(&'static str, ChromaLocation)> {
        match (chart, t) {
            (_, ..2_000_000 | 16_000_000..) => None,
            ("a", ..8_000_000) => Some(("MPEG-1", ChromaLocation::Centre)),
            ("a", _) => Some(("MPEG-2", ChromaLocation::Left)),
            (_, ..8_000_000) => Some(("MJPEG", ChromaLocation::Centre)),
            _ => {
                let due = due_frame(t - 8_000_000, 2).unwrap();
                Some(("H.264", schedule[usize::try_from(due).unwrap()]))
            }
        }
    };
    let mut checked: Vec<String> = Vec::new();
    for (chart, ats) in [("a", &a_ats), ("b", &b_ats)] {
        for at in ats {
            let name = format!("{chart}{at}");
            let t = chart_us(&out_dir, &name);
            let Some((clip, location)) = expected(chart, t) else {
                continue;
            };
            let px = rgb(&out_dir.join(format!("{name}.png")));
            let want = step_rises(location);
            for (line, axis, centre, rise) in measured_rises(&px) {
                println!(
                    "{name} at {t}: {clip} {location:?}, {line}: a rise of {rise} centred at \
                     {centre:.3}, expected {}",
                    want[axis]
                );
                assert!(
                    rise >= 48.0,
                    "{name} at {t}: {clip}'s step along {line} rises {rise} levels"
                );
                assert!(
                    (centre - want[axis]).abs() <= RISE_TOLERANCE,
                    "{name} at {t}: {clip} {location:?}, the step along {line} centred at \
                     {centre}, not {}",
                    want[axis]
                );
            }
            checked.push(format!("{clip} {location:?}"));
        }
    }
    for (clip, least) in [
        ("MPEG-1 Centre", 3),
        ("MPEG-2 Left", 3),
        ("MJPEG Centre", 3),
        ("H.264 Left", 2),
        ("H.264 TopLeft", 2),
        ("H.264 Centre", 2),
        ("H.264 Bottom", 2),
    ] {
        let n = checked.iter().filter(|c| *c == clip).count();
        assert!(n >= least, "{clip}: {n} captures checked: {checked:?}");
    }
}

/// The render thread's app region allocates nothing in any frame of a play
/// whose movie hook runs all four movie slots (design.md "Scope of No
/// Allocation"): a chart video on the base, started again inside its clip,
/// another on the layer, the base's video in the poor window of every
/// missed note, and two skin movies, each through the media worker, which a
/// first play of the chart has launched. The second play's measure counts
/// frames taken into each of the four slots and the restart, and its
/// capture in the poor window draws the base's video alone, the frame the
/// base's slot held. It prints how late each chart slot's picture was, the largest
/// over the play and on each capture, and keeps its folder when it fails.
/// Its positive control: the BGA's draw made to allocate (dev-tools) is
/// counted.
#[test]
fn render_app_zero_with_video_bga() {
    let fx = Fixture::new();
    let _keep = KeepOnFailure::of(&fx, "render_app_zero_with_video_bga");
    let dir = fx.library().join("w");
    fs::create_dir_all(&dir).unwrap();
    write_wav(&dir.join("key.wav"));
    // Distinct clips: the base's 320 × 240, whose coded row a capture reads
    // as its index, and the layer's 160 × 120, drawn twice as large, whose
    // blocks a capture reads as another number.
    gen_clip(&dir.join("a.mpg"), "mpeg1video mpeg 320x240 30 300 15");
    gen_clip(&dir.join("b.mpg"), "mpeg1video mpeg 160x120 30 300 15");
    // Base a.mpg at 0 s and again at 3 s, layer b.mpg at 0 s, the poor
    // window naming a.mpg; four notes from 2 s, every one missed.
    let text = "#PLAYER 1\n#TITLE all\n#BPM 120\n#WAV01 key.wav\n\
                #BMP01 a.mpg\n#BMP02 b.mpg\n\
                #00138:01\n#00004:01\n#00104:0001\n#00007:02\n#00006:01\n#00111:01010101\n";
    fs::write(dir.join("w.bms"), text).unwrap();
    let skin = fx.base.join("skin");
    fs::create_dir_all(&skin).unwrap();
    for name in ["c.mpg", "d.mpg"] {
        gen_clip(&skin.join(name), "mpeg1video mpeg 160x120 30 300 15");
    }
    fs::write(
        skin.join("s.json"),
        r#"{"type": 0, "w": 1920, "h": 1080,
            "source": [{"id": "c", "path": "c.mpg"}, {"id": "d", "path": "d.mpg"}],
            "image": [{"id": "mc", "src": "c"}, {"id": "md", "src": "d"}],
            "bga": {"id": "g"},
            "destination": [
                {"id": "g", "stretch": 0, "dst": [{"x": 0, "y": 0, "w": 1920, "h": 1080}]},
                {"id": "mc", "dst": [{"x": 0, "y": 0, "w": 320, "h": 240}]},
                {"id": "md", "dst": [{"x": 1600, "y": 0, "w": 320, "h": 240}]}]}"#,
    )
    .unwrap();
    fs::create_dir_all(fx.data()).unwrap();
    fs::write(
        fx.data().join("player.toml"),
        format!(
            "version = 2\n[skins.play]\nroot = '{}'\nentry = 's.json'\n",
            skin.display()
        ),
    )
    .unwrap();
    // The second play of the chart is the one measured and captured.
    let plays = |output: &str| {
        warmed_scenario(
            output,
            &[],
            &[1_000, 2_400],
            &[],
            "select = { path = \"library/w/w.bms\" }",
            "play = { input = { miss = \"all\" }, until = \"end\" }",
        )
    };
    let measured = |fx: &Fixture| -> toml::Table {
        let (records, _) = fx.played_records();
        let last = records.last().expect("a played record");
        fs::read_to_string(last.with_extension("measure.toml"))
            .unwrap()
            .parse()
            .unwrap()
    };
    let (out, stdout, stderr) = fx.run_drained(&mut fx.command(&plays("all")), RUN_LIMIT);
    fs::write(fx.base.join("all.out.txt"), format!("{stdout}\n{stderr}")).unwrap();
    assert_eq!(out.status.code(), Some(0), "{stdout}\n{stderr}");
    let mut m = measured(&fx);
    let lag = m
        .remove("chart_lag")
        .expect("the chart slots' lag measured");
    let largest = &lag["largest"];
    assert!(int(&m, "render_cpu_us", "count").unwrap() > 0, "{m:?}");
    assert_eq!(int(&m, "allocations", "render_app"), Some(0), "{m:?}");
    let takes: Vec<i64> = m["movies"]["takes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t.as_integer().unwrap())
        .collect();
    assert_eq!(takes.len(), 4, "{m:?}");
    assert!(takes.iter().all(|&t| t > 0), "each slot taken: {m:?}");
    assert!(int(&m, "movies", "restarts").unwrap() >= 1, "{m:?}");
    assert!(
        int(&m, "movies", "restarted_takes").unwrap() >= 1,
        "frames of the restarted run taken: {m:?}"
    );
    // Before any miss the BGA draws the base's and the layer's videos
    // (chart slots 2 and 3) beside the skin's two (slots 0 and 1); in the
    // poor window, the base's video alone in the poor picture's place.
    let all = fx.base.join("all");
    let movie_slots = |name: &str| {
        let mut slots: Vec<i64> = fs::read_to_string(all.join(format!("{name}.jsonl")))
            .unwrap()
            .lines()
            .filter(|l| l.contains("\"filter\":\"Movie {"))
            .map(|l| side_num(l, "layer"))
            .collect();
        slots.sort_unstable();
        slots
    };
    assert_eq!(movie_slots("c1000"), [0, 1, 2, 3]);
    assert_eq!(movie_slots("c2400"), [0, 1, 2]);
    // How late each chart slot's picture was: the largest over the play,
    // and on each captured frame, the base's (slot 2) bound to it by its
    // chart time.
    let lag_at = |name: &str| {
        let side = fs::read_to_string(all.join(format!("{name}.json"))).unwrap();
        let lags = side_chart_lag(&side);
        let t = side_num(&side, "chart_us");
        assert_eq!(lags.len(), 2, "{name}: {side}");
        assert_eq!(
            lags[0].map(|(at, _)| at),
            Some(t),
            "{name}: the base's lag seen on the captured frame: {side}"
        );
        lags
    };
    let lags = [("c1000", lag_at("c1000")), ("c2400", lag_at("c2400"))];
    println!("chart lag: largest {largest}, at the captures {lags:?}");
    // The poor window's pixels are the base's clip's: the frame its slot
    // held on that frame, whose stamp is the chart time less the slot's lag
    // (the base started at 0 s). How late that frame was is the ring's and
    // the render rate's, not this check's: a frame due by chart time is
    // the timing scenario's.
    let t = chart_us(&all, "c2400");
    let (_, base_lag) = lags[1].1[0].expect("the base's lag on c2400");
    let held = u32::try_from(((t - base_lag) * 30 + 500_000) / 1_000_000).ok();
    let got = coded_index(&rgb(&all.join("c2400.png")), 8);
    assert_eq!(
        got, held,
        "c2400 at {t}: the base's clip; lag at the captures {lags:?}, largest {largest}"
    );
    let (out, stdout, stderr) = fx.run_drained(
        fx.command(&plays("control"))
            .env("TAPESTRY_DEV_BGA_ALLOCATE", "1"),
        RUN_LIMIT,
    );
    fs::write(
        fx.base.join("control.out.txt"),
        format!("{stdout}\n{stderr}"),
    )
    .unwrap();
    assert_eq!(out.status.code(), Some(0), "{stdout}\n{stderr}");
    let mut m = measured(&fx);
    m.remove("chart_lag");
    assert!(
        int(&m, "allocations", "render_app").unwrap() > 0,
        "the positive control is counted: {m:?}"
    );
}

/// A `#RANDOM` chart whose value 1 sounds `key.wav` alone and whose value 2
/// sounds `other.wav` too. A scenario's seeds 1, 2 and 3 draw 2, 1 and 2.
const RANDOM_SOUNDS: &str = "#PLAYER 1\n#TITLE random\n#BPM 120\n#WAV01 key.wav\n#WAV02 other.wav\n\
                             #00138:01\n#00111:01010101\n#RANDOM 2\n#IF 1\n#00113:00010001\n#ENDIF\n\
                             #IF 2\n#00113:00020002\n#ENDIF\n#ENDRANDOM\n";

/// The `#RANDOM` results `text` draws with `seed`.
fn random_results(text: &str, seed: u64) -> Vec<u32> {
    bms_parser::load_bms(
        text.as_bytes(),
        Path::new("."),
        &bms_parser::LoadOptions {
            seed,
            ..Default::default()
        },
    )
    .unwrap()
    .chart
    .identity
    .random_results
}

/// Each retry of a `#RANDOM` chart from its result draws its branches with
/// a seed of its own (design.md "Seeds per Attempt"): the first retry's
/// draw needs only a sound the bank decoded, so its bank shares it and
/// decodes nothing; the second's needs one the first retry's bank does not
/// hold, so it takes the loading detour, decodes that file alone and plays.
/// Every record carries its attempt's seed and draw and verifies on its
/// own through `replay::verify`.
#[test]
fn a_random_chart_s_retries_draw_anew_sharing_or_loading_their_sounds() {
    let fx = Fixture::new();
    let _keep = KeepOnFailure::of(&fx, "random_retries");
    write_text_chart(&fx, "r", RANDOM_SOUNDS);
    let dir = fx.library().join("r");
    write_wav_at(&dir.join("other.wav"), 4_000);
    write_log(&fx.base.join("logs").join("none.tprl"), &[], 1);
    let draws: Vec<Vec<u32>> = (1..=3).map(|s| random_results(RANDOM_SOUNDS, s)).collect();
    assert_eq!(draws, [vec![2], vec![1], vec![2]]);
    let (out, stdout, stderr) = fx.run_drained(
        &mut fx.command(&scenario(&[
            "select = { path = \"library/r/r.bms\" }",
            "play = { input = \"logs/none.tprl\", until = \"end\" }",
            "result = \"retry\"",
            "play = { input = \"logs/none.tprl\", until = \"end\" }",
            "result = \"retry\"",
            "play = { input = \"logs/none.tprl\", until = \"end\" }",
            "result = \"back\"",
            "quit = {}",
        ])),
        RUN_LIMIT,
    );
    assert_eq!(out.status.code(), Some(0), "{stdout}\n{stderr}");
    let banks: Vec<&str> = stdout
        .lines()
        .filter(|l| l.starts_with("retry: the draw's"))
        .collect();
    assert_eq!(
        banks,
        [
            "retry: the draw's bank shares 1 files and decoded 0",
            "retry: the draw's sounds load",
            "retry: the draw's bank shares 1 files and decoded 1",
        ],
        "{stdout}"
    );
    let (played, cancelled) = fx.played_records();
    assert_eq!((played.len(), cancelled), (3, 0), "{stdout}");
    let bytes = fs::read(dir.join("r.bms")).unwrap();
    for (n, path) in played.iter().enumerate() {
        let record = replay::decode(&fs::read(path).unwrap(), &DecodeLimits::default()).unwrap();
        let seed = n as u64 + 1;
        assert_eq!(record.chart.random_seed, seed);
        assert_eq!(record.chart.identity.random_results, draws[n]);
        let chart = replay::verify::load_recorded_chart(&record, &bytes, &dir).unwrap();
        assert_eq!(chart.identity.random_results, draws[n]);
        assert!(
            replay::verify::evaluate_record(&record, &chart, None)
                .unwrap()
                .as_played
        );
    }
}

#[path = "support/chroma.rs"]
mod chroma;
#[path = "scenario/faults.rs"]
mod faults;
#[path = "scenario/matrix.rs"]
mod matrix;
