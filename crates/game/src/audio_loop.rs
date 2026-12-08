#![deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]

use std::sync::Arc;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use ::audio::{
    AudioEngine, AudioOutput, BgmSchedule, Channel, FrameLine, Gain, GenId, InvalidVolume,
    MAX_VOLUME, OutputError, PREVIEW_STARTS, PreviewStart, RESERVED_KINDS, SYSTEM_INSTALLS,
    SYSTEM_KINDS, SYSTEM_RETURNS, SYSTEM_STARTS, ScheduledKind, SeekSource, Sound, SoundBank,
    SystemGeneration, SystemInstall, SystemKind, SystemSnapshot, SystemStart,
};
use bms_model::TimeUs;

use crate::restore::{Restore, Restored};
use crate::sound::{AudioQueue, audio_link};

type RetiredPlay = (AudioQueue, Option<Box<Restore>>);

#[cfg(debug_assertions)]
thread_local! {
    static IN_STEP: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

#[cfg(debug_assertions)]
struct InStep;

#[cfg(debug_assertions)]
impl InStep {
    fn enter() -> Self {
        IN_STEP.set(true);
        Self
    }
}

#[cfg(debug_assertions)]
impl Drop for InStep {
    fn drop(&mut self) {
        IN_STEP.set(false);
    }
}

#[derive(Debug)]
struct Kept(Option<Box<Restore>>);

impl Kept {
    fn get(&self) -> Option<&Restore> {
        self.0.as_deref()
    }

    fn give(mut self) -> Option<Box<Restore>> {
        self.0.take()
    }
}

impl Drop for Kept {
    fn drop(&mut self) {
        #[cfg(debug_assertions)]
        debug_assert!(
            self.0.is_none() || !IN_STEP.get(),
            "a restore freed on the audio thread"
        );
    }
}

const LINE_READS: usize = 64;

const CONTROL_CAPACITY: usize = 16;
const RETIRED_CAPACITY: usize = 1;
const LOADS_CAPACITY: usize = 1;

pub const SWITCH_TIMEOUT: Duration = Duration::from_secs(2);

pub const SEQ_LIMIT: u64 = 1 << 63;
pub const TERMINAL: u64 = u64::MAX;
pub const RESERVED_HEADROOM: usize = RESERVED_KINDS.len();

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum SystemStartError {
    #[error("the system sounds' start ring is full")]
    Full,
    #[error("the system sounds' request sequence is exhausted")]
    Exhausted,
}

#[derive(Debug, thiserror::Error)]
pub enum SystemInstallError {
    #[error("the system sounds' install ring is full")]
    Full(SystemGeneration),
    #[error("the system generations not yet taken back fill the return ring")]
    Unreturned(SystemGeneration),
    #[error("the system sounds' request sequence is exhausted")]
    Exhausted(SystemGeneration),
    #[error("the system generation is at {rate} Hz but the output runs at {output} Hz")]
    RateMismatch {
        generation: SystemGeneration,
        rate: u32,
        output: u32,
    },
}

#[derive(Debug, thiserror::Error)]
pub enum PreviewStartError {
    #[error("the previous song preview is still held by the audio thread")]
    Unreleased(Arc<Sound>),
    #[error("the song preview ring is full")]
    Full(Arc<Sound>),
    #[error("the system sounds' request sequence is exhausted")]
    Exhausted(Arc<Sound>),
}

#[cfg(feature = "dev-tools")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SnapshotPoint {
    AfterCutoff,
    BetweenRings,
    AfterSnapshot,
}

#[cfg(feature = "dev-tools")]
struct SnapshotHook(Box<dyn FnMut(SnapshotPoint) + Send>);

