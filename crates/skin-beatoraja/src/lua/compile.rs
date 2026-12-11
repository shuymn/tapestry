use skin_model::Ty;
use skin_model::present::{self, Cmp, Domain, Insn, MAX_CALLBACK_OPS, MAX_REGISTERS, MathFn};

use super::Unsupported;
use super::callback::Analysis;
use super::residual::{self, Conv, FLT, INT, LIMITS, MathOp, Node, R, Residual, Stop, Val, charge};
use super::syntax::{Bin, EXACT};

#[derive(Debug)]
pub(crate) struct Leaf {
    pub(crate) src: String,
    pub(crate) ty: Ty,
    pub(crate) guards: Vec<&'static str>,
}

pub(crate) trait Leaves {
    fn leaf(&mut self, res: &Residual, r: u32) -> R<Option<Leaf>>;
    fn range(&self, r: u32) -> Option<(i64, i64)>;
    fn guards(&self, res: &Residual) -> Vec<Vec<&'static str>>;
}

#[derive(Debug)]
pub(crate) struct Compiled {
    pub(crate) code: Vec<Insn>,
    pub(crate) consts: Vec<present::Val>,
    pub(crate) reads: Vec<Leaf>,
    pub(crate) regs: u8,
    pub(crate) conv: present::Conv,
    pub(crate) domains: Vec<Domain>,
    pub(crate) slots: Vec<Slot>,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Slot {
    pub(crate) slot: u16,
    pub(crate) init: present::Val,
    pub(crate) domain: Domain,
}

/// The fields a slot write's guard may read, each with the value the source
/// reads before the first play frame, established by running the source's read
/// at `0.8.9`:
///
/// - `point`, `main_state.number(100)` (`IntegerPropertyFactory.java:174`:
///   `ScoreDataProperty.getNowScore()`): 0 before the first judgment, the
///   play state not yet having called `ScoreDataProperty.update`
///   (`BMSPlayer.java:1038`), so the field's default
///   (`ScoreDataProperty.java:13`); always available; the tally's alone, so
///   unchanged outside play frames.
///
/// Left out: the EX score (`number(71)`), `Integer.MIN_VALUE` before the
/// first judgment (`IntegerPropertyFactory.java:607-615`: no score data
/// yet), where tapestry's field reads 0; every other field, unverified.
const GUARD_FIELDS: [(&str, i64); 1] = [("point", 0)];

fn guard_field(src: &str) -> Option<i64> {
    let name = src
        .strip_prefix('(')
        .and_then(|s| s.strip_suffix(')'))
        .unwrap_or(src);
    GUARD_FIELDS
        .iter()
        .find(|&&(f, _)| f == name)
        .map(|&(_, v)| v)
}

const CLOCK: i64 = 1 << 53;

fn refusal<T>(what: &'static str) -> R<T> {
    Err(Stop::Unsupported(super::Unsupported::Construct(what)))
}

fn value_domain<L: Leaves>(
    an: &Analysis,
    leaves: &L,
    res: &Residual,
    v: u32,
    k: u16,
    own: Domain,
) -> R<Domain> {
    charge(an, "compile:slot", 1)?.start();
    let join = |a: Domain, b: Domain| Domain {
        off: a.off || b.off,
        ints: match (a.ints, b.ints) {
            (Some((p, q)), Some((r, s))) => Some((p.min(r), q.max(s))),
            (x, None) | (None, x) => x,
        },
    };
    let ints = |lo: i64, hi: i64| Domain {
        off: false,
        ints: Some((lo, hi)),
    };
    Ok(match res.node(v) {
        Node::Slot(j) if j == k => own,
        Node::Known(Val::Int(n)) => ints(n, n),
        Node::Known(Val::OffValue) => Domain {
            off: true,
            ints: None,
        },
        Node::StateUs => ints(-CLOCK, CLOCK),
        Node::Read { .. } => match leaves.range(v) {
            Some((lo, hi)) if res.kind(v) == INT => ints(lo, hi),
            _ => return refusal("a slot written a read it cannot bound"),
        },
        Node::Unreachable => Domain {
            off: false,
            ints: None,
        },
        Node::Select { then, other, .. } => join(
            value_domain(an, leaves, res, then, k, own)?,
            value_domain(an, leaves, res, other, k, own)?,
        ),
        _ => return refusal("a slot written a value computed from state"),
    })
}

#[derive(Clone, Copy, PartialEq)]
enum At0 {
    Off,
    Int(i64),
    Bool(bool),
}

fn at_start<L: Leaves>(
    an: &Analysis,
    leaves: &mut L,
    res: &Residual,
    v: u32,
    (k, init): (u16, present::Val),
) -> R<Option<At0>> {
    charge(an, "compile:slot", 1)?.start();
    Ok(match res.node(v) {
        Node::Slot(j) if j == k => match init {
            present::Val::Int(n) => Some(At0::Int(n)),
            v if v == present::OFF => Some(At0::Off),
            _ => None,
        },
        Node::Known(Val::OffValue) => Some(At0::Off),
        Node::Known(Val::Int(n)) => Some(At0::Int(n)),
        Node::Known(Val::Bool(b)) => Some(At0::Bool(b)),
        Node::Read { .. } => match leaves.leaf(res, v)? {
            Some(l) if l.ty == Ty::Int => guard_field(&l.src).map(At0::Int),
            _ => None,
        },
        Node::Not(x) => match at_start(an, leaves, res, x, (k, init))? {
            Some(At0::Bool(b)) => Some(At0::Bool(!b)),
            _ => None,
        },
        Node::Cmp(op, a, b) => {
            let (x, y) = (
                at_start(an, leaves, res, a, (k, init))?,
                at_start(an, leaves, res, b, (k, init))?,
            );
            match (op, x, y) {
                (Bin::Eq | Bin::Ne, Some(x), Some(y)) => {
                    Some(At0::Bool((x == y) == (op == Bin::Eq)))
                }
                (_, Some(At0::Int(p)), Some(At0::Int(q))) => Some(At0::Bool(match op {
                    Bin::Lt => p < q,
                    Bin::Le => p <= q,
                    Bin::Gt => p > q,
                    _ => p >= q,
                })),
                _ => None,
            }
        }
        Node::Select { cond, then, other } => match at_start(an, leaves, res, cond, (k, init))? {
            Some(At0::Bool(true)) => at_start(an, leaves, res, then, (k, init))?,
            Some(At0::Bool(false)) => at_start(an, leaves, res, other, (k, init))?,
            _ => None,
        },
        _ => None,
    })
}

fn frozen<L: Leaves>(an: &Analysis, leaves: &mut L, res: &Residual, c: u32, k: u16) -> R<()> {
    charge(an, "compile:slot", 1)?.start();
    match res.node(c) {
        Node::Known(_) | Node::Unreachable => Ok(()),
        Node::Slot(j) if j == k => Ok(()),
        Node::Slot(_) => refusal("a slot write guarded by another slot"),
        Node::Read { .. } => match leaves.leaf(res, c)? {
            Some(l) if l.ty == Ty::Int && guard_field(&l.src).is_some() => Ok(()),
            _ => refusal("a slot write guarded by a read off its allowlist"),
        },
        Node::StateUs => refusal("a slot write guarded by state that changes outside play"),
        Node::Not(x) | Node::Neg(x) => frozen(an, leaves, res, x, k),
        Node::Arith(_, a, b) | Node::Math(_, a, b) | Node::Cmp(_, a, b) => {
            frozen(an, leaves, res, a, k)?;
            frozen(an, leaves, res, b, k)
        }
        Node::Select { cond, then, other } => {
            frozen(an, leaves, res, cond, k)?;
            frozen(an, leaves, res, then, k)?;
            frozen(an, leaves, res, other, k)
        }
    }
}

fn implies_off(an: &Analysis, res: &Residual, c: u32, pol: bool, k: u16) -> R<bool> {
    charge(an, "compile:slot", 1)?.start();
    let off_test = |x: u32, y: u32| {
        matches!(res.node(x), Node::Slot(j) if j == k) && res.val(y) == Some(Val::OffValue)
    };
    Ok(match res.node(c) {
        Node::Known(Val::Bool(b)) => b != pol,
        Node::Cmp(op @ (Bin::Eq | Bin::Ne), a, b) if off_test(a, b) || off_test(b, a) => {
            (op == Bin::Eq) == pol
        }
        Node::Not(x) => implies_off(an, res, x, !pol, k)?,
        Node::Select { cond, then, other } => {
            let when = implies_off(an, res, cond, true, k)? || implies_off(an, res, then, pol, k)?;
            let unless = implies_off(an, res, cond, false, k)?
                || if other == cond {
                    pol
                } else {
                    implies_off(an, res, other, pol, k)?
                };
            when && unless
        }
        _ => false,
    })
}

fn check_writes<L: Leaves>(
    an: &Analysis,
    leaves: &mut L,
    res: &Residual,
    v: u32,
    (k, init): (u16, present::Val),
    path: &mut Vec<(u32, bool)>,
) -> R<()> {
    charge(an, "compile:slot", 1)?.start();
    match res.node(v) {
        Node::Slot(j) if j == k => Ok(()),
        Node::Unreachable => Ok(()),
        Node::Select { cond, then, other } => {
            path.push((cond, true));
            let r = check_writes(an, leaves, res, then, (k, init), path);
            path.pop();
            r?;
            path.push((cond, false));
            let r = check_writes(an, leaves, res, other, (k, init), path);
            path.pop();
            r
        }
        _ => {
            if res.val(v) == Some(Val::OffValue) {
                return refusal("a slot written the off value");
            }
            let mut guarded = false;
            let mut before = false;
            for &(c, pol) in path.iter() {
                frozen(an, leaves, res, c, k)?;
                guarded = guarded || implies_off(an, res, c, pol, k)?;
                before = before
                    || match at_start(an, leaves, res, c, (k, init))? {
                        Some(At0::Bool(b)) => b != pol,
                        _ => false,
                    };
            }
            if !guarded {
                return refusal("a slot written again once set");
            }
            if !before {
                return refusal("a slot write that can happen outside play frames");
            }
            Ok(())
        }
    }
}

pub(crate) fn slots<L: Leaves>(
    an: &Analysis,
    leaves: &mut L,
    res: &Residual,
    slots: &mut [Slot],
) -> R<()> {
    for &(k, v) in &res.stores {
        let Some(s) = slots.iter_mut().find(|s| s.slot == k) else {
            return refusal("a slot it does not own");
        };
        s.domain = value_domain(an, leaves, res, v, k, s.domain)?;
        let init = s.init;
        check_writes(an, leaves, res, v, (k, init), &mut Vec::new())?;
    }
    Ok(())
}

pub(crate) type Iv = Option<(i128, i128)>;

fn full() -> Iv {
    let e = i128::from(EXACT);
    Some((-e, e))
}

fn clamp(iv: Iv) -> (Iv, bool) {
    let e = i128::from(EXACT);
    match iv {
        Some((lo, hi)) => (Some((lo.clamp(-e, e), hi.clamp(-e, e))), lo < -e || hi > e),
        None => (None, false),
    }
}

fn hull(a: Iv, b: Iv) -> Iv {
    match (a, b) {
        (Some((p, q)), Some((r, s))) => Some((p.min(r), q.max(s))),
        (x, None) | (None, x) => x,
    }
}

fn floor_div(a: i128, b: i128) -> i128 {
    let q = a / b;
    if a % b != 0 && ((a < 0) != (b < 0)) {
        q - 1
    } else {
        q
    }
}

pub(crate) fn intervals<L: Leaves>(an: &Analysis, leaves: &L, res: &Residual) -> R<Vec<Iv>> {
    let n = res.len();
    let mut ivs: Vec<Iv> = Vec::with_capacity(n as usize);
    let mut marks: Vec<bool> = Vec::with_capacity(n as usize);
    for r in 0..n {
        charge(an, "compile:interval", 1)?.start();
        let get = |x: u32| ivs.get(x as usize).copied().flatten();
        let marked = |x: u32| marks.get(x as usize).copied().unwrap_or(false);
        let ints = |x: u32| res.kind(x) & INT != 0;
        let iv = match res.node(r) {
            Node::Known(Val::Int(k)) => Some((i128::from(k), i128::from(k))),
            Node::Read { .. } => leaves
                .range(r)
                .map(|(lo, hi)| (i128::from(lo), i128::from(hi))),
            Node::StateUs => Some((-i128::from(CLOCK), i128::from(CLOCK))),
            Node::Neg(x) => get(x).map(|(lo, hi)| (-hi, -lo)),
            Node::Arith(op, a, b) => match (get(a), get(b)) {
                (Some((al, ah)), Some((bl, bh))) => {
                    let corners = |f: &dyn Fn(i128, i128) -> i128| {
                        let c = [f(al, bl), f(al, bh), f(ah, bl), f(ah, bh)];
                        let lo = c.iter().copied().min().unwrap_or(0);
                        let hi = c.iter().copied().max().unwrap_or(0);
                        Some((lo, hi))
                    };
                    // Every bound is within ±2^53, so no corner passes
                    // 2^106.
                    match op {
                        Bin::Add => corners(&|p, q| p + q),
                        Bin::Sub => corners(&|p, q| p - q),
                        Bin::Mul => corners(&|p, q| p * q),
                        Bin::Div => None,
                        Bin::IDiv if bl <= 0 && bh >= 0 => {
                            return Err(Stop::Unsupported(Unsupported::Construct(
                                "an integer // whose divisor can be 0",
                            )));
                        }
                        Bin::IDiv => corners(&floor_div),
                        // `%`, the source's `a - b * floor(a / b)` in
                        // doubles: exact, so smaller than the divisor in
                        // magnitude (NaN, a float, for a zero divisor),
                        // while |a| + |b| < 2^53: `a / b` then rounds to no
                        // integer it is not, and `b * floor(a / b)` and the
                        // difference are exact. Past that it rounds, and
                        // its integer is of no known bound.
                        _ => {
                            let a_max = al.abs().max(ah.abs());
                            let m = bl.abs().max(bh.abs());
                            if a_max + m < i128::from(EXACT) {
                                (m > 0).then_some((1 - m, m - 1))
                            } else {
                                full()
                            }
                        }
                    }
                }
                _ => None,
            },
            Node::Math(f, a, b) => match f {
                MathOp::Floor | MathOp::Ceil if res.kind(a) & FLT != 0 || marked(a) => full(),
                MathOp::Floor | MathOp::Ceil => get(a),
                MathOp::Abs => get(a).map(|(lo, hi)| {
                    let low = if lo <= 0 && hi >= 0 {
                        0
                    } else {
                        lo.abs().min(hi.abs())
                    };
                    (low, lo.abs().max(hi.abs()))
                }),
                MathOp::Max | MathOp::Min => hull(get(a), get(b)),
            },
            Node::Select { then, other, .. } => hull(get(then), get(other)),
            _ => None,
        };
        let uses = match res.node(r) {
            Node::Neg(x) => marked(x),
            Node::Arith(_, a, b) | Node::Math(_, a, b) => marked(a) || marked(b),
            Node::Select { then, other, .. } => marked(then) || marked(other),
            _ => false,
        };
        let (iv, left) = clamp(iv);
        let iv = if ints(r) { iv.or_else(full) } else { None };
        ivs.push(iv);
        marks.push(left || uses);
    }
    Ok(ivs)
}

struct C<'a, L> {
    an: &'a Analysis,
    leaves: &'a mut L,
    out: Compiled,
    top: u8,
}

