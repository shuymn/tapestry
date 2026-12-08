#![forbid(unsafe_code)]
#![deny(clippy::float_arithmetic, clippy::float_cmp)]
#![deny(
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss
)]
#![deny(
    clippy::disallowed_macros,
    clippy::disallowed_methods,
    clippy::disallowed_types
)]

mod batch;
mod convert;
mod error;
mod evaluator;
mod gauge;
mod input;
mod merge;
mod notes;

#[cfg(tapestry_lint_fixtures)]
#[path = "../lint-fixtures/crate/mod.rs"]
mod lint_fixtures;

pub use batch::{
    ComboLamp, EvalInput, Evaluation, GaugePoint, GaugeResult, evaluate, evaluate_with,
};
pub use convert::{
    AxisDirection, AxisTurn, ConversionState, Edges, LaneEdge, PressInput, TurnStep,
};
pub use error::EvalError;
pub use evaluator::{
    AdvanceError, BATCH_SMALL_BYTES, Conditions, EVENT_BYTES, Evaluator, GAUGE_BYTES, HELD_BYTES,
    INPUT_BYTES, JudgeAssist, JudgeEvent, JudgeEventKind, PushError, RING_SLOT_BYTES,
    TABLE_BYTES_PER_OBJECT, Tally, side_deviation,
};
pub use gauge::{GaugeState, accepts_initial};
pub use input::{
    AXIS_REPORTS_PER_SEC, AxisBinding, AxisMode, BUTTON_EDGES_PER_SEC, Binding, ControlId,
    DeviceProfile, InputKind, InputStart, MAX_AXES, MAX_AXES_PER_SOURCE, MAX_BINDINGS,
    MAX_BINDINGS_PER_SOURCE, PhysicalInputEvent, SOURCE_BUTTON_EDGES_PER_SEC, ScratchSettings,
    Section, SourceId, SourceProfile, evaluation_time, window_inputs,
};
pub use merge::{Published, SourceState, StageError, Staged, merge, watermark};
pub use notes::{HcnBodyState, InputFacts, LaneInput, NoteFacts, NoteHold};
