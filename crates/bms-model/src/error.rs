use std::fmt;

use crate::{Lane, Position, SoundId, TimeUs, TimelineError, TimelineId};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModelError {
    InvalidBpm { at: TimeUs, bpm_micro: i64 },
    InvalidStop { at: TimeUs, len: TimeUs },
    NegativeTime { at: TimeUs },
    ChangeDuringStop { at: TimeUs },
    Overflow,
    PositionOverflow,
    InitialRateNotPositive,
    ScrollNotMonotone { index: usize },
    PositionsUnsorted { lane: Lane, index: usize },
    Unsorted { lane: Lane, index: usize },
    LongEndBeforeStart { lane: Lane, index: usize },
    Overlap { lane: Lane, index: usize },
    BgmUnsorted { index: usize },
    BarLinesUnsorted { index: usize },
    UnknownSound { sound: SoundId },
    Timeline(TimelineError),
}

impl fmt::Display for ModelError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Self::InvalidBpm { at, bpm_micro } => {
                write!(f, "BPM {bpm_micro}/1000000 at {} µs is not positive", at.0)
            }
            Self::InvalidStop { at, len } => {
                write!(f, "STOP at {} µs has non-positive length {}", at.0, len.0)
            }
            Self::NegativeTime { at } => write!(f, "scroll change at negative time {} µs", at.0),
            Self::ChangeDuringStop { at } => {
                write!(f, "scroll change at {} µs falls inside a STOP", at.0)
            }
            Self::Overflow => f.write_str("time overflowed i64"),
            Self::PositionOverflow => f.write_str("display position is out of range"),
            Self::InitialRateNotPositive => f.write_str("initial scroll rate is not positive"),
            Self::ScrollNotMonotone { index } => {
                write!(f, "scroll segment {index} breaks the map's order")
            }
            Self::PositionsUnsorted { lane, index } => {
                write!(
                    f,
                    "lane {} note {index} is displayed before the note before it ends",
                    lane.index()
                )
            }
            Self::Unsorted { lane, index } => {
                write!(
                    f,
                    "lane {} note {index} is earlier than the note before it",
                    lane.index()
                )
            }
            Self::LongEndBeforeStart { lane, index } => {
                write!(
                    f,
                    "lane {} long note {index} ends before it starts",
                    lane.index()
                )
            }
            Self::Overlap { lane, index } => {
                write!(
                    f,
                    "lane {} note {index} overlaps the note before it",
                    lane.index()
                )
            }
            Self::BgmUnsorted { index } => {
                write!(f, "BGM event {index} is earlier than the event before it")
            }
            Self::BarLinesUnsorted { index } => {
                write!(f, "bar line {index} is before the bar line before it")
            }
            Self::UnknownSound { sound } => {
                write!(f, "sound {} is not in the sound table", sound.0)
            }
            Self::Timeline(e) => write!(f, "the timeline is invalid: {e}"),
        }
    }
}

impl std::error::Error for ModelError {}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum EndpointPart {
    Head,
    End,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct EndpointLocation {
    pub lane: Lane,
    pub index: usize,
    pub part: EndpointPart,
    pub timeline_id: TimelineId,
}

impl fmt::Display for EndpointLocation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let part = match self.part {
            EndpointPart::Head => "head",
            EndpointPart::End => "end",
        };
        write!(
            f,
            "lane {} note {} {part} (timeline row {})",
            self.lane.index(),
            self.index,
            self.timeline_id.0
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PresentationError {
    Link {
        endpoint: EndpointLocation,
    },
    SplitAnchors {
        lane: Lane,
        index: usize,
    },
    ReversedAnchors {
        lane: Lane,
        index: usize,
    },
    LaneOrder {
        lane: Lane,
        index: usize,
    },
    BarCount {
        bars: usize,
        rows: usize,
    },
    BarLink {
        index: usize,
    },
    EndpointConflict {
        at: TimeUs,
        first: EndpointLocation,
        second: EndpointLocation,
        first_pos: Position,
        second_pos: Position,
    },
}

impl fmt::Display for PresentationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Self::Link { endpoint } => write!(f, "{endpoint} is not at its timeline row"),
            Self::SplitAnchors { lane, index } => write!(
                f,
                "lane {} note {index} names two timeline rows",
                lane.index()
            ),
            Self::ReversedAnchors { lane, index } => write!(
                f,
                "lane {} long note {index} ends on a timeline row before its head's",
                lane.index()
            ),
            Self::LaneOrder { lane, index } => write!(
                f,
                "lane {} note {index} starts on a timeline row before the previous note ends",
                lane.index()
            ),
            Self::BarCount { bars, rows } => {
                write!(f, "{bars} bar lines but {rows} bar rows in the timeline")
            }
            Self::BarLink { index } => write!(f, "bar line {index} is not at its timeline row"),
            Self::EndpointConflict {
                at,
                first,
                second,
                first_pos,
                second_pos,
            } => write!(
                f,
                "{first} and {second} both sound at {} µs but sit at different positions \
                 ({} and {} in 2^-80 beat)",
                at.0, first_pos.0, second_pos.0
            ),
        }
    }
}

impl std::error::Error for PresentationError {}
