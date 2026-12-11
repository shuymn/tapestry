use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};

use bms_model::{TimeSource, TimeUs};
use eval::ControlId;
use input::cadence::{
    self, Boundary, Cadence, DRAIN_CUT, Driven, HEARTBEAT, INPUT_GAP, Phase, Wait, WaitFailed,
    Waiter, Woken,
};
use input::{
    DeviceId, DeviceKind, FocusLatch, Packet, SourceConfig, SourceReader, SourceSet, WakeReport,
};

const KEYBOARD: DeviceId = DeviceId(1);
const A: ControlId = ControlId(0x1e);

#[derive(Clone)]
struct Clock(Arc<AtomicI64>);

impl Clock {
    fn get(&self) -> i64 {
        self.0.load(Ordering::Relaxed)
    }

    fn set(&self, t: i64) {
        self.0.store(t, Ordering::Relaxed);
    }
}

impl TimeSource for Clock {
    fn now(&self) -> TimeUs {
        TimeUs(self.get())
    }
}

#[derive(Clone, Copy, Debug)]
enum Msg {
    Key(i32),
    Arrival(u64),
}

#[derive(Clone, Copy, Debug)]
enum Signal {
    Request,
    FocusLoss,
    Stop,
}

struct Sim {
    clock: Clock,
    stop: Rc<AtomicBool>,
    latch: Option<FocusLatch>,
    arrivals: VecDeque<(i64, Msg)>,
    late: VecDeque<(i64, Msg)>,
    queue_returns: VecDeque<i64>,
    queue: VecDeque<(i64, Msg)>,
    signals: VecDeque<(i64, Signal)>,
    event: bool,
    requests: u32,
    timer_late: i64,
    read_cost: i64,
    waits: Vec<(i64, Wait)>,
    fail_at: Option<i64>,
}

impl Sim {
    fn deliver(&mut self) {
        let now = self.clock.get();
        while let Some(&(t, m)) = self.arrivals.front() {
            if t > now {
                break;
            }
            self.arrivals.pop_front();
            self.queue.push_back((t, m));
        }
        while let Some(&(t, s)) = self.signals.front() {
            if t > now {
                break;
            }
            self.signals.pop_front();
            match s {
                Signal::Request => self.requests += 1,
                Signal::FocusLoss => {
                    if let Some(l) = &self.latch {
                        l.latch();
                    }
                }
                Signal::Stop => self.stop.store(true, Ordering::Release),
            }
            self.event = true;
        }
    }
}

struct SimWaiter(Rc<RefCell<Sim>>);

