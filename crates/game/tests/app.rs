//! The scene flow (`game::app`) on a headless rig: a virtual clock, a
//! keyboard whose presses hit each chart's notes, audio and screen doubles,
//! and the player's actions scripted at times after one another. An action
//! the current scene does not take is dropped shortly after it is due, as a
//! press on a screen that ignores it, unless the test keeps it queued.
//!
//! Allocations are counted from each play's handoff to its close on the
//! property's thread alone (see `counting`), on a per-thread count no
//! other test can move: a play reserves everything at its
//! READY state's start, so none happen there.

mod common;
mod counting;

#[global_allocator]
static GLOBAL: counting::Counting = counting::Counting;

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use bms_model::{Chart, ChartBuilder, SoundId, Speed, TimeSource, TimeUs, VirtualClock};
use common::{MS, lane};
use eval::{ControlId, JudgeEventKind};
use game::coord::{
    Caps, Class, Coordinator, FOREGROUND_PERMITS, Failure, JobKind, JobPanic, LoadFailure, Spawner,
};
use game::{
    AbortCause, App, AppRig, AudioQueue, AudioWaitError, ChartIngest, Closing, Command, DataRoot,
    Decision, DecisionLifetime, DecisionShown, DecisionTakeover, DeviceSettings, IngestError,
    Ingested, InputWaitError, LiveError, LoadRefusal, Loaded, Loading, LoadingRig, LogicError,
    MenuCommand, Opening, Parts, Pick, PlayEnd, PlayReport, PracticeInput, PracticeScreen,
    PresetStep, Refused, RenderSide, Rig, SessionConfig, SessionError, SessionEvent,
    SessionEventSink, Settings, StepOutcome,
};
use input::{
    Action, DeviceId, DeviceKind, InputAdapter, Packet, ScriptItem, ScriptedInput, SourceReader,
    SourceSet,
};
use proptest::prelude::*;
use replay::{BuildProvenance, ReceiveMethod};

/// Where the rig's clock starts.
const CLOCK_START: i64 = 5_000_000;
/// Lane 1's key in the default key config (Z), and lane 3's (X).
const Z: ControlId = ControlId(0x2c);
const X: ControlId = ControlId(0x2d);
/// An action not taken this long after it is due is dropped.
const DROP_AFTER: i64 = 50 * MS;
/// Waits after the seal before the audio tail ends.
const TAIL_WAITS: usize = 30;

/// Chart A: lane 1 at 1.0 s and 1.5 s.
fn chart_a() -> Chart {
    ChartBuilder::new(150_000)
        .tap(lane(1), TimeUs(1_000 * MS))
        .tap(lane(1), TimeUs(1_500 * MS))
        .build()
        .unwrap()
}

/// Chart B: lane 1 at 1.2 s, lane 3 at 1.4 s.
fn chart_b() -> Chart {
    ChartBuilder::new(150_000)
        .tap(lane(1), TimeUs(1_200 * MS))
        .tap(lane(3), TimeUs(1_400 * MS))
        .build()
        .unwrap()
}

/// One note 70 minutes in: its recording window is over the reservation.
fn long() -> Chart {
    ChartBuilder::new(150_000)
        .tap(lane(1), TimeUs(4_200_000 * MS))
        .build()
        .unwrap()
}

/// BGM only: nothing to judge.
fn silent() -> Chart {
    ChartBuilder::new(150_000)
        .sound("bgm.wav")
        .bgm(TimeUs(500 * MS), SoundId(0))
        .build()
        .unwrap()
}

/// The practice chart: 120 BPM, measure 0 empty, four taps on lane 1 in
/// each of measures 1 and 2 (2.0 s to 5.5 s at 1×).
const PRACTICE: &str = "#BPM 120\n#00111:01010101\n#00211:01010101\n";

/// The presses that hit the loaded `chart`'s taps on lanes 1 and 3, on its
/// play timeline.
fn presses(chart: &Chart) -> Vec<(i64, ControlId)> {
    let mut hits: Vec<(i64, ControlId)> = [(1, Z), (3, X)]
        .into_iter()
        .flat_map(|(l, c)| chart.lanes[l].iter().map(move |n| (n.time.0, c)))
        .collect();
    hits.sort_unstable();
    hits
}

/// Reads a chart by the file's contents.
struct Charts;

impl ChartIngest for Charts {
    fn max_bytes(&self) -> usize {
        1 << 10
    }

    fn accepts(&self, path: &Path) -> bool {
        path.extension().is_some_and(|e| e == "chart")
    }

    fn ingest(
        &self,
        bytes: &[u8],
        dir: &Path,
        seed: u64,
        speed: bms_model::Speed,
    ) -> Result<Ingested, IngestError> {
        let chart = match bytes {
            // BMS text, through the loader at the session's speed.
            text if text.starts_with(b"#BPM") => {
                return game::BmsIngest.ingest(text, dir, seed, speed);
            }
            // A 40-minute BMS chart, through the loader at the session's
            // speed.
            b"slow" => {
                let text = b"#BPM 60\n#WAV01 a.wav\n#60011:01\n";
                return game::BmsIngest.ingest(text, dir, seed, speed);
            }
            b"a" => chart_a(),
            // 150 BPM, 300 from 50 ms.
            b"tempo" => ChartBuilder::new(150_000)
                .bpm(TimeUs(50 * MS), 300_000)
                .tap(lane(1), TimeUs(1_000 * MS))
                .build()
                .unwrap(),
            b"b" => chart_b(),
            b"silent" => silent(),
            b"long" => long(),
            other => panic!("no chart {other:?}"),
        };
        Ok(Ingested {
            labels: game::ChartLabels::default(),
            profile: bms_model::ChartProfile::of(&chart, &[]),
            chart,
            warnings: Vec::new(),
            seeded: false,
        })
    }
}

/// How long a test waits for another thread before it fails instead of
/// hanging: `TAPESTRY_TEST_WATCHDOG` seconds (shorter for mutation runs).
fn watchdog() -> Duration {
    let secs = std::env::var("TAPESTRY_TEST_WATCHDOG").ok();
    Duration::from_secs(secs.and_then(|s| s.parse().ok()).unwrap_or(600))
}

/// The panic the probed ingest injects.
const INGEST_PANIC: &str = "injected ingest panic";

/// What the probed ingest does, and what it saw: [`Charts`] behind a
/// counter, with a gate and a panic at chosen calls (counted from 0).
struct Probe {
    /// The run's coordinator, whose foreground permits each call notes.
    coord: Coordinator,
    /// Each call: its thread's name and the foreground permits held then.
    calls: Mutex<Vec<(Option<String>, usize)>>,
    /// The call that says it started, then waits for the gate.
    gate: Mutex<Option<Gate>>,
    /// The call that panics (after its gate, if gated).
    panic_at: Option<usize>,
    /// The calls that returned.
    ended: AtomicUsize,
    /// A gate was armed: the read's looks move the clock only while its
    /// call is held at the gate ([`Probe::held`]).
    gated: AtomicBool,
    /// The gated call is held at its gate: it said it started and the gate
    /// is not open yet.
    holding: AtomicBool,
}

/// A call of the probed ingest held until the test opens it.
struct Gate {
    at: usize,
    started: mpsc::Sender<()>,
    open: mpsc::Receiver<()>,
}

impl Probe {
    fn new(coord: Coordinator) -> Self {
        Self {
            coord,
            calls: Mutex::new(Vec::new()),
            gate: Mutex::new(None),
            panic_at: None,
            ended: AtomicUsize::new(0),
            gated: AtomicBool::new(false),
            holding: AtomicBool::new(false),
        }
    }

    /// Call `at` says it started on `started`, then waits for `open`.
    fn gated(self, at: usize, started: mpsc::Sender<()>, open: mpsc::Receiver<()>) -> Self {
        *self.gate.lock().unwrap() = Some(Gate { at, started, open });
        self.gated.store(true, Ordering::SeqCst);
        self
    }

    /// Whether the gated call is held at its gate now.
    fn held(&self) -> bool {
        self.holding.load(Ordering::SeqCst)
    }

    fn calls(&self) -> Vec<(Option<String>, usize)> {
        self.calls.lock().unwrap().clone()
    }

    fn ended(&self) -> usize {
        self.ended.load(Ordering::SeqCst)
    }
}

/// [`Charts`] through a [`Probe`].
struct Probed(Arc<Probe>);

impl ChartIngest for Probed {
    fn max_bytes(&self) -> usize {
        Charts.max_bytes()
    }

    fn accepts(&self, path: &Path) -> bool {
        Charts.accepts(path)
    }

    fn ingest(
        &self,
        bytes: &[u8],
        dir: &Path,
        seed: u64,
        speed: bms_model::Speed,
    ) -> Result<Ingested, IngestError> {
        let p = &*self.0;
        let call = {
            let mut calls = p.calls.lock().unwrap();
            let name = std::thread::current().name().map(str::to_owned);
            calls.push((name, p.coord.held(Class::Foreground)));
            calls.len() - 1
        };
        let gate = p.gate.lock().unwrap().take_if(|g| g.at == call);
        if let Some(g) = gate {
            p.holding.store(true, Ordering::SeqCst);
            let _ = g.started.send(());
            g.open.recv_timeout(watchdog()).expect("the gate opens");
            p.holding.store(false, Ordering::SeqCst);
        }
        if p.panic_at == Some(call) {
            panic!("{INGEST_PANIC}");
        }
        let read = Charts.ingest(bytes, dir, seed, speed);
        p.ended.fetch_add(1, Ordering::SeqCst);
        read
    }
}

/// Every session event, in order.
#[derive(Clone, Default)]
struct Events(Rc<RefCell<Vec<SessionEvent>>>);

impl SessionEventSink for Events {
    fn on_event(&mut self, ev: &SessionEvent) {
        self.0.borrow_mut().push(*ev);
    }
}

impl Events {
    fn all(&self) -> Vec<SessionEvent> {
        self.0.borrow().clone()
    }

    fn count(&self, f: impl Fn(&SessionEvent) -> bool) -> usize {
        self.0.borrow().iter().filter(|e| f(e)).count()
    }
}

/// How the third chart is refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Refusal {
    /// Its file does not exist.
    Missing,
    /// Its bank does not load.
    Bank,
    /// It has no judgeable notes, refused at the opening.
    Silent,
    /// Its recording window is over the reservation, refused at the
    /// opening.
    TooLong,
    /// The preset file is not a preset; the refusal shown fixes it.
    Preset,
    /// It is 40 minutes long and the session plays at 50 %: its real
    /// times pass ±2^32 µs, refused by the loader.
    TooLongAtSpeed,
}

/// What the player does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Act {
    Choose(usize),
    /// P on chart `.0`: its practice screen.
    Practice(usize),
    Replay(usize),
    /// An input on the practice screen.
    Page(PracticeInput),
    Retry,
    Quit,
    Back,
    Next,
    Prev,
    /// F11 or F12 on the select screen.
    Preset(PresetStep),
    Close,
}

/// The rig's view of the flow, in order.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Seen {
    Select,
    Refused(usize),
    Load(usize),
    Shown(u32),
    /// The practice screen entered, with its notice.
    Practice(Option<String>),
}

/// The turntable clock's signals from the flow (docs/stage3.md, offset 1),
/// each with the number of [`Seen`] entries before it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Tt {
    Began(usize),
    Paused(usize),
    Resumed(usize),
}

/// What happens during a slow load.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum InLoad {
    /// The quit key.
    Quit,
    /// The window closes.
    Close,
    /// The window loses focus.
    FocusLoss,
    /// The input thread ends.
    InputFails,
    /// The audio thread goes.
    AudioFails,
    /// The audio output fails ([`Rig::audio_failure`]).
    OutputFails,
    /// A frame fails: the screen must be built again.
    ScreenFails,
}

/// A load's job stopped from the flow's ask ([`AppRig::load_cancelled`]).
struct JobStop {
    /// Said by the job once it runs; with none, the first ask stops it.
    started: Option<mpsc::Receiver<()>>,
    /// The quit key or a close ([`InLoad::Quit`], [`InLoad::Close`]).
    what: InLoad,
    /// Told at the stop.
    asked: Option<mpsc::Sender<()>>,
}

#[derive(Debug, thiserror::Error)]
#[error("the bank cannot be built")]
struct BankLost;

#[derive(Debug, thiserror::Error)]
#[error("the surface cannot be made again")]
struct SurfaceLost;

struct Headless {
    clock: VirtualClock,
    sources: SourceSet,
    /// The adjustments' driver, when a test installs one
    /// ([`Headless::adjust`]), and the hi-speed each load ended with.
    adjust: Option<game::AdjustDriver>,
    solved: Vec<Option<game::Ratio>>,
    script: ScriptedInput,
    paths: Vec<PathBuf>,
    preset: PathBuf,
    refusal: Refusal,
    /// The actions, each `(ms after the previous one was taken, act)`.
    acts: Vec<(i64, Act)>,
    next: usize,
    due: i64,
    quitting: bool,
    chosen: Option<usize>,
    playback: Option<Arc<game::Playback>>,
    /// Charts whose plays the hook leaves unsaved, and each chart the hook
    /// was asked about, in order (dev-tools).
    #[cfg(feature = "dev-tools")]
    unsaved: Vec<usize>,
    #[cfg(feature = "dev-tools")]
    configured: Vec<usize>,
    /// Charts the hook sets to autoplay (dev-tools).
    #[cfg(feature = "dev-tools")]
    autoplay: Vec<usize>,
    sounds: Option<AudioQueue>,
    sealed: bool,
    waits_since_seal: usize,
    /// Waits after the seal before the audio tail ends.
    tail_waits: usize,
    /// Waits a result's preparation stays pending
    /// ([`Rig::poll_result`]), one per poll; a withdrawal ends them.
    prep_pending: usize,
    /// The flow's withdrawals of a preparation ([`Rig::withdraw_result`]).
    withdrawals: Vec<Option<MenuCommand>>,
    /// The plays prepared so far at each turntable resumption.
    resumed_after: Vec<usize>,
    /// The play's sounds stopped, counted.
    cancels: usize,
    /// READY states opened ([`Rig::ready_began`]) and plays admitted to
    /// Closing ([`Rig::closing_began`]).
    readies: u32,
    closings: u32,
    /// Recording opened and the play not yet handed over.
    opened: bool,
    in_selection: bool,
    // Failures the test injects.
    screen_fails_at: i64,
    prepare_fails_from: usize,
    prepares: usize,
    input_fails_at: i64,
    audio_gone: bool,
    /// The audio output has failed.
    output_failed: bool,
    /// The audio output fails from this clock time on.
    output_fails_at: i64,
    /// What fails right after the attempt was prepared.
    fails_after_attempt: Option<AfterAttempt>,
    /// The preparation stops at that failure, as the player's does.
    cancel_at_failure: bool,
    /// The screen does not confirm the end of the loading state.
    loading_end_fails: bool,
    /// Each loading state the flow ended, by the chart showing it.
    loading_ended: Vec<Option<usize>>,
    /// Each attempt committed, by the chart whose loading state was
    /// showing then: `None` with no loading state.
    committed: Vec<Option<usize>>,
    /// The attempt's handshakes, in order: `attempt`, `restore`,
    /// `commit`, `discard`, `end loading` and `open`.
    order: Vec<&'static str>,
    /// Recordings opened.
    opens: usize,
    close_in_load: bool,
    /// How long each load takes on the clock, in 1 ms waits: the quit key
    /// or a close during it cancels it, as the measurement's check does.
    load_ms: i64,
    /// What happens this many ms into each slow load.
    in_load: Option<(i64, InLoad)>,
    /// A quit key press the rig took during a load, for the flow to take.
    quit_pressed: bool,
    /// The chart whose loading state shows.
    loading: Option<usize>,
    /// Edits made as the play numbered by their key (counted from 0 over
    /// the run's screen preparations) prepares its screen, before its
    /// preset's refresh.
    round_edits: Vec<(usize, Box<dyn FnOnce()>)>,
    /// Edits made as the practice page is entered for the time numbered
    /// by their key (counted from 0).
    page_edits: Vec<(usize, Box<dyn FnOnce()>)>,
    /// Each entry into the loading state: the chart and the clock time.
    loading_pages: Vec<(usize, i64)>,
    /// The loading state's first frame is presented as it is entered and
    /// the play skin declares [`LOADEND`], so that minimum counts from
    /// there; otherwise no minimum.
    loading_minimum: bool,
    /// When each play opened.
    opened_at: Vec<i64>,
    /// Whether the loading state showed at each play's start, in order.
    started_loading: Vec<bool>,
    /// The loads, by count from 0, that are cancelled.
    cancel_loads: Vec<usize>,
    /// How many loads came before each screen preparation.
    prepared_for: Vec<usize>,
    // What the rig saw.
    seen: Vec<Seen>,
    /// The turntable clock's signals, in order.
    turntable: Vec<Tt>,
    /// The plays saved when each pause came.
    paused_before_save: Vec<usize>,
    entries: usize,
    /// The entries whose wait a run-ending signal ended, by entry number
    /// (1 the first): `entry_ended` answers true once for each.
    entry_ends: Vec<usize>,
    /// Calls of `choose`.
    chose: usize,
    /// The idle waits made so far at each pass of the practice page that
    /// polled its jobs.
    page_polls: Vec<usize>,
    /// The page's read is refused.
    refuse_page_read: bool,
    /// The page's `n`th poll (from 1) fails the run.
    page_fails_at: Option<usize>,
    /// The decision screen's presentation; none (every existing test)
    /// shows none.
    shown: Option<DecisionShown>,
    /// The lifetime of each choice, as the presentation hook was given it.
    lifetimes: Vec<DecisionLifetime>,
    /// A takeover this long (ms) after the next choice, of its lifetime
    /// moved by the offset (0: the active one).
    takeover_in: Option<(i64, u64)>,
    /// The takeover armed at a choice: when it is due and its lifetime.
    takeover_due: Option<(i64, DecisionLifetime)>,
    /// A takeover of the latest decision screen was taken: its deadline is
    /// the built-in presentation's.
    taken_over: bool,
    /// Each takeover taken: the clock and the origin of the look before it.
    takeovers_taken: Vec<(i64, Option<game::Origin>)>,
    /// The deadlines a takeover moved, as [`AppRig::decision_revised`]
    /// reported them (development builds).
    #[cfg(feature = "dev-tools")]
    revised: Vec<Option<TimeUs>>,
    /// Back pressed this long (ms) after the next choice, as its press is
    /// observed.
    escape_in: Option<i64>,
    /// The press armed at a choice: when it was observed.
    escape_due: Option<i64>,
    /// Each stamped press taken: the clock and the leave time it was
    /// judged against.
    escapes_taken: Vec<(i64, i64)>,
    /// Told when a stamped press is taken.
    escape_taken_seen: Option<mpsc::Sender<()>>,
    /// The clock's advance at each decision look, in ms.
    decision_step_ms: i64,
    /// How far (ms) each look of the chart's read moves the clock: the
    /// read's worker is real, so a test that times anything against the
    /// read sets it to 0 and moves time by its holds alone.
    read_step_ms: i64,
    /// With a gated read: the signal after which the read's looks stop
    /// moving the clock, the last one the test's opener waits for, so the
    /// clock stands still from it until the read ends, however long the
    /// opener and the worker take on the wall clock.
    freeze_on: Option<Freeze>,
    /// The freeze's signal was sent.
    read_frozen: bool,
    /// How long a play's load takes while it serves the decision screen,
    /// in ms (none: as without one).
    served_load_ms: Option<i64>,
    /// The chosen chart at each decision screen's entry.
    decisions: Vec<(usize, i64)>,
    /// Each rebuild of the decision screen, at its answer: the clock, the
    /// looks recorded when it began (the look that began it is the last of
    /// them), and the looks and idle waits recorded when it answered.
    recoveries: Vec<(i64, usize, usize, usize)>,
    /// How many polls a rebuild of the decision screen stays unanswered
    /// (none: it answers at its first poll, as a synchronous rebuild).
    recovery_polls: usize,
    /// How far (ms) each unanswered poll of a rebuild moves the clock.
    recovery_poll_ms: i64,
    /// The running rebuild's polls left, and its looks when it began.
    recovery: Option<(usize, usize)>,
    /// The page's read latches the page's step itself, past the deadline,
    /// as a wait inside the rig would.
    step_in_practice_read: bool,
    /// A play's chart load fails with the screen's failure (the device
    /// lost twice): the load errs, and the failure is the flow's to take.
    screen_lost_in_load: bool,
    /// The screen's failure a chart's load hid, until the flow takes it.
    screen_load_failure: Option<SurfaceLost>,
    /// The screen fails this long (ms) after the first decision screen
    /// begins.
    screen_fails_in_decision: Option<i64>,
    /// The input thread fails this long (ms) after the first decision
    /// screen begins.
    input_fails_in_decision: Option<i64>,
    /// The window closes inside the choice's own wait.
    close_in_entry: bool,
    /// The screen fails as the practice page's chart is read, its
    /// prerequisites waiting: the page's hold finds it.
    screen_fails_in_jobs: bool,
    /// The clock at each deadline step.
    deadline_steps: Vec<i64>,
    /// Each chart read for a decided play ([`AppRig::chart_read`]): the
    /// chart and how many [`Seen`] entries came before it.
    chart_reads: Vec<(usize, usize)>,
    scores_at_load: Vec<game::ScoreBasis>,
    /// The early preparation is refused this many ms after the chart's
    /// read ([`AppRig::early_refusal`]); none: never.
    early_refusal_ms: Option<i64>,
    /// When the early refusal is published, set at the read.
    early_refused_from: Option<i64>,
    /// The deadline's step answers refused ([`StepOutcome::Refused`]).
    refuse_at_step: bool,
    /// The deadline's step answered refused.
    step_refused: bool,
    /// The decision screen's epochs closed.
    closed_epochs: usize,
    /// When the armed reveal was withdrawn ([`AppRig::refuse_reveal`]).
    reveal_refused_at: Vec<i64>,
    /// How many deadline steps answer pending before one steps, and when
    /// each did ([`StepOutcome::Pending`]).
    pending_steps: usize,
    pending_at: Vec<i64>,
    /// Each decision look's origin and clock.
    decision_looks: Vec<(game::Origin, i64)>,
    /// Told at the first look of the wait for a late read.
    waiting_seen: Option<mpsc::Sender<()>>,
    /// Back pressed whenever the wait for a late read looks.
    escape_when_waiting: bool,
    /// Escapes taken.
    escapes: usize,
    /// Decision presses, each observed this long after the latest choice
    /// (µs) and taken at the first look at or after it.
    decision_keys: Vec<(i64, game::DecisionCommand)>,
    /// Each command the decision screen accepted, with its fade-out's
    /// start and the deadline then, at the clock.
    accepted: Vec<(game::DecisionCommand, Option<i64>, Option<i64>, i64)>,
    /// Told at the first decision look that finds the run ending (a close
    /// or a thread's failure).
    ending_seen: Option<mpsc::Sender<()>>,
    /// With a gated read: the gate the rig opens itself at the `.0`th look
    /// of the read made while its call is held, or at the first look that
    /// finds the run ending, so a cancelled read can settle.
    release_read_at: Option<(usize, mpsc::Sender<()>)>,
    /// The read's looks made while its call was held at the gate.
    held_read_looks: usize,
    /// The held looks and the clock when the rig opened the gate.
    read_released: Option<(usize, i64)>,
    /// A play's load finishes at its deadline, its bank refused: a reply
    /// in hand with the deadline due.
    refuse_load_at_deadline: bool,
    /// The clock at each refusal shown.
    refused_at: Vec<i64>,
    /// The clock at each entry into the practice page.
    page_entered_at: Vec<i64>,
    violations: Vec<String>,
    /// Every load with its plays' reports.
    loads: Vec<(usize, Vec<PlayReport>)>,
    refusals: Vec<String>,
    /// The reasons of the preparation refusals shown.
    refusal_reasons: Vec<String>,
    /// Openings refused before the play was handed over, by chart.
    refused_opens: Vec<usize>,
    starts: usize,
    chooses: usize,
    /// Actions stay queued until a scene takes them.
    keep_queued: bool,
    /// Allocations are counted from each handoff to its close.
    count_allocs: bool,
    /// The play handed over and not yet closed.
    play: Option<Play>,
    /// Whether each play handed over finalized a watermark, in order.
    finalized: Vec<bool>,
    /// Each idle wait: when it began and its deadline.
    idle_waits: Vec<(i64, i64)>,
    /// What the select screen's own wake answers.
    selection_wake: Option<i64>,
    /// Edits of the files run once the clock reaches their time.
    edits: Vec<(i64, Box<dyn FnOnce()>)>,
    /// The presses that hit the loaded chart's notes.
    hits: Vec<(i64, ControlId)>,
    /// Each load's speed, in order.
    speeds: Vec<Speed>,
    /// Each entry into the practice screen, with the model it was given.
    practice_entries: Vec<PracticeScreen>,
    /// The practice screen as last shown.
    practice_shown: Option<PracticeScreen>,
    /// Rounds whose restore is refused before the opening, from the next.
    restore_fails: usize,
    /// Rounds opened, by their restore point.
    restores: Vec<TimeUs>,
    /// Whether each load was a practice's Start, as `loads`.
    practiced: Vec<bool>,
    /// Each shelf state selection was shown, with its clock time: the
    /// revision and the chosen file's error, or why it cannot open.
    presets: Vec<(i64, PresetsSeen)>,
    /// The chosen preset's name each time an opened shelf was shown.
    chosen_names: Vec<String>,
    /// Preset steps taken on the select screen, not yet taken by the flow.
    steps: VecDeque<PresetStep>,
    /// Attempt preparations the screen refuses, from the next.
    refuse_attempts: usize,
    /// Every attempt the screen was asked to prepare.
    attempts: Vec<game::Attempt>,
    /// Practice Starts the play screen is not ready for, from the next.
    unready_starts: usize,
    /// Every practice Start's readiness asked, with the chart loads before
    /// it.
    start_asks: Vec<usize>,
    /// The next chart load's failure ([`Loading::Failed`]).
    fail_load: Option<LoadFailure>,
    /// Stops the next load's job that starts, until selection or the
    /// practice page is entered again.
    job_stop: Option<JobStop>,
    /// The stop was answered for the job waited for now.
    job_stopped: Cell<bool>,
    /// Asks after that answer, while the same job was waited for.
    asks_after_stop: Cell<usize>,
    /// The quit key pressed, or the window closed, by that stop.
    job_quit: Cell<bool>,
    job_close: Cell<bool>,
    /// The probed ingest, and the calls of it returned at each entry into
    /// selection.
    probe: Option<Arc<Probe>>,
    ended_at_selection: Vec<usize>,
    /// Foreground permits held elsewhere until the stopped job is left.
    leases: Arc<Mutex<Vec<game::coord::Lease>>>,
}

/// What selection was shown of the shelf.
type PresetsSeen = Result<(u64, Option<game::PresetFileError>), game::ShelfError>;

/// A play between its handoff and its close.
struct Play {
    finalized: bool,
    /// This thread's count at the handoff, when counting.
    allocs: Option<u64>,
}

impl Headless {
    /// Installs the adjustments' driver on the default bindings with
    /// `options`, its tap in the rig's source set.
    fn adjust(&mut self, options: game::PlayOptions) {
        let device = game::DeviceSettings::default();
        let plan = game::AdjustmentConfig::of(&device)
            .plan(&game::KeyConfigs::from(&device), None, None)
            .unwrap();
        let (driver, tap, _reader) = game::AdjustDriver::new(&plan, options, 0).unwrap();
        self.sources.set_adjustment(tap);
        self.adjust = Some(driver);
    }

    /// One drain of the driver, if any.
    fn pump(&mut self) {
        let now = self.clock.now();
        if let Some(driver) = &mut self.adjust {
            driver.pump(&mut Pump(&mut self.sources, now));
        }
    }

    fn new(dir: &Path, refusal: Refusal, acts: Vec<(i64, Act)>) -> Self {
        let paths: Vec<_> = ["a", "b", "refused", "practice"]
            .iter()
            .map(|n| dir.join(format!("{n}.chart")))
            .collect();
        std::fs::write(&paths[0], b"a").unwrap();
        std::fs::write(&paths[1], b"b").unwrap();
        std::fs::write(&paths[3], PRACTICE).unwrap();
        match refusal {
            Refusal::Missing => {}
            Refusal::Bank | Refusal::Preset => std::fs::write(&paths[2], b"a").unwrap(),
            Refusal::Silent => std::fs::write(&paths[2], b"silent").unwrap(),
            Refusal::TooLong => std::fs::write(&paths[2], b"long").unwrap(),
            Refusal::TooLongAtSpeed => std::fs::write(&paths[2], b"slow").unwrap(),
        }
        let mut sources = SourceSet::new(common::sources()).unwrap();
        let mut script = ScriptedInput::new(vec![ScriptItem {
            at: TimeUs(i64::MIN),
            action: Action::Connect(DeviceId(4), DeviceKind::Keyboard),
        }]);
        script.poll(TimeUs(CLOCK_START), &mut sources);
        let due = CLOCK_START + acts.first().map_or(0, |a| a.0) * MS;
        Self {
            clock: VirtualClock::new(TimeUs(CLOCK_START)),
            sources,
            script,
            paths,
            preset: dir.join("presets").join("mine.toml"),
            refusal,
            acts,
            next: 0,
            due,
            quitting: false,
            chosen: None,
            playback: None,
            #[cfg(feature = "dev-tools")]
            unsaved: Vec::new(),
            #[cfg(feature = "dev-tools")]
            configured: Vec::new(),
            #[cfg(feature = "dev-tools")]
            autoplay: Vec::new(),
            sounds: None,
            sealed: false,
            waits_since_seal: 0,
            tail_waits: TAIL_WAITS,
            prep_pending: 0,
            withdrawals: Vec::new(),
            resumed_after: Vec::new(),
            cancels: 0,
            readies: 0,
            closings: 0,
            opened: false,
            in_selection: false,
            screen_fails_at: i64::MAX,
            prepare_fails_from: usize::MAX,
            prepares: 0,
            input_fails_at: i64::MAX,
            audio_gone: false,
            output_failed: false,
            output_fails_at: i64::MAX,
            fails_after_attempt: None,
            cancel_at_failure: false,
            loading_end_fails: false,
            loading_ended: Vec::new(),
            committed: Vec::new(),
            order: Vec::new(),
            opens: 0,
            close_in_load: false,
            load_ms: 0,
            adjust: None,
            solved: Vec::new(),
            in_load: None,
            quit_pressed: false,
            loading: None,
            round_edits: Vec::new(),
            page_edits: Vec::new(),
            loading_pages: Vec::new(),
            loading_minimum: false,
            opened_at: Vec::new(),
            started_loading: Vec::new(),
            cancel_loads: Vec::new(),
            prepared_for: Vec::new(),
            seen: Vec::new(),
            turntable: Vec::new(),
            paused_before_save: Vec::new(),
            entries: 0,
            entry_ends: Vec::new(),
            chose: 0,
            violations: Vec::new(),
            loads: Vec::new(),
            refusals: Vec::new(),
            refusal_reasons: Vec::new(),
            refused_opens: Vec::new(),
            starts: 0,
            chooses: 0,
            keep_queued: false,
            count_allocs: false,
            play: None,
            finalized: Vec::new(),
            idle_waits: Vec::new(),
            selection_wake: None,
            page_polls: Vec::new(),
            refuse_page_read: false,
            page_fails_at: None,
            shown: None,
            lifetimes: Vec::new(),
            takeover_in: None,
            takeover_due: None,
            taken_over: false,
            takeovers_taken: Vec::new(),
            #[cfg(feature = "dev-tools")]
            revised: Vec::new(),
            escape_in: None,
            escape_due: None,
            escapes_taken: Vec::new(),
            escape_taken_seen: None,
            decision_step_ms: 100,
            read_step_ms: 100,
            freeze_on: None,
            read_frozen: false,
            served_load_ms: None,
            decisions: Vec::new(),
            recoveries: Vec::new(),
            recovery_polls: 0,
            recovery_poll_ms: 0,
            recovery: None,
            step_in_practice_read: false,
            screen_lost_in_load: false,
            screen_load_failure: None,
            screen_fails_in_decision: None,
            input_fails_in_decision: None,
            screen_fails_in_jobs: false,
            close_in_entry: false,
            deadline_steps: Vec::new(),
            chart_reads: Vec::new(),
            scores_at_load: Vec::new(),
            early_refusal_ms: None,
            early_refused_from: None,
            refuse_at_step: false,
            step_refused: false,
            closed_epochs: 0,
            reveal_refused_at: Vec::new(),
            pending_steps: 0,
            pending_at: Vec::new(),
            decision_looks: Vec::new(),
            waiting_seen: None,
            escape_when_waiting: false,
            escapes: 0,
            decision_keys: Vec::new(),
            accepted: Vec::new(),
            ending_seen: None,
            release_read_at: None,
            held_read_looks: 0,
            read_released: None,
            refuse_load_at_deadline: false,
            refused_at: Vec::new(),
            page_entered_at: Vec::new(),
            edits: Vec::new(),
            presets: Vec::new(),
            chosen_names: Vec::new(),
            steps: VecDeque::new(),
            hits: Vec::new(),
            speeds: Vec::new(),
            practice_entries: Vec::new(),
            practice_shown: None,
            restore_fails: 0,
            restores: Vec::new(),
            practiced: Vec::new(),
            refuse_attempts: 0,
            attempts: Vec::new(),
            unready_starts: 0,
            start_asks: Vec::new(),
            fail_load: None,
            job_stop: None,
            job_stopped: Cell::new(false),
            asks_after_stop: Cell::new(0),
            job_quit: Cell::new(false),
            job_close: Cell::new(false),
            probe: None,
            ended_at_selection: Vec::new(),
            leases: Arc::default(),
        }
    }

    /// A load's job is waited for no more: the next one is asked anew.
    fn job_left(&mut self) {
        if self.job_stopped.take() {
            self.job_stop = None;
            self.leases.lock().unwrap().clear();
        }
    }

