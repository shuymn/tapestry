use std::path::{Path, PathBuf};
use std::sync::Arc;

use bms_model::{ChartSummary, LnMode, NOTE_CATEGORIES, SpeedRows, Tempo};

use crate::GaugeLook;

pub const MAX_VISIBLE_ROWS: usize = 64;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SelectionView {
    pub rows: Vec<RowView>,
    pub cursor: Option<usize>,
    pub position: Option<Ratio>,
    pub place: SelectionPlace,
    pub query: String,
    pub selected: Option<SelectedChart>,
    pub list_revision: u64,
    pub totals: PlayerTotals,
    pub ln_mode: LnMode,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PlayerTotals {
    pub plays: u64,
    pub clears: u64,
    pub counts: [u64; 5],
    pub play_us: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Ratio {
    pub numerator: u64,
    pub denominator: u64,
}

impl Ratio {
    #[must_use]
    pub const fn new(numerator: u64, denominator: u64) -> Option<Self> {
        if denominator == 0 {
            None
        } else {
            Some(Self {
                numerator,
                denominator,
            })
        }
    }

    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    #[must_use]
    pub fn of_f32(x: f32) -> Option<Self> {
        const ZERO: Ratio = Ratio {
            numerator: 0,
            denominator: 1,
        };
        let bits = x.to_bits();
        let biased = (bits >> 23) & 0xff;
        let fraction = u64::from(bits & 0x7f_ffff);
        if bits << 1 == 0 {
            return Some(ZERO);
        }
        if bits >> 31 != 0 || biased == 0xff {
            return None;
        }
        let (m, k) = if biased == 0 {
            (fraction, 149)
        } else {
            (fraction | 1 << 23, 150 - i64::from(biased))
        };
        let k = u32::try_from(k).ok()?;
        let twos = m.trailing_zeros().min(k);
        let (m, k) = (m >> twos, k - twos);
        match 1_u64.checked_shl(k) {
            Some(d) if m > d => None,
            Some(d) => Some(Self {
                numerator: m,
                denominator: d,
            }),
            None => Some(ZERO),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VolumeReading {
    pub ratio: Ratio,
    pub number: i32,
}

impl VolumeReading {
    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    #[must_use]
    pub fn of_gain(gain: f32) -> Self {
        let Some(ratio) = Ratio::of_f32(gain) else {
            return Self {
                ratio: Ratio {
                    numerator: 0,
                    denominator: 1,
                },
                number: 0,
            };
        };
        let n = u128::from(ratio.numerator);
        let d = u128::from(ratio.denominator);
        let number = i32::try_from((200 * n + d) / (2 * d)).unwrap_or(0);
        Self { ratio, number }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SpeedView {
    Classic,
    Floating {
        reference: SpeedReference,
        green: u32,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SpeedReference {
    Start,
    Maximum,
    Main,
    Minimum,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SelectionOrder {
    Title,
    Artist,
    Level,
    Modified,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SelectionSettings {
    pub display_offset_ms: i32,
    pub system_volume: VolumeReading,
    pub key_volume: VolumeReading,
    pub background_volume: VolumeReading,
    pub speed: SpeedView,
    pub order: SelectionOrder,
    pub gauge: Option<GaugeLook>,
    pub covers_on: [bool; 3],
    pub gauge_shift: GaugeShift,
    pub gauge_shift_floor: ShiftFloor,
    pub assignment: Option<rules::Assignment>,
    pub bga: SelectionBga,
    pub lane_option: u8,
    pub assist: bms_model::AssistOptions,
}

/// The failure handling `on_failure` sets, as `settings.gauge_shift` reads
/// it: 0 close, 1 play-to-end, 4 auto-shift.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum GaugeShift {
    #[default]
    Close,
    PlayToEnd,
    AutoShift,
}

impl GaugeShift {
    #[must_use]
    pub const fn schema_value(self) -> i32 {
        match self {
            Self::Close => 0,
            Self::PlayToEnd => 1,
            Self::AutoShift => 4,
        }
    }
}

/// The auto-shift floor `gauge_shift_floor` sets, as
/// `settings.gauge_shift_floor` reads it: 0 assist-easy, 1 easy, 2 normal.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ShiftFloor {
    AssistEasy,
    Easy,
    #[default]
    Normal,
}

impl ShiftFloor {
    #[must_use]
    pub const fn schema_value(self) -> i32 {
        match self {
            Self::AssistEasy => 0,
            Self::Easy => 1,
            Self::Normal => 2,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SelectionBga {
    pub index: u8,
    pub shown: bool,
}

impl Default for SelectionBga {
    fn default() -> Self {
        Self {
            index: 0,
            shown: true,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum SelectionPlace {
    #[default]
    Top,
    Folder(Vec<String>),
    All,
    Results,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct FolderId(PathBuf);

impl FolderId {
    #[must_use]
    pub const fn new(path: PathBuf) -> Self {
        Self(path)
    }

    #[must_use]
    pub fn path(&self) -> &Path {
        &self.0
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum RowKey {
    All,
    Folder(FolderId),
    Chart(PathBuf),
    Heading(FolderId),
    Table {
        table: String,
        level: Option<String>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RowKind {
    All { charts: u32 },
    Folder { charts: u32 },
    Chart,
    Heading,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RowView {
    pub key: RowKey,
    pub kind: RowKind,
    pub index: Option<u32>,
    pub title: String,
    pub subtitle: String,
    pub artist: String,
    pub level: String,
    pub level_value: i32,
    pub difficulty: Option<u8>,
    pub score: RowScore,
    pub features: Option<RowFeatures>,
    pub random: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RowFeatures {
    pub long_notes: bool,
    pub mines: bool,
    pub ln_mode: LnMode,
}

impl RowFeatures {
    #[must_use]
    pub const fn of(summary: &ChartSummary, ln_mode: LnMode) -> Self {
        Self {
            long_notes: summary.longs > 0,
            mines: summary.mines > 0,
            ln_mode,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RowScore {
    Unplayed,
    NoBest {
        plays: u64,
        lamp: Option<OwnLamp>,
    },
    Best {
        plays: u64,
        ex: u32,
        bp: u32,
        lamp: OwnLamp,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OwnLamp {
    Failed,
    Assist,
    Cleared {
        gauge: u16,
        rank: u16,
        look: GaugeLook,
    },
    FullCombo,
    Perfect,
    Max,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ChartLabels {
    pub title: String,
    pub subtitle: String,
    pub artist: String,
    pub subartist: String,
    pub genre: String,
    pub level: String,
    pub level_value: i32,
    pub difficulty: Option<u8>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SelectionLabels {
    pub all_charts: String,
    pub search_results: String,
    pub targets: crate::TargetNames,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SelectedChart {
    pub labels: ChartLabels,
    pub summary: Option<ChartSummary>,
    pub random: bool,
    pub max_ex: Option<u64>,
    pub score: RowScore,
    pub bga: bool,
    pub text: bool,
    pub stop: bool,
    pub replays: [bool; 4],
    pub judge_class: Option<u8>,
    pub clears: u64,
    pub best: Option<SelectedBest>,
    pub info: Option<SelectedInfo>,
    pub graphs: Option<Arc<ChartGraphs>>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ChartGraphs {
    pub bins: Vec<[u16; NOTE_CATEGORIES]>,
    pub bin_seconds: u32,
    pub length_ms: u32,
    pub rows: Option<SpeedRows>,
    pub main: Option<Option<Tempo>>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SelectedInfo {
    pub key_taps: i32,
    pub key_longs: i32,
    pub scratch_taps: i32,
    pub scratch_longs: i32,
    pub density_peak: i32,
    pub density_end: i32,
    pub density_end_hundredths: i32,
    pub density_average: i32,
    pub density_average_hundredths: i32,
    pub total: i32,
    pub main_bpm: Option<i32>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SelectedBest {
    pub max_combo: u32,
    pub play: BestPlay,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BestPlay {
    pub tally: eval::Tally,
    pub notes: u32,
}

impl BestPlay {
    #[must_use]
    pub fn point(&self) -> u64 {
        let n = u64::from(self.notes);
        if n == 0 {
            return 0;
        }
        let c = &self.tally.counts;
        let judged = 150_000 * u64::from(c.perfect)
            + 100_000 * u64::from(c.great)
            + 20_000 * u64::from(c.good);
        judged / n + 50_000 * u64::from(self.tally.max_combo) / n
    }
}

#[cfg(test)]
mod tests {
    use bms_model::{ChartSummary, LnMode, Tempo, TimeUs};

    use super::{Ratio, RowFeatures};

    #[test]
    fn features_read_long_notes_and_mines() {
        let tempo = Tempo::from_units(Tempo::UNITS_PER_BPM).unwrap();
        let summary = |longs, mines| ChartSummary {
            taps: 1,
            longs,
            mines,
            length: TimeUs(1),
            last_note_end: TimeUs(1),
            tempo_start: tempo,
            tempo_min: tempo,
            tempo_max: tempo,
        };
        let f = |long_notes, mines| RowFeatures {
            long_notes,
            mines,
            ln_mode: LnMode::Cn,
        };
        let of = |s| RowFeatures::of(&s, LnMode::Cn);
        assert_eq!(of(summary(0, 0)), f(false, false));
        assert_eq!(of(summary(1, 0)), f(true, false));
        assert_eq!(of(summary(0, 1)), f(false, true));
        assert_eq!(of(summary(5, 9)), f(true, true));
    }

    #[test]
    fn the_point_score_floors_its_two_terms_apart() {
        let mut tally = eval::Tally::default();
        tally.counts.perfect = 4;
        tally.counts.great = 2;
        tally.counts.bad = 1;
        tally.max_combo = 4;
        let play = |notes| super::BestPlay { tally, notes };
        assert_eq!(play(7).point(), 142_856);
        assert_eq!(play(0).point(), 0);
        let mut good = eval::Tally::default();
        good.counts.good = 1;
        good.max_combo = 1;
        assert_eq!(
            super::BestPlay {
                tally: good,
                notes: 1
            }
            .point(),
            70_000
        );
    }

    #[test]
    fn a_ratio_has_a_denominator() {
        assert_eq!(Ratio::new(1, 0), None);
        assert_eq!(
            Ratio::new(2, 3),
            Some(Ratio {
                numerator: 2,
                denominator: 3
            })
        );
    }

    fn ratio(numerator: u64, denominator: u64) -> Ratio {
        Ratio {
            numerator,
            denominator,
        }
    }

    #[test]
    fn a_gain_reads_as_its_exact_binary_value() {
        for (x, want) in [
            (0.0_f32, Some(ratio(0, 1))),
            (-0.0, Some(ratio(0, 1))),
            (1.0, Some(ratio(1, 1))),
            (0.5, Some(ratio(1, 2))),
            (0.81, Some(ratio(13_589_545, 16_777_216))),
            (0.7649, Some(ratio(12_832_893, 16_777_216))),
            (0.45, Some(ratio(7_549_747, 16_777_216))),
            (0.01, Some(ratio(5_368_709, 536_870_912))),
            (2.0_f32.powi(-40), Some(ratio(1, 1 << 40))),
            (
                f32::from_bits(2.0_f32.powi(-40).to_bits() + 1),
                Some(ratio((1 << 23) + 1, 1 << 63)),
            ),
            (2.0_f32.powi(-41) * 1.5, Some(ratio(3, 1 << 42))),
            (
                f32::from_bits(2.0_f32.powi(-41).to_bits() + 1),
                Some(ratio(0, 1)),
            ),
            (f32::from_bits(1), Some(ratio(0, 1))),
            (1.000_000_1, None),
            (2.0, None),
            (-0.5, None),
            (f32::NAN, None),
            (f32::INFINITY, None),
        ] {
            assert_eq!(Ratio::of_f32(x), want, "{x:e}");
        }
    }

    #[test]
    fn the_volume_number_is_the_whole_percent_rounded_half_up() {
        for (gain, number) in [
            (0.0_f32, 0),
            (0.01, 1),
            (0.005, 0),
            (0.015, 1),
            (0.07, 7),
            (0.125, 13),
            (0.375, 38),
            (0.5, 50),
            (0.53, 53),
            (0.59, 59),
            (0.7649, 76),
            (0.995, 100),
            (1.0, 100),
        ] {
            let v = super::VolumeReading::of_gain(gain);
            assert_eq!(v.number, number, "{gain}");
            assert_eq!(Some(v.ratio), Ratio::of_f32(gain), "{gain}");
        }
        assert_eq!(super::VolumeReading::of_gain(1.5).number, 0);
    }
}
