//! Song selection on the game's real threads (dev-tools): `tapestry --auto
//! --dev-headless` with a scripted select screen, a library of charts made
//! here, a recording audio output and WARP offscreen.

#![cfg(feature = "dev-tools")]

mod text_skin;

use std::fs;
use std::io::{BufRead as _, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use game::{DataRoot, DeviceSettings, LibrarySettings, save_settings};

/// The rule a slow load holds by, shared with it.
#[path = "../src/dev/checkpoints.rs"]
mod checkpoints;

/// A 50 ms mono 16-bit square wave of `amplitude` at 44.1 kHz.
fn write_wav(path: &Path, amplitude: i16) {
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

/// A chart `name` in folder `folder` of `library`: 120 BPM, four notes on
/// lane 1 half a second apart from 2 s on, each sounding its folder's own
/// `key.wav`, a square wave of `amplitude`.
fn write_chart(library: &Path, folder: &str, name: &str, title: &str, amplitude: i16) -> PathBuf {
    write_notes(library, folder, name, title, amplitude, 4)
}

/// [`write_chart`] with `notes` notes spread evenly over the measure.
fn write_notes(
    library: &Path,
    folder: &str,
    name: &str,
    title: &str,
    amplitude: i16,
    notes: usize,
) -> PathBuf {
    let dir = library.join(folder);
    fs::create_dir_all(&dir).unwrap();
    write_wav(&dir.join("key.wav"), amplitude);
    let text = format!(
        "#PLAYER 1\n#TITLE {title}\n#ARTIST テスト\n#PLAYLEVEL 3\n#BPM 120\n\
         #WAV01 key.wav\n#00138:01\n#00111:{}\n",
        "01".repeat(notes)
    );
    let path = dir.join(name);
    fs::write(&path, text).unwrap();
    path
}

/// A temporary data root whose `device.toml` scans `library`.
struct Fixture {
    _dir: tempfile::TempDir,
    appdata: PathBuf,
    library: PathBuf,
}

fn fixture() -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let appdata = dir.path().join("appdata");
    let library = dir.path().join("library");
    fs::create_dir_all(&library).unwrap();
    let root = DataRoot::new(appdata.join("tapestry"));
    fs::create_dir_all(root.path()).unwrap();
    let device = DeviceSettings {
        library: LibrarySettings {
            roots: vec![library.display().to_string()],
        },
        ..DeviceSettings::default()
    };
    save_settings(&root.device_settings(), &device).unwrap();
    Fixture {
        _dir: dir,
        appdata,
        library,
    }
}

/// `tapestry --auto --dev-headless --dev-select <steps>` and `extra`, with
/// a render bound that only catches a render thread that never answers:
/// WARP frames on a loaded machine can take tens of seconds, past the
/// production bounds.
fn select(fx: &Fixture, steps: &str, extra: &[&str]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_tapestry"));
    command
        .args(["--auto", "--dev-headless", "--dev-select", steps])
        .args(["--dev-render-timeout", "600"])
        .args(extra)
        .env("LOCALAPPDATA", &fx.appdata);
    command
}

fn run(fx: &Fixture, steps: &str, extra: &[&str]) -> (Output, String) {
    let out = select(fx, steps, extra).output().unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(0), "{stdout}\n{stderr}");
    (out, stdout)
}

/// [`onset_peaks`] without the decision tones: each choice's tone sounds
/// before the `segments` onsets of the plays it leads to (a retry shows no
/// decision screen, so its onsets join its choice's).
fn chart_peaks(stdout: &str, segments: &[usize]) -> Vec<f32> {
    let peaks = onset_peaks(stdout);
    assert_eq!(
        peaks.len(),
        segments.iter().sum::<usize>() + segments.len(),
        "{peaks:?}
{stdout}"
    );
    let mut rest = peaks.as_slice();
    let mut charts = Vec::new();
    for &n in segments {
        let (chart, after) = rest[1..].split_at(n);
        charts.extend_from_slice(chart);
        rest = after;
    }
    charts
}

/// The lines of `stdout` that start with `prefix`.
fn lines<'a>(stdout: &'a str, prefix: &str) -> Vec<&'a str> {
    stdout.lines().filter(|l| l.starts_with(prefix)).collect()
}

/// The peaks the recording output found after each sound's onset.
fn onset_peaks(stdout: &str) -> Vec<f32> {
    let line = lines(stdout, "dev: audio onset peaks:")[0];
    line.trim_start_matches("dev: audio onset peaks:")
        .split_whitespace()
        .map(|p| p.parse().unwrap())
        .collect()
}

/// Selection lists the library, a chosen chart plays by autoplay to its
/// result, and back on the result returns to selection, which lists the
/// library again; the select screen was drawn (its frame dumped), and the
/// window's close ends the run with 0.
#[test]
fn choosing_a_chart_plays_it_and_returns() {
    let fx = fixture();
    write_chart(&fx.library, "a", "a.bms", "譜面A", 8_000);
    let frames = fx.appdata.join("frames");
    let frames_arg = frames.display().to_string();
    let (_, stdout) = run(
        &fx,
        "pick=a.bms,enter,drawn,back,wait=a.bms,drawn,close",
        &["--dev-frames", &frames_arg],
    );
    let at = |line: &str| {
        stdout
            .lines()
            .position(|l| l.starts_with(line))
            .unwrap_or_else(|| {
                panic!(
                    "no {line}:
{stdout}"
                )
            })
    };
    let back = stdout
        .lines()
        .collect::<Vec<_>>()
        .iter()
        .rposition(|l| *l == "select: 1 charts listed")
        .unwrap();
    assert!(at("select: chose a.bms") < at("play started"), "{stdout}");
    assert!(
        at("play started") < at("play 1: Completed; perfect 4 "),
        "{stdout}"
    );
    assert!(at("play 1: ") < back, "{stdout}");
    assert!(frames.join("select.png").is_file());
    assert!(frames.join("end.png").is_file());
    // Autoplay saves nothing.
    assert!(!fx.appdata.join("tapestry").join("records").exists());
}

/// On the real threads: back from the all-chart list a script opens on, into
/// a folder, a chart of its song folders chosen and played, back on its row,
/// then out to the folder's row.
#[test]
fn a_folder_is_entered_a_chart_chosen_and_the_cursor_kept() {
    let fx = fixture();
    write_chart(&fx.library, "shard0/song", "z.bms", "譜面Z", 8_000);
    write_chart(&fx.library, "shard1/song", "a.bms", "譜面A", 8_000);
    write_chart(&fx.library, "shard1/song2", "b.bms", "譜面B", 8_000);
    let (_, stdout) = run(
        &fx,
        "wait=b.bms,up,row=all,folder=shard1,row=a.bms,pick=b.bms,enter,drawn,back,row=b.bms,up,\
         row=shard1,all,row=z.bms,up,row=all,close",
        &[],
    );
    assert!(
        stdout
            .lines()
            .any(|l| l.starts_with("select: chose b.bms ")),
        "{stdout}"
    );
    assert!(
        stdout.lines().any(|l| l.starts_with("play 1: Completed")),
        "{stdout}"
    );
}

/// On the real threads, a result switches presets with the arrow keys
/// (scripted): the play under the default beatoraja-style shows as played,
/// then lr2-style and tapestry as what-ifs, wrapping past the last, and
/// lr2-style again from its cached summary; back returns to selection.
#[test]
fn result_switches_presets_on_the_real_threads() {
    let fx = fixture();
    write_chart(&fx.library, "a", "a.bms", "譜面A", 8_000);
    let (_, stdout) = run(
        &fx,
        "pick=a.bms,enter,next,next,prev,back,wait=a.bms,close",
        &[],
    );
    let viewing = lines(&stdout, "result: viewing ");
    let expected = [
        "result: viewing beatoraja-style (as played)",
        "result: viewing lr2-style (what-if, ",
        "result: viewing tapestry (what-if, ",
        "result: viewing lr2-style (what-if, ",
    ];
    assert_eq!(viewing.len(), expected.len(), "{stdout}");
    for (line, start) in viewing.iter().zip(expected) {
        assert!(line.starts_with(start), "{line}: {stdout}");
    }
    let evaluated = lines(&stdout, "result: evaluated ");
    assert_eq!(evaluated.len(), 2, "{stdout}");
    assert!(evaluated[0].starts_with("result: evaluated lr2-style in "));
    assert!(evaluated[1].starts_with("result: evaluated tapestry in "));
    assert_eq!(lines(&stdout, "play started").len(), 1, "{stdout}");
    // Back returns to selection. The first entry may list the chart only
    // once the scan has read it, so only the listing after the result
    // counts.
    let all: Vec<&str> = stdout.lines().collect();
    let last_view = all.iter().rposition(|l| l.starts_with("result: viewing "));
    let back = all.iter().rposition(|l| *l == "select: 1 charts listed");
    assert!(
        matches!((last_view, back), (Some(v), Some(b)) if v < b),
        "{stdout}"
    );
}

/// Two charts on the same threads: the second plays its own sound, never
/// the first's, though both name it `#WAV01`, and its own input, four
/// times longer than the first's, every note of it on time; each chart's
/// load time is printed; and every READY state, a retry's too, starts only after the
/// scan's pause was acknowledged (or no scan ran).
#[test]
fn a_second_chart_plays_only_its_own_sounds() {
    let fx = fixture();
    write_chart(&fx.library, "a", "a.bms", "譜面A", 24_000);
    write_notes(&fx.library, "b", "b.bms", "譜面B", 1_000, 16);
    let (_, stdout) = run(
        &fx,
        "pick=a.bms,enter,retry,back,pick=b.bms,enter,back,close",
        &[],
    );
    assert_eq!(lines(&stdout, "play started").len(), 3, "{stdout}");
    assert_eq!(
        lines(&stdout, "load: the chart is ready ").len(),
        2,
        "{stdout}"
    );
    let plays = lines(&stdout, "play 1: ");
    assert!(plays[0].starts_with("play 1: Completed; perfect 4 great 0 good 0 bad 0 poor 0"));
    assert!(
        plays[1].starts_with("play 1: Completed; perfect 16 great 0 good 0 bad 0 poor 0"),
        "{stdout}"
    );
    // Two plays of chart a, four notes each, one of b's sixteen, after
    // the tone of each chart's choice.
    let peaks = chart_peaks(&stdout, &[8, 16]);
    assert_eq!(peaks.len(), 24, "{stdout}");
    let (a, b) = peaks.split_at(8);
    assert!(a.iter().all(|&p| p > 0.2), "{peaks:?}");
    // Each at its own measured gain: b's quiet sound, at the +6 dB cap,
    // stays far below a's.
    assert!(b.iter().all(|&p| p < 0.1), "{peaks:?}");
    // Each READY state follows a pause line since the one before.
    let mut paused = false;
    for line in stdout.lines() {
        if line.starts_with("library: the scan paused before READY")
            || line.starts_with("library: no scan before READY")
        {
            paused = true;
        } else if line == "play started" {
            assert!(paused, "a READY state without a pause:\n{stdout}");
            paused = false;
        }
    }
}

/// The gain in dB a `loudness: <name> measured in` line gives, as a factor.
fn measured_gain(line: &str) -> f64 {
    let db: f64 = line
        .split("; gain ")
        .nth(1)
        .and_then(|r| r.split(" dB").next())
        .unwrap()
        .parse()
        .unwrap();
    10_f64.powf(db / 20.0)
}

