use std::os::windows::io::{AsRawHandle as _, OwnedHandle};
use std::path::PathBuf;
#[cfg(test)]
use std::sync::atomic::AtomicI64;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender, TryRecvError, TrySendError};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::Thread;
use std::time::{Duration, Instant};

use skin_model::media::control::{Command, Matrix, Range, Reply, SeekTo};
use skin_model::media::{self, Geometry, Reader, State, Window};
use windows::Win32::Foundation::HANDLE;
use windows::Win32::System::Memory::{
    FILE_MAP_ALL_ACCESS, MEMORY_MAPPED_VIEW_ADDRESS, MapViewOfFile, UnmapViewOfFile,
};
use windows::Win32::System::Threading::SetEvent;

use super::launch::{LaunchError, Setup};
use super::strikes::Strikes;
use super::{Kind, OpenError, Taken, Worker};

#[derive(Clone, Copy, Debug)]
pub struct Deadlines {
    pub answer: Duration,
    pub close: Duration,
    pub transport: Duration,
    pub heartbeat: Duration,
    pub progress: Duration,
    pub tick: Duration,
}

impl Deadlines {
    pub const GAME: Self = Self {
        answer: Duration::from_secs(2),
        close: Duration::from_secs(1),
        transport: Duration::from_secs(2),
        heartbeat: Duration::from_secs(2),
        progress: Duration::from_secs(2),
        tick: Duration::from_millis(100),
    };
}

pub const PREPARATION: Duration = Duration::from_secs(3);

/// A process's handles, its pipe's with them, close before its own handle
/// is signalled, a moment a loaded machine draws out.
const PIPE_END_GRACE: Duration = Duration::from_millis(500);

const PLAYERS: u8 = 8;

const REQUESTS: usize = 32;

use super::movie::{Cell, Outcome, Stage, Then};
pub use super::movie::{Loss, Runs, Status, Waker};

pub struct Movie {
    cell: Cell,
    live: OnceLock<Live>,
    freed: AtomicU64,
    pub runs: Runs,
    chart: bool,
    #[cfg(test)]
    seek_at: AtomicI64,
}

impl Movie {
    pub fn new(generation: u64) -> Arc<Self> {
        Self::made(generation, false)
    }

    pub fn chart(generation: u64) -> Arc<Self> {
        Self::made(generation, true)
    }

    fn made(generation: u64, chart: bool) -> Arc<Self> {
        Arc::new(Self {
            cell: Cell::new(generation),
            live: OnceLock::new(),
            freed: AtomicU64::new(0),
            runs: Runs::default(),
            chart,
            #[cfg(test)]
            seek_at: AtomicI64::new(0),
        })
    }

    pub const fn is_chart(&self) -> bool {
        self.chart
    }

    #[cfg(test)]
    pub fn wanted(&self) -> u64 {
        self.runs.wanted()
    }

    pub fn empty(&self) -> u64 {
        self.runs.empty()
    }

    pub fn open_end(&self) -> u64 {
        self.runs.open()
    }

    #[cfg(test)]
    pub fn end_run(&self, run: u64, empty: bool) {
        if empty {
            self.runs.found_empty(run);
        }
        self.runs.end(run);
    }

    pub fn want(&self, run: u64) {
        self.runs.want(run);
    }

    pub fn ended(&self) -> u64 {
        self.runs.ended()
    }

    #[cfg(test)]
    pub fn seek_from(&self, at: i64) {
        self.seek_at.store(at, Ordering::Release);
    }

    fn seek_at(&self) -> i64 {
        #[cfg(test)]
        return self.seek_at.load(Ordering::Acquire);
        #[cfg(not(test))]
        0
    }

    pub fn status(&self) -> Status {
        self.cell.status()
    }

    pub const fn generation(&self) -> u64 {
        self.cell.generation()
    }

    pub fn live(&self) -> Option<&Live> {
        self.live.get()
    }

    pub fn lose(&self, why: Loss) -> bool {
        self.cell.lose(why)
    }

    pub fn loss(&self) -> Option<Loss> {
        self.cell.loss()
    }

    pub fn expire(&self) {
        self.cell.expire();
    }

    pub fn settled(&self) -> bool {
        self.cell.settled()
    }

    pub fn staged_first(&self) {
        self.cell.staged_first();
    }

    #[cfg(all(test, feature = "dev-tools"))]
    pub fn live_here(generation: u64, width: u32, height: u32) -> Arc<Self> {
        let geometry = Geometry::new(width, height).unwrap();
        let ring = Ring::new(geometry).unwrap();
        let window = Window {
            first: 0,
            last: i64::MAX,
        };
        let reader = Reader::new(ring.words(), geometry, window).unwrap();
        let movie = Self::new(generation);
        let live = Live {
            ring,
            reader: Mutex::new(Some(reader)),
            width,
            height,
            duration: i64::MAX,
            matrix: Matrix::Bt709,
            range: Range::Limited,
        };
        assert!(movie.live.set(live).is_ok());
        assert!(movie.cell.go_live());
        movie
    }

    #[cfg(feature = "dev-tools")]
    pub fn freed_total(&self) -> u64 {
        self.freed.load(Ordering::Acquire)
    }

    pub fn freed(&self, total: u64) {
        let before = self.freed.swap(total, Ordering::AcqRel);
        if total != before
            && let Some(live) = self.live()
        {
            live.ring.signal();
        }
    }
}

pub struct Live {
    pub ring: Ring,
    pub reader: Mutex<Option<Reader>>,
    pub width: u32,
    pub height: u32,
    pub duration: i64,
    pub matrix: Matrix,
    pub range: Range,
}

pub struct Ring {
    section: OwnedHandle,
    event: OwnedHandle,
    view: MEMORY_MAPPED_VIEW_ADDRESS,
    len: usize,
}

// SAFETY: the view is touched only through the atomics `words` gives; the
// handles are values any thread may use.
unsafe impl Send for Ring {}
// SAFETY: as above.
unsafe impl Sync for Ring {}

impl Ring {
    fn new(geometry: Geometry) -> windows::core::Result<Self> {
        let (section, event) =
            super::ring_objects(u64::try_from(geometry.bytes()).unwrap_or(u64::MAX))?;
        // SAFETY: the section just made, mapped whole.
        let view = unsafe {
            MapViewOfFile(
                HANDLE(section.as_raw_handle()),
                FILE_MAP_ALL_ACCESS,
                0,
                0,
                0,
            )
        };
        if view.Value.is_null() {
            return Err(windows::core::Error::from_thread());
        }
        Ok(Self {
            section,
            event,
            view,
            len: geometry.words(),
        })
    }

    pub fn words(&self) -> &[std::sync::atomic::AtomicU64] {
        // SAFETY: the view holds `len` words, mapped while this value
        // lives, and every access goes through the atomics.
        unsafe { std::slice::from_raw_parts(self.view.Value.cast(), self.len) }
    }

    pub fn signal(&self) {
        // SAFETY: the ring's event.
        let _ = unsafe { SetEvent(HANDLE(self.event.as_raw_handle())) };
    }
}

impl Drop for Ring {
    fn drop(&mut self) {
        // SAFETY: the view this ring mapped, unused after this.
        let _ = unsafe { UnmapViewOfFile(self.view) };
    }
}

enum Request {
    Open {
        movie: Arc<Movie>,
        file: std::fs::File,
        looping: bool,
    },
    #[cfg(test)]
    Stuff(usize),
    #[cfg(test)]
    Post(u32),
}

enum Inner {
    Launched(Result<Worker, LaunchError>),
}

#[derive(Clone)]
pub struct Launching {
    pub installation: PathBuf,
    pub data: PathBuf,
    pub setup: Setup,
}

#[cfg(test)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    Launched {
        pid: u32,
    },
    Lost {
        why: Loss,
    },
    Terminated {
        pid: u32,
        why: Loss,
    },
    Unbeaten {
        pid: u32,
        since: Duration,
        beaten: bool,
    },
    Progressed {
        player: u8,
        progress: u64,
        at: Duration,
    },
    Accepted {
        pid: u32,
    },
    Reaped {
        pid: u32,
    },
    Seek {
        run: u64,
        id: u32,
    },
    Play {
        player: u8,
        id: u32,
    },
    Sought {
        run: u64,
        landed: Option<i64>,
    },
    Ended {
        run: u64,
    },
    Opened,
    Closed,
    Noted {
        why: Loss,
    },
    QueuedBeat,
    Stage {
        name: &'static str,
        load: u64,
    },
}

struct Shared {
    generation: AtomicU64,
    pid: AtomicU32,
    queue_lost: AtomicU32,
    quit: AtomicBool,
    #[cfg(test)]
    transport: Mutex<Option<Arc<super::writer::Transport>>>,
    #[cfg(test)]
    closes: Mutex<Option<Arc<AtomicU64>>>,
    #[cfg(test)]
    events: Mutex<Vec<(Duration, Event)>>,
    #[cfg(test)]
    origin: Instant,
    #[cfg(test)]
    beats: Mutex<Vec<Duration>>,
    #[cfg(test)]
    refused: Arc<AtomicBool>,
    #[cfg(test)]
    unchecked: AtomicBool,
}

impl Shared {
    fn terminate(&self, worker: &Worker) {
        #[cfg(test)]
        if self.unchecked.load(Ordering::Acquire) {
            worker.terminate_hung_unchecked();
            return;
        }
        worker.terminate_hung();
    }

    #[cfg(test)]
    fn event(&self, event: Event) {
        if let Ok(mut events) = self.events.lock() {
            events.push((self.origin.elapsed(), event));
        }
    }
}

macro_rules! event {
    ($shared:expr, $event:expr) => {
        #[cfg(test)]
        $shared.event($event);
    };
}

#[cfg(feature = "dev-tools")]
pub struct Observer {
    pub now: fn() -> Option<i64>,
    pub lost: fn(Loss, bool, Option<i64>, u64),
    pub fired: fn(i64),
    pub waiting: fn(Waiting, Option<i64>),
    pub stage: fn(&'static str, u64),
    pub load: fn() -> u64,
}

#[cfg(feature = "dev-tools")]
pub static OBSERVER: OnceLock<Observer> = OnceLock::new();

#[cfg(feature = "dev-tools")]
fn observe_now() -> Option<i64> {
    OBSERVER.get().and_then(|o| (o.now)())
}

#[cfg(feature = "dev-tools")]
fn observe_lost(why: Loss, chart: bool, at: Option<i64>, freed: u64) {
    if let Some(o) = OBSERVER.get() {
        (o.lost)(why, chart, at, freed);
    }
}

#[cfg(feature = "dev-tools")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Waiting {
    pub player: u8,
    pub generation: u64,
    pub chart: bool,
    pub published: u64,
    pub freed: u64,
}

