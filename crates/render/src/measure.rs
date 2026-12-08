#![deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]

use std::collections::VecDeque;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Summary {
    pub count: u64,
    pub p50: i64,
    pub p99: i64,
    pub max: i64,
}

const EXACT: i64 = 64;
const SUB_BITS: u32 = 5;
const FIRST_OCTAVE: u32 = 6;
const LAST_OCTAVE: u32 = 26;
const BUCKETS: usize = EXACT as usize + ((LAST_OCTAVE - FIRST_OCTAVE + 1) << SUB_BITS) as usize + 1;

pub const RELATIVE_ERROR: f64 = 1.0 / 64.0;

#[derive(Clone, Debug)]
pub struct Samples {
    positive: Box<[u64; BUCKETS]>,
    negative: Box<[u64; BUCKETS]>,
    count: u64,
    max: i64,
    min: i64,
}

impl Default for Samples {
    fn default() -> Self {
        Self::new()
    }
}

impl Samples {
    #[must_use]
    pub fn new() -> Self {
        Self {
            positive: Box::new([0; BUCKETS]),
            negative: Box::new([0; BUCKETS]),
            count: 0,
            max: i64::MIN,
            min: i64::MAX,
        }
    }

    pub fn clear(&mut self) {
        self.positive.fill(0);
        self.negative.fill(0);
        self.count = 0;
        self.max = i64::MIN;
        self.min = i64::MAX;
    }

    pub fn push(&mut self, v: i64) {
        #[expect(
            clippy::indexing_slicing,
            reason = "`bucket` returns an index below BUCKETS"
        )]
        if v < 0 {
            self.negative[bucket(v.unsigned_abs())] += 1;
        } else {
            self.positive[bucket(v.unsigned_abs())] += 1;
        }
        self.count += 1;
        self.max = self.max.max(v);
        self.min = self.min.min(v);
    }

    #[must_use]
    pub const fn count(&self) -> u64 {
        self.count
    }

    #[must_use]
    pub fn summary(&self) -> Option<Summary> {
        if self.count == 0 {
            return None;
        }
        Some(Summary {
            count: self.count,
            p50: self.percentile(50),
            p99: self.percentile(99),
            max: self.max,
        })
    }

    fn percentile(&self, p: u64) -> i64 {
        let rank = (p * self.count).div_ceil(100).max(1);
        let mut seen = 0;
        let negative = self
            .negative
            .iter()
            .enumerate()
            .rev()
            .map(|(i, &n)| (n, -middle(i)));
        let positive = self
            .positive
            .iter()
            .enumerate()
            .map(|(i, &n)| (n, middle(i)));
        for (n, v) in negative.chain(positive) {
            seen += n;
            if seen >= rank {
                return v.clamp(self.min, self.max);
            }
        }
        self.max
    }
}

fn bucket(m: u64) -> usize {
    if m < EXACT as u64 {
        return m as usize;
    }
    let octave = 63 - m.leading_zeros();
    if octave > LAST_OCTAVE {
        return BUCKETS - 1;
    }
    let sub = (m >> (octave - SUB_BITS)) & ((1 << SUB_BITS) - 1);
    EXACT as usize + (((octave - FIRST_OCTAVE) << SUB_BITS) as usize) + sub as usize
}

