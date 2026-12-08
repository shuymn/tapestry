#![deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]

use bms_model::TimeUs;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct QpcFrequency(i64);

impl QpcFrequency {
    #[must_use]
    pub const fn new(hz: i64) -> Option<Self> {
        if hz > 0 { Some(Self(hz)) } else { None }
    }

    #[must_use]
    pub const fn hz(self) -> i64 {
        self.0
    }
}

#[must_use]
pub fn qpc_to_us(ticks: i64, origin: i64, freq: QpcFrequency) -> TimeUs {
    let elapsed = i128::from(ticks) - i128::from(origin);
    let us = (elapsed * 1_000_000).div_euclid(i128::from(freq.0));
    let saturated = if us < 0 { i64::MIN } else { i64::MAX };
    TimeUs(i64::try_from(us).unwrap_or(saturated))
}

pub const WAKE_HISTOGRAM_LIMIT: u64 = 20_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Percentile {
    Empty,
    At(u64),
    Above,
}

#[derive(Clone, Debug)]
pub struct WakeHistogram {
    buckets: Box<[u64]>,
    count: u64,
    max: u64,
}

impl Default for WakeHistogram {
    fn default() -> Self {
        Self::new()
    }
}

impl WakeHistogram {
    #[must_use]
    pub fn new() -> Self {
        Self {
            buckets: vec![0; WAKE_HISTOGRAM_LIMIT as usize + 1].into_boxed_slice(),
            count: 0,
            max: 0,
        }
    }

    pub fn record(&mut self, interval_us: u64) {
        if let Some(b) = usize::try_from(interval_us)
            .ok()
            .and_then(|i| self.buckets.get_mut(i))
        {
            *b += 1;
        }
        self.count += 1;
        self.max = self.max.max(interval_us);
    }

    #[must_use]
    pub const fn count(&self) -> u64 {
        self.count
    }

    #[must_use]
    pub const fn max(&self) -> u64 {
        self.max
    }

    #[must_use]
    pub fn p99(&self) -> Percentile {
        if self.count == 0 {
            return Percentile::Empty;
        }
        let rank = (u128::from(self.count) * 99).div_ceil(100);
        let mut seen = 0u128;
        for (us, &n) in self.buckets.iter().enumerate() {
            seen += u128::from(n);
            if seen >= rank {
                return Percentile::At(us as u64);
            }
        }
        Percentile::Above
    }
}
