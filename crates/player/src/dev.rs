//! Development features, compiled only with the `dev-tools` feature.
//!
//! `play <chart> --dev-scripted-input <log>` plays the chart on the same
//! threads as the game, without a window or devices: the input log's
//! events drive the input side as a script on the play's timeline, fed by
//! the clocked input thread, the audio engine plays into a recording of a
//! simulated device paced by the clock, and the renderer draws offscreen
//! on WARP. `play --auto <chart> --dev-headless` runs autoplay the same
//! way. `--dev-frames <dir>` also writes a READY frame, a play frame
//! and the end screen there as PNG files. `--dev-overlay` shows the
//! measurement overlay from the start. `--dev-start <ms>` plays a mid-chart
//! start from that time of the chart to its end. `--dev-size <W>x<H>` sets
//! the offscreen target's size.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use anyhow::Context as _;
use audio::{AudioOutput, OutputError, RecordingOutput, SimConfig, SimDevice, Wake};
use bms_model::{TimeSource, TimeUs};
use game::Wakes;
use input::{DeviceKind, QpcClock, ScriptedInput};
use replay::DecodeLimits;

use crate::args::{Command, UsageError};
use crate::measure::Drawn;
use crate::recording::SoundRecording;
use crate::render_side::{FrameSink, Screen};

pub mod checkpoints;
mod decision_faults;
pub mod loop_probe;
pub mod present_shot;
pub mod scenario;
pub mod skin_clock;
pub mod test_device;
pub mod transitions;

pub use decision_faults::DecisionFaults;

/// How long each loudness measurement holds before its first block, in
/// milliseconds (a script's `slow-measuring`): a load's and the
/// background's alike.
static SLOW_MEASURING: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Every loudness measurement from now on holds `ms` before its first
/// block (`slow-measuring`).
pub fn slow_measuring(ms: u64) {
    SLOW_MEASURING.store(ms, Ordering::Relaxed);
}

/// Holds a measurement as `slow-measuring` says, asking `stop` every
/// 10 ms as a measurement asks before each block: `false` once it says
/// to stop.
pub fn hold_measuring(stop: &mut dyn FnMut() -> bool) -> bool {
    let total = Duration::from_millis(SLOW_MEASURING.load(Ordering::Relaxed));
    if total.is_zero() {
        return true;
    }
    println!("dev: the measurement holds {} ms", total.as_millis());
    let _stall = Stall::begin();
    let began = std::time::Instant::now();
    loop {
        if stop() {
            return false;
        }
        let held = began.elapsed();
        if held >= total {
            return true;
        }
        std::thread::sleep((total - held).min(Duration::from_millis(10)));
    }
}

/// How long the next load's decode holds at its first decoded file, ms
/// (a script's `slow-decoding`).
static SLOW_DECODING: AtomicU64 = AtomicU64::new(0);
/// How long the render thread holds the next attempt's preparation, ms
/// (a script's `slow-preparing`).
static SLOW_PREPARING: AtomicU64 = AtomicU64::new(0);
/// How long the next pending play skin's specialization waits after
/// its wait is shown, before its job starts, ms (a script's
/// `slow-specializing`).
static SLOW_SPECIALIZING: AtomicU64 = AtomicU64::new(0);
/// How long the render thread holds the next chart's load, ms (a
/// script's `slow-chart-load`).
static SLOW_CHART_LOAD: AtomicU64 = AtomicU64::new(0);
/// A load's phase holds now (`slow-decoding`, `slow-measuring`,
/// `slow-preparing`): a `press-loading` press waits for it.
static STALLED: AtomicBool = AtomicBool::new(false);

/// Marks a hold for its length.
struct Stall;

impl Stall {
    fn begin() -> Self {
        STALLED.store(true, Ordering::SeqCst);
        Self
    }
}

impl Drop for Stall {
    fn drop(&mut self) {
        STALLED.store(false, Ordering::SeqCst);
    }
}
/// The phase of the next load in which F2 is pressed on the window (a
/// script's `press-loading`): one of [`LoadPhase`], `u8::MAX` for none.
static PRESS_LOADING: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(u8::MAX);

/// A phase of a load the game thread waits through, serving the
/// adjustments.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LoadPhase {
    /// The sounds decode.
    Decoding,
    /// The loudness is measured.
    Measuring,
    /// The render thread prepares the attempt.
    Preparing,
    /// The render thread loads the chart.
    ChartLoad,
}

impl LoadPhase {
    /// The phase a script names.
    pub fn named(name: &str) -> Option<Self> {
        match name {
            "decoding" => Some(Self::Decoding),
            "measuring" => Some(Self::Measuring),
            "preparing" => Some(Self::Preparing),
            "chart-load" => Some(Self::ChartLoad),
            _ => None,
        }
    }
}

/// The next load's decode holds `ms` at its first decoded file
/// (`slow-decoding`).
pub fn slow_decoding(ms: u64) {
    SLOW_DECODING.store(ms, Ordering::Relaxed);
}

/// Holds the decode as `slow-decoding` says, once: on the decode's own
/// thread, while the game thread serves the adjustments.
pub fn hold_decoding() {
    hold(LoadPhase::Decoding);
}

/// The render thread holds the next chart's load `ms`
/// (`slow-chart-load`).
pub fn slow_chart_load(ms: u64) {
    SLOW_CHART_LOAD.store(ms, Ordering::Relaxed);
}

/// Holds `phase` on the thread running it as its `slow-` step says, once.
/// Only a phase the render thread runs holds here.
pub fn hold(phase: LoadPhase) {
    let (slow, what) = match phase {
        LoadPhase::ChartLoad => (&SLOW_CHART_LOAD, "the chart's load"),
        LoadPhase::Preparing => (&SLOW_PREPARING, "the preparation"),
        LoadPhase::Decoding => (&SLOW_DECODING, "the decode"),
        LoadPhase::Measuring => return,
    };
    let ms = slow.swap(0, Ordering::Relaxed);
    if ms > 0 {
        println!("dev: {what} holds {ms} ms");
        let _stall = Stall::begin();
        std::thread::sleep(Duration::from_millis(ms));
    }
}

/// The render thread holds the next attempt's preparation `ms`
/// (`slow-preparing`).
pub fn slow_preparing(ms: u64) {
    SLOW_PREPARING.store(ms, Ordering::Relaxed);
}

/// Holds the attempt's preparation on the render thread as
/// `slow-preparing` says, once, while the game thread waits for it.
pub fn hold_preparing() {
    hold(LoadPhase::Preparing);
}

/// F2 is pressed on the window at the first wait of `phase` in the next
/// load (`press-loading`): an autoplay session's speed key, which reaches
/// the adjustments through the window's queue.
pub fn press_loading(phase: LoadPhase) {
    PRESS_LOADING.store(phase as u8, Ordering::Relaxed);
}

/// Presses F2 on the window when a `press-loading` press is due in
/// `phase`, the load's phase now, while that phase holds.
pub fn press_due(controls: &crate::controls::Controls, phase: LoadPhase) {
    // Due in the loading state: the decision screen before it discards
    // every press, so one there stays due.
    if !STALLED.load(Ordering::SeqCst) || !controls.ingress().is_open() {
        return;
    }
    let due = PRESS_LOADING
        .compare_exchange(phase as u8, u8::MAX, Ordering::Relaxed, Ordering::Relaxed)
        .is_ok();
    if due {
        controls.window_key(1, input::WindowKeyEvent::Press, false);
        controls.window_key(1, input::WindowKeyEvent::Release, false);
        println!("dev: F2 pressed while {phase:?}");
    }
}

/// A script's quit key press during a load (`quit-decoding`,
/// `quit-measuring`), from the load's job thread: pressed once the
/// loading state shows, the decision screen before it discarding every
/// press, at most [`STEP_TIMEOUT`] later. Never from the game thread,
/// which serves the decision screen's deadline meanwhile.
pub fn quit_loading(controls: &crate::controls::Controls) {
    let began = std::time::Instant::now();
    while !controls.ingress().is_open() && !controls.quitting() && began.elapsed() < STEP_TIMEOUT {
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    controls.command(game::Command::Quit);
}

/// What a script does to the next specialization of its stage (a pending
/// play skin's, or a result skin's image stage or layout) once its Lua
/// executes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Specializing {
    /// Press the quit key (`quit-specializing`).
    Quit,
    /// Close the window (`close-specializing`).
    Close,
    /// Fail the input thread, as its hook's end does
    /// (`input-failure-specializing`).
    InputFailure,
    /// Hold every VM's destruction, press the quit key, and close the
    /// window once the quit has waited past the stop bound
    /// (`escalate-specializing`).
    Escalate,
    /// As [`Escalate`](Self::Escalate), failing the input thread instead
    /// of closing (`escalate-input-failure-specializing`).
    EscalateInputFailure,
}

impl Specializing {
    /// The mode a script or `--dev-specializing` names.
    pub fn named(name: &str) -> Option<Self> {
        match name {
            "quit" => Some(Self::Quit),
            "close" => Some(Self::Close),
            "input-failure" => Some(Self::InputFailure),
            "escalate" => Some(Self::Escalate),
            "escalate-input-failure" => Some(Self::EscalateInputFailure),
            _ => None,
        }
    }

    /// The mode and the stage a script or `--dev-specializing` names: a
    /// play skin's mode alone, a result skin's with `result-image-` or
    /// `result-layout-` before it.
    pub fn staged(name: &str) -> Option<(SpecializingStage, Self)> {
        if let Some(mode) = name.strip_prefix("result-image-") {
            Self::named(mode).map(|m| (SpecializingStage::ResultImage, m))
        } else if let Some(mode) = name.strip_prefix("result-layout-") {
            Self::named(mode).map(|m| (SpecializingStage::ResultLayout, m))
        } else {
            Self::named(name).map(|m| (SpecializingStage::Play, m))
        }
    }

    /// Whether every VM's destruction is held and the quit pressed first.
    const fn escalates(self) -> bool {
        matches!(self, Self::Escalate | Self::EscalateInputFailure)
    }
}

/// Whose job a [`Specializing`] step acts on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SpecializingStage {
    /// A pending play skin's specialization.
    Play,
    /// A result skin's image stage in an attempt's Preparing.
    ResultImage,
    /// A result skin's layout on P or a switch.
    ResultLayout,
}

/// The specialization's script step armed, the stage it acts on, its
/// steps' baseline, and when an escalation's quit was pressed.
#[expect(
    clippy::type_complexity,
    reason = "one armed step, read and written whole under its lock"
)]
static SPECIALIZING: Mutex<Option<(Specializing, SpecializingStage, u64, Option<Instant>)>> =
    Mutex::new(None);

/// Instruction hook steps past the job's start that show its Lua
/// executing.
const SPECIALIZING_STEPS: u64 = 20;

/// The armed quit was pressed during a specialization, until a practice's
/// rounds take it as their expected end.
static SPECIALIZATION_QUIT: AtomicBool = AtomicBool::new(false);

/// Whether the armed quit was pressed during a specialization, taken: a
/// practice's rounds, back on their page, end there.
pub fn take_specialization_quit() -> bool {
    SPECIALIZATION_QUIT.swap(false, Ordering::AcqRel)
}

/// The armed step waits for the attempt's audio readiness
/// (`specializing-at-audio`): 0 off, 1 waiting, 2 reached.
static SPECIALIZING_AT_AUDIO: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

/// The armed step acts only once the attempt's audio readiness begins
/// (`specializing-at-audio`): the loading wait was left while the job
/// ran, and the step's signal comes outside the job's own wait.
pub fn specializing_at_audio() {
    SPECIALIZING_AT_AUDIO.store(1, Ordering::Release);
}

/// The attempt's audio readiness begins: a step held by
/// `specializing-at-audio` acts from here.
pub fn audio_readiness_began() {
    let _ = SPECIALIZING_AT_AUDIO.compare_exchange(1, 2, Ordering::AcqRel, Ordering::Acquire);
}

/// Arms `s` for the next specialization at `stage`.
pub fn specializing(stage: SpecializingStage, s: Specializing) {
    *SPECIALIZING.lock().unwrap_or_else(PoisonError::into_inner) = Some((s, stage, u64::MAX, None));
}

/// Whether a step is armed for the next play skin specialization
/// (`<mode>-specializing`): the decision screen's early start declines,
/// so the step acts on Preparing's job, the one it names.
pub fn play_specializing_armed() -> bool {
    SPECIALIZING
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .is_some_and(|(_, stage, _, _)| stage == SpecializingStage::Play)
}

/// The next specialization holds `ms` once its wait is shown
/// (`slow-specializing`).
pub fn slow_specializing(ms: u64) {
    SLOW_SPECIALIZING.store(ms, Ordering::Relaxed);
}

/// A specialization's job starts, its wait shown: it holds as
/// `slow-specializing` says, once, so the wait is drawn; an armed step
/// counts the Lua's steps from here, and an escalation holds every VM's
/// destruction.
pub fn specialization_began() {
    let ms = SLOW_SPECIALIZING.swap(0, Ordering::Relaxed);
    if ms > 0 {
        println!("dev: the specialization holds {ms} ms");
        std::thread::sleep(Duration::from_millis(ms));
    }
    stage_began(SpecializingStage::Play);
}

/// A job of `stage` starts: an armed step for that stage counts the Lua's
/// steps from here, and an escalation holds every VM's destruction.
pub fn stage_began(stage: SpecializingStage) {
    let mut armed = SPECIALIZING.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some((s, at, from, _)) = armed.as_mut()
        && *at == stage
    {
        *from = skin_beatoraja::vm_hooks::steps();
        if s.escalates() {
            skin_beatoraja::vm_hooks::hold();
        }
    }
}

/// Acts on the armed step once the specialization's Lua executes, asked
/// at each look of the job's wait and at every other look at the run's end
/// before recording opens, from the audio readiness on while
/// `specializing-at-audio` holds it; `fail_input` fails the input thread.
pub fn specialization_signal(controls: &crate::controls::Controls, fail_input: impl Fn()) {
    if SPECIALIZING_AT_AUDIO.load(Ordering::Acquire) == 1 {
        return;
    }
    let mut armed = SPECIALIZING.lock().unwrap_or_else(PoisonError::into_inner);
    let Some((s, _, from, quit_at)) = armed.as_mut() else {
        return;
    };
    if skin_beatoraja::vm_hooks::steps() < from.saturating_add(SPECIALIZING_STEPS) {
        return;
    }
    let quit = || {
        controls.command(game::Command::Quit);
        println!("dev: quit pressed while specializing");
    };
    let close = || {
        controls.close();
        println!("dev: closed while specializing");
    };
    let fail = || {
        fail_input();
        println!("dev: input failed while specializing");
    };
    match (*s, *quit_at) {
        (Specializing::Quit, _) => {
            quit();
            SPECIALIZATION_QUIT.store(true, Ordering::Release);
            *armed = None;
        }
        (Specializing::Close, _) => {
            close();
            *armed = None;
        }
        (Specializing::InputFailure, _) => {
            fail();
            *armed = None;
        }
        (Specializing::Escalate | Specializing::EscalateInputFailure, None) => {
            quit();
            *quit_at = Some(Instant::now());
        }
        (s, Some(at)) => {
            if at.elapsed() >= crate::imports::STOP_WAIT + Duration::from_millis(500) {
                if s == Specializing::Escalate {
                    close();
                } else {
                    fail();
                }
                *armed = None;
            }
        }
    }
}

/// Prints the adjustments' published hi-speed after `phase` of a load.
pub fn print_adjustments(phase: &str, driver: Option<&game::AdjustDriver>) {
    let Some(h) = driver.and_then(|d| d.snapshot().hispeed) else {
        return;
    };
    let (n, d) = (u128::from(h.num()), u128::from(h.den()));
    let x = (200 * n + d) / (2 * d);
    println!(
        "dev: adjustments after {phase}: hi-speed {}.{:02}",
        x / 100,
        x % 100
    );
}
/// Background measurements hold at their gate (`hold-background`).
static GATE_ARMED: AtomicBool = AtomicBool::new(false);

/// A background measurement holds at its gate.
static GATE_HELD: AtomicBool = AtomicBool::new(false);

/// Every background measurement from now on holds at its gate until
/// [`release_background`] (`hold-background`).
pub fn hold_background() {
    GATE_ARMED.store(true, Ordering::SeqCst);
}

/// Releases the gate: the measurement held there goes on, and none holds
/// there again.
pub fn release_background() {
    GATE_ARMED.store(false, Ordering::SeqCst);
}

/// Whether a background measurement holds at its gate.
pub fn background_held() -> bool {
    GATE_HELD.load(Ordering::SeqCst)
}

/// Clears [`GATE_HELD`] however the hold ends.
struct Held;

impl Drop for Held {
    fn drop(&mut self) {
        GATE_HELD.store(false, Ordering::SeqCst);
    }
}