/// A chart whose loudness the library misses is measured during its load,
/// before its first READY state: its first play and its retry sound at the
/// measured gain, not the 0.5 headroom. Its next load finds the
/// measurement stored at that READY state and measures nothing. Judgment is
/// the same at either gain.
#[test]
fn the_first_play_has_the_measured_gain() {
    let fx = fixture();
    // The same square wave, b's four times louder.
    write_chart(&fx.library, "a", "a.bms", "譜面A", 4_000);
    write_chart(&fx.library, "b", "b.bms", "譜面B", 16_000);
    let (_, stdout) = run(
        &fx,
        "pick=a.bms,enter,retry,back,pick=b.bms,enter,back,pick=a.bms,enter,back,close",
        &[],
    );
    assert_eq!(lines(&stdout, "play started").len(), 4, "{stdout}");
    // Each measured once, during its first load, before its READY state.
    for name in ["a.bms", "b.bms"] {
        let line = format!("loudness: measuring {name}");
        assert_eq!(lines(&stdout, &line).len(), 1, "{stdout}");
        let at = stdout.find(&line).unwrap();
        let next = stdout[at..].find("play started").map(|p| at + p);
        let load = stdout[at..]
            .find("load: the chart is ready ")
            .map(|p| at + p);
        assert!(load < next && load.is_some(), "{stdout}");
    }
    let gain = |name: &str| {
        let measured = lines(&stdout, &format!("loudness: {name} measured in "));
        assert_eq!(measured.len(), 1, "{stdout}");
        measured_gain(measured[0])
    };
    let (a_gain, b_gain) = (gain("a.bms"), gain("b.bms"));
    assert!(a_gain > 1.0 && a_gain <= 1.996, "{a_gain}");
    assert!(a_gain / b_gain > 2.0, "{a_gain} {b_gain}");
    // a's second load: the stored measurement.
    let before = lines(&stdout, "loudness: a.bms: gain ");
    assert_eq!(before.len(), 1, "{stdout}");
    assert!(before[0].ends_with("measured before"), "{stdout}");
    // Judgment is unchanged.
    let plays: Vec<_> = stdout
        .lines()
        .filter(|l| l.starts_with("play ") && l.contains(": Completed; "))
        .collect();
    assert_eq!(plays.len(), 4, "{stdout}");
    for play in plays {
        assert!(
            play.contains("Completed; perfect 4 great 0 good 0 bad 0 poor 0"),
            "{stdout}"
        );
    }
    // Four onsets a play. Every play of a peaks alike, its first too; the
    // wave's peak, resampling ripple included, scales with its amplitude
    // times its gain, so a's over b's is (1/4)(a's gain over b's), within
    // the printed precision: at the headroom on its first play, a would
    // have peaked a's gain over 0.5 lower. Each choice's tone first.
    let peaks = chart_peaks(&stdout, &[8, 4, 4]);
    assert_eq!(peaks.len(), 16, "{stdout}");
    let (a, rest) = peaks.split_at(8);
    let (b, again) = rest.split_at(4);
    assert!(a.iter().chain(again).all(|&p| p == a[0]), "{peaks:?}");
    assert!(b.iter().all(|&p| p == b[0]), "{peaks:?}");
    let ratio = f64::from(a[0]) / f64::from(b[0]);
    let expected = a_gain / b_gain / 4.0;
    assert!(
        (ratio / expected - 1.0).abs() < 0.02,
        "{peaks:?} {a_gain} {b_gain}"
    );
    // Below the clipper's knee.
    assert!(a[0] < 0.8 && b[0] < 0.8, "{peaks:?}");
}

/// Closing the window while a chart's loudness is measured cancels the
/// measurement and the load: nothing more is prepared (the chart is never
/// ready, no READY state starts), nothing is stored, and the run ends at
/// once with 0. The next run measures the chart again.
#[test]
fn closing_during_the_measurement_leaves_the_load() {
    let fx = fixture();
    write_chart(&fx.library, "a", "a.bms", "譜面A", 4_000);
    let (_, stdout) = run(&fx, "pick=a.bms,close-measuring,enter", &[]);
    assert_eq!(
        lines(&stdout, "loudness: measuring a.bms").len(),
        1,
        "{stdout}"
    );
    assert_eq!(
        lines(&stdout, "loudness: a.bms: the measurement was cancelled").len(),
        1,
        "{stdout}"
    );
    assert_eq!(lines(&stdout, "load: cancelled").len(), 1, "{stdout}");
    assert!(
        lines(&stdout, "load: the chart is ready").is_empty(),
        "{stdout}"
    );
    assert!(lines(&stdout, "play started").is_empty(), "{stdout}");
    let (_, again) = run(&fx, "pick=a.bms,enter,back,close", &[]);
    assert_eq!(
        lines(&again, "loudness: measuring a.bms").len(),
        1,
        "{again}"
    );
    assert_eq!(lines(&again, "play started").len(), 1, "{again}");
}

/// Where `line` first starts a line of `stdout`, from line `from` on.
fn find_from(stdout: &str, from: usize, line: &str) -> Option<usize> {
    stdout
        .lines()
        .enumerate()
        .skip(from)
        .find(|(_, l)| l.starts_with(line))
        .map(|(i, _)| i)
}

/// The frames a `dev: <screen> frames <n>:` line counts, each report.
fn frames_of(stdout: &str, screen: &str) -> Vec<u64> {
    lines(stdout, &format!("dev: {screen} frames "))
        .iter()
        .map(|l| {
            l.trim_start_matches(&format!("dev: {screen} frames "))
                .split(':')
                .next()
                .unwrap()
                .parse()
                .unwrap()
        })
        .collect()
}

/// The pixels of a frame the dump wrote (`dev::png`'s stored deflate
/// blocks, unfiltered RGBA rows): its width, height and RGBA bytes.
fn dumped_rgba(path: &Path) -> (usize, usize, Vec<u8>) {
    let png = fs::read(path).unwrap();
    let be = |b: &[u8]| u32::from_be_bytes(b.try_into().unwrap()) as usize;
    let (mut at, mut size, mut z) = (8, (0, 0), Vec::new());
    while at < png.len() {
        let len = be(&png[at..at + 4]);
        let kind = &png[at + 4..at + 8];
        let data = &png[at + 8..at + 8 + len];
        match kind {
            b"IHDR" => size = (be(&data[..4]), be(&data[4..8])),
            b"IDAT" => z.extend_from_slice(data),
            _ => {}
        }
        at += 12 + len;
    }
    // Past the zlib header: stored blocks of a 5-byte header each.
    let (mut raw, mut i) = (Vec::new(), 2);
    loop {
        let last = z[i] & 1 == 1;
        let n = usize::from(u16::from_le_bytes([z[i + 1], z[i + 2]]));
        raw.extend_from_slice(&z[i + 5..i + 5 + n]);
        i += 5 + n;
        if last {
            break;
        }
    }
    let (w, h) = size;
    let rgba = raw
        .chunks(w * 4 + 1)
        .flat_map(|row| row[1..].to_vec())
        .collect();
    (w, h, rgba)
}

/// Whether a row of `rgba` holds a run of at least `len` red pixels: the
/// play screen's judgment line.
fn has_red_run((w, _, rgba): &(usize, usize, Vec<u8>), len: usize) -> bool {
    rgba.chunks(w * 4).any(|row| {
        let mut run = 0;
        row.chunks(4).any(|p| {
            run = if p[0] > 200 && p[1] < 110 && p[2] < 110 {
                run + 1
            } else {
                0
            };
            run >= len
        })
    })
}

