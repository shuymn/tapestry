//! Chart transforms: the chart transformation extension point (design.md
//! "Extension Boundaries"), the id a record names a transform by, and the
//! lane options (design.md "Lane Options").
//!
//! A transform changes the resolved chart before evaluation, so the
//! evaluator only sees its output. Each one is a pure function of the chart
//! and a seed: randomness comes from [`Stream`], derived from the seed
//! through a fixed domain constant, so `#RANDOM`, which draws from the seed
//! directly, and a transform never share draws. Nothing here reads a clock,
//! global state or floating point.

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

/// Which transform was applied: its id and the version of its rules. A
/// record stores it as text and a number (`replay::TransformRecord`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct TransformId {
    /// The transform's id.
    pub id: &'static str,
    /// The version of its rules; a change of output bumps it.
    pub version: u32,
}

/// The pass-through's id: the chart is returned unchanged.
pub const PASSTHROUGH: TransformId = TransformId {
    id: "passthrough",
    version: 1,
};

/// The chart transformation extension point: changes the resolved chart
/// before evaluation (the lane options, [`LaneOption`]). Any randomness
/// comes from `seed`, which is recorded. A note moved in time moves its
/// display positions with it, and its anchors name timeline rows at its
/// new time and positions: a transform that moves notes in time builds the
/// timeline rows they need, since rows are never reconstructed from the
/// result. The session validates the output (`Chart::validate` and
/// `Chart::validate_presentation_links`) and refuses a chart that breaks an
/// invariant; play then admits it only if it can be presented at its speed
/// (`Chart::validate_presentation`).
///
/// Called on a load's worker thread, as ingestion is, so a transform is
/// `Sync`.
pub trait ChartTransform: Sync {
    /// Which transform this is.
    fn id(&self) -> TransformId;
    /// The transformed chart.
    fn apply(&self, chart: Chart, seed: u64) -> Chart;
}

/// Returns the chart unchanged.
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

/// The fixed domain constant a transform's stream is derived from the seed
/// with (design.md "Seeds per Attempt"): the ASCII bytes of `lane-opt`.
pub const STREAM_DOMAIN: u64 = 0x6C61_6E65_2D6F_7074;

/// A transform's integer draws: SplitMix64 started at the seed XOR
/// [`STREAM_DOMAIN`], so the `#RANDOM` stream (SplitMix64 started at the
/// seed itself) and this one start a domain constant apart. Our own, so the
/// stream never changes with a dependency.
#[derive(Clone, Copy, Debug)]
pub struct Stream {
    state: u64,
}

impl Stream {
    /// The stream for `seed`.
    #[must_use]
    pub const fn new(seed: u64) -> Self {
        Self {
            state: seed ^ STREAM_DOMAIN,
        }
    }

    /// The next 64-bit output.
    pub const fn next(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// A draw below `n`, as `next() % n`; 0 when `n` is 0, drawing nothing.
    pub fn below(&mut self, n: u8) -> u8 {
        if n == 0 {
            return 0;
        }
        // The remainder is below `n`, so it fits.
        u8::try_from(self.next() % u64::from(n)).unwrap_or(0)
    }
}

#[cfg(test)]
mod tests;
