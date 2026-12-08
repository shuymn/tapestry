use crate::ChartProfile;
use crate::profile::{
    KEY_LONG_HEAD, KEY_TAP, MINE, NOTE_CATEGORIES, SCRATCH_LONG_HEAD, SCRATCH_TAP,
};

pub const END_WINDOW_SECONDS: u32 = 5;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ChartInfo {
    pub key_taps: u32,
    pub key_longs: u32,
    pub scratch_taps: u32,
    pub scratch_longs: u32,
    pub notes: u32,
    pub peak: u64,
    pub average_notes: u64,
    pub average_seconds: u32,
    pub border_second: u32,
    pub end_notes: u64,
    pub end_seconds: u32,
}

fn notes_of(second: &[u32; NOTE_CATEGORIES]) -> u64 {
    second
        .iter()
        .enumerate()
        .filter(|&(c, _)| c != MINE)
        .map(|(_, &n)| u64::from(n))
        .sum()
}

fn counted_of(second: &[u32; NOTE_CATEGORIES]) -> u64 {
    [SCRATCH_LONG_HEAD, SCRATCH_TAP, KEY_LONG_HEAD, KEY_TAP, MINE]
        .iter()
        .filter_map(|&c| second.get(c))
        .map(|&n| u64::from(n))
        .sum()
}

fn total_of(seconds: &[[u32; NOTE_CATEGORIES]], c: usize) -> u32 {
    let sum: u64 = seconds
        .iter()
        .filter_map(|s| s.get(c))
        .map(|&n| u64::from(n))
        .sum();
    u32::try_from(sum).unwrap_or(u32::MAX)
}