/// `--dev-size` sets the size of headless selection's frames.
#[test]
fn headless_selection_takes_a_size() {
    let fx = fixture();
    write_chart(&fx.library, "a", "a.bms", "譜面A", 8_000);
    let frames = fx.appdata.join("frames");
    let frames_arg = frames.display().to_string();
    run(
        &fx,
        "pick=a.bms,enter,back,close",
        &["--dev-frames", &frames_arg, "--dev-size", "320x180"],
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

/// Choosing a chart shows the decision screen while the load begins, then
/// at its deadline the play screen in its loading state, the lanes and
/// judgment line drawn without notes, the chart's lines saying each stage
/// over it, drawn on (its frame dumped) while a slow load holds, until
/// READY.
#[test]
fn the_play_screen_loads_after_the_decision_screen_through_a_slow_load() {
    let fx = fixture();
    write_chart(&fx.library, "a", "a.bms", "譜面A", 8_000);
    let frames = fx.appdata.join("frames");
    let frames_arg = frames.display().to_string();
    let (_, stdout) = run(
        &fx,
        "pick=a.bms,slow-load=1500,enter,back,wait=a.bms,drawn,close",
        &["--dev-frames", &frames_arg],
    );
    let at = |from: usize, line: &str| {
        find_from(&stdout, from, line).unwrap_or_else(|| panic!("no {line}:\n{stdout}"))
    };
    let chose = at(0, "select: chose a.bms");
    let decision = at(chose, "decision: a.bms chosen");
    let read = at(decision, "load: reading the chart");
    let held = at(read, "dev: the load holds 1500 ms");
    let shown = at(read, "load: the play screen loads a.bms");
    let ready = at(held.max(shown), "load: the chart is ready ");
    at(ready, "play started");
    assert!(lines(&stdout, "load: cancelled").is_empty(), "{stdout}");
    // Frames keep being presented through the hold: its checkpoints show
    // them following one another, by the rule the hold itself waits for
    // (at most 20 s), so a slow machine passes and a screen that drew
    // once and stopped fails.
    let presented: Vec<u64> = lines(&stdout, "dev: presented loading frames: ")
        .iter()
        .map(|l| {
            l.trim_start_matches("dev: presented loading frames: ")
                .parse()
                .unwrap()
        })
        .collect();
    assert!(
        checkpoints::frames_follow(&presented),
        "{presented:?}\n{stdout}"
    );
    assert_eq!(frames_of(&stdout, "loading").len(), 1, "{stdout}");
    // The loading frame is the play screen's: its judgment line spans the
    // lanes, as in play, and the select screen has none.
    let loading = dumped_rgba(&frames.join("loading.png"));
    assert!(has_red_run(&loading, loading.0 / 5), "no judgment line");
    let select = dumped_rgba(&frames.join("select.png"));
    assert!(!has_red_run(&select, select.0 / 5));
}

/// The quit key during a load cancels it and returns to selection: the
/// chart is not readied and no READY state starts; Enter then plays it.
#[test]
fn the_quit_key_during_a_load_returns_to_selection() {
    let fx = fixture();
    write_chart(&fx.library, "a", "a.bms", "譜面A", 8_000);
    let (_, stdout) = run(
        &fx,
        "pick=a.bms,slow-load=2000,quit-loading,enter,pick=a.bms,enter,back,close",
        &[],
    );
    let at = |from: usize, line: &str| {
        find_from(&stdout, from, line).unwrap_or_else(|| panic!("no {line}:\n{stdout}"))
    };
    let shown = at(0, "load: the play screen loads a.bms");
    let cancelled = at(shown, "load: cancelled");
    let back = at(cancelled, "select: 1 charts listed");
    let again = at(back, "select: chose a.bms");
    let ready = at(again, "load: the chart is ready ");
    at(ready, "play started");
    assert_eq!(lines(&stdout, "load: cancelled").len(), 1, "{stdout}");
    assert_eq!(lines(&stdout, "load: the chart is ready ").len(), 1);
    assert_eq!(lines(&stdout, "play started").len(), 1, "{stdout}");
    // Its loading state was drawn.
    assert!(!frames_of(&stdout, "loading").is_empty(), "{stdout}");
}

/// A chart `name` in folder `folder` whose `files` notes each sound a file
/// of its own.
fn write_many_sounds(library: &Path, folder: &str, name: &str, files: usize) {
    let dir = library.join(folder);
    fs::create_dir_all(&dir).unwrap();
    let mut text = "#PLAYER 1\n#TITLE 多い\n#BPM 120\n#00138:01\n".to_owned();
    let mut notes = String::new();
    for i in 1..=files {
        // Distinct contents, so none is stored as another's duplicate.
        let amplitude = i16::try_from(1_000 + i * 50).unwrap();
        write_wav(&dir.join(format!("s{i}.wav")), amplitude);
        text.push_str(&format!("#WAV{i:02} s{i}.wav\n"));
        notes.push_str(&format!("{i:02}"));
    }
    text.push_str(&format!("#00101:{notes}\n#00211:01\n"));
    fs::write(dir.join(name), text).unwrap();
}

/// The quit key during the sound decode stops it at the next file: the
/// load returns to selection without decoding the rest or measuring the
/// loudness, and nothing is kept, so the next choice decodes and measures
/// the chart whole and plays it.
#[test]
fn the_quit_key_stops_the_sound_decode() {
    let fx = fixture();
    write_many_sounds(&fx.library, "m", "m.bms", 64);
    let (_, stdout) = run(
        &fx,
        "pick=m.bms,quit-decoding,enter,pick=m.bms,enter,back,close",
        &[],
    );
    let at = |from: usize, line: &str| {
        find_from(&stdout, from, line).unwrap_or_else(|| panic!("no {line}:\n{stdout}"))
    };
    let first = at(0, "load: the play screen loads m.bms");
    let stopped = at(first, "load: cancelled while loading the sounds");
    let back = at(stopped, "select: 1 charts listed");
    assert!(
        find_from(&stdout, first, "loudness: measuring m.bms").is_some_and(|m| m > back),
        "measured before the cancel:\n{stdout}"
    );
    // The next choice's load may be ready before its decision screen's
    // deadline shows the loading state.
    let again = at(back, "decision: m.bms chosen");
    at(again, "load: the play screen loads m.bms");
    let ready = at(again, "load: the chart is ready ");
    at(ready, "play started");
    assert_eq!(
        stdout.lines().filter(|l| *l == "load: cancelled").count(),
        1
    );
    assert_eq!(lines(&stdout, "loudness: measuring m.bms").len(), 1);
}

/// A chart of one sound whose loudness is stored: the quit key as its only
/// file finishes decoding, after the decode's last check, still cancels
/// the load there. The bank is not installed and the stored measurement
/// not even looked up; selection follows, and the next choice plays.
#[test]
fn a_quit_after_the_last_file_is_decoded_cancels_the_load() {
    let fx = fixture();
    write_chart(&fx.library, "a", "a.bms", "譜面A", 4_000);
    // The first run measures the chart and stores it at its READY state.
    let (_, first) = run(&fx, "pick=a.bms,enter,back,close", &[]);
    assert_eq!(lines(&first, "loudness: a.bms measured in ").len(), 1);
    let (_, stdout) = run(
        &fx,
        "pick=a.bms,quit-decoding,enter,pick=a.bms,enter,back,close",
        &[],
    );
    let at = |from: usize, line: &str| {
        find_from(&stdout, from, line).unwrap_or_else(|| panic!("no {line}:\n{stdout}"))
    };
    let shown = at(0, "load: the play screen loads a.bms");
    let stopped = at(shown, "load: cancelled while loading the sounds");
    let back = at(stopped, "select: 1 charts listed");
    // Nothing of the cancelled load past its sounds.
    for line in ["loudness: a.bms: gain ", "load: the chart is ready "] {
        assert!(
            find_from(&stdout, shown, line).is_some_and(|l| l > back),
            "{line} before the cancel:\n{stdout}"
        );
    }
    let ready = at(back, "load: the chart is ready ");
    at(ready, "play started");
    assert_eq!(lines(&stdout, "play started").len(), 1, "{stdout}");
    assert!(lines(&stdout, "loudness: measuring").is_empty(), "{stdout}");
}

/// How many lines of `stdout` are exactly `line`.
fn count(stdout: &str, line: &str) -> usize {
    stdout.lines().filter(|l| *l == line).count()
}

/// The quit key during a slow loudness measurement stops it at the next
/// block and returns to selection at once, before the measurement could
/// have ended; the chart is then measured in the background and its
/// result kept, so the next choice measures nothing and plays it, and
/// stored at that READY state, so the next run measures nothing either.
#[test]
fn the_quit_key_leaves_the_measurement_to_the_background() {
    let fx = fixture();
    write_chart(&fx.library, "a", "a.bms", "譜面A", 4_000);
    let (_, stdout) = run(
        &fx,
        "slow-measuring=1500,pick=a.bms,quit-measuring,enter,background=idle,\
         pick=a.bms,enter,back,close",
        &[],
    );
    let at = |from: usize, line: &str| {
        find_from(&stdout, from, line).unwrap_or_else(|| panic!("no {line}:\n{stdout}"))
    };
    let measuring = at(0, "loudness: measuring a.bms");
    let stopped = at(measuring, "loudness: a.bms: the measurement was cancelled");
    let left = at(stopped, "loudness: a.bms is left to the background");
    let cancelled = at(left, "load: cancelled");
    let back = at(cancelled, "select: 1 charts listed");
    // Measured after selection was back: the quit did not wait for it.
    let measured = at(back, "loudness: a.bms measured in the background in ");
    let again = at(measured, "select: chose a.bms");
    let before = at(again, "loudness: a.bms: gain ");
    assert!(
        stdout
            .lines()
            .nth(before)
            .unwrap()
            .ends_with("measured before")
    );
    at(before, "play started");
    assert_eq!(count(&stdout, "loudness: measuring a.bms"), 1, "{stdout}");
    assert_eq!(
        count(&stdout, "loudness: measuring a.bms in the background"),
        1
    );
    assert_eq!(lines(&stdout, "loudness: a.bms measured in ").len(), 1);
    assert_eq!(lines(&stdout, "play started").len(), 1, "{stdout}");
    // Stored: the next run measures nothing.
    let (_, next) = run(&fx, "pick=a.bms,enter,back,close", &[]);
    assert!(lines(&next, "loudness: measuring").is_empty(), "{next}");
    assert_eq!(lines(&next, "play started").len(), 1, "{next}");
}

/// Choosing the chart again while its background measurement runs (held
/// at its gate) waits for that measurement, saying it measures the
/// loudness, and does not measure the chart a second time.
#[test]
fn choosing_the_chart_again_waits_for_its_background_measurement() {
    let fx = fixture();
    write_chart(&fx.library, "a", "a.bms", "譜面A", 4_000);
    let (_, stdout) = run(
        &fx,
        "slow-measuring=3000,hold-background,pick=a.bms,quit-measuring,enter,\
         background=running,pick=a.bms,enter,back,close",
        &[],
    );
    let at = |from: usize, line: &str| {
        find_from(&stdout, from, line).unwrap_or_else(|| panic!("no {line}:\n{stdout}"))
    };
    let cancelled = at(0, "load: cancelled");
    let held = at(
        cancelled,
        "dev: the background measurement holds at its gate",
    );
    let again = at(held, "select: chose a.bms");
    let waiting = at(
        again,
        "loudness: waiting for a.bms's measurement in the background",
    );
    let measured = at(waiting, "loudness: a.bms measured in the background in ");
    let before = at(measured, "loudness: a.bms: gain ");
    assert!(
        stdout
            .lines()
            .nth(before)
            .unwrap()
            .ends_with("measured before")
    );
    at(before, "play started");
    // The loading state said so before the sounds.
    let stage = at(again, "load: measuring the loudness");
    assert!(stage < measured, "{stdout}");
    assert_eq!(count(&stdout, "loudness: measuring a.bms"), 1, "{stdout}");
    assert_eq!(
        count(&stdout, "loudness: measuring a.bms in the background"),
        1
    );
    assert_eq!(lines(&stdout, "loudness: a.bms measured in ").len(), 1);
    assert_eq!(lines(&stdout, "play started").len(), 1, "{stdout}");
}

/// Closing the window while the background measures stops it: the run
/// ends without waiting for it, nothing of it is stored, and the next run
/// measures the chart in its load. The measurement is under way, held at
/// its gate, when the close stops it. The end's stop bound only catches a
/// measurement that never stops: a loaded machine starves its
/// background-mode thread past the production 2 s.
#[test]
fn closing_while_measuring_in_the_background_stores_nothing() {
    let fx = fixture();
    write_chart(&fx.library, "a", "a.bms", "譜面A", 4_000);
    let out = select(
        &fx,
        "slow-measuring=5000,hold-background,pick=a.bms,quit-measuring,enter,\
         background=running,close",
        &["--dev-stop-timeout", "600"],
    )
    .output()
    .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(0), "{stdout}\n{stderr}");
    assert_eq!(
        count(&stdout, "loudness: measuring a.bms in the background"),
        1,
        "{stdout}"
    );
    let at = |from: usize, line: &str| {
        find_from(&stdout, from, line).unwrap_or_else(|| panic!("no {line}:\n{stdout}"))
    };
    let measuring = at(0, "loudness: measuring a.bms in the background");
    let held = at(
        measuring,
        "dev: the background measurement holds at its gate",
    );
    at(held, "dev: the background measurement stopped at its gate");
    assert!(
        lines(&stdout, "loudness: a.bms measured in ").is_empty(),
        "{stdout}"
    );
    assert!(!stderr.contains("did not stop"), "{stderr}");
    let (_, next) = run(&fx, "pick=a.bms,enter,back,close", &[]);
    assert_eq!(count(&next, "loudness: measuring a.bms"), 1, "{next}");
    assert_eq!(lines(&next, "play started").len(), 1, "{next}");
}

/// Closing the window during a load cancels it and ends the run at once
/// with 0, before any READY state.
#[test]
fn closing_during_a_load_ends_the_run() {
    let fx = fixture();
    write_chart(&fx.library, "a", "a.bms", "譜面A", 8_000);
    let (_, stdout) = run(&fx, "pick=a.bms,slow-load=2000,close-loading,enter", &[]);
    assert!(
        find_from(&stdout, 0, "load: the play screen loads a.bms").is_some(),
        "{stdout}"
    );
    assert_eq!(lines(&stdout, "load: cancelled").len(), 1, "{stdout}");
    assert!(
        lines(&stdout, "load: the chart is ready").is_empty(),
        "{stdout}"
    );
    assert!(lines(&stdout, "play started").is_empty(), "{stdout}");
}

/// A chart that cannot be loaded returns to selection with its reason
/// shown, and stays selected: Enter chooses it again. The threads keep
/// running: a valid chart plays after it.
#[test]
fn refused_chart_shows_its_reason() {
    let fx = fixture();
    let bad = fx.library.join("bad");
    fs::create_dir_all(&bad).unwrap();
    fs::write(
        bad.join("bad.bms"),
        "#TITLE 壊れた譜面\n#LNTYPE 2\n#00138:01\n#00111:01\n",
    )
    .unwrap();
    write_chart(&fx.library, "good", "good.bms", "譜面", 8_000);
    let (_, stdout) = run(
        &fx,
        "pick=bad.bms,enter,sleep=500,enter,pick=good.bms,enter,back,close",
        &[],
    );
    let refused = lines(&stdout, "select: refused bad.bms: ");
    assert_eq!(refused.len(), 2, "{stdout}");
    assert!(
        refused[0].ends_with("the chart cannot be loaded: line 2: unsupported #LNTYPE 2"),
        "{stdout}"
    );
    // The select screen drew the reason.
    assert!(
        lines(&stdout, "dev: drawn notice: bad.bms: ")
            .iter()
            .any(|l| l.ends_with("unsupported #LNTYPE 2")),
        "{stdout}"
    );
    assert_eq!(lines(&stdout, "select: chose bad.bms").len(), 2, "{stdout}");
    assert_eq!(lines(&stdout, "play started").len(), 1, "{stdout}");
    // Each choice showed the decision screen, which the refusal left
    // without the loading state.
    assert!(
        lines(&stdout, "load: the play screen loads bad.bms").is_empty(),
        "{stdout}"
    );
    let mut from = 0;
    for _ in 0..2 {
        let shown = find_from(&stdout, from, "decision: bad.bms chosen");
        let shown = shown.unwrap_or_else(|| panic!("{stdout}"));
        from = find_from(&stdout, shown, "select: refused bad.bms: ").unwrap();
    }
}

/// After a refusal, selection releases the scan's pause: a chart added
/// once the refusal is shown is listed by the next pass, though no play
/// was completed.
#[test]
fn refused_load_releases_the_scan_pause() {
    let fx = fixture();
    let bad = fx.library.join("bad");
    fs::create_dir_all(&bad).unwrap();
    fs::write(bad.join("bad.bms"), "#LNTYPE 2\n#00138:01\n#00111:01\n").unwrap();
    let mut child = select(
        &fx,
        "pick=bad.bms,enter,wait=added.bms,close",
        &["--dev-rescan-ms", "50"],
    )
    .stdout(Stdio::piped())
    .stderr(Stdio::piped())
    .spawn()
    .unwrap();
    let mut stdout = String::new();
    let mut added = false;
    for line in BufReader::new(child.stdout.take().unwrap()).lines() {
        let line = line.unwrap();
        if line.starts_with("select: refused bad.bms") && !added {
            write_chart(&fx.library, "added", "added.bms", "追加", 8_000);
            added = true;
        }
        stdout.push_str(&line);
        stdout.push('\n');
    }
    let out = child.wait_with_output().unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(added, "{stdout}\n{stderr}");
    assert_eq!(out.status.code(), Some(0), "{stdout}\n{stderr}");
    assert!(lines(&stdout, "play started").is_empty(), "{stdout}");
}

/// Charts a scan lists above the chart under the cursor while the select
/// screen is up keep the cursor on that chart and on its line: the list
/// scrolls down by what was listed, and stays so when that chart is then
/// chosen and refused.
#[test]
fn charts_listed_above_keep_the_cursor_on_its_chart() {
    let fx = fixture();
    let m = fx.library.join("m");
    fs::create_dir_all(&m).unwrap();
    fs::write(
        m.join("m00.bms"),
        "#TITLE M00\n#LNTYPE 2\n#00138:01\n#00111:01\n",
    )
    .unwrap();
    for i in 1..30 {
        write_chart(
            &fx.library,
            "m",
            &format!("m{i:02}.bms"),
            &format!("M{i:02}"),
            8_000,
        );
    }
    let mut child = select(
        &fx,
        "pick=m00.bms,wait=a04.bms,enter,close",
        &["--dev-rescan-ms", "50"],
    )
    .stdout(Stdio::piped())
    .stderr(Stdio::piped())
    .spawn()
    .unwrap();
    let mut stdout = String::new();
    let mut added = false;
    for line in BufReader::new(child.stdout.take().unwrap()).lines() {
        let line = line.unwrap();
        if line == "dev: select cursor: line 1: m00.bms" && !added {
            for i in 0..5 {
                write_chart(
                    &fx.library,
                    "a",
                    &format!("a{i:02}.bms"),
                    &format!("A{i:02}"),
                    8_000,
                );
            }
            added = true;
        }
        stdout.push_str(&line);
        stdout.push('\n');
    }
    let out = child.wait_with_output().unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(added, "{stdout}\n{stderr}");
    assert_eq!(out.status.code(), Some(0), "{stdout}\n{stderr}");
    assert_eq!(
        lines(&stdout, "select: refused m00.bms").len(),
        1,
        "{stdout}"
    );
    // Every page sent, those listing the charts added and the refusal's
    // among them, has the cursor on its chart and line.
    let shown = lines(&stdout, "dev: select cursor: ");
    assert!(
        shown
            .iter()
            .all(|l| *l == "dev: select cursor: line 1: m00.bms"),
        "{stdout}"
    );
}

/// The input thread drops its heartbeat on the select screen: at the first
/// entry, after a refused chart and after a completed play, it wakes only
/// for what it is asked.
#[test]
fn the_input_thread_idles_on_the_select_screen() {
    let fx = fixture();
    let bad = fx.library.join("bad");
    fs::create_dir_all(&bad).unwrap();
    fs::write(bad.join("bad.bms"), "#LNTYPE 2\n#00138:01\n#00111:01\n").unwrap();
    write_chart(&fx.library, "a", "a.bms", "譜面A", 8_000);
    let (_, stdout) = run(
        &fx,
        "wait=a.bms,idle=1000,pick=bad.bms,enter,idle=1000,pick=a.bms,enter,back,idle=1000,close",
        &[],
    );
    let woke: Vec<u64> = lines(&stdout, "dev: the input thread woke ")
        .iter()
        .map(|l| {
            l.trim_start_matches("dev: the input thread woke ")
                .split(' ')
                .next()
                .unwrap()
                .parse()
                .unwrap()
        })
        .collect();
    assert_eq!(woke.len(), 3, "{stdout}");
    // A heartbeat would wake it about a thousand times a second.
    assert!(woke.iter().all(|&n| n < 50), "{woke:?}\n{stdout}");
}

/// A scripted pick of a chart further down than the window's queue holds
/// keys moves there in batches and chooses that very chart.
#[test]
fn a_pick_past_the_key_queue_chooses_its_chart() {
    let fx = fixture();
    for k in 0..70 {
        write_chart(
            &fx.library,
            "many",
            &format!("c{k:02}.bms"),
            &format!("t{k:02}"),
            8_000,
        );
    }
    let (_, stdout) = run(&fx, "pick=c69.bms,enter,back,close", &[]);
    assert_eq!(lines(&stdout, "select: chose ").len(), 1, "{stdout}");
    assert!(
        lines(&stdout, "select: chose c69.bms ").len() == 1,
        "{stdout}"
    );
}

/// F12 on the select screen chooses the next play preset, lr2-style after
/// the default beatoraja-style: `player.toml` holds it at once, while
/// selection still shows, and the chart chosen after it plays under it.
#[test]
fn choosing_a_preset_writes_player_toml() {
    let fx = fixture();
    write_chart(&fx.library, "a", "a.bms", "譜面A", 8_000);
    let player = DataRoot::new(fx.appdata.join("tapestry")).player_settings();
    let mut child = select(
        &fx,
        "next-preset,sleep=2000,pick=a.bms,enter,back,wait=a.bms,close",
        &[],
    )
    .stdout(Stdio::piped())
    .stderr(Stdio::piped())
    .spawn()
    .unwrap();
    let mut stdout = String::new();
    let mut while_idle = None;
    for line in BufReader::new(child.stdout.take().unwrap()).lines() {
        let line = line.unwrap();
        // Read while the sleep step keeps selection idle: neither a play's
        // end nor the run's end could have written it.
        if line == "select: preset lr2-style" {
            while_idle = Some(fs::read_to_string(&player).unwrap_or_default());
        }
        stdout.push_str(&line);
        stdout.push('\n');
    }
    let out = child.wait_with_output().unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(0), "{stdout}\n{stderr}");
    let while_idle = while_idle.unwrap_or_else(|| panic!("no step:\n{stdout}"));
    assert!(lines(&stdout, "play started").len() == 1, "{stdout}");
    assert!(
        while_idle.contains("preset = \"lr2-style\""),
        "{while_idle}\n{stdout}"
    );
    let saved = fs::read_to_string(&player).unwrap();
    assert!(saved.contains("preset = \"lr2-style\""), "{saved}");
    assert_eq!(
        lines(&stdout, "result: viewing ").first().copied(),
        Some("result: viewing lr2-style (as played)"),
        "{stdout}"
    );
}

