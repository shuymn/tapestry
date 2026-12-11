use super::sync::{SyncCell, SyncRefCell};
use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use mlua::Lua;

use super::LuaWhy;
use super::facts::FactId;
use super::limits::{
    INSTRUCTION_STEP, MAX_HOST_CALLS, MAX_INSTRUCTIONS, MAX_LUA_TIME, MAX_NATIVE_WORK,
};
use super::runtime::FrameBudget;
use crate::error::{ImportError, Loc};
use crate::lua::LuaLimit;

fn time_limit() -> Duration {
    #[cfg(test)]
    if let Some(limit) = super::tests::TIME_LIMIT.with(std::cell::Cell::get) {
        return limit;
    }
    MAX_LUA_TIME
}

#[derive(Clone, Debug, Default)]
pub struct Cancel(Arc<AtomicBool>);

impl Cancel {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub fn cancel(&self) {
        self.0.store(true, Ordering::Relaxed);
    }

    #[must_use]
    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LuaUsage {
    pub instructions: u64,
    pub host_calls: u32,
    pub native_work: u64,
    pub loads: u32,
    pub input_bytes: u64,
    pub requires: u32,
    pub dofiles: u32,
    pub missing_loads: u32,
    pub protected_calls: u32,
    pub metatables: u32,
    pub peak_memory: u64,
    pub ast_nodes: u64,
    pub captures: u64,
    pub expanded: u64,
    pub analysis_work: u64,
}

pub(crate) type Counts = LuaUsage;

#[derive(Debug)]
pub(crate) struct Fatal;

impl fmt::Display for Fatal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("the import was refused")
    }
}

impl std::error::Error for Fatal {}

#[derive(Debug)]
pub(crate) enum Stop {
    Fault(ImportError),
    Pending(FactId),
}

pub(crate) struct Ledger {
    counts: SyncCell<Counts>,
    fault: SyncRefCell<Option<Stop>>,
    faulted: SyncCell<bool>,
    cancel: Cancel,
    spent: Duration,
    started: Instant,
    stopped: SyncCell<Option<Duration>>,
    frame: SyncCell<Option<Frame>>,
    after_fault: SyncCell<u32>,
}

#[derive(Clone, Copy, Debug)]
struct Frame {
    start: Counts,
    deadline: Option<Instant>,
}

impl Ledger {
    pub(crate) fn new(counts: Counts, spent: Duration, cancel: Cancel) -> Self {
        Self {
            counts: SyncCell::new(counts),
            fault: SyncRefCell::new(None),
            faulted: SyncCell::new(false),
            cancel,
            spent,
            started: Instant::now(),
            stopped: SyncCell::new(None),
            frame: SyncCell::new(None),
            after_fault: SyncCell::new(0),
        }
    }

    pub(crate) fn begin_frame(&self, budget: FrameBudget) {
        self.clear_fault();
        let now = Instant::now();
        self.frame.set(Some(Frame {
            start: self.counts(),
            deadline: match budget {
                FrameBudget::Wall(t) => Some(now.checked_add(t).unwrap_or(now)),
                FrameBudget::Unlimited => None,
            },
        }));
    }

    #[cfg(feature = "dev-tools")]
    pub(crate) fn expire_frame(&self) {
        if let Some(f) = self.frame.get() {
            let now = Instant::now();
            self.frame.set(Some(Frame {
                deadline: Some(now.checked_sub(Duration::from_nanos(1)).unwrap_or(now)),
                ..f
            }));
        }
    }

    pub(crate) fn clear_fault(&self) {
        self.fault.borrow_mut().take();
        self.faulted.set(false);
        self.after_fault.set(0);
    }

    pub(crate) fn step_after_fault(&self, allowed: u32) -> bool {
        let n = self.after_fault.get().saturating_add(1);
        self.after_fault.set(n);
        n <= allowed
    }

    pub(crate) fn stop_clock(&self) {
        if self.stopped.get().is_none() {
            self.stopped.set(Some(self.started.elapsed()));
        }
    }

    pub(crate) fn spent(&self) -> Duration {
        let this = self.stopped.get().unwrap_or_else(|| self.started.elapsed());
        self.spent.saturating_add(this)
    }

    pub(crate) fn counts(&self) -> Counts {
        self.counts.get()
    }

    pub(crate) fn update(&self, f: impl FnOnce(&mut Counts)) {
        let mut c = self.counts.get();
        f(&mut c);
        self.counts.set(c);
    }

    pub(crate) fn faulted(&self) -> bool {
        self.faulted.get()
    }

    pub(crate) fn peek_why(&self) -> Option<LuaWhy> {
        match self.fault.borrow().as_ref() {
            Some(Stop::Fault(ImportError::Lua { why, .. })) => Some(*why),
            _ => None,
        }
    }

    pub(crate) fn take_stop(&self) -> Option<Stop> {
        self.fault.borrow_mut().take()
    }

    pub(crate) fn fail(&self, e: ImportError) -> mlua::Error {
        self.stop(Stop::Fault(e))
    }

    pub(crate) fn pending(&self, fact: FactId) -> mlua::Error {
        self.stop(Stop::Pending(fact))
    }

    fn stop(&self, stop: Stop) -> mlua::Error {
        if !self.faulted.replace(true) {
            *self.fault.borrow_mut() = Some(stop);
        }
        mlua::Error::external(Fatal)
    }

