#![deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]

use bms_model::SoundId;

use crate::CHANNELS;
use crate::bank::{Sound, SoundBank};

pub const MAX_VOICES: usize = 256;
pub const MAX_PENDING_STARTS: usize = 1024;
pub const MAX_VOLUME: f32 = 16.0;
pub const STEAL_FADE_MS: u32 = 2;
pub const HEADROOM: f32 = 0.5;
pub const MAX_GAIN: f32 = 1.995_262_3;
pub const SOFT_CLIP_KNEE: f32 = 0.8;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Channel {
    System,
    Key,
    Background,
}

impl Channel {
    pub const ALL: [Self; 3] = [Self::System, Self::Key, Self::Background];

    #[must_use]
    pub const fn index(self) -> usize {
        match self {
            Self::System => 0,
            Self::Key => 1,
            Self::Background => 2,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Volumes {
    system: f32,
    key: f32,
    background: f32,
}

impl Volumes {
    const UNITY: Self = Self {
        system: 1.0,
        key: 1.0,
        background: 1.0,
    };

    pub(crate) const fn get(&self, channel: Channel) -> f32 {
        match channel {
            Channel::System => self.system,
            Channel::Key => self.key,
            Channel::Background => self.background,
        }
    }

    const fn set(&mut self, channel: Channel, volume: f32) {
        match channel {
            Channel::System => self.system = volume,
            Channel::Key => self.key = volume,
            Channel::Background => self.background = volume,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Voice {
    pub(crate) active: bool,
    pub(crate) id: SoundId,
    pub(crate) channel: Channel,
    pub(crate) sound: u32,
    pub(crate) start: i64,
    pub(crate) seq: u64,
    pub(crate) cut: i64,
}

impl Voice {
    const IDLE: Self = Self {
        active: false,
        id: SoundId(0),
        channel: Channel::Key,
        sound: 0,
        start: 0,
        seq: 0,
        cut: i64::MAX,
    };

    fn end(&self, sound: &Sound, fade: usize) -> i64 {
        let frames = i64::try_from(sound.frames()).unwrap_or(i64::MAX);
        let fade = i64::try_from(fade).unwrap_or(i64::MAX);
        self.start
            .saturating_add(frames)
            .min(self.cut.saturating_add(fade))
    }

    fn shifted(self, by: i64) -> Self {
        let cut = if self.cut == i64::MAX {
            i64::MAX
        } else {
            self.cut.saturating_add(by)
        };
        Self {
            start: self.start.saturating_add(by),
            cut,
            ..self
        }
    }
}

pub(crate) fn signed(frame: u64) -> i64 {
    i64::try_from(frame).unwrap_or(i64::MAX)
}

pub(crate) fn fade_frames(rate: u32) -> usize {
    (u64::from(rate) * u64::from(STEAL_FADE_MS) / 1000) as usize
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Counts {
    steals: u64,
    cuts: u64,
    hard_cuts: u64,
}

#[derive(Clone, Debug)]
pub(crate) struct Slots {
    pub(crate) voices: Vec<Voice>,
    releases: Vec<Voice>,
}

impl Slots {
    pub(crate) fn new(voices: usize) -> Self {
        Self {
            voices: vec![Voice::IDLE; voices],
            releases: vec![Voice::IDLE; voices],
        }
    }

    pub(crate) fn reset(&mut self, voices: usize) {
        for slots in [&mut self.voices, &mut self.releases] {
            slots.clear();
            slots.resize(voices, Voice::IDLE);
        }
    }

    pub(crate) fn all(&self) -> impl Iterator<Item = &Voice> {
        self.voices.iter().chain(&self.releases)
    }

    fn all_mut(&mut self) -> impl Iterator<Item = &mut Voice> {
        self.voices.iter_mut().chain(&mut self.releases)
    }

    fn sounding(&self) -> usize {
        self.all().filter(|v| v.active).count()
    }

    fn stop(&mut self) {
        for v in self.all_mut() {
            v.active = false;
        }
    }

    pub(crate) fn apply(&mut self, voice: Voice, counts: &mut Counts) {
        let mut slot = None;
        for (i, v) in self.voices.iter_mut().enumerate() {
            if v.active && v.id == voice.id {
                v.active = false;
                counts.cuts += 1;
                slot.get_or_insert(i);
            }
        }
        for r in &mut self.releases {
            if r.active && r.id == voice.id {
                r.active = false;
                counts.cuts += 1;
            }
        }
        let slot = slot.or_else(|| self.voices.iter().position(|v| !v.active));
        if let Some(free) = slot.and_then(|i| self.voices.get_mut(i)) {
            *free = voice;
            return;
        }
        let Some(oldest) = self.voices.iter_mut().min_by_key(|v| (v.start, v.seq)) else {
            return;
        };
        let victim = std::mem::replace(oldest, voice);
        counts.steals += 1;
        if victim.start < voice.start {
            self.release(victim, voice.start, counts);
        }
    }

    fn release(&mut self, victim: Voice, cut: i64, counts: &mut Counts) {
        if let Some(free) = self.releases.iter_mut().find(|r| !r.active) {
            *free = Voice { cut, ..victim };
            return;
        }
        counts.hard_cuts += 1;
        if let Some(quietest) = self.releases.iter_mut().min_by_key(|r| r.cut) {
            *quietest = Voice { cut, ..victim };
        }
    }

    pub(crate) fn retire(&mut self, bank: &SoundBank, fade: usize, to: i64) {
        for v in self.all_mut().filter(|v| v.active && v.start < to) {
            match bank.stored(v.sound) {
                Some(sound) if v.end(sound, fade) > to => {}
                _ => v.active = false,
            }
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum Seek {
    Idle,
    Parked { at: i64 },
    Placed { from: i64, by: i64 },
}

#[derive(Clone, Copy, Debug)]
struct Envelope {
    fade: i64,
    end: i64,
    ended: bool,
}

impl Envelope {
    fn gain(&self, f: i64) -> f32 {
        if f < self.fade {
            1.0
        } else if f >= self.end {
            0.0
        } else {
            ((self.end - f) as f64 / (self.end - self.fade) as f64) as f32
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, thiserror::Error)]
#[error("volume {0} is outside 0 to {MAX_VOLUME}")]
pub struct InvalidVolume(pub f32);

#[derive(Clone, Copy, Debug, PartialEq, thiserror::Error)]
#[error("gain {0} is not above 0 and at most {MAX_GAIN}")]
pub struct InvalidGain(pub f32);

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Gain(f32);

impl Gain {
    pub const HEADROOM: Self = Self(HEADROOM);

    pub fn new(gain: f32) -> Result<Self, InvalidGain> {
        if gain > 0.0 && gain <= MAX_GAIN {
            Ok(Self(gain))
        } else {
            Err(InvalidGain(gain))
        }
    }

    #[must_use]
    pub const fn get(self) -> f32 {
        self.0
    }
}

#[must_use]
pub fn soft_clip(x: f32) -> f32 {
    if x.is_nan() {
        return 0.0;
    }
    let a = x.abs();
    if a <= SOFT_CLIP_KNEE {
        return x;
    }
    let span = 1.0 - SOFT_CLIP_KNEE;
    (SOFT_CLIP_KNEE + span * ((a - SOFT_CLIP_KNEE) / span).tanh()).copysign(x)
}

#[derive(Clone, Debug)]
pub struct Mixer {
    live: Slots,
    parked: Slots,
    seek: Seek,
    pending: Vec<Voice>,
    fade: Vec<f32>,
    mixed_to: u64,
    seq: u64,
    volumes: Volumes,
    gain: f32,
    saturated: u64,
    counts: Counts,
    dropped_starts: u64,
    last_end: i64,
    envelope: Option<Envelope>,
}

impl Mixer {
    #[must_use]
    pub fn new(voices: usize, rate: u32) -> Self {
        let fade_frames = fade_frames(rate);
        let fade = (1..=fade_frames)
            .map(|k| {
                let x = k as f64 / fade_frames as f64;
                (0.5 * (1.0 + (std::f64::consts::PI * x).cos())) as f32
            })
            .collect();
        Self {
            live: Slots::new(voices),
            parked: Slots::new(voices),
            seek: Seek::Idle,
            pending: Vec::with_capacity(MAX_PENDING_STARTS),
            fade,
            mixed_to: 0,
            seq: 0,
            volumes: Volumes::UNITY,
            gain: HEADROOM,
            saturated: 0,
            counts: Counts::default(),
            dropped_starts: 0,
            last_end: 0,
            envelope: None,
        }
    }

    #[must_use]
    pub fn mixed_to(&self) -> u64 {
        self.mixed_to
    }

    #[must_use]
    pub fn active(&self) -> usize {
        self.live.voices.iter().filter(|v| v.active).count()
    }

    pub(crate) fn voices(&self) -> usize {
        self.live.voices.len()
    }

    #[must_use]
    pub fn sounding(&self) -> usize {
        self.live.sounding() + self.pending.len() + self.parked.sounding()
    }

    #[must_use]
    pub fn steals(&self) -> u64 {
        self.counts.steals
    }

    #[must_use]
    pub fn cuts(&self) -> u64 {
        self.counts.cuts
    }

    #[must_use]
    pub fn hard_cuts(&self) -> u64 {
        self.counts.hard_cuts
    }

    #[must_use]
    pub fn last_end(&self) -> u64 {
        u64::try_from(self.last_end).unwrap_or(0)
    }

    #[must_use]
    pub fn dropped_starts(&self) -> u64 {
        self.dropped_starts
    }

    #[must_use]
    pub fn pending(&self) -> usize {
        self.pending.len()
    }

    #[must_use]
    pub fn can_start(&self) -> bool {
        self.pending.len() < MAX_PENDING_STARTS
    }

    #[must_use]
    pub fn saturated(&self) -> u64 {
        self.saturated
    }

    #[must_use]
    pub const fn volume(&self, channel: Channel) -> f32 {
        self.volumes.get(channel)
    }

    pub fn set_volume(&mut self, channel: Channel, volume: f32) -> Result<(), InvalidVolume> {
        if !(0.0..=MAX_VOLUME).contains(&volume) {
            return Err(InvalidVolume(volume));
        }
        self.volumes.set(channel, volume);
        Ok(())
    }

    pub fn set_gain(&mut self, gain: f32) -> Result<(), InvalidGain> {
        self.gain = Gain::new(gain)?.get();
        Ok(())
    }

    #[must_use]
    pub fn gain(&self) -> f32 {
        self.gain
    }

    pub fn stop_all(&mut self) {
        self.silence();
        self.envelope = None;
    }

    fn silence(&mut self) {
        self.live.stop();
        self.parked.stop();
        self.seek = Seek::Idle;
        self.pending.clear();
    }

    pub fn ring_out(&mut self, fade: i64, end: i64) {
        self.envelope = Some(Envelope {
            fade: fade.min(end),
            end,
            ended: false,
        });
    }

    #[must_use]
    pub fn rung_out(&self) -> bool {
        self.envelope.is_some_and(|e| e.ended)
    }

    pub fn trigger(
        &mut self,
        bank: &SoundBank,
        id: SoundId,
        at: u64,
        channel: Channel,
    ) -> Option<u64> {
        let sound = bank.slot(id)?;
        let mut start = at.max(self.mixed_to);
        if let Seek::Placed { from, .. } = self.seek {
            start = start.max(u64::try_from(from).unwrap_or(0));
        }
        if self.envelope.is_some_and(|e| signed(start) >= e.end) {
            return None;
        }
        if self.pending.len() >= MAX_PENDING_STARTS {
            self.dropped_starts += 1;
            return None;
        }
        self.seq += 1;
        let voice = Voice {
            active: true,
            id,
            channel,
            sound,
            start: signed(start),
            seq: self.seq,
            cut: i64::MAX,
        };
        let key = (voice.start, self.seq);
        let i = self.pending.partition_point(|p| (p.start, p.seq) > key);
        self.pending.insert(i, voice);
        Some(start)
    }

    pub(crate) fn park(&mut self, slots: &Slots, seq: u64, at: i64) {
        self.stop_all();
        for (p, s) in self.parked.all_mut().zip(slots.all()) {
            *p = *s;
        }
        self.seq = self.seq.max(seq);
        self.seek = Seek::Parked { at };
    }

    pub(crate) fn place(&mut self, frame: i64) {
        if let Seek::Parked { at } = self.seek {
            self.seek = Seek::Placed {
                from: frame.max(signed(self.mixed_to)),
                by: frame.saturating_sub(at),
            };
        }
    }

    fn enter(&mut self, by: i64) {
        for (v, p) in self.live.all_mut().zip(self.parked.all_mut()) {
            *v = p.shifted(by);
            p.active = false;
        }
        self.seek = Seek::Idle;
    }

    fn mix(
        &mut self,
        bank: &SoundBank,
        out: &mut [f32],
        volumes: Volumes,
        (block_start, from, to): (i64, i64, i64),
    ) {
        let fade = &self.fade;
        let mut last_end = self.last_end;
        for v in self.live.all_mut().filter(|v| v.active) {
            if v.start >= to {
                continue;
            }
            let volume = volumes.get(v.channel);
            let Some(sound) = bank.stored(v.sound) else {
                v.active = false;
                continue;
            };
            let first = v.start.max(from);
            let src_end = v.end(sound, fade.len());
            let last = src_end.min(to);
            for s in first..last {
                #[expect(
                    clippy::indexing_slicing,
                    reason = "`s` is below `cut` plus the fade length, so the fade index is in bounds"
                )]
                let g = if s < v.cut {
                    volume
                } else {
                    fade[(s - v.cut) as usize] * volume
                };
                let (l, r) = sound.frame((s - v.start) as usize);
                let o = (s - block_start) as usize * CHANNELS;
                #[expect(
                    clippy::indexing_slicing,
                    reason = "`s` is below `to`, at most the block's end, so the frame is inside `out`"
                )]
                {
                    out[o] += l * g;
                    out[o + 1] += r * g;
                }
            }
            if src_end <= to {
                v.active = false;
                last_end = last_end.max(src_end);
            }
        }
        self.last_end = last_end;
    }

    pub fn render(&mut self, bank: &SoundBank, out: &mut [f32]) {
        let (block_start, block_end) = self.sum(bank, out, self.volumes);
        let gain = self.gain;
        for x in out.iter_mut() {
            let y = *x * gain;
            if y.abs() > SOFT_CLIP_KNEE {
                self.saturated += 1;
            }
            *x = soft_clip(y);
        }
        if let Some(e) = self.envelope.filter(|e| e.fade < block_end) {
            for (f, frame) in (block_start..).zip(out.as_chunks_mut::<CHANNELS>().0) {
                let g = e.gain(f);
                for x in frame {
                    *x *= g;
                }
            }
        }
    }

    pub fn mix_raw(&mut self, bank: &SoundBank, out: &mut [f32]) {
        self.sum(bank, out, Volumes::UNITY);
    }

    fn sum(&mut self, bank: &SoundBank, out: &mut [f32], volumes: Volumes) -> (i64, i64) {
        out.fill(0.0);
        let block_start = signed(self.mixed_to);
        let block_end = block_start + (out.len() / CHANNELS) as i64;
        let mut pos = block_start;
        loop {
            let next = self.pending.last().filter(|p| p.start < block_end).copied();
            let seek = match self.seek {
                Seek::Placed { from, by } if from < block_end => Some((from, by)),
                _ => None,
            };
            let end = self
                .envelope
                .filter(|e| !e.ended && e.end < block_end)
                .map(|e| e.end.max(pos));
            let until = next
                .map_or(block_end, |p| p.start)
                .min(seek.map_or(block_end, |(from, _)| from))
                .min(end.unwrap_or(block_end));
            if until > pos {
                self.mix(bank, out, volumes, (block_start, pos, until));
                pos = until;
            }
            if let Some(end) = end
                && end <= until
            {
                self.silence();
                if let Some(e) = &mut self.envelope {
                    e.ended = true;
                }
                continue;
            }
            if let Some((from, by)) = seek
                && from <= until
            {
                self.enter(by);
                continue;
            }
            let Some(voice) = next else { break };
            self.pending.pop();
            self.live.apply(voice, &mut self.counts);
        }
        self.mixed_to = block_end as u64;
        (block_start, block_end)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn soft_clip_is_the_identity_up_to_the_knee() {
        let mut checked = 0;
        for k in -8_000..=8_000 {
            let x = k as f32 / 10_000.0;
            assert_eq!(soft_clip(x).to_bits(), x.to_bits(), "{x}");
            checked += 1;
        }
        assert_eq!(checked, 16_001);
        assert_eq!(soft_clip(SOFT_CLIP_KNEE), SOFT_CLIP_KNEE);
        assert_eq!(soft_clip(-SOFT_CLIP_KNEE), -SOFT_CLIP_KNEE);
    }

    #[test]
    fn soft_clip_saturates_smoothly_within_full_scale() {
        assert!((soft_clip(0.9) - 0.892_423_4).abs() < 1e-6);
        assert!((soft_clip(-1.0) + 0.952_318_8).abs() < 1e-6);
        let mut prev = soft_clip(SOFT_CLIP_KNEE);
        let mut x = SOFT_CLIP_KNEE;
        let mut reached_full_scale = false;
        while x.is_finite() {
            x = x.next_up() * 1.001;
            let y = soft_clip(x);
            for y in [y, -soft_clip(-x)] {
                assert!(y > SOFT_CLIP_KNEE && y <= 1.0, "{x}: {y}");
                assert!(y >= prev, "{x}: {y} < {prev}");
            }
            prev = y;
            reached_full_scale |= y == 1.0;
        }
        assert!(reached_full_scale);
        assert_eq!(soft_clip(f32::MAX), 1.0);
        assert_eq!(soft_clip(f32::NEG_INFINITY), -1.0);
        assert_eq!(soft_clip(f32::NAN), 0.0);
        assert_eq!(soft_clip(-f32::NAN), 0.0);
    }

    #[test]
    fn a_fade_of_zero_frames_still_steals() {
        let sound = || crate::Sound::mono(vec![8_192; 4]);
        let bank = SoundBank::from_sounds(400, vec![sound(), sound()]);
        let mut m = Mixer::new(1, 400);
        m.trigger(&bank, SoundId(0), 0, Channel::Key).unwrap();
        m.trigger(&bank, SoundId(1), 2, Channel::Key).unwrap();
        let mut out = [0.0; 12];
        m.render(&bank, &mut out);
        assert_eq!(m.steals(), 1);
        let left: Vec<f32> = out.iter().step_by(2).copied().collect();
        assert_eq!(left, [0.125; 6]);
    }

    #[test]
    fn invalid_volumes_are_refused_and_not_applied() {
        let bank = SoundBank::from_sounds(400, vec![crate::Sound::mono(vec![8_192; 2])]);
        let mut m = Mixer::new(1, 400);
        for v in [
            f32::NAN,
            f32::INFINITY,
            f32::NEG_INFINITY,
            -0.5,
            16.01,
            f32::MAX,
        ] {
            for c in Channel::ALL {
                assert!(m.set_volume(c, v).is_err(), "{c:?} {v}");
            }
        }
        for c in Channel::ALL {
            assert_eq!(m.set_volume(c, 0.0), Ok(()));
            assert_eq!(m.set_volume(c, MAX_VOLUME), Ok(()));
        }
        assert_eq!(m.set_volume(Channel::Key, 0.5), Ok(()));
        assert_eq!(m.set_volume(Channel::System, 0.0), Ok(()));
        m.trigger(&bank, SoundId(0), 0, Channel::Key).unwrap();
        let mut out = [0.0; 4];
        m.render(&bank, &mut out);
        assert_eq!(out, [0.0625; 4]);
    }

    #[test]
    fn starts_beyond_the_pending_cap_are_dropped_and_counted() {
        let bank = SoundBank::from_sounds(400, vec![crate::Sound::mono(vec![1; 2])]);
        let mut m = Mixer::new(4, 400);
        for k in 0..MAX_PENDING_STARTS as u64 {
            assert_eq!(m.trigger(&bank, SoundId(0), k, Channel::Key), Some(k));
        }
        assert_eq!(m.trigger(&bank, SoundId(0), 0, Channel::Key), None);
        assert_eq!(m.dropped_starts(), 1);
        let mut out = vec![0.0; 2 * 2 * MAX_PENDING_STARTS];
        m.render(&bank, &mut out);
        assert!(m.trigger(&bank, SoundId(0), 0, Channel::Key).is_some());
    }
}