/// The language is read once, at startup (design.md "Settings Files"): a
/// `player.toml` whose language is changed to one that does not exist
/// while selection shows neither stops the run nor is read, and the
/// preset step's write puts the startup language back. The run waits for
/// the edit (`file=`) before the preset step, and the page's own words
/// stay those of the startup language before and after it.
#[test]
fn a_language_changed_after_startup_is_not_read() {
    let fx = fixture();
    write_chart(&fx.library, "a", "a.bms", "譜面A", 8_000);
    let player = DataRoot::new(fx.appdata.join("tapestry")).player_settings();
    let go = fx.appdata.join("edited");
    let steps = format!("file={},next-preset,close", go.display());
    let mut child = select(&fx, &steps, &[])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let help = "dev: select page: ↑↓ 選択  Enter/→ 決定  Esc/← 戻る  P 練習  Tab 検索  2 並び順  F11/F12 プリセット  F1-F8 設定  ウィンドウを閉じて終了";
    let mut stdout = String::new();
    let mut edited_at = None;
    for line in BufReader::new(child.stdout.take().unwrap()).lines() {
        let line = line.unwrap();
        stdout.push_str(&line);
        stdout.push('\n');
        // Once the first page shows; the run waits for `go` meanwhile.
        if edited_at.is_none() && line == help {
            fs::write(&player, "version = 2\nlanguage = \"xx\"\n").unwrap();
            fs::write(&go, "").unwrap();
            edited_at = Some(stdout.len());
        }
    }
    let out = child.wait_with_output().unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(0), "{stdout}\n{stderr}");
    let edited_at = edited_at.unwrap_or_else(|| panic!("no page:\n{stdout}"));
    let (before, after) = stdout.split_at(edited_at);
    // The title's own words, whatever the place and the count a pending
    // scan shows.
    for (when, part, preset) in [("before", before, ""), ("after", after, "lr2-style")] {
        assert!(part.lines().any(|l| l == help), "{when}:\n{stdout}");
        let labels = format!(" 譜面  並び順: タイトル  プリセット: {preset}");
        assert!(
            part.lines()
                .any(|l| l.starts_with("dev: select page: 曲選択  ") && l.contains(&labels)),
            "{when}:\n{stdout}"
        );
    }
    assert_eq!(
        lines(&stdout, "select: preset ").first().copied(),
        Some("select: preset lr2-style"),
        "{stdout}"
    );
    let saved = fs::read_to_string(&player).unwrap();
    assert!(
        saved.lines().any(|l| l == "language = \"ja\""),
        "{saved}\n{stdout}"
    );
}

/// A `player.toml` that cannot be replaced (read-only): the step still
/// chooses the preset, which the chart then plays, the failure is
/// reported, and the file keeps what it held.
#[test]
fn a_preset_that_cannot_be_written_still_plays() {
    let fx = fixture();
    write_chart(&fx.library, "a", "a.bms", "譜面A", 8_000);
    let player = DataRoot::new(fx.appdata.join("tapestry")).player_settings();
    save_settings(&player, &game::PlayerSettings::default()).unwrap();
    let held = fs::read_to_string(&player).unwrap();
    let mut read_only = fs::metadata(&player).unwrap().permissions();
    read_only.set_readonly(true);
    fs::set_permissions(&player, read_only.clone()).unwrap();
    let out = select(
        &fx,
        "next-preset,pick=a.bms,enter,back,wait=a.bms,close",
        &[],
    )
    .output()
    .unwrap();
    // Writable again, so the folder can go.
    #[expect(clippy::permissions_set_readonly_false, reason = "a test's own file")]
    read_only.set_readonly(false);
    fs::set_permissions(&player, read_only).unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(0), "{stdout}\n{stderr}");
    assert_eq!(lines(&stdout, "select: preset ").len(), 1, "{stdout}");
    assert!(stderr.contains("player.toml"), "{stderr}");
    assert!(
        lines(&stdout, "settings: wrote player.toml").is_empty(),
        "{stdout}"
    );
    assert_eq!(fs::read_to_string(&player).unwrap(), held);
    assert_eq!(
        lines(&stdout, "result: viewing ").first().copied(),
        Some("result: viewing lr2-style (as played)"),
        "{stdout}"
    );
}

/// In a window, whose swap chain paces frames with one frame of latency,
/// the quit key (bound to Q) on a result returns to a select screen that is
/// drawn: each of three results left that way is followed by select
/// frames, reported as the screen is left for the next chart or the run
/// ends. Leaving a result while the render thread waits for an end frame
/// once lost the frame the wait granted, and nothing was drawn after.
#[test]
#[ignore = "opens a window: needs an interactive desktop"]
fn the_select_screen_is_drawn_after_a_results_quit_key() {
    let fx = fixture();
    write_chart(&fx.library, "a", "a.bms", "譜面A", 8_000);
    let mut device = DeviceSettings {
        library: LibrarySettings {
            roots: vec![fx.library.display().to_string()],
        },
        ..DeviceSettings::default()
    };
    // Q's scan code, as `tapestry keys` captures it.
    device.keyboard.quit = Some(0x10);
    let root = DataRoot::new(fx.appdata.join("tapestry"));
    save_settings(&root.device_settings(), &device).unwrap();
    let round = "pick=a.bms,enter,drawn,back,wait=a.bms,sleep=1000";
    let steps = format!("{round},{round},{round},close");
    let out = Command::new(env!("CARGO_BIN_EXE_tapestry"))
        .args(["--auto", "--dev-select", &steps])
        .env("LOCALAPPDATA", &fx.appdata)
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(0), "{stdout}\n{stderr}");
    let all: Vec<&str> = stdout.lines().collect();
    let results: Vec<usize> = (0..all.len())
        .filter(|&i| all[i].starts_with("result: viewing "))
        .collect();
    assert_eq!(results.len(), 3, "{stdout}");
    for (n, &at) in results.iter().enumerate() {
        let next = results.get(n + 1).copied().unwrap_or(all.len());
        assert!(
            all[at..next]
                .iter()
                .any(|l| l.starts_with("dev: select frames ")),
            "no select frames after result {}:\n{stdout}",
            n + 1
        );
    }
}

