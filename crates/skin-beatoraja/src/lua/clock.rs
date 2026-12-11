use super::sync::SyncCell;
use std::time::Duration;

use super::Unsupported;
use super::limits::MAX_ANALYSIS_TIME;

pub(crate) const TOO_LONG: Unsupported = Unsupported::Construct("analysis time past its cap");

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Phase {
    Graph,
    Walk,
    Admit,
    Lower,
    Scan,
}

#[cfg(not(test))]
type Stamp = std::time::Instant;
#[cfg(test)]
type Stamp = Duration;

#[cfg(not(test))]
fn now() -> Stamp {
    std::time::Instant::now()
}

#[cfg(not(test))]
fn since(s: Stamp) -> Duration {
    s.elapsed()
}

#[cfg(test)]
fn now() -> Stamp {
    fake::NOW.with(std::cell::Cell::get)
}

#[cfg(test)]
fn since(s: Stamp) -> Duration {
    now().saturating_sub(s)
}

#[derive(Debug, Default)]
pub(crate) struct AnalysisClock {
    spent: SyncCell<Duration>,
    since: SyncCell<Option<Stamp>>,
    at: SyncCell<Option<u32>>,
}

impl AnalysisClock {
    pub(crate) fn enter(&self, phase: Phase, at: Option<u32>) -> Result<(), Unsupported> {
        self.at.set(at);
        #[cfg(test)]
        fake::entering(phase, false);
        self.since.set(Some(now()));
        #[cfg(test)]
        fake::entering(phase, true);
        #[cfg(not(test))]
        let _ = phase;
        self.check()
    }

    pub(crate) fn root(&self, at: u32) -> Result<(), Unsupported> {
        self.at.set(Some(at));
        #[cfg(test)]
        fake::rooting();
        self.check()
    }

    pub(crate) fn clear(&self) {
        self.at.set(None);
    }

    pub(crate) fn retained(&self) -> Option<u32> {
        self.at.get()
    }

    pub(crate) fn leave(&self) -> Result<(), Unsupported> {
        if let Some(s) = self.since.take() {
            self.spent.set(self.spent.get().saturating_add(since(s)));
        }
        let r = self.check();
        if r.is_ok() {
            self.at.set(None);
        }
        r
    }

    pub(crate) fn check(&self) -> Result<(), Unsupported> {
        let current = self.since.get().map_or(Duration::ZERO, since);
        if self.spent.get().saturating_add(current) > MAX_ANALYSIS_TIME {
            return Err(TOO_LONG);
        }
        Ok(())
    }

    pub(crate) fn phase<T>(
        &self,
        phase: Phase,
        at: Option<u32>,
        f: impl FnOnce() -> Result<T, Unsupported>,
    ) -> Result<T, Unsupported> {
        self.enter(phase, at)?;
        let r = f();
        let left = self.leave();
        let r = r?;
        left.map(|()| r)
    }
}

#[cfg(test)]
pub(crate) mod fake {
    use std::cell::{Cell, RefCell};
    use std::time::Duration;

    use super::Phase;

    type Hook = (Phase, bool, Box<dyn Fn()>);

    thread_local! {
        pub(super) static NOW: Cell<Duration> = const { Cell::new(Duration::ZERO) };
        static AT_PHASE: RefCell<Option<Hook>> = const { RefCell::new(None) };
        static AT_ROOT: RefCell<Option<Box<dyn Fn()>>> = const { RefCell::new(None) };
    }

    pub(crate) fn advance(d: Duration) {
        NOW.with(|n| n.set(n.get().saturating_add(d)));
    }

    pub(crate) fn at_phase(phase: Phase, inside: bool, f: impl Fn() + 'static) {
        AT_PHASE.with(|a| *a.borrow_mut() = Some((phase, inside, Box::new(f))));
    }

    pub(crate) fn at_root(f: impl Fn() + 'static) {
        AT_ROOT.with(|a| *a.borrow_mut() = Some(Box::new(f)));
    }

    pub(super) fn rooting() {
        if let Some(f) = AT_ROOT.with(|a| a.borrow_mut().take()) {
            f();
        }
    }

    pub(super) fn entering(phase: Phase, inside: bool) {
        let due = AT_PHASE.with(|a| {
            let mut a = a.borrow_mut();
            match a.as_ref() {
                Some((p, i, _)) if *p == phase && *i == inside => a.take(),
                _ => None,
            }
        });
        if let Some((_, _, f)) = due {
            f();
        }
    }
}
