#![forbid(unsafe_code)]
#![deny(
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss
)]

mod error;
mod header;
mod import;
mod json;
pub mod limits;
pub mod lua;
#[doc(hidden)]
pub mod numeral;
mod resolve;
mod tree;

pub use error::{ImportError, InputLimit, Loc, Syntax};
pub use header::{FileSpec, Header, OffsetSpec, OptionItem, OptionSpec, SIZES, read_header};
pub use import::{
    Bga, BgaExpand, BgaMode, Config, CriticalPart, DeviationId, EssentialPart, FileChoice,
    ImportLimit, Imported, LaneApprox, Note, NoteFallback, NoteKind, NoteLoc, Object, OffsetValue,
    PartWhy, PropertyKind, Report, Rule, ScheduleWhy, Severity, TimerWhy, TrackWhy, Usage, import,
};
pub use lua::facts::{Fact, FactDeps, FactId, FactRead, FactValue, ImportFacts, JudgeClass};
#[cfg(feature = "dev-tools")]
pub use lua::vm_hooks;
pub use lua::{
    Cancel, LuaHeader, LuaImported, LuaLimit, LuaOutcome, LuaPending, LuaUsage, LuaWhy,
    read_lua_header,
};
pub use resolve::{Definition, Resolved, resolve};
pub use tree::CallableKind;