#[cfg(feature = "dev-tools")]
impl std::fmt::Debug for SnapshotHook {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SnapshotHook")
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum AudioWaitError {
    #[error("the audio thread is gone")]
    Gone,
    #[error("the audio thread did not answer")]
    Timeout,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum AudioLoadError {
    #[error(transparent)]
    Wait(#[from] AudioWaitError),
    #[error("the audio thread has not answered the previous load")]
    Busy,
    #[error("the sound bank is at {bank} Hz but the output runs at {output} Hz")]
    RateMismatch { bank: u32, output: u32 },
}

#[derive(Debug)]
struct Retired {
    _bank: Arc<SoundBank>,
    _schedule: BgmSchedule,
    id: u64,
    taken: bool,
    source: SeekSource,
}

#[derive(Debug)]
pub enum AudioCtl {
    Load {
        bank: Arc<SoundBank>,
        schedule: BgmSchedule,
        id: u64,
    },
    Play {
        origin: TimeUs,
        queue: AudioQueue,
        generation: u64,
        gain: Gain,
        restore: Option<Box<Restore>>,
        gate: Option<TransportGate>,
    },
    Cancel,
    Seal,
    RingOut {
        fade_at: TimeUs,
        end_at: TimeUs,
    },
    Exit,
}

#[derive(Clone, Debug)]
pub struct TransportGate {
    pub gate: input::StartGate,
    pub generation: u32,
    pub commit_at: TimeUs,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AudioProbe {
    pub generation: u64,
    pub kind: Probed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Probed {
    KeyScheduled { latency: TimeUs },
}

#[derive(Clone, Debug)]
pub struct AudioCounters(Arc<Shared>);

impl AudioCounters {
    #[must_use]
    pub fn underruns(&self) -> u64 {
        self.0.underruns.load(Ordering::Acquire)
    }

    #[must_use]
    pub fn steady_underruns(&self, generation: u64) -> u64 {
        let packed = self.0.steady.load(Ordering::Acquire);
        if packed >> 32 == generation & u64::from(u32::MAX) {
            packed & u64::from(u32::MAX)
        } else {
            0
        }
    }

    #[must_use]
    pub fn probes_dropped(&self) -> u64 {
        self.0.probes_dropped.load(Ordering::Acquire)
    }

    #[must_use]
    pub fn deferred_wakes(&self) -> u64 {
        self.0.deferred_wakes.load(Ordering::Acquire)
    }

    #[must_use]
    pub fn steals(&self) -> u64 {
        self.0.steals.load(Ordering::Acquire)
    }

    #[must_use]
    pub fn system_refused(&self) -> u64 {
        self.0.system_refused.load(Ordering::Acquire)
            + self.0.system_refused_requests.load(Ordering::Acquire)
    }

    #[must_use]
    pub fn system_install_waits(&self) -> u64 {
        self.0.system_install_waits.load(Ordering::Acquire)
    }

    #[must_use]
    pub fn dropped(&self, generation: u32) -> bool {
        self.0.dropped.load(Ordering::Acquire) == u64::from(generation) + 1
    }

    #[must_use]
    pub fn restored(&self, generation: u64) -> Option<Restored> {
        let packed = self.0.restored.load(Ordering::Acquire);
        if packed >> 8 == generation {
            Restored::from_code((packed & 0xff) as u8)
        } else {
            None
        }
    }

    #[must_use]
    pub fn frame_line(&self, origin: TimeUs) -> FrameLine {
        let s = &*self.0;
        let mut read = (0, 0);
        for _ in 0..LINE_READS {
            let before = s.line_seq.load(Ordering::Acquire);
            read = (
                s.line_shift.load(Ordering::Acquire),
                s.line_written.load(Ordering::Acquire),
            );
            if before.is_multiple_of(2) && s.line_seq.load(Ordering::Acquire) == before {
                break;
            }
            std::thread::yield_now();
        }
        FrameLine {
            rate: s.rate,
            period: s.period,
            block_start: read.1,
            base_us: origin.0.saturating_sub(read.0),
        }
    }
}

#[derive(Debug, Default)]
struct Shared {
    volumes: [AtomicU64; 3],
    tone: AtomicBool,
    #[cfg(feature = "dev-tools")]
    tones: AtomicU64,
    system_seq: AtomicU64,
    system_published: AtomicU64,
    system_stops: [AtomicU64; SYSTEM_KINDS],
    system_installed: AtomicU64,
    system_refused: AtomicU64,
    system_refused_requests: AtomicU64,
    #[cfg(feature = "dev-tools")]
    starts_queued: [AtomicU64; SYSTEM_KINDS],
    #[cfg(feature = "dev-tools")]
    stops_drawn: [AtomicU64; SYSTEM_KINDS],
    #[cfg(feature = "dev-tools")]
    tones_started: AtomicU64,
    #[cfg(feature = "dev-tools")]
    reserved: [AtomicU64; RESERVED_KINDS.len()],
    #[cfg(feature = "dev-tools")]
    sounded: [AtomicU64; RESERVED_KINDS.len()],
    system_install_waits: AtomicU64,
    preview_stop: AtomicU64,
    #[cfg(feature = "dev-tools")]
    preview_state: AtomicU64,
    #[cfg(feature = "dev-tools")]
    previews_played: AtomicU64,
    done: AtomicU64,
    underruns: AtomicU64,
    steady: AtomicU64,
    queue_request: AtomicU64,
    queue_answer: AtomicU64,
    probes_dropped: AtomicU64,
    deferred_wakes: AtomicU64,
    steals: AtomicU64,
    restored: AtomicU64,
    dropped: AtomicU64,
    line_seq: AtomicU64,
    line_shift: AtomicI64,
    line_written: AtomicU64,
    rate: u32,
    period: u32,
    failure: OnceLock<OutputError>,
    gone: AtomicBool,
}

impl Shared {
    fn failure(&self) -> Option<OutputError> {
        self.failure.get().copied().or_else(|| {
            self.gone
                .load(Ordering::Acquire)
                .then_some(OutputError::DeviceLost)
        })
    }

    #[cfg(feature = "dev-tools")]
    fn system_stop_word(&self, kind: SystemKind) -> u64 {
        self.system_stops
            .get(kind.index())
            .map_or(0, |word| word.load(Ordering::Acquire))
    }
}

#[derive(Clone)]
pub struct OutputProbe(Arc<Shared>);

impl OutputProbe {
    #[must_use]
    pub fn failure(&self) -> Option<OutputError> {
        self.0.failure()
    }

    #[cfg(feature = "dev-tools")]
    #[must_use]
    pub fn tone_requests(&self) -> u64 {
        self.0.tones.load(Ordering::Acquire)
    }

    #[cfg(feature = "dev-tools")]
    #[must_use]
    pub fn system_starts(&self, kind: SystemKind) -> u64 {
        self.0
            .starts_queued
            .get(kind.index())
            .map_or(0, |n| n.load(Ordering::Acquire))
    }

    #[cfg(feature = "dev-tools")]
    #[must_use]
    pub fn system_stops(&self, kind: SystemKind) -> u64 {
        self.0
            .stops_drawn
            .get(kind.index())
            .map_or(0, |n| n.load(Ordering::Acquire))
    }

    #[cfg(feature = "dev-tools")]
    #[must_use]
    pub fn system_stop_word(&self, kind: SystemKind) -> u64 {
        self.0.system_stop_word(kind)
    }

    #[cfg(feature = "dev-tools")]
    #[must_use]
    pub fn tones_started(&self) -> u64 {
        self.0.tones_started.load(Ordering::Acquire)
    }

    #[cfg(feature = "dev-tools")]
    #[must_use]
    pub fn reserved(&self, kind: SystemKind) -> Option<(GenId, bool)> {
        let at = RESERVED_KINDS.iter().position(|&k| k == kind)?;
        let word = self.0.reserved.get(at)?.load(Ordering::Acquire);
        (word != 0).then_some((GenId(word >> 1), word & 1 == 1))
    }

    #[cfg(feature = "dev-tools")]
    #[must_use]
    pub fn preview(&self) -> Option<::audio::PreviewState> {
        let word = self.0.preview_state.load(Ordering::Acquire);
        match word & 3 {
            1 => Some(::audio::PreviewState::Fading(word >> 2)),
            2 => Some(::audio::PreviewState::Playing(word >> 2)),
            _ => None,
        }
    }

    #[cfg(feature = "dev-tools")]
    #[must_use]
    pub fn previews_played(&self) -> u64 {
        self.0.previews_played.load(Ordering::Acquire)
    }

    #[cfg(feature = "dev-tools")]
    #[must_use]
    pub fn sounded(&self, kind: SystemKind) -> Option<(GenId, bool)> {
        let at = RESERVED_KINDS.iter().position(|&k| k == kind)?;
        let word = self.0.sounded.get(at)?.load(Ordering::Acquire);
        (word != 0).then_some((GenId(word >> 1), word & 1 == 1))
    }
}

impl std::fmt::Debug for OutputProbe {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("OutputProbe").field(&self.failure()).finish()
    }
}

#[derive(Debug)]
pub struct Switch {
    unsent: Option<(Arc<SoundBank>, BgmSchedule)>,
    id: Option<u64>,
    since: Instant,
}

impl Switch {
    #[must_use]
    pub const fn sent(&self) -> bool {
        self.id.is_some()
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum SwitchPoll {
    Pending,
    Done(Result<(), AudioLoadError>),
}

#[derive(Debug)]
pub struct AudioControl {
    ctl: rtrb::Producer<AudioCtl>,
    retired: rtrb::Consumer<RetiredPlay>,
    source: SeekSource,
    in_flight: bool,
    loads: rtrb::Consumer<Retired>,
    load_id: u64,
    outstanding: Option<u64>,
    rate: u32,
    shared: Arc<Shared>,
    generation: u64,
    accepted: Option<Arc<AtomicU64>>,
    queue_change: u32,
    #[cfg(feature = "dev-tools")]
    full_for: Arc<std::sync::atomic::AtomicU32>,
    system_starts: rtrb::Producer<SystemStart>,
    system_installs: rtrb::Producer<SystemInstall>,
    system_returns: rtrb::Consumer<SystemGeneration>,
    system_held: usize,
    previews: rtrb::Producer<PreviewStart>,
    preview_held: Vec<Arc<Sound>>,
}

#[derive(Debug)]
pub struct AudioWorker {
    engine: AudioEngine,
    ctl: rtrb::Consumer<AudioCtl>,
    retired: rtrb::Producer<RetiredPlay>,
    loads: rtrb::Producer<Retired>,
    unreturned_load: Option<Retired>,
    shared: Arc<Shared>,
    queue: AudioQueue,
    restore: Option<Kept>,
    transport: Option<TransportGate>,
    origin: TimeUs,
    generation: u64,
    consumed: u64,
    sealed: bool,
    exited: bool,
    unreturned: Option<RetiredPlay>,
    probe: Option<rtrb::Producer<AudioProbe>>,
    queue_change: u32,
    steady_from: Option<TimeUs>,
    steady: u32,
    system_starts: rtrb::Consumer<SystemStart>,
    system_installs: rtrb::Consumer<SystemInstall>,
    system_returns: rtrb::Producer<SystemGeneration>,
    previews: rtrb::Consumer<PreviewStart>,
    #[cfg(feature = "dev-tools")]
    snapshot_hook: Option<SnapshotHook>,
}

#[must_use]
pub fn audio_control(mut engine: AudioEngine) -> (AudioControl, AudioWorker) {
    engine.stop();
    let (ctl_tx, ctl_rx) = rtrb::RingBuffer::new(CONTROL_CAPACITY);
    let (ret_tx, ret_rx) = rtrb::RingBuffer::new(RETIRED_CAPACITY);
    let (loads_tx, loads_rx) = rtrb::RingBuffer::new(LOADS_CAPACITY);
    let rate = engine.bank().rate();
    let line = engine.frame_line();
    let source = engine.seek_source();
    let (starts_tx, starts_rx) = rtrb::RingBuffer::new(SYSTEM_STARTS);
    let (installs_tx, installs_rx) = rtrb::RingBuffer::new(SYSTEM_INSTALLS);
    let (returns_tx, returns_rx) = rtrb::RingBuffer::new(SYSTEM_RETURNS);
    let (previews_tx, previews_rx) = rtrb::RingBuffer::new(PREVIEW_STARTS);
    let shared = Arc::new(Shared {
        rate: line.rate,
        period: line.period,
        system_seq: AtomicU64::new(1),
        ..Shared::default()
    });
    let control = AudioControl {
        ctl: ctl_tx,
        retired: ret_rx,
        source,
        in_flight: false,
        loads: loads_rx,
        load_id: 0,
        outstanding: None,
        #[cfg(feature = "dev-tools")]
        full_for: Arc::default(),
        rate,
        shared: Arc::clone(&shared),
        generation: 0,
        accepted: None,
        queue_change: 0,
        system_starts: starts_tx,
        system_installs: installs_tx,
        system_returns: returns_rx,
        system_held: 0,
        previews: previews_tx,
        preview_held: Vec::with_capacity(1),
    };
    let worker = AudioWorker {
        engine,
        ctl: ctl_rx,
        retired: ret_tx,
        loads: loads_tx,
        unreturned_load: None,
        shared,
        queue: audio_link(1).1,
        restore: None,
        transport: None,
        origin: TimeUs(0),
        generation: 0,
        consumed: 0,
        sealed: false,
        exited: false,
        unreturned: None,
        probe: None,
        queue_change: 0,
        steady_from: None,
        steady: 0,
        system_starts: starts_rx,
        system_installs: installs_rx,
        system_returns: returns_tx,
        previews: previews_rx,
        #[cfg(feature = "dev-tools")]
        snapshot_hook: None,
    };
    worker.publish_line();
    (control, worker)
}

impl AudioControl {
    fn send(&mut self, mut msg: AudioCtl) {
        while let Err(rtrb::PushError::Full(m)) = self.ctl.push(msg) {
            if self.ctl.is_abandoned() {
                return;
            }
            msg = m;
            std::thread::yield_now();
        }
    }

    pub fn ready(&mut self) -> Result<(), AudioWaitError> {
        let deadline = Instant::now() + SWITCH_TIMEOUT;
        loop {
            if self.in_flight
                && let Ok(retired) = self.retired.pop()
            {
                drop(retired);
                self.in_flight = false;
            }
            if self.retired.is_abandoned() {
                return Err(AudioWaitError::Gone);
            }
            if !self.in_flight {
                return Ok(());
            }
            if Instant::now() >= deadline {
                return Err(AudioWaitError::Timeout);
            }
            std::thread::sleep(Duration::from_micros(500));
        }
    }

    pub fn play(&mut self, origin: TimeUs, queue: AudioQueue) -> Result<(), AudioWaitError> {
        self.play_at(origin, queue, Gain::HEADROOM, None)
    }

    pub fn play_at(
        &mut self,
        origin: TimeUs,
        queue: AudioQueue,
        gain: Gain,
        restore: Option<Box<Restore>>,
    ) -> Result<(), AudioWaitError> {
        self.start(origin, queue, gain, restore, None)
    }

    pub fn play_gated(
        &mut self,
        origin: TimeUs,
        queue: AudioQueue,
        gain: Gain,
        restore: Option<Box<Restore>>,
        gate: TransportGate,
    ) -> Result<(), AudioWaitError> {
        self.start(origin, queue, gain, restore, Some(gate))
    }

    fn start(
        &mut self,
        origin: TimeUs,
        queue: AudioQueue,
        gain: Gain,
        restore: Option<Box<Restore>>,
        gate: Option<TransportGate>,
    ) -> Result<(), AudioWaitError> {
        self.ready()?;
        self.in_flight = true;
        self.generation += 1;
        self.accepted = Some(queue.accepted_count());
        let generation = self.generation;
        self.send(AudioCtl::Play {
            origin,
            queue,
            generation,
            gain,
            restore,
            gate,
        });
        Ok(())
    }

    #[must_use]
    pub fn seek_source(&self) -> SeekSource {
        self.source.clone()
    }

    pub fn load(
        &mut self,
        bank: Arc<SoundBank>,
        schedule: BgmSchedule,
    ) -> Result<(), AudioLoadError> {
        let mut switch = self.switch(bank, schedule)?;
        loop {
            if let SwitchPoll::Done(done) = self.poll_switch(&mut switch) {
                return done;
            }
            if !switch.sent() && self.outstanding.is_some() {
                return Err(AudioLoadError::Busy);
            }
            if let Some(expired) = self.expired(&switch) {
                return Err(expired);
            }
            std::thread::sleep(Duration::from_micros(500));
        }
    }

    pub fn switch(
        &self,
        bank: Arc<SoundBank>,
        schedule: BgmSchedule,
    ) -> Result<Switch, AudioLoadError> {
        if bank.rate() != self.rate {
            return Err(AudioLoadError::RateMismatch {
                bank: bank.rate(),
                output: self.rate,
            });
        }
        Ok(Switch {
            unsent: Some((bank, schedule)),
            id: None,
            since: Instant::now(),
        })
    }

    #[must_use]
    pub fn unload_switch(&self) -> Switch {
        Switch {
            unsent: Some((
                Arc::new(SoundBank::from_sounds(self.rate, Vec::new())),
                BgmSchedule::new(Vec::new()),
            )),
            id: None,
            since: Instant::now(),
        }
    }

    pub fn poll_switch(&mut self, switch: &mut Switch) -> SwitchPoll {
        if let Some(id) = switch.id {
            if let Ok(retired) = self.loads.pop() {
                let (answered, taken) = (retired.id, retired.taken);
                if answered == id && taken {
                    self.source = retired.source.clone();
                }
                drop(retired);
                if answered == id {
                    self.outstanding = None;
                    return SwitchPoll::Done(if taken {
                        Ok(())
                    } else {
                        Err(AudioLoadError::RateMismatch {
                            bank: self.rate,
                            output: self.rate,
                        })
                    });
                }
            }
            if self.loads.is_abandoned() {
                return SwitchPoll::Done(Err(AudioWaitError::Gone.into()));
            }
            return SwitchPoll::Pending;
        }
        if self.outstanding.is_some() {
            if let Ok(late) = self.loads.pop() {
                if Some(late.id) == self.outstanding {
                    self.outstanding = None;
                    if late.taken {
                        self.source = late.source.clone();
                    }
                }
                drop(late);
            }
            if self.outstanding.is_some() {
                if self.loads.is_abandoned() {
                    return SwitchPoll::Done(Err(AudioWaitError::Gone.into()));
                }
                return SwitchPoll::Pending;
            }
        }
        if self.ctl.is_abandoned() {
            return SwitchPoll::Done(Err(AudioWaitError::Gone.into()));
        }
        #[cfg(feature = "dev-tools")]
        if self
            .full_for
            .try_update(Ordering::AcqRel, Ordering::Acquire, |n| n.checked_sub(1))
            .is_ok()
        {
            return SwitchPoll::Pending;
        }
        let Some((bank, schedule)) = switch.unsent.take() else {
            return SwitchPoll::Pending;
        };
        let id = self.load_id.wrapping_add(1);
        match self.ctl.push(AudioCtl::Load { bank, schedule, id }) {
            Ok(()) => {
                self.load_id = id;
                self.outstanding = Some(id);
                switch.id = Some(id);
            }
            Err(rtrb::PushError::Full(AudioCtl::Load { bank, schedule, .. })) => {
                switch.unsent = Some((bank, schedule));
            }
            Err(rtrb::PushError::Full(_)) => {}
        }
        SwitchPoll::Pending
    }

    #[cfg(feature = "dev-tools")]
    #[must_use]
    pub fn forced_full(&self) -> Arc<std::sync::atomic::AtomicU32> {
        Arc::clone(&self.full_for)
    }

    #[must_use]
    pub fn expired(&self, switch: &Switch) -> Option<AudioLoadError> {
        (switch.since.elapsed() >= SWITCH_TIMEOUT).then(|| {
            if switch.id.is_none() && self.outstanding.is_some() {
                AudioLoadError::Busy
            } else {
                AudioWaitError::Timeout.into()
            }
        })
    }

    pub fn unload(&mut self) -> Result<(), AudioLoadError> {
        let empty = Arc::new(SoundBank::from_sounds(self.rate, Vec::new()));
        self.load(empty, BgmSchedule::new(Vec::new()))
    }

    pub fn set_queued_periods(&mut self, periods: u32) -> Result<Option<u32>, AudioWaitError> {
        self.request_queued_periods(periods);
        let deadline = Instant::now() + SWITCH_TIMEOUT;
        loop {
            if let Some(answer) = self.queued_periods() {
                return Ok(answer);
            }
            if self.ctl.is_abandoned() {
                return Err(AudioWaitError::Gone);
            }
            if self.shared.failure.get().is_some() {
                return Ok(None);
            }
            if Instant::now() >= deadline {
                return Err(AudioWaitError::Timeout);
            }
            std::thread::sleep(Duration::from_micros(500));
        }
    }

    pub fn request_queued_periods(&mut self, periods: u32) {
        self.queue_change = self.queue_change.wrapping_add(1);
        let request = u64::from(self.queue_change) << 32 | u64::from(periods);
        self.shared.queue_request.store(request, Ordering::Release);
    }

    #[must_use]
    pub fn queued_periods(&self) -> Option<Option<u32>> {
        let answer = self.shared.queue_answer.load(Ordering::Acquire);
        ((answer >> 32) as u32 == self.queue_change)
            .then(|| Some(answer as u32).filter(|&p| p != 0))
    }

    pub fn cancel(&mut self) {
        self.send(AudioCtl::Cancel);
    }

    pub fn seal(&mut self) {
        self.send(AudioCtl::Seal);
    }

    pub fn ring_out(&mut self, fade_at: TimeUs, end_at: TimeUs) {
        self.send(AudioCtl::RingOut { fade_at, end_at });
    }

    #[must_use]
    pub fn done(&self) -> bool {
        let Some(accepted) = self.accepted.as_ref().filter(|_| self.generation != 0) else {
            return false;
        };
        let report = self.shared.done.load(Ordering::Acquire);
        let accepted = accepted.load(Ordering::Acquire);
        report == done_report(self.generation, accepted)
    }

    #[must_use]
    pub fn failure(&self) -> Option<OutputError> {
        self.shared.failure()
    }

    #[must_use]
    pub fn failure_probe(&self) -> OutputProbe {
        OutputProbe(Arc::clone(&self.shared))
    }

    pub fn set_volume(&self, channel: Channel, volume: f32) -> Result<(), InvalidVolume> {
        if !(0.0..=MAX_VOLUME).contains(&volume) {
            return Err(InvalidVolume(volume));
        }
        let pending = u64::from(volume.to_bits()) | 1 << 32;
        if let Some(word) = self.shared.volumes.get(channel.index()) {
            word.store(pending, Ordering::Release);
        }
        Ok(())
    }

    pub fn play_tone(&self) {
        #[cfg(feature = "dev-tools")]
        self.shared.tones.fetch_add(1, Ordering::AcqRel);
        self.shared.tone.store(true, Ordering::Release);
    }

    #[must_use]
    pub fn system_seq(&self) -> Option<u64> {
        self.shared
            .system_seq
            .try_update(Ordering::AcqRel, Ordering::Acquire, |next| {
                (next < SEQ_LIMIT).then(|| next + 1)
            })
            .ok()
    }

    pub fn system_start(
        &mut self,
        kind: SystemKind,
        looped: bool,
        generation: Option<GenId>,
    ) -> Result<u64, SystemStartError> {
        let refused = |e: SystemStartError| {
            if !(e == SystemStartError::Exhausted && kind.built_in().is_some()) {
                self.shared
                    .system_refused_requests
                    .fetch_add(1, Ordering::AcqRel);
            }
            Err(e)
        };
        let room = if kind.is_reserved() {
            0
        } else {
            RESERVED_HEADROOM
        };
        if self.system_starts.slots() <= room {
            return refused(SystemStartError::Full);
        }
        let Some(seq) = self.system_seq() else {
            return refused(SystemStartError::Exhausted);
        };
        let start = SystemStart {
            kind,
            looped,
            generation,
            seq,
        };
        if self.system_starts.push(start).is_err() {
            return refused(SystemStartError::Full);
        }
        self.shared.system_published.store(seq, Ordering::Release);
        #[cfg(feature = "dev-tools")]
        if let Some(n) = self.shared.starts_queued.get(kind.index()) {
            n.fetch_add(1, Ordering::AcqRel);
        }
        Ok(seq)
    }

    pub fn system_stop(&self, kind: SystemKind) -> Option<u64> {
        let seq = self.system_seq();
        if let Some(word) = self.shared.system_stops.get(kind.index()) {
            word.fetch_max(seq.unwrap_or(TERMINAL), Ordering::Release);
        }
        #[cfg(feature = "dev-tools")]
        if let Some(n) = self.shared.stops_drawn.get(kind.index()) {
            n.fetch_add(1, Ordering::AcqRel);
        }
        seq
    }

    pub fn system_stop_all(&self) -> Option<u64> {
        let seq = self.system_seq();
        for word in &self.shared.system_stops {
            word.fetch_max(seq.unwrap_or(TERMINAL), Ordering::Release);
        }
        self.shared
            .preview_stop
            .fetch_max(seq.unwrap_or(TERMINAL), Ordering::Release);
        #[cfg(feature = "dev-tools")]
        for n in &self.shared.stops_drawn {
            n.fetch_add(1, Ordering::AcqRel);
        }
        seq
    }

    pub fn preview_stop(&self) -> Option<u64> {
        let seq = self.system_seq();
        self.shared
            .preview_stop
            .fetch_max(seq.unwrap_or(TERMINAL), Ordering::Release);
        seq
    }

    pub fn previews_unreleased(&mut self) -> bool {
        self.preview_held.retain(|s| Arc::strong_count(s) > 1);
        !self.preview_held.is_empty()
    }

    pub fn preview_start(&mut self, sound: Arc<Sound>) -> Result<u64, PreviewStartError> {
        if self.previews_unreleased() {
            return Err(PreviewStartError::Unreleased(sound));
        }
        if self.previews.is_full() {
            return Err(PreviewStartError::Full(sound));
        }
        let Some(seq) = self.system_seq() else {
            return Err(PreviewStartError::Exhausted(sound));
        };
        let held = Arc::clone(&sound);
        if let Err(rtrb::PushError::Full(start)) = self.previews.push(PreviewStart { sound, seq }) {
            return Err(PreviewStartError::Full(start.sound));
        }
        self.preview_held.push(held);
        Ok(seq)
    }

    #[must_use]
    pub fn gone(&self) -> bool {
        self.shared.gone.load(Ordering::Acquire)
    }

    pub fn install_system(
        &mut self,
        generation: SystemGeneration,
    ) -> Result<u64, SystemInstallError> {
        if !generation.is_empty() && generation.rate() != self.rate {
            let rate = generation.rate();
            return Err(SystemInstallError::RateMismatch {
                generation,
                rate,
                output: self.rate,
            });
        }
        if self.system_installs.is_full() {
            return Err(SystemInstallError::Full(generation));
        }
        let bound = SYSTEM_RETURNS + usize::from(generation.is_empty());
        if self.system_held >= bound {
            return Err(SystemInstallError::Unreturned(generation));
        }
        let seq = match self.system_seq() {
            Some(seq) => seq,
            None if generation.is_empty() => TERMINAL,
            None => return Err(SystemInstallError::Exhausted(generation)),
        };
        if let Err(rtrb::PushError::Full(install)) =
            self.system_installs.push(SystemInstall { generation, seq })
        {
            return Err(SystemInstallError::Full(install.generation));
        }
        self.system_held += 1;
        self.shared.system_published.store(seq, Ordering::Release);
        Ok(seq)
    }

    #[must_use]
    pub fn system_installed(&self) -> Option<GenId> {
        let id = self.shared.system_installed.load(Ordering::Acquire);
        (id != 0).then_some(GenId(id))
    }

    pub fn take_system_return(&mut self) -> Option<SystemGeneration> {
        let generation = self.system_returns.pop().ok()?;
        self.system_held = self.system_held.saturating_sub(1);
        Some(generation)
    }

    #[cfg(feature = "dev-tools")]
    pub fn seed_system_seq(&self, next: u64) {
        self.shared.system_seq.store(next, Ordering::Release);
    }

    #[cfg(feature = "dev-tools")]
    #[must_use]
    pub fn system_seq_word(&self) -> u64 {
        self.shared.system_seq.load(Ordering::Acquire)
    }

    #[cfg(feature = "dev-tools")]
    #[must_use]
    pub fn system_stop_word(&self, kind: SystemKind) -> u64 {
        self.shared.system_stop_word(kind)
    }

    #[must_use]
    pub const fn generation(&self) -> u64 {
        self.generation
    }

    #[must_use]
    pub fn counters(&self) -> AudioCounters {
        AudioCounters(Arc::clone(&self.shared))
    }

    pub fn exit(&mut self) {
        self.send(AudioCtl::Exit);
    }
}

impl Drop for AudioWorker {
    fn drop(&mut self) {
        self.shared.gone.store(true, Ordering::Release);
    }
}

impl AudioWorker {
    fn control(&mut self) -> bool {
        #[cfg(debug_assertions)]
        let _in_step = InStep::enter();
        for (word, channel) in self.shared.volumes.iter().zip(Channel::ALL) {
            let volume = word.swap(0, Ordering::Acquire);
            if volume != 0 {
                let _ = self
                    .engine
                    .set_volume(channel, f32::from_bits(volume as u32));
            }
        }
        self.system_control();
        if let Some(old) = self.unreturned.take()
            && let Err(rtrb::PushError::Full(old)) = self.retired.push(old)
        {
            self.unreturned = Some(old);
        }
        if let Some(old) = self.unreturned_load.take()
            && let Err(rtrb::PushError::Full(old)) = self.loads.push(old)
        {
            self.unreturned_load = Some(old);
        }
        loop {
            if self.unreturned_load.is_some()
                && matches!(self.ctl.peek(), Ok(AudioCtl::Load { .. }))
            {
                break;
            }
            let Ok(msg) = self.ctl.pop() else {
                break;
            };
            match msg {
                AudioCtl::Load { bank, schedule, id } => {
                    self.steady_from = None;
                    self.discard_commands();
                    let (taken, (bank, schedule)) = match self.engine.replace(bank, schedule) {
                        Ok(old) => (true, old),
                        Err(refused) => (false, refused),
                    };
                    let retired = Retired {
                        _bank: bank,
                        _schedule: schedule,
                        id,
                        taken,
                        source: self.engine.seek_source(),
                    };
                    if let Err(rtrb::PushError::Full(retired)) = self.loads.push(retired) {
                        self.unreturned_load = Some(retired);
                    }
                }
                AudioCtl::Play {
                    origin,
                    queue,
                    generation,
                    gain,
                    restore,
                    gate,
                } => {
                    let _ = self.engine.set_gain(gain.get());
                    let restore = restore.map(|r| Kept(Some(r)));
                    self.begin(
                        origin,
                        gate,
                        restore.as_ref().and_then(Kept::get),
                        generation,
                    );
                    let old = (
                        std::mem::replace(&mut self.queue, queue),
                        std::mem::replace(&mut self.restore, restore).and_then(Kept::give),
                    );
                    if let Err(rtrb::PushError::Full(old)) = self.retired.push(old) {
                        self.unreturned = Some(old);
                    }
                    self.generation = generation;
                    self.consumed = 0;
                    self.sealed = false;
                    self.steady_from = Some(origin);
                    self.steady = 0;
                    self.publish_steady();
                }
                AudioCtl::Cancel => self.drop_play(),
                AudioCtl::Seal => self.sealed = true,
                AudioCtl::RingOut { fade_at, end_at } => {
                    self.engine.ring_out(fade_at, end_at);
                    self.sealed = true;
                }
                AudioCtl::Exit => self.exited = true,
            }
        }
        !self.exited
    }

    fn system_control(&mut self) {
        let Self {
            engine,
            shared,
            system_starts,
            system_installs,
            system_returns,
            previews,
            #[cfg(feature = "dev-tools")]
            snapshot_hook,
            ..
        } = self;
        #[cfg(feature = "dev-tools")]
        let mut hook = |point| {
            if let Some(SnapshotHook(hook)) = snapshot_hook {
                hook(point);
            }
        };
        let tone = shared.tone.swap(false, Ordering::Acquire);
        let cutoff = shared.system_published.load(Ordering::Acquire);
        #[cfg(feature = "dev-tools")]
        hook(SnapshotPoint::AfterCutoff);
        let starts = system_starts.slots();
        #[cfg(feature = "dev-tools")]
        hook(SnapshotPoint::BetweenRings);
        let installs = system_installs.slots();
        let stops = shared
            .system_stops
            .each_ref()
            .map(|word| word.load(Ordering::Acquire));
        #[cfg(feature = "dev-tools")]
        hook(SnapshotPoint::AfterSnapshot);
        let snap = SystemSnapshot {
            tone,
            cutoff,
            starts,
            installs,
            stops,
        };
        let preview_stop = shared.preview_stop.load(Ordering::Acquire);
        let preview_starts = previews.slots();
        let system = engine.system_mut();
        let report = system.apply(&snap, system_starts, system_installs, system_returns);
        system.apply_previews(preview_stop, preview_starts, previews);
        if let Some(id) = report.installed {
            shared.system_installed.store(id.0, Ordering::Release);
        }
        shared
            .system_refused
            .store(system.refused(), Ordering::Release);
        shared
            .system_install_waits
            .store(system.install_waits(), Ordering::Release);
        #[cfg(feature = "dev-tools")]
        {
            shared
                .tones_started
                .store(system.tones_started(), Ordering::Release);
            let preview = match system.preview_state() {
                Some(::audio::PreviewState::Fading(seq)) => (seq << 2) | 1,
                Some(::audio::PreviewState::Playing(seq)) => (seq << 2) | 2,
                None => 0,
            };
            shared.preview_state.store(preview, Ordering::Release);
            shared
                .previews_played
                .store(system.previews_played(), Ordering::Release);
            for ((word, sounded), kind) in shared
                .reserved
                .iter()
                .zip(&shared.sounded)
                .zip(RESERVED_KINDS)
            {
                let voice = system
                    .reserved_voice(kind)
                    .map_or(0, |(id, looped)| (id.0 << 1) | u64::from(looped));
                word.store(voice, Ordering::Release);
                if voice != 0 {
                    sounded.store(voice, Ordering::Release);
                }
            }
        }
    }

    fn system_sweep(&mut self) {
        self.engine.system_mut().sweep(&mut self.system_returns);
    }

    #[cfg(feature = "dev-tools")]
    pub fn set_snapshot_hook(&mut self, hook: impl FnMut(SnapshotPoint) + Send + 'static) {
        self.snapshot_hook = Some(SnapshotHook(Box::new(hook)));
    }

    fn begin(
        &mut self,
        origin: TimeUs,
        gate: Option<TransportGate>,
        restore: Option<&Restore>,
        generation: u64,
    ) {
        self.engine.restart(origin);
        self.origin = origin;
        let restored = restore.map_or(0, |r| r.apply(&mut self.engine).code());
        if let Some(t) = &gate {
            self.engine.hold_transport(t.commit_at);
        }
        self.transport = gate;
        self.shared
            .restored
            .store(generation << 8 | u64::from(restored), Ordering::Release);
    }

    fn drop_play(&mut self) {
        self.steady_from = None;
        self.engine.stop();
        self.discard_commands();
        if let Some(t) = self.transport.take() {
            self.shared
                .dropped
                .store(u64::from(t.generation) + 1, Ordering::Release);
        }
    }

    fn discard_commands(&mut self) {
        while self.queue.commands().pop().is_ok() {
            self.consumed = self.consumed.saturating_add(1);
        }
    }

    fn engine_step(
        &mut self,
        out: &mut impl AudioOutput,
    ) -> Result<::audio::StepReport, OutputError> {
        let Self {
            engine,
            queue,
            transport,
            ..
        } = self;
        let mut admit = || {
            transport
                .as_ref()
                .is_some_and(|t| t.gate.commit(t.generation))
        };
        let report = engine.step_admitting(out, queue.commands(), &mut admit)?;
        self.consumed = self.consumed.saturating_add(u64::from(report.commands));
        match report.transport {
            Some(true) => self.transport = None,
            Some(false) => self.drop_play(),
            None => {}
        }
        Ok(report)
    }

    fn publish_line(&self) {
        let line = self.engine.frame_line();
        let s = &*self.shared;
        s.line_seq.fetch_add(1, Ordering::AcqRel);
        s.line_shift.store(
            self.origin.0.saturating_sub(line.base_us),
            Ordering::Release,
        );
        s.line_written.store(line.block_start, Ordering::Release);
        s.line_seq.fetch_add(1, Ordering::AcqRel);
    }

    fn publish_steady(&self) {
        let packed = (self.generation & u64::from(u32::MAX)) << 32 | u64::from(self.steady);
        self.shared.steady.store(packed, Ordering::Release);
    }

    fn change_queue(&mut self, out: &mut impl AudioOutput) {
        let request = self.shared.queue_request.load(Ordering::Acquire);
        let change = (request >> 32) as u32;
        if change == self.queue_change {
            return;
        }
        self.queue_change = change;
        let kept = out.set_queue_periods(request as u32).unwrap_or(0);
        let answer = u64::from(change) << 32 | u64::from(kept);
        self.shared.queue_answer.store(answer, Ordering::Release);
    }

    pub fn step(&mut self, out: &mut impl AudioOutput) -> Result<bool, OutputError> {
        if !self.control() {
            return Ok(false);
        }
        self.change_queue(out);
        let stepped = self.engine_step(out);
        self.system_sweep();
        self.shared
            .deferred_wakes
            .store(self.engine.deferred_wakes(), Ordering::Release);
        self.shared
            .steals
            .store(self.engine.mixer().steals(), Ordering::Release);
        let report = match stepped {
            Ok(report) => report,
            Err(e) => {
                let _ = self.shared.failure.set(e);
                return Err(e);
            }
        };
        self.publish_line();
        self.shared
            .underruns
            .store(self.engine.underruns(), Ordering::Release);
        if report.underrun
            && let (Some(from), Some(at)) = (self.steady_from, report.at)
            && at >= from
        {
            self.steady = self.steady.saturating_add(1);
            self.publish_steady();
        }
        if let Some(p) = self.probe.as_mut() {
            let generation = self.generation;
            let mut dropped = 0;
            self.engine.drain_scheduled(|s| {
                if let (ScheduledKind::Key { origin }, Some(at)) = (s.kind, s.at) {
                    let latency = TimeUs(at.0.saturating_sub(origin.0));
                    let kind = Probed::KeyScheduled { latency };
                    if p.push(AudioProbe { generation, kind }).is_err() {
                        dropped += 1;
                    }
                }
            });
            if dropped > 0 {
                self.shared
                    .probes_dropped
                    .fetch_add(dropped, Ordering::AcqRel);
            }
        }
        let mixer = self.engine.mixer();
        if self.sealed
            && self.queue.is_empty()
            && mixer.pending() == 0
            && mixer.sounding() == 0
            && self.engine.bgm_left() == 0
        {
            self.steady_from = None;
            self.shared.done.store(
                done_report(self.generation, self.consumed),
                Ordering::Release,
            );
        }
        Ok(true)
    }

    pub fn run(&mut self, out: &mut impl AudioOutput, idle: std::time::Duration) {
        loop {
            match self.step(out) {
                Ok(true) => {}
                Ok(false) => return,
                Err(_) => {
                    self.engine.system_mut().fail();
                    while self.control() {
                        self.system_sweep();
                        std::thread::sleep(idle);
                    }
                    return;
                }
            }
        }
    }

    pub fn set_probe(&mut self, probe: rtrb::Producer<AudioProbe>) {
        self.probe = Some(probe);
    }

    #[must_use]
    pub const fn engine(&self) -> &AudioEngine {
        &self.engine
    }
}

const fn done_report(generation: u64, consumed: u64) -> u64 {
    (generation & 0xffff_ffff) << 32 | consumed & 0xffff_ffff
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::Ordering;

    use ::audio::{AudioEngine, SoundBank};
    use bms_model::TimeUs;

    use super::audio_control;

    #[test]
    fn a_frame_line_read_is_bounded() {
        let bank = Arc::new(SoundBank::from_sounds(48_000, Vec::new()));
        let engine = AudioEngine::new(bank, &[], 48_000, 480, 4, 0).unwrap();
        let (control, worker) = audio_control(engine);
        let counters = control.counters();
        let settled = counters.frame_line(TimeUs(1_000));
        assert_eq!(settled.base_us, 1_000);
        assert_eq!((settled.rate, settled.period), (48_000, 480));
        worker.shared.line_seq.fetch_add(1, Ordering::AcqRel);
        worker.shared.line_shift.store(500, Ordering::Release);
        let torn = counters.frame_line(TimeUs(1_000));
        assert_eq!(torn.base_us, 500);
    }
}