/// Holds a background measurement under way at its gate while
/// `hold-background` holds it, asking `stop` every 10 ms as a
/// measurement asks before each block: `false` once it says to stop.
pub fn background_gate(stop: &dyn Fn() -> bool) -> bool {
    if !GATE_ARMED.load(Ordering::SeqCst) {
        return true;
    }
    let _held = Held;
    // Printed before the hold is published: a script waiting on it reads
    // the line before anything it does next.
    println!("dev: the background measurement holds at its gate");
    GATE_HELD.store(true, Ordering::SeqCst);
    while GATE_ARMED.load(Ordering::SeqCst) {
        if stop() {
            println!("dev: the background measurement stopped at its gate");
            return false;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    true
}

/// Prints, to the console only, which window took the foreground when the
/// game's window lost focus: its process's executable name and its window
/// class, with the time on the game's clock (µs since start). A focus loss
/// aborts the play (design.md "Play Lifecycle"), so this tells what did it.
pub fn print_foreground(now: TimeUs) {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{
        OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
        QueryFullProcessImageNameW,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        GetClassNameW, GetForegroundWindow, GetWindowThreadProcessId,
    };
    use windows::core::PWSTR;

    // SAFETY: plain queries of the foreground window and its process; the
    // buffers outlive the calls and the process handle is closed.
    let (class, process) = unsafe {
        let hwnd = GetForegroundWindow();
        let mut class = [0_u16; 256];
        let n = usize::try_from(GetClassNameW(hwnd, &mut class)).unwrap_or(0);
        let class = String::from_utf16_lossy(&class[..n]);
        let mut pid = 0;
        GetWindowThreadProcessId(hwnd, Some(&raw mut pid));
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid)
            .ok()
            .and_then(|h| {
                let mut buf = [0_u16; 1024];
                let mut len = buf.len() as u32;
                let ok = QueryFullProcessImageNameW(
                    h,
                    PROCESS_NAME_WIN32,
                    PWSTR(buf.as_mut_ptr()),
                    &raw mut len,
                )
                .is_ok();
                let _ = CloseHandle(h);
                ok.then(|| String::from_utf16_lossy(&buf[..len as usize]))
            });
        (class, process)
    };
    // The executable's name only: its path may hold the user's name.
    let name = process
        .as_deref()
        .and_then(|p| Path::new(p).file_name())
        .map_or_else(
            || "unknown".to_owned(),
            |n| n.to_string_lossy().into_owned(),
        );
    println!(
        "dev: focus lost at {} us to {name} (window class {class})",
        now.0
    );
}

/// `--dev-tools-probe`: says the build has the development features.
pub fn probe() -> ExitCode {
    // CI searches release binaries for this exact string to prove the
    // feature is absent from production builds.
    println!("tapestry dev-tools enabled");
    ExitCode::SUCCESS
}

/// The arguments of `measure play [--perfect] <chart>`, after `measure`.
///
/// # Errors
///
/// The usage error for anything but `play`, one chart and `--perfect`.
pub fn measure_args(p: &mut lexopt::Parser) -> Result<Command, UsageError> {
    const MEASURE_USAGE: &str = "usage: tapestry measure play [--perfect] <chart.bms>";
    match p.next()? {
        Some(lexopt::Arg::Value(v)) if v == "play" => {}
        Some(lexopt::Arg::Value(v)) if v == "select" => {
            return match p.next()? {
                None => Ok(Command::MeasureSelect),
                Some(other) => Err(other.unexpected().into()),
            };
        }
        Some(other) => return Err(other.unexpected().into()),
        None => return Err(UsageError::Usage(MEASURE_USAGE.to_owned())),
    }
    let mut chart = None;
    let mut perfect = false;
    while let Some(arg) = p.next()? {
        match arg {
            lexopt::Arg::Value(v) if chart.is_none() => chart = Some(PathBuf::from(v)),
            // A second `--perfect` is unknown, as a second chart is.
            lexopt::Arg::Long("perfect") if !perfect => perfect = true,
            other => return Err(other.unexpected().into()),
        }
    }
    let Some(chart) = chart else {
        return Err(UsageError::Usage(format!(
            "measure play needs a chart file\n{MEASURE_USAGE}"
        )));
    };
    Ok(Command::Measure { chart, perfect })
}

/// The offscreen target's size without `--dev-size` or a scenario's `size`.
pub const DEFAULT_SIZE: (u32, u32) = (1280, 720);

/// The largest side `--dev-size` and a scenario's `size` take: what the
/// renderer's offscreen target is sure to hold.
pub const MAX_SIZE_SIDE: u32 = 8192;

/// `w`×`h` if each side is 1 to [`MAX_SIZE_SIDE`].
///
/// # Errors
///
/// Why it is not.
pub fn checked_size(w: i64, h: i64) -> Result<(u32, u32), String> {
    let side = |v: i64| {
        u32::try_from(v)
            .ok()
            .filter(|s| (1..=MAX_SIZE_SIDE).contains(s))
    };
    match (side(w), side(h)) {
        (Some(w), Some(h)) => Ok((w, h)),
        _ => Err(format!(
            "a size of {w}x{h}: each side must be 1 to {MAX_SIZE_SIDE}"
        )),
    }
}

/// The value of `flag` (`--dev-size` or `--dev-window`): `<W>x<H>`.
fn size(p: &mut lexopt::Parser, flag: &str) -> Result<(u32, u32), UsageError> {
    let value = p.value()?;
    let value = value.to_string_lossy();
    let parsed = value
        .split_once('x')
        .and_then(|(w, h)| Some((w.parse().ok()?, h.parse().ok()?)));
    let Some((w, h)) = parsed else {
        return Err(UsageError::Usage(format!("{flag} takes <W>x<H>")));
    };
    checked_size(w, h).map_err(UsageError::Usage)
}

/// The development options of `play`.
#[derive(Debug, Default)]
pub struct Options {
    /// The input log to play.
    pub scripted_input: Option<PathBuf>,
    /// Where to write frames.
    pub frames: Option<PathBuf>,
    /// The offscreen target's size (`--dev-size`), for a headless run.
    pub size: Option<(u32, u32)>,
    /// Retry once at the first end screen and quit at the second, to
    /// measure the retry time without a key press.
    pub auto_retry: bool,
    /// Settings keys pressed by themselves when the first play reaches
    /// `adjust_at_ms`.
    pub adjust_in_play: Vec<game::Adjust>,
    /// Settings keys pressed by themselves at the first end screen.
    pub adjust_on_end: Vec<game::Adjust>,
    /// The chart time, ms, at which `adjust_in_play` is pressed.
    pub adjust_at_ms: i64,
    /// F1 and F2, by scan code, pressed and released on a scripted play's
    /// keyboard at `adjust_at_ms` (`--dev-speed`): packets the adjustment
    /// tap observes and recording does not, as the speed keys are.
    pub speed_keys: Vec<u32>,
    /// Keys held on a scripted play's keyboard while it loads, before its
    /// first opening (`--dev-loading`): each by scan code with its press and
    /// release times after loading starts, fed only to the adjustment tap.
    pub loading_keys: Vec<(u32, TimeUs, TimeUs)>,
    /// How long after a cancelled READY's release a scripted play's rearm
    /// is answered at the earliest (`--dev-rearm-delay <ms>`): a game thread
    /// late to ask, made on purpose, which the script's chart times do not
    /// follow.
    pub rearm_delay: TimeUs,
    /// Show the measurement overlay from the start, without its key.
    pub overlay: bool,
    /// The result screen's input, scripted (`--dev-result`): `next`,
    /// `prev`, `back` and `retry`, one step each time a result is drawn.
    pub result: Option<SelectScript>,
    /// Run autoplay headless: a recording of a simulated audio device and
    /// WARP offscreen, as a scripted run.
    pub headless: bool,
    /// Play generated input that hits every note, with key sounds sent from
    /// judgments, and save the play: the perfect measurement.
    pub perfect: bool,
    /// How long the render thread's answer to a preparation or a chart's
    /// load, and its end, are waited for, in place of the production bounds
    /// (`--dev-render-timeout <seconds>`): a run on WARP on a loaded machine
    /// can take tens of seconds for a frame.
    pub render_timeout: Option<std::time::Duration>,
    /// Play a mid-chart start from this time of the chart's 1× time to its
    /// end (`--dev-start <ms>`; design.md "Shortening Launch-Based Checks").
    pub start: Option<TimeUs>,
}

impl Options {
    /// Applies the options to a play's rig, the same on every path that
    /// plays a chart (`play`, interactive or headless).
    pub fn tune(self, rig: &mut crate::play::PlayerRig<'_>) {
        if self.auto_retry {
            rig.auto_retries = 1;
            rig.quit_after_end = Some(Duration::from_millis(300));
        }
        if self.overlay {
            rig.controls.toggle_overlay();
        }
        if let Some(bound) = self.render_timeout {
            rig.render.set_timeouts(bound, bound);
        }
        rig.adjust_in_play = self.adjust_in_play;
        rig.adjust_at = TimeUs(self.adjust_at_ms.saturating_mul(1_000));
        rig.adjust_on_end = self.adjust_on_end;
        rig.result_script = self.result;
        rig.loading_script = !self.loading_keys.is_empty();
        rig.speed_in_play = self.speed_keys;
    }

    /// The session's input with the development options applied: an input
    /// log or the perfect measurement in place of the devices.
    ///
    /// # Errors
    ///
    /// A usage error for options that cannot go together: two of autoplay,
    /// an input log and the perfect measurement, or `--dev-headless`
    /// without generated input.
    pub fn play_input(&self, input: crate::PlayInput) -> Result<crate::PlayInput, UsageError> {
        let log = self.scripted_input.clone();
        let auto = matches!(input, crate::PlayInput::Autoplay);
        // Autoplay plays whole charts only.
        if self.start.is_some() && (auto || self.perfect) {
            return Err(UsageError::Usage(
                "--dev-start cannot be used with --auto or --dev-perfect".to_owned(),
            ));
        }
        match input {
            crate::PlayInput::Autoplay if log.is_some() => Err(UsageError::Usage(
                "--auto and --dev-scripted-input cannot be used together".to_owned(),
            )),
            _ if self.perfect && (auto || log.is_some()) => Err(UsageError::Usage(
                "--dev-perfect cannot be used with --auto or --dev-scripted-input".to_owned(),
            )),
            crate::PlayInput::Autoplay => Ok(input),
            _ if self.perfect => Ok(crate::PlayInput::Perfect),
            _ if self.headless => Err(UsageError::Usage(
                "--dev-headless needs --auto or --dev-perfect".to_owned(),
            )),
            _ => Ok(log.map_or(input, |log| {
                let at = TimeUs(self.adjust_at_ms.saturating_mul(1_000));
                crate::PlayInput::Script(ScriptInput {
                    log,
                    speed: self.speed_keys.iter().map(|&k| (k, at)).collect(),
                    loading: self.loading_keys.clone(),
                    rearm_delay: self.rearm_delay,
                })
            })),
        }
    }

    /// Takes the long option `name` (without its dashes) and its value as a
    /// development option of `play`.
    ///
    /// # Errors
    ///
    /// An option `play` does not take, or a missing or bad value.
    pub fn take(&mut self, name: &str, p: &mut lexopt::Parser) -> Result<(), UsageError> {
        match name {
            "dev-auto-retry" => self.auto_retry = true,
            "dev-overlay" => self.overlay = true,
            "dev-headless" => self.headless = true,
            "dev-perfect" => self.perfect = true,
            "dev-adjust-at" => {
                self.adjust_at_ms = p.value()?.to_string_lossy().parse().map_err(|_| {
                    UsageError::Usage("--dev-adjust-at takes milliseconds".to_owned())
                })?;
            }
            "dev-adjust" => {
                self.adjust_in_play =
                    adjust_keys(&p.value()?.to_string_lossy()).map_err(UsageError::Usage)?;
            }
            "dev-loading" => {
                self.loading_keys =
                    loading_keys(&p.value()?.to_string_lossy()).map_err(UsageError::Usage)?;
            }
            "dev-speed" => {
                self.speed_keys =
                    speed_keys(&p.value()?.to_string_lossy()).map_err(UsageError::Usage)?;
            }
            "dev-adjust-end" => {
                self.adjust_on_end =
                    adjust_keys(&p.value()?.to_string_lossy()).map_err(UsageError::Usage)?;
            }
            "dev-scripted-input" => self.scripted_input = Some(PathBuf::from(p.value()?)),
            "dev-frames" => self.frames = Some(PathBuf::from(p.value()?)),
            "dev-size" => self.size = Some(size(p, "--dev-size")?),
            "dev-render-timeout" => self.render_timeout = Some(render_timeout(p)?),
            "dev-start" => self.start = Some(start(p)?),
            "dev-rearm-delay" => {
                let bad = || UsageError::Usage("--dev-rearm-delay takes milliseconds".to_owned());
                let ms: u32 = p.value()?.to_string_lossy().parse().map_err(|_| bad())?;
                self.rearm_delay = TimeUs(i64::from(ms) * 1_000);
            }
            "dev-result" => {
                let steps = p.value()?;
                self.result =
                    Some(SelectScript::parse(&steps.to_string_lossy()).map_err(UsageError::Usage)?);
            }
            _ => return Err(UsageError::Unknown(format!("--{name}"))),
        }
        Ok(())
    }
}

/// The value of `--dev-start`: whole milliseconds, 0 or more, as a time.
fn start(p: &mut lexopt::Parser) -> Result<TimeUs, UsageError> {
    let bad = || UsageError::Usage("--dev-start takes milliseconds, 0 or more".to_owned());
    let ms: i64 = p.value()?.to_string_lossy().parse().map_err(|_| bad())?;
    if ms < 0 {
        return Err(bad());
    }
    ms.checked_mul(1_000).map(TimeUs).ok_or_else(bad)
}

/// The uploader's slice pinned for the run, µs; 0 for none
/// (`--dev-upload-slice-us`).
static UPLOAD_SLICE_US: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Pins the uploader's slice of every frame boundary to `us` µs for the
/// rest of the run (`--dev-upload-slice-us`).
pub fn pin_upload_slice(us: u64) {
    UPLOAD_SLICE_US.store(us, std::sync::atomic::Ordering::Relaxed);
}

/// The uploader's slice pinned for the run, if any.
pub fn pinned_upload_slice() -> Option<std::time::Duration> {
    let us = UPLOAD_SLICE_US.load(std::sync::atomic::Ordering::Relaxed);
    (us > 0).then(|| std::time::Duration::from_micros(us))
}

/// The early request's send held this long after the decision's early
/// specialization ended, ms; 0 for none (`--dev-early-delay`): a fault
/// that makes the early staging miss the reveal.
static EARLY_DELAY_MS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Holds every early request's send `ms` after its specialization ended,
/// for the rest of the run (`--dev-early-delay`).
pub fn delay_early(ms: u64) {
    EARLY_DELAY_MS.store(ms, std::sync::atomic::Ordering::Relaxed);
}

/// Whether the early request of a specialization that ended `ended_for`
/// ago is sent now: at once without `--dev-early-delay`, else once the
/// delay has passed.
pub fn early_send_due(ended_for: std::time::Duration) -> bool {
    let ms = EARLY_DELAY_MS.load(std::sync::atomic::Ordering::Relaxed);
    ended_for >= std::time::Duration::from_millis(ms)
}

/// The value of `--dev-render-timeout`, in seconds.
fn render_timeout(p: &mut lexopt::Parser) -> Result<std::time::Duration, UsageError> {
    let secs = p
        .value()?
        .to_string_lossy()
        .parse()
        .map_err(|_| UsageError::Usage("--dev-render-timeout takes seconds".to_owned()))?;
    Ok(std::time::Duration::from_secs(secs))
}

/// The development options of song selection (`tapestry [--auto]`).
#[derive(Debug, Default)]
pub struct SelectOptions {
    /// Run headless: a recording of a simulated audio device, WARP
    /// offscreen and no window; needs `--auto` and a script.
    pub headless: bool,
    /// The select screen's input, scripted (`--dev-select`).
    pub script: Option<SelectScript>,
    /// The wait between scan passes (`--dev-rescan-ms`).
    pub rescan_ms: Option<u64>,
    /// Where to write frames (`--dev-frames`): the select screen's first
    /// frame, and the first play's READY state, play and end frames.
    pub frames: Option<PathBuf>,
    /// The offscreen target's size (`--dev-size`), for a headless run.
    pub size: Option<(u32, u32)>,
    /// A window of this client size, in physical pixels, at the chosen
    /// monitor's top-left corner in place of the borderless fullscreen one
    /// (`--dev-window <W>x<H>`): a real-app check at a set render size on
    /// any monitor, with the window's own input.
    pub window: Option<(u32, u32)>,
    /// The render thread's bounds, as [`Options::render_timeout`]
    /// (`--dev-render-timeout`).
    pub render_timeout: Option<std::time::Duration>,
    /// How long the end of the run waits for the scan and the background
    /// measurement to stop, in place of [`crate::shelf::STOP_TIMEOUT`]
    /// (`--dev-stop-timeout <seconds>`): a loaded machine can starve their
    /// background-mode threads for seconds.
    pub stop_timeout: Option<std::time::Duration>,
    /// The speculative permits asked for in place of the setting's one
    /// (`--dev-speculative-permits <n>`), within the machine's bounds and
    /// only while speculation is on: the select screen measured at caps 1
    /// and 2 (design.md "Load Pipeline", System friendliness).
    pub speculative_permits: Option<usize>,
    /// The named pipe a test device's runner asks for the window's own
    /// shots on (`--dev-shot-pipe <name>`, [`present_shot`]): each answered
    /// with a frame the render thread copied as it presented it.
    pub shot_pipe: Option<String>,
    /// Whether the select skin's clock is frozen for the whole run
    /// (`--dev-freeze-skin-clock`, [`skin_clock`]): a test device's shots
    /// of the select screen are then the same frame in every run.
    pub freeze_skin_clock: bool,
    /// The uploader's slice every frame boundary takes, µs, in place of
    /// the one scaled to the refresh rate (`--dev-upload-slice-us <µs>`,
    /// [`pin_upload_slice`]): the fixed baseline the scaled slice is
    /// measured against.
    pub upload_slice_us: Option<u64>,
    /// The early request's send held this long after the decision's early
    /// specialization ended, ms (`--dev-early-delay <ms>`,
    /// [`delay_early`]): the early staging's miss forced.
    pub early_delay_ms: Option<u64>,
    /// Where a windowed run writes its raw transition record at its end
    /// (`--dev-transitions <file>`, [`transitions::RunFrames`]): its
    /// presents with their stamps on the host counter, the game thread's
    /// marks and the first close, for a joiner.
    pub transitions: Option<PathBuf>,
    /// The scenario the run plays (`--dev-scenario`), which no option of
    /// selection sets: its roots, captures and inputs.
    pub scenario: Option<scenario::Session>,
}

impl SelectOptions {
    /// Takes the long option `name` (without its dashes) and its value.
    ///
    /// # Errors
    ///
    /// An option selection does not take, or a missing or bad value.
    pub fn take(&mut self, name: &str, p: &mut lexopt::Parser) -> Result<(), UsageError> {
        match name {
            "dev-headless" => self.headless = true,
            "dev-select" => {
                let steps = p.value()?;
                self.script =
                    Some(SelectScript::parse(&steps.to_string_lossy()).map_err(UsageError::Usage)?);
            }
            "dev-rescan-ms" => {
                self.rescan_ms = Some(p.value()?.to_string_lossy().parse().map_err(|_| {
                    UsageError::Usage("--dev-rescan-ms takes milliseconds".to_owned())
                })?);
            }
            "dev-frames" => self.frames = Some(PathBuf::from(p.value()?)),
            "dev-transitions" => self.transitions = Some(PathBuf::from(p.value()?)),
            "dev-size" => self.size = Some(size(p, "--dev-size")?),
            "dev-window" => self.window = Some(size(p, "--dev-window")?),
            "dev-render-timeout" => self.render_timeout = Some(render_timeout(p)?),
            "dev-stop-timeout" => {
                let secs = p.value()?.to_string_lossy().parse().map_err(|_| {
                    UsageError::Usage("--dev-stop-timeout takes seconds".to_owned())
                })?;
                self.stop_timeout = Some(std::time::Duration::from_secs(secs));
            }
            "dev-shot-pipe" => {
                let name = p.value()?.to_string_lossy().into_owned();
                if !name.starts_with(r"\\.\pipe\") {
                    return Err(UsageError::Usage(
                        r"--dev-shot-pipe takes a pipe name, \\.\pipe\<name>".to_owned(),
                    ));
                }
                self.shot_pipe = Some(name);
            }
            "dev-freeze-skin-clock" => self.freeze_skin_clock = true,
            "dev-upload-slice-us" => {
                let us = p
                    .value()?
                    .to_string_lossy()
                    .parse()
                    .ok()
                    .filter(|&us| us > 0);
                self.upload_slice_us = Some(us.ok_or_else(|| {
                    UsageError::Usage("--dev-upload-slice-us takes microseconds".to_owned())
                })?);
            }
            "dev-early-delay" => {
                let ms = p.value()?.to_string_lossy().parse().map_err(|_| {
                    UsageError::Usage("--dev-early-delay takes milliseconds".to_owned())
                })?;
                self.early_delay_ms = Some(ms);
            }
            "dev-speculative-permits" => {
                let n = p.value()?.to_string_lossy().parse().map_err(|_| {
                    UsageError::Usage("--dev-speculative-permits takes a count".to_owned())
                })?;
                self.speculative_permits = Some(n);
            }
            _ => return Err(UsageError::Unknown(format!("--{name}"))),
        }
        Ok(())
    }

    /// Refuses options that cannot go together.
    ///
    /// # Errors
    ///
    /// `--dev-headless` without `--auto` and a script, or with
    /// `--dev-window` (a headless run has no window).
    pub fn check(&self, auto: bool) -> Result<(), UsageError> {
        if self.headless && !(auto && self.script.is_some()) {
            return Err(UsageError::Usage(
                "--dev-headless needs --auto and --dev-select".to_owned(),
            ));
        }
        if self.shot_pipe.is_some() && self.window.is_none() {
            return Err(UsageError::Usage(
                "--dev-shot-pipe needs --dev-window".to_owned(),
            ));
        }
        if self.headless && self.window.is_some() {
            return Err(UsageError::Usage(
                "--dev-window cannot be used with --dev-headless".to_owned(),
            ));
        }
        if self.transitions.is_some() && (self.headless || self.frames.is_some()) {
            return Err(UsageError::Usage(
                "--dev-transitions needs a window and no --dev-frames".to_owned(),
            ));
        }
        Ok(())
    }
}

/// One step of a scripted select screen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SelectStep {
    /// Wait until the chart of this file name is listed, then move the
    /// cursor onto it with the arrow keys.
    Pick(String),
    /// Wait until the chart of this file is listed, then move the cursor
    /// onto it (a scenario's `select { path }`): any query is cleared first.
    PickPath(scenario::Target),
    /// Wait until the chart of this file name is listed.
    Wait(String),
    /// Wait until the folder row of this name is listed, then enter it with
    /// the arrow keys and Enter.
    Folder(String),
    /// On Top: enter the all-chart list with the arrow keys and Enter.
    AllCharts,
    /// Press Escape on the select screen: back one place.
    Up,
    /// Fail unless the cursor is on this row: `all`, a folder's name or a
    /// chart's file name.
    Row(String),
    /// Type into the search box: Tab, the text, Enter.
    Search(String),
    /// Replace the search text with this one, as typing does, and wait
    /// until it is searched (a scenario's `select { search }`).
    Query(String),
    /// Move the cursor onto the one chart the search for this text lists,
    /// once a scan pass has completed.
    PickSearched(String),
    /// Wait this many milliseconds on the select screen.
    Sleep(u64),
    /// Wait on the select screen until this file exists, at most
    /// [`STEP_WATCHDOG`]: a test's signal that it changed something the
    /// run must not see yet.
    File(PathBuf),
    /// Wait this many milliseconds on the select screen and print how often
    /// the input thread woke meanwhile.
    Idle(u64),
    /// Press Enter.
    Enter,
    /// Wait until the decision skin's labels for the chart under the
    /// cursor are ready to pin, then require the choice that follows to
    /// pin them (a scenario's `decision = "skin"`).
    DecisionReady,
    /// Press F11: the previous play preset.
    PrevPreset,
    /// Press F12: the next play preset.
    NextPreset,
    /// A play starts, fed as it says (a scenario's `play`).
    Play(scenario::PlayStep),
    /// Save the frame its capture names, in the next play that starts.
    Capture(u16),
    /// On a result: wait until its page has been drawn; on the select
    /// screen: wait until a frame of it is presented after the step
    /// began. At most [`STEP_TIMEOUT`].
    Drawn,
    /// On a result: nothing, until it leaves on its own (a result skin's
    /// scene time); on the select screen, done at once.
    Stay,
    /// On a result: leave it (the quit key).
    Back,
    /// On a result: retry.
    Retry,
    /// On a result: view the next preset (the right arrow).
    Next,
    /// On a result: view the previous preset (the left arrow).
    Prev,
    /// Press P on the chart under the cursor (a scenario's `practice`): its
    /// practice page opens, the chart playing this input.
    PracticeKey(scenario::InputRef),
    /// The result skin's preload pack holds at a checkpoint from now on
    /// (`hold-preload=<site>:<n>[:before|:after]`), marking `pre:hold`.
    HoldPreload(crate::result_skin::gaps::HoldAt),
    /// Wait until the preload pack holds (`preload-held`).
    PreloadHeld,
    /// Let the preload's hold go (`release-preload`), or let it go once the
    /// attempt adopts the held pack (`release-preload=adopted`).
    ReleasePreload { on_adopt: bool },
    /// On the practice page: press keys until it shows this.
    PracticeSet(scenario::PracticeGoal),
    /// On the practice page: Start.
    PracticeStart,
    /// The practice's rounds, this many: the quit key at the start of the
    /// round after the last.
    Rounds(u16),
    /// On the practice page: back to selection (Escape).
    PracticeBack,
    /// Close the window once the next chart's load starts measuring its
    /// loudness: a close during the load.
    CloseMeasuring,
    /// Press the quit key once the next chart's load starts measuring its
    /// loudness.
    QuitMeasuring,
    /// Press the quit key once the next chart's load has decoded its first
    /// sound file.
    QuitDecoding,
    /// The next chart's load holds this many milliseconds before its
    /// sounds, cancelled by the quit key or a close as the measurement is:
    /// a slow load.
    SlowLoad(u64),
    /// Halfway through the next slow load, press the quit key.
    QuitLoading,
    /// Halfway through the next slow load, close the window.
    CloseLoading,
    /// What the next specialization of its stage gets once its Lua
    /// executes (`quit-specializing`, `close-specializing`,
    /// `escalate-specializing`, each optionally after `result-image-` or
    /// `result-layout-`).
    Specializing(SpecializingStage, Specializing),
    /// The armed `-specializing` step acts only once the attempt's audio
    /// readiness begins, the loading wait left with the job still running
    /// (`specializing-at-audio`).
    SpecializingAtAudio,
    /// Every loudness measurement from here on holds this many
    /// milliseconds before its first block, stopped as a measurement is: a
    /// slow measurement, a load's or the background's.
    SlowMeasuring(u64),
    /// The next load's decode holds this many milliseconds at its first
    /// file (`slow-decoding`).
    SlowDecoding(u64),
    /// The next attempt's preparation holds this many milliseconds on the
    /// render thread (`slow-preparing`).
    SlowPreparing(u64),
    /// The next pending play skin's specialization holds this many
    /// milliseconds once its wait is shown (`slow-specializing`).
    SlowSpecializing(u64),
    /// The next chart's load holds this many milliseconds on the render
    /// thread (`slow-chart-load`).
    SlowChartLoad(u64),
    /// F2 is pressed on the window in this phase of the next load
    /// (`press-loading`).
    PressLoading(LoadPhase),
    /// Every background measurement from here on holds at its gate, past
    /// its first stop check and its line, until a load waits for it or the
    /// run ends.
    HoldBackground,
    /// Wait until a background measurement holds at its gate (`true`), or
    /// the background has no job held or waiting (`false`), at most
    /// [`STEP_WATCHDOG`]: its thread runs in background mode, which a
    /// loaded machine starves for tens of seconds, so only the watchdog
    /// bounds the wait.
    Background(bool),
    /// The scenario's controller presses (a `pad` step): on `now`, done once
    /// every press and release has been fed and the select screen has
    /// looked once after.
    Pad(scenario::PadStep),
    /// The choice before it came back to the select screen without a play
    /// (`select = { …, returns = true }`).
    Returns,
    /// On a result: the controller's key 5 (`true`, `pad-retry`) or key 1
    /// (`pad-back`), as `retry` and `back`.
    PadLeave(bool),
    /// Close the window.
    Close,
}

