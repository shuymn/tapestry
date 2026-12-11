#![deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use ::audio::{AudioEngine, AudioOutput, OutputError, SoundCmd};
use bms_model::{Lane, SoundId, TimeUs};
use eval::{JudgeEvent, JudgeEventKind};

use crate::logic::EventSink;

#[derive(Debug)]
pub struct AudioSink {
    cmds: rtrb::Producer<SoundCmd>,
    dropped: Arc<AtomicU64>,
    accepted: Arc<AtomicU64>,
    shift: TimeUs,
    keys: bool,
}

impl AudioSink {
    #[must_use]
    pub fn is_abandoned(&self) -> bool {
        self.cmds.is_abandoned()
    }

    #[must_use]
    pub fn without_key_sounds(self) -> Self {
        Self {
            keys: false,
            ..self
        }
    }
}

impl EventSink for AudioSink {
    fn receive(&mut self, ev: &JudgeEvent) {
        let JudgeEventKind::PlaySound { lane, sound } = ev.kind else {
            return;
        };
        self.key_sound(lane, sound, ev.origin.unwrap_or(ev.time));
    }

    fn key_sound(&mut self, _lane: Lane, sound: SoundId, origin: TimeUs) {
        if !self.keys {
            return;
        }
        let cmd = SoundCmd {
            sound,
            origin: TimeUs(origin.0.saturating_add(self.shift.0)),
        };
        if self.cmds.push(cmd).is_err() {
            self.dropped.fetch_add(1, Ordering::Relaxed);
        } else {
            self.accepted.fetch_add(1, Ordering::Release);
        }
    }
}

#[derive(Debug)]
pub struct AudioQueue {
    cmds: rtrb::Consumer<SoundCmd>,
    dropped: Arc<AtomicU64>,
    accepted: Arc<AtomicU64>,
}

impl AudioQueue {
    pub fn commands(&mut self) -> &mut rtrb::Consumer<SoundCmd> {
        &mut self.cmds
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.cmds.is_empty()
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.cmds.slots()
    }

    #[must_use]
    pub fn dropped(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
    }

    #[must_use]
    pub fn accepted(&self) -> u64 {
        self.accepted.load(Ordering::Acquire)
    }

    #[must_use]
    pub fn accepted_count(&self) -> Arc<AtomicU64> {
        Arc::clone(&self.accepted)
    }
}

#[must_use]
pub fn audio_link(capacity: usize) -> (AudioSink, AudioQueue) {
    audio_link_at(capacity, TimeUs(0))
}

#[must_use]
pub fn audio_link_at(capacity: usize, origin: TimeUs) -> (AudioSink, AudioQueue) {
    let (producer, consumer) = rtrb::RingBuffer::new(capacity);
    let dropped = Arc::new(AtomicU64::new(0));
    let accepted = Arc::new(AtomicU64::new(0));
    (
        AudioSink {
            cmds: producer,
            dropped: Arc::clone(&dropped),
            accepted: Arc::clone(&accepted),
            shift: origin,
            keys: true,
        },
        AudioQueue {
            cmds: consumer,
            dropped,
            accepted,
        },
    )
}

#[derive(Debug)]
pub struct RunnerAudio<O> {
    engine: AudioEngine,
    output: O,
}

impl<O: AudioOutput + Wakes> RunnerAudio<O> {
    #[must_use]
    pub fn new(engine: AudioEngine, output: O) -> Self {
        Self { engine, output }
    }

    #[must_use]
    pub fn engine(&self) -> &AudioEngine {
        &self.engine
    }

    pub(crate) fn engine_mut(&mut self) -> &mut AudioEngine {
        &mut self.engine
    }

    #[must_use]
    pub fn output(&self) -> &O {
        &self.output
    }

    pub(crate) fn step(
        &mut self,
        now: TimeUs,
        through: bool,
        queue: &mut AudioQueue,
    ) -> Result<(), OutputError> {
        loop {
            let at = self.output.next_wake();
            if at > now || (at == now && !through) {
                return Ok(());
            }
            self.wake(queue)?;
        }
    }

    pub(crate) fn next_wake(&self) -> TimeUs {
        self.output.next_wake()
    }

    pub(crate) fn wake(&mut self, queue: &mut AudioQueue) -> Result<(), OutputError> {
        self.engine
            .step(&mut self.output, queue.commands())
            .map(|_| ())
    }

    pub(crate) fn wake_admitting(
        &mut self,
        queue: &mut AudioQueue,
        admit: &mut dyn FnMut() -> bool,
    ) -> Result<Option<bool>, OutputError> {
        self.engine
            .step_admitting(&mut self.output, queue.commands(), admit)
            .map(|r| r.transport)
    }

    pub(crate) fn cancel(&mut self, queue: &mut AudioQueue) {
        self.engine.stop();
        while queue.commands().pop().is_ok() {}
    }
}

pub trait Wakes {
    fn next_wake(&self) -> TimeUs;
}

impl Wakes for ::audio::SimDevice {
    fn next_wake(&self) -> TimeUs {
        ::audio::SimDevice::next_wake(self)
    }
}

impl<O: AudioOutput + Wakes> Wakes for ::audio::RecordingOutput<O> {
    fn next_wake(&self) -> TimeUs {
        self.inner().next_wake()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(kind: JudgeEventKind, origin: Option<TimeUs>) -> JudgeEvent {
        JudgeEvent {
            seq: 0,
            time: TimeUs(5_000),
            origin,
            kind,
        }
    }

    #[test]
    fn only_key_sounds_are_sent_and_a_full_queue_counts_drops() {
        let (mut sink, mut queue) = audio_link(1);
        let play = JudgeEventKind::PlaySound {
            lane: Lane::SCRATCH,
            sound: SoundId(7),
        };
        sink.receive(&event(JudgeEventKind::SongEnd, None));
        sink.receive(&event(play, Some(TimeUs(4_321))));
        sink.receive(&event(play, Some(TimeUs(4_322))));
        assert_eq!(queue.dropped(), 1);
        assert_eq!(
            queue.commands().pop(),
            Ok(SoundCmd {
                sound: SoundId(7),
                origin: TimeUs(4_321)
            })
        );
        assert!(queue.commands().pop().is_err());
        sink.receive(&event(play, None));
        assert_eq!(queue.commands().pop().unwrap().origin, TimeUs(5_000));
    }

    #[test]
    fn a_play_away_from_the_output_origin_moves_each_origin_onto_it() {
        let (mut sink, mut queue) = audio_link_at(2, TimeUs(2_500_000));
        let play = JudgeEventKind::PlaySound {
            lane: Lane::SCRATCH,
            sound: SoundId(3),
        };
        sink.receive(&event(play, Some(TimeUs(-4_321))));
        assert_eq!(
            queue.commands().pop(),
            Ok(SoundCmd {
                sound: SoundId(3),
                origin: TimeUs(2_495_679)
            })
        );
    }
}
