use std::collections::{HashMap, HashSet};
use std::panic::AssertUnwindSafe;
use std::sync::{Arc, Mutex, PoisonError};

use mlua::{Function, Lua, Value};
use skin_model::output::OutTy;
use skin_model::present::{Val, num};
use skin_model::{Program, RESULT, SELECTION, Scope, ScreenKind, State, Ty, compile};

use super::{LuaLimit, LuaWhy, Pass, limits};
use crate::error::ImportError;
use crate::import::result::profile as res;
use crate::import::selection::profile as sel;

const HIDDEN: i32 = i32::MIN;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FrameBudget {
    Wall(std::time::Duration),
    Unlimited,
}

pub(crate) struct Kept {
    pub(crate) lua: Lua,
    pub(crate) pass: Arc<Pass>,
    pub(crate) functions: Vec<Function>,
    #[cfg(feature = "dev-tools")]
    pub(crate) open: Option<super::vm_hooks::Open>,
}

impl Kept {
    pub(crate) fn close(self) {
        #[cfg(feature = "dev-tools")]
        super::vm_hooks::closing();
        drop(self);
    }
}

impl std::fmt::Debug for Kept {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Kept")
            .field("functions", &self.functions.len())
            .finish_non_exhaustive()
    }
}

#[derive(Debug)]
pub(crate) struct Site {
    pub(crate) callable: u32,
    pub(crate) func: u32,
    pub(crate) at: Option<SiteAt>,
    pub(crate) ty: OutTy,
    pub(crate) gate: Option<Program>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CallStatus {
    Ok,
    Error,
    Skipped,
    Budget,
    Stopped,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stopped {
    Budget,
    Memory,
    Panic,
}

impl Stopped {
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Budget => "budget",
            Self::Memory => "memory",
            Self::Panic => "panic",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RuntimeNote {
    CallbackError {
        at: SiteAt,
    },
    Absent {
        api: &'static str,
        id: i32,
        gave: Gave,
        at: Option<SiteAt>,
    },
    ImportOnly {
        at: Option<SiteAt>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Gave {
    Int(i32),
    False,
    EmptyText,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum Key {
    Error(SiteAt),
    Absent(&'static str, i32),
    ImportOnly(Option<SiteAt>),
}

impl RuntimeNote {
    fn key(&self) -> Key {
        match self {
            Self::CallbackError { at } => Key::Error(at.clone()),
            Self::Absent { api, id, .. } => Key::Absent(api, *id),
            Self::ImportOnly { at } => Key::ImportOnly(at.clone()),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct SiteAt {
    pub file: Arc<str>,
    pub line: u32,
    pub col: u32,
    pub func: u32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stops {
    pub budget: bool,
    pub memory: bool,
    pub panic: bool,
}

impl Stops {
    fn set(&mut self, why: Stopped) {
        match why {
            Stopped::Budget => self.budget = true,
            Stopped::Memory => self.memory = true,
            Stopped::Panic => self.panic = true,
        }
    }

    #[must_use]
    pub fn reasons(&self) -> Vec<Stopped> {
        [
            (self.budget, Stopped::Budget),
            (self.memory, Stopped::Memory),
            (self.panic, Stopped::Panic),
        ]
        .into_iter()
        .filter_map(|(set, why)| set.then_some(why))
        .collect()
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RuntimeNotes {
    pub list: Vec<RuntimeNote>,
    pub dropped: u64,
    pub stops: Stops,
}

impl RuntimeNotes {
    #[must_use]
    pub const fn complete(&self) -> bool {
        self.dropped == 0
    }
}

#[derive(Clone, Debug, Default)]
pub struct NoteBook(Arc<Mutex<Notes>>);

impl NoteBook {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    #[must_use]
    pub fn notes(&self) -> RuntimeNotes {
        let n = self.lock();
        RuntimeNotes {
            list: n.list.clone(),
            dropped: n.dropped,
            stops: n.stops,
        }
    }

    pub(crate) fn add(&self, note: RuntimeNote) {
        self.lock().add(note);
    }

    fn stop(&self, why: Stopped) {
        self.lock().stops.set(why);
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Notes> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[derive(Debug, Default)]
pub(crate) struct Notes {
    list: Vec<RuntimeNote>,
    seen: HashSet<Key>,
    dropped: u64,
    stops: Stops,
}

impl Notes {
    pub(crate) fn add(&mut self, note: RuntimeNote) {
        let key = note.key();
        if self.seen.contains(&key) {
            return;
        }
        if self.list.len() >= crate::limits::MAX_NOTES {
            self.dropped = self.dropped.saturating_add(1);
            return;
        }
        self.seen.insert(key);
        self.list.push(note);
    }
}

pub(crate) fn note_absent(pass: &Pass, api: &'static str, id: i32, gave: Gave) {
    let at = pass
        .calling
        .get()
        .and_then(|k| pass.runtime_sites.borrow().get(k as usize).cloned());
    pass.runtime_notes
        .borrow()
        .add(RuntimeNote::Absent { api, id, gave, at });
}

struct Bridged {
    guard: Option<Program>,
    value: Program,
}

pub(crate) struct Screen {
    kind: ScreenKind,
    bga: crate::import::Bga,
    fields: Vec<i32>,
    timers: Vec<i32>,
    numbers: HashMap<i32, Option<Bridged>>,
    options: HashMap<i32, Option<Bridged>>,
}

impl Screen {
    pub(crate) fn new(kind: ScreenKind, bga: crate::import::Bga) -> Self {
        Self {
            kind,
            bga,
            fields: Vec::new(),
            timers: Vec::new(),
            numbers: HashMap::new(),
            options: HashMap::new(),
        }
    }

    pub(crate) const fn kind(&self) -> ScreenKind {
        self.kind
    }

    fn state(&self) -> State<'_> {
        State {
            fields: &self.fields,
            timers: &self.timers,
        }
    }

    fn compile(&self, src: &str, ty: Ty) -> Option<Program> {
        let schema = match self.kind {
            ScreenKind::Selection => &SELECTION,
            ScreenKind::Result => &RESULT,
            ScreenKind::Play | ScreenKind::Decision => return None,
        };
        compile(src, &Scope::new(schema), ty).ok()
    }

    fn bridges(&self) -> usize {
        self.numbers.len() + self.options.len()
    }

    pub(crate) fn number(&mut self, id: i32) -> Option<i32> {
        if !self.numbers.contains_key(&id) {
            let src = match self.kind {
                ScreenKind::Selection => match sel::number(id) {
                    Some(sel::Class::Bridge(v)) => Some((v.availability(), v.expr())),
                    _ => None,
                },
                ScreenKind::Result => match res::number(id) {
                    Some(sel::Class::Bridge(v)) => Some((v.guard, v.expr)),
                    _ => None,
                },
                ScreenKind::Play | ScreenKind::Decision => None,
            }?;
            let b = Some(src).and_then(|(guard, expr)| {
                Some(Bridged {
                    guard: Some(self.compile(guard, Ty::Bool)?),
                    value: self.compile(expr, Ty::Int)?,
                })
            });
            self.numbers.insert(id, b);
        }
        let b = self.numbers.get(&id)?.as_ref()?;
        let st = self.state();
        Some(if b.guard.as_ref().is_none_or(|g| g.eval_bool(&st)) {
            b.value.eval(&st)
        } else {
            self.absent_number(id)
        })
    }

    // Source: SF-020
    fn absent_number(&self, id: i32) -> i32 {
        match self.kind {
            ScreenKind::Selection => sel::absent_number(id).unwrap_or(HIDDEN),
            ScreenKind::Result | ScreenKind::Play | ScreenKind::Decision => HIDDEN,
        }
    }

    pub(crate) fn option(&mut self, id: i32) -> Option<bool> {
        if let Some(on) = crate::import::ops::bga_setting(id, self.bga) {
            return Some(on);
        }
        if !self.options.contains_key(&id) {
            let constant = |s: &Self, b: bool| {
                s.compile(if b { "true" } else { "false" }, Ty::Bool)
                    .map(|value| Bridged { guard: None, value })
            };
            let b = match self.kind {
                ScreenKind::Selection => match sel::option(id)? {
                    sel::Class::Bridge(sel::SelOption::Expr(src)) => self
                        .compile(src, Ty::Bool)
                        .map(|value| Bridged { guard: None, value }),
                    sel::Class::Bridge(sel::SelOption::Constant(b)) => constant(self, b),
                    _ => return None,
                },
                ScreenKind::Result => match res::option(id)? {
                    sel::Class::Bridge(res::ResOption::Expr(src)) => {
                        let guard = self.compile(res::option_guard(id), Ty::Bool);
                        self.compile(src, Ty::Bool)
                            .map(|value| Bridged { guard, value })
                    }
                    sel::Class::Bridge(res::ResOption::Constant(b)) => constant(self, b),
                    sel::Class::Bridge(_) => None,
                    _ => return None,
                },
                ScreenKind::Play | ScreenKind::Decision => return None,
            };
            self.options.insert(id, b);
        }
        let b = self.options.get(&id)?.as_ref()?;
        let st = self.state();
        Some(b.guard.as_ref().is_none_or(|g| g.eval_bool(&st)) && b.value.eval_bool(&st))
    }
}

#[must_use]
pub fn absent(kind: ScreenKind, id: i32) -> Option<i32> {
    use ScreenKind::{Result, Selection};
    match (kind, id) {
        (
            Selection | Result,
            14
            | 314..=316
            | 160
            | 163
            | 164
            | 179
            | 180
            | 182
            | 200
            | 202..=220
            | 222..=242
            | 280..=289
            | 380..=399,
        )
        | (Selection, 107 | 407 | 173 | 175 | 176 | 178 | 370..=377 | 243..=249 | 320..=330)
        | (Result, 92 | 350..=353 | 360..=365 | 77..=79 | 300 | 320..=330) => Some(HIDDEN),
        (Selection, 122 | 135 | 157) => Some(100),
        (Selection, 271) => Some(0),
        _ => None,
    }
}

#[must_use]
pub fn to_int(v: &Value) -> i32 {
    match v {
        Value::Integer(i) => num::to_int(Val::Int(*i)),
        Value::Number(n) => num::to_int(Val::Float(*n)),
        Value::String(s) => {
            crate::numeral::number(&s.as_bytes()).map_or(0, |d| num::to_int(Val::Float(d)))
        }
        _ => 0,
    }
}

#[must_use]
pub const fn to_bool(v: &Value) -> bool {
    !matches!(v, Value::Nil | Value::Boolean(false))
}

#[derive(Clone, Debug)]
pub struct Pool {
    inner: Arc<PoolInner>,
}

#[derive(Debug)]
struct PoolInner {
    state: Mutex<PoolState>,
}

#[derive(Debug)]
struct PoolState {
    free: usize,
    next: u64,
    out: Vec<u64>,
}

impl Pool {
    #[must_use]
    pub fn new(n: usize) -> Self {
        Self {
            inner: Arc::new(PoolInner {
                state: Mutex::new(PoolState {
                    free: n,
                    next: 0,
                    out: Vec::with_capacity(n),
                }),
            }),
        }
    }

    #[must_use]
    pub fn take(&self) -> Option<Permit> {
        let mut st = self.inner.lock();
        if st.free == 0 {
            return None;
        }
        st.free -= 1;
        let id = st.next;
        st.next = st.next.wrapping_add(1);
        st.out.push(id);
        Some(Permit {
            id,
            pool: Arc::clone(&self.inner),
        })
    }

    #[must_use]
    pub fn free(&self) -> usize {
        self.inner.lock().free
    }

    #[must_use]
    pub fn releases(&self) -> u64 {
        let st = self.inner.lock();
        st.next.wrapping_sub(st.out.len() as u64)
    }
}

impl PoolInner {
    fn lock(&self) -> std::sync::MutexGuard<'_, PoolState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn give_back(&self, id: u64) -> bool {
        let mut st = self.lock();
        let Some(at) = st.out.iter().position(|o| *o == id) else {
            return false;
        };
        st.out.swap_remove(at);
        st.free += 1;
        true
    }
}

#[derive(Debug)]
pub struct Permit {
    id: u64,
    pool: Arc<PoolInner>,
}

impl Drop for Permit {
    fn drop(&mut self) {
        let _ = self.pool.give_back(self.id);
    }
}

pub struct ScreenRuntime {
    sites: Vec<(Site, Function)>,
    _lua: Lua,
    pass: Arc<Pass>,
    status: Vec<CallStatus>,
    stopped: Option<Stopped>,
    over_budget: u32,
    calls: u64,
    #[cfg(feature = "dev-tools")]
    collections: u64,
    #[cfg(feature = "dev-tools")]
    collected_at: u64,
    #[cfg(feature = "dev-tools")]
    import_peak: u64,
    #[cfg(feature = "dev-tools")]
    _open: Option<super::vm_hooks::Open>,
    budget: FrameBudget,
    #[cfg(feature = "dev-tools")]
    expire_at: Option<usize>,
    permit: Option<Permit>,
}

impl std::fmt::Debug for ScreenRuntime {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ScreenRuntime")
            .field("sites", &self.sites.len())
            .field("stopped", &self.stopped)
            .finish_non_exhaustive()
    }
}

impl Drop for ScreenRuntime {
    fn drop(&mut self) {
        #[cfg(feature = "dev-tools")]
        super::vm_hooks::closing();
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Counters {
    pub calls: u64,
    pub instructions: u64,
    pub host_calls: u64,
    pub bridges: usize,
}

impl ScreenRuntime {
    pub(crate) fn new(
        kind: ScreenKind,
        kept: Kept,
        sites: Vec<Site>,
        budget: FrameBudget,
    ) -> Result<Option<Self>, ImportError> {
        if sites.is_empty() {
            kept.close();
            return Ok(None);
        }
        kept.pass.enter_runtime(kind);
        let lua = &kept.lua;
        let _ = lua.set_memory_limit(limits::RUNTIME_MEMORY);
        let collected = lua.gc_collect().and_then(|()| lua.gc_collect());
        if collected.is_err() || lua.used_memory() > limits::RUNTIME_MEMORY {
            kept.close();
            return Err(ImportError::Lua {
                at: None,
                why: LuaWhy::Limit(LuaLimit::Memory),
            });
        }
        let Kept {
            lua,
            pass,
            functions,
            #[cfg(feature = "dev-tools")]
            open,
        } = kept;
        let sites: Vec<(Site, Function)> = sites
            .into_iter()
            .filter_map(|s| {
                let f = functions.get(s.callable as usize)?.clone();
                Some((s, f))
            })
            .collect();
        let status = vec![CallStatus::Skipped; sites.len()];
        *pass.runtime_sites.borrow_mut() = sites
            .iter()
            .map(|(s, f)| {
                s.at.clone().unwrap_or_else(|| {
                    let info = f.info();
                    let source = info.source.unwrap_or_default();
                    SiteAt {
                        file: source.strip_prefix('@').unwrap_or(&source).into(),
                        line: info
                            .line_defined
                            .and_then(|l| u32::try_from(l).ok())
                            .unwrap_or(0),
                        col: 0,
                        func: s.func,
                    }
                })
            })
            .collect();
        #[cfg(feature = "dev-tools")]
        let import_peak = pass.ledger.counts().peak_memory;
        Ok(Some(Self {
            sites,
            _lua: lua,
            pass,
            status,
            stopped: None,
            over_budget: 0,
            calls: 0,
            #[cfg(feature = "dev-tools")]
            collections: 0,
            #[cfg(feature = "dev-tools")]
            collected_at: 0,
            #[cfg(feature = "dev-tools")]
            import_peak,
            #[cfg(feature = "dev-tools")]
            _open: open,
            budget,
            #[cfg(feature = "dev-tools")]
            expire_at: None,
            permit: None,
        }))
    }

    pub fn attach_permit(&mut self, permit: Permit) -> Result<(), Permit> {
        if self.permit.is_some() {
            return Err(permit);
        }
        self.permit = Some(permit);
        Ok(())
    }

    #[must_use]
    pub fn holds_permit(&self) -> bool {
        self.permit.is_some()
    }

    #[cfg(feature = "dev-tools")]
    #[must_use]
    pub fn frame_budget(&self) -> FrameBudget {
        self.budget
    }

    #[cfg(feature = "dev-tools")]
    pub fn replace_frame_budget(&mut self, budget: FrameBudget) -> FrameBudget {
        std::mem::replace(&mut self.budget, budget)
    }

    #[cfg(feature = "dev-tools")]
    pub fn expire_frame_at(&mut self, site: Option<usize>) {
        self.expire_at = site;
    }

    #[cfg(feature = "dev-tools")]
    pub fn on_vm_drop(&self, f: impl FnOnce() + Send + 'static) {
        struct Witness(Option<Box<dyn FnOnce() + Send>>);
        impl Drop for Witness {
            fn drop(&mut self) {
                if let Some(f) = self.0.take() {
                    f();
                }
            }
        }
        let _ = self._lua.set_app_data(Witness(Some(Box::new(f))));
    }

    #[must_use]
    pub fn outputs(&self) -> usize {
        self.sites.len()
    }

    #[must_use]
    pub fn stopped(&self) -> Option<Stopped> {
        self.stopped
    }

    #[must_use]
    pub fn status(&self) -> &[CallStatus] {
        &self.status
    }

    #[cfg(feature = "dev-tools")]
    #[must_use]
    pub fn frame_timers(&self) -> Vec<i32> {
        self.pass
            .screen
            .borrow()
            .as_ref()
            .map_or_else(Vec::new, |s| s.timers.clone())
    }

    #[must_use]
    pub fn notes(&self) -> RuntimeNotes {
        self.pass.runtime_notes.borrow().notes()
    }

    pub fn use_notes(&self, book: &NoteBook) {
        if let Some(why) = self.stopped {
            book.stop(why);
        }
        *self.pass.runtime_notes.borrow_mut() = book.clone();
    }

    #[cfg(feature = "dev-tools")]
    #[must_use]
    pub fn heap(&self) -> usize {
        self._lua.used_memory()
    }

    #[cfg(feature = "dev-tools")]
    #[must_use]
    pub fn runtime_peak(&self) -> Option<u64> {
        let peak = self.pass.ledger.counts().peak_memory;
        (peak > self.import_peak).then_some(peak)
    }

    #[cfg(feature = "dev-tools")]
    pub fn collect(&mut self) -> bool {
        let ran = self.stopped.is_none() && self._lua.gc_collect().is_ok();
        if ran {
            self.collections += 1;
            self.collected_at = self.calls;
        }
        ran
    }

    #[cfg(feature = "dev-tools")]
    #[must_use]
    pub const fn collected_at_calls(&self) -> u64 {
        self.collected_at
    }

    #[cfg(feature = "dev-tools")]
    #[must_use]
    pub const fn collections(&self) -> u64 {
        self.collections
    }

    #[must_use]
    pub fn counters(&self) -> Counters {
        let c = self.pass.ledger.counts();
        Counters {
            calls: self.calls,
            instructions: c.instructions,
            host_calls: u64::from(c.host_calls),
            bridges: self
                .pass
                .screen
                .borrow()
                .as_ref()
                .map_or(0, Screen::bridges),
        }
    }

    pub fn frame(&mut self, fields: &mut [i32], timers: &[i32]) {
        let n = self.sites.len();
        let base = fields.len().saturating_sub(skin_model::output::slots(n));
        for k in 0..self.sites.len() {
            write(fields, base, k, 0);
        }
        if self.stopped.is_some() {
            self.status.fill(CallStatus::Stopped);
            return;
        }
        {
            let mut screen = self.pass.screen.borrow_mut();
            if let Some(s) = screen.as_mut() {
                s.fields.clear();
                s.fields
                    .extend_from_slice(fields.get(..base).unwrap_or_default());
                s.timers.clear();
                s.timers.extend_from_slice(timers);
            }
        }
        self.pass.ledger.begin_frame(self.budget);
        let mut out_of_budget = false;
        for k in 0..n {
            let Some((site, f)) = self.sites.get(k) else {
                break;
            };
            #[cfg(feature = "dev-tools")]
            if self.expire_at == Some(k) {
                self.pass.ledger.expire_frame();
            }
            let status = if out_of_budget {
                CallStatus::Budget
            } else if site.gate.as_ref().is_some_and(|g| {
                !g.eval_bool(&State {
                    fields: &*fields,
                    timers,
                })
            }) {
                CallStatus::Skipped
            } else {
                self.calls = self.calls.saturating_add(1);
                self.pass.calling.set(u32::try_from(k).ok());
                let r = std::panic::catch_unwind(AssertUnwindSafe(|| {
                    f.call::<Value>(()).and_then(|v| self.convert(site.ty, &v))
                }));
                match r {
                    Ok(Ok(out)) => {
                        write(fields, base, k, out);
                        CallStatus::Ok
                    }
                    Ok(Err(e)) => match self.why(&e) {
                        Why::Budget => {
                            out_of_budget = true;
                            CallStatus::Budget
                        }
                        Why::Memory => {
                            self.stop(Stopped::Memory);
                            CallStatus::Stopped
                        }
                        Why::ImportOnly => {
                            self.note(RuntimeNote::ImportOnly { at: self.at(k) });
                            self.note_error(k);
                            CallStatus::Error
                        }
                        Why::Error => {
                            self.note_error(k);
                            CallStatus::Error
                        }
                    },
                    Err(_) => {
                        self.stop(Stopped::Panic);
                        CallStatus::Stopped
                    }
                }
            };
            self.pass.ledger.clear_fault();
            if let Some(s) = self.status.get_mut(k) {
                *s = status;
            }
            if self.stopped.is_some() {
                break;
            }
        }
        let _ = self.pass.ledger.take_stop();
        if self.stopped.is_some() {
            for k in 0..self.sites.len() {
                write(fields, base, k, 0);
            }
            self.status.fill(CallStatus::Stopped);
            return;
        }
        if out_of_budget {
            self.over_budget = self.over_budget.saturating_add(1);
            if self.over_budget >= limits::RUNTIME_STOP_FRAMES {
                self.stop(Stopped::Budget);
            }
        } else {
            self.over_budget = 0;
        }
    }

    fn convert(&self, ty: OutTy, v: &Value) -> mlua::Result<i32> {
        Ok(match ty {
            OutTy::Bool => i32::from(to_bool(v)),
            OutTy::Int => {
                if let Value::String(s) = v {
                    let n = u64::try_from(s.as_bytes().len()).unwrap_or(u64::MAX);
                    self.pass.ledger.instructions(&self._lua, n)?;
                }
                to_int(v)
            }
            OutTy::Timer | OutTy::Float => 0,
        })
    }

    fn note(&self, note: RuntimeNote) {
        self.pass.runtime_notes.borrow().add(note);
    }

    fn note_error(&self, k: usize) {
        if let Some(at) = self.at(k) {
            self.note(RuntimeNote::CallbackError { at });
        }
    }

    fn at(&self, k: usize) -> Option<SiteAt> {
        self.pass.runtime_sites.borrow().get(k).cloned()
    }

    fn stop(&mut self, why: Stopped) {
        self.stopped = Some(why);
        self.pass.runtime_notes.borrow().stop(why);
    }

    fn why(&self, e: &mlua::Error) -> Why {
        if matches!(e, mlua::Error::MemoryError(_)) {
            return Why::Memory;
        }
        match self.pass.ledger.peek_why() {
            Some(LuaWhy::Limit(LuaLimit::Memory)) => Why::Memory,
            Some(LuaWhy::Limit(_)) => Why::Budget,
            Some(LuaWhy::ImportOnly) => Why::ImportOnly,
            _ => Why::Error,
        }
    }
}

enum Why {
    Budget,
    Memory,
    ImportOnly,
    Error,
}

fn write(fields: &mut [i32], base: usize, k: usize, v: i32) {
    let at = base.saturating_add(k.saturating_mul(2));
    if let Some(s) = fields.get_mut(at) {
        *s = v;
    }
    if let Some(s) = fields.get_mut(at.saturating_add(1)) {
        *s = 1;
    }
}

#[cfg(test)]
mod tests {
    use mlua::{Lua, Value};

    use skin_model::ScreenKind::{Result, Selection};

    use super::{HIDDEN, Pool, Screen, absent, to_bool, to_int};

    #[test]
    fn equal_selection_ids_read_as_their_bridged_id() {
        use skin_model::selection_field as f;
        let mut s = Screen::new(Selection, crate::import::Bga::default());
        s.fields = vec![0; f::COUNT];
        for id in [71, 101, 171] {
            assert_eq!(s.number(id), Some(HIDDEN), "{id}");
        }
        for id in [108, 128, 152, 153, 172] {
            assert_eq!(s.number(id), Some(0), "{id}");
        }
        s.fields[usize::from(f::SELECTED_BEST)] = 1;
        s.fields[usize::from(f::SELECTED_EX)] = 1_234;
        for id in [71, 101, 171, 108, 128, 152, 153, 172] {
            assert_eq!(s.number(id), Some(1_234), "{id}");
        }
    }

    #[test]
    fn equal_result_ids_read_as_their_bridged_id() {
        use skin_model::result_field as f;
        let mut s = Screen::new(Result, crate::import::Bga::default());
        s.fields = vec![0; skin_model::RESULT.fields.len()];
        let ids = [
            45, 80, 84, 101, 105, 106, 108, 115, 116, 128, 153, 155, 156, 174, 177, 426, 427,
        ];
        for id in ids {
            assert_eq!(s.number(id), Some(HIDDEN), "{id}");
        }
        for (field, v) in [
            (f::RESULT_VALID, 1),
            (f::RESULT_RATE_VALID, 1),
            (f::CHART_NOTES_VALID, 1),
            (f::CHART_LEVEL_VALID, 1),
            (f::CHART_LEVEL, 12),
            (f::EX_SCORE, 1_234),
            (f::MAX_COMBO, 56),
            (f::RESULT_BP, 7),
            (f::CHART_NOTES, 900),
            (f::COUNT_PERFECT, 500),
            (f::COUNT_BAD, 3),
            (f::COUNT_POOR, 4),
            (f::COUNT_EMPTY_POOR, 5),
            (f::RATE_CURRENT_BP, 6_855),
        ] {
            s.fields[usize::from(field)] = v;
        }
        for (id, want) in [
            (45, 12),
            (49, 12),
            (80, 500),
            (84, 4),
            (101, 1_234),
            (108, 1_234),
            (128, 1_234),
            (153, 1_234),
            (105, 56),
            (174, 56),
            (106, 900),
            (177, 7),
            (115, 68),
            (155, 68),
            (116, 55),
            (156, 55),
            (426, 9),
            (427, 12),
        ] {
            assert_eq!(s.number(id), Some(want), "{id}");
        }
    }

    #[test]
    fn absent_features_answer_the_sources_values() {
        for (kind, id, want) in [
            (Selection, 14, Some(HIDDEN)),
            (Result, 316, Some(HIDDEN)),
            (Selection, 75, None),
            (Selection, 89, None),
            (Result, 89, None),
            (Selection, 122, Some(100)),
            (Selection, 123, None),
            (Result, 122, None),
            (Selection, 220, Some(HIDDEN)),
            (Selection, 221, None),
            (Result, 242, Some(HIDDEN)),
            (Selection, 271, Some(0)),
            (Result, 280, Some(HIDDEN)),
            (Selection, 289, Some(HIDDEN)),
            (Result, 300, Some(HIDDEN)),
            (Selection, 300, None),
            (Selection, 377, Some(HIDDEN)),
            (Result, 377, None),
            (Result, 399, Some(HIDDEN)),
            (Selection, 427, None),
            (Result, 426, None),
            (Selection, 428, None),
            (Selection, 65_536, None),
            (Selection, 92, None),
            (Result, 92, Some(HIDDEN)),
            (Result, 353, Some(HIDDEN)),
            (Selection, 354, None),
            (Selection, 360, None),
            (Result, 365, Some(HIDDEN)),
            (Selection, 243, Some(HIDDEN)),
            (Selection, 249, Some(HIDDEN)),
            (Result, 243, None),
            (Selection, 330, Some(HIDDEN)),
            (Selection, 368, None),
            (Result, 368, None),
            (Result, 173, None),
            (Result, 175, None),
            (Result, 174, None),
        ] {
            assert_eq!(absent(kind, id), want, "{kind:?} {id}");
        }
    }

    #[test]
    fn absent_values_are_for_unbridged_ids() {
        use crate::import::result::profile as res;
        use crate::import::selection::profile as sel;
        let bridged = |kind, id| match kind {
            Selection => matches!(sel::number(id), Some(sel::Class::Bridge(_))),
            _ => matches!(res::number(id), Some(sel::Class::Bridge(_))),
        };
        let dead: Vec<_> = [Selection, Result]
            .into_iter()
            .flat_map(|kind| (0..=2_000).map(move |id| (kind, id)))
            .filter(|&(kind, id)| absent(kind, id).is_some() && bridged(kind, id))
            .collect();
        assert!(dead.is_empty(), "{dead:?}");
    }

    #[test]
    fn permits_return_once() {
        let pool = Pool::new(2);
        let a = pool.take().unwrap();
        let b = pool.take().unwrap();
        assert!(pool.take().is_none());
        assert_eq!(pool.releases(), 0);
        std::thread::spawn(move || drop(a)).join().unwrap();
        assert_eq!((pool.free(), pool.releases()), (1, 1));
        assert!(!pool.inner.give_back(b.id.wrapping_add(7)));
        let id = b.id;
        drop(b);
        assert!(!pool.inner.give_back(id));
        assert_eq!((pool.free(), pool.releases()), (2, 2));
        let c = pool.take().unwrap();
        assert_ne!(c.id, id);
    }

    #[test]
    fn results_convert() {
        let lua = Lua::new();
        let s = |t: &str| Value::String(lua.create_string(t).unwrap());
        for (v, want) in [
            (Value::Number(4.5), 4),
            (Value::Number(-4.5), -4),
            (Value::Number(-0.0), 0),
            (Value::Number(4_294_967_296.0), i32::MAX),
            (Value::Number(2_147_483_648.0), i32::MAX),
            (Value::Number(-2_147_483_649.0), i32::MIN),
            (Value::Number(f64::INFINITY), i32::MAX),
            (Value::Number(f64::NEG_INFINITY), i32::MIN),
            (Value::Number(f64::NAN), 0),
            (Value::Integer(7), 7),
            (Value::Integer(1 << 32), i32::MAX),
            (Value::Integer(-(1 << 40)), i32::MIN),
            (s("12"), 12),
            (s(" 2.5 "), 2),
            (s("x"), 0),
            (s(" 12 "), 12),
            (s("\t12\t"), 12),
            (s("\t12"), 12),
            (s("12\n"), 12),
            (s("0x10"), 16),
            (s("0X1f"), 31),
            (s("0x80000000"), i32::MAX),
            (s("0xffffffff"), i32::MAX),
            (s("0x100000000"), i32::MAX),
            (s("0x"), 0),
            (s("-0x10"), -16),
            (s("0x-10"), 0),
            (s("0x["), 0),
            (s("0x7fffffffffffffff"), i32::MAX),
            (s("0x8000000000000000"), i32::MAX),
            (s("0x10000000000000001"), 0),
            (s("0x1g"), 0),
            (s(" 0x10 "), 16),
            (s("-"), 0),
            (s(""), 0),
            (s("  "), 0),
            (s("+5"), 5),
            (s("-5"), -5),
            (s("1e2"), 100),
            (s("1E2"), 100),
            (s("+.5e1"), 5),
            (s(".5"), 0),
            (s("5."), 5),
            (s("."), 0),
            (s("1e"), 0),
            (s("--5"), 0),
            (s("2147483648"), i32::MAX),
            (s("-2147483649"), i32::MIN),
            (s("9223372036854775807"), i32::MAX),
            (s("9223372036854775808"), i32::MAX),
            (s("99999999999999999999"), i32::MAX),
            (s("1e400"), i32::MAX),
            (s("-1e400"), i32::MIN),
            (s("12abc"), 0),
            (s("1.5e3"), 1500),
            (s("3.9"), 3),
            (s("-3.9"), -3),
            (s("00012"), 12),
            (s(&"1234567890".repeat(7)), i32::MAX),
            (s(&format!("{}1234", "0".repeat(63))), 1234),
            (s(&format!("0.{}1e80", "0".repeat(62))), i32::MAX),
            (s("1_0"), 0),
            (s("\u{661}\u{662}"), 0),
            (Value::Boolean(true), 0),
            (Value::Nil, 0),
        ] {
            assert_eq!(to_int(&v), want, "{v:?}");
        }
        for (v, want) in [
            (Value::Nil, false),
            (Value::Boolean(false), false),
            (Value::Boolean(true), true),
            (Value::Number(0.0), true),
            (Value::Integer(0), true),
            (s(""), true),
        ] {
            assert_eq!(to_bool(&v), want, "{v:?}");
        }
    }
}