/// An adjustment pressed while a load's phase stalls is published, never
/// before its press (design.md "Play Adjustments"): F2, on the window in
/// this autoplay session, pressed while `phase` holds, steps hi-speed from
/// 4.00 to 4.50 (120 BPM, target 300), and READY starts after the press.
///
/// The stall is a fixed time on the real threads: a game thread starved
/// through it presses nothing, and one that presses late in it may have
/// the step published only after the phase. The run is checked against
/// what it printed: no 4.50 before the press, and once pressed, 4.50
/// published after it, by the end of the play at the latest; unpressed,
/// 4.00 throughout. So these tests do not show that the phase's wait
/// serves the adjustments, since the play publishes the step anyway. The
/// chart load's wait is driven with a pending load in
/// `an_adjustment_during_the_charts_load_is_published_before_it_ends`
/// (crates/player/src/selection.rs); the decode's, the measurement's and
/// the render preparation's waits have no such test.
fn an_adjustment_during_a_stalled_phase_is_published(stall: &str, phase: &str, held: &str) {
    let fx = fixture();
    write_chart(&fx.library, "a", "a.bms", "譜面A", 4_000);
    let (_, stdout) = run(
        &fx,
        &format!("{stall},press-loading={phase},pick=a.bms,enter,back,close"),
        &[],
    );
    let at = |from: usize, line: &str| {
        find_from(&stdout, from, line).unwrap_or_else(|| panic!("no {line}:\n{stdout}"))
    };
    let holds = at(0, held);
    let started = at(holds, "play started");
    let stepped = |l: &&str| {
        l.starts_with("dev: adjustments after ") && l.contains(": hi-speed 4.50")
            || l.starts_with("adjust: hi-speed 4.50 ")
    };
    let all: Vec<&str> = stdout.lines().collect();
    let Some(pressed) = find_from(&stdout, holds, "dev: F2 pressed while ") else {
        assert!(!all.iter().any(stepped), "{stdout}");
        return;
    };
    assert!(pressed < started, "{stdout}");
    assert!(!all[..pressed].iter().any(stepped), "{stdout}");
    assert!(all[pressed..].iter().any(stepped), "{stdout}");
}

#[test]
fn a_select_during_a_stalled_decode_is_published_by_the_plays_end() {
    an_adjustment_during_a_stalled_phase_is_published(
        "slow-decoding=1500",
        "decoding",
        "dev: the decode holds 1500 ms",
    );
}

#[test]
fn a_select_during_a_stalled_measurement_is_published_by_the_plays_end() {
    an_adjustment_during_a_stalled_phase_is_published(
        "slow-measuring=1500",
        "measuring",
        "dev: the measurement holds 1500 ms",
    );
}

#[test]
fn an_adjustment_during_a_stalled_render_preparation_is_published_by_the_plays_end() {
    an_adjustment_during_a_stalled_phase_is_published(
        "slow-preparing=1500",
        "preparing",
        "dev: the preparation holds 1500 ms",
    );
}

#[test]
fn an_adjustment_during_a_stalled_chart_load_is_published_by_the_plays_end() {
    an_adjustment_during_a_stalled_phase_is_published(
        "slow-chart-load=1500",
        "chart-load",
        "dev: the chart's load holds 1500 ms",
    );
}

/// A self-made play skin in `dir`: one blue image over the whole canvas,
/// so a frame it draws has no judgment line.
fn write_blue_skin(dir: &Path) {
    fs::create_dir_all(dir).unwrap();
    let file = fs::File::create(dir.join("blue.png")).unwrap();
    let mut e = png::Encoder::new(std::io::BufWriter::new(file), 16, 16);
    e.set_color(png::ColorType::Rgba);
    e.set_depth(png::BitDepth::Eight);
    let blue: Vec<u8> = (0..16 * 16).flat_map(|_| [0, 0, 255, 255]).collect();
    e.write_header().unwrap().write_image_data(&blue).unwrap();
    fs::write(
        dir.join("s.json"),
        r#"{"type": 0, "w": 1920, "h": 1080,
            "source": [{"id": "b", "path": "blue.png"}],
            "image": [{"id": "b", "src": "b", "x": 0, "y": 0, "w": 16, "h": 16}],
            "destination": [{"id": "b", "dst": [{"x": 0, "y": 0, "w": 1920, "h": 1080}]}]}"#,
    )
    .unwrap();
}

/// `player.toml` choosing the skin in `skin` for every kind.
fn every_kind(skin: &Path) -> String {
    ["play", "selection", "decision", "result"]
        .map(|kind| {
            format!(
                "[skins.{kind}]\nroot = '{}'\nentry = 's.json'\n",
                skin.display()
            )
        })
        .concat()
}

/// The RGB at the centre of a dumped frame.
fn centre_rgb((w, h, rgba): &(usize, usize, Vec<u8>)) -> [u8; 3] {
    let i = ((h / 2) * w + w / 2) * 4;
    [rgba[i], rgba[i + 1], rgba[i + 2]]
}

/// With every kind's skin configured as the same play skin, startup
/// installs it for play before selection lists the library, and reports
/// each other kind as refused, that skin being of another kind; the play
/// screen then loads and plays in it (blue over the whole canvas, no
/// judgment line) and the chart plays to its result.
#[test]
fn a_configured_play_skin_is_installed_at_startup() {
    let fx = fixture();
    write_chart(&fx.library, "a", "a.bms", "譜面A", 8_000);
    let skin = fx.appdata.join("skin");
    write_blue_skin(&skin);
    let root = DataRoot::new(fx.appdata.join("tapestry"));
    fs::write(
        root.player_settings(),
        format!("version = 2\n{}", every_kind(&skin)),
    )
    .unwrap();
    let frames = fx.appdata.join("frames");
    let frames_arg = frames.display().to_string();
    let (_, stdout) = run(
        &fx,
        "pick=a.bms,slow-load=500,enter,back,close",
        &["--dev-frames", &frames_arg],
    );
    let skins = lines(&stdout, "skin:");
    assert_eq!(skins.len(), 4, "{stdout}");
    assert_eq!(skins[0], "skin: play: installed");
    for (line, kind) in skins[1..].iter().zip(["selection", "decision", "result"]) {
        assert!(
            line.starts_with(&format!("skin: {kind}: refused: a 7-key play skin in the ")),
            "{line}"
        );
    }
    let installed = find_from(&stdout, 0, "skin: play: installed").unwrap();
    // The first listing, whatever its count: the scan may not have read
    // the chart yet.
    let listed = stdout
        .lines()
        .position(|l| l.starts_with("select: ") && l.ends_with(" charts listed"))
        .unwrap();
    assert!(installed < listed, "{stdout}");
    assert!(
        find_from(&stdout, installed, "play started").is_some(),
        "{stdout}"
    );
    for loading in skin_loading_frames(&frames, [0, 0, 255], &stdout) {
        assert!(!has_red_run(&loading, loading.0 / 5), "a judgment line");
    }
    let play = dumped_rgba(&frames.join("play.png"));
    assert!(!has_red_run(&play, play.0 / 5), "a judgment line in play");
    assert_eq!(centre_rgb(&play), [0, 0, 255], "{stdout}");
}

/// A play skin that cannot be read admits no chart: the run reports it
/// refused, the select page shows the result kind's notice line at its
/// first entry (a result skin with no EX score is refused), and
/// choosing a chart is refused with play's notice, no play starting.
#[test]
fn a_refused_play_skin_admits_no_chart_and_a_notice_shows() {
    let fx = fixture();
    write_chart(&fx.library, "a", "a.bms", "譜面A", 8_000);
    let skin = fx.appdata.join("skin");
    fs::create_dir_all(&skin).unwrap();
    fs::write(skin.join("r.json"), r#"{"type": 7, "w": 1920, "h": 1080}"#).unwrap();
    let root = DataRoot::new(fx.appdata.join("tapestry"));
    fs::write(
        root.player_settings(),
        format!(
            "version = 2\n[skins.play]\nroot = '{0}'\nentry = 'missing.json'\n\
             [skins.result]\nroot = '{0}'\nentry = 'r.json'\n",
            skin.display()
        ),
    )
    .unwrap();
    let (_, stdout) = run(&fx, "pick=a.bms,enter,sleep=500,close", &[]);
    let skins = lines(&stdout, "skin:");
    assert_eq!(skins.len(), 2, "{stdout}");
    assert!(
        skins[0].starts_with("skin: play: refused: cannot read missing.json"),
        "{stdout}"
    );
    // A result skin with no EX score is refused for its kind.
    assert!(
        skins[1].starts_with("skin: result: refused: ") && skins[1].contains("has no EX score"),
        "{stdout}"
    );
    let notices = lines(&stdout, "dev: select notice: ");
    assert!(
        notices.first().is_some_and(|n| n
            .starts_with("dev: select notice: リザルトのスキンは使えません（内蔵画面）: ")
            && n.contains("has no EX score")),
        "{stdout}"
    );
    let refused = lines(&stdout, "select: not admitted a.bms: ");
    assert_eq!(refused.len(), 1, "{stdout}");
    assert!(
        refused[0].starts_with(
            "select: not admitted a.bms: スキンを使えません: cannot read missing.json"
        ),
        "{stdout}"
    );
    assert!(lines(&stdout, "play started").is_empty(), "{stdout}");
}

/// A Lua play skin in `dir`, `play.luaskin`: `blue.png` over the whole
/// canvas.
fn write_blue_lua_skin(dir: &Path) {
    write_blue_skin(dir);
    fs::write(
        dir.join("play.luaskin"),
        "local skin = { type = 0, name = \"blue\", w = 1920, h = 1080 }\n\
         if not skin_config then return skin end\n\
         skin.source = { { id = \"b\", path = \"blue.png\" } }\n\
         skin.image = { { id = \"b\", src = \"b\", x = 0, y = 0, w = 16, h = 16 } }\n\
         skin.destination = { { id = \"b\", dst = { { x = 0, y = 0, w = 1920, h = 1080 } } } }\n\
         return skin\n",
    )
    .unwrap();
}

/// Skins are imported at startup only: with a Lua play skin installed,
/// its files changed as soon as startup reports it (the image turned red,
/// the entry broken), a run of two plays with a retry and a return to
/// selection keeps drawing the startup skin, and the run's import and Lua
/// pass counts stay those of startup's one import (its two passes).
#[test]
fn no_skin_is_imported_after_startup() {
    use std::sync::mpsc;
    use std::time::{Duration, Instant};
    let fx = fixture();
    write_chart(&fx.library, "a", "a.bms", "譜面A", 8_000);
    let skin = fx.appdata.join("skin");
    write_blue_lua_skin(&skin);
    let root = DataRoot::new(fx.appdata.join("tapestry"));
    fs::write(
        root.player_settings(),
        format!(
            "version = 2\n[skins.play]\nroot = '{}'\nentry = 'play.luaskin'\n",
            skin.display()
        ),
    )
    .unwrap();
    let frames = fx.appdata.join("frames");
    let frames_arg = frames.display().to_string();
    let mut child = select(
        &fx,
        "sleep=1500,pick=a.bms,enter,retry,back,wait=a.bms,pick=a.bms,enter,back,close",
        &["--dev-frames", &frames_arg],
    )
    .stdout(Stdio::piped())
    .stderr(Stdio::piped())
    .spawn()
    .unwrap();
    let out = child.stdout.take().unwrap();
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(out).lines() {
            let Ok(line) = line else { break };
            if tx.send(line).is_err() {
                break;
            }
        }
    });
    let deadline = Instant::now() + Duration::from_secs(600);
    let mut stdout = String::new();
    let mut edited = false;
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        match rx.recv_timeout(left) {
            Ok(line) => {
                if line == "skin: play: installed" && !edited {
                    let red = fs::File::create(skin.join("blue.png")).unwrap();
                    let mut e = png::Encoder::new(std::io::BufWriter::new(red), 16, 16);
                    e.set_color(png::ColorType::Rgba);
                    e.set_depth(png::BitDepth::Eight);
                    let red: Vec<u8> = (0..16 * 16).flat_map(|_| [255, 0, 0, 255]).collect();
                    e.write_header().unwrap().write_image_data(&red).unwrap();
                    fs::write(skin.join("play.luaskin"), "error(\"changed\")\n").unwrap();
                    edited = true;
                }
                stdout.push_str(&line);
                stdout.push('\n');
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                let _ = child.kill();
                panic!("the run did not end in time:\n{stdout}");
            }
        }
    }
    let status = child.wait().unwrap();
    assert_eq!(status.code(), Some(0), "{stdout}");
    assert!(edited, "{stdout}");
    assert_eq!(
        lines(&stdout, "skin:"),
        ["skin: play: installed"],
        "{stdout}"
    );
    assert_eq!(lines(&stdout, "play started").len(), 3, "{stdout}");
    assert_eq!(
        lines(&stdout, "dev: skin imports "),
        ["dev: skin imports 1 lua passes 2"],
        "{stdout}"
    );
    // The startup skin, never the edited image, in every loading lifetime.
    skin_loading_frames(&frames, [0, 0, 255], &stdout);
    let play = dumped_rgba(&frames.join("play.png"));
    assert_eq!(centre_rgb(&play), [0, 0, 255], "{stdout}");
}

