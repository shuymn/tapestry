use bms_model::TimeUs;

use crate::CHANNELS;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Wake {
    pub queued_from: u64,
    pub at: TimeUs,
    pub padding: u32,
    pub priming: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum OutputError {
    #[error("the audio device went away")]
    DeviceLost,
    #[error("the audio device stopped signaling buffer events")]
    Stalled,
    #[error("the audio device failed ({0:#010x})")]
    Failed(i32),
}

pub const MAX_QUEUE_PERIODS: u32 = 3;

pub trait AudioOutput {
    fn rate(&self) -> u32;
    fn period(&self) -> u32;
    fn wait(&mut self) -> Wake;
    fn write(&mut self, f: impl FnOnce(&mut [f32])) -> Result<(), OutputError>;
    fn queue_periods(&self) -> Option<u32> {
        None
    }
    fn set_queue_periods(&mut self, periods: u32) -> Option<u32> {
        let _ = periods;
        None
    }
}

#[derive(Clone, Debug)]
pub struct RecordingOutput<O> {
    inner: O,
    samples: Vec<f32>,
    dropped: u64,
}

impl<O: AudioOutput> RecordingOutput<O> {
    #[must_use]
    pub fn new(inner: O, capacity: usize) -> Self {
        Self {
            inner,
            samples: Vec::with_capacity(capacity * CHANNELS),
            dropped: 0,
        }
    }

    #[must_use]
    pub fn samples(&self) -> &[f32] {
        &self.samples
    }

    #[must_use]
    pub fn dropped(&self) -> u64 {
        self.dropped
    }

    #[must_use]
    pub fn inner(&self) -> &O {
        &self.inner
    }
}

impl<O: AudioOutput> AudioOutput for RecordingOutput<O> {
    fn rate(&self) -> u32 {
        self.inner.rate()
    }

    fn period(&self) -> u32 {
        self.inner.period()
    }

    fn wait(&mut self) -> Wake {
        self.inner.wait()
    }

    fn queue_periods(&self) -> Option<u32> {
        self.inner.queue_periods()
    }

    fn set_queue_periods(&mut self, periods: u32) -> Option<u32> {
        self.inner.set_queue_periods(periods)
    }

    fn write(&mut self, f: impl FnOnce(&mut [f32])) -> Result<(), OutputError> {
        let samples = &mut self.samples;
        let dropped = &mut self.dropped;
        self.inner.write(|buf| {
            f(buf);
            let room = samples.capacity() - samples.len();
            let keep = buf.len().min(room);
            samples.extend_from_slice(&buf[..keep]);
            *dropped += ((buf.len() - keep) / CHANNELS) as u64;
        })
    }
}
