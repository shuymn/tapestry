#![deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]

use std::sync::atomic::{AtomicBool, Ordering};

use bms_model::{TimeSource, TimeUs};

use crate::sources::SourceSet;
use crate::time::WakeHistogram;

pub const HEARTBEAT: TimeUs = TimeUs(1_000);

pub const INPUT_GAP: TimeUs = TimeUs(125);

pub const DRAIN_CUT: u32 = 1_024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Open,
    Tail,
    Idle,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Driven {
    Input,
    Timer,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Wait {
    pub deadline: Option<TimeUs>,
    pub input: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Woken {
    Event,
    Input,
    Timer,
    Queue,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[error("the input thread's wait failed")]
pub struct WaitFailed;

// `MsgWaitForMultipleObjectsEx` returns `WAIT_OBJECT_0 + count` for the message queue.
pub const fn classify(index: u32, count: u32, input: bool) -> Result<Woken, WaitFailed> {
    if index == 0 {
        Ok(Woken::Event)
    } else if index == 1 && count == 2 {
        Ok(Woken::Timer)
    } else if index == count {
        Ok(if input { Woken::Input } else { Woken::Queue })
    } else {
        Err(WaitFailed)
    }
}

pub trait Waiter {
    fn wait(&mut self, wait: Wait) -> Result<Woken, WaitFailed>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cause {
    Input,
    Event,
    Heartbeat,
    Drain,
    Due,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Boundary {
    pub published: TimeUs,
    pub read: Option<u32>,
    pub phase: Phase,
    pub due: Option<TimeUs>,
}

impl Boundary {
    #[must_use]
    pub fn cut(&self) -> bool {
        self.read.is_some_and(|n| n >= DRAIN_CUT)
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Cadence {
    driven: Driven,
    phase: Phase,
    heartbeat: TimeUs,
    quiet_until: TimeUs,
    left: bool,
    held: bool,
    due: Option<TimeUs>,
}

impl Cadence {
    #[must_use]
    pub const fn new(driven: Driven, now: TimeUs) -> Self {
        Self {
            driven,
            phase: Phase::Tail,
            heartbeat: TimeUs(now.0.saturating_add(HEARTBEAT.0)),
            quiet_until: TimeUs(i64::MIN),
            left: false,
            held: false,
            due: None,
        }
    }

    #[must_use]
    pub const fn phase(&self) -> Phase {
        self.phase
    }

    #[must_use]
    pub fn heartbeat(&self) -> Option<TimeUs> {
        (self.phase != Phase::Idle).then_some(self.heartbeat)
    }

    #[must_use]
    pub fn wait(&self, now: TimeUs) -> Wait {
        let beat = match (self.heartbeat(), self.due) {
            (Some(b), Some(d)) => Some(b.min(d)),
            (b, d) => b.or(d),
        };
        let sooner = |at: TimeUs| Some(beat.map_or(at, |b| b.min(at)));
        match self.driven {
            Driven::Timer => Wait {
                deadline: beat,
                input: false,
            },
            Driven::Input if self.left || self.held => Wait {
                deadline: sooner(self.quiet_until.max(now)),
                input: false,
            },
            Driven::Input => Wait {
                deadline: beat,
                input: true,
            },
        }
    }

    pub fn woke(&mut self, woken: Woken, now: TimeUs) -> Option<Cause> {
        match woken {
            Woken::Event => Some(Cause::Event),
            Woken::Input if now < self.quiet_until => {
                self.held = true;
                None
            }
            Woken::Input => Some(Cause::Input),
            Woken::Timer if self.phase != Phase::Idle && now >= self.heartbeat => {
                Some(Cause::Heartbeat)
            }
            Woken::Timer if self.due.is_some_and(|d| now >= d) => Some(Cause::Due),
            Woken::Timer if self.left && now >= self.quiet_until => Some(Cause::Drain),
            Woken::Timer if self.held && now >= self.quiet_until => Some(Cause::Input),
            Woken::Timer | Woken::Queue => None,
        }
    }

    #[must_use]
    pub fn may_read(&self, now: TimeUs) -> bool {
        self.driven == Driven::Timer || now >= self.quiet_until
    }

    pub fn processed(&mut self, woke_at: TimeUs, boundary: Boundary) -> Option<u64> {
        let was_idle = self.phase == Phase::Idle;
        self.phase = boundary.phase;
        self.due = boundary.due;
        let mut late = None;
        let published = boundary.published;
        if !was_idle && self.heartbeat <= published {
            late = Some(u64::try_from(woke_at.0.saturating_sub(self.heartbeat.0)).unwrap_or(0));
            let steps = (published.0 - self.heartbeat.0) / HEARTBEAT.0 + 1;
            self.heartbeat = TimeUs(
                self.heartbeat
                    .0
                    .saturating_add(steps.saturating_mul(HEARTBEAT.0)),
            );
        }
        if was_idle && boundary.phase != Phase::Idle {
            self.heartbeat = TimeUs(published.0.saturating_add(HEARTBEAT.0));
        }
        if self.driven == Driven::Input
            && let Some(read) = boundary.read
        {
            if read > 0 {
                self.quiet_until = TimeUs(woke_at.0.saturating_add(INPUT_GAP.0));
            }
            self.left = boundary.cut();
            self.held = false;
        }
        late
    }
}

pub fn batch<C: TimeSource>(
    clock: &C,
    sources: &mut SourceSet,
    stamp: TimeUs,
    read: bool,
    mut next: impl FnMut(&mut SourceSet, u32) -> u32,
) -> (TimeUs, Option<u32>) {
    sources.begin_batch(stamp);
    let mut total = 0;
    while read && total < DRAIN_CUT {
        let n = next(sources, DRAIN_CUT - total);
        if n == 0 {
            break;
        }
        total = total.saturating_add(n).min(DRAIN_CUT);
    }
    let fresh = clock.now();
    sources.end_batch(fresh);
    (fresh, read.then_some(total))
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WakeCauses {
    pub input: u64,
    pub event: u64,
    pub heartbeat: u64,
    pub drain: u64,
    pub due: u64,
}

impl WakeCauses {
    #[must_use]
    pub const fn total(&self) -> u64 {
        self.input + self.event + self.heartbeat + self.drain + self.due
    }
}

#[derive(Clone, Debug, Default)]
pub struct WakeReport {
    pub waits: u64,
    pub rearms: u64,
    pub causes: WakeCauses,
    pub cuts: u64,
    pub intervals: WakeHistogram,
    pub lateness: WakeHistogram,
    pub publications: WakeHistogram,
    pub mmcss: bool,
}

impl WakeReport {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }
}

pub fn run<C: TimeSource, W: Waiter>(
    clock: &C,
    waiter: &mut W,
    stop: &AtomicBool,
    cadence: &mut Cadence,
    report: &mut WakeReport,
    mut wake: impl FnMut(TimeUs, bool) -> Boundary,
) -> Result<(), WaitFailed> {
    let mut last_wake: Option<TimeUs> = None;
    let mut last_publication: Option<TimeUs> = None;
    while !stop.load(Ordering::Acquire) {
        let woken = waiter.wait(cadence.wait(clock.now()))?;
        report.waits += 1;
        if stop.load(Ordering::Acquire) {
            break;
        }
        let now = clock.now();
        let Some(cause) = cadence.woke(woken, now) else {
            report.rearms += 1;
            continue;
        };
        match cause {
            Cause::Input => report.causes.input += 1,
            Cause::Event => report.causes.event += 1,
            Cause::Heartbeat => report.causes.heartbeat += 1,
            Cause::Drain => report.causes.drain += 1,
            Cause::Due => report.causes.due += 1,
        }
        if let Some(last) = last_wake {
            report.intervals.record(now.0.abs_diff(last.0));
        }
        last_wake = Some(now);
        let boundary = wake(now, cadence.may_read(now));
        report.cuts += u64::from(boundary.cut());
        if let Some(late) = cadence.processed(now, boundary) {
            report.lateness.record(late);
        }
        if boundary.phase == Phase::Idle {
            last_publication = None;
        } else {
            if let Some(last) = last_publication {
                report
                    .publications
                    .record(boundary.published.0.abs_diff(last.0));
            }
            last_publication = Some(boundary.published);
        }
    }
    Ok(())
}
