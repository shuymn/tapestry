use bms_model::{NOTE_BINS, NOTE_CATEGORIES, SCROLL_ONE, SpeedRow, Tempo};

use super::{MAX_PROFILE_BYTES, MAX_ROWS, StoredProfile, decode, encode_parts};

type Bin = [u16; NOTE_CATEGORIES];

fn tempo(units: u128) -> Option<Tempo> {
    Some(Tempo::from_units(units).unwrap())
}

const BPM: u128 = Tempo::UNITS_PER_BPM;
const MAIN: Option<Option<Tempo>> = Some(Some(Tempo::MIN));

fn rows(n: u32) -> Vec<SpeedRow> {
    (0..n)
        .map(|ms| SpeedRow {
            ms,
            tempo: match ms % 10 {
                9 => None,
                k => tempo((150 + u128::from(k % 2)) * BPM),
            },
            scroll: if ms % 3 == 2 {
                SCROLL_ONE / 2
            } else {
                SCROLL_ONE
            },
        })
        .collect()
}

fn round_trip(bins: &[Bin], rows: &[SpeedRow]) -> (usize, StoredProfile) {
    let bytes = encode_parts(MAIN, 7, 1, bins, rows.iter().copied()).unwrap();
    (bytes.len(), decode(&bytes).unwrap())
}

#[test]
fn the_most_rows_round_trip() {
    let bins = [[1, 2, 3, 4, 5, 6, 7]; 3];
    let rows = rows(u32::try_from(MAX_ROWS).unwrap());
    let (_, stored) = round_trip(&bins, &rows);
    assert_eq!(stored.bins, bins);
    assert_eq!(stored.rows.as_deref(), Some(rows.as_slice()));
    assert_eq!(stored.main, MAIN);
}

#[test]
fn a_row_past_the_most_leaves_the_rows_out() {
    let bins = [[1, 2, 3, 4, 5, 6, 7]; 3];
    let (_, stored) = round_trip(&bins, &rows(u32::try_from(MAX_ROWS).unwrap() + 1));
    assert_eq!(stored.bins, bins);
    assert_eq!(stored.rows, None);
    assert_eq!(stored.main, MAIN);
}

#[test]
fn the_fullest_bins_round_trip() {
    let bins = vec![[u16::MAX; NOTE_CATEGORIES]; NOTE_BINS];
    let rows = rows(2);
    let (len, stored) = round_trip(&bins, &rows);
    assert!((10_752..10_800).contains(&len), "{len}");
    assert_eq!(stored.bins, bins);
    assert_eq!(stored.rows.as_deref(), Some(rows.as_slice()));
}

#[test]
fn rows_past_the_byte_bound_are_left_out() {
    let rows: Vec<_> = (0..3_000_u32)
        .map(|ms| SpeedRow {
            ms,
            tempo: tempo(999_999_999_999_999_999_999_999_999 - u128::from(ms) * 2),
            scroll: SCROLL_ONE,
        })
        .collect();
    let bins = [[9; NOTE_CATEGORIES]];
    let (len, stored) = round_trip(&bins, &rows);
    assert!(len < 32, "{len}");
    assert_eq!(stored.bins, bins);
    assert_eq!(stored.rows, None);
}

#[test]
fn the_byte_bound_is_inclusive() {
    let rows: Vec<_> = (0..MAX_ROWS)
        .map(|_| SpeedRow {
            ms: 0,
            tempo: tempo(99 * 10_u128.pow(15)),
            scroll: SCROLL_ONE,
        })
        .collect();
    let zero = vec![[0_u16; NOTE_CATEGORIES]; NOTE_BINS];
    let base = encode_parts(MAIN, 7, 1, &zero, rows.iter().copied())
        .unwrap()
        .len();
    assert!(base < MAX_PROFILE_BYTES, "{base}");
    let widened = |extra: usize| {
        let mut bins = zero.clone();
        for cell in 0..extra {
            bins[cell / NOTE_CATEGORIES][cell % NOTE_CATEGORIES] = 128;
        }
        bins
    };
    let fill = MAX_PROFILE_BYTES - base;
    assert!(fill < NOTE_BINS * NOTE_CATEGORIES, "{fill}");
    assert_eq!(MAX_PROFILE_BYTES, 24_576);
    let bins = widened(fill);
    let bytes = encode_parts(MAIN, 7, 1, &bins, rows.iter().copied()).unwrap();
    assert_eq!(bytes.len(), MAX_PROFILE_BYTES);
    let at_bound = decode(&bytes).unwrap();
    assert_eq!(at_bound.rows.as_deref(), Some(rows.as_slice()));
    let bins = widened(fill + 1);
    let past = decode(&encode_parts(MAIN, 7, 1, &bins, rows.iter().copied()).unwrap()).unwrap();
    assert_eq!(past.rows, None);
    assert_eq!(past.bins, bins);
}

#[test]
fn the_main_tempo_round_trips_exactly() {
    for main in [None, Some(None), Some(tempo(1_805 * BPM / 10))] {
        let bytes = encode_parts(main, 7, 1, &[], rows(2).into_iter()).unwrap();
        assert_eq!(decode(&bytes).unwrap().main, main);
    }
}