/// How long a scripted step waits for its chart while no scan pass runs.
pub const STEP_TIMEOUT: Duration = Duration::from_secs(20);

/// How long a scripted step waits in all, scan passes included: a pass
/// runs in background mode, which a loaded machine starves for many
/// seconds, so this bound only catches a pass that never ends.
pub const STEP_WATCHDOG: Duration = Duration::from_secs(600);

/// How long a step waits on a holding capture when the run sets no render
/// bound: the production bound on a chart's load.
pub const HOLD_BOUND: Duration = Duration::from_secs(60);

/// A slow load a script asks for (`slow-load`, `quit-loading`,
/// `close-loading`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SlowLoad {
    /// How long the load holds.
    pub ms: u64,
    /// The quit key is pressed halfway through it.
    pub quit: bool,
    /// The window closes halfway through it.
    pub close: bool,
}

/// `--dev-select <steps>`: the select screen's input, comma-separated:
/// `pick=<file>`, `wait=<file>`, `file=<path>`, `search=<text>`, `sleep=<ms>`,
/// `idle=<ms>`, `enter`, `prev-preset`, `next-preset`, `drawn`,
/// `back`, `retry`, `next`, `prev`, `close-measuring`, `quit-measuring`,
/// `quit-decoding`, `slow-load=<ms>`, `quit-loading`, `close-loading`,
/// `slow-measuring=<ms>`, `hold-background`, `background=<running|idle>`,
/// `hold-preload=<site>:<n>[:before|:after]`, `preload-held`,
/// `release-preload[=adopted]`, `practice`, `practice-back` and `close`.
/// After `practice` the page shows: there `sleep`, the preload's hold
/// steps and `close` run as on the select screen, `practice-back` leaves
/// the page (Escape), and any other step waits for the select screen.
/// Selection steps run on the select screen (`prev-preset` and
/// `next-preset` press F11 and F12; `close-measuring` and
/// `quit-measuring` close the window or press the quit key once the next
/// load measures a chart's loudness, `quit-decoding` once it has decoded
/// its first sound file; `slow-load` holds the next load that long, and
/// `quit-loading` and `close-loading` press the quit key or close the
/// window halfway through it; `slow-measuring` holds every loudness
/// measurement from then on that long before its first block, a load's and
/// the background's; `hold-background` holds every background
/// measurement from then on at its gate until a load waits for it or the
/// run ends, and `background` waits until one holds there, or until the
/// background has no job at all, and `drawn` waits until a frame of the
/// select screen is presented after it),
/// `drawn` (wait until the result's page is drawn), `back`, `retry`, `next`
/// and `prev` on a result; a step out of place, or a chart not
/// listed within [`STEP_TIMEOUT`] of no scan pass running (or
/// [`STEP_WATCHDOG`] in all), fails the run. A scenario
/// ([`scenario`]) compiles into the same steps, each with the scenario step
/// it comes from.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SelectScript {
    steps: std::collections::VecDeque<(SelectStep, Option<scenario::Origin>)>,
    /// Since when the front step waits, moved on by the time a scan pass
    /// ran while it waited for a listing ([`scanning`](Self::scanning)).
    since: Option<std::time::Instant>,
    /// Since when the front step waits in all, for [`STEP_WATCHDOG`].
    began: Option<std::time::Instant>,
    /// When a step waiting for a listing last looked at the scan.
    looked: Option<std::time::Instant>,
    /// The input thread's wakes when an `idle` step began.
    pub idle_from: Option<u64>,
    /// The select screen frames presented when a `drawn` step on it
    /// began.
    pub drawn_from: Option<u64>,
    /// The next load's loudness measurement closes the window
    /// (`close-measuring`).
    pub close_measuring: bool,
    /// The next load's loudness measurement presses the quit key
    /// (`quit-measuring`).
    pub quit_measuring: bool,
    /// The next load's first decoded file presses the quit key
    /// (`quit-decoding`).
    pub quit_decoding: bool,
    /// How long the next load holds (`slow-load`), and what happens
    /// halfway through it (`quit-loading`, `close-loading`).
    pub slow_load: Option<SlowLoad>,
    /// Why the script failed.
    failed: Option<String>,
    /// The scenario step last announced.
    announced: Option<u16>,
    /// The scenario step of the last step done.
    last_done: Option<scenario::Origin>,
    /// The scenario steps a failure dropped.
    abandoned: Vec<scenario::Origin>,
    /// Why the chart chosen last was refused, until the next choice.
    refusal: Option<String>,
    /// Each listed file's identity, as far as the front step looked them
    /// up: each at most once per step.
    pub identities: std::collections::HashMap<PathBuf, Option<PathBuf>>,
    /// When the front step's wait on a holding capture ends, the render
    /// bound after it began: one deadline for the step.
    held_until: Option<std::time::Instant>,
    /// How long a step waits on a holding capture: the render bound.
    hold_bound: Option<Duration>,
    /// When the front step, a command on a result, first found the
    /// result's gate closed: it is sent within the render bound after, or
    /// fails.
    pub input_since: Option<std::time::Instant>,
    /// The views the result had changed to when the front step, a view
    /// command on a result, was sent: it is over once a later view is
    /// published and drawn.
    pub sent_views: Option<u64>,
    /// The result shown was left by a step: its steps are over until the
    /// next result begins.
    pub left_result: bool,
    /// When the leaving command that left the result was sent, and its
    /// scenario step: the result must accept it within the render bound,
    /// else the step fails.
    pub leave_sent: Option<(std::time::Instant, Option<scenario::Origin>)>,
    /// The scenario step whose choice must pin the decision skin's
    /// labels, until that choice.
    pub skin_decision: Option<scenario::Origin>,
    /// The fed count a `pad` step on `now` waits for, and whether the
    /// select screen has seen it reached.
    pub pad_wait: Option<(u64, bool)>,
    /// The choices made so far, and how many there were when the last
    /// Enter was pressed: a `returns` step needs one more.
    pub choices: (u64, u64),
}

impl SelectScript {
    /// Reads the steps.
    ///
    /// # Errors
    ///
    /// A step of none of the forms.
    pub fn parse(list: &str) -> Result<Self, String> {
        let steps = list
            .split(',')
            .map(|s| match s.split_once('=') {
                Some(("pick", f)) => Ok(SelectStep::Pick(f.to_owned())),
                Some(("wait", f)) => Ok(SelectStep::Wait(f.to_owned())),
                Some(("file", f)) => Ok(SelectStep::File(PathBuf::from(f))),
                Some(("folder", f)) => Ok(SelectStep::Folder(f.to_owned())),
                Some(("row", f)) => Ok(SelectStep::Row(f.to_owned())),
                Some(("search", t)) => Ok(SelectStep::Search(t.to_owned())),
                Some(("sleep", ms)) => ms.parse().map(SelectStep::Sleep).map_err(|_| {
                    format!("{s} is not pick=, wait=, search=, sleep=, idle=, slow-load=, slow-measuring=, slow-decoding=, slow-preparing=, slow-specializing=, slow-chart-load=, press-loading=, hold-background, background=running, background=idle, hold-preload=, preload-held, release-preload[=adopted], practice, practice-back, enter, prev-preset, next-preset, drawn, back, retry, next, prev, close-measuring, quit-measuring, quit-decoding, quit-loading, close-loading, [result-image-|result-layout-]<quit|close|input-failure|escalate|escalate-input-failure>-specializing, specializing-at-audio or close")
                }),
                Some(("idle", ms)) => ms
                    .parse()
                    .map(SelectStep::Idle)
                    .map_err(|_| format!("{s} takes milliseconds")),
                Some(("slow-load", ms)) => ms
                    .parse()
                    .map(SelectStep::SlowLoad)
                    .map_err(|_| format!("{s} takes milliseconds")),
                Some(("slow-measuring", ms)) => ms
                    .parse()
                    .map(SelectStep::SlowMeasuring)
                    .map_err(|_| format!("{s} takes milliseconds")),
                Some(("slow-decoding", ms)) => ms
                    .parse()
                    .map(SelectStep::SlowDecoding)
                    .map_err(|_| format!("{s} takes milliseconds")),
                Some(("slow-specializing", ms)) => ms
                    .parse()
                    .map(SelectStep::SlowSpecializing)
                    .map_err(|_| format!("{s} takes milliseconds")),
                Some(("slow-preparing", ms)) => ms
                    .parse()
                    .map(SelectStep::SlowPreparing)
                    .map_err(|_| format!("{s} takes milliseconds")),
                Some(("slow-chart-load", ms)) => ms
                    .parse()
                    .map(SelectStep::SlowChartLoad)
                    .map_err(|_| format!("{s} takes milliseconds")),
                Some(("press-loading", phase)) => LoadPhase::named(phase)
                    .map(SelectStep::PressLoading)
                    .ok_or_else(|| format!("{s} takes decoding, measuring, preparing or chart-load")),
                Some(("hold-preload", at)) => {
                    crate::result_skin::gaps::HoldAt::parse(at).map(SelectStep::HoldPreload)
                }
                Some(("release-preload", "adopted")) => {
                    Ok(SelectStep::ReleasePreload { on_adopt: true })
                }
                Some(("background", "running")) => Ok(SelectStep::Background(true)),
                Some(("background", "idle")) => Ok(SelectStep::Background(false)),
                None if s == "enter" => Ok(SelectStep::Enter),
                None if s == "all" => Ok(SelectStep::AllCharts),
                None if s == "up" => Ok(SelectStep::Up),
                None if s == "prev-preset" => Ok(SelectStep::PrevPreset),
                None if s == "next-preset" => Ok(SelectStep::NextPreset),
                None if s == "drawn" => Ok(SelectStep::Drawn),
                None if s == "back" => Ok(SelectStep::Back),
                None if s == "retry" => Ok(SelectStep::Retry),
                None if s == "next" => Ok(SelectStep::Next),
                None if s == "prev" => Ok(SelectStep::Prev),
                None if s == "close-measuring" => Ok(SelectStep::CloseMeasuring),
                None if s == "quit-measuring" => Ok(SelectStep::QuitMeasuring),
                None if s == "quit-decoding" => Ok(SelectStep::QuitDecoding),
                None if s == "quit-loading" => Ok(SelectStep::QuitLoading),
                None if s == "close-loading" => Ok(SelectStep::CloseLoading),
                None if let Some(mode) = s
                    .strip_suffix("-specializing")
                    .and_then(Specializing::staged) =>
                {
                    Ok(SelectStep::Specializing(mode.0, mode.1))
                }
                None if s == "specializing-at-audio" => Ok(SelectStep::SpecializingAtAudio),
                None if s == "hold-background" => Ok(SelectStep::HoldBackground),
                None if s == "preload-held" => Ok(SelectStep::PreloadHeld),
                None if s == "release-preload" => {
                    Ok(SelectStep::ReleasePreload { on_adopt: false })
                }
                None if s == "practice" => {
                    Ok(SelectStep::PracticeKey(scenario::InputRef::Auto))
                }
                None if s == "practice-back" => Ok(SelectStep::PracticeBack),
                None if s == "close" => Ok(SelectStep::Close),
                _ => Err(format!(
                    "{s} is not pick=, wait=, search=, sleep=, idle=, slow-load=, slow-measuring=, slow-decoding=, slow-preparing=, slow-specializing=, slow-chart-load=, press-loading=, hold-background, background=running, background=idle, hold-preload=, preload-held, release-preload[=adopted], practice, practice-back, enter, prev-preset, next-preset, drawn, back, retry, next, prev, close-measuring, quit-measuring, quit-decoding, quit-loading, close-loading, [result-image-|result-layout-]<quit|close|input-failure|escalate|escalate-input-failure>-specializing, specializing-at-audio or close"
                )),
            })
            .map(|step| step.map(|s| (s, None)))
            .collect::<Result<_, _>>()?;
        Ok(Self {
            steps,
            ..Self::default()
        })
    }

