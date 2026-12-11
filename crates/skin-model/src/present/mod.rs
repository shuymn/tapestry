mod exec;
pub mod num;
#[cfg(feature = "dev-tools")]
pub mod trace;
mod verify;

use crate::expr::Program;

pub use crate::output::OutTy;
pub use exec::Io;
#[cfg(feature = "dev-tools")]
pub use exec::invocations;
pub use verify::{PresentError, callback_cost};

pub const MAX_CALLBACK_OPS: usize = crate::expr::MAX_OPS;
pub const MAX_REGISTERS: usize = crate::expr::MAX_STACK;
pub const MAX_CALLBACKS: usize = crate::MAX_ELEMENTS;
pub const MAX_SLOTS: usize = 256;
pub const OFF: Val = Val::Float(-9_223_372_036_854_775_808.0);

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Val {
    Nil,
    Bool(bool),
    Int(i64),
    Float(f64),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fail {
    Error,
    Unavailable,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Arith {
    Add,
    Sub,
    Mul,
    Div,
    IDiv,
    Mod,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cmp {
    Eq,
    Ne,
    Lt,
    Le,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MathFn {
    Floor,
    Ceil,
    Abs,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Insn {
    Const { dst: u8, k: u16 },
    Read { dst: u8, read: u16 },
    Move { dst: u8, src: u8 },
    Arith { op: Arith, dst: u8, a: u8, b: u8 },
    Neg { dst: u8, a: u8 },
    Cmp { op: Cmp, dst: u8, a: u8, b: u8 },
    Not { dst: u8, a: u8 },
    Math { f: MathFn, dst: u8, a: u8 },
    Extreme { max: bool, dst: u8, a: u8, b: u8 },
    Jump { to: u16 },
    Test { cond: u8, when: bool, to: u16 },
    Ret { src: u8 },
    StateUs { dst: u8 },
    LoadSlot { dst: u8, slot: u16 },
    StoreSlot { slot: u16, src: u8, domain: u16 },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Domain {
    pub off: bool,
    pub ints: Option<(i64, i64)>,
}

impl Domain {
    #[must_use]
    pub fn holds(self, v: Val) -> bool {
        match v {
            Val::Int(n) => self.ints.is_some_and(|(lo, hi)| lo <= n && n <= hi),
            Val::Float(f) => self.off && f.to_bits() == off_bits(),
            Val::Nil | Val::Bool(_) => false,
        }
    }

    #[must_use]
    pub fn contains(self, other: Self) -> bool {
        (!other.off || self.off)
            && other
                .ints
                .is_none_or(|(lo, hi)| self.ints.is_some_and(|(a, b)| a <= lo && hi <= b))
    }
}

fn off_bits() -> u64 {
    (-9_223_372_036_854_775_808.0_f64).to_bits()
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SlotDef {
    pub init: Val,
    pub domain: Domain,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Bank {
    vals: Box<[Val]>,
}

impl Bank {
    #[must_use]
    pub fn values(&self) -> &[Val] {
        &self.vals
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Clock {
    pub state_us: i64,
    pub now: bms_model::TimeUs,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReadDef {
    pub value: Program,
    pub guard: Option<Program>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Conv {
    Truthy,
    Int,
    Timer,
    Float,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CallbackDef {
    pub start: u32,
    pub len: u16,
    pub regs: u8,
    pub conv: Conv,
    pub gate: Option<u16>,
    pub after: Option<u16>,
}

impl OutTy {
    #[must_use]
    pub const fn of(conv: Conv) -> Self {
        match conv {
            Conv::Truthy => Self::Bool,
            Conv::Int => Self::Int,
            Conv::Timer => Self::Timer,
            Conv::Float => Self::Float,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct PresentDef {
    pub code: Vec<Insn>,
    pub consts: Vec<Val>,
    pub reads: Vec<ReadDef>,
    pub callbacks: Vec<CallbackDef>,
    pub signature: Vec<OutTy>,
    pub slots: Vec<SlotDef>,
    pub domains: Vec<Domain>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Present {
    def: PresentDef,
    #[cfg(feature = "dev-tools")]
    slotted: Box<[bool]>,
}

impl Present {
    #[must_use]
    pub fn len(&self) -> usize {
        self.def.callbacks.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.def.callbacks.is_empty()
    }

    #[must_use]
    pub fn signature(&self) -> &[OutTy] {
        &self.def.signature
    }

    #[cfg(feature = "dev-tools")]
    #[must_use]
    pub fn slotted(&self) -> &[bool] {
        &self.slotted
    }

    #[must_use]
    pub fn bank(&self) -> Bank {
        Bank {
            vals: self.def.slots.iter().map(|s| s.init).collect(),
        }
    }
}
