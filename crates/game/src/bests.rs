use std::sync::Arc;

use bms_model::Chart;
use eval::Tally;
use replay::PlayRecord;
use rules::{Judgment, RulePreset};
use serde::{Deserialize, Serialize};

use crate::result_figures::{Rate, ResultFigures};
use crate::results::ResultSummary;
use crate::save::{RecordRef, SaveError};

#[derive(Clone, Copy, Debug)]
pub struct SavedPlay<'a> {
    pub record: &'a PlayRecord,
    pub saved: Result<&'a RecordRef, &'a SaveError>,
    pub summary: &'a ResultSummary,
    pub chart: &'a Chart,
    pub assisted: bool,
    pub preset: &'a RulePreset,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BestLamp {
    Max,
    Perfect,
    FullCombo,
    Cleared { gauge: u16 },
    Assist,
    Failed,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BestScore {
    pub plays: u64,
    pub ex: Option<u32>,
    pub bp: Option<u32>,
    pub max_combo: Option<u32>,
    pub clear: Option<BestLamp>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PlayerTotals {
    pub plays: u64,
    pub clears: u64,
    pub counts: [u64; 5],
    pub play_us: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct BestKey {
    pub chart_sha256: [u8; 32],
    pub preset_sha256: [u8; 32],
    pub ln_mode: bms_model::LnMode,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BestLookup {
    KnownEmpty,
    Known(BestScore),
    Unavailable,
}

impl BestLookup {
    #[must_use]
    pub fn previous(previous: Option<&BestScore>) -> Self {
        match previous {
            Some(s) if s.ex.is_some() => Self::Known(s.clone()),
            _ => Self::KnownEmpty,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProgressQuery {
    pub targets: u32,
    pub empty_poor_counted: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProgressLookup {
    Known(Box<[Judgment]>),
    Missing,
    Refused(String),
    Unavailable,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlayBest {
    pub best: BestLookup,
    pub progress: ProgressLookup,
}

#[must_use]
pub fn best_series(
    judgments: &[Judgment],
    preset: &RulePreset,
    best: u32,
    targets: u32,
) -> Option<Arc<[u32]>> {
    if u32::try_from(judgments.len()).ok() != Some(targets) {
        return None;
    }
    let mut ex = 0_u32;
    let series: Arc<[u32]> = std::iter::once(0)
        .chain(judgments.iter().map(|&j| {
            ex = ex.saturating_add(*preset.score.ex.get(j));
            ex
        }))
        .collect();
    (series.last() == Some(&best)).then_some(series)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BestCompare {
    Unavailable,
    Known(BestFigures),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BestFigures {
    pub ex: u32,
    pub ex_diff: i64,
    pub bp: Option<u32>,
    pub bp_diff: Option<i64>,
    pub clear: Option<BestLamp>,
    pub max_combo: Option<u32>,
    pub max_combo_diff: Option<i64>,
    pub ex_updated: bool,
    pub bp_updated: bool,
    pub rate: Option<BestRate>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BestRate {
    pub rate: Rate,
    pub updated: bool,
}

impl BestCompare {
    #[must_use]
    pub fn of(before: &BestLookup, tally: &Tally, figures: &ResultFigures, random: bool) -> Self {
        let (ex, bp) = (tally.ex_score, tally.bp);
        let (best_ex, best_bp, best_combo, clear) = match before {
            BestLookup::Unavailable => return Self::Unavailable,
            BestLookup::KnownEmpty => (0, None, None, None),
            BestLookup::Known(b) => (b.ex.unwrap_or(0), b.bp, b.max_combo, b.clear),
        };
        let rate = (!random)
            .then(|| Rate::of(best_ex, figures.max_ex))
            .flatten()
            .map(|rate| BestRate {
                rate,
                updated: ex > best_ex,
            });
        Self::Known(BestFigures {
            ex: best_ex,
            ex_diff: i64::from(ex) - i64::from(best_ex),
            bp: best_bp,
            bp_diff: best_bp.map(|b| i64::from(bp) - i64::from(b)),
            clear,
            max_combo: best_combo,
            max_combo_diff: best_combo.map(|c| i64::from(tally.max_combo) - i64::from(c)),
            ex_updated: ex > best_ex,
            bp_updated: best_bp.is_none_or(|b| bp < b),
            rate,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BestView {
    Counted {
        play: (u32, u32),
        previous: Option<BestScore>,
        current: BestScore,
        ineligible: Option<BestMiss>,
    },
    NotCounted(BestMiss),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BestMiss {
    pub why: String,
    pub kind: MissKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MissKind {
    Expected,
    OwnLine,
    Unexpected,
}

impl BestMiss {
    #[must_use]
    pub fn new(why: impl Into<String>, kind: MissKind) -> Self {
        Self {
            why: why.into(),
            kind,
        }
    }

    #[must_use]
    pub fn unexpected(why: impl Into<String>) -> Self {
        Self::new(why, MissKind::Unexpected)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ScoreTarget {
    #[serde(rename = "a-")]
    AMinus,
    #[serde(rename = "a")]
    A,
    #[serde(rename = "a+")]
    APlus,
    #[serde(rename = "aa-")]
    AaMinus,
    #[serde(rename = "aa")]
    Aa,
    #[serde(rename = "aa+")]
    AaPlus,
    #[serde(rename = "aaa-")]
    AaaMinus,
    #[serde(rename = "aaa")]
    Aaa,
    #[serde(rename = "aaa+")]
    AaaPlus,
    #[serde(rename = "max-")]
    MaxMinus,
    #[default]
    #[serde(rename = "max")]
    Max,
    #[serde(rename = "next")]
    Next,
}

impl ScoreTarget {
    pub const ALL: [Self; 12] = [
        Self::AMinus,
        Self::A,
        Self::APlus,
        Self::AaMinus,
        Self::Aa,
        Self::AaPlus,
        Self::AaaMinus,
        Self::Aaa,
        Self::AaaPlus,
        Self::MaxMinus,
        Self::Max,
        Self::Next,
    ];

    // Source: SF-023
    #[must_use]
    pub fn offset(self, k: i32) -> Self {
        const LEN: i32 = 12;
        let at = Self::ALL.iter().position(|&t| t == self).unwrap_or(0);
        let i = (i32::try_from(at).unwrap_or(0) + k.rem_euclid(LEN)) % LEN;
        usize::try_from(i)
            .ok()
            .and_then(|i| Self::ALL.get(i))
            .copied()
            .unwrap_or(self)
    }

    const fn rank(self) -> Option<u64> {
        Some(match self {
            Self::AMinus => 17,
            Self::A => 18,
            Self::APlus => 19,
            Self::AaMinus => 20,
            Self::Aa => 21,
            Self::AaPlus => 22,
            Self::AaaMinus => 23,
            Self::Aaa => 24,
            Self::AaaPlus => 25,
            Self::MaxMinus => 26,
            Self::Max | Self::Next => return None,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TargetPlay {
    Fixed,
    Random,
    Practice,
}

#[must_use]
pub fn score_target(target: ScoreTarget, notes: u32, best: u32, play: TargetPlay) -> u32 {
    let max = 2 * u64::from(notes);
    let at = |k: u64| (max * k).div_ceil(27);
    let ex = match (play, target.rank()) {
        (TargetPlay::Practice, _) => 0,
        (_, Some(k)) => at(k),
        (TargetPlay::Fixed, None) if target == ScoreTarget::Next => (15..=26)
            .map(at)
            .find(|&t| t > u64::from(best))
            .unwrap_or(max),
        (_, None) => max,
    };
    u32::try_from(ex).unwrap_or(u32::MAX)
}

#[cfg(test)]
mod tests {
    use rules::Judgment;

    use super::{ScoreTarget, TargetPlay, best_series, score_target};

    const PROGRESS: [Judgment; 8] = [
        Judgment::Great,
        Judgment::Perfect,
        Judgment::Perfect,
        Judgment::Good,
        Judgment::Perfect,
        Judgment::Bad,
        Judgment::Perfect,
        Judgment::Poor,
    ];

    // Source: SF-023
    #[test]
    fn offset_wraps_around_the_list() {
        use ScoreTarget::{A, AMinus, APlus, MaxMinus, Next};
        assert_eq!(AMinus.offset(-1), Next);
        assert_eq!(AMinus.offset(-10), ScoreTarget::ALL[2]);
        assert_eq!(Next.offset(1), AMinus);
        assert_eq!(Next.offset(10), ScoreTarget::ALL[9]);
        assert_eq!(A.offset(0), A);
        assert_eq!(A.offset(12), A);
        assert_eq!(A.offset(-13), AMinus);
        assert_eq!(APlus.offset(i32::MIN), ScoreTarget::ALL[6]);
        assert_eq!(APlus.offset(i32::MAX), ScoreTarget::ALL[9]);
        assert_eq!(ScoreTarget::ALL[9], MaxMinus);
    }

    #[test]
    fn the_series_weighs_the_progress_by_the_preset() {
        let mut preset = rules::tapestry();
        preset.score.ex.great = 3;
        assert_eq!(
            best_series(&PROGRESS, &preset, 11, 8).as_deref(),
            Some(&[0, 3, 5, 7, 7, 9, 9, 11, 11][..])
        );
        assert_eq!(
            best_series(&PROGRESS, &rules::tapestry(), 9, 8).as_deref(),
            Some(&[0, 1, 3, 5, 5, 7, 7, 9, 9][..])
        );
    }

    #[test]
    fn a_series_not_of_the_best_is_none() {
        let mut preset = rules::tapestry();
        preset.score.ex.great = 3;
        assert_eq!(best_series(&[], &preset, 0, 0).as_deref(), Some(&[0][..]));
        assert_eq!(best_series(&PROGRESS, &preset, 10, 8), None);
        assert_eq!(best_series(&PROGRESS, &preset, 12, 8), None);
        assert_eq!(best_series(&PROGRESS, &preset, 11, 7), None);
        assert_eq!(best_series(&PROGRESS, &preset, 11, 9), None);
    }

    #[test]
    fn the_series_saturates() {
        let mut preset = rules::tapestry();
        preset.score.ex.perfect = u32::MAX - 1;
        let progress = [Judgment::Perfect; 3];
        assert_eq!(
            best_series(&progress, &preset, u32::MAX, 3).as_deref(),
            Some(&[0, u32::MAX - 1, u32::MAX, u32::MAX][..])
        );
    }

    const RANKS: [ScoreTarget; 10] = [
        ScoreTarget::AMinus,
        ScoreTarget::A,
        ScoreTarget::APlus,
        ScoreTarget::AaMinus,
        ScoreTarget::Aa,
        ScoreTarget::AaPlus,
        ScoreTarget::AaaMinus,
        ScoreTarget::Aaa,
        ScoreTarget::AaaPlus,
        ScoreTarget::MaxMinus,
    ];

    fn fixed(target: ScoreTarget, notes: u32, best: u32) -> u32 {
        score_target(target, notes, best, TargetPlay::Fixed)
    }

    #[test]
    fn a_rank_target_is_its_27ths_rounded_up_exactly() {
        assert_eq!(fixed(ScoreTarget::AaaMinus, 81, 0), 138);
        for (notes, expected) in [
            (1, [2, 2, 2, 2, 2, 2, 2, 2, 2, 2]),
            (7, [9, 10, 10, 11, 11, 12, 12, 13, 13, 14]),
            (81, [102, 108, 114, 120, 126, 132, 138, 144, 150, 156]),
        ] {
            let got = RANKS.map(|r| fixed(r, notes, 0));
            assert_eq!(got, expected, "n = {notes}");
            assert_eq!(fixed(ScoreTarget::Max, notes, 0), 2 * notes);
        }
        for target in ScoreTarget::ALL {
            assert_eq!(fixed(target, 0, 0), 0, "{target:?}");
        }
    }

    #[test]
    fn next_is_the_first_27th_from_15_above_the_best() {
        assert_eq!(fixed(ScoreTarget::Next, 81, 0), 90);
        assert_eq!(fixed(ScoreTarget::Next, 81, 89), 90);
        for i in 15..26 {
            assert_eq!(fixed(ScoreTarget::Next, 81, 6 * i), 6 * (i + 1), "on {i}");
            assert_eq!(
                fixed(ScoreTarget::Next, 81, 6 * i + 3),
                6 * (i + 1),
                "past {i}"
            );
        }
        assert_eq!(fixed(ScoreTarget::Next, 81, 155), 156);
        assert_eq!(fixed(ScoreTarget::Next, 81, 156), 162);
        assert_eq!(fixed(ScoreTarget::Next, 81, 162), 162);
        assert_eq!(fixed(ScoreTarget::Next, 7, 0), 8);
        assert_eq!(fixed(ScoreTarget::Next, 7, 7), 8);
    }

    #[test]
    fn practice_gives_0_and_random_next_gives_the_largest() {
        for target in ScoreTarget::ALL {
            assert_eq!(
                score_target(target, 81, 100, TargetPlay::Practice),
                0,
                "{target:?}"
            );
        }
        for best in [0, 90, 200] {
            assert_eq!(
                score_target(ScoreTarget::Next, 81, best, TargetPlay::Random),
                162
            );
        }
        assert_eq!(
            score_target(ScoreTarget::AaaMinus, 81, 0, TargetPlay::Random),
            138
        );
        assert_eq!(
            score_target(ScoreTarget::Max, 81, 0, TargetPlay::Random),
            162
        );
    }

    fn compare_combo(before: &super::BestLookup, combo: u32) -> super::BestCompare {
        let tally = eval::Tally {
            max_combo: combo,
            ..eval::Tally::default()
        };
        let figures = crate::result_figures::ResultFigures {
            notes: 200,
            max_ex: 400,
            rate: None,
            next_rank: 0,
            clear: super::BestLamp::Failed,
            cleared: false,
            gauge_permille: 0,
            timing: None,
            duration_us: None,
            areas: [[0; 2]; 5],
        };
        super::BestCompare::of(before, &tally, &figures, false)
    }

    fn known(combo: Option<u32>) -> super::BestLookup {
        super::BestLookup::Known(super::BestScore {
            plays: 2,
            ex: Some(90),
            bp: Some(3),
            max_combo: combo,
            clear: Some(super::BestLamp::Failed),
        })
    }

    #[test]
    fn compare_carries_the_best_max_combo() {
        let super::BestCompare::Known(b) = compare_combo(&known(Some(100)), 120) else {
            panic!("unavailable");
        };
        assert_eq!((b.max_combo, b.max_combo_diff), (Some(100), Some(20)));
        let super::BestCompare::Known(b) = compare_combo(&known(Some(100)), 80) else {
            panic!("unavailable");
        };
        assert_eq!((b.max_combo, b.max_combo_diff), (Some(100), Some(-20)));
    }

    #[test]
    fn a_zero_previous_combo_shows_173_and_175() {
        let super::BestCompare::Known(b) = compare_combo(&known(Some(0)), 50) else {
            panic!("unavailable");
        };
        assert_eq!((b.max_combo, b.max_combo_diff), (Some(0), Some(50)));
    }

    #[test]
    fn no_previous_combo_hides_173_and_175() {
        for before in [known(None), super::BestLookup::KnownEmpty] {
            let super::BestCompare::Known(b) = compare_combo(&before, 50) else {
                panic!("unavailable");
            };
            assert_eq!((b.max_combo, b.max_combo_diff), (None, None), "{before:?}");
        }
    }
}
