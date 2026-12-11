use std::ops::RangeInclusive;

pub const DEFAULT_QUEUED_PERIODS: u32 = 2;
pub const RAISED_QUEUED_PERIODS: u32 = 3;
pub const QUEUED_PERIODS: RangeInclusive<u32> = DEFAULT_QUEUED_PERIODS..=RAISED_QUEUED_PERIODS;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct QueueChoice(u32);

impl QueueChoice {
    #[must_use]
    pub const fn new(periods: u32) -> Self {
        Self(periods)
    }

    #[must_use]
    pub const fn periods(self) -> u32 {
        self.0
    }

    pub fn play_ended(&mut self, steady_underruns: u64) -> bool {
        if steady_underruns == 0 || self.0 >= RAISED_QUEUED_PERIODS {
            return false;
        }
        self.0 = RAISED_QUEUED_PERIODS;
        true
    }
}
