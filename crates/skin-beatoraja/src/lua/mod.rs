pub(crate) mod callback;
#[cfg(test)]
mod callback_tests;
mod clock;
pub(crate) mod compile;
#[cfg(test)]
mod compile_tests;
mod config;
mod convert;
mod effects;
#[cfg(test)]
mod effects_tests;
pub mod facts;
#[cfg(test)]
mod graph_tests;
mod host;
mod instrument;
mod ledger;
mod library;
pub mod limits;
mod loader;
mod number_text;
#[cfg(feature = "dev-tools")]
pub mod replay;
pub(crate) mod residual;
#[cfg(test)]
mod residual_tests;
#[cfg(test)]
mod root_tests;
pub mod runtime;
mod sandbox;
mod schema;
#[cfg(feature = "dev-tools")]
pub mod survey;
mod sync;
pub(crate) mod syntax;
#[cfg(test)]
pub(crate) mod tests;
#[cfg(feature = "dev-tools")]
pub mod vm_hooks;

use self::sync::{SyncCell, SyncRefCell};
use std::collections::HashMap;
use std::fmt;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use mlua::{Function, Lua, MultiValue, RegistryKey, Value};
use skin_model::{FileId, Root, RootError, ScreenKind};

pub use self::callback::Disposition;
use self::config::Bridge;
pub use self::convert::MAX_CONVERTED_BYTES;
pub use self::facts::{Fact, FactDeps, FactId, FactRead, FactValue, ImportFacts, JudgeClass};
pub use self::host::HOST_APIS;
pub use self::ledger::{Cancel, LuaUsage};
use self::ledger::{Counts, Ledger, Stop};
pub(crate) use self::loader::Store;
pub(crate) use self::sandbox::LIBS;
use self::sandbox::host;
use crate::error::{ImportError, Loc};
use crate::header::Header;
use crate::import::{Config, Imported, import};
use crate::resolve::{Definition, resolve};
use crate::tree::Arena;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LuaLimit {
    Instructions,
    Memory,
    Handler,
    HostCalls,
    NativeWork,
    Time,
    AstNodes,
    AstDepth,
    Captures,
    Expansion,
    AnalysisWork,
    AnalysisTime,
    Generated,
}

