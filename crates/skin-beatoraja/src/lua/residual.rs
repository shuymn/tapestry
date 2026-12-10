use super::callback::{Admitted, Analysis, Captured, MAIN_STATE, fatal};
use super::limits::{MAX_AST_DEPTH, MAX_EXPANDED_NODES, MAX_FOLDED_TEXT_BYTES};
use super::syntax::{Ast, Attrib, Bin, CHUNK_ENV, EXACT, Expr, List, NONE, Stmt, Un};
use super::{HOST_APIS, LuaLimit, LuaWhy, Unsupported};
use skin_model::present::{self, num};

pub(crate) const LIMITS: Unsupported = Unsupported::Construct("past the expression's limits");

pub(crate) const NIL: u8 = 1;
pub(crate) const BOOL: u8 = 2;
pub(crate) const INT: u8 = 4;
pub(crate) const OFF: u8 = 8;
pub(crate) const STR: u8 = 16;
pub(crate) const TABLE: u8 = 32;
pub(crate) const FUNC: u8 = 64;
pub(crate) const FLT: u8 = 128;
pub(crate) const NUM: u8 = INT | FLT;
const TRUTHY: u8 = INT | FLT | OFF | STR | TABLE | FUNC;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum S {
    Name(u32),
    Lit { file: u16, id: u32 },
    Empty,
    Built(u32),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Val {
    Nil,
    Bool(bool),
    Int(i64),
    Float(u64),
    OffValue,
    Str(S),
    Table(u32),
    Closure(u32),
    Module(u8),
    Host(u16),
    Lib(u16),
}

impl Val {
    fn kind(self) -> u8 {
        match self {
            Self::Nil => NIL,
            Self::Bool(_) => BOOL,
            Self::Int(_) => INT,
            Self::Float(_) => FLT,
            Self::OffValue => OFF,
            Self::Str(_) => STR,
            Self::Table(_) => TABLE,
            Self::Closure(_) | Self::Module(_) | Self::Host(_) | Self::Lib(_) => FUNC,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Node {
    Known(Val),
    Read { api: u16, arg: Option<i64> },
    Not(u32),
    Neg(u32),
    Arith(Bin, u32, u32),
    Math(MathOp, u32, u32),
    Cmp(Bin, u32, u32),
    Select { cond: u32, then: u32, other: u32 },
    Unreachable,
    StateUs,
    Slot(u16),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MathOp {
    Floor,
    Ceil,
    Abs,
    Max,
    Min,
}

pub(crate) fn num_val(v: Val) -> Option<present::Val> {
    Some(match v {
        Val::Nil => present::Val::Nil,
        Val::Bool(b) => present::Val::Bool(b),
        Val::Int(n) => present::Val::Int(n),
        Val::Float(f) => present::Val::Float(f64::from_bits(f)),
        _ => return None,
    })
}

fn known_of(v: present::Val) -> Val {
    match v {
        present::Val::Nil => Val::Nil,
        present::Val::Bool(b) => Val::Bool(b),
        present::Val::Int(n) => Val::Int(n),
        present::Val::Float(f) => Val::Float(f.to_bits()),
    }
}

fn failed<T>(f: present::Fail) -> R<T> {
    match f {
        present::Fail::Error => construct("a Lua error"),
        present::Fail::Unavailable => refuse(Unsupported::Range),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Conv {
    Truthy,
    Int,
    Text,
    Index,
    Timer,
    Float,
}

pub(crate) enum Stop {
    Unsupported(Unsupported),
    Fatal(LuaWhy),
}

pub(crate) fn stop(why: Unsupported) -> Stop {
    fatal(why).map_or(Stop::Unsupported(why), Stop::Fatal)
}

pub(crate) type R<T> = Result<T, Stop>;

fn refuse<T>(why: Unsupported) -> R<T> {
    Err(Stop::Unsupported(why))
}

fn construct<T>(what: &'static str) -> R<T> {
    refuse(Unsupported::Construct(what))
}

pub(crate) use paid::{Paid, charge};

mod paid {
    use super::{Analysis, R, did, stop, units};

    #[must_use]
    #[derive(Debug)]
    pub(crate) struct Paid {
        units: u64,
        site: &'static str,
    }

    pub(crate) fn charge(an: &Analysis, site: &'static str, n: u64) -> R<Paid> {
        #[cfg(test)]
        let before = {
            if n > 0 && crate::lua::tests::fail_at(site) {
                an.work.set(crate::lua::limits::MAX_ANALYSIS_WORK);
            }
            an.work.get()
        };
        let r = an.charge(n).map_err(stop);
        #[cfg(test)]
        crate::lua::tests::site_charged(site, an.work.get().saturating_sub(before));
        r.map(|()| Paid { units: n, site })
    }

    impl Paid {
        fn begin(&self) {
            if self.units > 0 {
                did(self.site);
            }
        }

        fn fits(&self, n: usize) {
            debug_assert!(
                units(n) <= self.units,
                "{}: {n} units past a charge of {}",
                self.site,
                self.units
            );
        }

        pub(crate) fn start(self) {
            self.begin();
        }

        pub(crate) fn buffer<T>(self, n: usize) -> Vec<T> {
            self.fits(n);
            self.begin();
            Vec::with_capacity(n)
        }

        pub(crate) fn copy<T: Clone>(self, from: &[T]) -> Vec<T> {
            self.fits(from.len());
            self.begin();
            from.to_vec()
        }

        pub(crate) fn join(self, a: &[u8], b: &[u8]) -> Box<[u8]> {
            let n = a.len().saturating_add(b.len());
            self.fits(n);
            self.begin();
            let mut joined = Vec::with_capacity(n);
            joined.extend_from_slice(a);
            joined.extend_from_slice(b);
            joined.into_boxed_slice()
        }

        pub(crate) fn text(
            self,
            n: usize,
            write: impl FnOnce(&mut String) -> Option<()>,
        ) -> Option<String> {
            self.fits(n);
            self.begin();
            let mut out = String::with_capacity(n);
            write(&mut out)?;
            self.fits(out.capacity());
            Some(out)
        }
    }
}

pub(crate) fn did(site: &'static str) {
    #[cfg(test)]
    super::tests::site_did(site);
    #[cfg(not(test))]
    let _ = site;
}

pub(crate) fn units(n: usize) -> u64 {
    u64::try_from(n).unwrap_or(u64::MAX)
}

#[derive(Debug, Default)]
pub(crate) struct Residual {
    nodes: Vec<Node>,
    kinds: Vec<u8>,
    heights: Vec<u16>,
    pub(crate) reads: Vec<u32>,
    pub(crate) root: u32,
    pub(crate) stores: Vec<(u16, u32)>,
    built: Vec<Box<[u8]>>,
}

impl Residual {
    pub(crate) fn built(&self, k: u32) -> Option<&[u8]> {
        self.built.get(k as usize).map(|b| &**b)
    }

    pub(crate) fn node(&self, r: u32) -> Node {
        self.nodes
            .get(r as usize)
            .copied()
            .unwrap_or(Node::Unreachable)
    }

    pub(crate) fn len(&self) -> u32 {
        u32::try_from(self.nodes.len()).unwrap_or(u32::MAX)
    }

    pub(crate) fn kind(&self, r: u32) -> u8 {
        self.kinds.get(r as usize).copied().unwrap_or(0)
    }

    pub(crate) fn val(&self, r: u32) -> Option<Val> {
        match self.node(r) {
            Node::Known(v) => Some(v),
            _ => None,
        }
    }

    #[cfg(test)]
    pub(crate) fn of(nodes: &[Node]) -> Self {
        let mut kinds: Vec<u8> = Vec::new();
        for &n in nodes {
            let k = kind_of(n, |r| kinds.get(r as usize).copied().unwrap_or(0));
            kinds.push(k);
        }
        Self {
            nodes: nodes.to_vec(),
            kinds,
            heights: vec![1; nodes.len()],
            reads: Vec::new(),
            root: u32::try_from(nodes.len()).unwrap_or(1).saturating_sub(1),
            stores: Vec::new(),
            built: Vec::new(),
        }
    }
}

fn reader(api: u16) -> Option<(usize, u8)> {
    match HOST_APIS.get(usize::from(api)).copied()? {
        ("main_state", "number" | "timer" | "event_index" | "judge") => Some((1, INT)),
        ("main_state", "option") => Some((1, BOOL)),
        ("main_state", "text") => Some((1, STR)),
        ("main_state", "gauge_type") => Some((0, INT)),
        ("main_state", "float_number") => Some((1, FLT)),
        _ => None,
    }
}

fn scene_constant(api: u16, arg: Option<i64>) -> Option<Val> {
    let id = i32::try_from(arg?).ok()?;
    match HOST_APIS.get(usize::from(api)).copied()? {
        ("main_state", "text") => super::facts::scene_text(id).then_some(Val::Str(S::Empty)),
        ("main_state", "option") => super::facts::scene_option(id).map(Val::Bool),
        _ => None,
    }
}

pub(crate) fn is_text(api: u16) -> bool {
    HOST_APIS.get(usize::from(api)) == Some(&("main_state", "text"))
}

pub(crate) fn is_timer(api: u16) -> bool {
    HOST_APIS.get(usize::from(api)) == Some(&("main_state", "timer"))
}

fn call_against_zero(ast: &Ast, call: u32, other: u32) -> bool {
    let bare = |mut e: u32| {
        while let Expr::Paren(x) = ast.expr(e) {
            e = x;
        }
        ast.expr(e)
    };
    matches!(bare(call), Expr::Call { .. })
        && match bare(other) {
            Expr::Int(n) => n == 0,
            Expr::Float(bits) => f64::from_bits(bits) == 0.0,
            _ => false,
        }
}

fn is_time(api: u16) -> bool {
    HOST_APIS.get(usize::from(api)) == Some(&("main_state", "time"))
}

#[derive(Clone, Copy, Debug)]
enum Done {
    No,
    Yes(u32),
    Maybe(u32, u32),
}

type Env = Vec<(u32, u32)>;

struct Frame<'a> {
    ast: &'a Ast,
    inst: u32,
    file: u16,
    env: Env,
    cells: usize,
}

struct Eval<'a> {
    interfered: &'a std::cell::Cell<Option<super::callback::Site>>,
    an: &'a Analysis,
    cancelled: &'a dyn Fn() -> bool,
    res: Residual,
    depth: u32,
    stack: Vec<u32>,
    text: bool,
    play_text: bool,
    zero_operand: bool,
    cells: &'a [(u32, u16)],
    ret: Option<Vec<u32>>,
}

pub(crate) fn evaluate(
    adm: Admitted<'_>,
    inst: u32,
    conv: Conv,
    cells: &[(u32, u16)],
    cancelled: &dyn Fn() -> bool,
    interfered: &std::cell::Cell<Option<super::callback::Site>>,
) -> R<Residual> {
    let mut ev = Eval {
        interfered,
        an: adm.analysis(),
        cancelled,
        res: Residual::default(),
        depth: 0,
        stack: Vec::new(),
        text: conv == Conv::Text,
        play_text: conv == Conv::Text
            && adm
                .analysis()
                .facts
                .is_some_and(|f| f.scene == skin_model::ScreenKind::Play),
        zero_operand: false,
        cells,
        ret: None,
    };
    let v = ev.function(inst, &[])?;
    let root = match conv {
        Conv::Truthy => ev.truthy(v)?,
        Conv::Int | Conv::Index => ev.integer(v)?,
        Conv::Float => ev.float(v)?,
        Conv::Text => v,
        Conv::Timer => {
            if ev.kind(v) & !(NIL | BOOL | NUM | OFF) != 0 {
                return refuse(Unsupported::Type);
            }
            v
        }
    };
    ev.res.root = root;
    Ok(ev.res)
}

fn kind_of(node: Node, k: impl Fn(u32) -> u8) -> u8 {
    match node {
        Node::Known(v) => v.kind(),
        Node::Read { api, .. } => reader(api).map_or(0, |(_, k)| k),
        Node::Unreachable => 0,
        Node::StateUs => INT | FLT,
        Node::Slot(_) => INT | OFF,
        Node::Not(_) | Node::Cmp(..) => BOOL,
        Node::Neg(x) => k(x) & NUM,
        Node::Arith(op, a, b) => {
            let (ka, kb) = (k(a), k(b));
            if op == Bin::Div {
                FLT
            } else if op == Bin::Mod {
                (if ka & kb & INT != 0 { INT | FLT } else { 0 }) | ((ka | kb) & FLT)
            } else {
                (if ka & kb & INT != 0 { INT } else { 0 }) | ((ka | kb) & FLT)
            }
        }
        Node::Math(f, a, b) => {
            let ka = k(a);
            match f {
                MathOp::Floor | MathOp::Ceil => (if ka & NUM != 0 { INT } else { 0 }) | (ka & FLT),
                MathOp::Abs => ka & NUM,
                MathOp::Max | MathOp::Min => (ka | k(b)) & NUM,
            }
        }
        Node::Select { then, other, .. } => k(then) | k(other),
    }
}

impl<'a> Eval<'a> {
    fn push(&mut self, node: Node) -> R<u32> {
        let h = |r: u32| self.res.heights.get(r as usize).copied().unwrap_or(0);
        let kind = kind_of(node, |r| self.res.kind(r));
        let height = match node {
            Node::Known(_)
            | Node::Read { .. }
            | Node::Unreachable
            | Node::StateUs
            | Node::Slot(_) => 1,
            Node::Not(x) | Node::Neg(x) => h(x),
            Node::Arith(_, a, b) | Node::Math(_, a, b) | Node::Cmp(_, a, b) => h(a).max(h(b)),
            Node::Select { cond, then, other } => h(cond).max(h(then)).max(h(other)),
        };
        let height = match node {
            Node::Known(_)
            | Node::Read { .. }
            | Node::Unreachable
            | Node::StateUs
            | Node::Slot(_) => height,
            _ => height.saturating_add(1),
        };
        #[cfg(test)]
        let nesting = if super::tests::fail_at("height") {
            2
        } else {
            skin_model::MAX_NESTING
        };
        #[cfg(not(test))]
        let nesting = skin_model::MAX_NESTING;
        if usize::from(height) > nesting {
            return refuse(LIMITS);
        }
        #[cfg(test)]
        let before = {
            if super::tests::fail_at("node") {
                self.an.expanded.set(MAX_EXPANDED_NODES);
            }
            self.an.expanded.get()
        };
        let total = self.an.expanded.get().saturating_add(1);
        if total > MAX_EXPANDED_NODES {
            return Err(Stop::Fatal(LuaWhy::Limit(LuaLimit::Expansion)));
        }
        self.an.expanded.set(total);
        #[cfg(test)]
        super::tests::site_charged("node", self.an.expanded.get().saturating_sub(before));
        did("node");
        let id = u32::try_from(self.res.nodes.len())
            .map_err(|_| Stop::Fatal(LuaWhy::Limit(LuaLimit::Expansion)))?;
        self.res.nodes.push(node);
        self.res.kinds.push(kind);
        self.res.heights.push(height);
        Ok(id)
    }

    fn known(&mut self, v: Val) -> R<u32> {
        self.push(Node::Known(v))
    }

    fn val(&self, r: u32) -> Option<Val> {
        self.res.val(r)
    }

    fn kind(&self, r: u32) -> u8 {
        self.res.kind(r)
    }

    fn mixed(&self, r: u32) -> Option<(u32, u32, u32)> {
        let k = self.kind(r);
        match self.res.node(r) {
            Node::Select { cond, then, other } if k & k.wrapping_sub(1) != 0 => {
                Some((cond, then, other))
            }
            _ => None,
        }
    }

    fn bound(&self, file: u16, d: u32) -> R<()> {
        if !self.an.cell_holds(file, d) {
            self.interfered.set(self.an.written_at(file, d));
            return refuse(Unsupported::Interference);
        }
        Ok(())
    }

    fn deeper<T>(&mut self, f: impl FnOnce(&mut Self) -> R<T>) -> R<T> {
        #[cfg(test)]
        if super::tests::fail_at("depth") {
            self.depth = MAX_AST_DEPTH;
        }
        if self.depth >= MAX_AST_DEPTH {
            return Err(Stop::Fatal(LuaWhy::Limit(LuaLimit::AstDepth)));
        }
        charge(self.an, "depth", 1)?.start();
        self.depth += 1;
        let r = f(self);
        self.depth -= 1;
        r
    }

    fn select(&mut self, cond: u32, then: u32, other: u32) -> R<u32> {
        match self.val(cond) {
            Some(Val::Bool(true)) => return Ok(then),
            Some(Val::Bool(false)) => return Ok(other),
            _ => {}
        }
        let then = match self.res.node(then) {
            Node::Select {
                cond: c, then: t, ..
            } if c == cond => t,
            _ => then,
        };
        let other = match self.res.node(other) {
            Node::Select {
                cond: c, other: o, ..
            } if c == cond => o,
            _ => other,
        };
        if then == other || self.res.node(other) == Node::Unreachable {
            return Ok(then);
        }
        if self.res.node(then) == Node::Unreachable {
            return Ok(other);
        }
        match (self.val(then), self.val(other)) {
            (Some(a), Some(b)) if a == b && !matches!(a, Val::Str(_)) => return Ok(then),
            (Some(Val::Bool(true)), Some(Val::Bool(false))) => return Ok(cond),
            _ => {}
        }
        self.push(Node::Select { cond, then, other })
    }

    fn function(&mut self, j: u32, args: &[u32]) -> R<u32> {
        #[cfg(test)]
        super::tests::expansion_witness();
        if (self.cancelled)() {
            return Err(Stop::Fatal(LuaWhy::Cancelled));
        }
        charge(self.an, "scan", units(self.stack.len()))?.start();
        if self.stack.contains(&j) {
            return refuse(Unsupported::Recursion);
        }
        let untagged = || Stop::Unsupported(Unsupported::Capture("an untagged closure"));
        let inst = *self.an.instance(j).ok_or_else(untagged)?;
        let ast = self.an.ast(inst.file).ok_or_else(untagged)?;
        let f = ast.func(inst.func).ok_or_else(untagged)?;
        if f.vararg {
            return construct("vararg");
        }
        if inst.values.is_none() && f.upvalues.1 > 0 {
            return refuse(Unsupported::Capture("no reader"));
        }
        let params = ast.list(f.params);
        let cells = if self.stack.is_empty() {
            self.cells
        } else {
            &[]
        };
        let mut env = charge(
            self.an,
            "bind",
            units(params.len().max(args.len()) + cells.len()),
        )?
        .buffer(params.len() + cells.len());
        for &(d, k) in cells {
            let v = self.push(Node::Slot(k))?;
            env.push((d, v));
        }
        for (k, &p) in params.iter().enumerate() {
            let v = match args.get(k) {
                Some(&a) => a,
                None => self.known(Val::Nil)?,
            };
            env.push((p, v));
        }
        let mut frame = Frame {
            ast,
            inst: j,
            file: inst.file,
            env,
            cells: cells.len(),
        };
        self.stack.push(j);
        let mut done = Done::No;
        let r = self.block(&mut frame, f.body, &mut done);
        self.stack.pop();
        r?;
        if frame.cells > 0 {
            let ret = self.ret.take().unwrap_or_default();
            for (i, &(_, k)) in cells.iter().enumerate() {
                let end = frame.env.get(i).map_or(0, |&(_, v)| v);
                let returned = ret.get(i).copied();
                let v = match (done, returned) {
                    (Done::No, _) | (_, None) => end,
                    (Done::Yes(_), Some(r)) => r,
                    (Done::Maybe(c, _), Some(r)) => self.select(c, r, end)?,
                };
                self.res.stores.push((k, v));
            }
        }
        match done {
            Done::No => self.known(Val::Nil),
            Done::Yes(v) => Ok(v),
            Done::Maybe(c, v) => {
                let nil = self.known(Val::Nil)?;
                self.select(c, v, nil)
            }
        }
    }

    fn block(&mut self, f: &mut Frame<'a>, body: List, done: &mut Done) -> R<()> {
        self.deeper(|ev| ev.block_in(f, body, done))
    }

    fn block_in(&mut self, f: &mut Frame<'a>, body: List, done: &mut Done) -> R<()> {
        let mark = f.env.len();
        for &s in f.ast.list(body) {
            if matches!(done, Done::Yes(_)) {
                break;
            }
            charge(self.an, "stmt", 1)?.start();
            self.stmt(f, s, done)?;
        }
        f.env.truncate(mark);
        Ok(())
    }

    fn slot(&self, f: &Frame<'a>, d: u32) -> R<Option<usize>> {
        self.an.charge(units(f.env.len())).map_err(stop)?;
        Ok(f.env.iter().rposition(|&(x, _)| x == d))
    }

    fn stmt(&mut self, f: &mut Frame<'a>, s: u32, done: &mut Done) -> R<()> {
        let ast = f.ast;
        match ast.stmt(s) {
            Stmt::Empty => Ok(()),
            Stmt::Local { names, exprs } => {
                let (ns, es) = (ast.list(names), ast.list(exprs));
                charge(self.an, "list:local", units(ns.len() + es.len()))?.start();
                for &d in ns {
                    if ast.decl(d).is_some_and(|x| x.attrib == Attrib::Close) {
                        return construct("<close>");
                    }
                }
                let vals = self.values(f, es, ns.len())?;
                for (k, &d) in ns.iter().enumerate() {
                    let v = match vals.get(k) {
                        Some(&v) => v,
                        None => self.known(Val::Nil)?,
                    };
                    f.env.push((d, v));
                }
                Ok(())
            }
            Stmt::Assign { targets, exprs } => {
                let ts = ast.list(targets);
                let mut slots = charge(
                    self.an,
                    "list:assign",
                    units(ts.len() + ast.list(exprs).len()),
                )?
                .buffer(ts.len());
                for &t in ts {
                    let Expr::Local(d) = ast.expr(t) else {
                        return construct("assignment");
                    };
                    let Some(k) = self.slot(f, d)? else {
                        return construct("assignment");
                    };
                    slots.push(k);
                }
                let mut sorted = charge(self.an, "targets", units(slots.len()))?.copy(&slots);
                sorted.sort_unstable();
                if sorted.windows(2).any(|w| w.first() == w.get(1)) {
                    return construct("a target assigned twice");
                }
                let vals = self.values(f, ast.list(exprs), slots.len())?;
                for (k, &slot) in slots.iter().enumerate() {
                    let v = match vals.get(k) {
                        Some(&v) => v,
                        None => self.known(Val::Nil)?,
                    };
                    if let Some(entry) = f.env.get_mut(slot) {
                        entry.1 = v;
                    }
                }
                Ok(())
            }
            Stmt::Call(e) => self.expr(f, e).map(|_| ()),
            Stmt::Return(list) => {
                let v = match ast.list(list) {
                    [] => self.known(Val::Nil)?,
                    &[e] => self.expr(f, e)?,
                    _ => return construct("return list"),
                };
                if f.cells > 0 {
                    let now: Vec<u32> = f.env.iter().take(f.cells).map(|&(_, v)| v).collect();
                    self.ret = Some(match (*done, self.ret.take()) {
                        (Done::Maybe(c, _), Some(before)) => {
                            let mut out = Vec::with_capacity(now.len());
                            for (&b, &n) in before.iter().zip(&now) {
                                out.push(self.select(c, b, n)?);
                            }
                            out
                        }
                        _ => now,
                    });
                }
                *done = match *done {
                    Done::No => Done::Yes(v),
                    Done::Maybe(c, w) => Done::Yes(self.select(c, w, v)?),
                    Done::Yes(w) => Done::Yes(w),
                };
                Ok(())
            }
            Stmt::If(arms) => self.branches(f, ast.list(arms), done),
            Stmt::Do(body) => self.block(f, body, done),
            other => construct(other.name()),
        }
    }

    fn branches(&mut self, f: &mut Frame<'a>, arms: &[u32], done: &mut Done) -> R<()> {
        let mut taken: Vec<(u32, Env, Done, Option<Vec<u32>>)> = Vec::new();
        for arm in arms.chunks(3) {
            let &[c, s, n] = arm else {
                break;
            };
            let cond = if c == NONE {
                self.known(Val::Bool(true))?
            } else {
                let x = self.expr(f, c)?;
                self.truthy(x)?
            };
            match self.val(cond) {
                Some(Val::Bool(true)) => {
                    self.block(f, (s, n), done)?;
                    break;
                }
                Some(Val::Bool(false)) => {}
                _ => {
                    let env = charge(self.an, "env", units(f.env.len()))?.copy(&f.env);
                    let before = (env, *done, self.ret.clone());
                    self.block(f, (s, n), done)?;
                    let env = std::mem::replace(&mut f.env, before.0);
                    let after = std::mem::replace(done, before.1);
                    let ret = std::mem::replace(&mut self.ret, before.2);
                    taken.push((cond, env, after, ret));
                }
            }
        }
        while let Some((cond, env, after, ret)) = taken.pop() {
            let rest = self.ret.take();
            self.ret = self.merge_cells(cond, ret, rest)?;
            charge(self.an, "env", units(f.env.len()))?.start();
            match (after, *done) {
                (Done::Yes(_), _) => {}
                (_, Done::Yes(_)) => f.env = env,
                _ => {
                    for (k, &(_, t)) in env.iter().enumerate() {
                        let Some(&(_, o)) = f.env.get(k) else {
                            continue;
                        };
                        if t != o {
                            let v = self.select(cond, t, o)?;
                            if let Some(slot) = f.env.get_mut(k) {
                                slot.1 = v;
                            }
                        }
                    }
                }
            }
            *done = self.merge(cond, after, *done)?;
        }
        Ok(())
    }

    fn merge_cells(
        &mut self,
        cond: u32,
        a: Option<Vec<u32>>,
        b: Option<Vec<u32>>,
    ) -> R<Option<Vec<u32>>> {
        let (a, b) = match (a, b) {
            (None, None) => return Ok(None),
            (a, b) => (a, b),
        };
        let n = self.cells.len();
        let mut out = Vec::with_capacity(n);
        for i in 0..n {
            let side = |ev: &mut Self, s: &Option<Vec<u32>>| -> R<u32> {
                match s.as_ref().and_then(|v| v.get(i)) {
                    Some(&v) => Ok(v),
                    None => ev.push(Node::Unreachable),
                }
            };
            let x = side(self, &a)?;
            let y = side(self, &b)?;
            out.push(self.select(cond, x, y)?);
        }
        Ok(Some(out))
    }

    fn merge(&mut self, cond: u32, a: Done, b: Done) -> R<Done> {
        Ok(match (a, b) {
            (Done::No, Done::No) => Done::No,
            (Done::Yes(x), Done::Yes(y)) => Done::Yes(self.select(cond, x, y)?),
            _ => {
                let (ra, va) = self.parts(a)?;
                let (rb, vb) = self.parts(b)?;
                let r = self.select(cond, ra, rb)?;
                let v = self.select(cond, va, vb)?;
                Done::Maybe(r, v)
            }
        })
    }

    fn parts(&mut self, d: Done) -> R<(u32, u32)> {
        Ok(match d {
            Done::No => (self.known(Val::Bool(false))?, self.push(Node::Unreachable)?),
            Done::Yes(v) => (self.known(Val::Bool(true))?, v),
            Done::Maybe(r, v) => (r, v),
        })
    }

    fn expr(&mut self, f: &mut Frame<'a>, e: u32) -> R<u32> {
        self.deeper(|ev| ev.expr_inner(f, e))
    }

    fn expr_inner(&mut self, f: &mut Frame<'a>, e: u32) -> R<u32> {
        let ast = f.ast;
        match ast.expr(e) {
            Expr::Nil => self.known(Val::Nil),
            Expr::True => self.known(Val::Bool(true)),
            Expr::False => self.known(Val::Bool(false)),
            Expr::Int(n) => {
                if ast.wide(e) || n.unsigned_abs() > EXACT {
                    return refuse(Unsupported::Range);
                }
                self.known(Val::Int(n))
            }
            Expr::Float(bits) => self.known(Val::Float(bits)),
            Expr::Str(s) => self.known(Val::Str(S::Lit {
                file: f.file,
                id: s,
            })),
            Expr::Vararg => construct("vararg"),
            Expr::Func(_) => construct("function"),
            Expr::Table(_) => construct("table"),
            Expr::Method { .. } => construct("method call"),
            Expr::Paren(x) => self.expr(f, x),
            Expr::Local(d) => self.local(f, d),
            Expr::Global { name, env } => self.global(f, name, env),
            Expr::Index { obj, key } => {
                let o = self.expr(f, obj)?;
                let k = self.expr(f, key)?;
                self.index(o, k)
            }
            Expr::Call { callee, args } => self.call(f, callee, args),
            Expr::Unary(Un::Len, _) => construct("#"),
            Expr::Unary(Un::BNot, _) => construct("bitwise"),
            Expr::Unary(Un::Neg, x) => {
                let v = self.expr(f, x)?;
                self.neg(v)
            }
            Expr::Unary(Un::Not, x) => {
                let v = self.expr(f, x)?;
                let t = self.truthy(v)?;
                self.not(t)
            }
            Expr::Binary(op, a, b) => self.binary(f, op, a, b),
        }
    }

    fn local(&mut self, f: &mut Frame<'a>, d: u32) -> R<u32> {
        if let Some(k) = self.slot(f, d)?
            && let Some(&(_, v)) = f.env.get(k)
        {
            return Ok(v);
        }
        self.bound(f.file, d)?;
        match self.an.upvalue(f.inst, d) {
            Some(c) => self.captured(c, Some((f.ast, f.file, d))),
            None => refuse(Unsupported::Capture("an upvalue")),
        }
    }

    fn global(&mut self, f: &mut Frame<'a>, name: u32, env: u32) -> R<u32> {
        if env != CHUNK_ENV && self.slot(f, env)?.is_some() {
            return construct("_ENV");
        }
        self.bound(f.file, env)?;
        match self.an.global(f.inst, env, f.ast.str(name)).map_err(stop)? {
            Some(c) => self.captured(c, None),
            None => refuse(Unsupported::Capture("an entry no path copied")),
        }
    }

    fn captured(&mut self, c: Captured, decl: Option<(&Ast, u16, u32)>) -> R<u32> {
        let v = match c {
            Captured::Nil => Val::Nil,
            Captured::Bool(b) => Val::Bool(b),
            Captured::Int(n) if n.unsigned_abs() <= EXACT => Val::Int(n),
            Captured::Int(i64::MIN) if self.off_provenance(decl) => Val::OffValue,
            Captured::Int(_) => return refuse(Unsupported::Range),
            Captured::Float(bits) if f64::from_bits(bits) == 0.0 => Val::Float(0.0_f64.to_bits()),
            Captured::Float(bits) => Val::Float(bits),
            Captured::Str(id) => Val::Str(S::Name(id)),
            Captured::Host(api) => Val::Host(api),
            Captured::Module(m) => Val::Module(m),
            Captured::Closure(j) => Val::Closure(j),
            Captured::Table { id, meta: false } => Val::Table(id),
            Captured::Table { id, meta: true } => {
                return refuse(Unsupported::Capture(self.metatable(id)));
            }
            Captured::Lib(l) => Val::Lib(l),
            Captured::Other => return refuse(Unsupported::Capture("a captured value")),
        };
        self.known(v)
    }

    fn off_provenance(&self, decl: Option<(&Ast, u16, u32)>) -> bool {
        let Some((ast, file, d)) = decl else {
            return false;
        };
        let key = (u64::from(file) << 32) | u64::from(d);
        self.an.module_intact
            && self.an.marks.get(&key) == Some(&true)
            && ast.decl(d).is_some_and(|x| !x.assigned)
    }

    fn metatable(&self, id: u32) -> &'static str {
        let option = self.an.config.and_then(|c| {
            let k = self.an.names.get(&b"option"[..])?;
            match self.an.tables.get(c as usize)?.get(k)? {
                Captured::Table { id, .. } => Some(*id),
                _ => None,
            }
        });
        if self.an.config == Some(id) {
            "skin_config's metatable"
        } else if option == Some(id) {
            "skin_config.option's metatable"
        } else {
            "a table's metatable"
        }
    }

    fn bytes(&self, file: u16, id: u32) -> &'a [u8] {
        self.an.ast(file).map_or(&[][..], |a| a.str(id))
    }

    fn index(&mut self, o: u32, k: u32) -> R<u32> {
        match (self.val(o), self.val(k)) {
            (Some(Val::Module(m)), Some(Val::Str(S::Lit { file, id }))) => {
                let name = self.bytes(file, id);
                if name == b"timer_off_value" {
                    return if m == MAIN_STATE {
                        self.known(Val::OffValue)
                    } else {
                        construct("module member")
                    };
                }
                let module = super::host::MODULES
                    .get(usize::from(m))
                    .copied()
                    .unwrap_or("");
                let api = HOST_APIS
                    .iter()
                    .position(|&(x, n)| x == module && n.as_bytes() == name)
                    .and_then(|i| u16::try_from(i).ok());
                match api {
                    Some(api) => self.known(Val::Host(api)),
                    None => construct("module member"),
                }
            }
            (Some(Val::Table(t)), Some(Val::Str(s))) => {
                let c = match s {
                    S::Lit { file, id } => self.an.entry(t, self.bytes(file, id)).map_err(stop)?,
                    S::Name(n) => {
                        self.an.charge(1).map_err(stop)?;
                        self.an
                            .tables
                            .get(t as usize)
                            .and_then(|m| m.get(&n))
                            .copied()
                    }
                    S::Empty => self.an.entry(t, b"").map_err(stop)?,
                    S::Built(_) => return construct("a built string key"),
                };
                match c {
                    Some(c) => self.captured(c, None),
                    None => refuse(Unsupported::Capture("an entry no path copied")),
                }
            }
            (Some(Val::Nil | Val::Bool(_) | Val::Int(_) | Val::Float(_) | Val::OffValue), _) => {
                construct("a Lua error")
            }
            _ => construct("index"),
        }
    }

    fn values(&mut self, f: &mut Frame<'a>, es: &[u32], keep: usize) -> R<Vec<u32>> {
        let mut vals = Vec::with_capacity(keep.min(es.len()));
        for (k, &e) in es.iter().enumerate() {
            let v = self.expr(f, e)?;
            if k < keep {
                vals.push(v);
            }
        }
        Ok(vals)
    }

    fn call(&mut self, f: &mut Frame<'a>, callee: u32, args: List) -> R<u32> {
        let zero_operand = std::mem::take(&mut self.zero_operand);
        let c = self.expr(f, callee)?;
        let args = f.ast.list(args);
        match self.val(c) {
            Some(Val::Closure(j)) => {
                self.an.charge(1).map_err(stop)?;
                charge(self.an, "list:call", units(args.len()))?.start();
                let xs = self.values(f, args, args.len())?;
                self.deeper(|ev| ev.function(j, &xs))
            }
            Some(Val::Host(api)) if is_time(api) => {
                if !args.is_empty() {
                    return construct("host arguments");
                }
                self.push(Node::StateUs)
            }
            Some(Val::Host(api)) => {
                let Some((arity, kind)) = reader(api) else {
                    return refuse(Unsupported::HostApi(api));
                };
                if kind == FLT && !zero_operand {
                    return refuse(Unsupported::Type);
                }
                charge(self.an, "list:host", units(args.len()))?.start();
                let xs = self.values(f, args, args.len())?;
                if xs.len() != arity {
                    return construct("host arguments");
                }
                let arg = match xs.first() {
                    None => None,
                    Some(&x) => match self.val(x) {
                        Some(Val::Int(n)) => Some(n),
                        _ => return construct("host arguments"),
                    },
                };
                if self.text
                    && let Some(known) = scene_constant(api, arg)
                {
                    return self.known(known);
                }
                if self.play_text
                    && let Some(v) = self.chart_fact(api, arg)?
                {
                    return self.known(Val::Int(v.into()));
                }
                let r = self.push(Node::Read { api, arg })?;
                charge(self.an, "read", 1)?.start();
                self.res.reads.push(r);
                Ok(r)
            }
            Some(Val::Lib(l)) => self.library(f, l, args),
            _ => refuse(Unsupported::Callee),
        }
    }

    fn chart_fact(&self, api: u16, arg: Option<i64>) -> R<Option<i32>> {
        use super::facts::{Fact, FactId, FactRead, FactValue};
        if HOST_APIS.get(usize::from(api)) != Some(&("main_state", "number")) {
            return Ok(None);
        }
        let Some(fact) = arg
            .and_then(|n| i32::try_from(n).ok())
            .and_then(super::facts::chart_fact)
        else {
            return Ok(None);
        };
        let Some(facts) = self.an.facts else {
            return Ok(None);
        };
        match facts.chart(fact) {
            Fact::Known(v) => {
                self.an.read_fact(FactRead {
                    fact,
                    value: FactValue::Int(v),
                });
                if fact == FactId::ChartTotal && !(0..=skin_model::READOUT_MAX).contains(&v) {
                    return construct("a chart total past its range");
                }
                Ok(Some(v))
            }
            Fact::Pending => {
                if self.an.pending.get().is_none() {
                    self.an.pending.set(Some(fact));
                }
                Err(Stop::Fatal(LuaWhy::Cancelled))
            }
            Fact::Unavailable => Ok(None),
        }
    }

    fn visit(&self) -> R<()> {
        charge(self.an, "visit", 1)?.start();
        Ok(())
    }

    fn truthy(&mut self, v: u32) -> R<u32> {
        self.visit()?;
        let k = self.kind(v);
        if k == 0 || k == BOOL {
            return Ok(v);
        }
        if k & !TRUTHY == 0 {
            return self.known(Val::Bool(true));
        }
        if k == NIL {
            return self.known(Val::Bool(false));
        }
        let Some((c, a, b)) = self.mixed(v) else {
            return refuse(Unsupported::Type);
        };
        let a = self.truthy(a)?;
        let b = self.truthy(b)?;
        self.select(c, a, b)
    }

    fn truth_of(&self, v: u32) -> Option<bool> {
        let k = self.kind(v);
        if k == BOOL {
            return match self.val(v) {
                Some(Val::Bool(b)) => Some(b),
                _ => None,
            };
        }
        if k != 0 && k & !TRUTHY == 0 {
            return Some(true);
        }
        (k == NIL).then_some(false)
    }

    fn integer(&mut self, v: u32) -> R<u32> {
        self.visit()?;
        let k = self.kind(v);
        if k & !NUM == 0 {
            return Ok(v);
        }
        if k & !(NIL | BOOL) == 0 {
            return self.known(Val::Int(0));
        }
        if let Some((c, a, b)) = self.mixed(v) {
            let a = self.integer(a)?;
            let b = self.integer(b)?;
            return self.select(c, a, b);
        }
        if k == OFF {
            return refuse(Unsupported::Range);
        }
        refuse(Unsupported::Type)
    }

    fn float(&mut self, v: u32) -> R<u32> {
        self.visit()?;
        let k = self.kind(v);
        if k & !NUM == 0 {
            return Ok(v);
        }
        if k & !(NIL | BOOL) == 0 {
            return self.known(Val::Int(0));
        }
        if let Some(Val::Str(s)) = self.val(v) {
            let d = match s {
                S::Empty => 0.0,
                S::Lit { file, id } => {
                    let b = self.bytes(file, id);
                    charge(self.an, "str", units(b.len()))?.start();
                    crate::numeral::number(b).unwrap_or(0.0)
                }
                S::Name(n) => {
                    charge(self.an, "str", units(self.an.names.len()))?.start();
                    let b = self
                        .an
                        .names
                        .iter()
                        .find(|&(_, &m)| m == n)
                        .map(|(b, _)| &**b);
                    let Some(b) = b else {
                        return refuse(Unsupported::Type);
                    };
                    charge(self.an, "str", units(b.len()))?.start();
                    crate::numeral::number(b).unwrap_or(0.0)
                }
                S::Built(_) => return refuse(Unsupported::Type),
            };
            return self.known(Val::Float(d.to_bits()));
        }
        if let Some((c, a, b)) = self.mixed(v) {
            let a = self.float(a)?;
            let b = self.float(b)?;
            return self.select(c, a, b);
        }
        if k == OFF {
            return refuse(Unsupported::Range);
        }
        refuse(Unsupported::Type)
    }

    fn not(&mut self, t: u32) -> R<u32> {
        match self.val(t) {
            Some(Val::Bool(b)) => self.known(Val::Bool(!b)),
            _ if self.kind(t) == 0 => Ok(t),
            _ => self.push(Node::Not(t)),
        }
    }

    fn neg(&mut self, v: u32) -> R<u32> {
        self.visit()?;
        if let Some((c, a, b)) = self.mixed(v) {
            let a = self.neg(a)?;
            let b = self.neg(b)?;
            return self.select(c, a, b);
        }
        match self.kind(v) {
            0 => Ok(v),
            k if k & !NUM == 0 => match self.val(v).and_then(num_val) {
                Some(x) => {
                    let r = num::neg(x).or_else(failed)?;
                    self.known(known_of(r))
                }
                None => self.push(Node::Neg(v)),
            },
            OFF => refuse(Unsupported::Range),
            STR => refuse(Unsupported::Type),
            _ => construct("a Lua error"),
        }
    }

    fn binary(&mut self, f: &mut Frame<'a>, op: Bin, a: u32, b: u32) -> R<u32> {
        match op {
            Bin::Pow => return construct("^"),
            Bin::Concat if !self.play_text => return construct(".."),
            Bin::BAnd | Bin::BOr | Bin::BXor | Bin::Shl | Bin::Shr => return construct("bitwise"),
            _ => {}
        }
        match op {
            Bin::And | Bin::Or => {
                let x = self.expr(f, a)?;
                match (self.truth_of(x), op == Bin::And) {
                    (Some(true), true) | (Some(false), false) => self.expr(f, b),
                    (Some(_), _) => Ok(x),
                    (None, and) => {
                        let y = self.expr(f, b)?;
                        let t = self.truthy(x)?;
                        if and {
                            self.select(t, y, x)
                        } else {
                            self.select(t, x, y)
                        }
                    }
                }
            }
            Bin::Concat => {
                let x = self.expr(f, a)?;
                let y = self.expr(f, b)?;
                self.concat(x, y)
            }
            _ => {
                let zero = matches!(op, Bin::Eq | Bin::Ne);
                self.zero_operand = zero && call_against_zero(f.ast, a, b);
                let x = self.expr(f, a)?;
                self.zero_operand = zero && call_against_zero(f.ast, b, a);
                let y = self.expr(f, b)?;
                self.zero_operand = false;
                self.op(op, x, y)
            }
        }
    }

    fn op(&mut self, op: Bin, x: u32, y: u32) -> R<u32> {
        self.visit()?;
        if let Some((c, a, b)) = self.mixed(x) {
            let a = self.op(op, a, y)?;
            let b = self.op(op, b, y)?;
            return self.select(c, a, b);
        }
        if let Some((c, a, b)) = self.mixed(y) {
            let a = self.op(op, x, a)?;
            let b = self.op(op, x, b)?;
            return self.select(c, a, b);
        }
        let (kx, ky) = (self.kind(x), self.kind(y));
        if kx == 0 {
            return Ok(x);
        }
        if ky == 0 {
            return Ok(y);
        }
        let nums = match (self.val(x).and_then(num_val), self.val(y).and_then(num_val)) {
            (Some(p), Some(q)) if kx & !NUM == 0 && ky & !NUM == 0 => Some((p, q)),
            _ => None,
        };
        match op {
            Bin::Add | Bin::Sub | Bin::Mul | Bin::Div | Bin::IDiv | Bin::Mod => {
                if (kx | ky) & (NIL | BOOL | TABLE | FUNC) != 0 {
                    return construct("a Lua error");
                }
                if (kx | ky) & OFF != 0 {
                    return refuse(Unsupported::Range);
                }
                if (kx | ky) & STR != 0 {
                    return refuse(Unsupported::Type);
                }
                if let Some((p, q)) = nums {
                    let r = num::arith(arith(op), p, q).or_else(failed)?;
                    return self.known(known_of(r));
                }
                self.push(Node::Arith(op, x, y))
            }
            Bin::Lt | Bin::Le | Bin::Gt | Bin::Ge => {
                if (kx | ky) & OFF != 0 {
                    return refuse(Unsupported::Range);
                }
                if kx == STR && ky == STR {
                    return refuse(Unsupported::Type);
                }
                if kx & !NUM != 0 || ky & !NUM != 0 {
                    return construct("a Lua error");
                }
                if let Some((p, q)) = nums {
                    let r = match op {
                        Bin::Lt => num::compare(present::Cmp::Lt, p, q),
                        Bin::Le => num::compare(present::Cmp::Le, p, q),
                        Bin::Gt => num::compare(present::Cmp::Lt, q, p),
                        _ => num::compare(present::Cmp::Le, q, p),
                    }
                    .or_else(failed)?;
                    return self.known(Val::Bool(r));
                }
                self.push(Node::Cmp(op, x, y))
            }
            Bin::Eq | Bin::Ne => {
                let eq = op == Bin::Eq;
                let slot = |r: u32| matches!(self.res.node(r), Node::Slot(_));
                let comparable = |ev: &Self, r: u32| {
                    slot(r) || matches!(ev.val(r), Some(Val::OffValue | Val::Int(_)))
                };
                if (slot(x) || slot(y)) && comparable(self, x) && comparable(self, y) {
                    return self.push(Node::Cmp(op, x, y));
                }
                if kx == OFF || ky == OFF {
                    let (r, off) = if kx == OFF { (y, x) } else { (x, y) };
                    let timer = matches!(self.res.node(r), Node::Read { api, .. } if is_timer(api));
                    if timer && self.val(off) == Some(Val::OffValue) {
                        return self.push(Node::Cmp(op, r, off));
                    }
                    return refuse(Unsupported::Range);
                }
                let numbers = kx & !NUM == 0 && ky & !NUM == 0;
                if kx != ky && !numbers {
                    return self.known(Val::Bool(!eq));
                }
                if let (Some(a), Some(b)) = (self.val(x), self.val(y)) {
                    let same = self.equal(a, b)?;
                    return self.known(Val::Bool(same == eq));
                }
                if numbers || kx == BOOL {
                    return self.push(Node::Cmp(op, x, y));
                }
                if self.text && kx == STR {
                    let (read, other) = if self.val(y).is_some() {
                        (x, y)
                    } else {
                        (y, x)
                    };
                    if matches!(self.res.node(read), Node::Read { .. })
                        && let Some(Val::Str(s)) = self.val(other)
                        && self.is_empty(s)
                    {
                        return self.push(Node::Cmp(op, read, other));
                    }
                }
                refuse(Unsupported::Type)
            }
            _ => refuse(Unsupported::Type),
        }
    }

    fn library(&mut self, f: &mut Frame<'a>, l: u16, args: &[u32]) -> R<u32> {
        let name = super::sandbox::LIBS
            .get(usize::from(l))
            .copied()
            .unwrap_or("");
        let op = match name {
            "math.floor" => MathOp::Floor,
            "math.ceil" => MathOp::Ceil,
            "math.abs" => MathOp::Abs,
            "math.max" => MathOp::Max,
            "math.min" => MathOp::Min,
            _ => return construct("library call"),
        };
        charge(self.an, "list:lib", units(args.len()))?.start();
        let xs = self.values(f, args, args.len())?;
        let one = matches!(op, MathOp::Floor | MathOp::Ceil | MathOp::Abs);
        if xs.is_empty() || (one && xs.len() != 1) {
            return construct("library call");
        }
        for &x in &xs {
            self.visit()?;
            if self.kind(x) & !NUM != 0 {
                return if self.mixed(x).is_some() {
                    refuse(Unsupported::Type)
                } else {
                    construct("a Lua error")
                };
            }
        }
        let mut acc = *xs.first().ok_or(Stop::Unsupported(Unsupported::Type))?;
        if one {
            if let Some(v) = self.val(acc).and_then(num_val) {
                let fun = match op {
                    MathOp::Floor => present::MathFn::Floor,
                    MathOp::Ceil => present::MathFn::Ceil,
                    _ => present::MathFn::Abs,
                };
                let r = known_of(num::math(fun, v).or_else(failed)?);
                return self.known(r);
            }
            return self.push(Node::Math(op, acc, acc));
        }
        for &x in xs.get(1..).unwrap_or(&[]) {
            acc = match (
                self.val(acc).and_then(num_val),
                self.val(x).and_then(num_val),
            ) {
                (Some(a), Some(b)) => {
                    let r = num::extreme(op == MathOp::Max, a, b).or_else(failed)?;
                    self.known(known_of(r))?
                }
                _ => self.push(Node::Math(op, acc, x))?,
            };
        }
        Ok(acc)
    }

    fn concat(&mut self, x: u32, y: u32) -> R<u32> {
        let (p, q) = (self.val(x), self.val(y));
        let raises = |v: Option<Val>| {
            matches!(
                v,
                Some(
                    Val::Nil
                        | Val::Bool(_)
                        | Val::Table(_)
                        | Val::Closure(_)
                        | Val::Module(_)
                        | Val::Host(_)
                        | Val::Lib(_)
                )
            )
        };
        if raises(p) || raises(q) {
            return construct("a Lua error");
        }
        if p == Some(Val::OffValue) || q == Some(Val::OffValue) {
            return refuse(Unsupported::Range);
        }
        let (Some(p), Some(q)) = (p, q) else {
            return construct("..");
        };
        let joined = {
            let (a, b) = (self.piece(p)?, self.piece(q)?);
            let len = a.len().saturating_add(b.len());
            if len > MAX_FOLDED_TEXT_BYTES {
                return construct("a folded string past its cap");
            }
            charge(self.an, "concat", units(len))?.join(&a, &b)
        };
        let k = u32::try_from(self.res.built.len()).map_err(|_| Stop::Unsupported(LIMITS))?;
        self.res.built.push(joined);
        self.known(Val::Str(S::Built(k)))
    }

    fn piece(&self, v: Val) -> R<std::borrow::Cow<'_, [u8]>> {
        use super::number_text::{NUMBER_TEXT_MAX, number_text};
        use std::borrow::Cow;
        if let Val::Str(s) = v {
            return match self.str_bytes(s)? {
                Some(b) => Ok(Cow::Borrowed(b)),
                None => refuse(Unsupported::Type),
            };
        }
        if !matches!(v, Val::Int(_) | Val::Float(_)) {
            return construct("a Lua error");
        }
        let Some(v) = num_val(v) else {
            return construct("a Lua error");
        };
        match number_text(charge(self.an, "number text", units(NUMBER_TEXT_MAX))?, v) {
            Some(t) => Ok(Cow::Owned(t.into_bytes())),
            None => construct("a Lua error"),
        }
    }

    fn str_bytes(&self, s: S) -> R<Option<&[u8]>> {
        Ok(match s {
            S::Empty => Some(b""),
            S::Lit { file, id } => Some(self.bytes(file, id)),
            S::Name(n) => {
                charge(self.an, "str", units(self.an.names.len()))?.start();
                self.an
                    .names
                    .iter()
                    .find(|&(_, &m)| m == n)
                    .map(|(b, _)| &**b)
            }
            S::Built(k) => self.res.built(k),
        })
    }

    fn is_empty(&self, s: S) -> bool {
        match s {
            S::Empty => true,
            S::Lit { file, id } => self.bytes(file, id).is_empty(),
            S::Name(n) => self.an.names.get(&b""[..]) == Some(&n),
            S::Built(k) => self.res.built(k).is_some_and(<[u8]>::is_empty),
        }
    }

    fn equal(&self, a: Val, b: Val) -> R<bool> {
        let (Val::Str(p), Val::Str(q)) = (a, b) else {
            if let (Some(x), Some(y)) = (num_val(a), num_val(b)) {
                return Ok(num::equal(x, y));
            }
            return Ok(a == b);
        };
        match (p, q) {
            (S::Empty, s) | (s, S::Empty) => Ok(self.is_empty(s)),
            (S::Built(_), _) | (_, S::Built(_)) => {
                let (Some(s), Some(t)) = (self.str_bytes(p)?, self.str_bytes(q)?) else {
                    return refuse(Unsupported::Type);
                };
                charge(self.an, "str", units(s.len().max(t.len())))?.start();
                Ok(s == t)
            }
            (S::Name(m), S::Name(n)) => Ok(m == n),
            (S::Lit { file, id }, S::Name(n)) | (S::Name(n), S::Lit { file, id }) => {
                let s = self.bytes(file, id);
                charge(self.an, "str", units(s.len()))?.start();
                Ok(self.an.names.get(s) == Some(&n))
            }
            (S::Lit { file: f, id: i }, S::Lit { file: g, id: j }) => {
                let (s, t) = (self.bytes(f, i), self.bytes(g, j));
                charge(self.an, "str", units(s.len().max(t.len())))?.start();
                Ok(s == t)
            }
        }
    }
}

pub(crate) fn arith(op: Bin) -> present::Arith {
    match op {
        Bin::Add => present::Arith::Add,
        Bin::Sub => present::Arith::Sub,
        Bin::Mul => present::Arith::Mul,
        Bin::Div => present::Arith::Div,
        Bin::IDiv => present::Arith::IDiv,
        _ => present::Arith::Mod,
    }
}