    fn at(&self) -> i64 {
        self.clock.now().0
    }

    /// The armed takeover, taken once it is due.
    fn due_takeover(&mut self) -> Option<DecisionTakeover> {
        let (at, lifetime) = self.takeover_due?;
        if self.at() < at {
            return None;
        }
        self.takeover_due = None;
        self.taken_over = self.lifetimes.last() == Some(&lifetime);
        let before = self.decision_looks.last().map(|&(o, _)| o);
        self.takeovers_taken.push((self.at(), before));
        Some(DecisionTakeover {
            lifetime,
            at: TimeUs(at),
            why: "refused".to_owned(),
        })
    }

    /// The latest decision screen's deadline with no command accepted:
    /// the choice plus its presentation's time, the built-in's after a
    /// takeover.
    fn decision_deadline(&self) -> i64 {
        let choice = self.decisions.last().map_or(0, |&(_, at)| at);
        let shown = if self.taken_over {
            Some(DecisionShown::BuiltIn)
        } else {
            self.shown
        };
        choice + shown.map_or(0, |s| s.time().0)
    }

    fn due_act(&self) -> Option<Act> {
        let &(_, act) = self.acts.get(self.next)?;
        (self.at() >= self.due).then_some(act)
    }

    fn consume(&mut self) {
        self.next += 1;
        if let Some(&(delay, _)) = self.acts.get(self.next) {
            self.due = self.at() + delay * MS;
        }
    }

    /// After the clock moved.
    fn tick(&mut self) {
        // A flow that never ends fails instead of hanging.
        assert!(
            self.at() < CLOCK_START + 600_000_000,
            "the run did not end within ten minutes of its clock"
        );
        if self.opened {
            self.violations
                .push("READY waited before the play was set up".to_owned());
        }
        if self.sealed {
            self.waits_since_seal += 1;
        }
        if self.input_failure().is_none() {
            self.script.poll(self.clock.now(), &mut self.sources);
        }
        if let Some(s) = &mut self.sounds {
            while s.commands().pop().is_ok() {}
        }
        let now = self.at();
        while let Some(i) = self.edits.iter().position(|(at, _)| *at <= now) {
            (self.edits.remove(i).1)();
        }
        match self.due_act() {
            Some(Act::Close) => {
                self.quitting = true;
                self.consume();
            }
            Some(_) if !self.keep_queued && self.at() >= self.due + DROP_AFTER => self.consume(),
            _ => {}
        }
        // With nothing left to do, the player closes the window.
        if self.next >= self.acts.len() {
            self.quitting = true;
        }
    }

    /// The presses of the loaded chart from `origin` on the clock, those
    /// not yet past at `now`.
    fn play_script(&self, origin: i64, now: i64) -> ScriptedInput {
        let key = |at: i64, control: ControlId, value: i32| ScriptItem {
            at: TimeUs(at),
            action: Action::Packet(Packet {
                device: DeviceId(4),
                control,
                value,
                background: false,
            }),
        };
        ScriptedInput::new(
            self.hits
                .iter()
                .filter(|&&(t, _)| origin + t > now)
                .flat_map(|&(t, c)| [key(origin + t, c, 1), key(origin + t + 50 * MS, c, 0)])
                .collect(),
        )
    }

    fn reports(&self) -> impl Iterator<Item = &PlayReport> {
        self.loads.iter().flat_map(|(_, r)| r)
    }

    /// A load of [`load_ms`](Self::load_ms) on the clock, with what
    /// [`in_load`](Self::in_load) says happening during it; whether the
    /// quit key or a close cancelled it.
    fn slow_load(&mut self) -> bool {
        let from = self.at();
        let mut event = self.in_load;
        while self.at() < from + self.load_ms * MS {
            if let Some((after, what)) = event
                && self.at() >= from + after * MS
            {
                event = None;
                let now = self.at();
                match what {
                    InLoad::Quit => self.quit_pressed = true,
                    InLoad::Close => self.quitting = true,
                    InLoad::FocusLoss => ScriptedInput::new(vec![ScriptItem {
                        at: TimeUs(now),
                        action: Action::FocusLoss,
                    }])
                    .poll(TimeUs(now), &mut self.sources),
                    InLoad::InputFails => self.input_fails_at = now,
                    InLoad::AudioFails => self.audio_gone = true,
                    InLoad::OutputFails => self.output_failed = true,
                    InLoad::ScreenFails => self.screen_fails_at = now,
                }
            }
            if self.quitting || self.quit_pressed {
                return true;
            }
            self.wait();
        }
        false
    }
}

impl Rig for Headless {
    type Reader = SourceReader;
    type ScreenError = SurfaceLost;
    type ResultPrep = ();

    fn now(&self) -> TimeUs {
        self.clock.now()
    }

    fn wait(&mut self) {
        self.clock.advance(TimeUs(MS));
        self.tick();
        self.pump();
    }

    fn take(&mut self) -> Option<Command> {
        if std::mem::take(&mut self.quit_pressed) || self.job_quit.take() {
            return Some(Command::Quit);
        }
        let c = match self.due_act()? {
            Act::Retry => Command::Retry,
            Act::Quit => Command::Quit,
            _ => return None,
        };
        self.consume();
        Some(c)
    }

    fn take_menu(&mut self) -> Option<MenuCommand> {
        let c = match self.due_act()? {
            Act::Retry => MenuCommand::Retry,
            Act::Back | Act::Quit => MenuCommand::Back,
            Act::Next => MenuCommand::NextPreset,
            Act::Prev => MenuCommand::PrevPreset,
            _ => return None,
        };
        self.consume();
        Some(c)
    }

    fn quitting(&self) -> bool {
        self.quitting || self.job_close.get()
    }

    fn prepare_screen(&mut self) -> Result<(), SurfaceLost> {
        let play = self.prepares;
        while let Some(i) = self.round_edits.iter().position(|(at, _)| *at == play) {
            (self.round_edits.remove(i).1)();
        }
        self.prepares += 1;
        self.prepared_for.push(self.loads.len());
        if self.prepares >= self.prepare_fails_from {
            return Err(SurfaceLost);
        }
        if self.at() >= self.screen_fails_at {
            self.screen_fails_at = i64::MAX;
        }
        Ok(())
    }

    fn begin_preparation(&mut self, loaded: &Loaded, key: game::PrepKey) -> game::PrepHandle {
        self.order.push("attempt");
        self.attempts.push(loaded.attempt());
        game::PrepHandle::new(key, 0)
    }

    fn poll_preparation(
        &mut self,
        _handle: &mut game::PrepHandle,
        _deadline: std::time::Instant,
    ) -> Result<game::PrepPoll<game::Preparation>, SurfaceLost> {
        match self.fails_after_attempt.take() {
            // A loading frame drops the prepared screen.
            Some(AfterAttempt::Screen) => self.screen_fails_at = self.at(),
            Some(AfterAttempt::Output) => self.output_failed = true,
            Some(AfterAttempt::Input) => self.input_fails_at = self.at(),
            None => {}
        }
        if self.cancel_at_failure {
            return Ok(game::PrepPoll::Done(game::Preparation::Cancelled));
        }
        if self.refuse_attempts > 0 {
            self.refuse_attempts -= 1;
            return Ok(game::PrepPoll::Done(game::Preparation::Refused(
                game::PreparationRefusal {
                    location: Some("skin.json:3".to_owned()),
                    reason: "an unknown image".to_owned(),
                },
            )));
        }
        Ok(game::PrepPoll::Done(game::Preparation::Ready))
    }

    fn commit_attempt(&mut self) -> Result<(), SurfaceLost> {
        self.order.push("commit");
        self.committed.push(self.loading);
        Ok(())
    }

    fn discard_attempt(&mut self) {
        self.order.push("discard");
    }

    fn end_loading(&mut self) -> Result<(), SurfaceLost> {
        self.order.push("end loading");
        self.loading_ended.push(self.loading);
        if self.loading_end_fails {
            return Err(SurfaceLost);
        }
        Ok(())
    }

    fn prepare_audio(&mut self) -> Result<game::AudioReadiness, AudioWaitError> {
        if self.audio_gone {
            return Err(AudioWaitError::Gone);
        }
        Ok(game::AudioReadiness::Ready)
    }

    fn open(&mut self, lead_in: TimeUs) -> Result<Opening<SourceReader>, InputWaitError> {
        if let Some(e) = self.input_failure() {
            return Err(e);
        }
        self.order.push("open");
        if self.in_selection {
            self.violations
                .push("recording opened in selection".to_owned());
        }
        let now = self.clock.now();
        let origin = TimeUs(now.0 + lead_in.0);
        let recorded = DeviceSettings::default().keyboard.recorded();
        let devices: Vec<_> = self.sources.devices().map(|(d, _)| d).collect();
        for d in devices {
            self.sources.set_recorded(d, recorded.clone());
        }
        self.sources.gate_mut().reset();
        let start = self.sources.open_play(now, origin);
        self.script = self.play_script(origin.0, now.0);
        self.opened = true;
        self.opens += 1;
        self.opened_at.push(now.0);
        Ok(Opening {
            origin,
            start,
            readers: self.sources.take_readers(),
            kinds: self.sources.participants().map(|(_, k)| k).collect(),
            axes: Vec::new(),
        })
    }

    fn start(&mut self, _origin: TimeUs, sounds: AudioQueue, _screen: RenderSide) {
        self.opened = false;
        self.starts += 1;
        // READY replaces the loading state.
        self.started_loading.push(self.loading.take().is_some());
        self.sounds = Some(sounds);
        self.sealed = false;
        self.waits_since_seal = 0;
        self.play = Some(Play {
            finalized: false,
            allocs: self.count_allocs.then(counting::thread_calls),
        });
        // Last: anything the rig itself frees above is not the play's.
        if self.count_allocs {
            counting::track(true);
        }
    }

    fn ready_began(&mut self) {
        self.readies += 1;
    }

    fn closing_began(&mut self, _at: TimeUs) {
        self.closings += 1;
    }

    fn measured(&mut self, advance: &game::Advance, _: &[eval::JudgeEvent], _: TimeUs) {
        if let Some(p) = &mut self.play {
            p.finalized |= advance.watermark.is_some();
        }
    }

    fn focus_lost(&self) -> bool {
        self.sources.gate().is_tripped()
    }

    fn connected(&self) -> bool {
        true
    }

    fn audio_failure(&self) -> Option<audio::OutputError> {
        (self.output_failed || self.at() >= self.output_fails_at)
            .then_some(audio::OutputError::DeviceLost)
    }

    fn screen_failed(&self) -> bool {
        self.at() >= self.screen_fails_at
    }

    fn cancel_audio(&mut self) {
        self.cancels += 1;
        if let Some(s) = &mut self.sounds {
            while s.commands().pop().is_ok() {}
        }
    }

    fn seal_audio(&mut self) {
        self.sealed = true;
    }

    fn ring_out(&mut self, _fade_at: TimeUs, _end_at: TimeUs) {
        self.sealed = true;
    }

    fn restore_ready(&mut self, at: TimeUs) -> Result<(), game::RestoreError> {
        self.order.push("restore");
        if self.restore_fails > 0 {
            self.restore_fails -= 1;
            return Err(game::RestoreError::NotPrepared);
        }
        self.restores.push(at);
        Ok(())
    }

    fn audio_done(&self) -> bool {
        self.sealed && self.waits_since_seal >= self.tail_waits
    }

    fn close(&mut self) -> Result<Closing, InputWaitError> {
        if let Some(p) = self.play.take() {
            if let Some(before) = p.allocs {
                counting::track(false);
                let allocs = counting::thread_calls() - before;
                if allocs != 0 {
                    self.violations
                        .push(format!("{allocs} allocations after the handoff"));
                }
            }
            self.finalized.push(p.finalized);
        }
        if self.opened {
            self.opened = false;
            self.refused_opens.push(self.chosen.unwrap());
        }
        if let Some(e) = self.input_failure() {
            return Err(e);
        }
        let closing = Closing {
            arrivals: self.sources.arrivals().to_vec(),
            overflowed: self.sources.overflowed(),
            source_limited: self.sources.source_limited(),
            axis_out_of_range: self.sources.axis_out_of_range().collect(),
        };
        self.sources.close_recording();
        Ok(closing)
    }

    fn input_failure(&self) -> Option<InputWaitError> {
        (self.at() >= self.input_fails_at).then_some(InputWaitError::Gone)
    }

    fn ended(&mut self, report: &PlayReport) {
        self.loads.last_mut().unwrap().1.push(report.clone());
    }

    fn play_state_began(&mut self) {
        self.turntable.push(Tt::Began(self.seen.len()));
    }

    fn turntable_paused(&mut self) {
        // Before the save: no report of the play is in yet.
        let saved = self.reports().count();
        self.turntable.push(Tt::Paused(self.seen.len()));
        self.paused_before_save.push(saved);
    }

    fn turntable_resumed(&mut self) {
        self.turntable.push(Tt::Resumed(self.seen.len()));
        self.resumed_after.push(self.prepares);
    }

    fn poll_result(&mut self, _prep: &mut (), _deadline: TimeUs) -> game::Polled {
        if self.prep_pending == 0 {
            return game::Polled::Ready;
        }
        self.prep_pending -= 1;
        self.wait();
        game::Polled::Pending
    }

    fn withdraw_result(&mut self, by: Option<MenuCommand>) {
        self.withdrawals.push(by);
        self.prep_pending = 0;
    }

    fn idle_wait(&mut self, deadline: TimeUs) {
        self.idle_waits.push((self.at(), deadline.0));
        // Up to the deadline, or to the next action or edit if that is
        // sooner.
        let next = if self.next < self.acts.len() {
            self.due.max(self.at() + MS)
        } else {
            i64::MAX
        };
        let edit = self
            .edits
            .iter()
            .map(|(at, _)| *at)
            .min()
            .unwrap_or(i64::MAX);
        // A takeover wakes the wait, as the render side wakes the game.
        let takeover = self.takeover_due.map_or(i64::MAX, |(at, _)| at);
        let to = deadline
            .0
            .min(next)
            .min(edit)
            .min(takeover)
            .max(self.at() + 1);
        self.clock.advance(TimeUs(to - self.at()));
        self.tick();
    }

    fn show_end(&mut self, report: &PlayReport, _screen: &game::ResultScreen) {
        if self.in_selection {
            self.violations
                .push("a result shown in selection".to_owned());
        }
        // A result drawn again (its view changed) is the same result.
        if self.seen.last() != Some(&Seen::Shown(report.attempt)) {
            self.seen.push(Seen::Shown(report.attempt));
        }
    }
}

/// The play skin's declared loading time while `loading_minimum` is set.
const LOADEND: i64 = 1_200_000;

/// The loading state with the defaults (no tuning wait, acceptance closed
/// and reopened with nothing to do) and no minimum to wait, unless
/// `loading_minimum` presents each loading state's first frame as it is
/// entered, with a skin declaring [`LOADEND`]: each entry is a lifetime of
/// its own, acknowledged then.
impl LoadingRig for Headless {
    fn loading_lifetime(&self) -> u64 {
        if self.loading_minimum {
            self.loading_pages.len() as u64
        } else {
            0
        }
    }

    fn loading_ack(&self) -> Option<(u64, TimeUs)> {
        if !self.loading_minimum {
            return Some((0, TimeUs(i64::MIN)));
        }
        let &(_, at) = self.loading_pages.last()?;
        Some((self.loading_lifetime(), TimeUs(at)))
    }

    fn loadend(&self) -> Option<TimeUs> {
        self.loading_minimum.then_some(TimeUs(LOADEND))
    }
}

impl AppRig for Headless {
    type BankError = BankLost;

    fn selection_wake(&self) -> Option<TimeUs> {
        self.selection_wake.map(TimeUs)
    }

    #[cfg(feature = "dev-tools")]
    fn configure(&mut self, config: &mut SessionConfig, parts: &mut Parts) {
        let i = self.chosen.unwrap();
        self.configured.push(i);
        if self.unsaved.contains(&i) {
            parts.records = None;
            config.seed = 99;
        }
        if self.autoplay.contains(&i) {
            config.autoplay = Some(game::AutoKeySounds::Scheduled);
        }
    }

    fn choose(&mut self) -> Option<Pick> {
        self.chose += 1;
        // The steps due before a choice are taken with it, as one batch.
        while let Some(Act::Preset(step)) = self.due_act() {
            self.consume();
            if !self.in_selection {
                self.violations
                    .push("a preset step taken outside selection".to_owned());
            }
            self.steps.push_back(step);
        }
        let (i, practice, replay) = match self.due_act()? {
            Act::Choose(i) => (i, false, false),
            Act::Practice(i) => (i, true, false),
            Act::Replay(i) => (i, false, true),
            _ => return None,
        };
        self.consume();
        if !self.in_selection {
            self.violations
                .push("a chart chosen without entering selection".to_owned());
        }
        self.in_selection = false;
        self.chooses += 1;
        self.chosen = Some(i);
        let path = self.paths[i].clone();
        Some(if practice {
            Pick::Practice(path)
        } else if let Some(playback) = self.playback.clone().filter(|_| replay) {
            Pick::Replay(path, playback)
        } else {
            Pick::Play(path)
        })
    }

    fn load_chart(
        &mut self,
        loaded: &Loaded,
        decision: &mut Decision,
    ) -> Result<Loading, BankLost> {
        self.scores_at_load.push(loaded.attempt().score);
        if std::mem::take(&mut self.screen_lost_in_load) {
            self.screen_load_failure = Some(SurfaceLost);
            return Err(BankLost);
        }
        // A load that serves the decision screen while it runs.
        if decision.on()
            && let Some(ms) = self.served_load_ms
        {
            let end = self.at() + ms * MS;
            while self.at() < end {
                self.clock.advance(TimeUs(self.decision_step_ms * MS));
                self.tick();
                let terminal = self.quitting()
                    || game::Rig::input_failure(self).is_some()
                    || game::Rig::audio_failure(self).is_some();
                self.decision_looks.push((game::Origin::Load, self.at()));
                // The rig's own look takes a takeover, as the player's does.
                if let Some(takeover) = self.due_takeover() {
                    let _ = decision.apply_takeover(takeover, self.clock.now());
                }
                // The early refusal is read as the player's look reads it.
                let reply = game::AppRig::early_refusal(self).map(|_| game::Reply::Refusal);
                let seen = match decision.classify(
                    game::Origin::Load,
                    self.clock.now(),
                    terminal,
                    reply,
                ) {
                    game::Verdict::Step => match game::AppRig::deadline_step(self) {
                        StepOutcome::Stepped => {
                            decision.commit_step();
                            game::Verdict::Step
                        }
                        StepOutcome::Refused(why) => decision.refuse_step(why),
                        StepOutcome::Pending => game::Verdict::Continue,
                    },
                    other => other,
                };
                match seen {
                    game::Verdict::Continue | game::Verdict::Step => {}
                    other => {
                        decision.leave(other);
                        return Ok(Loading::Cancelled);
                    }
                }
            }
        }
        if self.refuse_load_at_deadline
            && let Some(deadline) = decision.deadline()
        {
            // The job finished, refused, before any look; the clock is at
            // the deadline when the flow looks at it.
            self.clock.advance(TimeUs((deadline.0 - self.at()).max(0)));
            return Err(BankLost);
        }
        let now = self.clock.now();
        if let Some(driver) = &mut self.adjust {
            driver
                .attach_loaded(loaded, &mut Pump(&mut self.sources, now))
                .unwrap();
        }
        self.hits = presses(loaded.chart());
        self.speeds.push(loaded.config().speed);
        let i = self.chosen.unwrap();
        if self.loading != Some(i) {
            self.violations
                .push(format!("chart {i} loaded without its loading state"));
        }
        if let Some(failure) = self.fail_load.take() {
            return Ok(Loading::Failed(failure));
        }
        if self.close_in_load {
            self.quitting = true;
        }
        let cancelled = self.slow_load();
        if let Some(driver) = &self.adjust {
            self.solved.push(driver.snapshot().hispeed);
        }
        if !cancelled && i == 2 && self.refusal == Refusal::Bank {
            return Err(BankLost);
        }
        self.seen.push(Seen::Load(i));
        self.loads.push((i, Vec::new()));
        self.practiced.push(loaded.practice().is_some());
        if cancelled || self.cancel_loads.contains(&(self.speeds.len() - 1)) {
            return Ok(Loading::Cancelled);
        }
        Ok(Loading::Ready)
    }

    fn entered_loading(&mut self, chart: &Path) {
        let now = self.clock.now();
        if let Some(driver) = &mut self.adjust {
            driver
                .enter_attempt(None, &mut Pump(&mut self.sources, now))
                .unwrap();
        }
        let Some(i) = self.paths.iter().position(|p| p == chart) else {
            self.violations
                .push(format!("the loading state of {}", chart.display()));
            return;
        };
        if Some(i) != self.chosen {
            self.violations.push(format!(
                "the loading state of chart {i}, not the chosen one"
            ));
        }
        if self.in_selection {
            self.violations
                .push("the loading state in selection".to_owned());
        }
        self.loading = Some(i);
        self.loading_pages.push((i, self.at()));
    }

    fn show_refusal(&mut self, refusal: &LoadRefusal<BankLost>) {
        if !self.in_selection {
            self.violations
                .push("a refusal shown outside selection".to_owned());
        }
        if refusal.chart != self.paths[self.chosen.unwrap()] {
            self.violations
                .push(format!("refused {}", refusal.chart.display()));
        }
        self.seen.push(Seen::Refused(self.chosen.unwrap()));
        self.refused_at.push(self.at());
        let kind = match &refusal.reason {
            Refused::Chart(SessionError::Io { .. }) => "io",
            Refused::Chart(SessionError::Preset(_)) => "preset",
            Refused::Chart(SessionError::Ingest(IngestError::Load(
                bms_parser::LoadError::TooLongAtSpeed { .. },
            ))) => "too long at speed",
            Refused::Chart(SessionError::ReplayLeadIn) => "replay lead-in",
            Refused::Chart(e) => panic!("{e:?}"),
            Refused::Bank(BankLost) => "bank",
            Refused::Play(LogicError::Eval(eval::EvalError::NoJudgeableNotes)) => "no notes",
            Refused::Play(LogicError::RecordingTooLarge { .. }) => "too long",
            Refused::Play(e) => panic!("{e:?}"),
            Refused::Practice(game::PracticeError::Autoplay) => "autoplay",
            Refused::Practice(e) => panic!("{e:?}"),
            Refused::Preparation(r) => {
                self.refusal_reasons.push(r.reason.clone());
                "preparation"
            }
        };
        self.refusals.push(kind.to_owned());
        // The player fixes the preset file once its refusal is shown.
        if self.refusal == Refusal::Preset {
            let text = game::preset_to_toml(&rules::tapestry());
            std::fs::write(&self.preset, text).unwrap();
        }
    }

    fn presets_changed(&mut self, shelf: Result<&game::Shelf, &game::ShelfError>) {
        let seen = shelf
            .map(|s| (s.revision(), s.chosen_error().cloned()))
            .map_err(Clone::clone);
        self.presets.push((self.at(), seen));
        if let Ok(s) = shelf {
            self.chosen_names.push(s.chosen_name().to_owned());
        }
    }

    fn load_cancelled(&self) -> bool {
        if self.job_stopped.get() {
            self.asks_after_stop.set(self.asks_after_stop.get() + 1);
            return true;
        }
        let Some(stop) = &self.job_stop else {
            return self.quitting();
        };
        if stop.started.as_ref().is_some_and(|s| s.try_recv().is_err()) {
            return self.quitting();
        }
        self.job_stopped.set(true);
        match stop.what {
            InLoad::Quit => self.job_quit.set(true),
            InLoad::Close => self.job_close.set(true),
            other => panic!("{other:?} does not stop a load"),
        }
        if let Some(asked) = &stop.asked {
            let _ = asked.send(());
        }
        true
    }

    fn entered_selection(&mut self) {
        self.job_left();
        if let Some(p) = &self.probe {
            self.ended_at_selection.push(p.ended());
        }
        self.loading = None;
        self.in_selection = true;
        self.entries += 1;
        self.seen.push(Seen::Select);
    }

    fn entry_ended(&mut self) -> bool {
        let entry = self.entries;
        let ended = self.entry_ends.contains(&entry);
        self.entry_ends.retain(|&e| e != entry);
        ended
    }

    fn practice_read(
        &mut self,
        _loaded: &game::Loaded,
        decision: &mut Decision,
    ) -> Result<Loading, BankLost> {
        if self.refuse_page_read {
            return Err(BankLost);
        }
        // A wait inside the read looked past the deadline: the page's step
        // latched there, before App holds.
        if std::mem::take(&mut self.step_in_practice_read)
            && let Some(t) = decision.deadline()
        {
            let now = self.at();
            if now < t.0 {
                self.clock.advance(TimeUs(t.0 - now));
            }
            let seen = decision.classify(game::Origin::Jobs, TimeUs(self.at()), false, None);
            assert_eq!(seen, game::Verdict::Step, "the page's step in the read");
            decision.commit_step();
        }
        // The page's bank waits for its prerequisites: the screen lost
        // now is found by the page's hold.
        if std::mem::take(&mut self.screen_fails_in_jobs) {
            self.screen_fails_at = self.at();
        }
        Ok(Loading::Ready)
    }

    fn decision_shown(
        &mut self,
        _pick: &Pick,
        lifetime: DecisionLifetime,
    ) -> Option<DecisionShown> {
        self.lifetimes.push(lifetime);
        self.taken_over = false;
        let now = self.at();
        if let Some((ms, offset)) = self.takeover_in.take() {
            self.takeover_due = Some((now + ms * MS, DecisionLifetime(lifetime.0 + offset)));
        }
        if let Some(ms) = self.escape_in.take() {
            self.escape_due = Some(now + ms * MS);
        }
        self.shown
    }

    fn take_decision_takeover(&mut self) -> Option<DecisionTakeover> {
        self.due_takeover()
    }

    #[cfg(feature = "dev-tools")]
    fn decision_revised(&mut self, d: &Decision) {
        self.revised.push(d.deadline());
    }

    fn entered_decision(&mut self, pick: &Pick, mut d: Decision) -> Decision {
        let i = self.chosen.unwrap();
        self.decisions.push((i, self.at()));
        // A look inside the choice's own wait (its input fence) left the
        // screen: the window closed there.
        if std::mem::take(&mut self.close_in_entry) {
            self.quitting = true;
            d.leave(game::Verdict::End);
        }
        if let Some(ms) = self.screen_fails_in_decision.take() {
            self.screen_fails_at = self.at() + ms * MS;
        }
        if let Some(ms) = self.input_fails_in_decision.take() {
            self.input_fails_at = self.at() + ms * MS;
        }
        // The attempt's reset at the choice; the loading state shows at
        // the deadline.
        if matches!(pick, Pick::Play(_) | Pick::Replay(..)) {
            let now = self.clock.now();
            if let Some(driver) = &mut self.adjust {
                driver
                    .enter_attempt(None, &mut Pump(&mut self.sources, now))
                    .unwrap();
            }
            self.loading = Some(i);
        }
        d
    }

    fn screen_load_failed(&mut self) -> Option<SurfaceLost> {
        self.screen_load_failure.take()
    }

    fn begin_recovery(&mut self) {
        assert!(self.recovery.is_none(), "a second rebuild begun");
        self.recovery = Some((self.recovery_polls, self.decision_looks.len()));
    }

    fn poll_recovery(&mut self, until: TimeUs) -> Option<Result<(), SurfaceLost>> {
        let (left, begun) = self.recovery.expect("a rebuild polled before it began");
        if left > 0 {
            self.recovery = Some((left - 1, begun));
            let to = (self.at() + self.recovery_poll_ms * MS).min(until.0.max(self.at() + 1));
            self.clock.advance(TimeUs(to - self.at()));
            return None;
        }
        self.recovery = None;
        let answered = game::Rig::prepare_screen(self);
        self.recoveries.push((
            self.at(),
            begun,
            self.decision_looks.len(),
            self.idle_waits.len(),
        ));
        Some(answered)
    }

    fn decision_tick(&mut self, origin: game::Origin) -> Result<(), LiveError<SurfaceLost>> {
        // The read's looks move the clock (its wait has no idle wait); the
        // App's own holds move it in their idle waits. A gated read's looks
        // move it only while its call is held at the gate and before the
        // freeze: never while the worker is still starting or finishing, so
        // the virtual times a test sees do not depend on how the worker
        // thread is scheduled.
        if origin == game::Origin::Read {
            let gated = self
                .probe
                .as_ref()
                .is_some_and(|p| p.gated.load(Ordering::SeqCst));
            let moves =
                !gated || (!self.read_frozen && self.probe.as_ref().is_some_and(|p| p.held()));
            if moves {
                self.clock.advance(TimeUs(self.read_step_ms * MS));
            }
        }
        self.tick();
        self.decision_looks.push((origin, self.at()));
        if origin == game::Origin::Read && self.probe.as_ref().is_some_and(|p| p.held()) {
            self.held_read_looks += 1;
        }
        if self
            .release_read_at
            .as_ref()
            .is_some_and(|&(n, _)| self.held_read_looks >= n || self.quitting())
            && let Some((_, open)) = self.release_read_at.take()
        {
            self.read_released = Some((self.held_read_looks, self.at()));
            let _ = open.send(());
        }
        if (self.quitting()
            || game::Rig::input_failure(self).is_some()
            || game::Rig::audio_failure(self).is_some())
            && let Some(seen) = self.ending_seen.take()
        {
            self.read_frozen |= self.freeze_on == Some(Freeze::Ending);
            let _ = seen.send(());
        }
        Ok(())
    }

    fn deadline_step(&mut self) -> StepOutcome {
        if self.pending_steps > 0 {
            self.pending_steps -= 1;
            self.pending_at.push(self.at());
            return StepOutcome::Pending;
        }
        if self.refuse_at_step {
            self.step_refused = true;
            return StepOutcome::Refused(game::PreparationRefusal {
                location: None,
                reason: "refused at the step".to_owned(),
            });
        }
        self.deadline_steps.push(self.at());
        if let Some(i) = self.loading {
            self.loading_pages.push((i, self.at()));
        }
        StepOutcome::Stepped
    }

    fn chart_read(&mut self, _loaded: &Loaded) {
        self.chart_reads
            .push((self.chosen.unwrap(), self.seen.len()));
        self.early_refused_from = self.early_refusal_ms.map(|ms| self.at() + ms * MS);
    }

    fn early_refusal(&self) -> Option<game::PreparationRefusal> {
        let published = self.early_refused_from.is_some_and(|t| self.at() >= t);
        published.then(|| game::PreparationRefusal {
            location: None,
            reason: "refused early".to_owned(),
        })
    }

    fn closed_epoch(&mut self) {
        self.closed_epochs += 1;
    }

    fn refuse_reveal(&mut self) {
        self.reveal_refused_at.push(self.at());
    }

    fn decision_presses(&mut self, from: TimeUs) -> game::DecisionPresses {
        let mut presses = game::DecisionPresses::default();
        // The scripted presses observed by now, each dropped before `from`.
        let choice = self.decisions.last().map_or(0, |&(_, at)| at);
        let now = self.at();
        self.decision_keys.retain(|&(after, kind)| {
            let at = choice + after;
            if at > now {
                return true;
            }
            if at >= from.0 {
                presses.note(kind, TimeUs(at));
            }
            false
        });
        if presses != game::DecisionPresses::default() {
            return presses;
        }
        // The wait for a late read is the looks after the one that found
        // the deadline passed.
        let waiting = now > self.decision_deadline();
        if waiting && let Some(seen) = self.waiting_seen.take() {
            self.read_frozen |= self.freeze_on == Some(Freeze::Waiting);
            let _ = seen.send(());
        }
        // A stamped press, once observed, taken and judged by its stamp.
        if let Some(at) = self.escape_due
            && self.at() >= at
        {
            self.escape_due = None;
            self.escapes_taken.push((self.at(), from.0));
            if let Some(seen) = self.escape_taken_seen.take() {
                self.read_frozen |= self.freeze_on == Some(Freeze::Taken);
                let _ = seen.send(());
            }
            if at >= from.0 {
                presses.cancel = Some(TimeUs(at));
            }
            return presses;
        }
        if waiting && self.escape_when_waiting {
            self.escapes += 1;
            presses.cancel = Some(TimeUs(self.at()));
        }
        presses
    }

    fn decision_accepted(&mut self, d: &Decision, command: game::DecisionCommand) {
        self.accepted.push((
            command,
            d.fade().map(|t| t.0),
            d.deadline().map(|t| t.0),
            self.at(),
        ));
    }

    fn poll_page(&mut self) -> Result<(), LiveError<SurfaceLost>> {
        self.page_polls.push(self.idle_waits.len());
        if self.page_fails_at == Some(self.page_polls.len()) {
            return Err(LiveError::Load(game::coord::LoadFailure {
                job: game::coord::JobKind::Bank,
                cause: game::coord::Failure::Panicked(game::coord::JobPanic("test".to_owned())),
            }));
        }
        Ok(())
    }

    fn entered_practice(&mut self, screen: &PracticeScreen) {
        self.page_entered_at.push(self.at());
        self.job_left();
        self.loading = None;
        self.seen
            .push(Seen::Practice(screen.notice().map(str::to_owned)));
        let entry = self.practice_entries.len();
        while let Some(i) = self.page_edits.iter().position(|(at, _)| *at == entry) {
            (self.page_edits.remove(i).1)();
        }
        self.practice_entries.push(screen.clone());
        self.practice_shown = Some(screen.clone());
    }

    fn show_practice(&mut self, screen: &PracticeScreen) {
        self.practice_shown = Some(screen.clone());
    }

    fn take_practice(&mut self) -> Option<PracticeInput> {
        let Act::Page(input) = self.due_act()? else {
            return None;
        };
        self.consume();
        Some(input)
    }

