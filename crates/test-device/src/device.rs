use crate::boot::Cause;
use crate::faults::Fault;
#[cfg(feature = "debug-faults")]
use crate::faults::Faults;
use crate::lease::{Lease, Reason, Refusal};
use crate::mode::{Mode, Rate, Reporting};
use crate::protocol::{
    Answer, Change, Command, Control, Error, Hello, Item, LeaseId, MAX_LINE, Token, VERSION,
};
use crate::report::{KEYBOARD_REPORT, KeyboardReport, PAD_REPORT, PadReport};
use crate::revoke::{self, DISARM_AFTER_C0, K1_AFTER_C0, PROBE_AFTER_K1};
use crate::schedule::{Refused, Schedule};
use crate::trace::{Association, Body, Done, Ep, Record, Ring, TrialRun};

pub const RING: usize = 1024;
pub const ITEMS: usize = 1024;
pub const CHANGES: usize = 32;
pub const ABORT_POLLS: u32 = 100_000;
pub const RECOVERY_US: u64 = 20_000;
// A revoked report may have reached the host with only its ACK lost, so
// the host may expect either DATA PID.
pub const OWED_AFTER_REVOCATION: u8 = 2;
pub const SET_LINE_CODING: u8 = 0x20;
pub const SET_CONTROL_LINE_STATE: u8 = 0x22;
pub const BOOTSEL_BAUD: u32 = 1200;
pub const WATCHDOG_US: u64 = 2_000_000;
pub const SLOW_WATCHDOG_US: u64 = 8_000_000;
pub const FEED_EVERY_US: u64 = 250_000;
pub const COMMIT_MARGIN_US: u64 = 100;
pub const MAX_REPORT: usize = if KEYBOARD_REPORT > PAD_REPORT {
    KEYBOARD_REPORT
} else {
    PAD_REPORT
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Buffer {
    pub available: bool,
    // A buffer write sends the opposite DATA PID of what the register holds.
    pub pid: bool,
    pub length: u16,
}

pub trait Hardware {
    fn now(&self) -> u64;
    fn buffer(&self, ep: Ep) -> Buffer;
    // Only after the controller acknowledged an abort of the endpoint.
    fn set_buffer(&self, ep: Ep, buffer: Buffer);
    fn set_abort(&self, ep: Ep, on: bool);
    fn abort_done(&self, ep: Ep) -> bool;
    // `EP_ABORT_DONE` is write-1-to-clear.
    fn clear_abort_done(&self, ep: Ep);
    fn kick(&self, ep: Ep);
    fn kick_trace(&self);
    fn retire_link_output(&self) -> bool;
}

#[must_use]
pub const fn report_len(ep: Ep) -> usize {
    match ep {
        Ep::Keyboard => KEYBOARD_REPORT,
        Ep::Pad => PAD_REPORT,
    }
}

#[derive(Debug)]
struct Fifo<const N: usize> {
    buf: [Option<Change>; N],
    head: usize,
    len: usize,
}

impl<const N: usize> Fifo<N> {
    const fn new() -> Self {
        Self {
            buf: [None; N],
            head: 0,
            len: 0,
        }
    }

    fn push_back(&mut self, c: Change) -> bool {
        if self.len == N {
            return false;
        }
        match self.buf.get_mut((self.head + self.len) % N) {
            Some(slot) => {
                *slot = Some(c);
                self.len += 1;
                true
            }
            None => false,
        }
    }

    fn pop_front(&mut self) -> Option<Change> {
        if self.len == 0 {
            return None;
        }
        let c = self.buf.get_mut(self.head).and_then(Option::take);
        self.head = (self.head + 1) % N;
        self.len -= 1;
        c
    }

    const fn is_empty(&self) -> bool {
        self.len == 0
    }

    fn clear(&mut self) {
        *self = Self::new();
    }
}

#[derive(Debug)]
struct Endpoint {
    assoc: Association,
    ready: u64,
    building_neutral: bool,
    building_owed: bool,
    pending_neutral: bool,
    delivered_neutral: bool,
    last_done: Option<Done>,
    dirty: bool,
    owed: u8,
    neutral_seq: Option<u32>,
    changes: Fifo<CHANGES>,
    identified: bool,
}

impl Endpoint {
    const fn new() -> Self {
        Self {
            assoc: Association::starting_at(0),
            ready: 0,
            building_neutral: true,
            building_owed: false,
            pending_neutral: true,
            delivered_neutral: true,
            last_done: None,
            dirty: false,
            owed: 0,
            neutral_seq: None,
            changes: Fifo::new(),
            identified: false,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Current,
    Neutral,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Report {
    bytes: [u8; MAX_REPORT],
    len: usize,
}

impl Report {
    fn new(report: &[u8]) -> Self {
        let mut bytes = [0; MAX_REPORT];
        let len = report.len().min(MAX_REPORT);
        if let (Some(to), Some(from)) = (bytes.get_mut(..len), report.get(..len)) {
            to.copy_from_slice(from);
        }
        Self { bytes, len }
    }

    #[must_use]
    pub fn as_bytes(&self) -> &[u8] {
        self.bytes.get(..self.len).unwrap_or(&[])
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinkWrite {
    Write,
    Cancel,
    Wait,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Next {
    Now(Kind),
    At(u64),
    Idle,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Revocation {
    Nothing,
    Taken,
    Revoked,
    Unacknowledged,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Sentinel,
    SentinelSent,
    AwaitK0 { k0: u32 },
    Revocable { k0: u32, c0: u64, at: u64 },
    RevokedSent { k0: u32, c0: u64 },
    Revoking,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Trial {
    ep: Ep,
    number: u32,
    phase: Phase,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Answer(Answer<'static>),
    Hello,
    Mode(Mode),
    Flush,
    Bootsel,
    Detach(u32),
    Fault { fault: Fault, arg: i64 },
    Hold,
    Reboot,
}

#[derive(Debug)]
struct Framer {
    buf: [u8; MAX_LINE],
    len: usize,
    overlong: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Frame<'a> {
    Line(&'a [u8]),
    Overlong,
}

impl Framer {
    const fn new() -> Self {
        Self {
            buf: [0; MAX_LINE],
            len: 0,
            overlong: false,
        }
    }

    fn push(&mut self, b: u8) -> Option<Frame<'_>> {
        if b == b'\n' {
            let was_overlong = core::mem::take(&mut self.overlong);
            let n = core::mem::take(&mut self.len);
            if was_overlong {
                return None;
            }
            return Some(Frame::Line(self.buf.get(..n).unwrap_or(&[])));
        }
        if self.overlong {
            return None;
        }
        match self.buf.get_mut(self.len) {
            Some(slot) => {
                *slot = b;
                self.len += 1;
                None
            }
            None => {
                self.overlong = true;
                self.len = 0;
                Some(Frame::Overlong)
            }
        }
    }

    const fn reset(&mut self) {
        self.len = 0;
        self.overlong = false;
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Connection(u64);

#[derive(Debug)]
pub struct Link {
    framer: Framer,
    session: u64,
    held: bool,
}

impl Default for Link {
    fn default() -> Self {
        Self::new()
    }
}

impl Link {
    #[must_use]
    pub const fn new() -> Self {
        Self {
            framer: Framer::new(),
            session: 0,
            held: false,
        }
    }

    #[must_use]
    pub const fn connection(&self) -> Connection {
        Connection(self.session)
    }

    pub fn next(
        &mut self,
        state: &mut State,
        hw: &impl Hardware,
        packet: &[u8],
        at: &mut usize,
    ) -> Option<Outcome> {
        let session = state.session;
        if session != self.session {
            self.framer.reset();
            self.session = session;
            if *at > 0 || core::mem::take(&mut self.held) {
                *at = packet.len();
                return None;
            }
        }
        self.held = state.retire_due();
        if self.held {
            return Some(Outcome::Hold);
        }
        while let Some(&b) = packet.get(*at) {
            *at += 1;
            let Some(frame) = self.framer.push(b) else {
                continue;
            };
            if let Some(outcome) = state.frame(hw, frame) {
                return Some(outcome);
            }
        }
        None
    }
}

#[derive(Debug)]
pub struct State {
    mode: Mode,
    lease: Lease,
    schedule: Schedule<ITEMS>,
    keys: KeyboardReport,
    buttons: u16,
    axis: u8,
    keyboard: Endpoint,
    pad: Endpoint,
    ring: Ring<RING>,
    tracing: bool,
    offset: u64,
    boot: Cause,
    count: u8,
    hello_answered: bool,
    counter_cleared: bool,
    trial: Option<Trial>,
    recovery: Option<u64>,
    session: u64,
    spent: bool,
    retire: bool,
    timer_ran: bool,
    draw: Option<u64>,
    bootsel: bool,
    configured: bool,
    #[cfg(feature = "debug-faults")]
    faults: Faults,
}

impl Default for State {
    fn default() -> Self {
        Self::new()
    }
}

impl State {
    #[must_use]
    pub const fn new() -> Self {
        Self {
            mode: Mode {
                rate: Rate::Hz1000,
                reporting: Reporting::OnChange,
            },
            lease: Lease::new(),
            schedule: Schedule::new(),
            keys: KeyboardReport::NEUTRAL,
            buttons: 0,
            axis: 0,
            keyboard: Endpoint::new(),
            pad: Endpoint::new(),
            ring: Ring::new(),
            tracing: false,
            offset: 0,
            boot: Cause::PowerOn,
            count: 0,
            hello_answered: false,
            counter_cleared: false,
            trial: None,
            recovery: None,
            session: 0,
            spent: false,
            retire: false,
            timer_ran: false,
            draw: None,
            bootsel: false,
            configured: false,
            #[cfg(feature = "debug-faults")]
            faults: Faults::new(),
        }
    }

    pub const fn set_boot(&mut self, mode: Mode, cause: Cause, count: u8) {
        self.mode = mode;
        self.boot = cause;
        self.count = count;
    }

    pub const fn set_draw(&mut self, draw: Option<u64>) {
        self.draw = draw;
    }

    #[must_use]
    pub fn token(&self) -> Option<Token> {
        let count = u32::try_from(self.session).ok()?;
        self.draw.map(|boot| Token { boot, count })
    }

    #[must_use]
    pub const fn mode(&self) -> Mode {
        self.mode
    }

    #[must_use]
    pub const fn out(&self, t: u64) -> u64 {
        t.wrapping_add(self.offset)
    }

    #[must_use]
    pub const fn inward(&self, t: u64) -> u64 {
        t.wrapping_sub(self.offset)
    }

    #[cfg(feature = "debug-faults")]
    pub fn fault(&self, hw: &impl Hardware, fault: Fault) -> Option<i64> {
        self.faults.on(fault, hw.now())
    }

    #[cfg(not(feature = "debug-faults"))]
    pub fn fault(&self, _hw: &impl Hardware, _fault: Fault) -> Option<i64> {
        None
    }

    #[cfg(feature = "debug-faults")]
    pub fn set_fault(&mut self, hw: &impl Hardware, fault: Fault, arg: i64) {
        let t = hw.now();
        self.faults.set(fault, arg, t);
        match fault {
            Fault::Suspend => self.disarm(hw, Reason::Suspended),
            Fault::ClockOffset => self.offset = ((1_u64 << 32) - 10_000_000).saturating_sub(t),
            _ => {}
        }
    }

    const fn ep(&mut self, ep: Ep) -> &mut Endpoint {
        match ep {
            Ep::Keyboard => &mut self.keyboard,
            Ep::Pad => &mut self.pad,
        }
    }

    const fn ep_ref(&self, ep: Ep) -> &Endpoint {
        match ep {
            Ep::Keyboard => &self.keyboard,
            Ep::Pad => &self.pad,
        }
    }

    #[must_use]
    pub const fn identified(&self) -> bool {
        self.keyboard.identified && self.pad.identified
    }

    #[must_use]
    pub const fn recovering(&self) -> bool {
        self.recovery.is_some()
    }

    #[must_use]
    pub fn recovery_due(&self, now: u64) -> bool {
        self.recovery
            .is_some_and(|since| now.saturating_sub(since) >= RECOVERY_US)
    }

    pub fn clear_counter_due(&mut self, now: u64) -> bool {
        if self.counter_cleared || !crate::boot::healthy(now, self.hello_answered) {
            return false;
        }
        self.counter_cleared = true;
        true
    }

    fn trace(&mut self, hw: &impl Hardware, body: Body) {
        if self.tracing {
            self.ring.push(body);
            hw.kick_trace();
        }
    }

    pub fn next_record(&mut self) -> Option<(Connection, Record)> {
        self.ring.pop().map(|r| (self.connection(), r))
    }

    fn mode_byte(&self, hw: &impl Hardware) -> u8 {
        let mut mode = self.mode;
        if self.fault(hw, Fault::ModeByteOnly).is_some() {
            mode.rate = match mode.rate {
                Rate::Hz1000 => Rate::Hz125,
                Rate::Hz125 => Rate::Hz1000,
            };
        }
        mode.byte()
    }

    fn apply(&mut self, c: Change) {
        match c.control {
            Control::Key(usage) => {
                self.keys.set(usage, c.value != 0);
            }
            Control::Button(n) => {
                let bit = 1_u16 << (n.clamp(1, 16) - 1);
                if c.value != 0 {
                    self.buttons |= bit;
                } else {
                    self.buttons &= !bit;
                }
            }
            Control::Axis => self.axis = c.value,
        }
    }

    fn held_neutral(&self, ep: Ep) -> bool {
        match ep {
            Ep::Keyboard => self.keys.is_neutral(),
            Ep::Pad => self.buttons == 0,
        }
    }

    pub fn configured(&mut self, hw: &impl Hardware) {
        self.configured = true;
        for ep in [Ep::Keyboard, Ep::Pad] {
            self.reinitialised(hw, ep);
        }
    }

    pub fn unconfigured(&mut self, hw: &impl Hardware) {
        self.configured = false;
        for ep in [Ep::Keyboard, Ep::Pad] {
            self.reinitialised(hw, ep);
        }
        self.end_connection(hw, Reason::Unconfigured);
    }

    // embassy-usb also reports a bus reset's return to setting 0 this way,
    // without touching the endpoints.
    pub fn interface_set(&mut self, hw: &impl Hardware, ep: Ep) {
        if self.configured {
            self.reinitialised(hw, ep);
        }
    }

    // embassy-rp rewrites the buffer control as it enables or disables the
    // endpoint: AVAILABLE clear and PID DATA1.
    fn reinitialised(&mut self, hw: &impl Hardware, ep: Ep) {
        if self.recovering() {
            return;
        }
        let e = self.ep(ep);
        let pending_pressed = e.assoc.pending().is_some() && !e.pending_neutral;
        if let Some(seq) = e.assoc.revoked() {
            if e.neutral_seq == Some(seq) {
                e.neutral_seq = None;
            }
            let at = self.out(hw.now());
            self.trace(hw, Body::Dropped { ep, seq, at });
        }
        let e = self.ep(ep);
        let owed = u8::from(!e.delivered_neutral || pending_pressed);
        e.owed = e.owed.max(owed);
        e.dirty = true;
        hw.kick(ep);
    }

    pub fn next_report(&mut self, hw: &impl Hardware, ep: Ep) -> Next {
        if self.recovering() {
            return Next::Idle;
        }
        let t = hw.now();
        self.check_deadline(hw, t);
        let e = self.ep_ref(ep);
        if e.owed > 0 {
            return if e.neutral_seq.is_none() {
                Next::Now(Kind::Neutral)
            } else {
                Next::Idle
            };
        }
        if let Some(next) = self.trial_next(ep, t) {
            return next;
        }
        if let Some(c) = self.ep(ep).changes.pop_front() {
            self.apply(c);
            return Next::Now(Kind::Current);
        }
        while let Some((index, item)) = self.schedule.take_due(ep, t) {
            if self.fault(hw, Fault::DropItem) == Some(i64::from(index)) {
                continue;
            }
            let split = self.fault(hw, Fault::Split).is_some();
            for (i, &c) in item.changes().iter().enumerate() {
                if i == 0 || !split {
                    self.apply(c);
                } else {
                    let _ = self.ep(ep).changes.push_back(c);
                }
            }
            return Next::Now(Kind::Current);
        }
        if core::mem::take(&mut self.ep(ep).dirty) {
            return Next::Now(Kind::Current);
        }
        if ep == Ep::Pad
            && self.mode.reporting == Reporting::Continuous
            && self.lease.held().is_some()
        {
            return Next::Now(Kind::Current);
        }
        match self.schedule.next_due_at(ep) {
            Some(at) => Next::At(at),
            None => Next::Idle,
        }
    }

    fn trial_next(&mut self, ep: Ep, t: u64) -> Option<Next> {
        let trial = self.trial.filter(|trial| trial.ep == ep)?;
        let c = revoke::controls(ep);
        let (phase, next) = match trial.phase {
            Phase::Sentinel => {
                self.apply(Change {
                    control: c.sentinel,
                    value: 1,
                });
                (Phase::SentinelSent, Next::Now(Kind::Current))
            }
            Phase::Revocable { k0, c0, at } if t >= at => {
                self.apply(Change {
                    control: c.revoked,
                    value: 1,
                });
                (Phase::RevokedSent { k0, c0 }, Next::Now(Kind::Current))
            }
            Phase::Revocable { at, .. } => (trial.phase, Next::At(at)),
            Phase::Revoking => return None,
            Phase::SentinelSent | Phase::AwaitK0 { .. } | Phase::RevokedSent { .. } => {
                (trial.phase, Next::Idle)
            }
        };
        self.trial = Some(Trial { phase, ..trial });
        Some(next)
    }

    pub fn commit(&mut self, hw: &impl Hardware, ep: Ep, kind: Kind, now: u64) -> Report {
        self.check_deadline(hw, now.saturating_add(COMMIT_MARGIN_US));
        let kind = if self.ep_ref(ep).owed > 0 {
            Kind::Neutral
        } else {
            kind
        };
        match ep {
            Ep::Keyboard => Report::new(&self.keyboard_report(kind, now)),
            Ep::Pad => Report::new(&self.pad_report(hw, kind, now)),
        }
    }

    fn pad_report(&mut self, hw: &impl Hardware, kind: Kind, t: u64) -> [u8; PAD_REPORT] {
        let ready = self.out(t);
        let mode = self.mode_byte(hw);
        let buttons = match kind {
            Kind::Current => self.buttons,
            Kind::Neutral => 0,
        };
        let axis = self.axis;
        let e = &mut self.pad;
        e.ready = ready;
        e.building_neutral = buttons == 0;
        e.building_owed = kind == Kind::Neutral;
        let seq = e.assoc.next_seq();
        #[expect(
            clippy::cast_possible_truncation,
            reason = "the report carries the low bits"
        )]
        let report = PadReport {
            buttons,
            axis,
            mode,
            seq: seq as u16,
            ready: ready as u32,
            previous: e
                .last_done
                .filter(|d| d.seq == seq.wrapping_sub(1))
                .map(|d| (d.handoff as u32, d.complete as u32)),
        };
        report.encode()
    }

    fn keyboard_report(&mut self, kind: Kind, t: u64) -> [u8; KEYBOARD_REPORT] {
        let ready = self.out(t);
        let keys = match kind {
            Kind::Current => self.keys,
            Kind::Neutral => KeyboardReport::NEUTRAL,
        };
        let e = &mut self.keyboard;
        e.ready = ready;
        e.building_neutral = keys.is_neutral();
        e.building_owed = kind == Kind::Neutral;
        *keys.bytes()
    }

    pub fn handed(&mut self, hw: &impl Hardware, ep: Ep) {
        let t = hw.now();
        let h = self.out(t);
        let at_write = self.fault(hw, Fault::CompletionAtWrite).is_some();
        let e = self.ep(ep);
        let (seq, _) = e.assoc.handed(h);
        e.pending_neutral = e.building_neutral;
        if core::mem::take(&mut e.building_owed) {
            e.neutral_seq = Some(seq);
        }
        if !e.identified {
            e.identified = usize::from(hw.buffer(ep).length) == report_len(ep);
        }
        let ready = e.ready;
        self.trace(
            hw,
            Body::Handoff {
                ep,
                seq,
                ready,
                handoff: h,
            },
        );
        self.trial_handed(hw, ep, seq, t);
        if at_write {
            self.completed(hw, ep, h);
        }
    }

    fn trial_handed(&mut self, hw: &impl Hardware, ep: Ep, seq: u32, t: u64) {
        let Some(trial) = self.trial.filter(|trial| trial.ep == ep) else {
            return;
        };
        let phase = match trial.phase {
            Phase::SentinelSent => Phase::AwaitK0 { k0: seq },
            Phase::RevokedSent { k0, c0 } => {
                let probe = Change {
                    control: revoke::controls(ep).probe,
                    value: 1,
                };
                let due = t.saturating_add(PROBE_AFTER_K1);
                self.schedule.clear();
                if let Some(item) = Item::new(0, &[probe]) {
                    let _ = self.schedule.push(item);
                }
                self.schedule.arm(due);
                if let Some(id) = self.lease.held() {
                    let _ = self.lease.arm(id);
                }
                self.lease.cut(c0.saturating_add(DISARM_AFTER_C0));
                let run = TrialRun {
                    ep,
                    trial: trial.number,
                    k0,
                    k1: seq,
                    probe: self.out(due),
                };
                self.trace(hw, Body::Trial(run));
                Phase::Revoking
            }
            other => other,
        };
        self.trial = Some(Trial { phase, ..trial });
    }

    fn completed(&mut self, hw: &impl Hardware, ep: Ep, at: u64) {
        let e = self.ep(ep);
        let Some(done) = e.assoc.completed(at) else {
            return;
        };
        e.delivered_neutral = e.pending_neutral;
        e.last_done = Some(done);
        if e.neutral_seq == Some(done.seq) {
            e.neutral_seq = None;
            e.owed = e.owed.saturating_sub(1);
        }
        self.trace(
            hw,
            Body::Completion {
                ep,
                seq: done.seq,
                at,
            },
        );
        if let Some(trial) = self.trial.filter(|trial| trial.ep == ep)
            && let Phase::AwaitK0 { k0 } = trial.phase
            && k0 == done.seq
        {
            let c0 = hw.now();
            self.trial = Some(Trial {
                phase: Phase::Revocable {
                    k0,
                    c0,
                    at: c0.saturating_add(K1_AFTER_C0),
                },
                ..trial
            });
            hw.kick(ep);
        }
    }

    pub fn poll_completion(&mut self, hw: &impl Hardware, ep: Ep) -> bool {
        if self.ep_ref(ep).assoc.pending().is_none() {
            return true;
        }
        if hw.buffer(ep).available {
            return false;
        }
        let at = self.out(hw.now());
        self.completed(hw, ep, at);
        true
    }

    fn revoke(&mut self, hw: &impl Hardware, ep: Ep) -> Revocation {
        let Some(seq) = self.ep_ref(ep).assoc.pending() else {
            return Revocation::Nothing;
        };
        hw.set_abort(ep, true);
        let mut polls = 0;
        while !hw.abort_done(ep) {
            if polls == ABORT_POLLS {
                let t = hw.now();
                self.recovery.get_or_insert(t);
                let at = self.out(t);
                self.trace(hw, Body::Unacknowledged { ep, seq, at });
                return Revocation::Unacknowledged;
            }
            polls += 1;
        }
        let b = hw.buffer(ep);
        if b.available {
            hw.set_buffer(
                ep,
                Buffer {
                    available: false,
                    pid: !b.pid,
                    length: b.length,
                },
            );
            let e = self.ep(ep);
            e.assoc.revoked();
            if e.neutral_seq == Some(seq) {
                e.neutral_seq = None;
            }
        }
        hw.set_abort(ep, false);
        hw.clear_abort_done(ep);
        let at = self.out(hw.now());
        self.trace(
            hw,
            Body::Revoked {
                ep,
                seq,
                available: b.available,
                len: b.length,
                at,
            },
        );
        if b.available {
            Revocation::Revoked
        } else {
            Revocation::Taken
        }
    }

    pub fn disarm(&mut self, hw: &impl Hardware, reason: Reason) {
        if self.fault(hw, Fault::IgnoreDisarm).is_some() {
            return;
        }
        let bus = matches!(reason, Reason::Detached | Reason::Suspended | Reason::Reset);
        if bus && self.fault(hw, Fault::KeepArmed).is_some() {
            return;
        }
        self.lease.disarm(reason);
        self.trial = None;
        self.schedule.clear();
        self.keyboard.changes.clear();
        self.pad.changes.clear();
        self.keys = KeyboardReport::NEUTRAL;
        self.buttons = 0;
        for ep in [Ep::Keyboard, Ep::Pad] {
            let revocation = self.revoke(hw, ep);
            let e = self.ep(ep);
            let pending_pressed = e.assoc.pending().is_some() && !e.pending_neutral;
            let owed = if revocation == Revocation::Revoked {
                OWED_AFTER_REVOCATION
            } else {
                u8::from(!e.delivered_neutral || pending_pressed)
            };
            if owed > e.owed {
                e.owed = owed;
                hw.kick(ep);
            }
        }
    }

    pub fn timer(&mut self, hw: &impl Hardware) {
        let t = hw.now();
        self.check_deadline(hw, t);
        self.timer_ran = true;
    }

    pub const fn feed_due(&mut self) -> bool {
        core::mem::replace(&mut self.timer_ran, false)
    }

    fn check_deadline(&mut self, hw: &impl Hardware, t: u64) {
        if self.lease.expired(t) {
            self.disarm(hw, Reason::Expired);
        }
    }

    const fn retire_due(&self) -> bool {
        self.retire
    }

    fn retired(&mut self, hw: &impl Hardware, acknowledged: bool) {
        if acknowledged {
            self.retire = false;
        } else {
            self.recovery.get_or_insert(hw.now());
        }
    }

    #[cfg(test)]
    pub(crate) fn set_count(&mut self, count: u32) {
        self.session = u64::from(count);
    }

    pub fn frame(&mut self, hw: &impl Hardware, frame: Frame<'_>) -> Option<Outcome> {
        if self.fault(hw, Fault::ParserOff).is_some() {
            return None;
        }
        let parsed = match frame {
            Frame::Line(bytes) => core::str::from_utf8(bytes)
                .ok()
                .and_then(Command::parse_canonical)
                .ok_or(Error::Syntax),
            Frame::Overlong => Err(Error::Overlong),
        };
        Some(match parsed {
            Ok(cmd) => self.command(hw, cmd),
            Err(e) => {
                self.disarm(hw, Reason::Protocol);
                Outcome::Answer(Answer::Err(e))
            }
        })
    }

    #[must_use]
    pub const fn connection(&self) -> Connection {
        Connection(self.session)
    }

    #[must_use]
    pub fn is_current(&self, connection: Connection) -> bool {
        connection == self.connection() && !self.spent
    }

    #[must_use]
    pub fn link_write(&self, connection: Connection, buffer_free: bool) -> LinkWrite {
        if !self.is_current(connection) {
            LinkWrite::Cancel
        } else if buffer_free {
            LinkWrite::Write
        } else {
            LinkWrite::Wait
        }
    }

    pub fn end_connection(&mut self, hw: &impl Hardware, reason: Reason) {
        match self.session.checked_add(1) {
            Some(next) => self.session = next,
            None => self.spent = true,
        }
        self.retire = true;
        let acknowledged = hw.retire_link_output();
        self.retired(hw, acknowledged);
        self.disarm(hw, reason);
        self.lease.new_connection();
        self.tracing = false;
        self.ring.clear();
    }

    pub fn read_failed(&mut self, hw: &impl Hardware) {
        self.end_connection(hw, Reason::Closed);
    }

    // embassy-rp disables the endpoints on a bus reset but leaves their buffers.
    pub fn bus_reset(&mut self, hw: &impl Hardware) {
        self.configured = false;
        self.end_connection(hw, Reason::Reset);
    }

    pub fn cdc_request(&mut self, hw: &impl Hardware, request: u8, value: u16, data: &[u8]) {
        match request {
            SET_CONTROL_LINE_STATE if value & 1 == 0 => {
                self.end_connection(hw, Reason::Closed);
            }
            SET_LINE_CODING => {
                let rate = data.first_chunk::<4>().map(|b| u32::from_le_bytes(*b));
                if rate == Some(BOOTSEL_BAUD) && self.fault(hw, Fault::BaudOff).is_none() {
                    self.bootsel = true;
                }
            }
            _ => {}
        }
    }

    #[must_use]
    pub const fn bootsel_due(&self) -> bool {
        self.bootsel
    }

    const fn busy(&self) -> bool {
        self.schedule.armed() || self.trial.is_some()
    }

    fn named(&mut self, hw: &impl Hardware, id: LeaseId) -> Result<u32, Refusal> {
        let t = hw.now();
        self.check_deadline(hw, t);
        let held = self.lease.held().ok_or(Refusal::NoLease)?;
        if Some(id.token) != self.token() || id.n != held {
            return Err(Refusal::WrongId);
        }
        Ok(held)
    }

    pub fn command(&mut self, hw: &impl Hardware, cmd: Command) -> Outcome {
        let answer = match cmd {
            Command::Hello => return Outcome::Hello,
            Command::Mode(mode) => return Outcome::Mode(mode),
            Command::Flush => return Outcome::Flush,
            Command::Bootsel => return Outcome::Bootsel,
            Command::Fault { fault, arg } => return Outcome::Fault { fault, arg },
            Command::Detach { ms } => {
                self.disarm(hw, Reason::Detached);
                return Outcome::Detach(ms);
            }
            Command::Lease {
                token,
                ms,
                deadline,
            } => {
                if self.token() == Some(token) {
                    match self.lease.grant(hw.now(), ms, self.inward(deadline)) {
                        Ok((n, deadline)) => {
                            hw.kick(Ep::Pad);
                            Answer::Leased {
                                id: LeaseId { token, n },
                                deadline: self.out(deadline),
                            }
                        }
                        Err(Refusal::Session) => return Outcome::Reboot,
                        Err(r) => Answer::Err(Error::Lease(r)),
                    }
                } else {
                    Answer::Err(Error::Lease(Refusal::Session))
                }
            }
            Command::Renew { id, deadline } => {
                if self.token() == Some(id.token) {
                    let t = hw.now();
                    self.check_deadline(hw, t);
                    match self.lease.renew(id.n, t, self.inward(deadline)) {
                        Ok(deadline) => Answer::Leased {
                            id,
                            deadline: self.out(deadline),
                        },
                        Err(r) => Answer::Err(Error::Lease(r)),
                    }
                } else {
                    Answer::Err(Error::Lease(Refusal::Session))
                }
            }
            Command::Set { id, change } => {
                let ep = change.control.ep();
                if let Err(r) = self.named(hw, id) {
                    Answer::Err(Error::Lease(r))
                } else if self.busy() {
                    Answer::Err(Error::Playing)
                } else if self.ep(ep).changes.push_back(change) {
                    hw.kick(ep);
                    Answer::Ok
                } else {
                    Answer::Err(Error::Pattern)
                }
            }
            Command::Load => {
                if self.busy() {
                    Answer::Err(Error::Playing)
                } else {
                    self.schedule.clear();
                    Answer::Ok
                }
            }
            Command::Item(_) if self.trial.is_some() => Answer::Err(Error::Playing),
            Command::Item(item) => match self.schedule.push(item) {
                Ok(()) => Answer::Ok,
                Err(Refused::Armed) => Answer::Err(Error::Playing),
                Err(Refused::Full | Refused::Order) => Answer::Err(Error::Pattern),
            },
            Command::Arm { id, at } => {
                if !self.identified() {
                    Answer::Err(Error::Unidentified)
                } else if self.trial.is_some() {
                    Answer::Err(Error::Playing)
                } else {
                    match self.named(hw, id).and_then(|n| self.lease.arm(n)) {
                        Ok(()) => {
                            let start = self.inward(at);
                            self.schedule.arm(start);
                            hw.kick(Ep::Keyboard);
                            hw.kick(Ep::Pad);
                            Answer::Ok
                        }
                        Err(r) => Answer::Err(Error::Lease(r)),
                    }
                }
            }
            Command::Ping(n) => {
                let shift = self.fault(hw, Fault::PongOffset).unwrap_or(0);
                Answer::Pong {
                    n,
                    at: self.out(hw.now()).wrapping_add_signed(shift),
                }
            }
            Command::Trace(on) => {
                if on && !self.identified() {
                    Answer::Err(Error::Unidentified)
                } else {
                    self.tracing = on;
                    Answer::Ok
                }
            }
            Command::Release => {
                self.disarm(hw, Reason::Released);
                Answer::Ok
            }
            Command::RevokeTest { id, ep, trial } => self.start_trial(hw, id, ep, trial),
        };
        Outcome::Answer(answer)
    }

    fn start_trial(
        &mut self,
        hw: &impl Hardware,
        id: LeaseId,
        ep: Ep,
        number: u32,
    ) -> Answer<'static> {
        let wanted = Mode {
            rate: Rate::Hz125,
            reporting: Reporting::OnChange,
        };
        if !self.identified() {
            return Answer::Err(Error::Unidentified);
        }
        if self.mode != wanted {
            return Answer::Err(Error::Mode);
        }
        if let Err(r) = self.named(hw, id) {
            return Answer::Err(Error::Lease(r));
        }
        let e = self.ep_ref(ep);
        let idle = e.changes.is_empty() && e.owed == 0 && e.assoc.pending().is_none();
        if self.busy() || self.lease.armed() || !idle || !self.held_neutral(ep) {
            return Answer::Err(Error::Playing);
        }
        self.trial = Some(Trial {
            ep,
            number,
            phase: Phase::Sentinel,
        });
        hw.kick(ep);
        Answer::Ok
    }

    #[must_use]
    pub fn quiet(&self) -> bool {
        self.lease.held().is_none()
            && !self.busy()
            && [Ep::Keyboard, Ep::Pad].into_iter().all(|ep| {
                let e = self.ep_ref(ep);
                self.held_neutral(ep)
                    && e.changes.is_empty()
                    && e.assoc.pending().is_none()
                    && e.owed == 0
                    && e.delivered_neutral
            })
    }

    pub fn hello<'a>(&mut self, build: &'a str) -> Hello<'a> {
        self.hello_answered = true;
        Hello {
            version: VERSION,
            build,
            mode: self.mode,
            lease: self.lease.held(),
            armed: self.lease.armed(),
            reason: self.lease.reason(),
            boot: self.boot,
            count: self.count,
            identified: self.identified(),
            faults: cfg!(feature = "debug-faults"),
            quiet: self.quiet(),
            session: self.token(),
        }
    }

    pub fn flush_poll(&mut self, hw: &impl Hardware) -> bool {
        let keyboard = self.poll_completion(hw, Ep::Keyboard);
        let pad = self.poll_completion(hw, Ep::Pad);
        keyboard && pad
    }

    pub fn flush_end(&mut self, hw: &impl Hardware, connection: Connection) -> bool {
        if !self.is_current(connection) {
            return false;
        }
        for ep in [Ep::Keyboard, Ep::Pad] {
            if let Some(seq) = self.ep_ref(ep).assoc.pending() {
                self.ring.push(Body::Pending { ep, seq });
            }
        }
        self.ring.push(Body::Flushed);
        hw.kick_trace();
        true
    }
}

#[cfg(test)]
mod tests;
