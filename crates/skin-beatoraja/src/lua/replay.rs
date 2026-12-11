use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;

use mlua::{Function, Lua, MultiValue, Value};
use skin_model::{PLAY, Program, Scope, ScreenKind, State, TIMER_OFF, Ty, compile};

use super::callback::{Analysis, Unused, callable_nodes};
use super::runtime::Kept;
use super::{Disposition, HOST_APIS, LuaWhy, Pass};
use crate::import::ledger::DestinationEntry;
use crate::import::ops::{self, Cond};
use crate::import::timer::{Timer, builtin};
use crate::import::{IndexProp, IntProp, index_in, int_in, judge_count};
use crate::tree::Arena;

pub(super) const SKIN_KEY: &str = "tapestry.replay.skin";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Occurrence {
    pub node: u32,
    pub destination: Option<usize>,
    pub field: &'static str,
    pub index: u32,
    pub path: String,
    pub callable: u32,
    pub disposition: &'static str,
    pub reason: Option<String>,
    pub program: Option<u16>,
    pub lowered: Option<LoweredRecord>,
    pub file: String,
    pub line: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoweredRecord {
    pub src: String,
    pub guards: Vec<&'static str>,
    pub literal: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct Recorded {
    pub occurrences: Vec<Occurrence>,
    pub unused: BTreeMap<u32, &'static str>,
    pub destinations: Vec<DestinationEntry>,
    pub items: BTreeMap<i32, bool>,
    pub sources: BTreeMap<String, SourceFact>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SourceFact {
    Loaded,
    Missing,
    Movie,
    Unknown,
}

pub(crate) fn is_recording() -> bool {
    RECORDING.with(Cell::get)
}

pub(crate) fn has_source(src: &str) -> bool {
    LAST.with(|l| l.borrow().sources.contains_key(src))
}

pub(crate) fn record_source(src: &str, fact: SourceFact) {
    if RECORDING.with(Cell::get) {
        LAST.with(|l| {
            let mut l = l.borrow_mut();
            let e = l.sources.entry(src.to_owned()).or_insert(fact);
            if *e != SourceFact::Loaded {
                *e = fact;
            }
        });
    }
}

thread_local! {
    static WANT: Cell<bool> = const { Cell::new(false) };
    static RECORDING: Cell<bool> = const { Cell::new(false) };
    static KEPT: RefCell<Option<Kept>> = const { RefCell::new(None) };
    static LAST: RefCell<Recorded> = RefCell::new(Recorded::default());
}

pub(super) fn wanted() -> bool {
    WANT.with(Cell::get)
}

pub(super) fn stash(kept: Kept) {
    KEPT.with(|k| *k.borrow_mut() = Some(kept));
}

pub(super) fn record(arena: &Arena, an: &Analysis) {
    if !RECORDING.with(Cell::get) {
        return;
    }
    let callable: HashMap<u32, u32> = callable_nodes(arena).collect();
    let occurrences = an
        .consumed
        .borrow()
        .iter()
        .map(|c| {
            let at = arena.loc(c.node);
            Occurrence {
                node: c.node,
                destination: c.element.as_ref().map(|e| e.index),
                field: c.field,
                index: c.index,
                path: c.path.clone(),
                callable: callable.get(&c.node).copied().unwrap_or(u32::MAX),
                disposition: label(&c.disposition),
                reason: c.why.as_ref().map(super::survey::unsupported),
                program: c.program,
                lowered: c.lowered.as_ref().map(|l| LoweredRecord {
                    src: l.src.clone(),
                    guards: l.guards.clone(),
                    literal: l.literal.clone(),
                }),
                file: at.file,
                line: at.line,
            }
        })
        .collect();
    let unused = an
        .unused
        .borrow()
        .iter()
        .map(|(&c, u)| {
            (
                c,
                match u {
                    Unused::Dropped => "dropped",
                    Unused::FoldedFalse => "folded",
                    Unused::Removed => "removed",
                    Unused::Inert => "inert",
                },
            )
        })
        .collect();
    LAST.with(|l| {
        let mut l = l.borrow_mut();
        l.occurrences = occurrences;
        l.unused = unused;
    });
}

pub(crate) fn record_items(items: &BTreeMap<i32, bool>) {
    if RECORDING.with(Cell::get) {
        LAST.with(|l| l.borrow_mut().items.clone_from(items));
    }
}

fn label(d: &Disposition) -> &'static str {
    match d {
        Disposition::Lowered => "lowered",
        Disposition::Compiled => "compiled",
        Disposition::Replaced(_) => "replaced",
        Disposition::Runtime => "runtime",
        Disposition::Refused => "refused",
        Disposition::ClassifiedOnly => "classified only",
        Disposition::Captured => "captured",
        Disposition::Inert => "inert",
        Disposition::NeverAnalysed => "never analysed",
    }
}

pub(super) fn recording<T>(f: impl FnOnce() -> T) -> (T, Recorded) {
    RECORDING.with(|r| r.set(true));
    LAST.with(|l| *l.borrow_mut() = Recorded::default());
    let (out, destinations) = crate::import::ledger::recording(f);
    RECORDING.with(|r| r.set(false));
    let mut rec = LAST.with(RefCell::take);
    rec.destinations = destinations;
    (out, rec)
}

pub(super) fn keeping<T>(f: impl FnOnce() -> T) -> (T, Option<Kept>) {
    WANT.with(|w| w.set(true));
    KEPT.with(|k| k.borrow_mut().take());
    let out = f();
    WANT.with(|w| w.set(false));
    (out, KEPT.with(|k| k.borrow_mut().take()))
}

#[derive(Clone, Debug, PartialEq)]
pub enum Called {
    Value(Value),
    Error,
    Unavailable,
    Unanswered(&'static str),
    Budget,
}

#[derive(Default)]
pub(crate) struct Frame {
    fields: Vec<i32>,
    timers: Vec<i32>,
    state_us: i64,
    perturb: BTreeMap<i32, i32>,
    deny: BTreeSet<i32>,
    no_score: bool,
    allowed: Option<Vec<bool>>,
    cache: HashMap<String, Option<Program>>,
    observers: BTreeMap<u32, i64>,
}

impl Frame {
    fn eval(&mut self, src: &str, ty: Ty) -> Option<i32> {
        let p = self
            .cache
            .entry(src.to_owned())
            .or_insert_with(|| compile(src, &Scope::new(&PLAY), ty).ok())
            .as_ref()?;
        if let Some(allowed) = &self.allowed
            && !p.loads_only(&|slot| allowed.get(usize::from(slot)).copied().unwrap_or(false))
        {
            return None;
        }
        Some(p.eval(&State {
            fields: &self.fields,
            timers: &self.timers,
        }))
    }

    fn property(
        &mut self,
        sentinel: bool,
        guard: Option<&str>,
        src: &str,
        delta: i32,
    ) -> Option<Result<i32, ()>> {
        let read = if sentinel && self.no_score {
            Ok(i32::MIN)
        } else {
            self.guarded(guard, src)?
        };
        Some(read.map(|n| n.saturating_add(delta)))
    }

    fn timer_us(&self, id: i32) -> Option<i64> {
        if self.allowed.is_some() {
            return None;
        }
        match builtin_timer(id) {
            Some(slot) => {
                let ms = self.timers.get(slot).copied().unwrap_or(TIMER_OFF);
                Some(if ms == TIMER_OFF {
                    i64::MIN
                } else {
                    self.state_us
                        .saturating_sub(i64::from(ms).saturating_mul(1_000))
                })
            }
            None if id == 0 => Some(i64::MIN),
            None => None,
        }
    }

    fn guarded(&mut self, guard: Option<&str>, src: &str) -> Option<Result<i32, ()>> {
        if let Some(g) = guard
            && self.eval(g, Ty::Bool)? == 0
        {
            return Some(Err(()));
        }
        Some(Ok(self.eval(src, Ty::Int)?))
    }
}

pub struct ReferenceVm {
    functions: Vec<Function>,
    by_ptr: HashMap<usize, u32>,
    skin: Value,
    pass: Arc<Pass>,
    lua: Lua,
}

impl std::fmt::Debug for ReferenceVm {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ReferenceVm")
            .field("functions", &self.functions.len())
            .finish_non_exhaustive()
    }
}

impl ReferenceVm {
    pub(super) fn new(kept: Kept) -> Self {
        let Kept {
            lua,
            pass,
            functions,
            #[cfg(feature = "dev-tools")]
                open: _,
        } = kept;
        pass.enter_runtime(ScreenKind::Play);
        *pass.replay.borrow_mut() = Some(Frame::default());
        let skin = lua.named_registry_value(SKIN_KEY).unwrap_or(Value::Nil);
        let by_ptr = (0_u32..)
            .zip(&functions)
            .map(|(c, f)| (f.to_pointer().addr(), c))
            .collect();
        Self {
            functions,
            by_ptr,
            skin,
            pass,
            lua,
        }
    }

    #[must_use]
    pub fn lua(&self) -> &Lua {
        &self.lua
    }

    #[must_use]
    pub fn skin(&self) -> &Value {
        &self.skin
    }

    #[must_use]
    pub fn callable(&self, f: &Function) -> Option<u32> {
        self.by_ptr.get(&f.to_pointer().addr()).copied()
    }

    #[must_use]
    pub fn observer(&self, f: &Function) -> Option<(u32, Option<(String, u32)>)> {
        let n = self.pass.observer_of(f.to_pointer().addr())?;
        let sites = self.observers().sites;
        let at = usize::try_from(n)
            .ok()
            .and_then(|i| sites.get(i))
            .cloned()
            .flatten();
        Some((n, at))
    }

    #[must_use]
    pub fn observers(&self) -> Observers {
        Observers {
            sites: self
                .pass
                .observer_sites()
                .into_iter()
                .map(|at| at.map(|l| (format!("@{}", l.file), l.line)))
                .collect(),
            starts: self
                .pass
                .replay
                .borrow()
                .as_ref()
                .map(|f| f.observers.clone())
                .unwrap_or_default(),
        }
    }

    pub fn carry(&self, o: &Observers) -> Result<(), String> {
        if self.observers().sites != o.sites {
            return Err("its observers differ from the previous reference's".to_owned());
        }
        if let Some(f) = self.pass.replay.borrow_mut().as_mut() {
            f.observers.clone_from(&o.starts);
        }
        Ok(())
    }

    pub fn perturb(&self, id: i32, delta: i32) {
        if let Some(f) = self.pass.replay.borrow_mut().as_mut() {
            f.perturb.insert(id, delta);
        }
    }

    pub fn set_frame(&self, fields: &[i32], timers: &[i32], state_us: i64) {
        self.set_play(fields, timers, state_us, None);
    }

    pub fn set_play(
        &self,
        fields: &[i32],
        timers: &[i32],
        state_us: i64,
        score: Option<Option<[i32; 3]>>,
    ) {
        if let Some(f) = self.pass.replay.borrow_mut().as_mut() {
            f.fields.clear();
            f.fields.extend_from_slice(fields);
            f.timers.clear();
            f.timers.extend_from_slice(timers);
            f.state_us = state_us;
            f.allowed = None;
            f.no_score = matches!(score, Some(None));
            if let Some(Some(s)) = score {
                for (slot, v) in SCORE_SLOTS.into_iter().zip(s) {
                    if let Some(cell) = f.fields.get_mut(usize::from(slot)) {
                        *cell = v;
                    }
                }
            }
        }
    }

    pub fn set_outside(&self, fields: &[i32], allowed: &[bool], state_us: i64) {
        if let Some(f) = self.pass.replay.borrow_mut().as_mut() {
            f.fields.clear();
            f.fields.extend_from_slice(fields);
            f.timers.clear();
            f.state_us = state_us;
            f.allowed = Some(allowed.to_vec());
            f.no_score = false;
        }
    }

    pub fn deny(&self, id: i32) {
        if let Some(f) = self.pass.replay.borrow_mut().as_mut() {
            f.deny.insert(id);
        }
    }

    pub fn call(&self, f: &Function) -> Called {
        self.pass
            .ledger
            .begin_frame(super::runtime::FrameBudget::Wall(REFERENCE_CALL_TIME));
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| f.call::<Value>(())));
        let out = match r {
            Ok(Ok(v)) => Called::Value(v),
            Ok(Err(e)) => self.why(&e),
            Err(_) => Called::Unanswered("panic"),
        };
        self.pass.ledger.clear_fault();
        let _ = self.pass.ledger.take_stop();
        out
    }

    fn why(&self, e: &mlua::Error) -> Called {
        if matches!(e, mlua::Error::MemoryError(_)) {
            return Called::Budget;
        }
        if !self.pass.ledger.faulted() {
            return Called::Error;
        }
        match self.pass.ledger.peek_why() {
            Some(LuaWhy::Unavailable { .. }) => Called::Unavailable,
            Some(LuaWhy::Limit(_) | LuaWhy::Cancelled) => Called::Budget,
            Some(LuaWhy::LiveState { api }) => Called::Unanswered(api_name(api)),
            _ => Called::Unanswered("host"),
        }
    }

    #[must_use]
    pub fn number_property(&self, id: i32) -> PropValue {
        self.int_prop(int_in(ScreenKind::Play, id), Some(id))
    }

    #[must_use]
    pub fn named_number_property(&self, name: &str) -> Option<PropValue> {
        let p = crate::import::int_named(ScreenKind::Play, name)?;
        Some(self.int_prop(p.0, p.1))
    }

    fn int_prop(&self, p: IntProp, id: Option<i32>) -> PropValue {
        let IntProp::Shown(v) = p else {
            return match p {
                IntProp::Null => PropValue::Null,
                _ => PropValue::Unsupported,
            };
        };
        let mut g = self.pass.replay.borrow_mut();
        let Some(f) = g.as_mut() else {
            return PropValue::Unsupported;
        };
        let delta = id.and_then(|i| f.perturb.get(&i)).copied().unwrap_or(0);
        match f.property(v.pre_judgment(), v.availability(), v.expr(), delta) {
            Some(Ok(n)) => PropValue::Value(n),
            Some(Err(())) => PropValue::Unavailable,
            None => PropValue::Unsupported,
        }
    }

    #[must_use]
    pub fn timer(&self, id: i32) -> Option<i64> {
        self.pass.replay.borrow().as_ref()?.timer_us(id)
    }

    #[must_use]
    pub fn state_us(&self) -> Option<i64> {
        Some(self.pass.replay.borrow().as_ref()?.state_us)
    }

    /// Image-index property `id` (an image group's or an image set's
    /// `ref`) on the frame: `None` when the mapping has no value for it;
    /// a property the factory does not know selects 0, as the source's
    /// null `ref` does (`SkinImage.java:123-125`).
    #[must_use]
    pub fn index_property(&self, id: i32) -> Option<i32> {
        let p = index_in(ScreenKind::Play, id);
        let src = p.selector()?;
        let mut g = self.pass.replay.borrow_mut();
        g.as_mut()?.eval(src, Ty::Int)
    }

    #[must_use]
    pub fn condition(&self, op: i32, items: &BTreeMap<i32, bool>) -> Option<bool> {
        match ops::numeric_in(ScreenKind::Play, op, items, self.pass.bga()) {
            Cond::Fold(b) => Some(b),
            Cond::Expr { src, .. } => {
                let mut g = self.pass.replay.borrow_mut();
                g.as_mut()?.eval(&src, Ty::Bool).map(|v| v != 0)
            }
            Cond::Unsupported(_) => None,
            Cond::Undefined(_) => Some(false),
        }
    }

    #[must_use]
    pub fn named_condition(&self, name: &str) -> Option<bool> {
        match ops::named_in(ScreenKind::Play, name, self.pass.bga())? {
            Cond::Fold(b) => Some(b),
            Cond::Expr { src, .. } => {
                let mut g = self.pass.replay.borrow_mut();
                g.as_mut()?.eval(&src, Ty::Bool).map(|v| v != 0)
            }
            Cond::Unsupported(_) | Cond::Undefined(_) => None,
        }
    }

    #[must_use]
    pub fn condition_id(name: &str) -> Option<i32> {
        ops::named_id(name.trim_start_matches('!'))
    }

    #[must_use]
    pub fn is_property(op: i32) -> bool {
        i32::try_from(op.unsigned_abs()).is_ok_and(ops::is_builtin)
    }

    #[must_use]
    pub fn is_static(op: i32) -> bool {
        i32::try_from(op.unsigned_abs()).is_ok_and(|id| STATIC_IN_PLAY.binary_search(&id).is_ok())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PropValue {
    Null,
    Unsupported,
    Unavailable,
    Value(i32),
}

const REFERENCE_CALL_TIME: std::time::Duration = std::time::Duration::from_secs(10);

/// Static in play (`BooleanPropertyFactory.java` at `0.8.9`): `TYPE_STATIC_ALL`,
/// `TYPE_STATIC_WITHOUT_MUSICSELECT`, song-data, trophy and course-stage entries.
const STATIC_IN_PLAY: &[i32] = &[
    40, 41, 50, 51, 118, 119, 121, 125, 126, 127, 128, 129, 130, 131, 150, 151, 152, 153, 154, 155,
    160, 161, 162, 163, 164, 170, 171, 172, 173, 174, 175, 176, 177, 178, 179, 180, 181, 182, 183,
    184, 190, 191, 192, 193, 194, 195, 280, 281, 282, 283, 289, 290, 1008, 1128, 1129, 1130, 1131,
    1160, 1161, 1177,
];

fn api_name(api: u16) -> &'static str {
    HOST_APIS.get(usize::from(api)).map_or("host", |&(_, n)| n)
}

fn arg(args: &MultiValue) -> Option<i64> {
    match args.front() {
        Some(Value::Integer(n)) => Some(*n),
        Some(Value::Number(f)) if f.fract() == 0.0 && f.abs() < 9.0e15 =>
        {
            #[expect(clippy::cast_possible_truncation, reason = "integral and within i64")]
            Some(*f as i64)
        }
        _ => None,
    }
}

pub(super) fn answer(
    lua: &Lua,
    pass: &Pass,
    api: u16,
    args: &MultiValue,
) -> Option<mlua::Result<Value>> {
    let mut g = pass.replay.borrow_mut();
    let f = g.as_mut()?;
    let name = api_name(api);
    let unanswered = || pass.ledger.fail_lua(lua, LuaWhy::LiveState { api });
    let unavailable = |id: i64| {
        pass.ledger.fail_lua(
            lua,
            LuaWhy::Unavailable {
                api,
                id: i32::try_from(id).unwrap_or(i32::MAX),
            },
        )
    };
    let int = |f: &mut Frame, guard: Option<&str>, src: &str, id: i64, delta: i32| match f
        .guarded(guard, src)
    {
        Some(Ok(n)) => Ok(Value::Number(f64::from(n.saturating_add(delta)))),
        Some(Err(())) => Err(unavailable(id)),
        None => Err(unanswered()),
    };
    Some(match name {
        "number" => {
            let Some(id) = arg(args) else {
                return Some(Err(unanswered()));
            };
            let n = i32::try_from(id).unwrap_or(i32::MAX);
            if f.deny.contains(&n) {
                return Some(Err(unanswered()));
            }
            match int_in(ScreenKind::Play, n) {
                IntProp::Shown(v) => {
                    let delta = f.perturb.get(&n).copied().unwrap_or(0);
                    match f.property(v.pre_judgment(), v.availability(), v.expr(), delta) {
                        Some(Ok(n)) => Ok(Value::Number(f64::from(n))),
                        Some(Err(())) => Err(unavailable(id)),
                        None => Err(unanswered()),
                    }
                }
                _ => Err(unanswered()),
            }
        }
        "judge" => {
            let Some(n) = arg(args) else {
                return Some(Err(unanswered()));
            };
            match judge_count(n) {
                Some(v) => int(f, v.availability(), v.expr(), n, 0),
                None => Ok(Value::Number(0.0)),
            }
        }
        // The best's rate as the source's score data holds it,
        // `(float) B / (n * 2)` (`ScoreDataProperty.java:161` at `0.8.9`),
        // from the frame's best and target count: `NaN` or infinite with no
        // target, as Java's `float` division gives.
        "float_number" if arg(args) == Some(113) => {
            match (f.guarded(None, "best.ex"), f.guarded(None, "notes")) {
                (Some(Ok(b)), Some(Ok(n))) => {
                    #[expect(
                        clippy::cast_precision_loss,
                        reason = "Java's int to float conversion, as the source's"
                    )]
                    let rate = b as f32 / n.wrapping_mul(2) as f32;
                    Ok(Value::Number(f64::from(rate)))
                }
                _ => Err(unanswered()),
            }
        }
        "event_index" => match arg(args).and_then(|n| i32::try_from(n).ok()) {
            Some(id) if index_in(ScreenKind::Play, id) == IndexProp::FixHispeed => {
                match IndexProp::FixHispeed.selector() {
                    Some(src) => int(f, None, src, i64::from(id), 0),
                    None => Err(unanswered()),
                }
            }
            _ => Err(unanswered()),
        },
        "gauge_type" => match IndexProp::GaugeKind.selector() {
            Some(src) => int(f, Some("gauge.valid"), src, 0, 0),
            None => Err(unanswered()),
        },
        "option" => {
            let Some(id) = arg(args).and_then(|n| i32::try_from(n).ok()) else {
                return Some(Err(unanswered()));
            };
            match ops::numeric_in(ScreenKind::Play, id, &BTreeMap::new(), pass.bga()) {
                Cond::Fold(b) => Ok(Value::Boolean(b)),
                Cond::Undefined(_) => Ok(Value::Boolean(false)),
                Cond::Expr { src, .. } => match f.eval(&src, Ty::Bool) {
                    Some(v) => Ok(Value::Boolean(v != 0)),
                    None => Err(unanswered()),
                },
                Cond::Unsupported(_) => Err(unanswered()),
            }
        }
        "time" => {
            #[expect(clippy::cast_precision_loss, reason = "the source's double")]
            let t = f.state_us as f64;
            Ok(Value::Number(t))
        }
        "timer" => {
            let id = arg(args).and_then(|n| i32::try_from(n).ok());
            match id.and_then(|id| f.timer_us(id)) {
                Some(v) => {
                    #[expect(clippy::cast_precision_loss, reason = "the source's double")]
                    let v = v as f64;
                    Ok(Value::Number(v))
                }
                None => Err(unanswered()),
            }
        }
        _ => Err(unanswered()),
    })
}

