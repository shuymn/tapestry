//! The lane options against design.md "Lane Options": each option's
//! mapping, S-RANDOM's draws, determinism and validity, on hand-made and
//! generated charts.

use std::collections::{BTreeMap, BTreeSet};

use bms_model::{Chart, ChartBuilder, LANE_COUNT, Lane, Note, NoteKind, SoundId, SoundRef, TimeUs};
use chart_transform::{ChartTransform, LaneOption, PASSTHROUGH, Stream, TransformId};
use proptest::prelude::*;

const MS: i64 = 1_000;

fn lane(n: u8) -> Lane {
    Lane::new(n).unwrap()
}

/// Gives every note a sound of its own, `SoundId` in chart order lane by
/// lane, so a test can tell where each note went.
fn tagged(mut chart: Chart) -> Chart {
    for (next, note) in (0_u16..).zip(chart.lanes.iter_mut().flatten()) {
        note.sound = Some(SoundId(next));
        chart.sounds.push(SoundRef {
            name: format!("{next}.wav"),
            path: None,
        });
    }
    chart
}

/// The source lane of every tagged note of `chart`, by its sound.
fn origins(chart: &Chart) -> BTreeMap<u16, (usize, Note)> {
    let mut out = BTreeMap::new();
    for (index, notes) in chart.lanes.iter().enumerate() {
        for note in notes {
            out.insert(note.sound.unwrap().0, (index, *note));
        }
    }
    out
}

/// Where each source lane's notes went, for a whole-chart option; `None`
/// when one lane's notes were split between lanes.
fn lane_map(before: &Chart, after: &Chart) -> Option<[usize; LANE_COUNT]> {
    let from = origins(before);
    let to = origins(after);
    let mut map = [usize::MAX; LANE_COUNT];
    for (sound, (src, note)) in &from {
        let (dest, moved) = to[sound];
        assert_eq!(*note, moved, "a note changed beyond its lane");
        if map[*src] == usize::MAX {
            map[*src] = dest;
        } else if map[*src] != dest {
            return None;
        }
    }
    Some(map)
}

/// A tap on every lane at its own time, and one more on each key a
/// measure later, so each lane has notes.
fn one_per_lane() -> Chart {
    let mut b = ChartBuilder::new(120_000);
    for n in 0..8_u8 {
        b = b
            .tap(lane(n), TimeUs(i64::from(n) * 100 * MS))
            .tap(lane(n), TimeUs(2_000 * MS + i64::from(n) * 100 * MS));
    }
    tagged(b.build().unwrap())
}

fn assert_valid(chart: &Chart) {
    chart.validate().unwrap();
    chart.validate_presentation_links().unwrap();
}

#[test]
fn each_option_has_its_id_at_version_1() {
    let ids: Vec<TransformId> = LaneOption::ALL.iter().map(ChartTransform::id).collect();
    let names: Vec<_> = ids.iter().map(|i| (i.id, i.version)).collect();
    assert_eq!(
        names,
        [
            ("passthrough", 1),
            ("mirror", 1),
            ("random", 1),
            ("r-random", 1),
            ("s-random", 1),
        ]
    );
    assert_eq!(LaneOption::Off.id(), PASSTHROUGH);
    for option in LaneOption::ALL {
        let id = option.id();
        assert_eq!(LaneOption::of(id.id, id.version), Some(option));
        assert_eq!(LaneOption::of(id.id, id.version + 1), None);
        assert_eq!(LaneOption::of(id.id, 0), None);
    }
    assert_eq!(LaneOption::of("flip", 1), None);
    assert_eq!(LaneOption::of("MIRROR", 1), None);
}

#[test]
fn off_returns_the_chart_unchanged() {
    let chart = one_per_lane();
    assert_eq!(LaneOption::Off.apply(chart.clone(), 7), chart);
}

#[test]
fn mirror_sends_key_k_to_key_8_minus_k() {
    let chart = one_per_lane();
    for seed in [0, 1, u64::MAX] {
        let out = LaneOption::Mirror.apply(chart.clone(), seed);
        assert_eq!(lane_map(&chart, &out), Some([0, 7, 6, 5, 4, 3, 2, 1]));
        assert_valid(&out);
    }
}

