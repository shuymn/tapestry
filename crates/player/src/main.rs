//! The game executable.
//!
//! `tapestry play <chart.bms>` loads the settings and the chart, opens the
//! audio device and loads the sound bank, starts the input thread, then opens a
//! borderless fullscreen window whose render thread prepares the GPU resources,
//! and plays the chart until the player quits. The data root is
//! `%LOCALAPPDATA%\tapestry\` (design.md "Settings Files"); the commands that
//! do work log their loading and outcome to `logs\tapestry.log` in it
//! ([`log_file`]).
//!
//! `tapestry play --auto <chart.bms>` plays the chart by itself on the same
//! window, audio output and renderer (design.md "Autoplay"): the input that
//! hits every note is generated before the window opens and fed by an
//! input thread without Raw Input, its key sounds are scheduled with the
//! BGM, and nothing it plays is saved.

#[cfg(not(windows))]
compile_error!("player is Windows-only");

#[cfg(feature = "dev-tools")]
mod alloc_count;
#[cfg(all(test, feature = "dev-tools"))]
mod alloc_refusal;
mod app_clock;
mod args;
mod attempt_context;
mod audio_side;
mod background;
#[cfg(feature = "dev-tools")]
mod bank_witness;
mod bests;
mod bga;
mod chart_currency;
mod chart_images;
mod controls;
mod decision_side;
#[cfg(feature = "dev-tools")]
mod dev;
mod end_screen;
mod failures;
mod imports;
mod input_side;
mod keys;
mod loading_state;
mod loading_text;
mod log_file;
mod loudness;
mod measure;
#[expect(
    dead_code,
    reason = "parts of the media worker's host serve its tests alone"
)]
mod media_host;
mod menu_screen;
mod movie_frame;
mod movie_screen;
mod page_jobs;
mod play;
mod pointer;
mod power;
mod practice_page;
#[cfg(feature = "dev-tools")]
mod presentmon;
mod preview_graphs;
mod priority;
#[cfg(feature = "dev-tools")]
mod recording;
mod refresh_rate;
mod reimport;
mod render_report;
mod render_side;
mod replay_cache;
mod result_input;
mod result_present;
mod result_skin;
mod result_slots;
mod result_view;
mod retire_worker;
mod screens;
mod select;
mod selection;
mod selection_skin;
mod shelf;
mod song_preview;
mod sound_sets_disk;
mod start_gate;
mod state_clock;
mod system_sounds;
mod topmost;
mod tuning;
mod turntable;
mod ui_text;
mod window;

// The render crate's WARP helpers and its declarative, imported and
// rasterized-text skin fixtures, for the tests that drive a real menu
// screen or build skins.
#[cfg(test)]
#[path = "../../render/tests/font_support/mod.rs"]
mod font_support;
#[cfg(test)]
#[path = "../../render/tests/common/mod.rs"]
mod render_common;
#[cfg(test)]
#[path = "../../render/tests/decl_support/mod.rs"]
mod render_decl;
#[cfg(test)]
#[path = "../../render/tests/json_support/mod.rs"]
mod render_json;
#[cfg(test)]
#[path = "../../render/tests/outline_support/mod.rs"]
mod render_outline;
#[cfg(test)]
mod test_window;
#[cfg(all(test, feature = "dev-tools"))]
mod warp_turn;

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
#[cfg(feature = "dev-tools")]
use std::time::SystemTime;

use anyhow::Context as _;
use audio::{AudioEngine, BankLimits, MAX_VOICES, load_bank_at};
use bms_model::TimeUs;
use eval::ControlId;
use game::{
    AutoKeySounds, DataRoot, DeviceSettings, Loaded, Parts, SessionConfig, Settings, Tuning,
    save_settings,
};
use input::{
    AutoplayInput, Capture, ClockedThread, InputThread, Phase, QpcClock, SourceConfig, SourceSet,
    Waker,
};
use render::{AdapterChoice, RenderError, Renderer, Target};
use replay::{BuildProvenance, ReceiveMethod};

use crate::args::Command;
use crate::controls::Controls;
use crate::end_screen::{Hints, LoadTimes};
use crate::input_side::Mode;
use crate::measure::{AudioInfo, Measure, SOUND_QUEUE, STEP_QUEUE, StepSample};
use crate::menu_screen::MenuScreen;
use crate::play::PlayerRig;
use crate::render_side::{Extent, MakeScreen, NoFrames, RenderEnd, Screen, ScreenError, View};
use crate::select::MenuQueue;
use crate::tuning::{Delivered, LiveTuning, SettingsFiles};

/// READY before chart time 0 (design.md "Play Lifecycle").
const LEAD_IN: TimeUs = TimeUs(1_000_000);
/// Effects the render queue holds.
const EFFECTS: usize = 1 << 14;
/// Scheduled sound starts the audio engine keeps between two drains (one
/// engine step), which starts at most this many: none is lost.
const SCHEDULE_LOG: usize = audio::MAX_PENDING_STARTS;

fn main() -> ExitCode {
    // The clock reads 0 at the start of the process: load times count from
    // here unless the command sets something up first.
    let clock = QpcClock::start();
    // The transition probe (`TAPESTRY_LOOP_PROBE`), on from here if set.
    #[cfg(feature = "dev-tools")]
    crate::dev::loop_probe::init(clock);
    // The media session's losses as marks of that probe, and its launch
    // and probes as load stages.
    #[cfg(feature = "dev-tools")]
    crate::dev::observe_media();
    // A usage error is found before anything is opened, and exits 2.
    let command = match args::parse(std::env::args_os().skip(1)) {
        Ok(command) => command,
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::from(2);
        }
    };
    // Only a command that does work logs, from here on; without a data
    // root, the command reports that itself.
    if let Some(name) = logged(&command)
        && let Ok(root) = data_root()
    {
        log_file::start(&root.path().join("logs"), name);
    }
    // Render-side lines made on a thread with no reporter (the game
    // thread's) go to the log directly.
    render_report::set_direct(log_file::warn_line);
    let code = match command {
        Command::Version => {
            println!("tapestry {}", env!("CARGO_PKG_VERSION"));
            ExitCode::SUCCESS
        }
        #[cfg(feature = "dev-tools")]
        Command::Keys(k) => report(keys::run(clock, k.script)),
        #[cfg(not(feature = "dev-tools"))]
        Command::Keys(args::Keys {}) => report(keys::run(clock)),
        Command::Play(p) => play_command(p, clock),
        Command::Table(t) => report(table_command(t)),
        Command::Select(s) => report(select(s, clock)),
        #[cfg(feature = "dev-tools")]
        Command::DevToolsProbe => dev::probe(),
        #[cfg(feature = "dev-tools")]
        Command::Measure { chart, perfect } => report(measure_play(&chart, perfect, clock)),
        #[cfg(feature = "dev-tools")]
        Command::MeasureSelect => report(measure_select(clock)),
        #[cfg(feature = "dev-tools")]
        Command::Scenario(s) => report(dev::scenario::run(s, clock)),
        #[cfg(feature = "dev-tools")]
        Command::TestDevice(t) => report(dev::test_device::run(t)),
    };
    // The transition probe's marks, whatever the command, unless its run
    // printed them already (a scenario, before its transition record).
    #[cfg(feature = "dev-tools")]
    crate::dev::loop_probe::dump();
    code
}

/// The name the log gives `command`, or `None` for one that writes no log:
/// `--version` and the probe only print.
fn logged(command: &Command) -> Option<&'static str> {
    match command {
        Command::Version => None,
        #[cfg(feature = "dev-tools")]
        Command::DevToolsProbe | Command::TestDevice(_) => None,
        Command::Keys(_) => Some("keys"),
        Command::Play(_) => Some("play"),
        Command::Table(_) => Some("table"),
        Command::Select(_) => Some("select"),
        #[cfg(feature = "dev-tools")]
        Command::Measure { .. } | Command::MeasureSelect => Some("measure"),
        #[cfg(feature = "dev-tools")]
        Command::Scenario(_) => Some("scenario"),
    }
}

/// `tapestry play [--auto] <chart>`, with its development options.
fn play_command(p: args::Play, clock: QpcClock) -> ExitCode {
    let chart = p.chart;
    #[cfg(feature = "dev-tools")]
    let ran = launch(&chart, p.input, p.dev, clock, headless, play);
    #[cfg(not(feature = "dev-tools"))]
    let ran = play(&chart, p.input, None, clock, |_| {});
    report(ran)
}

/// What configures a play's rig from the development options (dev-tools).
#[cfg(feature = "dev-tools")]
type Tune = Box<dyn FnOnce(&mut PlayerRig<'_>)>;

/// Launches `play` of `chart` with its development options (dev-tools):
/// an input log or `--dev-headless` through `headless` ([`headless`] in
/// production), else the interactive play through `interactive`
/// ([`play`], keeping no presents). Both get the mid-chart start and the
/// same tuner ([`dev::Options::tune`]), so no option applies to one path
/// only.
#[cfg(feature = "dev-tools")]
fn launch<T>(
    chart: &Path,
    input: PlayInput,
    mut options: dev::Options,
    clock: QpcClock,
    headless: impl FnOnce(
        &Path,
        PlayInput,
        Option<TimeUs>,
        Option<PathBuf>,
        (u32, u32),
        QpcClock,
        Tune,
    ) -> T,
    interactive: impl FnOnce(&Path, PlayInput, Option<TimeUs>, QpcClock, bool, Tune) -> T,
) -> T {
    // A mid-chart start (`--dev-start`).
    let start = options.start;
    let scripted = options.headless || matches!(input, PlayInput::Script(..));
    let frames = options.frames.take();
    let size = options.size.unwrap_or(dev::DEFAULT_SIZE);
    // The window's startup bound (`--dev-render-timeout`).
    if let Some(bound) = options.render_timeout {
        window::set_startup_bound(bound);
    }
    let tune: Tune = Box::new(move |rig| options.tune(rig));
    if scripted {
        headless(chart, input, start, frames, size, clock, tune)
    } else {
        interactive(chart, input, start, clock, false, tune)
    }
}

/// `tapestry measure select` (dev-tools; the S7-07d gate): song
/// selection with the devices under a PresentMon capture, until it is
/// left; then each select and result screen lifetime's span is counted
/// against the capture by the rules a measured play's is
/// ([`presentmon::count_capture`]) and printed, a lifetime without the
/// evidence or the conditions as N/A.
#[cfg(feature = "dev-tools")]
fn measure_select(clock: QpcClock) -> anyhow::Result<()> {
    let exe = presentmon::locate(std::env::var_os(presentmon::ENV), std::env::var_os("PATH"))?;
    // The capture is of this process alone, by its id.
    let pid = std::process::id();
    let dir = data_root()?.path().join("measure");
    std::fs::create_dir_all(&dir).with_context(|| dir.display().to_string())?;
    let stamp = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let csv = dir.join(format!("{stamp}.select.presentmon.csv"));
    let log = dir.join(format!("{stamp}.select.presentmon.log"));
    println!(
        "measure: PresentMon {} into {}",
        exe.display(),
        csv.display()
    );
    let capture = presentmon::Capture::start(&exe, pid, &csv, &log)?;
    dev::measure_screens();
    let ran = select(
        args::Select {
            input: PlayInput::Devices,
            dev: dev::SelectOptions::default(),
        },
        clock,
    );
    let measured = dev::measured_screens();
    let stopped = capture.stop();
    ran?;
    stopped?;
    let text = std::fs::read_to_string(&csv).with_context(|| csv.display().to_string())?;
    let (frames, error) = presentmon::parse(&text, pid, |t| clock.from_qpc(t).0);
    if let Some(e) = error {
        return Err(anyhow::Error::new(e).context(csv.display().to_string()));
    }
    // Every present the run issued, the screens' predecessors and
    // successors included; none (N/A) once the log overflowed.
    let presents = (measured.presents_past == 0).then_some(measured.presents.as_slice());
    println!(
        "measure: {} presents logged, {} past the log",
        measured.presents.len(),
        measured.presents_past
    );
    // The game's side of the pairing, beside the capture.
    let log = dir.join(format!("{stamp}.select.presents.txt"));
    let text: String = measured.presents.iter().map(|t| format!("{t}\n")).collect();
    write_fresh(&log, &text)?;
    // The capture on the game's clock: present, displayed (or -1).
    let pm = dir.join(format!("{stamp}.select.capture.txt"));
    let text: String = frames
        .iter()
        .map(|f| format!("{} {}\n", f.present_us, f.display_us.unwrap_or(-1)))
        .collect();
    write_fresh(&pm, &text)?;
    // Each lifetime's present modes, the captured presents placed on the
    // game's clock as the spans are, at the shortest refresh measured.
    let lifetimes: Vec<(String, (i64, i64))> = measured
        .screens
        .iter()
        .map(|s| {
            let label = format!("{} lifetime {}", s.screen, s.lifetime);
            (label, dev::screen_span(s.presents, &measured.presents))
        })
        .collect();
    let period = measured.screens.iter().filter_map(|s| s.period_ns).min();
    let fullscreen = window::opens_fullscreen();
    print!(
        "{}",
        presentmon::mode_report(&frames, presents, period, &lifetimes, fullscreen)
    );
    for s in &measured.screens {
        let span = dev::screen_span(s.presents, &measured.presents);
        let counted = s.period_ns.map(|period| {
            presentmon::count_capture(&frames, span, presents, s.presentation, period)
        });
        println!(
            "measure: {} lifetime {}: span {}..{} us, presentation {:?}, period {:?} ns, frames past storage {}: {:?}",
            s.screen, s.lifetime, span.0, span.1, s.presentation, s.period_ns, s.past, counted
        );
    }
    Ok(())
}

/// Writes `text` to a new file at `path` in the data root, never through
/// a link there ([`game::create_fresh`]).
#[cfg(feature = "dev-tools")]
fn write_fresh(path: &Path, text: &str) -> anyhow::Result<()> {
    use std::io::Write as _;
    game::create_fresh(path)
        .and_then(|mut f| f.write_all(text.as_bytes()))
        .with_context(|| path.display().to_string())
}

/// `tapestry measure play [--perfect] <chart>` (dev-tools): one play
/// under a PresentMon capture, its counts added to each saved play's
/// `.measure.toml`; the run quits after the end screen shows (retry and
/// quit still work during the play). The devices play it, or with
/// `perfect` generated input that hits every note.
#[cfg(feature = "dev-tools")]
fn measure_play(chart: &Path, perfect: bool, clock: QpcClock) -> anyhow::Result<()> {
    let exe = presentmon::locate(std::env::var_os(presentmon::ENV), std::env::var_os("PATH"))?;
    // The capture is of this process alone, by its id.
    let pid = std::process::id();
    let dir = data_root()?.path().join("measure");
    std::fs::create_dir_all(&dir).with_context(|| dir.display().to_string())?;
    let stamp = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let csv = dir.join(format!("{stamp}.presentmon.csv"));
    let log = dir.join(format!("{stamp}.presentmon.log"));
    println!(
        "measure: PresentMon {} into {}",
        exe.display(),
        csv.display()
    );
    let capture = presentmon::Capture::start(&exe, pid, &csv, &log)?;
    // The capture's start waits for PresentMon to settle: the first load
    // runs from after it.
    let load_start = bms_model::TimeSource::now(&clock);
    let plays = play::MeasuredPlays::default();
    let kept = Arc::clone(&plays);
    // One play: the run quits once its end screen has shown.
    let input = if perfect {
        PlayInput::Perfect
    } else {
        PlayInput::Devices
    };
    let ran = play(chart, input, None, clock, true, move |rig| {
        rig.measured_plays = Some(kept);
        rig.load_start = load_start;
        rig.quit_after_end = Some(std::time::Duration::from_millis(300));
    });
    let stopped = capture.stop();
    ran?;
    stopped?;
    let text = std::fs::read_to_string(&csv).with_context(|| csv.display().to_string())?;
    let (frames, error) = presentmon::parse(&text, pid, |t| clock.from_qpc(t).0);
    if let Some(e) = error {
        return Err(anyhow::Error::new(e).context(csv.display().to_string()));
    }
    let plays = plays
        .lock()
        .map_err(|_| anyhow::anyhow!("the measured plays were lost"))?;
    let fullscreen = window::opens_fullscreen();
    for (record, fig) in plays.iter() {
        let lifetime = [(record.display().to_string(), (fig.span.0.0, fig.span.1.0))];
        print!(
            "{}",
            presentmon::mode_report(
                &frames,
                fig.present_times.as_deref(),
                fig.refresh_period_ns,
                &lifetime,
                fullscreen
            )
        );
        let Some(period) = fig.refresh_period_ns else {
            eprintln!("measure: no refresh rate for {}", record.display());
            continue;
        };
        let counted = presentmon::count_play(&frames, fig, period);
        println!(
            "measure: {}: presentmon {:?}, {:?} presents, {:?} never displayed",
            record.display(),
            counted.count,
            counted.presents,
            counted.never_displayed
        );
        let path = measure::measure_path(record);
        let mut toml = std::fs::read_to_string(&path).unwrap_or_default();
        toml.push_str(&presentmon::to_toml(&counted, fig, period));
        game::write_atomic(&path, toml.as_bytes()).with_context(|| path.display().to_string())?;
    }
    Ok(())
}

/// A run's outcome as its exit code: a failure prints [`diagnostic`], logs
/// it, and exits 1. The log's exit line is written here, the one exit of
/// every command that logs.
fn report(result: anyhow::Result<()>) -> ExitCode {
    // From here no record waits on a writer blocked in another thread.
    log_file::finishing();
    let code = match result {
        Ok(()) => 0,
        Err(e) => {
            let line = diagnostic(&e);
            eprintln!("{line}");
            log::error!("{line}");
            1
        }
    };
    log_file::finish(code);
    ExitCode::from(code)
}

/// A failure and each of its causes, once, on one line.
fn diagnostic(e: &anyhow::Error) -> String {
    format!("{e:#}")
}

fn table_command(command: args::Table) -> anyhow::Result<()> {
    let store = select::table_store(&data_root()?);
    let line = |t: &library::tables::Table| {
        format!(
            "{}  ({} levels, {} charts)",
            t.name,
            t.levels.len(),
            t.entries()
        )
    };
    match command {
        args::Table::Import { header, data } => {
            let imported = store.import(&header, data.as_deref())?;
            let done = if imported.replaced {
                "replaced"
            } else {
                "imported"
            };
            println!("{done} {}", line(&imported.table));
            if imported.skipped > 0 {
                println!(
                    "skipped {} entries without a 32-hex-digit md5 or a level",
                    imported.skipped
                );
            }
        }
        args::Table::List => {
            let loaded = store.load();
            for t in &loaded.tables {
                println!("{}", line(t));
            }
            for e in loaded.errors {
                eprintln!("{}", diagnostic(&e.into()));
            }
        }
        args::Table::Remove(name) => {
            store.remove(&name)?;
            println!("removed {name}");
        }
    }
    Ok(())
}

/// `%LOCALAPPDATA%\tapestry\`.
fn data_root() -> anyhow::Result<DataRoot> {
    let base = std::env::var_os("LOCALAPPDATA")
        .filter(|v| !v.is_empty())
        .context("LOCALAPPDATA is not set, so the data folder cannot be found")?;
    Ok(DataRoot::new(PathBuf::from(base).join("tapestry")))
}

/// The settings, writing `device.toml` with the default key config on the
/// first start.
fn settings(root: &DataRoot) -> anyhow::Result<Settings> {
    let device = root.device_settings();
    if !device.exists() {
        save_settings(&device, &DeviceSettings::default())
            .with_context(|| device.display().to_string())?;
    }
    let settings = Settings::load(root).with_context(|| root.path().display().to_string())?;
    ui_text::init(settings.player.language);
    Ok(settings)
}

/// How a session's input is received, chosen once from the command line.
/// It decides together the receive method, whether plays are saved and
/// the session's overrides (design.md "Autoplay").
#[derive(Debug)]
enum PlayInput {
    /// Raw Input from the devices, with the configured keys; plays are
    /// saved.
    Devices,
    /// Generated input that hits every note, with the built-in keys and an
    /// input offset of 0, its key sounds scheduled with the BGM; nothing
    /// is saved.
    Autoplay,
    /// An input log replayed as a script, with the configured keys, and
    /// the speed keys pressed on its keyboard as unrecorded packets the
    /// adjustment tap observes; plays are saved (dev-tools).
    #[cfg(feature = "dev-tools")]
    Script(dev::ScriptInput),
    /// Autoplay's generated input, keys and planning, with key sounds sent
    /// from judgments; plays are saved: the perfect measurement
    /// (dev-tools).
    #[cfg(feature = "dev-tools")]
    Perfect,
}

/// Settings, the chart through ingestion and the transform, and the
/// session's fixed choices, as `input` decides them.
fn load(chart: &Path, input: &PlayInput) -> anyhow::Result<Loaded> {
    let root = data_root()?;
    let settings = settings(&root)?;
    let (receive, parts, autoplay) = match input {
        PlayInput::Devices => (
            ReceiveMethod::RawInput,
            Parts::standard(&root, &settings.player),
            None,
        ),
        PlayInput::Autoplay => (
            ReceiveMethod::Scripted,
            Parts::unsaved(&settings.player),
            Some(AutoKeySounds::Scheduled),
        ),
        #[cfg(feature = "dev-tools")]
        PlayInput::Script(..) => (
            ReceiveMethod::Scripted,
            Parts::standard(&root, &settings.player),
            None,
        ),
        #[cfg(feature = "dev-tools")]
        PlayInput::Perfect => (
            ReceiveMethod::Scripted,
            Parts::standard(&root, &settings.player),
            Some(AutoKeySounds::Judged),
        ),
    };
    let config = session_config(receive, autoplay);
    #[cfg(feature = "dev-tools")]
    let (config, parts) = match input {
        PlayInput::Script(dev::ScriptInput {
            seed: Some(seed), ..
        }) => (
            SessionConfig {
                seed: *seed,
                ..config
            },
            Parts {
                seeds: Box::new(game::FixedSeeds::new(seed.wrapping_add(1))),
                ..parts
            },
        ),
        _ => (config, parts),
    };
    let loaded = Loaded::load(root, settings, chart, config, parts)
        .with_context(|| chart.display().to_string())?;
    let warnings = loaded.warnings();
    log::info!("loaded {} ({} warnings)", chart.display(), warnings.len());
    log_file::warnings("chart", warnings.iter());
    log_file::missing_sounds(
        loaded
            .chart()
            .sounds
            .iter()
            .filter(|s| s.path.is_none())
            .map(|s| s.name.as_str()),
    );
    Ok(loaded)
}

/// The session's fixed choices: how input is received, and autoplay's.
fn session_config(receive: ReceiveMethod, autoplay: Option<AutoKeySounds>) -> SessionConfig {
    // The first attempt's seed from the run's generator (design.md "Seeds
    // per Attempt"), as `tapestry play` takes it at its choice; with
    // selection each chart's is taken again at its choice. It is recorded.
    let seed = game::SeedSource::take(&mut game::RunSeeds);
    SessionConfig {
        lead_in: LEAD_IN,
        step: TimeUs(1_000),
        start: TimeUs(0),
        effects: EFFECTS,
        seed,
        // Plays run at 1× until the practice screen chooses a speed.
        speed: bms_model::Speed::NORMAL,
        app_version: env!("CARGO_PKG_VERSION").to_owned(),
        provenance: if cfg!(feature = "dev-tools") {
            BuildProvenance::Development
        } else {
            BuildProvenance::Production
        },
        receive,
        autoplay,
    }
}

/// The source set: up to 16 devices kept, 8 taking part in a play.
fn source_config() -> SourceConfig {
    SourceConfig {
        max_devices: 16,
        max_sources: 8,
        max_held: 32,
        queue_capacity: 4_096,
        max_arrivals: 16,
    }
}

fn sources() -> SourceSet {
    SourceSet::new(source_config()).expect("8 sources are within the limit")
}

/// Has the configured controller's axes bound to lanes filtered in the mode
/// `device.toml` sets for them, when it sets one, so what is recorded and
/// what the menu sees are the reports their conversion uses.
fn axis_mode(sources: &mut SourceSet, device: &game::DeviceSettings) {
    let (Some(product), Some(relative)) = (device.controller_device, device.scratch.relative)
    else {
        return;
    };
    let axes = device
        .controller
        .lanes
        .iter()
        .map(|k| ControlId(k.control))
        .filter(|&c| input::hid::is_axis(c))
        .collect();
    sources.set_axis_mode(product.into(), axes, relative);
}

/// A loaded session and what its input side starts with.
struct Prepared {
    loaded: Loaded,
    /// How the input thread feeds each play.
    mode: Mode,
    /// The source set the input thread keeps.
    sources: SourceSet,
    /// The audio schedule, when it is not the chart's BGM (autoplay).
    schedule: Option<Vec<audio::ScheduledSound>>,
    /// The controls every keyboard records, when they are not the key
    /// config's (autoplay).
    keyboard: Option<Vec<ControlId>>,
}

/// Loads the session `input` chooses and makes what its input side
/// starts with. Autoplay's input and schedule are made here, before
/// anything opens; a chart over the recording budget is refused here. With
/// `start`, every play is a mid-chart start from that time of the chart's
/// 1× time to its end (design.md "Mid-Chart Start and Section Repeat"),
/// refused here, before any thread starts, when the practice refuses it.
fn prepare(chart: &Path, input: &PlayInput, start: Option<TimeUs>) -> anyhow::Result<Prepared> {
    let mut loaded = load(chart, input)?;
    if let Some(start) = start {
        let practice = game::mid_chart_start(
            loaded.chart(),
            loaded.config().speed,
            loaded.preset(),
            start,
        );
        loaded
            .set_practice(Some(practice))
            .with_context(|| format!("a mid-chart start at {} ms", start.0 / 1_000))?;
    }
    match input {
        PlayInput::Devices => Ok(Prepared {
            loaded,
            mode: Mode::Clock,
            sources: sources(),
            schedule: None,
            keyboard: None,
        }),
        PlayInput::Autoplay => generated(loaded, chart),
        #[cfg(feature = "dev-tools")]
        PlayInput::Perfect => {
            println!("input: generated, every note hit on time (perfect measurement)");
            generated(loaded, chart)
        }
        #[cfg(feature = "dev-tools")]
        PlayInput::Script(input) => {
            let script = dev::script(&input.log, &input.speed)?;
            let loading = dev::loading_script(&input.log, &input.loading)?;
            let script = input_side::Script {
                log: script.clone(),
                current: script,
                sources: source_config(),
                loading,
            };
            Ok(Prepared {
                loaded,
                mode: Mode::Script(Box::new(script)),
                sources: sources(),
                schedule: None,
                keyboard: None,
            })
        }
    }
}

/// The session of generated input (autoplay, the perfect measurement): its
/// input, audio schedule and recorded controls, made before anything opens.
fn generated(loaded: Loaded, chart: &Path) -> anyhow::Result<Prepared> {
    let made = loaded
        .autoplay()
        .with_context(|| chart.display().to_string())?;
    let config = SourceConfig {
        queue_capacity: made.queue_capacity(),
        ..source_config()
    };
    Ok(Prepared {
        loaded,
        mode: Mode::Autoplay(AutoplayInput::new(made.events)),
        sources: SourceSet::new(config).expect("8 sources are within the limit"),
        schedule: Some(made.schedule),
        keyboard: Some(made.recorded),
    })
}

/// Loads the bank at the output's rate and hands the engine, playing
/// `schedule` or else the session's ([`Loaded::audio_schedule`]: a round's,
/// or the chart's BGM), to the audio thread, which keeps it silent until
/// the first play; with the plays' gain, measured now (design.md
/// "Algorithms", per-chart volume normalization: without a library each
/// load measures, and nothing is stored). A close cancels the measurement.
fn start_engine(
    loaded: &Loaded,
    schedule: Option<Vec<audio::ScheduledSound>>,
    audio: audio_side::AudioThread,
    opened: audio_side::Opened,
    probe: rtrb::Producer<game::AudioProbe>,
    controls: &Controls,
) -> anyhow::Result<(audio_side::AudioLink, audio::Gain)> {
    let chart = loaded.chart();
    // At the speed the chart was loaded at, so the sounds keep its real time.
    let reuse = audio::Reuse::fresh(
        opened.rate,
        loaded.config().speed,
        crate::selection::stamp_sound,
    );
    let bank = audio::load_bank_reusing(
        chart,
        &BankLimits::default(),
        &reuse,
        &|_, _| {},
        &|| false,
        &audio::FullWidth,
    )
    .context("the sounds cannot be loaded")?;
    log_file::warnings("sounds", bank.warnings().iter().map(|w| format!("{w:?}")));
    let bank = Arc::new(bank);
    let name = shelf::file_name(loaded.path());
    let mut host = PlayHost {
        loaded,
        rate: opened.rate,
        controls,
    };
    let gain = loudness::unstored_gain(chart, &bank, &name, &mut host);
    let mut engine = AudioEngine::with_schedule(
        bank,
        schedule.unwrap_or_else(|| loaded.audio_schedule()),
        opened.rate,
        opened.period,
        MAX_VOICES,
        SCHEDULE_LOG,
    )
    .context("the audio engine cannot start")?;
    loaded.settings().device.apply_to(&mut engine);
    Ok((audio.start(engine, probe), gain))
}

/// What `tapestry play`'s load lends its loudness measurement: the 1×
/// chart and bank for a chart at another speed, and the close or the quit
/// key as its cancel.
struct PlayHost<'a> {
    loaded: &'a Loaded,
    rate: u32,
    controls: &'a Controls,
}

