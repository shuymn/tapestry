use bms_model::{Lane, TimeUs};

use crate::{JudgeRank, JudgeWindows, LnEndWindows, RankScale, Window};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LaneClass {
    Keys,
    Scratch,
}

impl LaneClass {
    pub const ALL: [Self; 2] = [Self::Keys, Self::Scratch];

    #[must_use]
    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    pub fn of(lane: Lane) -> Self {
        if lane == Lane::SCRATCH {
            Self::Scratch
        } else {
            Self::Keys
        }
    }

    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Keys => "keys",
            Self::Scratch => "scratch",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PerLaneClass<T> {
    pub keys: T,
    pub scratch: T,
}

impl<T> PerLaneClass<T> {
    #[must_use]
    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    pub const fn get(&self, class: LaneClass) -> &T {
        match class {
            LaneClass::Keys => &self.keys,
            LaneClass::Scratch => &self.scratch,
        }
    }

    #[must_use]
    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    pub fn of_lane(&self, lane: Lane) -> &T {
        self.get(LaneClass::of(lane))
    }

    pub const fn each_mut(&mut self) -> [&mut T; 2] {
        [&mut self.keys, &mut self.scratch]
    }
}

impl<T: Copy> PerLaneClass<T> {
    #[must_use]
    pub const fn both(v: T) -> Self {
        Self {
            keys: v,
            scratch: v,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EmptyPoorRange {
    pub ahead: TimeUs,
    pub behind: TimeUs,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LaneTable {
    pub windows: JudgeWindows,
    pub ln_end: LnEndWindows,
    pub empty_poor: EmptyPoorRange,
}

pub const EXPANDED_JUDGE_FACTOR: i64 = 4;

impl LaneTable {
    #[must_use]
    pub fn expanded(self) -> Self {
        let w = self.windows;
        let side = |pick: fn(&Window) -> TimeUs| -> [TimeUs; 3] {
            let bad = pick(&w.bad);
            let widen =
                |edge: TimeUs| TimeUs(edge.0.saturating_mul(EXPANDED_JUDGE_FACTOR).min(bad.0));
            let perfect = widen(pick(&w.perfect));
            let great = widen(pick(&w.great)).max(perfect);
            let good = pick(&w.good).max(great);
            [perfect, great, good]
        };
        let [perfect, great, good] = side(|w| w.early);
        let [perfect_late, great_late, good_late] = side(|w| w.late);
        let window = |early, late| Window { early, late };
        Self {
            windows: JudgeWindows {
                perfect: window(perfect, perfect_late),
                great: window(great, great_late),
                good: window(good, good_late),
                bad: w.bad,
            },
            ..self
        }
    }
}

impl PerLaneClass<LaneTable> {
    #[must_use]
    pub fn expanded(self) -> Self {
        Self {
            keys: self.keys.expanded(),
            scratch: self.scratch.expanded(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScaledRank {
    pub rank_percent: [u32; 5],
    pub absent_percent: u32,
    pub defexrank_percent: u32,
}

impl ScaledRank {
    #[must_use]
    pub fn factor(&self, rank: Option<JudgeRank>) -> (i128, i128) {
        let percent = match rank {
            Some(JudgeRank::Rank(r)) => usize::try_from(r)
                .ok()
                .and_then(|r| self.rank_percent.get(r))
                .copied()
                .unwrap_or(self.absent_percent),
            Some(JudgeRank::DefExRankMilli(v)) if v > 0 => {
                return (
                    i128::from(v) * i128::from(self.defexrank_percent),
                    100 * 100 * 1_000,
                );
            }
            None | Some(JudgeRank::DefExRankMilli(_)) => self.absent_percent,
        };
        (i128::from(percent), 100)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WindowPolicy {
    Thousandths(RankScale),
    Scaled(ScaledRank),
    Interpolated(ScaledRank),
}

const LR2_TABLE: [[i64; 5]; 4] = [
    [0, 0, 0, 0, 0],
    [0, 8_000, 15_000, 18_000, 21_000],
    [0, 24_000, 30_000, 40_000, 60_000],
    [0, 40_000, 60_000, 100_000, 120_000],
];

#[must_use]
fn interpolate_edge(edge: TimeUs, num: i128, den: i128) -> Option<i128> {
    let base = i128::from(edge.0);
    if num >= den {
        return Some(base.checked_mul(num)?.div_euclid(den));
    }
    let column = |row: &[i64; 5], c: i128| -> i128 {
        usize::try_from(c)
            .ok()
            .and_then(|c| row.get(c))
            .map_or(0, |&v| i128::from(v))
    };
    let last = |row: &[i64; 5]| column(row, 4);
    let above = LR2_TABLE.iter().position(|row| base < last(row));
    let lower = LR2_TABLE.get(above.unwrap_or(LR2_TABLE.len()).checked_sub(1)?)?;
    let upper = above.and_then(|s| LR2_TABLE.get(s));
    let (n, d) = match upper {
        Some(upper) => (base - last(lower), last(upper) - last(lower)),
        None => (base, last(lower)),
    };
    let x = |c: i128| -> Option<i128> {
        match upper {
            Some(upper) => d
                .checked_mul(column(lower, c))?
                .checked_add(n.checked_mul(column(upper, c) - column(lower, c))?),
            None => n.checked_mul(column(lower, c)),
        }
    };
    let c = num.checked_mul(4)?.div_euclid(den);
    let r = num * 4 - c * den;
    let (x1, x2) = (x(c)?, x(c + 1)?);
    let top = x1.checked_mul(den)?.checked_add(r.checked_mul(x2 - x1)?)?;
    top.checked_div_euclid(den.checked_mul(d)?)
}

impl WindowPolicy {
    #[must_use]
    pub fn prepare(
        &self,
        tables: &PerLaneClass<LaneTable>,
        rank: Option<JudgeRank>,
    ) -> Option<PerLaneClass<LaneTable>> {
        let (num, den) = match self {
            Self::Thousandths(scale) => (
                i128::from(scale.scale_milli(rank)?),
                i128::from(crate::SCALE_FULL_MILLI),
            ),
            Self::Scaled(scale) => scale.factor(rank),
            Self::Interpolated(scale) => {
                let (num, den) = scale.factor(rank);
                if num <= 0 || den <= 0 {
                    return None;
                }
                return Some(PerLaneClass {
                    keys: interpolated(&tables.keys, num, den)?,
                    scratch: interpolated(&tables.scratch, num, den)?,
                });
            }
        };
        let scaled = |t: &LaneTable| -> Option<LaneTable> {
            Some(LaneTable {
                windows: t.windows.scaled_by(num, den)?,
                ln_end: t.ln_end.scaled_by(num, den)?,
                empty_poor: t.empty_poor,
            })
        };
        Some(PerLaneClass {
            keys: scaled(&tables.keys)?,
            scratch: scaled(&tables.scratch)?,
        })
    }
}

fn interpolated(table: &LaneTable, num: i128, den: i128) -> Option<LaneTable> {
    let clamp = |edge: TimeUs, wider: TimeUs| -> Option<TimeUs> {
        let v = interpolate_edge(edge, num, den)
            .map_or(i128::from(wider.0), |v| v.min(i128::from(wider.0)));
        i64::try_from(v).ok().filter(|v| *v >= 0).map(TimeUs)
    };
    let derive = |table: [Window; 4]| -> Option<[Window; 3]> {
        let [perfect, great, good, bad] = table;
        let side = |pick: fn(&Window) -> TimeUs| -> Option<[TimeUs; 3]> {
            let good = clamp(pick(&good), pick(&bad))?;
            let great = clamp(pick(&great), good)?;
            Some([clamp(pick(&perfect), great)?, great, good])
        };
        let [perfect, great, good] = side(|w| w.early)?;
        let [perfect_late, great_late, good_late] = side(|w| w.late)?;
        let window = |early, late| Window { early, late };
        Some([
            window(perfect, perfect_late),
            window(great, great_late),
            window(good, good_late),
        ])
    };
    let w = &table.windows;
    let [perfect, great, good] = derive([w.perfect, w.great, w.good, w.bad])?;
    let end = &table.ln_end;
    let [end_perfect, end_great, end_good] = derive([end.perfect, end.great, end.good, end.bad])?;
    Some(LaneTable {
        windows: JudgeWindows {
            perfect,
            great,
            good,
            bad: w.bad,
        },
        ln_end: LnEndWindows {
            perfect: end_perfect,
            great: end_great,
            good: end_good,
            bad: end.bad,
        },
        empty_poor: table.empty_poor,
    })
}

#[cfg(test)]
mod tests {
    use bms_model::TimeUs;

    use super::{ScaledRank, WindowPolicy};
    use crate::{JudgeRank, Window, beatoraja_style};

    const MS: i64 = 1_000;

    fn scaled() -> ScaledRank {
        let WindowPolicy::Scaled(s) = beatoraja_style().window_policy else {
            panic!("beatoraja-style scales by percentages");
        };
        s
    }

    #[test]
    fn defexrank_scales_by_its_own_fraction() {
        let s = scaled();
        let preset = beatoraja_style();
        let perfect = |rank| {
            WindowPolicy::Scaled(s)
                .prepare(&preset.tables, rank)
                .map(|t| t.keys.windows.perfect.early)
        };
        assert_eq!(perfect(Some(JudgeRank::Rank(0))), Some(TimeUs(5 * MS)));
        assert_eq!(perfect(Some(JudgeRank::Rank(4))), Some(TimeUs(25 * MS)));
        assert_eq!(perfect(Some(JudgeRank::Rank(5))), Some(TimeUs(15 * MS)));
        assert_eq!(perfect(None), Some(TimeUs(15 * MS)));
        let defex = |milli| perfect(Some(JudgeRank::DefExRankMilli(milli)));
        assert_eq!(defex(1_000), Some(TimeUs(150)));
        assert_eq!(defex(101_000), Some(TimeUs(15_150)));
        assert_eq!(defex(120_500), Some(TimeUs(18_075)));
        assert_eq!(defex(1), Some(TimeUs(0)));
        assert_eq!(defex(0), Some(TimeUs(15 * MS)));
        let tables = beatoraja_style().tables;
        let policy = WindowPolicy::Scaled(s);
        assert!(
            policy
                .prepare(&tables, Some(JudgeRank::DefExRankMilli(i64::MAX)))
                .is_none()
        );
    }

    #[test]
    fn interpolated_windows_at_each_rank() {
        use crate::JudgeRank::{DefExRankMilli, Rank};
        let preset = crate::lr2_style();
        let at = |rank: Option<JudgeRank>| {
            let t = preset.window_policy.prepare(&preset.tables, rank).unwrap();
            assert_eq!(t.keys, t.scratch);
            let w = t.keys.windows;
            for window in [w.perfect, w.great, w.good, w.bad] {
                assert_eq!(window.early, window.late);
            }
            let l = t.keys.ln_end;
            assert_eq!((l.perfect, l.great), (l.good, l.good));
            assert_eq!(l.good.early, l.good.late);
            assert_eq!(l.bad, Window::symmetric(200 * MS));
            assert_eq!(t.keys.empty_poor, preset.tables.keys.empty_poor);
            [
                w.perfect.early,
                w.great.early,
                w.good.early,
                l.good.early,
                w.bad.early,
            ]
            .map(|e| e.0)
        };
        let defex = |n: i64| Some(DefExRankMilli(n));
        for (rank, edges) in [
            (Some(Rank(0)), [8_000, 24_000, 40_000, 40_000, 200_000]),
            (Some(Rank(1)), [15_000, 30_000, 60_000, 60_000, 200_000]),
            (Some(Rank(2)), [18_000, 40_000, 100_000, 100_000, 200_000]),
            (Some(Rank(3)), [21_000, 60_000, 120_000, 120_000, 200_000]),
            (Some(Rank(4)), [18_000, 40_000, 100_000, 100_000, 200_000]),
            (None, [18_000, 40_000, 100_000, 100_000, 200_000]),
            (Some(Rank(5)), [18_000, 40_000, 100_000, 100_000, 200_000]),
            (defex(1_000), [240, 720, 1_200, 1_200, 200_000]),
            (defex(50_000), [11_500, 27_000, 50_000, 50_000, 200_000]),
            (defex(80_000), [16_200, 34_000, 76_000, 76_000, 200_000]),
            (defex(100_000), [18_000, 40_000, 100_000, 100_000, 200_000]),
            (defex(133_000), [20_970, 59_800, 119_800, 119_800, 200_000]),
            (defex(200_000), [31_500, 90_000, 180_000, 180_000, 200_000]),
            (defex(300_000), [47_250, 135_000, 200_000, 200_000, 200_000]),
            (defex(400_000), [63_000, 180_000, 200_000, 200_000, 200_000]),
            (defex(i64::MAX), [200_000; 5]),
        ] {
            assert_eq!(at(rank), edges, "{rank:?}");
        }
    }

    #[test]
    fn interpolation_between_and_beyond_the_rows() {
        let at = |edge: i64, num: i128, den: i128| super::interpolate_edge(TimeUs(edge), num, den);
        assert_eq!(at(40_000, 1, 2), Some(22_307));
        assert_eq!(at(10_000, 3, 4), Some(8_571));
        assert_eq!(at(150_000, 1, 2), Some(75_000));
        assert_eq!(at(150_000, 3, 8), Some(62_500));
        assert_eq!(at(0, 1, 2), Some(0));
        assert_eq!(at(21_000, 99_999, 100_000), Some(20_999));
        assert_eq!(at(21_000, 1, 1), Some(21_000));
        assert_eq!(at(1 << 32, i128::MAX / 2, 1), None);
    }

    #[test]
    fn interpolated_clamp_is_per_side() {
        let mut preset = crate::lr2_style();
        preset.tables.keys.windows.bad.late = TimeUs(150 * MS);
        let t = preset
            .window_policy
            .prepare(&preset.tables, Some(JudgeRank::DefExRankMilli(400_000)))
            .unwrap()
            .keys
            .windows;
        assert_eq!(
            [t.perfect, t.great, t.good].map(|w| (w.early.0, w.late.0)),
            [(63_000, 63_000), (180_000, 150_000), (200_000, 150_000)]
        );
        assert_eq!(t.bad.late, TimeUs(150 * MS));
    }

    #[test]
    fn expanding_widens_perfect_and_great_fourfold_within_bad_and_keeps_the_rest() {
        let preset = beatoraja_style();
        let t = preset.window_policy.prepare(&preset.tables, None).unwrap();
        let e = t.expanded();
        for (before, after) in [(t.keys, e.keys), (t.scratch, e.scratch)] {
            let (b, a) = (before.windows, after.windows);
            assert_eq!(a.perfect.early, TimeUs(4 * b.perfect.early.0));
            assert_eq!(a.perfect.late, TimeUs(4 * b.perfect.late.0));
            assert_eq!(
                a.great.early,
                TimeUs((4 * b.great.early.0).min(b.bad.early.0))
            );
            assert_eq!(a.good.early, b.good.early.max(a.great.early));
            assert_eq!(a.bad, b.bad);
            assert_eq!(after.ln_end, before.ln_end);
            assert_eq!(after.empty_poor, before.empty_poor);
        }
        let k = e.keys.windows;
        assert_eq!(
            [k.perfect, k.great, k.good, k.bad].map(|w| (w.early.0 / MS, w.late.0 / MS)),
            [(60, 60), (165, 180), (165, 180), (165, 210)]
        );
    }

    #[test]
    fn expanded_windows_stay_ordered_and_within_bad_on_each_side() {
        let side = |edge: i64| Window {
            early: TimeUs(edge),
            late: TimeUs(edge * 2 + 1),
        };
        for pg in [0, 1, 30, 50, 100] {
            for gr in [pg, pg + 1, pg + 60] {
                for gd in [gr, gr + 1, gr + 90] {
                    for bd in [gd, gd + 1, gd + 50, gd + 400] {
                        let mut table = beatoraja_style().tables.keys;
                        table.windows.perfect = side(pg);
                        table.windows.great = side(gr);
                        table.windows.good = side(gd);
                        table.windows.bad = side(bd);
                        let w = table.expanded().windows;
                        for pick in [|w: &Window| w.early, |w: &Window| w.late] {
                            let [p, g, d, b] =
                                [w.perfect, w.great, w.good, w.bad].map(|w| pick(&w));
                            assert!(p <= g && g <= d && d <= b, "{pg} {gr} {gd} {bd}: {w:?}");
                            assert_eq!(b, pick(&table.windows.bad));
                            assert!(d >= pick(&table.windows.good));
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn a_scaled_policy_keeps_the_empty_poor_range() {
        let preset = beatoraja_style();
        let range = WindowPolicy::Scaled(scaled())
            .prepare(&preset.tables, Some(JudgeRank::Rank(0)))
            .unwrap()
            .scratch
            .empty_poor;
        assert_eq!(
            (range.ahead, range.behind),
            (TimeUs(500 * MS), TimeUs(160 * MS))
        );
    }
}
