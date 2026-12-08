use std::collections::HashMap;
use std::rc::Rc;

use mlua::{Function, Lua, Table, Value};
use skin_model::FileId;

use super::callback::{self, Analysis, Captured, Instance};
use super::limits::MAX_CAPTURES;
use super::schema::{Pos, ROOT_SCHEMA};
use super::syntax::Ast;
use super::{LuaLimit, LuaWhy, Pass};
use crate::error::{ImportError, InputLimit, Loc};
use crate::limits::{MAX_DECODED_BYTES, MAX_DEPTH, MAX_NODES, MAX_STRING_BYTES};
use crate::tree::{
    Arena, Callable, CallableKind, KEYED, Kind, LuaScalar, LuaText, NONE, Node, Text,
};

struct Tags {
    ids: Table,
    readers: Table,
    libs: Table,
    marks: Table,
    proxies: Vec<(usize, u8, bool)>,
    config: Option<Table>,
    observers: Vec<(Function, Option<Loc>)>,
}

pub(crate) const CHECK_EVERY: usize = 4_096;

pub const MAX_CONVERTED_BYTES: u64 = MAX_NODES as u64
    * (size_of::<Node>() + size_of::<LuaScalar>() + size_of::<Callable>()) as u64
    + MAX_DECODED_BYTES;

#[cfg(feature = "dev-tools")]
pub(crate) const FIELDS: [&str; 34] = [
    "draw",
    "value",
    "timer",
    "op",
    "act",
    "event",
    "ref",
    "text",
    "id",
    "src",
    "x",
    "y",
    "w",
    "h",
    "a",
    "r",
    "g",
    "b",
    "angle",
    "loop",
    "blend",
    "isRefNum",
    "mouseRect",
    "customTimers",
    "customEvents",
    "songlist",
    "liston",
    "listoff",
    "level",
    "lamp",
    "playerlamp",
    "rivallamp",
    "trophy",
    "label",
];

#[cfg(feature = "dev-tools")]
pub(crate) fn callables(
    arena: &Arena,
) -> impl Iterator<Item = (u32, &'static str, CallableKind)> + '_ {
    let lua = arena.lua.as_deref();
    callback::callable_nodes(arena).filter_map(move |(id, i)| {
        let kind = lua?.callables.get(i as usize)?.kind;
        Some((id, field(arena, id), kind))
    })
}

#[cfg(feature = "dev-tools")]
pub(crate) fn field(arena: &Arena, id: u32) -> &'static str {
    let key: String = arena.key(id).map(Iterator::collect).unwrap_or_default();
    FIELDS
        .iter()
        .find(|f| **f == key)
        .copied()
        .unwrap_or("other")
}

pub(super) fn native(f: &Function) -> bool {
    let info = f.info();
    info.what == "C" || info.source.as_deref().is_some_and(|s| s.starts_with('='))
}