/// The loading frames the play skin itself drew in `frames`, the first of
/// each loading lifetime it drew in (`loading-skin-<lifetime>.png`), each
/// checked to have the skin's `rgb` at its centre, at least one of them;
/// the first loading frame of all (`loading.png`) has it too, or black:
/// when the skin's staging lands past the first frame's hold, that frame
/// is the pending presentation, the load's lines over a cleared canvas
/// (design.md "The pending presentation"), which a loaded machine's first
/// read-back can catch. Any other colour fails.
fn skin_loading_frames(frames: &Path, rgb: [u8; 3], stdout: &str) -> Vec<(usize, usize, Vec<u8>)> {
    let centre = centre_rgb(&dumped_rgba(&frames.join("loading.png")));
    assert!(centre == rgb || centre == [0, 0, 0], "{centre:?} {stdout}");
    let mut names: Vec<String> = fs::read_dir(frames)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .filter(|n| n.starts_with("loading-skin-"))
        .collect();
    names.sort();
    assert!(
        !names.is_empty(),
        "no loading frame the skin drew: {stdout}"
    );
    names
        .iter()
        .map(|name| {
            let frame = dumped_rgba(&frames.join(name));
            assert_eq!(centre_rgb(&frame), rgb, "{name}: {stdout}");
            frame
        })
        .collect()
}

/// A Lua play skin in `dir`, `play.luaskin`, whose configured pass reads
/// the chart's judgment class (option 183, easy) and draws `blue.png`
/// over the whole canvas for an easy chart, `red.png` otherwise; `body`
/// runs after the read. `player.toml` chooses it for play.
fn write_class_skin(fx: &Fixture, body: &str) {
    let dir = fx.appdata.join("skin");
    write_blue_skin(&dir);
    let file = fs::File::create(dir.join("red.png")).unwrap();
    let mut e = png::Encoder::new(std::io::BufWriter::new(file), 16, 16);
    e.set_color(png::ColorType::Rgba);
    e.set_depth(png::BitDepth::Eight);
    let red: Vec<u8> = (0..16 * 16).flat_map(|_| [255, 0, 0, 255]).collect();
    e.write_header().unwrap().write_image_data(&red).unwrap();
    fs::write(
        dir.join("play.luaskin"),
        format!(
            "local skin = {{ type = 0, name = \"class\", w = 1920, h = 1080 }}\n\
             if not skin_config then return skin end\n\
             local ms = require(\"main_state\")\n\
             local path = \"red.png\"\n\
             if ms.option(183) then path = \"blue.png\" end\n\
             {body}\n\
             skin.source = {{ {{ id = \"b\", path = path }} }}\n\
             skin.image = {{ {{ id = \"b\", src = \"b\", x = 0, y = 0, w = 16, h = 16 }} }}\n\
             skin.destination = {{ {{ id = \"b\", dst = {{ {{ x = 0, y = 0, w = 1920, h = 1080 }} }} }} }}\n\
             return skin\n"
        ),
    )
    .unwrap();
    let root = DataRoot::new(fx.appdata.join("tapestry"));
    fs::write(
        root.player_settings(),
        format!(
            "version = 2\n[skins.play]\nroot = '{}'\nentry = 'play.luaskin'\n",
            dir.display()
        ),
    )
    .unwrap();
}

/// [`write_chart`] declaring `#RANK rank` when given.
fn write_ranked(fx: &Fixture, folder: &str, name: &str, rank: Option<u8>) {
    let path = write_chart(&fx.library, folder, name, name, 8_000);
    if let Some(rank) = rank {
        let mut text = fs::read_to_string(&path).unwrap();
        text.push_str(&format!("#RANK {rank}\n"));
        fs::write(&path, text).unwrap();
    }
}

/// The `skin: play:` lines after startup's.
fn attempt_lines(stdout: &str) -> Vec<&str> {
    lines(stdout, "skin: play: ")
        .into_iter()
        .filter(|l| {
            !l.starts_with("skin: play: pending: ") && *l != "skin: play: building for the chart"
        })
        .collect()
}

/// A play skin reading the judgment class is pending at startup and
/// admits charts; each chart's play builds it for the chart's class
/// before its preparation, and the one kept is reused while the class
/// holds: a retry, and another chart of the class, run no job or Lua
/// pass; a chart of another class (no rank is the normal class's) runs
/// one more. The first play draws its class's image (blue for easy; the
/// frame dump keeps the run's first play frame).
#[test]
fn a_pending_skin_is_reused_while_its_class_holds() {
    let fx = fixture();
    write_ranked(&fx, "a", "a.bms", Some(3));
    write_ranked(&fx, "b", "b.bms", Some(3));
    write_ranked(&fx, "c", "c.bms", None);
    write_class_skin(&fx, "");
    let frames = fx.appdata.join("frames");
    let frames_arg = frames.display().to_string();
    let (_, stdout) = run(
        &fx,
        "pick=a.bms,enter,retry,back,wait=b.bms,pick=b.bms,enter,back,\
         wait=c.bms,pick=c.bms,enter,back,close",
        &["--dev-frames", &frames_arg],
    );
    assert_eq!(
        lines(&stdout, "skin: play: pending: "),
        [
            "skin: play: pending: reads the chart's judgment class as it is built; \
          built for each chart before its play"
        ],
        "{stdout}"
    );
    assert_eq!(
        attempt_lines(&stdout),
        [
            "skin: play: specialized",
            "skin: play: reused",
            "skin: play: reused",
            "skin: play: specialized"
        ],
        "{stdout}"
    );
    assert_eq!(lines(&stdout, "play started").len(), 4, "{stdout}");
    // Startup's job and two passes, and one job and pass per class.
    assert_eq!(
        lines(&stdout, "dev: skin imports "),
        ["dev: skin imports 3 lua passes 4"],
        "{stdout}"
    );
    let play = dumped_rgba(&frames.join("play.png"));
    assert_eq!(centre_rgb(&play), [0, 0, 255], "{stdout}");
}

/// What a skin built per chart shows of its text, and when, on the real
/// threads (design.md "The pending presentation"). Loading shows the
/// load's lines on a cleared canvas until a specialization commits and
/// its text is installed; the
/// lifetime's first frame of the skin already shows the chosen chart's
/// text, every slot filled (design.md "Rendering and Skins"); READY shows
/// the attempt's text. Each attempt's
/// play shows its own chart's, the title or the string for none: a retry,
/// with no loading state, as a reused specialization; a chart of another
/// class through a replacement; the op-80 text never, the op-81 text
/// always.
#[test]
fn a_per_chart_skin_shows_its_text_as_its_lifetime_allows() {
    use text_skin::{Band, bars};
    let fx = fixture();
    let chart = |folder: &str, name: &str, headers: &str| {
        let dir = fx.library.join(folder);
        fs::create_dir_all(&dir).unwrap();
        write_wav(&dir.join("key.wav"), 8_000);
        fs::write(
            dir.join(name),
            format!(
                "#PLAYER 1\n{headers}#PLAYLEVEL 3\n#BPM 120\n#WAV01 key.wav\n#00138:01\n#00111:01010101\n"
            ),
        )
        .unwrap();
    };
    chart("a", "a.bms", "#TITLE aa\n#RANK 3\n");
    chart("b", "b.bms", "#RANK 1\n");
    text_skin::write(&fx.appdata.join("skin"), &fx.appdata);
    let frames = fx.appdata.join("frames");
    let frames_arg = frames.display().to_string();
    let (_, stdout) = run(
        &fx,
        "pick=a.bms,enter,drawn,retry,drawn,back,wait=b.bms,pick=b.bms,enter,drawn,back,close",
        &["--dev-frames", &frames_arg],
    );
    assert_eq!(
        attempt_lines(&stdout),
        [
            "skin: play: specialized",
            "skin: play: reused",
            "skin: play: specialized"
        ],
        "{stdout}"
    );
    let all = [Band::Always, Band::Loading, Band::Loaded];
    let shown = |name: &str| all.map(|b| bars(&frames.join(name), b));
    // The first loading frame: the pending presentation (nothing of the
    // skin), or the skin already filled when the staging and its text
    // came within the first frame's hold; never the skin without them.
    let filled =
        |[always, loading, loaded]: [usize; 3]| always > 0 && loading == always && loaded == 0;
    let first = shown("loading.png");
    assert!(first == [0, 0, 0] || filled(first), "{first:?} {stdout}");
    // The first frame the skin draws in a lifetime, when one comes: the
    // chosen text in every slot, the loaded-only text not yet.
    let dumps: Vec<_> = fs::read_dir(&frames)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    for skin in dumps.iter().filter(|n| n.starts_with("loading-skin-")) {
        assert!(filled(shown(skin)), "{skin}: {:?}", shown(skin));
    }
    // READY: the attempt's text, the op-80 text gone.
    assert_eq!(shown("ready.png"), [2, 0, 2], "{stdout}");
    // Each play's own frame, in order: the first chart, its retry, then
    // the other chart with its string for no title.
    let mut plays: Vec<_> = dumps.iter().filter(|n| n.starts_with("play-")).collect();
    plays.sort_by_key(|n| {
        n.trim_start_matches("play-")
            .trim_end_matches(".png")
            .parse::<u64>()
            .unwrap()
    });
    let plays: Vec<_> = plays.iter().map(|n| shown(n)).collect();
    assert_eq!(plays, [[2, 0, 2], [2, 0, 2], [3, 0, 3]], "{stdout}");
}

/// A retry after the play preset's file was edited so that the rank it
/// judges with changes (`#DEFEXRANK 120` with `#RANK 1`: `#RANK 1` under
/// the tapestry policy, `#DEFEXRANK 120` under the beatoraja-style one)
/// reuses the specialized skin: the class is the chart's own, easy, whatever
/// the preset, so the retry builds nothing, shows no notice and draws the
/// first play's image (blue for easy) again.
#[test]
fn a_retry_after_a_preset_edit_keeps_the_charts_class() {
    use std::sync::mpsc;
    use std::time::{Duration, Instant};
    let fx = fixture();
    let chart = write_chart(&fx.library, "a", "a.bms", "a.bms", 8_000);
    let mut text = fs::read_to_string(&chart).unwrap();
    text.push_str("#DEFEXRANK 120\n#RANK 1\n");
    fs::write(&chart, text).unwrap();
    write_class_skin(&fx, "");
    let root = DataRoot::new(fx.appdata.join("tapestry"));
    let settings = fs::read_to_string(root.player_settings()).unwrap();
    fs::write(
        root.player_settings(),
        format!("preset = 'mine'\n{settings}"),
    )
    .unwrap();
    fs::create_dir_all(root.presets()).unwrap();
    let mine = root.presets().join("mine.toml");
    fs::write(&mine, game::preset_to_toml(&rules::tapestry())).unwrap();
    let frames = fx.appdata.join("frames");
    let frames_arg = frames.display().to_string();
    let mut child = select(
        &fx,
        "pick=a.bms,enter,drawn,slow-specializing=1500,retry,back,close",
        &["--dev-frames", &frames_arg],
    )
    .stdout(Stdio::piped())
    .stderr(Stdio::piped())
    .spawn()
    .unwrap();
    let out = child.stdout.take().unwrap();
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(out).lines() {
            let Ok(line) = line else { break };
            if tx.send(line).is_err() {
                break;
            }
        }
    });
    let deadline = Instant::now() + Duration::from_secs(600);
    let mut stdout = String::new();
    let mut edited = false;
    loop {
        match rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
            Ok(line) => {
                // During the first play: the preset's file is edited.
                if line == "play started" && !edited {
                    fs::write(&mine, game::preset_to_toml(&rules::beatoraja_style())).unwrap();
                    edited = true;
                }
                stdout.push_str(&line);
                stdout.push('\n');
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                let _ = child.kill();
                panic!("the run did not end in time:\n{stdout}");
            }
        }
    }
    let status = child.wait().unwrap();
    assert_eq!(status.code(), Some(0), "{stdout}");
    assert!(edited, "{stdout}");
    assert_eq!(
        attempt_lines(&stdout),
        ["skin: play: specialized", "skin: play: reused"],
        "{stdout}"
    );
    assert_eq!(lines(&stdout, "play started").len(), 2, "{stdout}");
    assert!(
        lines(&stdout, "dev: drawn notice: スキンを準備しています").is_empty(),
        "{stdout}"
    );
    // The retry builds nothing: no skin stage after the first play (the
    // first play's specialization ran during its decision screen).
    let first = stdout.find("play started").unwrap();
    assert_eq!(
        lines(&stdout[first..], "load: building the play skin").len(),
        0,
        "{stdout}"
    );
    let mut plays: Vec<_> = fs::read_dir(&frames)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with("play-"))
        })
        .collect();
    plays.sort();
    assert_eq!(plays.len(), 2, "{plays:?}: {stdout}");
    assert_eq!(centre_rgb(&dumped_rgba(&plays[0])), [0, 0, 255], "{stdout}");
    assert_eq!(centre_rgb(&dumped_rgba(&plays[1])), [0, 0, 255], "{stdout}");
}

