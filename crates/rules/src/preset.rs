use bms_model::{DOMAIN, TimeUs};

use crate::{HeaderPolicy, JudgeRank, LaneTable, PerLaneClass, WindowPolicy};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct GaugeValue(pub i64);

impl GaugeValue {
    pub const PERCENT: i64 = 100_000;
    pub const EMPTY: Self = Self(0);
    pub const FULL: Self = Self(100 * Self::PERCENT);

    #[must_use]
    pub const fn centi_percent(n: i64) -> Self {
        Self(n * (Self::PERCENT / 100))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Judgment {
    Perfect,
    Great,
    Good,
    Bad,
    Poor,
}

impl Judgment {
    pub const ALL: [Self; 5] = [
        Self::Perfect,
        Self::Great,
        Self::Good,
        Self::Bad,
        Self::Poor,
    ];
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PerJudgment<T> {
    pub perfect: T,
    pub great: T,
    pub good: T,
    pub bad: T,
    pub poor: T,
}

impl<T> PerJudgment<T> {
    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    pub const fn get(&self, j: Judgment) -> &T {
        match j {
            Judgment::Perfect => &self.perfect,
            Judgment::Great => &self.great,
            Judgment::Good => &self.good,
            Judgment::Bad => &self.bad,
            Judgment::Poor => &self.poor,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Implementation {
    Standard { version: u32 },
}

impl Implementation {
    pub const STANDARD_VERSION: u32 = 5;

    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Standard { .. } => "standard",
        }
    }

    #[must_use]
    pub const fn version(&self) -> u32 {
        match self {
            Self::Standard { version } => *version,
        }
    }

    #[must_use]
    pub const fn is_supported(&self) -> bool {
        match self {
            Self::Standard { version } => *version == Self::STANDARD_VERSION,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Window {
    pub early: TimeUs,
    pub late: TimeUs,
}

impl Window {
    #[must_use]
    pub const fn symmetric(us: i64) -> Self {
        Self {
            early: TimeUs(us),
            late: TimeUs(us),
        }
    }
}

pub const SCALE_FULL_MILLI: i64 = 100_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct JudgeWindows {
    pub perfect: Window,
    pub great: Window,
    pub good: Window,
    pub bad: Window,
}

impl JudgeWindows {
    #[must_use]
    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    pub const fn table(&self) -> [(Judgment, Window); 4] {
        [
            (Judgment::Perfect, self.perfect),
            (Judgment::Great, self.great),
            (Judgment::Good, self.good),
            (Judgment::Bad, self.bad),
        ]
    }

    #[must_use]
    pub fn scaled(&self, scale_milli: i64) -> Option<Self> {
        self.scaled_by(i128::from(scale_milli), i128::from(SCALE_FULL_MILLI))
    }

    #[must_use]
    pub fn scaled_by(&self, num: i128, den: i128) -> Option<Self> {
        let window = |w: Window| -> Option<Window> {
            Some(Window {
                early: scale_edge_by(w.early, num, den)?,
                late: scale_edge_by(w.late, num, den)?,
            })
        };
        Some(Self {
            perfect: window(self.perfect)?,
            great: window(self.great)?,
            good: window(self.good)?,
            bad: window(self.bad)?,
        })
    }
}

pub const MAX_WINDOW_EDGE: TimeUs = TimeUs(DOMAIN);

#[must_use]
pub fn scale_edge(edge: TimeUs, scale_milli: i64) -> Option<TimeUs> {
    scale_edge_by(edge, i128::from(scale_milli), i128::from(SCALE_FULL_MILLI))
}

#[must_use]
pub fn scale_edge_by(edge: TimeUs, num: i128, den: i128) -> Option<TimeUs> {
    if num <= 0 || den <= 0 {
        return None;
    }
    let v = i128::from(edge.0).checked_mul(num)?.div_euclid(den);
    let v = i64::try_from(v).ok()?;
    (0..=MAX_WINDOW_EDGE.0).contains(&v).then_some(TimeUs(v))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LnEndWindows {
    pub perfect: Window,
    pub great: Window,
    pub good: Window,
    pub bad: Window,
}

impl LnEndWindows {
    #[must_use]
    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    pub const fn table(&self) -> [(Judgment, Window); 4] {
        [
            (Judgment::Perfect, self.perfect),
            (Judgment::Great, self.great),
            (Judgment::Good, self.good),
            (Judgment::Bad, self.bad),
        ]
    }

    #[must_use]
    pub fn scaled(&self, scale_milli: i64) -> Option<Self> {
        self.scaled_by(i128::from(scale_milli), i128::from(SCALE_FULL_MILLI))
    }

    #[must_use]
    pub fn scaled_by(&self, num: i128, den: i128) -> Option<Self> {
        let window = |w: Window| -> Option<Window> {
            Some(Window {
                early: scale_edge_by(w.early, num, den)?,
                late: scale_edge_by(w.late, num, den)?,
            })
        };
        Some(Self {
            perfect: window(self.perfect)?,
            great: window(self.great)?,
            good: window(self.good)?,
            bad: window(self.bad)?,
        })
    }

    #[must_use]
    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    pub fn early_judgment(&self, d: TimeUs) -> Judgment {
        [
            (Judgment::Perfect, self.perfect.early),
            (Judgment::Great, self.great.early),
            (Judgment::Good, self.good.early),
        ]
        .into_iter()
        .find(|&(_, edge)| -i128::from(edge.0) <= i128::from(d.0))
        .map_or(Judgment::Bad, |(j, _)| j)
    }

    #[must_use]
    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    pub fn judgment_of(&self, d: TimeUs) -> Judgment {
        let d = i128::from(d.0);
        self.table()
            .into_iter()
            .find(|(_, w)| -i128::from(w.early.0) <= d && d <= i128::from(w.late.0))
            .map_or(Judgment::Poor, |(j, _)| j)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MissRule {
    PoorAfterLateBadOrOvertaken,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EmptyPoorRule {
    pub breaks_combo: bool,
    pub counts_bp: bool,
    pub counted: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RankScale {
    pub rank_milli: [i64; 4],
    pub absent_milli: i64,
}

impl RankScale {
    #[must_use]
    pub fn scale_milli(&self, rank: Option<JudgeRank>) -> Option<i64> {
        match rank {
            #[expect(clippy::cast_sign_loss, reason = "the pattern bounds `r` to 0-3")]
            Some(JudgeRank::Rank(r @ 0..=3)) => Some(self.rank_milli[r as usize]),
            Some(JudgeRank::DefExRankMilli(v)) => (v > 0).then_some(v),
            None | Some(JudgeRank::Rank(_)) => Some(self.absent_milli),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Denominator {
    Judgments,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GaugeDelta {
    Fixed(GaugeValue),
    TotalShare { num: u32, den: u32 },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GaugeKind {
    EndThreshold { clear: GaugeValue },
    Survival { fails_below: GaugeValue },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LowDamage {
    pub below: GaugeValue,
    pub num: u32,
    pub den: u32,
}

impl LowDamage {
    #[must_use]
    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    pub fn applies_at(&self, before: GaugeValue) -> bool {
        before < self.below
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Factor {
    pub num: i128,
    pub den: i128,
}

impl Factor {
    pub const ONE: Self = Self { num: 1, den: 1 };

    fn reduced(num: i128, den: i128) -> Self {
        let (mut a, mut b) = (num, den);
        while b != 0 {
            (a, b) = (b, a % b);
        }
        let gcd = a.max(1);
        Self {
            num: num / gcd,
            den: den / gcd,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CorrectionFactors {
    pub increase: Factor,
    pub damage: Factor,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TotalCorrection {
    None,
    LimitIncrease,
    ScaleDamage,
}

impl TotalCorrection {
    #[must_use]
    pub fn factors(&self, total_milli: i64, notes: usize) -> CorrectionFactors {
        let n = i128::try_from(notes.max(1)).unwrap_or(i128::MAX);
        let t = i128::from(total_milli);
        let (mut increase, mut damage) = (Factor::ONE, Factor::ONE);
        match self {
            Self::None => {}
            Self::LimitIncrease => {
                let den = n.saturating_mul(150);
                let num = t.saturating_mul(2).saturating_sub(320_000).clamp(0, den);
                increase = Factor::reduced(num, den);
            }
            Self::ScaleDamage => {
                let fix1 = (10, (t.div_euclid(16_000) - 5).clamp(1, 10));
                let fix2 = match n {
                    ..=20 => (10, 1),
                    21..=29 => (70 - n, 5),
                    30..=59 => (135 - n, 15),
                    60..=124 => (385 - n, 65),
                    125..=249 => (625 - n, 125),
                    250..=499 => (1_000 - n, 250),
                    500..=999 => (1_500 - n, 500),
                    _ => (1, 1),
                };
                let (num, den) = if fix1.0 * fix2.1 >= fix2.0 * fix1.1 {
                    fix1
                } else {
                    fix2
                };
                damage = Factor::reduced(num, den);
            }
        }
        CorrectionFactors { increase, damage }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GaugeRule {
    pub id: String,
    pub lamp: u16,
    pub kind: GaugeKind,
    pub start: GaugeValue,
    pub min: GaugeValue,
    pub max: GaugeValue,
    pub change: PerJudgment<GaugeDelta>,
    pub empty_poor: GaugeDelta,
    pub correction: TotalCorrection,
    pub low_damage: Vec<LowDamage>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScoreWeights {
    pub ex: PerJudgment<u32>,
    pub breaks_combo: PerJudgment<bool>,
    pub counts_bp: PerJudgment<bool>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SameTimeOrder {
    InputsFirst,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Assignment {
    NearestTiesEarlier,
    ComboPriority,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LateHeadRule {
    CompletesAtPress,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LnModeRule {
    pub late_head: LateHeadRule,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HcnTicks {
    pub interval: TimeUs,
    pub num: u32,
    pub den: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TotalMode {
    ScalesIncrease,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DefaultTotal {
    Fixed { milli: i64 },
    NotesCurve,
    NotesLinear,
}

impl DefaultTotal {
    #[must_use]
    pub fn milli(&self, notes: usize) -> i64 {
        let n = i128::try_from(notes).unwrap_or(i128::MAX);
        let v = match *self {
            Self::Fixed { milli } => i128::from(milli),
            Self::NotesCurve => n
                .saturating_mul(7_605_000)
                .div_euclid(n.saturating_mul(10).saturating_add(6_500))
                .max(260_000),
            Self::NotesLinear => n
                .saturating_add((n - 400).clamp(0, 200))
                .saturating_mul(160)
                .saturating_add(160_000),
        };
        i64::try_from(v).unwrap_or(i64::MAX)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MineRule {
    WhileHeld { per_unit: GaugeValue },
}

impl MineRule {
    #[must_use]
    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    pub fn change(&self, chart_damage: i32) -> GaugeValue {
        let Self::WhileHeld { per_unit } = *self;
        let v = -(i128::from(chart_damage) * i128::from(per_unit.0));
        GaugeValue(i64::try_from(v).unwrap_or(if v < 0 { i64::MIN } else { i64::MAX }))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RulePreset {
    pub id: String,
    pub version: u32,
    pub implementation: Implementation,
    pub tables: PerLaneClass<LaneTable>,
    pub miss: MissRule,
    pub empty_poor: EmptyPoorRule,
    pub headers: HeaderPolicy,
    pub window_policy: WindowPolicy,
    pub default_total: DefaultTotal,
    pub denominator: Denominator,
    pub gauges: Vec<GaugeRule>,
    pub score: ScoreWeights,
    pub same_time_order: SameTimeOrder,
    pub assignment: Assignment,
    pub ln_mode: LnModeRule,
    pub hcn: HcnTicks,
    pub total_mode: TotalMode,
    pub mine: MineRule,
}

#[cfg(test)]
mod tests {
    use bms_model::TimeUs;

    use super::{
        CorrectionFactors, DefaultTotal, Factor, GaugeValue, LowDamage, RankScale, TotalCorrection,
        Window,
    };
    use crate::JudgeRank;
    use crate::tapestry;

    #[test]
    fn rank_scale_floors_each_edge() {
        let preset = tapestry();
        let scale = |rank| {
            preset
                .window_policy
                .prepare(&preset.tables, Some(JudgeRank::Rank(rank)))
                .unwrap()
                .keys
                .windows
        };
        let windows = preset.tables.keys.windows;
        assert_eq!(scale(0).great, Window::symmetric(22_500));
        assert_eq!(scale(3).bad, Window::symmetric(225_000));
        assert_eq!(scale(2), windows);
        let third = windows.scaled(33_333).unwrap();
        assert_eq!(third.perfect, Window::symmetric(6_666));
        assert_eq!(third.bad, Window::symmetric(59_999));
    }

    #[test]
    fn ln_end_edges_scale_like_note_windows_and_grade_inclusively() {
        let ln_end = tapestry().tables.keys.ln_end;
        let third = ln_end.scaled(33_333).unwrap();
        assert_eq!(
            [third.perfect, third.great, third.good, third.bad].map(|w| w.early.0),
            [33_333, 49_999, 66_666, 83_332]
        );
        assert_eq!(ln_end.scaled(100_000), Some(ln_end));
        assert_eq!(ln_end.scaled(0), None);
        use crate::Judgment::{Bad, Good, Great, Perfect, Poor};
        for (d, ln, cn) in [
            (0, Perfect, Perfect),
            (-100_000, Perfect, Perfect),
            (100_000, Perfect, Perfect),
            (-100_001, Great, Great),
            (100_001, Perfect, Great),
            (-150_000, Great, Great),
            (-150_001, Good, Good),
            (150_001, Perfect, Good),
            (-200_000, Good, Good),
            (-200_001, Bad, Bad),
            (200_001, Perfect, Bad),
            (-250_000, Bad, Bad),
            (250_000, Perfect, Bad),
            (-250_001, Bad, Poor),
            (250_001, Perfect, Poor),
            (i64::MIN, Bad, Poor),
            (i64::MAX, Perfect, Poor),
        ] {
            assert_eq!(ln_end.early_judgment(TimeUs(d)), ln, "LN release at {d}");
            assert_eq!(ln_end.judgment_of(TimeUs(d)), cn, "CN end at {d}");
        }
    }

    #[test]
    fn defexrank_is_a_percentage_and_unknown_ranks_use_absent() {
        let rank = RankScale {
            rank_milli: [50_000, 75_000, 100_000, 125_000],
            absent_milli: 100_000,
        };
        assert_eq!(
            rank.scale_milli(Some(JudgeRank::DefExRankMilli(80_000))),
            Some(80_000)
        );
        assert_eq!(rank.scale_milli(None), Some(100_000));
        assert_eq!(rank.scale_milli(Some(JudgeRank::Rank(4))), Some(100_000));
        assert_eq!(rank.scale_milli(Some(JudgeRank::Rank(-1))), Some(100_000));
        assert_eq!(rank.scale_milli(Some(JudgeRank::DefExRankMilli(0))), None);
        let w = Window::symmetric(i64::MAX);
        let windows = super::JudgeWindows {
            perfect: w,
            great: w,
            good: w,
            bad: w,
        };
        assert_eq!(windows.scaled(200_000), None);
        assert_eq!(windows.scaled(0), None);
        assert_eq!(
            super::scale_edge_by(TimeUs(20_000), 75, 10_000),
            Some(TimeUs(150))
        );
        assert_eq!(super::scale_edge_by(TimeUs(1 << 40), i128::MAX, 1), None);
    }

    #[test]
    fn mine_damage_is_half_a_percent_per_unit() {
        let mine = tapestry().mine;
        assert_eq!(mine.change(50), GaugeValue(-2_500_000));
        assert_eq!(mine.change(1), GaugeValue(-50_000));
        assert_eq!(mine.change(0), GaugeValue(0));
    }

    #[test]
    fn low_damage_starts_strictly_below_threshold() {
        let low = LowDamage {
            below: GaugeValue(30 * GaugeValue::PERCENT),
            num: 1,
            den: 2,
        };
        assert!(!low.applies_at(GaugeValue(30 * GaugeValue::PERCENT)));
        assert!(low.applies_at(GaugeValue(30 * GaugeValue::PERCENT - 1)));
    }

    fn f(num: i128, den: i128) -> Factor {
        Factor::reduced(num, den)
    }

    #[test]
    fn factors_are_in_lowest_terms() {
        assert_eq!(f(80_000, 150_000), Factor { num: 8, den: 15 });
        assert_eq!(f(0, 150_000), Factor { num: 0, den: 1 });
        assert_eq!(f(10, 10), Factor::ONE);
    }

    #[test]
    fn default_totals_at_their_edges() {
        let curve = |n| DefaultTotal::NotesCurve.milli(n);
        let linear = |n| DefaultTotal::NotesLinear.milli(n);
        for (n, c, l) in [
            (0, 260_000, 160_000),
            (1, 260_000, 160_160),
            (337, 260_000, 213_920),
            (338, 260_171, 214_080),
            (399, 289_265, 223_840),
            (400, 289_714, 224_000),
            (401, 290_162, 224_320),
            (599, 364_723, 287_680),
            (600, 365_040, 288_000),
            (601, 365_356, 288_160),
            (1_000, 460_909, 352_000),
        ] {
            assert_eq!((curve(n), linear(n)), (c, l), "{n} notes");
        }
        assert_eq!(DefaultTotal::Fixed { milli: 160_000 }.milli(5), 160_000);
        assert_eq!(curve(usize::MAX), 760_499);
        assert_eq!(linear(usize::MAX), i64::MAX);
    }

    #[test]
    fn total_corrections_at_their_edges() {
        let limit = |t, n| TotalCorrection::LimitIncrease.factors(t, n);
        let one = CorrectionFactors {
            increase: Factor::ONE,
            damage: Factor::ONE,
        };
        assert_eq!(TotalCorrection::None.factors(1, 1), one);
        for (t, n, increase) in [
            (159_999, 1_000, f(0, 150_000)),
            (160_000, 1_000, f(0, 150_000)),
            (160_001, 1_000, f(2, 150_000)),
            (200_000, 1_000, f(80_000, 150_000)),
            (320_000, 2_133, f(319_950, 319_950)),
            (320_000, 2_134, f(320_000, 320_100)),
            (320_000, 0, f(150, 150)),
        ] {
            assert_eq!(limit(t, n).increase, increase, "#TOTAL {t} over {n}");
            assert_eq!(limit(t, n).damage, Factor::ONE);
        }
        let damage = |t, n| TotalCorrection::ScaleDamage.factors(t, n).damage;
        assert_eq!(
            TotalCorrection::ScaleDamage.factors(1, 1).increase,
            Factor::ONE
        );
        for (t, fix1) in [
            (1, f(10, 1)),
            (111_999, f(10, 1)),
            (112_000, f(10, 2)),
            (223_999, f(10, 8)),
            (224_000, f(10, 9)),
            (239_999, f(10, 9)),
            (240_000, f(10, 10)),
            (i64::MAX, f(10, 10)),
        ] {
            assert_eq!(damage(t, 1_000), fix1, "#TOTAL {t}");
        }
        for (n, fix2) in [
            (0, f(10, 1)),
            (1, f(10, 1)),
            (20, f(10, 1)),
            (21, f(49, 5)),
            (29, f(41, 5)),
            (30, f(105, 15)),
            (59, f(76, 15)),
            (60, f(325, 65)),
            (124, f(261, 65)),
            (125, f(500, 125)),
            (249, f(376, 125)),
            (250, f(750, 250)),
            (399, f(601, 250)),
            (400, f(600, 250)),
            (401, f(599, 250)),
            (499, f(501, 250)),
            (500, f(1_000, 500)),
            (599, f(901, 500)),
            (600, f(900, 500)),
            (601, f(899, 500)),
            (999, f(501, 500)),
            (1_000, Factor::ONE),
            (usize::MAX, Factor::ONE),
        ] {
            assert_eq!(damage(240_000, n), fix2, "{n} notes");
        }
        assert_eq!(damage(224_000, 999), f(10, 9));
        assert_eq!(damage(224_000, 400), f(600, 250));
        assert_eq!(damage(112_000, 60), f(10, 2));
    }
}