    /// A scenario's steps, each with the scenario step it comes from.
    pub fn compiled(steps: Vec<(SelectStep, scenario::Origin)>) -> Self {
        Self {
            steps: steps.into_iter().map(|(s, o)| (s, Some(o))).collect(),
            ..Self::default()
        }
    }

    /// The step to run now.
    pub fn front(&self) -> Option<&SelectStep> {
        self.steps.front().map(|(s, _)| s)
    }

    /// The scenario step the front step comes from.
    pub fn origin(&self) -> Option<scenario::Origin> {
        self.steps.front().and_then(|&(_, o)| o)
    }

    /// The scenario step of the last step done.
    pub const fn last_done(&self) -> Option<scenario::Origin> {
        self.last_done
    }

    /// Prints the scenario step the front step comes from, once, when it
    /// is first due: on the game thread, outside any play.
    pub fn announce(&mut self) {
        if let Some(o) = self.origin()
            && self.announced != Some(o.index)
        {
            self.announced = Some(o.index);
            println!("dev: scenario: {o}");
        }
    }

    /// The front step is done.
    pub fn done(&mut self) {
        if let Some((_, origin)) = self.steps.pop_front() {
            self.last_done = origin;
        }
        self.since = None;
        self.began = None;
        self.looked = None;
        self.idle_from = None;
        self.drawn_from = None;
        self.identities.clear();
        self.held_until = None;
        self.input_since = None;
        self.sent_views = None;
        self.pad_wait = None;
    }

    /// How long a step waits on a holding capture: `bound`, the run's
    /// render bound.
    pub const fn set_hold_bound(&mut self, bound: Duration) {
        self.hold_bound = Some(bound);
    }

    /// How long a step waits on the result: the render bound.
    pub fn hold_bound(&self) -> Duration {
        self.hold_bound.unwrap_or(HOLD_BOUND)
    }

    /// Whether the front step's wait on a holding capture has passed its
    /// one deadline, set when the wait began.
    pub fn hold_expired(&mut self) -> bool {
        let bound = self.hold_bound();
        let until = *self
            .held_until
            .get_or_insert_with(|| std::time::Instant::now() + bound);
        std::time::Instant::now() >= until
    }

    /// How long the front step has waited since its deadline was set
    /// ([`hold_expired`](Self::hold_expired)); zero before.
    pub fn held_for(&self) -> Duration {
        self.held_until
            .and_then(|until| until.checked_sub(self.hold_bound()))
            .map_or(Duration::ZERO, |since| since.elapsed())
    }

    /// The front step waits on; `false` once it has waited
    /// [`STEP_TIMEOUT`], which fails the script.
    pub fn waiting(&mut self) -> bool {
        if !self.expired_after(STEP_TIMEOUT) {
            return true;
        }
        let step = format!("{:?}", self.front());
        let why = if self.watchdog_expired() {
            format!(
                "{step} waited {} s, scan passes included",
                STEP_WATCHDOG.as_secs()
            )
        } else {
            format!("{step} waited {} s", STEP_TIMEOUT.as_secs())
        };
        self.fail(why);
        false
    }

    /// The front step made progress: its wait starts over, so a step of
    /// many moves times out only once it stalls.
    pub fn progressed(&mut self) {
        self.since = None;
        self.began = None;
    }

    /// The front step waits for a listing and looks at the scan: while a
    /// pass runs (`running`), the time since its last look does not count
    /// toward [`STEP_TIMEOUT`], since the pass may yet list the chart
    /// however long a loaded machine takes to run it. Only
    /// [`STEP_WATCHDOG`] bounds that.
    pub fn scanning(&mut self, running: bool) {
        let now = std::time::Instant::now();
        if running && let (Some(since), Some(looked)) = (self.since, self.looked) {
            self.since = Some((since + now.saturating_duration_since(looked)).min(now));
        }
        self.looked = Some(now);
    }

    /// Moves the front step's wait, and its last look at the scan, `by`
    /// into the past, as if that much time had passed (tests).
    #[cfg(test)]
    pub fn age(&mut self, by: Duration) {
        let back = |t: std::time::Instant| t.checked_sub(by).unwrap_or(t);
        let since = *self.since.get_or_insert_with(std::time::Instant::now);
        self.since = Some(back(since));
        let began = *self.began.get_or_insert(since);
        self.began = Some(back(began));
        self.looked = self.looked.map(back);
    }

    /// Whether the front step has waited [`STEP_TIMEOUT`] since it became
    /// the front.
    pub fn expired(&mut self) -> bool {
        self.expired_after(STEP_TIMEOUT)
    }

    /// Whether the front step has waited `bound` since it became the
    /// front, less the time a scan pass ran while it waited for a listing,
    /// or [`STEP_WATCHDOG`] in all.
    fn expired_after(&mut self, bound: Duration) -> bool {
        let since = *self.since.get_or_insert_with(std::time::Instant::now);
        since.elapsed() >= bound || self.watchdog_expired()
    }

    /// Whether the front step has waited [`STEP_WATCHDOG`] in all.
    pub fn watchdog_expired(&mut self) -> bool {
        let began = *self.began.get_or_insert_with(std::time::Instant::now);
        began.elapsed() >= STEP_WATCHDOG
    }

    /// The script failed at its front step: no step runs from here on.
    pub fn fail(&mut self, why: String) {
        let why = match self.origin() {
            Some(o) => format!("{o}: {why}"),
            None => why,
        };
        self.failed_with(why);
    }

    /// The script failed at scenario step `origin`, which need not be the
    /// front (a capture settled after its play).
    pub fn fail_at(&mut self, origin: scenario::Origin, why: &str) {
        self.failed_with(format!("{origin}: {why}"));
    }

    fn failed_with(&mut self, why: String) {
        eprintln!("dev: select script: {why}");
        self.failed.get_or_insert(why);
        let left = std::mem::take(&mut self.steps);
        for o in left.into_iter().filter_map(|(_, o)| o) {
            if self.abandoned.last() != Some(&o) {
                self.abandoned.push(o);
            }
        }
    }

    /// The scenario steps that never ran: those a failure dropped and
    /// those still queued, each once.
    pub fn not_run(&self) -> Vec<scenario::Origin> {
        let mut all = self.abandoned.clone();
        for o in self.steps.iter().filter_map(|&(_, o)| o) {
            if all.last() != Some(&o) {
                all.push(o);
            }
        }
        all
    }

    /// Whether the front step has waited `ms` milliseconds since it became
    /// the front.
    pub fn slept(&mut self, ms: u64) -> bool {
        let since = *self.since.get_or_insert_with(std::time::Instant::now);
        since.elapsed() >= Duration::from_millis(ms)
    }

    /// Why the script failed, if it did.
    pub fn failure(&self) -> Option<&str> {
        self.failed.as_deref()
    }

    /// Whether steps are still due on the result shown: none of them left
    /// it, and some are queued. A scripted run's end does not end the run
    /// before them ([`crate::play::scripted_end_over`]).
    pub fn holds_result(&self) -> bool {
        !self.left_result && !self.steps.is_empty()
    }

    /// A chart was chosen: a refusal from before it is no longer its.
    pub fn chose(&mut self) {
        self.refusal = None;
        self.choices.0 += 1;
    }

    /// The chart chosen last was refused, for `why`.
    pub fn refused(&mut self, why: String) {
        self.refusal = Some(why);
    }

    /// Why the chart chosen last was refused, if it was.
    pub fn refusal(&self) -> Option<&str> {
        self.refusal.as_deref()
    }
}

/// A menu screen's frames, the select screen's or the play screen's
/// loading state's
/// (dev-tools): CPU time, the interval between frames and the render
/// thread's allocations per frame, kept from the screen's first frame until
/// it is left, then printed.
#[derive(Debug, Default)]
pub struct MenuStats {
    cpu_us: Vec<u64>,
    interval_us: Vec<u64>,
    /// Frames that drew the prepared page.
    steady_allocs: Vec<u64>,
    /// Frames that laid a new page out.
    changed_allocs: Vec<u64>,
    /// The allocations inside the frames' app regions (the skin movie
    /// hook's reads), over every frame.
    app: u64,
    last: Option<std::time::Instant>,
}

impl MenuStats {
    /// One frame: its CPU time, the render thread's allocations during
    /// it, and whether it laid a new page out.
    pub fn frame(&mut self, cpu: Duration, allocs: u64, changed: bool) {
        let now = std::time::Instant::now();
        if let Some(last) = self.last {
            self.interval_us
                .push(u64::try_from(now.duration_since(last).as_micros()).unwrap_or(u64::MAX));
        }
        self.last = Some(now);
        self.cpu_us
            .push(u64::try_from(cpu.as_micros()).unwrap_or(u64::MAX));
        if changed {
            self.changed_allocs.push(allocs);
        } else {
            self.steady_allocs.push(allocs);
        }
    }

    /// One frame's allocations inside its app regions.
    pub const fn app(&mut self, allocs: u64) {
        self.app = self.app.saturating_add(allocs);
    }

    /// Prints what was kept, if anything, as the frames of the `screen`
    /// named, and starts over: the frames it held.
    pub fn report(&mut self, screen: &str) -> usize {
        if self.cpu_us.is_empty() {
            return 0;
        }
        let frames = self.cpu_us.len();
        let q = |v: &mut Vec<u64>, p: usize| {
            v.sort_unstable();
            v.get((v.len().saturating_sub(1)) * p / 100)
                .copied()
                .unwrap_or(0)
        };
        let mean = |v: &[u64]| {
            if v.is_empty() {
                0.0
            } else {
                v.iter().sum::<u64>() as f64 / v.len() as f64
            }
        };
        let (cpu50, cpu99, cpumax) = (
            q(&mut self.cpu_us, 50),
            q(&mut self.cpu_us, 99),
            q(&mut self.cpu_us, 100),
        );
        let (gap50, gap99) = (q(&mut self.interval_us, 50), q(&mut self.interval_us, 99));
        println!(
            "dev: {screen} frames {}: cpu p50 {cpu50} us, p99 {cpu99} us, max {cpumax} us; \
             interval p50 {gap50} us, p99 {gap99} us; allocations per frame: \
             steady mean {:.1} max {}, new page mean {:.1} max {} ({} pages); \
             app regions {}",
            self.cpu_us.len(),
            mean(&self.steady_allocs),
            self.steady_allocs.iter().max().copied().unwrap_or(0),
            mean(&self.changed_allocs),
            self.changed_allocs.iter().max().copied().unwrap_or(0),
            self.changed_allocs.len(),
            self.app,
        );
        *self = Self::default();
        frames
    }
}

/// The frames a [`ScreenFrames`] keeps per lifetime: 4.5 minutes at 240 Hz.
pub const SCREEN_FRAMES: usize = 65_536;

/// Where a select or result frame's work began and where its build was
/// called (dev-tools; the S7-07d gate's whole-frame measurements).
#[derive(Clone, Copy, Debug)]
pub struct FrameMarks {
    /// The screen's preparation before the frame wait since the last
    /// recorded frame (the result's prepared views; zero on selection).
    pub before_wait: Duration,
    /// The frame's start, after the wait.
    pub began: Instant,
    /// The build's call ([`mark_build`]).
    pub built: Instant,
}

/// One skin frame's work in spans that do not overlap, ns: their sum is
/// the whole, and the frame wait and the swap chain's acquire count in
/// none.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Spans {
    /// The screen's work before the build, the runtime's excluded: the
    /// result's preparation before the wait, then the frame's from its
    /// start to the build's call.
    pub preparation: u64,
    /// The runtime's frame, a forced collection included.
    pub runtime: u64,
    /// The build and the submission, acquire and present waits excluded
    /// ([`render::FrameTiming::cpu`]).
    pub build_submit: u64,
    /// Their sum.
    pub whole: u64,
}

impl Spans {
    /// The spans of a frame marked `m` whose runtime took `runtime`
    /// between its start and its build's call, and whose build and
    /// submission took `build_submit`.
    #[must_use]
    pub fn of(m: FrameMarks, runtime: Duration, build_submit: Duration) -> Self {
        let ns = |d: Duration| u64::try_from(d.as_nanos()).unwrap_or(u64::MAX);
        let window = m.built.saturating_duration_since(m.began);
        let runtime = runtime.min(window);
        let preparation = m.before_wait.saturating_add(window.saturating_sub(runtime));
        let (preparation, runtime, build_submit) = (ns(preparation), ns(runtime), ns(build_submit));
        Self {
            preparation,
            runtime,
            build_submit,
            whole: preparation
                .saturating_add(runtime)
                .saturating_add(build_submit),
        }
    }
}

/// When the earliest of the preparations before a wait charged together
/// began and the latest ended, and the preparation taken for them
/// (tests).
#[cfg(test)]
pub type Charge = (Instant, Instant, Duration);

/// One select or result skin frame (dev-tools).
#[derive(Clone, Copy, Debug, Default)]
pub struct ScreenFrame {
    /// Its spans.
    pub spans: Spans,
    /// The runtime's frame ([`crate::screens::VisitSample`]); `ran` false
    /// without one.
    pub visit: crate::screens::VisitSample,
    /// Whether it presented another view than the frame before (result).
    pub switch: bool,
    /// When the earliest preparation before a wait charged to it began
    /// and the latest ended (tests).
    #[cfg(test)]
    pub charged: Option<Charge>,
}

/// A select or result screen's lifetime as `tapestry measure select`
/// counts it against the capture (dev-tools).
#[derive(Clone, Copy, Debug)]
pub struct ScreenCapture {
    /// "select" or "result".
    pub screen: &'static str,
    /// The screen's lifetime.
    pub lifetime: u64,
    /// Its first and last skin frames' present times, µs on the game's
    /// clock; the span ends at the next present after the last
    /// ([`screen_span`]).
    pub presents: (i64, i64),
    /// How the swap chain presented, when it said.
    pub presentation: Option<render::measure::Presentation>,
    /// One refresh, ns, measured from the lifetime's frame statistics.
    pub period_ns: Option<i64>,
    /// Frames past the storage, not kept.
    pub past: u64,
}

/// What `tapestry measure select` counts: each lifetime, and every
/// present the render thread issued in the run, in order, so a lifetime's
/// predecessor and successor, another screen's, are matched too.
#[derive(Debug, Default)]
pub struct Measured {
    /// The lifetimes, in the order they ended.
    pub screens: Vec<ScreenCapture>,
    /// Every present's time, µs, until the log's storage was full.
    pub presents: Vec<i64>,
    /// Presents past the log's storage: the counts are then N/A.
    pub presents_past: u64,
}

/// The run's measurement while `tapestry measure select` runs.
static MEASURED_SCREENS: Mutex<Option<Measured>> = Mutex::new(None);

/// The presents a run's log keeps: about 2.4 hours at 240 Hz.
pub const PRESENT_LOG: usize = 1 << 21;

/// Starts keeping each select and result lifetime and every present.
pub fn measure_screens() {
    *MEASURED_SCREENS
        .lock()
        .unwrap_or_else(PoisonError::into_inner) = Some(Measured::default());
}

/// Whether [`measure_screens`] runs.
pub fn measuring_screens() -> bool {
    MEASURED_SCREENS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .is_some()
}

/// What was kept since [`measure_screens`], and stops keeping it.
pub fn measured_screens() -> Measured {
    MEASURED_SCREENS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .take()
        .unwrap_or_default()
}

/// Hands the render thread's present log over at its end.
pub fn keep_present_log(log: &mut PresentLog) {
    if let Some(m) = MEASURED_SCREENS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .as_mut()
    {
        m.presents = std::mem::take(&mut log.times);
        m.presents_past = log.past;
    }
}

/// The render thread's presents while `tapestry measure select` runs
/// (dev-tools): storage made with the thread, none otherwise, so a present
/// recorded allocates nothing.
#[derive(Debug, Default)]
pub struct PresentLog {
    times: Vec<i64>,
    past: u64,
}

impl PresentLog {
    /// A log of `n` presents (tests).
    #[cfg(test)]
    #[must_use]
    pub fn with_capacity(n: usize) -> Self {
        Self {
            times: Vec::with_capacity(n),
            past: 0,
        }
    }

    /// The presents kept (tests).
    #[cfg(test)]
    pub fn times(&self) -> &[i64] {
        &self.times
    }

    /// A log for the run: [`PRESENT_LOG`] presents while measuring, none
    /// otherwise.
    #[must_use]
    pub fn for_run() -> Self {
        Self {
            times: Vec::with_capacity(if measuring_screens() { PRESENT_LOG } else { 0 }),
            past: 0,
        }
    }

    /// A present at `at` (µs), taken right after it returned.
    pub fn present(&mut self, at: i64) {
        if self.times.capacity() == 0 {
            return;
        }
        if self.times.len() < self.times.capacity() {
            self.times.push(at);
        } else {
            self.past += 1;
        }
    }
}

/// The span `[a, b)` a lifetime presenting from `first` to `last` covers
/// in the run's present `log`: from its first present to the next present
/// after its last (another screen's), so its last interval counts; to just
/// after its last without one.
#[must_use]
pub fn screen_span((first, last): (i64, i64), log: &[i64]) -> (i64, i64) {
    let next = log.iter().copied().find(|&t| t > last);
    (first, next.unwrap_or(last + 1))
}

/// A select or result screen's skin frames for one lifetime (dev-tools):
/// storage made once, with the render thread, and cleared for each
/// lifetime, so a frame's record allocates nothing; frames past its
/// capacity are counted, not kept. Printed when the lifetime ends.
#[derive(Debug)]
pub struct ScreenFrames {
    frames: Vec<ScreenFrame>,
    lifetime: Option<u64>,
    presents: Option<(i64, i64)>,
    past: u64,
    filter: render::measure::StatsFilter,
    first_sync: Option<(i64, u32)>,
    last_sync: Option<(i64, u32)>,
    presentation: Option<render::measure::Presentation>,
    before_wait: Duration,
    /// When the earliest preparation before a wait not yet charged began
    /// and the latest ended (tests).
    #[cfg(test)]
    pending: Option<Charge>,
    /// What the last take of it held (tests).
    #[cfg(test)]
    taken: Option<Charge>,
}

impl Default for ScreenFrames {
    fn default() -> Self {
        Self::with_capacity(SCREEN_FRAMES)
    }
}

