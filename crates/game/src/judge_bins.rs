#![deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]

use bms_model::{Chart, ChartProfile, LANE_COUNT, Lane, NO_BIN, NOTE_BINS, RowIdentity, TimeUs};
use eval::{JudgeEvent, JudgeEventKind, side_deviation};
use rules::Judgment;

pub const JUDGE_CHANNELS: usize = 9;

pub const JUDGE_BIN_COPIES: usize = 6;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JudgeBins {
    pub bins: [[u32; JUDGE_CHANNELS]; NOTE_BINS],
    pub revision: u64,
    pub available: bool,
}

impl JudgeBins {
    pub const EMPTY: Self = Self {
        bins: [[0; JUDGE_CHANNELS]; NOTE_BINS],
        revision: 0,
        available: false,
    };

    #[must_use]
    pub fn boxed() -> Box<Self> {
        Box::new(Self::EMPTY)
    }

    pub fn copy_from(&mut self, other: &Self) {
        self.bins = other.bins;
        self.revision = other.revision;
        self.available = other.available;
    }
}

#[must_use]
pub fn channel(judgment: Judgment, deviation: Option<TimeUs>, release: Option<TimeUs>) -> usize {
    let grade = match judgment {
        Judgment::Perfect => return 0,
        Judgment::Great => 0,
        Judgment::Good => 1,
        Judgment::Bad => 2,
        Judgment::Poor => 3,
    };
    if side_deviation(deviation, release).is_some_and(|d| d.0 <= 0) {
        1 + grade
    } else {
        5 + grade
    }
}

#[derive(Debug, Default)]
pub(crate) struct NoteBins {
    starts: [usize; LANE_COUNT],
    bins: Box<[u16]>,
}

impl NoteBins {
    pub(crate) fn of(chart: &Chart, profile: &ChartProfile) -> Option<Self> {
        let rows = profile.row_identity()?;
        if RowIdentity::of(&chart.timeline) != rows {
            return None;
        }
        let row_bins = profile.row_bins();
        let mut starts = [0; LANE_COUNT];
        let mut at = 0_usize;
        for (s, lane) in starts.iter_mut().zip(&chart.lanes) {
            *s = at;
            at = at.saturating_add(lane.len());
        }
        let bins = chart
            .lanes
            .iter()
            .flatten()
            .map(|n| {
                row_bins
                    .get(n.anchors.head.index())
                    .copied()
                    .unwrap_or(NO_BIN)
            })
            .collect();
        Some(Self { starts, bins })
    }

    #[must_use]
    pub(crate) const fn bytes_for(objects: usize) -> usize {
        objects.saturating_mul(size_of::<u16>())
    }

    fn bin(&self, lane: Lane, note: usize) -> Option<usize> {
        let start = *self.starts.get(lane.index())?;
        let b = *self.bins.get(start.checked_add(note)?)?;
        (b != NO_BIN).then_some(usize::from(b))
    }

    pub(crate) fn count(&self, ev: &JudgeEvent, bins: &mut JudgeBins) -> bool {
        let JudgeEventKind::Judged {
            lane,
            note,
            judgment,
            deviation,
            release,
            ..
        } = ev.kind
        else {
            return false;
        };
        let Some(slot) = self
            .bin(lane, note)
            .and_then(|b| bins.bins.get_mut(b))
            .and_then(|b| b.get_mut(channel(judgment, deviation, release)))
        else {
            return false;
        };
        *slot = slot.saturating_add(1);
        true
    }
}
