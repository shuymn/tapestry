//! The game's media session (design.md "Threat Model" T02): the real
//! worker, launched by the session under the recipe from a stage of the
//! test's own, supervised by the session's rules on its own clock, while
//! the test stands in for the game thread (its hand-offs and its screen's
//! preparation deadline) and for the render side (a reader polling each
//! ring as due, which counts the slots it frees). The worker's dev-tools
//! serving options make it fail in each way the rules judge: another
//! protocol at the hello, a command reader that stops while the control
//! loop beats, a control loop that never beats, a player frozen before its
//! play's answer, while it decodes or while it waits for a free slot, a slow
//! converter; a whole worker is starved by suspending its process.
//!
//! Each loss is timed against the deadline it follows: the session judges
//! every 100 ms, so a loss comes within 0.3 s past its deadline; every
//! wait is bounded.

#![cfg(all(windows, feature = "dev-tools"))]

mod media_support;

use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use media_support::media_host::EXIT_HUNG;
use media_support::media_host::launch::Launches;
use media_support::media_host::session::{
    Deadlines, Event, Held, Launching, Loss, Movie, PREPARATION, Session, Status, Waker,
};
use media_support::{Made, Stage, Step, WORKER, read_tight, recipe};
use skin_model::media::{self, Frame, Reader, State, Window};
use windows::Win32::Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0};
use windows::Win32::System::SystemServices::JOB_OBJECT_MSG_PROCESS_MEMORY_LIMIT;
use windows::Win32::System::Threading::{
    GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SUSPEND_RESUME,
    PROCESS_SYNCHRONIZE, PROCESS_TERMINATE, TerminateProcess, WaitForSingleObject,
};

#[link(name = "ntdll")]
unsafe extern "system" {
    /// Suspends every thread of `process` (ntdll; the debuggers' and the
    /// process tools' suspend).
    fn NtSuspendProcess(process: HANDLE) -> i32;
}

/// The longest a game-thread hand-off may take.
const HAND_OFF: Duration = Duration::from_millis(1);

/// How far past its deadline a loss may come: the session's tick and its
/// judgement.
const SLACK: Duration = Duration::from_millis(300);

/// How long a test waits for a worker's launch: the recipe's patient wait
/// for the hello, and a launch's staging.
const LAUNCH: Duration = Duration::from_secs(40);

/// The clip every test plays: 2 s of 320 × 240 at 30 frames a second.
const CLIP: &str = "mpeg1video mpeg 320x240 30 60 15";

const ROOMY: Deadlines = Deadlines {
    heartbeat: Duration::from_secs(30),
    ..Deadlines::GAME
};

/// A session over a stage of the test's own, and the clip it plays.
struct Rig {
    // The session drops first, its worker before the stage's profile.
    session: Session,
    clip: PathBuf,
    _clips: tempfile::TempDir,
    stage: Stage,
}

impl Rig {
    /// A session whose worker serves the control pipe with `options`
    /// (`--dev-serve`), at the game's deadlines.
    fn serving(options: &[&str]) -> Self {
        Self::serving_at(options, Deadlines::GAME)
    }

    fn roomy(options: &[&str]) -> Self {
        Self::serving_at(options, ROOMY)
    }

    fn serving_at(options: &[&str], deadlines: Deadlines) -> Self {
        let mut args = vec!["--dev-serve"];
        args.extend_from_slice(options);
        Self::starting(&args, |launching| {
            Session::start(launching, deadlines).unwrap()
        })
    }

    /// A session whose worker is passed `args`.
    fn with_args(args: &[&str]) -> Self {
        Self::starting(args, |launching| {
            Session::start(launching, Deadlines::GAME).unwrap()
        })
    }

    /// A session whose worker is passed `args`, started by `start`.
    fn starting(args: &[&str], start: impl FnOnce(Launching) -> Session) -> Self {
        let stage = Stage::new();
        let clips = tempfile::Builder::new()
            .prefix("media-session-")
            .tempdir()
            .unwrap();
        let clip = clips.path().join("clip.mpg");
        let out = Command::new(WORKER)
            .arg("--dev-gen-clip")
            .arg(&clip)
            .args(CLIP.split(' '))
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let launching = Launching {
            installation: stage.dir().to_owned(),
            data: stage.data().to_owned(),
            setup: recipe().in_profile(stage.profile()).args_of(args),
        };
        let session = start(launching);
        Self {
            session,
            clip,
            _clips: clips,
            stage,
        }
    }

    /// Asks for the clip as `movie`, as the game thread does: how long the
    /// hand-off took.
    fn open(&self, movie: &Arc<Movie>, looping: bool) -> Duration {
        self.open_as(movie, "clip.mpg", looping)
    }

    /// Asks for a copy of the clip named `name` as `movie`: a file of its
    /// own, whose strikes are its own.
    fn open_as(&self, movie: &Arc<Movie>, name: &str, looping: bool) -> Duration {
        let path = self.clip.with_file_name(name);
        if !path.exists() {
            std::fs::copy(&self.clip, &path).unwrap();
        }
        let file = std::fs::File::open(&path).unwrap();
        let started = Instant::now();
        self.session.open(movie, file, looping);
        started.elapsed()
    }

    /// A clip of `spec` (`--dev-gen-clip`'s codec, container, size, rate,
    /// frames and group) named `name` beside the rig's own.
    fn clip_of(&self, name: &str, spec: &str) -> PathBuf {
        let path = self.clip.with_file_name(name);
        let out = Command::new(WORKER)
            .arg("--dev-gen-clip")
            .arg(&path)
            .args(spec.split(' '))
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        path
    }

    /// Asks for the file at `path` as `movie`, looping.
    fn open_path(&self, movie: &Arc<Movie>, path: &std::path::Path) {
        self.session
            .open(movie, std::fs::File::open(path).unwrap(), true);
    }

    /// Shows the screen of `generation`: how long the hand-off took.
    fn enter(&self, generation: u64) -> Duration {
        let started = Instant::now();
        self.session.enter(generation);
        started.elapsed()
    }

