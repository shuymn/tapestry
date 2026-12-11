use std::cell::{Cell, RefCell};

use super::*;
use crate::protocol::{Answer, Malformed};
use crate::revoke::{REARM_AFTER_PROBE, Seen, judge};
use crate::trace::{Check, Trace};
use crate::wrap::SeqUnwrap;

const STEP: u64 = 50;
const DRAW: u64 = 0x0123_4567_89ab_cdef;

const fn index(ep: Ep) -> usize {
    match ep {
        Ep::Keyboard => 0,
        Ep::Pad => 1,
    }
}

#[derive(Clone, Debug, Default)]
struct SimBuffer {
    control: Buffer,
    data: Vec<u8>,
}

struct Sim {
    t: Cell<u64>,
    buffers: RefCell<[SimBuffer; 2]>,
    abort: Cell<[bool; 2]>,
    done: Cell<[bool; 2]>,
    acknowledges: Cell<bool>,
    link_acknowledges: Cell<bool>,
    writes: Cell<u32>,
    actions: RefCell<Vec<Action>>,
    tick: Cell<u64>,
    kicked: Cell<[bool; 2]>,
}

impl Sim {
    fn new() -> Self {
        let start = SimBuffer {
            control: Buffer {
                available: false,
                pid: true,
                length: 0,
            },
            data: Vec::new(),
        };
        Self {
            t: Cell::new(0),
            buffers: RefCell::new([start.clone(), start]),
            abort: Cell::new([false; 2]),
            done: Cell::new([false; 2]),
            acknowledges: Cell::new(true),
            link_acknowledges: Cell::new(true),
            writes: Cell::new(0),
            actions: RefCell::new(Vec::new()),
            tick: Cell::new(0),
            kicked: Cell::new([false; 2]),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Action {
    SetBuffer(Ep),
    SetAbort(Ep, bool),
    ClearAbortDone(Ep),
    Kick(Ep),
    KickTrace,
    RetireLinkOutput,
}

impl Sim {
    fn act(&self, action: Action) {
        self.actions.borrow_mut().push(action);
    }
}

fn set(cell: &Cell<[bool; 2]>, ep: Ep, on: bool) {
    let mut v = cell.get();
    v[index(ep)] = on;
    cell.set(v);
}

impl Hardware for Sim {
    fn now(&self) -> u64 {
        let t = self.t.get();
        self.t.set(t + self.tick.get());
        t
    }

    fn buffer(&self, ep: Ep) -> Buffer {
        self.buffers.borrow()[index(ep)].control
    }

    fn set_buffer(&self, ep: Ep, buffer: Buffer) {
        self.act(Action::SetBuffer(ep));
        self.writes.set(self.writes.get() + 1);
        self.buffers.borrow_mut()[index(ep)].control = buffer;
    }

    fn set_abort(&self, ep: Ep, on: bool) {
        self.act(Action::SetAbort(ep, on));
        set(&self.abort, ep, on);
        if on && self.acknowledges.get() {
            set(&self.done, ep, true);
        }
    }

    fn abort_done(&self, ep: Ep) -> bool {
        self.done.get()[index(ep)]
    }

    fn clear_abort_done(&self, ep: Ep) {
        self.act(Action::ClearAbortDone(ep));
        set(&self.done, ep, false);
    }

    fn kick(&self, ep: Ep) {
        self.act(Action::Kick(ep));
        set(&self.kicked, ep, true);
    }

    fn kick_trace(&self) {
        self.act(Action::KickTrace);
    }

    fn retire_link_output(&self) -> bool {
        self.act(Action::RetireLinkOutput);
        self.link_acknowledges.get()
    }
}

#[derive(Clone, Debug)]
struct Accepted {
    ep: Ep,
    at: u64,
    data: Vec<u8>,
}

#[derive(Clone, Copy, Debug)]
enum Event {
    Dtr(bool),
    Baud(u32),
    Reset,
    Lost,
    Configure,
    Unconfigure,
    SetInterface(Ep),
    Suspend(bool),
}

#[derive(Clone, Copy, Debug)]
enum Wait {
    Ask,
    At(u64),
    Idle,
}

#[derive(Clone, Copy, Debug)]
struct Watchdog {
    fed: u64,
    reset: Option<u64>,
}

struct World {
    hw: Sim,
    state: Box<State>,
    link: Link,
    events: Vec<(u64, Event)>,
    enabled: [bool; 2],
    suspended: bool,
    timer: bool,
    writing: [bool; 2],
    waiting: [Wait; 2],
    watchdog: Option<Watchdog>,
    phase: u64,
    interval: u64,
    expect: [bool; 2],
    accepted: Vec<Accepted>,
    discarded: usize,
    lose_ack: [u32; 2],
    records: Vec<Record>,
}

impl World {
    fn new(rate: Rate, phase: u64) -> Self {
        Self::with_draw(rate, phase, Some(DRAW))
    }

    fn with_draw(rate: Rate, phase: u64, draw: Option<u64>) -> Self {
        let mode = Mode {
            rate,
            reporting: Reporting::OnChange,
        };
        Self::booted(mode, phase, draw)
    }

    fn booted(mode: Mode, phase: u64, draw: Option<u64>) -> Self {
        let mut state = Box::new(State::new());
        state.set_boot(mode, Cause::PowerOn, 0);
        state.set_draw(draw);
        let mut w = Self {
            hw: Sim::new(),
            state,
            link: Link::new(),
            events: Vec::new(),
            enabled: [false; 2],
            suspended: false,
            timer: true,
            writing: [false; 2],
            waiting: [Wait::Ask; 2],
            watchdog: None,
            phase,
            interval: u64::from(mode.rate.interval_us()),
            expect: [false; 2],
            accepted: Vec::new(),
            discarded: 0,
            lose_ack: [0; 2],
            records: Vec::new(),
        };
        w.event(Event::Configure);
        w.run_for(2 * w.interval + phase);
        assert!(w.state.identified());
        w
    }

    fn now(&self) -> u64 {
        self.hw.t.get()
    }

    fn poll(&mut self, ep: Ep) {
        let i = index(ep);
        if self.suspended || !self.enabled[i] || self.hw.abort.get()[i] {
            return;
        }
        let mut buffers = self.hw.buffers.borrow_mut();
        let b = &mut buffers[i];
        if !b.control.available {
            return;
        }
        if b.control.pid == self.expect[i] {
            self.expect[i] = !self.expect[i];
            self.accepted.push(Accepted {
                ep,
                at: self.hw.t.get(),
                data: b.data.clone(),
            });
        } else {
            self.discarded += 1;
        }
        if self.lose_ack[i] > 0 {
            self.lose_ack[i] -= 1;
        } else {
            b.control.available = false;
        }
    }

    fn event(&mut self, event: Event) {
        match event {
            Event::Dtr(on) => {
                let value = u16::from(on) | 2;
                self.state
                    .cdc_request(&self.hw, SET_CONTROL_LINE_STATE, value, &[]);
            }
            Event::Baud(rate) => {
                let mut coding = [0, 0, 0, 0, 0, 0, 8];
                coding[..4].copy_from_slice(&rate.to_le_bytes());
                self.state
                    .cdc_request(&self.hw, SET_LINE_CODING, 0, &coding);
            }
            Event::Reset => {
                self.enabled = [false; 2];
                self.state.bus_reset(&self.hw);
                for ep in [Ep::Keyboard, Ep::Pad] {
                    self.state.interface_set(&self.hw, ep);
                }
            }
            Event::Lost => self.state.read_failed(&self.hw),
            Event::Configure => {
                self.enabled = [true; 2];
                self.reinitialise(Ep::Keyboard);
                self.reinitialise(Ep::Pad);
                self.state.configured(&self.hw);
            }
            Event::Unconfigure => {
                self.enabled = [false; 2];
                self.reinitialise(Ep::Keyboard);
                self.reinitialise(Ep::Pad);
                self.state.unconfigured(&self.hw);
            }
            Event::SetInterface(ep) => {
                self.reinitialise(ep);
                self.state.interface_set(&self.hw, ep);
            }
            Event::Suspend(on) => {
                self.suspended = on;
                if on {
                    self.state.disarm(&self.hw, Reason::Suspended);
                }
            }
        }
    }

    // As embassy-rp's `endpoint_set_enabled`: AVAILABLE clear and PID DATA1.
    fn reinitialise(&mut self, ep: Ep) {
        let i = index(ep);
        self.hw.buffers.borrow_mut()[i].control = Buffer {
            available: false,
            pid: true,
            length: 0,
        };
        self.expect[i] = false;
    }

    fn write(&mut self, ep: Ep) {
        let i = index(ep);
        if self.writing[i] {
            if !self.state.poll_completion(&self.hw, ep) {
                return;
            }
            self.writing[i] = false;
            self.waiting[i] = Wait::Ask;
        }
        let kicked = self.hw.kicked.get()[i];
        let ask = match self.waiting[i] {
            Wait::Ask => true,
            Wait::At(at) => kicked || self.now() >= at,
            Wait::Idle => kicked,
        };
        if !ask {
            return;
        }
        if !matches!(self.waiting[i], Wait::Ask) {
            set(&self.hw.kicked, ep, false);
        }
        let kind = match self.state.next_report(&self.hw, ep) {
            Next::Now(kind) => kind,
            Next::At(at) => {
                self.waiting[i] = Wait::At(at);
                return;
            }
            Next::Idle => {
                self.waiting[i] = Wait::Idle;
                return;
            }
        };
        let data = self.commit(ep, kind);
        self.hand(ep, data);
    }

    fn commit(&mut self, ep: Ep, kind: Kind) -> Vec<u8> {
        let now = self.hw.now();
        self.state
            .commit(&self.hw, ep, kind, now)
            .as_bytes()
            .to_vec()
    }

    fn hand(&mut self, ep: Ep, data: Vec<u8>) {
        let i = index(ep);
        {
            let mut buffers = self.hw.buffers.borrow_mut();
            let b = &mut buffers[i];
            assert!(!b.control.available, "written over a pending report");
            b.control = Buffer {
                available: true,
                pid: !b.control.pid,
                length: u16::try_from(data.len()).unwrap(),
            };
            b.data = data;
        }
        self.state.handed(&self.hw, ep);
        self.writing[i] = true;
    }

    fn drain(&mut self) {
        while let Some((_, r)) = self.state.next_record() {
            self.records.push(r);
        }
    }

    fn step(&mut self) {
        let t = self.now();
        if t >= self.phase && (t - self.phase).is_multiple_of(self.interval) {
            self.poll(Ep::Keyboard);
            self.poll(Ep::Pad);
        }
        while let Some(i) = self.events.iter().position(|&(at, _)| at <= t) {
            let (_, event) = self.events.remove(i);
            self.event(event);
        }
        self.write(Ep::Keyboard);
        self.write(Ep::Pad);
        if self.timer && t.is_multiple_of(500) {
            self.state.timer(&self.hw);
        }
        if let Some(dog) = &mut self.watchdog
            && dog.reset.is_none()
        {
            if t.is_multiple_of(FEED_EVERY_US) && self.state.feed_due() {
                dog.fed = t;
            }
            if t - dog.fed >= WATCHDOG_US {
                dog.reset = Some(t);
            }
        }
        self.drain();
        self.hw.t.set(t + STEP);
    }

    fn run_for(&mut self, us: u64) {
        let end = self.now() + us;
        while self.now() < end {
            self.step();
        }
    }

    fn run_until(&mut self, t: u64) {
        while self.now() < t {
            self.step();
        }
    }

    fn receive(&mut self, packet: &[u8]) -> Vec<String> {
        let mut answers = Vec::new();
        let mut at = 0;
        while let Some(outcome) = self.link.next(&mut self.state, &self.hw, packet, &mut at) {
            match outcome {
                Outcome::Answer(a) => answers.push(a.to_string()),
                Outcome::Hello => {
                    answers.push(Answer::Hello(self.state.hello("sim")).to_string());
                }
                Outcome::Flush => {
                    let connection = self.link.connection();
                    let deadline = self.now() + 2 * self.interval + 10_000;
                    while !self.state.flush_poll(&self.hw)
                        && self.now() < deadline
                        && self.state.is_current(connection)
                    {
                        self.step();
                    }
                    self.state.flush_end(&self.hw, connection);
                    self.drain();
                }
                Outcome::Hold => break,
                other => answers.push(format!("{other:?}")),
            }
        }
        answers
    }

    fn send(&mut self, line: &str) -> String {
        let answers = self.receive(format!("{line}\n").as_bytes());
        assert_eq!(answers.len(), 1, "{line}: {answers:?}");
        answers.into_iter().next().unwrap()
    }

    fn token(&self) -> Token {
        self.state.token().expect("the boot drew a token")
    }

    fn device_in(&self, us: u64) -> u64 {
        self.state.out(self.now() + us)
    }

    fn lease_until(&mut self, ms: u32, deadline: u64) -> LeaseId {
        let a = self.send(&format!("lease {} {ms} {deadline}", self.token()));
        match Answer::parse_canonical(&a) {
            Some(Answer::Leased { id, .. }) => id,
            _ => panic!("lease: {a}"),
        }
    }

    fn lease(&mut self) -> LeaseId {
        let deadline = self.device_in(30_000_000);
        self.lease_until(30_000, deadline)
    }

    fn hello(&mut self) -> Hello<'static> {
        let line = self.send("hello");
        match Answer::parse_canonical(&line) {
            Some(Answer::Hello(h)) => Hello {
                version: h.version,
                build: "sim",
                mode: h.mode,
                lease: h.lease,
                armed: h.armed,
                reason: h.reason,
                boot: h.boot,
                count: h.count,
                identified: h.identified,
                faults: h.faults,
                quiet: h.quiet,
                session: h.session,
            },
            _ => panic!("hello: {line}"),
        }
    }

    fn trace(&mut self) -> Trace {
        assert_eq!(self.receive(b"flush\n"), Vec::<String>::new());
        let mut check = Check::default();
        for &r in &self.records {
            check.feed(r);
        }
        check.finish().expect("the trace")
    }

    fn seen(&self, ep: Ep) -> Vec<Seen> {
        let mut before = vec![0; report_len(ep)];
        let mut seen = Vec::new();
        for a in self.accepted.iter().filter(|a| a.ep == ep) {
            for (control, down) in crate::revoke::edges(ep, &before, &a.data) {
                seen.push(Seen {
                    at: a.at,
                    control,
                    down,
                });
            }
            before.clone_from(&a.data);
        }
        seen
    }

    fn seen_from(&self, ep: Ep, from: u64) -> Vec<(Control, bool)> {
        self.seen(ep)
            .into_iter()
            .filter(|s| s.at >= from)
            .map(|s| (s.control, s.down))
            .collect()
    }

    fn pad_from(&self, from: u64) -> Vec<(u64, PadReport)> {
        self.accepted
            .iter()
            .filter(|a| a.ep == Ep::Pad && a.at >= from)
            .map(|a| (a.at, PadReport::decode(&a.data).unwrap()))
            .collect()
    }

    fn check_pad_reports(&self, trace: &Trace) {
        let mut unwrap = SeqUnwrap::default();
        for a in self.accepted.iter().filter(|a| a.ep == Ep::Pad) {
            let report = PadReport::decode(&a.data).unwrap();
            let seq = u32::try_from(unwrap.next(report.seq).unwrap()).unwrap();
            if trace.reports.contains_key(&(Ep::Pad, seq)) {
                assert_eq!(trace.check_pad_report(seq, &report), Ok(()), "{report:?}");
            }
        }
    }
}

const F24: Control = Control::Key(0x73);
const B1: Control = Control::Button(1);
const B2: Control = Control::Button(2);
const B3: Control = Control::Button(3);

#[test]
fn new_input_waits_for_the_neutral_report_a_disarm_owes() {
    let mut w = World::new(Rate::Hz1000, 300);
    let id = w.lease();
    assert_eq!(w.send(&format!("key {id} 115 1")), "ok");
    w.run_for(3_000);
    assert_eq!(w.seen_from(Ep::Keyboard, 0), [(F24, true)]);
    let from = w.now();
    let token = w.token();
    let second = LeaseId { token, n: 2 };
    let packet = format!(
        "release\nlease {token} 1000 {}\nitem 0 k115+\narm {second} 0\n",
        w.device_in(1_000_000)
    );
    let answers = w.receive(packet.as_bytes());
    assert_eq!(answers[0], "ok");
    assert!(
        answers[1].starts_with(&format!("lease {second} ")),
        "{answers:?}"
    );
    assert_eq!(answers[2..], ["ok", "ok"]);
    w.run_for(5_000);
    assert_eq!(
        w.seen_from(Ep::Keyboard, from),
        [(F24, false), (F24, true)],
        "the neutral report first"
    );
}

#[test]
fn an_owed_neutral_report_revoked_in_turn_is_sent_again() {
    let mut w = World::new(Rate::Hz125, 3_000);
    let id = w.lease();
    assert_eq!(w.send(&format!("key {id} 115 1")), "ok");
    w.run_for(10_000);
    assert_eq!(w.seen_from(Ep::Keyboard, 0), [(F24, true)]);
    assert_eq!(w.send("release"), "ok");
    w.run_for(1_000);
    assert!(
        w.hw.buffer(Ep::Keyboard).available,
        "the neutral report waits"
    );
    assert_eq!(w.send("release"), "ok");
    w.run_for(20_000);
    assert_eq!(w.seen_from(Ep::Keyboard, 0), [(F24, true), (F24, false)]);
    assert_eq!(w.discarded, 0);
}

#[test]
fn a_release_reaches_the_host_after_a_lost_ack() {
    let mut w = World::new(Rate::Hz125, 3_000);
    let id = w.lease();
    assert_eq!(w.send(&format!("key {id} 115 1")), "ok");
    w.lose_ack[index(Ep::Keyboard)] = 1;
    w.run_for(10_000);
    assert_eq!(w.seen_from(Ep::Keyboard, 0), [(F24, true)]);
    assert!(w.hw.buffer(Ep::Keyboard).available, "the ACK was lost");
    assert_eq!(w.send("release"), "ok");
    w.run_for(30_000);
    assert_eq!(
        w.seen_from(Ep::Keyboard, 0),
        [(F24, true), (F24, false)],
        "the release"
    );
    assert_eq!(w.discarded, 1, "the first neutral report repeats the PID");
    let id = w.lease();
    assert_eq!(w.send(&format!("key {id} 4 1")), "ok");
    w.run_for(10_000);
    assert_eq!(
        w.seen_from(Ep::Keyboard, 0),
        [(F24, true), (F24, false), (Control::Key(4), true)]
    );
}

#[test]
fn a_lost_ack_releases_within_two_polls() {
    let mut w = World::new(Rate::Hz125, 3_000);
    let id = w.lease();
    assert_eq!(w.send(&format!("key {id} 115 1")), "ok");
    w.lose_ack[index(Ep::Keyboard)] = 1;
    w.run_for(10_000);
    assert!(w.hw.buffer(Ep::Keyboard).available, "the ACK was lost");
    let cutoff = w.now();
    assert_eq!(w.send("release"), "ok");
    w.run_for(4 * w.interval);
    let release = w
        .seen(Ep::Keyboard)
        .into_iter()
        .find(|s| s.control == F24 && !s.down)
        .expect("the release reached the host");
    let polls_after = |t: u64| (t - w.phase) / w.interval;
    let polls = polls_after(release.at) - polls_after(cutoff);
    assert!(
        (1..=2).contains(&polls),
        "the release at the {polls}th poll after the cutoff"
    );
    assert_eq!(w.discarded, 1, "the first neutral report was a repeat");
}

#[test]
fn a_reconfiguration_keeps_the_release_owed() {
    for reinit in [
        &[Event::Configure][..],
        &[Event::SetInterface(Ep::Keyboard)],
        &[Event::Unconfigure, Event::Configure],
    ] {
        let mut w = World::new(Rate::Hz125, 3_000);
        let ep = Ep::Keyboard;
        let id = w.lease();
        assert_eq!(w.send(&format!("key {id} 115 1")), "ok");
        w.lose_ack[index(ep)] = 1;
        w.run_for(10_000);
        assert_eq!(w.send("release"), "ok");
        w.run_for(8_000);
        assert_eq!(w.discarded, 1, "{reinit:?}");
        assert!(w.hw.buffer(ep).available, "{reinit:?}");
        for (k, &event) in (1..).zip(reinit) {
            w.events.push((w.now() + 1_000 * k, event));
        }
        if matches!(reinit[0], Event::Unconfigure) {
            w.run_for(2_500);
            assert!(w.events.is_empty());
            w.event(Event::Dtr(true));
        }
        let id = w.lease();
        assert_eq!(w.send(&format!("key {id} 115 1")), "ok");
        w.run_for(20_000);
        assert_eq!(
            w.seen_from(ep, 0),
            [(F24, true), (F24, false), (F24, true)],
            "{reinit:?}"
        );
    }
}

#[test]
fn a_press_dropped_by_set_interface_is_released_first() {
    let mut w = World::new(Rate::Hz125, 3_000);
    let ep = Ep::Keyboard;
    let id = w.lease();
    assert_eq!(w.send(&format!("key {id} 115 1")), "ok");
    w.lose_ack[index(ep)] = 1;
    w.run_for(10_000);
    assert!(w.hw.buffer(ep).available, "the ACK was lost");
    w.event(Event::SetInterface(ep));
    assert_eq!(w.send(&format!("key {id} 4 1")), "ok");
    w.run_for(30_000);
    assert_eq!(
        w.seen_from(ep, 0),
        [
            (F24, true),
            (F24, false),
            (Control::Key(4), true),
            (F24, true)
        ]
    );
}

#[test]
fn a_bus_reset_keeps_the_release_owed() {
    let mut w = World::new(Rate::Hz125, 3_000);
    let ep = Ep::Keyboard;
    let id = w.lease();
    assert_eq!(w.send(&format!("key {id} 115 1")), "ok");
    let press = w.state.ep_ref(ep).assoc.next_seq();
    w.events.push((27_000, Event::Reset));
    w.run_until(30_000);
    assert!(
        w.hw.buffer(ep).available,
        "the release handed while disabled"
    );
    let done = w.state.ep_ref(ep).last_done;
    assert!(
        matches!(done, Some(Done { seq, complete, .. }) if seq == press && complete >= 27_000),
        "the press taken before the reset keeps its completion: {done:?}"
    );
    w.event(Event::Configure);
    w.event(Event::Dtr(true));
    let id = w.lease();
    assert_eq!(w.send(&format!("key {id} 115 1")), "ok");
    w.run_for(20_000);
    assert_eq!(w.seen_from(ep, 0), [(F24, true), (F24, false), (F24, true)]);
}

#[test]
fn an_ack_just_before_a_reconfiguration_counts_as_dropped() {
    let mut w = World::new(Rate::Hz125, 3_000);
    let ep = Ep::Keyboard;
    assert_eq!(w.send("trace on"), "ok");
    let id = w.lease();
    assert_eq!(w.send(&format!("key {id} 115 1")), "ok");
    w.run_until(27_000);
    let seq = w.state.ep_ref(ep).assoc.pending().unwrap();
    w.events.push((27_000, Event::Configure));
    w.step();
    assert_eq!(w.seen_from(ep, 0), [(F24, true)]);
    let bodies: Vec<Body> = w.records.iter().map(|r| r.body).collect();
    assert!(
        bodies.contains(&Body::Dropped {
            ep,
            seq,
            at: 27_000
        }),
        "{bodies:?}"
    );
    w.run_for(20_000);
    assert_eq!(w.send("release"), "ok");
    w.run_for(20_000);
    assert_eq!(
        w.seen_from(ep, 0),
        [(F24, true), (F24, false), (F24, true), (F24, false)]
    );
    let trace = w.trace();
    assert_eq!(
        trace
            .reports
            .get(&(ep, seq))
            .map(|r| (r.dropped, r.completion)),
        Some((true, None))
    );
}

#[test]
fn a_pad_report_after_a_revocation_agrees_with_the_trace() {
    let mut w = World::new(Rate::Hz125, 3_000);
    assert_eq!(w.send("trace on"), "ok");
    let id = w.lease();
    assert_eq!(w.send(&format!("button {id} 1 1")), "ok");
    w.run_for(10_000);
    assert_eq!(w.send(&format!("button {id} 2 1")), "ok");
    w.run_for(1_000);
    assert!(w.hw.buffer(Ep::Pad).available);
    assert_eq!(w.send("release"), "ok");
    w.run_for(20_000);
    let trace = w.trace();
    assert!(
        trace
            .reports
            .values()
            .any(|e| e.revoked.is_some_and(|(available, _)| available)),
        "a report was revoked"
    );
    assert_eq!(w.seen_from(Ep::Pad, 0), [(B1, true), (B1, false)]);
    w.check_pad_reports(&trace);
}

#[test]
fn a_malformed_line_releases_held_input() {
    let long = format!("{}\n", "a".repeat(MAX_LINE + 5));
    for (bytes, error) in [
        (&b"kye 115 0\n"[..], "err syntax"),
        (&b"key 115 \xff\n"[..], "err syntax"),
        (long.as_bytes(), "err overlong"),
    ] {
        let mut w = World::new(Rate::Hz1000, 300);
        let id = w.lease();
        assert_eq!(w.send(&format!("key {id} 115 1")), "ok");
        w.run_for(3_000);
        assert_eq!(w.receive(bytes), [error], "{bytes:?}");
        w.run_for(3_000);
        assert_eq!(
            w.seen_from(Ep::Keyboard, 0),
            [(F24, true), (F24, false)],
            "{bytes:?}"
        );
        let hello = w.hello();
        assert_eq!(
            (hello.lease, hello.armed, hello.reason),
            (None, false, Reason::Protocol),
            "{bytes:?}"
        );
    }
}

#[test]
fn a_non_canonical_line_is_refused_and_the_next_answer_pairs() {
    for case in Malformed::ALL {
        let mut w = World::new(Rate::Hz1000, 300);
        let id = w.lease();
        assert_eq!(w.send(&format!("key {id} 115 1")), "ok");
        w.run_for(3_000);
        let mut packet = case.bytes().to_vec();
        packet.extend_from_slice(b"ping 7\n");
        let answers = w.receive(&packet);
        assert_eq!(answers.len(), 2, "{case:?}: {answers:?}");
        assert_eq!(
            answers[0],
            format!("err {}", case.answer().name()),
            "{case:?}"
        );
        assert!(
            matches!(
                Answer::parse_canonical(&answers[1]),
                Some(Answer::Pong { n: 7, .. })
            ),
            "{case:?}: {answers:?}"
        );
        w.run_for(3_000);
        assert_eq!(
            w.seen_from(Ep::Keyboard, 0),
            [(F24, true), (F24, false)],
            "{case:?}"
        );
        let hello = w.hello();
        assert_eq!((hello.lease, hello.reason), (None, Reason::Protocol));
    }
}

#[test]
fn a_partial_line_does_not_survive_its_connection() {
    for end in [Event::Dtr(false), Event::Reset, Event::Lost] {
        let mut w = World::new(Rate::Hz1000, 300);
        assert_eq!(w.receive(b"detach "), Vec::<String>::new());
        w.event(end);
        w.event(Event::Dtr(true));
        assert_eq!(w.receive(b"500\n"), ["err syntax"], "{end:?}");
    }
    let mut w = World::new(Rate::Hz1000, 300);
    let line = format!("lease {} 1000 {}\n", w.token(), w.device_in(1_000_000));
    let (a, rest) = line.as_bytes().split_at(3);
    let (b, c) = rest.split_at(10);
    assert_eq!(w.receive(a), Vec::<String>::new());
    assert_eq!(w.receive(b), Vec::<String>::new());
    let answers = w.receive(c);
    assert!(
        answers[0].starts_with(&format!("lease {}:1 ", w.token())),
        "{answers:?}"
    );
}

#[test]
fn a_connection_that_ends_during_a_command_drops_the_rest_of_its_packet() {
    let mut w = World::new(Rate::Hz125, 3_000);
    let id = w.lease();
    assert_eq!(w.send(&format!("key {id} 115 1")), "ok");
    w.run_for(1_000);
    assert!(w.hw.buffer(Ep::Keyboard).available, "flush waits");
    let t = w.now();
    w.events.push((t + 1_000, Event::Dtr(false)));
    w.events.push((t + 2_000, Event::Dtr(true)));
    assert_eq!(w.receive(b"flush\ndetach "), Vec::<String>::new());
    w.run_until(t + 2_050);
    assert!(w.events.is_empty());
    assert!(
        !w.records.iter().any(|r| r.body == Body::Flushed),
        "the abandoned flush sent F: {:?}",
        w.records
    );
    assert_eq!(w.receive(b"500\n"), ["err syntax"]);
}

#[test]
fn a_failed_read_ends_the_lease() {
    let mut w = World::new(Rate::Hz1000, 300);
    let id = w.lease();
    assert_eq!(w.send(&format!("key {id} 115 1")), "ok");
    w.run_for(3_000);
    w.event(Event::Lost);
    w.run_for(3_000);
    assert_eq!(w.seen_from(Ep::Keyboard, 0), [(F24, true), (F24, false)]);
    let hello = w.hello();
    assert_eq!((hello.lease, hello.reason), (None, Reason::Closed));
    assert_eq!(hello.session.map(|t| t.count), Some(1));
}

#[test]
fn an_unconfiguration_ends_the_lease() {
    let mut w = World::new(Rate::Hz1000, 300);
    let id = w.lease();
    assert_eq!(w.send(&format!("key {id} 115 1")), "ok");
    w.run_for(3_000);
    w.event(Event::Unconfigure);
    let hello = w.hello();
    assert_eq!((hello.lease, hello.reason), (None, Reason::Unconfigured));
    assert_eq!(
        w.send(&format!("key {id} 4 1")),
        "err no-lease",
        "the ended lease holds nothing"
    );
    w.event(Event::Configure);
    w.run_for(3_000);
    assert_eq!(w.seen_from(Ep::Keyboard, 0), [(F24, true), (F24, false)]);
}

#[test]
fn a_connection_end_turns_the_trace_off_and_drops_its_records() {
    for end in [
        Event::Dtr(false),
        Event::Lost,
        Event::Reset,
        Event::Unconfigure,
    ] {
        let mut w = World::new(Rate::Hz125, 3_000);
        assert_eq!(w.send("trace on"), "ok");
        let id = w.lease();
        assert_eq!(w.send(&format!("key {id} 115 1")), "ok");
        w.write(Ep::Keyboard);
        assert!(!w.state.ring.is_empty(), "{end:?}");
        let before = w.records.len();
        w.event(end);
        assert_eq!(w.state.next_record(), None, "{end:?}");
        if matches!(end, Event::Reset | Event::Unconfigure) {
            w.event(Event::Configure);
        }
        w.event(Event::Dtr(true));
        let id = w.lease();
        assert_eq!(w.send(&format!("key {id} 4 1")), "ok");
        w.run_for(40_000);
        assert!(
            w.seen_from(Ep::Keyboard, 0)
                .contains(&(Control::Key(4), true)),
            "{end:?}"
        );
        assert_eq!(w.records.len(), before, "{end:?}: {:?}", w.records);
    }
}

#[test]
fn output_of_an_ended_connection_is_not_current() {
    let mut w = World::new(Rate::Hz125, 3_000);
    assert_eq!(w.send("trace on"), "ok");
    assert_eq!(w.receive(b"ping 1\n").len(), 1);
    let answer = w.link.connection();
    let id = w.lease();
    assert_eq!(w.send(&format!("key {id} 115 1")), "ok");
    w.write(Ep::Keyboard);
    let (record, _) = w.state.next_record().expect("the press's T");
    assert!(w.state.is_current(answer) && w.state.is_current(record));
    w.event(Event::Dtr(false));
    w.event(Event::Dtr(true));
    assert!(!w.state.is_current(answer), "an answer");
    assert!(!w.state.is_current(record), "a record");
    assert!(
        !w.state.flush_end(&w.hw, answer),
        "a flush of the ended connection"
    );
    assert_eq!(w.state.next_record(), None, "the flush wrote nothing");
    assert_eq!(w.receive(b"ping 2\n").len(), 1);
    let next = w.link.connection();
    assert_ne!(next, answer);
    assert!(w.state.is_current(next));
    assert!(w.state.flush_end(&w.hw, next));
    assert!(matches!(w.state.next_record(), Some((c, r)) if c == next && r.body == Body::Flushed));
}

#[test]
fn a_grant_of_an_ended_connection_is_refused() {
    let mut w = World::new(Rate::Hz1000, 300);
    let old = w.token();
    assert_eq!(w.hello().session, Some(old));
    w.event(Event::Dtr(false));
    w.event(Event::Dtr(true));
    let token = w.token();
    assert_eq!((token.boot, token.count), (old.boot, old.count + 1));
    let deadline = w.device_in(1_000_000);
    assert_eq!(
        w.send(&format!("lease {old} 1000 {deadline}")),
        "err session"
    );
    assert_eq!(w.hello().lease, None);
    let id = w.lease();
    assert_eq!(id, LeaseId { token, n: 1 });
    assert_eq!(
        w.send(&format!(
            "renew {} {deadline}",
            LeaseId { token: old, n: 1 }
        )),
        "err session"
    );
}

#[test]
fn an_old_grant_and_its_hold_after_a_reboot_are_refused() {
    let mut before = World::new(Rate::Hz1000, 300);
    let old_token = before.token();
    let old_id = before.lease();
    let mut w = World::with_draw(Rate::Hz1000, 300, Some(!DRAW));
    assert_ne!(w.token(), old_token);
    let deadline = w.device_in(1_000_000);
    assert_eq!(
        w.send(&format!("lease {old_token} 1000 {deadline}")),
        "err session"
    );
    assert_eq!(w.send(&format!("button {old_id} 1 1")), "err no-lease");
    let id = w.lease();
    assert_eq!(id.n, old_id.n, "the same number under another token");
    assert_eq!(w.send(&format!("button {old_id} 1 1")), "err wrong-id");
    w.run_for(3_000);
    assert_eq!(w.seen_from(Ep::Pad, 0), []);
}

#[test]
fn a_boot_without_a_draw_refuses_every_grant() {
    let mut w = World::with_draw(Rate::Hz1000, 300, None);
    assert_eq!(w.state.token(), None);
    assert_eq!(w.hello().session, None);
    let deadline = w.device_in(1_000_000);
    let any = Token { boot: 0, count: 0 };
    assert_eq!(
        w.send(&format!("lease {any} 1000 {deadline}")),
        "err session"
    );
    assert_eq!(w.hello().lease, None);
}

#[test]
fn a_held_change_naming_another_lease_is_refused() {
    let mut w = World::new(Rate::Hz1000, 300);
    let id = w.lease();
    let other_n = LeaseId { n: id.n + 1, ..id };
    let other_token = LeaseId {
        token: Token {
            count: id.token.count + 1,
            ..id.token
        },
        ..id
    };
    for other in [other_n, other_token] {
        assert_eq!(w.send(&format!("button {other} 1 1")), "err wrong-id");
        assert_eq!(w.send(&format!("key {other} 4 1")), "err wrong-id");
        assert_eq!(w.send(&format!("axis {other} 200")), "err wrong-id");
        assert_eq!(w.send(&format!("arm {other} 0")), "err wrong-id");
    }
    w.run_for(3_000);
    assert_eq!(w.seen_from(Ep::Pad, 0), []);
    assert_eq!(w.seen_from(Ep::Keyboard, 0), []);
    assert_eq!(w.send(&format!("button {id} 1 1")), "ok");
    w.run_for(3_000);
    assert_eq!(w.seen_from(Ep::Pad, 0), [(B1, true)]);
}

#[test]
fn authority_ends_at_the_deadline_with_the_timer_stalled() {
    let mut w = World::new(Rate::Hz125, 3_000);
    w.timer = false;
    assert_eq!(w.now(), 19_000);
    let id = w.lease_until(11, w.state.out(30_000));
    assert_eq!(w.send(&format!("button {id} 1 1")), "ok");
    w.run_until(31_000);
    assert_eq!(w.send(&format!("button {id} 2 1")), "err no-lease");
    w.run_until(60_000);
    assert_eq!(
        w.seen(Ep::Pad)
            .iter()
            .map(|s| (s.at, s.control, s.down))
            .collect::<Vec<_>>(),
        [(27_000, B1, true), (35_000, B1, false)],
        "the release at the first poll after the deadline"
    );
    assert!(w.pad_from(30_000).iter().all(|(_, r)| r.buttons == 0));
    assert_eq!(w.hello().reason, Reason::Expired);
}

#[test]
fn a_renewal_after_the_deadline_finds_the_lease_ended_before_the_timer_runs() {
    let mut w = World::new(Rate::Hz125, 3_000);
    w.timer = false;
    let id = w.lease_until(11, w.state.out(30_000));
    w.hw.t.set(30_000);
    assert_eq!(
        w.send(&format!("renew {id} {}", w.state.out(40_000))),
        "err no-lease"
    );
    let hello = w.hello();
    assert_eq!((hello.lease, hello.reason), (None, Reason::Expired));
}

#[test]
fn a_renewal_is_judged_at_one_instant() {
    let mut w = World::new(Rate::Hz125, 3_000);
    w.timer = false;
    let id = w.lease_until(11, w.state.out(30_000));
    let before = 2 * u64::from(cfg!(feature = "debug-faults"));
    w.hw.t.set(29_999 - before);
    w.hw.tick.set(2);
    let answer = w.send(&format!("renew {id} {}", w.state.out(30_001 + 11_000)));
    w.hw.tick.set(0);
    assert_eq!(answer, "err bad-length", "judged at two instants");
    assert_eq!(w.hello().lease, Some(id.n), "the lease as it was");
}

#[test]
fn a_report_built_after_the_deadline_is_neutral() {
    let mut w = World::new(Rate::Hz125, 3_000);
    w.timer = false;
    let id = w.lease_until(11, w.state.out(30_000));
    w.run_until(29_000);
    assert_eq!(w.send(&format!("button {id} 1 1")), "ok");
    assert_eq!(
        w.state.next_report(&w.hw, Ep::Pad),
        Next::Now(Kind::Current)
    );
    w.hw.t.set(30_000);
    let data = w.commit(Ep::Pad, Kind::Current);
    let report = PadReport::decode(&data).unwrap();
    assert_eq!(
        report.buttons, 0,
        "a pressed report built after the deadline"
    );
    w.hand(Ep::Pad, data);
    w.run_until(60_000);
    assert_eq!(w.seen_from(Ep::Pad, 0), []);
    assert_eq!(w.hello().reason, Reason::Expired);
}

#[test]
fn a_report_committed_within_the_margin_of_the_deadline_is_the_release() {
    let margin = 30_000 - COMMIT_MARGIN_US;
    for (at, pressed) in [(margin, false), (margin - 1, true)] {
        assert!(
            pressed || at < 30_000,
            "no guard band: the first commit that ends the lease is at the deadline"
        );
        let mut w = World::new(Rate::Hz125, 3_000);
        w.timer = false;
        let id = w.lease_until(11, w.state.out(30_000));
        assert_eq!(w.send(&format!("button {id} 1 1")), "ok");
        w.run_until(29_000);
        assert_eq!(w.send(&format!("button {id} 2 1")), "ok");
        assert_eq!(
            w.state.next_report(&w.hw, Ep::Pad),
            Next::Now(Kind::Current),
            "staged before the deadline"
        );
        w.hw.t.set(at);
        let data = w.commit(Ep::Pad, Kind::Current);
        let buttons = PadReport::decode(&data).unwrap().buttons;
        assert_eq!(buttons != 0, pressed, "committed at {at} µs: {buttons:#x}");
        let held = w.state.lease.held();
        w.hand(Ep::Pad, data);
        w.hw.t.set(30_000);
        w.run_until(60_000);
        let seen: Vec<_> = w
            .seen(Ep::Pad)
            .iter()
            .map(|s| (s.at, s.control, s.down))
            .collect();
        if pressed {
            assert_eq!(held, Some(id.n));
            assert_eq!(
                seen,
                [
                    (27_000, B1, true),
                    (35_000, B2, true),
                    (43_000, B1, false),
                    (43_000, B2, false)
                ]
            );
        } else {
            assert_eq!(held, None, "the lease ended at the commit");
            assert_eq!(w.hello().reason, Reason::Expired);
            assert_eq!(
                seen,
                [(27_000, B1, true), (35_000, B1, false)],
                "the owed release at the next poll"
            );
        }
    }
}

#[test]
fn a_press_taken_after_the_deadline_is_released_at_the_next_poll() {
    let mut w = World::new(Rate::Hz125, 3_000);
    w.timer = false;
    let id = w.lease_until(11, w.state.out(30_000));
    w.run_until(28_000);
    assert_eq!(w.send(&format!("button {id} 1 1")), "ok");
    w.run_until(60_000);
    assert_eq!(
        w.seen(Ep::Pad)
            .iter()
            .map(|s| (s.at, s.control, s.down))
            .collect::<Vec<_>>(),
        [(35_000, B1, true), (43_000, B1, false)],
        "the release at the poll after the press was taken"
    );
    assert_eq!(w.hello().reason, Reason::Expired);
}

#[test]
fn a_report_staged_before_a_reconfiguration_is_committed_as_the_release() {
    let mut w = World::new(Rate::Hz125, 3_000);
    let id = w.lease();
    assert_eq!(w.send(&format!("button {id} 1 1")), "ok");
    w.run_for(10_000);
    assert_eq!(w.seen_from(Ep::Pad, 0), [(B1, true)]);
    assert_eq!(w.send(&format!("button {id} 2 1")), "ok");
    assert_eq!(
        w.state.next_report(&w.hw, Ep::Pad),
        Next::Now(Kind::Current)
    );
    w.event(Event::SetInterface(Ep::Pad));
    let data = w.commit(Ep::Pad, Kind::Current);
    w.hand(Ep::Pad, data);
    w.run_for(30_000);
    assert_eq!(
        w.seen_from(Ep::Pad, 0),
        [(B1, true), (B1, false), (B1, true), (B2, true)],
        "the release before the staged change"
    );
}

#[test]
fn a_stalled_timer_ends_in_a_release_or_a_reset() {
    let mut w = World::new(Rate::Hz1000, 300);
    w.watchdog = Some(Watchdog {
        fed: w.now(),
        reset: None,
    });
    let id = w.lease_until(1_000, w.device_in(500_000));
    assert_eq!(w.send(&format!("key {id} 115 1")), "ok");
    w.run_for(3_000);
    assert_eq!(w.seen_from(Ep::Keyboard, 0), [(F24, true)]);
    let stall = w.now();
    w.timer = false;
    let bound = stall + WATCHDOG_US + FEED_EVERY_US;
    w.run_until(bound + STEP);
    let reset = w.watchdog.and_then(|dog| dog.reset);
    let release = w
        .seen(Ep::Keyboard)
        .into_iter()
        .find(|s| s.control == F24 && !s.down)
        .map(|s| s.at);
    assert!(
        reset.is_some_and(|t| t <= bound) || release.is_some_and(|t| t <= bound),
        "the press held past {bound} µs: reset {reset:?}, release {release:?}"
    );
}

#[test]
fn the_next_connection_waits_until_the_ended_ones_output_is_retired() {
    for acknowledged in [true, false] {
        let mut w = World::new(Rate::Hz1000, 300);
        w.hw.link_acknowledges.set(acknowledged);
        assert_eq!(w.receive(b"ping 1\n").len(), 1);
        w.hw.actions.borrow_mut().clear();
        w.event(Event::Dtr(false));
        assert!(
            w.hw.actions.borrow().contains(&Action::RetireLinkOutput),
            "the end retired nothing"
        );
        w.event(Event::Dtr(true));
        let packet = format!("lease {} 1000 {}\n", w.token(), w.device_in(1_000_000));
        let mut at = 0;
        let next = w.link.next(&mut w.state, &w.hw, packet.as_bytes(), &mut at);
        if acknowledged {
            assert!(
                matches!(next, Some(Outcome::Answer(Answer::Leased { .. }))),
                "{next:?}"
            );
        } else {
            assert_eq!(
                next,
                Some(Outcome::Hold),
                "B's command before the retirement"
            );
            assert_eq!((at, w.state.lease.held()), (0, None), "held, not acted on");
            assert!(w.state.recovering());
            let again = w.link.next(&mut w.state, &w.hw, packet.as_bytes(), &mut at);
            assert_eq!(again, Some(Outcome::Hold), "held until the reboot");
        }
    }
}

#[test]
fn a_packet_of_an_ended_connection_is_cancelled_when_the_buffer_frees_too() {
    let mut w = World::new(Rate::Hz1000, 300);
    let old = w.state.connection();
    assert_eq!(w.state.link_write(old, false), LinkWrite::Wait);
    assert_eq!(w.state.link_write(old, true), LinkWrite::Write);
    w.event(Event::Dtr(false));
    assert_eq!(
        w.state.link_write(old, true),
        LinkWrite::Cancel,
        "an ended connection's packet written"
    );
    assert_eq!(w.state.link_write(old, false), LinkWrite::Cancel);
    w.event(Event::Dtr(true));
    let next = w.state.connection();
    assert_eq!(w.state.link_write(next, true), LinkWrite::Write);
}

#[test]
fn the_last_connection_count_leaves_the_boot_without_a_token() {
    let mut w = World::new(Rate::Hz1000, 300);
    w.state.set_count(u32::MAX);
    let last = w.token();
    let ended = w.state.connection();
    w.event(Event::Dtr(false));
    w.event(Event::Dtr(true));
    assert_eq!(w.state.token(), None, "a count reused");
    assert!(!w.state.is_current(ended));
    assert_eq!(w.hello().session, None);
    let deadline = w.device_in(1_000_000);
    for token in [last, Token { count: 0, ..last }] {
        assert_eq!(
            w.send(&format!("lease {token} 1000 {deadline}")),
            "err session"
        );
    }
}

#[test]
fn a_grant_past_the_last_number_reboots_the_device() {
    let mut w = World::new(Rate::Hz1000, 300);
    w.state.lease.set_last_grant(u32::MAX - 1);
    let id = w.lease();
    assert_eq!(id.n, u32::MAX);
    assert_eq!(w.send("release"), "ok");
    let connection = w.state.connection();
    let deadline = w.device_in(1_000_000);
    w.hw.actions.borrow_mut().clear();
    assert_eq!(
        w.send(&format!("lease {} 1000 {deadline}", id.token)),
        format!("{:?}", Outcome::Reboot),
        "answered instead of rebooting"
    );
    let actions = w.hw.actions.borrow().clone();
    assert!(
        !actions.contains(&Action::RetireLinkOutput),
        "the connection ended in place: {actions:?}"
    );
    assert_eq!(
        w.state.connection(),
        connection,
        "a next connection in place"
    );
    assert!(w.state.is_current(connection));
    assert_eq!(w.token(), id.token);
    assert_eq!(w.hello().lease, None, "a grant number reused");
}

#[test]
fn a_held_change_after_the_deadline_is_refused_before_the_timer_runs() {
    let mut w = World::new(Rate::Hz125, 3_000);
    w.timer = false;
    let id = w.lease_until(11, w.state.out(30_000));
    w.hw.t.set(30_000);
    assert_eq!(w.send(&format!("button {id} 1 1")), "err no-lease");
    assert_eq!(w.hello().reason, Reason::Expired);
    w.run_for(20_000);
    assert_eq!(w.seen_from(Ep::Pad, 0), []);
}

#[test]
fn no_pressed_report_is_handed_after_the_deadline_before_the_timer_runs() {
    let mut w = World::new(Rate::Hz125, 3_000);
    w.timer = false;
    let id = w.lease_until(26, w.state.out(45_000));
    assert_eq!(w.send(&format!("button {id} 1 1")), "ok");
    w.run_until(44_000);
    assert_eq!(w.send(&format!("button {id} 2 1")), "ok");
    assert_eq!(w.send(&format!("button {id} 3 1")), "ok");
    w.run_until(70_000);
    assert!(
        !w.seen(Ep::Pad).iter().any(|s| s.control == B3 && s.down),
        "button 3 was pressed after the deadline: {:?}",
        w.seen(Ep::Pad)
    );
    let after = w.pad_from(45_000);
    assert!(
        after.last().is_some_and(|(_, r)| r.buttons == 0),
        "the owed neutral report last: {after:?}"
    );
    assert_eq!(
        w.seen_from(Ep::Pad, 45_000),
        [(B2, true), (B1, false), (B2, false)],
        "only the report handed before the deadline, then the release"
    );
}

#[test]
fn a_grant_delayed_past_its_deadline_hands_no_pressed_report() {
    let mut w = World::new(Rate::Hz1000, 300);
    let token = w.token();
    let checked = w.now();
    let deadline = w.state.out(checked + 250_000);
    w.run_until(checked + 251_000);
    let answer = w.send(&format!("lease {token} 250 {deadline}"));
    assert_eq!(answer, "err stale");
    if let Some(Answer::Leased { id, .. }) = Answer::parse_canonical(&answer) {
        assert_eq!(w.send(&format!("button {id} 1 1")), "ok");
    }
    w.run_for(20_000);
    assert_eq!(w.seen_from(Ep::Pad, 0), [], "a pressed report was handed");
}

#[test]
fn a_suspend_releases_at_resume_first() {
    let mut w = World::new(Rate::Hz125, 3_000);
    let id = w.lease();
    assert_eq!(w.send(&format!("key {id} 115 1")), "ok");
    w.run_for(10_000);
    assert_eq!(w.seen_from(Ep::Keyboard, 0), [(F24, true)]);
    w.event(Event::Suspend(true));
    assert_eq!(w.hello().reason, Reason::Suspended);
    let id = w.lease();
    assert_eq!(w.send(&format!("key {id} 4 1")), "ok");
    let suspended = w.now();
    w.run_for(30_000);
    assert_eq!(w.seen_from(Ep::Keyboard, suspended), [], "nothing polled");
    let resumed = w.now();
    w.event(Event::Suspend(false));
    w.run_for(30_000);
    let first = w
        .accepted
        .iter()
        .find(|a| a.ep == Ep::Keyboard && a.at >= resumed)
        .expect("a report after resume");
    assert!(
        first.data.iter().all(|&b| b == 0),
        "the first report at resume is neutral: {:?}",
        first.data
    );
    assert_eq!(
        w.seen_from(Ep::Keyboard, resumed),
        [(F24, false), (Control::Key(4), true)]
    );
}

#[test]
fn an_unconfiguration_releases_at_the_next_configuration() {
    let mut w = World::new(Rate::Hz125, 3_000);
    let id = w.lease();
    assert_eq!(w.send(&format!("button {id} 1 1")), "ok");
    w.run_for(10_000);
    assert_eq!(w.seen_from(Ep::Pad, 0), [(B1, true)]);
    w.event(Event::Unconfigure);
    let unconfigured = w.now();
    w.run_for(30_000);
    assert!(w.pad_from(unconfigured).is_empty(), "nothing polled");
    w.event(Event::Dtr(true));
    let id = w.lease();
    assert_eq!(w.send(&format!("button {id} 1 1")), "ok");
    let configured = w.now();
    w.event(Event::Configure);
    w.run_for(30_000);
    let after = w.pad_from(configured);
    assert!(
        after.first().is_some_and(|(_, r)| r.buttons == 0),
        "{after:?}"
    );
    assert_eq!(
        w.seen_from(Ep::Pad, 0),
        [(B1, true), (B1, false), (B1, true)]
    );
}

#[test]
fn hello_reports_the_fault_capability() {
    let mut w = World::new(Rate::Hz1000, 300);
    assert_eq!(w.hello().faults, cfg!(feature = "debug-faults"));
}

#[test]
fn hello_is_quiet_only_once_the_host_took_a_neutral_report() {
    let mut w = World::new(Rate::Hz125, 3_000);
    assert!(w.hello().quiet, "nothing ever pressed");
    let id = w.lease();
    assert!(!w.hello().quiet, "a lease held");
    assert_eq!(w.send(&format!("key {id} 115 1")), "ok");
    w.run_for(10_000);
    assert_eq!(w.seen_from(Ep::Keyboard, 0), [(F24, true)]);
    let answers = w.receive(b"release\nhello\n");
    assert!(answers[1].contains(" quiet 0 "), "{answers:?}");
    w.step();
    assert!(w.state.ep_ref(Ep::Keyboard).assoc.pending().is_some());
    assert!(!w.hello().quiet, "the owed report pending");
    w.run_for(w.interval);
    assert_eq!(w.seen_from(Ep::Keyboard, 0), [(F24, true), (F24, false)]);
    assert!(w.hello().quiet, "the neutral report taken");
    let id = w.lease();
    assert_eq!(w.send(&format!("key {id} 4 1")), "ok");
    w.run_for(1_000);
    assert!(w.hw.buffer(Ep::Keyboard).available, "the press waits");
    let answers = w.receive(b"release\nhello\n");
    assert!(answers[1].contains(" quiet 0 "), "{answers:?}");
    let mut quiet_at = None;
    for _ in 0..(3 * w.interval / STEP) {
        w.step();
        if quiet_at.is_none() && w.hello().quiet {
            quiet_at = Some(w.now());
        }
    }
    let taken: Vec<u64> = w
        .accepted
        .iter()
        .filter(|a| a.ep == Ep::Keyboard)
        .map(|a| a.at)
        .collect();
    let second = *taken.last().unwrap();
    assert_eq!(
        taken.len(),
        5,
        "the configuration's report, the press, its release and two neutral"
    );
    assert!(
        quiet_at.is_some_and(|t| t > second),
        "quiet at {quiet_at:?}, the second neutral report taken at {second}"
    );
    let id = w.lease();
    assert_eq!(w.send(&format!("axis {id} 200")), "ok");
    w.run_for(10_000);
    assert_eq!(w.send("release"), "ok");
    w.run_for(10_000);
    assert!(w.hello().quiet, "the axis at 200");
}

#[test]
fn a_1200_baud_line_coding_asks_for_bootsel() {
    let mut w = World::new(Rate::Hz1000, 300);
    w.event(Event::Baud(115_200));
    assert!(!w.state.bootsel_due());
    assert_eq!(w.receive(b"boot"), Vec::<String>::new());
    w.event(Event::Baud(1200));
    assert!(w.state.bootsel_due());
    #[cfg(feature = "debug-faults")]
    {
        let mut w = World::new(Rate::Hz1000, 300);
        w.state.set_fault(&w.hw, Fault::BaudOff, 0);
        w.event(Event::Baud(1200));
        assert!(!w.state.bootsel_due());
    }
}

#[test]
fn an_unacknowledged_abort_touches_nothing_and_recovers() {
    let mut w = World::new(Rate::Hz125, 3_000);
    assert_eq!(w.send("trace on"), "ok");
    let id = w.lease();
    w.run_for(5_000);
    assert_eq!(w.send(&format!("key {id} 115 1")), "ok");
    w.run_for(1_000);
    assert!(w.hw.buffer(Ep::Keyboard).available);
    w.hw.acknowledges.set(false);
    let before = w.records.len();
    assert_eq!(w.send("release"), "ok");
    w.drain();
    assert_eq!(w.hw.writes.get(), 0, "the buffer control was written");
    assert!(w.hw.buffer(Ep::Keyboard).available);
    assert!(w.state.recovering());
    let bodies: Vec<Body> = w.records[before..].iter().map(|r| r.body).collect();
    assert!(
        matches!(
            bodies[..],
            [Body::Unacknowledged {
                ep: Ep::Keyboard,
                ..
            }]
        ),
        "{bodies:?}"
    );
    assert_eq!(w.state.next_report(&w.hw, Ep::Pad), Next::Idle);
    assert!(!w.state.recovery_due(w.now()));
    assert!(w.state.recovery_due(w.now() + RECOVERY_US));
}

fn trial(ep: Ep) -> (Result<(), &'static str>, Vec<(Control, bool)>) {
    let mut w = World::new(Rate::Hz125, 3_000);
    assert_eq!(w.send("trace on"), "ok");
    let id = w.lease();
    assert_eq!(w.send(&format!("revoke-test {id} {} 1", ep.name())), "ok");
    w.run_for(20_000);
    let run = w
        .records
        .iter()
        .find_map(|r| match r.body {
            Body::Trial(run) => Some(run),
            _ => None,
        })
        .expect("the trial's V record");
    assert_eq!((run.ep, run.trial), (ep, 1));
    let rearm = run.probe + REARM_AFTER_PROBE;
    w.run_until(rearm);
    let trace = w.trace();
    if ep == Ep::Pad {
        w.check_pad_reports(&trace);
    }
    let verdict = judge(&run, &trace, &w.seen(ep)).map_err(|f| f.message());
    if verdict.is_err() {
        return (verdict, Vec::new());
    }
    let id = w.lease();
    let items = match ep {
        Ep::Keyboard => ["item 0 k4+", "item 20000 k4-", "item 40000 k5+"],
        Ep::Pad => ["item 0 b1+", "item 20000 b1-", "item 40000 b2+"],
    };
    assert_eq!(w.send("load"), "ok");
    for item in items {
        assert_eq!(w.send(item), "ok");
    }
    let at = w.now();
    assert_eq!(w.send(&format!("arm {id} {at}")), "ok");
    w.run_for(70_000);
    let trace = w.trace();
    if ep == Ep::Pad {
        w.check_pad_reports(&trace);
    }
    (verdict, w.seen_from(ep, rearm))
}

#[test]
fn a_keyboard_revocation_trial_passes() {
    let (verdict, after) = trial(Ep::Keyboard);
    assert_eq!(verdict, Ok(()));
    assert_eq!(
        after,
        [
            (Control::Key(4), true),
            (Control::Key(4), false),
            (Control::Key(5), true)
        ]
    );
}

#[test]
fn a_pad_revocation_trial_passes() {
    let (verdict, after) = trial(Ep::Pad);
    assert_eq!(verdict, Ok(()));
    assert_eq!(after, [(B1, true), (B1, false), (B2, true)]);
}

#[test]
fn a_trial_needs_its_mode_and_an_idle_lease() {
    let mut w = World::new(Rate::Hz1000, 300);
    let id = w.lease();
    assert_eq!(w.send(&format!("revoke-test {id} k 1")), "err mode");
    let mut w = World::new(Rate::Hz125, 3_000);
    let none = LeaseId {
        token: w.token(),
        n: 1,
    };
    assert_eq!(w.send(&format!("revoke-test {none} k 1")), "err no-lease");
    let id = w.lease();
    assert_eq!(w.send(&format!("key {id} 4 1")), "ok");
    w.run_for(10_000);
    assert_eq!(
        w.send(&format!("revoke-test {id} k 1")),
        "err playing",
        "a key held"
    );
    assert_eq!(w.send(&format!("revoke-test {id} p 1")), "ok");
    assert_eq!(w.send("item 0 b1+"), "err playing");
}

mod runs {
    use proptest::prelude::*;
    use proptest::sample::{select, subsequence};
    use proptest::strategy::Union;
    use proptest::test_runner::{Config, TestCaseError, TestRunner};

    use super::*;
    use crate::lease::MAX_MS;
    use crate::protocol::BUTTONS;

    const LEASE_MS: u32 = 100;
    const LONGEST_LEASE_US: u64 = LEASE_MS as u64 * 1_000;
    const SETTLE_US: u64 = 50_000;
    const EPS: [Ep; 2] = [Ep::Keyboard, Ep::Pad];
    const PLACEHOLDER: Token = Token { boot: 0, count: 0 };
    const HELD: LeaseId = LeaseId {
        token: PLACEHOLDER,
        n: 0,
    };
    const KEYS: [Control; 4] = [
        Control::Key(4),
        Control::Key(5),
        Control::Key(0x73),
        Control::Key(0xE0),
    ];
    const PADS: [Control; 4] = [
        Control::Button(1),
        Control::Button(2),
        Control::Button(BUTTONS),
        Control::Axis,
    ];
    const MODES: [Mode; 4] = [
        Mode {
            rate: Rate::Hz1000,
            reporting: Reporting::OnChange,
        },
        Mode {
            rate: Rate::Hz1000,
            reporting: Reporting::Continuous,
        },
        Mode {
            rate: Rate::Hz125,
            reporting: Reporting::OnChange,
        },
        Mode {
            rate: Rate::Hz125,
            reporting: Reporting::Continuous,
        },
    ];

    macro_rules! every {
        ($ty:ty { $($weight:literal => $pat:pat => $strategy:expr),+ $(,)? }) => {{
            fn exhaustive(value: &$ty) {
                match value {
                    $($pat => {})+
                }
            }
            let _ = exhaustive;
            Union::new_weighted(vec![$((
                $weight,
                $strategy
                    .prop_map(|value: $ty| {
                        assert!(matches!(value, $pat), "{value:?} drawn for {}", stringify!($pat));
                        value
                    })
                    .boxed(),
            )),+])
        }};
    }

    macro_rules! by_reason {
        ($($reason:path => [$($strategy:expr),* $(,)?]),+ $(,)?) => {{
            fn exhaustive(reason: Reason) {
                match reason {
                    $($reason => {})+
                }
            }
            let _ = exhaustive;
            vec![$(($reason, vec![$($strategy.boxed()),*])),+]
        }};
    }

    #[derive(Clone, Copy, Debug)]
    enum Op {
        Send(Command),
        Event(Event),
        Malformed { overlong: bool },
        LoseAck(Ep),
        Run(u64),
        Lapse,
    }

    #[derive(Clone, Debug)]
    struct Grant {
        lease: Command,
        ops: Vec<Op>,
        end: Op,
    }

    #[derive(Clone, Debug)]
    struct Case {
        mode: Mode,
        phase: u64,
        grants: Vec<Grant>,
    }

    fn ep() -> impl Strategy<Value = Ep> {
        prop_oneof![Just(Ep::Keyboard), Just(Ep::Pad)]
    }

    fn id() -> impl Strategy<Value = LeaseId> {
        prop_oneof![
            4 => Just(HELD),
            1 => (1_u32..4).prop_map(|n| LeaseId {
                token: PLACEHOLDER,
                n,
            }),
        ]
    }

    fn value(control: Control) -> BoxedStrategy<u8> {
        match control {
            Control::Key(_) | Control::Button(_) => prop_oneof![3 => Just(1), 1 => Just(0)].boxed(),
            Control::Axis => any::<u8>().boxed(),
        }
    }

    fn change() -> impl Strategy<Value = Change> {
        select([KEYS, PADS].concat()).prop_flat_map(|control| {
            value(control).prop_map(move |value| Change { control, value })
        })
    }

    fn item() -> impl Strategy<Value = Item> {
        let controls = ep().prop_flat_map(|ep| {
            let pool = match ep {
                Ep::Keyboard => KEYS,
                Ep::Pad => PADS,
            };
            subsequence(pool.to_vec(), 1..=3)
        });
        let changes = controls.prop_flat_map(|controls| {
            controls
                .into_iter()
                .map(|control| value(control).prop_map(move |value| Change { control, value }))
                .collect::<Vec<_>>()
        });
        (0_u64..=40_000, changes).prop_map(|(at, changes)| {
            Item::new(at, &changes).expect("distinct controls of one endpoint")
        })
    }

    fn lease() -> impl Strategy<Value = Command> {
        (1..=LEASE_MS)
            .prop_flat_map(|ms| {
                let longest = u64::from(ms) * 1_000;
                let deadline = prop_oneof![
                    3 => longest / 2..=longest,
                    1 => 1..=longest,
                ];
                (Just(ms), deadline)
            })
            .prop_map(|(ms, deadline)| Command::Lease {
                token: PLACEHOLDER,
                ms,
                deadline,
            })
    }

    fn command() -> impl Strategy<Value = Command> {
        every!(Command {
            1 => Command::Hello => Just(Command::Hello),
            1 => Command::Mode(_) => select(MODES.to_vec()).prop_map(Command::Mode),
            1 => Command::Lease { .. } => lease(),
            2 => Command::Renew { .. } => (id(), 1..=LONGEST_LEASE_US)
                .prop_map(|(id, deadline)| Command::Renew { id, deadline }),
            12 => Command::Set { .. } => (id(), change())
                .prop_map(|(id, change)| Command::Set { id, change }),
            1 => Command::Load => Just(Command::Load),
            4 => Command::Item(_) => item().prop_map(Command::Item),
            3 => Command::Arm { .. } => (id(), 0_u64..=20_000)
                .prop_map(|(id, at)| Command::Arm { id, at }),
            1 => Command::Ping(_) => any::<u32>().prop_map(Command::Ping),
            1 => Command::Trace(_) => any::<bool>().prop_map(Command::Trace),
            1 => Command::Flush => Just(Command::Flush),
            1 => Command::Release => Just(Command::Release),
            1 => Command::Bootsel => Just(Command::Bootsel),
            1 => Command::Detach { .. } => (0_u32..=1_000).prop_map(|ms| Command::Detach { ms }),
            1 => Command::Fault { .. } => (
                select(vec![Fault::Hang, Fault::DropItem, Fault::Suspend]),
                0_i64..=3,
            )
                .prop_map(|(fault, arg)| Command::Fault { fault, arg }),
            2 => Command::RevokeTest { .. } => (id(), ep(), 0_u32..=3)
                .prop_map(|(id, ep, trial)| Command::RevokeTest { id, ep, trial }),
        })
    }

    fn event() -> impl Strategy<Value = Event> {
        every!(Event {
            2 => Event::Dtr(_) => any::<bool>().prop_map(Event::Dtr),
            1 => Event::Baud(_) => select(vec![1_200, 115_200]).prop_map(Event::Baud),
            1 => Event::Reset => Just(Event::Reset),
            1 => Event::Lost => Just(Event::Lost),
            1 => Event::Configure => Just(Event::Configure),
            1 => Event::Unconfigure => Just(Event::Unconfigure),
            1 => Event::SetInterface(_) => ep().prop_map(Event::SetInterface),
            2 => Event::Suspend(_) => any::<bool>().prop_map(Event::Suspend),
        })
    }

    fn endings() -> Vec<(Reason, Vec<BoxedStrategy<Op>>)> {
        by_reason! {
            Reason::None => [],
            Reason::Expired => [Just(Op::Lapse)],
            Reason::Closed => [Just(Op::Event(Event::Dtr(false))), Just(Op::Event(Event::Lost))],
            Reason::Suspended => [Just(Op::Event(Event::Suspend(true)))],
            Reason::Reset => [Just(Op::Event(Event::Reset))],
            Reason::Unconfigured => [Just(Op::Event(Event::Unconfigure))],
            Reason::Detached => [(0_u32..=1_000).prop_map(|ms| Op::Send(Command::Detach { ms }))],
            Reason::Released => [Just(Op::Send(Command::Release))],
            Reason::Protocol => [any::<bool>().prop_map(|overlong| Op::Malformed { overlong })],
        }
    }

    fn ending() -> impl Strategy<Value = Op> {
        Union::new(endings().into_iter().flat_map(|(_, endings)| endings))
    }

    fn op() -> impl Strategy<Value = Op> {
        prop_oneof![
            8 => command().prop_map(Op::Send),
            3 => event().prop_map(Op::Event),
            1 => any::<bool>().prop_map(|overlong| Op::Malformed { overlong }),
            1 => ep().prop_map(Op::LoseAck),
            4 => (0_u64..=5_000).prop_map(Op::Run),
            1 => Just(Op::Lapse),
        ]
    }

    fn case() -> impl Strategy<Value = Case> {
        let grant = (lease(), prop::collection::vec(op(), 0..12), ending())
            .prop_map(|(lease, ops, end)| Grant { lease, ops, end });
        (
            select(MODES.to_vec()),
            0_u64..160,
            prop::collection::vec(grant, 1..5),
        )
            .prop_map(|(mode, phase, grants)| Case {
                mode,
                phase: phase * STEP % u64::from(mode.rate.interval_us()),
                grants,
            })
    }

    fn ends(op: Op) -> bool {
        match op {
            Op::Send(Command::Release | Command::Detach { .. })
            | Op::Event(
                Event::Dtr(false)
                | Event::Lost
                | Event::Reset
                | Event::Unconfigure
                | Event::Suspend(true),
            )
            | Op::Malformed { .. }
            | Op::Lapse => true,
            Op::Send(_) | Op::Event(_) | Op::LoseAck(_) | Op::Run(_) => false,
        }
    }

    fn fit_id(w: &World, id: LeaseId) -> LeaseId {
        let n = if id == HELD {
            w.state.lease.held().unwrap_or(1)
        } else {
            id.n
        };
        LeaseId {
            token: w.token(),
            n,
        }
    }

    fn fit(w: &World, cmd: Command) -> Command {
        match cmd {
            Command::Lease { ms, deadline, .. } => Command::Lease {
                token: w.token(),
                ms,
                deadline: w.device_in(deadline),
            },
            Command::Renew { id, deadline } => Command::Renew {
                id: fit_id(w, id),
                deadline: w.device_in(deadline),
            },
            Command::Set { id, change } => Command::Set {
                id: fit_id(w, id),
                change,
            },
            Command::Arm { id, at } => Command::Arm {
                id: fit_id(w, id),
                at: w.device_in(at),
            },
            Command::RevokeTest { id, ep, trial } => Command::RevokeTest {
                id: fit_id(w, id),
                ep,
                trial,
            },
            Command::Hello
            | Command::Mode(_)
            | Command::Load
            | Command::Item(_)
            | Command::Ping(_)
            | Command::Trace(_)
            | Command::Flush
            | Command::Release
            | Command::Bootsel
            | Command::Detach { .. }
            | Command::Fault { .. } => cmd,
        }
    }

    fn held_in(ep: Ep, data: &[u8]) -> bool {
        match ep {
            Ep::Keyboard => data.iter().any(|&b| b != 0),
            Ep::Pad => PadReport::decode(data).is_none_or(|r| r.buttons != 0),
        }
    }

    #[derive(Clone, Copy, Debug)]
    struct Release {
        at: u64,
        hand_by: Option<u64>,
        dropped: u8,
    }

    #[derive(Clone, Copy)]
    struct Poll {
        ep: Ep,
        accepted: bool,
        acknowledged: bool,
        neutral: bool,
    }

    struct Probe {
        w: World,
        held: bool,
        live_from: usize,
        deadline: Option<u64>,
        buffers: [SimBuffer; 2],
        releases: [Option<Release>; 2],
        reached: Vec<Reason>,
        stepped: Option<u64>,
    }

    impl Probe {
        fn new(case: &Case) -> Self {
            let w = World::booted(case.mode, case.phase, Some(DRAW));
            let buffers = w.hw.buffers.borrow().clone();
            Self {
                w,
                held: false,
                live_from: 0,
                deadline: None,
                buffers,
                releases: [None; 2],
                reached: Vec::new(),
                stepped: None,
            }
        }

        fn polled(&self, ep: Ep) -> bool {
            !self.w.suspended && self.w.enabled[index(ep)]
        }

        fn pressed(&self, ep: Ep) -> bool {
            self.w
                .accepted
                .iter()
                .rev()
                .find(|a| a.ep == ep)
                .is_some_and(|a| held_in(ep, &a.data))
        }

        fn disarmed(
            &mut self,
            at: u64,
            hand_by: u64,
            reason: Option<Reason>,
        ) -> Result<(), TestCaseError> {
            if let Some(reason) = reason {
                let primed = EPS.into_iter().any(|ep| {
                    self.w
                        .accepted
                        .iter()
                        .rposition(|a| a.ep == ep)
                        .is_some_and(|i| {
                            i >= self.live_from && held_in(ep, &self.w.accepted[i].data)
                        })
                });
                if primed {
                    self.reached.push(reason);
                }
            }
            for ep in EPS {
                let i = index(ep);
                if self.w.state.ep_ref(ep).owed == 0 {
                    prop_assert!(
                        !self.pressed(ep),
                        "{:?} owes nothing at {} while the host holds a press",
                        ep,
                        at
                    );
                    self.releases[i] = None;
                } else {
                    let gate = self.polled(ep) && !self.w.state.recovering();
                    self.releases[i] = Some(Release {
                        at,
                        hand_by: gate.then_some(hand_by),
                        dropped: 0,
                    });
                }
            }
            Ok(())
        }

        fn lease_changed(&mut self, at: u64, hand_by: u64) -> Result<(), TestCaseError> {
            let held = self.w.state.lease.held().is_some();
            if self.held && !held {
                let reason = self.w.state.lease.reason();
                prop_assert_eq!(reason, Reason::Expired);
                let deadline = self.deadline.expect("a granted lease's deadline");
                prop_assert!(
                    at <= deadline + 500,
                    "expired at {} past {} + 500",
                    at,
                    deadline
                );
                self.disarmed(at, hand_by, Some(reason))?;
            } else if !self.held && held {
                self.live_from = self.w.accepted.len();
            }
            self.held = held;
            Ok(())
        }

        fn step(&mut self) -> Result<(), TestCaseError> {
            let t = self.w.now();
            let held = self.held;
            let polls: Vec<Poll> = EPS
                .into_iter()
                .filter_map(|ep| {
                    let i = index(ep);
                    let b = &self.buffers[i];
                    let due =
                        t >= self.w.phase && (t - self.w.phase).is_multiple_of(self.w.interval);
                    let taken =
                        due && self.polled(ep) && !self.w.hw.abort.get()[i] && b.control.available;
                    taken.then(|| Poll {
                        ep,
                        accepted: b.control.pid == self.w.expect[i],
                        acknowledged: self.w.lose_ack[i] == 0,
                        neutral: !held_in(ep, &b.data),
                    })
                })
                .collect();
            self.w.step();
            for poll in polls {
                self.count(poll)?;
            }
            let current = self.w.hw.buffers.borrow().clone();
            let mut neutral = [false; 2];
            for ep in EPS {
                let i = index(ep);
                let (before, after) = (&self.buffers[i], &current[i]);
                let handed = after.control.available
                    && (!before.control.available
                        || before.control.pid != after.control.pid
                        || before.data != after.data);
                if !handed {
                    continue;
                }
                if held_in(ep, &after.data) {
                    prop_assert!(
                        held && self.deadline.is_some_and(|d| t + COMMIT_MARGIN_US < d),
                        "{:?} pressed report handed at {} past the cutoff",
                        ep,
                        t
                    );
                } else {
                    neutral[i] = true;
                }
            }
            self.buffers = current;
            self.stepped = Some(t);
            for ep in EPS {
                if let (true, Some(release)) = (neutral[index(ep)], &mut self.releases[index(ep)]) {
                    release.hand_by = None;
                }
            }
            self.lease_changed(t, t + STEP)?;
            for ep in EPS {
                if let (true, Some(release)) = (neutral[index(ep)], &mut self.releases[index(ep)])
                    && release.at == t
                {
                    release.hand_by = None;
                }
            }
            self.check()
        }

        fn count(&mut self, poll: Poll) -> Result<(), TestCaseError> {
            let i = index(poll.ep);
            let Some(release) = &mut self.releases[i] else {
                return Ok(());
            };
            prop_assert!(
                poll.neutral,
                "{:?} pressed report polled after the disarm at {}",
                poll.ep,
                release.at
            );
            if poll.accepted {
                self.releases[i] = None;
            } else if poll.acknowledged {
                release.dropped += 1;
                prop_assert!(
                    release.dropped < 2,
                    "{:?} two successful polls dropped after the disarm at {}",
                    poll.ep,
                    release.at
                );
            }
            Ok(())
        }

        fn check(&self) -> Result<(), TestCaseError> {
            let t = self.w.now();
            for ep in EPS {
                let Some(release) = self.releases[index(ep)] else {
                    continue;
                };
                prop_assert!(
                    release
                        .hand_by
                        .is_none_or(|by| self.stepped.is_none_or(|s| s < by)),
                    "{:?} owed neutral report not handed by {:?} after the disarm at {}",
                    ep,
                    release.hand_by,
                    release.at
                );
                let idle =
                    self.w.state.ep_ref(ep).owed == 0 && !self.buffers[index(ep)].control.available;
                prop_assert!(
                    !(idle && self.polled(ep)),
                    "{:?} owes nothing at {} before the host took the release after {}",
                    ep,
                    t,
                    release.at
                );
            }
            Ok(())
        }

        fn advance(&mut self, us: u64) -> Result<(), TestCaseError> {
            let end = self.w.now() + us;
            while self.w.now() < end {
                self.step()?;
            }
            Ok(())
        }

        fn receive(&mut self, packet: &[u8]) -> Result<Vec<String>, TestCaseError> {
            let mut answers = Vec::new();
            let mut at = 0;
            while let Some(outcome) =
                self.w
                    .link
                    .next(&mut self.w.state, &self.w.hw, packet, &mut at)
            {
                match outcome {
                    Outcome::Answer(a) => answers.push(a.to_string()),
                    Outcome::Hello => {
                        answers.push(Answer::Hello(self.w.state.hello("sim")).to_string());
                    }
                    Outcome::Flush => {
                        let connection = self.w.link.connection();
                        let deadline = self.w.now() + 2 * self.w.interval + 10_000;
                        while !self.w.state.flush_poll(&self.w.hw)
                            && self.w.now() < deadline
                            && self.w.state.is_current(connection)
                        {
                            self.step()?;
                        }
                        self.w.state.flush_end(&self.w.hw, connection);
                        self.w.drain();
                    }
                    Outcome::Hold => break,
                    _ => {}
                }
            }
            Ok(answers)
        }

        fn send(&mut self, cmd: Command) -> Result<(), TestCaseError> {
            let line = format!("{}\n", fit(&self.w, cmd));
            for answer in self.receive(line.as_bytes())? {
                if let Some(Answer::Leased { deadline, .. }) = Answer::parse_canonical(&answer) {
                    self.deadline = Some(self.w.state.inward(deadline));
                }
            }
            Ok(())
        }

        fn apply(&mut self, op: Op) -> Result<(), TestCaseError> {
            let was_held = self.held;
            match op {
                Op::Send(cmd) => self.send(cmd)?,
                Op::Event(event) => self.w.event(event),
                Op::Malformed { overlong } => {
                    let line = if overlong {
                        "x".repeat(MAX_LINE + 1)
                    } else {
                        "?".to_owned()
                    };
                    self.receive(format!("{line}\n").as_bytes())?;
                }
                Op::LoseAck(ep) => self.w.lose_ack[index(ep)] += 1,
                Op::Run(us) => self.advance(us)?,
                Op::Lapse => {
                    let end = self.w.now() + LONGEST_LEASE_US + self.w.interval;
                    while self.held && self.w.now() < end {
                        self.step()?;
                    }
                }
            }
            let now = self.w.now();
            self.buffers = self.w.hw.buffers.borrow().clone();
            if let Op::Lapse = op {
                prop_assert!(!self.held, "the lease outlived its longest length");
            } else if ends(op) {
                let held = self.w.state.lease.held().is_some();
                prop_assert!(!(was_held && held), "{:?} left the lease held", op);
                let reason = was_held.then(|| self.w.state.lease.reason());
                self.held = held;
                self.disarmed(now, now, reason)?;
            } else {
                self.lease_changed(now, now)?;
            }
            let reinitialised: &[Ep] = match op {
                Op::Event(Event::Configure) => &EPS,
                Op::Event(Event::SetInterface(ep)) => &[ep],
                _ => &[],
            };
            for &ep in reinitialised {
                let polled = self.polled(ep);
                if let Some(release) = &mut self.releases[index(ep)] {
                    release.dropped = 0;
                    release.hand_by = polled.then_some(now);
                }
            }
            self.check()
        }

        fn restore(&mut self) -> Result<(), TestCaseError> {
            if self.w.suspended {
                self.apply(Op::Event(Event::Suspend(false)))?;
            }
            if self.w.enabled != [true; 2] {
                self.apply(Op::Event(Event::Configure))?;
            }
            Ok(())
        }
    }

    fn run(case: &Case) -> Result<Vec<Reason>, TestCaseError> {
        let mut p = Probe::new(case);
        for grant in &case.grants {
            p.restore()?;
            p.apply(Op::Send(grant.lease))?;
            for &op in &grant.ops {
                p.apply(op)?;
            }
            p.apply(grant.end)?;
        }
        p.restore()?;
        p.advance(SETTLE_US)?;
        prop_assert!(p.releases.iter().all(Option::is_none), "{:?}", p.releases);
        prop_assert!(!EPS.into_iter().any(|ep| p.pressed(ep)), "input pressed");
        prop_assert!(p.w.state.quiet(), "the device is not quiet");
        Ok(p.reached)
    }

    fn masked() -> Case {
        let press = Change {
            control: Control::Key(4),
            value: 1,
        };
        Case {
            mode: MODES[0],
            phase: 0,
            grants: vec![Grant {
                lease: Command::Lease {
                    token: PLACEHOLDER,
                    ms: LEASE_MS,
                    deadline: LONGEST_LEASE_US,
                },
                ops: vec![
                    Op::Send(Command::Set {
                        id: HELD,
                        change: press,
                    }),
                    Op::Run(3_000),
                    Op::Send(Command::Detach { ms: 0 }),
                    Op::Run(5_000),
                ],
                end: Op::Send(Command::Release),
            }],
        }
    }

    fn runner() -> TestRunner {
        TestRunner::new_with_rng(
            Config {
                cases: 2_048,
                failure_persistence: None,
                ..Config::default()
            },
            TestRunner::deterministic().new_rng(),
        )
    }

    #[test]
    fn no_input_stays_pressed_after_a_run() {
        const { assert!(LEASE_MS <= MAX_MS) };
        match run(&masked()) {
            Ok(reached) => assert_eq!(reached, [Reason::Detached]),
            Err(e) => panic!("{e}"),
        }
        let reached = RefCell::new(Vec::new());
        let result = runner().run(&case(), |case| {
            reached.borrow_mut().extend(run(&case)?);
            Ok(())
        });
        if let Err(e) = result {
            panic!("{e}");
        }
        let reached = reached.into_inner();
        for (reason, endings) in endings() {
            let n = reached.iter().filter(|&&r| r == reason).count();
            if endings.is_empty() {
                assert_eq!(n, 0, "{reason:?} ended a press");
            } else {
                assert!(n >= 10, "{reason:?} ended a press {n} times");
            }
        }
    }
}
