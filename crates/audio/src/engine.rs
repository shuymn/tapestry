#![deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use bms_model::{BgmEvent, SoundId, TimeUs};
use rtrb::Consumer;

use crate::CHANNELS;
use crate::bank::SoundBank;
use crate::clock::MixClock;
use crate::mixer::{Channel, InvalidGain, InvalidVolume, Mixer};
use crate::output::{AudioOutput, OutputError};
use crate::seek::{BgmSchedule, FrameLine, ScheduledSound, SeekPlan, SeekSource, schedule_hash};
use crate::system::SystemVoices;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SoundCmd {
    pub sound: SoundId,
    pub origin: TimeUs,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScheduledKind {
    Key { origin: TimeUs },
    Bgm { time: TimeUs },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Scheduled {
    pub sound: SoundId,
    pub kind: ScheduledKind,
    pub frame: u64,
    pub at: Option<TimeUs>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StepReport {
    pub frames: u32,
    pub commands: u32,
    pub bgm_started: u32,
    pub underrun: bool,
    pub at: Option<TimeUs>,
    pub active_voices: usize,
    pub bgm_left: usize,
    pub transport: Option<bool>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum EngineError {
    #[error("the output's rate or period is zero")]
    ZeroRateOrPeriod,
    #[error("the sound bank is at {bank} Hz but the output runs at {output} Hz")]
    RateMismatch { bank: u32, output: u32 },
}

pub type ChartSounds = (Arc<SoundBank>, BgmSchedule);

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum SeekError {
    #[error("the seek was planned for another engine or schedule")]
    Source,
    #[error(
        "the seek was planned at {plan_rate} Hz in {plan_period}-frame passes but the output runs at {rate} Hz in {period}-frame passes"
    )]
    Line {
        plan_rate: u32,
        plan_period: u32,
        rate: u32,
        period: u32,
    },
    #[error("the seek's frame {frame} is already written (up to {written})")]
    Late { frame: i64, written: u64 },
    #[error("the play is ringing out; a seek starts the next play")]
    RingingOut,
}

static NEXT_ENGINE: AtomicU64 = AtomicU64::new(0);

fn output_time(origin: TimeUs, offset: TimeUs, t: TimeUs) -> TimeUs {
    TimeUs(origin.0.saturating_add(t.0).saturating_sub(offset.0))
}

#[derive(Debug)]
pub struct AudioEngine {
    id: u64,
    chart: u64,
    bank: Arc<SoundBank>,
    mixer: Mixer,
    clock: MixClock,
    rate: u32,
    period: u32,
    period_us: i64,
    bgm: Vec<ScheduledSound>,
    bgm_hash: u64,
    next_bgm: usize,
    output_offset: TimeUs,
    play_origin: TimeUs,
    seek_to: Option<(TimeUs, usize)>,
    ring_out: Option<(TimeUs, TimeUs)>,
    ring_end: Option<i64>,
    held: Option<TimeUs>,
    scheduled: Vec<Scheduled>,
    scheduled_dropped: u64,
    underruns: u64,
    deferred_wakes: u64,
    system: SystemVoices,
}

impl AudioEngine {
    pub fn new(
        bank: Arc<SoundBank>,
        bgm: &[BgmEvent],
        rate: u32,
        period: u32,
        voices: usize,
        schedule_log: usize,
    ) -> Result<Self, EngineError> {
        let bgm = bgm.iter().map(|&e| ScheduledSound::from(e)).collect();
        Self::with_schedule(bank, bgm, rate, period, voices, schedule_log)
    }

    pub fn with_schedule(
        bank: Arc<SoundBank>,
        bgm: Vec<ScheduledSound>,
        rate: u32,
        period: u32,
        voices: usize,
        schedule_log: usize,
    ) -> Result<Self, EngineError> {
        if rate == 0 || period == 0 {
            return Err(EngineError::ZeroRateOrPeriod);
        }
        if bank.rate() != rate {
            return Err(EngineError::RateMismatch {
                bank: bank.rate(),
                output: rate,
            });
        }
        Ok(Self {
            id: NEXT_ENGINE.fetch_add(1, Ordering::Relaxed),
            chart: 0,
            bank,
            mixer: Mixer::new(voices, rate),
            clock: MixClock::new(rate, period),
            rate,
            period,
            period_us: i64::from(period) * 1_000_000 / i64::from(rate),
            bgm_hash: schedule_hash(&bgm),
            bgm,
            next_bgm: 0,
            output_offset: TimeUs(0),
            play_origin: TimeUs(0),
            seek_to: None,
            ring_out: None,
            ring_end: None,
            held: None,
            scheduled: Vec::with_capacity(schedule_log),
            scheduled_dropped: 0,
            underruns: 0,
            deferred_wakes: 0,
            system: SystemVoices::new(rate),
        })
    }

    #[must_use]
    pub fn clock(&self) -> &MixClock {
        &self.clock
    }

    #[must_use]
    pub fn mixer(&self) -> &Mixer {
        &self.mixer
    }

    #[must_use]
    pub fn written(&self) -> u64 {
        self.mixer.mixed_to()
    }

    #[must_use]
    pub fn underruns(&self) -> u64 {
        self.underruns
    }

    #[must_use]
    pub fn deferred_wakes(&self) -> u64 {
        self.deferred_wakes
    }

    #[must_use]
    pub fn scheduled_dropped(&self) -> u64 {
        self.scheduled_dropped
    }

    pub const fn play_tone(&mut self) {
        self.system.start_tone();
    }

    #[must_use]
    pub const fn tone_sounding(&self) -> bool {
        self.system.tone_sounding()
    }

    #[must_use]
    pub const fn system(&self) -> &SystemVoices {
        &self.system
    }

    pub const fn system_mut(&mut self) -> &mut SystemVoices {
        &mut self.system
    }

    pub fn set_volume(&mut self, channel: Channel, volume: f32) -> Result<(), InvalidVolume> {
        self.mixer.set_volume(channel, volume)
    }

    pub fn set_gain(&mut self, gain: f32) -> Result<(), InvalidGain> {
        self.mixer.set_gain(gain)
    }

    pub fn set_output_offset(&mut self, offset: TimeUs) {
        self.output_offset = offset;
    }

    pub fn restart(&mut self, origin: TimeUs) {
        self.mixer.stop_all();
        self.next_bgm = 0;
        self.seek_to = None;
        self.clear_ring_out();
        self.play_origin = origin;
        self.held = None;
    }

    pub const fn hold_transport(&mut self, commit_at: TimeUs) {
        self.held = Some(commit_at);
    }

    fn clear_ring_out(&mut self) {
        self.ring_out = None;
        self.ring_end = None;
    }

    pub fn ring_out(&mut self, fade_at: TimeUs, end_at: TimeUs) {
        self.ring_out = Some((fade_at.min(end_at), end_at));
        self.ring_end = None;
    }

    #[must_use]
    pub fn schedule(&self) -> &[ScheduledSound] {
        &self.bgm
    }

    #[must_use]
    pub fn seek_source(&self) -> SeekSource {
        SeekSource {
            engine: self.id,
            bank: Arc::clone(&self.bank),
            schedule: self.bgm_hash,
            chart: self.chart,
            voices: self.mixer.voices(),
        }
    }

    #[must_use]
    pub fn frame_line(&self) -> FrameLine {
        self.frame_line_at(self.play_origin)
    }

    #[must_use]
    pub fn frame_line_at(&self, origin: TimeUs) -> FrameLine {
        let anchor = self.clock.anchor_us().unwrap_or(0);
        FrameLine {
            rate: self.rate,
            period: self.period,
            block_start: self.written(),
            base_us: origin
                .0
                .saturating_sub(self.output_offset.0)
                .saturating_sub(anchor),
        }
    }

    pub fn seek(&mut self, plan: &SeekPlan) -> Result<(), SeekError> {
        if plan.engine() != self.id || plan.chart() != self.chart {
            return Err(SeekError::Source);
        }
        if self.ring_out.is_some() || self.ring_end.is_some() {
            return Err(SeekError::RingingOut);
        }
        let line = plan.line();
        if (line.rate, line.period) != (self.rate, self.period) {
            return Err(SeekError::Line {
                plan_rate: line.rate,
                plan_period: line.period,
                rate: self.rate,
                period: self.period,
            });
        }
        let frame = self.frame_line().frame(plan.time());
        if frame < i64::try_from(self.written()).unwrap_or(i64::MAX) {
            return Err(SeekError::Late {
                frame,
                written: self.written(),
            });
        }
        self.mixer.park(plan.slots(), plan.seq(), plan.at());
        self.next_bgm = plan.split();
        self.seek_to = Some((plan.time(), plan.budget()));
        Ok(())
    }

    #[must_use]
    pub fn bgm_left(&self) -> usize {
        self.bgm.len() - self.next_bgm
    }

    pub fn stop(&mut self) {
        self.mixer.stop_all();
        self.next_bgm = self.bgm.len();
        self.seek_to = None;
        self.clear_ring_out();
        self.held = None;
    }

    pub fn replace(
        &mut self,
        bank: Arc<SoundBank>,
        bgm: BgmSchedule,
    ) -> Result<ChartSounds, ChartSounds> {
        if bank.rate() != self.bank.rate() {
            return Err((bank, bgm));
        }
        self.mixer.stop_all();
        let (events, hash) = bgm.into_parts();
        let old_bank = std::mem::replace(&mut self.bank, bank);
        let old_bgm = std::mem::replace(&mut self.bgm, events);
        let old_hash = std::mem::replace(&mut self.bgm_hash, hash);
        self.chart = self.chart.wrapping_add(1);
        self.next_bgm = self.bgm.len();
        self.seek_to = None;
        self.clear_ring_out();
        Ok((old_bank, BgmSchedule::from_parts(old_bgm, old_hash)))
    }

    #[must_use]
    pub fn bank(&self) -> &Arc<SoundBank> {
        &self.bank
    }

    pub fn drain_scheduled(&mut self, mut f: impl FnMut(&Scheduled)) {
        self.scheduled.iter().for_each(&mut f);
        self.scheduled.clear();
    }

    fn start(
        &mut self,
        sound: SoundId,
        channel: Channel,
        kind: ScheduledKind,
        target: u64,
    ) -> bool {
        let Some(frame) = self.mixer.trigger(&self.bank, sound, target, channel) else {
            return false;
        };
        if self.scheduled.len() < self.scheduled.capacity() {
            self.scheduled.push(Scheduled {
                sound,
                kind,
                frame,
                at: self.clock.time_at(frame),
            });
        } else {
            self.scheduled_dropped += 1;
        }
        true
    }

    pub fn step(
        &mut self,
        out: &mut impl AudioOutput,
        cmds: &mut Consumer<SoundCmd>,
    ) -> Result<StepReport, OutputError> {
        self.step_admitting(out, cmds, &mut || true)
    }

    pub fn step_admitting(
        &mut self,
        out: &mut impl AudioOutput,
        cmds: &mut Consumer<SoundCmd>,
        admit: &mut dyn FnMut() -> bool,
    ) -> Result<StepReport, OutputError> {
        let wake = out.wait();
        let mut report = StepReport::default();
        if wake.priming {
            out.write(|buf| {
                report.frames = (buf.len() / CHANNELS) as u32;
                self.mixer.render(&self.bank, buf);
                self.system
                    .mix_into(buf, self.mixer.volume(Channel::System));
            })?;
            report.active_voices = self.mixer.sounding();
            report.bgm_left = self.bgm.len() - self.next_bgm;
            return Ok(report);
        }
        report.at = Some(wake.at);
        if wake.padding == 0 && self.written() > 0 {
            self.underruns += 1;
            report.underrun = true;
            self.clock.reset();
        }
        self.clock
            .observe(wake.queued_from, TimeUs(wake.at.0 + self.period_us));
        while self.mixer.can_start() {
            let Ok(cmd) = cmds.pop() else { break };
            report.commands += 1;
            let target = self.clock.frame_at(cmd.origin).unwrap_or(0);
            let kind = ScheduledKind::Key { origin: cmd.origin };
            self.start(cmd.sound, Channel::Key, kind, target);
        }
        let mut deferred = !self.mixer.can_start() && !cmds.is_empty();
        out.write(|buf| {
            let block_end = self.written() + (buf.len() / CHANNELS) as u64;
            let mut budget = usize::MAX;
            let mut held = false;
            if let Some(at) = self.held {
                let frame = self.frame_line().frame(at);
                if frame < i64::try_from(block_end).unwrap_or(i64::MAX) {
                    self.held = None;
                    let admitted = admit();
                    report.transport = Some(admitted);
                    if !admitted {
                        self.stop();
                    }
                } else {
                    held = true;
                }
            }
            if let Some((t, left)) = self.seek_to.filter(|_| !held) {
                let frame = self.frame_line().frame(t);
                if frame < i64::try_from(block_end).unwrap_or(i64::MAX) {
                    self.mixer.place(frame);
                    self.seek_to = None;
                    if frame >= i64::try_from(self.written()).unwrap_or(i64::MAX) {
                        budget = left;
                    }
                } else {
                    held = true;
                }
            }
            if let Some((fade_at, end_at)) = self.ring_out {
                let line = self.frame_line();
                let (fade, end) = (line.frame(fade_at), line.frame(end_at));
                if fade < i64::try_from(block_end).unwrap_or(i64::MAX) {
                    self.mixer.ring_out(fade, end);
                    self.ring_out = None;
                    self.ring_end = Some(end);
                }
            }
            while let Some(&event) = self.bgm.get(self.next_bgm).filter(|_| !held) {
                let at = output_time(self.play_origin, self.output_offset, event.time);
                let target = self.clock.frame_at(at).unwrap_or(0);
                if self
                    .ring_end
                    .is_some_and(|end| i64::try_from(target).unwrap_or(i64::MAX) >= end)
                {
                    self.next_bgm = self.bgm.len();
                    break;
                }
                if target >= block_end {
                    break;
                }
                if !self.mixer.can_start() || budget == 0 {
                    deferred = true;
                    break;
                }
                self.next_bgm += 1;
                report.bgm_started += 1;
                let kind = ScheduledKind::Bgm { time: event.time };
                if self.start(event.sound, event.channel, kind, target) {
                    budget -= 1;
                }
            }
            report.frames = (buf.len() / CHANNELS) as u32;
            self.mixer.render(&self.bank, buf);
            self.system
                .mix_into(buf, self.mixer.volume(Channel::System));
            if self.mixer.rung_out() {
                self.seek_to = None;
                self.next_bgm = self.bgm.len();
            }
        })?;
        if deferred {
            self.deferred_wakes += 1;
        }
        report.active_voices = self.mixer.sounding();
        report.bgm_left = self.bgm.len() - self.next_bgm;
        Ok(report)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use bms_model::{BgmEvent, SoundId, TimeUs};

    use super::AudioEngine;
    use crate::bank::SoundBank;
    use crate::seek::{BgmSchedule, HASHED, ScheduledSound};

    #[test]
    fn replace_does_not_hash_the_schedule() {
        let bank = || Arc::new(SoundBank::from_sounds(48_000, Vec::new()));
        let mut e = AudioEngine::new(bank(), &[], 48_000, 480, 4, 4).unwrap();
        let events: Vec<ScheduledSound> = (0..500_000)
            .map(|k| {
                ScheduledSound::from(BgmEvent {
                    time: TimeUs(k),
                    sound: SoundId(0),
                })
            })
            .collect();
        let before = HASHED.with(std::cell::Cell::get);
        let schedule = BgmSchedule::new(events);
        assert_eq!(HASHED.with(std::cell::Cell::get), before + 1);
        let (_, old) = e.replace(bank(), schedule).unwrap();
        assert!(old.events().is_empty());
        assert_eq!(HASHED.with(std::cell::Cell::get), before + 1);
        assert_eq!(e.bgm_left(), 0);
    }
}
