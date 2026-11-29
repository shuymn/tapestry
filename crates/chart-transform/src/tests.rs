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