    fn take_preset_step(&mut self) -> Option<PresetStep> {
        self.steps.pop_front()
    }

    fn start_ready(&mut self) -> Result<(), String> {
        self.start_asks.push(self.loads.len());
        if self.unready_starts > 0 {
            self.unready_starts -= 1;
            return Err("the play skin is not installed: skin.json:3: an unknown image".to_owned());
        }
        Ok(())
    }
}

fn app(dir: &Path, refusal: Refusal, events: &Events) -> App {
    if refusal == Refusal::Preset {
        let presets = dir.join("presets");
        std::fs::create_dir_all(&presets).unwrap();
        std::fs::write(presets.join("mine.toml"), b"not a preset").unwrap();
    }
    let preset = if refusal == Refusal::Preset {
        "mine"
    } else {
        "tapestry"
    };
    app_named(dir, refusal, preset, events)
}

/// [`app`] choosing the preset named `preset`.
fn app_named(dir: &Path, refusal: Refusal, preset: &str, events: &Events) -> App {
    app_reading(dir, refusal, preset, events, || Box::new(Charts))
}

/// [`app_named`] reading each chart through what `ingest` makes.
fn app_reading(
    dir: &Path,
    refusal: Refusal,
    preset: &str,
    events: &Events,
    ingest: impl Fn() -> Box<dyn ChartIngest> + 'static,
) -> App {
    app_recording(dir, refusal, preset, events, ingest, None)
}

fn app_recording(
    dir: &Path,
    refusal: Refusal,
    preset: &str,
    events: &Events,
    ingest: impl Fn() -> Box<dyn ChartIngest> + 'static,
    records: Option<Box<dyn Fn() -> Box<dyn game::RecordSink>>>,
) -> App {
    let root = DataRoot::new(dir.to_owned());
    let mut settings = Settings::load(&root).unwrap();
    settings.player.preset = preset.to_owned();
    // The first gauge shown: these presets' tests name their gauges by
    // that place, whatever the default index.
    settings.player.displayed_gauge = 0;
    let config = SessionConfig {
        lead_in: TimeUs(1_000 * MS),
        step: TimeUs(MS),
        start: TimeUs(0),
        effects: 4_096,
        seed: 3,
        // The built charts ignore the speed; the 40-minute one loads at it.
        speed: if refusal == Refusal::TooLongAtSpeed {
            bms_model::Speed::SLOWEST
        } else {
            bms_model::Speed::NORMAL
        },
        app_version: "0.0.0-test".to_owned(),
        provenance: BuildProvenance::Development,
        receive: ReceiveMethod::Scripted,
        autoplay: None,
    };
    let parts_root = root.clone();
    // The parts report to no sink of their own: the run's sink receives
    // every chart's events.
    App::new(
        root,
        settings,
        config,
        Box::new(move |s: &Settings| {
            let mut parts = Parts {
                ingest: ingest(),
                ..Parts::standard(&parts_root, &s.player)
            };
            if let Some(records) = &records {
                parts.records = Some(records());
            }
            parts
        }),
        Box::new(events.clone()),
    )
}

/// Runs the flow over `acts`.
fn run(
    refusal: Refusal,
    acts: Vec<(i64, Act)>,
    setup: impl FnOnce(&mut Headless),
) -> (Headless, Events, Result<(), LiveError<SurfaceLost>>) {
    let dir = tempfile::tempdir().unwrap();
    let events = Events::default();
    let mut app = app(dir.path(), refusal, &events);
    let mut rig = Headless::new(dir.path(), refusal, acts);
    setup(&mut rig);
    let ran = app.run(&mut rig);
    (rig, events, ran)
}

fn attempts(reports: &[PlayReport]) -> Vec<u32> {
    reports.iter().map(|r| r.attempt).collect()
}

fn slot_record(root: &DataRoot, path: &Path, opened_at: TimeUs) -> replay::PlayRecord {
    let mut settings = Settings::load(root).unwrap();
    settings.player.preset = "tapestry".to_owned();
    let config = SessionConfig {
        lead_in: TimeUs(1_000 * MS),
        step: TimeUs(MS),
        start: TimeUs(0),
        effects: 4_096,
        seed: 3,
        speed: Speed::NORMAL,
        app_version: "0.0.0-test".to_owned(),
        provenance: BuildProvenance::Development,
        receive: ReceiveMethod::Scripted,
        autoplay: None,
    };
    let parts = Parts {
        ingest: Box::new(Charts),
        ..Parts::standard(root, &settings.player)
    };
    let loaded = Loaded::load(root.clone(), settings, path, config, parts).unwrap();
    let mut chart = replay::ChartRecord::default();
    chart.identity = loaded.chart().identity.clone();
    chart.identity.loader_version = bms_parser::LOADER_VERSION;
    chart.random_seed = 3;
    chart.transform = chart_transform::LaneOption::Off.transform_id().into();
    let profile = DeviceSettings::default().profile(&[DeviceKind::Keyboard], &[]);
    replay::PlayRecord {
        assist: Default::default(),
        ln_mode: bms_model::LnMode::Ln,
        start_tuning: Some(replay::StartTuning::default()),
        versions: replay::Versions {
            evaluator: rules::Implementation::STANDARD_VERSION,
            app: "0.0.0-test".to_owned(),
            provenance: BuildProvenance::Development,
        },
        chart,
        preset: replay::PresetRecord::of(&rules::tapestry()),
        session_policy: "default".to_owned(),
        devices: replay::DeviceRecord {
            sources: vec![replay::SourceRecord {
                kind: replay::DeviceKind::Keyboard,
                receive: ReceiveMethod::Scripted,
                profile: profile.sources[0].clone(),
                axis_out_of_range: 0,
            }],
            audio_offset: TimeUs(0),
            display_offset: TimeUs(0),
            wake: replay::WakePolicy::Timer {
                heartbeat_us: 1_000,
            },
        },
        play_type: replay::PlayType::Full,
        speed: Speed::NORMAL,
        start: eval::InputStart {
            opened_at,
            held: Vec::new(),
        },
        events: Vec::new(),
        arrivals: Vec::new(),
        status: replay::Status {
            end: replay::EndStatus::PlayedToEnd,
            finalized: TimeUs(60_000 * MS),
            incomplete: replay::Incomplete::default(),
        },
    }
}

#[test]
fn a_replay_slot_of_another_lead_in_is_refused_on_the_select_screen() {
    let dir = tempfile::tempdir().unwrap();
    let events = Events::default();
    let mut app = app(dir.path(), Refusal::Missing, &events);
    let acts = vec![(0, Act::Replay(0)), (500, Act::Close)];
    let mut rig = Headless::new(dir.path(), Refusal::Missing, acts);
    let root = DataRoot::new(dir.path().to_owned());
    let record = slot_record(&root, &rig.paths[0], TimeUs(-2_000 * MS));
    let chart = record.chart.identity.sha256;
    let slot = game::ReplaySlot::ALL[0];
    rig.playback = Some(Arc::new(game::playback(slot, record, &chart).unwrap()));
    app.run(&mut rig).unwrap();
    assert_eq!(rig.refusals, ["replay lead-in"]);
    assert_eq!(rig.seen, [Seen::Select, Seen::Select, Seen::Refused(0)]);
}

/// Choose A, play it to the result, retry it, go back, choose B and play
/// it, then close the window on its result.
#[test]
fn select_play_retry_back_select_again() {
    let acts = vec![
        (0, Act::Choose(0)),
        (9_000, Act::Retry),
        (9_000, Act::Back),
        (500, Act::Choose(1)),
        (9_000, Act::Close),
    ];
    let (rig, events, ran) = run(Refusal::Missing, acts, |_| {});
    ran.unwrap();
    assert!(rig.violations.is_empty(), "{:?}", rig.violations);
    // Each chosen chart shows its loading state up to its first READY state;
    // the retry loads nothing and shows none.
    assert_eq!(
        rig.loading_pages.iter().map(|p| p.0).collect::<Vec<_>>(),
        [0, 1]
    );
    assert_eq!(rig.started_loading, [true, false, true]);
    assert_eq!(
        rig.seen,
        [
            Seen::Select,
            Seen::Load(0),
            Seen::Shown(1),
            Seen::Shown(2),
            Seen::Select,
            Seen::Load(1),
            Seen::Shown(1),
        ]
    );
    // A play state per chart chosen and per retry; each play pauses the
    // turntable before its save, on its way to the result.
    assert_eq!(
        rig.turntable,
        [
            Tt::Began(1),
            Tt::Paused(2),
            Tt::Began(3),
            Tt::Paused(3),
            Tt::Began(5),
            Tt::Paused(6),
        ]
    );
    assert_eq!(rig.paused_before_save, [0, 1, 2]);
    // C26-1: one READY per play, the retry's included; nothing closed.
    assert_eq!((rig.readies, rig.closings), (3, 0));
    let [(0, a), (1, b)] = &rig.loads[..] else {
        panic!("{:?}", rig.seen);
    };
    assert_eq!(attempts(a), [1, 2]);
    assert_eq!(attempts(b), [1]);
    for r in rig.reports() {
        assert_eq!(r.end, PlayEnd::Completed);
        assert!(r.result.as_ref().unwrap().matches_live);
        let judged = r
            .live
            .iter()
            .filter(|e| matches!(e.kind, JudgeEventKind::Judged { .. }));
        assert_eq!(judged.count(), 2);
    }
    // One seed per full play from the run's generator (design.md "Seeds
    // per Attempt"): each choice's taken at the choice, never the
    // configured one, and the retry's its own.
    let seeds: Vec<u64> = rig
        .reports()
        .map(|r| r.record.as_ref().unwrap().chart.random_seed)
        .collect();
    let [a1, a2, b1] = seeds[..] else {
        panic!("{seeds:?}");
    };
    assert!(a1 != a2 && a2 != b1 && a1 != b1, "{seeds:?}");
    assert!(!seeds.contains(&3), "{seeds:?}");
    let status = replay::EndStatus::PlayedToEnd;
    assert_eq!(
        events.all(),
        [
            SessionEvent::Select,
            SessionEvent::Load,
            SessionEvent::Start { attempt: 1 },
            SessionEvent::End { attempt: 1, status },
            SessionEvent::Result { attempt: 1 },
            SessionEvent::Start { attempt: 2 },
            SessionEvent::End { attempt: 2, status },
            SessionEvent::Result { attempt: 2 },
            SessionEvent::Select,
            SessionEvent::Load,
            SessionEvent::Start { attempt: 1 },
            SessionEvent::End { attempt: 1, status },
            SessionEvent::Result { attempt: 1 },
        ]
    );
}

/// The hook sets each chosen chart's session before it loads: chart B's
/// plays are not saved while chart A's, before and after it, are.
#[cfg(feature = "dev-tools")]
#[test]
fn configure_sets_each_charts_session() {
    let acts = vec![
        (0, Act::Choose(0)),
        (9_000, Act::Back),
        (500, Act::Choose(1)),
        (9_000, Act::Back),
        (500, Act::Choose(0)),
        (9_000, Act::Close),
    ];
    let (rig, _events, ran) = run(Refusal::Missing, acts, |rig| rig.unsaved = vec![1]);
    ran.unwrap();
    assert_eq!(rig.configured, [0, 1, 0]);
    let saved: Vec<(usize, bool)> = rig
        .loads
        .iter()
        .flat_map(|(i, r)| r.iter().map(move |r| (*i, r.saved.is_some())))
        .collect();
    assert_eq!(saved, [(0, true), (1, false), (0, true)]);
}

/// Each refusal returns to selection, signaled, with the reason and the
/// refused chart named; choosing a valid chart then plays it. A chart
/// refused at the opening reports no start of its own.
#[test]
fn refused_chart_returns_to_selection_then_valid_chart_plays() {
    for (refusal, kind) in [
        (Refusal::Missing, "io"),
        (Refusal::Bank, "bank"),
        (Refusal::Silent, "no notes"),
        (Refusal::TooLong, "too long"),
        (Refusal::Preset, "preset"),
        (Refusal::TooLongAtSpeed, "too long at speed"),
    ] {
        let acts = vec![
            (0, Act::Choose(2)),
            (500, Act::Choose(0)),
            (9_000, Act::Close),
        ];
        let (rig, events, ran) = run(refusal, acts, |_| {});
        ran.unwrap();
        assert!(
            rig.violations.is_empty(),
            "{refusal:?}: {:?}",
            rig.violations
        );
        assert_eq!(rig.refusals, [kind], "{refusal:?}");
        let loaded_refused = matches!(refusal, Refusal::Silent | Refusal::TooLong);
        let mut seen = vec![Seen::Select];
        if loaded_refused {
            seen.push(Seen::Load(2));
        }
        seen.extend([
            Seen::Select,
            Seen::Refused(2),
            Seen::Load(0),
            Seen::Shown(1),
        ]);
        assert_eq!(rig.seen, seen, "{refusal:?}");
        assert_eq!(
            rig.refused_opens,
            if loaded_refused { vec![2] } else { vec![] }
        );
        let (0, plays) = rig.loads.last().unwrap() else {
            panic!("{refusal:?}");
        };
        assert_eq!(attempts(plays), [1]);
        assert_eq!(plays[0].end, PlayEnd::Completed);
        // A chart file that is read reports its load before any refusal.
        let mut expected = vec![SessionEvent::Select];
        if !matches!(
            refusal,
            Refusal::Missing | Refusal::Preset | Refusal::TooLongAtSpeed
        ) {
            expected.push(SessionEvent::Load);
        }
        let status = replay::EndStatus::PlayedToEnd;
        expected.extend([
            SessionEvent::Select,
            SessionEvent::Load,
            SessionEvent::Start { attempt: 1 },
            SessionEvent::End { attempt: 1, status },
            SessionEvent::Result { attempt: 1 },
        ]);
        assert_eq!(events.all(), expected, "{refusal:?}");
    }
}

/// Commands queued behind the retry that leaves a result belong to that
/// result: a back queued after it does not leave the next result.
#[test]
fn queued_menu_commands_do_not_outlive_their_result() {
    let acts = vec![
        (0, Act::Choose(0)),
        (9_000, Act::Retry),
        (0, Act::Back),
        (9_000, Act::Close),
    ];
    let (rig, _, ran) = run(Refusal::Missing, acts, |r| r.keep_queued = true);
    ran.unwrap();
    assert!(rig.violations.is_empty(), "{:?}", rig.violations);
    assert_eq!(
        rig.seen,
        [Seen::Select, Seen::Load(0), Seen::Shown(1), Seen::Shown(2)]
    );
    let (_, plays) = &rig.loads[0];
    assert_eq!(attempts(plays), [1, 2]);
    assert_eq!(plays[1].end, PlayEnd::Completed);
}

/// A quit while the chart plays aborts the play into Closing, whose end
/// shows its result, saved ended midway; back on it returns to selection; the window closing
/// during the next chart's play ends the run, with no result.
#[test]
fn quit_shows_the_result_close_ends_the_run() {
    let acts = vec![
        (0, Act::Choose(0)),
        (1_500, Act::Quit),
        (1_100, Act::Back),
        (100, Act::Choose(1)),
        (1_500, Act::Close),
        // Never reached: the run has ended.
        (100, Act::Choose(0)),
    ];
    let (rig, events, ran) = run(Refusal::Missing, acts, |_| {});
    ran.unwrap();
    assert!(rig.violations.is_empty(), "{:?}", rig.violations);
    assert_eq!(
        rig.seen,
        [
            Seen::Select,
            Seen::Load(0),
            Seen::Shown(1),
            Seen::Select,
            Seen::Load(1)
        ]
    );
    for r in rig.reports() {
        assert_eq!(r.end, PlayEnd::Aborted(AbortCause::Quit));
        let status = r.record.as_ref().unwrap().status;
        assert_eq!(status.end, replay::EndStatus::EndedMidway);
    }
    assert_eq!(rig.reports().count(), 2);
    assert_eq!(
        events.count(|e| matches!(e, SessionEvent::Result { .. })),
        1
    );
    assert_eq!(rig.next, 5);
}

/// Chart A's play completes about 2.7 s after its choice; its tail lasts
/// at least the rig's 2 s of audio, and a full play's holds until 5 s
/// past its last note's end (design.md "Play Lifecycle", Audio tail), so
/// 3.5 s after the choice falls in the tail.
const IN_THE_TAIL: i64 = 3_500;

/// The quit key once the play is complete skips its audio tail to the
/// result, whose audio stops there and whose record is saved complete;
/// the quit key on that result then returns to selection (design.md
/// "Audio tail").
#[test]
fn quit_in_the_tail_skips_to_the_result() {
    let acts = vec![
        (0, Act::Choose(0)),
        (IN_THE_TAIL, Act::Quit),
        (1_500, Act::Quit),
        (500, Act::Choose(1)),
        (11_000, Act::Close),
    ];
    let (rig, events, ran) = run(Refusal::Missing, acts, |r| r.tail_waits = 2_000);
    ran.unwrap();
    assert!(rig.violations.is_empty(), "{:?}", rig.violations);
    assert_eq!(
        rig.seen,
        [
            Seen::Select,
            Seen::Load(0),
            Seen::Shown(1),
            Seen::Select,
            Seen::Load(1),
            Seen::Shown(1),
        ]
    );
    let one = &rig.loads[0].1[0];
    assert_eq!(one.end, PlayEnd::Completed);
    assert!(one.tail_skipped);
    assert_eq!(one.tail_cut, None);
    assert!(matches!(one.saved, Some(Ok(_))), "{:?}", one.saved);
    let status = one.record.as_ref().unwrap().status;
    assert_eq!(status.end, replay::EndStatus::PlayedToEnd);
    // Chart B's tail ran to its end; only the skip stopped the audio.
    assert!(!rig.loads[1].1[0].tail_skipped);
    assert_eq!(rig.cancels, 1);
    assert!(events.all().contains(&SessionEvent::Result { attempt: 1 }));
}

/// Before the play is complete the quit key aborts it: in its READY state it
/// returns to selection with no result; while the chart plays it closes
/// the play and then shows its result, which back leaves for selection.
#[test]
fn quit_before_completion_leaves_or_shows_the_result() {
    for (at, result) in [(300, false), (1_500, true)] {
        let mut acts = vec![(0, Act::Choose(0)), (at, Act::Quit)];
        let mut seen = vec![Seen::Select, Seen::Load(0)];
        if result {
            acts.push((1_100, Act::Back));
            seen.push(Seen::Shown(1));
        }
        acts.extend([(100, Act::Choose(1)), (4_000, Act::Close)]);
        seen.extend([Seen::Select, Seen::Load(1)]);
        let (rig, _, ran) = run(Refusal::Missing, acts, |r| r.tail_waits = 2_000);
        ran.unwrap();
        assert!(rig.violations.is_empty(), "{at}: {:?}", rig.violations);
        assert_eq!(rig.seen, seen, "{at}");
        let one = &rig.loads[0].1[0];
        assert_eq!(one.end, PlayEnd::Aborted(AbortCause::Quit), "{at}");
        assert!(!one.tail_skipped, "{at}");
    }
}

/// Retry in the tail still retries, with no result between.
#[test]
fn retry_in_the_tail_retries() {
    let acts = vec![
        (0, Act::Choose(0)),
        (IN_THE_TAIL, Act::Retry),
        (10_000, Act::Close),
    ];
    let (rig, _, ran) = run(Refusal::Missing, acts, |r| r.tail_waits = 2_000);
    ran.unwrap();
    assert!(rig.violations.is_empty(), "{:?}", rig.violations);
    assert_eq!(rig.seen, [Seen::Select, Seen::Load(0), Seen::Shown(2)]);
    let one = &rig.loads[0].1[0];
    assert_eq!(
        (one.end, one.tail_cut, one.tail_skipped),
        (PlayEnd::Completed, Some(AbortCause::Retry), false)
    );
}

/// Closing the window in the tail ends the run, with no result.
#[test]
fn close_in_the_tail_ends_the_run() {
    let acts = vec![
        (0, Act::Choose(0)),
        (IN_THE_TAIL, Act::Close),
        // Never reached: the run has ended.
        (100, Act::Choose(1)),
    ];
    let (rig, _, ran) = run(Refusal::Missing, acts, |r| r.tail_waits = 2_000);
    ran.unwrap();
    assert!(rig.violations.is_empty(), "{:?}", rig.violations);
    assert_eq!(rig.seen, [Seen::Select, Seen::Load(0)]);
    let one = &rig.loads[0].1[0];
    assert_eq!(
        (one.end, one.tail_cut, one.tail_skipped),
        (PlayEnd::Completed, Some(AbortCause::Quit), false)
    );
    assert_eq!(rig.next, 2);
}

/// Autoplay follows the same rule: the quit key in its tail skips to the
/// result.
#[cfg(feature = "dev-tools")]
#[test]
fn autoplay_quit_in_the_tail_skips_to_the_result() {
    let acts = vec![
        (0, Act::Choose(0)),
        (IN_THE_TAIL, Act::Quit),
        (1_500, Act::Quit),
        (100, Act::Close),
    ];
    let (rig, _, ran) = run(Refusal::Missing, acts, |r| {
        r.autoplay = vec![0];
        r.tail_waits = 2_000;
    });
    ran.unwrap();
    assert!(rig.violations.is_empty(), "{:?}", rig.violations);
    assert_eq!(
        rig.seen,
        [Seen::Select, Seen::Load(0), Seen::Shown(1), Seen::Select]
    );
    let one = &rig.loads[0].1[0];
    assert_eq!((one.end, one.tail_skipped), (PlayEnd::Completed, true));
    assert_eq!(rig.cancels, 1);
}

/// Commands of a chart or a result do nothing in selection, and none is
/// kept for the chart chosen next.
#[test]
fn commands_in_selection_are_ignored() {
    let acts = vec![
        (0, Act::Retry),
        (0, Act::Back),
        (0, Act::Quit),
        (0, Act::Next),
        (0, Act::Prev),
        (100, Act::Choose(0)),
        (9_000, Act::Close),
    ];
    let (rig, _, ran) = run(Refusal::Missing, acts, |_| {});
    ran.unwrap();
    assert!(rig.violations.is_empty(), "{:?}", rig.violations);
    assert_eq!(rig.seen, [Seen::Select, Seen::Load(0), Seen::Shown(1)]);
    assert_eq!(rig.reports().next().unwrap().end, PlayEnd::Completed);
}

/// A preset switch on the result changes neither the scene nor the play
/// preset: the retry after it plays under the same preset.
#[test]
fn preset_switch_keeps_the_result_and_the_play_preset() {
    let acts = vec![
        (0, Act::Choose(0)),
        (9_000, Act::Next),
        (100, Act::Prev),
        (100, Act::Next),
        (100, Act::Retry),
        (9_000, Act::Close),
    ];
    let (rig, _, ran) = run(Refusal::Missing, acts, |_| {});
    ran.unwrap();
    assert_eq!(
        rig.seen,
        [Seen::Select, Seen::Load(0), Seen::Shown(1), Seen::Shown(2)]
    );
    let (_, plays) = &rig.loads[0];
    assert_eq!(attempts(plays), [1, 2]);
    assert_eq!(plays[0].preset, plays[1].preset);
}

/// The tapestry preset's next and previous preset steps.
const NEXT: Act = Act::Preset(PresetStep::Next);
const PREV: Act = Act::Preset(PresetStep::Prev);

/// The preset each play of each load used, by load.
fn presets_played(rig: &Headless) -> Vec<Vec<String>> {
    rig.loads
        .iter()
        .map(|(_, r)| r.iter().map(|r| r.preset.id.clone()).collect())
        .collect()
}

/// A step on the select screen chooses the next chart's preset: from
/// tapestry, Next chooses beatoraja-style, which selection is shown and
/// the chart's play and its retry use, and which their records carry.
#[test]
fn a_select_step_sets_the_next_plays_preset() {
    let acts = vec![
        (0, NEXT),
        (100, Act::Choose(0)),
        (4_000, Act::Retry),
        (4_000, Act::Close),
    ];
    let dir = tempfile::tempdir().unwrap();
    let mut app = app(dir.path(), Refusal::Missing, &Events::default());
    let mut rig = Headless::new(dir.path(), Refusal::Missing, acts);
    app.run(&mut rig).unwrap();
    assert!(rig.violations.is_empty(), "{:?}", rig.violations);
    assert_eq!(rig.chosen_names, ["tapestry", "beatoraja-style"]);
    assert_eq!(
        presets_played(&rig),
        [["beatoraja-style", "beatoraja-style"]]
    );
    let hash = replay::preset_hash(&rules::beatoraja_style());
    for r in rig.reports() {
        assert_eq!(r.preset, rules::beatoraja_style());
        assert_eq!(r.record.as_ref().unwrap().preset.sha256, hash);
    }
    assert_eq!(app.shelf().unwrap().chosen_name(), "beatoraja-style");
}

/// Steps taken in one batch before a choice apply to the chart it chose,
/// and selection is shown them once; a step queued after the choice is
/// not taken with it, and is dropped with the play's input. Back in
/// selection, a step applies again.
#[test]
fn steps_before_a_choice_in_one_batch_apply_first() {
    // Two steps and Enter, taken at once.
    let acts = vec![
        (0, NEXT),
        (0, NEXT),
        (0, Act::Choose(0)),
        (4_000, Act::Close),
    ];
    let (rig, _, ran) = run(Refusal::Missing, acts, |_| {});
    ran.unwrap();
    assert!(rig.violations.is_empty(), "{:?}", rig.violations);
    assert_eq!(rig.chooses, 1);
    assert_eq!(rig.chosen_names, ["tapestry", "lr2-style"]);
    assert_eq!(presets_played(&rig), [["lr2-style"]]);

    // Enter, then a step: the play keeps tapestry; the step after back
    // chooses the second chart's.
    let acts = vec![
        (0, Act::Choose(0)),
        (0, NEXT),
        (9_000, Act::Back),
        (500, NEXT),
        (100, Act::Choose(1)),
        (9_000, Act::Close),
    ];
    let (rig, _, ran) = run(Refusal::Missing, acts, |_| {});
    ran.unwrap();
    assert!(rig.violations.is_empty(), "{:?}", rig.violations);
    assert_eq!(presets_played(&rig), [["tapestry"], ["beatoraja-style"]]);
}

/// Steps that leave the chosen name as it was still show selection the
/// shelf when their check reloaded the chosen file: `mine` changes, and
/// Next then Prev, at once, come back to it reloaded.
#[test]
fn a_net_unchanged_batch_with_a_reload_still_shows_the_shelf() {
    let edited = CLOCK_START + 100 * MS;
    let acts = vec![(100, NEXT), (0, PREV), (500, Act::Close)];
    let (rig, app, _dir, ran) = run_mine(Refusal::Missing, acts, |r, dir| {
        edit(
            r,
            edited,
            &mine_path(dir),
            game::preset_to_toml(&flat_normal()),
        );
    });
    ran.unwrap();
    // Shown at the entry, then at the steps, before any poll could.
    let [(t0, Ok((r0, None))), (t1, Ok((r1, None)))] = &rig.presets[..] else {
        panic!("{:?}", rig.presets);
    };
    assert_eq!((*t0, *t1), (CLOCK_START, edited));
    assert!(r0 < r1);
    assert_eq!(rig.chosen_names, ["mine", "mine"]);
    assert_eq!(app.shelf().unwrap().chosen(), &mine(flat_normal()));
}

/// The practice of a chart after a step plays its rounds under the chosen
/// preset, which its records carry.
#[test]
fn practice_uses_the_chosen_preset() {
    // From tapestry, the previous preset wraps to lr2-style.
    let mut acts = vec![(0, PREV), (100, Act::Practice(P))];
    acts.extend(to_start(0));
    acts.extend([
        (10, Act::Page(PracticeInput::Confirm)),
        (3_000, Act::Quit),
        (500, Act::Page(PracticeInput::Back)),
        (500, Act::Close),
    ]);
    let (rig, _, ran) = run(Refusal::Missing, acts, |_| {});
    ran.unwrap();
    assert!(rig.violations.is_empty(), "{:?}", rig.violations);
    let [(P, rounds)] = &rig.loads[..] else {
        panic!("{:?}", rig.seen);
    };
    let first = &rounds[0];
    assert_eq!(first.preset, rules::lr2_style());
    assert_eq!(
        first.record.as_ref().unwrap().preset.sha256,
        replay::preset_hash(&rules::lr2_style())
    );
}

/// An autoplay session plays under the chosen preset too.
#[cfg(feature = "dev-tools")]
#[test]
fn autoplay_uses_the_chosen_preset() {
    let acts = vec![(0, NEXT), (100, Act::Choose(0)), (4_000, Act::Close)];
    let (rig, _, ran) = run(Refusal::Missing, acts, |r| r.autoplay = vec![0]);
    ran.unwrap();
    assert!(rig.violations.is_empty(), "{:?}", rig.violations);
    assert_eq!(rig.configured, [0]);
    assert_eq!(presets_played(&rig), [["beatoraja-style"]]);
}

/// A shelf that cannot open (its preset names no file) refuses a chart;
/// a step opens it on the default, beatoraja-style, and the refusal is
/// over: selection built again does not show it, and the chart plays.
#[test]
fn a_step_recovers_a_shelf_that_cannot_open() {
    let acts = vec![
        (0, Act::Choose(0)),
        (100, PREV),
        (100, Act::Choose(0)),
        (9_000, Act::Close),
    ];
    let dir = tempfile::tempdir().unwrap();
    let mut app = app_named(dir.path(), Refusal::Missing, "gone", &Events::default());
    let mut rig = Headless::new(dir.path(), Refusal::Missing, acts);
    rig.screen_fails_at = CLOCK_START + 150 * MS;
    app.run(&mut rig).unwrap();
    assert!(rig.violations.is_empty(), "{:?}", rig.violations);
    assert_eq!(rig.refusals, ["preset"]);
    assert_eq!(
        rig.seen,
        [
            Seen::Select,
            Seen::Select,
            Seen::Refused(0),
            Seen::Select,
            Seen::Load(0),
            Seen::Shown(1),
        ]
    );
    let errs: Vec<bool> = rig.presets.iter().map(|(_, s)| s.is_err()).collect();
    assert_eq!(&errs[..3], [true, true, false], "{:?}", rig.presets);
    assert_eq!(rig.chosen_names[0], "beatoraja-style");
    assert_eq!(presets_played(&rig), [["beatoraja-style"]]);
}

/// Steps during a play, on its result and on the practice page are not
/// taken; one in selection after them is, once.
#[test]
fn steps_outside_selection_are_ignored() {
    let mut acts = vec![
        (0, Act::Choose(0)),
        // In play, then on the result.
        (500, NEXT),
        (9_000, NEXT),
        (100, Act::Back),
        (500, Act::Practice(0)),
        // On the practice page.
        (100, NEXT),
        (100, Act::Page(PracticeInput::Back)),
    ];
    // In selection: taken.
    acts.extend([(500, NEXT), (100, Act::Choose(1)), (9_000, Act::Close)]);
    let (rig, _, ran) = run(Refusal::Missing, acts, |_| {});
    ran.unwrap();
    assert!(rig.violations.is_empty(), "{:?}", rig.violations);
    assert_eq!(
        rig.seen,
        [
            Seen::Select,
            Seen::Load(0),
            Seen::Shown(1),
            Seen::Select,
            Seen::Practice(None),
            Seen::Select,
            Seen::Load(1),
            Seen::Shown(1),
        ]
    );
    assert_eq!(presets_played(&rig), [["tapestry"], ["beatoraja-style"]]);
}

/// An input thread that fails while selection shows ends the run with its
/// cause before anything is loaded.
#[test]
fn input_failure_in_selection_ends_the_run() {
    let acts = vec![(1_000, Act::Choose(0)), (4_000, Act::Close)];
    let (rig, _, ran) = run(Refusal::Missing, acts, |r| {
        r.input_fails_at = CLOCK_START + 100 * MS;
    });
    assert!(
        matches!(ran, Err(LiveError::Input(InputWaitError::Gone))),
        "{ran:?}"
    );
    assert!(rig.loads.is_empty());
}

/// An input thread that fails during play ends that play, which is saved
/// and shown; the run ends with its cause when the player goes back.
#[test]
fn input_failure_in_play_ends_the_run_after_the_result() {
    let acts = vec![
        (0, Act::Choose(0)),
        (4_000, Act::Back),
        (500, Act::Choose(1)),
    ];
    let (rig, _, ran) = run(Refusal::Missing, acts, |r| {
        r.input_fails_at = CLOCK_START + 1_200 * MS;
    });
    assert!(matches!(ran, Err(LiveError::Input(_))), "{ran:?}");
    assert_eq!(rig.seen, [Seen::Select, Seen::Load(0), Seen::Shown(1)]);
    let r = rig.reports().next().unwrap();
    assert_eq!(r.end, PlayEnd::Aborted(AbortCause::InputFailed));
}

/// The screen fails in selection: it is built again and selection entered
/// anew; one that cannot be built ends the run.
#[test]
fn screen_failure_in_selection_rebuilds_or_ends_the_run() {
    let acts = vec![(500, Act::Choose(0)), (9_000, Act::Close)];
    let (rig, events, ran) = run(Refusal::Missing, acts.clone(), |r| {
        r.screen_fails_at = CLOCK_START + 100 * MS;
    });
    ran.unwrap();
    assert_eq!(
        rig.seen,
        [Seen::Select, Seen::Select, Seen::Load(0), Seen::Shown(1)]
    );
    assert_eq!(events.count(|e| *e == SessionEvent::Select), 2);

    let (rig, _, ran) = run(Refusal::Missing, acts, |r| {
        r.screen_fails_at = CLOCK_START + 100 * MS;
        r.prepare_fails_from = 1;
    });
    assert!(
        matches!(ran, Err(LiveError::Screen(SurfaceLost))),
        "{ran:?}"
    );
    assert!(rig.loads.is_empty());
}