impl loudness::Host for PlayHost<'_> {
    fn at_normal(&mut self) -> anyhow::Result<(bms_model::Chart, Arc<audio::SoundBank>)> {
        let chart = self.loaded.chart_at(bms_model::Speed::NORMAL)?;
        let bank = load_bank_at(
            &chart,
            self.rate,
            bms_model::Speed::NORMAL,
            &BankLimits::default(),
        )?;
        Ok((chart, Arc::new(bank)))
    }

    fn measuring(&mut self, _name: &str) {}

    fn cancelled(&mut self) -> bool {
        self.controls.quitting() || self.controls.leaving()
    }
}

/// What restores the rounds of a practice set up at load: the engine's
/// seek source and the rounds' schedule, the one the engine was started
/// with; `None` for full plays.
fn restorer(loaded: &Loaded, rig: &PlayerRig<'_>) -> Option<game::Restorer> {
    loaded
        .section()
        .map(|_| game::Restorer::new(rig.audio.control.seek_source(), loaded.audio_schedule()))
}

/// The measurement's queues: logic steps and key sounds to the render
/// thread's [`Measure`].
struct Probes {
    steps: (rtrb::Producer<StepSample>, rtrb::Consumer<StepSample>),
    sounds: (
        rtrb::Producer<game::AudioProbe>,
        rtrb::Consumer<game::AudioProbe>,
    ),
}

impl Probes {
    fn new() -> Self {
        Self {
            steps: rtrb::RingBuffer::new(STEP_QUEUE),
            sounds: rtrb::RingBuffer::new(SOUND_QUEUE),
        }
    }
}

/// The render thread's measurement of each play.
fn measure(
    clock: QpcClock,
    refresh_mhz: Option<u32>,
    opened: audio_side::Opened,
    steps: rtrb::Consumer<StepSample>,
    sounds: rtrb::Consumer<game::AudioProbe>,
    controls: &Controls,
) -> Measure {
    let audio = AudioInfo {
        period_us: i64::from(opened.period) * 1_000_000 / i64::from(opened.rate.max(1)),
        queued_periods: opened.queued_periods,
    };
    Measure::new(
        clock,
        refresh_mhz,
        Some(audio),
        steps,
        sounds,
        Arc::clone(controls.overlay()),
    )
}

/// Presents a play of `chart` can issue, with room to spare, at
/// `refresh_mhz` (1 kHz when unknown): READY, the chart to its last
/// long note end or BGM event, a tail of 15 s, a quarter more.
#[cfg(feature = "dev-tools")]
fn presents_of(chart: &bms_model::Chart, lead_in: TimeUs, refresh_mhz: Option<u32>) -> usize {
    let last = chart
        .lanes
        .iter()
        .flatten()
        .map(bms_model::Note::end)
        .chain(chart.bgm.iter().map(|b| b.time))
        .max()
        .unwrap_or(TimeUs(0));
    let us = u64::try_from(lead_in.0 + last.0 + 15_000_000).unwrap_or(0);
    let mhz = u64::from(refresh_mhz.unwrap_or(1_000_000));
    usize::try_from(us * mhz / 1_000_000_000 * 5 / 4).unwrap_or(usize::MAX)
}

/// The frames' inputs.
fn view() -> View {
    View { effects: EFFECTS }
}

/// The controls, with the settings keys starting from the loaded values,
/// waking the calling thread: the game thread. The quit key is taken once
/// by the play or result it arrives in, with or without selection: in a
/// play's READY state it leaves the chart, while the chart plays it ends the
/// play on its result, after completion it skips the tail to the result
/// (design.md "Play Lifecycle", "Audio tail"); only closing the window
/// latches quitting.
fn controls(s: &Settings, clock: QpcClock) -> Arc<Controls> {
    let tuning = LiveTuning::new(Tuning::of(s)).with_loaded_volumes(&s.device);
    let controls = Controls::with_tuning(clock, Arc::new(tuning));
    controls.quit_leaves();
    controls.set_quit_hold(s.player.controls.quit_hold_us());
    controls.set_game(std::thread::current());
    Arc::new(controls)
}

/// The started threads' ends the rig holds.
struct Threads {
    input: input_side::InputLink,
    audio: audio_side::AudioLink,
    render: render_side::RenderLink,
    /// Where each logic step's measurement goes.
    steps: rtrb::Producer<StepSample>,
}

/// Installs the adjustments in `rig` (design.md "Play Adjustments"): the
/// bindings of `settings`'s key configs planned for the tap, the driver
/// with the player's options and the display offset, its snapshots handed
/// to the render thread, and the tap with its start gate to the input
/// thread. In an autoplay session F1 and F2 come from the window
/// ([`Controls::set_window_keys`]), as no keyboard reaches the tap.
///
/// # Errors
///
/// What the plan refuses of the bindings (more controls than the tap
/// takes), or what the tap refuses.
fn install_adjustments(rig: &mut PlayerRig<'_>, settings: &Settings) -> anyhow::Result<()> {
    let device = &settings.device;
    let keys = game::KeyConfigs::from(device);
    let config = game::AdjustmentConfig::of(device);
    // A wrapping axis steps by its revolution; any other by the quantum
    // `device.toml` sets.
    let quantum = config
        .counts_per_step
        .and_then(game::adjustment::AxisQuantum::per_step);
    let plan = config.plan(&keys, quantum, device.scratch.wrap)?;
    let options = settings.player.options()?;
    let (driver, mut tap, reader) =
        game::AdjustDriver::new(&plan, options, rig.controls.tuning().display_offset_us())?;
    if rig.autoplay {
        let number = |code: u32| {
            plan.bindings
                .controls
                .iter()
                .find(|(c, _)| *c == input::TapControl::Key(eval::ControlId(code)))
                .map(|&(_, n)| n)
        };
        let [f1, f2] = game::SPEED_KEYS;
        let (keys, receiver) = input::window_keys();
        tap.set_window_keys(receiver, [number(f1), number(f2)]);
        rig.controls.set_window_keys(keys);
    }
    rig.panels = Some(tap.panel_level());
    rig.render.presentation(reader);
    let gate = crate::start_gate::PlayerGate::install(&rig.input, tap);
    rig.failures
        .install(driver.failure_cell(), gate.stall_flag());
    rig.gate = Some(gate);
    rig.adjust = Some(driver);
    Ok(())
}
/// The BGA setting of `settings` fixed for a session that plays by itself
/// when `autoplay`.
fn bga_session(settings: &Settings, autoplay: bool) -> game::BgaSession {
    game::BgaSession {
        settings: settings.player.bga,
        autoplay,
    }
}

/// The game thread's rig around the started threads, for plays under
/// `root` with `settings`, by generated input when `autoplay`.
fn rig<'a>(
    root: &DataRoot,
    settings: &Settings,
    autoplay: bool,
    threads: Threads,
    controls: &'a Controls,
    clock: QpcClock,
) -> anyhow::Result<PlayerRig<'a>> {
    let Threads {
        input,
        audio,
        render,
        steps,
    } = threads;
    let device = &settings.device;
    #[cfg(test)]
    let audio_lost = std::sync::Arc::<std::sync::atomic::AtomicBool>::default();
    let failures = failures::Failures::new(
        input.failure_handle(),
        audio.control.failure_probe(),
        #[cfg(test)]
        std::sync::Arc::clone(&audio_lost),
    );
    let chart_images = crate::chart_images::ChartImageWorker::new(render.chart_generation());
    let bga = crate::bga::BgaWorker::new(render.bga_generation(), render.bga_publisher());
    #[cfg(feature = "dev-tools")]
    game::coord::observe_jobs(crate::dev::job_stage);
    // The loading waits serve the images' work a step left.
    let served = chart_images.clone();
    controls.serve_images(crate::controls::ImageService(Box::new(move || {
        served.service();
    })));
    let song_preview = song_preview::SongPreview::new(audio.rate);
    let mut rig = PlayerRig {
        failures,
        input,
        audio,
        render,
        skin: render_side::SkinState::Ready,
        pending: None,
        reimport: crate::reimport::Reimport::default(),
        early: None,
        machine: &crate::priority::System,
        chart_images,
        bga,
        play_chart: None,
        selection_chart: false,
        controls,
        clock,
        recorded: input_side::Recorded {
            keyboard: device.keyboard.recorded(),
            controller: device.controller.recorded(),
            controller_device: device.controller_device.map(Into::into),
            scratch: device.scratch,
        },
        gauge: settings.player.displayed_gauge,
        autoplay,
        replay_slots: game::ReplaySlots::new(root.replays(), sound_sets_disk::link_count),
        slots: crate::result_slots::ResultSlots::default(),
        playback: None,
        bga_session: bga_session(settings, autoplay),
        play_states: game::PlayStates::default(),
        input_offset_us: device.input_offset_us,
        files: SettingsFiles::new(root.clone(), settings.clone()),
        seen: Delivered::default(),
        shown_speed: end_screen::SpeedLine::default(),
        end_page: None,
        screen_load_failure: None,
        hints: Hints::new(device.keyboard.retry, device.keyboard.quit),
        result_input: result_input::ResultInput::new(Arc::new(MenuQueue::default()), None)
            .sharing(controls.takeover_mark()),
        viewed: None,
        evaluated: 0,
        #[cfg(feature = "dev-tools")]
        result_script: None,
        load_start: TimeUs(0),
        ready_figure_due: false,
        pending_retry: None,
        window: None,
        cursor: None,
        retry_from: None,
        state_clock: state_clock::StateClock::default(),
        result_retries: play::ResultRetries::default(),
        times: LoadTimes::default(),
        ready_state_at: None,
        origin: None,
        #[cfg(feature = "dev-tools")]
        attempt: None,
        declared: crate::render_side::Declared::default(),
        committed: None,
        steps,
        steps_dropped: 0,
        figures: None,
        interval: None,
        generation: 0,
        queue: game::QueueChoice::new(device.queued_periods),
        queue_most: None,
        queued_now: None,
        queue_line: None,
        #[cfg(feature = "dev-tools")]
        measured_plays: None,
        #[cfg(feature = "dev-tools")]
        scenario: None,
        lead_in: LEAD_IN,
        restorer: None,
        restore: None,
        restore_at: None,
        in_play: false,
        fade_hold: None,
        fade_result: false,
        #[cfg(feature = "dev-tools")]
        held_layout: None,
        #[cfg(feature = "dev-tools")]
        fade_layout_held: dev::fade_layout_held(),
        #[cfg(feature = "dev-tools")]
        quit_after_end: None,
        #[cfg(feature = "dev-tools")]
        end_shown: None,
        #[cfg(feature = "dev-tools")]
        auto_retries: 0,
        #[cfg(feature = "dev-tools")]
        loading_script: false,
        #[cfg(feature = "dev-tools")]
        adjust_in_play: Vec::new(),
        #[cfg(feature = "dev-tools")]
        speed_in_play: Vec::new(),
        #[cfg(feature = "dev-tools")]
        adjust_at: TimeUs(0),
        #[cfg(feature = "dev-tools")]
        adjust_on_end: Vec::new(),
        selection: None,
        gain: audio::Gain::HEADROOM,
        gate: None,
        adjust: None,
        panels: None,
        result_skin: crate::result_skin::ResultSkin::default(),
        result_chart: None,
        prep: None,
        accepted_at_o1: None,
        accepted_focus: None,
        preps: 0,
        presenter: crate::result_present::Presenter::default(),
        result_labels: None,
        result_withdrawn: false,
        pages_ticket: None,
        cutoff_asked: false,
        result_facts: None,
        result_offset: None,
        result_leaving: false,
        result_entry: None,
        #[cfg(feature = "dev-tools")]
        views_shown: 0,
        result_outro: None,
        decision_claim: None,
        preload_claim: None,
        #[cfg(feature = "dev-tools")]
        probe_ready: None,
        #[cfg(test)]
        relooked: std::sync::Arc::default(),
        #[cfg(test)]
        result_started: std::sync::Arc::default(),
        #[cfg(test)]
        after_present: None,
        #[cfg(test)]
        park_probe: std::sync::Arc::default(),
        #[cfg(all(test, feature = "dev-tools"))]
        audio_lost,
        #[cfg(test)]
        opening_gates: std::sync::Arc::default(),
        #[cfg(test)]
        result_gate: std::sync::Arc::default(),
        #[cfg(test)]
        rebuilds: std::sync::Arc::default(),
        #[cfg(test)]
        ended_plays: Vec::new(),
        #[cfg(test)]
        ended_closings: Vec::new(),
        system_sounds: None,
        system_notices: Arc::default(),
        song_preview,
        #[cfg(test)]
        system_polls_in_play: 0,
    };
    install_adjustments(&mut rig, settings)
        .context("the adjustment controls cannot be installed")?;
    // What a selection skin shows of the settings keys, read each frame.
    rig.render.tuning(Arc::clone(controls.tuning()));
    // A decision takeover wakes the game thread, as `Controls::wake_game`.
    if let Some(game) = controls.game_thread() {
        rig.render.set_game_wake(Arc::new(move || game.unpark()));
    }
    // Last, so no later step of the rig fails with the worker started; the
    // startup pick is admitted here, on both launch paths.
    rig.system_sounds = Some(system_sounds(
        root,
        settings,
        &mut rig.audio,
        &rig.system_notices,
    ));
    Ok(rig)
}

