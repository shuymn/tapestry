#![forbid(unsafe_code)]
#![deny(clippy::float_arithmetic, clippy::float_cmp)]
#![deny(
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss
)]

mod beatoraja_style;
mod built_in;
mod canonical;
mod error;
mod gauge_rules;
mod headers;
mod lr2_style;
mod preset;
mod tapestry;
mod validate;
mod windows;

pub use beatoraja_style::beatoraja_style;
pub use built_in::{BUILT_IN_PRESETS, built_in};
pub use canonical::CANONICAL_VERSION;
pub use error::{CanonicalError, RuleError, Side};
pub use headers::{HeaderPolicy, JudgeRank, ReadHeaders};
pub use lr2_style::lr2_style;
pub use preset::{
    Assignment, CorrectionFactors, DefaultTotal, Denominator, EmptyPoorRule, Factor, GaugeDelta,
    GaugeKind, GaugeRule, GaugeValue, HcnTicks, Implementation, JudgeWindows, Judgment,
    LateHeadRule, LnEndWindows, LnModeRule, LowDamage, MAX_WINDOW_EDGE, MineRule, MissRule,
    PerJudgment, RankScale, RulePreset, SCALE_FULL_MILLI, SameTimeOrder, ScoreWeights,
    TotalCorrection, TotalMode, Window, scale_edge, scale_edge_by,
};
pub use tapestry::tapestry;
pub use windows::{
    EXPANDED_JUDGE_FACTOR, EmptyPoorRange, LaneClass, LaneTable, PerLaneClass, ScaledRank,
    WindowPolicy,
};