fn middle(i: usize) -> i64 {
    if i < EXACT as usize {
        return i as i64;
    }
    if i == BUCKETS - 1 {
        return i64::MAX;
    }
    let k = (i - EXACT as usize) as u32;
    let octave = FIRST_OCTAVE + (k >> SUB_BITS);
    let sub = i64::from(k & ((1 << SUB_BITS) - 1));
    let width = 1_i64 << (octave - SUB_BITS);
    (1_i64 << octave) + sub * width + width / 2
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FrameStatistics {
    pub present_count: u32,
    pub present_refresh_count: u32,
    pub sync_refresh_count: u32,
    pub sync_qpc_time: i64,
}

pub const MAX_REFRESH_GAP: u32 = 4;

#[must_use]
pub fn display_qpc(s: &FrameStatistics, period_qpc: i64) -> i64 {
    let gap = s.sync_refresh_count.wrapping_sub(s.present_refresh_count);
    s.sync_qpc_time - i64::from(gap) * period_qpc
}

/// A new swap chain's first samples read `SyncQPCTime` 0, their refresh
/// counts zeros, not counts.
#[derive(Clone, Copy, Debug, Default)]
pub struct StatsFilter {
    last: Option<u32>,
}

impl StatsFilter {
    pub fn accept(&mut self, read: Option<FrameStatistics>) -> Option<FrameStatistics> {
        let s = read?;
        let gap = s.sync_refresh_count.wrapping_sub(s.present_refresh_count);
        if self.last == Some(s.present_count) || gap > MAX_REFRESH_GAP || s.sync_qpc_time == 0 {
            return None;
        }
        self.last = Some(s.present_count);
        Some(s)
    }

    pub fn reset(&mut self) {
        self.last = None;
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RefreshCount {
    pub lost: u64,
    pub counted: u64,
    pub unavailable: u64,
    pub longest: u64,
}

impl RefreshCount {
    #[must_use]
    pub const fn lost(&self) -> Option<u64> {
        if self.counted == 0 {
            None
        } else {
            Some(self.lost)
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Presentation {
    pub sync_interval: u32,
    pub tearing: bool,
}

impl Presentation {
    #[must_use]
    pub const fn countable(self) -> bool {
        self.sync_interval == 1 && !self.tearing
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct RefreshLedger {
    last: Option<FrameStatistics>,
    count: RefreshCount,
}

impl RefreshLedger {
    pub fn clear(&mut self) {
        *self = Self::default();
    }

    #[must_use]
    pub const fn count(&self) -> RefreshCount {
        self.count
    }

    pub fn accepted(&mut self, s: &FrameStatistics, period_qpc: Option<i64>) {
        if let Some(last) = self.last {
            let presents = s.present_count.wrapping_sub(last.present_count);
            let on_grid = period_qpc.is_some_and(|t| {
                let n = i64::from(s.sync_refresh_count.wrapping_sub(last.sync_refresh_count));
                n > 0 && (s.sync_qpc_time - last.sync_qpc_time - n * t).abs() <= t / 10
            });
            if presents == 1 && !on_grid {
                self.count.unavailable += 1;
            } else if presents == 1 {
                let n = s
                    .present_refresh_count
                    .wrapping_sub(last.present_refresh_count);
                let lost = u64::from(n.saturating_sub(1));
                self.count.counted += 1;
                self.count.lost += lost;
                self.count.longest = self.count.longest.max(lost);
            } else if presents <= u32::MAX / 2 {
                self.count.unavailable += u64::from(presents);
            } else {
                // The count went back: a new swap chain.
                self.count.unavailable += 1;
            }
        }
        self.last = Some(*s);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OnScreenLatency {
    Unknown,
    Pending,
    Shown(i64),
    Unavailable,
}

#[derive(Clone, Copy, Debug)]
struct Slot {
    seq: u64,
    origin: i64,
    frame: Option<u32>,
    state: OnScreenLatency,
}

const EMPTY: Slot = Slot {
    seq: u64::MAX,
    origin: 0,
    frame: None,
    state: OnScreenLatency::Unknown,
};

#[derive(Clone, Debug)]
pub struct OnScreen {
    slots: Vec<Slot>,
    order: VecDeque<u64>,
    latencies: Samples,
    unavailable: u64,
}

impl OnScreen {
    #[must_use]
    pub fn with_capacity(capacity: usize) -> Self {
        let capacity = capacity.max(1);
        Self {
            slots: vec![EMPTY; capacity],
            order: VecDeque::with_capacity(capacity),
            latencies: Samples::new(),
            unavailable: 0,
        }
    }

    pub fn clear(&mut self) {
        self.slots.fill(EMPTY);
        self.order.clear();
        self.latencies.clear();
        self.unavailable = 0;
    }

    fn slot(&self, seq: u64) -> usize {
        (seq % self.slots.len() as u64) as usize
    }

    #[expect(
        clippy::indexing_slicing,
        reason = "`slot` reduces `seq` modulo the slot count"
    )]
    pub fn drawn(&mut self, seq: u64, origin: i64) {
        let i = self.slot(seq);
        if self.slots[i].state == OnScreenLatency::Pending {
            self.unavailable += 1;
        }
        self.slots[i] = Slot {
            seq,
            origin,
            frame: None,
            state: OnScreenLatency::Pending,
        };
        if self.order.len() == self.order.capacity()
            && let Some(old) = self.order.pop_front()
        {
            self.give_up(old);
        }
        self.order.push_back(seq);
    }

    pub fn presented(&mut self, present_count: u32) {
        for &seq in self.order.iter().rev() {
            let i = self.slot(seq);
            #[expect(
                clippy::indexing_slicing,
                reason = "`slot` reduces `seq` modulo the slot count, which is at least 1"
            )]
            let slot = &mut self.slots[i];
            if slot.seq != seq {
                continue;
            }
            if slot.frame.is_some() {
                break;
            }
            slot.frame = Some(present_count);
        }
    }

    #[expect(
        clippy::indexing_slicing,
        reason = "`slot` reduces `seq` modulo the slot count"
    )]
    pub fn sample(&mut self, present_count: u32, display_us: i64) {
        while let Some(&seq) = self.order.front() {
            let i = self.slot(seq);
            let slot = self.slots[i];
            if slot.seq == seq && slot.state == OnScreenLatency::Pending {
                let Some(frame) = slot.frame else { return };
                let ahead = present_count.wrapping_sub(frame);
                if ahead == 0 {
                    let latency = display_us - slot.origin;
                    self.slots[i].state = OnScreenLatency::Shown(latency);
                    self.latencies.push(latency);
                } else if ahead <= u32::MAX / 2 {
                    self.give_up(seq);
                } else {
                    return;
                }
            }
            self.order.pop_front();
        }
    }

    pub fn presented_unknown(&mut self) {
        for k in (0..self.order.len()).rev() {
            let Some(&seq) = self.order.get(k) else { break };
            let i = self.slot(seq);
            #[expect(
                clippy::indexing_slicing,
                reason = "`slot` reduces `seq` modulo the slot count, which is at least 1"
            )]
            let slot = self.slots[i];
            if slot.seq != seq {
                continue;
            }
            if slot.frame.is_some() {
                break;
            }
            self.give_up(seq);
        }
    }

    pub fn finish(&mut self) {
        while let Some(seq) = self.order.pop_front() {
            self.give_up(seq);
        }
    }

    #[expect(
        clippy::indexing_slicing,
        reason = "`slot` reduces `seq` modulo the slot count"
    )]
    fn give_up(&mut self, seq: u64) {
        let i = self.slot(seq);
        if self.slots[i].seq == seq && self.slots[i].state == OnScreenLatency::Pending {
            self.slots[i].state = OnScreenLatency::Unavailable;
            self.unavailable += 1;
        }
    }

    #[must_use]
    #[expect(
        clippy::indexing_slicing,
        reason = "`slot` reduces `seq` modulo the slot count"
    )]
    pub fn latency(&self, seq: u64) -> OnScreenLatency {
        let slot = self.slots[self.slot(seq)];
        if slot.seq == seq {
            slot.state
        } else {
            OnScreenLatency::Unknown
        }
    }

    pub fn latencies(&mut self) -> &mut Samples {
        &mut self.latencies
    }

    #[must_use]
    pub const fn unavailable(&self) -> u64 {
        self.unavailable
    }
}

