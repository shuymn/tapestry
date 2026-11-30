//! Where each attempt's seed comes from (design.md "Seeds per Attempt"):
//! a source the session is given, asked once per full play, at the choice
//! and at each retry, before its chart is resolved.

use std::collections::hash_map::RandomState;
use std::hash::{BuildHasher as _, Hasher as _};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};

/// Gives the seeds of a session's attempts.
pub trait SeedSource: Send {
    /// The next attempt's seed.
    fn take(&mut self) -> u64;
}

/// The run's generator: SplitMix64 keyed once per process from the
/// operating system's randomness (the standard library's random hasher
/// keys, as record ids are named), shared by every chart of the run.
#[derive(Clone, Copy, Debug, Default)]
pub struct RunSeeds;

/// SplitMix64's increment.
const GOLDEN: u64 = 0x9E37_79B9_7F4A_7C15;

/// SplitMix64's output of state `z`.
const fn mix(mut z: u64) -> u64 {
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

impl SeedSource for RunSeeds {
    fn take(&mut self) -> u64 {
        static KEY: OnceLock<u64> = OnceLock::new();
        static TAKEN: AtomicU64 = AtomicU64::new(0);
        let key = *KEY.get_or_init(|| {
            let mut h = RandomState::new().build_hasher();
            h.write_u32(std::process::id());
            h.finish()
        });
        let n = TAKEN.fetch_add(1, Ordering::Relaxed).wrapping_add(1);
        mix(key.wrapping_add(n.wrapping_mul(GOLDEN)))
    }
}

/// A fixed sequence, for a development scenario and tests: `first`, then
/// each seed one more than the last.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FixedSeeds {
    next: u64,
}

impl FixedSeeds {
    /// The sequence from `first`.
    #[must_use]
    pub const fn new(first: u64) -> Self {
        Self { next: first }
    }
}

impl SeedSource for FixedSeeds {
    fn take(&mut self) -> u64 {
        let seed = self.next;
        self.next = seed.wrapping_add(1);
        seed
    }
}

#[cfg(test)]
mod tests {
    use super::{FixedSeeds, RunSeeds, SeedSource};

    #[test]
    fn a_fixed_sequence_counts_up_from_its_first() {
        let mut s = FixedSeeds::new(u64::MAX - 1);
        assert_eq!([s.take(), s.take(), s.take()], [u64::MAX - 1, u64::MAX, 0]);
    }

    /// The run's generator never repeats a seed within the run, from any
    /// handle: one shared stream.
    #[test]
    fn the_runs_seeds_differ_across_handles() {
        let mut a = RunSeeds;
        let mut b = RunSeeds;
        let seeds: Vec<u64> = (0..64)
            .map(|i| if i % 2 == 0 { a.take() } else { b.take() })
            .collect();
        let mut sorted = seeds.clone();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(sorted.len(), seeds.len());
    }
}
