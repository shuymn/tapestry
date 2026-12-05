//! The lane options (design.md "Lane Options"): which key each note sits
//! on. The scratch lane never moves, a long note's head and end stay on one
//! key, and every note keeps its times, positions and timeline rows, so the
//! rows' identity is kept and the output passes `Chart::validate` whenever
//! the input passes it with its links (`Chart::validate_presentation_links`).

use bms_model::{Chart, LANE_COUNT, Note, NoteKind};

use crate::{ChartTransform, PASSTHROUGH, Stream, TransformId};

/// The number of keys, lanes 1 to 7.
const KEYS: u8 = 7;

/// A lane option, by the record's id for it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LaneOption {
    /// The chart as written: the pass-through.
    Off,
    /// Key k goes to key 8 − k.
    Mirror,
    /// One permutation of the seven keys for the whole chart.
    Random,
    /// The seven keys rotated by 1 to 6 in either direction, for the whole
    /// chart.
    RRandom,
    /// Each timeline row's notes take keys drawn afresh.
    SRandom,
}

impl LaneOption {
    /// Every option, OFF first.
    pub const ALL: [Self; 5] = [
        Self::Off,
        Self::Mirror,
        Self::Random,
        Self::RRandom,
        Self::SRandom,
    ];

    /// The option's id and the version of its rules.
    #[must_use]
    pub const fn transform_id(self) -> TransformId {
        match self {
            Self::Off => PASSTHROUGH,
            Self::Mirror => TransformId {
                id: "mirror",
                version: 1,
            },
            Self::Random => TransformId {
                id: "random",
                version: 1,
            },
            Self::RRandom => TransformId {
                id: "r-random",
                version: 1,
            },
            Self::SRandom => TransformId {
                id: "s-random",
                version: 1,
            },
        }
    }

    /// The option a record names by `id` at `version`, or `None` for an id
    /// or a version this build does not know.
    #[must_use]
    pub fn of(id: &str, version: u32) -> Option<Self> {
        Self::ALL.into_iter().find(|o| {
            let known = o.transform_id();
            known.id == id && known.version == version
        })
    }

    /// For an option that draws one arrangement of the keys for the whole
    /// chart (RANDOM, R-RANDOM), the source key (1 to 7) whose notes each
    /// key 1 to 7 plays under `seed`, by key; `None` for the others.
    #[must_use]
    pub fn drawn_sources(self, seed: u64) -> Option<[u8; KEYS as usize]> {
        let mut stream = Stream::new(seed);
        let map = match self {
            Self::Random => random(&mut stream),
            Self::RRandom => rotation(&mut stream),
            Self::Off | Self::Mirror | Self::SRandom => return None,
        };
        let mut sources = [0; KEYS as usize];
        for (source, &key) in (1..=KEYS).zip(map.iter().skip(1)) {
            if let Some(slot) = usize::from(key)
                .checked_sub(1)
                .and_then(|i| sources.get_mut(i))
            {
                *slot = source;
            }
        }
        Some(sources)
    }
}

impl ChartTransform for LaneOption {
    fn id(&self) -> TransformId {
        self.transform_id()
    }

    fn apply(&self, chart: Chart, seed: u64) -> Chart {
        let mut stream = Stream::new(seed);
        match self {
            Self::Off => chart,
            Self::Mirror => permute(chart, mirror()),
            Self::Random => permute(chart, random(&mut stream)),
            Self::RRandom => permute(chart, rotation(&mut stream)),
            Self::SRandom => per_row(chart, &mut stream),
        }
    }
}

/// Where each lane's notes go, by source lane: the scratch's entry is 0,
/// and the keys' are a permutation of 1 to 7.
type LaneMap = [u8; LANE_COUNT];

/// Key k to key 8 − k.
fn mirror() -> LaneMap {
    let mut map = [0; LANE_COUNT];
    for (k, dest) in (1..=KEYS).zip(map.iter_mut().skip(1)) {
        *dest = KEYS + 1 - k;
    }
    map
}

/// A Fisher–Yates shuffle of keys 1 to 7: for slot i from 6 down to 1 of
/// the keys in order, one draw below i + 1 picks the slot it swaps with;
/// source key k then goes to the key in slot k − 1. Six draws.
fn random(stream: &mut Stream) -> LaneMap {
    let mut keys: [u8; KEYS as usize] = [1, 2, 3, 4, 5, 6, 7];
    for i in (1..KEYS).rev() {
        let j = stream.below(i + 1);
        keys.swap(usize::from(i), usize::from(j));
    }
    let mut map = [0; LANE_COUNT];
    for (dest, key) in map.iter_mut().skip(1).zip(keys) {
        *dest = key;
    }
    map
}