/// The mapping a whole-chart option drew for `seed`.
fn drawn(option: LaneOption, seed: u64) -> [usize; LANE_COUNT] {
    let chart = one_per_lane();
    let out = option.apply(chart.clone(), seed);
    assert_valid(&out);
    assert_eq!(out.timeline, chart.timeline, "the rows are kept");
    lane_map(&chart, &out).expect("one lane's notes stay together")
}

#[test]
fn random_is_one_permutation_of_the_keys_for_the_chart() {
    let mut seen = BTreeSet::new();
    for seed in 0..200 {
        let map = drawn(LaneOption::Random, seed);
        assert_eq!(map[0], 0, "the scratch stays");
        let keys: BTreeSet<usize> = map[1..].iter().copied().collect();
        assert_eq!(keys, (1..=7).collect(), "a permutation of keys 1-7");
        assert_eq!(map, drawn(LaneOption::Random, seed), "fixed by the seed");
        seen.insert(map);
    }
    assert!(seen.len() > 150, "{} permutations in 200 seeds", seen.len());
}

#[test]
fn r_random_rotates_the_keys_by_1_to_6() {
    let mut shifts = BTreeSet::new();
    for seed in 0..200 {
        let map = drawn(LaneOption::RRandom, seed);
        assert_eq!(map[0], 0, "the scratch stays");
        let shift = (map[1] + 7 - 1) % 7;
        assert!((1..=6).contains(&shift), "seed {seed}: shift {shift}");
        for (k, &dest) in map.iter().enumerate().skip(1) {
            assert_eq!(dest, (k - 1 + shift) % 7 + 1, "seed {seed}");
        }
        shifts.insert(shift);
    }
    assert_eq!(shifts, (1..=6).collect(), "every rotation is drawn");
}

#[test]
fn drawn_sources_name_each_key_s_source_under_a_whole_chart_draw() {
    for option in [LaneOption::Random, LaneOption::RRandom] {
        for seed in 0..200 {
            let map = drawn(option, seed);
            let mut expected = [0; 7];
            for (source, &key) in map.iter().enumerate().skip(1) {
                expected[key - 1] = u8::try_from(source).unwrap();
            }
            assert_eq!(
                option.drawn_sources(seed),
                Some(expected),
                "{option:?} {seed}"
            );
        }
    }
    for option in [LaneOption::Off, LaneOption::Mirror, LaneOption::SRandom] {
        assert_eq!(option.drawn_sources(3), None, "{option:?}");
    }
}

/// The keys S-RANDOM gives a row whose source keys `sources` (in
/// increasing order) each draw, none held, under the stream for `seed`:
/// the spec's draw order, independent of the implementation's.
fn spec_draws(seed: u64, sources: &[u8], held: &[u8]) -> Vec<u8> {
    let mut stream = Stream::new(seed);
    let mut taken: Vec<u8> = held.to_vec();
    sources
        .iter()
        .map(|_| {
            let free: Vec<u8> = (1..=7).filter(|k| !taken.contains(k)).collect();
            let key = free[usize::from(stream.below(u8::try_from(free.len()).unwrap()))];
            taken.push(key);
            key
        })
        .collect()
}

#[test]
fn s_random_draws_each_row_s_source_keys_in_increasing_order() {
    // One row: taps on keys 7, 2 and 5 and the scratch.
    let chart = tagged(
        ChartBuilder::new(120_000)
            .tap(lane(7), TimeUs(500 * MS))
            .tap(lane(2), TimeUs(500 * MS))
            .tap(lane(5), TimeUs(500 * MS))
            .tap(lane(0), TimeUs(500 * MS))
            .build()
            .unwrap(),
    );
    for seed in [0, 1, 99, u64::MAX] {
        let out = LaneOption::SRandom.apply(chart.clone(), seed);
        let map = lane_map(&chart, &out).unwrap();
        let expected = spec_draws(seed, &[2, 5, 7], &[]);
        assert_eq!(
            [map[2], map[5], map[7]].map(|k| u8::try_from(k).unwrap()),
            [expected[0], expected[1], expected[2]],
            "seed {seed}"
        );
        assert_eq!(map[0], 0);
        assert_valid(&out);
    }
}

