#![deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]

use std::fmt;

use bms_model::{TimeSource, TimeUs};
use windows::Win32::Foundation::{
    CloseHandle, ERROR_NOT_FOUND, HANDLE, RPC_E_CHANGED_MODE, WAIT_OBJECT_0, WAIT_TIMEOUT,
};
use windows::Win32::Media::Audio::{
    AUDCLNT_E_DEVICE_INVALIDATED, AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_EVENTCALLBACK,
    IAudioClient, IAudioClient3, IAudioClock, IAudioRenderClient, IMMDeviceEnumerator,
    MMDeviceEnumerator, WAVEFORMATEX, WAVEFORMATEXTENSIBLE, eConsole, eRender,
};
use windows::Win32::Media::KernelStreaming::WAVE_FORMAT_EXTENSIBLE;
use windows::Win32::Media::Multimedia::{KSDATAFORMAT_SUBTYPE_IEEE_FLOAT, WAVE_FORMAT_IEEE_FLOAT};
use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
    CoUninitialize,
};
use windows::Win32::System::Threading::{
    AvRevertMmThreadCharacteristics, AvSetMmThreadCharacteristicsW, CreateEventW,
    WaitForSingleObject,
};
use windows::core::{HRESULT, Interface, w};

use crate::CHANNELS;
use crate::output::{AudioOutput, MAX_QUEUE_PERIODS, OutputError, Wake};

pub const QUEUE_PERIODS: u32 = 2;

pub const EVENT_TIMEOUT_MS: u32 = 500;

#[derive(Debug, thiserror::Error)]
pub enum WasapiError {
    #[error("there is no default audio output device")]
    NoEndpoint,
    #[error(
        "the audio device's shared format is not supported \
         (tag {tag:#06x}, {bits} bits, {channels} channels; \
         32-bit float with at least 2 channels is required)"
    )]
    UnsupportedFormat { tag: u16, bits: u16, channels: u16 },
    #[error("{call} failed")]
    Os {
        call: &'static str,
        #[source]
        error: windows::core::Error,
    },
}

