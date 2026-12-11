#![allow(dead_code)]

use skin_model::present::{CallbackDef, Conv, Insn, OutTy, PresentDef, ReadDef, Val};
use skin_model::{
    ElementDef, LoadError, PLAY, Program, Scope, Skin, SkinDef, Ty, WidgetDefs, compile, field,
};

pub fn expr(src: &str, sig: &[OutTy], ty: Ty) -> Program {
    compile(src, &Scope::new(&PLAY).outputs(sig), ty).unwrap()
}

pub fn read(src: &str, ty: Ty, guard: Option<&str>) -> ReadDef {
    ReadDef {
        value: expr(src, &[], ty),
        guard: guard.map(|g| expr(g, &[], Ty::Bool)),
    }
}

pub fn slot(k: usize) -> usize {
    field::COUNT + 2 * k
}

pub struct Cb {
    pub code: Vec<Insn>,
    pub consts: Vec<Val>,
    pub reads: Vec<ReadDef>,
    pub conv: Conv,
    pub gate: Option<ReadDef>,
    pub after: Option<u16>,
}

impl Cb {
    pub fn ret(v: Val, conv: Conv) -> Self {
        Self {
            code: vec![Insn::Const { dst: 0, k: 0 }, Insn::Ret { src: 0 }],
            consts: vec![v],
            reads: Vec::new(),
            conv,
            gate: None,
            after: None,
        }
    }

    pub fn code(code: Vec<Insn>, consts: Vec<Val>, reads: Vec<ReadDef>, conv: Conv) -> Self {
        Self {
            code,
            consts,
            reads,
            conv,
            gate: None,
            after: None,
        }
    }

    pub fn gate(self, gate: ReadDef) -> Self {
        Self {
            gate: Some(gate),
            ..self
        }
    }

    pub fn after(self, k: u16) -> Self {
        Self {
            after: Some(k),
            ..self
        }
    }
}

#[derive(Default)]
pub struct Builder(pub PresentDef);

impl Builder {
    pub fn push(&mut self, cb: Cb) -> u16 {
        let d = &mut self.0;
        let (k_off, r_off) = (d.consts.len() as u16, d.reads.len() as u16);
        let start = d.code.len() as u32;
        let len = cb.code.len() as u16;
        d.code.extend(cb.code.into_iter().map(|i| match i {
            Insn::Const { dst, k } => Insn::Const { dst, k: k + k_off },
            Insn::Read { dst, read } => Insn::Read {
                dst,
                read: read + r_off,
            },
            other => other,
        }));
        d.consts.extend(cb.consts);
        d.reads.extend(cb.reads);
        let gate = cb.gate.map(|g| {
            d.reads.push(g);
            (d.reads.len() - 1) as u16
        });
        d.callbacks.push(CallbackDef {
            start,
            len,
            regs: 8,
            conv: cb.conv,
            gate,
            after: cb.after,
        });
        d.signature.push(OutTy::of(cb.conv));
        (d.callbacks.len() - 1) as u16
    }

    pub fn share(&mut self, of: u16) -> u16 {
        let d = &mut self.0;
        let c = d.callbacks[usize::from(of)];
        d.callbacks.push(c);
        d.signature.push(OutTy::of(c.conv));
        (d.callbacks.len() - 1) as u16
    }

    pub fn signature(&self) -> Vec<OutTy> {
        self.0.signature.clone()
    }
}

pub fn load(
    present: Option<PresentDef>,
    whens: Vec<Program>,
    elements: Vec<ElementDef>,
    widgets: WidgetDefs,
) -> Result<Skin, LoadError> {
    Skin::new(SkinDef {
        widgets,
        present,
        ..crate::play_support::def(whens, crate::widget_support::sheet(), elements)
    })
}