#[test]
fn s_random_keeps_a_held_key_for_the_long_note_s_source_and_skips_it_for_others() {
    // Key 1 holds a long note from 0 to 1 s; at 1 s key 1 has a mine under
    // the end and a tap, and keys 3 and 4 have taps; at 0.5 s key 2 taps.
    let chart = tagged(
        ChartBuilder::new(120_000)
            .long(lane(1), TimeUs(0), TimeUs(1_000 * MS))
            .mine(lane(1), TimeUs(1_000 * MS), 5)
            .tap(lane(1), TimeUs(1_000 * MS))
            .tap(lane(2), TimeUs(500 * MS))
            .tap(lane(3), TimeUs(1_000 * MS))
            .tap(lane(4), TimeUs(1_000 * MS))
            .build()
            .unwrap(),
    );
    for seed in 0..64 {
        let out = LaneOption::SRandom.apply(chart.clone(), seed);
        assert_valid(&out);
        let to = origins(&out);
        let dest = |sound: u16| to[&sound].0;
        // Sounds in chart order: key 1's long note, mine, tap; key 2; 3; 4.
        let held = dest(0);
        assert_eq!(dest(1), held, "the mine under the end, seed {seed}");
        assert_eq!(dest(2), held, "the tap at the end's row, seed {seed}");
        // The row at 0.5 s: key 2 draws among the keys the long note does
        // not hold.
        let mut stream = Stream::new(seed);
        let first = spec_draws(seed, &[1], &[]);
        assert_eq!(held, usize::from(first[0]));
        stream.below(7);
        let free: Vec<u8> = (1..=7).filter(|&k| usize::from(k) != held).collect();
        let key2 = free[usize::from(stream.below(6))];
        assert_eq!(dest(3), usize::from(key2), "seed {seed}");
        // The row at 1 s: keys 3 and 4 draw around the held key.
        let free: Vec<u8> = (1..=7).filter(|&k| usize::from(k) != held).collect();
        let key3 = free[usize::from(stream.below(6))];
        let free: Vec<u8> = free.into_iter().filter(|&k| k != key3).collect();
        let key4 = free[usize::from(stream.below(5))];
        assert_eq!(
            (dest(4), dest(5)),
            (usize::from(key3), usize::from(key4)),
            "seed {seed}"
        );
    }
}

#[test]
fn every_option_is_fixed_by_its_seed_and_varies_with_it() {
    let chart = dense(&[
        (0, 9),
        (1, 3),
        (2, 8),
        (3, 1),
        (4, 6),
        (5, 2),
        (6, 7),
        (7, 4),
    ]);
    for option in [LaneOption::Random, LaneOption::RRandom, LaneOption::SRandom] {
        let mut outputs = BTreeSet::new();
        for seed in 0..32 {
            let out = option.apply(chart.clone(), seed);
            assert_eq!(out, option.apply(chart.clone(), seed), "{option:?}");
            outputs.insert(format!("{:?}", out.lanes));
        }
        assert!(outputs.len() > 4, "{option:?}: {} layouts", outputs.len());
    }
}

/// Taps on every key at each of `rows` times, lane `n` skipping times
/// whose index is a multiple of its divisor.
fn dense(divisors: &[(u8, i64)]) -> Chart {
    let mut b = ChartBuilder::new(150_000);
    for t in 0..40_i64 {
        for &(n, d) in divisors {
            if t % d != 0 {
                b = b.tap(lane(n), TimeUs(t * 125 * MS));
            }
        }
    }
    tagged(b.build().unwrap())
}

/// One generated object on a lane: the gap after the previous object's
/// end in steps of 125 ms, and its kind (0 tap, 1 mine, else a long note
/// of `kind - 2` steps).
type Object = (i64, u8);

