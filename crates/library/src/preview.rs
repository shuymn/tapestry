use bms_model::{ChartInfo, ChartProfile, HeaderValue, JudgmentHeader, Tempo};
use rules::HeaderPolicy;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ChartInfoView {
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

fn shown_int(v: i128) -> i32 {
    i32::try_from(v).unwrap_or(if v < 0 { i32::MIN } else { i32::MAX })
}

fn shown_mean(notes: u64, seconds: u32) -> (i32, i32) {
    let (n, s) = (i128::from(notes), i128::from(seconds));
    if s == 0 {
        return (0, 0);
    }
    (shown_int(n / s), shown_int(n * 100 / s % 100))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GaugeTotal {
    numerator: i128,
    denominator: i128,
}

impl GaugeTotal {
    #[must_use]
    pub fn of(headers: &[JudgmentHeader], notes: u32) -> Self {
        if let Some(units) = HeaderPolicy::DefExRankFirst
            .total_header(headers)
            .and_then(HeaderValue::number)
            .filter(|&v| v > 0)
        {
            return Self {
                numerator: units,
                denominator: HeaderValue::ONE,
            };
        }
        let n = i128::from(notes);
        let (curve, over) = (7_605 * n, 10 * n + 6_500);
        if curve >= 260 * over {
            Self {
                numerator: curve,
                denominator: over,
            }
        } else {
            Self {
                numerator: 260,
                denominator: 1,
            }
        }
    }

    #[must_use]
    pub fn whole(self) -> i32 {
        shown_int(self.numerator / self.denominator)
    }

    #[must_use]
    pub fn border_start(self, notes: u32) -> i64 {
        let n = i128::from(notes);
        let a = 100 * n * self.denominator;
        let floor = a / self.numerator;
        let ceil = floor + i128::from(a % self.numerator != 0);
        let start = if ceil <= n { n - ceil } else { n - floor };
        i64::try_from(start).unwrap_or(i64::MIN)
    }
}

impl ChartInfoView {
    #[must_use]
    pub fn of(
        profile: &ChartProfile,
        headers: &[JudgmentHeader],
        main: Option<Option<Tempo>>,
    ) -> Self {
        let info = ChartInfo::analyze(profile, |notes| {
            GaugeTotal::of(headers, notes).border_start(notes)
        });
        let count = |n: u32| i32::try_from(n).unwrap_or(i32::MAX);
        let (density_end, density_end_hundredths) = shown_mean(info.end_notes, info.end_seconds);
        let (density_average, density_average_hundredths) =
            shown_mean(info.average_notes, info.average_seconds);
        let one = Tempo::UNITS_PER_BPM;
        Self {
            key_taps: count(info.key_taps),
            key_longs: count(info.key_longs),
            scratch_taps: count(info.scratch_taps),
            scratch_longs: count(info.scratch_longs),
            density_peak: i32::try_from(info.peak).unwrap_or(i32::MAX),
            density_end,
            density_end_hundredths,
            density_average,
            density_average_hundredths,
            total: GaugeTotal::of(headers, info.notes).whole(),
            main_bpm: main
                .map(|m| m.map_or(0, |t| i32::try_from(t.units() / one).unwrap_or(i32::MAX))),
        }
    }
}

#[cfg(test)]
mod tests;