pub(super) fn convert(
    lua: &Lua,
    pass: &Pass,
    value: Value,
    entry: &FileId,
    modules: Vec<String>,
) -> Result<(Arena, u32, Vec<Function>), ImportError> {
    #[cfg(test)]
    super::tests::conversion_witness();
    let Value::Table(t) = value else {
        return Err(ImportError::Lua {
            at: Some(Loc {
                file: entry.name().to_owned(),
                line: 0,
                col: 0,
            }),
            why: LuaWhy::Returned,
        });
    };
    let tags = if pass.bridge.is_some() {
        let config = match lua.named_registry_value::<Value>(super::config::CONFIG) {
            Ok(Value::Table(t)) => Some(t),
            _ => None,
        };
        let r = (|| -> mlua::Result<Tags> {
            Ok(Tags {
                ids: lua.named_registry_value(super::sandbox::TAG_IDS)?,
                readers: lua.named_registry_value(super::sandbox::TAG_READERS)?,
                libs: lua.named_registry_value(super::sandbox::LIB_IDS)?,
                marks: lua.named_registry_value(super::sandbox::TAG_MARKS)?,
                proxies: super::host::proxies(lua)?,
                config,
                observers: pass.observers(lua)?,
            })
        })();
        Some(r.map_err(|e| ImportError::Lua {
            at: None,
            why: match e {
                mlua::Error::MemoryError(_) => LuaWhy::Limit(LuaLimit::Memory),
                _ => LuaWhy::Error,
            },
        })?)
    } else {
        None
    };
    let mut c = Conv {
        pass,
        tags,
        instance_of: HashMap::new(),
        pending: Vec::new(),
        table_of: HashMap::new(),
        shapes: HashMap::new(),
        module_index: (0_u16..)
            .zip(&modules)
            .map(|(i, m)| (m.as_str(), i))
            .collect(),
        analysis: Analysis::with_cancel(pass.ledger.cancel(), pass.facts),
        entry: entry.name(),
        nodes: Vec::new(),
        bytes: Vec::new(),
        values: Vec::new(),
        callables: Vec::new(),
        callback_nodes: Vec::new(),
        functions: Vec::new(),
        seen: HashMap::new(),
        path: Vec::new(),
        decoded: 0,
        retained: 0,
    };
    let top = c.table(&t, None, 1, Pos::Class(&ROOT_SCHEMA))?;
    let clock = super::clock::Phase::Graph;
    c.analysis
        .clock
        .enter(clock, None)
        .map_err(|w| c.fatal(w))?;
    let r = c.capture();
    let left = c.analysis.clock.leave();
    r?;
    left.map_err(|w| c.fatal(w))?;
    #[cfg(test)]
    super::tests::converted_witness();
    let configured = c.tags.is_some();
    let Conv {
        nodes,
        bytes,
        values,
        callables,
        callback_nodes,
        functions,
        mut analysis,
        ..
    } = c;
    let analysis = configured.then(|| {
        analysis.files = std::mem::take(&mut *pass.files.borrow_mut());
        Box::new(analysis)
    });
    let name = entry.name().to_owned();
    let dir = name
        .rsplit_once('/')
        .map_or(String::new(), |(d, _)| d.to_owned());
    let mut arena = Arena::new();
    arena.nodes = nodes;
    arena.files.push(Text {
        name,
        dir,
        bytes: bytes.into_boxed_slice(),
    });
    arena.lua = Some(Box::new(LuaText {
        values,
        modules,
        callables,
        callback_nodes,
        analysis,
        kept: None,
    }));
    Ok((arena, top, functions))
}

type Span = (u32, u32);

#[derive(Clone, Debug)]
enum Shape {
    Empty,
    Array(usize),
    Object(Rc<[Vec<u8>]>),
    Mixed(Rc<[Vec<u8>]>),
}

#[derive(Clone, Copy, Debug, Default)]
struct Summary {
    unread: bool,
    meta: bool,
}
struct Conv<'a> {
    pass: &'a Pass,
    tags: Option<Tags>,
    instance_of: HashMap<usize, u32>,
    pending: Vec<(u32, Function)>,
    table_of: HashMap<usize, u32>,
    shapes: HashMap<usize, (Shape, Summary)>,
    module_index: HashMap<&'a str, u16>,
    analysis: Analysis,
    entry: &'a str,
    nodes: Vec<Node>,
    bytes: Vec<u8>,
    values: Vec<LuaScalar>,
    callables: Vec<Callable>,
    callback_nodes: Vec<u32>,
    functions: Vec<Function>,
    seen: HashMap<usize, u32>,
    path: Vec<usize>,
    decoded: u64,
    retained: u64,
}