/// The quit key while a pending skin's specialization loops cancels it
/// and returns to selection only once the job's thread has ended (inside
/// the child: no VM open, every job started joined), with no play opened;
/// the chart is admitted again after.
#[test]
fn the_quit_key_during_a_specialization_returns_after_the_job() {
    let fx = fixture();
    write_ranked(&fx, "a", "a.bms", Some(2));
    write_class_skin(&fx, "if ms.option(183) == false then while true do end end");
    let (_, stdout) = run(
        &fx,
        "quit-specializing,pick=a.bms,enter,wait=a.bms,close",
        &[],
    );
    let at = |from: usize, line: &str| {
        find_from(&stdout, from, line).unwrap_or_else(|| panic!("no {line}:\n{stdout}"))
    };
    let quit = at(0, "dev: quit pressed while specializing");
    let left = at(quit, "dev: specialization wait left");
    let ended = at(left, "dev: specialization ended: live 0 joined 2 of 2");
    at(ended, "select: 1 charts listed");
    assert!(attempt_lines(&stdout).is_empty(), "{stdout}");
    assert!(lines(&stdout, "play started").is_empty(), "{stdout}");
    assert!(lines(&stdout, "dev: lua at open").is_empty(), "{stdout}");
}

/// The select harness with `steps`, its stdout read line by line as it
/// comes, and its stderr whole: the run's status, its lines and its
/// stderr. A run not ended within 600 s is killed, and the test fails
/// naming `what` with the lines so far.
fn bounded_run(
    fx: &Fixture,
    steps: &str,
    what: &str,
) -> (std::process::ExitStatus, Vec<String>, String) {
    use std::sync::mpsc;
    use std::time::{Duration, Instant};
    let mut child = select(fx, steps, &[])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let out = child.stdout.take().unwrap();
    let err = child.stderr.take().unwrap();
    let errors = std::thread::spawn(move || std::io::read_to_string(err).unwrap());
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(out).lines() {
            let Ok(line) = line else { break };
            if tx.send(line).is_err() {
                break;
            }
        }
    });
    let deadline = Instant::now() + Duration::from_secs(600);
    let mut seen: Vec<String> = Vec::new();
    loop {
        match rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
            Ok(l) => seen.push(l),
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                let _ = child.kill();
                panic!("{what}: the run did not end in time: {seen:?}");
            }
        }
    }
    let status = child.wait().unwrap();
    (status, seen, errors.join().unwrap())
}

/// The window's close while a pending skin's specialization loops, and
/// while a quit waits for a job whose VM is held past the stop bound,
/// leaves the job's wait and ends the run: no selection is entered again
/// and no play opens. The wait is left after the close, and with the
/// quit first, only after the close, also when the close comes after the
/// loading wait was left with the job still running
/// (`specializing-at-audio`); that the run's end gives the job up
/// within the stop bound, however long the quit waited, is timed in
/// `a_quit_waits_for_the_job_and_the_runs_end_bounds_it`
/// (src/imports/tests/attempt.rs).
#[test]
fn a_close_during_a_specialization_ends_the_run() {
    for step in [
        "close-specializing",
        "escalate-specializing",
        "specializing-at-audio,close-specializing",
    ] {
        let fx = fixture();
        write_ranked(&fx, "a", "a.bms", Some(2));
        write_class_skin(&fx, "while true do end");
        let (status, seen, stderr) =
            bounded_run(&fx, &format!("{step},pick=a.bms,enter,close"), step);
        let stdout: String = seen.iter().map(|l| format!("{l}\n")).collect();
        assert_eq!(status.code(), Some(0), "{step}: {stdout}\n{stderr}");
        let line = |text: &str| {
            seen.iter()
                .position(|l| l == text)
                .unwrap_or_else(|| panic!("{step}: no {text}: {stdout}"))
        };
        let closed = line("dev: closed while specializing");
        assert!(
            closed < line("dev: specialization wait left"),
            "{step}: {stdout}"
        );
        if step == "escalate-specializing" {
            assert!(
                line("dev: quit pressed while specializing") < closed,
                "{stdout}"
            );
        }
        assert!(
            lines(&stdout, "play started").is_empty(),
            "{step}: {stdout}"
        );
        assert!(
            lines(&stdout, "dev: lua at open").is_empty(),
            "{step}: {stdout}"
        );
        let listed = stdout.rfind("select: 1 charts listed");
        let chose = stdout.find("select: chose a.bms").unwrap();
        assert!(listed.is_none_or(|l| l < chose), "{step}: {stdout}");
    }
}

/// A failure of the input thread while a pending skin's specialization
/// loops, and while a quit waits for a job whose VM is held past the stop
/// bound, leaves the job's wait and ends the run with the failure's
/// cause: no selection is entered again and no play opens. The wait is
/// left after the failure, and with the quit first, only after the
/// failure, also when the failure comes after the loading wait was left
/// with the job still running (`specializing-at-audio`); that the run's
/// end gives the job up within the stop bound,
/// however long the quit waited, is timed in
/// `a_quit_waits_for_the_job_and_the_runs_end_bounds_it`
/// (src/imports/tests/attempt.rs).
#[test]
fn an_input_failure_during_a_specialization_ends_the_run() {
    for step in [
        "input-failure-specializing",
        "escalate-input-failure-specializing",
        "specializing-at-audio,input-failure-specializing",
    ] {
        let fx = fixture();
        write_ranked(&fx, "a", "a.bms", Some(2));
        write_class_skin(&fx, "while true do end");
        let (status, seen, stderr) =
            bounded_run(&fx, &format!("{step},pick=a.bms,enter,close"), step);
        let stdout: String = seen.iter().map(|l| format!("{l}\n")).collect();
        assert_eq!(status.code(), Some(1), "{step}: {stdout}\n{stderr}");
        assert!(
            stderr.contains("the input thread is gone"),
            "{step}: {stdout}\n{stderr}"
        );
        let line = |text: &str| {
            seen.iter()
                .position(|l| l == text)
                .unwrap_or_else(|| panic!("{step}: no {text}: {stdout}"))
        };
        let failed = line("dev: input failed while specializing");
        assert!(
            failed < line("dev: specialization wait left"),
            "{step}: {stdout}"
        );
        if step.starts_with("escalate") {
            assert!(
                line("dev: quit pressed while specializing") < failed,
                "{stdout}"
            );
        }
        assert!(
            lines(&stdout, "play started").is_empty(),
            "{step}: {stdout}"
        );
        assert!(
            lines(&stdout, "dev: lua at open").is_empty(),
            "{step}: {stdout}"
        );
        let listed = stdout.rfind("select: 1 charts listed");
        let chose = stdout.find("select: chose a.bms").unwrap();
        assert!(listed.is_none_or(|l| l < chose), "{step}: {stdout}");
    }
}

/// A pending skin that cannot be built for the chosen chart shows its
/// reason on the select screen, the skin in use never standing in, and
/// the chart stays admitted: the next choice builds it again.
#[test]
fn a_refused_specialization_shows_its_reason_on_the_select_screen() {
    let fx = fixture();
    write_ranked(&fx, "a", "a.bms", Some(2));
    write_class_skin(&fx, "local m = require(\"missing\")");
    let (_, stdout) = run(
        &fx,
        "pick=a.bms,enter,wait=a.bms,pick=a.bms,enter,wait=a.bms,close",
        &[],
    );
    let refused = lines(&stdout, "skin: play: refused for the chart: ");
    assert_eq!(refused.len(), 2, "{stdout}");
    assert!(refused[0].contains("missing"), "{stdout}");
    let notices = lines(&stdout, "dev: drawn notice: ");
    assert!(
        notices
            .iter()
            .any(|n| n.contains("the play skin cannot be built for this chart: ")),
        "{stdout}"
    );
    assert!(
        lines(&stdout, "select: not admitted").is_empty(),
        "{stdout}"
    );
    assert!(lines(&stdout, "play started").is_empty(), "{stdout}");
}

/// A result skin whose Lua loops at the stage `looping` names: the image
/// stage's probe reads every result value as 1, an autoplay's layout reads
/// its PERFECT count (110) above 1.
fn write_looping_result_skin(fx: &Fixture, looping: &str) {
    let dir = fx.appdata.join("result");
    write_blue_skin(&dir);
    let cond = match looping {
        "image" => "ms.number(110) == 1",
        _ => "ms.number(110) ~= 1",
    };
    fs::write(
        dir.join("result.luaskin"),
        format!(
            "local skin = {{ type = 7, name = \"r\", w = 1920, h = 1080 }}\n\
             if not skin_config then return skin end\n\
             local ms = require(\"main_state\")\n\
             if {cond} then while true do end end\n\
             skin.source = {{ {{ id = \"b\", path = \"blue.png\" }} }}\n\
             skin.image = {{ {{ id = \"b\", src = \"b\", x = 0, y = 0, w = 16, h = 16 }} }}\n\
             skin.value = {{ {{ id = \"ex\", src = \"b\", x = 0, y = 0, w = 10, h = 1, divx = 10, digit = 4, ref = 71 }} }}\n\
             skin.destination = {{ {{ id = \"b\", dst = {{ {{ x = 0, y = 0, w = 16, h = 16 }} }} }},\n\
               {{ id = \"ex\", dst = {{ {{ x = 0, y = 100, w = 4, h = 8 }} }} }} }}\n\
             return skin\n"
        ),
    )
    .unwrap();
    let root = DataRoot::new(fx.appdata.join("tapestry"));
    fs::write(
        root.player_settings(),
        format!(
            "version = 2\n[skins.result]\nroot = '{}'\nentry = 'result.luaskin'\n",
            dir.display()
        ),
    )
    .unwrap();
}

/// The quit key while the result skin's job loops cancels it and waits
/// for its thread: in the image stage of the attempt's Preparing, the
/// attempt is cancelled and no play opens; on P (ResultPreparing), the
/// preparation is withdrawn through the rig's hook, which leaves no job
/// thread running and nothing published but the built-in result (the
/// quit is taken at P's idle wait's end, by which the loop may have met
/// the instruction limit). Either way the selection is entered again.
#[test]
fn a_quit_during_a_result_skin_job_joins_it() {
    for stage in ["image", "layout"] {
        let fx = fixture();
        write_ranked(&fx, "a", "a.bms", Some(2));
        write_looping_result_skin(&fx, stage);
        let step = format!("result-{stage}-quit-specializing");
        let (status, seen, stderr) = bounded_run(
            &fx,
            &format!("{step},pick=a.bms,enter,wait=a.bms,close"),
            &step,
        );
        let stdout: String = seen.iter().map(|l| format!("{l}\n")).collect();
        assert_eq!(status.code(), Some(0), "{step}: {stdout}\n{stderr}");
        let line = |text: &str| {
            seen.iter()
                .position(|l| l.starts_with(text))
                .unwrap_or_else(|| panic!("{step}: no {text}: {stdout}"))
        };
        let quit = line("dev: quit pressed while specializing");
        let chose = line("select: chose a.bms");
        assert!(chose < quit, "{step}: {stdout}");
        let published = lines(&stdout, "dev: result skin published: ");
        if stage == "image" {
            assert!(published.is_empty(), "{step}: {stdout}");
            assert!(
                quit < line("dev: result image stage: per view, images none"),
                "{step}: {stdout}"
            );
            assert!(
                lines(&stdout, "play started").is_empty(),
                "{step}: {stdout}"
            );
        } else {
            assert!(
                published.iter().all(|l| l.ends_with("built-in")),
                "{step}: {stdout}"
            );
            let settled = line("dev: result skin settled: withdrawn");
            assert!(quit < settled, "{step}: {stdout}");
            let jobs = lines(&stdout, "dev: result skin jobs: ");
            let [jobs] = jobs.as_slice() else {
                panic!("{step}: {stdout}");
            };
            let (live, counts) = jobs
                .trim_start_matches("dev: result skin jobs: live ")
                .split_once(" joined ")
                .unwrap();
            let (joined, started) = counts.split_once(" of ").unwrap();
            assert_eq!(live, "0", "{step}: {stdout}");
            assert_eq!(joined, started, "{step}: {stdout}");
        }
        assert!(
            stdout.rfind("select: 1 charts listed").unwrap() > quit,
            "{step}: {stdout}"
        );
    }
}