impl Waiter for SimWaiter {
    fn wait(&mut self, wait: Wait) -> Result<Woken, WaitFailed> {
        let mut sim = self.0.borrow_mut();
        let now = sim.clock.get();
        sim.waits.push((now, wait));
        loop {
            sim.deliver();
            let now = sim.clock.get();
            if sim.fail_at.is_some_and(|t| now >= t) {
                return Err(WaitFailed);
            }
            if sim.event {
                sim.event = false;
                return Ok(Woken::Event);
            }
            while let Some(&(t, m)) = sim.late.front() {
                if t > now {
                    break;
                }
                sim.late.pop_front();
                sim.queue.push_back((t, m));
            }
            if !wait.input && sim.queue_returns.front().is_some_and(|&t| now >= t) {
                sim.queue_returns.pop_front();
                return Ok(Woken::Queue);
            }
            if wait.input && !sim.queue.is_empty() {
                return Ok(Woken::Input);
            }
            if wait.deadline.is_some_and(|d| now >= d.0) {
                return Ok(Woken::Timer);
            }
            let timer = wait.deadline.map(|d| d.0 + sim.timer_late);
            let arrival = [sim.arrivals.front(), sim.late.front()]
                .into_iter()
                .flatten()
                .map(|&(t, _)| t)
                .min()
                .filter(|_| wait.input);
            let signal = sim.signals.front().map(|&(t, _)| t);
            let queue = sim.queue_returns.front().copied().filter(|_| !wait.input);
            let other = arrival.into_iter().chain(signal).chain(queue).min();
            match (timer, other) {
                (Some(t), Some(o)) if o <= t => sim.clock.set(o.max(now)),
                (Some(t), _) => sim.clock.set(t.max(now)),
                (None, Some(o)) => sim.clock.set(o.max(now)),
                (None, None) => panic!("the wait at {now} would never return: {wait:?}"),
            }
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct Seen {
    at: i64,
    published: i64,
    tripped: bool,
}

struct Run {
    sim: Rc<RefCell<Sim>>,
    report: WakeReport,
    seen: Vec<Seen>,
    events: Vec<Read>,
    sources: SourceSet,
    result: Result<(), WaitFailed>,
}

fn set() -> (SourceSet, SourceReader) {
    let mut set = SourceSet::new(SourceConfig {
        max_devices: 4,
        max_sources: 2,
        max_held: 4,
        queue_capacity: 8192,
        max_arrivals: 4,
    })
    .unwrap();
    set.connect(KEYBOARD, DeviceKind::Keyboard);
    set.set_recorded(KEYBOARD, vec![A]);
    set.open_recording(TimeUs(0));
    let mut readers = set.take_readers();
    let reader = readers.pop().unwrap();
    (set, reader)
}

struct Setup {
    driven: Driven,
    arrivals: Vec<(i64, Msg)>,
    late: Vec<(i64, Msg)>,
    queue_returns: Vec<i64>,
    signals: Vec<(i64, Signal)>,
    timer_late: i64,
    read_cost: i64,
    fail_at: Option<i64>,
}

impl Setup {
    fn new(driven: Driven) -> Self {
        Self {
            driven,
            arrivals: Vec::new(),
            late: Vec::new(),
            queue_returns: Vec::new(),
            signals: Vec::new(),
            timer_late: 0,
            read_cost: 0,
            fail_at: None,
        }
    }

    fn stop_at(mut self, t: i64) -> Self {
        self.signals.push((t, Signal::Stop));
        self
    }

    fn run(mut self, mut phase: impl FnMut(i64, u32) -> Phase) -> Run {
        self.arrivals.sort_by_key(|&(t, _)| t);
        self.late.sort_by_key(|&(t, _)| t);
        self.signals.sort_by_key(|&(t, _)| t);
        let clock = Clock(Arc::new(AtomicI64::new(0)));
        let stop = Rc::new(AtomicBool::new(false));
        let (mut sources, reader) = set();
        let sim = Rc::new(RefCell::new(Sim {
            clock: clock.clone(),
            stop: Rc::clone(&stop),
            latch: Some(sources.gate().handle()),
            arrivals: self.arrivals.into(),
            late: self.late.into(),
            queue_returns: self.queue_returns.into(),
            queue: VecDeque::new(),
            signals: self.signals.into(),
            event: false,
            requests: 0,
            timer_late: self.timer_late,
            read_cost: self.read_cost,
            waits: Vec::new(),
            fail_at: self.fail_at,
        }));
        let mut waiter = SimWaiter(Rc::clone(&sim));
        let mut cadence = Cadence::new(self.driven, clock.now());
        assert_eq!(cadence.phase(), Phase::Tail);
        let mut report = WakeReport::new();
        let seen = RefCell::new(Vec::new());
        let events = RefCell::new(Vec::new());
        let reader = RefCell::new(reader);
        let last_watermark = Cell::new(i64::MIN);
        let driven = self.driven;
        let result = {
            let wake = |now: TimeUs, may_read: bool| {
                let (published, read) = if driven == Driven::Input {
                    let (published, n) =
                        cadence::batch(&clock, &mut sources, now, may_read, |sources, budget| {
                            let mut sim = sim.borrow_mut();
                            sim.deliver();
                            assert!(budget >= 1);
                            let Some((arrived, msg)) = sim.queue.pop_front() else {
                                return 0;
                            };
                            match msg {
                                Msg::Key(value) => {
                                    sources.packet(&Packet {
                                        device: KEYBOARD,
                                        control: A,
                                        value,
                                        background: false,
                                    });
                                    events.borrow_mut().push(Read {
                                        value,
                                        arrived,
                                        stamp: now.0,
                                    });
                                }
                                Msg::Arrival(d) => {
                                    sources.connect(DeviceId(d), DeviceKind::Keyboard)
                                }
                            }
                            let t = sim.clock.get() + sim.read_cost;
                            sim.clock.set(t);
                            1
                        });
                    (published, n)
                } else {
                    sources.begin_batch(now);
                    sources.end_batch(now);
                    (now, None)
                };
                let mut reader = reader.borrow_mut();
                while let Some(e) = reader.pop() {
                    assert!(
                        e.received.0 > last_watermark.get(),
                        "{e:?} at or below {}",
                        last_watermark.get()
                    );
                }
                last_watermark.set(reader.published().received_up_to.0);
                let at = clock.now().0;
                let requests = sim.borrow().requests;
                seen.borrow_mut().push(Seen {
                    at,
                    published: published.0,
                    tripped: sources.gate().is_tripped(),
                });
                Boundary {
                    published,
                    read,
                    phase: phase(at, requests),
                    due: None,
                }
            };
            cadence::run(&clock, &mut waiter, &stop, &mut cadence, &mut report, wake)
        };
        Run {
            sim,
            report,
            seen: seen.into_inner(),
            events: events.into_inner(),
            sources,
            result,
        }
    }
}

impl Run {
    fn waits(&self) -> Vec<(i64, Wait)> {
        self.sim.borrow().waits.clone()
    }

    fn stamps(&self) -> Vec<i64> {
        self.events.iter().map(|r| r.stamp).collect()
    }
}

#[derive(Clone, Copy, Debug)]
struct Read {
    value: i32,
    arrived: i64,
    stamp: i64,
}

fn keys(from: i64, every: i64, count: i32) -> Vec<(i64, Msg)> {
    (0..count)
        .map(|i| (from + i64::from(i) * every, Msg::Key(i + 1)))
        .collect()
}

#[test]
fn heartbeat_deadline_follows_last_publication() {
    for late in [0, 300, 1_700] {
        let mut setup = Setup::new(Driven::Input).stop_at(20_000);
        setup.timer_late = late;
        let run = setup.run(|_, _| Phase::Open);
        assert_eq!(run.result, Ok(()));
        let mut last = 0;
        let mut seen = run.seen.iter().peekable();
        for (at, wait) in run.waits() {
            while let Some(s) = seen.next_if(|s| s.at <= at) {
                last = s.published;
            }
            let deadline = wait.deadline.expect("Open keeps a heartbeat").0;
            assert!(
                deadline <= last + HEARTBEAT.0,
                "late {late}: {deadline} after {last}"
            );
        }
        let beats = run.report.causes.heartbeat;
        assert!(
            beats >= 20_000 / (1_000 + late as u64) - 1,
            "late {late}: {beats}"
        );
        assert_eq!(run.report.lateness.max(), late as u64);
        assert_eq!(run.report.causes.input, 0);
    }
}

#[test]
fn input_wakes_never_delay_the_heartbeat() {
    let mut setup = Setup::new(Driven::Input).stop_at(10_000);
    setup.arrivals = keys(100, 300, 17);
    let run = setup.run(|_, _| Phase::Open);
    assert!(run.report.causes.input >= 17, "{:?}", run.report.causes);
    for (at, wait) in run.waits().into_iter().filter(|(_, w)| w.input) {
        assert_eq!(wait.deadline.unwrap().0 % HEARTBEAT.0, 0, "{at}: {wait:?}");
    }
    let published: Vec<i64> = run.seen.iter().map(|s| s.published).collect();
    for pair in published.windows(2) {
        assert!(pair[1] - pair[0] <= HEARTBEAT.0, "{pair:?}");
    }
    assert!(run.report.publications.max() <= HEARTBEAT.0 as u64);
    assert!(published.last().unwrap() >= &9_000);
}

#[test]
fn fast_input_waits_for_the_bound_and_keeps_every_report() {
    const N: i32 = 2_000;
    let mut setup = Setup::new(Driven::Input).stop_at(25_000);
    setup.arrivals = keys(0, 10, N);
    let run = setup.run(|_, _| Phase::Open);
    assert_eq!(run.events.len(), N as usize);
    for (i, r) in run.events.iter().enumerate() {
        assert_eq!(r.value, i as i32 + 1);
        assert!(r.stamp >= r.arrived, "{r:?}");
        assert!(r.stamp - r.arrived <= INPUT_GAP.0, "{r:?}");
    }
    let input_wakes = run.report.causes.input + run.report.causes.drain;
    assert!(
        input_wakes <= (20_000 / INPUT_GAP.0 + 1) as u64,
        "{input_wakes}"
    );
    assert!(
        run.report.waits <= 2 * input_wakes + 2 * run.report.causes.heartbeat + 4,
        "{} waits",
        run.report.waits
    );
}

#[test]
fn drain_is_cut_and_restamped() {
    let mut setup = Setup::new(Driven::Input).stop_at(20_000);
    setup.arrivals = keys(0, 0, 3_000);
    setup.read_cost = 1;
    let run = setup.run(|_, _| Phase::Open);
    assert_eq!(run.report.cuts, 2);
    let batches: Vec<(i64, i64)> = run
        .seen
        .iter()
        .take(3)
        .map(|s| (s.at, s.published))
        .collect();
    assert_eq!(batches, [(1_024, 1_024), (2_048, 2_048), (3_000, 3_000)]);
    let stamps = run.stamps();
    assert_eq!(stamps.len(), 3_000);
    let cut = DRAIN_CUT as usize;
    assert!(stamps[..cut].iter().all(|&s| s == 0));
    assert!(stamps[cut..2 * cut].iter().all(|&s| s == 1_024));
    assert!(stamps[2 * cut..].iter().all(|&s| s == 2_048));
    assert_eq!(run.report.causes.input, 1);
    assert_eq!(run.report.causes.drain, 2);
    let after_cut: Vec<Wait> = run
        .waits()
        .into_iter()
        .filter(|&(at, _)| (1..3_000).contains(&at))
        .map(|(_, w)| w)
        .collect();
    assert!(after_cut.iter().all(|w| !w.input), "{after_cut:?}");
}

#[test]
fn stop_ends_a_sustained_drain_within_one_cut() {
    let mut setup = Setup::new(Driven::Input).stop_at(500);
    setup.arrivals = keys(0, 0, 5_000);
    setup.read_cost = 1;
    let run = setup.run(|_, _| Phase::Open);
    assert_eq!(run.result, Ok(()));
    assert_eq!(run.seen.len(), 1);
    assert_eq!(run.stamps().len(), DRAIN_CUT as usize);
}

#[test]
fn same_us_batch_keeps_the_watermark_rule() {
    let mut setup = Setup::new(Driven::Input).stop_at(5_000);
    setup.signals.push((500, Signal::Request));
    setup.late = keys(500, 0, 1);
    let run = setup.run(|_, _| Phase::Open);
    let wakes: Vec<(i64, i64)> = run
        .seen
        .iter()
        .take(2)
        .map(|s| (s.at, s.published))
        .collect();
    assert_eq!(wakes, [(500, 500), (500, 500)]);
    assert_eq!(run.stamps(), [500]);
}

#[test]
fn a_heartbeat_inside_the_gap_publishes_without_reading() {
    let mut setup = Setup::new(Driven::Input).stop_at(3_000);
    setup.arrivals = vec![(990, Msg::Key(1)), (995, Msg::Key(2))];
    let run = setup.run(|_, _| Phase::Open);
    assert_eq!(run.stamps(), [990, 990 + INPUT_GAP.0]);
    assert!(
        run.seen
            .iter()
            .any(|s| s.at == 1_000 && s.published == 1_000),
        "{:?}",
        run.seen
    );
    assert_eq!(run.report.causes.heartbeat, 2);
    assert_eq!(run.report.rearms, 1);
}

#[test]
fn a_batch_that_may_not_read_reports_no_count() {
    let clock = Clock(Arc::new(AtomicI64::new(7)));
    let (mut sources, _reader) = set();
    let mut calls = 0;
    let skipped = cadence::batch(&clock, &mut sources, TimeUs(7), false, |_, _| {
        calls += 1;
        1
    });
    assert_eq!((skipped, calls), ((TimeUs(7), None), 0));
    let empty = cadence::batch(&clock, &mut sources, TimeUs(7), true, |_, _| 0);
    assert_eq!(empty, (TimeUs(7), Some(0)));
}

#[test]
fn entering_idle_keeps_the_last_lateness_sample() {
    let mut setup = Setup::new(Driven::Input).stop_at(2_000);
    setup.timer_late = 300;
    setup.signals.push((1_050, Signal::Request));
    let run = setup.run(|_, requests| {
        if requests > 0 {
            Phase::Idle
        } else {
            Phase::Tail
        }
    });
    assert_eq!(run.report.causes.heartbeat, 0);
    assert_eq!(run.report.lateness.count(), 1);
    assert_eq!(run.report.lateness.max(), 50);
}

#[test]
fn an_event_cut_drain_waits_for_the_gap() {
    let mut setup = Setup::new(Driven::Input).stop_at(900);
    setup.arrivals = keys(10, 0, 2_500);
    setup.signals.push((10, Signal::Request));
    setup.signals.push((50, Signal::Request));
    let run = setup.run(|_, _| Phase::Open);
    let stamps = run.stamps();
    let cut = DRAIN_CUT as usize;
    assert_eq!(stamps.len(), 2_500);
    assert!(stamps[..cut].iter().all(|&s| s == 10));
    assert!(stamps[cut..2 * cut].iter().all(|&s| s == 10 + INPUT_GAP.0));
    assert!(stamps[2 * cut..].iter().all(|&s| s == 10 + 2 * INPUT_GAP.0));
    assert!(run.seen.iter().any(|s| s.at == 50), "{:?}", run.seen);
    assert_eq!(run.report.causes.event, 2);
}

#[test]
fn a_queue_return_during_a_timer_only_wait_is_not_a_failure() {
    assert_eq!(cadence::classify(1, 1, false), Ok(Woken::Queue));
    assert_eq!(cadence::classify(2, 2, false), Ok(Woken::Queue));
    assert_eq!(cadence::classify(2, 2, true), Ok(Woken::Input));
    assert_eq!(cadence::classify(1, 2, false), Ok(Woken::Timer));
    assert_eq!(cadence::classify(0, 2, false), Ok(Woken::Event));
    assert_eq!(cadence::classify(u32::MAX, 2, false), Err(WaitFailed));
    assert_eq!(cadence::classify(3, 2, true), Err(WaitFailed));
    let mut setup = Setup::new(Driven::Input).stop_at(900);
    setup.arrivals = vec![(100, Msg::Key(1)), (110, Msg::Key(2))];
    setup.queue_returns = vec![150, 160];
    let run = setup.run(|_, _| Phase::Open);
    assert_eq!(run.result, Ok(()));
    assert_eq!(run.stamps(), [100, 100 + INPUT_GAP.0]);
    assert!(run.report.rearms >= 3, "{}", run.report.rearms);
}

#[test]
fn lateness_is_sampled_whatever_reaches_the_deadline() {
    let mut setup = Setup::new(Driven::Input).stop_at(1_200);
    setup.timer_late = 300;
    setup.arrivals = keys(1_050, 0, 1);
    let run = setup.run(|_, _| Phase::Open);
    assert_eq!(run.report.causes.heartbeat, 0);
    assert_eq!(run.report.causes.input, 1);
    assert_eq!(run.report.lateness.count(), 1);
    assert_eq!(run.report.lateness.max(), 50);
}

#[test]
fn arrivals_during_and_right_after_a_drain() {
    let mut setup = Setup::new(Driven::Input).stop_at(900);
    setup.arrivals = keys(100, 1, 20);
    setup.arrivals.push((121, Msg::Key(21)));
    setup.read_cost = 1;
    let run = setup.run(|_, _| Phase::Open);
    assert_eq!(run.seen[0].at, 120);
    assert_eq!(run.seen[1].at, 100 + INPUT_GAP.0 + 1);
    assert_eq!(run.stamps().len(), 21);
    assert_eq!(run.report.causes.heartbeat, 0);
}

#[test]
fn device_change_wakes_like_input() {
    let mut setup = Setup::new(Driven::Input).stop_at(8_000);
    setup.arrivals.push((5_000, Msg::Arrival(7)));
    let run = setup.run(|_, _| Phase::Idle);
    assert!(run.seen.iter().any(|s| s.at == 5_000), "{:?}", run.seen);
    assert_eq!(run.report.causes.input, 1);
    assert!(run.sources.devices().any(|(d, _)| d == DeviceId(7)));
    let waits = run.waits();
    assert_eq!(waits.len(), 3);
    for (at, wait) in &waits[1..] {
        assert_eq!(
            *wait,
            Wait {
                deadline: None,
                input: true
            },
            "{at}"
        );
    }
}

#[test]
fn focus_change_wakes_an_idle_thread() {
    let mut setup = Setup::new(Driven::Input).stop_at(8_000);
    setup.signals.push((5_000, Signal::FocusLoss));
    let run = setup.run(|_, _| Phase::Idle);
    let at = run.seen.iter().find(|s| s.tripped).map(|s| s.at);
    assert_eq!(at, Some(5_000), "{:?}", run.seen);
    assert_eq!(run.report.causes.event, 1);
    assert_eq!(run.report.causes.heartbeat, 1);
}

#[test]
fn idle_starts_only_on_request() {
    let mut setup = Setup::new(Driven::Input).stop_at(80_000);
    setup.signals.push((50_000, Signal::Request));
    let run = setup.run(|_, requests| {
        if requests > 0 {
            Phase::Idle
        } else {
            Phase::Tail
        }
    });
    for (at, wait) in run.waits() {
        if at < 50_000 {
            assert!(wait.deadline.is_some(), "{at}");
        } else {
            assert_eq!(wait.deadline, None, "{at}");
        }
    }
    assert_eq!(run.report.causes.heartbeat, 49);
    assert_eq!(run.report.causes.event, 1);
}

#[test]
fn autoplay_stays_timer_driven_until_idle() {
    let mut setup = Setup::new(Driven::Timer).stop_at(40_000);
    setup.arrivals = keys(0, 50, 400);
    setup.signals.push((20_000, Signal::Request));
    setup.signals.push((30_000, Signal::FocusLoss));
    let run = setup.run(|at, requests| match (at, requests) {
        (_, 1..) => Phase::Idle,
        (..10_000, _) => Phase::Open,
        _ => Phase::Tail,
    });
    for (at, wait) in run.waits() {
        assert!(!wait.input, "{at}");
        assert_eq!(wait.deadline.is_some(), at < 20_000, "{at}");
    }
    assert_eq!(run.report.causes.input, 0);
    assert_eq!(run.report.causes.heartbeat, 19);
    assert_eq!(
        run.seen.iter().find(|s| s.tripped).map(|s| s.at),
        Some(30_000)
    );
    assert!(run.stamps().is_empty());
}

#[test]
fn a_failed_wait_ends_the_loop() {
    let mut setup = Setup::new(Driven::Input).stop_at(50_000);
    setup.fail_at = Some(3_500);
    let run = setup.run(|_, _| Phase::Open);
    assert_eq!(run.result, Err(WaitFailed));
    assert_eq!(run.seen.len(), 3);
}

#[test]
fn the_taps_deadline_wakes_an_idle_thread() {
    let mut c = Cadence::new(Driven::Input, TimeUs(0));
    let idle = |due| Boundary {
        published: TimeUs(10),
        read: Some(0),
        phase: Phase::Idle,
        due,
    };
    let _ = c.processed(TimeUs(10), idle(Some(TimeUs(50_010))));
    assert_eq!(
        c.wait(TimeUs(20)),
        Wait {
            deadline: Some(TimeUs(50_010)),
            input: true
        },
        "Idle keeps no heartbeat, but waits for the tap's deadline"
    );
    assert_eq!(c.woke(Woken::Timer, TimeUs(50_000)), None, "not yet");
    assert_eq!(
        c.woke(Woken::Timer, TimeUs(50_010)),
        Some(cadence::Cause::Due)
    );
    let _ = c.processed(TimeUs(50_010), idle(None));
    assert_eq!(
        c.wait(TimeUs(50_020)),
        Wait {
            deadline: None,
            input: true
        },
        "no deadline: it sleeps until input or the wake event"
    );
}
