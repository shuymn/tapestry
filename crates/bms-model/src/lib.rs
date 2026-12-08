#![forbid(unsafe_code)]
#![deny(clippy::float_arithmetic, clippy::float_cmp)]

mod assist;
mod bga;
mod builder;
mod chart;
mod clock;
mod error;
mod info;
mod main_tempo;
mod presentation;
mod profile;
mod scroll;
mod speed;
mod timeline;

pub use assist::{AssistOptions, assist_applied};
pub use bga::{BgaError, BgaEvent, BgaImage, BgaImageId, BgaPart, ChartBga, PoorSequence};
pub use builder::ChartBuilder;
pub use chart::{
    BgmEvent, Chart, ChartIdentity, ChartMeta, ChartSummary, HeaderValue, JudgmentHeader,
    JudgmentHeaderName, LANE_COUNT, Lane, LnMode, Note, NoteKind, SoundId, SoundRef,
};
pub use clock::{Deadline, TimeSource, VirtualClock};
pub use error::{EndpointLocation, EndpointPart, ModelError, PresentationError};
pub use info::{ChartInfo, END_WINDOW_SECONDS};
pub use main_tempo::{MAIN_HISTOGRAM_LIMIT, MainError, main_tempo};
pub use profile::{
    ChartProfile, KEY_LONG_BODY, KEY_LONG_HEAD, KEY_TAP, MINE, NO_BIN, NOTE_BINS, NOTE_CATEGORIES,
    PreviewInputs, PreviewTimeline, RowIdentity, RowSpeed, SCRATCH_LONG_BODY, SCRATCH_LONG_HEAD,
    SCRATCH_TAP, SCROLL_ONE, SpeedRow, SpeedRows,
};
pub use scroll::{BEAT, DOMAIN, FRAC_BITS, Position, ScrollChange, ScrollMap, ScrollSegment};
pub use speed::Speed;
pub use timeline::{
    ChartTimeline, MAX_TIMELINE_POINTS, NoteAnchors, Tempo, TempoEvent, TempoEvents, TempoMeta,
    TimelineError, TimelineId, TimelinePoint,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TimeUs(pub i64);

impl TimeUs {
    #[must_use]
    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    pub const fn checked_add(self, rhs: Self) -> Option<Self> {
        match self.0.checked_add(rhs.0) {
            Some(v) => Some(Self(v)),
            None => None,
        }
    }

    #[must_use]
    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    pub const fn checked_sub(self, rhs: Self) -> Option<Self> {
        match self.0.checked_sub(rhs.0) {
            Some(v) => Some(Self(v)),
            None => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::TimeUs;

    #[test]
    fn checked_arithmetic_reports_overflow() {
        assert_eq!(TimeUs(1).checked_add(TimeUs(2)), Some(TimeUs(3)));
        assert_eq!(TimeUs(1).checked_sub(TimeUs(2)), Some(TimeUs(-1)));
        assert_eq!(TimeUs(i64::MAX).checked_add(TimeUs(1)), None);
        assert_eq!(TimeUs(i64::MIN).checked_sub(TimeUs(1)), None);
    }
}
