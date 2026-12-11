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

const CLOCK_START: i64 = 5_000_000;
const Z: ControlId = ControlId(0x2c);
const X: ControlId = ControlId(0x2d);
const DROP_AFTER: i64 = 50 * MS;
const TAIL_WAITS: usize = 30;

fn chart_a() -> Chart {
    ChartBuilder::new(150_000)
        .tap(lane(1), TimeUs(1_000 * MS))
        .tap(lane(1), TimeUs(1_500 * MS))
        .build()
        .unwrap()
}

fn chart_b() -> Chart {
    ChartBuilder::new(150_000)
        .tap(lane(1), TimeUs(1_200 * MS))
        .tap(lane(3), TimeUs(1_400 * MS))
        .build()
        .unwrap()
}

fn long() -> Chart {
    ChartBuilder::new(150_000)
        .tap(lane(1), TimeUs(4_200_000 * MS))
        .build()
        .unwrap()
}

fn silent() -> Chart {
    ChartBuilder::new(150_000)
        .sound("bgm.wav")
        .bgm(TimeUs(500 * MS), SoundId(0))
        .build()
        .unwrap()
}

const PRACTICE: &str = "#BPM 120\n#00111:01010101\n#00211:01010101\n";

fn presses(chart: &Chart) -> Vec<(i64, ControlId)> {
    let mut hits: Vec<(i64, ControlId)> = [(1, Z), (3, X)]
        .into_iter()
        .flat_map(|(l, c)| chart.lanes[l].iter().map(move |n| (n.time.0, c)))
        .collect();
    hits.sort_unstable();
    hits
}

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
            text if text.starts_with(b"#BPM") => {
                return game::BmsIngest.ingest(text, dir, seed, speed);
            }
            b"slow" => {
                let text = b"#BPM 60\n#WAV01 a.wav\n#60011:01\n";
                return game::BmsIngest.ingest(text, dir, seed, speed);
            }
            b"a" => chart_a(),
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

fn watchdog() -> Duration {
    let secs = std::env::var("TAPESTRY_TEST_WATCHDOG").ok();
    Duration::from_secs(secs.and_then(|s| s.parse().ok()).unwrap_or(600))
}

const INGEST_PANIC: &str = "injected ingest panic";