    /// When the session first recorded an event `matching`, waiting up to
    /// `limit`.
    fn event(&self, limit: Duration, matching: impl Fn(&Event) -> bool) -> Option<Duration> {
        let deadline = Instant::now() + limit;
        loop {
            if let Some((at, _)) = self.session.events().into_iter().find(|(_, e)| matching(e)) {
                return Some(at);
            }
            if Instant::now() > deadline {
                return None;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    /// How many events `matching` the session has recorded.
    fn count(&self, matching: impl Fn(&Event) -> bool) -> usize {
        self.session
            .events()
            .iter()
            .filter(|(_, e)| matching(e))
            .count()
    }

    fn terminations_besides_a_slow_start(&self) -> usize {
        let events = self.session.events();
        let opened = events
            .iter()
            .position(|(_, e)| *e == Event::Opened)
            .unwrap_or(events.len());
        let mut launched = None;
        let mut unbeaten = None;
        let mut excused = false;
        let mut terminated = 0;
        for (i, (_, e)) in events.iter().enumerate() {
            match *e {
                Event::Launched { pid } => launched = Some(pid),
                Event::Unbeaten { pid, since, beaten } => unbeaten = Some((pid, since, beaten)),
                Event::Terminated {
                    pid,
                    why: Loss::Heartbeat,
                } if i < opened
                    && !excused
                    && launched == Some(pid)
                    && unbeaten.is_some_and(|(u, since, beaten)| {
                        u == pid && !beaten && since > Deadlines::GAME.heartbeat
                    }) =>
                {
                    excused = true;
                }
                Event::Terminated { .. } => terminated += 1,
                _ => {}
            }
        }
        terminated
    }

    fn play_written(&self, player: u8) -> Duration {
        let events = self.session.events();
        let id = events
            .iter()
            .find_map(|(_, e)| match *e {
                Event::Play { player: p, id } if p == player => Some(id),
                _ => None,
            })
            .unwrap_or_else(|| panic!("no play of player {player}: {events:?}"));
        self.session
            .written(id)
            .unwrap_or_else(|| panic!("play {id} never written"))
    }

    fn launch_started(&self) {
        self.event(LAUNCH, |e| {
            matches!(
                e,
                Event::Stage {
                    name: "media_launch_start",
                    ..
                }
            )
        })
        .expect("no launch started");
    }

    /// The process of the worker the session launches next or has, once
    /// launched.
    fn worker(&self, limit: Duration) -> Process {
        let deadline = Instant::now() + limit;
        loop {
            let pid = self.session.pid();
            if pid != 0 {
                return Process::open(pid);
            }
            assert!(Instant::now() < deadline, "no worker launched");
            std::thread::sleep(Duration::from_millis(1));
        }
    }
}

/// A worker's process, opened by its id.
struct Process {
    pid: u32,
    handle: HANDLE,
}

impl Process {
    fn open(pid: u32) -> Self {
        // SAFETY: a process id; the handle is closed on drop.
        let handle = unsafe {
            OpenProcess(
                PROCESS_SYNCHRONIZE
                    | PROCESS_QUERY_LIMITED_INFORMATION
                    | PROCESS_SUSPEND_RESUME
                    | PROCESS_TERMINATE,
                false,
                pid,
            )
        }
        .unwrap();
        Self { pid, handle }
    }

    /// Its exit code once it has ended, waiting up to `limit`.
    fn exit(&self, limit: Duration) -> Option<u32> {
        let ms = u32::try_from(limit.as_millis()).unwrap();
        // SAFETY: the process this value holds.
        if unsafe { WaitForSingleObject(self.handle, ms) } != WAIT_OBJECT_0 {
            return None;
        }
        let mut code = 0;
        // SAFETY: as above.
        unsafe { GetExitCodeProcess(self.handle, &raw mut code) }.unwrap();
        Some(code)
    }

    /// Suspends every thread of it, as a starved worker stands still.
    fn suspend(&self) {
        // SAFETY: the process this value holds, opened to suspend.
        assert_eq!(unsafe { NtSuspendProcess(self.handle) }, 0);
    }

    /// Ends it, as a crash does: the game did not ask.
    fn terminate(&self) {
        self.terminate_with(1);
    }

    /// Ends it with exit `code`, as an exit of its own does.
    fn terminate_with(&self, code: u32) {
        // SAFETY: the process this value holds, opened to terminate.
        unsafe { TerminateProcess(self.handle, code) }.unwrap();
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        // SAFETY: the handle this value holds, unused after this.
        let _ = unsafe { CloseHandle(self.handle) };
    }
}

/// What the render side's stand-in shares with the test.
#[derive(Default)]
struct Drawn {
    stop: AtomicBool,
    /// It reads nothing of the ring while set.
    hold: AtomicBool,
    /// The frames it took.
    staged: AtomicU64,
    /// When it first freed a slot.
    first_free: Mutex<Option<Instant>>,
}

/// The render side's stand-in for one movie: a reader polling its ring
/// every 4 ms (240 Hz) at the media time since its first poll, taking the
/// frame due, telling the session the slots it freed and the movie its
/// first frame; a fault loses the movie, a lost movie is no more read.
struct Render {
    drawn: Arc<Drawn>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Render {
    /// Draws `movie`, holding from the start when `held`.
    fn start(movie: &Arc<Movie>, held: bool) -> Self {
        let drawn = Arc::new(Drawn::default());
        drawn.hold.store(held, Ordering::Release);
        let thread = {
            let (movie, drawn) = (Arc::clone(movie), Arc::clone(&drawn));
            std::thread::spawn(move || draw(&movie, &drawn))
        };
        Self {
            drawn,
            thread: Some(thread),
        }
    }

    fn staged(&self) -> u64 {
        self.drawn.staged.load(Ordering::Acquire)
    }

    fn release(&self) {
        self.drawn.hold.store(false, Ordering::Release);
    }

    fn first_free(&self) -> Option<Instant> {
        *self.drawn.first_free.lock().unwrap()
    }

    /// Whether it stages new frames over `span`.
    fn advances_over(&self, span: Duration) -> bool {
        let before = self.staged();
        std::thread::sleep(span);
        self.staged() > before
    }
}

impl Drop for Render {
    fn drop(&mut self) {
        self.drawn.stop.store(true, Ordering::Release);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn draw(movie: &Movie, drawn: &Drawn) {
    let mut reader: Option<Reader> = None;
    let mut origin = None;
    let mut frame = Vec::new();
    while !drawn.stop.load(Ordering::Acquire) {
        std::thread::sleep(Duration::from_millis(4));
        if movie.status() == Status::Lost {
            continue;
        }
        let Some(live) = movie.live() else { continue };
        if reader.is_none() {
            reader = live.reader.lock().unwrap().take();
        }
        let Some(r) = reader.as_mut() else { continue };
        if drawn.hold.load(Ordering::Acquire) {
            continue;
        }
        let origin = *origin.get_or_insert_with(Instant::now);
        let due = i64::try_from(origin.elapsed().as_micros()).unwrap();
        match read_tight(r, live.ring.words(), due, &mut frame) {
            Ok((taken, freed)) => {
                if taken.is_some() {
                    drawn.staged.fetch_add(1, Ordering::AcqRel);
                    movie.staged_first();
                }
                if freed {
                    drawn
                        .first_free
                        .lock()
                        .unwrap()
                        .get_or_insert_with(Instant::now);
                    movie.freed(r.freed());
                }
            }
            Err(_) => {
                movie.lose(Loss::Fault);
            }
        }
    }
}

/// When `movie` is lost, waiting up to `limit`.
fn lost(movie: &Movie, limit: Duration) -> Option<Instant> {
    until(limit, || movie.status() == Status::Lost)
}

/// When `done` first holds, checking every millisecond up to `limit`.
fn until(limit: Duration, done: impl Fn() -> bool) -> Option<Instant> {
    let deadline = Instant::now() + limit;
    loop {
        if done() {
            return Some(Instant::now());
        }
        if Instant::now() > deadline {
            return None;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// Waits until `movie` is live and its render side has staged a frame.
fn playing(movie: &Movie, render: &Render) -> Instant {
    let deadline = Instant::now() + LAUNCH;
    loop {
        match movie.status() {
            Status::Live if render.staged() > 0 => return Instant::now(),
            Status::Lost => panic!("lost before it played: {:?}", movie.loss()),
            _ => {}
        }
        assert!(
            Instant::now() <= deadline,
            "never played: {:?}, {:?}",
            movie.status(),
            movie.loss()
        );
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// Asserts `at` falls within `SLACK` past `deadline` after `from`.
fn on_time(what: &str, from: Instant, at: Instant, deadline: Duration) {
    took_on_time(what, at.duration_since(from), deadline);
}

/// Asserts `took` lies within `SLACK` of `deadline`.
fn took_on_time(what: &str, took: Duration, deadline: Duration) {
    assert!(
        took >= deadline.saturating_sub(SLACK) && took <= deadline + SLACK,
        "{what}: {took:?}, not {deadline:?} ± {SLACK:?}"
    );
}

/// Asserts a hand-off returned in time.
fn handed_off(what: &str, took: Duration) {
    assert!(took <= HAND_OFF, "{what} took {took:?}");
}

// Covers: T02
#[test]
fn hello_with_another_protocol_is_refused_before_any_handle() {
    // The version before this one's: the protocol before seek modes.
    let rig = Rig::serving(&["protocol=4"]);
    // The launch itself refuses it at the handshake, and the process ends.
    let Err(e) = rig
        .stage
        .launch(&recipe().args_of(&["--dev-serve", "protocol=4"]))
    else {
        panic!("a worker of another protocol launched");
    };
    // ERROR_REVISION_MISMATCH.
    assert_eq!((e.step, e.code), (Step::Handshake, 1306), "{e}");
    assert!(e.what.contains("protocol 4"), "{e}");
    // The process ends with the refusal's code, on the handle the launch
    // kept when it stopped watching first.
    media_support::ends_refused(&e);
    // Through the session: the video is lost to the launch, and nothing
    // is handed to a worker that never launched.
    let movie = Movie::new(1);
    rig.session.enter(1);
    rig.open(&movie, true);
    assert!(lost(&movie, LAUNCH).is_some(), "{:?}", movie.status());
    assert_eq!(movie.loss(), Some(Loss::Launch));
    assert_eq!(rig.count(|e| matches!(e, Event::Launched { .. })), 0);
    assert_eq!(rig.count(|e| *e == Event::Opened), 0);
}

// Covers: T02
#[test]
fn a_game_with_no_core_to_keep_launches_no_worker() {
    use windows::Win32::System::Threading::{GetCurrentProcess, SetProcessAffinityMask};

    // This test's process kept to one core, both its hardware threads: the
    // worker could take no subset of its cores that leaves the game one.
    let core = media_support::processor_cores()[0];
    // SAFETY: this process's pseudo handle.
    unsafe { SetProcessAffinityMask(GetCurrentProcess(), core) }.unwrap();
    let rig = Rig::serving(&[]);
    // The launch is refused at its first step, before anything is made.
    let Err(e) = rig.stage.launch(&recipe()) else {
        panic!("a worker launched on one core");
    };
    assert_eq!(e.step, Step::Job, "{e}");
    assert!(e.what.contains("no whole core is left for the game"), "{e}");
    assert!(matches!(e.process, Made::Nothing), "{:?}", e.process);
    // Through the session: the video is lost to the launch, the hand-off
    // never waits, and no worker runs.
    let movie = Movie::new(1);
    rig.session.enter(1);
    handed_off("an open", rig.open(&movie, true));
    assert!(lost(&movie, LAUNCH).is_some(), "{:?}", movie.status());
    assert_eq!(movie.loss(), Some(Loss::Launch));
    assert_eq!(rig.count(|e| matches!(e, Event::Launched { .. })), 0);
    assert_eq!(rig.session.pid(), 0);
}

// Covers: T02
#[test]
fn idle_worker_beats_at_production_deadlines() {
    let rig = Rig::serving(&[]);
    rig.session.enter(1);
    let first = Movie::new(1);
    rig.open(&first, true);
    let render = Render::start(&first, false);
    playing(&first, &render);
    // No player for 10 s.
    rig.enter(2);
    assert!(
        rig.event(Duration::from_secs(5), |e| *e == Event::Closed)
            .is_some()
    );
    drop(render);
    std::thread::sleep(Duration::from_secs(10));
    // Then two playing.
    let movies = [Movie::new(2), Movie::new(2)];
    let renders: Vec<_> = movies
        .iter()
        .map(|m| {
            rig.open(m, true);
            Render::start(m, false)
        })
        .collect();
    for (m, r) in movies.iter().zip(&renders) {
        playing(m, r);
    }
    std::thread::sleep(Duration::from_secs(5));
    for m in &movies {
        assert_eq!(m.status(), Status::Live, "{:?}", m.loss());
    }
    assert_eq!(first.loss(), None);
    until(Duration::from_secs(5), || rig.session.beats().len() >= 30);
    let beats = rig.session.beats();
    let gaps: Vec<Duration> = beats.windows(2).map(|w| w[1] - w[0]).collect();
    let longest = gaps.iter().max().copied().unwrap_or_default();
    assert!(beats.len() >= 30, "{} beats: {beats:?}", beats.len());
    let period = (beats[beats.len() - 1] - beats[0]) / u32::try_from(gaps.len()).unwrap();
    assert!(
        period <= Duration::from_millis(525),
        "a mean period of {period:?}: {beats:?}"
    );
    assert!(
        longest <= Duration::from_millis(600),
        "a gap of {longest:?}: {beats:?}, {:?}",
        rig.session.events()
    );
    assert_eq!(rig.count(|e| *e == Event::QueuedBeat), 0);
    assert_eq!(rig.count(|e| matches!(e, Event::Lost { .. })), 0);
}

// Covers: T02
#[test]
fn deaf_worker_is_a_transport_failure_despite_beats() {
    // It reads the first video's open and play, then nothing more.
    let rig = Rig::serving(&["deaf=2"]);
    rig.session.enter(1);
    let first = Movie::new(1);
    handed_off("an open", rig.open(&first, true));
    let render = Render::start(&first, false);
    playing(&first, &render);
    let worker = rig.worker(Duration::ZERO);
    // The pipe full, the writer's next command waits.
    rig.session.stuff(1 << 20);
    std::thread::sleep(Duration::from_millis(300));
    let second = Movie::new(1);
    let asked = Instant::now();
    handed_off("an open", rig.open(&second, true));
    // The game thread's hand-offs stay bounded while the write waits.
    for _ in 0..100 {
        handed_off("an entry", rig.enter(1));
        std::thread::sleep(Duration::from_millis(10));
    }
    let at = lost(&first, Duration::from_secs(5)).expect("no loss within 5 s");
    on_time("the transport's loss", asked, at, Deadlines::GAME.transport);
    assert!(lost(&second, Duration::from_millis(10)).is_some());
    assert_eq!(
        (first.loss(), second.loss()),
        (Some(Loss::Transport), Some(Loss::Transport))
    );
    assert_eq!(worker.exit(Duration::from_secs(5)), Some(EXIT_HUNG));
    // Every loss is stored before the termination is asked.
    let events = rig.session.events();
    let terminated = events
        .iter()
        .position(|(_, e)| {
            *e == Event::Terminated {
                pid: worker.pid,
                why: Loss::Transport,
            }
        })
        .expect("not terminated for the transport");
    let losses: Vec<usize> = events
        .iter()
        .enumerate()
        .filter(|(_, (_, e))| {
            *e == Event::Lost {
                why: Loss::Transport,
            }
        })
        .map(|(i, _)| i)
        .collect();
    assert_eq!(losses.len(), 2, "{events:?}");
    assert!(losses.iter().all(|&i| i < terminated), "{events:?}");
}

/// A worker's process closes its pipe before its handle says it ended, so
/// a pipe that ends while the process runs is judged once the session's
/// grace has passed: a worker that hangs up after its open and play and
/// exits with a crash's code 250 ms later has ended (`Ended`), and the game
/// terminates nothing; one that keeps running past the grace fails its
/// transport (`Transport`), the game terminating it for a hang.
// Covers: T02
#[test]
fn a_pipe_that_ends_before_its_process_is_the_worker_s_end() {
    for (ms, why, code) in [(250, Loss::Ended, 1), (5_000, Loss::Transport, EXIT_HUNG)] {
        let option = format!("hangup=2:{ms}");
        let rig = Rig::roomy(&[&option]);
        rig.session.enter(1);
        let movie = Movie::new(1);
        handed_off("an open", rig.open(&movie, true));
        let _render = Render::start(&movie, false);
        let worker = rig.worker(LAUNCH);
        lost(&movie, Duration::from_secs(10)).expect("no loss within 10 s");
        assert_eq!(movie.loss(), Some(why), "hung up for {ms} ms");
        assert_eq!(worker.exit(Duration::from_secs(10)), Some(code), "{ms} ms");
    }
}

/// A reply that does not decode fails the transport at once, not after the
/// pipe's grace: a worker that sends one after its open and play, hangs up
/// and exits 250 ms later, within the grace, is lost for its transport
/// (`Transport`), not as ended.
// Covers: T02
#[test]
fn a_reply_that_does_not_decode_fails_the_transport_at_once() {
    let rig = Rig::roomy(&["hangup=2:250:bad"]);
    rig.session.enter(1);
    let movie = Movie::new(1);
    handed_off("an open", rig.open(&movie, true));
    let _render = Render::start(&movie, false);
    let worker = rig.worker(LAUNCH);
    lost(&movie, Duration::from_secs(10)).expect("no loss within 10 s");
    assert_eq!(movie.loss(), Some(Loss::Transport));
    assert!(
        worker.exit(Duration::from_secs(10)).is_some(),
        "never exited"
    );
}

/// A reply that does not decode is the transport's failure whatever end
/// follows it: a worker that sends one after its open and play and then
/// ends as soon as the game stops reading (its next write fails) is lost
/// for its transport, not as ended.
// Covers: T02
#[test]
fn a_bad_reply_is_the_transport_s_failure_whatever_end_follows() {
    let rig = Rig::roomy(&["bad-reply=2"]);
    rig.session.enter(1);
    let movie = Movie::new(1);
    handed_off("an open", rig.open(&movie, true));
    let _render = Render::start(&movie, false);
    let worker = rig.worker(LAUNCH);
    lost(&movie, Duration::from_secs(10)).expect("no loss within 10 s");
    assert_eq!(movie.loss(), Some(Loss::Transport));
    assert!(
        worker.exit(Duration::from_secs(10)).is_some(),
        "never exited"
    );
}

/// A deadline already running when the worker's pipe ends is judged at its
/// time through the pipe's grace: a player that never answers its play,
/// its worker hanging up 1.7 s after reading the play and running on, is
/// lost for the answer (`Answer`) at the answer's deadline, not for the
/// pipe once the grace has passed, and the worker, nothing of it live, is
/// terminated.
// Covers: T02
#[test]
fn a_deadline_due_in_a_pipe_s_grace_is_judged_at_its_time() {
    let rig = Rig::roomy(&["freeze=1:play", "hangup=2:5000:wait=1700"]);
    rig.session.enter(1);
    let movie = Movie::new(1);
    handed_off("an open", rig.open(&movie, true));
    let _render = Render::start(&movie, false);
    let worker = rig.worker(LAUNCH);
    lost(&movie, Duration::from_secs(10)).expect("no loss within 10 s");
    assert_eq!(movie.loss(), Some(Loss::Answer));
    let at = rig
        .event(Duration::from_secs(5), |e| {
            *e == Event::Lost { why: Loss::Answer }
        })
        .expect("no answer's loss recorded within 5 s");
    let sent = rig.play_written(1);
    took_on_time(
        "the play's answer",
        at.saturating_sub(sent),
        Deadlines::GAME.answer,
    );
    assert_eq!(worker.exit(Duration::from_secs(10)), Some(EXIT_HUNG));
}

// Covers: T02
#[test]
fn missed_ack_on_a_working_transport_loses_one_player() {
    // Player 1 never answers its play.
    let rig = Rig::roomy(&["freeze=1:play"]);
    rig.session.enter(1);
    let (frozen, peer) = (Movie::new(1), Movie::new(1));
    rig.open(&frozen, true);
    rig.open(&peer, true);
    let renders = [Render::start(&frozen, false), Render::start(&peer, false)];
    // Its ring is made just before its play is sent.
    until(LAUNCH, || frozen.live().is_some()).expect("no play sent");
    let worker = rig.worker(Duration::ZERO);
    lost(&frozen, Duration::from_secs(5)).expect("no loss within 5 s");
    assert_eq!(frozen.loss(), Some(Loss::Answer));
    // Timed on the session's own clock, from the play's write, where the
    // answer's deadline starts, to the loss: the test thread's sight of
    // either can come late under load. The session marks the movie lost
    // before it records the loss, so the record is waited for; the play's
    // record comes before it.
    let at = rig
        .event(Duration::from_secs(5), |e| {
            *e == Event::Lost { why: Loss::Answer }
        })
        .expect("no answer's loss recorded within 5 s");
    let sent = rig.play_written(1);
    took_on_time(
        "the play's answer",
        at.saturating_sub(sent),
        Deadlines::GAME.answer,
    );
    // The peer goes on, and the worker with it.
    playing(&peer, &renders[1]);
    assert!(renders[1].advances_over(Duration::from_secs(3)));
    assert_eq!(peer.status(), Status::Live);
    assert_eq!(
        rig.terminations_besides_a_slow_start(),
        0,
        "{:?}",
        rig.session.events()
    );
    assert_eq!(worker.exit(Duration::ZERO), None);
    // Once nothing of it is live, it is terminated.
    rig.enter(2);
    assert!(
        rig.event(Duration::from_secs(4), |e| matches!(
            e,
            Event::Terminated {
                why: Loss::Answer,
                ..
            }
        ))
        .is_some(),
        "{:?}",
        rig.session.events()
    );
    assert_eq!(worker.exit(Duration::from_secs(5)), Some(EXIT_HUNG));
}

// Covers: T02
#[test]
fn session_close_deadline_bounds_the_departure() {
    let rig = Rig::roomy(&[]);
    rig.session.enter(1);
    let movies = [Movie::new(1), Movie::new(1)];
    let renders: Vec<_> = movies
        .iter()
        .map(|m| {
            rig.open(m, true);
            Render::start(m, false)
        })
        .collect();
    for (m, r) in movies.iter().zip(&renders) {
        playing(m, r);
    }
    let left = rig.session.now();
    handed_off("the departure", rig.enter(2));
    until(LAUNCH, || rig.count(|e| *e == Event::Closed) == 2)
        .unwrap_or_else(|| panic!("not both closed: {:?}", rig.session.events()));
    let closed: Vec<Duration> = rig
        .session
        .events()
        .into_iter()
        .filter(|(_, e)| *e == Event::Closed)
        .map(|(at, _)| at)
        .collect();
    assert!(
        closed
            .iter()
            .all(|&at| at <= left + Deadlines::GAME.close + SLACK),
        "closed at {closed:?}, left at {left:?}"
    );
    assert_eq!(rig.count(|e| matches!(e, Event::Lost { .. })), 0);
}

// Covers: T02
#[test]
fn heartbeat_stall_reaps_the_worker_in_selection() {
    let rig = Rig::serving(&["freeze=1:waiting"]);
    rig.session.enter(1);
    let movie = Movie::new(1);
    rig.open(&movie, true);
    until(LAUNCH, || movie.status() == Status::Live)
        .unwrap_or_else(|| panic!("never live: {:?}", movie.loss()));
    let words = movie.live().unwrap().ring.words();
    until(Duration::from_secs(5), || {
        media::supervision(words).is_some_and(|(_, s)| s == Some(State::Waiting))
            && media::watermark(words) == Some(u64::try_from(media::SLOTS).unwrap())
    })
    .expect("player 1 never filled its ring");
    let worker = rig.worker(Duration::ZERO);
    worker.suspend();
    let suspended = rig.session.now();
    lost(&movie, Duration::from_secs(5)).expect("no loss within 5 s");
    assert_eq!(movie.loss(), Some(Loss::Heartbeat));
    let terminated = rig
        .event(Duration::from_secs(5), |e| {
            *e == Event::Terminated {
                pid: worker.pid,
                why: Loss::Heartbeat,
            }
        })
        .expect("not terminated within 5 s");
    assert!(
        terminated <= suspended + Deadlines::GAME.heartbeat + SLACK,
        "terminated at {terminated:?}, suspended at {suspended:?}"
    );
    let opened = rig.event(Duration::ZERO, |e| *e == Event::Opened);
    assert!(
        opened.is_some_and(|at| at < terminated),
        "{:?}",
        rig.session.events()
    );
    assert_eq!(worker.exit(Duration::from_secs(5)), Some(EXIT_HUNG));
    assert!(
        rig.event(Duration::from_secs(5), |e| *e
            == Event::Reaped { pid: worker.pid })
            .is_some()
    );
    // The next video the screen needs launches a new worker.
    let next = Movie::new(1);
    rig.open_as(&next, "next.mpg", true);
    let again = rig.worker(LAUNCH);
    assert_ne!(again.pid, worker.pid);
}

fn refused_termination() -> (Rig, Process) {
    let rig = Rig::with_args(&["--dev-deaf"]);
    rig.session.refuse_terminations(true);
    rig.session.enter(1);
    let movie = Movie::new(1);
    rig.open(&movie, true);
    let worker = rig.worker(LAUNCH);
    rig.event(Duration::from_secs(5), |e| {
        *e == Event::Terminated {
            pid: worker.pid,
            why: Loss::Heartbeat,
        }
    })
    .unwrap_or_else(|| panic!("not terminated: {:?}", rig.session.events()));
    assert_eq!(worker.exit(Duration::from_secs(1)), None, "it ran on");
    (rig, worker)
}

fn accepted(rig: &Rig, worker: &Process) -> usize {
    rig.count(|e| *e == Event::Accepted { pid: worker.pid })
}

// Covers: T02
#[test]
fn a_refused_termination_is_retried_until_accepted() {
    let (rig, worker) = refused_termination();
    assert_eq!(accepted(&rig, &worker), 0);
    rig.session.refuse_terminations(false);
    assert_eq!(worker.exit(Duration::from_secs(5)), Some(EXIT_HUNG));
    rig.event(Duration::from_secs(5), |e| {
        *e == Event::Reaped { pid: worker.pid }
    })
    .unwrap_or_else(|| panic!("not reaped: {:?}", rig.session.events()));
    assert_eq!(accepted(&rig, &worker), 1);
}

// Covers: T02
#[test]
fn a_refused_termination_ends_with_the_worker() {
    let (rig, worker) = refused_termination();
    worker.terminate();
    assert_eq!(worker.exit(Duration::from_secs(5)), Some(1));
    rig.event(Duration::from_secs(5), |e| {
        *e == Event::Reaped { pid: worker.pid }
    })
    .unwrap_or_else(|| panic!("not reaped: {:?}", rig.session.events()));
    assert_eq!(accepted(&rig, &worker), 0);
}

// Covers: T02
#[test]
fn a_refused_termination_ends_with_the_session() {
    let (rig, worker) = refused_termination();
    drop(rig);
    assert!(worker.exit(Duration::from_secs(5)).is_some(), "it ran on");
}

// Covers: T02
#[test]
fn decoder_stall_loses_only_its_player() {
    // Player 1 stops once it has published a frame, saying it decodes.
    let rig = Rig::serving(&["freeze=1:decoding"]);
    rig.session.enter(1);
    let (frozen, peer) = (Movie::new(1), Movie::new(1));
    rig.open(&frozen, true);
    rig.open(&peer, true);
    let renders = [Render::start(&frozen, false), Render::start(&peer, false)];
    until(LAUNCH, || frozen.status() != Status::Pending).expect("never answered");
    lost(&frozen, Duration::from_secs(5)).expect("no loss within 5 s");
    assert_eq!(frozen.loss(), Some(Loss::Progress));
    let at = rig
        .event(Duration::from_secs(5), |e| {
            *e == Event::Lost {
                why: Loss::Progress,
            }
        })
        .expect("no progress loss recorded within 5 s");
    let events = rig.session.events();
    let armings: Vec<(u64, Duration)> = events
        .iter()
        .take_while(|(_, e)| {
            *e != Event::Lost {
                why: Loss::Progress,
            }
        })
        .filter_map(|(_, e)| match *e {
            Event::Progressed {
                player: 1,
                progress,
                at,
            } => Some((progress, at)),
            _ => None,
        })
        .collect();
    assert!(
        armings.windows(2).all(|w| w[1].0 > w[0].0),
        "player 1's window armed without progress: {events:?}"
    );
    let (_, armed) = *armings
        .last()
        .unwrap_or_else(|| panic!("player 1's progress never armed: {events:?}"));
    let deadline = Deadlines::GAME.progress;
    assert!(
        at >= armed + deadline - SLACK && at <= armed + deadline + SLACK,
        "the decoder's progress: lost at {at:?}, last armed at {armed:?}: {events:?}"
    );
    playing(&peer, &renders[1]);
    assert!(renders[1].advances_over(Duration::from_secs(3)));
    assert_eq!(peer.status(), Status::Live);
}

// Covers: T02
#[test]
fn a_decoder_with_no_first_frame_is_lost_from_its_play() {
    // Player 1 answers its play and returns no frame, saying it decodes;
    // the launch is held past the progress deadline, so a window running
    // from the open's queuing would lose it at once.
    let rig = Rig::serving(&["freeze=1:start"]);
    let held = Launches::hold().unwrap();
    rig.session.enter(1);
    let movie = Movie::new(1);
    rig.open(&movie, true);
    std::thread::sleep(Deadlines::GAME.progress + Duration::from_millis(500));
    drop(held);
    let live = until(LAUNCH, || movie.status() != Status::Pending).unwrap();
    let at = lost(&movie, Duration::from_secs(5)).expect("no loss within 5 s");
    on_time(
        "the first frame's progress",
        live,
        at,
        Deadlines::GAME.progress,
    );
    assert_eq!(movie.loss(), Some(Loss::Progress));
}

// Covers: T02
#[test]
fn skipped_frames_count_as_progress() {
    // Each frame's conversion takes 1 s: the progress word rises at each
    // decoded frame, a second before the frame is published.
    let rig = Rig::serving(&["slow-convert=1000"]);
    rig.session.enter(1);
    let movie = Movie::new(1);
    rig.open(&movie, true);
    let render = Render::start(&movie, false);
    let live = until(LAUNCH, || movie.live().is_some()).expect("no ring");
    let words = movie.live().unwrap().ring.words();
    // When the progress word and the watermark reached each count.
    let mut decoded = Vec::new();
    let mut published = Vec::new();
    let end = live + Duration::from_secs(8);
    while Instant::now() < end {
        let (progress, _) = media::supervision(words).unwrap();
        let watermark = media::watermark(words).unwrap();
        let now = Instant::now();
        if progress > u64::try_from(decoded.len()).unwrap() {
            decoded.push(now);
        }
        if watermark > u64::try_from(published.len()).unwrap() {
            published.push(now);
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    assert!(published.len() >= 4, "{} published", published.len());
    for (k, (d, p)) in decoded.iter().zip(&published).enumerate().take(4) {
        let ahead = p.duration_since(*d);
        assert!(
            ahead >= Duration::from_millis(800),
            "frame {k}: counted {ahead:?} before it was published"
        );
    }
    // Sparse publications with the decoder at work are never a stall.
    assert_eq!(movie.status(), Status::Live, "{:?}", movie.loss());
    assert!(render.staged() > 0);
}

// Covers: T02
#[test]
fn waiting_with_a_free_slot_is_not_exempt() {
    // Player 1 stops once it waits for a free slot.
    let rig = Rig::serving(&["freeze=1:waiting"]);
    rig.session.enter(1);
    let (frozen, peer) = (Movie::new(1), Movie::new(1));
    rig.open(&frozen, true);
    rig.open(&peer, true);
    let renders = [Render::start(&frozen, true), Render::start(&peer, false)];
    // Its ring full, it waits: by the game's own count no slot is free.
    until(LAUNCH, || {
        frozen.live().is_some_and(|l| {
            let words = l.ring.words();
            media::supervision(words).is_some_and(|(_, s)| s == Some(State::Waiting))
                && media::watermark(words) == Some(u64::try_from(media::SLOTS).unwrap())
        })
    })
    .expect("its ring never filled");
    std::thread::sleep(Duration::from_secs(3));
    assert_eq!(frozen.status(), Status::Live, "{:?}", frozen.loss());
    // The game frees a slot: the wait is no longer excused.
    renders[0].release();
    let freed = until(Duration::from_secs(5), || renders[0].first_free().is_some())
        .and_then(|_| renders[0].first_free())
        .expect("nothing freed");
    let at = lost(&frozen, Duration::from_secs(5)).expect("no loss within 5 s");
    on_time(
        "the wait past a free slot",
        freed,
        at,
        Deadlines::GAME.progress,
    );
    assert_eq!(frozen.loss(), Some(Loss::Progress));
    assert!(renders[1].advances_over(Duration::from_secs(2)));
    assert_eq!(peer.status(), Status::Live);
}

// Covers: T02
#[test]
fn backpressure_ends_rearm_the_window() {
    let rig = Rig::serving(&[]);
    rig.session.enter(1);
    let movie = Movie::new(1);
    rig.open(&movie, true);
    let render = Render::start(&movie, true);
    until(LAUNCH, || movie.status() == Status::Live).expect("never live");
    // A ring the game leaves full is no stall.
    std::thread::sleep(Duration::from_secs(5));
    assert_eq!(movie.status(), Status::Live, "{:?}", movie.loss());
    // Once the game reads again, the worker goes on.
    render.release();
    assert!(render.advances_over(Duration::from_secs(3)));
    assert_eq!(movie.status(), Status::Live, "{:?}", movie.loss());
}

/// The game thread's preparation of a screen of `movies` from `start`:
/// each frame, every 16 ms, expires the movies at the deadline and commits
/// once every movie has settled. When it committed; each frame's work is
/// a hand-off.
fn prepare(movies: &[Arc<Movie>], start: Instant) -> Instant {
    let deadline = start + PREPARATION;
    loop {
        let frame = Instant::now();
        if frame >= deadline {
            for m in movies {
                m.expire();
            }
        }
        let settled = movies.iter().all(|m| m.settled());
        handed_off("a loading frame", frame.elapsed());
        if settled {
            return frame;
        }
        assert!(frame < deadline + Duration::from_secs(1), "never committed");
        std::thread::sleep(Duration::from_millis(16));
    }
}

// Covers: T02
#[test]
fn held_launch_expires_preparation_and_the_screen_commits() {
    let rig = Rig::serving(&[]);
    // Another launch holds the launches' mutex.
    let held = Launches::hold().unwrap();
    rig.session.enter(1);
    let movies = [Movie::new(1), Movie::new(1)];
    for m in &movies {
        handed_off("an open", rig.open(m, true));
    }
    rig.launch_started();
    let start = Instant::now();
    let committed = prepare(&movies, start);
    on_time("the commit", start, committed, PREPARATION);
    for m in &movies {
        assert_eq!(m.loss(), Some(Loss::Preparation));
    }
    // The launch completes later: the worker stays, and nothing of the
    // expired screen is opened.
    drop(held);
    let worker = rig.worker(LAUNCH);
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(rig.count(|e| *e == Event::Opened), 0);
    assert_eq!(rig.session.pid(), worker.pid);
    assert_eq!(worker.exit(Duration::ZERO), None);
}

// Covers: T02
#[test]
fn departure_during_a_held_launch_opens_nothing() {
    let rig = Rig::serving(&[]);
    let held = Launches::hold().unwrap();
    rig.session.enter(1);
    let movie = Movie::new(1);
    rig.open(&movie, true);
    rig.launch_started();
    handed_off("the departure", rig.enter(2));
    drop(held);
    rig.worker(LAUNCH);
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(rig.count(|e| *e == Event::Opened), 0);
    assert_ne!(movie.status(), Status::Live);
}

// Covers: T02
#[test]
fn cold_entry_meets_the_preparation_deadline() {
    // A stage of its own: no profile and no copies yet.
    let rig = Rig::serving(&[]);
    rig.session.enter(1);
    let start = Instant::now();
    let movie = Movie::new(1);
    rig.open(&movie, true);
    let render = Render::start(&movie, false);
    let committed = prepare(std::slice::from_ref(&movie), start);
    let took = committed - start;
    assert_eq!(
        movie.status(),
        Status::Live,
        "{:?} after {took:?}: {:?}",
        movie.loss(),
        rig.session.events()
    );
    assert!(render.staged() > 0);
    assert!(took < PREPARATION, "{took:?}: {:?}", rig.session.events());
}

// Covers: T02
#[test]
fn live_movie_without_a_frame_is_lost_at_the_preparation_deadline() {
    let rig = Rig::roomy(&[]);
    rig.session.enter(1);
    let movie = Movie::new(1);
    rig.open(&movie, true);
    // Its ring set up and its frames coming, but the render side has
    // staged none when the screen's preparation runs out.
    let render = Render::start(&movie, true);
    until(LAUNCH, || movie.status() == Status::Live).expect("never live");
    let start = Instant::now();
    let committed = prepare(std::slice::from_ref(&movie), start);
    on_time("the commit", start, committed, PREPARATION);
    assert_eq!(movie.loss(), Some(Loss::Preparation));
    assert!(movie.live().is_some());
    drop(render);
}

/// The screen's pixel total is applied at a movie's probe, before its
/// ring is made (design.md "Memory Budget"): with a 2048 × 1536 movie live,
/// a 1280 × 1024 peer passes the 2048 × 2048 total and is refused, lost
/// over its cap with no ring mapped; the control, a 1024 × 1024 peer,
/// meets the total exactly and plays.
// Covers: T02
#[test]
fn a_movie_past_the_total_maps_no_ring() {
    for (peer, refused) in [("1280x1024", true), ("1024x1024", false)] {
        let rig = Rig::roomy(&[]);
        rig.session.enter(1);
        let big = Movie::new(1);
        rig.open_path(
            &big,
            &rig.clip_of("big.mpg", "mpeg1video mpeg 2048x1536 30 10 5"),
        );
        until(LAUNCH, || big.status() == Status::Live).expect("the first never live");
        let spec = format!("mpeg1video mpeg {peer} 30 10 5");
        let movie = Movie::new(1);
        rig.open_path(&movie, &rig.clip_of("peer.mpg", &spec));
        until(LAUNCH, || movie.status() != Status::Pending).expect("the peer never judged");
        if refused {
            assert_eq!(movie.loss(), Some(Loss::OverTotal), "{peer}");
            // Its player closed: the session is done with it.
            rig.event(Deadlines::GAME.close + SLACK, |e| *e == Event::Closed)
                .expect("the refused player never closed");
            assert!(movie.live().is_none(), "{peer}: a ring mapped");
        } else {
            assert_eq!(movie.status(), Status::Live, "{peer}");
            assert!(movie.live().is_some());
        }
        assert_eq!(big.status(), Status::Live, "{peer}: the first plays on");
    }
}

// Covers: T02
#[test]
fn cancelled_preparation_closes_and_drops_late_results() {
    let rig = Rig::roomy(&[]);
    rig.session.enter(1);
    let movie = Movie::new(1);
    rig.open(&movie, true);
    // Leave as soon as the open is handed to the worker: its probe's
    // answer comes after.
    rig.event(LAUNCH, |e| *e == Event::Opened)
        .expect("never opened");
    let left = Instant::now();
    handed_off("the departure", rig.enter(2));
    let closed = until(Deadlines::GAME.close + SLACK, || {
        rig.count(|e| *e == Event::Closed) == 1
    });
    assert!(
        closed.is_some(),
        "not closed in {:?}: {:?}",
        left.elapsed(),
        rig.session.events()
    );
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(movie.status(), Status::Pending);
    assert!(movie.live().is_none());
}

// Covers: T02
#[test]
fn starved_worker_blacks_its_movie_at_the_host_deadline() {
    let rig = Rig::serving(&[]);
    rig.session.enter(1);
    let deadline = Deadlines::GAME.heartbeat.max(Deadlines::GAME.answer);
    // At entry: suspended as soon as it is launched.
    let entering = Movie::new(1);
    handed_off("an open", rig.open_as(&entering, "entering.mpg", true));
    let worker = rig.worker(LAUNCH);
    worker.suspend();
    let suspended = Instant::now();
    let at = lost(&entering, Duration::from_secs(5)).expect("no loss at entry");
    assert!(at - suspended <= deadline + SLACK, "{:?}", at - suspended);
    assert_eq!(worker.exit(Duration::from_secs(5)), Some(EXIT_HUNG));
    // During playback.
    let playing_movie = Movie::new(1);
    handed_off("an open", rig.open_as(&playing_movie, "playing.mpg", true));
    let render = Render::start(&playing_movie, false);
    playing(&playing_movie, &render);
    let worker = rig.worker(LAUNCH);
    worker.suspend();
    let suspended = Instant::now();
    let at = lost(&playing_movie, Duration::from_secs(5)).expect("no loss in playback");
    assert!(at - suspended <= deadline + SLACK, "{:?}", at - suspended);
    assert_eq!(worker.exit(Duration::from_secs(5)), Some(EXIT_HUNG));
    // At departure.
    let leaving = Movie::new(1);
    handed_off("an open", rig.open_as(&leaving, "leaving.mpg", true));
    let render = Render::start(&leaving, false);
    playing(&leaving, &render);
    let worker = rig.worker(LAUNCH);
    worker.suspend();
    let suspended = Instant::now();
    handed_off("the departure", rig.enter(2));
    assert_eq!(
        worker.exit(deadline + SLACK + Duration::from_secs(1)),
        Some(EXIT_HUNG)
    );
    assert!(suspended.elapsed() <= deadline + SLACK + Duration::from_secs(1));
    assert_eq!(leaving.status(), Status::Lost);
}

// Covers: T02
#[test]
fn quitting_the_game_reaps_the_worker() {
    let rig = Rig::roomy(&[]);
    rig.session.enter(1);
    let movie = Movie::new(1);
    rig.open(&movie, true);
    let render = Render::start(&movie, false);
    playing(&movie, &render);
    let worker = rig.worker(Duration::ZERO);
    let Rig { session, .. } = rig;
    drop(session);
    assert!(worker.exit(Duration::from_secs(10)).is_some());
    assert!(lost(&movie, Duration::from_secs(1)).is_some());
    drop(render);
}

/// The render side's stand-in for a video's runs: a reader of its ring the
/// test drives on its own thread, taking frames as they come, starting runs
/// and wanting them sought as the render side does.
struct Runs {
    movie: Arc<Movie>,
    reader: Reader,
    frame: Vec<u8>,
}

impl Runs {
    /// Reads `movie` once it is live.
    fn of(movie: &Arc<Movie>) -> Self {
        until(LAUNCH, || movie.live().is_some())
            .unwrap_or_else(|| panic!("never live: {:?}", movie.loss()));
        let reader = movie.live().unwrap().reader.lock().unwrap().take().unwrap();
        Self {
            movie: Arc::clone(movie),
            reader,
            frame: Vec::new(),
        }
    }

    /// Looks at the ring once: the run's oldest frame when `first`, its
    /// newest otherwise, taken if there is one, and whether a frame of the
    /// run stays in the ring untaken.
    fn look(&mut self, first: bool) -> (Option<Frame>, bool) {
        let words = self.movie.live().unwrap().ring.words();
        let peek = if first {
            self.reader.peek_first(words)
        } else {
            self.reader.peek(words, i64::MAX)
        }
        .unwrap();
        let taken = peek.due.map(|due| {
            let g = self.reader.geometry();
            self.frame.resize(g.frame_bytes(), 0);
            let w = g.width() as usize;
            let frame = &mut self.frame;
            let mut sink = |at: usize, bytes: &[u8]| {
                frame
                    .get_mut(at..at + bytes.len())
                    .map(|d| d.copy_from_slice(bytes))
                    .is_some()
            };
            self.reader
                .take(words, due, [w, w.div_ceil(2)], &mut sink)
                .unwrap()
        });
        self.movie.freed(self.reader.freed());
        (taken, peek.left)
    }

    /// The current run's first frame, waiting for it.
    fn first(&mut self) -> Frame {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if let (Some(f), _) = self.look(true) {
                return f;
            }
            assert!(
                Instant::now() < deadline,
                "no frame of run {}: {:?}",
                self.reader.run(),
                self.movie.loss()
            );
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    /// Takes the current run's frames until the worker has reported its
    /// end and none is left: how many it took.
    fn take_to_end(&mut self) -> usize {
        let run = self.reader.run();
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut taken = 0;
        loop {
            // The end first, then the ring: every frame of the run is
            // published before its end is reported.
            let ended = self.movie.ended() == run;
            let (frame, left) = self.look(false);
            taken += usize::from(frame.is_some());
            if ended && frame.is_none() && !left {
                return taken;
            }
            assert!(
                Instant::now() < deadline,
                "run {run} never ended: {:?}",
                self.movie.loss()
            );
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    /// Starts the next run and wants it sought, waking the session: the run.
    fn start(&mut self, waker: &Waker) -> u64 {
        let run = self.reader.start_run(Window {
            first: 0,
            last: i64::MAX,
        });
        self.movie.want(run);
        waker.wake();
        run
    }

    /// Starts the next run as a practice round's landing at media time
    /// `at`, as the render side does, and wants it sought: the run.
    fn land(&mut self, waker: &Waker, at: i64) -> u64 {
        let run = self.reader.start_run(Window {
            first: 0,
            last: i64::MAX,
        });
        self.movie.runs.land(run, at);
        self.movie.want(run);
        waker.wake();
        run
    }

    /// The current run's next frame, waiting for it.
    fn next(&mut self) -> Frame {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if let (Some(f), _) = self.look(false) {
                return f;
            }
            assert!(
                Instant::now() < deadline,
                "no next frame of run {}: {:?}",
                self.reader.run(),
                self.movie.loss()
            );
            std::thread::sleep(Duration::from_millis(2));
        }
    }
}

/// A want reaches the worker as a seek at once: the session looks when
/// woken, not at its next tick. Each of five wants, one at a time, has its
/// seek written whole by the worker's writer, on a healthy pipe, within
/// 20 ms; at the 100 ms tick alone a want waits 50 ms on average.
// Covers: T02
#[test]
fn a_want_is_sought_without_waiting_for_the_tick() {
    let rig = Rig::roomy(&[]);
    assert_eq!(Deadlines::GAME.tick, Duration::from_millis(100));
    rig.session.enter(1);
    let movie = Movie::new(1);
    rig.open(&movie, false);
    let waker = rig.session.waker();
    let mut runs = Runs::of(&movie);
    runs.first();
    let mut took = Vec::new();
    for _ in 0..5 {
        let wanted = rig.session.now();
        let run = runs.start(&waker);
        let seek = |e: &Event| matches!(*e, Event::Seek { run: r, .. } if r == run);
        rig.event(Duration::from_secs(1), seek)
            .unwrap_or_else(|| panic!("run {run} never sought: {:?}", rig.session.events()));
        let id = rig
            .session
            .events()
            .into_iter()
            .find_map(|(_, e)| match e {
                Event::Seek { run: r, id } if r == run => Some(id),
                _ => None,
            })
            .unwrap();
        // When the writer wrote the seek whole, not when it was queued.
        let written = until(Duration::from_secs(1), || rig.session.written(id).is_some())
            .and_then(|_| rig.session.written(id))
            .unwrap_or_else(|| panic!("run {run}'s seek {id} never written"));
        took.push(written.saturating_sub(wanted));
        let sought = |e: &Event| matches!(*e, Event::Sought { run: r, .. } if r == run);
        until(LAUNCH, || {
            rig.count(sought) > 0 || movie.status() == Status::Lost
        });
        assert!(
            rig.count(sought) > 0,
            "run {run} never answered: {:?}, {:?}",
            movie.loss(),
            rig.session.events()
        );
    }
    println!("from each want to its seek: {took:?}");
    assert!(
        took.iter().all(|t| *t < Duration::from_millis(20)),
        "{took:?}"
    );
    assert_eq!(movie.loss(), None);
}

/// Seeks through the real worker: a 2 s clip that is not looping plays to
/// its end, is sought from its start (a cue after the end) and sought
/// again mid-run, each run's first frame the clip's first and each run
/// ending; a seek past the clip's end is answered with no landing and
/// ended. No player fails.
// Covers: T02
#[test]
fn seeks_through_the_real_worker() {
    let rig = Rig::roomy(&[]);
    rig.session.enter(1);
    let movie = Movie::new(1);
    rig.open(&movie, false);
    let waker = rig.session.waker();
    let mut runs = Runs::of(&movie);
    let first = runs.first();
    // Run 1, played to its end.
    assert!(runs.take_to_end() > 0);
    assert_eq!(movie.ended(), 1);
    // The cue: sought from the start after its end.
    let cue = runs.start(&waker);
    assert_eq!(runs.first().stamp, first.stamp, "run {cue}");
    for _ in 0..5 {
        runs.look(false);
        std::thread::sleep(Duration::from_millis(20));
    }
    // A restart mid-run.
    let restart = runs.start(&waker);
    assert_eq!(runs.first().stamp, first.stamp, "run {restart}");
    assert!(runs.take_to_end() > 0);
    assert_eq!(movie.ended(), restart);
    // Past the end: no landing, then the end.
    movie.seek_from(10_000_000);
    let past = runs.start(&waker);
    // Its end recorded: the session takes the ended run, then records it,
    // so the events are compared once the last of them is there.
    assert!(
        rig.event(Duration::from_secs(3), |e| *e == Event::Ended { run: past })
            .is_some(),
        "{:?}",
        rig.session.events()
    );
    assert_eq!(movie.ended(), past);
    // Every seek answered, and each run's end taken only after its answer.
    let answers: Vec<_> = rig
        .session
        .events()
        .into_iter()
        .filter(|(_, e)| matches!(e, Event::Sought { .. } | Event::Ended { .. }))
        .map(|(_, e)| e)
        .collect();
    assert_eq!(
        answers,
        [
            Event::Ended { run: 1 },
            Event::Sought {
                run: cue,
                landed: Some(first.stamp)
            },
            Event::Sought {
                run: restart,
                landed: Some(first.stamp)
            },
            Event::Ended { run: restart },
            Event::Sought {
                run: past,
                landed: None
            },
            Event::Ended { run: past },
        ],
    );
    assert_eq!((movie.status(), movie.loss()), (Status::Live, None));
    assert_eq!(rig.count(|e| matches!(e, Event::Lost { .. })), 0);
}

/// A play's videos through the real worker, as its preparation opens them:
/// two chart videos, not looping, declared before the skin's looping
/// movie, all live. The first chart video plays to its end and is started
/// again from its first frame; the second, sought past its end, records
/// the run as empty and then ended, which ends that run with no frame of
/// it. Then the first is lost for its own reason: the session loses the
/// second with it as its peer, while the skin's movie keeps playing, and
/// no worker is ended.
// Covers: T02
#[test]
fn a_play_s_chart_videos_run_through_the_real_worker() {
    let rig = Rig::roomy(&[]);
    rig.session.enter(1);
    let (base, layer, skin) = (Movie::chart(1), Movie::chart(1), Movie::new(1));
    rig.open_as(&base, "a.mpg", false);
    rig.open_as(&layer, "b.mpg", false);
    rig.open_as(&skin, "s.mpg", true);
    let waker = rig.session.waker();
    let mut a = Runs::of(&base);
    let mut b = Runs::of(&layer);
    let render = Render::start(&skin, false);
    playing(&skin, &render);
    // The base: run 1 to its end, then a restart from its first frame.
    let first = a.first();
    assert!(a.take_to_end() > 0);
    assert_eq!((base.ended(), base.empty()), (1, 0));
    let restart = a.start(&waker);
    assert_eq!(a.first().stamp, first.stamp, "run {restart}");
    assert!(a.take_to_end() > 0);
    assert_eq!((base.ended(), base.empty()), (restart, 0));
    // The layer: a seek past its end finds no frame, then ends.
    b.first();
    layer.seek_from(10_000_000);
    let past = b.start(&waker);
    until(Duration::from_secs(3), || layer.ended() == past)
        .unwrap_or_else(|| panic!("run {past} never ended: {:?}", rig.session.events()));
    assert_eq!(layer.empty(), past, "the seek found no frame");
    assert_eq!((layer.status(), layer.loss()), (Status::Live, None));
    // The base lost: the layer goes with it, the skin's movie plays on.
    base.lose(Loss::Fault);
    lost(&layer, Duration::from_secs(1))
        .unwrap_or_else(|| panic!("the peer kept: {:?}", rig.session.events()));
    assert_eq!(layer.loss(), Some(Loss::Peer));
    assert!(render.advances_over(Duration::from_millis(300)));
    assert_eq!((skin.status(), skin.loss()), (Status::Live, None));
    assert_eq!(
        rig.terminations_besides_a_slow_start(),
        0,
        "{:?}",
        rig.session.events()
    );
}

/// A practice round's chart video lands through the real worker (design.md
/// "Rendering and Skins", BGA): at half speed, its start 3 s before the
/// round's lead-in start, the run is sought to land at the clip's first
/// stamp plus 1.5 s; the first frame taken is the newest at or before that
/// time, not one from the clip's start, and the frame after it comes next.
/// No player fails.
// Covers: T02
#[test]
fn a_round_s_chart_video_lands_through_the_real_worker() {
    let rig = Rig::roomy(&[]);
    rig.session.enter(1);
    let base = Movie::chart(1);
    rig.open_as(&base, "a.mpg", false);
    let waker = rig.session.waker();
    let mut a = Runs::of(&base);
    let first = a.first().stamp;
    let target = first + 3_000_000 * 10 / 20;
    let run = a.land(&waker, target);
    let landed = a.first();
    // One frame of the 30 fps clip at most before the target.
    assert!(
        landed.stamp <= target && target - landed.stamp < 33_334,
        "landed at {} for {target}: {:?}",
        landed.stamp,
        rig.session.events()
    );
    let next = a.next();
    assert!(next.stamp > target, "{} after {}", next.stamp, landed.stamp);
    assert!(
        rig.event(
            Duration::from_secs(1),
            |e| matches!(e, Event::Sought { run: r, .. } if *r == run)
        )
        .is_some()
    );
    assert_eq!((base.status(), base.loss()), (Status::Live, None));
}

/// A video lost with its peer is closed, not struck: the chart's videos
/// are one panel, and when one is lost (here its ring at fault, as the
/// render side finds it) the other is lost with it, which ends no worker.
/// After two such attempts both files still open. The control: a file
/// open in a worker that crashes twice is struck out.
// Covers: T02
#[test]
fn a_peer_loss_strikes_nothing() {
    let rig = Rig::roomy(&[]);
    let reaped = || rig.count(|e| matches!(e, Event::Reaped { .. }));
    for generation in 1..=2 {
        rig.session.enter(generation);
        let (lost_first, peer) = (Movie::new(generation), Movie::new(generation));
        rig.open_as(&lost_first, "a.mpg", true);
        rig.open_as(&peer, "b.mpg", true);
        for m in [&lost_first, &peer] {
            until(LAUNCH, || m.status() == Status::Live)
                .unwrap_or_else(|| panic!("never live: {:?}", m.loss()));
        }
        let closed = || rig.count(|e| *e == Event::Closed);
        let (closed_before, reaped_before) = (closed(), reaped());
        lost_first.lose(Loss::Fault);
        peer.lose(Loss::Peer);
        // Both players go: closed, or their worker ended and reaped.
        let gone = until(Duration::from_secs(5), || {
            closed() >= closed_before + 2 || reaped() > reaped_before
        });
        assert!(gone.is_some(), "{:?}", rig.session.events());
    }
    // Any worker ended has been reaped, its strikes given.
    until(LAUNCH, || {
        rig.count(|e| matches!(e, Event::Terminated { .. })) == reaped()
    })
    .expect("a worker not reaped");
    rig.session.enter(3);
    let again = [Movie::new(3), Movie::new(3)];
    rig.open_as(&again[0], "a.mpg", true);
    rig.open_as(&again[1], "b.mpg", true);
    for m in &again {
        assert!(until(LAUNCH, || m.status() != Status::Pending).is_some());
        assert_eq!((m.status(), m.loss()), (Status::Live, None), "struck?");
    }
    assert_eq!(
        rig.terminations_besides_a_slow_start(),
        0,
        "{:?}",
        rig.session.events()
    );

    // The control: a file open in a worker that crashes, twice.
    for generation in 4..=5 {
        rig.session.enter(generation);
        let movie = Movie::new(generation);
        rig.open_as(&movie, "c.mpg", true);
        until(LAUNCH, || movie.status() == Status::Live).expect("never live");
        let before = reaped();
        rig.worker(LAUNCH).terminate();
        until(LAUNCH, || reaped() > before).expect("the crashed worker never reaped");
    }
    rig.session.enter(6);
    let struck = Movie::new(6);
    rig.open_as(&struck, "c.mpg", true);
    assert!(lost(&struck, LAUNCH).is_some(), "{:?}", struck.status());
    assert_eq!(struck.loss(), Some(Loss::Struck));
}

/// A peer closed while the game terminates its worker for another
/// player's missed answer is not struck. Player 1 holds every slot full
/// and freezes there, so its seek is never answered; the worker reads its
/// first five commands only (two opens, two plays and the seek), so no
/// close is answered. Once player 1 is lost for the answer, its peer is
/// lost with it, and the worker, marked and with nothing live, is
/// terminated while both files are open in it. Twice over, the frozen
/// player's file is struck and its peer's is not: the third attempt
/// refuses the first and plays the second. The control: a peer closed
/// while its worker crashes on its own (the worker reads the two opens and
/// two plays only, so the close is not answered) is struck, and refused
/// after two crashes.
// Covers: T02
#[test]
fn a_peer_closed_when_its_worker_is_terminated_is_not_struck() {
    let rig = Rig::roomy(&["freeze=1:waiting", "deaf=5"]);
    let waker = rig.session.waker();
    let terminated = || {
        rig.count(|e| {
            matches!(
                e,
                Event::Terminated {
                    why: Loss::Answer,
                    ..
                }
            )
        })
    };
    let reaped = || rig.count(|e| matches!(e, Event::Reaped { .. }));
    for generation in 1..=2 {
        rig.session.enter(generation);
        let (frozen, peer) = (Movie::new(generation), Movie::new(generation));
        rig.open_as(&frozen, "a.mpg", true);
        rig.open_as(&peer, "b.mpg", true);
        for m in [&frozen, &peer] {
            until(LAUNCH, || m.status() == Status::Live)
                .unwrap_or_else(|| panic!("never live: {:?}", m.loss()));
        }
        // Player 1 has filled its ring and frozen, saying it waits.
        let words = frozen.live().unwrap().ring.words();
        until(Duration::from_secs(5), || {
            media::supervision(words).is_some_and(|(_, s)| s == Some(State::Waiting))
                && media::watermark(words) == Some(u64::try_from(media::SLOTS).unwrap())
        })
        .expect("player 1 never filled its ring");
        frozen.want(2);
        waker.wake();
        lost(&frozen, Duration::from_secs(5)).expect("no loss within 5 s");
        assert_eq!(frozen.loss(), Some(Loss::Answer));
        assert_eq!(peer.status(), Status::Live);
        peer.lose(Loss::Peer);
        let n = usize::try_from(generation).unwrap();
        until(Duration::from_secs(5), || {
            terminated() >= n && reaped() >= n
        })
        .unwrap_or_else(|| panic!("not terminated and reaped: {:?}", rig.session.events()));
        assert_eq!(rig.count(|e| *e == Event::Closed), 0, "a close answered");
    }
    rig.session.enter(3);
    let again = [Movie::new(3), Movie::new(3)];
    rig.open_as(&again[0], "a.mpg", true);
    rig.open_as(&again[1], "b.mpg", true);
    assert!(lost(&again[0], LAUNCH).is_some(), "{:?}", again[0].status());
    assert_eq!(again[0].loss(), Some(Loss::Struck));
    until(LAUNCH, || again[1].status() != Status::Pending).expect("never settled");
    assert_eq!(
        (again[1].status(), again[1].loss()),
        (Status::Live, None),
        "struck?"
    );

    // The control: the worker crashes while the peer's close is unread.
    peer_struck_when_its_worker_ends_with(1);
}

/// What lets a session held at a held point go: a held turn waits on it
/// without parking its thread, whose wake a channel's wait would take.
#[derive(Default)]
struct Gate {
    open: Mutex<bool>,
    opened: std::sync::Condvar,
}

impl Gate {
    fn open(&self) {
        *self.open.lock().unwrap() = true;
        self.opened.notify_all();
    }

    /// Waits up to 10 s for the gate to open, and closes it again.
    fn pass(&self) {
        let open = self.open.lock().unwrap();
        let (mut open, _) = self
            .opened
            .wait_timeout_while(open, Duration::from_secs(10), |o| !*o)
            .unwrap();
        *open = false;
    }
}

/// A session whose turns a test holds: once at the turn armed, until the
/// test releases it.
struct Holding {
    rig: Rig,
    armed: Arc<Mutex<Option<Held>>>,
    gate: Arc<Gate>,
    held: std::sync::mpsc::Receiver<()>,
}

impl Holding {
    /// A rig of a worker with `args`, its session held as armed.
    fn start(args: &[&str]) -> Self {
        let armed = Arc::new(Mutex::new(None));
        let gate = Arc::new(Gate::default());
        let (held_tx, held) = std::sync::mpsc::channel();
        let rig = {
            let (armed, gate) = (Arc::clone(&armed), Arc::clone(&gate));
            Rig::starting(args, move |l| {
                Session::start_held(l, ROOMY, move |at| {
                    let hold = {
                        let mut armed = armed.lock().unwrap();
                        let hold = *armed == Some(at);
                        if hold {
                            *armed = None;
                        }
                        hold
                    };
                    if hold {
                        let _ = held_tx.send(());
                        gate.pass();
                    }
                })
                .unwrap()
            })
        };
        Self {
            rig,
            armed,
            gate,
            held,
        }
    }

    /// Holds the session at its next turn `at`.
    fn arm(&self, at: Held) {
        *self.armed.lock().unwrap() = Some(at);
    }

    /// Waits up to 5 s for the session to be held.
    fn wait(&self, what: &str) {
        self.held
            .recv_timeout(Duration::from_secs(5))
            .unwrap_or_else(|_| panic!("{what}: {:?}", self.rig.session.events()));
    }

    /// Lets the session held go on.
    fn release(&self) {
        self.gate.open();
    }
}

/// A chart video the game loses after the session's peer check and before
/// its judgement still loses its peer (design.md "Threat Model" T02): the
/// chart's videos are one panel. The session is held after its peer check
/// while the game loses the base for a fault; the judgement then closes
/// the base, and the session is held again until the worker's answer to
/// that close is queued, so the next look drops the base before its own
/// peer check. The layer is lost for its peer all the same, the skin's
/// movie plays on, and no worker is ended.
// Covers: T02
#[test]
fn a_chart_loss_after_the_peer_check_loses_its_peer() {
    let h = Holding::start(&["--dev-serve"]);
    let rig = &h.rig;
    rig.session.enter(1);
    let (base, layer, skin) = (Movie::chart(1), Movie::chart(1), Movie::new(1));
    rig.open_as(&base, "a.mpg", false);
    rig.open_as(&layer, "b.mpg", false);
    rig.open_as(&skin, "s.mpg", true);
    for m in [&base, &layer, &skin] {
        until(LAUNCH, || m.status() == Status::Live)
            .unwrap_or_else(|| panic!("never live: {:?}", m.loss()));
    }
    // Held after a peer check that found nothing lost.
    h.arm(Held::Peered);
    h.wait("the session never checked its peers");
    let closes = rig.session.closes_queued();
    assert!(base.lose(Loss::Fault));
    h.arm(Held::Judged);
    h.release();
    // Held after the judgement that closed the base, until its answer is
    // queued for the next look's first drain.
    h.wait("the session never judged");
    until(Duration::from_secs(5), || {
        rig.session.closes_queued() > closes
    })
    .unwrap_or_else(|| {
        panic!(
            "the base's close never answered: {:?}",
            rig.session.events()
        )
    });
    h.release();
    until(Duration::from_secs(5), || {
        rig.count(|e| matches!(e, Event::Closed)) >= 1
    })
    .unwrap_or_else(|| panic!("the base never closed: {:?}", rig.session.events()));
    lost(&layer, Duration::from_secs(5))
        .unwrap_or_else(|| panic!("the peer kept: {:?}", rig.session.events()));
    assert_eq!(layer.loss(), Some(Loss::Peer));
    assert_eq!((skin.status(), skin.loss()), (Status::Live, None));
    assert_eq!(
        rig.terminations_besides_a_slow_start(),
        0,
        "{:?}",
        rig.session.events()
    );
}

/// A chart video the game loses while it is queued loses its peer
/// (design.md "Rendering and Skins", BGA): both of a chart's videos are
/// taken in one turn and held there, queued, while the game loses the base
/// at its preparation's deadline. The look drops the base before it opens
/// anything, and the layer is lost for its peer, never opened; each loss
/// is logged once, though both players are gone; the skin's movie plays
/// on.
// Covers: T02
#[test]
fn a_queued_chart_video_lost_loses_its_peer() {
    let h = Holding::start(&["--dev-serve"]);
    let rig = &h.rig;
    rig.session.enter(1);
    let skin = Movie::new(1);
    rig.open_as(&skin, "s.mpg", true);
    until(LAUNCH, || skin.status() == Status::Live)
        .unwrap_or_else(|| panic!("never live: {:?}", skin.loss()));
    // Both opens sent while the session is held, so one turn takes both.
    h.arm(Held::Looked);
    h.wait("the session never looked");
    let (base, layer) = (Movie::chart(1), Movie::chart(1));
    rig.open_as(&base, "a.mpg", false);
    rig.open_as(&layer, "b.mpg", false);
    h.arm(Held::Taken);
    h.release();
    h.wait("the session never took the opens");
    assert_eq!(
        (base.status(), layer.status()),
        (Status::Pending, Status::Pending)
    );
    base.expire();
    assert_eq!(base.loss(), Some(Loss::Preparation));
    h.release();
    lost(&layer, Duration::from_secs(5))
        .unwrap_or_else(|| panic!("the peer kept: {:?}", rig.session.events()));
    assert_eq!(layer.loss(), Some(Loss::Peer));
    assert_eq!(
        rig.count(|e| matches!(e, Event::Opened)),
        1,
        "only the skin's"
    );
    assert_eq!((skin.status(), skin.loss()), (Status::Live, None));
    noted_once(rig, &[Loss::Preparation, Loss::Peer]);
}

/// Each of `losses` logged exactly once, and no other loss.
fn noted_once(rig: &Rig, losses: &[Loss]) {
    until(Duration::from_secs(1), || {
        rig.count(|e| matches!(e, Event::Noted { .. })) >= losses.len()
    });
    let noted: Vec<Loss> = rig
        .session
        .events()
        .into_iter()
        .filter_map(|(_, e)| match e {
            Event::Noted { why } => Some(why),
            _ => None,
        })
        .collect();
    assert_eq!(noted, losses, "{:?}", rig.session.events());
}

/// A queued chart video the game loses after a drop has chosen its players
/// still loses its peer (design.md "Rendering and Skins", BGA): both of a
/// chart's videos are taken in one turn, queued, and the look's first drop
/// is held after it has chosen nothing and checked the peers, while the
/// game loses the base at its preparation's deadline. The base stays for
/// the next drop, which loses the layer for its peer; both losses are
/// logged once, and the skin's movie plays on.
// Covers: T02
#[test]
fn a_queued_chart_video_lost_after_the_drop_s_choice_loses_its_peer() {
    let h = Holding::start(&["--dev-serve"]);
    let rig = &h.rig;
    rig.session.enter(1);
    let skin = Movie::new(1);
    rig.open_as(&skin, "s.mpg", true);
    until(LAUNCH, || skin.status() == Status::Live)
        .unwrap_or_else(|| panic!("never live: {:?}", skin.loss()));
    h.arm(Held::Looked);
    h.wait("the session never looked");
    let (base, layer) = (Movie::chart(1), Movie::chart(1));
    rig.open_as(&base, "a.mpg", false);
    rig.open_as(&layer, "b.mpg", false);
    h.arm(Held::Taken);
    h.release();
    h.wait("the session never took the opens");
    assert_eq!(
        (base.status(), layer.status()),
        (Status::Pending, Status::Pending)
    );
    // Held in the look's first drop, its choice and peer check made.
    h.arm(Held::Dropping);
    h.release();
    h.wait("the session never dropped");
    base.expire();
    assert_eq!(base.loss(), Some(Loss::Preparation));
    h.release();
    lost(&layer, Duration::from_secs(5))
        .unwrap_or_else(|| panic!("the peer kept: {:?}", rig.session.events()));
    assert_eq!(layer.loss(), Some(Loss::Peer));
    assert_eq!((skin.status(), skin.loss()), (Status::Live, None));
    noted_once(rig, &[Loss::Preparation, Loss::Peer]);
}

/// A chart video still queued when its worker fails loses its peer, lost
/// with the worker (design.md "Rendering and Skins", BGA): seven skin
/// movies and the base take every player id, so the layer waits queued
/// whenever the failure is seen; the worker is ended, every player it
/// held is lost with it, and the layer is lost for its peer instead of
/// opened on the next worker.
// Covers: T02
#[test]
fn a_chart_video_queued_as_its_worker_fails_loses_its_peer() {
    let h = Holding::start(&["--dev-serve"]);
    let rig = &h.rig;
    rig.session.enter(1);
    let skins: Vec<_> = (0..7).map(|_| Movie::new(1)).collect();
    for (k, m) in skins.iter().enumerate() {
        rig.open_as(m, &format!("s{k}.mpg"), true);
    }
    let base = Movie::chart(1);
    rig.open_as(&base, "a.mpg", false);
    for m in skins.iter().chain([&base]) {
        until(LAUNCH, || m.status() == Status::Live)
            .unwrap_or_else(|| panic!("never live: {:?}", m.loss()));
    }
    // The layer's open sent while the session is held, so the next turn
    // takes it, with no id free.
    h.arm(Held::Looked);
    h.wait("the session never looked");
    let layer = Movie::chart(1);
    rig.open_as(&layer, "b.mpg", false);
    h.arm(Held::Taken);
    h.release();
    h.wait("the session never took the open");
    assert_eq!(layer.status(), Status::Pending);
    let worker = rig.worker(Duration::ZERO);
    worker.terminate_with(1);
    assert_eq!(worker.exit(Duration::from_secs(5)), Some(1));
    h.release();
    lost(&base, LAUNCH).unwrap_or_else(|| panic!("the base kept: {:?}", rig.session.events()));
    lost(&layer, LAUNCH).unwrap_or_else(|| panic!("the peer kept: {:?}", rig.session.events()));
    assert_eq!(layer.loss(), Some(Loss::Peer));
}

/// A session whose worker is ended twice while it freezes on `a.mpg`, its
/// peer `b.mpg` lost as the worker is ended: `a.mpg` is struck twice and
/// `b.mpg` not. Player 1's seek is never answered and player 1 is lost
/// for it, the worker marked; the session is then
/// held at its next judgement, its peer still live, while the game loses
/// the peer, so that the same look finds nothing live and ends the worker.
fn struck_twice() -> Holding {
    let h = Holding::start(&["--dev-serve", "freeze=1:waiting", "deaf=5"]);
    let rig = &h.rig;
    let waker = rig.session.waker();
    let reaped = || rig.count(|e| matches!(e, Event::Reaped { .. }));
    for generation in 1..=2 {
        rig.session.enter(generation);
        let (frozen, peer) = (Movie::new(generation), Movie::new(generation));
        rig.open_as(&frozen, "a.mpg", true);
        rig.open_as(&peer, "b.mpg", true);
        for m in [&frozen, &peer] {
            until(LAUNCH, || m.status() == Status::Live)
                .unwrap_or_else(|| panic!("never live: {:?}", m.loss()));
        }
        let words = frozen.live().unwrap().ring.words();
        until(Duration::from_secs(5), || {
            media::supervision(words).is_some_and(|(_, s)| s == Some(State::Waiting))
                && media::watermark(words) == Some(u64::try_from(media::SLOTS).unwrap())
        })
        .expect("player 1 never filled its ring");
        frozen.want(2);
        waker.wake();
        lost(&frozen, Duration::from_secs(5)).expect("no loss within 5 s");
        assert_eq!(frozen.loss(), Some(Loss::Answer));
        // Held at the next judgement, the peer live through it.
        h.arm(Held::Judged);
        h.wait("the session never judged");
        assert_eq!(peer.status(), Status::Live);
        peer.lose(Loss::Peer);
        h.release();
        let n = usize::try_from(generation).unwrap();
        until(Duration::from_secs(5), || reaped() >= n)
            .unwrap_or_else(|| panic!("not reaped: {:?}", rig.session.events()));
    }
    h
}

/// A peer the game loses after the session has judged its players and
/// before it ends their marked worker is closed before the termination,
/// and so not struck ([`struck_twice`]): the third attempt refuses the
/// first file and plays the second.
// Covers: T02
#[test]
fn a_peer_lost_as_its_worker_is_ended_is_not_struck() {
    let h = struck_twice();
    let rig = &h.rig;
    rig.session.enter(3);
    let again = [Movie::new(3), Movie::new(3)];
    rig.open_as(&again[0], "a.mpg", true);
    rig.open_as(&again[1], "b.mpg", true);
    assert!(lost(&again[0], LAUNCH).is_some(), "{:?}", again[0].status());
    assert_eq!(again[0].loss(), Some(Loss::Struck));
    until(LAUNCH, || again[1].status() != Status::Pending).expect("never settled");
    assert_eq!(
        (again[1].status(), again[1].loss()),
        (Status::Live, None),
        "struck?"
    );
}

/// A chart video whose file is struck loses its peer at its refused open
/// (design.md "Rendering and Skins", BGA: two strikes are an own-player
/// loss): after [`struck_twice`], a chart whose base is the struck file and
/// whose layer is not, both taken in one turn, has its base refused and
/// its layer lost for its peer, though the layer's file plays as a skin's
/// movie in the test above.
// Covers: T02
#[test]
fn a_struck_chart_video_loses_its_peer() {
    let h = struck_twice();
    let rig = &h.rig;
    rig.session.enter(3);
    h.arm(Held::Looked);
    h.wait("the session never looked");
    let (base, layer) = (Movie::chart(3), Movie::chart(3));
    rig.open_as(&base, "a.mpg", false);
    rig.open_as(&layer, "b.mpg", false);
    h.release();
    assert!(lost(&base, LAUNCH).is_some(), "{:?}", base.status());
    assert_eq!(base.loss(), Some(Loss::Struck));
    lost(&layer, Duration::from_secs(5))
        .unwrap_or_else(|| panic!("the peer kept: {:?}", rig.session.events()));
    assert_eq!(layer.loss(), Some(Loss::Peer));
}

/// A peer closed while its worker ends on its own, with the very code the
/// game ends a hung worker with, is struck: only a termination of the
/// game's that the system accepted, and that the worker's end matches,
/// spares it. The worker ends, and has ended, before the session takes
/// its end and terminates it.
// Covers: T02
#[test]
fn a_worker_ending_itself_with_the_hang_code_strikes_its_peer() {
    peer_struck_when_its_worker_ends_with(EXIT_HUNG);
}

// Covers: T02
#[test]
fn a_crash_after_an_accepted_termination_strikes_its_peer() {
    peer_struck_when_its_worker_ends(Ending::ExitWhileHeld(1), true);
}

// Covers: T02
#[test]
fn a_memory_end_after_an_accepted_termination_strikes_its_peer() {
    peer_struck_when_its_worker_ends(Ending::MemoryMessage, true);
}

#[derive(Clone, Copy)]
enum Ending {
    ExitWhileHeld(u32),
    MemoryMessage,
}

/// A peer's close unanswered (the worker reads the two opens and two plays
/// only) while its worker ends on its own with exit `code`, twice: the
/// peer's file is then refused.
fn peer_struck_when_its_worker_ends_with(code: u32) {
    peer_struck_when_its_worker_ends(Ending::ExitWhileHeld(code), false);
}

fn peer_struck_when_its_worker_ends(ending: Ending, terminated_after_its_end: bool) {
    let h = Holding::start(&["--dev-serve", "deaf=4"]);
    let rig = &h.rig;
    if terminated_after_its_end {
        rig.session.terminate_unchecked();
    }
    for generation in 1..=2 {
        rig.session.enter(generation);
        let (live, peer) = (Movie::new(generation), Movie::new(generation));
        rig.open_as(&live, "c.mpg", true);
        rig.open_as(&peer, "d.mpg", true);
        for m in [&live, &peer] {
            until(LAUNCH, || m.status() == Status::Live)
                .unwrap_or_else(|| panic!("never live: {:?}", m.loss()));
        }
        let worker = rig.worker(Duration::ZERO);
        peer.lose(Loss::Peer);
        // Its close written: the worker's fifth command, after the two
        // opens and the two plays it read.
        until(Duration::from_secs(1), || rig.session.written(5).is_some())
            .expect("the peer's close never written");
        match ending {
            Ending::ExitWhileHeld(code) => {
                h.arm(Held::Looked);
                h.wait("the session never looked");
                worker.terminate_with(code);
                assert_eq!(worker.exit(Duration::from_secs(5)), Some(code));
                h.release();
            }
            Ending::MemoryMessage => {
                rig.session
                    .post_job_message(JOB_OBJECT_MSG_PROCESS_MEMORY_LIMIT);
                assert!(worker.exit(Duration::from_secs(5)).is_some());
            }
        }
        let reaped = || rig.count(|e| *e == Event::Reaped { pid: worker.pid });
        until(LAUNCH, || reaped() > 0)
            .unwrap_or_else(|| panic!("not reaped: {:?}", rig.session.events()));
        assert_eq!(live.status(), Status::Lost);
        assert_eq!(reaped(), 1);
        assert_eq!(
            accepted(rig, &worker),
            usize::from(terminated_after_its_end)
        );
    }
    rig.session.enter(3);
    let struck = Movie::new(3);
    rig.open_as(&struck, "d.mpg", true);
    assert!(lost(&struck, LAUNCH).is_some(), "{:?}", struck.status());
    assert_eq!(struck.loss(), Some(Loss::Struck));
}