fn chart_of(lanes: &[Vec<Object>]) -> Chart {
    let mut b = ChartBuilder::new(120_000);
    for (n, objects) in lanes.iter().enumerate() {
        let l = lane(u8::try_from(n).unwrap());
        let mut at = 0;
        for &(gap, kind) in objects {
            at += gap * 125 * MS;
            b = match kind {
                0 => b.tap(l, TimeUs(at)),
                1 => b.mine(l, TimeUs(at), 3),
                len => {
                    let end = at + i64::from(len - 2) * 125 * MS;
                    let b = b.long(l, TimeUs(at), TimeUs(end));
                    at = end;
                    b
                }
            };
        }
    }
    tagged(b.build().unwrap())
}

fn objects() -> impl Strategy<Value = Vec<Vec<Object>>> {
    proptest::collection::vec(
        proptest::collection::vec((0_i64..4, 0_u8..8), 0..12),
        LANE_COUNT,
    )
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    /// Every option keeps every note with its times, positions and rows,
    /// leaves the scratch alone and the timeline untouched, and passes
    /// validation; a whole-chart option moves each key's notes together.
    #[test]
    fn every_option_only_moves_notes_between_keys(lanes in objects(), seed: u64) {
        let chart = chart_of(&lanes);
        for option in LaneOption::ALL {
            let out = option.apply(chart.clone(), seed);
            assert_valid(&out);
            prop_assert_eq!(&out.lanes[0], &chart.lanes[0]);
            prop_assert_eq!(&out.timeline, &chart.timeline);
            prop_assert_eq!(&out.bar_lines, &chart.bar_lines);
            let from = origins(&chart);
            let to = origins(&out);
            prop_assert_eq!(from.len(), to.len());
            for (sound, (_, note)) in &from {
                prop_assert_eq!(*note, to[sound].1);
            }
            if option != LaneOption::SRandom {
                prop_assert!(lane_map(&chart, &out).is_some(), "{:?}", option);
            }
            prop_assert_eq!(out, option.apply(chart.clone(), seed));
        }
    }

    /// S-RANDOM: at each row a source key's notes share one key, no two
    /// source keys share one, a long note's key is held from its head's row
    /// through its end's row (its source's notes at the end's row on it,
    /// no other source's), and each key's notes are in order.
    #[test]
    fn s_random_honours_holds_and_never_collides(lanes in objects(), seed: u64) {
        let chart = chart_of(&lanes);
        let out = LaneOption::SRandom.apply(chart.clone(), seed);
        assert_valid(&out);
        let to = origins(&out);
        // (row, source key) -> destination key.
        let mut cells: BTreeMap<(u32, usize), usize> = BTreeMap::new();
        for (sound, (src, note)) in origins(&chart) {
            if src == 0 {
                continue;
            }
            let dest = to[&sound].0;
            prop_assert!(dest != 0, "a key's note reached the scratch");
            let row = note.anchors.head.0;
            let prior = cells.insert((row, src), dest);
            prop_assert!(prior.is_none_or(|p| p == dest), "row {} key {} split", row, src);
        }
        for (&(row, src), &dest) in &cells {
            for (&(r, s), &d) in &cells {
                if r == row && s != src {
                    prop_assert!(d != dest, "row {}: keys {} and {} collide", row, src, s);
                }
            }
        }
        // Holds: from the row after its head's through its end's, only its
        // own source's notes sit on a long note's key.
        for (sound, (src, note)) in origins(&chart) {
            if src == 0 || !matches!(note.kind, NoteKind::Long { .. }) {
                continue;
            }
            let key = to[&sound].0;
            let (head, end) = (note.anchors.head.0, note.anchors.end.0);
            for (&(r, s), &d) in &cells {
                if r > head && r <= end {
                    if s == src {
                        prop_assert_eq!(d, key, "row {}: its own source left the held key", r);
                    } else {
                        prop_assert!(d != key, "row {}: key {} took a held key", r, s);
                    }
                }
            }
        }
    }
}