/// What a select or result skin frame's present gave.
#[derive(Clone, Copy, Debug, Default)]
pub struct Presented {
    /// When the present returned, µs; `None` when it was not presented.
    pub at: Option<i64>,
    /// The swap chain's frame statistics after it.
    pub statistics: Option<render::measure::FrameStatistics>,
    /// How the swap chain presents, when it says.
    pub presentation: Option<render::measure::Presentation>,
}

impl ScreenFrames {
    /// Storage for `n` frames.
    #[must_use]
    pub fn with_capacity(n: usize) -> Self {
        Self {
            frames: Vec::with_capacity(n),
            lifetime: None,
            presents: None,
            past: 0,
            filter: render::measure::StatsFilter::default(),
            first_sync: None,
            last_sync: None,
            presentation: None,
            before_wait: Duration::ZERO,
            #[cfg(test)]
            pending: None,
            #[cfg(test)]
            taken: None,
        }
    }

    /// The lifetime whose frames it holds, if any.
    #[must_use]
    pub const fn lifetime(&self) -> Option<u64> {
        self.lifetime
    }

    /// Preparation done before a frame wait, from `since` to now, charged
    /// to the next recorded frame.
    pub fn before_wait(&mut self, since: Instant) {
        let now = Instant::now();
        self.before_wait = self
            .before_wait
            .saturating_add(now.saturating_duration_since(since));
        #[cfg(test)]
        {
            self.pending = Some(
                self.pending
                    .map_or((since, now, Duration::ZERO), |(a, _, _)| {
                        (a, now, Duration::ZERO)
                    }),
            );
        }
    }

    /// The preparation before the wait not yet charged, taken.
    pub fn take_before_wait(&mut self) -> Duration {
        let taken = std::mem::take(&mut self.before_wait);
        #[cfg(test)]
        {
            let (from, to) = self
                .pending
                .take()
                .map_or((Instant::now(), Instant::now()), |(a, b, _)| (a, b));
            self.taken = Some((from, to, taken));
        }
        taken
    }

    /// One skin frame of `lifetime`: its spans, its runtime's sample,
    /// whether it switched views, and what its present gave. Returns
    /// whether it was kept: a frame of another lifetime than those held is
    /// not (the caller reports them first).
    pub fn frame(
        &mut self,
        lifetime: u64,
        spans: Spans,
        visit: crate::screens::VisitSample,
        switch: bool,
        p: Presented,
    ) -> bool {
        if self.lifetime.is_some_and(|l| l != lifetime) {
            return false;
        }
        self.lifetime = Some(lifetime);
        let f = ScreenFrame {
            spans,
            visit,
            switch,
            #[cfg(test)]
            charged: self.taken,
        };
        if self.frames.len() < self.frames.capacity() {
            self.frames.push(f);
        } else {
            self.past += 1;
        }
        if let Some(at) = p.at {
            self.presents = Some(self.presents.map_or((at, at), |(a, _)| (a, at)));
        }
        if p.presentation.is_some() {
            self.presentation = p.presentation;
        }
        if let Some(s) = self.filter.accept(p.statistics) {
            let sync = (s.sync_qpc_time, s.sync_refresh_count);
            self.first_sync.get_or_insert(sync);
            self.last_sync = Some(sync);
        }
        true
    }

    /// The frames kept (tests).
    #[cfg(test)]
    pub fn frames(&self) -> &[ScreenFrame] {
        &self.frames
    }

    /// Prints the lifetime's frames, if any, as `screen`'s, hands the
    /// lifetime to `tapestry measure select` when it runs (its period from
    /// the frame statistics at `freq` QPC ticks a second), and clears
    /// them, keeping the storage. Called when the lifetime ends, outside
    /// any frame.
    pub fn report(&mut self, screen: &'static str, freq: i64) {
        if let (Some(lifetime), false) = (self.lifetime, self.frames.is_empty()) {
            self.print(screen, lifetime);
            if let Some(m) = MEASURED_SCREENS
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .as_mut()
                && let Some(presents) = self.presents
            {
                m.screens.push(ScreenCapture {
                    screen,
                    lifetime,
                    presents,
                    presentation: self.presentation,
                    period_ns: self
                        .first_sync
                        .zip(self.last_sync)
                        .and_then(|(f, l)| crate::measure::measured_period_ns(f, l, freq)),
                    past: self.past,
                });
            }
        }
        self.frames.clear();
        self.lifetime = None;
        self.presents = None;
        self.past = 0;
        self.filter = render::measure::StatsFilter::default();
        self.first_sync = None;
        self.last_sync = None;
        self.presentation = None;
        self.before_wait = Duration::ZERO;
        #[cfg(test)]
        {
            self.pending = None;
        }
    }

    fn print(&self, screen: &str, lifetime: u64) {
        let q = |mut v: Vec<u64>| {
            v.sort_unstable();
            let at = |p: usize| {
                v.get(v.len().saturating_sub(1) * p / 100)
                    .copied()
                    .unwrap_or(0)
                    / 1_000
            };
            (at(50), at(99), at(100))
        };
        let f = &self.frames;
        let pick = |g: fn(&ScreenFrame) -> u64| q(f.iter().map(g).collect());
        let (w, p, r, b) = (
            pick(|f| f.spans.whole),
            pick(|f| f.spans.preparation),
            pick(|f| f.spans.runtime),
            pick(|f| f.spans.build_submit),
        );
        println!(
            "dev: {screen} lifetime {lifetime} frames {} (past capacity {}), us p50/p99/max: \
             whole {}/{}/{}, preparation {}/{}/{}, runtime {}/{}/{}, build and submission \
             {}/{}/{}",
            f.len(),
            self.past,
            w.0,
            w.1,
            w.2,
            p.0,
            p.1,
            p.2,
            r.0,
            r.1,
            r.2,
            b.0,
            b.1,
            b.2,
        );
        let ran: Vec<&ScreenFrame> = f.iter().filter(|f| f.visit.ran).collect();
        let max = |it: &mut dyn Iterator<Item = u64>| it.max().unwrap_or(0);
        let ns = |d: Duration| u64::try_from(d.as_nanos()).unwrap_or(u64::MAX);
        let c = q(ran
            .iter()
            .filter(|f| f.visit.collected)
            .map(|f| ns(f.visit.collect_span))
            .collect());
        println!(
            "dev: {screen} lifetime {lifetime} runtime frames {}: instructions max {}, host \
             calls max {}; first use frames {} (whole max {} us, runtime max {} us); switch \
             frames {} (whole max {} us); forced collections {} (span p50/p99/max {}/{}/{} us)",
            ran.len(),
            max(&mut ran.iter().map(|f| f.visit.instructions)),
            max(&mut ran.iter().map(|f| f.visit.host_calls)),
            ran.iter().filter(|f| f.visit.bridges > 0).count(),
            max(&mut ran
                .iter()
                .filter(|f| f.visit.bridges > 0)
                .map(|f| f.spans.whole / 1_000)),
            max(&mut ran
                .iter()
                .filter(|f| f.visit.bridges > 0)
                .map(|f| f.spans.runtime / 1_000)),
            f.iter().filter(|f| f.switch).count(),
            max(&mut f.iter().filter(|f| f.switch).map(|f| f.spans.whole / 1_000)),
            ran.iter().filter(|f| f.visit.collected).count(),
            c.0,
            c.1,
            c.2,
        );
        // Per VM generation: the end-of-frame heap's maximum, the VM's
        // sampled high-water while it ran as the runtime (unknown while no
        // sample rose above its import's, the header pass included), and
        // the frames whose end-of-frame heap fell (a diagnostic, not
        // evidence of a collection).
        let mut generations: Vec<u64> = ran.iter().map(|f| f.visit.generation).collect();
        generations.sort_unstable();
        generations.dedup();
        for g in generations {
            let of: Vec<&&ScreenFrame> = ran.iter().filter(|f| f.visit.generation == g).collect();
            let fell = of
                .windows(2)
                .filter(|w| w[1].visit.heap < w[0].visit.heap && !w[1].visit.collected)
                .count();
            let peak = of.iter().filter_map(|f| f.visit.runtime_peak).max();
            println!(
                "dev: {screen} lifetime {lifetime} vm {g}: frames {}, heap at frame end max {} \
                 bytes, runtime high-water {}, frames whose heap fell {fell}",
                of.len(),
                max(&mut of
                    .iter()
                    .map(|f| u64::try_from(f.visit.heap).unwrap_or(u64::MAX))),
                peak.map_or_else(
                    || "not above the import's (unknown)".to_owned(),
                    |p| format!("{p} bytes (sampled)")
                ),
            );
        }
    }
}

/// Whether a frame presenting `now` switched views from the frame
/// before, which presented `*last` (none before the lifetime's first);
/// `*last` becomes `now`.
pub fn view_switched<K: PartialEq + Copy>(last: &mut Option<K>, now: Option<K>) -> bool {
    let switched = last.is_some() && now != *last;
    *last = now;
    switched
}

thread_local! {
    /// The select and result skin frames' presents this thread has timed
    /// so far ([`mark_presented`]).
    static PRESENTS_MARKED: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// A select or result skin frame's present was timed now, right after it
/// returned: counted, so a test sees it was before the frame's cleanup.
pub fn mark_presented() {
    PRESENTS_MARKED.with(|m| m.set(m.get() + 1));
}

/// The presents [`mark_presented`] counted on this thread (tests).
#[cfg(test)]
#[must_use]
pub fn presents_marked() -> u64 {
    PRESENTS_MARKED.with(std::cell::Cell::get)
}

/// What a test sees of the render thread's whole-frame records (tests).
#[cfg(test)]
#[derive(Clone, Debug, Default)]
pub struct FramesProbe {
    /// The select screen's lifetime held, and its frames.
    pub select: (Option<u64>, usize),
    /// The result screen's lifetime held, and its frames' spans.
    pub result: (Option<u64>, Vec<Spans>),
    /// When the preparation before a wait charged to each of the result's
    /// frames began and ended ([`ScreenFrame::charged`]).
    pub charged: Vec<Option<Charge>>,
}

impl ScreenFrames {
    /// What a test sees of it (tests): the lifetime held, and its frames'
    /// spans and charges.
    #[cfg(test)]
    pub fn probe(&self) -> (Option<u64>, Vec<Spans>, Vec<Option<Charge>>) {
        (
            self.lifetime,
            self.frames.iter().map(|f| f.spans).collect(),
            self.frames.iter().map(|f| f.charged).collect(),
        )
    }
}

thread_local! {
    /// When this thread last called a select or result skin's build,
    /// until taken.
    static BUILD_MARK: std::cell::Cell<Option<Instant>> = const { std::cell::Cell::new(None) };
}

/// A select or result skin's build is called now: the end of the
/// frame's preparation ([`Spans`]).
pub fn mark_build() {
    BUILD_MARK.with(|m| m.set(Some(Instant::now())));
}

/// The build call [`mark_build`] noted on this thread, taken.
pub fn take_build_mark() -> Option<Instant> {
    BUILD_MARK.with(std::cell::Cell::take)
}

/// The scripted play's input: the log's events as a script, one device per
/// source, and each speed key of `speed` pressed on the first keyboard at
/// its time on the script's timeline and released 50 ms later, as packets
/// no source records.
///
/// # Errors
///
/// Why the log cannot be read, or that it holds no played attempt (a
/// capture cancelled before playback).
pub fn script(log: &Path, speed: &[(u32, TimeUs)]) -> anyhow::Result<ScriptedInput> {
    let limits = DecodeLimits::default();
    let bytes = read_bounded(log, limits.max_compressed)?;
    let rec = replay::decode(&bytes, &limits).with_context(|| log.display().to_string())?;
    if !rec.played() {
        return Err(replay::verify::VerifyError::NoPlayedAttempt)
            .with_context(|| log.display().to_string());
    }
    let kinds: Vec<DeviceKind> = rec
        .devices
        .sources
        .iter()
        .map(|s| match s.kind {
            replay::DeviceKind::Keyboard => DeviceKind::Keyboard,
            replay::DeviceKind::Controller => DeviceKind::Controller,
        })
        .collect();
    // Each controller declares the axes its record binds, as the adapter
    // would: only declared axes are recorded.
    let script = ScriptedInput::from_log(&rec.start, &rec.events, &kinds);
    let keyboard = kinds.iter().position(|&k| k == DeviceKind::Keyboard);
    let script = match keyboard {
        Some(i) => script.with_packets(speed.iter().flat_map(|&(code, at)| {
            let packet = |value| input::Packet {
                device: input::DeviceId(i as u64),
                control: eval::ControlId(code),
                value,
                background: false,
            };
            [
                input::ScriptItem {
                    at,
                    action: input::Action::Packet(packet(1)),
                },
                input::ScriptItem {
                    at: TimeUs(at.0 + 50_000),
                    action: input::Action::Packet(packet(0)),
                },
            ]
        })),
        None if speed.is_empty() => script,
        None => anyhow::bail!("--dev-speed needs a keyboard in the input log"),
    };
    Ok(rec
        .devices
        .sources
        .iter()
        .enumerate()
        .fold(script, |script, (i, s)| {
            script.with_axes(input::DeviceId(i as u64), &input::declared_axes(&s.profile))
        }))
}

/// Reads `path` if it holds at most `limit` bytes, reading no more than one
/// byte past the limit: an input log is untrusted (design.md "Input Log
/// Format").
fn read_bounded(path: &Path, limit: usize) -> anyhow::Result<Vec<u8>> {
    let read = || read_limited(fs::File::open(path)?, limit);
    read().with_context(|| path.display().to_string())
}

/// Everything `reader` holds if it is at most `limit` bytes, reading at most
/// one byte past the limit.
fn read_limited(reader: impl std::io::Read, limit: usize) -> anyhow::Result<Vec<u8>> {
    use std::io::Read as _;
    let mut bytes = Vec::new();
    reader.take(limit as u64 + 1).read_to_end(&mut bytes)?;
    anyhow::ensure!(
        bytes.len() <= limit,
        "larger than {limit} bytes, the largest input log accepted"
    );
    Ok(bytes)
}

/// Settings keys by name, comma-separated: `F3` to `F8`.
///
/// # Errors
///
/// A name that is not a settings key.
pub fn adjust_keys(list: &str) -> Result<Vec<game::Adjust>, String> {
    list.split(',')
        .map(|name| {
            name.strip_prefix('F')
                .and_then(|n| n.parse::<u32>().ok())
                .and_then(|n| game::Adjust::from_key(0x3A + n))
                .ok_or_else(|| format!("{name} is not a settings key (F3 to F8)"))
        })
        .collect()
}

/// A scripted play's input (`--dev-scripted-input`): the log, the speed
/// keys pressed during its plays ([`Options::speed_keys`]) and the keys
/// held while it loads ([`Options::loading_keys`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScriptInput {
    /// The input log.
    pub log: PathBuf,
    /// Speed keys by scan code, each pressed at its time on the script.
    pub speed: Vec<(u32, TimeUs)>,
    /// Keys held while loading, with their press and release times.
    pub loading: Vec<(u32, TimeUs, TimeUs)>,
    /// How long a rearm waits at the least after the release
    /// ([`Options::rearm_delay`]).
    pub rearm_delay: TimeUs,
}

/// The keys of `list` held while loading, comma-separated as
/// `<scan code in hex>@<press ms>-<release ms>` (`10-1500`: Q from the
/// start for 1.5 s).
///
/// # Errors
///
/// An item not of that form, or released before it is pressed.
pub fn loading_keys(list: &str) -> Result<Vec<(u32, TimeUs, TimeUs)>, String> {
    list.split(',')
        .map(|item| {
            let bad = || format!("{item} is not <scan code>@<press ms>-<release ms>");
            let (code, times) = item.split_once('@').ok_or_else(bad)?;
            let (down, up) = times.split_once('-').ok_or_else(bad)?;
            let code = u32::from_str_radix(code, 16).map_err(|_| bad())?;
            let ms = |s: &str| {
                s.parse::<i64>()
                    .map(|m| TimeUs(m * 1_000))
                    .map_err(|_| bad())
            };
            let (down, up) = (ms(down)?, ms(up)?);
            if up <= down {
                return Err(bad());
            }
            Ok((code, down, up))
        })
        .collect()
}

/// The keys held while a scripted play loads ([`loading_keys`]), as a
/// script on the log's first keyboard, which it connects: its times are
/// after loading starts. `None` without keys.
///
/// # Errors
///
/// Why the log cannot be read, or that it has no keyboard.
pub fn loading_script(
    log: &Path,
    keys: &[(u32, TimeUs, TimeUs)],
) -> anyhow::Result<Option<ScriptedInput>> {
    if keys.is_empty() {
        return Ok(None);
    }
    let limits = DecodeLimits::default();
    let bytes = read_bounded(log, limits.max_compressed)?;
    let rec = replay::decode(&bytes, &limits).with_context(|| log.display().to_string())?;
    let Some(i) = rec
        .devices
        .sources
        .iter()
        .position(|s| s.kind == replay::DeviceKind::Keyboard)
    else {
        anyhow::bail!("--dev-loading needs a keyboard in the input log");
    };
    let device = input::DeviceId(i as u64);
    let packet = |code, value| {
        input::Action::Packet(input::Packet {
            device,
            control: eval::ControlId(code),
            value,
            background: false,
        })
    };
    let mut items = vec![input::ScriptItem {
        at: TimeUs(0),
        action: input::Action::Connect(device, DeviceKind::Keyboard),
    }];
    for &(code, down, up) in keys {
        items.push(input::ScriptItem {
            at: down,
            action: packet(code, 1),
        });
        items.push(input::ScriptItem {
            at: up,
            action: packet(code, 0),
        });
    }
    Ok(Some(ScriptedInput::new(items)))
}

/// The speed keys of `list`, comma-separated: `F1` and `F2`.
///
/// # Errors
///
/// A name that is not F1 or F2.
pub fn speed_keys(list: &str) -> Result<Vec<u32>, String> {
    list.split(',')
        .map(|name| match name {
            "F1" => Ok(0x3B),
            "F2" => Ok(0x3C),
            _ => Err(format!("{name} is not a speed key (F1 or F2)")),
        })
        .collect()
}

/// One step of a scripted key config.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum KeyStep {
    /// A keyboard key pressed and released, by scan code.
    Key(u32),
    /// A controller's control pressed and released.
    Button(u32),
    /// The window closes.
    Close,
}

/// The model a scripted controller press comes from: made up, so a key
/// config scripted with controller controls names a controller and
/// `device.toml` accepts it.
const SCRIPTED_CONTROLLER: input::hid::HidProduct = input::hid::HidProduct {
    vendor_id: 0xFFFE,
    product_id: 0x0001,
    interface: None,
};

/// `keys --dev-scripted-keys <steps>`: presses offered to the capture slot
/// in place of a person, one every 300 ms, comma-separated: a keyboard
/// scan code in hex (`2a`), `b<n>` for a controller's control `n`, or
/// `close` to close the window. Controller presses come from
/// [`SCRIPTED_CONTROLLER`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeyScript(Vec<KeyStep>);