/// The amount, 1 to 6, as one draw below 6 plus 1, then the direction as
/// one draw below 2 (0 toward higher keys, 1 toward lower): source key k
/// goes to the key the amount away, wrapping from 7 to 1 or 1 to 7.
fn rotation(stream: &mut Stream) -> LaneMap {
    let amount = stream.below(KEYS - 1) + 1;
    let up = stream.below(2) == 0;
    let step = if up { amount } else { KEYS - amount };
    let mut map = [0; LANE_COUNT];
    for (k, dest) in (1..=KEYS).zip(map.iter_mut().skip(1)) {
        *dest = (k - 1 + step) % KEYS + 1;
    }
    map
}

/// Moves each lane's notes to the lane `map` names for it.
fn permute(mut chart: Chart, map: LaneMap) -> Chart {
    let mut lanes: [Vec<Note>; LANE_COUNT] = Default::default();
    for (notes, &dest) in chart.lanes.iter_mut().zip(&map) {
        if let Some(slot) = lanes.get_mut(usize::from(dest)) {
            *slot = std::mem::take(notes);
        }
    }
    chart.lanes = lanes;
    chart
}

/// A long note that holds a key: the key it went to and the row of its end.
#[derive(Clone, Copy, Debug)]
struct Hold {
    key: u8,
    end_row: u32,
}

/// S-RANDOM (design.md "Lane Options", S-RANDOM's draws). The rows are
/// taken in order, each row a note's head names; within a row the source
/// keys 1 to 7 in increasing order. A source key held at the row by a long
/// note (from after its head's row through its end's row) keeps that
/// note's key for every note it has at the row; each other source key with
/// a note there draws one key below the number of keys still free (held by
/// no long note and not yet drawn at the row), naming the free keys in
/// increasing order, and all its notes at the row go to it. A long note
/// holds the key it went to from its head's row through its end's row.
fn per_row(mut chart: Chart, stream: &mut Stream) -> Chart {
    let mut sources: [std::vec::IntoIter<Note>; LANE_COUNT] = Default::default();
    let mut lanes: [Vec<Note>; LANE_COUNT] = Default::default();
    for ((source, notes), out) in sources.iter_mut().zip(&mut chart.lanes).zip(&mut lanes) {
        *out = Vec::with_capacity(notes.len());
        *source = std::mem::take(notes).into_iter();
    }
    // The scratch stays.
    if let (Some(scratch), Some(source)) = (lanes.first_mut(), sources.first_mut()) {
        scratch.extend(source.by_ref());
    }
    let mut next: [Option<Note>; LANE_COUNT] = Default::default();
    for (slot, source) in next.iter_mut().zip(&mut sources).skip(1) {
        *slot = source.next();
    }
    let mut holds: [Option<Hold>; LANE_COUNT] = [None; LANE_COUNT];
    // Every iteration moves at least the note at the lowest head row.
    while let Some(row) = next.iter().flatten().map(|n| n.anchors.head.0).min() {
        let held = |hold: &Option<Hold>| hold.filter(|h| h.end_row >= row);
        // Keys taken at this row: by a long note, or drawn by an earlier
        // source key; bit k for key k.
        let mut taken: u8 = holds
            .iter()
            .filter_map(held)
            .fold(0, |bits, h| bits | 1 << h.key);
        for source in 1..LANE_COUNT {
            let Some(head) = next.get(source).copied().flatten() else {
                continue;
            };
            if head.anchors.head.0 != row {
                continue;
            }
            let key = match holds.get(source).and_then(held) {
                Some(h) => h.key,
                None => {
                    let key = draw_free(taken, stream);
                    taken |= 1 << key;
                    key
                }
            };
            while let Some(note) = next
                .get(source)
                .copied()
                .flatten()
                .filter(|n| n.anchors.head.0 == row)
            {
                if let NoteKind::Long { .. } = note.kind
                    && let Some(hold) = holds.get_mut(source)
                {
                    *hold = Some(Hold {
                        key,
                        end_row: note.anchors.end.0,
                    });
                }
                if let Some(out) = lanes.get_mut(usize::from(key)) {
                    out.push(note);
                }
                if let (Some(slot), Some(rest)) = (next.get_mut(source), sources.get_mut(source)) {
                    *slot = rest.next();
                }
            }
        }
    }
    chart.lanes = lanes;
    chart
}

/// One draw below the number of keys not in `taken` (bit k for key k),
/// naming the free keys in increasing order. A row never runs out of keys
/// (design.md "Lane Options"); if one did, key 1 is returned without a
/// draw.
fn draw_free(taken: u8, stream: &mut Stream) -> u8 {
    let free = |k: &u8| taken & (1 << k) == 0;
    let count = (1..=KEYS).filter(free).count();
    let index = stream.below(u8::try_from(count).unwrap_or(0));
    (1..=KEYS).filter(free).nth(usize::from(index)).unwrap_or(1)
}