#[cfg(feature = "dev-tools")]
#[derive(Default)]
struct Relay {
    fire: Option<PathBuf>,
    fired: bool,
    ask: Option<PathBuf>,
    noted: Option<Vec<(u8, u64, u64)>>,
    answered: bool,
    hold: Option<PathBuf>,
    held_since: Option<Instant>,
}

#[cfg(feature = "dev-tools")]
impl Relay {
    fn from_env() -> Self {
        Self {
            fire: std::env::var_os("TAPESTRY_DEV_FAULT_ACK").map(PathBuf::from),
            ask: std::env::var_os("TAPESTRY_DEV_WAIT_ASK").map(PathBuf::from),
            hold: std::env::var_os("TAPESTRY_DEV_PREPARATION_GATE").map(PathBuf::from),
            ..Self::default()
        }
    }
}

#[cfg(feature = "dev-tools")]
const GATE_BOUND: Duration = Duration::from_secs(60);

#[cfg(feature = "dev-tools")]
pub static PREPARATION_HELD: AtomicBool = AtomicBool::new(false);

#[cfg(feature = "dev-tools")]
pub(crate) fn file_gate(var: &str) {
    let Some(gate) = std::env::var_os(var) else {
        return;
    };
    let gate = std::path::Path::new(&gate);
    if !gate.exists() {
        return;
    }
    let mut reached = gate.as_os_str().to_owned();
    reached.push(".reached");
    let _ = std::fs::write(&reached, b"");
    let begun = Instant::now();
    while gate.exists() && begun.elapsed() < GATE_BOUND {
        std::thread::sleep(Duration::from_millis(10));
    }
    let _ = std::fs::remove_file(&reached);
}

#[cfg(feature = "dev-tools")]
fn observe_stage(name: &'static str, load: u64) {
    if let Some(o) = OBSERVER.get() {
        (o.stage)(name, load);
    }
}

#[cfg(feature = "dev-tools")]
fn current_load() -> u64 {
    OBSERVER.get().map_or(0, |o| (o.load)())
}

#[cfg(all(test, not(feature = "dev-tools")))]
const fn current_load() -> u64 {
    0
}

macro_rules! lost {
    ($shared:expr, $movie:expr, $why:expr, $seen:ident) => {{
        #[cfg(any(test, feature = "dev-tools"))]
        let why: Loss = $why;
        event!($shared, Event::Lost { why });
        #[cfg(feature = "dev-tools")]
        observe_lost(why, $movie.chart, $seen, $movie.freed_total());
    }};
}

macro_rules! lose {
    ($shared:expr, $movie:expr, $why:expr) => {{
        #[cfg(feature = "dev-tools")]
        let seen = observe_now();
        let why: Loss = $why;
        if $movie.lose(why) {
            lost!($shared, $movie, why, seen);
        }
    }};
}

macro_rules! stage {
    ($shared:expr, $name:expr, $load:expr) => {{
        #[cfg(any(test, feature = "dev-tools"))]
        let (name, load): (&'static str, u64) = ($name, $load);
        event!($shared, Event::Stage { name, load });
        #[cfg(feature = "dev-tools")]
        observe_stage(name, load);
    }};
}

pub struct Session {
    tx: SyncSender<Request>,
    shared: Arc<Shared>,
    thread: Thread,
}

impl Session {
    pub fn start(launching: Launching, deadlines: Deadlines) -> std::io::Result<Self> {
        Self::spawn(launching, deadlines, |_| {})
    }

    #[cfg(test)]
    pub fn start_held(
        launching: Launching,
        deadlines: Deadlines,
        turn: impl FnMut(Held) + Send + 'static,
    ) -> std::io::Result<Self> {
        Self::spawn(launching, deadlines, move |s| s.turn = Some(Box::new(turn)))
    }

    fn spawn(
        launching: Launching,
        deadlines: Deadlines,
        set: impl FnOnce(&mut Supervisor) + Send + 'static,
    ) -> std::io::Result<Self> {
        let (tx, rx) = mpsc::sync_channel(REQUESTS);
        let shared = Arc::new(Shared {
            generation: AtomicU64::new(0),
            pid: AtomicU32::new(0),
            queue_lost: AtomicU32::new(0),
            quit: AtomicBool::new(false),
            #[cfg(test)]
            transport: Mutex::new(None),
            #[cfg(test)]
            closes: Mutex::new(None),
            #[cfg(test)]
            events: Mutex::new(Vec::new()),
            #[cfg(test)]
            origin: Instant::now(),
            #[cfg(test)]
            beats: Mutex::new(Vec::new()),
            #[cfg(test)]
            refused: Arc::default(),
            #[cfg(test)]
            unchecked: AtomicBool::new(false),
        });
        let thread = {
            let shared = Arc::clone(&shared);
            std::thread::Builder::new()
                .name("media session".to_owned())
                .spawn(move || {
                    let mut supervisor = Supervisor::new(launching, deadlines, shared);
                    set(&mut supervisor);
                    supervisor.run(&rx);
                })?
                .thread()
                .clone()
        };
        Ok(Self { tx, shared, thread })
    }

    pub fn enter(&self, generation: u64) {
        self.shared.generation.store(generation, Ordering::SeqCst);
    }

    pub fn open(&self, movie: &Arc<Movie>, file: std::fs::File, looping: bool) {
        let request = Request::Open {
            movie: Arc::clone(movie),
            file,
            looping,
        };
        match self.tx.try_send(request) {
            Ok(()) => self.thread.unpark(),
            Err(TrySendError::Full(_) | TrySendError::Disconnected(_)) => {
                if movie.lose(Loss::Queue) {
                    self.shared.queue_lost.fetch_add(1, Ordering::Relaxed);
                }
            }
        }
    }

    pub fn pid(&self) -> u32 {
        self.shared.pid.load(Ordering::Acquire)
    }

    pub fn waker(&self) -> Waker {
        Waker::new(self.thread.clone())
    }

    #[cfg(test)]
    pub fn written(&self, id: u32) -> Option<Duration> {
        let transport = self.shared.transport.lock().ok()?.clone()?;
        let at = transport.written(id).ok()??;
        Some(at.saturating_duration_since(self.shared.origin))
    }

    #[cfg(test)]
    pub fn closes_queued(&self) -> u64 {
        self.shared
            .closes
            .lock()
            .ok()
            .and_then(|c| c.as_ref().map(|c| c.load(Ordering::SeqCst)))
            .unwrap_or(0)
    }

    #[cfg(test)]
    pub fn now(&self) -> Duration {
        self.shared.origin.elapsed()
    }

    #[cfg(test)]
    pub fn beats(&self) -> Vec<Duration> {
        self.shared
            .beats
            .lock()
            .map(|b| b.clone())
            .unwrap_or_default()
    }

    #[cfg(test)]
    pub fn stuff(&self, len: usize) {
        if self.tx.try_send(Request::Stuff(len)).is_ok() {
            self.thread.unpark();
        }
    }

    #[cfg(test)]
    pub fn post_job_message(&self, message: u32) {
        if self.tx.try_send(Request::Post(message)).is_ok() {
            self.thread.unpark();
        }
    }

    #[cfg(test)]
    pub fn refuse_terminations(&self, refused: bool) {
        self.shared.refused.store(refused, Ordering::Release);
    }

    #[cfg(test)]
    pub fn terminate_unchecked(&self) {
        self.shared.unchecked.store(true, Ordering::Release);
    }

    #[cfg(test)]
    pub fn events(&self) -> Vec<(Duration, Event)> {
        self.shared
            .events
            .lock()
            .map(|e| e.clone())
            .unwrap_or_default()
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.shared.quit.store(true, Ordering::Release);
        self.thread.unpark();
    }
}

struct Player {
    id: u8,
    movie: Arc<Movie>,
    file: Option<std::fs::File>,
    looping: bool,
    stage: Stage,
    queued: Instant,
    written: Option<Instant>,
    progress: (u64, Instant),
    noted: bool,
    held: Option<Probe>,
    sought: u64,
    #[cfg(any(test, feature = "dev-tools"))]
    load: u64,
}

#[derive(Clone, Copy, Debug)]
struct Probe {
    width: u32,
    height: u32,
    duration: i64,
    matrix: Matrix,
    range: Range,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    Defer,
    Admit,
    Refuse,
}

pub fn total(earlier_pending: bool, charged: u64, pixels: u64) -> Verdict {
    if earlier_pending {
        Verdict::Defer
    } else if charged.saturating_add(pixels) <= skin_model::movie::MAX_MOVIE_PIXELS {
        Verdict::Admit
    } else {
        Verdict::Refuse
    }
}

impl Player {
    fn live(&self) -> bool {
        !matches!(self.stage, Stage::Closing(_) | Stage::Idle)
            && self.movie.status() != Status::Lost
    }

    fn awaited(&self, deadlines: &Deadlines) -> Option<(u32, Duration)> {
        if self.held.is_some() {
            return None;
        }
        match self.stage {
            Stage::Opening(id) | Stage::Playing(id) | Stage::Seeking { id, .. } => {
                Some((id, deadlines.answer))
            }
            Stage::Closing(id) => Some((id, deadlines.close)),
            Stage::Queued | Stage::Live | Stage::Idle => None,
        }
    }

    fn wait_on(&mut self, stage: Stage) {
        self.stage = stage;
        self.queued = Instant::now();
        self.written = None;
    }
}

struct Notes {
    tx: SyncSender<String>,
    dropped: u32,
}

impl Notes {
    const LINES: usize = 64;

    fn start() -> Self {
        let (tx, rx) = mpsc::sync_channel::<String>(Self::LINES);
        let spawned = std::thread::Builder::new()
            .name("media session log".to_owned())
            .spawn(move || {
                while let Ok(line) = rx.recv() {
                    log::warn!("media session: {line}");
                }
            });
        if let Err(e) = spawned {
            log::warn!("media session: its log's thread did not start ({e})");
        }
        Self { tx, dropped: 0 }
    }

    fn note(&mut self, line: String) {
        if self.dropped > 0 {
            let dropped = format!("{} lines dropped", self.dropped);
            if self.tx.try_send(dropped).is_err() {
                self.dropped = self.dropped.saturating_add(1);
                return;
            }
            self.dropped = 0;
        }
        if self.tx.try_send(line).is_err() {
            self.dropped = self.dropped.saturating_add(1);
        }
    }
}

struct Supervisor {
    launching: Launching,
    deadlines: Deadlines,
    shared: Arc<Shared>,
    inner_tx: SyncSender<Inner>,
    inner_rx: Receiver<Inner>,
    worker: Option<Worker>,
    launching_now: bool,
    marked: bool,
    pipe_end: Option<Instant>,
    players: Vec<Player>,
    dying: Vec<Worker>,
    strikes: Strikes,
    notes: Notes,
    queue_noted: u32,
    charged: (u64, u64),
    #[cfg(any(test, feature = "dev-tools"))]
    launch_load: u64,
    #[cfg(test)]
    ring_fails: bool,
    #[cfg(test)]
    sent: Vec<Command>,
    #[cfg(test)]
    turn: Option<Box<dyn FnMut(Held) + Send>>,
    #[cfg(feature = "dev-tools")]
    relay: Relay,
}

#[cfg(test)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Held {
    Taken,
    Peered,
    Judged,
    Dropping,
    Looked,
}