impl KeyScript {
    /// Reads the steps.
    ///
    /// # Errors
    ///
    /// A step that is none of the three forms.
    pub fn parse(list: &str) -> Result<Self, String> {
        list.split(',')
            .map(|s| {
                if s == "close" {
                    Ok(KeyStep::Close)
                } else if let Some(n) = s.strip_prefix('b') {
                    n.parse().map(KeyStep::Button).map_err(|_| s.to_owned())
                } else {
                    u32::from_str_radix(s, 16)
                        .map(KeyStep::Key)
                        .map_err(|_| s.to_owned())
                }
            })
            .collect::<Result<_, _>>()
            .map(Self)
            .map_err(|s| format!("{s} is not a scan code, b<n> or close"))
    }

    /// Plays the steps on a thread of its own, as the input thread offers
    /// presses; dropping the handle stops it.
    pub fn spawn(self, capture: input::Capture, controls: Arc<crate::controls::Controls>) -> Stop {
        let stop = Arc::new(AtomicBool::new(false));
        let thread_stop = Arc::clone(&stop);
        let handle = std::thread::spawn(move || {
            for step in self.0 {
                for _ in 0..30 {
                    if thread_stop.load(Ordering::Acquire) {
                        return;
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
                let (kind, control) = match step {
                    KeyStep::Key(c) => (DeviceKind::Keyboard, c),
                    KeyStep::Button(c) => (DeviceKind::Controller, c),
                    KeyStep::Close => {
                        controls.close();
                        return;
                    }
                };
                for value in [1, 0] {
                    let packet = input::Packet {
                        device: input::DeviceId(1),
                        control: eval::ControlId(control),
                        value,
                        background: false,
                    };
                    match kind {
                        DeviceKind::Keyboard => capture.offer(&packet, kind, false),
                        DeviceKind::Controller => {
                            capture.offer_controller(&packet, Some(SCRIPTED_CONTROLLER), false);
                        }
                    }
                }
            }
        });
        Stop {
            stop,
            handle: Some(handle),
        }
    }
}

/// Stops a scripted thread when dropped.
pub struct Stop {
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl Drop for Stop {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

/// A simulated device paced by the clock: each wait sleeps until the
/// device's next buffer event is due on the clock, so the engine runs in
/// real time as it does with WASAPI.
pub struct Paced<O> {
    inner: O,
    clock: QpcClock,
    /// Holds the audio thread between its passes (tests).
    #[cfg(test)]
    pub gate: Option<Arc<AudioGate>>,
}

/// The audio thread held between two passes while it is held (tests):
/// whatever the control queue carries meanwhile waits there, untaken.
#[cfg(test)]
#[derive(Debug, Default)]
pub struct AudioGate {
    held: std::sync::Mutex<bool>,
    changed: std::sync::Condvar,
    /// The audio thread is waiting at the gate.
    stopped: AtomicBool,
}

#[cfg(test)]
impl AudioGate {
    /// Holds the audio thread at its next pass.
    pub fn hold(&self) {
        *self.held.lock().unwrap() = true;
    }

    /// Lets it go.
    pub fn release(&self) {
        *self.held.lock().unwrap() = false;
        self.changed.notify_all();
    }

    /// Whether the audio thread waits at the gate now.
    pub fn stopped(&self) -> bool {
        self.stopped.load(Ordering::Acquire)
    }

    /// Waits while held, at most 60 s.
    fn pass(&self) {
        let mut held = self.held.lock().unwrap();
        let began = std::time::Instant::now();
        while *held && began.elapsed() < Duration::from_secs(60) {
            self.stopped.store(true, Ordering::Release);
            held = self
                .changed
                .wait_timeout(held, Duration::from_millis(50))
                .unwrap()
                .0;
        }
        self.stopped.store(false, Ordering::Release);
    }
}

/// The recording output of a scripted run: 48 kHz, 10 ms periods, waking
/// first now, recording up to `seconds` of audio.
pub fn recording_output(clock: QpcClock, seconds: usize) -> Paced<RecordingOutput<SimDevice>> {
    let device = SimDevice::new(SimConfig::steady(48_000, 480, clock.now()));
    Paced {
        inner: RecordingOutput::new(device, 48_000 * seconds),
        clock,
        #[cfg(test)]
        gate: None,
    }
}

#[cfg(test)]
impl<O: Recorded> Paced<O> {
    /// The samples its output kept (tests).
    pub fn samples(&self) -> &[f32] {
        self.inner.samples()
    }
}

impl<O: AudioOutput + Wakes> AudioOutput for Paced<O> {
    fn rate(&self) -> u32 {
        self.inner.rate()
    }

    fn period(&self) -> u32 {
        self.inner.period()
    }

    fn wait(&mut self) -> Wake {
        #[cfg(test)]
        if let Some(gate) = &self.gate {
            gate.pass();
        }
        let left = self.inner.next_wake().0 - self.clock.now().0;
        if left > 0 {
            std::thread::sleep(Duration::from_micros(left.unsigned_abs()));
        }
        self.inner.wait()
    }

    fn write(&mut self, f: impl FnOnce(&mut [f32])) -> Result<(), OutputError> {
        self.inner.write(f)
    }

    fn queue_periods(&self) -> Option<u32> {
        self.inner.queue_periods()
    }

    fn set_queue_periods(&mut self, periods: u32) -> Option<u32> {
        self.inner.set_queue_periods(periods)
    }
}

/// The sound-only recording of a scripted run with song selection: 48 kHz,
/// 10 ms periods, waking first now, keeping up to `seconds` of what
/// sounds. A run with selection waits for loading, analyses and screens
/// between its plays, so it records each play's sound and one silent period
/// for each silence: every onset still follows a period of silence, and the
/// capacity is spent on the plays however long the run waits between them.
pub fn sound_recording(clock: QpcClock, seconds: usize) -> Paced<SoundRecording> {
    let device = SimDevice::new(SimConfig::steady(48_000, 480, clock.now()));
    Paced {
        inner: SoundRecording::new(device, 48_000 * seconds),
        clock,
        #[cfg(test)]
        gate: None,
    }
}

/// An output whose written samples were kept.
pub trait Recorded {
    /// The interleaved stereo samples kept.
    fn samples(&self) -> &[f32];
}

impl Recorded for RecordingOutput<SimDevice> {
    fn samples(&self) -> &[f32] {
        RecordingOutput::samples(self)
    }
}

impl Recorded for SoundRecording {
    fn samples(&self) -> &[f32] {
        SoundRecording::samples(self)
    }
}

/// Prints what the recording output kept.
pub fn report_audio<R: Recorded>(out: &Paced<R>) {
    let samples = out.inner.samples();
    let peak = samples.iter().fold(0.0_f32, |p, s| p.max(s.abs()));
    println!(
        "dev: audio recorded {} frames, peak {peak:.3}",
        samples.len() / audio::CHANNELS
    );
    let onsets = onsets(samples);
    let listed: Vec<String> = onsets.iter().take(64).map(ToString::to_string).collect();
    println!("dev: audio onsets {}: {}", onsets.len(), listed.join(" "));
    // The loudest sample of the 10 ms after each onset, to tell sounds
    // apart.
    let peaks: Vec<String> = onsets
        .iter()
        .take(64)
        .map(|&f| {
            let from = f * audio::CHANNELS;
            let to = (from + 480 * audio::CHANNELS).min(samples.len());
            let peak = samples[from..to]
                .iter()
                .fold(0.0_f32, |p, s| p.max(s.abs()));
            format!("{peak:.3}")
        })
        .collect();
    println!("dev: audio onset peaks: {}", peaks.join(" "));
}

/// The frames where sound starts after at least 10 ms (at 48 kHz) of
/// silence on the left channel: when sounds started, to compare with the
/// chart's times.
fn onsets(samples: &[f32]) -> Vec<usize> {
    const QUIET: usize = 480;
    let mut found = Vec::new();
    let mut silent = QUIET;
    for (frame, s) in samples.iter().step_by(audio::CHANNELS).enumerate() {
        if s.abs() > 1e-3 {
            if silent >= QUIET {
                found.push(frame);
            }
            silent = 0;
        } else {
            silent += 1;
        }
    }
    found
}

/// Writes frames as PNG files: `select.png` at the first select screen
/// frame, `loading.png` at the first loading state frame,
/// `loading-skin-<lifetime>.png` at each loading lifetime's first frame the
/// skin drew, `ready.png` at
/// the first frame of the lead-in, `play.png` at the first frame at or
/// after `play_at` (and each play's own as `play-<generation>.png`),
/// and `end.png` at the first result frame, its skin's or the built-in
/// page.
pub struct FrameDump {
    dir: PathBuf,
    play_at: TimeUs,
    ready_state: bool,
    play: bool,
    end: bool,
    select: bool,
    loading: bool,
    /// The loading lifetime whose `loading-skin-<lifetime>.png` was written
    /// last.
    skin_loading: Option<u64>,
    /// The decision lifetime whose `decision-skin-<lifetime>.png` was
    /// written last.
    skin_decision: Option<u64>,
    /// The generation of the play whose `play-<generation>.png` was
    /// written last.
    numbered: Option<u64>,
}

impl FrameDump {
    /// Frames into `dir`, the play frame at chart time `play_at`.
    pub const fn new(dir: PathBuf, play_at: TimeUs) -> Self {
        Self {
            dir,
            play_at,
            ready_state: false,
            play: false,
            end: false,
            select: false,
            loading: false,
            skin_loading: None,
            skin_decision: None,
            numbered: None,
        }
    }

    /// Writes the screen's last frame, read back and encoded once, as each
    /// of `names`, in order.
    fn save(&self, screen: &dyn Screen, names: &[String]) {
        if names.is_empty() {
            return;
        }
        let Some((w, h, pixels)) = screen.read_back() else {
            for name in names {
                eprintln!(
                    "dev: {}: the screen has nothing to read back",
                    self.dir.join(name).display()
                );
            }
            return;
        };
        let encoded = png(w, h, &pixels);
        for name in names {
            let path = self.dir.join(name);
            // Renamed over its name, so an entry already there (a link, or
            // another file's second name) is replaced and never written
            // through (design.md "Threat Model", T18).
            let written =
                fs::create_dir_all(&self.dir).and_then(|()| game::write_atomic(&path, &encoded));
            match written {
                Ok(()) => println!("dev: frame {}", path.display()),
                Err(e) => eprintln!("dev: {}: {e}", path.display()),
            }
        }
    }
}

impl FrameSink for FrameDump {
    fn frame(&mut self, screen: &dyn Screen, drawn: &Drawn<'_>) {
        if !drawn.timing.presented() {
            return;
        }
        let names = self.names(drawn);
        self.save(screen, &names);
    }
}

impl FrameDump {
    /// The files a presented frame `drawn` is saved as, each name taken
    /// once.
    fn names(&mut self, drawn: &Drawn<'_>) -> Vec<String> {
        let mut names = Vec::new();
        // Each play's own frame at `play_at`, by its generation.
        if let (Some(t), Some(g)) = (drawn.play, drawn.generation)
            && t >= self.play_at
            && self.numbered != Some(g)
        {
            self.numbered = Some(g);
            names.push(format!("play-{g}.png"));
        }
        if let Some(l) = drawn.skin_loading
            && self.skin_loading != Some(l)
        {
            self.skin_loading = Some(l);
            names.push(format!("loading-skin-{l}.png"));
        }
        // Each decision screen's first frame its skin drew.
        if let Some((l, crate::measure::DecisionDrawnAs::Skin)) = drawn.decision
            && self.skin_decision != Some(l)
        {
            self.skin_decision = Some(l);
            names.push(format!("decision-skin-{l}.png"));
        }
        match drawn.play {
            Some(t) if t.0 < 0 && !self.ready_state => {
                self.ready_state = true;
                names.push("ready.png".to_owned());
            }
            Some(t) if t >= self.play_at && !self.play => {
                self.play = true;
                names.push("play.png".to_owned());
            }
            None => match drawn.screen {
                crate::measure::ScreenKind::Loading if !self.loading => {
                    self.loading = true;
                    names.push("loading.png".to_owned());
                }
                crate::measure::ScreenKind::Selection if !self.select => {
                    self.select = true;
                    names.push("select.png".to_owned());
                }
                // A result's first frame, its skin's or the built-in page.
                k if k.is_result() && !self.end => {
                    self.end = true;
                    names.push("end.png".to_owned());
                }
                _ => {}
            },
            _ => {}
        }
        names
    }
}

/// An RGBA8 image as a PNG file, stored without compression (deflate's
/// stored blocks): enough for a few development screenshots without an
/// image library.
pub(crate) fn png(width: u32, height: u32, rgba: &[u8]) -> Vec<u8> {
    let row = width as usize * 4;
    let mut raw = Vec::with_capacity((row + 1) * height as usize);
    for line in rgba.chunks(row) {
        raw.push(0); // no filter
        raw.extend_from_slice(line);
    }
    let mut z = vec![0x78, 0x01];
    let mut blocks = raw.chunks(0xFFFF).peekable();
    while let Some(b) = blocks.next() {
        z.push(u8::from(blocks.peek().is_none()));
        // `chunks(0xFFFF)` keeps every block within u16.
        let len = b.len() as u16;
        z.extend_from_slice(&len.to_le_bytes());
        z.extend_from_slice(&(!len).to_le_bytes());
        z.extend_from_slice(b);
    }
    z.extend_from_slice(&adler32(&raw).to_be_bytes());
    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&width.to_be_bytes());
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]); // 8-bit RGBA
    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    for (kind, data) in [(b"IHDR", &ihdr[..]), (b"IDAT", &z[..]), (b"IEND", &[][..])] {
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        let start = out.len();
        out.extend_from_slice(kind);
        out.extend_from_slice(data);
        let crc = crc32(&out[start..]);
        out.extend_from_slice(&crc.to_be_bytes());
    }
    out
}

fn adler32(data: &[u8]) -> u32 {
    let (mut a, mut b) = (1_u32, 0_u32);
    for &x in data {
        a = (a + u32::from(x)) % 65_521;
        b = (b + a) % 65_521;
    }
    b << 16 | a
}

fn crc32(data: &[u8]) -> u32 {
    let mut c = !0_u32;
    for &x in data {
        c ^= u32::from(x);
        for _ in 0..8 {
            c = if c & 1 == 1 {
                0xEDB8_8320 ^ (c >> 1)
            } else {
                c >> 1
            };
        }
    }
    !c
}

/// The result's next uploads hold on the render thread while set (tests
/// and development builds: an upload's wait and its withdrawal).
static RESULT_UPLOAD_HELD: AtomicBool = AtomicBool::new(false);
/// Set while an upload holds.
static RESULT_UPLOAD_WAITING: AtomicBool = AtomicBool::new(false);

/// Holds the result's uploads on the render thread from now on (`true`),
/// or lets the one holding go (`false`) (tests).
#[cfg(test)]
pub fn hold_result_uploads(on: bool) {
    RESULT_UPLOAD_HELD.store(on, Ordering::SeqCst);
}

/// Whether a result upload holds now (tests).
#[cfg(test)]
pub fn result_upload_holding() -> bool {
    RESULT_UPLOAD_WAITING.load(Ordering::SeqCst)
}

/// Holds the result's upload on the render thread while
/// [`hold_result_uploads`] says so, before anything of it is staged.
pub fn hold_result_upload() {
    if !RESULT_UPLOAD_HELD.load(Ordering::SeqCst) {
        return;
    }
    RESULT_UPLOAD_WAITING.store(true, Ordering::SeqCst);
    while RESULT_UPLOAD_HELD.load(Ordering::SeqCst) {
        std::thread::sleep(Duration::from_millis(1));
    }
    RESULT_UPLOAD_WAITING.store(false, Ordering::SeqCst);
}

/// The result's stagings on the render thread (each selection, upload and
/// view staging of the result kind) and the texture arrays they uploaded,
/// so far (development builds: the S10-09i design's C6 and C7).
static RESULT_STAGINGS: AtomicU64 = AtomicU64::new(0);
static RESULT_UPLOADS: AtomicU64 = AtomicU64::new(0);

/// One staging of the result kind on the render thread, which uploaded
/// `uploads` texture arrays.
pub fn result_staged(uploads: u64) {
    RESULT_STAGINGS.fetch_add(1, Ordering::SeqCst);
    RESULT_UPLOADS.fetch_add(uploads, Ordering::SeqCst);
}

/// The texture arrays the result's stagings uploaded so far (tests).
#[cfg(test)]
pub fn result_uploads() -> u64 {
    RESULT_UPLOADS.load(Ordering::SeqCst)
}

/// Prints the result's stagings and uploads so far, at `at` in the flow.
pub fn print_result_work(at: &str) {
    println!(
        "dev: result work at {at}: stagings {} uploads {}",
        RESULT_STAGINGS.load(Ordering::SeqCst),
        RESULT_UPLOADS.load(Ordering::SeqCst)
    );
}

/// The environment variable of the fade-layout switch: `held` holds a full
/// play's result layout request until its fade phase's end, before any Lua
/// runs, so the fade's frames can be measured without the layout pass
/// against a run with it (design.md "Threat Model", T09: the layout pass in
/// the fade phase).
pub const FADE_LAYOUT_ENV: &str = "TAPESTRY_DEV_FADE_LAYOUT";

/// Whether [`FADE_LAYOUT_ENV`] holds the fade phase's layout, read once.
pub fn fade_layout_held() -> bool {
    static HELD: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *HELD.get_or_init(|| std::env::var(FADE_LAYOUT_ENV).is_ok_and(|v| v.trim() == "held"))
}

/// The environment variable of the debug clear (design.md "Shortening
/// Launch-Based Checks", Transition captures): `magenta` clears every
/// frame of the run to [`render::Renderer::DEBUG_CLEAR`] in place of
/// opaque black, so a capture tells a pixel no draw covers from a dark
/// one a skin drew.
pub const DEBUG_CLEAR_ENV: &str = "TAPESTRY_DEV_DEBUG_CLEAR";

/// Whether [`DEBUG_CLEAR_ENV`] asks for the debug clear, read once.
pub fn debug_clear() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| parse_debug_clear(std::env::var(DEBUG_CLEAR_ENV).ok().as_deref()))
}

/// The debug clear a value of [`DEBUG_CLEAR_ENV`] asks for: `magenta`
/// alone; any other value is warned of and clears to black, which the
/// captures' `clear` field then says.
fn parse_debug_clear(value: Option<&str>) -> bool {
    match value.map(str::trim) {
        None | Some("") => false,
        Some("magenta") => true,
        Some(other) => {
            log::warn!("{DEBUG_CLEAR_ENV}={other:?} is not `magenta`: frames clear to black");
            false
        }
    }
}

/// The debug clear's switch takes `magenta` alone.
#[test]
fn the_debug_clear_takes_magenta_alone() {
    assert!(parse_debug_clear(Some("magenta")));
    assert!(parse_debug_clear(Some(" magenta ")));
    for off in [None, Some(""), Some("1"), Some("black"), Some("Magenta")] {
        assert!(!parse_debug_clear(off), "{off:?}");
    }
}