impl Conv<'_> {
    fn here(&self) -> Loc {
        Loc {
            file: self.entry.to_owned(),
            line: 0,
            col: u32::try_from(self.nodes.len().saturating_add(1)).unwrap_or(u32::MAX),
        }
    }

    fn lua(&self, why: LuaWhy) -> ImportError {
        ImportError::Lua {
            at: Some(self.here()),
            why,
        }
    }

    fn mlua(&self, e: &mlua::Error) -> ImportError {
        match e {
            mlua::Error::MemoryError(_) => self.lua(LuaWhy::Limit(super::LuaLimit::Memory)),
            _ => self.lua(LuaWhy::Key),
        }
    }

    fn input(&self, limit: InputLimit) -> ImportError {
        ImportError::Input {
            at: Some(self.here()),
            limit,
        }
    }

    fn text(&mut self, s: &[u8]) -> Result<(u32, u32), ImportError> {
        if s.len() > MAX_STRING_BYTES {
            return Err(self.input(InputLimit::StringBytes));
        }
        let len = u64::try_from(s.len()).unwrap_or(u64::MAX);
        if self.decoded.saturating_add(len) > MAX_DECODED_BYTES {
            return Err(self.input(InputLimit::DecodedBytes));
        }
        if std::str::from_utf8(s).is_err() {
            return Err(self.lua(LuaWhy::NotUtf8));
        }
        self.decoded += len;
        let start =
            u32::try_from(self.bytes.len()).map_err(|_| self.input(InputLimit::DecodedBytes))?;
        self.bytes.extend_from_slice(s);
        let end =
            u32::try_from(self.bytes.len()).map_err(|_| self.input(InputLimit::DecodedBytes))?;
        Ok((start, end))
    }

    fn node(&mut self, kind: Kind, key: Option<(u32, u32)>, end: u32) -> Result<u32, ImportError> {
        if self.nodes.len() >= MAX_NODES {
            return Err(self.input(InputLimit::Nodes));
        }
        if self.nodes.len().is_multiple_of(CHECK_EVERY) && self.pass.ledger.cancelled() {
            return Err(self.lua(LuaWhy::Cancelled));
        }
        let id = u32::try_from(self.nodes.len()).map_err(|_| self.input(InputLimit::Nodes))?;
        let (key_start, key_end) = key.unwrap_or((0, 0));
        self.nodes.push(Node {
            start: id,
            end,
            key_start,
            key_end,
            first_child: NONE,
            next_sibling: NONE,
            file: 0,
            kind,
            flags: if key.is_some() { KEYED } else { 0 },
        });
        Ok(id)
    }

    fn scalar(&mut self, v: LuaScalar, key: Option<(u32, u32)>) -> Result<u32, ImportError> {
        let index = u32::try_from(self.values.len()).map_err(|_| self.input(InputLimit::Nodes))?;
        let id = self.node(Kind::Lua, key, index)?;
        self.values.push(v);
        Ok(id)
    }

    fn value(
        &mut self,
        v: &Value,
        span: Option<Span>,
        depth: u32,
        pos: Pos,
    ) -> Result<u32, ImportError> {
        match v {
            Value::Table(t) => self.table(t, span, depth, pos),
            Value::Boolean(b) => self.scalar(LuaScalar::Bool(*b), span),
            Value::Integer(n) => self.scalar(LuaScalar::Int(*n), span),
            Value::Number(n) => self.scalar(LuaScalar::Float(*n), span),
            Value::String(s) => {
                let (start, end) = self.text(&s.as_bytes())?;
                let id = self.scalar(LuaScalar::Str { start, end }, span)?;
                if let Pos::Prop(ser) = pos
                    && self.tags.is_some()
                {
                    self.script(id, ser, (start, end))?;
                }
                Ok(id)
            }
            Value::Function(f) => {
                let addr = f.to_pointer().addr();
                let index = match self.seen.get(&addr) {
                    Some(&i) => i,
                    None => {
                        let callable = self.callable(f, addr)?;
                        let i = u32::try_from(self.callables.len())
                            .map_err(|_| self.input(InputLimit::Nodes))?;
                        self.callables.push(callable);
                        self.functions.push(f.clone());
                        self.seen.insert(addr, i);
                        i
                    }
                };
                let id = self.scalar(LuaScalar::Callable(index), span)?;
                if matches!(pos, Pos::Prop(_)) {
                    self.root(index, f)?;
                    self.callback_nodes.push(id);
                }
                Ok(id)
            }
            _ => Err(self.lua(LuaWhy::Value)),
        }
    }

    fn root(&mut self, i: u32, f: &Function) -> Result<(), ImportError> {
        let Some(&c) = self.callables.get(i as usize) else {
            return Ok(());
        };
        if c.root {
            return Ok(());
        }
        let instance = match c.kind {
            CallableKind::Lua => self.tagged(f)?.unwrap_or(NONE),
            CallableKind::Observer { observer, .. } => {
                match self.observer(observer).map(|(p, _)| p.clone()) {
                    Some(p) => self.tagged(&p)?.unwrap_or(NONE),
                    None => NONE,
                }
            }
            CallableKind::Host(_) | CallableKind::Library => NONE,
        };
        if let Some(c) = self.callables.get_mut(i as usize) {
            c.root = true;
            c.instance = instance;
        }
        Ok(())
    }

    fn script(
        &mut self,
        id: u32,
        ser: super::schema::Serializer,
        (start, end): Span,
    ) -> Result<(), ImportError> {
        let len = u64::from(end.saturating_sub(start));
        self.analysis
            .charge(len.saturating_add(1))
            .map_err(|w| self.fatal(w))?;
        let name = self
            .bytes
            .get(start as usize..end as usize)
            .and_then(|b| std::str::from_utf8(b).ok())
            .unwrap_or_default();
        if !ser.resolves(name) {
            #[cfg(any(test, feature = "dev-tools"))]
            {
                self.analysis.scripts = self.analysis.scripts.saturating_add(1);
            }
            self.open(id, super::Unsupported::Construct("a script"));
        }
        Ok(())
    }

    fn open(&mut self, id: u32, why: super::Unsupported) {
        if self.analysis.open.get().is_none() {
            self.analysis.open.set(Some(callback::Open {
                site: callback::Site::Node(id),
                why,
            }));
        }
    }

    fn callable(&mut self, f: &mlua::Function, addr: usize) -> Result<Callable, ImportError> {
        if let Some(observer) = self.pass.observer_of(addr) {
            let at = self.observer(observer).and_then(|(_, at)| at.as_ref());
            return Ok(Callable {
                module: at.and_then(|l| self.module_index.get(l.file.as_str()).copied()),
                line: at.map_or(0, |l| l.line),
                kind: CallableKind::Observer {
                    api: super::host::OBSERVE,
                    observer,
                },
                instance: NONE,
                root: false,
            });
        }
        if let Some(api) = self.pass.host_api_of(addr) {
            return Ok(Callable {
                module: None,
                line: 0,
                kind: CallableKind::Host(api),
                instance: NONE,
                root: false,
            });
        }
        if native(f) {
            return Ok(Callable {
                module: None,
                line: 0,
                kind: CallableKind::Library,
                instance: NONE,
                root: false,
            });
        }
        let info = f.info();
        let source = info.source.as_deref().and_then(|s| s.strip_prefix('@'));
        if let Some(s) = source {
            let len = u64::try_from(s.len()).unwrap_or(u64::MAX);
            self.analysis.charge(len).map_err(|w| self.fatal(w))?;
        }
        let module = source.and_then(|s| self.module_index.get(s).copied());
        Ok(Callable {
            module,
            line: info
                .line_defined
                .and_then(|l| u32::try_from(l).ok())
                .unwrap_or(0),
            kind: CallableKind::Lua,
            instance: NONE,
            root: false,
        })
    }

    fn observer(&self, n: u32) -> Option<&(Function, Option<Loc>)> {
        self.tags.as_ref()?.observers.get(n as usize)
    }

    fn poll(&self, seen: usize) -> Result<(), ImportError> {
        if seen.is_multiple_of(CHECK_EVERY) && seen > 0 && self.pass.ledger.cancelled() {
            return Err(self.lua(LuaWhy::Cancelled));
        }
        Ok(())
    }

    fn charge(&self) -> Result<(), ImportError> {
        let n = self.pass.ledger.counts().captures;
        if n >= MAX_CAPTURES {
            return Err(self.lua(LuaWhy::Limit(LuaLimit::Captures)));
        }
        self.pass.ledger.update(|c| c.captures = n + 1);
        Ok(())
    }

    fn tagged(&mut self, f: &Function) -> Result<Option<u32>, ImportError> {
        let Some(tags) = &self.tags else {
            return Ok(None);
        };
        let addr = f.to_pointer().addr();
        if let Some(&i) = self.instance_of.get(&addr) {
            return Ok(Some(i));
        }
        let id = match tags.ids.raw_get::<Value>(f.clone()) {
            Ok(Value::Integer(id)) => id,
            Ok(_) => return Ok(None),
            Err(e) => return Err(self.mlua(&e)),
        };
        self.charge()?;
        let (file, func) = (u16::try_from(id >> 32), u32::try_from(id & 0xffff_ffff));
        let (Ok(file), Ok(func)) = (file, func) else {
            return Ok(None);
        };
        let i = u32::try_from(self.analysis.instances.len())
            .map_err(|_| self.lua(LuaWhy::Limit(LuaLimit::Captures)))?;
        self.analysis.instances.push(Instance {
            file,
            func,
            values: None,
        });
        self.instance_of.insert(addr, i);
        self.pending.push((i, f.clone()));
        Ok(Some(i))
    }

    fn capture(&mut self) -> Result<(), ImportError> {
        #[cfg(test)]
        super::tests::capturing(true);
        let r = self.capture_pending();
        #[cfg(test)]
        super::tests::capturing(false);
        r?;
        self.reached();
        self.marks()
    }

    fn marks(&mut self) -> Result<(), ImportError> {
        let Some(tags) = &self.tags else {
            return Ok(());
        };
        self.analysis.module_intact = tags
            .proxies
            .iter()
            .any(|&(_, m, intact)| m == callback::MAIN_STATE && intact);
        let marks = tags.marks.clone();
        for (seen, pair) in marks.pairs::<Value, Value>().enumerate() {
            self.poll(seen)?;
            let (k, v) = pair.map_err(|e| self.mlua(&e))?;
            #[cfg(test)]
            let before = {
                if super::tests::fail_at("mark copy") {
                    self.pass.ledger.update(|c| c.captures = MAX_CAPTURES);
                }
                self.pass.ledger.counts().captures
            };
            self.charge()?;
            #[cfg(test)]
            {
                let after = self.pass.ledger.counts().captures;
                super::tests::site_charged("mark copy", after.saturating_sub(before));
                super::tests::site_did("mark copy");
            }
            if let (Value::Integer(k), Value::Boolean(v)) = (k, v) {
                self.analysis.marks.insert(k.cast_unsigned(), v);
            }
        }
        Ok(())
    }

    fn reached(&mut self) {
        for (addr, &i) in &self.seen {
            if let Some(c) = self.callables.get_mut(i as usize)
                && !c.root
                && let Some(&inst) = self.instance_of.get(addr)
            {
                c.instance = inst;
            }
        }
    }

    fn capture_pending(&mut self) -> Result<(), ImportError> {
        while let Some((i, f)) = self.pending.pop() {
            if self.pass.ledger.cancelled() {
                return Err(self.lua(LuaWhy::Cancelled));
            }
            let Some(tags) = &self.tags else {
                return Ok(());
            };
            let reader = match tags.readers.raw_get::<Value>(f) {
                Ok(Value::Function(r)) => r,
                Ok(_) => continue,
                Err(e) => return Err(self.mlua(&e)),
            };
            let values = reader
                .call::<mlua::MultiValue>(())
                .map_err(|e| self.mlua(&e))?
                .into_vec();
            let Some(inst) = self.analysis.instances.get(i as usize).copied() else {
                continue;
            };
            let pass = self.pass;
            let files = pass.files.borrow();
            let Some(ast) = files.get(usize::from(inst.file)).map(|f| &f.ast) else {
                continue;
            };
            let Some(func) = ast.func(inst.func) else {
                continue;
            };
            for (k, &up) in (0_u32..).zip(ast.list(func.upvalues)) {
                self.analysis
                    .slots
                    .entry((inst.file, inst.func, up))
                    .or_insert(k);
            }
            let start = u32::try_from(self.analysis.captured.len())
                .map_err(|_| self.lua(LuaWhy::Limit(LuaLimit::Captures)))?;
            let mut n = 0_u32;
            for v in &values {
                self.charge()?;
                let c = self.captured(v)?;
                self.analysis.captured.push(c);
                n += 1;
            }
            if let Some(x) = self.analysis.instances.get_mut(i as usize) {
                x.values = Some((start, n));
            }
            self.paths(ast, inst, &values)?;
        }
        Ok(())
    }

    fn paths(&mut self, ast: &Ast, inst: Instance, values: &[Value]) -> Result<(), ImportError> {
        let Some(func) = ast.func(inst.func) else {
            return Ok(());
        };
        let paths = ast.paths(func);
        let mut at: Vec<Option<(Table, u32)>> = Vec::with_capacity(paths.len());
        for p in paths {
            self.analysis.charge(1).map_err(|w| self.fatal(w))?;
            let from = if p.parent == super::syntax::NONE {
                let k = self
                    .analysis
                    .slots
                    .get(&(inst.file, inst.func, p.root))
                    .copied();
                match k.and_then(|k| values.get(k as usize)) {
                    Some(Value::Table(t)) => self
                        .table_of
                        .get(&t.to_pointer().addr())
                        .map(|&id| (t.clone(), id)),
                    _ => None,
                }
            } else {
                at.get(p.parent as usize).cloned().flatten()
            };
            let Some((t, id)) = from else {
                at.push(None);
                continue;
            };
            let key = ast.str(p.key);
            self.charge_hash(key)?;
            let known = self
                .analysis
                .names
                .get(key)
                .and_then(|k| self.analysis.tables.get(id as usize)?.get(k))
                .copied();
            if known.is_none() {
                self.charge()?;
            }
            let v: Value = t
                .raw_get(mlua::BString::from(key))
                .map_err(|e| self.mlua(&e))?;
            let c = match known {
                Some(c) => c,
                None => {
                    let k = self.intern(key)?;
                    let c = self.captured(&v)?;
                    if let Some(m) = self.analysis.tables.get_mut(id as usize) {
                        m.insert(k, c);
                    }
                    c
                }
            };
            at.push(match (c, v) {
                (Captured::Table { id, .. }, Value::Table(t)) => Some((t, id)),
                _ => None,
            });
        }
        Ok(())
    }

    fn captured(&mut self, v: &Value) -> Result<Captured, ImportError> {
        Ok(match v {
            Value::Nil => Captured::Nil,
            Value::Boolean(b) => Captured::Bool(*b),
            Value::Integer(i) => Captured::Int(*i),
            Value::Number(x) => Captured::Float(x.to_bits()),
            Value::String(s) => {
                let s = s.as_bytes();
                if s.len() > MAX_STRING_BYTES {
                    Captured::Other
                } else {
                    Captured::Str(self.intern(&s)?)
                }
            }
            Value::Function(g) => {
                if let Some(api) = self.pass.host_api_of(g.to_pointer().addr()) {
                    Captured::Host(api)
                } else if let Some(lib) = self.lib(g)? {
                    Captured::Lib(lib)
                } else {
                    match self.tagged(g)? {
                        Some(j) => Captured::Closure(j),
                        None => Captured::Other,
                    }
                }
            }
            Value::Table(t) => {
                let addr = t.to_pointer().addr();
                let proxy = self
                    .tags
                    .as_ref()
                    .and_then(|tags| tags.proxies.iter().find(|p| p.0 == addr).copied());
                match proxy {
                    Some((_, m, true)) => Captured::Module(m),
                    Some(_) => Captured::Other,
                    None => Captured::Table {
                        id: self.table_id(t)?,
                        meta: t.metatable().is_some(),
                    },
                }
            }
            _ => Captured::Other,
        })
    }

    fn lib(&self, g: &Function) -> Result<Option<u16>, ImportError> {
        let Some(tags) = &self.tags else {
            return Ok(None);
        };
        match tags.libs.raw_get::<Value>(g.clone()) {
            Ok(Value::Integer(i)) => Ok(u16::try_from(i).ok()),
            Ok(_) => Ok(None),
            Err(e) => Err(self.mlua(&e)),
        }
    }

    fn table_id(&mut self, t: &Table) -> Result<u32, ImportError> {
        let addr = t.to_pointer().addr();
        if let Some(&id) = self.table_of.get(&addr) {
            return Ok(id);
        }
        self.charge()?;
        let id = u32::try_from(self.analysis.tables.len())
            .map_err(|_| self.lua(LuaWhy::Limit(LuaLimit::Captures)))?;
        self.analysis.tables.push(HashMap::new());
        self.table_of.insert(addr, id);
        let config = self.tags.as_ref().and_then(|tags| tags.config.as_ref());
        if config.is_some_and(|c| c.to_pointer() == t.to_pointer()) {
            self.analysis.config = Some(id);
        }
        Ok(id)
    }

    fn charge_hash(&self, s: &[u8]) -> Result<(), ImportError> {
        let len = u64::try_from(s.len()).unwrap_or(u64::MAX);
        self.analysis.charge(len).map_err(|w| self.fatal(w))
    }

    fn intern(&mut self, s: &[u8]) -> Result<u32, ImportError> {
        self.charge_hash(s)?;
        let len = u64::try_from(s.len()).unwrap_or(u64::MAX);
        if let Some(&id) = self.analysis.names.get(s) {
            return Ok(id);
        }
        self.retain(len)?;
        let id = u32::try_from(self.analysis.names.len())
            .map_err(|_| self.lua(LuaWhy::Limit(LuaLimit::Captures)))?;
        self.analysis.names.insert(Box::from(s), id);
        Ok(id)
    }

    fn retain(&mut self, len: u64) -> Result<(), ImportError> {
        if self.retained.saturating_add(len) > MAX_DECODED_BYTES {
            return Err(self.input(InputLimit::DecodedBytes));
        }
        self.retained += len;
        Ok(())
    }

    fn fatal(&self, why: super::Unsupported) -> ImportError {
        let lua = callback::fatal(why).unwrap_or(LuaWhy::Limit(LuaLimit::AnalysisWork));
        if why == callback::TOO_LONG {
            return ImportError::Lua { at: None, why: lua };
        }
        self.lua(lua)
    }

    fn enumerate(&mut self, t: &Table) -> Result<(Shape, Summary), ImportError> {
        let (mut n, mut ints) = (0_usize, 0_usize);
        let (mut min, mut max) = (i64::MAX, i64::MIN);
        let mut keys: Vec<Vec<u8>> = Vec::new();
        let mut held = false;
        for pair in t.pairs::<Value, Value>() {
            self.poll(n)?;
            if self.nodes.len().saturating_add(n) >= MAX_NODES {
                return Err(self.input(InputLimit::Nodes));
            }
            let (k, v) = pair.map_err(|e| self.mlua(&e))?;
            n += 1;
            if !matches!(k, Value::String(_)) {
                held |= matches!(v, Value::Function(_) | Value::String(_) | Value::Table(_));
            }
            match k {
                Value::String(s) => {
                    let s = s.as_bytes();
                    if s.len() > MAX_STRING_BYTES {
                        return Err(self.input(InputLimit::StringBytes));
                    }
                    self.retain(u64::try_from(s.len()).unwrap_or(u64::MAX))?;
                    keys.push(s.to_vec());
                }
                Value::Integer(i) => {
                    ints += 1;
                    min = min.min(i);
                    max = max.max(i);
                }
                _ => {}
            }
        }
        if self.pass.ledger.cancelled() {
            return Err(self.lua(LuaWhy::Cancelled));
        }
        let shape = if n == 0 {
            Shape::Empty
        } else if !keys.is_empty() {
            let all = keys.len() == n;
            let keys = self.sorted(keys)?;
            if all {
                Shape::Object(keys)
            } else {
                Shape::Mixed(keys)
            }
        } else if ints == n {
            let count = i64::try_from(ints).unwrap_or(i64::MAX);
            if min != 1 || max != count {
                return Err(self.lua(LuaWhy::Sparse));
            }
            Shape::Array(ints)
        } else {
            return Err(self.lua(LuaWhy::Key));
        };
        let summary = Summary {
            unread: held && matches!(shape, Shape::Mixed(_)),
            meta: t.metatable().is_some(),
        };
        Ok((shape, summary))
    }

    fn sorted(&self, mut keys: Vec<Vec<u8>>) -> Result<Rc<[Vec<u8>]>, ImportError> {
        let ledger = &self.pass.ledger;
        let (mut compared, mut stop) = (0_usize, false);
        keys.sort_unstable_by(|a, b| {
            if stop {
                return std::cmp::Ordering::Equal;
            }
            let before = compared;
            compared = compared.saturating_add(a.len().min(b.len()) + 1);
            if before >> 16 != compared >> 16 && ledger.cancelled() {
                stop = true;
                return std::cmp::Ordering::Equal;
            }
            a.cmp(b)
        });
        if stop {
            return Err(self.lua(LuaWhy::Cancelled));
        }
        Ok(Rc::from(keys))
    }

    fn table(
        &mut self,
        t: &Table,
        span: Option<Span>,
        depth: u32,
        pos: Pos,
    ) -> Result<u32, ImportError> {
        if depth > MAX_DEPTH {
            return Err(self.input(InputLimit::Depth));
        }
        let addr = t.to_pointer().addr();
        if self.path.contains(&addr) {
            return Err(self.lua(LuaWhy::Cycle));
        }
        let (shape, summary) = match self.shapes.get(&addr) {
            Some(cached) => cached.clone(),
            None => {
                let scanned = self.enumerate(t)?;
                self.shapes.insert(addr, scanned.clone());
                scanned
            }
        };
        let (kind, n) = match &shape {
            Shape::Empty => (Kind::Empty, 0),
            Shape::Array(n) => (Kind::Array, *n),
            Shape::Object(keys) => (Kind::Object, keys.len()),
            Shape::Mixed(keys) => (Kind::Mixed, keys.len()),
        };
        if self.nodes.len().saturating_add(n) >= MAX_NODES {
            return Err(self.input(InputLimit::Nodes));
        }
        let id = self.node(kind, span, 0)?;
        if self.tags.is_some() {
            if pos.lists() && summary.unread {
                #[cfg(any(test, feature = "dev-tools"))]
                {
                    self.analysis.unread = self.analysis.unread.saturating_add(1);
                }
                self.open(id, super::Unsupported::Construct("an unread entry"));
            }
            if matches!(pos, Pos::FontFallback) && summary.meta {
                self.open(
                    id,
                    super::Unsupported::Capture("a font fallback's metatable"),
                );
            }
        }
        self.path.push(addr);
        let mut prev = NONE;
        let mut link = |c: &mut Self, child: u32| {
            if prev == NONE {
                c.nodes[id as usize].first_child = child;
            } else {
                c.nodes[prev as usize].next_sibling = child;
            }
            prev = child;
        };
        let element = pos.element();
        if kind == Kind::Array {
            for i in 1..=n {
                let v: Value = t.raw_get(i).map_err(|e| self.mlua(&e))?;
                let child = self.value(&v, None, depth + 1, element)?;
                link(self, child);
            }
        } else if let Shape::Object(keys) | Shape::Mixed(keys) = &shape {
            for k in keys.iter() {
                let span = self.text(k)?;
                let at = match pos {
                    Pos::Class(c) => {
                        self.analysis.charge(1).map_err(|w| self.fatal(w))?;
                        c.field(k)
                    }
                    _ => element,
                };
                let v: Value = t
                    .raw_get(mlua::BString::from(k.as_slice()))
                    .map_err(|e| self.mlua(&e))?;
                let child = self.value(&v, Some(span), depth + 1, at)?;
                link(self, child);
            }
        }
        self.path.pop();
        Ok(id)
    }
}