impl Supervisor {
    fn new(launching: Launching, deadlines: Deadlines, shared: Arc<Shared>) -> Self {
        let (inner_tx, inner_rx) = mpsc::sync_channel(4);
        Self {
            launching,
            deadlines,
            shared,
            inner_tx,
            inner_rx,
            worker: None,
            launching_now: false,
            #[cfg(any(test, feature = "dev-tools"))]
            launch_load: 0,
            marked: false,
            pipe_end: None,
            players: Vec::new(),
            dying: Vec::new(),
            strikes: Strikes::default(),
            notes: Notes::start(),
            queue_noted: 0,
            charged: (0, 0),
            #[cfg(test)]
            ring_fails: false,
            #[cfg(test)]
            sent: Vec::new(),
            #[cfg(test)]
            turn: None,
            #[cfg(feature = "dev-tools")]
            relay: Relay::from_env(),
        }
    }

    fn run(mut self, rx: &Receiver<Request>) {
        loop {
            let mut gone = false;
            for _ in 0..REQUESTS {
                match rx.try_recv() {
                    Ok(request) => self.request(request),
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        gone = true;
                        break;
                    }
                }
            }
            #[cfg(test)]
            if let Some(turn) = &mut self.turn {
                turn(Held::Taken);
            }
            if gone || self.shared.quit.load(Ordering::Acquire) {
                break;
            }
            self.look();
            self.note_losses();
            #[cfg(feature = "dev-tools")]
            self.relay();
            #[cfg(test)]
            if let Some(turn) = &mut self.turn {
                turn(Held::Looked);
            }
            std::thread::park_timeout(self.deadlines.tick);
        }
        self.quit(rx);
    }

    fn request(&mut self, request: Request) {
        match request {
            Request::Open {
                movie,
                file,
                looping,
            } => self.queue(movie, file, looping),
            #[cfg(test)]
            Request::Stuff(len) => self.stuff(len),
            #[cfg(test)]
            Request::Post(message) => {
                if let Some(worker) = &self.worker {
                    let _ = worker.post_job_message(message);
                }
            }
        }
    }

    #[cfg(test)]
    fn stuff(&self, len: usize) {
        use std::io::Write as _;
        if let Some(worker) = &self.worker {
            let mut pipe = worker.commands_again();
            std::thread::spawn(move || {
                let _ = pipe.write_all(&vec![0; len]);
            });
        }
    }

    fn queue(&mut self, movie: Arc<Movie>, file: std::fs::File, looping: bool) {
        if movie.status() == Status::Lost {
            return;
        }
        let now = Instant::now();
        self.players.push(Player {
            id: 0,
            movie,
            file: Some(file),
            looping,
            stage: Stage::Queued,
            queued: now,
            written: None,
            progress: (0, now),
            noted: false,
            held: None,
            sought: 1,
            #[cfg(any(test, feature = "dev-tools"))]
            load: 0,
        });
    }

    fn look(&mut self) {
        self.take_launch();
        self.reap();
        let generation = self.shared.generation.load(Ordering::Acquire);
        self.drop_players(|p| {
            !(p.stage == Stage::Queued
                && (p.movie.generation() != generation || p.movie.status() == Status::Lost))
        });
        if self.players.iter().any(|p| p.stage == Stage::Queued)
            && self.worker.is_none()
            && !self.launching_now
        {
            self.launch();
        }
        if self.worker.is_none() {
            return;
        }
        #[cfg(test)]
        if let Some(worker) = &self.worker
            && let Ok(mut beats) = self.shared.beats.lock()
        {
            *beats = worker.beats();
        }
        if let Some(why) = self.worker_failure() {
            self.fail_worker(why);
            return;
        }
        let now = Instant::now();
        self.take_replies();
        let Some(worker) = self.worker.as_ref() else {
            return;
        };
        let settled = !worker.in_hand();
        self.take_replies();
        if self.worker.is_none() {
            return;
        }
        if self.pipe_end.is_some() {
            self.judge(generation, now, settled, false);
            if self.marked && !self.players.iter().any(Player::live) {
                self.fail_worker(Loss::Answer);
            }
            return;
        }
        self.start_queued();
        self.retry_held();
        if self.worker.is_none() {
            return;
        }
        if let Err(why) = self.seek_wanted(generation) {
            self.fail_worker(why);
            return;
        }
        self.lose_peers();
        #[cfg(test)]
        if let Some(turn) = &mut self.turn {
            turn(Held::Peered);
        }
        self.judge(generation, now, settled, true);
        #[cfg(test)]
        if let Some(turn) = &mut self.turn {
            turn(Held::Judged);
        }
        if self.marked && !self.players.iter().any(Player::live) {
            for i in 0..self.players.len() {
                let open = self.players.get(i).is_some_and(|p| {
                    !matches!(p.stage, Stage::Closing(_) | Stage::Idle | Stage::Queued)
                });
                if open && let Err(why) = self.close(i) {
                    self.fail_worker(why);
                    return;
                }
            }
            self.fail_worker(Loss::Answer);
        }
    }

    fn note_losses(&mut self) {
        let queue = self.shared.queue_lost.load(Ordering::Relaxed);
        if queue != self.queue_noted {
            let n = queue.wrapping_sub(self.queue_noted);
            self.queue_noted = queue;
            self.notes.note(format!(
                "{n} videos lost at the hand-off ({:?})",
                Loss::Queue
            ));
        }
        for p in &mut self.players {
            if !p.noted
                && let Some(why) = p.movie.loss()
            {
                p.noted = true;
                self.notes.note(why.line());
                event!(self.shared, Event::Noted { why });
            }
        }
    }

    fn launch(&mut self) {
        #[cfg(any(test, feature = "dev-tools"))]
        {
            self.launch_load = current_load();
        }
        stage!(self.shared, "media_launch_start", self.launch_load);
        let launching = self.launching.clone();
        let tx = self.inner_tx.clone();
        let spawned = std::thread::Builder::new()
            .name("media worker launch".to_owned())
            .spawn(move || {
                #[cfg(feature = "dev-tools")]
                file_gate("TAPESTRY_DEV_LAUNCH_GATE");
                let launched =
                    Worker::launch(&launching.installation, &launching.data, &launching.setup);
                let _ = tx.send(Inner::Launched(launched));
            });
        match spawned {
            Ok(_) => self.launching_now = true,
            Err(e) => {
                self.lose_queued(Loss::Launch);
                self.notes
                    .note(format!("the launch's thread did not start ({e})"));
            }
        }
    }

    fn take_launch(&mut self) {
        let Ok(Inner::Launched(launched)) = self.inner_rx.try_recv() else {
            return;
        };
        self.launching_now = false;
        stage!(self.shared, "media_launch_end", self.launch_load);
        match launched {
            Ok(worker) => {
                self.shared.pid.store(worker.pid(), Ordering::Release);
                event!(self.shared, Event::Launched { pid: worker.pid() });
                #[cfg(test)]
                if let Ok(mut transport) = self.shared.transport.lock() {
                    *transport = worker.transport().cloned();
                }
                #[cfg(test)]
                if let Ok(mut closes) = self.shared.closes.lock() {
                    *closes = Some(worker.closes());
                }
                #[cfg(test)]
                let worker = worker.refusing_when(Arc::clone(&self.shared.refused));
                self.notes.note(format!("worker {} launched", worker.pid()));
                self.worker = Some(worker);
                self.marked = false;
                self.pipe_end = None;
            }
            Err(e) => {
                self.lose_queued(Loss::Launch);
                self.notes
                    .note(format!("the worker could not be launched ({e})"));
            }
        }
    }

    fn lose_queued(&mut self, why: Loss) {
        for p in &self.players {
            if p.stage == Stage::Queued {
                lose!(self.shared, p.movie, why);
            }
        }
        self.drop_players(|p| p.stage != Stage::Queued);
    }

    fn worker_failure(&mut self) -> Option<Loss> {
        let worker = self.worker.as_ref()?;
        if worker.replies_failed() {
            return Some(Loss::Transport);
        }
        if worker.end().is_some() {
            return Some(Self::ended(worker));
        }
        let mut pipe = self.pipe_end.is_some();
        match worker.transport() {
            Some(t) if t.ended() => pipe = true,
            Some(t) if t.stuck_for().is_some_and(|d| d > self.deadlines.transport) => {
                return Some(Loss::Transport);
            }
            Some(_) => {}
            None => return Some(Loss::Transport),
        }
        let since_beat = worker.since_beat();
        let beat_late = since_beat > self.deadlines.heartbeat;
        #[cfg(test)]
        let (pid, beaten) = (worker.pid(), worker.beaten_at_last_read());
        if pipe && let Some(why) = self.pipe_ended() {
            return Some(why);
        }
        #[cfg(test)]
        if beat_late {
            self.shared.event(Event::Unbeaten {
                pid,
                since: since_beat,
                beaten,
            });
        }
        beat_late.then_some(Loss::Heartbeat)
    }

    fn ended(worker: &Worker) -> Loss {
        if worker.replies_failed() {
            Loss::Transport
        } else {
            Loss::Ended
        }
    }

    fn pipe_ended(&mut self) -> Option<Loss> {
        if let Some(worker) = self.worker.as_ref().filter(|w| w.exited()) {
            return Some(Self::ended(worker));
        }
        let seen = *self.pipe_end.get_or_insert_with(Instant::now);
        (seen.elapsed() >= PIPE_END_GRACE).then_some(Loss::Transport)
    }

    fn fail_worker(&mut self, why: Loss) {
        for p in &self.players {
            if p.stage != Stage::Queued {
                lose!(self.shared, p.movie, why);
            }
        }
        let pid = self.worker.as_ref().map(Worker::pid);
        if let Some(worker) = self.worker.take() {
            self.shared.terminate(&worker);
            event!(
                self.shared,
                Event::Terminated {
                    pid: worker.pid(),
                    why
                }
            );
            if worker.ended_for_hang() {
                event!(self.shared, Event::Accepted { pid: worker.pid() });
            }
            self.shared.pid.store(0, Ordering::Release);
            self.dying.push(worker);
        }
        self.marked = false;
        self.pipe_end = None;
        self.drop_players(|p| p.stage == Stage::Queued);
        if let Some(pid) = pid {
            self.notes.note(format!("worker {pid} fails ({why:?})"));
        }
    }

    fn reap(&mut self) {
        self.dying.retain_mut(|w| {
            if w.reap(&mut self.strikes, |_| {}).is_some() {
                event!(self.shared, Event::Reaped { pid: w.pid() });
                return false;
            }
            if w.retry_hung() {
                event!(self.shared, Event::Accepted { pid: w.pid() });
                self.notes
                    .note(format!("worker {} ended on a retried termination", w.pid()));
            }
            true
        });
    }

    fn free_id(&self) -> Option<u8> {
        (1..=PLAYERS).find(|id| self.players.iter().all(|p| p.id != *id))
    }

    fn start_queued(&mut self) {
        let mut failure = None;
        for i in 0..self.players.len() {
            let Some(p) = self.players.get(i) else { break };
            if p.stage != Stage::Queued || p.movie.status() == Status::Lost {
                continue;
            }
            let Some(id) = self.free_id() else { break };
            let (Some(worker), Some(p)) = (self.worker.as_mut(), self.players.get_mut(i)) else {
                break;
            };
            let Some(file) = p.file.take() else { continue };
            match worker.open(id, &file, &self.strikes) {
                Ok(open) => {
                    p.id = id;
                    p.wait_on(Stage::Opening(open));
                    event!(self.shared, Event::Opened);
                    #[cfg(any(test, feature = "dev-tools"))]
                    {
                        p.load = current_load();
                    }
                    if p.movie.chart {
                        stage!(self.shared, "video_probes_start", p.load);
                    }
                }
                Err(OpenError::Struck) => {
                    p.movie.lose(Loss::Struck);
                    p.stage = Stage::Idle;
                }
                Err(OpenError::Pipe(_)) => {
                    p.id = id;
                    p.stage = Stage::Idle;
                    p.movie.lose(Loss::Transport);
                    failure = Some(Loss::Transport);
                }
                Err(OpenError::Occupied | OpenError::System(_)) => {
                    p.movie.lose(Loss::Open);
                    p.stage = Stage::Idle;
                }
            }
        }
        self.drop_players(|p| !(p.stage == Stage::Idle && p.id == 0));
        if let Some(why) = failure {
            self.fail_worker(why);
        }
    }

    fn take_replies(&mut self) {
        loop {
            let Some(worker) = self.worker.as_ref() else {
                return;
            };
            match worker.take_reply() {
                Taken::Reply(at, reply) => {
                    if let Err(why) = self.take(at, &reply) {
                        self.fail_worker(why);
                        return;
                    }
                    self.forget_freed();
                }
                Taken::Empty => return,
                Taken::Ended => {
                    let why = if worker.replies_failed() {
                        Some(Loss::Transport)
                    } else {
                        self.pipe_ended()
                    };
                    if let Some(why) = why {
                        self.fail_worker(why);
                    }
                    return;
                }
            }
        }
    }

    fn written(&mut self, i: usize, id: u32) -> Option<Instant> {
        let transport = self.worker.as_ref().and_then(Worker::transport).cloned();
        let p = self.players.get_mut(i)?;
        if p.written.is_none() {
            p.written = match transport.map(|t| t.written(id)) {
                Some(Ok(at)) => at,
                Some(Err(())) => Some(p.queued),
                None => None,
            };
        }
        p.written
    }

    fn take(&mut self, at: Instant, reply: &Reply) -> Result<(), Loss> {
        #[cfg(test)]
        if matches!(reply, Reply::Beat) {
            self.shared.event(Event::QueuedBeat);
        }
        let (player, outcome) = match *reply {
            Reply::Probed { player, id, .. } => (player, Some(Outcome::Probed(id))),
            Reply::Refused { player, id, .. } => (player, Some(Outcome::Refused(id))),
            Reply::Playing { player, id, .. } => (player, Some(Outcome::Playing(id))),
            Reply::Rejected { player, id, .. } => (player, Some(Outcome::Rejected(id))),
            Reply::Failed { player, .. } => (player, Some(Outcome::Failed)),
            Reply::Sought {
                player,
                id,
                run,
                landed,
                ..
            } => {
                event!(self.shared, Event::Sought { run, landed });
                #[cfg(not(test))]
                let _ = landed;
                (player, Some(Outcome::Sought { id, run }))
            }
            Reply::Ended { player, run } => (player, Some(Outcome::Ended(run))),
            Reply::Closed { player, id, .. } => {
                self.closed(player, id, at);
                return Ok(());
            }
            Reply::Hello { .. } | Reply::Log { .. } | Reply::Beat => return Ok(()),
            #[cfg(feature = "dev-tools")]
            Reply::Fired { qpc } => {
                if let Some(o) = OBSERVER.get() {
                    (o.fired)(qpc);
                }
                return Ok(());
            }
        };
        let Some(outcome) = outcome else {
            return Ok(());
        };
        let Some(i) = self.players.iter().position(|p| p.id == player) else {
            return Ok(());
        };
        let late = self.late(i, at);
        let generation = self.shared.generation.load(Ordering::Acquire);
        let Some(p) = self.players.get_mut(i) else {
            return Ok(());
        };
        #[cfg(any(test, feature = "dev-tools"))]
        let before = p.movie.status();
        #[cfg(any(test, feature = "dev-tools"))]
        let probe_answered = p.movie.chart
            && matches!(
                (p.stage, outcome),
                (
                    Stage::Opening(open),
                    Outcome::Probed(id) | Outcome::Refused(id) | Outcome::Rejected(id)
                ) if open == id
            );
        #[cfg(feature = "dev-tools")]
        let seen = observe_now();
        let (stage, then) =
            super::movie::answer(p.stage, &p.movie.cell, generation, outcome, late, p.sought);
        let generation = self.shared.generation.load(Ordering::SeqCst);
        let (stage, then) = super::movie::confirm(stage, &p.movie.cell, generation, then);
        if stage == Stage::Live && matches!(p.stage, Stage::Playing(_)) {
            p.progress = (0, Instant::now());
            #[cfg(test)]
            self.shared.event(Event::Progressed {
                player: p.id,
                progress: p.progress.0,
                at: p.progress.1.saturating_duration_since(self.shared.origin),
            });
        }
        if let (Stage::Seeking { run, .. }, Stage::Live) = (p.stage, stage) {
            p.sought = run;
            match reply {
                Reply::Sought { landed: None, .. } => p.movie.runs.found_empty(run),
                Reply::Sought {
                    landed: Some(_),
                    open_end: true,
                    ..
                } => p.movie.runs.found_open(run),
                _ => {}
            }
        }
        p.stage = stage;
        #[cfg(any(test, feature = "dev-tools"))]
        if before != Status::Lost
            && let Some(why) = p.movie.loss()
        {
            lost!(self.shared, p.movie, why, seen);
        }
        #[cfg(any(test, feature = "dev-tools"))]
        if probe_answered {
            stage!(self.shared, "video_probes_end", p.load);
        }
        match then {
            Then::Nothing => Ok(()),
            Then::End(run) => {
                p.movie.runs.end(run);
                event!(self.shared, Event::Ended { run });
                Ok(())
            }
            Then::Close => self.close(i),
            Then::Mark => {
                self.marked = true;
                Ok(())
            }
            Then::Late => {
                self.marked = true;
                self.close(i)
            }
            Then::Play => match *reply {
                Reply::Probed {
                    width,
                    height,
                    duration,
                    matrix,
                    range,
                    ..
                } => self.admit_probe(
                    i,
                    Probe {
                        width,
                        height,
                        duration,
                        matrix,
                        range,
                    },
                ),
                _ => Ok(()),
            },
        }
    }

    fn late(&mut self, i: usize, at: Instant) -> bool {
        let Some((id, limit)) = self.players.get(i).and_then(|p| p.awaited(&self.deadlines)) else {
            return false;
        };
        self.written(i, id)
            .is_some_and(|written| at.saturating_duration_since(written) > limit)
    }

    fn closed(&mut self, player: u8, id: u32, at: Instant) {
        let Some(i) = self
            .players
            .iter()
            .position(|p| p.id == player && p.stage == Stage::Closing(id))
        else {
            return;
        };
        if self.late(i, at) {
            self.marked = true;
            if let Some(p) = self.players.get(i) {
                lose!(self.shared, p.movie, Loss::Answer);
            }
        }
    }

    fn forget_freed(&mut self) {
        let Some(worker) = self.worker.as_ref() else {
            return;
        };
        let generation = self.shared.generation.load(Ordering::Acquire);
        let mut any = false;
        for p in &mut self.players {
            if p.stage == Stage::Queued || worker.holds(p.id) {
                continue;
            }
            any = true;
            if matches!(p.stage, Stage::Closing(_)) {
                event!(self.shared, Event::Closed);
            }
            if p.movie.generation() == generation && p.movie.status() != Status::Absent {
                lose!(self.shared, p.movie, Loss::Failed);
            }
            p.stage = Stage::Idle;
            p.id = 0;
        }
        if any {
            self.drop_players(|p| !(p.stage == Stage::Idle && p.id == 0));
        }
    }

    fn drop_players(&mut self, mut keep: impl FnMut(&Player) -> bool) {
        let chosen: Vec<bool> = self.players.iter().map(|p| !keep(p)).collect();
        self.lose_peers();
        self.note_losses();
        #[cfg(test)]
        if let Some(turn) = &mut self.turn {
            turn(Held::Dropping);
        }
        let mut chosen = chosen.into_iter();
        self.players.retain(|_| !chosen.next().unwrap_or(false));
    }

    fn admit_probe(&mut self, i: usize, probe: Probe) -> Result<(), Loss> {
        let Some(p) = self.players.get(i) else {
            return Ok(());
        };
        let generation = p.movie.generation();
        let earlier_pending = self.players.iter().take(i).any(|q| {
            q.movie.generation() == generation
                && q.movie.status() == Status::Pending
                && q.movie.live().is_none()
        });
        if self.charged.0 != generation {
            self.charged = (generation, 0);
        }
        let pixels = u64::from(probe.width) * u64::from(probe.height);
        match total(earlier_pending, self.charged.1, pixels) {
            Verdict::Defer => {
                if let Some(p) = self.players.get_mut(i) {
                    p.held = Some(probe);
                }
                Ok(())
            }
            Verdict::Refuse => {
                if let Some(p) = self.players.get(i) {
                    lose!(self.shared, p.movie, Loss::OverTotal);
                }
                self.close(i)
            }
            Verdict::Admit => self.play(i, probe),
        }
    }

    fn retry_held(&mut self) {
        for i in 0..self.players.len() {
            let generation = self.shared.generation.load(Ordering::Acquire);
            let Some(p) = self.players.get_mut(i) else {
                break;
            };
            let Some(probe) = p.held.take() else {
                continue;
            };
            let done = if p.movie.generation() == generation && p.movie.status() == Status::Pending
            {
                self.admit_probe(i, probe)
            } else {
                self.close(i)
            };
            if let Err(why) = done {
                self.fail_worker(why);
                return;
            }
        }
    }

    fn play(&mut self, i: usize, probe: Probe) -> Result<(), Loss> {
        let Probe {
            width,
            height,
            duration,
            matrix,
            range,
        } = probe;
        let Some(geometry) = Geometry::new(width, height) else {
            if let Some(p) = self.players.get_mut(i) {
                p.movie.lose(Loss::Failed);
            }
            return self.close(i);
        };
        let made = Ring::new(geometry).ok().and_then(|ring| {
            let reader = Reader::new(
                ring.words(),
                geometry,
                Window {
                    first: 0,
                    last: i64::MAX,
                },
            )
            .ok()?;
            Some(Live {
                ring,
                reader: Mutex::new(Some(reader)),
                width,
                height,
                duration,
                matrix,
                range,
            })
        });
        #[cfg(test)]
        let made = made.filter(|_| !self.ring_fails);
        if made.is_some() {
            let pixels = u64::from(width) * u64::from(height);
            self.charged.1 = self.charged.1.saturating_add(pixels);
        }
        let (Some(p), Some(worker)) = (self.players.get_mut(i), self.worker.as_mut()) else {
            return Ok(());
        };
        let Some(live) = made else {
            p.movie.lose(Loss::Failed);
            return self.close(i);
        };
        let handles = worker
            .hand_in(HANDLE(live.ring.section.as_raw_handle()), Kind::Section)
            .and_then(|s| {
                worker
                    .hand_in(HANDLE(live.ring.event.as_raw_handle()), Kind::Event)
                    .map(|e| (s, e))
            });
        let Ok((section, event)) = handles else {
            p.movie.lose(Loss::Failed);
            return self.close(i);
        };
        if p.movie.live.set(live).is_err() {
            p.movie.lose(Loss::Failed);
            return self.close(i);
        }
        let looping = p.looping;
        let id = p.id;
        match worker.send(&Command::Play {
            player: id,
            section,
            event,
            looping,
        }) {
            Ok(play) => {
                p.wait_on(Stage::Playing(play));
                event!(
                    self.shared,
                    Event::Play {
                        player: id,
                        id: play
                    }
                );
                Ok(())
            }
            Err(_) => Err(Loss::Transport),
        }
    }

    fn seek_wanted(&mut self, generation: u64) -> Result<(), Loss> {
        for i in 0..self.players.len() {
            let Some(p) = self.players.get(i) else { break };
            let want = p.movie.runs.wanted();
            let Some(run) = super::movie::seek_for(p.stage, p.sought, want) else {
                continue;
            };
            if p.movie.generation() != generation || p.movie.status() != Status::Live {
                continue;
            }
            let (at, to) = match p.movie.runs.landing(run) {
                Some(at) => (at, SeekTo::Landing),
                None => (p.movie.seek_at(), SeekTo::From),
            };
            let seek = Command::Seek {
                player: p.id,
                run,
                at,
                to,
            };
            let id = self.send(&seek)?;
            if let Some(p) = self.players.get_mut(i) {
                p.wait_on(Stage::Seeking { id, run });
            }
            event!(self.shared, Event::Seek { run, id });
        }
        Ok(())
    }

    fn lose_peers(&mut self) {
        for i in 0..self.players.len() {
            let Some(p) = self.players.get(i) else { break };
            if !p.movie.chart
                || !p
                    .movie
                    .loss()
                    .is_some_and(|why| !matches!(why, Loss::Peer | Loss::OverTotal))
            {
                continue;
            }
            let generation = p.movie.generation();
            for q in &self.players {
                if q.movie.chart
                    && q.movie.generation() == generation
                    && matches!(q.movie.status(), Status::Pending | Status::Live)
                {
                    lose!(self.shared, q.movie, Loss::Peer);
                }
            }
        }
    }

    fn send(&mut self, command: &Command) -> Result<u32, Loss> {
        #[cfg(test)]
        if self.worker.is_none() {
            self.sent.push(command.clone());
            return Ok(u32::try_from(self.sent.len()).unwrap_or(u32::MAX));
        }
        self.worker
            .as_mut()
            .ok_or(Loss::Transport)?
            .send(command)
            .map_err(|_| Loss::Transport)
    }

    fn close(&mut self, i: usize) -> Result<(), Loss> {
        let (Some(p), Some(worker)) = (self.players.get_mut(i), self.worker.as_mut()) else {
            return Ok(());
        };
        if matches!(p.stage, Stage::Closing(_)) {
            return Ok(());
        }
        match worker.close(p.id) {
            Ok(close) => {
                if p.movie.loss() == Some(Loss::Peer) {
                    worker.spare(p.id);
                }
                p.wait_on(Stage::Closing(close));
                Ok(())
            }
            Err(_) => Err(Loss::Transport),
        }
    }

    fn judge(&mut self, generation: u64, now: Instant, settled: bool, send: bool) {
        let mut lost = Vec::new();
        let mut close = Vec::new();
        for i in 0..self.players.len() {
            if !settled {
                break;
            }
            let Some(awaited) = self.players.get(i).and_then(|p| p.awaited(&self.deadlines)) else {
                continue;
            };
            let (id, limit) = awaited;
            if self
                .written(i, id)
                .is_some_and(|at| now.saturating_duration_since(at) > limit)
            {
                lost.push((i, Loss::Answer));
            }
        }
        for (i, p) in self.players.iter_mut().enumerate() {
            if lost.iter().any(|(l, _)| *l == i) {
                continue;
            }
            #[cfg(test)]
            let armed = p.progress.1;
            if matches!(p.stage, Stage::Live | Stage::Seeking { .. })
                && p.movie.generation() == generation
                && p.movie.status() != Status::Lost
                && let Some(why) = progress(p, now, self.deadlines.progress)
            {
                lost.push((i, why));
                continue;
            }
            #[cfg(test)]
            if p.progress.1 != armed {
                self.shared.event(Event::Progressed {
                    player: p.id,
                    progress: p.progress.0,
                    at: p.progress.1.saturating_duration_since(self.shared.origin),
                });
            }
            if super::movie::unwanted(p.stage, &p.movie.cell, generation) {
                close.push(i);
            }
        }
        for (i, why) in lost {
            let Some(p) = self.players.get(i) else {
                continue;
            };
            lose!(self.shared, p.movie, why);
            if why == Loss::Answer {
                self.marked = true;
            }
            if !matches!(p.stage, Stage::Closing(_)) {
                close.push(i);
            }
        }
        if !send {
            return;
        }
        close.sort_unstable();
        close.dedup();
        for i in close {
            if let Err(why) = self.close(i) {
                self.fail_worker(why);
                return;
            }
        }
    }

    #[cfg(feature = "dev-tools")]
    fn hold_preparation(&mut self) {
        let launching = self.worker.is_none()
            && (self.launching_now || self.players.iter().any(|p| p.stage == Stage::Queued));
        let waiting = launching || self.players.iter().any(|p| !p.movie.settled());
        let held = waiting && self.relay.hold.as_ref().is_some_and(|f| f.exists());
        if !held {
            self.relay.held_since = None;
        }
        let within = held
            && self
                .relay
                .held_since
                .get_or_insert_with(Instant::now)
                .elapsed()
                < GATE_BOUND;
        PREPARATION_HELD.store(within, Ordering::Release);
    }

    #[cfg(feature = "dev-tools")]
    fn relay(&mut self) {
        self.hold_preparation();
        if !self.relay.fired
            && self.worker.is_some()
            && self.relay.fire.as_ref().is_some_and(|f| f.exists())
        {
            self.relay.fired = true;
            if let Err(why) = self.send(&Command::Fire) {
                self.fail_worker(why);
                return;
            }
            self.notes.note("the development fault fired".to_owned());
        }
        if self.relay.answered || !self.relay.ask.as_ref().is_some_and(|f| f.exists()) {
            return;
        }
        let slots = u64::try_from(media::SLOTS).unwrap_or(u64::MAX);
        let generation = self.shared.generation.load(Ordering::Acquire);
        let mut seen = Vec::new();
        for p in &self.players {
            if p.stage != Stage::Live
                || p.movie.generation() != generation
                || p.movie.status() == Status::Lost
            {
                continue;
            }
            let Some(live) = p.movie.live() else {
                continue;
            };
            let words = live.ring.words();
            let state = media::supervision(words).and_then(|(_, state)| state);
            seen.push((
                Waiting {
                    player: p.id,
                    generation: p.movie.generation(),
                    chart: p.movie.chart,
                    published: media::watermark(words).unwrap_or(0),
                    freed: p.movie.freed_total(),
                },
                state,
            ));
        }
        let Some(noted) = &self.relay.noted else {
            self.relay.noted = Some(
                seen.iter()
                    .map(|(w, _)| (w.player, w.generation, w.freed))
                    .collect(),
            );
            return;
        };
        let full = !seen.is_empty()
            && seen.len() == noted.len()
            && seen.iter().all(|(w, state)| {
                *state == Some(State::Waiting)
                    && w.freed.saturating_add(slots) <= w.published
                    && noted.iter().any(|&(player, generation, freed)| {
                        player == w.player && generation == w.generation && w.freed >= freed
                    })
            });
        if !full {
            return;
        }
        self.relay.answered = true;
        let at = observe_now();
        let mut text = String::new();
        for (w, _) in &seen {
            if let Some(o) = OBSERVER.get() {
                (o.waiting)(*w, at);
            }
            text.push_str(&format!(
                "{} {} {} {} {}\n",
                w.player,
                w.generation,
                u8::from(w.chart),
                w.published,
                w.freed
            ));
        }
        if let Some(ask) = &self.relay.ask {
            let mut ready = ask.clone().into_os_string();
            ready.push(".ready");
            let _ = std::fs::write(ready, text);
        }
        self.notes.note("the waiting check answered".to_owned());
    }

    fn quit(&mut self, rx: &Receiver<Request>) {
        #[cfg(feature = "dev-tools")]
        PREPARATION_HELD.store(false, Ordering::Release);
        for p in &self.players {
            p.movie.lose(Loss::Ended);
        }
        while let Ok(request) = rx.try_recv() {
            match request {
                Request::Open { movie, .. } => {
                    movie.lose(Loss::Ended);
                }
                #[cfg(test)]
                Request::Stuff(_) | Request::Post(_) => {}
            }
        }
        self.players.clear();
        self.worker = None;
        self.dying.clear();
        self.shared.pid.store(0, Ordering::Release);
    }
}