/// Audio that cannot play ends the run; it is not a refusal of the chart.
#[test]
fn audio_failure_ends_the_run() {
    let acts = vec![(0, Act::Choose(0)), (4_000, Act::Close)];
    let (rig, _, ran) = run(Refusal::Missing, acts, |r| r.audio_gone = true);
    assert!(
        matches!(ran, Err(LiveError::Audio(AudioWaitError::Gone))),
        "{ran:?}"
    );
    assert!(rig.refusals.is_empty());
    assert_eq!(rig.starts, 0);
}

/// ST7f: an entry whose wait a run-ending signal ended ends the run before
/// selection's first look, with the signal's cause: an audio output
/// failure as `LiveError::Output`, an input failure as `LiveError::Input`,
/// a close as the run's ordinary end; selection never chooses. An entry
/// that did not end keeps today's contract: an output failure set at the
/// entry is found at the chosen chart's preparation, after selection chose.
#[test]
fn an_entry_a_signal_ended_ends_the_run() {
    for case in ["output", "input", "close"] {
        let acts = vec![(0, Act::Choose(0)), (4_000, Act::Close)];
        let (rig, _, ran) = run(Refusal::Missing, acts, |r| {
            r.entry_ends = vec![1];
            match case {
                "output" => r.output_failed = true,
                "input" => r.input_fails_at = CLOCK_START,
                _ => r.quitting = true,
            }
        });
        match case {
            "output" => assert!(
                matches!(ran, Err(LiveError::Output(audio::OutputError::DeviceLost))),
                "{case}: {ran:?}"
            ),
            "input" => assert!(
                matches!(ran, Err(LiveError::Input(InputWaitError::Gone))),
                "{case}: {ran:?}"
            ),
            _ => assert!(ran.is_ok(), "{case}: {ran:?}"),
        }
        assert_eq!(rig.chose, 0, "{case}");
        assert_eq!(rig.seen, [Seen::Select], "{case}");
    }
    // Not ended: selection chooses, and the chart's preparation finds the
    // failure.
    let acts = vec![(0, Act::Choose(0)), (4_000, Act::Close)];
    let (rig, _, ran) = run(Refusal::Missing, acts, |r| r.output_failed = true);
    assert!(
        matches!(ran, Err(LiveError::Output(audio::OutputError::DeviceLost))),
        "{ran:?}"
    );
    assert!(rig.chose > 0);
    assert_eq!(rig.seen, [Seen::Select, Seen::Load(0)]);
}

/// The window closes while a chart loads: no play opens and the run ends.
#[test]
fn close_while_loading_ends_the_run() {
    let acts = vec![(0, Act::Choose(0)), (4_000, Act::Choose(1))];
    let (rig, _, ran) = run(Refusal::Missing, acts, |r| r.close_in_load = true);
    ran.unwrap();
    assert_eq!(rig.seen, [Seen::Select, Seen::Load(0)]);
    assert_eq!(rig.starts, 0);
    assert!(rig.refused_opens.is_empty());
}

/// A load the rig cancels (the quit key pressed while it loads) leaves the
/// chart before anything more is prepared: no screen preparation or play
/// for it, the quit taken with it, back to selection, where the next
/// chart plays.
#[test]
fn a_cancelled_load_leaves_before_any_preparation() {
    let acts = vec![
        (0, Act::Choose(0)),
        (0, Act::Quit),
        (500, Act::Choose(1)),
        (9_000, Act::Close),
    ];
    let (rig, _, ran) = run(Refusal::Missing, acts, |r| r.cancel_loads = vec![0]);
    ran.unwrap();
    assert!(rig.violations.is_empty(), "{:?}", rig.violations);
    assert_eq!(
        rig.seen,
        [
            Seen::Select,
            Seen::Load(0),
            Seen::Select,
            Seen::Load(1),
            Seen::Shown(1),
        ]
    );
    assert!(!rig.prepared_for.contains(&1), "{:?}", rig.prepared_for);
    let [(0, a), (1, b)] = &rig.loads[..] else {
        panic!("{:?}", rig.seen);
    };
    assert!(a.is_empty());
    assert_eq!(attempts(b), [1]);
}

/// A practice Start whose load is cancelled returns to the practice page
/// before anything more is prepared; the quit that cancelled it does not
/// also leave the page, whose next Start plays.
#[test]
fn a_cancelled_practice_load_returns_to_the_page() {
    let mut acts = vec![(0, Act::Practice(P))];
    acts.extend(to_start(0));
    acts.push((10, Act::Page(PracticeInput::Confirm)));
    acts.push((0, Act::Quit));
    acts.push((500, Act::Page(PracticeInput::Confirm)));
    acts.push((14_000, Act::Close));
    let (rig, _, ran) = run(Refusal::Missing, acts, |r| r.cancel_loads = vec![0]);
    ran.unwrap();
    assert!(rig.violations.is_empty(), "{:?}", rig.violations);
    assert_eq!(
        rig.seen,
        [
            Seen::Select,
            Seen::Practice(None),
            Seen::Load(P),
            Seen::Practice(None),
            Seen::Load(P),
        ]
    );
    // Prepared only for the second Start's rounds.
    assert!(!rig.prepared_for.contains(&1), "{:?}", rig.prepared_for);
    let [(P, cancelled), (P, played)] = &rig.loads[..] else {
        panic!("{:?}", rig.seen);
    };
    assert!(cancelled.is_empty());
    assert!(!played.is_empty());
}

/// Where a load starts: a chart chosen to play, or a practice Start.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Entry {
    Choice,
    Start,
}

/// How long each load takes in [`loading`], and when its event comes.
const LOAD_MS: i64 = 1_000;
const EVENT_MS: i64 = 500;

/// A 1-second load from `entry` of chart A (the choice) or the practice
/// chart (its Start), with `event` half-way through it, then a close long
/// after.
fn loading(
    entry: Entry,
    event: Option<InLoad>,
    setup: impl FnOnce(&mut Headless),
) -> (Headless, Result<(), LiveError<SurfaceLost>>) {
    let acts = match entry {
        Entry::Choice => vec![(0, Act::Choose(0)), (6_000, Act::Close)],
        Entry::Start => {
            let mut acts = vec![(0, Act::Practice(P))];
            acts.extend(to_start(0));
            acts.extend([
                (10, Act::Page(PracticeInput::Confirm)),
                (14_000, Act::Close),
            ]);
            acts
        }
    };
    let (rig, _, ran) = run(Refusal::Missing, acts, |r| {
        r.load_ms = LOAD_MS;
        r.in_load = event.map(|e| (EVENT_MS, e));
        setup(r);
    });
    (rig, ran)
}

/// The chart a load's entry loads.
const fn loaded_chart(entry: Entry) -> usize {
    match entry {
        Entry::Choice => 0,
        Entry::Start => P,
    }
}

/// The play screen's loading state × event table (design.md "Play Lifecycle"),
/// on a slow load from either entry, its page entered at the choice or
/// the Start, before the load:
///
/// | event during the load | a chart chosen to play | a practice Start |
/// |---|---|---|
/// | none (ready) | its READY state replaces the page | the same |
/// | quit key | the load is cancelled; selection | cancelled; the practice page |
/// | close | cancelled; the run ends | the same |
/// | focus loss | nothing: the play opens and completes | the same |
/// | input-thread failure | the run ends with it, before any opening | the same |
/// | audio failure | the run ends with it, before any opening | the same |
/// | screen failure | the play's preparation builds it again; the play runs | the same |
///
/// Refusals are [`refusals_leave_the_loading_page`]'s; a retry loads
/// nothing and shows no page ([`select_play_retry_back_select_again`]). On
/// the select screen a load's events do not arise: its quit key, close
/// and failures are [`commands_in_selection_are_ignored`],
/// [`quit_leaves_the_chart_close_ends_the_run`],
/// [`input_failure_in_selection_ends_the_run`] and
/// [`screen_failure_in_selection_rebuilds_or_ends_the_run`]; focus loss
/// and audio are not looked at there.
#[test]
fn the_loading_page_through_each_event_of_a_load() {
    for entry in [Entry::Choice, Entry::Start] {
        let chart = loaded_chart(entry);
        let back = match entry {
            Entry::Choice => Seen::Select,
            Entry::Start => Seen::Practice(None),
        };
        let mut before = vec![Seen::Select];
        if entry == Entry::Start {
            before.push(Seen::Practice(None));
        }
        before.push(Seen::Load(chart));
        for event in [
            None,
            Some(InLoad::Quit),
            Some(InLoad::Close),
            Some(InLoad::FocusLoss),
            Some(InLoad::InputFails),
            Some(InLoad::AudioFails),
            Some(InLoad::ScreenFails),
        ] {
            let at = format!("{entry:?} {event:?}");
            let (rig, ran) = loading(entry, event, |_| {});
            assert!(rig.violations.is_empty(), "{at}: {:?}", rig.violations);
            // The page was entered once, for the chart, before its load.
            assert_eq!(
                rig.loading_pages.iter().map(|p| p.0).collect::<Vec<_>>(),
                [chart],
                "{at}"
            );
            assert_eq!(rig.seen[..before.len()], before, "{at}: {:?}", rig.seen);
            let after = &rig.seen[before.len()..];
            match event {
                None | Some(InLoad::FocusLoss | InLoad::ScreenFails) => {
                    ran.unwrap();
                    assert_eq!(rig.started_loading.first(), Some(&true), "{at}");
                    let ends: Vec<_> = rig.reports().map(|r| r.end).collect();
                    assert_eq!(ends.first(), Some(&PlayEnd::Completed), "{at}");
                }
                Some(InLoad::Quit) => {
                    ran.unwrap();
                    assert_eq!(after, std::slice::from_ref(&back), "{at}");
                    assert_eq!(rig.starts, 0, "{at}");
                    assert!(rig.prepared_for.is_empty(), "{at}");
                }
                Some(InLoad::Close) => {
                    ran.unwrap();
                    assert!(after.is_empty(), "{at}: {:?}", rig.seen);
                    assert_eq!(rig.starts, 0, "{at}");
                    assert!(rig.prepared_for.is_empty(), "{at}");
                }
                Some(InLoad::InputFails) => {
                    assert!(matches!(ran, Err(LiveError::Input(_))), "{at}: {ran:?}");
                    assert_eq!(rig.starts, 0, "{at}");
                }
                Some(InLoad::AudioFails) => {
                    assert!(
                        matches!(ran, Err(LiveError::Audio(AudioWaitError::Gone))),
                        "{at}: {ran:?}"
                    );
                    assert_eq!(rig.starts, 0, "{at}");
                }
                Some(InLoad::OutputFails) => unreachable!("not in this table"),
            }
            if event == Some(InLoad::ScreenFails) {
                assert!(!rig.prepared_for.is_empty(), "{at}");
            }
            // The page is left for the play or the way back; only a run
            // that ends during the load ends on it.
            let ended = matches!(
                event,
                Some(InLoad::Close | InLoad::InputFails | InLoad::AudioFails)
            );
            assert_eq!(rig.loading.is_some(), ended, "{at}");
        }
    }
}

/// The flow ends the loading state after the play's preparation and
/// before recording opens, at every play, a retry's too (with nothing to
/// end); a screen that does not confirm it ends the run, as a failed
/// preparation does, and recording never opens.
#[test]
fn recording_opens_only_once_the_loading_state_ended() {
    let acts = vec![
        (0, Act::Choose(0)),
        (4_000, Act::Retry),
        (4_000, Act::Close),
    ];
    let (rig, _, ran) = run(Refusal::Missing, acts, |_| {});
    ran.unwrap();
    assert_eq!(rig.loading_ended, [Some(0), None]);
    assert_eq!(rig.opens, 2);
    // Each play's attempt is committed before its loading state ends, the
    // retry's with no loading state.
    let one = ["attempt", "commit", "end loading", "open"];
    assert_eq!(rig.order, [one, one].concat());
    assert_eq!(rig.committed, [Some(0), None]);

    let acts = vec![(0, Act::Choose(0)), (4_000, Act::Close)];
    let (rig, _, ran) = run(Refusal::Missing, acts, |r| r.loading_end_fails = true);
    assert!(
        matches!(ran, Err(LiveError::Screen(SurfaceLost))),
        "{ran:?}"
    );
    assert_eq!(rig.loading_ended, [Some(0)]);
    assert_eq!(rig.opens, 0);
    assert_eq!(rig.starts, 0);
    assert_eq!(rig.order, ["attempt", "commit", "end loading"]);
}

/// A refused load leaves its loading state for where the chart was chosen,
/// with the reason: selection for a chart file that cannot be read, a bank
/// that does not load and a play the logic step refuses at its opening;
/// the practice page for a round whose restore is refused at its opening.
#[test]
fn refusals_leave_the_loading_page() {
    for (refusal, kind, seen) in [
        (
            Refusal::Missing,
            "io",
            vec![Seen::Select, Seen::Select, Seen::Refused(2)],
        ),
        (
            Refusal::Bank,
            "bank",
            vec![Seen::Select, Seen::Select, Seen::Refused(2)],
        ),
        (
            Refusal::Silent,
            "no notes",
            vec![Seen::Select, Seen::Load(2), Seen::Select, Seen::Refused(2)],
        ),
    ] {
        let acts = vec![(0, Act::Choose(2)), (3_000, Act::Close)];
        let (rig, _, ran) = run(refusal, acts, |r| r.load_ms = LOAD_MS);
        ran.unwrap();
        assert!(rig.violations.is_empty(), "{kind}: {:?}", rig.violations);
        assert_eq!(rig.refusals, [kind]);
        assert_eq!(rig.seen, seen, "{kind}");
        assert_eq!(rig.loading_pages.len(), 1, "{kind}");
        assert_eq!(rig.loading, None, "{kind}");
    }
    let (rig, _) = loading(Entry::Start, None, |r| r.restore_fails = 1);
    assert!(rig.violations.is_empty(), "{:?}", rig.violations);
    assert_eq!(
        rig.loading_pages.iter().map(|p| p.0).collect::<Vec<_>>(),
        [P]
    );
    let n = notices(&rig);
    assert!(
        n.get(1)
            .cloned()
            .flatten()
            .is_some_and(|n| n.contains("restore")),
        "{n:?}"
    );
    assert_eq!(rig.loading, None);
    assert_eq!(rig.starts, 0);
}

/// The user preset `mine`'s file in `dir`.
fn mine_path(dir: &Path) -> PathBuf {
    dir.join("presets").join("mine.toml")
}

/// The tapestry preset named `mine`, as `presets/mine.toml` loads it.
fn mine(preset: rules::RulePreset) -> rules::RulePreset {
    rules::RulePreset {
        id: "mine".to_owned(),
        ..preset
    }
}

/// The tapestry preset whose normal gauge gains nothing on a PERFECT.
fn flat_normal() -> rules::RulePreset {
    let mut p = rules::tapestry();
    p.gauges[0].change.perfect = rules::GaugeDelta::Fixed(rules::GaugeValue(0));
    p
}

/// Runs the flow over `acts` with the user preset `mine`, holding the
/// tapestry preset's rules, chosen; also the app, for its shelf, and the
/// data root, for the files.
fn run_mine(
    refusal: Refusal,
    acts: Vec<(i64, Act)>,
    setup: impl FnOnce(&mut Headless, &Path),
) -> (
    Headless,
    App,
    tempfile::TempDir,
    Result<(), LiveError<SurfaceLost>>,
) {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("presets")).unwrap();
    // Refused as a preset: the file never loads.
    let text = if refusal == Refusal::Preset {
        "not a preset".to_owned()
    } else {
        game::preset_to_toml(&rules::tapestry())
    };
    std::fs::write(mine_path(dir.path()), text).unwrap();
    let mut app = app_named(dir.path(), refusal, "mine", &Events::default());
    let mut rig = Headless::new(dir.path(), refusal, acts);
    setup(&mut rig, dir.path());
    let ran = app.run(&mut rig);
    (rig, app, dir, ran)
}

/// An edit of `path` to `text` at clock time `at`.
fn edit(rig: &mut Headless, at: i64, path: &Path, text: String) {
    let path = path.to_owned();
    rig.edits
        .push((at, Box::new(move || common::rewrite(&path, &text))));
}

/// The chosen preset's file changes, then breaks, while selection shows:
/// each is seen at the next poll, within one poll interval, and selection
/// is shown the shelf's new state, then the file's error.
#[test]
fn select_screen_polls_the_shelf() {
    let (changed, broken) = (CLOCK_START + 500 * MS, CLOCK_START + 1_500 * MS);
    let (rig, app, dir, ran) = run_mine(Refusal::Missing, vec![(3_000, Act::Close)], |r, dir| {
        edit(
            r,
            changed,
            &mine_path(dir),
            game::preset_to_toml(&flat_normal()),
        );
        edit(r, broken, &mine_path(dir), "windows = [".to_owned());
    });
    ran.unwrap();
    let within = |t: i64, from: i64| (from..=from + game::POLL_INTERVAL.0).contains(&t);
    let [
        (t0, Ok((r0, None))),
        (t1, Ok((r1, None))),
        (t2, Ok((r2, Some(e)))),
    ] = &rig.presets[..]
    else {
        panic!("{:?}", rig.presets);
    };
    assert_eq!(*t0, CLOCK_START);
    assert!(within(*t1, changed), "{t1}");
    assert!(within(*t2, broken), "{t2}");
    assert!(r0 < r1 && r1 < r2, "{r0} {r1} {r2}");
    assert_eq!(e.path, mine_path(dir.path()));
    // The reload is chosen; the broken file leaves it in use.
    let shelf = app.shelf().unwrap();
    assert_eq!(shelf.chosen(), &mine(flat_normal()));
    assert_eq!(shelf.chosen_error(), Some(e));
}

/// Chart A plays under `mine`; back in selection, `mine.toml` breaks, and
/// chart B, chosen next, plays the last good `mine`, its first report
/// naming the error. Fixing the file clears the error selection shows.
#[test]
fn shelf_survives_returning_to_select() {
    let acts = vec![
        (0, Act::Choose(0)),
        (9_000, Act::Back),
        (1_000, Act::Choose(1)),
        (9_000, Act::Back),
        (1_000, Act::Close),
    ];
    let (broken, fixed) = (CLOCK_START + 9_500 * MS, CLOCK_START + 19_500 * MS);
    let (rig, app, dir, ran) = run_mine(Refusal::Missing, acts, |r, dir| {
        edit(r, broken, &mine_path(dir), "windows = [".to_owned());
        edit(
            r,
            fixed,
            &mine_path(dir),
            game::preset_to_toml(&rules::tapestry()),
        );
    });
    ran.unwrap();
    assert!(rig.violations.is_empty(), "{:?}", rig.violations);
    let [(0, a), (1, b)] = &rig.loads[..] else {
        panic!("{:?}", rig.seen);
    };
    let good = replay::preset_hash(&mine(rules::tapestry()));
    assert_eq!(a[0].record.as_ref().unwrap().preset.sha256, good);
    assert_eq!(a[0].reload_error, None);
    assert_eq!(b[0].record.as_ref().unwrap().preset.sha256, good);
    let e = b[0].reload_error.as_ref().unwrap();
    assert_eq!(e.path, mine_path(dir.path()));
    // Selection was shown the error, then its recovery.
    let errors: Vec<bool> = rig
        .presets
        .iter()
        .map(|(_, s)| s.as_ref().unwrap().1.is_some())
        .collect();
    let first_error = errors.iter().position(|&e| e).unwrap();
    assert!(errors[first_error..].contains(&false), "{errors:?}");
    assert!(!errors.last().unwrap());
    assert_eq!(app.shelf().unwrap().chosen_error(), None);
}

/// However a chart ends, the run's shelf comes back as it was lent: a
/// chart-load refusal, a bank refusal, a logic refusal, a close before
/// recording opens, a quit mid-play, and a fatal screen failure. Before the
/// chart, `mine` reloaded (a revision past 0) and then broke, so the shelf
/// holds the last good `mine` with its error, which a shelf opened again
/// would not: it would refuse to open.
#[test]
fn shelf_returns_on_every_outcome() {
    type Setup = fn(&mut Headless);
    type Check = fn(&Headless, &Result<(), LiveError<SurfaceLost>>) -> bool;
    let none: Setup = |_| {};
    let refused: fn(&'static str) -> Check = |kind| match kind {
        "io" => |r, ran| ran.is_ok() && r.refusals == ["io"],
        "bank" => |r, ran| ran.is_ok() && r.refusals == ["bank"],
        _ => |r, ran| ran.is_ok() && r.refusals == ["no notes"],
    };
    let cases: [(&str, Refusal, Act, Setup, Check); 6] = [
        (
            "load refusal",
            Refusal::Missing,
            Act::Choose(2),
            none,
            refused("io"),
        ),
        (
            "bank refusal",
            Refusal::Bank,
            Act::Choose(2),
            none,
            refused("bank"),
        ),
        (
            "logic refusal",
            Refusal::Silent,
            Act::Choose(2),
            none,
            refused("no notes"),
        ),
        (
            "close before recording",
            Refusal::Missing,
            Act::Choose(0),
            |r| r.close_in_load = true,
            |r, ran| ran.is_ok() && r.loads.len() == 1 && r.starts == 0,
        ),
        (
            "quit mid-play",
            Refusal::Missing,
            Act::Choose(0),
            |r| r.acts.insert(1, (1_500, Act::Quit)),
            |r, ran| {
                ran.is_ok()
                    && r.reports().map(|p| p.end).collect::<Vec<_>>()
                        == [PlayEnd::Aborted(AbortCause::Quit)]
            },
        ),
        (
            "fatal screen failure",
            Refusal::Missing,
            Act::Choose(0),
            |r| {
                r.screen_fails_at = CLOCK_START + 2_200 * MS;
                r.prepare_fails_from = 2;
            },
            |r, ran| {
                matches!(ran, Err(LiveError::Screen(_)))
                    && r.reports().map(|p| p.end).collect::<Vec<_>>()
                        == [PlayEnd::Aborted(AbortCause::ScreenFailed)]
            },
        ),
    ];
    let (reloaded, broken) = (CLOCK_START + 100 * MS, CLOCK_START + 400 * MS);
    for (name, refusal, choose, setup, happened) in cases {
        let acts = vec![(700, choose), (10_000, Act::Close)];
        let (rig, app, dir, ran) = run_mine(refusal, acts, |r, dir| {
            edit(
                r,
                reloaded,
                &mine_path(dir),
                game::preset_to_toml(&flat_normal()),
            );
            edit(r, broken, &mine_path(dir), "windows = [".to_owned());
            setup(r);
        });
        assert!(happened(&rig, &ran), "{name}: {ran:?} {:?}", rig.seen);
        // What selection was shown last before the choice.
        let Some((_, Ok((revision, Some(error))))) = rig
            .presets
            .iter()
            .rev()
            .find(|(at, _)| *at < CLOCK_START + 700 * MS)
            .cloned()
        else {
            panic!("{name}: {:?}", rig.presets);
        };
        assert!(revision >= 2, "{name}: {revision}");
        assert_eq!(error.path, mine_path(dir.path()), "{name}");
        let shelf = app.shelf().unwrap_or_else(|e| panic!("{name}: {e:?}"));
        assert_eq!(shelf.revision(), revision, "{name}");
        assert_eq!(shelf.chosen(), &mine(flat_normal()), "{name}");
        assert_eq!(shelf.chosen_error(), Some(&error), "{name}");
    }
}

/// A chosen preset that never loaded refuses the chart with its error;
/// once the file is fixed, the next poll opens the shelf, selection is
/// shown it, and the refusal is over: a selection built again after a
/// screen failure does not show it again, and the next chart plays.
#[test]
fn unloadable_chosen_preset_refuses_then_heals_on_select() {
    let acts = vec![
        (0, Act::Choose(2)),
        (500, Act::Choose(0)),
        (9_000, Act::Close),
    ];
    let (rig, _, ran) = run(Refusal::Preset, acts, |r| {
        r.screen_fails_at = CLOCK_START + 300 * MS;
    });
    ran.unwrap();
    assert_eq!(rig.refusals, ["preset"]);
    assert_eq!(
        rig.seen,
        [
            Seen::Select,
            Seen::Select,
            Seen::Refused(2),
            Seen::Select,
            Seen::Load(0),
            Seen::Shown(1),
        ]
    );
    let errs: Vec<bool> = rig.presets.iter().map(|(_, s)| s.is_err()).collect();
    assert_eq!(errs, [true, true, false, false], "{:?}", rig.presets);
    // The refusal fixed the file: the next poll, within an interval of
    // the entry, opens it.
    let entered = rig.presets[1].0;
    let healed = rig.presets[2].0;
    assert!(
        healed - entered <= game::POLL_INTERVAL.0,
        "{entered} {healed}"
    );
    let (0, plays) = rig.loads.last().unwrap() else {
        panic!("{:?}", rig.seen);
    };
    assert_eq!(plays[0].preset, mine(rules::tapestry()));
}

/// The select screen's own wake, earlier than the idle wait and the poll
/// deadline, ends the idle wait there; one later than them changes
/// nothing.
#[test]
fn the_select_screens_wake_ends_its_idle_wait() {
    let wake = CLOCK_START + 150 * MS;
    let (rig, _, ran) = run(Refusal::Missing, vec![(1_000, Act::Close)], |r| {
        r.selection_wake = Some(wake);
    });
    ran.unwrap();
    let first = rig.idle_waits.first().copied().unwrap();
    assert_eq!(first, (CLOCK_START, wake), "{:?}", rig.idle_waits);
    let late = CLOCK_START + 10_000 * MS;
    let (rig, _, ran) = run(Refusal::Missing, vec![(1_000, Act::Close)], |r| {
        r.selection_wake = Some(late);
    });
    ran.unwrap();
    let first = rig.idle_waits.first().copied().unwrap();
    assert!(first.1 < late, "{:?}", rig.idle_waits);
}

/// A wake 1 µs before selection's poll deadline does not check; the wait
/// after it ends at the deadline, where the check runs, not an idle wait
/// later. The same holds for a shelf that cannot open yet.
#[test]
fn select_poll_runs_at_its_deadline_after_an_early_wake() {
    // The first poll runs at the entry; the next is due an interval later.
    let deadline = CLOCK_START + game::POLL_INTERVAL.0;
    for refusal in [Refusal::Missing, Refusal::Preset] {
        let (rig, _, _, ran) = run_mine(refusal, vec![(1_000, Act::Close)], |r, dir| {
            edit(
                r,
                deadline - 2,
                &mine_path(dir),
                game::preset_to_toml(&flat_normal()),
            );
            r.edits.push((deadline - 1, Box::new(|| {})));
        });
        ran.unwrap();
        let woke = rig
            .idle_waits
            .iter()
            .find(|&&(at, _)| at == deadline - 1)
            .unwrap_or_else(|| panic!("{refusal:?}: {:?}", rig.idle_waits));
        assert_eq!(woke.1, deadline, "{refusal:?}");
        let [(_, first), (at, Ok(_))] = &rig.presets[..] else {
            panic!("{refusal:?}: {:?}", rig.presets);
        };
        assert_eq!(first.is_err(), refusal == Refusal::Preset);
        assert_eq!(*at, deadline, "{refusal:?}");
    }
}

/// The practice chart's index.
const P: usize = 3;

/// `n` presses of `input` on the practice screen, 10 ms apart.
fn page(input: PracticeInput, n: usize) -> impl Iterator<Item = (i64, Act)> {
    std::iter::repeat_n((10, Act::Page(input)), n)
}

/// The practice page opened on the practice chart, its displayed gauge,
/// normal, set 5 % below its start, then the cursor on Start.
fn gauge_set_below_start() -> Vec<(i64, Act)> {
    use PracticeInput::{Down, Left};
    let mut acts = vec![(0, Act::Practice(P))];
    acts.extend(page(Down, 4));
    acts.extend(page(Left, 5));
    acts.extend(page(Down, 2));
    acts
}

/// From the first row: the speed set `down` steps below 100 %, then the
/// cursor on Start.
fn to_start(down: usize) -> Vec<(i64, Act)> {
    use PracticeInput::{Down, Left};
    let mut acts: Vec<(i64, Act)> = page(Down, 2).collect();
    acts.extend(page(Left, down));
    acts.extend(page(Down, 4));
    acts
}

fn notices(rig: &Headless) -> Vec<Option<String>> {
    rig.seen
        .iter()
        .filter_map(|s| match s {
            Seen::Practice(n) => Some(n.clone()),
            _ => None,
        })
        .collect()
}

/// P on the practice chart opens its screen at 1×; 75 % with repeat on
/// and Start load it at that speed and play round 1 to the end of its
/// ring-out, then round 2 with no result between; the quit key while
/// round 2 plays closes it, and the closed round shows its result and
/// never starts round 3; the result's back returns to the practice
/// screen, and Back to selection. Round 1's record is a section repeat at
/// 15/20, attempt 1.
#[test]
fn practice_screen_repeats_and_quits() {
    let mut acts = vec![(0, Act::Practice(P))];
    acts.extend(to_start(5));
    acts.push((10, Act::Page(PracticeInput::Confirm)));
    // Round 1 runs about 11 s at 75 %: the quit falls inside round 2.
    acts.push((14_000, Act::Quit));
    acts.push((1_500, Act::Back));
    acts.push((500, Act::Page(PracticeInput::Back)));
    acts.push((500, Act::Close));
    let (rig, events, ran) = run(Refusal::Missing, acts, |_| {});
    ran.unwrap();
    assert!(rig.violations.is_empty(), "{:?}", rig.violations);
    assert_eq!(
        rig.seen,
        [
            Seen::Select,
            Seen::Practice(None),
            Seen::Load(P),
            Seen::Shown(2),
            Seen::Practice(None),
            Seen::Select,
        ]
    );
    // P begins the one play state: the Start, round 1 and the automatic
    // round 2 keep it; round 2 goes on to its result, which pauses the
    // turntable before its save, and the page resumes it.
    assert_eq!(rig.turntable, [Tt::Began(1), Tt::Paused(3), Tt::Resumed(4)]);
    assert_eq!(rig.paused_before_save, [1]);
    let speed = Speed::from_twentieths(15).unwrap();
    assert_eq!(rig.speeds, [speed]);
    let [(P, reports)] = &rig.loads[..] else {
        panic!("{:?}", rig.seen);
    };
    assert_eq!(attempts(reports), [1, 2]);
    // Each round's attempt is committed after its restore check and
    // before recording opens; round 2, with no loading state, too.
    let round = ["attempt", "restore", "commit", "end loading", "open"];
    assert_eq!(rig.order, [round, round].concat());
    assert_eq!(rig.committed, [Some(P), None]);
    let first = &reports[0];
    assert_eq!((first.end, first.tail_cut), (PlayEnd::Completed, None));
    let record = first.record.as_ref().unwrap();
    assert!(
        matches!(record.play_type, replay::PlayType::SectionRepeat(_)),
        "{:?}",
        record.play_type
    );
    assert_eq!(record.speed, speed);
    assert!(matches!(first.saved, Some(Ok(_))), "{:?}", first.saved);
    assert!(first.result.as_ref().unwrap().matches_live);
    // Every tap of the chart is a target, and every one was hit.
    let judged = first
        .live
        .iter()
        .filter(|e| matches!(e.kind, JudgeEventKind::Judged { .. }))
        .count();
    assert_eq!(judged, 8);
    assert_eq!(reports[1].end, PlayEnd::Aborted(game::AbortCause::Quit));
    assert_eq!(
        reports[1].closing.map(|c| c.end),
        Some(game::ClosingEnd::RanOut)
    );
    let status = reports[1].record.as_ref().unwrap().status;
    assert_eq!(status.end, replay::EndStatus::EndedMidway);
    // No result between the rounds; round 2's after the quit.
    let results: Vec<SessionEvent> = events
        .all()
        .into_iter()
        .filter(|e| matches!(e, SessionEvent::Result { .. }))
        .collect();
    assert_eq!(results, [SessionEvent::Result { attempt: 2 }]);
    // The model came back as it was left: 75 %, its 1× measures.
    let [entered, back] = &rig.practice_entries[..] else {
        panic!("{:?}", rig.seen);
    };
    assert_eq!(back.speed(), speed);
    assert_eq!(back.measures(), entered.measures());
}

/// The practice chart's page, its cursor on Start at 1×, Start (rounds
/// repeat), then `after`, then the window closed.
fn practice_round(after: &[(i64, Act)]) -> Vec<(i64, Act)> {
    let mut acts = vec![(0, Act::Practice(P))];
    acts.extend(to_start(0));
    acts.push((10, Act::Page(PracticeInput::Confirm)));
    acts.extend_from_slice(after);
    acts.push((500, Act::Close));
    acts
}

