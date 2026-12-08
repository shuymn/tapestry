use std::fmt;

use crate::{Judgment, LaneClass};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    Early,
    Late,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RuleError {
    EmptyName {
        field: &'static str,
    },
    WindowsNotAscending {
        class: LaneClass,
        side: Side,
        judgment: Judgment,
    },
    UnsupportedImplementation {
        name: &'static str,
        version: u32,
    },
    LnEndFalling {
        class: LaneClass,
        judgment: Judgment,
    },
    LnEndNarrowerThanNote {
        class: LaneClass,
        judgment: Judgment,
    },
    OutOfRange {
        field: &'static str,
    },
    NoGauges,
    DuplicateGauge {
        id: String,
    },
    DuplicateLamp {
        rank: u16,
        first: String,
        second: String,
    },
    GaugeOutOfBounds {
        id: String,
        field: &'static str,
    },
    CorrectedShare {
        id: String,
    },
}

impl fmt::Display for RuleError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptyName { field } => write!(f, "{field} is empty"),
            Self::WindowsNotAscending {
                class,
                side,
                judgment,
            } => write!(
                f,
                "{}: the {side:?} edge of the {judgment:?} window is negative or not wider than the better judgment's",
                class.name()
            ),
            Self::UnsupportedImplementation { name, version } => write!(
                f,
                "the {name} evaluator version {version} is not supported (this build runs version {})",
                crate::Implementation::STANDARD_VERSION
            ),
            Self::LnEndFalling { class, judgment } => write!(
                f,
                "{}: the {judgment:?} LN-end edge is negative or narrower than the better judgment's",
                class.name()
            ),
            Self::LnEndNarrowerThanNote { class, judgment } => write!(
                f,
                "{}: the {judgment:?} LN-end edge is narrower than the {judgment:?} window's early edge",
                class.name()
            ),
            Self::OutOfRange { field } => write!(f, "{field} is out of range"),
            Self::NoGauges => f.write_str("the preset has no gauge"),
            Self::DuplicateGauge { id } => write!(f, "gauge {id:?} is defined twice"),
            Self::DuplicateLamp {
                rank,
                first,
                second,
            } => write!(f, "gauges {first:?} and {second:?} share lamp rank {rank}"),
            Self::GaugeOutOfBounds { id, field } => {
                write!(f, "gauge {id:?}: {field} is out of bounds")
            }
            Self::CorrectedShare { id } => write!(
                f,
                "gauge {id:?}: a #TOTAL correction applies to fixed changes only"
            ),
        }
    }
}

impl std::error::Error for RuleError {}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CanonicalError {
    UnsupportedVersion(u64),
    Truncated,
    VarintOverflow,
    NonMinimalVarint,
    CountBeyondData { field: &'static str, count: u64 },
    UnknownTag { field: &'static str, tag: u64 },
    UnknownImplementation { name: String },
    ValueTooLarge { field: &'static str },
    InvalidUtf8 { field: &'static str },
    WrongLength { field: &'static str, len: usize },
    TrailingBytes(usize),
    Invalid(RuleError),
}

impl fmt::Display for CanonicalError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnsupportedVersion(v) => {
                write!(f, "the preset encoding version {v} is not supported")
            }
            Self::Truncated => f.write_str("the preset bytes end inside a value"),
            Self::VarintOverflow => f.write_str("a varint does not fit in 64 bits"),
            Self::NonMinimalVarint => f.write_str("a varint is not in its shortest form"),
            Self::CountBeyondData { field, count } => {
                write!(f, "{field}: the count {count} exceeds the bytes left")
            }
            Self::UnknownTag { field, tag } => write!(f, "{field}: unknown tag {tag}"),
            Self::UnknownImplementation { name } => {
                write!(f, "unknown evaluation implementation {name:?}")
            }
            Self::ValueTooLarge { field } => write!(f, "{field} is too large"),
            Self::InvalidUtf8 { field } => write!(f, "{field} is not UTF-8"),
            Self::WrongLength { field, len } => write!(f, "{field} has {len} entries"),
            Self::TrailingBytes(n) => write!(f, "{n} bytes follow the preset"),
            Self::Invalid(e) => write!(f, "the decoded preset is invalid: {e}"),
        }
    }
}

impl std::error::Error for CanonicalError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Invalid(e) => Some(e),
            _ => None,
        }
    }
}