fn progress(p: &mut Player, now: Instant, limit: Duration) -> Option<Loss> {
    let live = p.movie.live()?;
    let words = live.ring.words();
    let (progress, state) = media::supervision(words)?;
    let seen = Seen {
        progress,
        state,
        published: media::watermark(words).unwrap_or(0),
        freed: p.movie.freed.load(Ordering::Acquire),
    };
    stalled(&mut p.progress, seen, p.looping, now, limit)
}

#[derive(Clone, Copy, Debug)]
struct Seen {
    progress: u64,
    state: Option<State>,
    published: u64,
    freed: u64,
}

fn stalled(
    last: &mut (u64, Instant),
    seen: Seen,
    looping: bool,
    now: Instant,
    limit: Duration,
) -> Option<Loss> {
    if seen.progress != last.0 {
        *last = (seen.progress, now);
        return None;
    }
    let excused = match seen.state {
        Some(State::Waiting) => {
            let slots = u64::try_from(media::SLOTS).unwrap_or(u64::MAX);
            seen.freed.saturating_add(slots) <= seen.published
        }
        Some(State::Ended) => !looping,
        Some(State::Decoding) | None => false,
    };
    if excused {
        last.1 = now;
        return None;
    }
    (now.duration_since(last.1) > limit).then_some(Loss::Progress)
}