/// A retry within a practice session keeps its play state, as the
/// source's practice stays in its play state across rounds
/// (`BMSPlayer.java:740-741, 772-773` at `0.8.9`; docs/stage3.md, offset
/// 1), on each of the flow's retry paths: no play state begins but P's,
/// and a turntable a round's result paused resumes once, for the next
/// round.
#[test]
fn a_practice_retry_keeps_the_play_state() {
    use game::MenuCommand::Retry;
    // The retry during a round ends it and plays the next.
    let (rig, _, ran) = run(
        Refusal::Missing,
        practice_round(&[(500, Act::Retry)]),
        |_| {},
    );
    ran.unwrap();
    assert!(rig.violations.is_empty(), "{:?}", rig.violations);
    let [(P, reports)] = &rig.loads[..] else {
        panic!("{:?}", rig.seen);
    };
    // Round 1 retried, round 2 closed with the window.
    let ends: Vec<PlayEnd> = reports.iter().map(|r| r.end).collect();
    assert_eq!(
        ends,
        [
            PlayEnd::Aborted(AbortCause::Retry),
            PlayEnd::Aborted(AbortCause::Quit)
        ]
    );
    // P began the one play state; the retry resumed once (the clock ran
    // on), and the rounds' return on the close resumed once more.
    assert_eq!(
        rig.turntable,
        [Tt::Began(1), Tt::Resumed(3), Tt::Resumed(3)]
    );
    assert_eq!(rig.resumed_after, [1, 2]);

    // The quit during round 2 shows its result; the retry withdrawing that
    // result's preparation.
    let quit_then_retry = [(14_000, Act::Quit), (1_500, Act::Retry)];
    let (rig, _, ran) = run(Refusal::Missing, practice_round(&quit_then_retry), |r| {
        r.prep_pending = 30_000;
    });
    ran.unwrap();
    assert!(rig.violations.is_empty(), "{:?}", rig.violations);
    assert_eq!(rig.withdrawals, [Some(Retry)], "{:?}", rig.seen);
    assert!(!rig.seen.iter().any(|s| matches!(s, Seen::Shown(_))));
    // Round 1 ran out into round 2 (rounds repeat), round 2's quit went on
    // to its result, whose retry played round 3, closed with the window.
    let ends = |rig: &Headless| -> Vec<PlayEnd> { rig.reports().map(|r| r.end).collect() };
    let quit = PlayEnd::Aborted(AbortCause::Quit);
    assert_eq!(ends(&rig), [PlayEnd::Completed, quit, quit]);
    // P began the one play state; round 2's result paused it once; the
    // retry resumed it once, before round 3 was prepared (2 plays prepared
    // of 3); the rounds' return on the close resumed once more.
    assert_eq!(
        rig.turntable,
        [Tt::Began(1), Tt::Paused(3), Tt::Resumed(3), Tt::Resumed(3)]
    );
    assert_eq!(
        (rig.resumed_after.as_slice(), rig.prepares),
        ([2, 3].as_slice(), 3)
    );

    // The retry the shown result serves.
    let (rig, _, ran) = run(Refusal::Missing, practice_round(&quit_then_retry), |_| {});
    ran.unwrap();
    assert!(rig.violations.is_empty(), "{:?}", rig.violations);
    assert!(rig.withdrawals.is_empty(), "{:?}", rig.withdrawals);
    assert_eq!(
        rig.seen,
        [
            Seen::Select,
            Seen::Practice(None),
            Seen::Load(P),
            Seen::Shown(2)
        ]
    );
    assert_eq!(ends(&rig), [PlayEnd::Completed, quit, quit]);
    // As above, the retry's resume after round 2's result showed.
    assert_eq!(
        rig.turntable,
        [Tt::Began(1), Tt::Paused(3), Tt::Resumed(4), Tt::Resumed(4)]
    );
    assert_eq!(
        (rig.resumed_after.as_slice(), rig.prepares),
        ([2, 3].as_slice(), 3)
    );
}

/// The quit key in a round's READY state, before its section starts (its
/// lead-in, already committed), aborts the round and returns to the
/// practice page with no result and no Closing.
#[test]
fn practice_quit_in_ready_returns_to_the_page() {
    use PracticeInput::{Back, Confirm};
    let mut acts = vec![(0, Act::Practice(0))];
    acts.extend(to_start(0));
    acts.extend([
        (10, Act::Page(Confirm)),
        (500, Act::Quit),
        (500, Act::Page(Back)),
        (500, Act::Close),
    ]);
    let (rig, events, ran) = run(Refusal::Missing, acts, |_| {});
    ran.unwrap();
    assert!(rig.violations.is_empty(), "{:?}", rig.violations);
    assert_eq!(
        rig.seen,
        [
            Seen::Select,
            Seen::Practice(None),
            Seen::Load(0),
            Seen::Practice(None),
            Seen::Select,
        ]
    );
    let [(0, reports)] = &rig.loads[..] else {
        panic!("{:?}", rig.seen);
    };
    let [round] = &reports[..] else {
        panic!("{} rounds", reports.len());
    };
    assert_eq!(round.end, PlayEnd::Aborted(AbortCause::Quit));
    assert_eq!(round.closing, None);
    assert_eq!(
        events.count(|e| matches!(e, SessionEvent::Result { .. })),
        0
    );
    // P begins the play state; the Start and the aborted round keep it,
    // and the return to the page resumes nothing paused.
    assert_eq!(rig.turntable, [Tt::Began(1), Tt::Resumed(3)]);
}

/// Every Start loads the chart, at an unchanged speed too: a first entry
/// at 100 % loads, a second Start loads again, and practicing A then B
/// at the same speed loads B.
#[test]
fn start_always_loads_the_current_chart() {
    use PracticeInput::{Back, Confirm};
    // Each quit falls while a round plays: it closes the round, its
    // result shows, and back returns to the page.
    let mut acts = vec![(0, Act::Practice(0))];
    acts.extend(to_start(0));
    acts.extend([
        (10, Act::Page(Confirm)),
        (3_000, Act::Quit),
        (1_100, Act::Back),
        (500, Act::Page(Confirm)),
        (3_000, Act::Quit),
        (1_100, Act::Back),
        (500, Act::Page(Back)),
        (500, Act::Practice(1)),
    ]);
    acts.extend(to_start(0));
    acts.extend([
        (10, Act::Page(Confirm)),
        (3_000, Act::Quit),
        (1_100, Act::Back),
        (500, Act::Page(Back)),
        (500, Act::Close),
    ]);
    let (rig, _events, ran) = run(Refusal::Missing, acts, |_| {});
    ran.unwrap();
    assert!(rig.violations.is_empty(), "{:?}", rig.violations);
    let loads: Vec<&Seen> = rig
        .seen
        .iter()
        .filter(|s| matches!(s, Seen::Load(_)))
        .collect();
    assert_eq!(loads, [&Seen::Load(0), &Seen::Load(0), &Seen::Load(1)]);
    assert_eq!(rig.speeds, [Speed::NORMAL; 3]);
}

/// A Start refused for its restore, for a section without targets, and
/// for the logic step's refusal at the opening each leave the player on
/// the practice screen with the reason, entered again; a practice in an
/// autoplay session is refused on the select screen.
#[test]
fn practice_refusals_stay_on_the_practice_screen() {
    use PracticeInput::{Back, Confirm, Down, Left, Up};
    // The restore refused, then measure 1 alone, which has no targets.
    let mut acts = vec![(0, Act::Practice(P))];
    acts.extend(to_start(0));
    acts.push((10, Act::Page(Confirm)));
    acts.extend(page(Up, 5));
    acts.extend(page(Left, 10));
    acts.extend(page(Down, 5));
    acts.extend([
        (10, Act::Page(Confirm)),
        (500, Act::Page(Back)),
        (500, Act::Close),
    ]);
    let (rig, events, ran) = run(Refusal::Missing, acts, |rig| rig.restore_fails = 1);
    ran.unwrap();
    assert!(rig.violations.is_empty(), "{:?}", rig.violations);
    let n = notices(&rig);
    assert_eq!(n.len(), 3, "{:?}", rig.seen);
    assert_eq!(n[0], None);
    assert!(n[1].as_deref().unwrap().contains("restore"), "{:?}", n[1]);
    assert!(
        n[2].as_deref().unwrap().contains("no notes to play"),
        "{:?}",
        n[2]
    );
    // The restore was refused after the load and before any opening; the
    // section without targets before any load.
    assert_eq!(rig.seen.iter().filter(|s| **s == Seen::Load(P)).count(), 1);
    assert_eq!(rig.starts, 0);
    assert!(rig.refused_opens.is_empty());
    assert_eq!(events.count(|e| matches!(e, SessionEvent::Start { .. })), 0);
    assert_eq!(rig.seen.last(), Some(&Seen::Select));

    // The logic step refuses the 70-minute chart's round at its opening.
    let mut acts = vec![(0, Act::Practice(2))];
    acts.extend(to_start(0));
    acts.extend([
        (10, Act::Page(Confirm)),
        (500, Act::Page(Back)),
        (500, Act::Close),
    ]);
    let (rig, _events, ran) = run(Refusal::TooLong, acts, |_| {});
    ran.unwrap();
    assert!(rig.violations.is_empty(), "{:?}", rig.violations);
    let n = notices(&rig);
    assert_eq!(n.len(), 2, "{:?}", rig.seen);
    assert!(
        n[1].as_deref().unwrap().contains("too long to record"),
        "{:?}",
        n[1]
    );
    assert_eq!(rig.refused_opens, [2]);
    assert_eq!(rig.starts, 0);
    assert_eq!(rig.seen.last(), Some(&Seen::Select));
}

/// An autoplay session's practice is refused on the select screen, which
/// shows why; the chart's practice screen never opens.
#[cfg(feature = "dev-tools")]
#[test]
fn an_autoplay_practice_is_refused_on_selection() {
    let acts = vec![(0, Act::Practice(P)), (500, Act::Close)];
    let (rig, _events, ran) = run(Refusal::Missing, acts, |rig| rig.autoplay = vec![P]);
    ran.unwrap();
    assert!(rig.violations.is_empty(), "{:?}", rig.violations);
    assert_eq!(rig.seen, [Seen::Select, Seen::Select, Seen::Refused(P)]);
    assert_eq!(rig.refusals, ["autoplay"]);
}

/// Every return to the practice screen enters it again with the model it
/// opened with: after the logic step's refusal at the opening, and after
/// a round's result (repeat off) is left with Back. The model is never
/// built again from the chart at the round's speed.
#[test]
fn every_return_reenters_the_practice_screen() {
    use PracticeInput::{Confirm, Down, Right};
    let mut acts = vec![(0, Act::Practice(P))];
    acts.extend(page(Down, 2));
    acts.extend(page(PracticeInput::Left, 5));
    acts.extend(page(Down, 3));
    // Repeat off.
    acts.push((10, Act::Page(Right)));
    acts.extend(page(Down, 1));
    acts.push((10, Act::Page(Confirm)));
    // Round 1 completes and shows its result.
    acts.push((14_000, Act::Back));
    acts.extend([(500, Act::Page(PracticeInput::Back)), (500, Act::Close)]);
    let (rig, events, ran) = run(Refusal::Missing, acts, |_| {});
    ran.unwrap();
    assert!(rig.violations.is_empty(), "{:?}", rig.violations);
    assert_eq!(
        rig.seen,
        [
            Seen::Select,
            Seen::Practice(None),
            Seen::Load(P),
            Seen::Shown(1),
            Seen::Practice(None),
            Seen::Select,
        ]
    );
    assert_eq!(
        events.count(|e| matches!(e, SessionEvent::Result { .. })),
        1
    );
    let [(P, reports)] = &rig.loads[..] else {
        panic!("{:?}", rig.seen);
    };
    let record = reports[0].record.as_ref().unwrap();
    assert!(
        matches!(record.play_type, replay::PlayType::MidChartStart(_)),
        "{:?}",
        record.play_type
    );
    let [entered, back] = &rig.practice_entries[..] else {
        panic!("{:?}", rig.seen);
    };
    // The 1× measures the screen opened with, and the values left there.
    assert_eq!(back.measures(), entered.measures());
    assert_eq!(back.measures()[1], TimeUs(2_000 * MS));
    assert_eq!(back.speed(), Speed::from_twentieths(15).unwrap());
    assert!(!back.repeat());

    // After a refusal at the opening too.
    let mut acts = vec![(0, Act::Practice(2))];
    acts.extend(to_start(0));
    acts.extend([
        (10, Act::Page(Confirm)),
        (500, Act::Page(PracticeInput::Back)),
        (500, Act::Close),
    ]);
    let (rig, _events, ran) = run(Refusal::TooLong, acts, |_| {});
    ran.unwrap();
    let [entered, back] = &rig.practice_entries[..] else {
        panic!("{:?}", rig.seen);
    };
    assert_eq!(back.measures(), entered.measures());
    assert!(back.notice().is_some());
}

/// A speed change whose chart file changed since the practice screen
/// opened is refused on the screen, with no load and the screen as it was;
/// opening practice again reads the new file and plays.
#[test]
fn a_changed_chart_file_refuses_a_speed_change() {
    use PracticeInput::{Back, Confirm};
    let mut acts = vec![(0, Act::Practice(P))];
    acts.extend(to_start(5));
    acts.extend([
        (10, Act::Page(Confirm)),
        (500, Act::Page(Back)),
        (500, Act::Practice(P)),
    ]);
    acts.extend(to_start(0));
    acts.extend([
        (10, Act::Page(Confirm)),
        (3_000, Act::Quit),
        (500, Act::Page(Back)),
        (500, Act::Close),
    ]);
    let (rig, _events, ran) = run(Refusal::Missing, acts, |rig| {
        let path = rig.paths[P].clone();
        let at = CLOCK_START + 20 * MS;
        rig.edits.push((
            at,
            Box::new(move || {
                std::fs::write(path, format!("{PRACTICE}#00411:01\n")).unwrap();
            }),
        ));
    });
    ran.unwrap();
    assert!(rig.violations.is_empty(), "{:?}", rig.violations);
    let n = notices(&rig);
    assert!(
        n[1].as_deref().unwrap().contains("changed"),
        "{:?}",
        rig.seen
    );
    // The refused Start loaded nothing; the screen kept its 75 %.
    assert_eq!(rig.speeds, [Speed::NORMAL]);
    assert_eq!(
        rig.practice_entries[1].speed(),
        Speed::from_twentieths(15).unwrap()
    );
    // Opened again, the new file's measures 3 and 4 are there.
    let reopened = &rig.practice_entries[2];
    assert_eq!(
        reopened.measures().len(),
        rig.practice_entries[0].measures().len() + 2
    );
    assert_eq!(rig.loads.len(), 1);
}

/// The screen refuses to prepare the chosen chart's attempt: selection
/// shows the refusal with its located reason, nothing opened or started,
/// and selection stays usable: the next chart chosen plays, its attempt
/// numbered 1.
#[test]
fn a_refused_preparation_returns_to_selection_which_stays_usable() {
    let acts = vec![
        (0, Act::Choose(0)),
        (500, Act::Choose(1)),
        (9_000, Act::Close),
    ];
    let (rig, events, ran) = run(Refusal::Missing, acts, |rig| rig.refuse_attempts = 1);
    ran.unwrap();
    assert!(rig.violations.is_empty(), "{:?}", rig.violations);
    assert_eq!(rig.refusals, ["preparation"]);
    assert_eq!(
        rig.seen,
        [
            Seen::Select,
            Seen::Load(0),
            Seen::Select,
            Seen::Refused(0),
            Seen::Load(1),
            Seen::Shown(1),
        ]
    );
    // The refused attempt opened nothing; the next chart's opened once.
    assert_eq!(rig.opens, 1);
    assert_eq!(events.count(|e| matches!(e, SessionEvent::Start { .. })), 1);
    let (1, plays) = rig.loads.last().unwrap() else {
        panic!("{:?}", rig.seen);
    };
    assert_eq!(attempts(plays), [1]);
    assert_eq!(
        rig.attempts.iter().map(|a| a.number).collect::<Vec<_>>(),
        [1, 1]
    );
}

/// A practice Start whose attempt the screen refuses returns to the
/// practice page with the reason as its notice; no round opens.
#[test]
fn a_refused_round_preparation_shows_on_the_practice_page() {
    use PracticeInput::{Back, Confirm};
    let mut acts = vec![(0, Act::Practice(P))];
    acts.extend(to_start(0));
    acts.extend([
        (10, Act::Page(Confirm)),
        (500, Act::Page(Back)),
        (500, Act::Close),
    ]);
    let (rig, events, ran) = run(Refusal::Missing, acts, |rig| rig.refuse_attempts = 1);
    ran.unwrap();
    assert!(rig.violations.is_empty(), "{:?}", rig.violations);
    let n = notices(&rig);
    assert_eq!(n.len(), 2, "{:?}", rig.seen);
    assert!(
        n[1].as_deref()
            .is_some_and(|n| n.contains("skin.json:3: an unknown image")),
        "{n:?}"
    );
    assert_eq!(rig.opens, 0);
    assert_eq!(events.count(|e| matches!(e, SessionEvent::Start { .. })), 0);
    assert_eq!(rig.seen.last(), Some(&Seen::Select));
}

/// A practice Start the play screen is not ready for keeps the practice
/// page with the reason as its notice: no loading state, no load, no
/// attempt. The page's other controls go on (the speed changed after it is
/// the one loaded), and the next Start, once ready, loads and plays.
#[test]
fn a_start_before_the_screen_is_ready_stays_on_the_practice_page() {
    use PracticeInput::{Confirm, Down, Left, Up};
    let mut acts = vec![(0, Act::Practice(P))];
    acts.extend(to_start(0));
    acts.push((10, Act::Page(Confirm)));
    // From Start back to the speed row, one step down, then Start again.
    acts.extend(page(Up, 4));
    acts.extend(page(Left, 1));
    acts.extend(page(Down, 4));
    acts.extend([(10, Act::Page(Confirm)), (4_000, Act::Close)]);
    let (rig, _events, ran) = run(Refusal::Missing, acts, |rig| rig.unready_starts = 1);
    ran.unwrap();
    assert!(rig.violations.is_empty(), "{:?}", rig.violations);
    // Both Starts asked, before any load.
    assert_eq!(rig.start_asks, [0, 0]);
    let n = notices(&rig);
    assert!(
        n.get(1)
            .and_then(Option::as_deref)
            .is_some_and(|n| n.contains("skin.json:3: an unknown image")),
        "{n:?}"
    );
    // Nothing of the refused Start began; the second loaded once, at the
    // speed changed after the refusal.
    assert_eq!(rig.loading_pages.len(), 1, "{:?}", rig.loading_pages);
    assert_eq!(rig.speeds, [Speed::from_twentieths(19).unwrap()]);
    assert_eq!(rig.attempts.len(), 1, "{:?}", rig.seen);
}

/// What fails right after an attempt was prepared, before recording opens.
#[derive(Clone, Copy, Debug)]
enum AfterAttempt {
    Screen,
    Output,
    Input,
}

/// How the preparation a thread failed during ended.
#[derive(Clone, Copy, Debug)]
enum Ended {
    Ready,
    /// The failure stopped it.
    Stopped,
    /// The screen refused the attempt as well.
    Refused,
}

/// An audio or input thread that fails after the attempt was prepared and
/// before recording opens ends the run with its cause: nothing opens, no
/// play starts. So does one that stopped the preparation itself, or that
/// came with the screen's refusal of the attempt, which then shows
/// nowhere, on selection or on the practice page. (A screen lost there is
/// rebuilt by the loading state: `a_screen_lost_after_the_preparation_is_rebuilt`.)
#[test]
fn a_failure_after_the_preparation_opens_nothing() {
    use PracticeInput::Confirm;
    let mut round = vec![(0, Act::Practice(P))];
    round.extend(to_start(0));
    round.extend([(10, Act::Page(Confirm)), (4_000, Act::Close)]);
    let choose = vec![(0, Act::Choose(0)), (4_000, Act::Close)];
    for (after, ended, acts) in [
        (AfterAttempt::Output, Ended::Ready, &choose),
        (AfterAttempt::Input, Ended::Ready, &choose),
        (AfterAttempt::Output, Ended::Stopped, &choose),
        (AfterAttempt::Input, Ended::Stopped, &choose),
        (AfterAttempt::Output, Ended::Refused, &choose),
        (AfterAttempt::Input, Ended::Refused, &choose),
        (AfterAttempt::Output, Ended::Refused, &round),
    ] {
        let (rig, events, ran) = run(Refusal::Missing, acts.clone(), |rig| {
            rig.fails_after_attempt = Some(after);
            rig.cancel_at_failure = matches!(ended, Ended::Stopped);
            rig.refuse_attempts = usize::from(matches!(ended, Ended::Refused));
        });
        assert!(rig.refusals.is_empty(), "{after:?} {ended:?}");
        assert!(
            notices(&rig).iter().all(Option::is_none),
            "{after:?} {ended:?}"
        );
        let cause_seen = match after {
            AfterAttempt::Screen => matches!(ran, Err(LiveError::ScreenLost)),
            AfterAttempt::Output => matches!(ran, Err(LiveError::Output(_))),
            AfterAttempt::Input => matches!(ran, Err(LiveError::Input(_))),
        };
        assert!(cause_seen, "{after:?}: {ran:?}");
        assert_eq!(rig.attempts.len(), 1, "{after:?}");
        assert_eq!(rig.opens, 0, "{after:?}");
        // The failure is seen before the commit: what the preparation
        // readied is discarded and never installed.
        assert_eq!(rig.order, ["attempt", "discard"], "{after:?} {ended:?}");
        assert_eq!(
            events.count(|e| matches!(e, SessionEvent::Start { .. })),
            0,
            "{after:?}"
        );
    }
}

/// A screen lost after the attempt was prepared and before the commit: the
/// loading state rebuilds it and opens the attempt on the rebuilt screen,
/// never on the lost one, and with nothing else failed the play runs.
#[test]
fn a_screen_lost_after_the_preparation_is_rebuilt() {
    let choose = vec![(0, Act::Choose(0)), (4_000, Act::Close)];
    let (rig, _events, ran) = run(Refusal::Missing, choose.clone(), |_| {});
    ran.unwrap();
    let plain = rig.prepares;
    let (rig, _events, ran) = run(Refusal::Missing, choose, |rig| {
        rig.fails_after_attempt = Some(AfterAttempt::Screen);
    });
    ran.unwrap();
    assert_eq!(rig.prepares, plain + 1, "the lost screen was not rebuilt");
    assert_eq!(rig.opens, 1);
    assert_eq!(rig.attempts.len(), 1);
}

/// The first attempt of a chart's load opens out of its loading state
/// only once the loading minimum, the play skin's declared `loadend`, has
/// passed, counted from the loading state's first presented frame: at the play choice, and at a practice
/// Start, whose following round opens with no loading state of its own;
/// each round's attempt carries its play's number.
#[test]
fn the_first_attempt_of_a_load_waits_the_loading_minimum() {
    let choose = vec![(0, Act::Choose(0)), (4_000, Act::Close)];
    let (rig, _events, ran) = run(Refusal::Missing, choose, |rig| rig.loading_minimum = true);
    ran.unwrap();
    let [(_, entered)] = rig.loading_pages[..] else {
        panic!("{:?}", rig.loading_pages);
    };
    assert_eq!(rig.opened_at.len(), 1);
    assert!(
        rig.opened_at[0] - entered >= LOADEND,
        "{:?} from {entered}",
        rig.opened_at
    );

    let mut acts = vec![(0, Act::Practice(P))];
    acts.extend(to_start(5));
    acts.push((10, Act::Page(PracticeInput::Confirm)));
    // Round 1 runs about 11 s at 75 %: the quit falls inside round 2.
    acts.push((15_000, Act::Quit));
    acts.push((1_500, Act::Back));
    acts.push((500, Act::Page(PracticeInput::Back)));
    acts.push((500, Act::Close));
    let (rig, _events, ran) = run(Refusal::Missing, acts, |rig| rig.loading_minimum = true);
    ran.unwrap();
    let [(_, entered)] = rig.loading_pages[..] else {
        panic!("{:?}", rig.loading_pages);
    };
    assert_eq!(rig.opened_at.len(), 2, "two rounds");
    assert!(
        rig.opened_at[0] - entered >= LOADEND,
        "{:?} from {entered}",
        rig.opened_at
    ); // The first round, prepared before its play began, and the second,
    // prepared after, each carry their play's number.
    assert_eq!(
        rig.attempts.iter().map(|a| a.number).collect::<Vec<_>>(),
        [1, 2]
    );
}

/// A chart refused before any play while the audio output has failed ends
/// the run with the output's failure: selection shows no refusal.
#[test]
fn a_refused_chart_never_hides_a_failed_output() {
    let acts = vec![(0, Act::Choose(2)), (4_000, Act::Close)];
    let (rig, _events, ran) = run(Refusal::Missing, acts, |rig| rig.output_failed = true);
    assert!(matches!(ran, Err(LiveError::Output(_))), "{ran:?}");
    assert!(rig.refusals.is_empty(), "{:?}", rig.refusals);
    assert_eq!(rig.opens, 0);
}

/// The play preset is refreshed before the first round too: the preset
/// file edited while the practice page waits, its gauges reordered and one
/// added, is the one the first round's attempt is prepared with and played
/// under, and the initial value set on the page stays with its gauge.
#[test]
fn the_first_round_prepares_with_the_preset_edited_on_the_practice_page() {
    let mut acts = gauge_set_below_start();
    // Start, back from the round's result to the page, and Start again.
    acts.extend([
        (500, Act::Page(PracticeInput::Confirm)),
        (3_000, Act::Quit),
        (1_500, Act::Quit),
        (500, Act::Page(PracticeInput::Confirm)),
        (3_000, Act::Quit),
        (500, Act::Close),
    ]);
    let edited = reordered();
    let file = game::preset_to_toml(&edited);
    let (rig, _app, _dir, ran) = run_mine(Refusal::Missing, acts, |r, dir| {
        // While the page waits, before Start.
        edit(r, CLOCK_START + 300 * MS, &mine_path(dir), file);
    });
    ran.unwrap();
    assert!(rig.violations.is_empty(), "{:?}", rig.violations);
    let first = &rig.attempts[0];
    assert_eq!(first.gauges, edited.gauges);
    let game::AttemptKind::Section(section) = &first.kind else {
        panic!("{:?}", first.kind);
    };
    let displayed = &rules::tapestry().gauges[0];
    let set = rules::GaugeValue(displayed.start.0 - 5 * rules::GaugeValue::PERCENT);
    let expected: Vec<_> = edited
        .gauges
        .iter()
        .map(|g| if g.id == displayed.id { set } else { g.start })
        .collect();
    assert_eq!(section.initial_gauges, expected);
    // A round's notes end at its section's end, at 1×.
    assert_eq!(first.last_note_end, section.end);
    let Some((P, rounds)) = rig.loads.first() else {
        panic!("{:?}", rig.seen);
    };
    assert_eq!(rounds[0].preset, mine(edited.clone()));
    // Back on the page, it shows the gauge set where the edit moved it,
    // with its value, and the next Start plays just that.
    let page = &rig.practice_entries[1];
    let at = edited.gauges.iter().position(|g| g.id == displayed.id);
    assert_eq!(Some(page.gauge()), at);
    assert_eq!(page.gauge_name(), Some(displayed.id.as_str()));
    assert_eq!(page.value(), set);
    let game::AttemptKind::Section(again) = &rig.attempts[1].kind else {
        panic!("{:?}", rig.attempts[1].kind);
    };
    assert_eq!(again.initial_gauges, expected);
}

/// The tapestry preset's gauges reversed, with a copy of its first added
/// at the end under another name and start.
fn reordered() -> rules::RulePreset {
    let mut p = flat_normal();
    let mut extra = p.gauges[0].clone();
    extra.id = "extra".to_owned();
    extra.lamp = 2;
    extra.start = rules::GaugeValue(50 * rules::GaugeValue::PERCENT);
    p.gauges.reverse();
    p.gauges.push(extra);
    p
}

/// When the preset file is rewritten during [`practice_with_edits`].
#[derive(Clone, Copy, Debug)]
enum EditAt {
    /// As the screen preparation numbered so (from 0) begins, before
    /// that play's preset refresh.
    Round(usize),
    /// As the practice page is entered for the time numbered so (from 0).
    Page(usize),
}

/// The practice page's first gauge, normal, set to 15 %, 5 % below its
/// start, then Start, then `after`; the preset file is rewritten with each
/// preset of `edits` at its time, and the practice chart with `chart`
/// first when there is one.
fn practice_with_edits(
    chart: Option<&str>,
    after: Vec<(i64, Act)>,
    edits: Vec<(EditAt, rules::RulePreset)>,
) -> Headless {
    let mut acts = gauge_set_below_start();
    acts.push((500, Act::Page(PracticeInput::Confirm)));
    acts.extend(after);
    let (rig, _app, _dir, ran) = run_mine(Refusal::Missing, acts, |r, dir| {
        if let Some(text) = chart {
            std::fs::write(&r.paths[P], text).unwrap();
        }
        for (at, preset) in edits {
            let (path, text) = (mine_path(dir), game::preset_to_toml(&preset));
            let edit: Box<dyn FnOnce()> = Box::new(move || common::rewrite(&path, &text));
            match at {
                EditAt::Round(n) => r.round_edits.push((n, edit)),
                EditAt::Page(n) => r.page_edits.push((n, edit)),
            }
        }
    });
    ran.unwrap();
    assert!(rig.violations.is_empty(), "{:?}", rig.violations);
    rig
}

/// The section's initial gauges of each attempt.
fn initial_gauges(rig: &Headless) -> Vec<Vec<rules::GaugeValue>> {
    rig.attempts
        .iter()
        .map(|a| match &a.kind {
            game::AttemptKind::Section(s) => s.initial_gauges.clone(),
            other => panic!("{other:?}"),
        })
        .collect()
}

fn pct(n: i64) -> rules::GaugeValue {
    rules::GaugeValue(n * rules::GaugeValue::PERCENT)
}

/// The tapestry preset whose normal gauge accepts nothing below its start.
fn narrowed() -> rules::RulePreset {
    let mut p = rules::tapestry();
    p.gauges[0].min = p.gauges[0].start;
    p
}

/// `preset` with a BAD window of ±3,000 s: within the edge cap at every
/// fixed rank, past it at `#DEFEXRANK 200`.
fn widened(mut preset: rules::RulePreset) -> rules::RulePreset {
    let bad = rules::Window::symmetric(3_000_000_000);
    preset.tables.keys.windows.bad = bad;
    preset.tables.scratch.windows.bad = bad;
    preset.tables.keys.ln_end.bad = bad;
    preset.tables.scratch.ln_end.bad = bad;
    preset
}

/// The practice chart at `#DEFEXRANK 200`.
fn defexrank_200() -> String {
    PRACTICE.replacen('\n', "\n#DEFEXRANK 200\n", 1)
}

const REFUSED_15: &str = "the gauge normal no longer accepts 15%; it starts at 20%";

/// Start again, play into the round, leave its result and the page.
fn start_again() -> Vec<(i64, Act)> {
    vec![
        (500, Act::Page(PracticeInput::Confirm)),
        (3_000, Act::Quit),
        (1_500, Act::Back),
        (500, Act::Page(PracticeInput::Back)),
        (500, Act::Close),
    ]
}

/// A Start's first round whose refreshed preset no longer accepts the
/// value set does not open: its number goes back, the page shows the
/// start with the reset's values, and the next Start plays what it shows.
#[test]
fn a_reset_stops_the_first_round() {
    let rig = practice_with_edits(None, start_again(), vec![(EditAt::Round(0), narrowed())]);
    assert_eq!(rig.opens, 1);
    assert_eq!(notices(&rig)[1].as_deref(), Some(REFUSED_15));
    let page = &rig.practice_entries[1];
    assert_eq!((page.gauge_name(), page.value()), (Some("normal"), pct(20)));
    // The first Start's attempt was prepared at load-ready, before the
    // edit reached its play, and never opened; the next Start's plays the
    // reset value.
    assert_eq!(
        initial_gauges(&rig),
        [[pct(15), pct(100)], [pct(20), pct(100)]]
    );
    // The stopped round's number went back: both are the first.
    assert_eq!(
        rig.attempts.iter().map(|a| a.number).collect::<Vec<_>>(),
        [1, 1]
    );
}

/// A repeated round whose refreshed preset no longer accepts the value set
/// does not open: the rounds end with the reset on the page, which shows
/// the start the next round plays.
#[test]
fn a_reset_stops_the_repeat() {
    let after = vec![(20_000, Act::Page(PracticeInput::Back)), (500, Act::Close)];
    let rig = practice_with_edits(None, after, vec![(EditAt::Round(1), narrowed())]);
    assert_eq!(rig.opens, 1);
    assert_eq!(initial_gauges(&rig), [[pct(15), pct(100)]]);
    assert_eq!(notices(&rig)[1].as_deref(), Some(REFUSED_15));
    let page = &rig.practice_entries[1];
    assert_eq!((page.gauge_name(), page.value()), (Some("normal"), pct(20)));
}

/// A retry whose refreshed preset lost the gauge set does not open: the
/// rounds end with the reset on the page, which shows the gauge at its
/// place, at its start. The gauge's start moved off the 1 % steps first,
/// keeping the value set, which no step back could have reached.
#[test]
fn a_reset_stops_the_retry() {
    let mut odd = rules::tapestry();
    odd.gauges[0].start = rules::GaugeValue(pct(20).0 + pct(1).0 / 2);
    let mut lost = odd.clone();
    lost.gauges.remove(0);
    let after = vec![
        (3_000, Act::Quit),
        (500, Act::Retry),
        (500, Act::Page(PracticeInput::Back)),
        (500, Act::Close),
    ];
    let edits = vec![(EditAt::Round(0), odd), (EditAt::Round(1), lost.clone())];
    let rig = practice_with_edits(None, after, edits);
    assert_eq!(rig.opens, 1);
    assert_eq!(initial_gauges(&rig)[0][0], pct(15));
    let shown = &lost.gauges[0];
    assert_eq!(
        notices(&rig)[1].as_deref(),
        Some("the gauge normal (15%) left the preset; showing survival at 100%")
    );
    let page = &rig.practice_entries[1];
    assert_eq!(
        (page.gauge(), page.gauge_name(), page.value()),
        (0, Some(shown.id.as_str()), shown.start)
    );
}

/// An edit that resets nothing the player set, reordering the gauges and
/// adding one, does not stop the repeat: the next round plays the value
/// set under its gauge, and the page shows it there, with no notice.
#[test]
fn a_sync_only_edit_keeps_the_repeat() {
    let after = vec![
        (14_000, Act::Quit),
        (1_500, Act::Back),
        (500, Act::Page(PracticeInput::Back)),
        (500, Act::Close),
    ];
    let edited = reordered();
    let rig = practice_with_edits(None, after, vec![(EditAt::Round(1), edited.clone())]);
    assert_eq!(rig.opens, 2);
    let at = edited.gauges.iter().position(|g| g.id == "normal").unwrap();
    assert_eq!(initial_gauges(&rig)[1][at], pct(15));
    let page = &rig.practice_entries[1];
    assert_eq!(
        (page.gauge(), page.gauge_name(), page.value()),
        (at, Some("normal"), pct(15))
    );
    assert_eq!(notices(&rig)[1], None);
}