/// The run's system sounds (design.md "Audio", system sounds): their
/// worker started and the startup pick admitted, decoded at the output's
/// rate. Each line they name for the player is logged and kept in
/// `notices` for selection's notice line; each line only for the log is
/// logged.
fn system_sounds(
    root: &DataRoot,
    settings: &Settings,
    audio: &mut audio_side::AudioLink,
    notices: &Arc<std::sync::Mutex<Vec<String>>>,
) -> system_sounds::SystemSounds {
    #[cfg_attr(not(test), expect(unused_mut, reason = "a test arms the setup"))]
    let mut setup =
        system_sounds::Setup::new(root.clone(), settings.player.sounds.clone(), audio.rate);
    let theirs = Arc::clone(notices);
    #[cfg_attr(not(test), expect(unused_mut, reason = "a test arms the hooks"))]
    let mut hooks = system_sounds::Hooks {
        say: Box::new(move |line| {
            println!("{line}");
            log::warn!("{line}");
            theirs
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push(line.to_owned());
        }),
        log: Box::new(|line| {
            println!("{line}");
            log::info!("{line}");
        }),
        clock: Arc::new(system_sounds::RealClock),
        spawn: system_sounds::spawn_worker,
    };
    #[cfg(test)]
    system_sounds::take_armed(&mut setup, &mut hooks);
    system_sounds::SystemSounds::new(&mut audio.control, setup, hooks)
}

/// Opens the window, then starts the input thread, and checks that the
/// keyboards' Raw Input registration targets the input thread.
///
/// The order matters: winit registers keyboards to its own window when its
/// event loop is built, and `listen_device_events(Never)` then removes the
/// keyboard registration. Registration is per process, so the input
/// thread must register after both, or it would receive nothing.
///
/// # Errors
///
/// Why the window or the input thread cannot start, or a registration
/// that does not target the input thread.
#[expect(
    clippy::too_many_arguments,
    reason = "each is one part of the startup the order above needs"
)]
fn open_window_and_input(
    controls: &Arc<Controls>,
    clock: QpcClock,
    sources: SourceSet,
    capture: Capture,
    waker: &Waker,
    wake: impl FnMut(&mut SourceSet, TimeUs) -> Phase + Send + 'static,
    keys: (Option<u32>, Option<u32>),
    monitor: Option<String>,
    menu: Option<(Arc<MenuQueue>, Arc<pointer::PointerShared>)>,
) -> anyhow::Result<(window::WindowThread, window::Surface, InputThread)> {
    let (menu, pointer) = menu.map_or_else(|| (None, Arc::default()), |(m, p)| (Some(m), p));
    let (window_thread, surface) =
        window::open(Arc::clone(controls), keys.0, keys.1, monitor, menu, pointer)?;
    let input = InputThread::spawn(clock, sources, capture, waker, wake);
    let input = match input {
        Ok(i) => i,
        Err(e) => {
            window_thread.close();
            return Err(anyhow::Error::new(e).context("input"));
        }
    };
    if input::keyboard_target() != Some(input.receiver()) {
        window_thread.close();
        anyhow::bail!("input: keyboards are not registered to the input thread");
    }
    println!("input: keyboard Raw Input targets the input thread's window");
    Ok((window_thread, surface, input))
}

/// Opens the window, then starts the clocked input thread (autoplay),
/// which registers no Raw Input.
///
/// # Errors
///
/// Why the window or the input thread cannot start.
#[expect(
    clippy::too_many_arguments,
    reason = "each is one part of the startup, as in `open_window_and_input`"
)]
fn open_window_and_clocked(
    controls: &Arc<Controls>,
    clock: QpcClock,
    sources: SourceSet,
    waker: &Waker,
    wake: impl FnMut(&mut SourceSet, TimeUs) -> Phase + Send + 'static,
    keys: (Option<u32>, Option<u32>),
    monitor: Option<String>,
    menu: Option<(Arc<MenuQueue>, Arc<pointer::PointerShared>)>,
) -> anyhow::Result<(window::WindowThread, window::Surface, ClockedThread)> {
    let (menu, pointer) = menu.map_or_else(|| (None, Arc::default()), |(m, p)| (Some(m), p));
    let (window_thread, surface) =
        window::open(Arc::clone(controls), keys.0, keys.1, monitor, menu, pointer)?;
    match ClockedThread::spawn(clock, sources, waker, wake) {
        Ok(input) => Ok((window_thread, surface, input)),
        Err(e) => {
            window_thread.close();
            Err(anyhow::Error::new(e).context("input"))
        }
    }
}

/// The menus' input, the same in both launch paths: the window's queue,
/// which the window fills and the select and result screens read (one
/// queue, returned for the window), and the configured controller's lane
/// controls as menu events, tapped from `sources`; no controller without a
/// configured one, and none for autoplay, which receives no device.
fn menu_input(
    device: &game::DeviceSettings,
    autoplay: bool,
    sources: &mut SourceSet,
    tuning: &Arc<tuning::LiveTuning>,
) -> (Arc<MenuQueue>, result_input::ResultInput) {
    let bindings = select::menu_bindings(
        &device.controller,
        device.controller_device.map(Into::into),
        &device.scratch,
    )
    .filter(|_| !autoplay);
    let pad = bindings.map(|b| {
        let (mut tap, receiver) = input::menu_queue(b);
        // Each event stamped with the ingress word as it is sent.
        tap.set_activity(Arc::clone(tuning.activity()));
        sources.set_menu(tap);
        receiver
    });
    let menu = Arc::new(MenuQueue::gated(Arc::clone(tuning)));
    (Arc::clone(&menu), result_input::ResultInput::new(menu, pad))
}

