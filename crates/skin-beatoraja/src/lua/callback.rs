use std::cell::{Cell, RefCell};

use std::collections::HashMap;

use super::limits::MAX_ANALYSIS_WORK;
use super::syntax::{Ast, CHUNK_ENV, Expr, NONE, Un};
use super::{HOST_APIS, Unsupported};
use crate::error::{ImportError, Loc};
use crate::tree::{Arena, Kind, LuaScalar};

pub(crate) const MAIN_STATE: u8 = 0;

#[derive(Debug)]
pub(crate) struct ParsedFile {
    pub(crate) name: String,
    pub(crate) ast: Ast,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Captured {
    Nil,
    Bool(bool),
    Int(i64),
    Float(u64),
    Str(u32),
    Host(u16),
    Module(u8),
    Closure(u32),
    Table { id: u32, meta: bool },
    Lib(u16),
    Other,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Instance {
    pub(crate) file: u16,
    pub(crate) func: u32,
    pub(crate) values: Option<(u32, u32)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Disposition {
    NeverAnalysed,
    Inert,
    Captured,
    ClassifiedOnly,
    Lowered,
    Compiled,
    Replaced(Unsupported),
    Runtime,
    Refused,
}

pub(crate) const TOO_DEEP: Unsupported = Unsupported::Construct("nesting past the depth cap");

pub(crate) const TOO_MUCH: Unsupported = Unsupported::Construct("analysis work past its cap");

pub(crate) const CANCELLED: Unsupported = Unsupported::Construct("cancelled");

pub(crate) use super::clock::{Phase, TOO_LONG};

const CHECK_EVERY: u64 = 4_096;

pub(crate) fn fatal(why: Unsupported) -> Option<super::LuaWhy> {
    match why {
        TOO_DEEP => Some(super::LuaWhy::Limit(super::LuaLimit::AstDepth)),
        TOO_MUCH => Some(super::LuaWhy::Limit(super::LuaLimit::AnalysisWork)),
        TOO_LONG => Some(super::LuaWhy::Limit(super::LuaLimit::AnalysisTime)),
        CANCELLED => Some(super::LuaWhy::Cancelled),
        _ => None,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Found {
    pub(crate) why: Unsupported,
    pub(crate) file: u16,
    pub(crate) line: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Site {
    Node(u32),
    Code { file: u16, line: u32 },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Open {
    pub(crate) site: Site,
    pub(crate) why: Unsupported,
}

pub(crate) type Written = (u32, Option<Vec<i64>>);

pub(crate) type ProtoKey = (u16, u32, Vec<Captured>);

#[derive(Debug, Default)]
pub(crate) struct Analysis {
    pub(crate) files: Vec<ParsedFile>,
    pub(crate) instances: Vec<Instance>,
    pub(crate) captured: Vec<Captured>,
    pub(crate) slots: HashMap<(u16, u32, u32), u32>,
    pub(crate) names: HashMap<Box<[u8]>, u32>,
    pub(crate) tables: Vec<HashMap<u32, Captured>>,
    pub(crate) config: Option<u32>,
    pub(crate) marks: HashMap<u64, bool>,
    pub(crate) module_intact: bool,
    pub(crate) open: Cell<Option<Open>>,
    pub(crate) written: RefCell<HashMap<(u16, u32), Written>>,
    pub(crate) writers: RefCell<std::collections::HashSet<u32>>,
    pub(crate) clock: super::clock::AnalysisClock,
    #[cfg(any(test, feature = "dev-tools"))]
    pub(crate) scripts: u32,
    #[cfg(any(test, feature = "dev-tools"))]
    pub(crate) unread: u32,
    pub(crate) outcomes: RefCell<Vec<Disposition>>,
    pub(crate) expanded: Cell<u64>,
    pub(crate) work: Cell<u64>,
    pub(crate) cancel: Option<super::Cancel>,
    admitted: Cell<bool>,
    #[cfg(feature = "dev-tools")]
    pub(crate) consumed: RefCell<Vec<Consumed>>,
    #[cfg(feature = "dev-tools")]
    pub(crate) unused: RefCell<HashMap<u32, Unused>>,
    pub(crate) runtime: RefCell<Vec<super::runtime::Site>>,
    site_files: RefCell<HashMap<u16, std::sync::Arc<str>>>,
    pub(crate) facts: Option<super::facts::ImportFacts>,
    pub(crate) fact_reads: RefCell<Vec<super::facts::FactRead>>,
    pub(crate) pending: Cell<Option<super::facts::FactId>>,
}

#[derive(Clone, Copy)]
pub(crate) struct Admitted<'a>(&'a Analysis);

impl<'a> Admitted<'a> {
    pub(crate) fn analysis(self) -> &'a Analysis {
        self.0
    }
}

#[cfg(feature = "dev-tools")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Unused {
    Dropped,
    FoldedFalse,
    Removed,
    Inert,
}

#[cfg(feature = "dev-tools")]
#[derive(Clone, Debug)]
pub(crate) struct Consumed {
    pub(crate) node: u32,
    pub(crate) field: &'static str,
    pub(crate) part: Option<crate::import::CriticalPart>,
    pub(crate) disposition: Disposition,
    pub(crate) why: Option<Unsupported>,
    pub(crate) element: Option<super::survey::Element>,
    pub(crate) lowered: Option<super::survey::Lowered>,
    pub(crate) program: Option<u16>,
    pub(crate) path: String,
    pub(crate) index: u32,
}

impl Analysis {
    pub(crate) fn admitted(&self) -> Option<Admitted<'_>> {
        self.admitted.get().then_some(Admitted(self))
    }

    #[cfg(feature = "dev-tools")]
    pub(crate) fn unused(&self, c: u32, why: Unused) {
        self.unused.borrow_mut().insert(c, why);
    }

    pub(crate) fn with_cancel(
        cancel: super::Cancel,
        facts: Option<super::facts::ImportFacts>,
    ) -> Self {
        Self {
            cancel: Some(cancel),
            facts,
            ..Self::default()
        }
    }

    pub(crate) fn read_fact(&self, read: super::facts::FactRead) {
        let mut reads = self.fact_reads.borrow_mut();
        if !reads.iter().any(|r| r.fact == read.fact) {
            reads.push(read);
        }
    }

    pub(crate) fn charge(&self, n: u64) -> Result<(), Unsupported> {
        let before = self.work.get();
        let after = before.saturating_add(n);
        if after > MAX_ANALYSIS_WORK {
            return Err(TOO_MUCH);
        }
        self.work.set(after);
        if before / CHECK_EVERY != after / CHECK_EVERY {
            if self
                .cancel
                .as_ref()
                .is_some_and(super::Cancel::is_cancelled)
            {
                return Err(CANCELLED);
            }
            self.clock.check()?;
        }
        Ok(())
    }

    pub(crate) fn writes(&self, i: u32) -> bool {
        self.writers.borrow().contains(&i)
    }

    pub(crate) fn entry(&self, table: u32, k: &[u8]) -> Result<Option<Captured>, Unsupported> {
        self.charge(u64::try_from(k.len()).unwrap_or(u64::MAX))?;
        Ok(self
            .names
            .get(k)
            .and_then(|id| self.tables.get(table as usize)?.get(id))
            .copied())
    }

    pub(crate) fn global(
        &self,
        i: u32,
        env: u32,
        name: &[u8],
    ) -> Result<Option<Captured>, Unsupported> {
        match self.upvalue(i, env) {
            Some(Captured::Table { meta: true, .. }) => {
                Err(Unsupported::Capture("_ENV's metatable"))
            }
            Some(Captured::Table { id, meta: false }) => self.entry(id, name),
            _ => Err(Unsupported::Capture("_ENV")),
        }
    }

    pub(crate) fn binding(
        &self,
        ast: &Ast,
        i: u32,
        h: u32,
    ) -> Result<Option<Captured>, Unsupported> {
        match ast.expr(h) {
            Expr::Local(d) => Ok(self.upvalue(i, d)),
            Expr::Global { name, env } => self.global(i, env, ast.str(name)),
            Expr::Index { obj, key } => match (ast.expr(obj), ast.expr(key)) {
                (Expr::Local(env), Expr::Str(s)) if is_env(ast, env) => {
                    self.global(i, env, ast.str(s))
                }
                _ => Ok(None),
            },
            _ => Ok(None),
        }
    }

    pub(crate) fn written_at(&self, file: u16, d: u32) -> Option<Site> {
        self.written
            .borrow()
            .get(&(file, d))
            .map(|w| Site::Code { file, line: w.0 })
    }

    pub(crate) fn with_written_ints<T>(
        &self,
        file: u16,
        d: u32,
        f: impl FnOnce(Option<&[i64]>) -> T,
    ) -> T {
        match self.written.borrow().get(&(file, d)) {
            None => f(Some(&[])),
            Some((_, ints)) => f(ints.as_deref()),
        }
    }

    pub(crate) fn cell_holds(&self, file: u16, d: u32) -> bool {
        self.open.get().is_none() && self.written_at(file, d).is_none()
    }

    pub(crate) fn instance(&self, i: u32) -> Option<&Instance> {
        self.instances.get(i as usize)
    }

    pub(crate) fn ast(&self, file: u16) -> Option<&Ast> {
        self.files.get(usize::from(file)).map(|f| &f.ast)
    }

    pub(crate) fn upvalue(&self, i: u32, up: u32) -> Option<Captured> {
        let inst = self.instance(i)?;
        if self.written_at(inst.file, up).is_some() {
            return Some(Captured::Other);
        }
        self.captured_upvalue(i, up)
    }

    pub(crate) fn captured_upvalue(&self, i: u32, up: u32) -> Option<Captured> {
        let inst = self.instance(i)?;
        let k = *self.slots.get(&(inst.file, inst.func, up))? as usize;
        let (start, len) = inst.values?;
        if k >= len as usize {
            return None;
        }
        self.captured.get(start as usize + k).copied()
    }

    pub(crate) fn site_at(&self, i: u32) -> Option<super::runtime::SiteAt> {
        let inst = self.instance(i)?;
        let parsed = self.files.get(usize::from(inst.file))?;
        let func = parsed.ast.func(inst.func)?;
        let file = self
            .site_files
            .borrow_mut()
            .entry(inst.file)
            .or_insert_with(|| parsed.name.as_str().into())
            .clone();
        Some(super::runtime::SiteAt {
            file,
            line: func.line,
            col: func.col,
            func: inst.func,
        })
    }

    pub(crate) fn loc(&self, found: &Found) -> Loc {
        Loc {
            file: self
                .files
                .get(usize::from(found.file))
                .map(|f| f.name.clone())
                .unwrap_or_default(),
            line: found.line,
            col: 0,
        }
    }

    pub(crate) fn set_outcome(&self, c: u32, d: Disposition) {
        if let Some(slot) = self.outcomes.borrow_mut().get_mut(c as usize) {
            *slot = d;
        }
    }

    pub(super) fn proto_key(&self, i: u32) -> Result<Option<ProtoKey>, Unsupported> {
        let Some(inst) = self.instance(i) else {
            return Ok(None);
        };
        let (start, len) = inst.values.unwrap_or((0, 0));
        self.charge(u64::from(len))?;
        let Some(values) = self
            .captured
            .get(start as usize..start as usize + len as usize)
        else {
            return Ok(None);
        };
        Ok(Some((inst.file, inst.func, values.to_vec())))
    }
}

pub(crate) fn numeral(ast: &Ast, e: u32) -> Option<i64> {
    match ast.expr(e) {
        Expr::Int(n) => Some(n),
        Expr::Paren(x) => numeral(ast, x),
        Expr::Unary(Un::Neg, x) => match ast.expr(x) {
            Expr::Int(n) => n.checked_neg(),
            _ => None,
        },
        _ => None,
    }
}

pub(crate) enum Callee {
    Host(u16),
    Helper(u32),
}

pub(crate) fn resolve_callee(
    an: &Analysis,
    ast: &Ast,
    inst: u32,
    callee: u32,
) -> Result<Callee, Unsupported> {
    match ast.expr(callee) {
        Expr::Index { obj, key } => {
            let Expr::Str(s) = ast.expr(key) else {
                return Err(Unsupported::Callee);
            };
            let name = ast.str(s);
            let bound = an.binding(ast, inst, obj)?;
            let Some(Captured::Module(module)) = bound else {
                let main = super::host::MODULES
                    .get(usize::from(MAIN_STATE))
                    .copied()
                    .unwrap_or("");
                let api = HOST_APIS
                    .iter()
                    .any(|&(m, n)| m == main && n.as_bytes() == name);
                if bound.is_some() && api {
                    return Err(Unsupported::Binding("a host module"));
                }
                return Err(Unsupported::Callee);
            };
            let module_name = super::host::MODULES
                .get(usize::from(module))
                .copied()
                .unwrap_or("");
            let api = HOST_APIS
                .iter()
                .position(|&(m, n)| m == module_name && n.as_bytes() == name)
                .and_then(|i| u16::try_from(i).ok())
                .ok_or(Unsupported::Callee)?;
            if module != MAIN_STATE {
                return Err(Unsupported::HostApi(api));
            }
            Ok(Callee::Host(api))
        }
        Expr::Local(d) => match an.upvalue(inst, d) {
            Some(Captured::Closure(j)) => Ok(Callee::Helper(j)),
            _ => Err(Unsupported::Callee),
        },
        _ => Err(Unsupported::Callee),
    }
}

pub(crate) fn admit(arena: &Arena) -> Result<(), ImportError> {
    let Some(lua) = arena.lua.as_deref() else {
        return Ok(());
    };
    let Some(an) = lua.analysis.as_deref() else {
        return Ok(());
    };
    let stop = |node: Option<u32>, f: Found| {
        let at = if f.why == TOO_LONG {
            node.map(|n| arena.loc(n))
        } else if f.line > 0 {
            Some(an.loc(&f))
        } else {
            node.map(|n| arena.loc(n))
        };
        ImportError::Lua {
            at,
            why: fatal(f.why).unwrap_or(super::LuaWhy::Limit(super::LuaLimit::AnalysisWork)),
        }
    };
    super::effects::walk(an, arena).map_err(|(node, f)| stop(node, f))?;
    let unit = |why| Found {
        why,
        file: 0,
        line: 0,
    };
    an.clock
        .phase(super::clock::Phase::Admit, None, || {
            an.outcomes
                .borrow_mut()
                .resize(lua.callables.len(), Disposition::NeverAnalysed);
            for (_, c) in callable_nodes(arena) {
                an.charge(1)?;
                let Some(callable) = lua.callables.get(c as usize) else {
                    continue;
                };
                if an.outcomes.borrow().get(c as usize) != Some(&Disposition::NeverAnalysed) {
                    continue;
                }
                let d = if callable.root {
                    Disposition::ClassifiedOnly
                } else if callable.instance == NONE {
                    Disposition::Inert
                } else {
                    Disposition::Captured
                };
                an.set_outcome(c, d);
            }
            Ok(())
        })
        .map_err(|w| stop(None, unit(w)))?;
    an.admitted.set(true);
    Ok(())
}

pub(crate) fn callable_nodes(arena: &Arena) -> impl Iterator<Item = (u32, u32)> + '_ {
    let lua = arena.lua.as_deref();
    (0_u32..).zip(&arena.nodes).filter_map(move |(id, n)| {
        let lua = lua?;
        if n.kind != Kind::Lua {
            return None;
        }
        match lua.values.get(n.end as usize)? {
            LuaScalar::Callable(i) => Some((id, *i)),
            _ => None,
        }
    })
}

pub(crate) fn tree(an: &Analysis, i: u32) -> Option<(&Ast, u32)> {
    let inst = an.instance(i)?;
    Some((an.ast(inst.file)?, inst.func))
}

pub(crate) fn is_env(ast: &Ast, up: u32) -> bool {
    up == CHUNK_ENV || ast.decl(up).is_some_and(|d| d.env)
}