/// A value reset to its start stays reset when the rule is restored
/// before the next Start's round: that round plays the start, and the
/// page shows it, not the value the page held before the reset.
#[test]
fn a_reset_survives_the_rule_restored() {
    let edits = vec![
        (EditAt::Round(0), narrowed()),
        (EditAt::Round(1), rules::tapestry()),
    ];
    let rig = practice_with_edits(None, start_again(), edits);
    assert_eq!(rig.opens, 1);
    // The refused Start prepared the value set; the next Start prepared
    // the reset value, and again, still reset, once the restored rule
    // moved its key before its play began.
    assert_eq!(
        initial_gauges(&rig),
        [
            [pct(15), pct(100)],
            [pct(20), pct(100)],
            [pct(20), pct(100)]
        ]
    );
    let page = &rig.practice_entries[2];
    assert_eq!((page.gauge_name(), page.value()), (Some("normal"), pct(20)));
    assert_eq!(notices(&rig)[2], None);
}

/// A preset the chart's section refuses, repaired while the page waits,
/// is the one the next Start checks and plays.
#[test]
fn a_preset_repaired_on_the_page_plays_at_the_next_start() {
    let edits = vec![
        (EditAt::Round(0), widened(rules::tapestry())),
        (EditAt::Page(1), rules::tapestry()),
    ];
    let rig = practice_with_edits(Some(&defexrank_200()), start_again(), edits);
    let n = notices(&rig);
    assert!(
        n[1].as_deref()
            .is_some_and(|n| n.contains("judgment window")),
        "{n:?}"
    );
    assert_eq!(rig.opens, 1);
    // The refused Start's attempt was prepared before its play found the
    // section refused; the repaired preset's Start plays the same values.
    assert_eq!(
        initial_gauges(&rig),
        [[pct(15), pct(100)], [pct(15), pct(100)]]
    );
    assert_eq!(n[2], None);
}

/// A reset and a section refusal of the same edit are both stated, and the
/// page shows the reset value.
#[test]
fn a_reset_with_a_section_refusal_states_both() {
    let edits = vec![(EditAt::Round(0), widened(narrowed()))];
    let after = vec![(500, Act::Page(PracticeInput::Back)), (500, Act::Close)];
    let rig = practice_with_edits(Some(&defexrank_200()), after, edits);
    assert_eq!(rig.opens, 0);
    assert_eq!(
        notices(&rig)[1].as_deref(),
        Some(
            "the section cannot be evaluated: the chart's rank gives no usable judgment \
             window; the gauge normal no longer accepts 15%; it starts at 20%"
        )
    );
    let page = &rig.practice_entries[1];
    assert_eq!((page.gauge_name(), page.value()), (Some("normal"), pct(20)));
}

/// A set gauge moved by one edit and lost in a later round's: the reset
/// names the gauge now at its place, and the page shows that one.
#[test]
fn a_gauge_moved_then_lost_gives_way_to_the_one_named() {
    let moved = reordered();
    assert_eq!(
        moved
            .gauges
            .iter()
            .map(|g| g.id.as_str())
            .collect::<Vec<_>>(),
        ["survival", "normal", "extra"]
    );
    let mut lost = moved.clone();
    lost.gauges.remove(1);
    let after = vec![(30_000, Act::Page(PracticeInput::Back)), (500, Act::Close)];
    let edits = vec![(EditAt::Round(1), moved), (EditAt::Round(2), lost)];
    let rig = practice_with_edits(None, after, edits);
    assert_eq!(rig.opens, 2);
    assert_eq!(
        notices(&rig)[1].as_deref(),
        Some("the gauge normal (15%) left the preset; showing extra at 50%")
    );
    let page = &rig.practice_entries[1];
    assert_eq!(
        (page.gauge(), page.gauge_name(), page.value()),
        (1, Some("extra"), pct(50))
    );
}

/// A gauge removed, added back and then shown in place of the set gauge
/// removed in a later round: the page shows the gauge the reset names,
/// not one an older loss mapped it to.
#[test]
fn a_gauge_back_in_the_preset_ends_the_replacement() {
    let all = reordered();
    let [survival, normal, extra] = [0, 1, 2].map(|i| all.gauges[i].clone());
    let with = |gauges: Vec<rules::GaugeRule>| rules::RulePreset {
        gauges,
        ..all.clone()
    };
    let after = vec![(40_000, Act::Page(PracticeInput::Back)), (500, Act::Close)];
    let edits = vec![
        (EditAt::Round(1), with(vec![extra.clone(), normal.clone()])),
        (
            EditAt::Round(2),
            with(vec![extra.clone(), normal, survival.clone()]),
        ),
        (EditAt::Round(3), with(vec![extra, survival])),
    ];
    let rig = practice_with_edits(None, after, edits);
    assert_eq!(rig.opens, 3);
    let notice = notices(&rig)[1].clone().unwrap_or_default();
    assert!(
        notice.starts_with("the gauge normal (15%) left the preset; showing survival at"),
        "{notice}"
    );
    let page = &rig.practice_entries[1];
    assert_eq!((page.gauge(), page.gauge_name()), (1, Some("survival")));
}

fn act() -> impl Strategy<Value = Act> {
    prop_oneof![
        6 => (0..3_usize).prop_map(Act::Choose),
        3 => Just(Act::Retry),
        2 => Just(Act::Quit),
        2 => Just(Act::Back),
        1 => Just(Act::Next),
        1 => Just(Act::Prev),
        1 => Just(NEXT),
        1 => Just(PREV),
        1 => Just(Act::Close),
    ]
}

/// One action, or a practice: P on a chart (the practice chart among
/// them), Start at 100 %, the quit key some time in, and Back on the page.
fn step() -> impl Strategy<Value = Vec<(i64, Act)>> {
    let practice =
        (0..3_000_i64, 0..=P, 0..4_000_i64, 0..3_000_i64).prop_map(|(after, chart, quit, back)| {
            let mut acts = vec![(after, Act::Practice(chart))];
            acts.extend(to_start(0));
            acts.extend([
                (10, Act::Page(PracticeInput::Confirm)),
                (quit, Act::Quit),
                (back, Act::Page(PracticeInput::Back)),
            ]);
            acts
        });
    prop_oneof![
        8 => (0..3_000_i64, act()).prop_map(|a| vec![a]),
        2 => practice,
    ]
}

fn refusal() -> impl Strategy<Value = Refusal> {
    prop_oneof![
        Just(Refusal::Missing),
        Just(Refusal::Bank),
        Just(Refusal::Silent),
        Just(Refusal::TooLong),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 64, ..ProptestConfig::default() })]

    /// Random selections, retries, quits, backs, preset switches and
    /// steps, closes
    /// and practices (P, Start, the quit key, Back) at random times, over
    /// two built charts, one refused chart and the practice chart: the run
    /// ends cleanly; every play that finalized anything has
    /// a saved record that re-evaluates equal to live; attempts count from
    /// 1 per chart; every play is reserved at its READY state's start, before
    /// any wait and with nothing allocated after its handoff; and every
    /// entry into selection is signaled.
    #[test]
    fn any_command_sequence_ends_cleanly(
        refusal in refusal(),
        first in 0..3_usize,
        rest in proptest::collection::vec(step(), 0..20),
    ) {
        let acts = std::iter::once((0, Act::Choose(first)))
            .chain(rest.into_iter().flatten())
            .collect();
        counting::track(true);
        counting::thread_self_check();
        counting::track(false);
        let (rig, events, ran) = run(refusal, acts, |r| r.count_allocs = true);
        prop_assert!(ran.is_ok(), "{:?}", ran);
        prop_assert!(rig.quitting);
        prop_assert!(rig.violations.is_empty(), "{:?}", rig.violations);
        // A chart's plays count from 1; a practice's Starts go on counting
        // the plays of its one load.
        for ((chart, plays), &practiced) in rig.loads.iter().zip(&rig.practiced) {
            let from = if practiced {
                plays.first().map_or(1, |p| p.attempt)
            } else {
                1
            };
            let expected: Vec<u32> = (from..).take(plays.len()).collect();
            prop_assert_eq!(attempts(plays), expected, "chart {}", chart);
        }
        // Every play handed over was closed and reported, and each that
        // finalized a watermark has a record, saved, that re-evaluates to
        // its live stream.
        prop_assert_eq!(rig.starts, rig.reports().count());
        prop_assert_eq!(rig.finalized.len(), rig.starts);
        for (r, &finalized) in rig.reports().zip(&rig.finalized) {
            prop_assert_eq!(r.record.is_some(), finalized, "{:?}", r.end);
            let Some(record) = &r.record else { continue };
            prop_assert!(matches!(r.saved, Some(Ok(_))), "{:?}", r.saved);
            let result = r.result.as_ref().unwrap();
            prop_assert!(result.matches_live, "{:?}", r.end);
            let evaluation = result.evaluation.as_ref().unwrap();
            prop_assert_eq!(&evaluation.events, &r.live);
            prop_assert_eq!(&evaluation.tally, &r.tally);
            prop_assert_eq!(record.status.end == replay::EndStatus::PlayedToEnd,
                r.end == PlayEnd::Completed);
        }
        // Only the chart refused at the opening opens recording unplayed,
        // and only admitted plays report a start.
        let at_opening = matches!(refusal, Refusal::Silent | Refusal::TooLong);
        prop_assert!(rig.refused_opens.iter().all(|&c| c == 2 && at_opening));
        prop_assert_eq!(events.count(|e| matches!(e, SessionEvent::Start { .. })), rig.starts);
        prop_assert_eq!(events.count(|e| *e == SessionEvent::Select), rig.entries);
        let shown = rig.seen.iter().filter(|s| matches!(s, Seen::Shown(_))).count();
        prop_assert_eq!(events.count(|e| matches!(e, SessionEvent::Result { .. })), shown);
        // One entry at the start, and one for each chart chosen that
        // was refused or left; the run ends in selection or in a chart.
        let returned = rig.chooses - usize::from(!rig.in_selection);
        prop_assert_eq!(rig.entries, 1 + returned);
    }
}

/// The input side as the adjustments' driver needs it: the rig's own, so a
/// fence is answered at once.
struct Pump<'a>(&'a mut SourceSet, TimeUs);

impl game::InputPump for Pump<'_> {
    fn request_fence(&mut self, n: u64) {
        let now = self.1;
        if let Some(tap) = self.0.adjustment_mut() {
            tap.fence(n, now);
        }
    }
    fn wake(&mut self) {
        self.0.tick_presentation(self.1);
    }
    fn display_offset_us(&self) -> i64 {
        0
    }
    fn park(&mut self) -> Result<(), game::InputWaitError> {
        Err(game::InputWaitError::Timeout)
    }
}

/// A long load: the chart's tempo, 150 BPM changing to 300 at 50 ms, is
/// attached at the load's start with the head frozen at the opening, so
/// Floating solves at the initial tempo however long the load runs: G 300
/// and SUDDEN+ 200 give 144000 · 0.8 / (150 · 300) = 2.56 (design.md "Play
/// Adjustments", tempo).
#[test]
fn a_long_load_solves_at_the_initial_tempo() {
    let acts = vec![(0, Act::Choose(0)), (30_000, Act::Close)];
    let (rig, _, ran) = run(Refusal::Missing, acts, |rig| {
        std::fs::write(&rig.paths[0], b"tempo").unwrap();
        rig.load_ms = 20_000;
        let options = game::PlayOptions::new(
            game::HiSpeedSettings::default(),
            game::Covers {
                sudden: game::Cover {
                    amount: 200,
                    on: true,
                },
                ..game::Covers::default()
            },
        )
        .unwrap();
        rig.adjust(options);
    });
    ran.unwrap();
    assert_eq!(rig.solved, [Some(game::Ratio::new(64, 25).unwrap())]);
}

// The chosen chart's load on its jobs (design.md "Play Lifecycle", who
// loads): its read on a scoped thread of its own, the failures that end
// the run, and a quit or a close while a job runs. Threads meet at
// channels said from inside the probed ingest and the flow's asks; a
// watchdog only fails a wait that never ends.

/// A run whose charts are read through a [`Probe`], on a coordinator of
/// its own the test looks at.
struct ProbedRun {
    rig: Headless,
    events: Events,
    ran: Result<(), LiveError<SurfaceLost>>,
    app: App,
    coord: Coordinator,
    probe: Arc<Probe>,
    _dir: tempfile::TempDir,
}

impl ProbedRun {
    /// The failure the run ended with.
    fn failure(&self) -> &LoadFailure {
        match &self.ran {
            Err(LiveError::Load(f)) => f,
            other => panic!("{other:?}"),
        }
    }

    /// The shelf came back to the app and the load's permits to the
    /// coordinator; nothing was refused or noticed.
    fn assert_returned(&self) {
        assert!(self.rig.violations.is_empty(), "{:?}", self.rig.violations);
        assert!(self.app.shelf().is_ok(), "{:?}", self.app.shelf());
        assert_eq!(self.coord.held(Class::Foreground), 0);
        assert!(self.rig.refusals.is_empty(), "{:?}", self.rig.refusals);
        assert!(
            notices(&self.rig).iter().all(Option::is_none),
            "{:?}",
            self.rig.seen
        );
    }
}

/// The thread every chosen chart is read on.
const READ_THREAD: &str = "load-read";

/// The signal a gated read's clock stops at ([`Headless::freeze_on`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Freeze {
    /// The decision screen seen waiting for the read.
    Waiting,
    /// The run seen ending.
    Ending,
    /// The stamped Back press taken.
    Taken,
}

fn run_probed(
    refusal: Refusal,
    acts: Vec<(i64, Act)>,
    spawner: Spawner,
    probe: impl FnOnce(Probe) -> Probe,
    setup: impl FnOnce(&mut Headless, &Coordinator),
) -> ProbedRun {
    let dir = tempfile::tempdir().unwrap();
    let events = Events::default();
    let coord = Coordinator::new(Caps {
        foreground: FOREGROUND_PERMITS,
        speculative: 0,
    });
    let probe = Arc::new(probe(Probe::new(coord.clone())));
    let p = Arc::clone(&probe);
    let mut app = app_reading(dir.path(), refusal, "tapestry", &events, move || {
        Box::new(Probed(Arc::clone(&p)))
    })
    .with_coordinator(coord.clone())
    .with_spawner(spawner);
    let mut rig = Headless::new(dir.path(), refusal, acts);
    rig.probe = Some(Arc::clone(&probe));
    setup(&mut rig, &coord);
    let ran = app.run(&mut rig);
    ProbedRun {
        rig,
        events,
        ran,
        app,
        coord,
        probe,
        _dir: dir,
    }
}

/// Each call of the probed ingest ran on the read's thread, holding one
/// foreground permit.
fn read_on_jobs(n: usize) -> Vec<(Option<String>, usize)> {
    vec![(Some(READ_THREAD.to_owned()), 1); n]
}

/// The practice chart's page, Start at 1×, then the window closed.
fn practice_start() -> Vec<(i64, Act)> {
    let mut acts = vec![(0, Act::Practice(P))];
    acts.extend(to_start(0));
    acts.extend([(10, Act::Page(PracticeInput::Confirm)), (4_000, Act::Close)]);
    acts
}

/// A chart chosen to play or to practice whose read's thread cannot
/// start ends the run with that cause, never as a refusal: nothing was
/// read, the shelf is back and no permit is held.
#[test]
fn an_ingest_thread_that_cannot_start_ends_the_run() {
    for pick in [Act::Choose(0), Act::Practice(P)] {
        let acts = vec![(0, pick), (4_000, Act::Close)];
        let refusing = Spawner::refusing(&[JobKind::Ingest]);
        let run = run_probed(Refusal::Missing, acts, refusing, |p| p, |_, _| {});
        let failure = run.failure();
        assert_eq!(
            *failure,
            LoadFailure {
                job: JobKind::Ingest,
                cause: Failure::ThreadStart("refused (test)".to_owned()),
            },
            "{pick:?}"
        );
        assert_eq!(
            failure.to_string(),
            "the chart's read cannot start its thread: refused (test)"
        );
        run.assert_returned();
        assert_eq!(run.probe.calls(), [], "{pick:?}");
        assert_eq!(run.rig.seen, [Seen::Select], "{pick:?}");
        assert_eq!(run.events.count(|e| *e == SessionEvent::Load), 0);
    }
}

/// A panic in the read ends the run with its message.
#[test]
fn an_ingest_panic_ends_the_run() {
    let acts = vec![(0, Act::Choose(0)), (4_000, Act::Close)];
    let run = run_probed(
        Refusal::Missing,
        acts,
        Spawner::SYSTEM,
        |mut p| {
            p.panic_at = Some(0);
            p
        },
        |_, _| {},
    );
    assert_eq!(
        *run.failure(),
        LoadFailure {
            job: JobKind::Ingest,
            cause: Failure::Panicked(JobPanic(INGEST_PANIC.to_owned())),
        }
    );
    run.assert_returned();
    assert_eq!(run.probe.calls(), read_on_jobs(1));
    assert_eq!(run.rig.seen, [Seen::Select]);
}

/// A chart its read refuses on the read's thread returns to selection with
/// the reason, the shelf back, where the next chart plays.
#[test]
fn a_chart_refused_by_its_read_job_returns_to_selection() {
    let acts = vec![
        (0, Act::Choose(2)),
        (500, Act::Choose(0)),
        (9_000, Act::Close),
    ];
    let run = run_probed(
        Refusal::TooLongAtSpeed,
        acts,
        Spawner::SYSTEM,
        |p| p,
        |_, _| {},
    );
    run.ran.as_ref().unwrap();
    assert!(run.rig.violations.is_empty(), "{:?}", run.rig.violations);
    assert_eq!(run.rig.refusals, ["too long at speed"]);
    assert_eq!(
        run.rig.seen,
        [
            Seen::Select,
            Seen::Select,
            Seen::Refused(2),
            Seen::Load(0),
            Seen::Shown(1),
        ]
    );
    assert_eq!(run.probe.calls(), read_on_jobs(2));
    assert!(run.app.shelf().is_ok());
    assert_eq!(run.coord.held(Class::Foreground), 0);
}

/// A quit, or a close, while the read waits for its foreground permit
/// (every one held elsewhere) ends it before it reads: the quit returns to
/// selection, where the next chart plays; the close ends the run.
#[test]
fn a_quit_while_the_ingest_waits_for_a_permit_leaves() {
    for what in [InLoad::Quit, InLoad::Close] {
        let acts = if what == InLoad::Quit {
            vec![
                (0, Act::Choose(0)),
                (500, Act::Choose(1)),
                (9_000, Act::Close),
            ]
        } else {
            vec![(0, Act::Choose(0)), (4_000, Act::Close)]
        };
        // Gives the permits back if the flow never leaves the wait, which
        // then fails below instead of hanging.
        let (done, finished) = mpsc::channel::<()>();
        let timed_out = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let mut guard = None;
        let run = run_probed(
            Refusal::Missing,
            acts,
            Spawner::SYSTEM,
            |p| p,
            |rig, coord| {
                let leases = Arc::clone(&rig.leases);
                leases.lock().unwrap().extend(
                    (0..FOREGROUND_PERMITS).map(|_| coord.try_lease(Class::Foreground).unwrap()),
                );
                let timed_out = Arc::clone(&timed_out);
                guard = Some(std::thread::spawn(move || {
                    if finished.recv_timeout(watchdog()).is_err() {
                        timed_out.store(true, Ordering::SeqCst);
                        leases.lock().unwrap().clear();
                    }
                }));
                rig.job_stop = Some(JobStop {
                    started: None,
                    what,
                    asked: None,
                });
            },
        );
        let _ = done.send(());
        guard.unwrap().join().unwrap();
        assert!(!timed_out.load(Ordering::SeqCst), "{what:?}: the wait hung");
        // A close ends the run with the permits still held here.
        run.rig.leases.lock().unwrap().clear();
        run.ran.as_ref().unwrap();
        run.assert_returned();
        assert_eq!(run.rig.asks_after_stop.get(), 0, "{what:?}");
        if what == InLoad::Quit {
            // Only chart 1 was read.
            assert_eq!(run.probe.calls(), read_on_jobs(1));
            assert_eq!(
                run.rig.seen,
                [Seen::Select, Seen::Select, Seen::Load(1), Seen::Shown(1)]
            );
        } else {
            assert_eq!(run.probe.calls(), []);
            assert_eq!(run.rig.seen, [Seen::Select]);
        }
    }
}

/// The run with call `at` of the ingest gated, and `what` (the quit key or
/// a close) pressed once that call started; the stop opens the gate from
/// another thread. With `panics`, the call panics once the gate opens.
fn run_stopped_read(acts: Vec<(i64, Act)>, at: usize, panics: bool, what: InLoad) -> ProbedRun {
    let (started_tx, started) = mpsc::channel();
    let (open_tx, open) = mpsc::channel();
    let (asked, asks) = mpsc::channel::<()>();
    let opener = std::thread::spawn(move || {
        asks.recv_timeout(watchdog())
            .expect("the flow stops the read");
        let _ = open_tx.send(());
    });
    let probe = move |mut p: Probe| {
        if panics {
            p.panic_at = Some(at);
        }
        p.gated(at, started_tx, open)
    };
    let run = run_probed(Refusal::Missing, acts, Spawner::SYSTEM, probe, |rig, _| {
        rig.job_stop = Some(JobStop {
            started: Some(started),
            what,
            asked: Some(asked),
        });
    });
    opener.join().unwrap();
    run
}

/// The quit key while the read runs: the flow stops it once and settles,
/// asking nothing more, until the read's thread ends, which is before the
/// flow leaves the chart; the read it made is dropped (no load) and
/// selection, where the next chart plays, follows.
#[test]
fn a_quit_during_the_ingest_settles_its_thread_then_leaves() {
    let acts = vec![
        (0, Act::Choose(0)),
        (500, Act::Choose(1)),
        (9_000, Act::Close),
    ];
    let run = run_stopped_read(acts, 0, false, InLoad::Quit);
    run.ran.as_ref().unwrap();
    run.assert_returned();
    assert_eq!(run.rig.asks_after_stop.get(), 0, "settling asks nothing");
    // The read had returned by the next entry into selection.
    assert_eq!(run.rig.ended_at_selection[..2], [0, 1]);
    assert_eq!(run.probe.calls(), read_on_jobs(2));
    assert_eq!(
        run.rig.seen,
        [Seen::Select, Seen::Select, Seen::Load(1), Seen::Shown(1)]
    );
    // Only chart 1's read was used.
    assert_eq!(run.events.count(|e| *e == SessionEvent::Load), 1);
}

/// A panic in the read after the quit still ends the run.
#[test]
fn a_panic_after_a_quit_during_the_ingest_still_ends_the_run() {
    let acts = vec![(0, Act::Choose(0)), (4_000, Act::Close)];
    let run = run_stopped_read(acts, 0, true, InLoad::Quit);
    assert_eq!(
        *run.failure(),
        LoadFailure {
            job: JobKind::Ingest,
            cause: Failure::Panicked(JobPanic(INGEST_PANIC.to_owned())),
        }
    );
    run.assert_returned();
    assert_eq!(run.rig.asks_after_stop.get(), 0);
    assert_eq!(run.probe.calls(), read_on_jobs(1));
    assert_eq!(run.probe.ended(), 0);
    assert_eq!(run.rig.seen, [Seen::Select]);
}

/// The window closing while the read runs: settled as at a quit, then the
/// run ends, the read's thread over.
#[test]
fn closing_during_the_ingest_ends_the_run() {
    let acts = vec![(0, Act::Choose(0)), (4_000, Act::Close)];
    let run = run_stopped_read(acts, 0, false, InLoad::Close);
    run.ran.as_ref().unwrap();
    run.assert_returned();
    assert_eq!(run.rig.asks_after_stop.get(), 0);
    assert_eq!(run.probe.calls(), read_on_jobs(1));
    assert_eq!(run.probe.ended(), 1);
    assert_eq!(run.rig.seen, [Seen::Select]);
    assert!(run.rig.loads.is_empty());
    assert_eq!(run.events.count(|e| *e == SessionEvent::Load), 0);
}

/// Each failure a load's job can end with: a bank or measurement thread
/// that cannot start, or one that panicked.
fn load_failures() -> Vec<LoadFailure> {
    let mut all = Vec::new();
    for job in [JobKind::Bank, JobKind::Measure] {
        all.push(LoadFailure {
            job,
            cause: Failure::ThreadStart("refused (test)".to_owned()),
        });
        all.push(LoadFailure {
            job,
            cause: Failure::Panicked(JobPanic("injected".to_owned())),
        });
    }
    all
}

/// A chosen chart's load that fails ends the run with the failure, never
/// as a refusal: nothing opens, the shelf is back.
#[test]
fn a_failed_load_ends_the_run() {
    for failure in load_failures() {
        let acts = vec![(0, Act::Choose(0)), (4_000, Act::Close)];
        let f = failure.clone();
        let run = run_probed(
            Refusal::Missing,
            acts,
            Spawner::SYSTEM,
            |p| p,
            |rig, _| rig.fail_load = Some(f),
        );
        assert_eq!(*run.failure(), failure);
        run.assert_returned();
        assert_eq!(run.rig.seen, [Seen::Select], "{failure:?}");
        assert_eq!(run.rig.opens, 0);
        assert!(run.rig.prepared_for.is_empty(), "{failure:?}");
    }
}

/// A practice Start's load that fails ends the run with the failure, never
/// as a notice on the page.
#[test]
fn a_failed_practice_load_ends_the_run_without_a_notice() {
    for failure in load_failures() {
        let f = failure.clone();
        let run = run_probed(
            Refusal::Missing,
            practice_start(),
            Spawner::SYSTEM,
            |p| p,
            |rig, _| rig.fail_load = Some(f),
        );
        assert_eq!(*run.failure(), failure);
        run.assert_returned();
        assert_eq!(
            run.rig.seen,
            [Seen::Select, Seen::Practice(None)],
            "{failure:?}"
        );
        assert_eq!(run.rig.opens, 0);
    }
}

/// Two practice Starts at the speed the chart was read at read nothing
/// again: the chart is read once, at the choice, and a file changed
/// between them is not refused there.
#[test]
fn a_practice_start_at_the_same_speed_reads_the_chart_once() {
    use PracticeInput::{Back, Confirm};
    let mut acts = vec![(0, Act::Practice(0))];
    acts.extend(to_start(0));
    acts.extend([
        (10, Act::Page(Confirm)),
        (3_000, Act::Quit),
        (1_100, Act::Back),
        (500, Act::Page(Confirm)),
        (3_000, Act::Quit),
        (1_100, Act::Back),
        (500, Act::Page(Back)),
        (500, Act::Close),
    ]);
    let run = run_probed(
        Refusal::Missing,
        acts,
        Spawner::SYSTEM,
        |p| p,
        |rig, _| {
            let path = rig.paths[0].clone();
            rig.edits.push((
                CLOCK_START + 1_000 * MS,
                Box::new(move || std::fs::write(path, b"b").unwrap()),
            ));
        },
    );
    run.ran.as_ref().unwrap();
    run.assert_returned();
    assert_eq!(run.probe.calls(), read_on_jobs(1));
    assert_eq!(run.rig.speeds, [Speed::NORMAL; 2]);
    let [(0, first), (0, second)] = &run.rig.loads[..] else {
        panic!("{:?}", run.rig.seen);
    };
    assert!(!first.is_empty() && !second.is_empty());
}

/// A practice Start at another speed reads the chart again once, on the
/// read's thread, and plays at that speed.
#[test]
fn a_practice_start_at_another_speed_reads_once_through_a_job() {
    let mut acts = vec![(0, Act::Practice(P))];
    acts.extend(to_start(5));
    acts.extend([
        (10, Act::Page(PracticeInput::Confirm)),
        (3_000, Act::Quit),
        (1_100, Act::Back),
        (500, Act::Page(PracticeInput::Back)),
        (500, Act::Close),
    ]);
    let run = run_probed(Refusal::Missing, acts, Spawner::SYSTEM, |p| p, |_, _| {});
    run.ran.as_ref().unwrap();
    run.assert_returned();
    assert_eq!(run.probe.calls(), read_on_jobs(2));
    assert_eq!(run.rig.speeds, [Speed::from_twentieths(15).unwrap()]);
}

/// A speed change whose chart file changed since it was read is refused on
/// the page, read once more and loaded never; the page stays.
#[test]
fn a_changed_chart_refuses_a_speed_change_on_the_page() {
    let mut acts = vec![(0, Act::Practice(P))];
    acts.extend(to_start(5));
    acts.extend([
        (10, Act::Page(PracticeInput::Confirm)),
        (500, Act::Page(PracticeInput::Back)),
        (500, Act::Close),
    ]);
    let run = run_probed(
        Refusal::Missing,
        acts,
        Spawner::SYSTEM,
        |p| p,
        |rig, _| {
            let path = rig.paths[P].clone();
            rig.edits.push((
                CLOCK_START + 20 * MS,
                Box::new(move || std::fs::write(path, format!("{PRACTICE}#00411:01\n")).unwrap()),
            ));
        },
    );
    run.ran.as_ref().unwrap();
    assert!(run.rig.violations.is_empty(), "{:?}", run.rig.violations);
    assert!(run.app.shelf().is_ok());
    assert_eq!(run.coord.held(Class::Foreground), 0);
    assert_eq!(run.probe.calls(), read_on_jobs(2));
    assert_eq!(
        notices(&run.rig),
        [
            None,
            Some("the chart file changed since it was loaded; open it again".to_owned()),
        ]
    );
    assert!(run.rig.speeds.is_empty());
    assert_eq!(
        run.rig.practice_entries[1].speed(),
        Speed::from_twentieths(15).unwrap()
    );
    assert_eq!(run.rig.seen.last(), Some(&Seen::Select));
}

/// The quit key while a practice Start reads the chart again returns to
/// the page, which stays usable; nothing was loaded.
#[test]
fn a_quit_during_a_practice_reread_returns_to_the_page() {
    let mut acts = vec![(0, Act::Practice(P))];
    acts.extend(to_start(5));
    acts.extend([
        (10, Act::Page(PracticeInput::Confirm)),
        (500, Act::Page(PracticeInput::Back)),
        (500, Act::Close),
    ]);
    let run = run_stopped_read(acts, 1, false, InLoad::Quit);
    run.ran.as_ref().unwrap();
    run.assert_returned();
    assert_eq!(run.rig.asks_after_stop.get(), 0);
    assert_eq!(run.probe.calls(), read_on_jobs(2));
    assert!(run.rig.speeds.is_empty());
    assert_eq!(
        run.rig.seen,
        [
            Seen::Select,
            Seen::Practice(None),
            Seen::Practice(None),
            Seen::Select,
        ]
    );
}

/// A panic in a practice Start's read ends the run, never as a notice.
#[test]
fn an_ingest_panic_at_a_practice_start_ends_the_run() {
    let mut acts = vec![(0, Act::Practice(P))];
    acts.extend(to_start(5));
    acts.extend([(10, Act::Page(PracticeInput::Confirm)), (4_000, Act::Close)]);
    let run = run_probed(
        Refusal::Missing,
        acts,
        Spawner::SYSTEM,
        |mut p| {
            p.panic_at = Some(1);
            p
        },
        |_, _| {},
    );
    assert_eq!(
        *run.failure(),
        LoadFailure {
            job: JobKind::Ingest,
            cause: Failure::Panicked(JobPanic(INGEST_PANIC.to_owned())),
        }
    );
    run.assert_returned();
    assert_eq!(run.rig.seen, [Seen::Select, Seen::Practice(None)]);
    assert!(run.rig.speeds.is_empty());
}

/// A thread failure, `fail`, 500 ms into each 1 s load, then the first
/// load cancelled (`cancel`) or chart 2's bank refused.
fn failed_during_the_load(acts: Vec<(i64, Act)>, fail: InLoad, cancel: bool) -> ProbedRun {
    let refusal = if cancel {
        Refusal::Missing
    } else {
        Refusal::Bank
    };
    run_probed(
        refusal,
        acts,
        Spawner::SYSTEM,
        |p| p,
        |rig, _| {
            rig.load_ms = 1_000;
            rig.in_load = Some((500, fail));
            if cancel {
                rig.cancel_loads = vec![0];
            }
        },
    )
}

/// Chart 2 chosen to play, or Start on its practice page: its bank is
/// refused.
fn refused_bank_entries() -> [(bool, Vec<(i64, Act)>); 2] {
    let mut practice = vec![(0, Act::Practice(2))];
    practice.extend(to_start(0));
    practice.extend([(10, Act::Page(PracticeInput::Confirm)), (4_000, Act::Close)]);
    [
        (false, vec![(0, Act::Choose(2)), (4_000, Act::Close)]),
        (true, practice),
    ]
}

/// The input thread failing during a load the bank then refuses ends the
/// run with the failure: the refusal shows neither on selection nor on the
/// practice page.
#[test]
fn an_input_failure_during_the_load_beats_its_refusal() {
    for (practice, acts) in refused_bank_entries() {
        let run = failed_during_the_load(acts, InLoad::InputFails, false);
        assert!(
            matches!(run.ran, Err(LiveError::Input(InputWaitError::Gone))),
            "{practice}: {:?}",
            run.ran
        );
        run.assert_returned();
        let mut seen = vec![Seen::Select];
        if practice {
            seen.push(Seen::Practice(None));
        }
        assert_eq!(run.rig.seen, seen);
    }
}

/// The audio output failing during a load the bank then refuses ends the
/// run with the failure, looked at where the refusal would show.
#[test]
fn an_audio_failure_during_the_load_beats_its_refusal() {
    for (practice, acts) in refused_bank_entries() {
        let run = failed_during_the_load(acts, InLoad::OutputFails, false);
        assert!(
            matches!(
                run.ran,
                Err(LiveError::Output(audio::OutputError::DeviceLost))
            ),
            "{practice}: {:?}",
            run.ran
        );
        run.assert_returned();
        let mut seen = vec![Seen::Select];
        if practice {
            seen.push(Seen::Practice(None));
        }
        assert_eq!(run.rig.seen, seen);
    }
}