struct Probe {
    coord: Coordinator,
    calls: Mutex<Vec<(Option<String>, usize)>>,
    gate: Mutex<Option<Gate>>,
    panic_at: Option<usize>,
    ended: AtomicUsize,
    gated: AtomicBool,
    holding: AtomicBool,
}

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

    fn gated(self, at: usize, started: mpsc::Sender<()>, open: mpsc::Receiver<()>) -> Self {
        *self.gate.lock().unwrap() = Some(Gate { at, started, open });
        self.gated.store(true, Ordering::SeqCst);
        self
    }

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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Refusal {
    Missing,
    Bank,
    Silent,
    TooLong,
    Preset,
    TooLongAtSpeed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Act {
    Choose(usize),
    Practice(usize),
    Replay(usize),
    Page(PracticeInput),
    Retry,
    Quit,
    Back,
    Next,
    Prev,
    Preset(PresetStep),
    Close,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Seen {
    Select,
    Refused(usize),
    Load(usize),
    Shown(u32),
    Practice(Option<String>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Tt {
    Began(usize),
    Paused(usize),
    Resumed(usize),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum InLoad {
    Quit,
    Close,
    FocusLoss,
    InputFails,
    AudioFails,
    OutputFails,
    ScreenFails,
}

struct JobStop {
    started: Option<mpsc::Receiver<()>>,
    what: InLoad,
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
    adjust: Option<game::AdjustDriver>,
    solved: Vec<Option<game::Ratio>>,
    script: ScriptedInput,
    paths: Vec<PathBuf>,
    preset: PathBuf,
    refusal: Refusal,
    acts: Vec<(i64, Act)>,
    next: usize,
    due: i64,
    quitting: bool,
    chosen: Option<usize>,
    playback: Option<Arc<game::Playback>>,
    #[cfg(feature = "dev-tools")]
    unsaved: Vec<usize>,
    #[cfg(feature = "dev-tools")]
    configured: Vec<usize>,
    #[cfg(feature = "dev-tools")]
    autoplay: Vec<usize>,
    sounds: Option<AudioQueue>,
    sealed: bool,
    waits_since_seal: usize,
    tail_waits: usize,
    prep_pending: usize,
    withdrawals: Vec<Option<MenuCommand>>,
    resumed_after: Vec<usize>,
    cancels: usize,
    readies: u32,
    closings: u32,
    opened: bool,
    in_selection: bool,
    screen_fails_at: i64,
    prepare_fails_from: usize,
    prepares: usize,
    input_fails_at: i64,
    audio_gone: bool,
    output_failed: bool,
    output_fails_at: i64,
    fails_after_attempt: Option<AfterAttempt>,
    cancel_at_failure: bool,
    loading_end_fails: bool,
    loading_ended: Vec<Option<usize>>,
    committed: Vec<Option<usize>>,
    order: Vec<&'static str>,
    opens: usize,
    close_in_load: bool,
    load_ms: i64,
    in_load: Option<(i64, InLoad)>,
    quit_pressed: bool,
    loading: Option<usize>,
    round_edits: Vec<(usize, Box<dyn FnOnce()>)>,
    page_edits: Vec<(usize, Box<dyn FnOnce()>)>,
    loading_pages: Vec<(usize, i64)>,
    loading_minimum: bool,
    opened_at: Vec<i64>,
    started_loading: Vec<bool>,
    cancel_loads: Vec<usize>,
    prepared_for: Vec<usize>,
    seen: Vec<Seen>,
    turntable: Vec<Tt>,
    paused_before_save: Vec<usize>,
    entries: usize,
    entry_ends: Vec<usize>,
    chose: usize,
    page_polls: Vec<usize>,
    refuse_page_read: bool,
    page_fails_at: Option<usize>,
    shown: Option<DecisionShown>,
    lifetimes: Vec<DecisionLifetime>,
    takeover_in: Option<(i64, u64)>,
    takeover_due: Option<(i64, DecisionLifetime)>,
    taken_over: bool,
    takeovers_taken: Vec<(i64, Option<game::Origin>)>,
    #[cfg(feature = "dev-tools")]
    revised: Vec<Option<TimeUs>>,
    escape_in: Option<i64>,
    escape_due: Option<i64>,
    escapes_taken: Vec<(i64, i64)>,
    escape_taken_seen: Option<mpsc::Sender<()>>,
    decision_step_ms: i64,
    read_step_ms: i64,
    freeze_on: Option<Freeze>,
    read_frozen: bool,
    served_load_ms: Option<i64>,
    decisions: Vec<(usize, i64)>,
    recoveries: Vec<(i64, usize, usize, usize)>,
    recovery_polls: usize,
    recovery_poll_ms: i64,
    recovery: Option<(usize, usize)>,
    step_in_practice_read: bool,
    screen_lost_in_load: bool,
    screen_load_failure: Option<SurfaceLost>,
    screen_fails_in_decision: Option<i64>,
    input_fails_in_decision: Option<i64>,
    close_in_entry: bool,
    screen_fails_in_jobs: bool,
    deadline_steps: Vec<i64>,
    chart_reads: Vec<(usize, usize)>,
    scores_at_load: Vec<game::ScoreBasis>,
    early_refusal_ms: Option<i64>,
    early_refused_from: Option<i64>,
    refuse_at_step: bool,
    step_refused: bool,
    closed_epochs: usize,
    reveal_refused_at: Vec<i64>,
    pending_steps: usize,
    pending_at: Vec<i64>,
    decision_looks: Vec<(game::Origin, i64)>,
    waiting_seen: Option<mpsc::Sender<()>>,
    escape_when_waiting: bool,
    escapes: usize,
    decision_keys: Vec<(i64, game::DecisionCommand)>,
    accepted: Vec<(game::DecisionCommand, Option<i64>, Option<i64>, i64)>,
    ending_seen: Option<mpsc::Sender<()>>,
    release_read_at: Option<(usize, mpsc::Sender<()>)>,
    held_read_looks: usize,
    read_released: Option<(usize, i64)>,
    refuse_load_at_deadline: bool,
    refused_at: Vec<i64>,
    page_entered_at: Vec<i64>,
    violations: Vec<String>,
    loads: Vec<(usize, Vec<PlayReport>)>,
    refusals: Vec<String>,
    refusal_reasons: Vec<String>,
    refused_opens: Vec<usize>,
    starts: usize,
    chooses: usize,
    keep_queued: bool,
    count_allocs: bool,
    play: Option<Play>,
    finalized: Vec<bool>,
    idle_waits: Vec<(i64, i64)>,
    selection_wake: Option<i64>,
    edits: Vec<(i64, Box<dyn FnOnce()>)>,
    hits: Vec<(i64, ControlId)>,
    speeds: Vec<Speed>,
    practice_entries: Vec<PracticeScreen>,
    practice_shown: Option<PracticeScreen>,
    restore_fails: usize,
    restores: Vec<TimeUs>,
    practiced: Vec<bool>,
    presets: Vec<(i64, PresetsSeen)>,
    chosen_names: Vec<String>,
    steps: VecDeque<PresetStep>,
    refuse_attempts: usize,
    attempts: Vec<game::Attempt>,
    unready_starts: usize,
    start_asks: Vec<usize>,
    fail_load: Option<LoadFailure>,
    job_stop: Option<JobStop>,
    job_stopped: Cell<bool>,
    asks_after_stop: Cell<usize>,
    job_quit: Cell<bool>,
    job_close: Cell<bool>,
    probe: Option<Arc<Probe>>,
    ended_at_selection: Vec<usize>,
    leases: Arc<Mutex<Vec<game::coord::Lease>>>,
}

type PresetsSeen = Result<(u64, Option<game::PresetFileError>), game::ShelfError>;

struct Play {
    finalized: bool,
    allocs: Option<u64>,
}

impl Headless {
    fn adjust(&mut self, options: game::PlayOptions) {
        let device = game::DeviceSettings::default();
        let plan = game::AdjustmentConfig::of(&device)
            .plan(&game::KeyConfigs::from(&device), None, None)
            .unwrap();
        let (driver, tap, _reader) = game::AdjustDriver::new(&plan, options, 0).unwrap();
        self.sources.set_adjustment(tap);
        self.adjust = Some(driver);
    }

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

    fn job_left(&mut self) {
        if self.job_stopped.take() {
            self.job_stop = None;
            self.leases.lock().unwrap().clear();
        }
    }

    fn at(&self) -> i64 {
        self.clock.now().0
    }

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

    fn tick(&mut self) {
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
        if self.next >= self.acts.len() {
            self.quitting = true;
        }
    }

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
        self.started_loading.push(self.loading.take().is_some());
        self.sounds = Some(sounds);
        self.sealed = false;
        self.waits_since_seal = 0;
        self.play = Some(Play {
            finalized: false,
            allocs: self.count_allocs.then(counting::thread_calls),
        });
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
        if self.seen.last() != Some(&Seen::Shown(report.attempt)) {
            self.seen.push(Seen::Shown(report.attempt));
        }
    }
}

const LOADEND: i64 = 1_200_000;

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
                if let Some(takeover) = self.due_takeover() {
                    let _ = decision.apply_takeover(takeover, self.clock.now());
                }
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
        let waiting = now > self.decision_deadline();
        if waiting && let Some(seen) = self.waiting_seen.take() {
            self.read_frozen |= self.freeze_on == Some(Freeze::Waiting);
            let _ = seen.send(());
        }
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

fn app_named(dir: &Path, refusal: Refusal, preset: &str, events: &Events) -> App {
    app_reading(dir, refusal, preset, events, || Box::new(Charts))
}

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
    settings.player.displayed_gauge = 0;
    let config = SessionConfig {
        lead_in: TimeUs(1_000 * MS),
        step: TimeUs(MS),
        start: TimeUs(0),
        effects: 4_096,
        seed: 3,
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

#[test]
fn quit_shows_the_result_close_ends_the_run() {
    let acts = vec![
        (0, Act::Choose(0)),
        (1_500, Act::Quit),
        (1_100, Act::Back),
        (100, Act::Choose(1)),
        (1_500, Act::Close),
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

const IN_THE_TAIL: i64 = 3_500;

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
    assert!(!rig.loads[1].1[0].tail_skipped);
    assert_eq!(rig.cancels, 1);
    assert!(events.all().contains(&SessionEvent::Result { attempt: 1 }));
}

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

#[test]
fn close_in_the_tail_ends_the_run() {
    let acts = vec![
        (0, Act::Choose(0)),
        (IN_THE_TAIL, Act::Close),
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

const NEXT: Act = Act::Preset(PresetStep::Next);
const PREV: Act = Act::Preset(PresetStep::Prev);

fn presets_played(rig: &Headless) -> Vec<Vec<String>> {
    rig.loads
        .iter()
        .map(|(_, r)| r.iter().map(|r| r.preset.id.clone()).collect())
        .collect()
}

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

#[test]
fn steps_before_a_choice_in_one_batch_apply_first() {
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
    let [(t0, Ok((r0, None))), (t1, Ok((r1, None)))] = &rig.presets[..] else {
        panic!("{:?}", rig.presets);
    };
    assert_eq!((*t0, *t1), (CLOCK_START, edited));
    assert!(r0 < r1);
    assert_eq!(rig.chosen_names, ["mine", "mine"]);
    assert_eq!(app.shelf().unwrap().chosen(), &mine(flat_normal()));
}

#[test]
fn practice_uses_the_chosen_preset() {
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

#[test]
fn steps_outside_selection_are_ignored() {
    let mut acts = vec![
        (0, Act::Choose(0)),
        (500, NEXT),
        (9_000, NEXT),
        (100, Act::Back),
        (500, Act::Practice(0)),
        (100, NEXT),
        (100, Act::Page(PracticeInput::Back)),
    ];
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
    let acts = vec![(0, Act::Choose(0)), (4_000, Act::Close)];
    let (rig, _, ran) = run(Refusal::Missing, acts, |r| r.output_failed = true);
    assert!(
        matches!(ran, Err(LiveError::Output(audio::OutputError::DeviceLost))),
        "{ran:?}"
    );
    assert!(rig.chose > 0);
    assert_eq!(rig.seen, [Seen::Select, Seen::Load(0)]);
}

#[test]
fn close_while_loading_ends_the_run() {
    let acts = vec![(0, Act::Choose(0)), (4_000, Act::Choose(1))];
    let (rig, _, ran) = run(Refusal::Missing, acts, |r| r.close_in_load = true);
    ran.unwrap();
    assert_eq!(rig.seen, [Seen::Select, Seen::Load(0)]);
    assert_eq!(rig.starts, 0);
    assert!(rig.refused_opens.is_empty());
}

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
    assert!(!rig.prepared_for.contains(&1), "{:?}", rig.prepared_for);
    let [(P, cancelled), (P, played)] = &rig.loads[..] else {
        panic!("{:?}", rig.seen);
    };
    assert!(cancelled.is_empty());
    assert!(!played.is_empty());
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Entry {
    Choice,
    Start,
}

const LOAD_MS: i64 = 1_000;
const EVENT_MS: i64 = 500;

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

const fn loaded_chart(entry: Entry) -> usize {
    match entry {
        Entry::Choice => 0,
        Entry::Start => P,
    }
}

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
            let ended = matches!(
                event,
                Some(InLoad::Close | InLoad::InputFails | InLoad::AudioFails)
            );
            assert_eq!(rig.loading.is_some(), ended, "{at}");
        }
    }
}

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

fn mine_path(dir: &Path) -> PathBuf {
    dir.join("presets").join("mine.toml")
}

fn mine(preset: rules::RulePreset) -> rules::RulePreset {
    rules::RulePreset {
        id: "mine".to_owned(),
        ..preset
    }
}

fn flat_normal() -> rules::RulePreset {
    let mut p = rules::tapestry();
    p.gauges[0].change.perfect = rules::GaugeDelta::Fixed(rules::GaugeValue(0));
    p
}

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

fn edit(rig: &mut Headless, at: i64, path: &Path, text: String) {
    let path = path.to_owned();
    rig.edits
        .push((at, Box::new(move || common::rewrite(&path, &text))));
}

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
    let shelf = app.shelf().unwrap();
    assert_eq!(shelf.chosen(), &mine(flat_normal()));
    assert_eq!(shelf.chosen_error(), Some(e));
}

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

#[test]
fn select_poll_runs_at_its_deadline_after_an_early_wake() {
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

const P: usize = 3;

fn page(input: PracticeInput, n: usize) -> impl Iterator<Item = (i64, Act)> {
    std::iter::repeat_n((10, Act::Page(input)), n)
}

fn gauge_set_below_start() -> Vec<(i64, Act)> {
    use PracticeInput::{Down, Left};
    let mut acts = vec![(0, Act::Practice(P))];
    acts.extend(page(Down, 4));
    acts.extend(page(Left, 5));
    acts.extend(page(Down, 2));
    acts
}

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

#[test]
fn practice_screen_repeats_and_quits() {
    let mut acts = vec![(0, Act::Practice(P))];
    acts.extend(to_start(5));
    acts.push((10, Act::Page(PracticeInput::Confirm)));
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
    assert_eq!(rig.turntable, [Tt::Began(1), Tt::Paused(3), Tt::Resumed(4)]);
    assert_eq!(rig.paused_before_save, [1]);
    let speed = Speed::from_twentieths(15).unwrap();
    assert_eq!(rig.speeds, [speed]);
    let [(P, reports)] = &rig.loads[..] else {
        panic!("{:?}", rig.seen);
    };
    assert_eq!(attempts(reports), [1, 2]);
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
    let results: Vec<SessionEvent> = events
        .all()
        .into_iter()
        .filter(|e| matches!(e, SessionEvent::Result { .. }))
        .collect();
    assert_eq!(results, [SessionEvent::Result { attempt: 2 }]);
    let [entered, back] = &rig.practice_entries[..] else {
        panic!("{:?}", rig.seen);
    };
    assert_eq!(back.speed(), speed);
    assert_eq!(back.measures(), entered.measures());
}

fn practice_round(after: &[(i64, Act)]) -> Vec<(i64, Act)> {
    let mut acts = vec![(0, Act::Practice(P))];
    acts.extend(to_start(0));
    acts.push((10, Act::Page(PracticeInput::Confirm)));
    acts.extend_from_slice(after);
    acts.push((500, Act::Close));
    acts
}

#[test]
fn a_practice_retry_keeps_the_play_state() {
    use game::MenuCommand::Retry;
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
    let ends: Vec<PlayEnd> = reports.iter().map(|r| r.end).collect();
    assert_eq!(
        ends,
        [
            PlayEnd::Aborted(AbortCause::Retry),
            PlayEnd::Aborted(AbortCause::Quit)
        ]
    );
    assert_eq!(
        rig.turntable,
        [Tt::Began(1), Tt::Resumed(3), Tt::Resumed(3)]
    );
    assert_eq!(rig.resumed_after, [1, 2]);

    let quit_then_retry = [(14_000, Act::Quit), (1_500, Act::Retry)];
    let (rig, _, ran) = run(Refusal::Missing, practice_round(&quit_then_retry), |r| {
        r.prep_pending = 30_000;
    });
    ran.unwrap();
    assert!(rig.violations.is_empty(), "{:?}", rig.violations);
    assert_eq!(rig.withdrawals, [Some(Retry)], "{:?}", rig.seen);
    assert!(!rig.seen.iter().any(|s| matches!(s, Seen::Shown(_))));
    let ends = |rig: &Headless| -> Vec<PlayEnd> { rig.reports().map(|r| r.end).collect() };
    let quit = PlayEnd::Aborted(AbortCause::Quit);
    assert_eq!(ends(&rig), [PlayEnd::Completed, quit, quit]);
    assert_eq!(
        rig.turntable,
        [Tt::Began(1), Tt::Paused(3), Tt::Resumed(3), Tt::Resumed(3)]
    );
    assert_eq!(
        (rig.resumed_after.as_slice(), rig.prepares),
        ([2, 3].as_slice(), 3)
    );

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
    assert_eq!(
        rig.turntable,
        [Tt::Began(1), Tt::Paused(3), Tt::Resumed(4), Tt::Resumed(4)]
    );
    assert_eq!(
        (rig.resumed_after.as_slice(), rig.prepares),
        ([2, 3].as_slice(), 3)
    );
}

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
    assert_eq!(rig.turntable, [Tt::Began(1), Tt::Resumed(3)]);
}

#[test]
fn start_always_loads_the_current_chart() {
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

#[test]
fn practice_refusals_stay_on_the_practice_screen() {
    use PracticeInput::{Back, Confirm, Down, Left, Up};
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
    assert_eq!(rig.seen.iter().filter(|s| **s == Seen::Load(P)).count(), 1);
    assert_eq!(rig.starts, 0);
    assert!(rig.refused_opens.is_empty());
    assert_eq!(events.count(|e| matches!(e, SessionEvent::Start { .. })), 0);
    assert_eq!(rig.seen.last(), Some(&Seen::Select));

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

#[test]
fn every_return_reenters_the_practice_screen() {
    use PracticeInput::{Confirm, Down, Right};
    let mut acts = vec![(0, Act::Practice(P))];
    acts.extend(page(Down, 2));
    acts.extend(page(PracticeInput::Left, 5));
    acts.extend(page(Down, 3));
    acts.push((10, Act::Page(Right)));
    acts.extend(page(Down, 1));
    acts.push((10, Act::Page(Confirm)));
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
    assert_eq!(back.measures(), entered.measures());
    assert_eq!(back.measures()[1], TimeUs(2_000 * MS));
    assert_eq!(back.speed(), Speed::from_twentieths(15).unwrap());
    assert!(!back.repeat());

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
    assert_eq!(rig.speeds, [Speed::NORMAL]);
    assert_eq!(
        rig.practice_entries[1].speed(),
        Speed::from_twentieths(15).unwrap()
    );
    let reopened = &rig.practice_entries[2];
    assert_eq!(
        reopened.measures().len(),
        rig.practice_entries[0].measures().len() + 2
    );
    assert_eq!(rig.loads.len(), 1);
}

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

#[test]
fn a_start_before_the_screen_is_ready_stays_on_the_practice_page() {
    use PracticeInput::{Confirm, Down, Left, Up};
    let mut acts = vec![(0, Act::Practice(P))];
    acts.extend(to_start(0));
    acts.push((10, Act::Page(Confirm)));
    acts.extend(page(Up, 4));
    acts.extend(page(Left, 1));
    acts.extend(page(Down, 4));
    acts.extend([(10, Act::Page(Confirm)), (4_000, Act::Close)]);
    let (rig, _events, ran) = run(Refusal::Missing, acts, |rig| rig.unready_starts = 1);
    ran.unwrap();
    assert!(rig.violations.is_empty(), "{:?}", rig.violations);
    assert_eq!(rig.start_asks, [0, 0]);
    let n = notices(&rig);
    assert!(
        n.get(1)
            .and_then(Option::as_deref)
            .is_some_and(|n| n.contains("skin.json:3: an unknown image")),
        "{n:?}"
    );
    assert_eq!(rig.loading_pages.len(), 1, "{:?}", rig.loading_pages);
    assert_eq!(rig.speeds, [Speed::from_twentieths(19).unwrap()]);
    assert_eq!(rig.attempts.len(), 1, "{:?}", rig.seen);
}

#[derive(Clone, Copy, Debug)]
enum AfterAttempt {
    Screen,
    Output,
    Input,
}

#[derive(Clone, Copy, Debug)]
enum Ended {
    Ready,
    Stopped,
    Refused,
}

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
        assert_eq!(rig.order, ["attempt", "discard"], "{after:?} {ended:?}");
        assert_eq!(
            events.count(|e| matches!(e, SessionEvent::Start { .. })),
            0,
            "{after:?}"
        );
    }
}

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
    );
    assert_eq!(
        rig.attempts.iter().map(|a| a.number).collect::<Vec<_>>(),
        [1, 2]
    );
}

#[test]
fn a_refused_chart_never_hides_a_failed_output() {
    let acts = vec![(0, Act::Choose(2)), (4_000, Act::Close)];
    let (rig, _events, ran) = run(Refusal::Missing, acts, |rig| rig.output_failed = true);
    assert!(matches!(ran, Err(LiveError::Output(_))), "{ran:?}");
    assert!(rig.refusals.is_empty(), "{:?}", rig.refusals);
    assert_eq!(rig.opens, 0);
}

#[test]
fn the_first_round_prepares_with_the_preset_edited_on_the_practice_page() {
    let mut acts = gauge_set_below_start();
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
    assert_eq!(first.last_note_end, section.end);
    let Some((P, rounds)) = rig.loads.first() else {
        panic!("{:?}", rig.seen);
    };
    assert_eq!(rounds[0].preset, mine(edited.clone()));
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

#[derive(Clone, Copy, Debug)]
enum EditAt {
    Round(usize),
    Page(usize),
}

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

fn narrowed() -> rules::RulePreset {
    let mut p = rules::tapestry();
    p.gauges[0].min = p.gauges[0].start;
    p
}

fn widened(mut preset: rules::RulePreset) -> rules::RulePreset {
    let bad = rules::Window::symmetric(3_000_000_000);
    preset.tables.keys.windows.bad = bad;
    preset.tables.scratch.windows.bad = bad;
    preset.tables.keys.ln_end.bad = bad;
    preset.tables.scratch.ln_end.bad = bad;
    preset
}

fn defexrank_200() -> String {
    PRACTICE.replacen('\n', "\n#DEFEXRANK 200\n", 1)
}

const REFUSED_15: &str = "the gauge normal no longer accepts 15%; it starts at 20%";

fn start_again() -> Vec<(i64, Act)> {
    vec![
        (500, Act::Page(PracticeInput::Confirm)),
        (3_000, Act::Quit),
        (1_500, Act::Back),
        (500, Act::Page(PracticeInput::Back)),
        (500, Act::Close),
    ]
}

#[test]
fn a_reset_stops_the_first_round() {
    let rig = practice_with_edits(None, start_again(), vec![(EditAt::Round(0), narrowed())]);
    assert_eq!(rig.opens, 1);
    assert_eq!(notices(&rig)[1].as_deref(), Some(REFUSED_15));
    let page = &rig.practice_entries[1];
    assert_eq!((page.gauge_name(), page.value()), (Some("normal"), pct(20)));
    assert_eq!(
        initial_gauges(&rig),
        [[pct(15), pct(100)], [pct(20), pct(100)]]
    );
    assert_eq!(
        rig.attempts.iter().map(|a| a.number).collect::<Vec<_>>(),
        [1, 1]
    );
}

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

#[test]
fn a_reset_survives_the_rule_restored() {
    let edits = vec![
        (EditAt::Round(0), narrowed()),
        (EditAt::Round(1), rules::tapestry()),
    ];
    let rig = practice_with_edits(None, start_again(), edits);
    assert_eq!(rig.opens, 1);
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
    assert_eq!(
        initial_gauges(&rig),
        [[pct(15), pct(100)], [pct(15), pct(100)]]
    );
    assert_eq!(n[2], None);
}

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
        for ((chart, plays), &practiced) in rig.loads.iter().zip(&rig.practiced) {
            let from = if practiced {
                plays.first().map_or(1, |p| p.attempt)
            } else {
                1
            };
            let expected: Vec<u32> = (from..).take(plays.len()).collect();
            prop_assert_eq!(attempts(plays), expected, "chart {}", chart);
        }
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
        let at_opening = matches!(refusal, Refusal::Silent | Refusal::TooLong);
        prop_assert!(rig.refused_opens.iter().all(|&c| c == 2 && at_opening));
        prop_assert_eq!(events.count(|e| matches!(e, SessionEvent::Start { .. })), rig.starts);
        prop_assert_eq!(events.count(|e| *e == SessionEvent::Select), rig.entries);
        let shown = rig.seen.iter().filter(|s| matches!(s, Seen::Shown(_))).count();
        prop_assert_eq!(events.count(|e| matches!(e, SessionEvent::Result { .. })), shown);
        let returned = rig.chooses - usize::from(!rig.in_selection);
        prop_assert_eq!(rig.entries, 1 + returned);
    }
}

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
    fn failure(&self) -> &LoadFailure {
        match &self.ran {
            Err(LiveError::Load(f)) => f,
            other => panic!("{other:?}"),
        }
    }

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

const READ_THREAD: &str = "load-read";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Freeze {
    Waiting,
    Ending,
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

fn read_on_jobs(n: usize) -> Vec<(Option<String>, usize)> {
    vec![(Some(READ_THREAD.to_owned()), 1); n]
}

fn practice_start() -> Vec<(i64, Act)> {
    let mut acts = vec![(0, Act::Practice(P))];
    acts.extend(to_start(0));
    acts.extend([(10, Act::Page(PracticeInput::Confirm)), (4_000, Act::Close)]);
    acts
}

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
        run.rig.leases.lock().unwrap().clear();
        run.ran.as_ref().unwrap();
        run.assert_returned();
        assert_eq!(run.rig.asks_after_stop.get(), 0, "{what:?}");
        if what == InLoad::Quit {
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
    assert_eq!(run.rig.ended_at_selection[..2], [0, 1]);
    assert_eq!(run.probe.calls(), read_on_jobs(2));
    assert_eq!(
        run.rig.seen,
        [Seen::Select, Seen::Select, Seen::Load(1), Seen::Shown(1)]
    );
    assert_eq!(run.events.count(|e| *e == SessionEvent::Load), 1);
}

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

fn refused_bank_entries() -> [(bool, Vec<(i64, Act)>); 2] {
    let mut practice = vec![(0, Act::Practice(2))];
    practice.extend(to_start(0));
    practice.extend([(10, Act::Page(PracticeInput::Confirm)), (4_000, Act::Close)]);
    [
        (false, vec![(0, Act::Choose(2)), (4_000, Act::Close)]),
        (true, practice),
    ]
}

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

#[test]
fn an_audio_failure_during_a_cancelled_load_ends_the_run_at_the_next_look() {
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

#[test]
fn a_refused_page_read_returns_to_selection() {
    let acts = vec![(0, Act::Practice(P)), (500, Act::Close)];
    let (rig, _events, ran) = run(Refusal::Missing, acts, |rig| rig.refuse_page_read = true);
    ran.unwrap();
    assert!(rig.violations.is_empty(), "{:?}", rig.violations);
    assert_eq!(rig.seen, [Seen::Select, Seen::Select, Seen::Refused(P)]);
    assert!(rig.page_polls.is_empty());
}

#[test]
fn a_page_job_failure_ends_the_run_at_its_pass() {
    let acts = vec![(0, Act::Practice(P)), (5_000, Act::Close)];
    let (rig, _events, ran) = run(Refusal::Missing, acts, |rig| rig.page_fails_at = Some(3));
    assert!(matches!(ran, Err(LiveError::Load(_))), "{ran:?}");
    assert_eq!(rig.page_polls.len(), 3);
}

fn decided(rig: &mut Headless) {
    rig.shown = Some(DecisionShown::BuiltIn);
}

fn decided_read_in_time(rig: &mut Headless) {
    decided(rig);
    rig.read_step_ms = 0;
}

fn chosen_at(rig: &Headless, i: usize) -> i64 {
    let [(c, at)] = rig.decisions[..] else {
        panic!("{:?}", rig.decisions);
    };
    assert_eq!(c, i);
    at
}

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

#[test]
fn the_deadline_inside_a_load_wait_begins_loading_and_keeps_the_job() {
    let acts = vec![(0, Act::Choose(0)), (8_000, Act::Close)];
    let (rig, _events, ran) = run(Refusal::Missing, acts, |rig| {
        decided(rig);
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

#[test]
fn a_refusal_at_the_deadline_returns_without_loading() {
    let acts = vec![(0, Act::Choose(2)), (6_000, Act::Close)];
    let (rig, _events, ran) = run(Refusal::Bank, acts, |rig| {
        decided(rig);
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

#[test]
fn a_refusal_after_the_deadline_returns_at_once() {
    let acts = vec![(0, Act::Choose(2)), (8_000, Act::Close)];
    let (rig, _events, ran) = run(Refusal::Bank, acts, |rig| {
        decided(rig);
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

#[test]
fn a_close_in_decision_ends_the_run() {
    let acts = vec![(0, Act::Choose(0)), (700, Act::Close)];
    let (rig, _events, ran) = run(Refusal::Missing, acts, |rig| {
        decided(rig);
        rig.read_step_ms = 0;
        rig.served_load_ms = Some(3_000);
    });
    ran.unwrap();
    assert!(rig.deadline_steps.is_empty(), "stepped");
    assert!(rig.loading_pages.is_empty());
    assert!(rig.opened_at.is_empty());
}

#[test]
fn a_thread_failure_inside_a_decision_load_wait_ends_the_run() {
    let acts = vec![(0, Act::Choose(0)), (6_000, Act::Close)];
    let (rig, _events, ran) = run(Refusal::Missing, acts, |rig| {
        decided(rig);
        rig.read_step_ms = 0;
        rig.served_load_ms = Some(3_000);
        rig.input_fails_at = CLOCK_START + 700 * MS;
    });
    assert!(matches!(ran, Err(LiveError::Input(_))), "{ran:?}");
    assert!(rig.deadline_steps.is_empty(), "stepped");
}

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

#[test]
fn a_read_done_in_time_does_not_extend_the_decision_screen() {
    let acts = vec![(0, Act::Practice(P)), (3_000, Act::Close)];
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
        rig.read_step_ms = 0;
        rig.screen_fails_in_decision = Some(500);
    });
    ran.unwrap();
    assert_eq!(rig.decisions.len(), 2, "{:?}", rig.decisions);
    assert_eq!(rig.recoveries.len(), 1, "{:?}", rig.recoveries);
}

#[test]
fn a_failed_recovery_reports_a_thread_failure_first() {
    for input_failed in [true, false] {
        let acts = vec![(0, Act::Choose(0)), (10_000, Act::Close)];
        let (_rig, _events, ran) = run(Refusal::Missing, acts, |rig| {
            decided(rig);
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

#[test]
fn a_screen_lost_while_the_page_waits_is_rebuilt() {
    let acts = vec![(0, Act::Practice(P)), (10_000, Act::Close)];
    let (rig, _events, ran) = run(Refusal::Missing, acts, |rig| {
        decided(rig);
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

#[test]
fn a_leave_inside_the_entry_wait_is_routed_before_the_read() {
    let acts = vec![(0, Act::Choose(0)), (10_000, Act::Close)];
    let (rig, _events, ran) = run(Refusal::Missing, acts, |rig| {
        decided(rig);
        rig.read_step_ms = 0;
        rig.close_in_entry = true;
    });
    ran.unwrap();
    assert_eq!(rig.decisions.len(), 1);
    assert!(rig.decision_looks.is_empty(), "{:?}", rig.decision_looks);
    assert!(rig.loading_pages.is_empty());
    assert!(rig.deadline_steps.is_empty());
}

#[test]
fn a_step_latched_in_a_wait_ends_the_hold() {
    let acts = vec![(0, Act::Practice(P)), (10_000, Act::Close)];
    let (rig, _events, ran) = run(Refusal::Missing, acts, |rig| {
        decided(rig);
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

fn one_recovery(rig: &Headless) -> (i64, usize, usize, usize) {
    let [recovery] = rig.recoveries[..] else {
        panic!("{:?}", rig.recoveries);
    };
    recovery
}

#[test]
fn a_step_inside_a_rebuild_is_returned_by_it() {
    let acts = vec![(0, Act::Choose(0)), (8_000, Act::Close)];
    let (rig, _events, ran) = run(Refusal::Missing, acts, |rig| {
        decided(rig);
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
    let began_at = rig.decision_looks[begun - 1].1;
    assert!(began_at < choice + 1_500 * MS, "{began_at} from {choice}");
    assert!(
        step >= choice + 1_500 * MS && step < answered,
        "{step} {answered}"
    );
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

#[test]
fn the_page_entry_is_served_inside_a_rebuild() {
    let acts = vec![(0, Act::Practice(P)), (10_000, Act::Close)];
    let (rig, _events, ran) = run(Refusal::Missing, acts, |rig| {
        decided(rig);
        rig.read_step_ms = 0;
        rig.screen_fails_in_jobs = true;
        rig.recovery_polls = 40;
        rig.recovery_poll_ms = 50;
    });
    ran.unwrap();
    let choice = chosen_at(&rig, P);
    let (answered, begun, looks, idles) = one_recovery(&rig);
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

#[test]
fn a_refusal_in_hand_outranks_a_rebuild_and_the_deadline() {
    let acts = vec![(0, Act::Choose(2)), (6_000, Act::Close)];
    let (rig, _events, ran) = run(Refusal::Bank, acts, |rig| {
        decided(rig);
        rig.read_step_ms = 0;
        rig.refuse_load_at_deadline = true;
        rig.screen_fails_in_decision = Some(500);
    });
    ran.unwrap();
    let choice = chosen_at(&rig, 2);
    assert!(!rig.refused_at.is_empty(), "{:?}", rig.seen);
    assert!(rig.refused_at[0] >= choice + 1_500 * MS);
    assert!(rig.recoveries.is_empty(), "rebuilt: {:?}", rig.recoveries);
    assert!(rig.deadline_steps.is_empty(), "stepped");
    assert!(rig.loading_pages.is_empty(), "the loading state shown");
}

#[test]
fn a_terminal_event_ends_the_run_inside_a_rebuild() {
    let acts = vec![(0, Act::Choose(0)), (1_000, Act::Close)];
    let (rig, _events, ran) = run(Refusal::Missing, acts, |rig| {
        decided(rig);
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

#[test]
fn a_refusal_at_the_deadline_does_not_wait_for_a_rebuild() {
    let acts = vec![(0, Act::Choose(2)), (20_000, Act::Close)];
    let (rig, _events, ran) = run(Refusal::Bank, acts, |rig| {
        decided(rig);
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

#[test]
fn a_leaving_look_begins_no_rebuild() {
    let acts = vec![(0, Act::Choose(0)), (500, Act::Close)];
    let (rig, _events, ran) = run(Refusal::Missing, acts, |rig| {
        decided(rig);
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

fn skin(scene: i64, fadeout: i64) -> DecisionShown {
    skin_input(scene, fadeout, scene + fadeout)
}

fn skin_input(scene: i64, fadeout: i64, input: i64) -> DecisionShown {
    DecisionShown::Skin {
        slot: 0,
        generation: 1,
        scene: TimeUs(scene * MS),
        fadeout: TimeUs(fadeout * MS),
        input: TimeUs(input * MS),
    }
}

fn skinned(rig: &mut Headless) {
    rig.shown = Some(skin(2_500, 500));
    rig.read_step_ms = 0;
}

fn one_step(rig: &Headless) -> i64 {
    let [step] = rig.deadline_steps[..] else {
        panic!("{:?}", rig.deadline_steps);
    };
    step
}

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

#[test]
fn hook_off_runs_no_decision_screen() {
    let acts = vec![
        (0, Act::Choose(0)),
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

fn skinned_with(rig: &mut Headless, keys: &[(i64, game::DecisionCommand)]) {
    rig.shown = Some(skin_input(2_500, 500, 800));
    rig.read_step_ms = 0;
    rig.decision_keys = keys.iter().map(|&(ms, k)| (ms * MS, k)).collect();
}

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
        assert_eq!(rig.refusal_reasons, ["refused at the step"], "{served:?}");
        assert!(rig.deadline_steps.is_empty(), "{served:?}: stepped");
        assert!(rig.loading_pages.is_empty(), "{served:?}: loading shown");
        assert!(rig.opened_at.is_empty(), "{served:?}: opened");
    }
}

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