/// The game: WASAPI and a window, with the devices' input through Raw
/// Input, or generated input on a clocked input thread (autoplay). The
/// result screen takes the window's keys and the controller's menu events
/// as with selection.
fn play(
    chart: &Path,
    input: PlayInput,
    start: Option<TimeUs>,
    clock: QpcClock,
    #[cfg(feature = "dev-tools")] keep_presents: bool,
    tune: impl FnOnce(&mut PlayerRig<'_>),
) -> anyhow::Result<()> {
    #[cfg(feature = "dev-tools")]
    alloc_count::tag(alloc_count::Tag::Logic);
    let Prepared {
        mut loaded,
        mode,
        sources,
        schedule,
        keyboard,
    } = prepare(chart, &input, start)?;
    let controls = controls(loaded.settings(), clock);
    let waker = Waker::new().context("input")?;
    let _suspend = power::SuspendWatch::register(Arc::clone(&controls))?;
    let (audio, opened) = audio_side::spawn(
        move || -> Result<_, audio::WasapiError> {
            let out = audio::WasapiShared::open(clock)?;
            let most = out.grant().max_queue_periods;
            Ok((out, Some(most)))
        },
        |_| {},
    )?;
    let probes = Probes::new();
    let (audio, gain) = start_engine(&loaded, schedule, audio, opened, probes.sounds.0, &controls)?;
    controls.set_latch(sources.gate().handle());
    controls.set_waker(waker.clone());
    let raw_input = matches!(mode, Mode::Clock);
    let (mut hook, input) = input_side::link(Arc::clone(&controls), mode, waker.clone());
    let device = &loaded.settings().device;
    let mut sources = sources;
    if raw_input {
        axis_mode(&mut sources, device);
    }
    let (menu, menus) = menu_input(device, !raw_input, &mut sources, controls.tuning());
    let keys = (device.keyboard.retry, device.keyboard.quit);
    let monitor = device.monitor.clone();
    let wake = move |s: &mut SourceSet, now| {
        #[cfg(feature = "dev-tools")]
        alloc_count::tag(alloc_count::Tag::Input);
        hook.wake(s, now)
    };
    let started = if raw_input {
        open_window_and_input(
            &controls,
            clock,
            sources,
            Capture::new(),
            &waker,
            wake,
            keys,
            monitor,
            Some((Arc::clone(&menu), Arc::default())),
        )
        .map(|(w, s, t)| (w, s, InputThreads::raw(t)))
    } else {
        open_window_and_clocked(
            &controls,
            clock,
            sources,
            &waker,
            wake,
            keys,
            monitor,
            Some((Arc::clone(&menu), Arc::default())),
        )
        .map(|(w, s, t)| (w, s, InputThreads::clocked(t)))
    };
    let (window_thread, surface, inputs) = match started {
        Ok(started) => started,
        Err(e) => {
            audio.exit();
            return Err(e);
        }
    };
    // The startup cause probe, when asked for (dev-tools).
    #[cfg(feature = "dev-tools")]
    dev::configure_probe(surface.hwnd());
    let link = window_thread.link();
    let media = movie_screen::MediaHub::new(loaded.root().path());
    let make = window_make(
        surface,
        window_thread.extent(),
        move |target| {
            Renderer::new(target, AdapterChoice::HighPerformance).map(|mut r| {
                // The uploader's slice on the render thread's clock.
                r.set_slice_clock(Arc::new(clock));
                r
            })
        },
        move |r, _| {
            let screen = MenuScreen::new(r, None)
                .with_sink(Box::new(link.clone()))
                .with_media(Arc::clone(&media));
            Ok(Box::new(screen) as Box<dyn Screen>)
        },
    );
    #[cfg_attr(not(feature = "dev-tools"), allow(unused_mut))]
    let mut measure = measure(
        clock,
        surface.refresh_mhz,
        opened,
        probes.steps.1,
        probes.sounds.1,
        &controls,
    );
    #[cfg(feature = "dev-tools")]
    if keep_presents {
        let lead_in = loaded.config().lead_in;
        measure.keep_presents(presents_of(loaded.chart(), lead_in, surface.refresh_mhz));
    }
    let shown = window_thread.shown();
    let render = render_side::spawn_until(
        make,
        Some(Arc::new(loaded.chart().clone())),
        loaded.section().cloned(),
        clock,
        view(),
        measure,
        Box::new(NoFrames),
        shown.deadline(),
        quitting(&controls),
    );
    let render = match render {
        Ok(r) => r,
        Err(e) => {
            audio.exit_by(shown.deadline());
            return render_not_started(window_thread, inputs, e);
        }
    };
    render.follow(&window_thread.extent());
    if let Err(end) = wait_ready(&shown, &controls, &render) {
        return end_startup(
            end,
            shown.deadline(),
            inputs,
            |by| audio.exit_by(by),
            |by| render.exit_by(by),
            |rendered, by| window_thread.close_by(rendered, by),
        );
    }
    let threads = Threads {
        input,
        audio,
        render,
        steps: probes.steps.0,
    };
    let autoplay = loaded.config().autoplay.is_some();
    let mut rig = rig(
        loaded.root(),
        loaded.settings(),
        autoplay,
        threads,
        &controls,
        clock,
    )?;
    if let Some(keyboard) = keyboard {
        rig.recorded.keyboard = keyboard;
    }
    rig.window = Some(window_thread.shown());
    rig.cursor = Some(window_thread.cursor());
    rig.restorer = restorer(&loaded, &rig);
    rig.gain = gain;
    rig.result_input = menus.sharing(rig.controls.takeover_mark());
    rig.queue_most = opened.most_queued_periods;
    tune(&mut rig);
    let ran = skins_then_chart(&mut loaded, &mut rig);
    #[cfg(feature = "dev-tools")]
    let script_failed = result_script_failure(&rig);
    let ended = rig.shut_down();
    report_render_end(&ended.rendered);
    window_thread.close_after(ended.rendered.released());
    inputs.detach();
    ran?;
    ended.page?;
    #[cfg(feature = "dev-tools")]
    if let Some(why) = script_failed {
        anyhow::bail!("dev: the result script failed: {why}");
    }
    panicked(&ended.rendered)
}

/// The factory of a window's screen, for `play` and song selection: each
/// build makes its renderer through `renderer` on the window's newest
/// client size (`extent`, else the size it was made at), so a startup
/// build made again after a refused configure takes the size the window
/// has then; with no client area it refuses with
/// [`RenderError::NoArea`], which the startup builds again once more
/// (design.md "Showing the window"). `screen` makes the screen on the
/// renderer, with the page font it is handed.
fn window_make(
    surface: window::Surface,
    extent: Arc<Extent>,
    mut renderer: impl FnMut(Target) -> Result<Renderer, RenderError> + Send + 'static,
    mut screen: impl FnMut(
        Renderer,
        &mut Option<menu_screen::PageFont>,
    ) -> Result<Box<dyn Screen>, RenderError>
    + Send
    + 'static,
) -> MakeScreen {
    Box::new(move |font| {
        let (width, height) = extent.latest().unwrap_or((surface.width, surface.height));
        if width == 0 || height == 0 {
            return Err(RenderError::NoArea);
        }
        // The size each build is given (dev-tools, the startup's cause).
        #[cfg(feature = "dev-tools")]
        render_report::report(format_args!("dev: window build at {width}x{height}"));
        let r = renderer(Target::Window {
            window: surface.into(),
            width,
            height,
        })?;
        screen(r, font)
    })
}

/// Whether the window must stay open after the render thread did not
/// start with `e`: a thread left detached past the deadline, at a close
/// or after its failure may still make its surface on it, so the window
/// lives to the process's exit.
fn keeps_window(e: &ScreenError) -> bool {
    matches!(
        e,
        ScreenError::NoStart | ScreenError::Cancelled | ScreenError::LeftRunning(_)
    )
}

/// The run's input thread, on Raw Input or clocked (autoplay), whichever
/// the launch started.
#[derive(Default)]
struct InputThreads {
    raw: Option<InputThread>,
    clocked: Option<ClockedThread>,
}

impl InputThreads {
    /// The Raw Input thread `t`.
    fn raw(t: InputThread) -> Self {
        Self {
            raw: Some(t),
            clocked: None,
        }
    }

    /// The clocked thread `t`.
    fn clocked(t: ClockedThread) -> Self {
        Self {
            raw: None,
            clocked: Some(t),
        }
    }

    /// Stops the threads without joining them: an input thread that
    /// stopped answering must not hold up the exit or the report of why
    /// the run ended. Its wake report is not used.
    fn detach(self) {
        if let Some(t) = self.raw {
            t.detach();
        }
        if let Some(t) = self.clocked {
            t.detach();
        }
    }
}

/// Ends a startup whose render thread did not start with `e`: the window
/// is never shown, and closes unless [`keeps_window`], its thread waited
/// for until the startup's deadline at the latest; the input threads are
/// left unjoined. A close is the run's end, no failure; anything else
/// fails the run.
fn render_not_started(
    window: window::WindowThread,
    inputs: InputThreads,
    e: ScreenError,
) -> anyhow::Result<()> {
    let shown = window.shown();
    not_started(&shown, inputs, e, |close, by| window.close_by(close, by))
}

/// [`render_not_started`] on the startup's outcome `shown`, the window
/// closed through `close` (told whether it may close, and until when its
/// thread is waited for). A failure that finds the window closed (the
/// close settled first, under the outcome's lock) ends the run as the
/// close. A cancel that finds the startup already failed is that failure:
/// the window's deadline fails the startup, then closes the controls, so
/// the render thread's wait can end as a cancel.
fn not_started(
    shown: &window::WindowShown,
    inputs: InputThreads,
    e: ScreenError,
    close: impl FnOnce(bool, std::time::Instant),
) -> anyhow::Result<()> {
    inputs.detach();
    log_file::finishing();
    let settled = shown.readiness();
    shown.fail(window::StartFailure::Render(e.to_string()));
    close(!keeps_window(&e), shown.deadline());
    match (settled, e) {
        (window::Readiness::Failed(why), ScreenError::Cancelled) => {
            startup_end(window::StartEnd::Failed(why))
        }
        (_, ScreenError::Cancelled) => Ok(()),
        _ if shown.readiness() == window::Readiness::Closed => Ok(()),
        (_, e) => Err(e.into()),
    }
}

/// Ends a run whose startup ended without its first present (`end`): the
/// input threads are stopped without being joined ([`InputThreads::detach`])
/// and the log's records stop waiting on a blocked writer first
/// ([`log_file::finishing`]), then the audio thread (`audio`), the render
/// thread (`render`) and the window (`close`, told whether the renderer is
/// gone) are each waited for until `by`, the startup's deadline, at the
/// latest, so the outcome is reported by then; a thread still running is
/// left to the process's exit, and a window a render thread may still draw
/// into stays open.
fn end_startup(
    end: window::StartEnd,
    by: std::time::Instant,
    inputs: InputThreads,
    audio: impl FnOnce(std::time::Instant),
    render: impl FnOnce(std::time::Instant) -> RenderEnd,
    close: impl FnOnce(bool, std::time::Instant),
) -> anyhow::Result<()> {
    inputs.detach();
    log_file::finishing();
    audio(by);
    let rendered = render(by);
    report_render_end(&rendered);
    close(rendered.released(), by);
    startup_end(end)
}

/// Joins `handle` if its thread ends by `by`: its result, or `None` with
/// the thread left running to the process's exit. It looks at the thread
/// every millisecond, as a scoped job's waiter does
/// ([`game::coord::ScopedJob::wait`]).
pub(crate) fn join_by<T>(
    handle: std::thread::JoinHandle<T>,
    by: std::time::Instant,
) -> Option<std::thread::Result<T>> {
    while !handle.is_finished() {
        let left = by.saturating_duration_since(std::time::Instant::now());
        if left.is_zero() {
            return None;
        }
        std::thread::park_timeout(left.min(std::time::Duration::from_millis(1)));
    }
    Some(handle.join())
}

/// Whether the run's startup is cancelled: the controls closed (the
/// window's close, or a quit), asked by the startup's wait and by the
/// render thread before each build made again.
fn quitting(controls: &Arc<Controls>) -> render_side::Cancel {
    let c = Arc::clone(controls);
    Arc::new(move || c.quitting())
}

/// Waits for the startup's outcome ([`window::WindowShown::wait_ready`]),
/// the render thread's failure waking the wait as a close does and failing
/// the startup with its cause ([`render_side::RenderLink::failure`]).
fn wait_ready(
    shown: &window::WindowShown,
    controls: &Arc<Controls>,
    render: &render_side::RenderLink,
) -> Result<(), window::StartEnd> {
    let c = Arc::clone(controls);
    render.set_game_wake(Arc::new(move || c.wake_game()));
    shown.wait_ready(&|| controls.quitting(), &|| render.failure())
}

/// The run's end for a startup that ended without its first present: a
/// failure fails it, a close ends it.
fn startup_end(end: window::StartEnd) -> anyhow::Result<()> {
    match end {
        window::StartEnd::Failed(why) => Err(anyhow::anyhow!("the window was not shown: {why}")),
        window::StartEnd::Closed => Ok(()),
    }
}

/// The line that reports how the render thread ended, when not cleanly:
/// its panic with the message, or that it did not end.
fn render_end_line(end: &RenderEnd) -> Option<String> {
    match end {
        RenderEnd::Joined => None,
        RenderEnd::Panicked(m) => Some(format!("render: the render thread panicked: {m}")),
        RenderEnd::Stuck => Some("render: the render thread did not end".to_owned()),
    }
}

/// Prints and logs [`render_end_line`], if any. The run is ending: the
/// log's records stop waiting on a writer blocked in another thread (the
/// render thread's reporter) first ([`log_file::finishing`]).
fn report_render_end(end: &RenderEnd) {
    report_render_end_to(end, &mut std::io::stderr().lock());
}

/// [`report_render_end`], printing on `err`.
fn report_render_end_to(end: &RenderEnd, err: &mut impl std::io::Write) {
    log_file::finishing();
    if let Some(line) = render_end_line(end) {
        let _ = writeln!(err, "{line}");
        log::error!("{line}");
    }
}

/// A run that ended with the render thread's panic fails, even when
/// nothing else noticed it.
fn panicked(end: &RenderEnd) -> anyhow::Result<()> {
    match end {
        RenderEnd::Panicked(_) => Err(anyhow::anyhow!("the render thread panicked")),
        RenderEnd::Joined | RenderEnd::Stuck => Ok(()),
    }
}

/// The dev-tools present tap set on `r`: a surface that refused its
/// configuration with copies allowed fails the build, as any refused
/// configure does; one whose images cannot be copied is noted, and the
/// build goes on without shots.
#[cfg(feature = "dev-tools")]
fn tap_outcome(set: Result<(), render::TapError>) -> Result<(), RenderError> {
    match set {
        Ok(()) => Ok(()),
        Err(render::TapError::Configure(e)) => Err(e),
        Err(e @ render::TapError::Unsupported(_)) => {
            eprintln!("dev: the window's shots: {e}");
            Ok(())
        }
    }
}

/// Startup's skins of `launch` for `rig` ([`imports::startup`]), from
/// `settings`, the window's close stopping them.
fn start_skins(
    rig: &PlayerRig<'_>,
    settings: &Settings,
    launch: imports::Launch,
) -> Result<imports::Started, imports::StartupEnd> {
    let build: imports::Build = Arc::new(imports::build);
    imports::startup(
        &rig.render,
        &settings.player.skins,
        launch,
        imports::SkinSession::of(rig.bga_session),
        &build,
        || rig.controls.quitting(),
    )
}

/// The selection path's startup probe of a pending result skin, after the
/// installations (design.md "beatoraja Lua Skins", the result skin's
/// preload): the kept probe's rule decided from the reported charges and
/// set at once, so the first attempt's decision is a second one, then the
/// probe imported and handed to the result skin, whose preload then
/// pauses with the shelf. `tapestry play` keeps its image stage at the
/// attempt and runs none.
///
/// # Errors
///
/// [`imports::StartupEnd::Closed`] once the window's close is seen.
fn preload_result(rig: &mut PlayerRig<'_>) -> Result<(), imports::StartupEnd> {
    let Some(pending) = rig.result_skin.pending_start() else {
        return Ok(());
    };
    let kept = crate::result_skin::kept_probe_fits(rig.render.result_status().menus);
    rig.result_skin.set_kept_probe(kept);
    let outcome = imports::result_probe(&pending, rig.render.scripts(), kept, || {
        rig.controls.quitting()
    })?;
    rig.result_skin.set_preload(outcome);
    // Its pack pauses with the scan.
    if let (Some(control), Some(sel)) = (rig.result_skin.preload_control(), &mut rig.selection) {
        sel.shelf.set_preload(control);
    }
    Ok(())
}

/// `tapestry play`'s chart after its skins: a play skin that cannot be
/// used fails the run before any recording opens, and a close during
/// startup ends it with nothing played.
fn skins_then_chart(loaded: &mut Loaded, rig: &mut PlayerRig<'_>) -> anyhow::Result<()> {
    match start_skins(rig, loaded.settings(), imports::Launch::Direct) {
        Ok(started) => {
            rig.pending = started.pending;
            rig.play_chart = started.play_chart;
            rig.selection_chart = started.selection_chart;
            rig.result_skin = crate::result_skin::ResultSkin::new(started.result)
                .with_scripts(rig.render.scripts().clone())
                .with_session(started.installed.session);
            rig.reimport = crate::reimport::Reimport::new(started.installed);
            rig.result_skin.set_wake(rig.controls.game_thread());
            // The direct play is the run's one play state until a retry.
            game::live::Rig::play_state_began(rig);
            game::live::run_chart(loaded, rig)
                .map(|_| ())
                .map_err(anyhow::Error::from)
        }
        Err(imports::StartupEnd::Closed) => Ok(()),
        Err(imports::StartupEnd::Failed(e)) => Err(e),
    }
}

/// Why the scripted result input of a run without selection failed, if it
/// did (dev-tools).
#[cfg(feature = "dev-tools")]
fn result_script_failure(rig: &PlayerRig<'_>) -> Option<String> {
    rig.result_script
        .as_ref()
        .and_then(|s| s.failure().map(str::to_owned))
}

/// What makes the extension points of each chart the scene flow loads.
type MakeParts = Box<dyn FnMut(&Settings) -> Parts>;

/// The parts of a session whose plays are saved under `root`: each saved
/// play is counted into the bests as its result shows; without the
/// writer, plays are saved and the next launch's catch-up counts them.
fn saved_parts(root: &DataRoot, best_writer: Option<library::BestWriter>) -> MakeParts {
    let records = root.clone();
    let bests = best_writer.map(|w| Arc::new(std::sync::Mutex::new(w)));
    Box::new(move |s: &Settings| {
        let mut parts = Parts::standard(&records, &s.player);
        if let Some(bests) = &bests {
            parts.records = Some(Box::new(bests::BestsRecords::new(
                records.records(),
                Arc::clone(bests),
            )));
        }
        parts
    })
}

/// Opens the shared-mode WASAPI output on the audio thread.
fn wasapi_audio(clock: QpcClock) -> anyhow::Result<(audio_side::AudioThread, audio_side::Opened)> {
    let spawned = audio_side::spawn(
        move || -> Result<_, audio::WasapiError> {
            let out = audio::WasapiShared::open(clock)?;
            let most = out.grant().max_queue_periods;
            Ok((out, Some(most)))
        },
        |_| {},
    )?;
    Ok(spawned)
}

/// The simulated output a headless run with selection records what sounds
/// into (dev-tools).
#[cfg(feature = "dev-tools")]
fn recorded_audio(
    clock: QpcClock,
    seconds: usize,
) -> anyhow::Result<(audio_side::AudioThread, audio_side::Opened)> {
    let spawned = audio_side::spawn(
        // The simulated output always opens.
        move || -> Result<_, std::convert::Infallible> {
            let out = dev::sound_recording(clock, seconds);
            Ok((out, Some(audio::MAX_QUEUE_PERIODS)))
        },
        dev::report_audio,
    )?;
    Ok(spawned)
}

/// `tapestry [--auto]`: song selection (design.md "Play Lifecycle"). The
/// library's lock is taken first, so a second process on the same data
/// root is refused before it reads a setting or opens anything else. Then
/// the threads start without a chart, the scan's first pass with them, and
/// the scene flow runs until the window closes: each chosen chart is
/// loaded onto the running threads and played until the player leaves it.
/// With `--auto` every chart plays by itself and nothing is saved.
fn select(s: args::Select, clock: QpcClock) -> anyhow::Result<()> {
    #[cfg(feature = "dev-tools")]
    alloc_count::tag(alloc_count::Tag::Logic);
    let root = data_root()?;
    let (library, opened) = shelf::open(&root)?;
    println!("{opened}");
    log::info!("{opened}");
    let bests = library.bests_state();
    println!("{bests}");
    log::info!("{bests}");
    let settings = settings(&root)?;
    let autoplay = matches!(s.input, PlayInput::Autoplay);
    #[cfg_attr(
        not(feature = "dev-tools"),
        expect(unused_mut, reason = "a scenario names its own")
    )]
    let mut roots: Vec<PathBuf> = settings
        .device
        .library
        .roots
        .iter()
        .map(PathBuf::from)
        .collect();
    // A scenario's roots, for this run only: nothing is written back.
    #[cfg(feature = "dev-tools")]
    let mut s = s;
    #[cfg(feature = "dev-tools")]
    let scenario = s.dev.scenario.take();
    #[cfg(feature = "dev-tools")]
    let size = scenario
        .as_ref()
        .and_then(|sc| sc.size)
        .or(s.dev.size)
        .unwrap_or(dev::DEFAULT_SIZE);
    // What draws a headless run's screen: WARP unless a scenario asks for
    // the hardware adapter.
    #[cfg(feature = "dev-tools")]
    let adapter = scenario
        .as_ref()
        .map_or(AdapterChoice::Warp, |sc| sc.adapter.choice());
    #[cfg(feature = "dev-tools")]
    if let Some(sc) = &scenario {
        roots.clone_from(&sc.roots);
    }
    // A scenario's plays of input logs are saved and counted live.
    #[cfg(feature = "dev-tools")]
    let counted = scenario.is_some();
    #[cfg(feature = "dev-tools")]
    let (headless, rescan) = (
        s.dev.headless,
        s.dev
            .rescan_ms
            .map_or(shelf::RESCAN_AFTER, std::time::Duration::from_millis),
    );
    #[cfg(not(feature = "dev-tools"))]
    let rescan = shelf::RESCAN_AFTER;
    // A window of a set client size in place of the fullscreen one
    // (`--dev-window`).
    #[cfg(feature = "dev-tools")]
    if let Some(size) = s.dev.window {
        window::set_dev_window(size);
    }
    // The window's startup bound (`--dev-render-timeout`).
    #[cfg(feature = "dev-tools")]
    if let Some(bound) = s.dev.render_timeout {
        window::set_startup_bound(bound);
    }
    let (caps, note) = priority::run_caps(&settings.device, &priority::System);
    if let Some(note) = note {
        eprintln!("{note}");
        log::warn!("{note}");
    }
    // The speculative permits asked for (`--dev-speculative-permits`),
    // within the machine's bounds, while speculation is on.
    #[cfg(feature = "dev-tools")]
    let caps = match s.dev.speculative_permits {
        Some(n) if caps.speculative > 0 => {
            let caps = game::coord::Caps::for_machine(
                n,
                <priority::System as priority::Machine>::cores(&priority::System),
            );
            println!("dev: speculative permits {}", caps.speculative);
            caps
        }
        _ => caps,
    };
    let coord = game::coord::Coordinator::new(caps);
    #[cfg(feature = "dev-tools")]
    crate::dev::loop_probe::observe_permits(&coord);
    #[cfg_attr(
        not(feature = "dev-tools"),
        expect(unused_mut, reason = "`--dev-stop-timeout` sets its bound")
    )]
    let mut shelf = shelf::Shelf::new(library, roots.clone(), rescan, Some(root.records()), &coord);
    #[cfg(feature = "dev-tools")]
    if let Some(bound) = s.dev.stop_timeout {
        shelf.set_stop_timeout(bound);
    }
    let best_writer = match shelf.best_writer() {
        Ok(w) => Some(w),
        #[cfg(feature = "dev-tools")]
        Err(e) if counted => {
            anyhow::bail!(
                "dev: scenario: plays cannot be counted live: {}",
                game::Chain(&e)
            );
        }
        Err(e) => {
            let line = format!("library: plays are not counted live: {}", game::Chain(&e));
            eprintln!("{line}");
            log::warn!("{line}");
            None
        }
    };
    let controls = controls(&settings, clock);
    let waker = Waker::new().context("input")?;
    #[cfg(feature = "dev-tools")]
    let _suspend = if headless {
        None
    } else {
        Some(power::SuspendWatch::register(Arc::clone(&controls))?)
    };
    #[cfg(not(feature = "dev-tools"))]
    let _suspend = power::SuspendWatch::register(Arc::clone(&controls))?;
    #[cfg(feature = "dev-tools")]
    let (audio, opened) = if headless {
        recorded_audio(clock, 240)?
    } else {
        wasapi_audio(clock)?
    };
    #[cfg(not(feature = "dev-tools"))]
    let (audio, opened) = wasapi_audio(clock)?;
    let probes = Probes::new();
    // Silent until a chart is loaded: an empty bank and schedule.
    let mut engine = AudioEngine::with_schedule(
        Arc::new(audio::SoundBank::from_sounds(opened.rate, Vec::new())),
        Vec::new(),
        opened.rate,
        opened.period,
        MAX_VOICES,
        SCHEDULE_LOG,
    )
    .context("the audio engine cannot start")?;
    settings.device.apply_to(&mut engine);
    let audio = audio.start(engine, probes.sounds.0);
    // Autoplay's queues are sized by each chart's feed, before its first
    // play; until then they hold nothing.
    let mut sources = sources();
    if autoplay {
        sources.set_queue_capacity(0);
    } else {
        axis_mode(&mut sources, &settings.device);
    }
    // A scenario's controller drives the menus as a device does, though
    // its session plays by itself (dev-tools).
    #[cfg(feature = "dev-tools")]
    let menu_autoplay = autoplay && scenario.is_none();
    #[cfg(not(feature = "dev-tools"))]
    let menu_autoplay = autoplay;
    let (menu, menus) = menu_input(
        &settings.device,
        menu_autoplay,
        &mut sources,
        controls.tuning(),
    );
    // The pointer's state, which the window, the select screen and the
    // render thread share.
    let pointer = Arc::new(pointer::PointerShared::default());
    controls.set_latch(sources.gate().handle());
    controls.set_waker(waker.clone());
    let mode = if autoplay {
        Mode::Autoplay(AutoplayInput::new(Vec::new()))
    } else {
        Mode::Clock
    };
    let (mut hook, input) = input_side::link(Arc::clone(&controls), mode, waker.clone());
    // A scenario's controller, fed by the input thread (dev-tools).
    #[cfg(feature = "dev-tools")]
    if let Some(sc) = &scenario {
        sc.pad.bind(
            dev::scenario::PadBinding::of(&settings.device),
            waker.clone(),
            clock,
        );
        hook.set_pad(Arc::clone(&sc.pad));
    }
    let wake = move |s: &mut SourceSet, now| {
        #[cfg(feature = "dev-tools")]
        alloc_count::tag(alloc_count::Tag::Input);
        hook.wake(s, now)
    };
    let device = &settings.device;
    let keys = (device.keyboard.retry, device.keyboard.quit);
    let monitor = device.monitor.clone();
    // The window, then the input thread that suits the input.
    macro_rules! windowed {
        () => {
            if autoplay {
                open_window_and_clocked(
                    &controls,
                    clock,
                    sources,
                    &waker,
                    wake,
                    keys,
                    monitor,
                    Some((Arc::clone(&menu), Arc::clone(&pointer))),
                )
                .map(|(w, s, t)| (Some(w), Some(s), InputThreads::clocked(t)))
            } else {
                open_window_and_input(
                    &controls,
                    clock,
                    sources,
                    Capture::new(),
                    &waker,
                    wake,
                    keys,
                    monitor,
                    Some((Arc::clone(&menu), Arc::clone(&pointer))),
                )
                .map(|(w, s, t)| (Some(w), Some(s), InputThreads::raw(t)))
            }
        };
    }
    #[cfg(feature = "dev-tools")]
    let started = if headless {
        ClockedThread::spawn(clock, sources, &waker, wake)
            .map(|t| (None, None, InputThreads::clocked(t)))
            .context("input")
    } else {
        windowed!()
    };
    #[cfg(not(feature = "dev-tools"))]
    let started = windowed!();
    let (window_thread, surface, inputs) = match started {
        Ok(started) => started,
        Err(e) => {
            audio.exit();
            return Err(e);
        }
    };
    // The startup cause probe, when asked for (dev-tools).
    #[cfg(feature = "dev-tools")]
    if let Some(surface) = &surface {
        dev::configure_probe(surface.hwnd());
    }
    let ime = window_thread.as_ref().map(window::WindowThread::ime);
    let link = window_thread.as_ref().map(|w| (w.link(), w.extent()));
    let refresh_mhz = surface.and_then(|s| s.refresh_mhz);
    let media = movie_screen::MediaHub::new(root.path());
    // The window's own shots, asked for on a runner's pipe
    // (`--dev-shot-pipe`): every window renderer made copies for the tap.
    // The select skin's clock frozen for a test device's shots
    // (`--dev-freeze-skin-clock`).
    #[cfg(feature = "dev-tools")]
    if s.dev.freeze_skin_clock {
        dev::skin_clock::freeze();
    }
    // The uploader's slice pinned for a baseline run
    // (`--dev-upload-slice-us`).
    #[cfg(feature = "dev-tools")]
    if let Some(us) = s.dev.upload_slice_us {
        dev::pin_upload_slice(us);
    }
    // The early request's send delayed past the decision's time, the early
    // staging's miss forced (`--dev-early-delay`).
    #[cfg(feature = "dev-tools")]
    if let Some(ms) = s.dev.early_delay_ms {
        dev::delay_early(ms);
    }
    // A windowed run's raw transition record (`--dev-transitions`): its
    // book and the game thread's marks reserved before any play. A
    // scenario's frame sink records into the scenario's book, which the
    // record then reads.
    #[cfg(feature = "dev-tools")]
    let run_record = s.dev.transitions.clone().map(|path| {
        dev::transitions::start_game_marks(clock);
        let book = dev::transitions::run_record_book(scenario.as_ref().map(|sc| &sc.transitions));
        (path, book)
    });
    #[cfg(feature = "dev-tools")]
    let shot_tap = s.dev.shot_pipe.clone().map(|name| {
        let tap = dev::present_shot::Tap::new();
        dev::present_shot::start(name, Arc::clone(&tap));
        tap
    });
    let make: MakeScreen = match (surface, link) {
        (Some(surface), Some((link, extent))) => window_make(
            surface,
            extent,
            move |target| {
                Renderer::new(target, AdapterChoice::HighPerformance).map(|mut r| {
                    // The uploader's slice on the render thread's clock.
                    r.set_slice_clock(Arc::new(clock));
                    r
                })
            },
            move |r, font| {
                #[cfg_attr(not(feature = "dev-tools"), allow(unused_mut))]
                let mut r = r;
                #[cfg(feature = "dev-tools")]
                if let Some(tap) = &shot_tap {
                    tap_outcome(r.set_present_tap(Arc::clone(tap) as Arc<dyn render::PresentTap>))?;
                }
                #[cfg(feature = "dev-tools")]
                if dev::debug_clear() {
                    r.set_debug_clear();
                }
                let screen = MenuScreen::with_page_font(r, font, render::text::Fonts::runtime)?
                    .with_sink(Box::new(link.clone()))
                    .with_media(Arc::clone(&media));
                Ok(Box::new(screen) as Box<dyn Screen>)
            },
        ),
        // Headless (dev-tools): offscreen on WARP, or on the hardware
        // adapter a scenario asks for, admitted at every build.
        #[cfg(feature = "dev-tools")]
        _ => Box::new(move |font| {
            let target = Target::Offscreen {
                width: size.0,
                height: size.1,
            };
            let mut r = Renderer::new(target, adapter)?;
            if dev::debug_clear() {
                r.set_debug_clear();
            }
            // What this build got, as a test's injected fault may report it,
            // said on stdout and in the log, then admitted against what the
            // file asked for.
            let got = dev::scenario::built_adapter(r.gpu().adapter());
            let line = dev::scenario::adapter_line(r.choice(), &got);
            println!("{line}");
            log::info!("{line}");
            dev::scenario::admit(adapter, &got)?;
            let screen = MenuScreen::with_page_font(r, font, render::text::Fonts::runtime)?
                .with_media(Arc::clone(&media));
            Ok(Box::new(screen) as Box<dyn Screen>)
        }),
        // A production run always has its window.
        #[cfg(not(feature = "dev-tools"))]
        _ => Box::new(|_| Err(render::RenderError::SurfaceUnsupported)),
    };
    let measure = measure(
        clock,
        refresh_mhz,
        opened,
        probes.steps.1,
        probes.sounds.1,
        &controls,
    );
    #[cfg(feature = "dev-tools")]
    let frames: Box<dyn render_side::FrameSink> = match (&scenario, s.dev.frames) {
        (Some(sc), _) => Box::new(dev::scenario::ScenarioFrames::from_env(
            sc.captures.clone(),
            sc.transitions.clone(),
            sc.shots.clone(),
            clock,
        )),
        (None, Some(dir)) => Box::new(dev::FrameDump::new(dir, TimeUs(1_000_000))),
        (None, None) => match &run_record {
            Some((_, book)) => Box::new(dev::transitions::RunFrames::new(book.clone())),
            None => Box::new(NoFrames),
        },
    };
    #[cfg(not(feature = "dev-tools"))]
    let frames: Box<dyn render_side::FrameSink> = Box::new(NoFrames);
    let shown = window_thread.as_ref().map(window::WindowThread::shown);
    // Headless: no window, so the render thread's own startup bound, the
    // window's (`--dev-render-timeout` in place of the startup's).
    let deadline = shown.as_ref().map_or_else(
        || std::time::Instant::now() + window::startup_bound(),
        window::WindowShown::deadline,
    );
    #[cfg_attr(not(feature = "dev-tools"), allow(unused_mut))]
    let mut render = match render_side::spawn_until(
        make,
        None,
        None,
        clock,
        view(),
        measure,
        frames,
        deadline,
        quitting(&controls),
    ) {
        Ok(r) => r,
        Err(e) => {
            audio.exit_by(deadline);
            return match window_thread {
                Some(w) => render_not_started(w, inputs, e),
                None => {
                    inputs.detach();
                    match e {
                        ScreenError::Cancelled => Ok(()),
                        e => Err(e.into()),
                    }
                }
            };
        }
    };
    #[cfg(feature = "dev-tools")]
    if let Some(bound) = s.dev.render_timeout {
        render.set_timeouts(bound, bound);
    }
    if let Some(w) = &window_thread {
        render.follow(&w.extent());
    }
    if let Some(shown) = &shown
        && let Err(end) = wait_ready(shown, &controls, &render)
    {
        return end_startup(
            end,
            shown.deadline(),
            inputs,
            |by| audio.exit_by(by),
            |by| render.exit_by(by),
            |rendered, by| {
                if let Some(w) = window_thread {
                    w.close_by(rendered, by);
                }
            },
        );
    }
    let threads = Threads {
        input,
        audio,
        render,
        steps: probes.steps.0,
    };
    let mut rig = rig(&root, &settings, autoplay, threads, &controls, clock)?;
    rig.window = window_thread.as_ref().map(window::WindowThread::shown);
    rig.cursor = window_thread.as_ref().map(window::WindowThread::cursor);
    rig.render.pointer(Arc::clone(&pointer));
    rig.queue_most = opened.most_queued_periods;
    rig.result_input = menus.sharing(rig.controls.takeover_mark());
    let mut screen = select::SelectScreen::new(roots);
    let tables = select::table_store(&root).load();
    screen.set_tables(tables.tables);
    let table_notices: Vec<String> = tables
        .errors
        .iter()
        .map(|e| {
            let why = format!("{}", game::Chain(e));
            log::warn!("table: {why}");
            ui_text::Message::TableUnread { why: &why }.text()
        })
        .collect();
    // A script opens on the all-chart list, where its steps pick by name.
    #[cfg(feature = "dev-tools")]
    if s.dev.script.is_some() {
        screen.show_all();
    }
    rig.selection = Some(selection::Selection {
        shelf,
        screen,
        menu,
        pointer: crate::pointer::PointerPass::new(Arc::clone(&pointer)),
        dropped_pointer: 0,
        preset_refusal: false,
        search_pending: false,
        preset_steps: std::collections::VecDeque::new(),
        covers_turned: [false; 3],
        panel_edits: Vec::new(),
        panel_cover: game::CoverKind::Sudden,
        panel_view: None,
        volumes_set: [None; 3],
        #[cfg(feature = "dev-tools")]
        act_origin: crate::dev::present_shot::VolumeOrigin::Other,
        cues: crate::select::SelectCues::default(),
        feed: selection_skin::SkinFeed::default(),
        ime,
        rate: opened.rate,
        chosen_at: TimeUs(0),
        loading: None,
        chosen_difficulty: None,
        practicing: false,
        practice_speed: bms_model::Speed::NORMAL,
        decision: None,
        entered_at: TimeUs(0),
        dirty: true,
        #[cfg(feature = "dev-tools")]
        script: s.dev.script,
        coord: coord.clone(),
        spawner: game::coord::Spawner::SYSTEM,
        page: crate::page_jobs::PageJobs::new(Arc::new(crate::priority::Checked::SYSTEM)),
        rest: crate::selection::CursorRest::default(),
        graphs: crate::preview_graphs::GraphCache::default(),
        replays: crate::replay_cache::ReplayCache::new(rig.replay_slots.clone()),
        prefetch: crate::selection::EntryPrefetch::default(),
        #[cfg(test)]
        decodes: None,
        #[cfg(test)]
        after_bank: None,
        #[cfg(test)]
        unload_fault: None,
        #[cfg(feature = "dev-tools")]
        witness: crate::bank_witness::BankWitness::new(),
    });
    // Each chart of a scenario has its input chosen as it loads
    // (`AppRig::configure`), from autoplay's session.
    #[cfg(feature = "dev-tools")]
    if let Some(sc) = scenario {
        rig.scenario = Some(dev::scenario::State {
            logs: sc.logs,
            captures: sc.captures,
            transitions: sc.transitions,
            shots: sc.shots,
            recorded: rig.recorded.clone(),
            chart_input: None,
            pending: None,
            until: None,
            after_fault: false,
            sent: None,
            pad_lands: None,
            practice: None,
            shown: false,
            rounds: 0,
            nearest: None,
            result_id: None,
            result_seq: 0,
            pad: sc.pad,
        });
    }
    // The skins, before the first screen: a refused play skin admits no
    // chart, and another kind's refusal is the select screen's notice.
    let (begin, failed) = match start_skins(&rig, &settings, imports::Launch::Selection) {
        Ok(started) => {
            if let Some(notice) = started.play {
                rig.skin = render_side::SkinState::Refused(notice);
            }
            // A pending play skin admits charts, each built for.
            rig.pending = started.pending;
            rig.play_chart = started.play_chart;
            rig.selection_chart = started.selection_chart;
            rig.result_skin = crate::result_skin::ResultSkin::new(started.result)
                .with_scripts(rig.render.scripts().clone())
                .with_session(started.installed.session);
            rig.reimport = crate::reimport::Reimport::new(started.installed);
            rig.result_skin.set_wake(rig.controls.game_thread());
            // What the system sounds named so far (a quarantined set, the
            // latch) joins the skins' notices.
            let mut notices: Vec<String> = started.notice.into_iter().collect();
            notices.extend(rig.receive_system_sounds());
            notices.extend(table_notices);
            if let Some(sel) = &mut rig.selection {
                sel.started(notices, started.selection);
            }
            match preload_result(&mut rig) {
                Ok(()) => (true, None),
                Err(imports::StartupEnd::Closed) => (false, None),
                Err(imports::StartupEnd::Failed(e)) => (false, Some(e)),
            }
        }
        Err(imports::StartupEnd::Closed) => (false, None),
        Err(imports::StartupEnd::Failed(e)) => (false, Some(e)),
    };
    // Autoplay saves nothing, but in a scenario, whose logs' plays are
    // saved.
    #[cfg(feature = "dev-tools")]
    let saved = !autoplay || counted;
    #[cfg(not(feature = "dev-tools"))]
    let saved = !autoplay;
    let parts: MakeParts = if saved {
        saved_parts(&root, best_writer)
    } else {
        Box::new(|s: &Settings| Parts::unsaved(&s.player))
    };
    let (receive, auto) = if autoplay {
        (ReceiveMethod::Scripted, Some(AutoKeySounds::Scheduled))
    } else {
        (ReceiveMethod::RawInput, None)
    };
    let mut app = game::App::new(
        root,
        settings,
        session_config(receive, auto),
        parts,
        Box::new(game::NoSessionEvents),
    )
    .with_coordinator(coord);
    // Startup's last step: selection's first entry is prepared; a close
    // during its wait ends the run before selection, as one during
    // Startup does.
    if begin {
        rig.startup_ended(app.shelf());
    }
    let begin = begin && !rig.controls.quitting();
    let ran = if begin { app.run(&mut rig) } else { Ok(()) };
    #[cfg(feature = "dev-tools")]
    println!(
        "dev: skin imports {} lua passes {}",
        imports::jobs_started(),
        skin_beatoraja::vm_hooks::passes()
    );
    #[cfg(feature = "dev-tools")]
    let script_failed = rig
        .selection
        .as_ref()
        .and_then(selection::Selection::script_failure);
    // The run ends: a result or selection shown is left, and its captures
    // whose frame was not taken fail, before the scenario is taken from
    // the rig (dev-tools).
    #[cfg(feature = "dev-tools")]
    {
        rig.finish_result(dev::scenario::Leaving::Ended);
        rig.finish_selection(dev::scenario::Leaving::Ended);
    }
    #[cfg(feature = "dev-tools")]
    let scenario = rig.scenario.take().map(|sc| {
        let script = rig.selection.as_mut().and_then(|sel| sel.script.take());
        (sc, script)
    });
    let ended = rig.shut_down();
    let rendered = ended.rendered;
    report_render_end(&rendered);
    if let Some(w) = window_thread {
        w.close_after(rendered.released());
    }
    // A practice page job's panic found as the run ended ends it with it.
    let ran = ran.and(ended.page.map_err(game::LiveError::Load));
    // As in `play`: not joined.
    inputs.detach();
    // The scenario's conclusion, before the windowed run's record says how
    // the run ended.
    #[cfg(feature = "dev-tools")]
    let ran_failed = ran.is_err();
    // How the render thread ended, read before the scenario's conclusion
    // takes the end: joined, for the record, and whether it panicked.
    #[cfg(feature = "dev-tools")]
    let render_joined = rendered == RenderEnd::Joined;
    let render_ok = panicked(&rendered);
    #[cfg(feature = "dev-tools")]
    let (ran, concluded) = match (failed.is_none(), scenario) {
        (true, Some((sc, script))) => {
            // The transition record, printed off the render thread now that
            // it has ended (design.md "Shortening Launch-Based Checks").
            // The transition probe's marks first (`TAPESTRY_LOOP_PROBE`).
            crate::dev::loop_probe::dump();
            let record = sc.transitions.lines();
            if let Ok((lines, _)) = &record {
                for l in lines {
                    println!("{l}");
                }
            }
            let concluded = dev::scenario::conclude(
                ran,
                script.as_ref(),
                sc.pending,
                rendered,
                &sc.captures,
                record.map(|(_, lost)| lost),
                sc.shots.as_ref(),
            );
            (Ok(()), Some(concluded))
        }
        _ => (ran, None),
    };
    // The windowed run's raw record, written off the render thread now
    // that it has ended, a failed run's too, its last line saying how the
    // run ended: the game's and the screen's failures, the render thread's
    // end and the run's checks all known.
    #[cfg(feature = "dev-tools")]
    if let Some((path, book)) = run_record {
        let status = dev::transitions::RunStatus::of(
            failed.is_some() || ran_failed,
            render_joined,
            script_failed.is_some() || concluded.as_ref().is_some_and(Result::is_err),
        );
        let header = dev::transitions::RunHeader::of(clock);
        match dev::transitions::write_run_record(&path, &book, header, status) {
            Ok(()) => println!(
                "dev: transition record written to {} ({})",
                path.display(),
                status.name()
            ),
            Err(e) if failed.is_some() => eprintln!("{e}"),
            Err(e) => return Err(anyhow::Error::msg(e)),
        }
    }
    if let Some(e) = failed {
        return Err(e);
    }
    #[cfg(feature = "dev-tools")]
    if let Some(concluded) = concluded {
        return concluded;
    }
    ran?;
    #[cfg(feature = "dev-tools")]
    if let Some(why) = script_failed {
        anyhow::bail!("dev: the select script failed: {why}");
    }
    render_ok
}

