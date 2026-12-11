use bms_model::{Chart, LANE_COUNT, Note, NoteKind};

use crate::{ChartTransform, PASSTHROUGH, Stream, TransformId};

const KEYS: u8 = 7;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LaneOption {
    Off,
    Mirror,
    Random,
    RRandom,
    SRandom,
}

impl LaneOption {
    pub const ALL: [Self; 5] = [
        Self::Off,
        Self::Mirror,
        Self::Random,
        Self::RRandom,
        Self::SRandom,
    ];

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

    #[must_use]
    pub fn of(id: &str, version: u32) -> Option<Self> {
        Self::ALL.into_iter().find(|o| {
            let known = o.transform_id();
            known.id == id && known.version == version
        })
    }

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

type LaneMap = [u8; LANE_COUNT];

fn mirror() -> LaneMap {
    let mut map = [0; LANE_COUNT];
    for (k, dest) in (1..=KEYS).zip(map.iter_mut().skip(1)) {
        *dest = KEYS + 1 - k;
    }
    map
}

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

#[derive(Clone, Copy, Debug)]
struct Hold {
    key: u8,
    end_row: u32,
}

fn per_row(mut chart: Chart, stream: &mut Stream) -> Chart {
    let mut sources: [std::vec::IntoIter<Note>; LANE_COUNT] = Default::default();
    let mut lanes: [Vec<Note>; LANE_COUNT] = Default::default();
    for ((source, notes), out) in sources.iter_mut().zip(&mut chart.lanes).zip(&mut lanes) {
        *out = Vec::with_capacity(notes.len());
        *source = std::mem::take(notes).into_iter();
    }
    if let (Some(scratch), Some(source)) = (lanes.first_mut(), sources.first_mut()) {
        scratch.extend(source.by_ref());
    }
    let mut next: [Option<Note>; LANE_COUNT] = Default::default();
    for (slot, source) in next.iter_mut().zip(&mut sources).skip(1) {
        *slot = source.next();
    }
    let mut holds: [Option<Hold>; LANE_COUNT] = [None; LANE_COUNT];
    while let Some(row) = next.iter().flatten().map(|n| n.anchors.head.0).min() {
        let held = |hold: &Option<Hold>| hold.filter(|h| h.end_row >= row);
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

fn draw_free(taken: u8, stream: &mut Stream) -> u8 {
    let free = |k: &u8| taken & (1 << k) == 0;
    let count = (1..=KEYS).filter(free).count();
    let index = stream.below(u8::try_from(count).unwrap_or(0));
    (1..=KEYS).filter(free).nth(usize::from(index)).unwrap_or(1)
}