/// The environment variable of the screens' runtime switches (the S7-07d
/// gate's real-app checks and measurements): a comma list of
/// `budget-select` and `budget-result`, that kind's runtime frames run
/// with no time budget, so a runtime stops after its budget frames;
/// `collect`, a full collection after each runtime frame; and `off`, the
/// visits take no runtime and draw every callback's constant.
pub const SCRIPTS_ENV: &str = "TAPESTRY_DEV_SCRIPTS";

/// [`SCRIPTS_ENV`] as read when the render thread started.
static SCRIPT_SWITCHES: AtomicU64 = AtomicU64::new(0);

const BUDGET_SELECT: u64 = 1;
const BUDGET_RESULT: u64 = 2;
const COLLECT: u64 = 4;
const OFF: u64 = 8;

/// The screens' runtime switches ([`SCRIPTS_ENV`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "four independent switches, read as a set"
)]
pub struct ScriptSwitches {
    /// The selection runtime's frames run with no time budget.
    pub budget_select: bool,
    /// The result runtimes' frames run with no time budget.
    pub budget_result: bool,
    /// A full collection follows each runtime frame.
    pub collect: bool,
    /// The visits run no runtime.
    pub off: bool,
}

impl ScriptSwitches {
    /// The switches a [`SCRIPTS_ENV`] value names; unknown names are
    /// ignored.
    #[must_use]
    pub fn parse(list: &str) -> Self {
        let has = |name: &str| list.split(',').any(|f| f.trim() == name);
        Self {
            budget_select: has("budget-select"),
            budget_result: has("budget-result"),
            collect: has("collect"),
            off: has("off"),
        }
    }

    const fn bits(self) -> u64 {
        (if self.budget_select { BUDGET_SELECT } else { 0 })
            | (if self.budget_result { BUDGET_RESULT } else { 0 })
            | (if self.collect { COLLECT } else { 0 })
            | (if self.off { OFF } else { 0 })
    }

    const fn of(bits: u64) -> Self {
        Self {
            budget_select: bits & BUDGET_SELECT != 0,
            budget_result: bits & BUDGET_RESULT != 0,
            collect: bits & COLLECT != 0,
            off: bits & OFF != 0,
        }
    }
}

/// Reads [`SCRIPTS_ENV`], when it is set, before any frame, so a frame
/// reads only an atomic. Unset, the switches stay as they are: none, or
/// what a test set.
pub fn read_script_switches() {
    if let Ok(list) = std::env::var(SCRIPTS_ENV) {
        set_script_switches(ScriptSwitches::parse(&list));
    }
}

/// Sets the switches for the process.
pub fn set_script_switches(s: ScriptSwitches) {
    SCRIPT_SWITCHES.store(s.bits(), Ordering::SeqCst);
}

#[cfg(test)]
thread_local! {
    /// This thread's switches in place of the process's (tests: the
    /// visits a test runs on its own thread, apart from other tests').
    static TEST_SWITCHES: std::cell::Cell<Option<ScriptSwitches>> =
        const { std::cell::Cell::new(None) };
}

/// Sets this thread's switches in place of the process's (`None`: the
/// process's again).
#[cfg(test)]
pub fn set_thread_script_switches(s: Option<ScriptSwitches>) {
    TEST_SWITCHES.with(|t| t.set(s));
}

/// The switches now.
#[must_use]
pub fn script_switches() -> ScriptSwitches {
    #[cfg(test)]
    if let Some(s) = TEST_SWITCHES.with(std::cell::Cell::get) {
        return s;
    }
    ScriptSwitches::of(SCRIPT_SWITCHES.load(Ordering::Relaxed))
}

/// The environment variable of the result's injected refusals (tests of
/// the real flow): a comma list of `select<N>`, the N-th selection or
/// upload of the result kind refused, `stage<N>`, the N-th view staging
/// refused, `text<N>`, the N-th view's text refused on a healthy
/// device (the run's fallback), and `lostresult<N>`, the N-th result or
/// end frame drawn lost as a device loss, each counted from 1 on the
/// render thread.
pub const RESULT_FAULTS_ENV: &str = "TAPESTRY_DEV_RESULT_FAULTS";

/// The result's selections and view stagings asked for so far.
static RESULT_SELECTS_SEEN: AtomicU64 = AtomicU64::new(0);
static RESULT_STAGES_SEEN: AtomicU64 = AtomicU64::new(0);
static RESULT_TEXTS_SEEN: AtomicU64 = AtomicU64::new(0);

/// Whether [`RESULT_FAULTS_ENV`] names `prefix` with `n`.
fn result_fault(prefix: &str, n: u64) -> bool {
    std::env::var(RESULT_FAULTS_ENV).is_ok_and(|list| {
        list.split(',')
            .filter_map(|f| f.trim().strip_prefix(prefix))
            .any(|k| k.parse() == Ok(n))
    })
}

/// Whether [`RESULT_FAULTS_ENV`] names `cold`: G1's cold precondition
/// (the S10-09i design's §8.1), the result's installation removed before
/// each upload of its pages, so every attempt uploads them.
pub fn result_cold() -> bool {
    std::env::var(RESULT_FAULTS_ENV).is_ok_and(|list| list.split(',').any(|f| f.trim() == "cold"))
}

/// Prints G1's sample: an upload of the result's pages, whether `cold`
/// removed the installation first, the atlases still retained before it,
/// the texel writes, and the submission to the queue's report.
pub fn print_upload(cold: bool, retained: usize, t: render::UploadTiming) {
    let written = t.written.as_micros();
    match t.done {
        Some(d) => eprintln!(
            "dev: probe G1 upload: cold {cold} retained {retained} written {written} us done {} us",
            d.as_micros()
        ),
        None => eprintln!(
            "dev: probe G1 upload: cold {cold} retained {retained} written {written} us done none"
        ),
    }
}

/// Whether this selection or upload of the result kind is refused.
pub fn refuse_result_select() -> bool {
    result_fault(
        "select",
        RESULT_SELECTS_SEEN.fetch_add(1, Ordering::SeqCst) + 1,
    )
}

/// The frame under the result's barrier refused, counted from 1: `pinned<N>`
/// in [`RESULT_FAULTS_ENV`], read once as the render thread starts; 0 none.
static PINNED_FAULT: AtomicU64 = AtomicU64::new(0);
static PINNED_SEEN: AtomicU64 = AtomicU64::new(0);

/// The frame under the result's barrier lost as a device loss, counted
/// from 1, with the result's restore on the screen built after it refused:
/// `lostpinned<N>` in [`RESULT_FAULTS_ENV`]; 0 none.
static LOST_PINNED_FAULT: AtomicU64 = AtomicU64::new(0);
static LOST_PINNED_SEEN: AtomicU64 = AtomicU64::new(0);
static RESTORE_REFUSED: AtomicBool = AtomicBool::new(false);