pub const OFF_GRID_TOLERANCE_NS: i64 = 500_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SpanCount {
    pub lost: u64,
    pub expected: u64,
    pub longest: u64,
    pub off_grid: u64,
}

#[must_use]
#[expect(
    clippy::indexing_slicing,
    reason = "capture analysis after play: `pred` and `succ` are positions in `displayed`, `pred` below `succ`, and each window holds two"
)]
pub fn count_span(
    displayed: &[i64],
    (a, b): (i64, i64),
    period_ns: i64,
    k: u32,
    covered: bool,
) -> Option<SpanCount> {
    if !covered || period_ns <= 0 || k == 0 || a >= b {
        return None;
    }
    let pred = displayed.iter().rposition(|&d| d < a)?;
    let succ = displayed.iter().position(|&d| d >= b)?;
    let step = period_ns * i64::from(k);
    let p = displayed[pred];
    let first = (a - p + step - 1).div_euclid(step);
    let past = (b - p + step - 1).div_euclid(step);
    let mut out = SpanCount {
        lost: 0,
        expected: u64::try_from(past - first).unwrap_or(0),
        longest: 0,
        off_grid: 0,
    };
    for w in displayed[pred..=succ].windows(2) {
        let (d0, d1) = (w[0], w[1]);
        let delta = d1 - d0;
        let n = (2 * delta + period_ns).div_euclid(2 * period_ns);
        let lost_here = if n > i64::from(k) {
            n.div_euclid(i64::from(k)) + i64::from(n % i64::from(k) != 0) - 1
        } else {
            0
        };
        let inside = (1..=lost_here)
            .filter(|j| (a..b).contains(&(d0 + j * step)))
            .count() as u64;
        let mut interval = inside;
        if (delta - n * period_ns).abs() > OFF_GRID_TOLERANCE_NS && (a..b).contains(&d1) {
            out.off_grid += 1;
            interval += 1;
        }
        out.lost += interval;
        out.longest = out.longest.max(interval);
    }
    Some(out)
}