impl fmt::Display for LuaLimit {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Instructions => "the instruction limit",
            Self::Memory => "the memory limit",
            Self::Handler => "an error handler's failure",
            Self::HostCalls => "the host call limit",
            Self::NativeWork => "the library work limit",
            Self::Time => "the Lua time limit",
            Self::AstNodes => "the analysis node limit",
            Self::AstDepth => "the analysis depth limit",
            Self::Captures => "the capture limit",
            Self::Expansion => "the helper expansion limit",
            Self::AnalysisWork => "the analysis work limit",
            Self::AnalysisTime => "the analysis time limit",
            Self::Generated => "the generated source limit",
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LuaWhy {
    Limit(LuaLimit),
    Cancelled,
    Syntax,
    Error,
    LoaderName,
    RequireCycle,
    Finalizer,
    Library {
        op: &'static str,
    },
    LiveState {
        api: u16,
    },
    Unavailable {
        api: u16,
        id: i32,
    },
    FactArgument,
    Returned,
    Key,
    Mixed,
    Sparse,
    Cycle,
    Value,
    NotUtf8,
    Callable {
        field: &'static str,
    },
    HostWrite,
    ImportOnly,
    Unbound,
    Critical {
        field: &'static str,
        why: Unsupported,
    },
    Observer(&'static str),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unsupported {
    Construct(&'static str),
    Binding(&'static str),
    HostApi(u16),
    Callee,
    Type,
    Recursion,
    Capture(&'static str),
    Unmapped { api: u16, id: i64 },
    Range,
    Consumer(&'static str),
    Interference,
    Writes,
    Unresolved(&'static str),
    Observer(&'static str),
}

impl fmt::Display for Unsupported {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let api = |a: u16| {
            let (m, n) = HOST_APIS.get(usize::from(a)).copied().unwrap_or(("", ""));
            format!("{m}.{n}")
        };
        match self {
            Self::Construct(c) => write!(f, "an unsupported construct ({c})"),
            Self::Binding(b) => write!(f, "{b} not proven by its captured binding"),
            Self::HostApi(a) => write!(f, "{} has no conversion", api(*a)),
            Self::Callee => f.write_str("a call of an unknown function"),
            Self::Type => f.write_str("operands of an unsupported type"),
            Self::Recursion => f.write_str("a helper that calls itself"),
            Self::Capture(c) => write!(f, "{c} not proven"),
            Self::Unmapped { api: a, id } => write!(f, "{}({id}) has no mapping", api(*a)),
            Self::Range => f.write_str("an integer that could leave the expression range"),
            Self::Consumer(c) => write!(f, "a function where the {c} takes none"),
            Self::Interference => {
                f.write_str("captured state that code outside the analysis may change")
            }
            Self::Writes => f.write_str("a write at frame time"),
            Self::Unresolved(w) => write!(f, "an unresolved {w}"),
            Self::Observer(w) => write!(f, "an observer whose {w}"),
        }
    }
}

impl fmt::Display for LuaWhy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Limit(l) => write!(f, "{l} was reached"),
            Self::Cancelled => f.write_str("the import was cancelled"),
            Self::Syntax => f.write_str("a Lua chunk does not compile"),
            Self::Error => f.write_str("a Lua error"),
            Self::LoaderName => f.write_str("a loader's argument is not a file name"),
            Self::RequireCycle => f.write_str("a module requires itself"),
            Self::Finalizer => f.write_str("a metatable with __gc, __mode or __close"),
            Self::Library { op } => write!(f, "an unsupported library operation: {op}"),
            Self::LiveState { api } => {
                let (m, n) = HOST_APIS
                    .get(usize::from(*api))
                    .copied()
                    .unwrap_or(("", ""));
                write!(f, "{m}.{n} reads play state during import")
            }
            Self::Unavailable { api, id } => {
                let (m, n) = HOST_APIS
                    .get(usize::from(*api))
                    .copied()
                    .unwrap_or(("", ""));
                write!(f, "{m}.{n}({id}) reads a fact this scene cannot give")
            }
            Self::FactArgument => f.write_str("a host API's argument is not an integer id"),
            Self::Returned => f.write_str("the skin returned no table"),
            Self::Key => f.write_str("a table key that is not a string or an integer"),
            Self::Mixed => f.write_str("a table with string and other keys where an array is read"),
            Self::Sparse => f.write_str("an array with holes"),
            Self::Cycle => f.write_str("a table inside itself"),
            Self::Value => f.write_str("an unsupported Lua value"),
            Self::NotUtf8 => f.write_str("a string that is not UTF-8"),
            Self::Callable { field } => {
                write!(f, "an unsupported function in `{field}`")
            }
            Self::HostWrite => f.write_str("a write to a host module"),
            Self::ImportOnly => f.write_str("an import-only capability called at runtime"),
            Self::Unbound => f.write_str("a Lua chunk the analysis cannot bind"),
            Self::Critical { field, why } => {
                write!(f, "a play-critical callback in `{field}`: {why}")
            }
            Self::Observer(why) => write!(f, "timer_util.timer_observe_boolean: {why}"),
        }
    }
}

pub(crate) enum Module {
    Absent,
    Loading,
    Done(Value),
}

type Chunk = Option<Arc<[u8]>>;

struct Observer {
    _face: RegistryKey,
    predicate: RegistryKey,
    at: Option<Loc>,
}

pub(crate) struct Pass {
    ledger: Ledger,
    root: Root,
    entry_dir: String,
    store: SyncRefCell<Store>,
    modules: SyncRefCell<Vec<String>>,
    loaded: SyncRefCell<std::collections::HashSet<String>>,
    names: SyncRefCell<HashMap<String, FileId>>,
    cache: SyncRefCell<HashMap<FileId, Option<RegistryKey>>>,
    depth: SyncCell<u32>,
    hosts: SyncRefCell<HashMap<usize, u16>>,
    observers: SyncRefCell<Vec<Observer>>,
    observer_of: SyncRefCell<HashMap<usize, u32>>,
    handled: SyncCell<u64>,
    last_error: SyncRefCell<Option<Loc>>,
    absent: SyncRefCell<Option<(Vec<u8>, String, bool)>>,
    bridge: Option<Bridge>,
    facts: Option<ImportFacts>,
    reads: SyncRefCell<Vec<FactRead>>,
    #[cfg(feature = "dev-tools")]
    fact_counts: SyncRefCell<std::collections::BTreeMap<String, u32>>,
    parsed: SyncRefCell<HashMap<FileId, Chunk>>,
    files: SyncRefCell<Vec<callback::ParsedFile>>,
    rewritten: SyncCell<usize>,
    #[cfg(feature = "dev-tools")]
    timings: SyncCell<Timings>,
    runtime: SyncCell<bool>,
    pub(crate) screen: SyncRefCell<Option<runtime::Screen>>,
    pub(crate) runtime_notes: SyncRefCell<runtime::NoteBook>,
    pub(crate) runtime_sites: SyncRefCell<Vec<runtime::SiteAt>>,
    pub(crate) calling: SyncCell<Option<u32>>,
    #[cfg(feature = "dev-tools")]
    pub(crate) replay: SyncRefCell<Option<replay::Frame>>,
}

#[cfg(feature = "dev-tools")]
#[derive(Debug)]
pub enum LuaTimed {
    Imported(Timings),
    Pending(LuaPending),
}

#[cfg(feature = "dev-tools")]
#[derive(Clone, Copy, Debug, Default)]
pub struct Timings {
    pub execution: std::time::Duration,
    pub conversion: std::time::Duration,
    pub teardown: std::time::Duration,
    pub import: std::time::Duration,
}

impl Pass {
    fn new(
        root: &Root,
        entry: &str,
        store: Store,
        counts: Counts,
        spent: Duration,
        cancel: &Cancel,
        bridge: Option<(Bridge, ImportFacts)>,
    ) -> Self {
        let (bridge, facts) = bridge.unzip();
        let entry_dir = entry
            .rsplit_once(['/', '\\'])
            .map_or(String::new(), |(d, _)| d.to_owned());
        Self {
            ledger: Ledger::new(counts, spent, cancel.clone()),
            root: root.clone(),
            entry_dir,
            store: SyncRefCell::new(store),
            modules: SyncRefCell::new(Vec::new()),
            loaded: SyncRefCell::new(std::collections::HashSet::new()),
            names: SyncRefCell::new(HashMap::new()),
            cache: SyncRefCell::new(HashMap::new()),
            depth: SyncCell::new(0),
            hosts: SyncRefCell::new(HashMap::new()),
            observers: SyncRefCell::new(Vec::new()),
            observer_of: SyncRefCell::new(HashMap::new()),
            handled: SyncCell::new(0),
            last_error: SyncRefCell::new(None),
            absent: SyncRefCell::new(None),
            bridge,
            facts,
            reads: SyncRefCell::new(Vec::new()),
            #[cfg(feature = "dev-tools")]
            fact_counts: SyncRefCell::new(std::collections::BTreeMap::new()),
            parsed: SyncRefCell::new(HashMap::new()),
            files: SyncRefCell::new(Vec::new()),
            rewritten: SyncCell::new(0),
            #[cfg(feature = "dev-tools")]
            timings: SyncCell::new(Timings::default()),
            runtime: SyncCell::new(false),
            screen: SyncRefCell::new(None),
            runtime_notes: SyncRefCell::new(runtime::NoteBook::default()),
            runtime_sites: SyncRefCell::new(Vec::new()),
            calling: SyncCell::new(None),
            #[cfg(feature = "dev-tools")]
            replay: SyncRefCell::new(None),
        }
    }

    pub(crate) fn bga(&self) -> crate::import::Bga {
        self.bridge
            .as_ref()
            .map_or_else(Default::default, |b| b.bga)
    }

    pub(crate) fn enter_runtime(&self, kind: ScreenKind) {
        self.runtime.set(true);
        *self.screen.borrow_mut() = Some(runtime::Screen::new(kind, self.bga()));
    }

    pub(crate) fn in_runtime(&self) -> bool {
        self.runtime.get()
    }

    pub(crate) fn import_only(&self, lua: &Lua) -> mlua::Result<()> {
        if self.in_runtime() {
            return Err(self.ledger.fail_lua(lua, LuaWhy::ImportOnly));
        }
        Ok(())
    }

    fn source(
        &self,
        key: &str,
        at: impl Fn() -> Option<Loc>,
    ) -> Result<(FileId, Arc<[u8]>), ImportError> {
        let mut used = self.ledger.counts().input_bytes;
        let r = self
            .store
            .borrow_mut()
            .source(&self.root, key, &mut used, at);
        self.ledger.update(|c| c.input_bytes = used);
        r
    }

    fn module(&self, name: &str) {
        if self.loaded.borrow_mut().insert(name.to_owned()) {
            self.modules.borrow_mut().push(name.to_owned());
        }
    }

    fn handled(&self, at: Option<Loc>) {
        self.handled.set(self.handled.get() + 1);
        *self.last_error.borrow_mut() = at;
    }

    fn absent(&self, message: &[u8], key: String, why: &RootError) {
        let missing = matches!(why, RootError::Missing);
        *self.absent.borrow_mut() = Some((message.to_vec(), key, missing));
    }

    fn escaped_absent(&self, e: &[u8]) -> Option<(String, RootError)> {
        let absent = self.absent.borrow();
        let (message, key, missing) = absent.as_ref()?;
        (message.as_slice() == e).then(|| {
            let why = if *missing {
                RootError::Missing
            } else {
                RootError::NotAFile
            };
            (key.clone(), why)
        })
    }

    fn handled_count(&self) -> u64 {
        self.handled.get()
    }

    fn last_error(&self) -> Option<Loc> {
        self.last_error.borrow().clone()
    }

    fn read_fact(&self, read: FactRead) {
        let mut reads = self.reads.borrow_mut();
        if !reads.iter().any(|r| r.fact == read.fact) {
            reads.push(read);
        }
    }

    #[cfg(feature = "dev-tools")]
    fn count_fact(&self, label: impl FnOnce() -> String) {
        *self.fact_counts.borrow_mut().entry(label()).or_default() += 1;
    }

    #[cfg(not(feature = "dev-tools"))]
    fn count_fact(&self, _: impl FnOnce() -> String) {}

    fn host_api(&self, addr: usize, api: u16) {
        self.hosts.borrow_mut().insert(addr, api);
    }

    fn host_api_of(&self, addr: usize) -> Option<u16> {
        self.hosts.borrow().get(&addr).copied()
    }

    fn next_observer(&self, lua: &Lua) -> mlua::Result<u32> {
        u32::try_from(self.observers.borrow().len()).map_err(|_| {
            self.ledger
                .fail_lua(lua, LuaWhy::Limit(LuaLimit::HostCalls))
        })
    }

    fn observe(
        &self,
        lua: &Lua,
        (n, face): (u32, &Function),
        predicate: &Function,
        at: Option<Loc>,
    ) -> mlua::Result<()> {
        let mut observers = self.observers.borrow_mut();
        debug_assert_eq!(usize::try_from(n).ok(), Some(observers.len()));
        observers.push(Observer {
            _face: lua.create_registry_value(face.clone())?,
            predicate: lua.create_registry_value(predicate.clone())?,
            at,
        });
        self.observer_of
            .borrow_mut()
            .insert(face.to_pointer().addr(), n);
        Ok(())
    }

    fn observer_of(&self, addr: usize) -> Option<u32> {
        self.observer_of.borrow().get(&addr).copied()
    }

    #[cfg(feature = "dev-tools")]
    fn observer_predicate(&self, lua: &Lua, n: u32) -> mlua::Result<Option<Function>> {
        let observers = self.observers.borrow();
        match usize::try_from(n).ok().and_then(|i| observers.get(i)) {
            Some(o) => lua.registry_value(&o.predicate).map(Some),
            None => Ok(None),
        }
    }

    #[cfg(feature = "dev-tools")]
    fn observer_sites(&self) -> Vec<Option<Loc>> {
        self.observers
            .borrow()
            .iter()
            .map(|o| o.at.clone())
            .collect()
    }

    fn observers(&self, lua: &Lua) -> mlua::Result<Vec<(Function, Option<Loc>)>> {
        self.observers
            .borrow()
            .iter()
            .map(|o| Ok((lua.registry_value(&o.predicate)?, o.at.clone())))
            .collect()
    }

    fn cached(&self, lua: &Lua, key: &str) -> mlua::Result<Option<Value>> {
        let id = self.names.borrow().get(key).cloned();
        match id {
            Some(id) => match self.cached_id(lua, &id)? {
                Module::Loading => Err(self.ledger.fail_lua(lua, LuaWhy::RequireCycle)),
                Module::Done(v) => Ok(Some(v)),
                Module::Absent => Ok(None),
            },
            None => Ok(None),
        }
    }

    fn cached_id(&self, lua: &Lua, id: &FileId) -> mlua::Result<Module> {
        let cache = self.cache.borrow();
        Ok(match cache.get(id) {
            None => Module::Absent,
            Some(None) => Module::Loading,
            Some(Some(k)) => Module::Done(lua.registry_value(k)?),
        })
    }

    fn start_module(&self, id: FileId, key: &str) {
        self.names.borrow_mut().insert(key.to_owned(), id.clone());
        self.cache.borrow_mut().insert(id, None);
    }

    fn finish_module(&self, lua: &Lua, id: &FileId, v: &Value) -> mlua::Result<()> {
        let k = lua.create_registry_value(v.clone())?;
        if let Some(slot) = self.cache.borrow_mut().get_mut(id) {
            *slot = Some(k);
        }
        Ok(())
    }
}

#[cfg(test)]
fn test_pass(root: Root) -> Pass {
    Pass::new(
        &root,
        "s.luaskin",
        Store::default(),
        Counts::default(),
        Duration::ZERO,
        &Cancel::new(),
        None,
    )
}

#[derive(Debug)]
pub struct LuaHeader {
    root: Root,
    entry: String,
    header: Header,
    store: Store,
    counts: Counts,
    pub(crate) spent: Duration,
}

#[derive(Debug)]
pub struct LuaImported {
    pub imported: Imported,
    pub dependencies: Vec<String>,
    pub usage: LuaUsage,
    pub callbacks: Vec<Disposition>,
    pub facts: FactDeps,
    pub runtime: Option<runtime::ScreenRuntime>,
}

#[derive(Debug)]
pub struct LuaPending {
    pub facts: FactDeps,
    pub pending: FactId,
    pub dependencies: Vec<String>,
    pub usage: LuaUsage,
}

#[derive(Debug)]
#[expect(
    clippy::large_enum_variant,
    reason = "one outcome an import, moved to its caller once"
)]
pub enum LuaOutcome {
    Imported(LuaImported),
    Pending(LuaPending),
}

struct Converted {
    arena: Arena,
    top: u32,
    entry: FileId,
    kept: Option<runtime::Kept>,
}

fn pass(
    root: &Root,
    entry: &str,
    store: Store,
    (counts, spent): (Counts, Duration),
    cancel: &Cancel,
    bridge: Option<(Bridge, ImportFacts)>,
    keep: bool,
) -> (
    Result<Converted, Stop>,
    Store,
    Counts,
    Duration,
    Vec<FactRead>,
) {
    #[cfg(test)]
    tests::pass_witness();
    let pass = Arc::new(Pass::new(root, entry, store, counts, spent, cancel, bridge));
    let r = run_pass(&pass, entry, keep);
    let counts = pass.ledger.counts();
    let spent = pass.ledger.spent();
    let store = pass.store.replace(Store::default());
    let reads = pass.reads.take();
    #[cfg(feature = "dev-tools")]
    {
        LAST_TIMINGS.with(|t| t.set(pass.timings.get()));
        LAST_FACTS.with(|f| f.replace(pass.fact_counts.take()));
    }
    (r, store, counts, spent, reads)
}

#[cfg(feature = "dev-tools")]
thread_local! {
    static LAST_TIMINGS: std::cell::Cell<Timings> = std::cell::Cell::new(Timings::default());
    pub(crate) static LAST_FACTS: SyncRefCell<std::collections::BTreeMap<String, u32>> =
        const { SyncRefCell::new(std::collections::BTreeMap::new()) };
}

fn run_pass(pass: &Arc<Pass>, entry: &str, keep: bool) -> Result<Converted, Stop> {
    if pass.ledger.cancelled() {
        return Err(Stop::Fault(ImportError::Lua {
            at: None,
            why: LuaWhy::Cancelled,
        }));
    }
    #[cfg(feature = "dev-tools")]
    let start = std::time::Instant::now();
    let r = sandbox::vm(pass).map(|lua| {
        #[cfg(feature = "dev-tools")]
        let open = vm_hooks::opened();
        let run = loader::compile(&lua, pass, entry).and_then(|(f, id)| {
            let values = loader::run(&lua, pass, f, MultiValue::new())?;
            pass.ledger.memory(lua.used_memory());
            Ok((values, id))
        });
        pass.ledger.stop_clock();
        #[cfg(feature = "dev-tools")]
        let executed = std::time::Instant::now();
        let converted = run.map(|(values, id)| {
            let value = values.into_iter().next().unwrap_or(Value::Nil);
            #[cfg(feature = "dev-tools")]
            if replay::wanted() && pass.bridge.is_some() {
                let _ = lua.set_named_registry_value(replay::SKIN_KEY, value.clone());
            }
            let modules = pass.modules.borrow().clone();
            convert::convert(&lua, pass, value, &id, modules)
                .map(|(arena, top, functions)| (arena, top, id, functions))
        });
        #[cfg(feature = "dev-tools")]
        let done = std::time::Instant::now();
        let keep = keep
            && pass
                .facts
                .is_some_and(|f| matches!(f.scene, ScreenKind::Selection | ScreenKind::Result));
        #[cfg(feature = "dev-tools")]
        let keep = keep || (replay::wanted() && pass.bridge.is_some());
        let converted = match converted {
            Ok(Ok((arena, top, entry, functions))) if keep => Ok(Ok(Converted {
                arena,
                top,
                entry,
                kept: Some(runtime::Kept {
                    lua,
                    pass: Arc::clone(pass),
                    functions,
                    #[cfg(feature = "dev-tools")]
                    open: Some(open),
                }),
            })),
            other => {
                #[cfg(feature = "dev-tools")]
                vm_hooks::closing();
                drop(lua);
                #[cfg(feature = "dev-tools")]
                drop(open);
                other.map(|r| {
                    r.map(|(arena, top, entry, _)| Converted {
                        arena,
                        top,
                        entry,
                        kept: None,
                    })
                })
            }
        };
        #[cfg(feature = "dev-tools")]
        pass.timings.set(Timings {
            execution: executed - start,
            conversion: done - executed,
            teardown: done.elapsed(),
            import: std::time::Duration::ZERO,
        });
        converted
    });
    if let Some(stop) = pass.ledger.take_stop() {
        return Err(stop);
    }
    match r.and_then(|r| r) {
        Ok(converted) => converted.map_err(Stop::Fault),
        Err(mlua::Error::MemoryError(_)) => Err(Stop::Fault(ImportError::Lua {
            at: None,
            why: LuaWhy::Limit(LuaLimit::Memory),
        })),
        Err(_) => Err(Stop::Fault(ImportError::Lua {
            at: None,
            why: LuaWhy::Error,
        })),
    }
}

pub(crate) struct Outcome<T, E = ImportError> {
    pub(crate) result: Result<T, E>,
    pub(crate) counts: Counts,
    pub(crate) dependencies: Vec<String>,
    pub(crate) callbacks: Vec<callback::Disposition>,
    pub(crate) reads: Vec<FactRead>,
    #[cfg(feature = "dev-tools")]
    pub(crate) records: survey::Records,
    pub(crate) runtime: Option<runtime::ScreenRuntime>,
}

pub(crate) fn header_pass(root: &Path, entry: &str, cancel: &Cancel) -> Outcome<LuaHeader> {
    let root = match Root::new(root) {
        Ok(root) => root,
        Err(source) => {
            return Outcome {
                result: Err(ImportError::Read {
                    at: None,
                    name: root.display().to_string(),
                    source,
                }),
                counts: Counts::default(),
                dependencies: Vec::new(),
                callbacks: Vec::new(),
                reads: Vec::new(),
                #[cfg(feature = "dev-tools")]
                records: survey::Records::default(),
                runtime: None,
            };
        }
    };
    let (r, mut store, mut counts, spent, _) = pass(
        &root,
        entry,
        Store::default(),
        (Counts::default(), Duration::ZERO),
        cancel,
        None,
        false,
    );
    let result = match r {
        Ok(converted) => {
            let mut def = definition(&root, converted, counts, store, cancel);
            let header =
                resolve(&mut def, &std::collections::BTreeSet::new()).and_then(|mut r| r.header());
            store = common_reads(&mut def, &mut counts);
            header
        }
        Err(Stop::Fault(e)) => Err(e),
        Err(Stop::Pending(_)) => Err(ImportError::Lua {
            at: None,
            why: LuaWhy::Error,
        }),
    };
    let dependencies = store.dependencies.clone();
    Outcome {
        result: result.map(|header| LuaHeader {
            root,
            entry: entry.to_owned(),
            header,
            store,
            counts,
            spent,
        }),
        counts,
        dependencies,
        callbacks: Vec::new(),
        reads: Vec::new(),
        #[cfg(feature = "dev-tools")]
        records: survey::Records::default(),
        runtime: None,
    }
}

pub fn read_lua_header(
    root: &Path,
    entry: &str,
    cancel: &Cancel,
) -> Result<LuaHeader, ImportError> {
    header_pass(root, entry, cancel).result
}

fn definition(
    root: &Root,
    c: Converted,
    counts: Counts,
    store: Store,
    cancel: &Cancel,
) -> Definition {
    let mut def = Definition::from_lua(
        root.clone(),
        c.entry,
        c.arena,
        c.top,
        counts.input_bytes,
        counts.loads,
        store,
        cancel.clone(),
    );
    if let Some(l) = def.arena.lua.as_deref_mut() {
        l.kept = c.kept;
    }
    def
}

fn admit(def: &mut Definition, slot: ScreenKind) -> Result<(), ImportError> {
    let (found, node) = def.kind()?;
    if found != slot {
        return Err(ImportError::Slot {
            at: Some(def.loc(node)),
            slot,
            found,
        });
    }
    callback::admit(&def.arena)
}

fn analysis_pending(def: &Definition) -> (Vec<FactRead>, Option<FactId>) {
    def.arena
        .lua
        .as_deref()
        .and_then(|l| l.analysis.as_deref())
        .map_or((Vec::new(), None), |an| {
            (an.fact_reads.borrow().clone(), an.pending.get())
        })
}

fn add_reads(reads: &mut Vec<FactRead>, more: Vec<FactRead>) {
    for read in more {
        if !reads.iter().any(|r| r.fact == read.fact) {
            reads.push(read);
        }
    }
}

fn common_reads(def: &mut Definition, counts: &mut Counts) -> Store {
    counts.input_bytes = counts.input_bytes.max(def.input_bytes());
    counts.loads = counts.loads.max(def.parses());
    def.take_store()
}

impl LuaHeader {
    pub fn read_through(&mut self, source: skin_model::FileSource) {
        self.root = self.root.with_source(source);
    }

    #[cfg(feature = "dev-tools")]
    pub fn import_ledgered(
        &self,
        config: &Config,
        facts: &ImportFacts,
        cancel: &Cancel,
    ) -> (
        Result<LuaOutcome, ImportError>,
        Vec<crate::import::ledger::DestinationEntry>,
    ) {
        crate::import::ledger::recording(|| self.import(config, facts, cancel))
    }

    #[cfg(feature = "dev-tools")]
    pub fn import_recorded(
        &self,
        config: &Config,
        facts: &ImportFacts,
        cancel: &Cancel,
    ) -> (Result<LuaOutcome, ImportError>, replay::Recorded) {
        replay::recording(|| self.import(config, facts, cancel))
    }

    #[cfg(feature = "dev-tools")]
    pub fn import_reference(
        &self,
        config: &Config,
        facts: &ImportFacts,
        cancel: &Cancel,
    ) -> (
        Result<LuaOutcome, ImportError>,
        replay::Recorded,
        Option<replay::ReferenceVm>,
    ) {
        let budget = runtime::FrameBudget::Wall(limits::RUNTIME_FRAME_TIME);
        let ((out, rec), kept) = replay::keeping(|| {
            replay::recording(|| {
                self.import_keeping(config, facts, cancel, Some(budget))
                    .map_err(|refused| refused.0)
            })
        });
        (out, rec, kept.map(replay::ReferenceVm::new))
    }

    #[must_use]
    pub fn header(&self) -> &Header {
        &self.header
    }

    #[must_use]
    pub fn usage(&self) -> LuaUsage {
        self.counts
    }

    #[must_use]
    pub fn dependencies(&self) -> &[String] {
        &self.store.dependencies
    }

    pub fn import(
        &self,
        config: &Config,
        facts: &ImportFacts,
        cancel: &Cancel,
    ) -> Result<LuaOutcome, ImportError> {
        self.import_reading(config, facts, cancel)
            .map_err(|refused| refused.0)
    }

    pub fn import_reading(
        &self,
        config: &Config,
        facts: &ImportFacts,
        cancel: &Cancel,
    ) -> Result<LuaOutcome, Box<(ImportError, FactDeps)>> {
        self.import_keeping(config, facts, cancel, None)
    }

    pub fn import_runtime(
        &self,
        config: &Config,
        facts: &ImportFacts,
        cancel: &Cancel,
        budget: runtime::FrameBudget,
    ) -> Result<LuaOutcome, ImportError> {
        self.import_keeping(config, facts, cancel, Some(budget))
            .map_err(|refused| refused.0)
    }

    pub fn import_runtime_reading(
        &self,
        config: &Config,
        facts: &ImportFacts,
        cancel: &Cancel,
        budget: runtime::FrameBudget,
    ) -> Result<LuaOutcome, Box<(ImportError, FactDeps)>> {
        self.import_keeping(config, facts, cancel, Some(budget))
    }

    fn import_keeping(
        &self,
        config: &Config,
        facts: &ImportFacts,
        cancel: &Cancel,
        runtime: Option<runtime::FrameBudget>,
    ) -> Result<LuaOutcome, Box<(ImportError, FactDeps)>> {
        let o = self.complete_keeping(config, facts, cancel, runtime);
        let deps = FactDeps {
            scene: facts.scene,
            reads: o.reads,
        };
        match o.result {
            Ok(imported) => Ok(LuaOutcome::Imported(LuaImported {
                imported,
                dependencies: o.dependencies,
                usage: o.counts,
                callbacks: o.callbacks,
                facts: deps,
                runtime: o.runtime,
            })),
            Err(Stop::Pending(pending)) => Ok(LuaOutcome::Pending(LuaPending {
                facts: deps,
                pending,
                dependencies: o.dependencies,
                usage: o.counts,
            })),
            Err(Stop::Fault(e)) => Err(Box::new((e, deps))),
        }
    }

    #[cfg(feature = "dev-tools")]
    pub fn timed(
        &self,
        config: &Config,
        facts: &ImportFacts,
        cancel: &Cancel,
    ) -> Result<LuaTimed, ImportError> {
        let (def, counts, store, reads) = self.configured(config, facts, cancel);
        let mut def = match def {
            Ok(def) => def,
            Err(Stop::Fault(e)) => return Err(e),
            Err(Stop::Pending(pending)) => {
                return Ok(LuaTimed::Pending(LuaPending {
                    facts: FactDeps {
                        scene: facts.scene,
                        reads,
                    },
                    pending,
                    dependencies: store.dependencies,
                    usage: counts,
                }));
            }
        };
        admit(&mut def, facts.scene)?;
        let mut t = LAST_TIMINGS.with(std::cell::Cell::get);
        let start = std::time::Instant::now();
        let imported = import(&mut def, &self.header, config, facts.scene);
        let (hook_reads, pending) = analysis_pending(&def);
        if let (Err(_), Some(pending)) = (&imported, pending) {
            let mut counts = counts;
            let store = common_reads(&mut def, &mut counts);
            if let Some(an) = def.arena.lua.as_deref().and_then(|l| l.analysis.as_deref()) {
                counts.expanded = an.expanded.get();
                counts.analysis_work = an.work.get();
            }
            let mut reads = reads;
            add_reads(&mut reads, hook_reads);
            return Ok(LuaTimed::Pending(LuaPending {
                facts: FactDeps {
                    scene: facts.scene,
                    reads,
                },
                pending,
                dependencies: store.dependencies,
                usage: counts,
            }));
        }
        std::hint::black_box(imported?);
        t.import = start.elapsed();
        Ok(LuaTimed::Imported(t))
    }

    #[cfg(test)]
    pub(crate) fn complete(
        &self,
        config: &Config,
        facts: &ImportFacts,
        cancel: &Cancel,
    ) -> Outcome<Imported, Stop> {
        self.complete_keeping(config, facts, cancel, None)
    }

    fn complete_keeping(
        &self,
        config: &Config,
        facts: &ImportFacts,
        cancel: &Cancel,
        runtime: Option<runtime::FrameBudget>,
    ) -> Outcome<Imported, Stop> {
        let (def, counts, store, reads) =
            self.configured_keeping(config, facts, cancel, runtime.is_some());
        self.finish(def, counts, store, reads, config, runtime)
    }

    pub(crate) fn finish(
        &self,
        def: Result<Definition, Stop>,
        mut counts: Counts,
        mut store: Store,
        mut reads: Vec<FactRead>,
        config: &Config,
        runtime_budget: Option<runtime::FrameBudget>,
    ) -> Outcome<Imported, Stop> {
        let slot = self.header.kind;
        let mut callbacks = Vec::new();
        let mut runtime = None;
        #[cfg(feature = "dev-tools")]
        let mut records = survey::Records::default();
        let result = def.and_then(|mut def| {
            let mut r =
                admit(&mut def, slot).and_then(|()| import(&mut def, &self.header, config, slot));
            store = common_reads(&mut def, &mut counts);
            let (hook_reads, pending) = analysis_pending(&def);
            add_reads(&mut reads, hook_reads);
            if let Some(an) = def.arena.lua.as_deref().and_then(|l| l.analysis.as_deref()) {
                counts.expanded = an.expanded.get();
                counts.analysis_work = an.work.get();
                callbacks = an.outcomes.borrow().clone();
                #[cfg(feature = "dev-tools")]
                {
                    replay::record(&def.arena, an);
                    records = survey::records(&def.arena, an, r.is_ok());
                }
            }
            let sites = def
                .arena
                .lua
                .as_deref()
                .and_then(|l| l.analysis.as_deref())
                .map(|an| an.runtime.take())
                .unwrap_or_default();
            if let Some(kept) = def.arena.lua.as_deref_mut().and_then(|l| l.kept.take()) {
                #[cfg(feature = "dev-tools")]
                let kept = if replay::wanted() && slot == ScreenKind::Play {
                    replay::stash(kept);
                    None
                } else {
                    Some(kept)
                };
                #[cfg(not(feature = "dev-tools"))]
                let kept = Some(kept);
                match (kept, runtime_budget) {
                    (Some(kept), Some(budget)) if r.is_ok() => {
                        match runtime::ScreenRuntime::new(slot, kept, sites, budget) {
                            Ok(rt) => runtime = rt,
                            Err(e) => r = Err(e),
                        }
                    }
                    (Some(kept), _) => kept.close(),
                    (None, _) => {}
                }
            }
            match pending {
                Some(fact) => Err(Stop::Pending(fact)),
                None => r.map_err(Stop::Fault),
            }
        });
        Outcome {
            result,
            counts,
            dependencies: store.dependencies,
            callbacks,
            reads,
            #[cfg(feature = "dev-tools")]
            records,
            runtime,
        }
    }

    #[cfg(any(test, feature = "dev-tools"))]
    pub(crate) fn configured(
        &self,
        config: &Config,
        facts: &ImportFacts,
        cancel: &Cancel,
    ) -> (Result<Definition, Stop>, Counts, Store, Vec<FactRead>) {
        self.configured_keeping(config, facts, cancel, false)
    }

    pub(crate) fn configured_keeping(
        &self,
        config: &Config,
        facts: &ImportFacts,
        cancel: &Cancel,
        keep: bool,
    ) -> (Result<Definition, Stop>, Counts, Store, Vec<FactRead>) {
        let refused = if facts.scene != self.header.kind {
            Some(ImportError::Slot {
                at: None,
                slot: facts.scene,
                found: self.header.kind,
            })
        } else {
            None
        };
        if let Some(e) = refused {
            return (
                Err(Stop::Fault(e)),
                self.counts,
                self.store.clone(),
                Vec::new(),
            );
        }
        let bridge = Bridge::new(&self.header, config);
        let (r, store, counts, _, reads) = pass(
            &self.root,
            &self.entry,
            self.store.clone(),
            (self.counts, self.spent),
            cancel,
            Some((bridge, *facts)),
            keep,
        );
        match r {
            Ok(converted) => (
                Ok(definition(&self.root, converted, counts, store, cancel)),
                counts,
                Store::default(),
                reads,
            ),
            Err(e) => (Err(e), counts, store, reads),
        }
    }
}