/// A headless run (dev-tools): an input log replayed as a script, or
/// autoplay (`--auto --dev-headless`), on a clocked input thread, a
/// recording of a simulated device as output, WARP offscreen as the
/// screen.
#[cfg(feature = "dev-tools")]
fn headless(
    chart: &Path,
    input: PlayInput,
    start: Option<TimeUs>,
    frames: Option<PathBuf>,
    size: (u32, u32),
    clock: QpcClock,
    tune: impl FnOnce(&mut PlayerRig<'_>),
) -> anyhow::Result<()> {
    alloc_count::tag(alloc_count::Tag::Logic);
    let Prepared {
        mut loaded,
        mode,
        sources,
        schedule,
        keyboard,
    } = prepare(chart, &input, start)?;
    let controls = controls(loaded.settings(), clock);
    let waker = Waker::new().context("input")?;
    let last_note = loaded
        .chart()
        .lanes
        .iter()
        .flatten()
        .map(|n| n.time)
        .max()
        .unwrap_or(TimeUs(0));
    let (audio, opened) = audio_side::spawn(
        // The simulated output always opens.
        move || -> Result<_, std::convert::Infallible> {
            let out = dev::recording_output(clock, 60);
            Ok((out, Some(audio::MAX_QUEUE_PERIODS)))
        },
        dev::report_audio,
    )?;
    let probes = Probes::new();
    let (audio, gain) = start_engine(&loaded, schedule, audio, opened, probes.sounds.0, &controls)?;
    controls.set_latch(sources.gate().handle());
    controls.set_waker(waker.clone());
    let (mut hook, input) = input_side::link(Arc::clone(&controls), mode, waker.clone());
    let input_thread = ClockedThread::spawn(clock, sources, &waker, move |s, now| {
        alloc_count::tag(alloc_count::Tag::Input);
        hook.wake(s, now)
    })
    .context("input")?;
    let dump: Box<dyn render_side::FrameSink> = match frames {
        Some(dir) => Box::new(dev::FrameDump::new(dir, TimeUs(last_note.0 / 2))),
        None => Box::new(NoFrames),
    };
    let media = movie_screen::MediaHub::new(loaded.root().path());
    let make: MakeScreen = Box::new(move |_| {
        let target = Target::Offscreen {
            width: size.0,
            height: size.1,
        };
        Renderer::new(target, AdapterChoice::Warp).map(|r| {
            Box::new(MenuScreen::new(r, None).with_media(Arc::clone(&media))) as Box<dyn Screen>
        })
    });
    // Offscreen: no refresh rate and no frame statistics.
    let measure = measure(
        clock,
        None,
        opened,
        probes.steps.1,
        probes.sounds.1,
        &controls,
    );
    let render = render_side::spawn(
        make,
        Some(Arc::new(loaded.chart().clone())),
        loaded.section().cloned(),
        clock,
        view(),
        measure,
        dump,
    )?;
    let threads = Threads {
        input,
        audio,
        render,
        steps: probes.steps.0,
    };
    let autoplay = loaded.config().autoplay.is_some();
    let mut rig = rig(
        loaded.root(),
        loaded.settings(),
        autoplay,
        threads,
        &controls,
        clock,
    )?;
    if let Some(keyboard) = keyboard {
        rig.recorded.keyboard = keyboard;
    }
    rig.restorer = restorer(&loaded, &rig);
    rig.gain = gain;
    rig.quit_after_end = Some(std::time::Duration::from_millis(300));
    rig.queue_most = opened.most_queued_periods;
    tune(&mut rig);
    let ran = skins_then_chart(&mut loaded, &mut rig);
    let script_failed = result_script_failure(&rig);
    // Offscreen: no window to keep.
    let ended = rig.shut_down();
    report_render_end(&ended.rendered);
    // As in `play`: not joined.
    input_thread.detach();
    ran?;
    ended.page?;
    if let Some(why) = script_failed {
        anyhow::bail!("dev: the result script failed: {why}");
    }
    panicked(&ended.rendered)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use input::QpcClock;

    use super::{
        Controls, Mode, axis_mode, diagnostic, input_side, menu_input, open_window_and_input,
        sources,
    };

    /// A hang guard that ends the test process (tests): armed, a detached
    /// thread waits on a channel for the watchdog's time
    /// (`TAPESTRY_TEST_WATCHDOG`, seconds); unless the guard is dropped
    /// first, it prints what never ended and aborts. A panic inside a
    /// thread scope would only unwind into the scope's join of threads
    /// that never end.
    #[cfg(feature = "dev-tools")]
    pub(crate) struct Watchdog(
        #[expect(dead_code, reason = "dropped to disarm")] std::sync::mpsc::Sender<()>,
    );

    #[cfg(feature = "dev-tools")]
    impl Watchdog {
        /// Armed for `what`.
        pub(crate) fn arm(what: &str) -> Self {
            let (tx, rx) = std::sync::mpsc::channel::<()>();
            let what = what.to_owned();
            let secs = std::env::var("TAPESTRY_TEST_WATCHDOG").ok();
            let after =
                std::time::Duration::from_secs(secs.and_then(|s| s.parse().ok()).unwrap_or(600));
            std::thread::spawn(move || {
                if let Err(std::sync::mpsc::RecvTimeoutError::Timeout) = rx.recv_timeout(after) {
                    eprintln!("watchdog: {what} never ended; aborting");
                    std::process::abort();
                }
            });
            Self(tx)
        }
    }

    /// Both launch paths, `tapestry play <chart>` as song selection, make
    /// the quit key a command taken once by the play or result it arrives
    /// in, so a complete play's tail can skip to the result; only closing
    /// the window latches quitting.
    #[test]
    fn the_quit_key_is_taken_once_in_both_launch_paths() {
        let settings = game::Settings {
            device: game::DeviceSettings::default(),
            player: game::PlayerSettings::default(),
        };
        let c = super::controls(&settings, QpcClock::start());
        c.command(game::Command::Quit);
        assert!(!c.quitting());
        assert_eq!(c.take(), Some(game::Command::Quit));
        assert_eq!(c.take(), None);
        c.close();
        assert!(c.quitting());
    }

    /// Both launch paths take the menus' input from `menu_input`: the
    /// window's queue is the one the result screen reads, and a configured
    /// controller's lane controls are tapped from the sources, but not for
    /// autoplay or without a configured controller.
    #[test]
    fn the_menus_share_the_window_queue_and_tap_the_controller() {
        let configured = game::DeviceSettings {
            controller_device: Some(game::ControllerDevice {
                vendor_id: 1,
                product_id: 2,
                interface: None,
            }),
            ..game::DeviceSettings::default()
        };
        let mut set = sources();
        let tuning = Arc::clone(Controls::new(QpcClock::start()).tuning());
        let (window, mut menus) = menu_input(&configured, false, &mut set, &tuning);
        assert!(Arc::ptr_eq(&window, &menus.menu));
        assert!(menus.pad.receiver.is_some());
        assert!(set.menu_mut().is_some());
        // A key the window queues reaches the result once it shows.
        assert!(menus.enter());
        window.push(crate::select::MenuInput::Key(crate::select::MenuKey::Right));
        assert_eq!(menus.take(), Some(game::MenuCommand::NextPreset));
        for (device, autoplay) in [
            (&configured, true),
            (&game::DeviceSettings::default(), false),
        ] {
            let mut set = sources();
            let (window, menus) = menu_input(device, autoplay, &mut set, &tuning);
            assert!(Arc::ptr_eq(&window, &menus.menu));
            assert!(menus.pad.receiver.is_none());
            assert!(set.menu_mut().is_none());
        }
    }

    /// `device.toml`'s scratch mode reaches the configured controller's
    /// axes bound to lanes, and nothing else: not its buttons, not an
    /// unbound axis, not another model, and nothing when no mode is set.
    #[test]
    fn the_scratch_mode_reaches_the_bound_axes() {
        use eval::ControlId;
        use input::hid::{HidProduct, axis_cap, axis_control};
        use input::{DeviceId, DeviceKind};
        let product = HidProduct {
            vendor_id: 1,
            product_id: 2,
            interface: None,
        };
        let (x, y) = (axis_control(0x01, 0x30), axis_control(0x01, 0x31));
        let mut device = game::DeviceSettings::default();
        device.controller.lanes = vec![
            game::LaneKey {
                control: x.0,
                lane: 0,
            },
            game::LaneKey {
                control: 1,
                lane: 1,
            },
        ];
        device.controller_device = Some(product.into());
        let cap = |c: ControlId| axis_cap(c, true, 0, 255, 8).unwrap();
        let relative = |device: &game::DeviceSettings, id: u64, p: HidProduct, c: ControlId| {
            let mut set = sources();
            set.connect(DeviceId(id), DeviceKind::Controller);
            set.set_product(DeviceId(id), p);
            axis_mode(&mut set, device);
            set.axis_relative(DeviceId(id), &cap(c))
        };
        assert!(!relative(&device, 1, product, x));
        device.scratch.relative = Some(true);
        assert!(relative(&device, 1, product, x));
        assert!(!relative(&device, 1, product, y));
        let other = HidProduct {
            product_id: 3,
            ..product
        };
        assert!(!relative(&device, 1, other, x));
    }

    /// The report prints the failure and each cause once, on one line: a
    /// chart that cannot be loaded names the file, then the session's and
    /// the loader's reasons.
    #[test]
    fn the_report_prints_every_cause_once() {
        let load = bms_parser::LoadError::Unsupported {
            line: 2,
            what: "#LNTYPE 2".to_owned(),
        };
        let e = game::SessionError::Ingest(game::IngestError::Load(load));
        let e = anyhow::Error::new(e).context("song.bms".to_owned());
        assert_eq!(
            diagnostic(&e),
            "song.bms: the chart cannot be loaded: line 2: unsupported #LNTYPE 2"
        );
    }

    /// The real startup order leaves the keyboards registered to the input
    /// thread. Opening the input thread before the window fails it: winit
    /// takes the registration and then removes it.
    #[test]
    #[ignore = "opens a window: needs an interactive desktop"]
    fn keyboards_stay_registered_to_the_input_thread() {
        let clock = QpcClock::start();
        let controls = Arc::new(Controls::new(clock));
        let waker = input::Waker::new().unwrap();
        let (mut hook, _link) = input_side::link(Arc::clone(&controls), Mode::Clock, waker.clone());
        let (window, _surface, input) = open_window_and_input(
            &controls,
            clock,
            sources(),
            input::Capture::new(),
            &waker,
            move |s, now| hook.wake(s, now),
            (Some(0x0E), Some(0x01)),
            None,
            None,
        )
        .expect("startup");
        assert_eq!(input::keyboard_target(), Some(input.receiver()));
        drop(input);
        window.close();
    }

    /// `f` on a play's rig, as `play` and `headless` build it from
    /// `device`, on threads that open nothing: an input link no thread
    /// serves, a simulated audio output with an empty bank and a render
    /// thread on stub screens; what `f` returned and whether the rig ended
    /// with a start gate.
    #[cfg(feature = "dev-tools")]
    pub(crate) fn on_rig<R>(
        device: game::DeviceSettings,
        f: impl FnOnce(&mut crate::play::PlayerRig<'_>, &game::DeviceSettings) -> R,
    ) -> (R, bool) {
        on_rig_with(
            game::Settings {
                device,
                player: game::PlayerSettings::default(),
            },
            crate::render_side::tests::Installers::default().spawn_bare(),
            |rig, settings| f(rig, &settings.device),
        )
    }

    /// [`on_rig`] with `settings` and the render thread `render`.
    #[cfg(feature = "dev-tools")]
    pub(crate) fn on_rig_with<R>(
        settings: game::Settings,
        render: crate::render_side::RenderLink,
        f: impl FnOnce(&mut crate::play::PlayerRig<'_>, &game::Settings) -> R,
    ) -> (R, bool) {
        on_rig_hooked(settings, render, QpcClock::start(), |rig, settings, _| {
            f(rig, settings)
        })
    }

    /// The input side of [`on_rig_hooked`]'s rig: its hook, the waker its
    /// link wakes and the rig's clock, for a test to run the input thread.
    #[cfg(feature = "dev-tools")]
    pub(crate) struct InputEnd {
        pub(crate) hook: input_side::Hook,
        pub(crate) waker: input::Waker,
        pub(crate) clock: QpcClock,
    }

    /// [`on_rig_with`] on `clock`, `f` given the rig's input side too.
    #[cfg(feature = "dev-tools")]
    pub(crate) fn on_rig_hooked<R>(
        settings: game::Settings,
        render: crate::render_side::RenderLink,
        clock: QpcClock,
        f: impl FnOnce(&mut crate::play::PlayerRig<'_>, &game::Settings, InputEnd) -> R,
    ) -> (R, bool) {
        on_rig_gated(settings, render, clock, None, f)
    }

    /// [`on_rig_hooked`], its audio thread held by `gate` while it is.
    #[cfg(feature = "dev-tools")]
    pub(crate) fn on_rig_gated<R>(
        settings: game::Settings,
        render: crate::render_side::RenderLink,
        clock: QpcClock,
        gate: Option<Arc<crate::dev::AudioGate>>,
        f: impl FnOnce(&mut crate::play::PlayerRig<'_>, &game::Settings, InputEnd) -> R,
    ) -> (R, bool) {
        let silent = |rate, _| {
            (
                Arc::new(audio::SoundBank::from_sounds(rate, Vec::new())),
                Vec::new(),
            )
        };
        on_rig_playing(settings, render, clock, gate, (silent, 1), |_| {}, f)
    }

    /// [`on_rig_gated`] whose engine plays the bank and schedule `chart`
    /// makes at the output's rate and period, recording up to `seconds`,
    /// and whose output is given to `done` when the audio thread ends.
    #[cfg(feature = "dev-tools")]
    pub(crate) fn on_rig_playing<R>(
        settings: game::Settings,
        render: crate::render_side::RenderLink,
        clock: QpcClock,
        gate: Option<Arc<crate::dev::AudioGate>>,
        (chart, seconds): (
            impl FnOnce(u32, u32) -> (Arc<audio::SoundBank>, Vec<audio::ScheduledSound>),
            usize,
        ),
        done: impl FnOnce(&crate::dev::Paced<audio::RecordingOutput<audio::SimDevice>>) + Send + 'static,
        f: impl FnOnce(&mut crate::play::PlayerRig<'_>, &game::Settings, InputEnd) -> R,
    ) -> (R, bool) {
        let dir = tempfile::tempdir().unwrap();
        let root = game::DataRoot::new(dir.path().join("data"));
        let controls = super::controls(&settings, clock);
        let waker = input::Waker::new().unwrap();
        let (hook, input) = input_side::link(Arc::clone(&controls), Mode::Clock, waker.clone());
        let (audio, opened) = crate::audio_side::spawn(
            move || {
                let mut out = crate::dev::recording_output(clock, seconds);
                out.gate = gate;
                Ok::<_, std::convert::Infallible>((out, None))
            },
            done,
        )
        .unwrap();
        let (bank, schedule) = chart(opened.rate, opened.period);
        let engine = audio::AudioEngine::with_schedule(
            bank,
            schedule,
            opened.rate,
            opened.period,
            audio::MAX_VOICES,
            super::SCHEDULE_LOG,
        )
        .unwrap();
        let audio = audio.start(engine, rtrb::RingBuffer::new(1).0);
        let threads = super::Threads {
            input,
            audio,
            render,
            steps: rtrb::RingBuffer::new(1).0,
        };
        let mut rig = super::rig(&root, &settings, false, threads, &controls, clock).unwrap();
        let out = f(&mut rig, &settings, InputEnd { hook, waker, clock });
        let gated = rig.gate.is_some() && rig.adjust.is_some();
        let _ = rig.shut_down();
        (out, gated)
    }

    /// The game thread's sync sends each of the three volumes to the audio
    /// thread, and F3 the stepped key and background volumes: a key sound
    /// (left channel only) plays at the key volume, a BGM-lane sound (right
    /// only) at the background volume, and the decision tone at the system
    /// volume, each read from what the real output recorded. The audio
    /// thread is held at its gate while the test acts, and each phase ends
    /// when the output has written enough frames after it, and the first
    /// after the frame its sounds start on, so no phase depends on how long
    /// a thread sleeps; the wall clock only bounds a stalled audio thread.
    /// A session's BGA setting is `player.toml`'s `[bga]` as read, with the
    /// session's autoplay.
    #[test]
    fn a_session_s_bga_setting_is_the_file_s_with_its_autoplay() {
        let bga = game::BgaSettings {
            mode: game::BgaMode::Autoplay,
            expand: game::BgaExpand::Off,
        };
        let settings = game::Settings {
            device: game::DeviceSettings::default(),
            player: game::PlayerSettings {
                bga,
                ..game::PlayerSettings::default()
            },
        };
        for autoplay in [false, true] {
            assert_eq!(
                super::bga_session(&settings, autoplay),
                game::BgaSession {
                    settings: bga,
                    autoplay,
                }
            );
        }
    }

    /// The rig fixes the BGA setting for the session, which the skin
    /// imports and a play's BGA read: `player.toml`'s `[bga]` with the
    /// session's autoplay.
    #[cfg(feature = "dev-tools")]
    #[test]
    fn the_rig_fixes_the_bga_setting_for_the_session() {
        let bga = game::BgaSettings {
            mode: game::BgaMode::Off,
            expand: game::BgaExpand::Full,
        };
        let settings = game::Settings {
            device: game::DeviceSettings::default(),
            player: game::PlayerSettings {
                bga,
                ..game::PlayerSettings::default()
            },
        };
        let render = crate::render_side::tests::Installers::default().spawn_bare();
        let (fixed, _) = on_rig_with(settings, render, |rig, _| (rig.bga_session, rig.autoplay));
        let want = game::BgaSession {
            settings: bga,
            autoplay: false,
        };
        assert_eq!(fixed, (want, false));
    }

    #[cfg(feature = "dev-tools")]
    #[test]
    fn sync_sends_each_volume_to_the_audio_thread() {
        sends_each_volume(std::time::Duration::ZERO);
    }

    /// [`sync_sends_each_volume_to_the_audio_thread`] with the audio thread
    /// behind the clock when the play starts: the play's chart time 0 falls
    /// on a frame many periods after those written, and the first phase
    /// still records its volumes there.
    #[cfg(feature = "dev-tools")]
    #[test]
    fn sync_sends_each_volume_to_a_late_audio_thread() {
        sends_each_volume(std::time::Duration::from_millis(200));
    }

    /// The volume test, the audio thread held for `late` (wall clock) just
    /// before the play starts, so its output lags the clock by that much.
    #[cfg(feature = "dev-tools")]
    fn sends_each_volume(late: std::time::Duration) {
        use std::sync::Mutex;
        use std::time::{Duration, Instant};
        const SECONDS: usize = 20;
        // `recording_output`'s period.
        const PERIOD: u64 = 480;
        let settings = game::Settings {
            device: game::DeviceSettings {
                system_volume: 0.45,
                key_volume: 0.2,
                background_volume: 0.8,
                ..game::DeviceSettings::default()
            },
            player: game::PlayerSettings::default(),
        };
        // A quarter of full scale on one side each, from the play's start
        // for as long as the recording: every phase sounds both.
        let chart = |rate: u32, _| {
            let frames = rate as usize * SECONDS;
            let side = |left: bool| {
                audio::Sound::stereo(
                    (0..frames)
                        .flat_map(|_| if left { [8_192, 0] } else { [0, 8_192] })
                        .collect(),
                )
            };
            let bank = audio::SoundBank::from_sounds(rate, vec![side(true), side(false)]);
            let at = |sound, channel| audio::ScheduledSound {
                time: bms_model::TimeUs(0),
                sound: bms_model::SoundId(sound),
                channel,
            };
            (
                Arc::new(bank),
                vec![at(0, game::Channel::Key), at(1, game::Channel::Background)],
            )
        };
        let recorded = Arc::new(Mutex::new(Vec::new()));
        let kept = Arc::clone(&recorded);
        let done = move |out: &crate::dev::Paced<audio::RecordingOutput<audio::SimDevice>>| {
            *kept.lock().unwrap() = out.samples().to_vec();
        };
        let gate = Arc::new(crate::dev::AudioGate::default());
        on_rig_playing(
            settings,
            crate::render_side::tests::Installers::default().spawn_bare(),
            QpcClock::start(),
            Some(Arc::clone(&gate)),
            (chart, SECONDS),
            done,
            |rig, _, input| {
                let written = |rig: &crate::play::PlayerRig<'_>| {
                    rig.audio
                        .control
                        .counters()
                        .frame_line(bms_model::TimeUs(0))
                        .block_start
                };
                // Waits for `done`: the wall clock only catches a stall.
                let until = |done: &dyn Fn() -> bool| {
                    let began = Instant::now();
                    while !done() {
                        assert!(
                            began.elapsed() < Duration::from_secs(10),
                            "the audio thread stalled"
                        );
                        std::thread::yield_now();
                    }
                };
                // Acts with the audio thread held at its gate, then lets it
                // write `frames` past where it stopped and past the frame
                // `sounding` gives, read two periods after the release. The
                // gate sits after a step's control messages, so the step it
                // lets go mixes without the action and a later step takes
                // it: at least `frames` less the released step's frames are
                // mixed with what the action sent.
                let phase =
                    |rig: &mut crate::play::PlayerRig<'_>,
                     act: &dyn Fn(&mut crate::play::PlayerRig<'_>),
                     frames: u64,
                     sounding: &dyn Fn(&crate::play::PlayerRig<'_>) -> u64| {
                        gate.hold();
                        until(&|| gate.stopped());
                        act(rig);
                        let from = written(rig);
                        gate.release();
                        until(&|| written(rig) >= from + 2 * PERIOD);
                        let from = from.max(sounding(rig));
                        until(&|| written(rig) >= from + frames);
                    };
                // A late audio thread: held at its gate while the clock runs
                // on, and kept held through the play's start until the first
                // phase lets it go, so it cannot catch up before the play
                // starts.
                if !late.is_zero() {
                    gate.hold();
                    until(&|| gate.stopped());
                    std::thread::sleep(late);
                }
                // The play starts now: its sounds start at its chart time 0,
                // on the frame its frame line puts it, which an audio thread
                // behind the clock puts past the frames it has written.
                use bms_model::TimeSource as _;
                let now = input.clock.now();
                let (_sink, queue) = game::audio_link_at(8, now);
                rig.audio.control.play(now, queue).unwrap();
                // The frame where the play's chart time 0 falls, from the
                // frame line at the play's own `now`.
                let starts = |rig: &crate::play::PlayerRig<'_>| {
                    let line = rig.audio.control.counters().frame_line(now);
                    u64::try_from(line.frame(bms_model::TimeUs(0))).unwrap_or(0)
                };
                let blocks = 4 * PERIOD;
                phase(rig, &|rig| rig.sync(), blocks, &starts);
                // The sounds play through every later phase.
                let sounding = |_: &crate::play::PlayerRig<'_>| 0;
                phase(
                    rig,
                    &|rig| {
                        assert!(rig.controls.tuning().adjust(game::Adjust::VolumeDown));
                        rig.sync();
                    },
                    blocks,
                    &sounding,
                );
                // The tone lasts 0.6 s.
                phase(
                    rig,
                    &|rig| rig.audio.control.play_tone(),
                    48_000 * 7 / 10,
                    &sounding,
                );
            },
        );
        let samples = recorded.lock().unwrap().clone();
        assert!(!samples.is_empty());
        // The headroom halves the sum; the levels pass no knee.
        let level = |volume: f32| 0.25 * volume * 0.5;
        let close = |a: f32, b: f32| (a - b).abs() < 1e-6;
        let frames: Vec<(f32, f32)> = samples.chunks(2).map(|f| (f[0], f[1])).collect();
        let shows = |key: f32, background: f32| {
            frames
                .iter()
                .any(|&(l, r)| close(l, level(key)) && close(r, level(background)))
        };
        assert!(shows(0.2, 0.8), "the loaded volumes");
        assert!(shows(0.15, 0.75), "F3's volumes");
        // The tone over F3's volumes: the same on both sides, at the
        // system volume, under its unity peak.
        let tone: Vec<f32> = frames
            .iter()
            .map(|&(l, r)| (l - level(0.15), r - level(0.75)))
            .filter(|&(d, e)| d.abs() > 1e-4 && (d - e).abs() < 1e-6)
            .map(|(d, _)| d.abs())
            .collect();
        let peak = tone.iter().copied().fold(0.0, f32::max);
        assert!(tone.len() > 1_000, "{} tone frames", tone.len());
        assert!(peak > 0.05 && peak <= 0.25 * 0.45 + 1e-6, "peak {peak}");
    }

    /// A retry pressed in Closing with the quit key, in either order, is
    /// taken as Closing's through the real controls: the quit first, then
    /// one retry, whose receipt the rig keeps as the next play's retry
    /// (`pending_retry`, then `retry_from` at the next preparation).
    #[cfg(feature = "dev-tools")]
    #[test]
    fn a_retry_in_closing_is_received_once() {
        use game::{Command, Rig as _};
        for order in [
            [Command::Quit, Command::Retry],
            [Command::Retry, Command::Quit],
        ] {
            let (taken, _) = on_rig(game::DeviceSettings::default(), |rig, _| {
                for c in order {
                    rig.controls.command(c);
                }
                let mut taken = Vec::new();
                while let Some(c) = rig.take_closing() {
                    taken.push(c);
                }
                let receipt = rig.controls.retry_at();
                assert!(receipt.is_some());
                assert_eq!(rig.pending_retry, receipt, "{order:?}");
                rig.prepare_screen().unwrap();
                assert_eq!(rig.retry_from, receipt, "{order:?}");
                taken
            });
            assert_eq!(taken, [Command::Quit, Command::Retry], "{order:?}");
        }
    }

    /// Commands pending together are taken in the controls' order,
    /// whatever order they were published in, with the retry's receipt
    /// kept only when the retry is taken: a suspend before a retry, both
    /// taken; a quit during play dropping a retry pressed with it, no
    /// receipt.
    #[cfg(feature = "dev-tools")]
    #[test]
    fn a_batch_of_commands_is_taken_in_the_controls_order() {
        use Command::{Quit, Retry, Suspend};
        use game::{Command, Rig as _};
        for (batch, taken, receipt) in [
            ([Retry, Suspend], [Some(Suspend), Some(Retry)], true),
            ([Suspend, Retry], [Some(Suspend), Some(Retry)], true),
            ([Retry, Quit], [Some(Quit), None], false),
            ([Quit, Retry], [Some(Quit), None], false),
        ] {
            let ((), _) = on_rig(game::DeviceSettings::default(), |rig, _| {
                for c in batch {
                    rig.controls.command(c);
                }
                assert_eq!([rig.take(), rig.take()], taken, "{batch:?}");
                assert_eq!(rig.take(), None, "{batch:?}");
                let expected = if receipt {
                    rig.controls.retry_at()
                } else {
                    None
                };
                assert_eq!(rig.pending_retry, expected, "{batch:?}");
                assert_eq!(rig.pending_retry.is_some(), receipt, "{batch:?}");
            });
        }
    }

    /// The gauge each play frame was drawn with.
    #[cfg(feature = "dev-tools")]
    type Gauges = Arc<std::sync::Mutex<Vec<usize>>>;

    /// A screen that notes the gauge of every play frame it builds.
    #[cfg(feature = "dev-tools")]
    struct GaugeFrames {
        seen: Gauges,
    }

    #[cfg(feature = "dev-tools")]
    impl crate::render_side::Screen for GaugeFrames {
        fn load(
            &mut self,
            _chart: &bms_model::Chart,
            _section: Option<&eval::Section>,
        ) -> Result<(), render::RenderError> {
            Ok(())
        }
        fn wait(&self) -> bool {
            true
        }
        fn paced(&self) -> bool {
            false
        }
        fn build(&mut self, f: &render::FrameInput<'_>) -> Result<(), skin_model::BuildError> {
            self.seen.lock().unwrap().push(f.gauge);
            Ok(())
        }
        fn draw(&mut self) -> Result<render::FrameTiming, render::RenderError> {
            Ok(render::FrameTiming {
                cpu: std::time::Duration::from_micros(50),
                sprites: 0,
                dropped: 0,
                outcome: render::FrameOutcome::Shown,
                present_count: None,
                movies: [false; skin_model::movie::SLOTS],
            })
        }
        fn text(&mut self, _lines: &[&str]) -> Result<bool, render::RenderError> {
            Ok(true)
        }
        fn read_back(&self) -> Option<(u32, u32, Vec<u8>)> {
            None
        }
    }

    /// What a play frame saw of the screens' runtimes: whether a play's
    /// interval was open, the selection runtime parked (its calls) and
    /// whether its VM was gone.
    #[cfg(feature = "dev-tools")]
    type Rests = Arc<std::sync::Mutex<Vec<(bool, Option<(u64, bool)>, bool)>>>;

    /// A screen that notes, at every play frame it builds, what
    /// [`Rests`] holds of `scripts`, once set.
    #[cfg(feature = "dev-tools")]
    struct RestFrames {
        scripts: Arc<std::sync::OnceLock<crate::screens::Scripts>>,
        gone: Arc<std::sync::atomic::AtomicBool>,
        seen: Rests,
    }

    #[cfg(feature = "dev-tools")]
    impl crate::render_side::Screen for RestFrames {
        fn load(
            &mut self,
            _chart: &bms_model::Chart,
            _section: Option<&eval::Section>,
        ) -> Result<(), render::RenderError> {
            Ok(())
        }
        fn wait(&self) -> bool {
            true
        }
        fn paced(&self) -> bool {
            false
        }
        fn build(&mut self, _: &render::FrameInput<'_>) -> Result<(), skin_model::BuildError> {
            if let Some(s) = self.scripts.get() {
                self.seen.lock().unwrap().push((
                    s.inactive().is_none(),
                    s.parked(skin_model::ScreenKind::Selection),
                    self.gone.load(std::sync::atomic::Ordering::Acquire),
                ));
            }
            Ok(())
        }
        fn draw(&mut self) -> Result<render::FrameTiming, render::RenderError> {
            Ok(render::FrameTiming {
                cpu: std::time::Duration::from_micros(50),
                sprites: 0,
                dropped: 0,
                outcome: render::FrameOutcome::Shown,
                present_count: None,
                movies: [false; skin_model::movie::SLOTS],
            })
        }
        fn text(&mut self, _lines: &[&str]) -> Result<bool, render::RenderError> {
            Ok(true)
        }
        fn read_back(&self) -> Option<(u32, u32, Vec<u8>)> {
            None
        }
    }

    /// A play started and ended through the rig (`PlayerRig::start`, which
    /// opens the play's interval, and `play_over`, which closes it after
    /// the tail and Closing), its cell holding a parked selection runtime,
    /// after the parking acknowledgment (`prepare_audio`): every play
    /// frame sees the interval open, the runtime parked with no call made
    /// and its VM alive. With `panic`, the render thread fails during the
    /// play: no VM is destroyed until `play_over`, which retires them with
    /// the interval's token. Without, the runtime is still parked after the
    /// play, and the run's end destroys it (design.md "beatoraja Lua
    /// Skins", Quiescence acknowledged).
    // Covers: T09
    #[cfg(feature = "dev-tools")]
    #[test]
    fn a_play_leaves_the_screens_runtimes_at_rest_until_its_end() {
        let _serial = crate::imports::tests::serial();
        use game::Rig as _;
        use std::sync::atomic::Ordering;
        for panic in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let settings = gauge_settings(0);
            let loaded = loaded_under(dir.path(), &settings, "tapestry");
            let fixture = crate::selection_skin::runtime_fixture();
            let limits = skin_model::AtlasLimits {
                max_side: 4_096,
                max_layers: 16,
                reserved_layers: render::RESERVED_LAYERS,
            };
            let (_, slot) = crate::selection_skin::fixture_scripted(
                limits,
                fixture.path(),
                "rt.luaskin",
                crate::screens::ScriptBudget::Unlimited,
            );
            let gone = Arc::new(std::sync::atomic::AtomicBool::new(false));
            slot.on_vm_drop(&gone);
            let scripts = Arc::new(std::sync::OnceLock::new());
            let seen = Rests::default();
            let render = {
                let (scripts, gone, seen) =
                    (Arc::clone(&scripts), Arc::clone(&gone), Arc::clone(&seen));
                crate::render_side::tests::spawn_empty(Box::new(move |_| {
                    Ok(Box::new(RestFrames {
                        scripts: Arc::clone(&scripts),
                        gone: Arc::clone(&gone),
                        seen: Arc::clone(&seen),
                    })
                        as Box<dyn crate::render_side::Screen>)
                }))
            };
            render.load(Arc::new(loaded.chart().clone()), None).unwrap();
            render
                .scripts()
                .commit(skin_model::ScreenKind::Selection, 1, slot);
            let _ = scripts.set(render.scripts().clone());
            let during = Rests::default();
            on_rig_with(settings, render, |rig, settings| {
                rig.prepare_audio().unwrap();
                assert_eq!(
                    rig.prepare_attempt(&loaded).unwrap(),
                    game::Preparation::Ready
                );
                rig.commit_attempt().unwrap();
                let device = settings.device.profile(&[input::DeviceKind::Keyboard], &[]);
                let (_writer, reader) = input::source_queue(8);
                let (_logic, side) = game::Logic::<input::SourceReader>::new(
                    loaded.chart(),
                    loaded.preset(),
                    &device,
                    &eval::InputStart::default(),
                    vec![reader],
                    game::LogicConfig {
                        judge: eval::JudgeAssist::Off,
                        ln_mode: bms_model::LnMode::Ln,
                        inputs: 8,
                        effects: 8,
                    },
                    Vec::new(),
                )
                .unwrap();
                let origin = bms_model::TimeSource::now(&rig.clock);
                let (_sink, sounds) = game::audio_link_at(8, origin);
                rig.start(origin, sounds, side);
                // The attempt a windowed run's record names: its play's
                // origin, the one the render thread is handed.
                assert_eq!(rig.attempt, Some(origin));
                assert!(crate::render_side::tests::wait_until(|| seen
                    .lock()
                    .unwrap()
                    .len()
                    >= 3));
                let s = rig.render.scripts().clone();
                if panic {
                    rig.render.send(crate::render_side::RenderMsg::Panic);
                    assert!(crate::render_side::tests::wait_until(|| s.orphaned()));
                    assert!(!gone.load(Ordering::Acquire), "the interval is open");
                }
                // The frames up to the play's end: later ones may follow
                // the close.
                *during.lock().unwrap() = seen.lock().unwrap().clone();
                rig.play_over();
                assert!(s.inactive().is_some(), "the play's end closed the interval");
                if panic {
                    assert!(
                        gone.load(Ordering::Acquire),
                        "retired with the close's token"
                    );
                } else {
                    assert_eq!(
                        s.parked(skin_model::ScreenKind::Selection),
                        Some((0, false))
                    );
                    assert!(!gone.load(Ordering::Acquire));
                }
            });
            let frames = during.lock().unwrap().clone();
            assert!(frames.len() >= 3, "{panic}: {frames:?}");
            assert!(
                frames.iter().all(|&f| f == (true, Some((0, false)), false)),
                "{panic}: {frames:?}"
            );
            assert!(
                gone.load(Ordering::Acquire),
                "{panic}: retired by the run's end"
            );
        }
    }

    /// Settings showing gauge `displayed`.
    #[cfg(feature = "dev-tools")]
    fn gauge_settings(displayed: usize) -> game::Settings {
        game::Settings {
            device: game::DeviceSettings::default(),
            player: game::PlayerSettings {
                displayed_gauge: displayed,
                ..Default::default()
            },
        }
    }

    /// A one-note chart loaded in `dir` with `settings` under the play
    /// preset `preset`.
    #[cfg(feature = "dev-tools")]
    fn loaded_under(
        dir: &std::path::Path,
        settings: &game::Settings,
        preset: &str,
    ) -> game::Loaded {
        let mut settings = settings.clone();
        settings.player.preset = preset.to_owned();
        let root = game::DataRoot::new(dir.join(preset));
        let chart_path = dir.join("a.bms");
        std::fs::write(&chart_path, "#BPM 120\n#00111:01\n").unwrap();
        let config = game::SessionConfig {
            lead_in: bms_model::TimeUs(1_000_000),
            step: bms_model::TimeUs(1_000),
            start: bms_model::TimeUs(0),
            effects: 64,
            seed: 1,
            speed: bms_model::Speed::NORMAL,
            app_version: "0.0.0-test".to_owned(),
            provenance: replay::BuildProvenance::Development,
            receive: replay::ReceiveMethod::Scripted,
            autoplay: None,
        };
        let parts = game::Parts::unsaved(&settings.player);
        game::Loaded::load(root, settings, &chart_path, config, parts).unwrap()
    }

    /// A render thread whose screen notes each play frame's gauge into
    /// `seen`, with `loaded`'s chart.
    #[cfg(feature = "dev-tools")]
    fn gauge_render(seen: &Gauges, loaded: &game::Loaded) -> crate::render_side::RenderLink {
        let noted = Arc::clone(seen);
        let render = crate::render_side::tests::spawn_empty(Box::new(move |_| {
            Ok(Box::new(GaugeFrames {
                seen: Arc::clone(&noted),
            }) as Box<dyn crate::render_side::Screen>)
        }));
        render.load(Arc::new(loaded.chart().clone()), None).unwrap();
        render
    }

    /// The gauge the settings show stays the settings' across attempts
    /// under different presets on one rig: under tapestry, which has two
    /// gauges, the attempt shows the first for the settings' HAZARD (5);
    /// the next chart's loading gauge under beatoraja-style is still
    /// HAZARD's, and so is that attempt's.
    #[cfg(feature = "dev-tools")]
    #[test]
    fn the_settings_gauge_survives_a_preset_without_it() {
        let dir = tempfile::tempdir().unwrap();
        let settings = gauge_settings(5);
        let short = loaded_under(dir.path(), &settings, "tapestry");
        let long = loaded_under(dir.path(), &settings, "beatoraja-style");
        assert_eq!(short.displayed(), game::GaugeIndex(0));
        assert_eq!(long.displayed(), game::GaugeIndex(5));
        let seen = Gauges::default();
        let render = gauge_render(&seen, &short);
        on_rig_with(settings, render, |rig, _| {
            assert_eq!(
                rig.prepare_attempt(&short).unwrap(),
                game::Preparation::Ready
            );
            let preset = rules::beatoraja_style();
            assert!(crate::loading_state::shown_gauge(&preset, 5).is_some());
            assert_eq!(
                crate::play::loading_gauge(&preset, rig.gauge),
                crate::loading_state::shown_gauge(&preset, 5)
            );
            assert_eq!(
                rig.prepare_attempt(&long).unwrap(),
                game::Preparation::Ready
            );
        });
    }

    /// The play's frames are drawn with the gauge the play view shows: the
    /// gauge the attempt resolved (`game::Loaded::displayed`) whatever the
    /// settings name, the HARD gauge as set and a gauge the preset does not
    /// have as its first, until the view shows another (auto-shift).
    #[cfg(feature = "dev-tools")]
    #[test]
    fn the_play_frames_show_the_attempts_resolved_gauge() {
        use game::Rig as _;
        for (set, shown) in [(3, 3), (99, 0)] {
            let dir = tempfile::tempdir().unwrap();
            let settings = gauge_settings(set);
            let loaded = loaded_under(dir.path(), &settings, "beatoraja-style");
            assert_eq!(loaded.displayed(), game::GaugeIndex(shown));
            let seen = Gauges::default();
            let render = gauge_render(&seen, &loaded);
            on_rig_with(settings, render, |rig, settings| {
                assert_eq!(
                    rig.prepare_attempt(&loaded).unwrap(),
                    game::Preparation::Ready
                );
                rig.commit_attempt().unwrap();
                let device = settings.device.profile(&[input::DeviceKind::Keyboard], &[]);
                let (_writer, reader) = input::source_queue(8);
                let (mut logic, side) = game::Logic::<input::SourceReader>::new(
                    loaded.chart(),
                    loaded.preset(),
                    &device,
                    &eval::InputStart::default(),
                    vec![reader],
                    game::LogicConfig {
                        judge: eval::JudgeAssist::Off,
                        ln_mode: bms_model::LnMode::Ln,
                        inputs: 8,
                        effects: 8,
                    },
                    Vec::new(),
                )
                .unwrap();
                let origin = bms_model::TimeSource::now(&rig.clock);
                let (_sink, sounds) = game::audio_link_at(8, origin);
                logic.set_displayed(loaded.displayed());
                rig.start(origin, sounds, side);
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
                while seen.lock().unwrap().len() < 3 && std::time::Instant::now() < deadline {
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
                let frames = seen.lock().unwrap().clone();
                assert!(frames.len() >= 3, "{set}: {frames:?}");
                assert!(frames.iter().all(|&g| g == shown), "{set}: {frames:?}");
                logic.set_displayed(game::GaugeIndex(1));
                while seen.lock().unwrap().last() != Some(&1)
                    && std::time::Instant::now() < deadline
                {
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
            });
            let frames = seen.lock().unwrap().clone();
            assert_eq!(frames.last(), Some(&1), "{set}: {frames:?}");
        }
    }

    /// The rig answers the Closing duration and the play's ending the play
    /// skin declares from the attempt's commit receipt: none before the
    /// first commit, the committed skin's after it. The attempt is prepared as the flow
    /// prepares it: ready, its handle holds the screen's inputs it was
    /// staged with, and its final readiness is ready.
    #[cfg(feature = "dev-tools")]
    #[test]
    fn the_rig_declares_the_committed_skins_close() {
        use bms_model::TimeUs;
        use game::Rig as _;
        let three = Some(TimeUs(3_000_000));
        let ending = skin_model::PlayEnding {
            finish_margin: TimeUs(3_000_000),
            fadeout: TimeUs(1_000_000),
        };
        let dir = tempfile::tempdir().unwrap();
        let root = game::DataRoot::new(dir.path().join("loaded"));
        let settings = game::Settings {
            device: game::DeviceSettings::default(),
            player: game::PlayerSettings::default(),
        };
        let chart_path = dir.path().join("a.bms");
        std::fs::write(&chart_path, "#BPM 120\n#00111:01\n").unwrap();
        let config = game::SessionConfig {
            lead_in: bms_model::TimeUs(1_000_000),
            step: bms_model::TimeUs(1_000),
            start: bms_model::TimeUs(0),
            effects: 64,
            seed: 1,
            speed: bms_model::Speed::NORMAL,
            app_version: "0.0.0-test".to_owned(),
            provenance: replay::BuildProvenance::Development,
            receive: replay::ReceiveMethod::Scripted,
            autoplay: None,
        };
        let loaded = game::Loaded::load(
            root,
            settings.clone(),
            &chart_path,
            config,
            game::Parts::unsaved(&settings.player),
        )
        .unwrap();
        let render = crate::render_side::tests::Installers::default().spawn(
            &Arc::new(loaded.chart().clone()),
            &crate::render_side::tests::bundle_ending(three, None, ending),
        );
        let (declared, _) = on_rig_with(settings, render, |rig, _| {
            let before = (rig.declared_close(), rig.declared_ending());
            let mut handle = rig.begin_preparation(&loaded, loaded.prep_key());
            assert_eq!(handle.key().screen(), None);
            let ended = loop {
                let until = std::time::Instant::now() + std::time::Duration::from_millis(10);
                if let game::PrepPoll::Done(ended) =
                    rig.poll_preparation(&mut handle, until).unwrap()
                {
                    break ended;
                }
            };
            assert_eq!(ended, game::Preparation::Ready);
            let staged = handle
                .key()
                .screen()
                .expect("staged with the screen's inputs");
            assert_eq!(staged.target, [1_920, 1_080]);
            assert!(matches!(
                rig.ready_attempt(1, &handle).unwrap(),
                game::Readiness::Ready
            ));
            rig.commit_attempt().unwrap();
            (before, (rig.declared_close(), rig.declared_ending()))
        });
        assert_eq!(
            declared,
            (
                (None, game::PlayEnding::NONE),
                (
                    three,
                    game::PlayEnding {
                        finish_margin: TimeUs(3_000_000),
                        fadeout: TimeUs(1_000_000),
                    }
                )
            )
        );
    }

    /// Which launcher [`super::launch`] chose for `input` and `options`,
    /// the tuner it handed over applied to a rig of `device`: whether the
    /// rig ended with a start gate.
    #[cfg(feature = "dev-tools")]
    fn launched(
        input: super::PlayInput,
        options: crate::dev::Options,
        device: &game::DeviceSettings,
    ) -> (&'static str, bool) {
        let run = |name, tune: super::Tune| {
            let ((), gated) = on_rig(device.clone(), |rig, _| tune(rig));
            (name, gated)
        };
        super::launch(
            std::path::Path::new("chart.bms"),
            input,
            options,
            QpcClock::start(),
            |_, _, _, _, _, _, tune| run("headless", tune),
            |_, _, _, _, _, tune| run("interactive", tune),
        )
    }

    /// Every launcher's rig runs the start gate with the adjustments'
    /// driver, whatever the development options: production plays are
    /// gated.
    #[cfg(feature = "dev-tools")]
    #[test]
    fn every_launcher_gates_its_plays() {
        use super::PlayInput;
        let device = game::DeviceSettings::default();
        let launched_devices =
            launched(PlayInput::Devices, crate::dev::Options::default(), &device);
        assert_eq!(launched_devices, ("interactive", true));
        let script = PlayInput::Script(crate::dev::ScriptInput {
            log: std::path::PathBuf::from("log.tprl"),
            speed: Vec::new(),
            loading: Vec::new(),
            seed: None,
        });
        assert_eq!(
            launched(script, crate::dev::Options::default(), &device),
            ("headless", true)
        );
    }

    /// While the end screen shows, the game thread sends its page again
    /// when the hi-speed line changes, as when a settings value does, and
    /// not otherwise.
    #[cfg(feature = "dev-tools")]
    #[test]
    fn the_end_screen_follows_the_hi_speed_line() {
        let (shown, _) = on_rig(game::DeviceSettings::default(), |rig, _| {
            rig.end_page = Some(crate::render_side::EndPage::default());
            let pages = |rig: &crate::play::PlayerRig<'_>| rig.render.end_pages_shown();
            let before = pages(rig);
            // The first look: the line differs from the default one.
            rig.sync();
            let first = pages(rig);
            rig.sync();
            let unchanged = pages(rig);
            // The adjustments changed the line since it was sent.
            rig.shown_speed = crate::end_screen::SpeedLine {
                hispeed_x100: Some(370),
                ..rig.shown_speed
            };
            rig.sync();
            let changed = pages(rig);
            (first - before, unchanged - first, changed - unchanged)
        });
        assert_eq!(shown, (1, 0, 1));
    }

    /// ResultPreparing (design.md "State Model"): the result's input is
    /// taken over as the preparation begins, so a key queued during the
    /// play or its save is dropped there and one pressed after is the
    /// result's; the input offset keys stay refused until the result shows.
    #[cfg(feature = "dev-tools")]
    #[test]
    fn the_preparation_takes_the_result_input_and_offsets_wait_for_the_result() {
        use crate::select::{MenuInput, MenuKey};
        use game::Rig as _;
        let (seen, _) = on_rig(game::DeviceSettings::default(), |rig, _| {
            let dir = tempfile::tempdir().unwrap();
            let report = crate::end_screen::tests::report(rules::tapestry());
            let screen = crate::end_screen::tests::screen(dir.path(), &report);
            let tuning = Arc::clone(rig.controls.tuning());
            // As a play starts: no screen reads the queues.
            rig.result_input.release();
            rig.result_input.menu.push(MenuInput::Key(MenuKey::Right));
            rig.begin_result(&report, &screen);
            let stale = rig.take_menu();
            rig.result_input.menu.push(MenuInput::Key(MenuKey::Right));
            let fresh = rig.take_menu();
            let during = tuning.adjust(game::Adjust::InputOffsetUp);
            rig.show_end(&report, &screen);
            let shown = tuning.adjust(game::Adjust::InputOffsetUp);
            (stale, fresh, during, shown)
        });
        assert_eq!(
            seen,
            (None, Some(game::MenuCommand::NextPreset), false, true)
        );
    }

    /// A fence the input thread does not answer within its bound fails the
    /// adjustments for good: the failure is the run's input failure, and
    /// nothing more is asked of the driver, whatever the input thread does
    /// after.
    #[cfg(feature = "dev-tools")]
    #[test]
    fn a_failed_fence_while_loading_ends_the_run() {
        use game::Rig as _;
        let (failed, _) = on_rig(game::DeviceSettings::default(), |rig, _| {
            // The input thread does not run: the entry's fence times out.
            rig.enter_attempt();
            let first = rig.input_failure();
            let asked = rig.adjustments().is_some();
            // A second entry asks nothing and keeps the first failure.
            rig.enter_attempt();
            (first, asked, rig.input_failure())
        });
        assert_eq!(
            failed,
            (
                Some(game::InputWaitError::Timeout),
                false,
                Some(game::InputWaitError::Timeout)
            )
        );
    }

    /// Entering selection is a scene change: it fences the input thread
    /// for the adjustments (here it never answers, so the fence fails and
    /// ends the run, which shows it was asked).
    #[cfg(feature = "dev-tools")]
    #[test]
    fn entering_selection_fences_the_adjustments() {
        use game::AppRig as _;
        use game::Rig as _;
        let (failed, _) = on_rig(game::DeviceSettings::default(), |rig, _| {
            assert_eq!(rig.input_failure(), None);
            rig.entered_selection();
            rig.input_failure()
        });
        assert_eq!(failed, Some(game::InputWaitError::Timeout));
    }

    /// Each choice, loading entry (a practice Start's too) and chart left
    /// is a new generation of the chart's images, written where the render
    /// thread reads it before anything of it is drawn.
    #[cfg(feature = "dev-tools")]
    #[test]
    fn each_choice_start_and_leave_renews_the_chart_images() {
        use game::AppRig as _;
        let (seen, _) = on_rig(game::DeviceSettings::default(), |rig, _| {
            let read = |rig: &crate::play::PlayerRig<'_>| {
                let g = rig.chart_images.generation();
                assert_eq!(
                    rig.render
                        .chart_generation()
                        .load(std::sync::atomic::Ordering::SeqCst),
                    g
                );
                g
            };
            let mut seen = vec![read(rig)];
            let _ = rig.entered_decision(
                &game::Pick::Play(std::path::PathBuf::from("chart.bms")),
                game::Decision::off(),
            );
            seen.push(read(rig));
            rig.entered_loading(std::path::Path::new("chart.bms"));
            seen.push(read(rig));
            rig.left_chart().unwrap();
            seen.push(read(rig));
            seen
        });
        assert_eq!(seen, [0, 1, 2, 3]);
    }

    /// Every scene change and attempt entry moves the window's scene epoch
    /// on with the adjustments' context: selection, the practice page's
    /// loading state, a play's opening. A settings key held across one
    /// repeats no action (the window's guard). Here the input thread never
    /// answers, so the first fence fails and is latched: the epoch moves on
    /// all the same.
    #[cfg(feature = "dev-tools")]
    #[test]
    fn every_scene_change_moves_the_window_scene_on() {
        use game::AppRig as _;
        let (moved, _) = on_rig(game::DeviceSettings::default(), |rig, _| {
            let mut moved = Vec::new();
            let mut last = rig.controls.scene();
            let mut step = |rig: &mut crate::play::PlayerRig<'_>, what: &'static str| {
                let now = rig.controls.scene();
                moved.push((what, now > last));
                last = now;
            };
            rig.entered_selection();
            step(rig, "selection");
            rig.entered_loading(std::path::Path::new("chart.bms"));
            step(rig, "loading");
            moved
        });
        assert_eq!(moved, [("selection", true), ("loading", true)]);
    }

    /// W4.2: the window factory `play` and song selection use builds each
    /// time on the window's newest client size: the size it was made at
    /// until one is published, none while it has no client area (the build
    /// refused as no area, nothing configured), then exactly the size
    /// restored. Each build is held at a gate while the test changes the
    /// size, on a real render thread's startup.
    #[test]
    fn each_build_takes_the_newest_extent() {
        use std::sync::Mutex;
        use std::sync::mpsc;
        use std::time::{Duration, Instant};

        use render::{RenderError, Target};

        use crate::render_side::{Extent, MakeScreen, NoFrames, ScreenError, View, spawn_until};

        let extent = Arc::new(Extent::default());
        let configured = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&configured);
        let mut inner = super::window_make(
            crate::window::Surface::unused(1_920, 1_080),
            Arc::clone(&extent),
            move |target| {
                let Target::Window { width, height, .. } = target else {
                    panic!("a window's target");
                };
                let mut seen = seen.lock().unwrap();
                seen.push((width, height));
                // The first refused as DXGI may, the last failing at once.
                Err(if seen.len() == 1 {
                    RenderError::SurfaceConfigure {
                        retryable: true,
                        source: wgpu::Error::Validation {
                            source: Box::new(std::io::Error::other("refused (a test)")),
                            description: "refused (a test)".into(),
                        },
                    }
                } else {
                    RenderError::SurfaceLost
                })
            },
            |_, _| unreachable!("no renderer is made"),
        );
        let (at_gate, gate) = mpsc::channel::<u32>();
        let (open, opened) = mpsc::channel::<()>();
        let opened = Mutex::new(opened);
        let mut builds = 0;
        let make: MakeScreen = Box::new(move |font| {
            builds += 1;
            at_gate.send(builds).unwrap();
            opened.lock().unwrap().recv().unwrap();
            inner(font)
        });
        let clock = QpcClock::start();
        let (_steps, steps) = rtrb::RingBuffer::new(1);
        let (_sounds, sounds) = rtrb::RingBuffer::new(1);
        let overlay = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let measure = crate::measure::Measure::new(clock, None, None, steps, sounds, overlay);
        let started = std::thread::spawn(move || {
            spawn_until(
                make,
                None,
                None,
                clock,
                View { effects: 16 },
                measure,
                Box::new(NoFrames),
                Instant::now() + Duration::from_secs(3_600),
                Arc::new(|| false),
            )
            .err()
        });
        let wait = Duration::from_secs(60);
        assert_eq!(gate.recv_timeout(wait), Ok(1));
        open.send(()).unwrap();
        assert_eq!(gate.recv_timeout(wait), Ok(2));
        extent.publish(1_280, 720);
        extent.publish(0, 0);
        open.send(()).unwrap();
        assert_eq!(gate.recv_timeout(wait), Ok(3));
        extent.publish(1_600, 900);
        open.send(()).unwrap();
        let e = started.join().unwrap();
        assert!(
            matches!(e, Some(ScreenError::Render(RenderError::SurfaceLost))),
            "{e:?}"
        );
        assert_eq!(*configured.lock().unwrap(), [(1_920, 1_080), (1_600, 900)]);
    }

    /// W3.5: a render thread left detached (past the startup's deadline,
    /// at a close, or after a failure it had not ended from by the
    /// deadline) may still make its surface on the window, which then
    /// stays open; one that ended lets it close.
    #[test]
    fn a_detached_renderer_keeps_the_window() {
        use crate::render_side::ScreenError;
        assert!(super::keeps_window(&ScreenError::NoStart));
        assert!(super::keeps_window(&ScreenError::Cancelled));
        assert!(super::keeps_window(&ScreenError::LeftRunning(Box::new(
            ScreenError::Render(render::RenderError::SurfaceLost)
        ))));
        assert!(!super::keeps_window(&ScreenError::EndedWhileStarting));
        assert!(!super::keeps_window(&ScreenError::PanickedWhileStarting(
            "x".to_owned()
        )));
        assert!(!super::keeps_window(&ScreenError::Render(
            render::RenderError::SurfaceLost
        )));
    }

    /// W3.5: a startup that failed is the run's failure, with why; a close
    /// before the first present ends the run as a close does.
    #[test]
    fn a_failed_startup_is_the_runs_failure() {
        use std::time::Duration;

        use crate::window::{StartEnd, StartFailure};
        let e = super::startup_end(StartEnd::Failed(StartFailure::NoFrame(
            Duration::from_secs(30),
        )))
        .unwrap_err();
        assert!(
            e.to_string().starts_with("the window was not shown: "),
            "{e}"
        );
        assert!(super::startup_end(StartEnd::Closed).is_ok());
    }

    /// W2.1: the render thread's panic is reported with its message and
    /// fails the run; a thread that did not end is reported and does not.
    #[test]
    fn a_render_panic_is_reported_and_fails_the_run() {
        use crate::render_side::RenderEnd;
        let panic = RenderEnd::Panicked("a frame fails (a test)".to_owned());
        assert_eq!(
            super::render_end_line(&panic).as_deref(),
            Some("render: the render thread panicked: a frame fails (a test)")
        );
        assert!(super::panicked(&panic).is_err());
        assert_eq!(
            super::render_end_line(&RenderEnd::Stuck).as_deref(),
            Some("render: the render thread did not end")
        );
        assert!(super::panicked(&RenderEnd::Stuck).is_ok());
        assert_eq!(super::render_end_line(&RenderEnd::Joined), None);
        assert!(super::panicked(&RenderEnd::Joined).is_ok());
    }

    /// W5.2: the render thread's end is reported past a log writer blocked
    /// in another thread (the reporter, holding the log's sink): the report
    /// enters the run's end first, so its record waits for the sink at
    /// most the finishing bound, and its line still reaches stderr; once
    /// the sink is free, the line reaches the log too.
    #[test]
    fn a_render_end_is_reported_past_a_blocked_log_writer() {
        use std::time::Duration;

        use crate::render_side::RenderEnd;
        let logs = tempfile::tempdir().unwrap();
        crate::log_file::start(logs.path(), "test");
        let held = crate::log_file::hold();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut err = Vec::new();
            super::report_render_end_to(&RenderEnd::Stuck, &mut err);
            let _ = tx.send(err);
        });
        let err = rx.recv_timeout(Duration::from_secs(10));
        drop(held);
        let err = err.expect("the report waited on the blocked writer");
        assert_eq!(
            String::from_utf8(err).unwrap(),
            "render: the render thread did not end\n"
        );
        super::report_render_end_to(&RenderEnd::Stuck, &mut Vec::new());
        let log = std::fs::read_to_string(logs.path().join("tapestry.log")).unwrap();
        assert!(
            log.contains("render: the render thread did not end"),
            "{log}"
        );
    }

    /// W5.1: a failed startup's end waits for its threads until the
    /// startup's deadline only, each told the same instant, and reports
    /// the render thread's end; a renderer left running keeps the window.
    #[test]
    fn a_failed_startups_end_is_due_by_its_deadline() {
        use std::cell::RefCell;
        use std::time::{Duration, Instant};

        use crate::render_side::RenderEnd;
        use crate::window::{StartEnd, StartFailure};
        let by = Instant::now() + Duration::from_millis(50);
        let seen = RefCell::new(Vec::new());
        let e = super::end_startup(
            StartEnd::Failed(StartFailure::NoFrame(Duration::from_secs(30))),
            by,
            super::InputThreads::default(),
            |at| seen.borrow_mut().push(("audio", at, true)),
            |at| {
                seen.borrow_mut().push(("render", at, true));
                RenderEnd::Stuck
            },
            |rendered, at| seen.borrow_mut().push(("close", at, rendered)),
        )
        .unwrap_err();
        assert!(e.to_string().starts_with("the window was not shown: "));
        assert_eq!(
            seen.into_inner(),
            [
                ("audio", by, true),
                ("render", by, true),
                ("close", by, false)
            ]
        );
    }

    /// W5.1: a thread joined by an instant is joined when it ends by then,
    /// and left running when it does not, the wait ending at the instant.
    #[test]
    fn a_thread_is_joined_by_an_instant_or_left() {
        use std::time::{Duration, Instant};
        let ended = std::thread::spawn(|| 7);
        assert_eq!(
            super::join_by(ended, Instant::now() + Duration::from_secs(10))
                .unwrap()
                .unwrap(),
            7
        );
        let (release, held) = std::sync::mpsc::channel::<()>();
        let running = std::thread::spawn(move || {
            let _ = held.recv_timeout(Duration::from_secs(10));
        });
        let by = Instant::now() + Duration::from_millis(100);
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(super::join_by(running, by).is_none());
        });
        let left = rx.recv_timeout(Duration::from_secs(5));
        drop(release);
        assert_eq!(left, Ok(true), "the join waited past its instant");
    }

    /// An input thread whose wake is blocked (until the sender returned is
    /// used or dropped, at most 10 s), its wake under way.
    fn blocked_input() -> (super::InputThreads, std::sync::mpsc::Sender<()>) {
        use std::time::Duration;
        let (entered_tx, entered) = std::sync::mpsc::channel();
        let (release, released) = std::sync::mpsc::channel::<()>();
        let waker = input::Waker::new().unwrap();
        let t = input::ClockedThread::spawn(
            input::QpcClock::start(),
            super::sources(),
            &waker,
            move |_, _| {
                let _ = entered_tx.send(());
                let _ = released.recv_timeout(Duration::from_secs(10));
                input::Phase::Tail
            },
        )
        .unwrap();
        entered.recv_timeout(Duration::from_secs(5)).unwrap();
        (super::InputThreads::clocked(t), release)
    }

    /// W6.1: a failed startup's end, on each of its paths (the render
    /// thread not started, the first present not reached), leaves an input
    /// thread whose wake is blocked unjoined, so the reason is reported by
    /// the deadline.
    #[test]
    fn a_failed_startups_end_leaves_a_blocked_input_thread() {
        use std::time::{Duration, Instant};

        use crate::render_side::{RenderEnd, ScreenError};
        use crate::window::{Readiness, StartEnd, StartFailure, WindowShown};

        let (inputs, release) = blocked_input();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let by = Instant::now() + Duration::from_millis(50);
            let e = super::end_startup(
                StartEnd::Failed(StartFailure::NoFrame(Duration::from_secs(30))),
                by,
                inputs,
                |_| {},
                |_| RenderEnd::Joined,
                |_, _| {},
            );
            let _ = tx.send(e.is_err());
        });
        let ended = rx.recv_timeout(Duration::from_secs(5));
        drop(release);
        assert_eq!(ended, Ok(true), "the end waited for the input thread");

        let (inputs, release) = blocked_input();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let shown = WindowShown::settled(Readiness::Pending);
            let e = super::not_started(&shown, inputs, ScreenError::NoStart, |_, _| {});
            let _ = tx.send(e.is_err());
        });
        let ended = rx.recv_timeout(Duration::from_secs(5));
        drop(release);
        assert_eq!(ended, Ok(true), "the end waited for the input thread");
    }

    /// W6.5: a render thread's failure that finds the window closed (the
    /// close settled the startup first) ends the run as the close; one
    /// that finds the startup pending fails it.
    #[test]
    fn a_failure_after_the_close_ends_as_the_close() {
        use crate::render_side::ScreenError;
        use crate::window::{Readiness, WindowShown};

        let failure = || ScreenError::Render(render::RenderError::SurfaceLost);
        let closed = WindowShown::settled(Readiness::Closed);
        let ended = super::not_started(
            &closed,
            super::InputThreads::default(),
            failure(),
            |_, _| {},
        );
        assert!(ended.is_ok(), "{ended:?}");
        assert_eq!(closed.readiness(), Readiness::Closed);
        let pending = WindowShown::settled(Readiness::Pending);
        assert!(
            super::not_started(
                &pending,
                super::InputThreads::default(),
                failure(),
                |_, _| {}
            )
            .is_err()
        );
    }

    /// W4.2: a present tap whose reconfigure the surface refused fails the
    /// factory's build, which the startup builds again; a surface that
    /// cannot be copied from is a note, and the build goes on.
    #[cfg(feature = "dev-tools")]
    #[test]
    fn a_refused_tap_reconfigure_fails_the_factory() {
        use render::{RenderError, TapError};
        let e = super::tap_outcome(Err(TapError::Configure(RenderError::NoArea))).unwrap_err();
        assert!(e.is_retryable_configure(), "{e:?}");
        assert!(super::tap_outcome(Err(TapError::Unsupported("no copies (a test)"))).is_ok());
        assert!(super::tap_outcome(Ok(())).is_ok());
    }
}