pub(crate) fn compile<L: Leaves>(
    an: &Analysis,
    leaves: &mut L,
    res: &Residual,
    conv: Conv,
    slots: &[Slot],
) -> R<Compiled> {
    let conv = match conv {
        Conv::Truthy => present::Conv::Truthy,
        Conv::Int => present::Conv::Int,
        Conv::Timer => present::Conv::Timer,
        Conv::Float => present::Conv::Float,
        Conv::Text | Conv::Index => return Err(Stop::Unsupported(Unsupported::Type)),
    };
    for _ in 0..res.len() {
        charge(an, "compile:interval", 1)?.start();
    }
    let guards = leaves.guards(res);
    let mut c = C {
        an,
        leaves,
        out: Compiled {
            code: Vec::new(),
            consts: Vec::new(),
            reads: Vec::new(),
            regs: 1,
            conv,
            domains: Vec::new(),
            slots: slots.to_vec(),
        },
        top: 0,
    };
    for guards in guards {
        c.read(
            Leaf {
                src: "true".to_owned(),
                ty: Ty::Bool,
                guards,
            },
            0,
        )?;
    }
    // Every store's value into its own register, then the result, then
    // the stores: a parallel assignment, after which nothing can fail.
    let n = u8::try_from(res.stores.len()).map_err(|_| Stop::Unsupported(LIMITS))?;
    for (i, &(_, v)) in (0_u8..).zip(&res.stores) {
        c.emit(res, v, i)?;
    }
    c.emit(res, res.root, n)?;
    for (i, &(k, v)) in (0_u8..).zip(&res.stores) {
        let own = slots
            .iter()
            .find(|s| s.slot == k)
            .map(|s| s.domain)
            .ok_or(Stop::Unsupported(LIMITS))?;
        let d = value_domain(an, &*c.leaves, res, v, k, own)?;
        let domain = u16::try_from(c.out.domains.len()).map_err(|_| Stop::Unsupported(LIMITS))?;
        c.out.domains.push(d);
        c.push(Insn::StoreSlot {
            slot: k,
            src: i,
            domain,
        })?;
    }
    c.push(Insn::Ret { src: n })?;
    c.out.regs = c.top.saturating_add(1);
    Ok(c.out)
}