/// A failure of the input thread, or the window's close, while a
/// withdrawn P waits for a result skin's layout job whose VM is held past
/// the stop bound ends the wait within the stop bound and the run with
/// it: the input failure's cause is reported.
#[test]
fn the_runs_end_bounds_a_withdrawn_layouts_wait() {
    for mode in ["escalate-input-failure", "escalate"] {
        let fx = fixture();
        write_ranked(&fx, "a", "a.bms", Some(2));
        write_looping_result_skin(&fx, "layout");
        let step = format!("result-layout-{mode}-specializing");
        let (status, seen, stderr) =
            bounded_run(&fx, &format!("{step},pick=a.bms,enter,close"), &step);
        let stdout: String = seen.iter().map(|l| format!("{l}\n")).collect();
        let line = |text: &str| {
            seen.iter()
                .position(|l| l == text)
                .unwrap_or_else(|| panic!("{step}: no {text}: {stdout}"))
        };
        let quit = line("dev: quit pressed while specializing");
        let ended = if mode == "escalate" {
            assert_eq!(status.code(), Some(0), "{step}: {stdout}\n{stderr}");
            line("dev: closed while specializing")
        } else {
            assert_eq!(status.code(), Some(1), "{step}: {stdout}\n{stderr}");
            assert!(
                stderr.contains("the input thread is gone"),
                "{step}: {stdout}\n{stderr}"
            );
            line("dev: input failed while specializing")
        };
        assert!(quit < ended, "{step}: {stdout}");
        assert!(
            ended < line("dev: result skin settled: withdrawn"),
            "{step}: {stdout}"
        );
        // The wait left within the stop bound (2 s) of the run's end, with
        // slack for a loaded machine.
        let after = lines(&stdout, "dev: result skin settled ");
        let [after] = after.as_slice() else {
            panic!("{step}: {stdout}");
        };
        let ms: u64 = after
            .trim_start_matches("dev: result skin settled ")
            .trim_end_matches(" ms after the run's end")
            .parse()
            .unwrap();
        assert!(ms <= 6_000, "{step}: {ms} ms: {stdout}");
        assert!(
            lines(&stdout, "dev: result skin published: ").is_empty(),
            "{step}: {stdout}"
        );
    }
}

/// [`run`] that writes the file `signal.1` once the run prints a line
/// starting with `signal.0`, for a `file=` step waiting on it; its
/// stdout.
fn run_signalled(fx: &Fixture, steps: &str, extra: &[&str], signal: (&str, &Path)) -> String {
    use std::sync::mpsc;
    use std::time::{Duration, Instant};
    let mut child = select(fx, steps, extra)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let out = child.stdout.take().unwrap();
    let err = child.stderr.take().unwrap();
    let errors = std::thread::spawn(move || std::io::read_to_string(err).unwrap());
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(out).lines() {
            let Ok(line) = line else { break };
            if tx.send(line).is_err() {
                break;
            }
        }
    });
    let deadline = Instant::now() + Duration::from_secs(600);
    let mut stdout = String::new();
    loop {
        match rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
            Ok(line) => {
                if line.starts_with(signal.0) && !signal.1.exists() {
                    fs::write(signal.1, b"").unwrap();
                }
                stdout.push_str(&line);
                stdout.push('\n');
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                let _ = child.kill();
                panic!("the run did not end in time:\n{stdout}");
            }
        }
    }
    let status = child.wait().unwrap();
    let stderr = errors.join().unwrap();
    assert_eq!(status.code(), Some(0), "{stdout}\n{stderr}");
    stdout
}

/// A Lua selection skin in `dir` drawing the chart list's rows and their
/// titles in a bitmap font of the glyphs `a` and `b`.
fn write_list_skin(dir: &Path) {
    write_blue_skin(dir);
    let glyph = |id: u32| {
        format!(
            "char id={id} x=0 y=0 width=16 height=16 xoffset=0 yoffset=0 xadvance=16 \
             page=0 chnl=15\n"
        )
    };
    fs::write(
        dir.join("f.fnt"),
        format!(
            "info face=\"t\" size=16 padding=0,0,0,0\n\
             common lineHeight=16 base=16 scaleW=16 scaleH=16 pages=1\n\
             page id=0 file=\"blue.png\"\nchars count=2\n{}{}",
            glyph(97),
            glyph(98)
        ),
    )
    .unwrap();
    fs::write(
        dir.join("select.luaskin"),
        "local skin = { type = 5, name = \"list\", w = 1920, h = 1080 }\n\
         if not skin_config then return skin end\n\
         skin.source = { { id = \"b\", path = \"blue.png\" } }\n\
         skin.font = { { id = \"f\", path = \"f.fnt\" } }\n\
         skin.image = { { id = \"b\", src = \"b\", x = 0, y = 0, w = 8, h = 8 } }\n\
         skin.imageset = { { id = \"set\", images = { \"b\", \"b\", \"b\", \"b\", \"b\", \"b\" } } }\n\
         skin.text = { { id = \"t\", font = \"f\", size = 30, ref = 10 } }\n\
         local function slots()\n\
           local s = {}\n\
           for i = 0, 6 do\n\
             s[#s + 1] = { id = \"set\", dst = { { x = 1000, y = 900 - i * 100, w = 800, h = 80 } } }\n\
           end\n\
           return s\n\
         end\n\
         skin.songlist = { id = \"list\", center = 3, liston = slots(), listoff = slots(),\n\
           text = { { id = \"t\", dst = { { x = 10, y = 10, w = 700, h = 40 } } } } }\n\
         skin.destination = { { id = \"list\", dst = { { x = 0, y = 0, w = 0, h = 0 } } } }\n\
         return skin\n",
    )
    .unwrap();
}

/// A chart chosen once selection's first frame is drawn, its result shown
/// by autoplay and back at once (no dwell on the result), with a selection
/// skin and a result skin installed (issue #760): Startup prepared
/// selection's first entry, which draws it as prepared (issue #776) unless
/// the first pass committed its rows before the entry's first take, then
/// the result's show prepares the selection's next entry, and the entry
/// draws it as prepared, whichever of its updates the render thread takes
/// first. With a play skin whose play ends in a fade-out, the result shows
/// while the fade still draws (ResultPreparing's fade phase): the
/// preparation begins once the fade has ended, never on a play frame, and
/// the entry still draws it. The library is the same after the choice: no
/// scan pass runs after the first (a pass reads the list again under a new
/// revision, a new generation the entry builds for, which the selection
/// tests check), so the result's entry's generation moves only by its
/// updates' revisions, however loaded the machine.
#[test]
fn a_return_from_an_autoplay_result_draws_the_prepared_entry() {
    for fade in [false, true] {
        let fx = fixture();
        write_notes(&fx.library, "a", "a.bms", "ab", 8_000, 4);
        let select = fx.appdata.join("select");
        write_list_skin(&select);
        let result = fx.appdata.join("result");
        write_blue_skin(&result);
        fs::write(
            result.join("result.luaskin"),
            "local skin = { type = 7, name = \"r\", w = 1920, h = 1080 }\n\
             if not skin_config then return skin end\n\
             skin.source = { { id = \"b\", path = \"blue.png\" } }\n\
             skin.image = { { id = \"b\", src = \"b\", x = 0, y = 0, w = 16, h = 16 } }\n\
             skin.value = { { id = \"ex\", src = \"b\", x = 0, y = 0, w = 10, h = 1, divx = 10, \
               digit = 4, ref = 71 } }\n\
             skin.destination = { { id = \"b\", op = { 90 }, dst = { { x = 0, y = 0, w = 16, h = 16 } } },\n\
               { id = \"ex\", dst = { { x = 0, y = 100, w = 4, h = 8 } } } }\n\
             return skin\n",
        )
        .unwrap();
        let mut settings = format!(
            "version = 2\n[skins.selection]\nroot = '{}'\nentry = 'select.luaskin'\n\
             [skins.result]\nroot = '{}'\nentry = 'result.luaskin'\n",
            select.display(),
            result.display()
        );
        if fade {
            // A fade-out longer than the result's preparation takes.
            let play = fx.appdata.join("play");
            write_blue_skin(&play);
            fs::write(
                play.join("play.luaskin"),
                "local skin = { type = 0, name = \"fade\", w = 1920, h = 1080 }\n\
                 if not skin_config then return skin end\n\
                 skin.fadeout = 4000\n\
                 skin.source = { { id = \"b\", path = \"blue.png\" } }\n\
                 skin.image = { { id = \"b\", src = \"b\", x = 0, y = 0, w = 16, h = 16 } }\n\
                 skin.destination = { { id = \"b\", dst = { { x = 0, y = 0, w = 16, h = 16 } } } }\n\
                 return skin\n",
            )
            .unwrap();
            settings.push_str(&format!(
                "[skins.play]\nroot = '{}'\nentry = 'play.luaskin'\n",
                play.display()
            ));
        }
        let root = DataRoot::new(fx.appdata.join("tapestry"));
        fs::write(root.player_settings(), settings).unwrap();
        // The first pass ends before the choice, so the list the result's
        // preparation reads is the one the entry reads.
        let scanned = fx.appdata.join("scanned");
        let steps = format!(
            "file={},drawn,pick=a.bms,enter,drawn,back,drawn,close",
            scanned.display()
        );
        let stdout = run_signalled(
            &fx,
            &steps,
            &["--dev-rescan-ms=600000"],
            ("dev: scan: pass 1 ended", &scanned),
        );
        assert!(
            lines(&stdout, "dev: scan: pass 2 started").is_empty(),
            "{fade}: {stdout}"
        );
        let skins = lines(&stdout, "skin:");
        for kind in ["selection", "result"]
            .iter()
            .chain(fade.then_some(&"play"))
        {
            let installed = format!("skin: {kind}: installed");
            assert!(skins.contains(&installed.as_str()), "{fade}: {stdout}");
        }
        // Startup's entry, then the result's. The first pass may commit
        // its rows between Startup's preparation and the render thread's
        // first take of the entry, a new generation that lets the
        // preparation go; the commit precedes the pass's end report.
        let taken: Vec<_> = stdout
            .lines()
            .enumerate()
            .filter(|(_, l)| {
                l.starts_with("dev: selection: entry 1 drawn as")
                    || l.starts_with("dev: selection: entry 1 built")
            })
            .collect();
        let [(at, first)] = taken[..] else {
            panic!("{fade}: entry 1 taken {} times: {stdout}", taken.len());
        };
        if first != "dev: selection: entry 1 drawn as prepared (1)" {
            assert_eq!(
                first, "dev: selection: entry 1 built, its preparation 1 not used: not named",
                "{fade}: {stdout}"
            );
            let started = find_from(&stdout, 0, "dev: scan: pass 1 started").expect(&stdout);
            assert!(
                stdout
                    .lines()
                    .take(at)
                    .skip(started)
                    .any(|l| l.starts_with("dev: selection: entry 1 revision ")
                        && l.ends_with(" names no prepared entry (1's rows differ)")),
                "{fade}: the preparation let go with no new generation after the pass began: {stdout}"
            );
        }
        assert_eq!(
            lines(&stdout, "dev: selection: entry 2 prepared for lifetime 2").len(),
            1,
            "{fade}: {stdout}"
        );
        assert!(
            lines(&stdout, "dev: selection: entry 2 not begun").is_empty(),
            "{fade}: {stdout}"
        );
        // With the fade, its notice came on a play frame and waited for
        // the first pass past the play.
        let deferred = find_from(
            &stdout,
            0,
            "dev: selection: a notice deferred in play is taken",
        );
        assert_eq!(deferred.is_some(), fade, "{stdout}");
        if let Some(at) = deferred {
            let begun = find_from(&stdout, 0, "dev: selection: entry 2 begun");
            assert_eq!(
                begun,
                find_from(&stdout, at, "dev: selection: entry 2 begun"),
                "{stdout}"
            );
        }
        assert_eq!(
            lines(&stdout, "dev: selection: entry 2 drawn as prepared (2)").len(),
            1,
            "{fade}: {stdout}"
        );
    }
}
