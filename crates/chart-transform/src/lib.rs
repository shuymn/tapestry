#![forbid(unsafe_code)]
#![deny(clippy::float_arithmetic, clippy::float_cmp)]
#![deny(
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss
)]

mod lanes;

use bms_model::Chart;

pub use lanes::LaneOption;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct TransformId {
    pub id: &'static str,
    pub version: u32,
}

pub const PASSTHROUGH: TransformId = TransformId {
    id: "passthrough",
    version: 1,
};

pub trait ChartTransform: Sync {
    fn id(&self) -> TransformId;
    fn apply(&self, chart: Chart, seed: u64) -> Chart;
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Passthrough;

impl ChartTransform for Passthrough {
    fn id(&self) -> TransformId {
        PASSTHROUGH
    }

    fn apply(&self, chart: Chart, _seed: u64) -> Chart {
        chart
    }
}

pub const STREAM_DOMAIN: u64 = 0x6C61_6E65_2D6F_7074;

#[derive(Clone, Copy, Debug)]
pub struct Stream {
    state: u64,
}

impl Stream {
    #[must_use]
    pub const fn new(seed: u64) -> Self {
        Self {
            state: seed ^ STREAM_DOMAIN,
        }
    }

    pub const fn next(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    pub fn below(&mut self, n: u8) -> u8 {
        if n == 0 {
            return 0;
        }
        u8::try_from(self.next() % u64::from(n)).unwrap_or(0)
    }
}

#[cfg(test)]
mod tests;