pub(super) fn observed(lua: &Lua, pass: &Pass, n: u32) -> Option<mlua::Result<Value>> {
    let now = pass.replay.borrow().as_ref()?.state_us;
    let predicate = match pass.observer_predicate(lua, n) {
        Ok(Some(p)) => p,
        Ok(None) => {
            let why = LuaWhy::LiveState {
                api: super::host::OBSERVE,
            };
            return Some(Err(pass.ledger.fail_lua(lua, why)));
        }
        Err(e) => return Some(Err(e)),
    };
    let on = match predicate.call::<MultiValue>(()) {
        Ok(v) => !matches!(v.front(), None | Some(Value::Nil | Value::Boolean(false))),
        Err(e) => return Some(Err(e)),
    };
    let mut g = pass.replay.borrow_mut();
    let f = g.as_mut()?;
    let start = if on {
        Some(*f.observers.entry(n).or_insert(now))
    } else {
        f.observers.remove(&n);
        None
    };
    #[expect(clippy::cast_precision_loss, reason = "the source's double")]
    let v = start.unwrap_or(i64::MIN) as f64;
    Some(Ok(Value::Number(v)))
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Observers {
    sites: Vec<Option<(String, u32)>>,
    starts: BTreeMap<u32, i64>,
}

const SCORE_SLOTS: [u16; 3] = [
    skin_model::field::EX_SCORE,
    skin_model::field::RATE_CURRENT_BP,
    skin_model::field::RATE_WHOLE_BP,
];

fn builtin_timer(id: i32) -> Option<usize> {
    if id < 0 {
        return None;
    }
    match builtin(id) {
        Timer::Builtin(slot) => Some(usize::from(slot)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use skin_model::field;

    use super::Frame;

    #[test]
    fn score_properties_follow_the_score_data() {
        use crate::import::{IntProp, int_in};
        let ids = [71, 101, 102, 103, 115, 116, 155, 156];
        let read = |f: &mut Frame, id: i32| -> Option<i32> {
            let IntProp::Shown(v) = int_in(skin_model::ScreenKind::Play, id) else {
                return None;
            };
            f.property(v.pre_judgment(), v.availability(), v.expr(), 0)?
                .ok()
        };
        let mut f = Frame {
            fields: vec![0; field::COUNT],
            no_score: true,
            ..Frame::default()
        };
        for id in ids {
            let IntProp::Shown(v) = int_in(skin_model::ScreenKind::Play, id) else {
                panic!("{id} is mapped");
            };
            assert!(v.pre_judgment(), "{id}");
            assert_eq!(read(&mut f, id), Some(i32::MIN), "{id}");
        }
        f.no_score = false;
        for (slot, v) in super::SCORE_SLOTS.into_iter().zip([6, 10_000, 4_285]) {
            f.fields[usize::from(slot)] = v;
        }
        let got: Vec<Option<i32>> = ids.iter().map(|&id| read(&mut f, id)).collect();
        let want = [6, 6, 100, 0, 42, 85, 42, 85].map(Some);
        assert_eq!(got, want);
        f.no_score = true;
        assert_eq!(
            f.property(true, None, "ex_score", 1),
            Some(Ok(i32::MIN + 1))
        );
    }

    #[test]
    fn an_outside_guard_is_checked_as_its_value() {
        let mut f = Frame {
            fields: vec![0; field::COUNT],
            ..Frame::default()
        };
        f.fields[usize::from(field::POINT)] = 5;
        f.fields[usize::from(field::CHART_LEVEL_VALID)] = 1;
        let mut allowed = vec![false; field::COUNT];
        allowed[usize::from(field::POINT)] = true;
        f.allowed = Some(allowed);
        assert_eq!(f.guarded(None, "point"), Some(Ok(5)));
        assert_eq!(f.guarded(Some("chart.level_valid"), "point"), None);
        f.allowed = None;
        assert_eq!(f.guarded(Some("chart.level_valid"), "point"), Some(Ok(5)));
    }
}
