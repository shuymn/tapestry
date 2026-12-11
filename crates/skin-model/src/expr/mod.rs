#![deny(clippy::float_arithmetic, clippy::float_cmp)]

mod arith;
mod check;
mod emit;
mod error;
mod fold;
mod interval;
mod lex;
mod parse;
mod program;

pub use error::{CompileError, ErrorKind, Span};
pub(crate) use lex::is_tail;
#[cfg(feature = "dev-tools")]
pub use program::evaluations;
pub use program::{Program, State};

use crate::output::OutTy;
use crate::schema::{Schema, Ty};

pub const MAX_SOURCE_BYTES: usize = 1024;
pub const MAX_NAME_BYTES: usize = 64;
pub const MAX_NESTING: usize = 64;
pub const MAX_OPS: usize = 256;
pub const MAX_STACK: usize = 32;
pub const MAX_SKIN_OPS: usize = 1 << 16;
pub const MAX_ELAPSED_MS: i32 = 14_400_000;
pub const TIMER_OFF: i32 = -1;

pub(crate) const RESERVED: &[&str] = &[
    "min", "max", "clamp", "abs", "on", "elapsed", "option", "if", "then", "else", "true", "false",
];

#[derive(Clone, Copy, Debug)]
pub enum OptionDef<'a> {
    Toggle {
        name: &'a str,
        on: bool,
    },
    OneOf {
        name: &'a str,
        choices: &'a [&'a str],
        chosen: usize,
    },
}

#[derive(Clone, Copy, Debug)]
pub struct Scope<'a> {
    schema: &'a Schema,
    options: &'a [OptionDef<'a>],
    outputs: &'a [OutTy],
}

impl<'a> Scope<'a> {
    #[must_use]
    pub fn new(schema: &'a Schema) -> Self {
        Self {
            schema,
            options: &[],
            outputs: &[],
        }
    }

    #[must_use]
    pub fn options(self, options: &'a [OptionDef<'a>]) -> Self {
        Self { options, ..self }
    }

    #[must_use]
    pub fn outputs(self, outputs: &'a [OutTy]) -> Self {
        Self { outputs, ..self }
    }

    pub(crate) fn output(&self, name: &str) -> Option<(u16, OutTy, bool)> {
        crate::output::output(self.schema.fields.len(), self.outputs, name)
    }
}

pub fn compile(src: &str, scope: &Scope<'_>, want: Ty) -> Result<Program, CompileError> {
    if src.len() > MAX_SOURCE_BYTES {
        return Err(CompileError::new(
            Span::new(0, src.len()),
            ErrorKind::TooLong { len: src.len() },
        ));
    }
    let tokens = lex::lex(src)?;
    let ast = parse::parse(src, &tokens)?;
    let root = ast.span(ast.root());
    let typed = check::check(&ast, scope, want)?;
    emit::emit(&fold::fold(typed), want, root)
}

#[derive(Clone, Copy, Debug, Default)]
pub struct SkinOps(usize);

impl SkinOps {
    pub fn charge(&mut self, program: &Program) -> Result<(), CompileError> {
        self.charge_ops(program.op_count())
    }

    pub fn charge_ops(&mut self, n: usize) -> Result<(), CompileError> {
        let total = self.0.saturating_add(n);
        if total > MAX_SKIN_OPS {
            return Err(CompileError::new(
                Span::default(),
                ErrorKind::TooManySkinOps,
            ));
        }
        self.0 = total;
        Ok(())
    }

    #[must_use]
    pub fn total(self) -> usize {
        self.0
    }
}