/// The input thread failing during a load that is then cancelled ends the
/// run at the cancel, before selection or the page is entered again.
#[test]
fn an_input_failure_during_the_load_beats_its_cancel() {
    let choose = vec![(0, Act::Choose(0)), (4_000, Act::Close)];
    for (practice, acts) in [(false, choose), (true, practice_start())] {
        let run = failed_during_the_load(acts, InLoad::InputFails, true);
        assert!(
            matches!(run.ran, Err(LiveError::Input(InputWaitError::Gone))),
            "{practice}: {:?}",
            run.ran
        );
        run.assert_returned();
        let seen = if practice {
            vec![Seen::Select, Seen::Practice(None), Seen::Load(P)]
        } else {
            vec![Seen::Select, Seen::Load(0)]
        };
        assert_eq!(run.rig.seen, seen);
        assert!(run.rig.prepared_for.is_empty());
    }
}

/// The audio output failing during a load that is then cancelled is not
/// looked at by the cancel, which looks at the input thread only: the flow
/// returns to selection or the page, and the failure ends the run at the
/// next look at both threads, before the next play's recording opens.
#[test]
fn an_audio_failure_during_a_cancelled_load_ends_the_run_at_the_next_look() {
    // The second choice, or Start, after the 1 s load.
    let choose = vec![
        (0, Act::Choose(0)),
        (1_500, Act::Choose(1)),
        (4_000, Act::Close),
    ];
    let mut start_twice = vec![(0, Act::Practice(P))];
    start_twice.extend(to_start(0));
    start_twice.extend([
        (10, Act::Page(PracticeInput::Confirm)),
        (1_500, Act::Page(PracticeInput::Confirm)),
        (4_000, Act::Close),
    ]);
    for (practice, acts) in [(false, choose), (true, start_twice)] {
        let run = failed_during_the_load(acts, InLoad::OutputFails, true);
        assert!(
            matches!(
                run.ran,
                Err(LiveError::Output(audio::OutputError::DeviceLost))
            ),
            "{practice}: {:?}",
            run.ran
        );
        run.assert_returned();
        let seen = if practice {
            vec![
                Seen::Select,
                Seen::Practice(None),
                Seen::Load(P),
                Seen::Practice(None),
                Seen::Load(P),
            ]
        } else {
            vec![Seen::Select, Seen::Load(0), Seen::Select, Seen::Load(1)]
        };
        assert_eq!(run.rig.seen, seen);
        assert_eq!(run.rig.opens, 0);
    }
}

/// The practice page polls its jobs on every pass with no input: one poll
/// before each idle wait, and one at the pass that takes Back.
#[test]
fn the_page_polls_its_jobs_on_every_pass_with_no_input() {
    let acts = vec![
        (0, Act::Practice(P)),
        (1_000, Act::Page(PracticeInput::Back)),
        (500, Act::Close),
    ];
    let (rig, _events, ran) = run(Refusal::Missing, acts, |_| {});
    ran.unwrap();
    assert!(rig.violations.is_empty(), "{:?}", rig.violations);
    let polls = &rig.page_polls;
    assert!(polls.len() >= 4, "{polls:?}");
    assert!(
        polls.windows(2).all(|w| w[1] == w[0] + 1),
        "an idle wait without a poll: {polls:?}"
    );
}

/// A refused page read returns to selection with the refusal, and the
/// page never opens.
#[test]
fn a_refused_page_read_returns_to_selection() {
    let acts = vec![(0, Act::Practice(P)), (500, Act::Close)];
    let (rig, _events, ran) = run(Refusal::Missing, acts, |rig| rig.refuse_page_read = true);
    ran.unwrap();
    assert!(rig.violations.is_empty(), "{:?}", rig.violations);
    assert_eq!(rig.seen, [Seen::Select, Seen::Select, Seen::Refused(P)]);
    assert!(rig.page_polls.is_empty());
}

/// A page job's failure the run ends with, found by a pass of the page
/// with no input, ends the run with it.
#[test]
fn a_page_job_failure_ends_the_run_at_its_pass() {
    let acts = vec![(0, Act::Practice(P)), (5_000, Act::Close)];
    let (rig, _events, ran) = run(Refusal::Missing, acts, |rig| rig.page_fails_at = Some(3));
    assert!(matches!(ran, Err(LiveError::Load(_))), "{ran:?}");
    assert_eq!(rig.page_polls.len(), 3);
}

/// The decision screen on, as the player's built-in presentation: 1.5 s.
fn decided(rig: &mut Headless) {
    rig.shown = Some(DecisionShown::BuiltIn);
}

/// The decision screen on, its read's looks moving no time: the read's
/// worker is real, so a test that holds a refusal to the deadline does not
/// let a slow worker carry the clock to its scripted close.
fn decided_read_in_time(rig: &mut Headless) {
    decided(rig);
    rig.read_step_ms = 0;
}

/// The choice's clock time on the decision screen of chart `i`.
fn chosen_at(rig: &Headless, i: usize) -> i64 {
    let [(c, at)] = rig.decisions[..] else {
        panic!("{:?}", rig.decisions);
    };
    assert_eq!(c, i);
    at
}

/// E2: a load done during the decision screen opens only after its
/// deadline: one step at the deadline, the loading state shown from it,
/// the opening after it.
#[test]
fn a_load_done_in_decision_opens_after_the_deadline() {
    let acts = vec![(0, Act::Choose(0)), (6_000, Act::Close)];
    let (rig, _events, ran) = run(Refusal::Missing, acts, decided_read_in_time);
    ran.unwrap();
    assert!(rig.violations.is_empty(), "{:?}", rig.violations);
    let choice = chosen_at(&rig, 0);
    let [step] = rig.deadline_steps[..] else {
        panic!("{:?}", rig.deadline_steps);
    };
    assert!(
        step >= choice + 1_500 * MS && step < choice + 1_600 * MS,
        "{step} from {choice}"
    );
    assert_eq!(
        rig.loading_pages,
        [(0, step)],
        "the loading state from the deadline"
    );
    assert!(rig.opened_at[0] >= step, "opened before the deadline");
    assert_eq!(rig.closed_epochs, 0, "a play's epoch ends at its step");
}

/// E1: the deadline met while the play's load still runs: the step runs
/// inside the load's wait, once, and the load goes on to its end and opens.
#[test]
fn the_deadline_inside_a_load_wait_begins_loading_and_keeps_the_job() {
    let acts = vec![(0, Act::Choose(0)), (8_000, Act::Close)];
    let (rig, _events, ran) = run(Refusal::Missing, acts, |rig| {
        decided(rig);
        // The read's looks move no time (no virtual time from poll counts).
        rig.read_step_ms = 0;
        rig.served_load_ms = Some(3_000);
    });
    ran.unwrap();
    assert!(rig.violations.is_empty(), "{:?}", rig.violations);
    let choice = chosen_at(&rig, 0);
    let [step] = rig.deadline_steps[..] else {
        panic!("{:?}", rig.deadline_steps);
    };
    assert!(
        rig.decision_looks
            .iter()
            .any(|&(o, at)| o == game::Origin::Load && at == step),
        "the step was not taken in the load's wait: {:?}",
        rig.decision_looks
    );
    assert!(step < choice + 3_000 * MS, "the load had ended");
    assert!(rig.seen.contains(&Seen::Load(0)), "{:?}", rig.seen);
    assert_eq!(rig.opened_at.len(), 1);
    assert!(rig.opened_at[0] >= choice + 3_000 * MS);
}

/// E3: a refusal met during the decision screen (the chart's read, its
/// bank, the preset shelf) is held to the deadline, then selection shows
/// it; no loading state, no step.
#[test]
fn a_refusal_in_decision_waits_for_the_deadline() {
    for (refusal, chart) in [
        (Refusal::Missing, 2),
        (Refusal::Bank, 2),
        (Refusal::Preset, 0),
    ] {
        let acts = vec![(0, Act::Choose(chart)), (6_000, Act::Close)];
        let (rig, _events, ran) = run(refusal, acts, decided_read_in_time);
        ran.unwrap();
        assert!(
            rig.violations.is_empty(),
            "{refusal:?}: {:?}",
            rig.violations
        );
        let choice = chosen_at(&rig, chart);
        let [refused] = rig.refused_at[..] else {
            panic!("{refusal:?}: {:?}", rig.refused_at);
        };
        assert!(
            refused >= choice + 1_500 * MS,
            "{refusal:?}: shown at {refused}, before the deadline from {choice}"
        );
        assert!(rig.deadline_steps.is_empty(), "{refusal:?}: stepped");
        assert!(
            rig.loading_pages.is_empty(),
            "{refusal:?}: the loading state shown"
        );
        assert_eq!(rig.closed_epochs, 1, "{refusal:?}");
    }
}

/// E3, with the read held across 80 of its looks, as a slow worker would
/// be: the clock stays at the choice while it waits, and the bank's refusal
/// is still held to the deadline, before the scripted close.
#[test]
fn a_refusal_in_decision_waits_for_the_deadline_after_a_slow_read() {
    let acts = vec![(0, Act::Choose(2)), (6_000, Act::Close)];
    let (started_tx, _started) = mpsc::channel();
    let (open_tx, open) = mpsc::channel();
    let run = run_probed(
        Refusal::Bank,
        acts,
        Spawner::SYSTEM,
        |p| p.gated(0, started_tx, open),
        |rig, _| {
            decided_read_in_time(rig);
            rig.release_read_at = Some((80, open_tx));
        },
    );
    run.ran.as_ref().unwrap();
    let rig = &run.rig;
    assert!(rig.violations.is_empty(), "{:?}", rig.violations);
    let choice = chosen_at(rig, 2);
    assert_eq!(
        rig.read_released,
        Some((80, choice)),
        "the read was let go by the close, not after its looks"
    );
    assert_eq!(run.probe.ended(), 1, "the read finished");
    assert_eq!(rig.refused_at, [choice + 1_500 * MS], "{:?}", rig.seen);
    assert!(rig.deadline_steps.is_empty(), "stepped");
    assert!(rig.loading_pages.is_empty(), "the loading state shown");
    assert_eq!(rig.closed_epochs, 1);
}

/// E3b: the bank's refusal in hand with the deadline due at the same look:
/// selection at once, with no step, no loading state and no attempt
/// prepared. The positive control, the same refusal before the deadline,
/// is E3's: held.
#[test]
fn a_refusal_at_the_deadline_returns_without_loading() {
    let acts = vec![(0, Act::Choose(2)), (6_000, Act::Close)];
    let (rig, _events, ran) = run(Refusal::Bank, acts, |rig| {
        decided(rig);
        // The read's looks move no time (no virtual time from poll counts).
        rig.read_step_ms = 0;
        rig.refuse_load_at_deadline = true;
    });
    ran.unwrap();
    assert!(rig.violations.is_empty(), "{:?}", rig.violations);
    let choice = chosen_at(&rig, 2);
    assert_eq!(rig.refused_at.len(), 1, "{:?}", rig.seen);
    assert!(rig.refused_at[0] >= choice + 1_500 * MS);
    assert!(rig.deadline_steps.is_empty(), "stepped");
    assert!(rig.loading_pages.is_empty(), "the loading state shown");
    assert!(rig.attempts.is_empty(), "an attempt prepared");
}

/// E4: a refusal after the deadline's step (the loading state entered,
/// the load still running) returns at once, not held.
#[test]
fn a_refusal_after_the_deadline_returns_at_once() {
    let acts = vec![(0, Act::Choose(2)), (8_000, Act::Close)];
    let (rig, _events, ran) = run(Refusal::Bank, acts, |rig| {
        decided(rig);
        // The read's looks move no time (no virtual time from poll counts).
        rig.read_step_ms = 0;
        rig.served_load_ms = Some(2_500);
    });
    ran.unwrap();
    let choice = chosen_at(&rig, 2);
    let [step] = rig.deadline_steps[..] else {
        panic!("{:?}", rig.deadline_steps);
    };
    assert!(step < choice + 1_600 * MS);
    let [refused] = rig.refused_at[..] else {
        panic!("{:?}", rig.refused_at);
    };
    let load_ended = rig
        .decision_looks
        .iter()
        .rev()
        .find(|&&(o, _)| o == game::Origin::Load)
        .map(|&(_, at)| at)
        .unwrap();
    assert!(load_ended > step, "the load ended before the step");
    assert_eq!(
        refused, load_ended,
        "held after the step: {refused} from {choice}"
    );
}

/// E6: a close during the decision screen ends the run: no step, no
/// loading state.
#[test]
fn a_close_in_decision_ends_the_run() {
    let acts = vec![(0, Act::Choose(0)), (700, Act::Close)];
    let (rig, _events, ran) = run(Refusal::Missing, acts, |rig| {
        decided(rig);
        // The read's looks move no time (no virtual time from poll counts).
        rig.read_step_ms = 0;
        rig.served_load_ms = Some(3_000);
    });
    ran.unwrap();
    assert!(rig.deadline_steps.is_empty(), "stepped");
    assert!(rig.loading_pages.is_empty());
    assert!(rig.opened_at.is_empty());
}

/// E7: the input thread's failure during the decision screen ends the run
/// with it, before the deadline's step.
#[test]
fn a_thread_failure_inside_a_decision_load_wait_ends_the_run() {
    let acts = vec![(0, Act::Choose(0)), (6_000, Act::Close)];
    let (rig, _events, ran) = run(Refusal::Missing, acts, |rig| {
        decided(rig);
        // The read's looks move no time (no virtual time from poll counts).
        rig.read_step_ms = 0;
        rig.served_load_ms = Some(3_000);
        rig.input_fails_at = CLOCK_START + 700 * MS;
    });
    assert!(matches!(ran, Err(LiveError::Input(_))), "{ran:?}");
    assert!(rig.deadline_steps.is_empty(), "stepped");
}

/// Autoplay's P is refused on the select screen, before any decision
/// screen.
#[cfg(feature = "dev-tools")]
#[test]
fn an_autoplay_practice_is_refused_before_the_decision_screen() {
    let acts = vec![(0, Act::Practice(P)), (500, Act::Close)];
    let (rig, _events, ran) = run(Refusal::Missing, acts, |rig| {
        decided(rig);
        rig.autoplay = vec![P];
    });
    ran.unwrap();
    assert!(rig.decisions.is_empty(), "{:?}", rig.decisions);
    assert_eq!(rig.refusals, ["autoplay"]);
}

/// W2: a practice read done in time opens the page at the deadline, not
/// earlier and not later.
#[test]
fn a_read_done_in_time_does_not_extend_the_decision_screen() {
    let acts = vec![(0, Act::Practice(P)), (3_000, Act::Close)];
    // The read's looks move no time: the worker is real, so the read is
    // done in time however it is scheduled, and the page opens at the
    // deadline the App's own hold reaches.
    let (rig, _events, ran) = run(Refusal::Missing, acts, |rig| {
        decided(rig);
        rig.read_step_ms = 0;
    });
    ran.unwrap();
    let choice = chosen_at(&rig, P);
    let entered = rig.page_entered_at[0];
    assert!(
        entered >= choice + 1_500 * MS && entered < choice + 1_600 * MS,
        "{entered} from {choice}"
    );
    assert_eq!(rig.closed_epochs, 1);
    assert!(
        rig.deadline_steps.is_empty(),
        "practice has no loading step"
    );
}

/// A practice run whose read of the chart is held until the decision
/// screen waits for it past its time; `setup` arms the rest. The read is
/// let go once the wait is seen, and, with `after_end`, only once the run
/// is also seen ending.
fn run_late_read(
    acts: Vec<(i64, Act)>,
    after_end: bool,
    setup: impl FnOnce(&mut Headless),
) -> ProbedRun {
    let (started_tx, started) = mpsc::channel();
    let (open_tx, open) = mpsc::channel();
    let (waiting_tx, waiting) = mpsc::channel::<()>();
    let (ending_tx, ending) = mpsc::channel::<()>();
    let opener = std::thread::spawn(move || {
        started.recv_timeout(watchdog()).expect("the read started");
        waiting
            .recv_timeout(watchdog())
            .expect("the decision screen waits for the read");
        if after_end {
            ending.recv_timeout(watchdog()).expect("the run ends");
        }
        let _ = open_tx.send(());
    });
    let run = run_probed(
        Refusal::Missing,
        acts,
        Spawner::SYSTEM,
        |p| p.gated(0, started_tx, open),
        |rig, _| {
            decided(rig);
            rig.waiting_seen = Some(waiting_tx);
            rig.ending_seen = Some(ending_tx);
            rig.freeze_on = Some(if after_end {
                Freeze::Ending
            } else {
                Freeze::Waiting
            });
            setup(rig);
        },
    );
    opener.join().unwrap();
    run
}

/// W1, W6: the read outlasting the decision screen keeps it: no page and
/// no epoch's end at the deadline; the read goes on, and the page opens
/// once it is done, its epoch over then.
#[test]
fn a_slow_read_keeps_the_decision_screen_until_it_is_done() {
    let acts = vec![(0, Act::Practice(P)), (10_000, Act::Close)];
    let run = run_late_read(acts, false, |_| {});
    run.ran.as_ref().unwrap();
    let rig = &run.rig;
    let choice = chosen_at(rig, P);
    let waited = rig
        .decision_looks
        .iter()
        .filter(|&&(o, at)| o == game::Origin::Read && at >= choice + 1_500 * MS)
        .count();
    assert!(waited > 0, "no look of the read past the deadline");
    let entered = rig.page_entered_at[0];
    assert!(entered > choice + 1_500 * MS, "{entered} from {choice}");
    assert_eq!(rig.closed_epochs, 1);
    assert_eq!(run.probe.ended(), 1, "the read finished");
}

/// W3: past the decision screen's time, Back while it waits for the read
/// cancels the read and returns to selection: no page. Before the time,
/// the same press does nothing (the escape is asked only while waiting).
#[test]
fn quit_or_back_while_waiting_returns_to_selection() {
    let acts = vec![(0, Act::Practice(P)), (10_000, Act::Close)];
    let late = run_late_read(acts, false, |rig| rig.escape_when_waiting = true);
    late.ran.as_ref().unwrap();
    let rig = &late.rig;
    let choice = chosen_at(rig, P);
    assert_eq!(rig.escapes, 1);
    assert!(rig.page_entered_at.is_empty(), "the page opened");
    assert_eq!(rig.closed_epochs, 1, "the epoch ended at the return");
    let _ = choice;
    assert_eq!(
        rig.seen.iter().filter(|s| **s == Seen::Select).count(),
        2,
        "{:?}",
        rig.seen
    );
    // The positive control: the same press with the read done in time is
    // never taken; the page opens at the deadline. The read's looks move no
    // time, so the read is done in time however its worker is scheduled.
    let acts = vec![(0, Act::Practice(P)), (3_000, Act::Close)];
    let (rig, _events, ran) = run(Refusal::Missing, acts, |rig| {
        decided(rig);
        rig.escape_when_waiting = true;
        rig.read_step_ms = 0;
    });
    ran.unwrap();
    assert_eq!(rig.escapes, 0, "the escape was taken before the time");
    assert_eq!(rig.page_entered_at.len(), 1);
}

/// W4: past the time, the page's read refused: selection with the reason
/// at once.
#[test]
fn a_refusal_while_waiting_returns_at_once() {
    let acts = vec![(0, Act::Practice(P)), (10_000, Act::Close)];
    let run = run_late_read(acts, false, |rig| rig.refuse_page_read = true);
    run.ran.as_ref().unwrap();
    let rig = &run.rig;
    assert_eq!(rig.refused_at.len(), 1, "{:?}", rig.seen);
    assert!(rig.page_entered_at.is_empty());
    let read_done = rig
        .decision_looks
        .iter()
        .rev()
        .find(|&&(o, _)| o == game::Origin::Read)
        .map(|&(_, at)| at)
        .unwrap();
    assert!(
        rig.refused_at[0] <= read_done + 100 * MS,
        "held: {} after the read's last look {read_done}",
        rig.refused_at[0]
    );
}

/// W5: past the time, while it waits for the read, a close, the input
/// thread's failure and the audio output's each end the run.
#[test]
fn a_failure_while_waiting_ends_the_run() {
    for what in ["close", "input", "audio"] {
        let acts = match what {
            "close" => vec![(0, Act::Practice(P)), (2_000, Act::Close)],
            _ => vec![(0, Act::Practice(P)), (10_000, Act::Close)],
        };
        let run = run_late_read(acts, true, |rig| match what {
            "input" => rig.input_fails_at = CLOCK_START + 2_000 * MS,
            "audio" => rig.output_fails_at = CLOCK_START + 2_000 * MS,
            _ => {}
        });
        match what {
            "close" => {
                run.ran.as_ref().unwrap();
            }
            "input" => assert!(matches!(run.ran, Err(LiveError::Input(_))), "{:?}", run.ran),
            _ => assert!(
                matches!(run.ran, Err(LiveError::Output(_))),
                "{:?}",
                run.ran
            ),
        }
        assert!(
            run.rig.page_entered_at.is_empty(),
            "{what}: the page opened"
        );
    }
}

/// E8, ND1, ND2: the screen lost while practice waits past the deadline
/// for its read is built again while the read is pending, the look before
/// the recovery being the read's, its presentation sent again with no
/// second decision screen (no second tone), and the page opens once the
/// read is done, after the unchanged deadline.
#[test]
fn a_screen_lost_during_a_pending_read_is_rebuilt_with_no_second_tone() {
    let acts = vec![(0, Act::Practice(P)), (10_000, Act::Close)];
    let run = run_late_read(acts, false, |rig| {
        rig.screen_fails_in_decision = Some(1_500);
    });
    run.ran.as_ref().unwrap();
    let rig = &run.rig;
    let choice = chosen_at(rig, P);
    let [(recovered, begun, _, _)] = rig.recoveries[..] else {
        panic!("{:?}", rig.recoveries);
    };
    // The look that began the rebuild is the read's, not the page's hold
    // after it.
    assert_eq!(
        rig.decision_looks.get(begun - 1).map(|&(o, _)| o),
        Some(game::Origin::Read),
        "recovered only after the read"
    );
    assert!(
        recovered >= choice + 1_500 * MS,
        "{recovered} from {choice}"
    );
    assert_eq!(rig.decisions.len(), 1, "one decision screen, one tone");
    let entered = rig.page_entered_at[0];
    assert!(entered > choice + 1_500 * MS, "{entered} from {choice}");
    assert!(entered >= recovered, "{entered} {recovered}");
}

/// A second choice shows a second decision screen (its tone again); a
/// recovery between them does not.
#[test]
fn each_choice_shows_its_own_decision_screen() {
    let acts = vec![
        (0, Act::Choose(0)),
        (11_000, Act::Back),
        (8_000, Act::Choose(0)),
        (14_000, Act::Close),
    ];
    let (rig, _events, ran) = run(Refusal::Missing, acts, |rig| {
        decided(rig);
        // The read's looks move no time (no virtual time from poll counts).
        rig.read_step_ms = 0;
        rig.screen_fails_in_decision = Some(500);
    });
    ran.unwrap();
    assert_eq!(rig.decisions.len(), 2, "{:?}", rig.decisions);
    assert_eq!(rig.recoveries.len(), 1, "{:?}", rig.recoveries);
}

/// A recovery's rebuild that fails while the input thread failed
/// meanwhile ends the run with the input thread's failure, not the
/// screen's; with nothing else failed (the positive control) the screen's
/// error ends it.
#[test]
fn a_failed_recovery_reports_a_thread_failure_first() {
    for input_failed in [true, false] {
        let acts = vec![(0, Act::Choose(0)), (10_000, Act::Close)];
        let (_rig, _events, ran) = run(Refusal::Missing, acts, |rig| {
            decided(rig);
            // The read's looks move no time (no virtual time from poll counts).
            rig.read_step_ms = 0;
            rig.screen_fails_in_decision = Some(500);
            rig.input_fails_in_decision = input_failed.then_some(500);
            rig.prepare_fails_from = 1;
        });
        if input_failed {
            assert!(matches!(ran, Err(LiveError::Input(_))), "{ran:?}");
        } else {
            assert!(matches!(ran, Err(LiveError::Screen(_))), "{ran:?}");
        }
    }
}

/// The screen lost while the practice page's chart is read and its
/// prerequisites still wait, held to the deadline: rebuilt during that
/// hold, its presentation sent again, no second decision screen, and the
/// page opens after the deadline.
#[test]
fn a_screen_lost_while_the_page_waits_is_rebuilt() {
    let acts = vec![(0, Act::Practice(P)), (10_000, Act::Close)];
    let (rig, _events, ran) = run(Refusal::Missing, acts, |rig| {
        decided(rig);
        // The read's looks move no time (no virtual time from poll counts).
        rig.read_step_ms = 0;
        rig.screen_fails_in_jobs = true;
    });
    ran.unwrap();
    let choice = chosen_at(&rig, P);
    let [(recovered, begun, _, _)] = rig.recoveries[..] else {
        panic!("{:?}", rig.recoveries);
    };
    assert_eq!(
        rig.decision_looks.get(begun - 1).map(|&(o, _)| o),
        Some(game::Origin::Jobs),
        "recovered in the page's hold"
    );
    assert_eq!(rig.decisions.len(), 1);
    let entered = rig.page_entered_at[0];
    assert!(entered >= choice + 1_500 * MS, "{entered} from {choice}");
    assert!(entered >= recovered, "{entered} {recovered}");
}

/// A close seen inside the choice's own wait (its input fence) is routed
/// by App before anything of the chart is read: the run quits, no read, no
/// load, no loading state.
#[test]
fn a_leave_inside_the_entry_wait_is_routed_before_the_read() {
    let acts = vec![(0, Act::Choose(0)), (10_000, Act::Close)];
    let (rig, _events, ran) = run(Refusal::Missing, acts, |rig| {
        decided(rig);
        // The read's looks move no time (no virtual time from poll counts).
        rig.read_step_ms = 0;
        rig.close_in_entry = true;
    });
    ran.unwrap();
    assert_eq!(rig.decisions.len(), 1);
    assert!(rig.decision_looks.is_empty(), "{:?}", rig.decision_looks);
    assert!(rig.loading_pages.is_empty());
    assert!(rig.deadline_steps.is_empty());
}

/// A6: a step a wait inside the rig latched before App holds (here the
/// page's read, past the deadline) ends the page's hold at once: the page
/// opens, though every later look classifies only `Continue`.
#[test]
fn a_step_latched_in_a_wait_ends_the_hold() {
    let acts = vec![(0, Act::Practice(P)), (10_000, Act::Close)];
    let (rig, _events, ran) = run(Refusal::Missing, acts, |rig| {
        decided(rig);
        // The read's looks move no time (no virtual time from poll counts).
        rig.read_step_ms = 0;
        rig.step_in_practice_read = true;
    });
    ran.unwrap();
    let choice = chosen_at(&rig, P);
    let [entered] = rig.page_entered_at[..] else {
        panic!("the page did not open: {:?}", rig.page_entered_at);
    };
    assert!(entered >= choice + 1_500 * MS, "{entered} from {choice}");
    assert_eq!(rig.closed_epochs, 1);
}

/// The rebuild of the decision screen that `rig` recorded, alone: its
/// answer's clock, its looks when it began and answered, and its idle
/// waits when it answered.
fn one_recovery(rig: &Headless) -> (i64, usize, usize, usize) {
    let [recovery] = rig.recoveries[..] else {
        panic!("{:?}", rig.recoveries);
    };
    recovery
}

/// B2s: the screen lost before the deadline, its rebuild running across
/// it: the play's step runs inside the rebuild, once, and the look that
/// recovers returns it itself as the rebuild answers, so the play goes on
/// with no further idle wait of the decision screen.
#[test]
fn a_step_inside_a_rebuild_is_returned_by_it() {
    let acts = vec![(0, Act::Choose(0)), (8_000, Act::Close)];
    let (rig, _events, ran) = run(Refusal::Missing, acts, |rig| {
        decided(rig);
        // The read's looks move no time (no virtual time from poll counts).
        rig.read_step_ms = 0;
        rig.screen_fails_in_decision = Some(500);
        rig.recovery_polls = 40;
        rig.recovery_poll_ms = 50;
    });
    ran.unwrap();
    let choice = chosen_at(&rig, 0);
    let (answered, begun, looks, idles) = one_recovery(&rig);
    let [step] = rig.deadline_steps[..] else {
        panic!("{:?}", rig.deadline_steps);
    };
    // The step inside the rebuild: after it began, before it answered.
    let began_at = rig.decision_looks[begun - 1].1;
    assert!(began_at < choice + 1_500 * MS, "{began_at} from {choice}");
    assert!(
        step >= choice + 1_500 * MS && step < answered,
        "{step} {answered}"
    );
    // Nothing of the decision screen after the answer: no look, and no
    // idle wait at the answer.
    assert_eq!(rig.decision_looks.len(), looks, "a look after the rebuild");
    assert!(
        !rig.idle_waits[idles..]
            .iter()
            .any(|&(at, _)| at == answered),
        "an idle wait after the rebuild: {:?}",
        &rig.idle_waits[idles..]
    );
    assert!(rig.opened_at[0] >= answered);
}

/// B2p: the screen lost as the practice page's chart is read, its rebuild
/// running across the deadline: the page's step is seen inside the
/// rebuild and the page opens as the rebuild answers, with no idle wait
/// between.
#[test]
fn the_page_entry_is_served_inside_a_rebuild() {
    let acts = vec![(0, Act::Practice(P)), (10_000, Act::Close)];
    let (rig, _events, ran) = run(Refusal::Missing, acts, |rig| {
        decided(rig);
        // The read's looks move no time (no virtual time from poll counts).
        rig.read_step_ms = 0;
        rig.screen_fails_in_jobs = true;
        rig.recovery_polls = 40;
        rig.recovery_poll_ms = 50;
    });
    ran.unwrap();
    let choice = chosen_at(&rig, P);
    let (answered, begun, looks, idles) = one_recovery(&rig);
    // A look inside the rebuild found the deadline.
    assert!(
        rig.decision_looks[begun..looks]
            .iter()
            .any(|&(o, at)| o == game::Origin::Jobs && at >= choice + 1_500 * MS),
        "{:?}",
        &rig.decision_looks[begun..looks]
    );
    let [entered] = rig.page_entered_at[..] else {
        panic!("{:?}", rig.page_entered_at);
    };
    assert_eq!(
        entered, answered,
        "the page opened after the rebuild's answer"
    );
    assert!(
        !rig.idle_waits[idles..].iter().any(|&(at, _)| at < entered),
        "an idle wait before the page: {:?}",
        &rig.idle_waits[idles..]
    );
}

/// B3b: a refusal in hand with the deadline due, the screen lost: the one
/// look classifies the reply first, so the run returns to selection with
/// the reason, with no rebuild of the decision screen, no step and no
/// loading state (selection's own entry builds the screen).
#[test]
fn a_refusal_in_hand_outranks_a_rebuild_and_the_deadline() {
    let acts = vec![(0, Act::Choose(2)), (6_000, Act::Close)];
    let (rig, _events, ran) = run(Refusal::Bank, acts, |rig| {
        decided(rig);
        // The read's looks move no time: the refused load, at the
        // deadline, comes before anything the clock brings.
        rig.read_step_ms = 0;
        rig.refuse_load_at_deadline = true;
        rig.screen_fails_in_decision = Some(500);
    });
    ran.unwrap();
    let choice = chosen_at(&rig, 2);
    // Shown (again on selection's screen once selection built it).
    assert!(!rig.refused_at.is_empty(), "{:?}", rig.seen);
    assert!(rig.refused_at[0] >= choice + 1_500 * MS);
    assert!(rig.recoveries.is_empty(), "rebuilt: {:?}", rig.recoveries);
    assert!(rig.deadline_steps.is_empty(), "stepped");
    assert!(rig.loading_pages.is_empty(), "the loading state shown");
}

/// B1r: the screen lost, its rebuild running long: a close inside the
/// rebuild ends the run at the next look between its polls, before the
/// rebuild answers, with no step and no loading state.
#[test]
fn a_terminal_event_ends_the_run_inside_a_rebuild() {
    let acts = vec![(0, Act::Choose(0)), (1_000, Act::Close)];
    let (rig, _events, ran) = run(Refusal::Missing, acts, |rig| {
        decided(rig);
        // The read's looks move no time (no virtual time from poll counts).
        rig.read_step_ms = 0;
        rig.screen_fails_in_decision = Some(500);
        rig.recovery_polls = 200;
        rig.recovery_poll_ms = 50;
    });
    ran.unwrap();
    assert!(rig.quitting);
    assert!(
        rig.recoveries.is_empty(),
        "waited for the rebuild: {:?}",
        rig.recoveries
    );
    assert!(rig.deadline_steps.is_empty(), "stepped");
    assert!(rig.loading_pages.is_empty());
}

/// B3: a refusal held to the deadline with the screen lost and its
/// rebuild running past it: selection with the reason at the deadline,
/// not after the rebuild.
#[test]
fn a_refusal_at_the_deadline_does_not_wait_for_a_rebuild() {
    let acts = vec![(0, Act::Choose(2)), (20_000, Act::Close)];
    let (rig, _events, ran) = run(Refusal::Bank, acts, |rig| {
        decided(rig);
        // The read's looks move no time: the refused load comes at the
        // choice, before the loss and the deadline the holds bring.
        rig.read_step_ms = 0;
        rig.screen_fails_in_decision = Some(500);
        rig.recovery_polls = 200;
        rig.recovery_poll_ms = 50;
    });
    ran.unwrap();
    let choice = chosen_at(&rig, 2);
    let Some(&first) = rig.refused_at.first() else {
        panic!(
            "no refusal: {:?} recoveries {:?} looks {:?}",
            rig.seen, rig.recoveries, rig.decision_looks
        );
    };
    assert!(
        first >= choice + 1_500 * MS && first < choice + 1_600 * MS,
        "{first} from {choice}"
    );
    assert!(
        rig.recoveries.is_empty(),
        "waited for the rebuild: {:?}",
        rig.recoveries
    );
    assert!(rig.deadline_steps.is_empty());
}