    pub(crate) fn fail_lua(&self, lua: &Lua, why: LuaWhy) -> mlua::Error {
        if self.faulted() {
            return mlua::Error::external(Fatal);
        }
        self.fail(ImportError::Lua {
            at: running(lua),
            why,
        })
    }

    pub(crate) fn check(&self, lua: &Lua) -> mlua::Result<()> {
        if self.faulted() {
            return Err(mlua::Error::external(Fatal));
        }
        if self.cancel.is_cancelled() {
            return Err(self.fail_lua(lua, LuaWhy::Cancelled));
        }
        match self.frame.get() {
            Some(Frame {
                deadline: Some(d), ..
            }) if Instant::now() > d => {
                return Err(self.fail_lua(lua, LuaWhy::Limit(LuaLimit::Time)));
            }
            Some(_) => {}
            None if self.spent() > time_limit() => {
                return Err(self.fail_lua(lua, LuaWhy::Limit(LuaLimit::Time)));
            }
            None => {}
        }
        Ok(())
    }

    pub(crate) fn cancelled(&self) -> bool {
        self.cancel.is_cancelled()
    }

    pub(crate) fn cancel(&self) -> Cancel {
        self.cancel.clone()
    }

    pub(crate) fn step(&self, lua: &Lua) -> mlua::Result<()> {
        self.instructions(lua, u64::from(INSTRUCTION_STEP))?;
        self.memory(lua.used_memory());
        Ok(())
    }

    pub(crate) fn instructions(&self, lua: &Lua, n: u64) -> mlua::Result<()> {
        self.check(lua)?;
        let next = self.counts().instructions.saturating_add(n);
        let cap = self.frame.get().map_or(MAX_INSTRUCTIONS, |f| {
            f.start
                .instructions
                .saturating_add(super::limits::RUNTIME_INSTRUCTIONS)
        });
        if next >= cap {
            return Err(self.fail_lua(lua, LuaWhy::Limit(LuaLimit::Instructions)));
        }
        self.update(|c| c.instructions = next);
        Ok(())
    }

    pub(crate) fn host_call(&self, lua: &Lua) -> mlua::Result<()> {
        self.check(lua)?;
        let calls = self.counts().host_calls;
        let cap = self.frame.get().map_or(MAX_HOST_CALLS, |f| {
            f.start
                .host_calls
                .saturating_add(super::limits::RUNTIME_HOST_CALLS)
        });
        if calls >= cap {
            return Err(self.fail_lua(lua, LuaWhy::Limit(LuaLimit::HostCalls)));
        }
        self.update(|c| c.host_calls = calls + 1);
        #[cfg(test)]
        super::tests::host_call_witness();
        Ok(())
    }

    pub(crate) fn native(&self, lua: &Lua, work: u64) -> mlua::Result<()> {
        let next = self.counts().native_work.saturating_add(work);
        let cap = self.frame.get().map_or(MAX_NATIVE_WORK, |f| {
            f.start.native_work.saturating_add(MAX_NATIVE_WORK)
        });
        if next > cap {
            return Err(self.fail_lua(lua, LuaWhy::Limit(LuaLimit::NativeWork)));
        }
        self.update(|c| c.native_work = next);
        Ok(())
    }

    pub(crate) fn memory(&self, used: usize) {
        let used = u64::try_from(used).unwrap_or(u64::MAX);
        self.update(|c| c.peak_memory = c.peak_memory.max(used));
    }
}

const LOOK_UP: usize = 2_048;

pub(crate) fn running(lua: &Lua) -> Option<Loc> {
    (0..LOOK_UP)
        .map_while(|level| {
            lua.inspect_stack(level, |d| {
                let line = d.current_line()?;
                let source = d.source().source?;
                let name = source.strip_prefix('@')?.to_owned();
                Some(Loc {
                    file: name,
                    line: u32::try_from(line).unwrap_or(u32::MAX),
                    col: 0,
                })
            })
        })
        .flatten()
        .next()
}

#[cfg(test)]
mod tests {
    use mlua::Lua;

    use super::{Cancel, Counts, Ledger, LuaWhy};
    use crate::error::ImportError;
    use crate::lua::LuaLimit;

    #[test]
    fn a_fault_refuses_every_later_charge_and_keeps_the_first() {
        let lua = Lua::new();
        let counts = Counts {
            instructions: 5_000,
            host_calls: 7,
            native_work: 11,
            ..Counts::default()
        };
        let ledger = Ledger::new(counts, std::time::Duration::ZERO, Cancel::new());
        ledger.check(&lua).unwrap();
        let _ = ledger.fail_lua(&lua, LuaWhy::Finalizer);
        let _ = ledger.fail_lua(&lua, LuaWhy::Limit(LuaLimit::Memory));
        assert!(ledger.check(&lua).is_err());
        assert!(ledger.host_call(&lua).is_err());
        assert!(ledger.step(&lua).is_err());
        assert_eq!(ledger.counts(), counts);
        let cancel = Cancel::new();
        let ledger2 = Ledger::new(counts, std::time::Duration::ZERO, cancel.clone());
        let _ = ledger2.fail_lua(&lua, LuaWhy::Finalizer);
        cancel.cancel();
        assert!(ledger2.check(&lua).is_err());
        for l in [&ledger, &ledger2] {
            match l.take_stop() {
                Some(super::Stop::Fault(ImportError::Lua { why, .. })) => {
                    assert_eq!(why, LuaWhy::Finalizer)
                }
                other => panic!("{other:?}"),
            }
        }
    }
}
