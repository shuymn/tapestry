use bms_model::TimeUs;
use eval::Tally;
use rules::GaugeValue;

use crate::{GaugeLook, LampKey};

pub const GRAPH_COLUMNS: usize = 288;
pub const DEVIATION_SLOTS: usize = 301;

pub const MAX_TIMELINE_BINS: usize = 512;
pub const TIMELINE_CHANNELS: usize = 9;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResultView {
    pub status: ResultStatus,
    pub chart: ResultChart,
    pub score: ResultScore,
    pub best: BestView,
    pub timing: Option<TimingStats>,
    pub timelines: Option<Timelines>,
    pub gauge: Option<Box<GaugeHistory>>,
    pub deviations: Option<Box<[u32; DEVIATION_SLOTS]>>,
    pub timing_areas: Option<[[i16; 2]; 5]>,
    pub totals: crate::PlayerTotals,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GaugeColumn {
    pub low: GaugeValue,
    pub high: GaugeValue,
    pub last: GaugeValue,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GaugeHistory {
    pub columns: [GaugeColumn; GRAPH_COLUMNS],
    pub max: GaugeValue,
    pub border: GaugeValue,
    pub look: GaugeLook,
    pub reached: u16,
    pub no_input_from: Option<u16>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResultStatus {
    Ready,
    Unavailable(Unavailable),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unavailable {
    NothingRecorded,
    CannotLoad,
    OverBudget,
    Failed,
    CancelledBeforePlayback,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ResultChart {
    pub level: Option<i32>,
    pub total: Option<u32>,
    pub bpm: Option<ResultBpm>,
    pub difficulty: Option<u8>,
    pub length: Option<TimeUs>,
    pub notes: Option<u32>,
    pub judge_class: Option<u8>,
    pub images: ImageFacts,
    pub target: u32,
    pub lane_option: u8,
    pub lane_sources: [u8; 7],
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct ImageFacts {
    pub stage: bool,
    pub back: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ResultBpm {
    pub min_x100: u32,
    pub max_x100: u32,
    pub changes: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ResultScore {
    pub tally: Tally,
    pub gauge_permille: u16,
    pub clear: LampKey,
    pub cleared: bool,
    pub rate: Option<ResultRate>,
    pub next_rank: u32,
    pub duration_us: Option<u32>,
}

impl Default for ResultScore {
    fn default() -> Self {
        Self {
            tally: Tally::default(),
            gauge_permille: 0,
            clear: LampKey::NoPlay,
            cleared: false,
            rate: None,
            next_rank: 0,
            duration_us: None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ResultRate {
    pub rate_bp: u32,
    pub grade: u8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResultNumber {
    Shown(i32),
    Hidden,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BestView {
    Unavailable,
    Known(BestFigures),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BestFigures {
    pub ex: u32,
    pub ex_diff: i32,
    pub bp: ResultNumber,
    pub bp_diff: ResultNumber,
    pub clear: LampKey,
    pub max_combo: ResultNumber,
    pub max_combo_diff: ResultNumber,
    pub ex_updated: bool,
    pub bp_updated: bool,
    pub rate: Option<BestRate>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BestRate {
    pub rate_bp: u32,
    pub grade: u8,
    pub updated: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TimingStats {
    pub samples: u32,
    pub mean_x100: i32,
    pub sd_x100: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Timelines {
    width: TimeUs,
    bins: Box<[[u32; TIMELINE_CHANNELS]]>,
    notes: Box<[u32]>,
    uncovered_from: Option<u16>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum TimelinesError {
    #[error("{n} bins, not 1 to {MAX_TIMELINE_BINS}")]
    Bins { n: usize },
    #[error("the bin width is not positive")]
    Width,
    #[error("the first uncovered bin is past the bins")]
    Uncovered,
    #[error("{notes} note counts for {bins} bins")]
    Notes { notes: usize, bins: usize },
    #[error("bin {bin} counts more judgments than its notes")]
    Overcounted { bin: usize },
}

impl Timelines {
    pub fn new(
        width: TimeUs,
        bins: Vec<[u32; TIMELINE_CHANNELS]>,
        notes: Vec<u32>,
        uncovered_from: Option<u16>,
    ) -> Result<Self, TimelinesError> {
        let n = bins.len();
        if n == 0 || n > MAX_TIMELINE_BINS {
            return Err(TimelinesError::Bins { n });
        }
        if notes.len() != n {
            return Err(TimelinesError::Notes {
                notes: notes.len(),
                bins: n,
            });
        }
        if let Some(bin) = bins
            .iter()
            .zip(&notes)
            .position(|(b, &notes)| b.iter().map(|&c| u64::from(c)).sum::<u64>() > u64::from(notes))
        {
            return Err(TimelinesError::Overcounted { bin });
        }
        if width.0 <= 0 {
            return Err(TimelinesError::Width);
        }
        if uncovered_from.is_some_and(|u| usize::from(u) > n) {
            return Err(TimelinesError::Uncovered);
        }
        Ok(Self {
            width,
            bins: bins.into_boxed_slice(),
            notes: notes.into_boxed_slice(),
            uncovered_from,
        })
    }

    #[must_use]
    pub fn width(&self) -> TimeUs {
        self.width
    }

    #[must_use]
    pub fn bins(&self) -> &[[u32; TIMELINE_CHANNELS]] {
        &self.bins
    }

    #[must_use]
    pub fn notes(&self) -> &[u32] {
        &self.notes
    }

    #[must_use]
    pub fn uncovered_from(&self) -> Option<u16> {
        self.uncovered_from
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ResultLabels {
    pub title: String,
    pub subtitle: String,
    pub artist: String,
    pub subartist: String,
    pub genre: String,
    pub target: String,
}

#[cfg(test)]
mod tests {
    use bms_model::TimeUs;

    use super::{MAX_TIMELINE_BINS, Timelines, TimelinesError};

    #[test]
    fn timelines_hold_at_most_the_cap() {
        let w = TimeUs(1_000_000);
        let at_cap = Timelines::new(
            w,
            vec![[1; 9]; MAX_TIMELINE_BINS],
            vec![9; MAX_TIMELINE_BINS],
            Some(512),
        )
        .unwrap();
        assert_eq!(at_cap.bins().len(), 512);
        assert_eq!(at_cap.notes(), &[9; MAX_TIMELINE_BINS][..]);
        assert_eq!(
            Timelines::new(
                w,
                vec![[0; 9]; MAX_TIMELINE_BINS + 1],
                vec![0; MAX_TIMELINE_BINS + 1],
                None
            ),
            Err(TimelinesError::Bins { n: 513 })
        );
        assert_eq!(
            Timelines::new(w, Vec::new(), Vec::new(), None),
            Err(TimelinesError::Bins { n: 0 })
        );
        for notes in [2, 4] {
            assert_eq!(
                Timelines::new(w, vec![[0; 9]; 3], vec![0; notes], None),
                Err(TimelinesError::Notes { notes, bins: 3 })
            );
        }
        assert!(Timelines::new(w, vec![[1; 9]; 2], vec![9, 10], None).is_ok());
        assert_eq!(
            Timelines::new(w, vec![[0; 9], [1; 9]], vec![0, 8], None),
            Err(TimelinesError::Overcounted { bin: 1 })
        );
        assert_eq!(
            Timelines::new(w, vec![[u32::MAX; 9]], vec![u32::MAX], None),
            Err(TimelinesError::Overcounted { bin: 0 })
        );
        assert_eq!(
            Timelines::new(TimeUs(0), vec![[0; 9]], vec![0], None),
            Err(TimelinesError::Width)
        );
        assert_eq!(
            Timelines::new(w, vec![[0; 9]; 3], vec![0; 3], Some(4)),
            Err(TimelinesError::Uncovered)
        );
    }
}