impl ChartInfo {
    #[must_use]
    pub fn analyze(profile: &ChartProfile, border_start: impl FnOnce(u32) -> i64) -> Self {
        let seconds = profile.seconds();
        let key_taps = total_of(seconds, KEY_TAP);
        let key_longs = total_of(seconds, KEY_LONG_HEAD);
        let scratch_taps = total_of(seconds, SCRATCH_TAP);
        let scratch_longs = total_of(seconds, SCRATCH_LONG_HEAD);
        let notes = [key_taps, key_longs, scratch_taps, scratch_longs]
            .into_iter()
            .fold(0_u32, u32::saturating_add);

        let len = u64::try_from(seconds.len()).unwrap_or(u64::MAX).max(1);
        let floor = u64::from(notes) / len / 4;
        let (mut peak, mut average_notes, mut average_seconds) = (0_u64, 0_u64, 0_u32);
        for s in seconds {
            let n = notes_of(s);
            peak = peak.max(n);
            if n >= floor {
                average_notes += n;
                average_seconds = average_seconds.saturating_add(1);
            }
        }

        let mut remaining = border_start(notes);
        let mut border_second = 0_usize;
        for (i, s) in seconds.iter().enumerate() {
            let counted = i64::try_from(counted_of(s)).unwrap_or(i64::MAX);
            if remaining >= 1 && remaining <= counted {
                border_second = i;
                break;
            }
            remaining = remaining.saturating_sub(counted);
        }

        let width = seconds
            .len()
            .saturating_sub(border_second)
            .saturating_sub(1)
            .min(END_WINDOW_SECONDS as usize);
        let end_notes = if width == 0 {
            0
        } else {
            let last = seconds.len().saturating_sub(1);
            let tail = seconds.get(border_second..last).unwrap_or_default();
            let windows = tail.windows(width);
            windows
                .map(|w| w.iter().map(notes_of).sum::<u64>())
                .max()
                .unwrap_or(0)
        };
        Self {
            key_taps,
            key_longs,
            scratch_taps,
            scratch_longs,
            notes,
            peak,
            average_notes,
            average_seconds,
            border_second: u32::try_from(border_second).unwrap_or(u32::MAX),
            end_notes,
            end_seconds: u32::try_from(width).unwrap_or(0),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::ChartInfo;
    use crate::{Chart, ChartBuilder, ChartProfile, ChartSummary, Lane, TimeUs};

    const SECOND: i64 = 1_000_000;

    fn lane(i: u8) -> Lane {
        Lane::new(i).unwrap()
    }

    fn taps(taps: &[u32]) -> ChartBuilder {
        let mut b = ChartBuilder::new(150_000);
        for (s, &n) in taps.iter().enumerate() {
            let s = i64::try_from(s).unwrap();
            for j in 0..i64::from(n) {
                let key = lane(1 + u8::try_from(j % 7).unwrap());
                b = b.tap(key, TimeUs(s * SECOND + (j / 7) * 100));
            }
        }
        b
    }

    fn profile(b: ChartBuilder) -> ChartProfile {
        let mut chart: Chart = b.build().unwrap();
        chart.meta.length = ChartSummary::of(&chart).length;
        ChartProfile::of(&chart, &[])
    }

    fn info(b: ChartBuilder, n: u32, start: i64) -> ChartInfo {
        ChartInfo::analyze(&profile(b), |notes| {
            assert_eq!(notes, n);
            start
        })
    }

    #[test]
    fn a_base_chart() {
        let i = info(taps(&[5, 13, 11, 10]), 39, 19);
        assert_eq!((i.key_taps, i.notes, i.peak), (39, 39, 13));
        assert_eq!((i.average_notes, i.average_seconds), (39, 4));
        assert_eq!(i.border_second, 2);
        assert_eq!((i.end_notes, i.end_seconds), (21, 2));
    }

    #[test]
    fn the_average_floor_is_an_integer_division() {
        let i = info(taps(&[10, 0, 8, 1]), 19, 0);
        assert_eq!((i.average_notes, i.average_seconds), (19, 5));
    }

    #[test]
    fn mines_are_not_notes() {
        let b = taps(&[4, 2])
            .mine(lane(5), TimeUs(500_000), 1)
            .mine(lane(6), TimeUs(500_000), 1)
            .mine(lane(7), TimeUs(500_000), 1);
        let i = info(b, 6, 0);
        assert_eq!(i.peak, 4);
        assert_eq!((i.average_notes, i.average_seconds), (6, 3));
    }

    #[test]
    fn mines_count_down_the_border() {
        let b = taps(&[2, 5])
            .mine(lane(5), TimeUs(500_000), 1)
            .mine(lane(6), TimeUs(500_000), 1)
            .mine(lane(7), TimeUs(500_000), 1);
        assert_eq!(info(b, 7, 4).border_second, 0);
    }

    #[test]
    fn long_bodies_count_every_second() {
        let b = taps(&[3]).long(lane(7), TimeUs(500_000), TimeUs(2_500_000));
        let i = info(b, 4, 0);
        assert_eq!((i.key_taps, i.key_longs), (3, 1));
        assert_eq!(i.peak, 4);
        assert_eq!((i.average_notes, i.average_seconds), (6, 4));
    }

    #[test]
    fn the_end_window_moves_up_to_the_last_full_start() {
        let i = info(taps(&[1, 1, 1, 1, 1, 1, 1, 10, 10, 10, 10, 10]), 57, 0);
        assert_eq!(i.border_second, 0);
        assert_eq!((i.end_notes, i.end_seconds), (50, 5));
    }

    #[test]
    fn the_border_start_picks_the_window() {
        let seconds = [213, 1, 50, 50, 31];
        let i = info(taps(&seconds), 345, 214);
        assert_eq!(i.border_second, 1);
        assert_eq!((i.end_notes, i.end_seconds), (132, 4));
        let i = info(taps(&seconds), 345, 213);
        assert_eq!(i.border_second, 0);
        assert_eq!((i.end_notes, i.end_seconds), (345, 5));
    }

    #[test]
    fn an_unreached_border_is_second_zero() {
        for start in [0, -5, 40] {
            assert_eq!(info(taps(&[5, 13, 11, 10]), 39, start).border_second, 0);
        }
    }

    #[test]
    fn the_end_window_narrows_at_the_end() {
        let i = info(taps(&[0, 0, 10]), 10, 1);
        assert_eq!(i.border_second, 2);
        assert_eq!((i.end_notes, i.end_seconds), (10, 1));
    }

    #[test]
    fn counts_by_kind() {
        let mut b = taps(&[20]);
        for k in 0..4 {
            b = b.tap(Lane::SCRATCH, TimeUs(1_000_000 + k * 10_000));
        }
        b = b.long(Lane::SCRATCH, TimeUs(1_100_000), TimeUs(1_200_000));
        for k in 0..3 {
            b = b.long(lane(1 + k), TimeUs(2_000_000), TimeUs(2_100_000));
        }
        b = b
            .mine(lane(5), TimeUs(2_000_000), 1)
            .mine(lane(6), TimeUs(2_000_000), 1);
        let i = info(b, 28, 0);
        assert_eq!(
            (i.key_taps, i.key_longs, i.scratch_taps, i.scratch_longs),
            (20, 3, 4, 1)
        );
    }

    #[test]
    fn a_second_is_not_saturated() {
        let i = info(taps(&[70_000]), 70_000, 0);
        assert_eq!(i.peak, 70_000);
    }
}