impl<L: Leaves> C<'_, L> {
    fn push(&mut self, insn: Insn) -> R<usize> {
        if self.out.code.len() >= MAX_CALLBACK_OPS {
            return Err(Stop::Unsupported(LIMITS));
        }
        self.out.code.push(insn);
        Ok(self.out.code.len() - 1)
    }

    fn here(&self) -> R<u16> {
        u16::try_from(self.out.code.len()).map_err(|_| Stop::Unsupported(LIMITS))
    }

    fn patch(&mut self, at: usize, to: u16) {
        if let Some(Insn::Jump { to: t } | Insn::Test { to: t, .. }) = self.out.code.get_mut(at) {
            *t = to;
        }
    }

    fn reg(&mut self, r: u8) -> R<u8> {
        if usize::from(r) >= MAX_REGISTERS {
            return Err(Stop::Unsupported(LIMITS));
        }
        self.top = self.top.max(r);
        Ok(r)
    }

    fn constant(&mut self, v: present::Val) -> R<u16> {
        let same = |a: &present::Val| match (*a, v) {
            (present::Val::Float(x), present::Val::Float(y)) => x.to_bits() == y.to_bits(),
            (a, b) => a == b,
        };
        if let Some(k) = self.out.consts.iter().position(same) {
            return u16::try_from(k).map_err(|_| Stop::Unsupported(LIMITS));
        }
        let k = u16::try_from(self.out.consts.len()).map_err(|_| Stop::Unsupported(LIMITS))?;
        self.out.consts.push(v);
        Ok(k)
    }

    fn read(&mut self, leaf: Leaf, dst: u8) -> R<()> {
        let dst = self.reg(dst)?;
        let read = u16::try_from(self.out.reads.len()).map_err(|_| Stop::Unsupported(LIMITS))?;
        self.out.reads.push(leaf);
        self.push(Insn::Read { dst, read })?;
        Ok(())
    }

    fn emit(&mut self, res: &Residual, r: u32, dst: u8) -> R<()> {
        charge(self.an, "compile:node", 1)?.start();
        let dst = self.reg(dst)?;
        let up = dst.saturating_add(1);
        if let Some(leaf) = self.leaves.leaf(res, r)? {
            return self.read(leaf, dst);
        }
        let ty = || Err(Stop::Unsupported(Unsupported::Type));
        match res.node(r) {
            Node::Known(Val::OffValue) if self.out.conv == present::Conv::Timer => {
                let k = self.constant(present::OFF)?;
                self.push(Insn::Const { dst, k })?;
            }
            Node::Known(v) => {
                let pv = residual::num_val(v).ok_or(Stop::Unsupported(Unsupported::Type))?;
                let k = self.constant(pv)?;
                self.push(Insn::Const { dst, k })?;
            }
            Node::StateUs => {
                self.push(Insn::StateUs { dst })?;
            }
            Node::Slot(slot) => {
                self.push(Insn::LoadSlot { dst, slot })?;
            }
            Node::Unreachable => {
                let k = self.constant(present::Val::Nil)?;
                self.push(Insn::Const { dst, k })?;
            }
            Node::Read { .. } => return ty(),
            Node::Not(x) => {
                self.emit(res, x, dst)?;
                self.push(Insn::Not { dst, a: dst })?;
            }
            Node::Neg(x) => {
                self.emit(res, x, dst)?;
                self.push(Insn::Neg { dst, a: dst })?;
            }
            Node::Arith(op, a, b) => {
                self.emit(res, a, dst)?;
                self.emit(res, b, up)?;
                self.push(Insn::Arith {
                    op: residual::arith(op),
                    dst,
                    a: dst,
                    b: up,
                })?;
            }
            Node::Math(f, a, b) => {
                self.emit(res, a, dst)?;
                let one = match f {
                    MathOp::Floor => Some(MathFn::Floor),
                    MathOp::Ceil => Some(MathFn::Ceil),
                    MathOp::Abs => Some(MathFn::Abs),
                    MathOp::Max | MathOp::Min => None,
                };
                match one {
                    Some(f) => {
                        self.push(Insn::Math { f, dst, a: dst })?;
                    }
                    None => {
                        self.emit(res, b, up)?;
                        self.push(Insn::Extreme {
                            max: f == MathOp::Max,
                            dst,
                            a: dst,
                            b: up,
                        })?;
                    }
                }
            }
            Node::Cmp(op, a, b) => {
                self.emit(res, a, dst)?;
                self.emit(res, b, up)?;
                let (op, a, b) = match op {
                    Bin::Eq => (Cmp::Eq, dst, up),
                    Bin::Ne => (Cmp::Ne, dst, up),
                    Bin::Lt => (Cmp::Lt, dst, up),
                    Bin::Le => (Cmp::Le, dst, up),
                    Bin::Gt => (Cmp::Lt, up, dst),
                    _ => (Cmp::Le, up, dst),
                };
                self.push(Insn::Cmp { op, dst, a, b })?;
            }
            Node::Select { cond, then, other } => {
                self.emit(res, cond, dst)?;
                let test = self.push(Insn::Test {
                    cond: dst,
                    when: false,
                    to: 0,
                })?;
                self.emit(res, then, dst)?;
                let jump = self.push(Insn::Jump { to: 0 })?;
                let at = self.here()?;
                self.patch(test, at);
                self.emit(res, other, dst)?;
                let end = self.here()?;
                self.patch(jump, end);
            }
        }
        Ok(())
    }
}