impl WasapiError {
    const fn os(call: &'static str, error: windows::core::Error) -> Self {
        Self::Os { call, error }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EnginePeriods {
    pub default: u32,
    pub fundamental: u32,
    pub min: u32,
    pub max: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Fallback {
    pub call: &'static str,
    pub code: i32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Grant {
    pub rate: u32,
    pub channels: u16,
    pub period: u32,
    pub buffer: u32,
    pub queue_periods: u32,
    pub max_queue_periods: u32,
    pub engine_periods: Option<EnginePeriods>,
    pub fallback: Option<Fallback>,
    pub widened: bool,
    pub mmcss: bool,
}

impl Grant {
    #[must_use]
    pub fn period_us(&self) -> i64 {
        i64::from(self.period) * 1_000_000 / i64::from(self.rate.max(1))
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WasapiStats {
    pub wakes: u64,
    pub frames: u64,
    pub position: Option<u64>,
    pub position_failures: u64,
    pub slow_padding_reads: u64,
    pub last: Option<WakeTrace>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WakeTrace {
    pub woke: TimeUs,
    pub read: TimeUs,
    pub padding: u32,
}

struct Com;

impl Com {
    fn init() -> Result<Option<Self>, WasapiError> {
        // SAFETY: per-thread COM initialization, balanced by the drop.
        let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        if hr == RPC_E_CHANGED_MODE {
            return Ok(None);
        }
        hr.ok().map_err(|e| WasapiError::os("CoInitializeEx", e))?;
        Ok(Some(Self))
    }
}

impl Drop for Com {
    fn drop(&mut self) {
        // SAFETY: balances the successful CoInitializeEx on this thread.
        unsafe { CoUninitialize() };
    }
}

struct Mmcss(HANDLE);

impl Mmcss {
    fn pro_audio() -> Option<Self> {
        let mut task_index = 0;
        // SAFETY: a valid task name and out pointer.
        unsafe { AvSetMmThreadCharacteristicsW(w!("Pro Audio"), &mut task_index) }
            .ok()
            .map(Self)
    }
}

impl Drop for Mmcss {
    fn drop(&mut self) {
        // SAFETY: the handle came from AvSetMmThreadCharacteristicsW on this
        // thread.
        let _ = unsafe { AvRevertMmThreadCharacteristics(self.0) };
    }
}

#[derive(Debug)]
enum Signal {
    Event,
    Timeout,
    Failed(windows::core::Error),
}

fn wait_handle(handle: HANDLE, timeout_ms: u32) -> Signal {
    // SAFETY: the wait only reads the handle; an invalid one fails.
    let r = unsafe { WaitForSingleObject(handle, timeout_ms) };
    if r == WAIT_OBJECT_0 {
        Signal::Event
    } else if r == WAIT_TIMEOUT {
        Signal::Timeout
    } else {
        Signal::Failed(windows::core::Error::from_thread())
    }
}

struct Event(HANDLE);

impl Event {
    fn new() -> Result<Self, WasapiError> {
        // SAFETY: an unnamed auto-reset event, initially unsignaled.
        unsafe { CreateEventW(None, false, false, None) }
            .map(Self)
            .map_err(|e| WasapiError::os("CreateEventW", e))
    }
}

impl Drop for Event {
    fn drop(&mut self) {
        // SAFETY: an owned handle.
        let _ = unsafe { CloseHandle(self.0) };
    }
}

struct MixFormat(*mut WAVEFORMATEX);

impl Drop for MixFormat {
    fn drop(&mut self) {
        // SAFETY: allocated by GetMixFormat.
        unsafe { CoTaskMemFree(Some(self.0 as *const _)) };
    }
}

/// # Safety
///
/// `format` points to a readable `WAVEFORMATEX`, followed by the rest of a
/// `WAVEFORMATEXTENSIBLE` when its tag says so.
unsafe fn check_format(format: *const WAVEFORMATEX) -> Result<(u32, u16), WasapiError> {
    // SAFETY: readable per the contract; the packed struct is read
    // unaligned.
    let f = unsafe { format.read_unaligned() };
    let tag = f.wFormatTag;
    let float = match u32::from(tag) {
        WAVE_FORMAT_IEEE_FLOAT => true,
        WAVE_FORMAT_EXTENSIBLE => {
            let ext = format.cast::<WAVEFORMATEXTENSIBLE>();
            // SAFETY: an extensible tag means the whole extensible struct is
            // readable (contract).
            let sub = unsafe { std::ptr::addr_of!((*ext).SubFormat).read_unaligned() };
            sub == KSDATAFORMAT_SUBTYPE_IEEE_FLOAT
        }
        _ => false,
    };
    let (bits, channels) = (f.wBitsPerSample, f.nChannels);
    if !float || bits != 32 || usize::from(channels) < CHANNELS {
        return Err(WasapiError::UnsupportedFormat {
            tag,
            bits,
            channels,
        });
    }
    Ok((f.nSamplesPerSec, channels))
}

fn buffer_periods(buffer: u32, period: u32) -> u32 {
    (buffer / period.max(1)).clamp(1, MAX_QUEUE_PERIODS)
}

fn room(queue: u32, padding: u32, period: u32) -> u32 {
    let period = period.max(1);
    queue.saturating_sub(padding) / period * period
}

fn reopen_wider(offered: Option<EnginePeriods>, period: u32, buffer: u32) -> Option<u32> {
    offered
        .filter(|p| buffer_periods(buffer, period) < MAX_QUEUE_PERIODS && p.min >= p.default)
        .map(|_| period)
}

fn wide_buffer_hns(default_period_hns: i64) -> i64 {
    default_period_hns * i64::from(MAX_QUEUE_PERIODS) + default_period_hns / 2
}

/// # Safety
///
/// `format` is the endpoint's mix format.
unsafe fn init_default(
    device: &windows::Win32::Media::Audio::IMMDevice,
    format: *const WAVEFORMATEX,
    rate: u32,
    exact: Option<u32>,
) -> Result<(IAudioClient, u32), WasapiError> {
    let os = WasapiError::os;
    // SAFETY: COM calls on live interfaces; `format` per the contract.
    unsafe {
        let client: IAudioClient = device
            .Activate(CLSCTX_ALL, None)
            .map_err(|e| os("Activate(IAudioClient)", e))?;
        let mut default = 0;
        client
            .GetDevicePeriod(Some(&mut default), None)
            .map_err(|e| os("GetDevicePeriod", e))?;
        client
            .Initialize(
                AUDCLNT_SHAREMODE_SHARED,
                AUDCLNT_STREAMFLAGS_EVENTCALLBACK,
                wide_buffer_hns(default),
                0,
                format,
                None,
            )
            .map_err(|e| os("IAudioClient::Initialize", e))?;
        Ok((
            client,
            exact.unwrap_or_else(|| hns_to_frames(default, rate)),
        ))
    }
}

fn hns_to_frames(hns: i64, rate: u32) -> u32 {
    let scaled = i128::from(hns.max(0)) * i128::from(rate);
    u32::try_from((scaled + 5_000_000) / 10_000_000).unwrap_or(u32::MAX)
}

fn spread(src: &[f32], dst: &mut [u8], channels: usize) {
    let sample = size_of::<f32>();
    for (frame, out) in src
        .as_chunks::<CHANNELS>()
        .0
        .iter()
        .zip(dst.chunks_exact_mut(channels * sample))
    {
        for (c, slot) in out.chunks_exact_mut(sample).enumerate() {
            let x = frame.get(c).copied().unwrap_or(0.0);
            slot.copy_from_slice(&x.to_ne_bytes());
        }
    }
}

fn position_frames(position: u64, hz: u64, rate: u32) -> Option<u64> {
    let frames = u128::from(position) * u128::from(rate);
    u64::try_from(frames.checked_div(u128::from(hz))?).ok()
}

fn output_error(e: &windows::core::Error) -> OutputError {
    if e.code() == AUDCLNT_E_DEVICE_INVALIDATED {
        OutputError::DeviceLost
    } else {
        OutputError::Failed(e.code().0)
    }
}

fn endpoint_error(e: windows::core::Error) -> WasapiError {
    if e.code() == HRESULT::from_win32(ERROR_NOT_FOUND.0) {
        WasapiError::NoEndpoint
    } else {
        WasapiError::os("GetDefaultAudioEndpoint", e)
    }
}

/// # Safety
///
/// `format` is the endpoint's mix format.
unsafe fn init_shortest(
    probe: &IAudioClient,
    format: *const WAVEFORMATEX,
    periods: &mut Option<EnginePeriods>,
) -> Result<(IAudioClient, u32), Fallback> {
    fn refused(call: &'static str) -> impl Fn(windows::core::Error) -> Fallback {
        move |e| Fallback {
            call,
            code: e.code().0,
        }
    }
    let c3: IAudioClient3 = probe.cast().map_err(refused("IAudioClient3"))?;
    let mut p = EnginePeriods::default();
    // SAFETY: a valid format and out pointers.
    unsafe {
        c3.GetSharedModeEnginePeriod(
            format,
            &mut p.default,
            &mut p.fundamental,
            &mut p.min,
            &mut p.max,
        )
    }
    .map_err(refused("GetSharedModeEnginePeriod"))?;
    *periods = Some(p);
    // SAFETY: a valid format; the client is not yet initialized.
    unsafe {
        c3.InitializeSharedAudioStream(AUDCLNT_STREAMFLAGS_EVENTCALLBACK, p.min, format, None)
    }
    .map_err(refused("InitializeSharedAudioStream"))?;
    let mut current: *mut WAVEFORMATEX = std::ptr::null_mut();
    let mut period = 0;
    // SAFETY: out pointers; the returned format (null on failure) is freed
    // at once.
    let granted = unsafe { c3.GetCurrentSharedModeEnginePeriod(&mut current, &mut period) };
    drop(MixFormat(current));
    granted.map_err(refused("GetCurrentSharedModeEnginePeriod"))?;
    let client = c3.cast().map_err(refused("IAudioClient"))?;
    Ok((client, period))
}

trait Device {
    fn start(&mut self) -> windows::core::Result<()>;
    fn wait(&mut self, timeout_ms: u32) -> Signal;
    fn padding(&mut self) -> windows::core::Result<u32>;
    fn fill(&mut self, frames: u32, f: impl FnOnce(&mut [u8])) -> windows::core::Result<()>;
    fn position(&mut self) -> Option<windows::core::Result<u64>>;
    fn stop(&mut self) -> windows::core::Result<()>;
}

struct Endpoint {
    render: IAudioRenderClient,
    position: Option<(IAudioClock, u64)>,
    client: IAudioClient,
    event: Event,
    rate: u32,
    frame_bytes: usize,
}

impl Device for Endpoint {
    fn start(&mut self) -> windows::core::Result<()> {
        // SAFETY: starting the initialized stream.
        unsafe { self.client.Start() }
    }

    fn wait(&mut self, timeout_ms: u32) -> Signal {
        wait_handle(self.event.0, timeout_ms)
    }

    fn padding(&mut self) -> windows::core::Result<u32> {
        // SAFETY: a query on the initialized stream.
        unsafe { self.client.GetCurrentPadding() }
    }

    fn fill(&mut self, frames: u32, f: impl FnOnce(&mut [u8])) -> windows::core::Result<()> {
        // SAFETY: the caller asks for at most the queue, which the buffer
        // holds; GetBuffer returns room for `frames` frames of the mix
        // format, valid until the release, which releases exactly them.
        unsafe {
            let data = self.render.GetBuffer(frames)?;
            f(std::slice::from_raw_parts_mut(
                data,
                frames as usize * self.frame_bytes,
            ));
            self.render.ReleaseBuffer(frames, 0)
        }
    }

    fn position(&mut self) -> Option<windows::core::Result<u64>> {
        let (clock, hz) = self.position.as_ref()?;
        let mut pos = 0;
        // SAFETY: an out pointer; the QPC position is not asked for.
        let read = unsafe { clock.GetPosition(&mut pos, None) };
        Some(read.map(|()| position_frames(pos, *hz, self.rate).unwrap_or(u64::MAX)))
    }

    fn stop(&mut self) -> windows::core::Result<()> {
        // SAFETY: stopping the stream.
        unsafe { self.client.Stop() }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Unprimed,
    Primed,
    Running,
}

struct Stream<D, C> {
    dev: D,
    clock: C,
    rate: u32,
    period: u32,
    queue: u32,
    max_queue_periods: u32,
    channels: usize,
    period_us: i64,
    scratch: Vec<f32>,
    padding: u32,
    phase: Phase,
    fault: Option<OutputError>,
    stats: WasapiStats,
}

impl<D: Device, C: TimeSource> Stream<D, C> {
    fn new(
        dev: D,
        clock: C,
        (rate, period, channels): (u32, u32, u16),
        queue_periods: u32,
        max_queue_periods: u32,
    ) -> Self {
        let max_queue_periods = max_queue_periods.max(1);
        Self {
            dev,
            clock,
            rate,
            period,
            queue: queue_periods.clamp(1, max_queue_periods) * period,
            max_queue_periods,
            channels: usize::from(channels),
            period_us: i64::from(period) * 1_000_000 / i64::from(rate.max(1)),
            scratch: vec![0.0; (max_queue_periods * period) as usize * CHANNELS],
            padding: 0,
            phase: Phase::Unprimed,
            fault: None,
            stats: WasapiStats::default(),
        }
    }

    fn priming(&self) -> Wake {
        Wake {
            queued_from: self.stats.frames.saturating_sub(u64::from(self.padding)),
            at: self.clock.now(),
            padding: self.padding,
            priming: true,
        }
    }

    fn fail(&mut self, e: OutputError) -> Wake {
        self.fault = Some(e);
        self.priming()
    }
}

impl<D: Device, C> Stream<D, C> {
    fn stop(&mut self) -> windows::core::Result<()> {
        if self.phase != Phase::Running {
            return Ok(());
        }
        self.phase = Phase::Primed;
        self.dev.stop()
    }
}

impl<D: Device, C: TimeSource> AudioOutput for Stream<D, C> {
    fn rate(&self) -> u32 {
        self.rate
    }

    fn period(&self) -> u32 {
        self.period
    }

    fn wait(&mut self) -> Wake {
        if self.fault.is_some() {
            return self.priming();
        }
        match self.phase {
            Phase::Unprimed => {
                self.phase = Phase::Primed;
                return self.priming();
            }
            Phase::Primed if self.stats.frames == 0 => return self.priming(),
            Phase::Primed => {
                if let Err(e) = self.dev.start() {
                    return self.fail(output_error(&e));
                }
                self.phase = Phase::Running;
            }
            Phase::Running => {}
        }
        match self.dev.wait(EVENT_TIMEOUT_MS) {
            Signal::Event => {}
            Signal::Timeout => return self.fail(OutputError::Stalled),
            Signal::Failed(e) => return self.fail(output_error(&e)),
        }
        let woke = self.clock.now();
        self.stats.wakes += 1;
        match self.dev.padding() {
            Ok(padding) => self.padding = padding,
            Err(e) => return self.fail(output_error(&e)),
        }
        let read = self.clock.now();
        if read.0 - woke.0 > self.period_us / 2 {
            self.stats.slow_padding_reads += 1;
        }
        self.stats.last = Some(WakeTrace {
            woke,
            read,
            padding: self.padding,
        });
        match self.dev.position() {
            Some(Ok(frames)) => self.stats.position = Some(frames),
            Some(Err(_)) => self.stats.position_failures += 1,
            None => {}
        }
        Wake {
            queued_from: self.stats.frames.saturating_sub(u64::from(self.padding)),
            at: read,
            padding: self.padding,
            priming: false,
        }
    }

    fn queue_periods(&self) -> Option<u32> {
        Some(self.queue / self.period.max(1))
    }

    fn set_queue_periods(&mut self, periods: u32) -> Option<u32> {
        let periods = periods.clamp(1, self.max_queue_periods);
        self.queue = periods * self.period;
        Some(periods)
    }

    fn write(&mut self, f: impl FnOnce(&mut [f32])) -> Result<(), OutputError> {
        if let Some(e) = self.fault {
            return Err(e);
        }
        let frames = room(self.queue, self.padding, self.period);
        if frames == 0 {
            f(&mut []);
            return Ok(());
        }
        #[expect(
            clippy::indexing_slicing,
            reason = "`room` is at most `queue`, which stays within the `max_queue_periods` periods `scratch` holds"
        )]
        let block = &mut self.scratch[..frames as usize * CHANNELS];
        let channels = self.channels;
        self.dev
            .fill(frames, |dst| {
                f(block);
                spread(block, dst, channels);
            })
            .map_err(|e| output_error(&e))?;
        self.padding += frames;
        self.stats.frames += u64::from(frames);
        Ok(())
    }
}

pub struct WasapiShared<C> {
    // The stream first: fields drop in order, and COM must outlive it.
    stream: Stream<Endpoint, C>,
    grant: Grant,
    _mmcss: Option<Mmcss>,
    _com: Option<Com>,
}

impl<C: TimeSource> WasapiShared<C> {
    pub fn open(clock: C) -> Result<Self, WasapiError> {
        Self::open_inner(clock, None)
    }

    fn open_inner(clock: C, refuse: Option<Fallback>) -> Result<Self, WasapiError> {
        let com = Com::init()?;
        let mmcss = Mmcss::pro_audio();
        let os = WasapiError::os;
        // SAFETY: COM calls on an initialized thread, on live interfaces;
        // the mix format outlives every call that reads it.
        let (client, grant, render, position) = unsafe {
            let devices: IMMDeviceEnumerator =
                CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)
                    .map_err(|e| os("CoCreateInstance(MMDeviceEnumerator)", e))?;
            let device = devices
                .GetDefaultAudioEndpoint(eRender, eConsole)
                .map_err(endpoint_error)?;
            let probe: IAudioClient = device
                .Activate(CLSCTX_ALL, None)
                .map_err(|e| os("Activate(IAudioClient)", e))?;
            let format = MixFormat(probe.GetMixFormat().map_err(|e| os("GetMixFormat", e))?);
            let (rate, channels) = check_format(format.0)?;
            let mut engine_periods = None;
            let shortest = match refuse {
                Some(f) => Err(f),
                None => init_shortest(&probe, format.0, &mut engine_periods),
            };
            let (client, period, fallback, widened) = match shortest {
                Ok((client, period)) => {
                    let buffer = client.GetBufferSize().map_err(|e| os("GetBufferSize", e))?;
                    match reopen_wider(engine_periods, period, buffer) {
                        Some(exact) => {
                            drop(client);
                            let (client, period) =
                                init_default(&device, format.0, rate, Some(exact))?;
                            (client, period, None, true)
                        }
                        None => (client, period, None, false),
                    }
                }
                Err(fallback) => {
                    // A fresh client: a refused one cannot be initialized
                    // again.
                    let (client, period) = init_default(&device, format.0, rate, None)?;
                    (client, period, Some(fallback), false)
                }
            };
            let buffer = client.GetBufferSize().map_err(|e| os("GetBufferSize", e))?;
            let render: IAudioRenderClient = client
                .GetService()
                .map_err(|e| os("GetService(IAudioRenderClient)", e))?;
            let position = client
                .GetService::<IAudioClock>()
                .and_then(|c| {
                    let hz = c.GetFrequency()?;
                    Ok((c, hz))
                })
                .ok();
            let grant = Grant {
                rate,
                channels,
                period,
                buffer,
                queue_periods: QUEUE_PERIODS.min(buffer_periods(buffer, period)),
                max_queue_periods: buffer_periods(buffer, period),
                engine_periods,
                fallback,
                widened,
                mmcss: mmcss.is_some(),
            };
            (client, grant, render, position)
        };
        let event = Event::new()?;
        // SAFETY: a valid event handle, kept until the client is released.
        unsafe { client.SetEventHandle(event.0) }.map_err(|e| os("SetEventHandle", e))?;
        let endpoint = Endpoint {
            render,
            position,
            client,
            event,
            rate: grant.rate,
            frame_bytes: usize::from(grant.channels) * size_of::<f32>(),
        };
        Ok(Self {
            stream: Stream::new(
                endpoint,
                clock,
                (grant.rate, grant.period, grant.channels),
                grant.queue_periods,
                grant.max_queue_periods,
            ),
            grant,
            _mmcss: mmcss,
            _com: com,
        })
    }

    #[must_use]
    pub fn grant(&self) -> &Grant {
        &self.grant
    }

    #[must_use]
    pub fn stats(&self) -> &WasapiStats {
        &self.stream.stats
    }

    pub fn close(mut self) -> Result<WasapiStats, WasapiError> {
        let stats = self.stream.stats;
        self.stream
            .stop()
            .map_err(|e| WasapiError::os("IAudioClient::Stop", e))?;
        Ok(stats)
    }
}

impl<C: TimeSource> AudioOutput for WasapiShared<C> {
    fn rate(&self) -> u32 {
        self.stream.rate()
    }

    fn period(&self) -> u32 {
        self.stream.period()
    }

    fn wait(&mut self) -> Wake {
        self.stream.wait()
    }

    fn write(&mut self, f: impl FnOnce(&mut [f32])) -> Result<(), OutputError> {
        self.stream.write(f)
    }

    fn queue_periods(&self) -> Option<u32> {
        self.stream.queue_periods()
    }

    fn set_queue_periods(&mut self, periods: u32) -> Option<u32> {
        self.stream.set_queue_periods(periods)
    }
}

impl<C> Drop for WasapiShared<C> {
    fn drop(&mut self) {
        let _ = self.stream.stop();
    }
}

impl<C> fmt::Debug for WasapiShared<C> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WasapiShared")
            .field("grant", &self.grant)
            .field("stats", &self.stream.stats)
            .field("phase", &self.stream.phase)
            .field("fault", &self.stream.fault)
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicI64, Ordering};
    use std::time::{Duration, Instant};

    use windows::Win32::Foundation::{E_FAIL, E_NOINTERFACE};
    use windows::Win32::System::Com::COINIT_APARTMENTTHREADED;
    use windows::core::GUID;

    use super::*;

    struct Elapsed(Instant);

    impl TimeSource for Elapsed {
        fn now(&self) -> TimeUs {
            TimeUs(self.0.elapsed().as_micros() as i64)
        }
    }

    fn plain(tag: u16, bits: u16, channels: u16, rate: u32) -> WAVEFORMATEX {
        WAVEFORMATEX {
            wFormatTag: tag,
            nChannels: channels,
            nSamplesPerSec: rate,
            nAvgBytesPerSec: rate * u32::from(channels) * u32::from(bits / 8),
            nBlockAlign: channels * bits / 8,
            wBitsPerSample: bits,
            cbSize: 0,
        }
    }

    fn extensible(sub: GUID, bits: u16, channels: u16, rate: u32) -> WAVEFORMATEXTENSIBLE {
        let mut f = WAVEFORMATEXTENSIBLE {
            Format: plain(0xFFFE, bits, channels, rate),
            SubFormat: sub,
            ..Default::default()
        };
        f.Format.cbSize = 22;
        f
    }

    const FLOAT: GUID = GUID::from_u128(0x0000_0003_0000_0010_8000_00aa_0038_9b71);
    const PCM: GUID = GUID::from_u128(0x0000_0001_0000_0010_8000_00aa_0038_9b71);

    fn check(f: *const WAVEFORMATEX) -> Result<(u32, u16), (u16, u16, u16)> {
        // SAFETY: the callers pass a whole format on their stack.
        unsafe { check_format(f) }.map_err(|e| match e {
            WasapiError::UnsupportedFormat {
                tag,
                bits,
                channels,
            } => (tag, bits, channels),
            other => panic!("{other}"),
        })
    }

    fn check_ext(f: &WAVEFORMATEXTENSIBLE) -> Result<(u32, u16), (u16, u16, u16)> {
        check(std::ptr::from_ref(f).cast())
    }

    #[test]
    fn float_mix_formats_of_two_or_more_channels_are_accepted_at_any_rate() {
        assert_eq!(check(&plain(3, 32, 2, 44_100)), Ok((44_100, 2)));
        assert_eq!(
            check_ext(&extensible(FLOAT, 32, 6, 96_000)),
            Ok((96_000, 6))
        );
    }

    #[test]
    fn other_mix_formats_are_refused_with_what_they_are() {
        assert_eq!(check(&plain(1, 16, 2, 48_000)), Err((1, 16, 2)));
        assert_eq!(
            check_ext(&extensible(PCM, 32, 2, 48_000)),
            Err((0xFFFE, 32, 2))
        );
        assert_eq!(check(&plain(3, 64, 2, 48_000)), Err((3, 64, 2)));
        assert_eq!(
            check_ext(&extensible(FLOAT, 32, 1, 48_000)),
            Err((0xFFFE, 32, 1))
        );
    }

    #[test]
    fn the_queue_holds_what_the_buffer_holds_up_to_three_periods() {
        assert_eq!(buffer_periods(1_056, 480), 2);
        assert_eq!(buffer_periods(1_440, 480), 3);
        assert_eq!(buffer_periods(4_800, 480), 3);
        assert_eq!(buffer_periods(959, 480), 1);
        assert_eq!(buffer_periods(100, 480), 1);
    }

    #[test]
    fn a_short_buffer_is_widened_only_when_no_shorter_period_is_lost() {
        let fixed = EnginePeriods {
            default: 441,
            fundamental: 441,
            min: 441,
            max: 441,
        };
        let shorter = EnginePeriods { min: 147, ..fixed };
        assert_eq!(reopen_wider(Some(fixed), 441, 970), Some(441));
        assert_eq!(reopen_wider(Some(fixed), 441, 1_323), None);
        assert_eq!(reopen_wider(Some(shorter), 147, 400), None);
        let fractional = EnginePeriods {
            default: 448,
            fundamental: 448,
            min: 448,
            max: 448,
        };
        assert_eq!(reopen_wider(Some(fractional), 448, 970), Some(448));
        assert_eq!(reopen_wider(None, 441, 970), None);
        assert_eq!(wide_buffer_hns(100_000), 350_000);
        assert!(hns_to_frames(wide_buffer_hns(100_000), 44_100) >= 3 * 441);
    }

    #[test]
    fn writes_are_whole_periods_up_to_the_queue() {
        assert_eq!(room(960, 0, 480), 960);
        assert_eq!(room(960, 480, 480), 480);
        assert_eq!(room(960, 481, 480), 0);
        assert_eq!(room(960, 1_000, 480), 0);
        assert_eq!(room(960, 0, 0), 960);
    }

    #[test]
    fn durations_convert_to_the_nearest_frame() {
        assert_eq!(hns_to_frames(100_000, 48_000), 480);
        assert_eq!(hns_to_frames(100_000, 44_100), 441);
        assert_eq!(hns_to_frames(101_587, 48_000), 488);
        assert_eq!(hns_to_frames(101_587, 44_100), 448);
        assert_eq!(hns_to_frames(-5, 48_000), 0);
    }

    #[test]
    fn device_positions_convert_to_frames_or_none() {
        assert_eq!(
            position_frames(10_000_000, 10_000_000, 48_000),
            Some(48_000)
        );
        assert_eq!(position_frames(1, 3, 48_000), Some(16_000));
        assert_eq!(position_frames(1, 0, 48_000), None);
        assert_eq!(position_frames(u64::MAX, 1, 2), None);
    }

    fn floats(bytes: &[u8]) -> Vec<f32> {
        let (words, rest) = bytes.as_chunks::<4>();
        assert!(rest.is_empty());
        words.iter().map(|&b| f32::from_ne_bytes(b)).collect()
    }

    #[test]
    fn stereo_fills_the_first_two_channels_and_silences_the_rest() {
        let src = [0.25, -0.5, 0.75, -1.0];
        let mut two = [0xFF; 16];
        spread(&src, &mut two, 2);
        assert_eq!(floats(&two), [0.25, -0.5, 0.75, -1.0]);
        let mut four = [0xFF; 32];
        spread(&src, &mut four, 4);
        assert_eq!(floats(&four), [0.25, -0.5, 0.0, 0.0, 0.75, -1.0, 0.0, 0.0]);
    }

    #[test]
    fn errors_map_to_device_lost_and_no_endpoint() {
        let invalidated = windows::core::Error::from_hresult(AUDCLNT_E_DEVICE_INVALIDATED);
        assert_eq!(output_error(&invalidated), OutputError::DeviceLost);
        let fail = windows::core::Error::from_hresult(E_FAIL);
        assert_eq!(
            output_error(&fail),
            OutputError::Failed(0x8000_4005_u32 as i32)
        );
        let not_found = windows::core::Error::from_hresult(HRESULT(0x8007_0490_u32 as i32));
        assert!(matches!(endpoint_error(not_found), WasapiError::NoEndpoint));
        assert!(matches!(
            endpoint_error(fail),
            WasapiError::Os {
                call: "GetDefaultAudioEndpoint",
                ..
            }
        ));
    }

    #[test]
    fn an_os_failure_is_the_source_and_its_text_is_printed_once() {
        use std::error::Error as _;
        let error = windows::core::Error::from_hresult(E_FAIL);
        let e = WasapiError::os("IAudioClient::Start", error.clone());
        assert_eq!(e.to_string(), "IAudioClient::Start failed");
        let source = e.source().expect("the OS error is the source");
        assert_eq!(
            source
                .downcast_ref::<windows::core::Error>()
                .map(windows::core::Error::code),
            Some(error.code())
        );
        assert!(!e.to_string().contains(&source.to_string()));
        assert!(WasapiError::NoEndpoint.source().is_none());
    }

    #[test]
    fn a_thread_in_a_single_threaded_apartment_keeps_it() {
        std::thread::spawn(|| {
            // SAFETY: per-thread initialization, balanced below.
            unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }
                .ok()
                .unwrap();
            assert!(matches!(Com::init(), Ok(None)));
            // SAFETY: balances the initialization above.
            unsafe { CoUninitialize() };
        })
        .join()
        .unwrap();
    }

    fn play_silence(out: &mut WasapiShared<Elapsed>, wakes: u32) {
        let queue = out.grant().queue_periods * out.grant().period;
        let first = out.wait();
        assert_eq!(
            (first.queued_from, first.padding, first.priming),
            (0, 0, true)
        );
        let mut filled = 0;
        out.write(|b| {
            filled = b.len();
            b.fill(0.0);
        })
        .unwrap();
        assert_eq!(filled, queue as usize * CHANNELS);
        for _ in 0..wakes {
            out.wait();
            out.write(|b| b.fill(0.0)).unwrap();
        }
        assert_eq!(out.stats().wakes, u64::from(wakes));
    }

    #[test]
    #[ignore = "needs an audio output device"]
    fn a_refused_client3_falls_back_to_the_default_period_and_records_it() {
        let refused = Fallback {
            call: "IAudioClient3",
            code: E_NOINTERFACE.0,
        };
        let mut out = WasapiShared::open_inner(Elapsed(Instant::now()), Some(refused)).unwrap();
        let g = *out.grant();
        println!("fallback grant: {g:?}");
        assert_eq!(g.fallback, Some(refused));
        assert_eq!(g.engine_periods, None);
        assert!(g.period > 0);
        play_silence(&mut out, 20);
        out.close().unwrap();
    }

    #[test]
    #[ignore = "needs an audio output device"]
    fn a_missing_buffer_event_fails_the_next_write_within_the_timeout() {
        let mut out = WasapiShared::open(Elapsed(Instant::now())).unwrap();
        play_silence(&mut out, 3);
        let _signaled = std::mem::replace(&mut out.stream.dev.event, Event::new().unwrap());
        let start = Instant::now();
        out.wait();
        let waited = start.elapsed();
        assert!(waited >= Duration::from_millis(u64::from(EVENT_TIMEOUT_MS)));
        assert!(waited < Duration::from_secs(5), "{waited:?}");
        let mut called = false;
        assert_eq!(out.write(|_| called = true), Err(OutputError::Stalled));
        assert!(!called);
        let start = Instant::now();
        out.wait();
        assert!(start.elapsed() < Duration::from_millis(u64::from(EVENT_TIMEOUT_MS)));
        out.close().unwrap();
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum Call {
        Start,
        Wait,
        Padding,
        Fill(u32),
    }

    struct FakeClock(Arc<AtomicI64>);

    impl TimeSource for FakeClock {
        fn now(&self) -> TimeUs {
            TimeUs(self.0.load(Ordering::Relaxed))
        }
    }

    struct Fake {
        now: Arc<AtomicI64>,
        period: u64,
        period_us: i64,
        queue: u64,
        first_pass_us: i64,
        started: Option<i64>,
        passes: u64,
        released: u64,
        consumed: u64,
        short_passes: u64,
        signaled: bool,
        late: Vec<i64>,
        slow_read: Option<(u64, i64)>,
        prefill_us: i64,
        forced: Option<fn() -> Signal>,
        wakes: u64,
        calls: Vec<Call>,
        buf: Vec<u8>,
    }

    impl Fake {
        fn new() -> Self {
            Self {
                now: Arc::new(AtomicI64::new(0)),
                period: 480,
                period_us: 10_000,
                queue: 960,
                first_pass_us: 1_000,
                started: None,
                passes: 0,
                released: 0,
                consumed: 0,
                short_passes: 0,
                signaled: false,
                late: Vec::new(),
                slow_read: None,
                prefill_us: 0,
                forced: None,
                wakes: 0,
                calls: Vec::new(),
                buf: vec![0; 960 * 8],
            }
        }

        fn now(&self) -> i64 {
            self.now.load(Ordering::Relaxed)
        }

        fn pass_at(&self, k: u64) -> Option<i64> {
            Some(self.started? + self.first_pass_us + k as i64 * self.period_us)
        }

        fn advance_to(&mut self, t: i64) {
            while let Some(at) = self.pass_at(self.passes)
                && at <= t
            {
                let take = self.period.min(self.released - self.consumed);
                self.short_passes += u64::from(take < self.period);
                self.consumed += take;
                self.passes += 1;
                self.signaled = true;
            }
            self.now.store(t, Ordering::Relaxed);
        }

        fn read_at(&self, frame: u64) -> i64 {
            self.pass_at(frame / self.period).unwrap()
        }
    }

    impl Device for Fake {
        fn start(&mut self) -> windows::core::Result<()> {
            self.calls.push(Call::Start);
            self.started = Some(self.now());
            Ok(())
        }

        fn wait(&mut self, timeout_ms: u32) -> Signal {
            self.calls.push(Call::Wait);
            if let Some(forced) = self.forced {
                return forced();
            }
            if !self.signaled {
                match self.pass_at(self.passes) {
                    Some(at) => self.advance_to(at),
                    None => {
                        self.advance_to(self.now() + i64::from(timeout_ms) * 1_000);
                        return Signal::Timeout;
                    }
                }
            }
            self.signaled = false;
            let late = self.late.get(self.wakes as usize).copied().unwrap_or(0);
            self.wakes += 1;
            self.advance_to(self.now() + late);
            Signal::Event
        }

        fn padding(&mut self) -> windows::core::Result<u32> {
            self.calls.push(Call::Padding);
            if let Some((wake, us)) = self.slow_read
                && wake + 1 == self.wakes
            {
                self.advance_to(self.now() + us);
            }
            Ok((self.released - self.consumed) as u32)
        }

        fn fill(&mut self, frames: u32, f: impl FnOnce(&mut [u8])) -> windows::core::Result<()> {
            self.calls.push(Call::Fill(frames));
            if self.released - self.consumed + u64::from(frames) > self.queue {
                return Err(windows::core::Error::from_hresult(HRESULT(
                    0x8889_0006_u32 as i32,
                )));
            }
            f(&mut self.buf[..frames as usize * 8]);
            let first = self.released == 0;
            self.released += u64::from(frames);
            if first {
                self.advance_to(self.now() + self.prefill_us);
            }
            Ok(())
        }

        fn position(&mut self) -> Option<windows::core::Result<u64>> {
            None
        }

        fn stop(&mut self) -> windows::core::Result<()> {
            Ok(())
        }
    }

    fn stream(fake: Fake) -> Stream<Fake, FakeClock> {
        let clock = FakeClock(Arc::clone(&fake.now));
        Stream::new(fake, clock, (48_000, 480, 2), 2, 2)
    }

    #[test]
    fn the_stream_starts_after_the_prefill_and_times_wakes_after_the_padding() {
        let mut s = stream(Fake::new());
        let w = s.wait();
        assert!(w.priming);
        assert!(s.dev.calls.is_empty());
        assert!(s.wait().priming);
        assert!(s.dev.calls.is_empty());
        s.write(|b| b.fill(0.0)).unwrap();
        let w = s.wait();
        assert!(!w.priming);
        assert_eq!(
            s.dev.calls,
            [Call::Fill(960), Call::Start, Call::Wait, Call::Padding]
        );
    }

    #[test]
    fn a_deeper_queue_is_filled_at_the_next_write_up_to_the_buffer() {
        let mut fake = Fake::new();
        fake.queue = 1_440;
        fake.buf = vec![0; 1_440 * 8];
        let clock = FakeClock(Arc::clone(&fake.now));
        let mut s = Stream::new(fake, clock, (48_000, 480, 2), 2, 3);
        assert_eq!(s.queue_periods(), Some(2));
        let mut step = || {
            s.wait();
            s.write(|b| b.fill(0.0)).unwrap();
        };
        step();
        step();
        assert_eq!(s.set_queue_periods(3), Some(3));
        assert_eq!(s.queue_periods(), Some(3));
        let mut step = || {
            s.wait();
            s.write(|b| b.fill(0.0)).unwrap();
        };
        step();
        step();
        let fills: Vec<Call> = s
            .dev
            .calls
            .iter()
            .copied()
            .filter(|c| matches!(c, Call::Fill(_)))
            .collect();
        assert_eq!(
            fills,
            [
                Call::Fill(960),
                Call::Fill(480),
                Call::Fill(960),
                Call::Fill(480)
            ]
        );
        assert_eq!(s.dev.short_passes, 0);
        assert_eq!(s.set_queue_periods(5), Some(3));
        assert_eq!(s.set_queue_periods(0), Some(1));
        let mut two = stream(Fake::new());
        assert_eq!(two.set_queue_periods(3), Some(2));
        assert_eq!(two.queue_periods(), Some(2));
    }

    #[test]
    fn a_timed_wake_precedes_the_pass_reading_its_first_queued_frame_by_at_most_a_period() {
        let mut fake = Fake::new();
        fake.late = vec![0, 3_000, 700, 9_000, 50, 4_000, 0, 2_500, 9_900, 10];
        fake.slow_read = Some((5, 7_000));
        let mut s = stream(fake);
        assert!(s.wait().priming);
        s.write(|b| b.fill(0.25)).unwrap();
        let mut timed = 0;
        for _ in 0..40 {
            let w = s.wait();
            assert!(!w.priming);
            let pass = s.dev.read_at(w.queued_from);
            assert!(
                w.at.0 < pass && pass <= w.at.0 + 10_000,
                "{w:?} read at {pass}"
            );
            assert_eq!(w.padding, s.stats.last.unwrap().padding);
            timed += 1;
            s.write(|b| b.fill(0.25)).unwrap();
        }
        assert_eq!(timed, 40);
        assert_eq!(s.dev.short_passes, 0);
        assert_eq!(s.stats.slow_padding_reads, 1);
    }

    #[test]
    fn a_delayed_prefill_does_not_shift_the_mix_clock() {
        let mut fake = Fake::new();
        fake.prefill_us = 12_000;
        let mut s = stream(fake);
        let bank = Arc::new(crate::SoundBank::from_sounds(
            48_000,
            vec![crate::Sound::mono(vec![100; 16])],
        ));
        let mut e = crate::AudioEngine::new(bank, &[], 48_000, 480, 4, 4).unwrap();
        let (_tx, mut rx) = rtrb::RingBuffer::<crate::SoundCmd>::new(4);
        for _ in 0..30 {
            e.step(&mut s, &mut rx).unwrap();
        }
        assert_eq!(s.dev.started, Some(12_000));
        assert_eq!(s.dev.short_passes, 0);
        for frame in [0, 480 * 7, 480 * 29] {
            let pass = 13_000 + (frame / 480) as i64 * 10_000;
            assert_eq!(s.dev.read_at(frame), pass);
            assert_eq!(e.clock().time_at(frame), Some(TimeUs(pass)), "{frame}");
        }
    }

    #[test]
    fn a_failed_wait_keeps_the_os_error_and_a_timeout_stalls() {
        let mut fake = Fake::new();
        fake.forced = Some(|| {
            Signal::Failed(windows::core::Error::from_hresult(HRESULT(
                0x8007_0006_u32 as i32,
            )))
        });
        let mut s = stream(fake);
        s.wait();
        s.write(|b| b.fill(0.0)).unwrap();
        assert!(s.wait().priming);
        let mut called = false;
        assert_eq!(
            s.write(|_| called = true),
            Err(OutputError::Failed(0x8007_0006_u32 as i32))
        );
        assert!(!called);

        let mut fake = Fake::new();
        fake.forced = Some(|| Signal::Timeout);
        let mut s = stream(fake);
        s.wait();
        s.write(|b| b.fill(0.0)).unwrap();
        s.wait();
        assert_eq!(s.write(|_| {}), Err(OutputError::Stalled));
    }

    #[test]
    fn waiting_on_a_bad_handle_fails_with_the_thread_error() {
        match wait_handle(HANDLE::default(), 0) {
            Signal::Failed(e) => assert_eq!(e.code(), HRESULT(0x8007_0006_u32 as i32)),
            other => panic!("{other:?}"),
        }
        let event = Event::new().unwrap();
        assert!(matches!(wait_handle(event.0, 1), Signal::Timeout));
    }
}