/// The stages of the load from a choice to READY (`[load_stages]`), each
/// in µs from the choice on the game's clock: the first start and the
/// last end of each, and the points, until READY ends the record; and the
/// BGA job's time busy reading and decoding in all (`*_busy`, durations
/// in µs), which its spans cannot tell apart where the pictures' reads
/// and decodes alternate. The media session stamps the media worker's
/// launch, when the load launches one, from its hand-off to its thread to
/// the launch's result, and its chart videos' probes, from the first open
/// handed to the worker to the last open's answer (probed, refused or
/// rejected); a step stamps only into the load it began in, so one a
/// later choice left behind stamps nothing into the next.
#[derive(Debug, Default)]
struct LoadStages {
    /// The game's clock and the choice's time on it, from the choice on.
    since: Option<(QpcClock, TimeUs)>,
    /// The choices so far: the load the stamps belong to.
    load: u64,
    stamps: Vec<(&'static str, i64)>,
    /// READY was stamped: nothing more until the next choice.
    done: bool,
}

static LOAD_STAGES: Mutex<LoadStages> = Mutex::new(LoadStages {
    since: None,
    load: 0,
    stamps: Vec::new(),
    done: false,
});

/// The order `[load_stages]` lists its keys in.
pub const LOAD_STAGE_KEYS: [&str; 25] = [
    "chart_start",
    "chart_end",
    "sounds_start",
    "sounds_end",
    "loudness_start",
    "loudness_end",
    "bga_start",
    "bga_end",
    "bga_reads_start",
    "bga_reads_end",
    "bga_packing_start",
    "bga_packing_end",
    "bga_decodes_start",
    "bga_decodes_end",
    "bga_reads_busy",
    "bga_decodes_busy",
    "bga_upload_start",
    "bga_upload_end",
    "media_launch_start",
    "media_launch_end",
    "video_probes_start",
    "video_probes_end",
    "decision_end",
    "minimum_end",
    "ready",
];

fn load_stages() -> std::sync::MutexGuard<'static, LoadStages> {
    LOAD_STAGES.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A chart was chosen at `chosen` on `clock`: the stages start again.
pub fn stages_begin(clock: QpcClock, chosen: TimeUs) {
    let mut s = load_stages();
    s.since = Some((clock, chosen));
    s.load = s.load.wrapping_add(1);
    s.stamps.clear();
    s.done = false;
}

/// Stamps stage `name` now.
pub fn stage(name: &'static str) {
    stage_at(name, None);
}

/// The load whose stages are stamped now: a step that begins now stamps
/// into it ([`stage_of`]).
pub fn current_load() -> u64 {
    load_stages().load
}

/// Stamps stage `name` now into load `load`, the one a step began in
/// ([`current_load`]): nothing when a later choice has begun another, so
/// a step of a load left behind stamps nothing into the next. The check
/// and the stamp are one step under the stages' lock, so a choice that
/// begins meanwhile waits for the stamp.
pub fn stage_of(name: &'static str, load: u64) {
    let mut s = load_stages();
    if s.load == load {
        #[cfg(test)]
        tests::checked();
        stamp(&mut s, name, None);
    }
}

/// Stamps stage `name` at `at` (now when `None`): a start keeps its first
/// stamp, anything else its last.
pub fn stage_at(name: &'static str, at: Option<TimeUs>) {
    stamp(&mut load_stages(), name, at);
}

/// [`stage_at`] on the stages `s` the caller holds.
fn stamp(s: &mut LoadStages, name: &'static str, at: Option<TimeUs>) {
    let Some((clock, chosen)) = s.since else {
        return;
    };
    if s.done {
        return;
    }
    let t = at.unwrap_or_else(|| clock.now()).0 - chosen.0;
    match s.stamps.iter_mut().find(|(n, _)| *n == name) {
        Some(_) if name.ends_with("_start") => {}
        Some((_, v)) => *v = t,
        None => s.stamps.push((name, t)),
    }
    if name == "ready" {
        s.done = true;
    }
}

/// Adds `took` to the duration `name` (a `*_busy` key).
pub fn stage_busy(name: &'static str, took: Duration) {
    let mut s = load_stages();
    if s.since.is_none() || s.done {
        return;
    }
    let us = i64::try_from(took.as_micros()).unwrap_or(i64::MAX);
    match s.stamps.iter_mut().find(|(n, _)| *n == name) {
        Some((_, v)) => *v = v.saturating_add(us),
        None => s.stamps.push((name, us)),
    }
}

/// The media session's observer ([`crate::media_host::session::OBSERVER`]):
/// each video it loses is a transition probe mark `media:lost` whose value
/// is the loss's reason ([`crate::media_host::session::Loss`] as a number),
/// plus 256 for a chart video's, on the game's clock when the session saw
/// it, with `media:lost_freed`, the slots the game had freed, at the same
/// time; the worker's launch and the chart videos' probes are load stages.
/// A development fault's fire is `fault:fired`, the worker's performance
/// counter at its seam; the waiting check's answer is, for each player,
/// `media:waiting` (its number, plus 256 for a chart video's, plus its
/// generation times 65 536), `media:waiting_published` and
/// `media:waiting_freed`, at one time.
pub fn observe_media() {
    use crate::media_host::session::{OBSERVER, Observer};
    let _ = OBSERVER.set(Observer {
        now: || loop_probe::stamp().map(|t| t.0),
        lost: |why, chart, at, freed| {
            let v = why as i64 + if chart { 256 } else { 0 };
            let Some(at) = at.or_else(|| loop_probe::stamp().map(|t| t.0)) else {
                return;
            };
            loop_probe::mark_at("media:lost", TimeUs(at), v);
            loop_probe::mark_at(
                "media:lost_freed",
                TimeUs(at),
                i64::try_from(freed).unwrap_or(i64::MAX),
            );
        },
        fired: |qpc| loop_probe::mark("fault:fired", qpc),
        waiting: |w, at| {
            let Some(at) = at.or_else(|| loop_probe::stamp().map(|t| t.0)) else {
                return;
            };
            let id = i64::from(w.player)
                | i64::from(u8::from(w.chart)) << 8
                | i64::try_from(w.generation).unwrap_or(0) << 16;
            loop_probe::mark_at("media:waiting", TimeUs(at), id);
            for (tag, v) in [
                ("media:waiting_published", w.published),
                ("media:waiting_freed", w.freed),
            ] {
                loop_probe::mark_at(tag, TimeUs(at), i64::try_from(v).unwrap_or(i64::MAX));
            }
        },
        stage: stage_of,
        load: current_load,
    });
}

/// The coordinator's jobs' stages ([`game::coord::observe_jobs`]).
pub fn job_stage(kind: game::coord::JobKind, start: bool) {
    use game::coord::JobKind;
    let name = match (kind, start) {
        (JobKind::Ingest, true) => "chart_start",
        (JobKind::Ingest, false) => "chart_end",
        (JobKind::Bank, true) => "sounds_start",
        (JobKind::Bank, false) => "sounds_end",
        (JobKind::Loudness | JobKind::Measure, true) => "loudness_start",
        (JobKind::Loudness | JobKind::Measure, false) => "loudness_end",
        // The BGA job stamps its own, on either path.
        (
            JobKind::ChartImages
            | JobKind::ChartImageFill
            | JobKind::ChartCheck
            | JobKind::BgaImages,
            _,
        ) => return,
    };
    stage(name);
}

/// The stages recorded since the last choice once READY was stamped, in
/// [`LOAD_STAGE_KEYS`]' order; taken, so only the first play after a
/// choice carries them.
pub fn take_load_stages() -> Option<Vec<(&'static str, i64)>> {
    let mut s = load_stages();
    if !s.done {
        return None;
    }
    s.done = false;
    s.since = None;
    let stamps = std::mem::take(&mut s.stamps);
    Some(
        LOAD_STAGE_KEYS
            .iter()
            .filter_map(|k| stamps.iter().find(|(n, _)| n == k).copied())
            .collect(),
    )
}

/// `text`, a play's measure file, with the load stages that led to it
/// (`[load_stages]`) when it is the first play after a choice.
#[must_use]
pub fn with_load_stages(mut text: String) -> String {
    use std::fmt::Write as _;
    if let Some(stages) = take_load_stages() {
        text.push_str("\n[load_stages]\n");
        for (name, us) in stages {
            let _ = writeln!(text, "{name} = {us}");
        }
    }
    text
}

/// The environment variable that makes each BGA element's draw allocate
/// once (any value): the positive control of the play's `render_app`
/// count.
pub const BGA_ALLOCATE_ENV: &str = "TAPESTRY_DEV_BGA_ALLOCATE";

/// Reads [`BGA_ALLOCATE_ENV`] before any frame, so a frame reads only an
/// atomic.
pub fn read_bga_faults() {
    skin_model::bga::ALLOCATE_IN_DRAW.store(
        std::env::var_os(BGA_ALLOCATE_ENV).is_some(),
        Ordering::SeqCst,
    );
}

/// The render thread's panic: `build` while it builds its first screen,
/// `frame:<n>` at its nth frame drawn (counted from 1).
pub const RENDER_PANIC_ENV: &str = "TAPESTRY_DEV_RENDER_PANIC";
/// How long, in ms, the render thread holds each startup build before it
/// begins: a first screen past the startup's bound.
pub const BUILD_HOLD_ENV: &str = "TAPESTRY_DEV_BUILD_HOLD_MS";
/// How many window configures to refuse from the first on, as DXGI's
/// refusal of the swap chain ([`render::refuse_configures`]).
pub const CONFIGURE_FAULTS_ENV: &str = "TAPESTRY_DEV_CONFIGURE_FAULTS";

static BUILD_PANIC: AtomicBool = AtomicBool::new(false);
static FRAME_PANIC: AtomicU64 = AtomicU64::new(0);
static FRAMES_DRAWN: AtomicU64 = AtomicU64::new(0);
static BUILD_HOLD_MS: AtomicU64 = AtomicU64::new(0);

/// Reads [`RENDER_PANIC_ENV`], [`BUILD_HOLD_ENV`] and
/// [`CONFIGURE_FAULTS_ENV`] as the render thread starts, so a frame reads
/// only atomics.
pub fn read_render_faults() {
    let panic = std::env::var(RENDER_PANIC_ENV).unwrap_or_default();
    BUILD_PANIC.store(panic == "build", Ordering::SeqCst);
    FRAME_PANIC.store(
        panic
            .strip_prefix("frame:")
            .and_then(|n| n.parse().ok())
            .unwrap_or(0),
        Ordering::SeqCst,
    );
    FRAMES_DRAWN.store(0, Ordering::SeqCst);
    let number = |name: &str| std::env::var(name).ok().and_then(|v| v.trim().parse().ok());
    BUILD_HOLD_MS.store(number(BUILD_HOLD_ENV).unwrap_or(0), Ordering::SeqCst);
    if let Some(n) = number(CONFIGURE_FAULTS_ENV).and_then(|n: u64| u32::try_from(n).ok()) {
        render::refuse_configures(n);
    }
}

/// The startup build's faults: the hold, then the panic.
pub fn startup_faults() {
    let hold = BUILD_HOLD_MS.load(Ordering::SeqCst);
    if hold > 0 {
        std::thread::sleep(std::time::Duration::from_millis(hold));
    }
    assert!(
        !BUILD_PANIC.load(Ordering::SeqCst),
        "dev: the render thread panics while building its first screen ({RENDER_PANIC_ENV})"
    );
}

/// Counts a frame drawn, and panics at the one [`RENDER_PANIC_ENV`] names.
pub fn frame_fault() {
    let at = FRAME_PANIC.load(Ordering::Relaxed);
    if at > 0 {
        let n = FRAMES_DRAWN.fetch_add(1, Ordering::Relaxed) + 1;
        assert!(
            n != at,
            "dev: the render thread panics at its frame {n} ({RENDER_PANIC_ENV})"
        );
    }
}

/// An event's time as an outside recorder can compare it: the performance
/// counter's raw value and the system tick count in ms, the clock a
/// WinEvent's own time (`dwmsEventTime`) is on. Allocates nothing.
pub fn event_stamp() -> (i64, u64) {
    let mut qpc = 0;
    // SAFETY: writes the counter into a local.
    let _ = unsafe { windows::Win32::System::Performance::QueryPerformanceCounter(&raw mut qpc) };
    // SAFETY: no arguments; reads the tick count.
    let tick = unsafe { windows::Win32::System::SystemInformation::GetTickCount64() };
    (qpc, tick)
}

/// The startup cause probe's gate: a file path; each window renderer's
/// first configure waits until the file exists (at most two minutes),
/// then records the window's state ([`configure_probe`]).
pub const CONFIGURE_GATE_ENV: &str = "TAPESTRY_DEV_CONFIGURE_GATE";
/// Shows the window (`SW_SHOW`, as its show at a frame does) before each
/// window renderer's first configure: the state the startup was in when
/// the window was shown before its first frame (any value).
pub const SHOW_EARLY_ENV: &str = "TAPESTRY_DEV_SHOW_EARLY";

/// Sets the startup cause probe on the window `hwnd` when
/// [`CONFIGURE_GATE_ENV`] or [`SHOW_EARLY_ENV`] asks for it: before each
/// window renderer's first configure, the window is shown if asked, the
/// gate waited for, and the window's state printed and logged as one
/// `dev: configure probe:` line (visibility, minimized, foreground,
/// client size, styles).
pub fn configure_probe(hwnd: std::num::NonZeroIsize) {
    let gate = std::env::var_os(CONFIGURE_GATE_ENV).map(std::path::PathBuf::from);
    let early = std::env::var_os(SHOW_EARLY_ENV).is_some();
    if gate.is_none() && !early {
        return;
    }
    let raw = hwnd.get();
    render::on_first_configure(Box::new(move || {
        use windows::Win32::Foundation::{HWND, RECT};
        use windows::Win32::UI::WindowsAndMessaging::{
            GetClientRect, GetForegroundWindow, GetWindowInfo, IsIconic, IsWindowVisible, SW_SHOW,
            ShowWindow, WINDOWINFO,
        };
        let h = HWND(raw as *mut std::ffi::c_void);
        if early {
            // SAFETY: the window outlives every renderer made on it.
            let _ = unsafe { ShowWindow(h, SW_SHOW) };
        }
        if let Some(path) = &gate {
            println!("dev: configure held until {} exists", path.display());
            let until = Instant::now() + Duration::from_secs(120);
            while !path.exists() && Instant::now() < until {
                std::thread::sleep(Duration::from_millis(10));
            }
        }
        let mut client = RECT::default();
        let mut info = WINDOWINFO {
            cbSize: u32::try_from(size_of::<WINDOWINFO>()).unwrap_or(u32::MAX),
            ..WINDOWINFO::default()
        };
        // SAFETY: plain queries of an open window; the out values outlive
        // the calls.
        let (visible, iconic, foreground) = unsafe {
            let _ = GetClientRect(h, &raw mut client);
            let _ = GetWindowInfo(h, &raw mut info);
            (
                IsWindowVisible(h).as_bool(),
                IsIconic(h).as_bool(),
                GetForegroundWindow() == h,
            )
        };
        let line = format!(
            "dev: configure probe: visible {visible} minimized {iconic} foreground {foreground} client {}x{} style {:#x} exstyle {:#x}",
            client.right - client.left,
            client.bottom - client.top,
            info.dwStyle.0,
            info.dwExStyle.0
        );
        crate::render_report::report(format_args!("{line}"));
    }));
}

/// Reads [`RESULT_FAULTS_ENV`]'s `pinned<N>` and `lostpinned<N>` before
/// any frame, so a frame reads only atomics.
pub fn read_result_faults() {
    let list = std::env::var(RESULT_FAULTS_ENV).unwrap_or_default();
    let count = |prefix: &str| {
        list.split(',')
            .find_map(|f| f.trim().strip_prefix(prefix)?.parse().ok())
            .unwrap_or(0)
    };
    PINNED_FAULT.store(count("pinned"), Ordering::SeqCst);
    LOST_PINNED_FAULT.store(count("lostpinned"), Ordering::SeqCst);
    LOST_RESULT_FAULT.store(count("lostresult"), Ordering::SeqCst);
}

/// The result or end frame drawn lost as a device loss, counted from 1
/// over the run's result and end frames: `lostresult<N>` in
/// [`RESULT_FAULTS_ENV`]; 0 none. The screen is built again as after any
/// loss.
static LOST_RESULT_FAULT: AtomicU64 = AtomicU64::new(0);
static LOST_RESULT_SEEN: AtomicU64 = AtomicU64::new(0);

/// Loses the `n`th result or end frame drawn from now on as a device
/// loss; 0 none (tests).
#[cfg(test)]
pub fn lose_result_frame_at(n: u64) {
    LOST_RESULT_SEEN.store(0, Ordering::SeqCst);
    LOST_RESULT_FAULT.store(n, Ordering::SeqCst);
}

/// Whether this result or end frame, drawn, is lost as a device loss.
pub fn lose_result_frame() -> bool {
    let n = LOST_RESULT_FAULT.load(Ordering::SeqCst);
    n != 0 && LOST_RESULT_SEEN.fetch_add(1, Ordering::SeqCst) + 1 == n
}

/// Whether this result frame, built under the barrier, is lost as a
/// device loss; the result's next restore is refused then.
pub fn lose_pinned_frame() -> bool {
    let n = LOST_PINNED_FAULT.load(Ordering::SeqCst);
    let lost = n != 0 && LOST_PINNED_SEEN.fetch_add(1, Ordering::SeqCst) + 1 == n;
    if lost {
        RESTORE_REFUSED.store(true, Ordering::SeqCst);
    }
    lost
}

/// Whether this restore of the result's installation is refused (once,
/// after [`lose_pinned_frame`]).
pub fn refuse_result_restore() -> bool {
    RESTORE_REFUSED.swap(false, Ordering::SeqCst)
}

/// Whether this result frame, built under the barrier, is refused.
pub fn refuse_pinned_frame() -> bool {
    let n = PINNED_FAULT.load(Ordering::SeqCst);
    n != 0 && PINNED_SEEN.fetch_add(1, Ordering::SeqCst) + 1 == n
}

/// Holds the result skin's settles (the layout job's cancellation) while
/// set (tests); [`RESULT_SETTLE_WAITING`] says one holds.
#[cfg(test)]
static RESULT_SETTLE_HELD: AtomicBool = AtomicBool::new(false);
#[cfg(test)]
static RESULT_SETTLE_WAITING: AtomicBool = AtomicBool::new(false);

/// Holds the result skin's settles from now on (`true`), or lets the one
/// holding go (`false`) (tests).
#[cfg(test)]
pub fn hold_result_settles(on: bool) {
    RESULT_SETTLE_HELD.store(on, Ordering::SeqCst);
}

/// Whether a settle holds now (tests).
#[cfg(test)]
pub fn result_settle_holding() -> bool {
    RESULT_SETTLE_WAITING.load(Ordering::SeqCst)
}

/// Holds a settle of the result skin while [`hold_result_settles`] says so.
#[cfg(test)]
pub fn hold_result_settle() {
    if !RESULT_SETTLE_HELD.load(Ordering::SeqCst) {
        return;
    }
    RESULT_SETTLE_WAITING.store(true, Ordering::SeqCst);
    while RESULT_SETTLE_HELD.load(Ordering::SeqCst) {
        std::thread::sleep(Duration::from_millis(1));
    }
    RESULT_SETTLE_WAITING.store(false, Ordering::SeqCst);
}

/// The next view's text preparation is refused (tests).
#[cfg(test)]
static REFUSE_NEXT_TEXT: AtomicBool = AtomicBool::new(false);

/// Refuses the next view's text preparation (tests).
#[cfg(test)]
pub fn refuse_next_result_text() {
    REFUSE_NEXT_TEXT.store(true, Ordering::SeqCst);
}

/// Whether this view's text preparation is refused.
pub fn refuse_result_text() -> bool {
    #[cfg(test)]
    if REFUSE_NEXT_TEXT.swap(false, Ordering::SeqCst) {
        return true;
    }
    result_fault("text", RESULT_TEXTS_SEEN.fetch_add(1, Ordering::SeqCst) + 1)
}

/// Whether this view staging of the result kind is refused.
pub fn refuse_result_staging() -> bool {
    result_fault(
        "stage",
        RESULT_STAGES_SEEN.fetch_add(1, Ordering::SeqCst) + 1,
    )
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc::{Receiver, Sender, channel};
    use std::sync::{Mutex, PoisonError, TryLockError};
    use std::time::Duration;

    use super::{adler32, crc32, png, read_bounded, read_limited};

    /// The pause [`super::stage_of`] takes once, after its load check
    /// passed, when a test set it: it says so, then waits to go on.
    static PAUSE: Mutex<Option<(Sender<()>, Receiver<()>)>> = Mutex::new(None);

    pub(super) fn checked() {
        let pause = PAUSE.lock().unwrap_or_else(PoisonError::into_inner).take();
        if let Some((checked, go)) = pause {
            let _ = checked.send(());
            let _ = go.recv_timeout(Duration::from_secs(10));
        }
    }

    /// A choice begun while a stage of the load before is being stamped
    /// takes none of it: paused between its load check and its stamp, the
    /// stamp still holds the stages, so the choice begins after it.
    #[test]
    fn a_choice_begun_during_a_stamp_takes_none_of_it() {
        use super::{QpcClock, TimeSource as _, current_load, stage_of, stages_begin};
        let clock = QpcClock::start();
        stages_begin(clock, clock.now());
        let before = current_load();
        let (checked_tx, checked_rx) = channel();
        let (go_tx, go_rx) = channel();
        *PAUSE.lock().unwrap() = Some((checked_tx, go_rx));
        let stamping = std::thread::spawn(move || stage_of("media_launch_end", before));
        checked_rx
            .recv_timeout(Duration::from_secs(10))
            .expect("the load check");
        // Let go after the check, the stages are free: the choice begins
        // between the check and the stamp.
        let held = matches!(super::LOAD_STAGES.try_lock(), Err(TryLockError::WouldBlock));
        if !held {
            stages_begin(clock, clock.now());
        }
        go_tx.send(()).unwrap();
        stamping.join().unwrap();
        if held {
            stages_begin(clock, clock.now());
        }
        stage_of("ready", current_load());
        let names: Vec<&str> = super::take_load_stages()
            .unwrap()
            .iter()
            .map(|s| s.0)
            .collect();
        assert_eq!(names, ["ready"]);
    }

    /// A stage stamped for a load a later choice has left behind is not
    /// kept: a launch handed off for one choice and ended after the next
    /// stamps nothing into the next's stages, whose own stamps are kept.
    #[test]
    fn a_stage_of_an_abandoned_load_is_dropped() {
        use super::{QpcClock, TimeSource as _, current_load, stage_of, stages_begin};
        let clock = QpcClock::start();
        stages_begin(clock, clock.now());
        let abandoned = current_load();
        stage_of("media_launch_start", abandoned);
        stages_begin(clock, clock.now());
        let load = current_load();
        assert_ne!(load, abandoned);
        stage_of("media_launch_end", abandoned);
        stage_of("video_probes_start", load);
        stage_of("ready", load);
        let names: Vec<&str> = super::take_load_stages()
            .unwrap()
            .iter()
            .map(|s| s.0)
            .collect();
        assert_eq!(names, ["video_probes_start", "ready"]);
    }

    /// A frame's spans count each part once: the preparation before the
    /// wait and the window up to the build less the runtime, the runtime,
    /// and the build with the submission; the wait, before the frame's
    /// start, in none. A runtime longer than its window is clamped to it.
    #[test]
    fn a_frames_spans_count_each_part_once() {
        use super::{FrameMarks, Spans};
        use std::time::{Duration, Instant};
        let ms = |n: u64| Duration::from_millis(n);
        let began = Instant::now();
        let marks = FrameMarks {
            before_wait: ms(2),
            began,
            built: began + ms(10),
        };
        let s = Spans::of(marks, ms(3), ms(5));
        let ns = |n: u64| n * 1_000_000;
        assert_eq!(
            s,
            Spans {
                preparation: ns(2 + 7),
                runtime: ns(3),
                build_submit: ns(5),
                whole: ns(17),
            }
        );
        let s = Spans::of(marks, ms(12), ms(5));
        assert_eq!((s.preparation, s.runtime, s.whole), (ns(2), ns(10), ns(17)));
        // The parts add up to the whole, whatever they are.
        for (w, r, b) in [(0, 0, 0), (4, 1, 9), (1, 1, 1)] {
            let m = FrameMarks {
                before_wait: ms(w),
                began,
                built: began + ms(w + r),
            };
            let s = Spans::of(m, ms(r), ms(b));
            assert_eq!(s.preparation + s.runtime + s.build_submit, s.whole);
        }
    }

    /// A switch is a presented view other than the frame before's; the
    /// lifetime's first view is none.
    #[test]
    fn a_switch_is_a_change_of_the_presented_view() {
        let mut last = None;
        let seen: Vec<bool> = [Some(1), Some(1), Some(2), Some(2), None, Some(3)]
            .into_iter()
            .map(|v| super::view_switched(&mut last, v))
            .collect();
        assert_eq!(seen, [false, false, true, false, true, false]);
    }

    /// A lifetime's frames stay together across ordinary updates and are
    /// reported only when it ends: a frame of another lifetime is not
    /// kept while they are held, and after the report it starts its own.
    /// The span runs from the lifetime's first present to its last.
    #[cfg(feature = "dev-tools")]
    #[test]
    fn a_lifetimes_frames_stay_together_until_it_ends() {
        use super::{Presented, ScreenFrames, Spans};
        let mut frames = ScreenFrames::with_capacity(16);
        let at = |t| Presented {
            at: Some(t),
            ..Presented::default()
        };
        let s = crate::screens::VisitSample::default();
        for t in [100, 200, 300] {
            assert!(frames.frame(5, Spans::default(), s, false, at(t)));
        }
        // Not presented: kept, its present not the span's end.
        assert!(frames.frame(5, Spans::default(), s, false, Presented::default()));
        assert_eq!((frames.lifetime(), frames.frames().len()), (Some(5), 4));
        assert!(!frames.frame(6, Spans::default(), s, false, at(400)));
        assert_eq!(frames.frames().len(), 4);
        // Other tests that measure hold the lock too.
        let _serial = crate::imports::tests::serial();
        super::measure_screens();
        frames.report("select", 10_000_000);
        // Other tests' render threads may report while it measures: this
        // lifetime's record is the one with its presents.
        let kept = super::measured_screens();
        assert!(
            kept.screens
                .iter()
                .any(|c| c.screen == "select" && c.lifetime == 5 && c.presents == (100, 300)),
            "{:?}",
            kept.screens
        );
        assert_eq!(frames.lifetime(), None);
        assert!(frames.frame(6, Spans::default(), s, false, at(400)));
    }

    /// Recording a select or result frame, and a present in the run's
    /// log, allocates nothing: the first write, the steady ones, those past
    /// the storage, and those after a lifetime's report, which keeps the
    /// storage. A growing vector made inside the count is counted (the
    /// control). Unoptimized builds count the standard library's own
    /// allocations: CI runs it in release.
    #[cfg(feature = "dev-tools")]
    #[test]
    fn screen_frames_record_alloc() {
        use super::{PresentLog, Presented, ScreenFrames, Spans};
        use crate::alloc_count::this_thread;
        let mut frames = ScreenFrames::with_capacity(4);
        let mut log = PresentLog::with_capacity(4);
        let sample = crate::screens::VisitSample {
            ran: true,
            generation: 7,
            ..Default::default()
        };
        let p = Presented {
            at: Some(1_000),
            ..Presented::default()
        };
        let before = this_thread();
        frames.frame(1, Spans::default(), sample, false, p);
        log.present(1_000);
        let first = this_thread() - before;
        let before = this_thread();
        for k in 0..8 {
            frames.frame(1, Spans::default(), sample, true, p);
            log.present(2_000 + k);
        }
        let steady_and_past = this_thread() - before;
        assert_eq!(frames.frames().len(), 4);
        assert_eq!(log.times().len(), 4);
        frames.report("select", 10_000_000);
        let before = this_thread();
        frames.frame(2, Spans::default(), sample, false, p);
        let after_report = this_thread() - before;
        let before = this_thread();
        let mut grown: Vec<u64> = Vec::new();
        for i in 0..64 {
            grown.push(std::hint::black_box(i));
        }
        let control = this_thread() - before;
        assert_eq!((first, steady_and_past, after_report), (0, 0, 0));
        assert!(control > 0, "the counter counts this thread");
        assert_eq!(frames.frames().len(), 1);
    }

    /// A 1 MB source that counts the bytes taken from it.
    struct Counted<'a>(&'a std::cell::Cell<u64>);

    impl std::io::Read for Counted<'_> {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            let left = 1_000_000 - self.0.get();
            let n = buf.len().min(usize::try_from(left).unwrap());
            buf[..n].fill(7);
            self.0.set(self.0.get() + n as u64);
            Ok(n)
        }
    }

    #[test]
    fn a_log_over_the_limit_is_refused_after_reading_one_byte_more() {
        let taken = std::cell::Cell::new(0);
        let e = format!("{:#}", read_limited(Counted(&taken), 10).unwrap_err());
        assert!(e.contains("larger than 10 bytes"), "{e}");
        assert_eq!(taken.get(), 11);
        assert_eq!(read_limited(&[7_u8; 11][..], 11).unwrap().len(), 11);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("big.tprl");
        std::fs::write(&path, [7_u8; 11]).unwrap();
        let e = format!("{:#}", read_bounded(&path, 10).unwrap_err());
        assert!(e.contains("big.tprl: larger than 10 bytes"), "{e}");
    }

    #[test]
    fn checksums_match_their_reference_values() {
        // The published check values: CRC-32 of "123456789" is CBF43926,
        // Adler-32 of "Wikipedia" is 11E60398.
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
        assert_eq!(adler32(b"Wikipedia"), 0x11E6_0398);
    }

    #[test]
    fn png_splits_rows_into_stored_blocks() {
        // 20 000 px × 1 row: 80 001 raw bytes, more than one stored block.
        let out = png(20_000, 1, &vec![7_u8; 80_000]);
        assert_eq!(&out[..8], b"\x89PNG\r\n\x1a\n");
        // IDAT follows the signature and the 25-byte IHDR chunk.
        let idat = &out[33..];
        let len = u32::from_be_bytes(idat[..4].try_into().unwrap()) as usize;
        assert_eq!(&idat[4..8], b"IDAT");
        let z = &idat[8..8 + len];
        // The zlib header, a non-final block of 65 535 bytes, a final one
        // of 80 001 − 65 535 = 14 466, then the Adler-32.
        assert_eq!(&z[..7], [0x78, 0x01, 0x00, 0xFF, 0xFF, 0x00, 0x00]);
        let second = 2 + 5 + 65_535;
        assert_eq!(z[second], 1);
        assert_eq!(z[second + 1..second + 3], 14_466_u16.to_le_bytes());
        assert_eq!(z.len(), second + 5 + 14_466 + 4);
    }
}
