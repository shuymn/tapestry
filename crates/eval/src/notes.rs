#![deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]

use bms_model::{Chart, LANE_COUNT, Lane, TimeUs};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NoteHold {
    pub note: usize,
    pub start: TimeUs,
    pub end: TimeUs,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HcnBodyState {
    pub note: usize,
    pub end: TimeUs,
    pub gaining: bool,
    pub since: TimeUs,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NoteFacts {
    starts: [usize; LANE_COUNT],
    lens: [usize; LANE_COUNT],
    words: Vec<u64>,
    holds: [Option<NoteHold>; LANE_COUNT],
    hcn: [Option<HcnBodyState>; LANE_COUNT],
    revision: u64,
}

impl NoteFacts {
    #[must_use]
    pub fn new(chart: &Chart) -> Self {
        let mut starts = [0; LANE_COUNT];
        let mut lens = [0; LANE_COUNT];
        let mut at = 0;
        for ((start, len), lane) in starts
            .iter_mut()
            .zip(&mut lens)
            .zip(chart.lanes.iter().map(Vec::len))
        {
            *start = at;
            *len = lane;
            at += lane.div_ceil(64);
        }
        Self {
            starts,
            lens,
            words: vec![0; at],
            holds: [None; LANE_COUNT],
            hcn: [None; LANE_COUNT],
            revision: 0,
        }
    }

    #[must_use]
    pub fn heap_bytes_for(chart: &Chart) -> usize {
        let words: usize = chart.lanes.iter().map(|l| l.len().div_ceil(64)).sum();
        words.saturating_mul(size_of::<u64>())
    }

    #[must_use]
    pub fn heap_bytes(&self) -> usize {
        self.words.capacity().saturating_mul(size_of::<u64>())
    }

    #[must_use]
    pub fn is_done(&self, lane: Lane, note: usize) -> bool {
        self.word(lane.index(), note)
            .is_some_and(|w| w & (1 << (note % 64)) != 0)
    }

    #[must_use]
    pub fn hold(&self, lane: Lane) -> Option<NoteHold> {
        self.holds.get(lane.index()).copied().flatten()
    }

    #[must_use]
    pub fn hcn(&self, lane: Lane) -> Option<HcnBodyState> {
        self.hcn.get(lane.index()).copied().flatten()
    }

    #[must_use]
    pub const fn revision(&self) -> u64 {
        self.revision
    }

    pub fn copy_from(&mut self, other: &Self) {
        self.starts = other.starts;
        self.lens = other.lens;
        self.words.clear();
        self.words.extend_from_slice(&other.words);
        self.holds = other.holds;
        self.hcn = other.hcn;
        self.revision = other.revision;
    }

    pub fn set_done(&mut self, lane: Lane, note: usize) {
        let l = lane.index();
        let Some(i) = self.index(l, note) else {
            return;
        };
        if let Some(w) = self.words.get_mut(i) {
            *w |= 1 << (note % 64);
            self.revision += 1;
        }
    }

    pub fn set_hold(&mut self, lane: Lane, hold: Option<NoteHold>) {
        if let Some(slot) = self.holds.get_mut(lane.index())
            && *slot != hold
        {
            *slot = hold;
            self.revision += 1;
        }
    }

    pub fn set_hcn(&mut self, lane: Lane, state: Option<HcnBodyState>) {
        if let Some(slot) = self.hcn.get_mut(lane.index())
            && *slot != state
        {
            *slot = state;
            self.revision += 1;
        }
    }

    fn word(&self, l: usize, note: usize) -> Option<u64> {
        self.words.get(self.index(l, note)?).copied()
    }

    fn index(&self, l: usize, note: usize) -> Option<usize> {
        if note >= *self.lens.get(l)? {
            return None;
        }
        self.starts.get(l)?.checked_add(note / 64)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LaneInput {
    pub held: bool,
    pub pressed: Option<TimeUs>,
    pub presses: u32,
    pub released: Option<TimeUs>,
}

impl LaneInput {
    #[must_use]
    pub fn presses_at(&self, at: TimeUs) -> u32 {
        if self.pressed == Some(at) {
            self.presses
        } else {
            0
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct InputFacts {
    lanes: [LaneInput; LANE_COUNT],
    converted: Option<TimeUs>,
}

impl InputFacts {
    pub const NONE: Self = Self {
        lanes: [LaneInput {
            held: false,
            pressed: None,
            presses: 0,
            released: None,
        }; LANE_COUNT],
        converted: None,
    };

    #[must_use]
    pub fn lane(&self, lane: Lane) -> LaneInput {
        self.lanes.get(lane.index()).copied().unwrap_or_default()
    }

    #[must_use]
    pub const fn converted(&self) -> Option<TimeUs> {
        self.converted
    }

    pub(crate) fn open(&mut self, held: impl Fn(Lane) -> bool) {
        for (l, slot) in Lane::all().zip(&mut self.lanes) {
            *slot = LaneInput {
                held: held(l),
                pressed: None,
                presses: 0,
                released: None,
            };
        }
        self.converted = None;
    }

    pub fn press(&mut self, lane: Lane, at: TimeUs) {
        if let Some(slot) = self.lanes.get_mut(lane.index()) {
            slot.held = true;
            slot.presses = if slot.pressed == Some(at) {
                slot.presses.saturating_add(1)
            } else {
                1
            };
            slot.pressed = Some(at);
        }
    }

    pub fn release(&mut self, lane: Lane, at: TimeUs) {
        if let Some(slot) = self.lanes.get_mut(lane.index()) {
            slot.held = false;
            slot.released = Some(at);
        }
    }

    pub const fn convert_to(&mut self, at: TimeUs) {
        self.converted = Some(at);
    }
}

#[cfg(test)]
mod tests {
    use bms_model::{ChartBuilder, Lane, TimeUs};

    use super::{HcnBodyState, InputFacts, NoteFacts, NoteHold};

    fn lane(n: u8) -> Lane {
        Lane::new(n).unwrap()
    }

    #[test]
    fn bits_holds_and_revisions() {
        let mut b = ChartBuilder::new(150_000);
        for i in 0..130 {
            b = b.tap(lane(1), TimeUs(1_000 * i));
        }
        let chart = b
            .long(lane(2), TimeUs(5_000), TimeUs(9_000))
            .build()
            .unwrap();
        let mut f = NoteFacts::new(&chart);
        assert_eq!(f.heap_bytes(), NoteFacts::heap_bytes_for(&chart));
        assert_eq!(NoteFacts::heap_bytes_for(&chart), 4 * 8);
        f.set_done(lane(1), 129);
        f.set_done(lane(1), 130);
        f.set_done(lane(3), 0);
        assert!(f.is_done(lane(1), 129));
        assert!(!f.is_done(lane(1), 128) && !f.is_done(lane(2), 0));
        assert!(!f.is_done(lane(1), 130) && !f.is_done(lane(3), 0));
        assert_eq!(f.revision(), 1);
        let hold = NoteHold {
            note: 0,
            start: TimeUs(5_100),
            end: TimeUs(9_000),
        };
        f.set_hold(lane(2), Some(hold));
        f.set_hold(lane(2), Some(hold));
        assert_eq!((f.hold(lane(2)), f.revision()), (Some(hold), 2));
        let hcn = HcnBodyState {
            note: 0,
            end: TimeUs(9_000),
            gaining: false,
            since: TimeUs(5_100),
        };
        f.set_hcn(lane(2), Some(hcn));
        f.set_hcn(lane(2), Some(hcn));
        assert_eq!((f.hcn(lane(2)), f.revision()), (Some(hcn), 3));
        let mut copy = NoteFacts::new(&chart);
        let words = copy.words.as_ptr();
        copy.copy_from(&f);
        assert_eq!(copy, f);
        assert_eq!(copy.words.as_ptr(), words);
    }

    #[test]
    fn presses_at_one_microsecond_saturate() {
        let mut f = InputFacts::NONE;
        let (l, t) = (lane(3), TimeUs(1_000));
        f.press(l, t);
        f.lanes[3].presses = u32::MAX - 1;
        f.press(l, t);
        assert_eq!(f.lane(l).presses, u32::MAX);
        f.press(l, t);
        assert_eq!(f.lane(l).presses, u32::MAX);
        assert_eq!(f.lane(l).presses_at(t), u32::MAX);
        f.press(l, TimeUs(1_001));
        assert_eq!(f.lane(l).presses, 1);
        assert_eq!(f.lane(l).presses_at(t), 0);
    }
}
