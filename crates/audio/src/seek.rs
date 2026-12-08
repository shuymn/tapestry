use std::hash::{DefaultHasher, Hasher};
use std::sync::Arc;

use bms_model::{BgmEvent, SoundId, TimeUs};

use crate::bank::SoundBank;
use crate::engine::SeekError;
use crate::mixer::{Channel, Counts, MAX_PENDING_STARTS, Slots, Voice, fade_frames};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScheduledSound {
    pub time: TimeUs,
    pub sound: SoundId,
    pub channel: Channel,
}

impl ScheduledSound {
    #[must_use]
    pub const fn on(event: BgmEvent, channel: Channel) -> Self {
        Self {
            time: event.time,
            sound: event.sound,
            channel,
        }
    }
}

impl From<BgmEvent> for ScheduledSound {
    fn from(event: BgmEvent) -> Self {
        Self::on(event, Channel::Background)
    }
}

#[derive(Clone, Debug)]
pub struct SeekSource {
    pub(crate) engine: u64,
    pub(crate) bank: Arc<SoundBank>,
    pub(crate) schedule: u64,
    pub(crate) chart: u64,
    pub(crate) voices: usize,
}

impl SeekSource {
    #[must_use]
    pub fn bank(&self) -> &Arc<SoundBank> {
        &self.bank
    }

    #[must_use]
    pub fn matches(&self, schedule: &[ScheduledSound]) -> bool {
        schedule_hash(schedule) == self.schedule
    }
}

#[cfg(test)]
thread_local! {
    pub(crate) static HASHED: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BgmSchedule {
    events: Vec<ScheduledSound>,
    hash: u64,
}

impl BgmSchedule {
    #[must_use]
    pub fn new(events: Vec<ScheduledSound>) -> Self {
        let hash = schedule_hash(&events);
        Self { events, hash }
    }

    #[must_use]
    pub fn events(&self) -> &[ScheduledSound] {
        &self.events
    }

    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    pub(crate) fn into_parts(self) -> (Vec<ScheduledSound>, u64) {
        (self.events, self.hash)
    }

    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    pub(crate) const fn from_parts(events: Vec<ScheduledSound>, hash: u64) -> Self {
        Self { events, hash }
    }
}

pub(crate) fn schedule_hash(schedule: &[ScheduledSound]) -> u64 {
    #[cfg(test)]
    HASHED.with(|n| n.set(n.get() + 1));
    let mut h = DefaultHasher::new();
    h.write_usize(schedule.len());
    for e in schedule {
        h.write_i64(e.time.0);
        h.write_u16(e.sound.0);
        h.write_usize(e.channel.index());
    }
    h.finish()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FrameLine {
    pub rate: u32,
    pub period: u32,
    pub block_start: u64,
    pub base_us: i64,
}

impl FrameLine {
    #[must_use]
    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    pub fn frame(&self, t: TimeUs) -> i64 {
        let us = i128::from(t.0) + i128::from(self.base_us);
        let frame = (us * i128::from(self.rate)).div_euclid(1_000_000);
        frame.clamp(i128::from(i64::MIN), i128::from(i64::MAX)) as i64
    }

    fn block_of(&self, frame: i64) -> i64 {
        let period = i64::from(self.period.max(1));
        let grid = i128::from(self.block_start).rem_euclid(i128::from(period)) as i64;
        frame - (frame - grid).rem_euclid(period)
    }
}

#[derive(Clone, Debug)]
pub struct SeekPlan {
    engine: u64,
    chart: u64,
    t: TimeUs,
    line: FrameLine,
    at: i64,
    split: usize,
    budget: usize,
    seq: u64,
    slots: Slots,
}

impl SeekPlan {
    pub fn new(
        source: &SeekSource,
        schedule: &[ScheduledSound],
        line: FrameLine,
        t: TimeUs,
    ) -> Result<Self, SeekError> {
        let mut plan = Self {
            engine: source.engine,
            chart: source.chart,
            t,
            line,
            at: 0,
            split: 0,
            budget: 0,
            seq: 0,
            slots: Slots::new(source.voices),
        };
        plan.replan(source, schedule, line, t)?;
        Ok(plan)
    }

    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    pub fn replan(
        &mut self,
        source: &SeekSource,
        schedule: &[ScheduledSound],
        line: FrameLine,
        t: TimeUs,
    ) -> Result<(), SeekError> {
        if schedule_hash(schedule) != source.schedule {
            return Err(SeekError::Source);
        }
        let (bank, voices) = (&*source.bank, source.voices);
        let fade = fade_frames(line.rate);
        let at = line.frame(t);
        let block_at = line.block_of(at);
        let period = i64::from(line.period.max(1));
        let slots = &mut self.slots;
        slots.reset(voices);
        let mut unheard = Counts::default();
        let mut seq = 0;
        let mut block = i64::MIN;
        let mut admitted = 0;
        let mut admitted_at = 0;
        let mut retired_to = i64::MIN;
        let mut split = 0;
        for e in schedule {
            let frame = line.frame(e.time);
            let own = line.block_of(frame);
            if own > block {
                block = own;
                admitted = 0;
            } else if admitted == MAX_PENDING_STARTS {
                block += period;
                admitted = 0;
            }
            let start = frame.max(block);
            if start >= at {
                break;
            }
            split += 1;
            let Some(sound) = bank.slot(e.sound) else {
                continue;
            };
            admitted += 1;
            if block == block_at {
                admitted_at += 1;
            }
            if start > retired_to {
                slots.retire(bank, fade, start);
                retired_to = start;
            }
            seq += 1;
            let voice = Voice {
                active: true,
                id: e.sound,
                channel: e.channel,
                sound,
                start,
                seq,
                cut: i64::MAX,
            };
            slots.apply(voice, &mut unheard);
        }
        slots.retire(bank, fade, at);
        self.engine = source.engine;
        self.chart = source.chart;
        self.t = t;
        self.line = line;
        self.at = at;
        self.split = split;
        self.budget = MAX_PENDING_STARTS - admitted_at;
        self.seq = seq;
        Ok(())
    }

    #[must_use]
    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    pub fn time(&self) -> TimeUs {
        self.t
    }

    #[must_use]
    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    pub fn line(&self) -> FrameLine {
        self.line
    }

    #[must_use]
    pub fn sounding(&self) -> usize {
        self.slots.all().filter(|v| v.active).count()
    }

    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    pub(crate) fn at(&self) -> i64 {
        self.at
    }

    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    pub(crate) fn engine(&self) -> u64 {
        self.engine
    }

    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    pub(crate) fn chart(&self) -> u64 {
        self.chart
    }

    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    pub(crate) fn split(&self) -> usize {
        self.split
    }

    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    pub(crate) fn budget(&self) -> usize {
        self.budget
    }

    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    pub(crate) fn seq(&self) -> u64 {
        self.seq
    }

    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    pub(crate) fn slots(&self) -> &Slots {
        &self.slots
    }
}