/// E2 (flow): a chart's load that failed with the screen (its device lost
/// twice) ends the run with the screen's failure; no refusal is shown.
#[test]
fn a_screen_failure_in_the_chart_load_ends_the_run() {
    let acts = vec![(0, Act::Choose(0)), (10_000, Act::Close)];
    let (rig, _events, ran) = run(Refusal::Missing, acts, |rig| {
        decided_read_in_time(rig);
        rig.screen_lost_in_load = true;
    });
    assert!(
        matches!(ran, Err(LiveError::Screen(SurfaceLost))),
        "{ran:?}"
    );
    assert!(rig.refused_at.is_empty(), "refused: {:?}", rig.refused_at);
}

/// A look that leaves the decision screen begins no rebuild of a screen
/// lost meanwhile (the next screen's own entry builds it): the close and
/// the screen's loss seen by the same look, while the play's load holds
/// for the deadline, end the run with no rebuild.
#[test]
fn a_leaving_look_begins_no_rebuild() {
    let acts = vec![(0, Act::Choose(0)), (500, Act::Close)];
    let (rig, _events, ran) = run(Refusal::Missing, acts, |rig| {
        decided(rig);
        // The read's looks move no time (no virtual time from poll counts).
        rig.read_step_ms = 0;
        rig.screen_fails_in_decision = Some(500);
    });
    ran.unwrap();
    assert!(rig.quitting);
    let choice = chosen_at(&rig, 0);
    assert!(
        rig.decision_looks
            .iter()
            .any(|&(_, at)| at >= choice + 500 * MS),
        "no look after the loss: {:?}",
        rig.decision_looks
    );
    assert!(rig.recoveries.is_empty(), "rebuilt: {:?}", rig.recoveries);
}

/// A practice Start whose load failed with the screen (the device lost
/// twice) shows a notice on the page and takes that failure with it: back
/// on selection, another chart's ordinary refusal stays a refusal, and the
/// run goes on.
#[test]
fn a_practice_screen_failure_is_not_a_later_loads() {
    let mut acts = vec![(0, Act::Practice(P))];
    acts.extend(to_start(0));
    acts.extend([
        (10, Act::Page(PracticeInput::Confirm)),
        (100, Act::Page(PracticeInput::Back)),
        (200, Act::Choose(2)),
        (6_000, Act::Close),
    ]);
    let (rig, _events, ran) = run(Refusal::Bank, acts, |rig| {
        rig.screen_lost_in_load = true;
    });
    ran.unwrap();
    assert!(
        rig.seen.iter().any(|s| matches!(
            s,
            Seen::Practice(Some(n)) if n.contains("the surface cannot be made again")
        )),
        "no notice with the screen failure's cause on the page: {:?}",
        rig.seen
    );
    assert!(!rig.refused_at.is_empty(), "the refusal: {:?}", rig.seen);
}

// The presentation chosen at the choice and its takeover (design.md "Play
// Lifecycle", the decision screen): the screen's time is the skin's, a
// takeover counts 1.5 s from the original choice while its lifetime is
// active, and Back past the screen's time is judged against the deadline
// then in force.

/// A decision skin's presentation: `scene` then `fadeout` ms, taking
/// commands only from its whole time on, as the built-in presentation
/// does.
fn skin(scene: i64, fadeout: i64) -> DecisionShown {
    skin_input(scene, fadeout, scene + fadeout)
}

/// A decision skin's presentation: `scene` then `fadeout` ms, taking
/// commands from `input` ms on.
fn skin_input(scene: i64, fadeout: i64, input: i64) -> DecisionShown {
    DecisionShown::Skin {
        slot: 0,
        generation: 1,
        scene: TimeUs(scene * MS),
        fadeout: TimeUs(fadeout * MS),
        input: TimeUs(input * MS),
    }
}

/// The 2,500/500 ms decision skin, its read's looks moving no time.
fn skinned(rig: &mut Headless) {
    rig.shown = Some(skin(2_500, 500));
    rig.read_step_ms = 0;
}

/// The one deadline step `rig` recorded.
fn one_step(rig: &Headless) -> i64 {
    let [step] = rig.deadline_steps[..] else {
        panic!("{:?}", rig.deadline_steps);
    };
    step
}

/// A skinned screen ends at the choice plus `scene` plus `fadeout`: the
/// play's step at 3,000 ms, not at 2,999 or at the built-in 1,500.
#[test]
fn skin_decision_ends_at_scene_plus_fadeout() {
    let acts = vec![(0, Act::Choose(0)), (9_000, Act::Close)];
    let (rig, _events, ran) = run(Refusal::Missing, acts, skinned);
    ran.unwrap();
    assert!(rig.violations.is_empty(), "{:?}", rig.violations);
    let choice = chosen_at(&rig, 0);
    let step = one_step(&rig);
    assert_eq!(step - choice, 3_000 * MS, "the step from the choice");
    assert!(
        rig.decision_looks
            .iter()
            .any(|&(o, at)| o == game::Origin::Ready && at < step),
        "no look before the deadline: {:?}",
        rig.decision_looks
    );
    assert_eq!(rig.loading_pages, [(0, step)]);
}

/// The hook off (the default, every headless fixture): no decision
/// screen, no step, no epoch, and the idle waits are those of a run
/// without one; each choice is still given its own lifetime.
#[test]
fn hook_off_runs_no_decision_screen() {
    let acts = vec![
        (0, Act::Choose(0)),
        // Back and close 4 s after each result, which shows 4.789 s later
        // than it did before a full play held 5 s past its last note.
        (8_789, Act::Back),
        (500, Act::Choose(1)),
        (8_789, Act::Close),
    ];
    let (rig, _events, ran) = run(Refusal::Missing, acts, |_| {});
    ran.unwrap();
    assert!(rig.violations.is_empty(), "{:?}", rig.violations);
    assert!(rig.decisions.is_empty(), "{:?}", rig.decisions);
    assert!(rig.decision_looks.is_empty(), "{:?}", rig.decision_looks);
    assert!(rig.deadline_steps.is_empty());
    assert_eq!(rig.closed_epochs, 0);
    assert_eq!(
        rig.lifetimes,
        [DecisionLifetime(1), DecisionLifetime(2)],
        "one lifetime per choice"
    );
    assert_eq!(rig.idle_waits, IDLE_WAITS_OFF, "{:?}", rig.idle_waits);
}

/// The idle waits of [`hook_off_runs_no_decision_screen`]'s run: each wait's
/// clock and deadline. Each play's result shows after its 5 s hold past the
/// last note (design.md "Play Lifecycle", Audio tail).
const IDLE_WAITS_OFF: [(i64, i64); 17] = [
    (12_500_000, 12_500_000),
    (12_500_001, 12_750_001),
    (12_750_001, 13_000_001),
    (13_000_001, 13_250_001),
    (13_250_001, 13_500_001),
    (13_500_001, 13_750_001),
    (13_750_001, 14_000_001),
    (13_789_000, 14_000_001),
    (14_000_001, 14_250_001),
    (14_250_001, 14_500_001),
    (21_689_000, 14_500_001),
    (21_689_001, 21_939_001),
    (21_939_001, 22_189_001),
    (22_189_001, 22_439_001),
    (22_439_001, 22_689_001),
    (22_689_001, 22_939_001),
    (22_939_001, 23_189_001),
];

/// A skin refused 1,000 ms after the choice: the built-in presentation
/// from then, the step at the choice plus 1,500 ms, not 1,500 ms after the
/// refusal; the hold's wait woken at the refusal takes it.
#[test]
fn takeover_before_builtin_time_ends_at_1500() {
    let acts = vec![(0, Act::Choose(0)), (9_000, Act::Close)];
    let (rig, _events, ran) = run(Refusal::Missing, acts, |rig| {
        skinned(rig);
        rig.takeover_in = Some((1_000, 0));
    });
    ran.unwrap();
    assert!(rig.violations.is_empty(), "{:?}", rig.violations);
    let choice = chosen_at(&rig, 0);
    assert_eq!(
        rig.takeovers_taken,
        [(choice + 1_000 * MS, Some(game::Origin::Ready))]
    );
    assert_eq!(one_step(&rig) - choice, 1_500 * MS);
    assert_eq!(rig.decisions.len(), 1, "no second decision screen");
}

/// A takeover App's look takes reports the deadline it moved to, the
/// choice plus 1,500 ms (development builds: a run record's mark); one of
/// another lifetime reports nothing.
#[cfg(feature = "dev-tools")]
#[test]
fn a_takeover_reports_the_moved_deadline() {
    let acts = vec![(0, Act::Choose(0)), (9_000, Act::Close)];
    let (rig, _events, ran) = run(Refusal::Missing, acts, |rig| {
        skinned(rig);
        rig.takeover_in = Some((1_000, 0));
    });
    ran.unwrap();
    let choice = chosen_at(&rig, 0);
    assert_eq!(rig.revised, [Some(TimeUs(choice + 1_500 * MS))]);
    let acts = vec![(0, Act::Choose(0)), (9_000, Act::Close)];
    let (rig, _events, ran) = run(Refusal::Missing, acts, |rig| {
        skinned(rig);
        rig.takeover_in = Some((1_000, 1));
    });
    ran.unwrap();
    assert!(rig.revised.is_empty(), "{:?}", rig.revised);
}

/// The hold of a practice page's entry takes a takeover at its next look:
/// the look recorded at the refusal's time, then the page at the choice
/// plus 1,500 ms.
#[test]
fn hold_applies_a_takeover_at_its_next_look() {
    let acts = vec![(0, Act::Practice(P)), (9_000, Act::Close)];
    let (rig, _events, ran) = run(Refusal::Missing, acts, |rig| {
        skinned(rig);
        rig.takeover_in = Some((1_000, 0));
    });
    ran.unwrap();
    let choice = chosen_at(&rig, P);
    let taken = choice + 1_000 * MS;
    assert!(
        rig.decision_looks.contains(&(game::Origin::Jobs, taken)),
        "{:?}",
        rig.decision_looks
    );
    assert_eq!(rig.takeovers_taken, [(taken, Some(game::Origin::Jobs))]);
    assert_eq!(rig.page_entered_at, [choice + 1_500 * MS]);
}

/// A skin refused 2,000 ms after the choice, past the built-in time: the
/// screen ends at once on its route: the play's loading state, the
/// practice page (its chart read), selection for a held refused load.
#[test]
fn takeover_after_builtin_time_routes_at_once() {
    for (route, chart, refusal) in [
        ("play", Some(0), Refusal::Missing),
        ("practice", None, Refusal::Missing),
        ("refused", Some(2), Refusal::Bank),
    ] {
        let acts = vec![
            (0, chart.map_or(Act::Practice(P), Act::Choose)),
            (9_000, Act::Close),
        ];
        let (rig, _events, ran) = run(refusal, acts, |rig| {
            skinned(rig);
            rig.takeover_in = Some((2_000, 0));
        });
        ran.unwrap();
        let choice = chosen_at(&rig, chart.unwrap_or(P));
        let at = choice + 2_000 * MS;
        assert_eq!(rig.takeovers_taken.len(), 1, "{route}");
        match route {
            "play" => assert_eq!(one_step(&rig), at, "{route}"),
            "practice" => assert_eq!(rig.page_entered_at, [at], "{route}"),
            _ => {
                assert_eq!(rig.refused_at, [at], "{route}");
                assert!(rig.deadline_steps.is_empty(), "{route}");
            }
        }
    }
}

/// A takeover naming another lifetime changes nothing: the skin's own
/// deadline holds.
#[test]
fn takeover_from_another_lifetime_is_ignored() {
    let acts = vec![(0, Act::Choose(0)), (9_000, Act::Close)];
    let (rig, _events, ran) = run(Refusal::Missing, acts, |rig| {
        skinned(rig);
        rig.takeover_in = Some((1_000, 1));
    });
    ran.unwrap();
    let choice = chosen_at(&rig, 0);
    assert_eq!(rig.takeovers_taken.len(), 1, "taken and dropped");
    assert_eq!(one_step(&rig) - choice, 3_000 * MS);
}

/// The lifetime ends at the step: a takeover of it arriving after the
/// step (inside the load's wait) changes nothing, so a refused load after
/// it returns at once rather than being held to a deadline moved to
/// 1,500 ms.
#[test]
fn takeover_after_step_is_ignored() {
    let acts = vec![(0, Act::Choose(2)), (9_000, Act::Close)];
    let (rig, _events, ran) = run(Refusal::Bank, acts, |rig| {
        rig.shown = Some(skin(1_000, 0));
        rig.read_step_ms = 0;
        rig.served_load_ms = Some(1_300);
        rig.takeover_in = Some((1_200, 0));
    });
    ran.unwrap();
    let choice = chosen_at(&rig, 2);
    assert_eq!(one_step(&rig) - choice, 1_000 * MS);
    assert_eq!(
        rig.takeovers_taken,
        [(choice + 1_200 * MS, Some(game::Origin::Load))]
    );
    assert_eq!(rig.refused_at, [choice + 1_300 * MS], "held after the step");
}

/// A takeover of a skin shorter than the built-in time lengthens the
/// screen to the choice plus 1,500 ms.
#[test]
fn takeover_lengthens_a_short_skin_screen() {
    let acts = vec![(0, Act::Choose(0)), (9_000, Act::Close)];
    let (rig, _events, ran) = run(Refusal::Missing, acts, |rig| {
        rig.shown = Some(skin(500, 500));
        rig.read_step_ms = 0;
        rig.takeover_in = Some((800, 0));
    });
    ran.unwrap();
    let choice = chosen_at(&rig, 0);
    assert_eq!(rig.takeovers_taken.len(), 1);
    assert_eq!(one_step(&rig) - choice, 1_500 * MS);
}

/// A practice run whose read is held until a stamped Back press is taken,
/// the skin, the takeover and the press armed by `setup`.
fn run_read_until_escape(setup: impl FnOnce(&mut Headless)) -> ProbedRun {
    let acts = vec![(0, Act::Practice(P)), (10_000, Act::Close)];
    let (started_tx, started) = mpsc::channel();
    let (open_tx, open) = mpsc::channel();
    let (taken_tx, taken) = mpsc::channel::<()>();
    let opener = std::thread::spawn(move || {
        started.recv_timeout(watchdog()).expect("the read started");
        taken.recv_timeout(watchdog()).expect("the press taken");
        let _ = open_tx.send(());
    });
    let run = run_probed(
        Refusal::Missing,
        acts,
        Spawner::SYSTEM,
        |p| p.gated(0, started_tx, open),
        |rig, _| {
            rig.escape_taken_seen = Some(taken_tx);
            rig.freeze_on = Some(Freeze::Taken);
            setup(rig);
        },
    );
    opener.join().unwrap();
    run
}

/// A takeover shortening the screen (3,000 → 1,500 ms) while practice
/// waits for its read: Back stamped at 2,000 ms, taken from the takeover's
/// look on, is past the leave time then in force, the built-in
/// presentation's, and goes back.
#[test]
fn escape_after_takeover_shortening() {
    let run = run_read_until_escape(|rig| {
        rig.shown = Some(skin(2_500, 500));
        rig.takeover_in = Some((2_500, 0));
        rig.escape_in = Some(2_000);
    });
    run.ran.as_ref().unwrap();
    let rig = &run.rig;
    let choice = chosen_at(rig, P);
    assert_eq!(
        rig.takeovers_taken,
        [(choice + 2_500 * MS, Some(game::Origin::Read))]
    );
    let [(taken, leave)] = rig.escapes_taken[..] else {
        panic!("{:?}", rig.escapes_taken);
    };
    assert!(taken >= choice + 2_500 * MS, "taken before the takeover");
    assert_eq!(
        leave,
        choice + game::DECISION_INPUT.0,
        "judged against the new time"
    );
    assert!(rig.page_entered_at.is_empty(), "the page opened");
    assert_eq!(rig.closed_epochs, 1);
}

/// A takeover lengthening the screen (1,000 → 1,500 ms) while practice
/// waits for its read: Back stamped at 1,200 ms, at the takeover's look,
/// is judged against the built-in presentation's leave time, past it,
/// and goes back at once, as that presentation has no fade-out to play:
/// no page.
#[test]
fn escape_after_takeover_lengthening() {
    let run = run_read_until_escape(|rig| {
        rig.shown = Some(skin(1_000, 0));
        rig.takeover_in = Some((1_200, 0));
        rig.escape_in = Some(1_200);
    });
    run.ran.as_ref().unwrap();
    let rig = &run.rig;
    let choice = chosen_at(rig, P);
    assert_eq!(
        rig.takeovers_taken,
        [(choice + 1_200 * MS, Some(game::Origin::Read))]
    );
    let [(_, leave)] = rig.escapes_taken[..] else {
        panic!("{:?}", rig.escapes_taken);
    };
    assert_eq!(
        leave,
        choice + game::DECISION_INPUT.0,
        "judged against the new time"
    );
    assert!(rig.page_entered_at.is_empty(), "the page opened");
    assert_eq!(rig.closed_epochs, 1);
}

// Leaving the decision screen early (design.md "Play Lifecycle"): past a
// decision skin's input time a skip or a cancel starts its fade-out, and
// the screen ends when it has played, on the chosen route or back to
// selection.

/// The 2,500/500 ms decision skin taking commands from 800 ms, with the
/// presses `keys` (ms after the choice).
fn skinned_with(rig: &mut Headless, keys: &[(i64, game::DecisionCommand)]) {
    rig.shown = Some(skin_input(2_500, 500, 800));
    rig.read_step_ms = 0;
    rig.decision_keys = keys.iter().map(|&(ms, k)| (ms * MS, k)).collect();
}

/// A skip observed before the input time is discarded; one after it
/// starts the fade-out when taken, and the play's loading state follows
/// at the fade-out's end, not at the skin's 3,000 ms.
#[test]
fn a_skip_past_the_input_time_ends_the_decision_at_its_fade_out() {
    use game::DecisionCommand::Skip;
    let acts = vec![(0, Act::Choose(0)), (9_000, Act::Close)];
    let (rig, _events, ran) = run(Refusal::Missing, acts, |rig| {
        skinned_with(rig, &[(700, Skip), (1_000, Skip)]);
    });
    ran.unwrap();
    assert!(rig.violations.is_empty(), "{:?}", rig.violations);
    let choice = chosen_at(&rig, 0);
    let [(Skip, Some(fade), Some(end), taken)] = rig.accepted[..] else {
        panic!("{:?}", rig.accepted);
    };
    assert!(
        (choice + 1_000 * MS..choice + 1_500 * MS).contains(&taken),
        "{taken} from {choice}"
    );
    assert_eq!((fade, end), (taken, taken + 500 * MS));
    assert_eq!(one_step(&rig), end);
    assert_eq!(rig.loading_pages, [(0, end)]);
}

/// A cancel past the input time returns to selection once its fade-out
/// has played: no loading state, the epoch closed, and a refusal held
/// meanwhile dropped with it.
#[test]
fn a_cancel_past_the_input_time_returns_to_selection() {
    use game::DecisionCommand::Cancel;
    for (refusal, chart) in [(Refusal::Missing, 0), (Refusal::Bank, 2)] {
        let acts = vec![(0, Act::Choose(chart)), (9_000, Act::Close)];
        let (rig, _events, ran) = run(refusal, acts, |rig| {
            skinned_with(rig, &[(1_000, Cancel)]);
        });
        ran.unwrap();
        assert!(rig.violations.is_empty(), "{:?}", rig.violations);
        let [(Cancel, Some(_), Some(_), _)] = rig.accepted[..] else {
            panic!("{chart}: {:?}", rig.accepted);
        };
        assert!(rig.deadline_steps.is_empty(), "{chart}: no loading state");
        assert!(rig.loading_pages.is_empty(), "{chart}");
        assert_eq!(rig.closed_epochs, 1, "{chart}");
        assert!(rig.refused_at.is_empty(), "{chart}: the reason dropped");
        assert_eq!(
            rig.seen.iter().filter(|s| **s == Seen::Select).count(),
            2,
            "{chart}: {:?}",
            rig.seen
        );
    }
}

/// On the practice path a skip ends the decision screen at its fade-out's
/// end: the page opens there, the read done.
#[test]
fn a_practice_skip_opens_the_page_at_its_fade_out() {
    use game::DecisionCommand::Skip;
    let acts = vec![(0, Act::Practice(P)), (9_000, Act::Close)];
    let (rig, _events, ran) = run(Refusal::Missing, acts, |rig| {
        skinned_with(rig, &[(1_000, Skip)]);
    });
    ran.unwrap();
    let choice = chosen_at(&rig, P);
    let [(Skip, Some(_), Some(end), _)] = rig.accepted[..] else {
        panic!("{:?}", rig.accepted);
    };
    assert!(end < choice + 3_000 * MS, "{end} from {choice}");
    assert_eq!(rig.page_entered_at, [end]);
}

/// The quit key on the practice page while a value is edited ends the
/// editing, as Back does, and the page stays; pressed again it returns to
/// selection.
#[test]
fn the_quit_key_ends_a_practice_edit_first() {
    use PracticeInput::{Confirm, Down};
    let mut acts = vec![(0, Act::Practice(P))];
    acts.extend(page(Down, 2));
    acts.push((10, Act::Page(Confirm)));
    acts.push((10, Act::Quit));
    acts.push((10, Act::Quit));
    acts.push((500, Act::Close));
    let (rig, _events, ran) = run(Refusal::Missing, acts, |_| {});
    ran.unwrap();
    assert_eq!(rig.seen, [Seen::Select, Seen::Practice(None), Seen::Select]);
    let shown = rig.practice_shown.as_ref().unwrap();
    assert!(!shown.editing(), "the first quit ended the editing");
    assert_eq!(shown.row(), game::PracticeRow::Speed);
}

/// A skinned screen follows its own time on the play path whether the
/// chart was ready before the scene ended, after it, or after the screen's
/// end: the loading state from the step at 3,000 ms in each.
#[test]
fn chart_ready_before_and_after_scene_both_reach_loading() {
    for load in [None, Some(2_800), Some(3_500)] {
        let acts = vec![(0, Act::Choose(0)), (9_000, Act::Close)];
        let (rig, _events, ran) = run(Refusal::Missing, acts, |rig| {
            skinned(rig);
            rig.served_load_ms = load;
        });
        ran.unwrap();
        assert!(rig.violations.is_empty(), "{load:?}: {:?}", rig.violations);
        let choice = chosen_at(&rig, 0);
        let step = one_step(&rig);
        assert_eq!(step - choice, 3_000 * MS, "{load:?}");
        assert_eq!(rig.loading_pages, [(0, step)], "{load:?}");
        let ready = choice + load.unwrap_or(0) * MS;
        assert!(rig.opened_at[0] >= step.max(ready), "{load:?}");
    }
}

/// A refused load under a skinned screen is held to the skin's time, then
/// selection shows it.
#[test]
fn refused_load_held_to_the_skin_time() {
    let acts = vec![(0, Act::Choose(2)), (9_000, Act::Close)];
    let (rig, _events, ran) = run(Refusal::Bank, acts, skinned);
    ran.unwrap();
    let choice = chosen_at(&rig, 2);
    assert_eq!(rig.refused_at, [choice + 3_000 * MS]);
    assert!(rig.deadline_steps.is_empty());
    assert!(rig.loading_pages.is_empty());
    assert_eq!(rig.closed_epochs, 1);
}

/// B1: when a decided play's chart is read, the rig is told
/// ([`AppRig::chart_read`]) before the bank's load begins: the read comes
/// right before the load.
#[test]
fn chart_read_comes_before_the_bank_for_a_decided_play() {
    let acts = vec![(0, Act::Choose(0)), (6_000, Act::Close)];
    let (rig, _events, ran) = run(Refusal::Missing, acts, decided_read_in_time);
    ran.unwrap();
    assert!(rig.violations.is_empty(), "{:?}", rig.violations);
    let [(0, before)] = rig.chart_reads[..] else {
        panic!("{:?}", rig.chart_reads);
    };
    assert_eq!(rig.seen.get(before), Some(&Seen::Load(0)), "{:?}", rig.seen);
}

/// B2a: a chart chosen to practice is never read for the early
/// preparation, with the decision screen on.
#[test]
fn no_chart_read_for_practice() {
    let acts = vec![(0, Act::Practice(P)), (3_000, Act::Close)];
    let (rig, _events, ran) = run(Refusal::Missing, acts, |rig| {
        decided(rig);
        rig.read_step_ms = 0;
    });
    ran.unwrap();
    assert_eq!(rig.page_entered_at.len(), 1, "the page opened");
    assert!(rig.chart_reads.is_empty(), "{:?}", rig.chart_reads);
}

/// B2b: with the decision screen off, a chart chosen to play loads without
/// the early preparation's read.
#[test]
fn no_chart_read_with_the_decision_off() {
    let acts = vec![(0, Act::Choose(0)), (6_000, Act::Close)];
    let (rig, _events, ran) = run(Refusal::Missing, acts, |_| {});
    ran.unwrap();
    assert!(rig.seen.contains(&Seen::Load(0)), "{:?}", rig.seen);
    assert!(rig.chart_reads.is_empty(), "{:?}", rig.chart_reads);
}

struct CountedBest(Arc<AtomicUsize>);

impl game::RecordSink for CountedBest {
    fn save(&mut self, _: &replay::PlayRecord) -> Result<game::RecordRef, game::SaveError> {
        Err(std::io::Error::other("not saved").into())
    }

    fn best_before(&mut self, _: &game::BestKey, _: &rules::RulePreset) -> game::BestLookup {
        self.0.fetch_add(1, Ordering::Relaxed);
        game::BestLookup::Known(game::BestScore {
            ex: Some(7),
            ..game::BestScore::default()
        })
    }
}

#[test]
fn a_chosen_plays_best_is_read_once_before_its_load() {
    let setups: [fn(&mut Headless); 2] = [|_| {}, decided_read_in_time];
    for (i, setup) in setups.into_iter().enumerate() {
        let dir = tempfile::tempdir().unwrap();
        let events = Events::default();
        let reads = Arc::new(AtomicUsize::new(0));
        let counted = Arc::clone(&reads);
        let mut app = app_recording(
            dir.path(),
            Refusal::Missing,
            "tapestry",
            &events,
            || Box::new(Charts),
            Some(Box::new(move || {
                Box::new(CountedBest(Arc::clone(&counted)))
            })),
        );
        let acts = vec![(0, Act::Choose(0)), (6_000, Act::Close)];
        let mut rig = Headless::new(dir.path(), Refusal::Missing, acts);
        setup(&mut rig);
        app.run(&mut rig).unwrap();
        let [score] = rig.scores_at_load[..] else {
            panic!("{i}: {:?}", rig.scores_at_load);
        };
        assert!(score.best_known && score.best == 7, "{i}: {score:?}");
        assert_eq!(rig.opened_at.len(), 1, "{i}: {:?}", rig.opened_at);
        assert_eq!(reads.load(Ordering::Relaxed), 1, "{i}");
    }
}

/// B9a: an early refusal published before the deadline, whether the load
/// ended before it or still runs, returns to selection at the deadline
/// with its reason: no step, no loading state.
#[test]
fn an_early_refusal_before_the_deadline_returns_with_its_reason() {
    for served in [None, Some(3_000)] {
        let acts = vec![(0, Act::Choose(0)), (6_000, Act::Close)];
        let (rig, _events, ran) = run(Refusal::Missing, acts, |rig| {
            decided_read_in_time(rig);
            rig.served_load_ms = served;
            rig.early_refusal_ms = Some(100);
        });
        ran.unwrap();
        assert!(
            rig.violations.is_empty(),
            "{served:?}: {:?}",
            rig.violations
        );
        assert_eq!(rig.refusals, ["preparation"], "{served:?}");
        let choice = chosen_at(&rig, 0);
        let [refused] = rig.refused_at[..] else {
            panic!("{served:?}: {:?}", rig.refused_at);
        };
        assert!(
            refused >= choice + 1_500 * MS,
            "{served:?}: shown at {refused}, before the deadline from {choice}"
        );
        assert!(rig.deadline_steps.is_empty(), "{served:?}: stepped");
        assert!(rig.loading_pages.is_empty(), "{served:?}: loading shown");
        assert!(rig.opened_at.is_empty(), "{served:?}: opened");
        // App's look that reads the refusal withdraws the render thread's
        // armed reveal, before the deadline it would reveal at. A load's own
        // wait reads it through the early gate, which withdraws it on the
        // worker as the refusal is published (the player's gate tests).
        if served.is_none() {
            assert!(
                rig.reveal_refused_at
                    .first()
                    .is_some_and(|&at| at < choice + 1_500 * MS),
                "withdrawn at {:?}, the deadline from {choice}",
                rig.reveal_refused_at
            );
        }
    }
}

/// The decision's end: App's look that reads a close, or a thread's
/// failure, before the deadline withdraws the render thread's armed reveal
/// there, before the waits of the run's end, so no loading state is drawn
/// past the deadline while they run.
#[test]
fn a_terminal_look_withdraws_the_armed_reveal() {
    for fails in [false, true] {
        let close = if fails { 6_000 } else { 700 };
        let acts = vec![(0, Act::Choose(0)), (close, Act::Close)];
        let (rig, _events, _ran) = run(Refusal::Missing, acts, |rig| {
            decided_read_in_time(rig);
            if fails {
                rig.input_fails_at = CLOCK_START + 700 * MS;
            }
        });
        let choice = chosen_at(&rig, 0);
        assert!(rig.deadline_steps.is_empty(), "{fails}: stepped");
        assert!(rig.loading_pages.is_empty(), "{fails}: loading shown");
        assert!(
            rig.reveal_refused_at
                .first()
                .is_some_and(|&at| at < choice + 1_500 * MS),
            "{fails}: withdrawn at {:?}, the deadline from {choice}",
            rig.reveal_refused_at
        );
    }
}

/// The reveal word: a deadline step answering pending (the render thread
/// reveals by itself and has not yet) steps nothing and shows nothing: the
/// screen goes on, its next look a short wait later, which steps it.
#[test]
fn a_pending_step_steps_at_a_later_look() {
    let acts = vec![(0, Act::Choose(0)), (6_000, Act::Close)];
    let (rig, _events, ran) = run(Refusal::Missing, acts, |rig| {
        decided_read_in_time(rig);
        rig.pending_steps = 1;
    });
    ran.unwrap();
    assert!(rig.violations.is_empty(), "{:?}", rig.violations);
    let choice = chosen_at(&rig, 0);
    let [pending] = rig.pending_at[..] else {
        panic!("{:?}", rig.pending_at);
    };
    assert!(pending >= choice + 1_500 * MS, "pending at {pending}");
    let [stepped] = rig.deadline_steps[..] else {
        panic!("{:?}", rig.deadline_steps);
    };
    assert!(
        stepped > pending && stepped <= pending + 2 * MS,
        "stepped at {stepped}, pending at {pending}"
    );
}

/// B9b: the deadline's step itself answers refused: nothing revealed, the
/// decision unstepped, and selection with the reason, whether the step is
/// App's or the load wait's.
#[test]
fn a_refusal_at_the_step_is_not_revealed() {
    for served in [None, Some(3_000)] {
        let acts = vec![(0, Act::Choose(0)), (6_000, Act::Close)];
        let (rig, _events, ran) = run(Refusal::Missing, acts, |rig| {
            decided_read_in_time(rig);
            rig.served_load_ms = served;
            rig.refuse_at_step = true;
        });
        ran.unwrap();
        assert!(
            rig.violations.is_empty(),
            "{served:?}: {:?}",
            rig.violations
        );
        assert_eq!(rig.refusals, ["preparation"], "{served:?}");
        // The step's own reason, with no early refusal to read.
        assert_eq!(rig.refusal_reasons, ["refused at the step"], "{served:?}");
        assert!(rig.deadline_steps.is_empty(), "{served:?}: stepped");
        assert!(rig.loading_pages.is_empty(), "{served:?}: loading shown");
        assert!(rig.opened_at.is_empty(), "{served:?}: opened");
    }
}

/// B9e: a close at the look that reads an early refusal ends the run: the
/// refusal is never shown, also when the close comes at the deadline's own
/// look inside the chart's load, where no hold of the refusal follows.
#[test]
fn a_close_is_not_masked_by_an_early_refusal() {
    for (served, close) in [(None, 300), (Some(3_000), 300), (Some(3_000), 1_500)] {
        let acts = vec![(0, Act::Choose(0)), (close, Act::Close)];
        let (rig, _events, ran) = run(Refusal::Missing, acts, |rig| {
            decided_read_in_time(rig);
            rig.served_load_ms = served;
            rig.early_refusal_ms = Some(0);
        });
        ran.unwrap();
        assert!(
            rig.refusals.is_empty(),
            "{served:?} {close}: {:?}",
            rig.refusals
        );
        assert!(rig.deadline_steps.is_empty(), "{served:?} {close}: stepped");
    }
}

/// B17: practice's step is committed on its own path: the page opens
/// once, the decision's epoch closes once, and no play step runs.
#[test]
fn practice_steps_once_and_opens_the_page() {
    let acts = vec![(0, Act::Practice(P)), (3_000, Act::Close)];
    let (rig, _events, ran) = run(Refusal::Missing, acts, |rig| {
        decided(rig);
        rig.read_step_ms = 0;
    });
    ran.unwrap();
    assert!(rig.violations.is_empty(), "{:?}", rig.violations);
    assert_eq!(rig.page_entered_at.len(), 1, "the page opened once");
    assert_eq!(rig.closed_epochs, 1, "the decision's epoch closed once");
    assert!(rig.deadline_steps.is_empty(), "a play's step ran");
    assert_eq!(
        rig.seen
            .iter()
            .filter(|s| matches!(s, Seen::Practice(_)))
            .count(),
        1,
        "{:?}",
        rig.seen
    );
}