pub fn preparation_deadline(start: Instant) -> Instant {
    start + PREPARATION
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIMIT: Duration = Deadlines::GAME.progress;

    #[test]
    fn the_pixel_total_is_applied_in_slot_order_before_any_ring() {
        use skin_model::movie::MAX_MOVIE_PIXELS;
        let hd = 1920 * 1080;
        assert_eq!(total(false, 0, MAX_MOVIE_PIXELS), Verdict::Admit);
        assert_eq!(total(false, 0, MAX_MOVIE_PIXELS + 1), Verdict::Refuse);
        assert_eq!(total(false, hd, hd), Verdict::Admit);
        assert_eq!(total(false, 2560 * 1440, 1280 * 720), Verdict::Refuse);
        assert_eq!(total(true, 0, 1), Verdict::Defer);
    }

    fn supervisor(generation: u64) -> Supervisor {
        let shared = Arc::new(Shared {
            generation: AtomicU64::new(generation),
            pid: AtomicU32::new(0),
            queue_lost: AtomicU32::new(0),
            quit: AtomicBool::new(false),
            transport: Mutex::new(None),
            closes: Mutex::new(None),
            events: Mutex::new(Vec::new()),
            origin: Instant::now(),
            beats: Mutex::new(Vec::new()),
            refused: Arc::default(),
            unchecked: AtomicBool::new(false),
        });
        let launching = Launching {
            installation: PathBuf::new(),
            data: PathBuf::new(),
            setup: Setup::recipe(),
        };
        Supervisor::new(launching, Deadlines::GAME, shared)
    }

    fn opening(movie: &Arc<Movie>, id: u8) -> Player {
        let now = Instant::now();
        Player {
            id,
            movie: Arc::clone(movie),
            file: None,
            looping: true,
            stage: Stage::Opening(u32::from(id)),
            queued: now,
            written: None,
            progress: (0, now),
            noted: false,
            held: None,
            sought: 1,
            load: 0,
        }
    }

    fn live(movie: &Arc<Movie>, id: u8) -> Player {
        assert!(movie.cell.go_live());
        Player {
            stage: Stage::Live,
            ..opening(movie, id)
        }
    }

    fn seek(player: u8, run: u64) -> Command {
        Command::Seek {
            player,
            run,
            at: 0,
            to: SeekTo::From,
        }
    }

    fn sought(id: u32, run: u64, landed: Option<i64>) -> Reply {
        Reply::Sought {
            id,
            player: 1,
            run,
            landed,
            attempts: u8::from(landed.is_some()),
            open_end: false,
        }
    }

    fn ended(run: u64) -> Reply {
        Reply::Ended { player: 1, run }
    }

    fn sought_to(run: u64) -> (Supervisor, Arc<Movie>) {
        let mut s = supervisor(1);
        let movie = Movie::new(1);
        s.players = vec![live(&movie, 1)];
        movie.want(run);
        s.seek_wanted(1).unwrap();
        let id = u32::try_from(s.sent.len()).unwrap();
        s.take(Instant::now(), &sought(id, run, Some(40_000)))
            .unwrap();
        assert_eq!(
            (s.players[0].stage, s.players[0].sought),
            (Stage::Live, run)
        );
        (s, movie)
    }

    // Covers: T02
    #[test]
    fn a_seek_is_sent_for_the_newest_want() {
        let mut s = supervisor(1);
        let movie = Movie::new(1);
        s.players = vec![live(&movie, 1)];
        s.seek_wanted(1).unwrap();
        assert!(s.sent.is_empty());
        movie.want(3);
        movie.want(4);
        s.seek_wanted(1).unwrap();
        assert_eq!(s.sent, [seek(1, 4)]);
        assert_eq!(s.players[0].stage, Stage::Seeking { id: 1, run: 4 });
        s.take(Instant::now(), &sought(1, 4, Some(40_000))).unwrap();
        s.seek_wanted(1).unwrap();
        assert_eq!(s.sent, [seek(1, 4)], "run 4 is sought already");
        assert_eq!(movie.loss(), None);
    }

    // Covers: T02
    #[test]
    fn a_landing_is_sought_by_its_mode() {
        let mut s = supervisor(1);
        let movie = Movie::new(1);
        s.players = vec![live(&movie, 1)];
        movie.runs.land(2, 6_040_000);
        movie.want(2);
        s.seek_wanted(1).unwrap();
        let landing = Command::Seek {
            player: 1,
            run: 2,
            at: 6_040_000,
            to: SeekTo::Landing,
        };
        assert_eq!(s.sent, std::slice::from_ref(&landing));
        s.take(Instant::now(), &sought(1, 2, Some(6_000_000)))
            .unwrap();
        movie.want(3);
        s.seek_wanted(1).unwrap();
        assert_eq!(s.sent, [landing, seek(1, 3)], "a restart from the start");
        assert_eq!(movie.loss(), None);
    }

    // Covers: T02
    #[test]
    fn wants_during_a_seek_are_coalesced() {
        let mut s = supervisor(1);
        let movie = Movie::new(1);
        s.players = vec![live(&movie, 1)];
        movie.want(3);
        s.seek_wanted(1).unwrap();
        assert_eq!(s.sent, [seek(1, 3)]);
        movie.want(4);
        s.seek_wanted(1).unwrap();
        movie.want(5);
        s.seek_wanted(1).unwrap();
        assert_eq!(s.sent, [seek(1, 3)], "one seek in flight");
        s.take(Instant::now(), &sought(1, 3, Some(40_000))).unwrap();
        assert_eq!(s.players[0].sought, 3);
        s.seek_wanted(1).unwrap();
        assert_eq!(s.sent, [seek(1, 3), seek(1, 5)]);
        assert_eq!(s.players[0].stage, Stage::Seeking { id: 2, run: 5 });
        assert_eq!(movie.loss(), None);
    }

    // Covers: T02
    #[test]
    fn a_stale_end_is_inert() {
        let (mut s, movie) = sought_to(4);
        s.take(Instant::now(), &ended(3)).unwrap();
        assert_eq!(movie.ended(), 0, "a stale end");
        assert_eq!(
            (s.players[0].stage, movie.status()),
            (Stage::Live, Status::Live)
        );
        assert_eq!(movie.loss(), None);
        s.take(Instant::now(), &ended(4)).unwrap();
        assert_eq!(movie.ended(), 4);
        assert_eq!(movie.loss(), None);
    }

    // Covers: T02
    #[test]
    fn an_end_for_a_run_not_sought_fails_the_player() {
        let (mut s, movie) = sought_to(4);
        s.take(Instant::now(), &ended(5)).unwrap();
        assert_eq!(movie.loss(), Some(Loss::Answer));
        assert_eq!(movie.ended(), 0);
        let mut s = supervisor(1);
        let movie = Movie::new(1);
        s.players = vec![live(&movie, 1)];
        movie.want(3);
        s.seek_wanted(1).unwrap();
        s.take(Instant::now(), &ended(4)).unwrap();
        assert_eq!(movie.loss(), Some(Loss::Answer));
    }

    // Covers: T02
    #[test]
    fn a_sought_with_another_id_fails_the_player() {
        for (answer, lost) in [
            (sought(1, 3, Some(40_000)), None),
            (sought(2, 3, Some(40_000)), Some(Loss::Answer)),
            (sought(1, 4, Some(40_000)), Some(Loss::Answer)),
        ] {
            let mut s = supervisor(1);
            let movie = Movie::new(1);
            s.players = vec![live(&movie, 1)];
            movie.want(3);
            s.seek_wanted(1).unwrap();
            s.take(Instant::now(), &answer).unwrap();
            assert_eq!(movie.loss(), lost, "{answer:?}");
        }
        let (mut s, movie) = sought_to(3);
        s.take(Instant::now(), &sought(1, 3, Some(40_000))).unwrap();
        assert_eq!(movie.loss(), Some(Loss::Answer));
    }

    // Covers: T02
    #[test]
    fn an_empty_seek_is_answered_then_ended() {
        let mut s = supervisor(1);
        let movie = Movie::new(1);
        s.players = vec![live(&movie, 1)];
        movie.want(4);
        s.seek_wanted(1).unwrap();
        s.take(Instant::now(), &sought(1, 4, None)).unwrap();
        s.take(Instant::now(), &ended(4)).unwrap();
        assert_eq!(s.players[0].stage, Stage::Live);
        assert_eq!(s.players[0].sought, 4);
        assert_eq!(movie.ended(), 4);
        assert_eq!(movie.empty(), 4, "run 4 recorded empty");
        assert_eq!((movie.status(), movie.loss()), (Status::Live, None));
        let (_, landed) = sought_to(5);
        assert_eq!(landed.empty(), 0);
    }

    // Covers: T02
    #[test]
    fn an_open_ended_landing_records_its_run() {
        for (open_end, want) in [(true, 4), (false, 0)] {
            let mut s = supervisor(1);
            let movie = Movie::new(1);
            s.players = vec![live(&movie, 1)];
            movie.want(4);
            s.seek_wanted(1).unwrap();
            let answer = Reply::Sought {
                id: 1,
                player: 1,
                run: 4,
                landed: Some(10_000_000),
                attempts: 4,
                open_end,
            };
            s.take(Instant::now(), &answer).unwrap();
            assert_eq!(s.players[0].stage, Stage::Live);
            assert_eq!((movie.open_end(), movie.empty()), (want, 0), "{answer:?}");
        }
    }

    // Covers: T02
    #[test]
    fn a_chart_loss_loses_its_peer_in_the_session() {
        let mut s = supervisor(1);
        let (a, b, skin, other) = (
            Movie::chart(1),
            Movie::chart(1),
            Movie::new(1),
            Movie::chart(2),
        );
        s.players = vec![live(&a, 1), live(&b, 2), live(&skin, 3), live(&other, 4)];
        assert!(a.lose(Loss::OverTotal));
        s.lose_peers();
        assert_eq!(b.loss(), None, "a refusal at the total starts no peer loss");
        let c = Movie::chart(1);
        s.players.push(live(&c, 5));
        assert!(c.lose(Loss::Progress));
        s.lose_peers();
        assert_eq!(b.loss(), Some(Loss::Peer));
        assert_eq!((skin.loss(), other.loss()), (None, None));
        assert_eq!(a.loss(), Some(Loss::OverTotal), "the refused one stays so");
        assert!(
            super::super::movie::unwanted(s.players[1].stage, &b.cell, 1),
            "the judgement closes the peer"
        );
    }

    #[test]
    fn the_probes_end_at_a_late_refusal() {
        let ends = |s: &Supervisor| {
            s.shared
                .events
                .lock()
                .unwrap()
                .iter()
                .filter(|(_, e)| {
                    matches!(
                        e,
                        Event::Stage {
                            name: "video_probes_end",
                            ..
                        }
                    )
                })
                .count()
        };
        let probed = |player: u8| Reply::Probed {
            id: u32::from(player),
            player,
            width: 64,
            height: 48,
            duration: 1_000_000,
            matrix: Matrix::Bt709,
            range: Range::Limited,
            codec: String::new(),
            container: String::new(),
        };
        let mut s = supervisor(1);
        let (a, b, skin) = (Movie::chart(1), Movie::chart(1), Movie::new(1));
        s.players = vec![opening(&a, 1), opening(&b, 2), opening(&skin, 3)];
        s.take(Instant::now(), &probed(1)).unwrap();
        assert_eq!(ends(&s), 1);
        s.take(Instant::now(), &probed(3)).unwrap();
        assert_eq!(ends(&s), 1, "a skin movie's probe is not a chart video's");
        s.take(
            Instant::now(),
            &Reply::Refused {
                id: 2,
                player: 2,
                why: skin_model::media::control::Refusal::Codec,
                code: 0,
            },
        )
        .unwrap();
        assert_eq!(ends(&s), 2, "the late refusal ends the probes");
    }

    // Covers: T02
    #[test]
    fn the_pixel_total_takes_the_chart_first() {
        let probe = |width, height| Probe {
            width,
            height,
            duration: 1_000_000,
            matrix: Matrix::Bt709,
            range: Range::Limited,
        };
        let admit = |movies: &[Arc<Movie>], sizes: &[(u32, u32)]| {
            let mut s = supervisor(1);
            s.players = movies
                .iter()
                .enumerate()
                .map(|(i, m)| opening(m, u8::try_from(i + 1).unwrap()))
                .collect();
            for (i, (m, (w, h))) in movies.iter().zip(sizes).enumerate() {
                s.admit_probe(i, probe(*w, *h)).unwrap();
                if m.loss().is_none() {
                    assert!(m.cell.go_live());
                }
            }
            s.charged.1
        };
        let (chart, skin) = (Movie::chart(1), Movie::new(1));
        let charged = admit(
            &[Arc::clone(&chart), Arc::clone(&skin)],
            &[(2048, 1536), (1280, 1024)],
        );
        assert_eq!((chart.loss(), skin.loss()), (None, Some(Loss::OverTotal)));
        assert_eq!(charged, 2048 * 1536, "no ring for the refused");
        let four = [
            Movie::chart(1),
            Movie::chart(1),
            Movie::new(1),
            Movie::new(1),
        ];
        let charged = admit(&four, &[(1024, 1024); 4]);
        assert!(four.iter().all(|m| m.loss().is_none()));
        assert_eq!(charged, skin_model::movie::MAX_MOVIE_PIXELS);
    }

    // Covers: T02
    #[test]
    fn an_unanswered_seek_loses_its_player() {
        let limit = Deadlines::GAME.answer;
        for (since, lost) in [
            (limit, None),
            (limit + Duration::from_millis(1), Some(Loss::Answer)),
        ] {
            let mut s = supervisor(1);
            let movie = Movie::new(1);
            s.players = vec![live(&movie, 1)];
            movie.want(2);
            s.seek_wanted(1).unwrap();
            let now = Instant::now();
            s.players[0].written = Some(now.checked_sub(since).unwrap());
            s.judge(1, now, true, true);
            assert_eq!(movie.loss(), lost, "{since:?}");
            assert_eq!(s.marked, lost.is_some());
        }
    }

    // Covers: T02
    #[test]
    fn an_end_before_its_seek_is_answered_fails_the_player() {
        let (mut s, movie) = sought_to(4);
        s.take(Instant::now(), &ended(4)).unwrap();
        assert_eq!(movie.ended(), 4);
        movie.want(5);
        s.seek_wanted(1).unwrap();
        assert_eq!(s.players[0].stage, Stage::Seeking { id: 2, run: 5 });
        s.take(Instant::now(), &ended(5)).unwrap();
        assert_eq!(movie.ended(), 4, "run 5's end before its answer");
        assert_eq!(movie.loss(), Some(Loss::Answer));
        let (mut s, movie) = sought_to(4);
        movie.want(5);
        s.seek_wanted(1).unwrap();
        s.take(Instant::now(), &ended(4)).unwrap();
        assert_eq!((movie.ended(), movie.loss()), (4, None));
        assert_eq!(s.players[0].stage, Stage::Seeking { id: 2, run: 5 });
    }

    // Covers: T02
    #[test]
    fn a_rejected_seek_fails_the_player() {
        for (id, lost) in [(2, None), (1, Some(Loss::Failed))] {
            let mut s = supervisor(1);
            let movie = Movie::new(1);
            s.players = vec![live(&movie, 1)];
            movie.want(3);
            s.seek_wanted(1).unwrap();
            let rejected = Reply::Rejected {
                id,
                player: 1,
                code: 87,
            };
            s.take(Instant::now(), &rejected).unwrap();
            assert_eq!(movie.loss(), lost, "a rejection of command {id}");
            let stage = if lost.is_some() {
                Stage::Idle
            } else {
                Stage::Seeking { id: 1, run: 3 }
            };
            assert_eq!(s.players[0].stage, stage);
            assert!(!s.marked);
        }
    }

    // Covers: T02
    #[cfg(feature = "dev-tools")]
    #[test]
    fn a_seek_keeps_the_progress_window() {
        for answered in [false, true] {
            let mut s = supervisor(1);
            let movie = Movie::live_here(1, 64, 48);
            let words = movie.live().unwrap().ring.words();
            words[media::PROGRESS_WORD].store(7, Ordering::Release);
            words[media::STATE_WORD].store(State::Decoding.word(), Ordering::Release);
            let now = Instant::now();
            let since = now.checked_sub(MS(2_001)).unwrap();
            s.players = vec![Player {
                stage: Stage::Live,
                progress: (7, since),
                ..opening(&movie, 1)
            }];
            movie.want(2);
            s.seek_wanted(1).unwrap();
            s.players[0].written = Some(now.checked_sub(MS(500)).unwrap());
            if answered {
                s.take(Instant::now(), &sought(1, 2, Some(40_000))).unwrap();
                assert_eq!(s.players[0].stage, Stage::Live);
            }
            s.judge(1, now, true, true);
            assert_eq!(movie.loss(), Some(Loss::Progress), "answered: {answered}");
        }
    }

    fn file() -> std::fs::File {
        std::fs::File::open(concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml")).unwrap()
    }

    fn started(
        s: Supervisor,
        before: impl FnOnce(&Session),
    ) -> (Session, std::thread::JoinHandle<()>) {
        let (tx, rx) = mpsc::sync_channel(REQUESTS);
        let (go, gone) = mpsc::channel::<()>();
        let shared = Arc::clone(&s.shared);
        let thread = std::thread::spawn(move || {
            if gone.recv().is_ok() {
                s.run(&rx);
            }
        });
        let session = Session {
            tx,
            shared,
            thread: thread.thread().clone(),
        };
        before(&session);
        go.send(()).unwrap();
        (session, thread)
    }

    /// A turn waits here without parking: a channel's wait parks the thread
    /// and would take the wake a test makes meanwhile.
    #[derive(Default)]
    struct Gate {
        passes: Mutex<u32>,
        opened: std::sync::Condvar,
    }

    impl Gate {
        fn open(&self) {
            let mut passes = self.passes.lock().unwrap();
            *passes = passes.saturating_add(1);
            self.opened.notify_all();
        }

        fn open_all(&self) {
            *self.passes.lock().unwrap() = u32::MAX;
            self.opened.notify_all();
        }

        fn pass(&self) {
            let passes = self.passes.lock().unwrap();
            let (mut passes, _) = self
                .opened
                .wait_timeout_while(passes, Duration::from_secs(10), |n| *n == 0)
                .unwrap();
            if *passes != u32::MAX {
                *passes = passes.saturating_sub(1);
            }
        }
    }

    fn hold_at(s: &mut Supervisor, at: Held) -> (Receiver<()>, Arc<Gate>) {
        let (turned, turns) = mpsc::channel();
        let gate = Arc::new(Gate::default());
        let held_by = Arc::clone(&gate);
        s.turn = Some(Box::new(move |held| {
            if held != at {
                return;
            }
            if held == Held::Looked {
                std::thread::park_timeout(Duration::ZERO);
            }
            let _ = turned.send(());
            held_by.pass();
        }));
        (turns, gate)
    }

    // Covers: T02
    #[test]
    fn wakes_never_crowd_out_an_open() {
        let (tx, rx) = mpsc::sync_channel(REQUESTS);
        let session = Session {
            tx,
            shared: supervisor(1).shared,
            thread: std::thread::current(),
        };
        let waker = session.waker();
        for _ in 0..REQUESTS {
            waker.wake();
        }
        let movies: Vec<_> = (0..REQUESTS)
            .map(|_| {
                let movie = Movie::new(1);
                session.open(&movie, file(), false);
                movie
            })
            .collect();
        let lost = movies.iter().filter(|m| m.loss().is_some()).count();
        let opens = std::iter::from_fn(|| rx.try_recv().ok())
            .filter(|r| matches!(r, Request::Open { .. }))
            .count();
        assert_eq!((lost, opens), (0, REQUESTS));
    }

    // Covers: T02
    #[test]
    fn a_wake_before_the_sleep_is_not_lost() {
        let mut s = supervisor(1);
        s.deadlines.tick = Duration::from_secs(60);
        let (turns, gate) = hold_at(&mut s, Held::Looked);
        let (session, ended) = started(s, |_| {});
        let waker = session.waker();
        let mut turned = Vec::new();
        for _ in 0..3 {
            turned.push(turns.recv_timeout(Duration::from_secs(10)).is_ok());
            waker.wake();
            gate.open();
        }
        turned.push(turns.recv_timeout(Duration::from_secs(10)).is_ok());
        drop(session);
        gate.open_all();
        ended.join().unwrap();
        assert_eq!(turned, [true; 4], "a wake waited for the tick");
    }

    // Covers: T02
    #[test]
    fn a_retained_waker_keeps_no_session_alive() {
        let mut s = supervisor(1);
        s.deadlines.tick = Duration::from_secs(60);
        let (turns, gate) = hold_at(&mut s, Held::Looked);
        let (session, ended) = started(s, |_| {});
        let waker = session.waker();
        turns.recv_timeout(Duration::from_secs(10)).unwrap();
        gate.open_all();
        let (done, finished) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = ended.join();
            let _ = done.send(());
        });
        drop(session);
        let finished = finished.recv_timeout(Duration::from_secs(2)).is_ok();
        drop(waker);
        assert!(finished, "the session outlived the game's handle");
    }

    // Covers: T02
    #[test]
    fn an_open_accepted_before_the_end_is_lost_with_it() {
        let mut s = supervisor(1);
        let (held, gate) = hold_at(&mut s, Held::Taken);
        let first = Movie::new(1);
        let (session, ended) = started(s, |session| session.open(&first, file(), false));
        held.recv_timeout(Duration::from_secs(10)).unwrap();
        let late = Movie::new(1);
        session.open(&late, file(), false);
        drop(session);
        gate.open();
        ended.join().unwrap();
        assert_eq!(
            (first.loss(), late.loss()),
            (Some(Loss::Ended), Some(Loss::Ended))
        );
    }

    const fn probe(width: u32, height: u32) -> Probe {
        Probe {
            width,
            height,
            duration: 1_000_000,
            matrix: Matrix::Bt709,
            range: Range::Limited,
        }
    }

    #[test]
    fn a_probe_waits_for_the_earlier_videos_of_its_screen() {
        let mut s = supervisor(1);
        let (a, b) = (Movie::new(1), Movie::new(1));
        s.players = vec![opening(&a, 1), opening(&b, 2)];
        s.admit_probe(1, probe(1280, 1024)).unwrap();
        assert!(s.players[1].held.is_some(), "held while slot 0 has no ring");
        assert!(s.players[1].awaited(&Deadlines::GAME).is_none());
        assert_eq!(s.charged.1, 0);
        assert_eq!(b.status(), Status::Pending);
        let _ = a.lose(Loss::Failed);
        s.retry_held();
        assert!(s.players[1].held.is_none());
        assert_eq!(s.charged, (1, 1280 * 1024));
        assert_eq!(b.loss(), None);
    }

    #[test]
    fn a_held_probe_of_a_screen_left_meanwhile_gets_no_ring() {
        let mut s = supervisor(1);
        let (a, b) = (Movie::new(1), Movie::new(1));
        s.players = vec![opening(&a, 1), opening(&b, 2)];
        s.admit_probe(1, probe(1280, 1024)).unwrap();
        assert!(s.players[1].held.is_some());
        let _ = a.lose(Loss::Failed);
        s.shared.generation.store(2, Ordering::Release);
        s.retry_held();
        assert!(s.players[1].held.is_none());
        assert_eq!(s.charged.1, 0, "no ring made for a screen left");
    }

    #[test]
    fn a_failed_ring_creation_charges_nothing() {
        let mut s = supervisor(1);
        let (a, b) = (Movie::new(1), Movie::new(1));
        s.players = vec![opening(&a, 1), opening(&b, 2)];
        s.ring_fails = true;
        s.admit_probe(0, probe(2048, 1536)).unwrap();
        assert_eq!(s.charged, (1, 0), "a ring never made is not charged");
        let _ = a.lose(Loss::Failed);
        s.ring_fails = false;
        s.admit_probe(1, probe(1280, 1024)).unwrap();
        assert_eq!(b.loss(), None, "the peer fits");
        assert_eq!(s.charged, (1, 1280 * 1024));
    }

    #[test]
    fn a_lost_video_s_ring_stays_charged_for_its_screen() {
        let mut s = supervisor(1);
        let (a, b) = (Movie::new(1), Movie::new(1));
        s.players = vec![opening(&a, 1), opening(&b, 2)];
        s.admit_probe(0, probe(2048, 1536)).unwrap();
        assert_eq!(s.charged, (1, 2048 * 1536));
        let _ = a.lose(Loss::Fault);
        s.admit_probe(1, probe(1280, 1024)).unwrap();
        assert_eq!(b.loss(), Some(Loss::OverTotal), "the peer refused");
        assert!(b.live().is_none(), "no ring for it");
        assert_eq!(s.charged, (1, 2048 * 1536));
        let c = Movie::new(2);
        s.players = vec![opening(&c, 3)];
        s.admit_probe(0, probe(2048, 2048)).unwrap();
        assert_eq!(s.charged, (2, 2048 * 2048));
        assert_eq!(c.loss(), None);
    }

    fn verdicts(steps: &[(Duration, Seen)], looping: bool) -> Vec<Option<Loss>> {
        let start = Instant::now();
        let mut last = (0, start);
        steps
            .iter()
            .map(|(at, seen)| stalled(&mut last, *seen, looping, start + *at, LIMIT))
            .collect()
    }

    fn seen(progress: u64, state: State, published: u64, freed: u64) -> Seen {
        Seen {
            progress,
            state: Some(state),
            published,
            freed,
        }
    }

    const MS: fn(u64) -> Duration = Duration::from_millis;

    // Covers: T02
    #[test]
    fn a_stalled_decoder_is_lost_just_past_the_deadline() {
        let frozen = seen(0, State::Decoding, 9, 9);
        assert_eq!(
            verdicts(&[(LIMIT, frozen), (LIMIT + MS(1), frozen)], true),
            [None, Some(Loss::Progress)]
        );
        let rose = seen(1, State::Decoding, 9, 9);
        assert_eq!(
            verdicts(
                &[(MS(1_500), rose), (MS(3_500), rose), (MS(3_501), rose)],
                true
            ),
            [None, None, Some(Loss::Progress)]
        );
        assert_eq!(
            verdicts(
                &[
                    (LIMIT, seen(0, State::Decoding, 10, 10)),
                    (LIMIT + MS(1), seen(0, State::Decoding, 11, 11))
                ],
                true
            ),
            [None, Some(Loss::Progress)]
        );
    }

    // Covers: T02
    #[test]
    fn a_wait_on_the_game_is_excused_across_the_deadline_and_then_rearms() {
        let slots = u64::try_from(media::SLOTS).unwrap();
        let held = seen(0, State::Waiting, 10, 10 - slots);
        let freed = seen(0, State::Waiting, 10, 11 - slots);
        assert_eq!(
            verdicts(
                &[
                    (MS(1_000), held),
                    (MS(5_000), held),
                    (MS(5_900), held),
                    (MS(6_000), freed),
                    (MS(7_900), freed),
                    (MS(7_901), freed),
                ],
                true
            ),
            [None, None, None, None, None, Some(Loss::Progress)]
        );
        let free = seen(0, State::Waiting, 10, 10);
        assert_eq!(
            verdicts(&[(LIMIT + MS(1), free)], true),
            [Some(Loss::Progress)]
        );
    }

    // Covers: T02
    #[test]
    fn only_an_end_for_good_is_excused() {
        let ended = seen(0, State::Ended, 4, 4);
        assert_eq!(verdicts(&[(MS(10_000), ended)], false), [None]);
        assert_eq!(
            verdicts(&[(LIMIT + MS(1), ended)], true),
            [Some(Loss::Progress)]
        );
    }
}
