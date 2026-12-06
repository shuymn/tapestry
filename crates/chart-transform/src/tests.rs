use bms_parser::Limits;

use super::{STREAM_DOMAIN, Stream};

/// SplitMix64's first outputs from state 0, as published with the
/// generator: the stream at seed `STREAM_DOMAIN` starts from state 0.
#[test]
fn the_stream_is_splitmix64_from_the_seed_xor_the_domain() {
    let mut stream = Stream::new(STREAM_DOMAIN);
    assert_eq!(stream.next(), 0xE220_A839_7B1D_CDAF);
    assert_eq!(stream.next(), 0x6E78_9E6A_A1B9_65F4);
    assert_eq!(stream.next(), 0x06C4_5D18_8009_454F);
}

#[test]
fn the_transform_stream_is_not_the_seed_s_own() {
    // `#RANDOM` draws SplitMix64 from the seed itself: state 0 for seed 0.
    let mut transform = Stream::new(0);
    let mut random = Stream::new(STREAM_DOMAIN);
    assert_ne!(transform.next(), random.next());
}

#[test]
fn a_draw_below_n_is_the_output_modulo_n() {
    let mut a = Stream::new(42);
    let mut b = Stream::new(42);
    for n in 1..=7 {
        assert_eq!(u64::from(a.below(n)), b.next() % u64::from(n));
    }
    // Below 0 draws nothing.
    let mut c = a;
    assert_eq!(a.below(0), 0);
    assert_eq!(a.next(), c.next());
}

const GAMMA: u64 = 0x9E37_79B9_7F4A_7C15;

const CLOSEST_STREAM_OFFSET: u64 = 404_131_644;

fn inverse(odd: u64) -> u64 {
    let mut x = odd;
    for _ in 0..6 {
        x = x.wrapping_mul(2u64.wrapping_sub(odd.wrapping_mul(x)));
    }
    assert_eq!(x.wrapping_mul(odd), 1);
    x
}

fn steps_apart(difference: u64) -> u64 {
    difference.min(difference.wrapping_neg())
}

fn signed_sums(bits: &[u32]) -> Vec<u64> {
    bits.iter().fold(vec![0], |sums, &bit| {
        sums.iter()
            .flat_map(|&sum| [sum.wrapping_add(1 << bit), sum.wrapping_sub(1 << bit)])
            .collect()
    })
}

fn closest_stream_offset() -> u64 {
    let per_step = inverse(GAMMA);
    let bits: Vec<u32> = (0..64)
        .filter(|bit| STREAM_DOMAIN >> bit & 1 == 1)
        .collect();
    let (low, high) = bits.split_at(bits.len() / 2);
    let mut highs: Vec<u64> = signed_sums(high)
        .into_iter()
        .map(|sum| sum.wrapping_neg().wrapping_mul(per_step))
        .collect();
    highs.sort_unstable();
    let (Some(&first), Some(&last)) = (highs.first(), highs.last()) else {
        unreachable!("one sum at least");
    };
    signed_sums(low)
        .into_iter()
        .map(|sum| {
            let steps = sum.wrapping_mul(per_step);
            let at = highs.partition_point(|&high| high < steps);
            [at.checked_sub(1).and_then(|i| highs.get(i)), highs.get(at)]
                .into_iter()
                .flatten()
                .chain([&first, &last])
                .map(|&high| steps_apart(steps.wrapping_sub(high)))
                .min()
                .unwrap_or(u64::MAX)
        })
        .min()
        .unwrap_or(u64::MAX)
}

#[test]
fn the_streams_start_further_apart_than_either_can_draw() {
    assert_eq!(closest_stream_offset(), CLOSEST_STREAM_OFFSET);
    let limits = Limits::default();
    let random_draws = u64::try_from(limits.max_lines).unwrap();
    let transform_draws = u64::try_from(limits.max_objects).unwrap();
    assert!(CLOSEST_STREAM_OFFSET > random_draws.max(transform_draws));
}

#[test]
fn no_seed_starts_the_streams_closer_than_the_closest_offset() {
    let per_step = inverse(GAMMA);
    let mut seeds = Stream::new(7);
    for seed in std::iter::repeat_with(|| seeds.next())
        .take(100_000)
        .chain([0, u64::MAX])
    {
        let offset = (seed ^ STREAM_DOMAIN).wrapping_sub(seed);
        assert!(steps_apart(offset.wrapping_mul(per_step)) >= CLOSEST_STREAM_OFFSET);
    }
}