#[test]
fn scroll_factors_round_trip() {
    let rows: Vec<_> = [0, -SCROLL_ONE / 4, 3 * SCROLL_ONE, 123_456_789]
        .into_iter()
        .zip(0..)
        .map(|(scroll, ms)| SpeedRow {
            ms,
            tempo: tempo(150 * BPM),
            scroll,
        })
        .collect();
    let (_, stored) = round_trip(&[], &rows);
    assert_eq!(stored.rows, Some(rows));
}

#[test]
fn damaged_blobs_are_refused() {
    let good = encode_parts(MAIN, 7, 1, &[[1; NOTE_CATEGORIES]], rows(3).into_iter()).unwrap();
    assert!(decode(&good).is_some());
    assert_eq!(decode(&good[..good.len() - 1]), None);
    let mut longer = good.clone();
    longer.push(0);
    assert_eq!(decode(&longer), None);
    assert!(decode(&[1, 0, 0, 0, 1, 0, 0]).is_some());
    assert_eq!(decode(&[2, 0, 0, 0, 1, 0, 0]), None);
    assert_eq!(decode(&[1, 2, 0, 0, 1, 0, 0]), None);
    assert_eq!(decode(&[1, 0, 3, 0, 1, 0, 0]), None);
    let mut bins_513 = vec![1, 0, 0, 0, 1, 0x81, 0x04];
    bins_513.extend(vec![0; 513 * NOTE_CATEGORIES]);
    bins_513.push(0);
    assert_eq!(decode(&bins_513), None);
    let mut bins_512 = vec![1, 0, 0, 0, 1, 0x80, 0x04];
    bins_512.extend(vec![0; 512 * NOTE_CATEGORIES]);
    bins_512.push(0);
    assert!(decode(&bins_512).is_some(), "the same blob at 512 reads");
    assert_eq!(decode(&[1, 0, 0, 0, 1, 0, 0x81, 0x20]), None);
    assert_eq!(
        decode(&[1, 0, 0, 0, 1, 1, 0x80, 0x80, 0x04, 0, 0, 0, 0, 0, 0, 0]),
        None
    );
    assert_eq!(decode(&[1, 1, 0, 0, 1, 0, 1]), None);
    assert_eq!(decode(&[1, 0, 0, 0, 1, 0, 1, 0, 1, 1, 36, 1]), None);
    assert_eq!(decode(&[1, 0, 0, 0, 1, 0, 1, 0, 0, 76, 2]), None);
    let mut huge = vec![1, 0, 0];
    huge.extend([0xff; 19]);
    huge.push(0x01);
    assert_eq!(decode(&huge), None);
    assert_eq!(decode(&vec![0; MAX_PROFILE_BYTES + 1]), None);
}

#[test]
fn the_length_round_trips() {
    let bytes = encode_parts(MAIN, 4_200, 1, &[], rows(2).into_iter()).unwrap();
    assert_eq!(decode(&bytes).unwrap().length_ms, 4_200);
}

#[test]
fn a_real_overflow_drops_the_rows_and_a_redundant_one_does_not() {
    let lane = bms_model::Lane::new(1).unwrap();
    let profile = |redundant: bool| {
        let mut b = bms_model::ChartBuilder::new(120_000);
        let mut scroll = Vec::new();
        for k in 0..4_097_i64 {
            let at = bms_model::TimeUs(1_000_000 + k * 1_000);
            let fast = k % 2 == 0;
            b = b.bpm(at, if fast { 240_000 } else { 120_000 });
            if redundant {
                scroll.push((at, if fast { SCROLL_ONE / 2 } else { SCROLL_ONE }));
            }
        }
        let mut chart = b.tap(lane, bms_model::TimeUs(6_000_000)).build().unwrap();
        chart.meta.length = bms_model::ChartSummary::of(&chart).length;
        let points = chart.timeline.points().to_vec();
        let scroll = scroll
            .into_iter()
            .map(|(at, f)| {
                let i = points.iter().position(|p| p.at == at).unwrap();
                (bms_model::TimelineId(u32::try_from(i).unwrap()), f)
            })
            .collect();
        let inputs = bms_model::PreviewInputs {
            timeline: Some(bms_model::PreviewTimeline {
                points,
                stops: Vec::new(),
                scroll,
                initial: chart.timeline.meta().initial,
            }),
            last_shown: None,
        };
        bms_model::ChartProfile::preview(&chart, &[], &inputs)
    };
    let real = profile(false);
    assert!(real.speeds().len() > MAX_ROWS);
    let stored = decode(&super::encode(&real, MAIN).unwrap()).unwrap();
    assert_eq!(stored.rows, None);
    assert_eq!(stored.bins, real.bins());
    let redundant = profile(true);
    assert_eq!(redundant.speeds().len(), 2);
    let stored = decode(&super::encode(&redundant, MAIN).unwrap()).unwrap();
    assert_eq!(
        stored.rows.as_deref(),
        Some(redundant.speeds().to_vec().as_slice())
    );
}
