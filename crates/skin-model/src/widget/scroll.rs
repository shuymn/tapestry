#![deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]

use bms_model::{BEAT, Position};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Gain {
    num: u64,
    den: u64,
}

impl Gain {
    #[cfg(test)]
    pub(crate) const ONE: Self = Self { num: 1, den: 1 };

    #[must_use]
    pub const fn new(num: u64, den: u64) -> Option<Self> {
        // Widened, so neither product overflows.
        let (n, d) = (num as u128, den as u128);
        if n > 0 && d > 0 && 100 * n >= d && n <= 20 * d {
            Some(Self { num, den })
        } else {
            None
        }
    }

    #[must_use]
    pub const fn num(self) -> u64 {
        self.num
    }

    #[must_use]
    pub const fn den(self) -> u64 {
        self.den
    }

    #[must_use]
    pub fn px_per_pos(self, lane_len_px: f64) -> f64 {
        let measure = 4.0 * BEAT as f64;
        self.num as f64 * lane_len_px / (self.den as f64 * measure)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Scale {
    pub at_line: Position,
    pub px_per_pos: f64,
    pub line_y: f64,
}

impl Scale {
    #[must_use]
    pub fn from_gain(at_line: Position, gain: Gain, lane_len_px: f64, line_y: f64) -> Self {
        Self {
            at_line,
            px_per_pos: gain.px_per_pos(lane_len_px),
            line_y,
        }
    }

    #[must_use]
    #[expect(
        clippy::cast_possible_truncation,
        reason = "the original's casts, kept for equal bits"
    )]
    pub fn y(&self, p: Position) -> f32 {
        let ahead = p.minus(self.at_line) as f64;
        (self.line_y - ahead * self.px_per_pos) as f32
    }

    #[must_use]
    #[expect(
        clippy::cast_possible_truncation,
        reason = "the original's casts, kept for equal bits; `as` saturates"
    )]
    pub fn positions(&self, below: f32, above: f32) -> (Position, Position) {
        let units = |px: f32| (f64::from(px) / self.px_per_pos).ceil() as i128;
        (
            Position(self.at_line.0.saturating_sub(units(below))),
            Position(self.at_line.0.saturating_add(units(above))),
        )
    }
}
