use std::collections::HashMap;
use std::fs::File;
use std::io::{Cursor, ErrorKind, Read};
use std::panic::{self, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

pub use bms_model::Speed;
use bms_model::{Chart, NoteKind, SoundId};
use rubato::audioadapter_buffers::direct::InterleavedSlice;
use rubato::{Fft, FixedSync, Resampler};
use sha2::{Digest, Sha256};
use symphonia::core::codecs::audio::{AudioCodecParameters, AudioDecoderOptions};
use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::formats::probe::Hint;
use symphonia::core::formats::{FormatOptions, FormatReader, TrackType};
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;

pub const MIN_RATE: u32 = 8_000;
pub const MAX_RATE: u32 = 384_000;

fn gcd(mut a: u64, mut b: u64) -> u64 {
    while b != 0 {
        (a, b) = (b, a % b);
    }
    a
}

const CHUNK: usize = 1024;

#[cfg(test)]
const BOUND_DERIVED_FOR: [(&str, &str); 3] = [
    ("rubato", "5.0.1"),
    ("realfft", "3.5.0"),
    ("rustfft", "6.4.1"),
];

const FFT_BYTES_PER_POINT: u64 = 208;
const FFT_FIXED_BYTES: u64 = 64 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stage {
    from: u32,
    to: u32,
    channels: usize,
    workspace: u64,
}

impl Stage {
    #[must_use]
    pub fn new(from: u32, to: u32, channels: usize) -> Self {
        Self {
            from,
            to,
            channels,
            workspace: workspace_bound(from, to, channels),
        }
    }

    #[must_use]
    pub fn rates(&self) -> (u32, u32) {
        (self.from, self.to)
    }

    #[must_use]
    pub fn channels(&self) -> usize {
        self.channels
    }

    #[must_use]
    pub fn workspace_bound(&self) -> u64 {
        self.workspace
    }

    pub fn convert(&self, samples: &[i16], out_frames: u64) -> Result<Vec<i16>, String> {
        resample(
            samples,
            self.channels,
            self.from,
            self.to,
            out_frames,
            &|_| false,
        )
        .map(Option::unwrap_or_default)
    }

    fn convert_until(
        &self,
        samples: &[i16],
        out_frames: u64,
        stopped: &dyn Fn(Phase) -> bool,
    ) -> Result<Option<Vec<i16>>, String> {
        resample(
            samples,
            self.channels,
            self.from,
            self.to,
            out_frames,
            stopped,
        )
    }
}

/// Mirrors the buffers `rubato`'s `Fft::new` and its realfft/rustfft plans allocate: derive it
/// and the `FFT_*` constants again from their sources when `BOUND_DERIVED_FOR` changes.
fn workspace_bound(from: u32, to: u32, ch: usize) -> u64 {
    const VEC: u64 = 24;
    let (from, to, ch) = (u64::from(from.max(1)), u64::from(to.max(1)), ch as u64);
    let chunk = CHUNK as u64;
    let g = gcd(from, to);
    let blocks = (chunk / 4).div_ceil(from / g).max(1);
    let (n_in, n_out) = (blocks * from / g, blocks * to / g);
    let out_max = chunk.div_ceil(n_in) * n_out;
    let sincs = 4 * n_in + (4 + 8) * n_in + 4 * n_in + 2 * VEC;
    let filter = 8 * n_in + 2 * 8 * (n_in + 1) + 8 * n_in;
    let output = 8 * (n_out + 1) + 8 * n_out;
    let ffts = (FFT_BYTES_PER_POINT * n_in + FFT_FIXED_BYTES)
        + (FFT_BYTES_PER_POINT * n_out + FFT_FIXED_BYTES);
    let per_channel = 4 * n_out + 4 * (chunk + n_in) + 4 * (out_max + n_out) + 3 * VEC + 1;
    let chunks = 4 * ch * (chunk + out_max);
    sincs + filter + output + ffts + ch * per_channel + 3 * VEC + chunks
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Conversion {
    pub device: Option<Stage>,
    pub speed: Option<Stage>,
}

#[must_use]
pub fn plan_conversion(src_rate: u32, rate: u32, speed: Speed, channels: usize) -> Conversion {
    let (from, to) = speed.ratio();
    Conversion {
        device: (src_rate != rate).then(|| Stage::new(src_rate, rate, channels)),
        speed: (speed != Speed::NORMAL).then(|| Stage::new(from, to, channels)),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BankLimits {
    pub max_sound_seconds: u32,
    pub max_bank_bytes: u64,
    pub max_file_bytes: u64,
    pub max_decode_threads: usize,
}

impl Default for BankLimits {
    fn default() -> Self {
        Self {
            max_sound_seconds: 600,
            max_bank_bytes: 512 * 1024 * 1024,
            max_file_bytes: 128 * 1024 * 1024,
            max_decode_threads: 4,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cap {
    SoundLength,
    BankMemory,
    FileSize,
}

impl Cap {
    #[must_use]
    pub const fn what(self) -> &'static str {
        match self {
            Self::SoundLength => "sound length in frames",
            Self::BankMemory => "decoded sound memory in bytes",
            Self::FileSize => "sound file size in bytes",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Found {
    Declared,
    WhileDecoding,
}

impl Found {
    #[must_use]
    pub const fn how(self) -> &'static str {
        match self {
            Self::Declared => "before decoding",
            Self::WhileDecoding => "while decoding",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum BankError {
    #[error("the device rate {rate} Hz is outside {MIN_RATE}-{MAX_RATE} Hz")]
    RateOutOfRange { rate: u32 },
    #[error(
        "sound {:02} exceeds the {} cap {}: {amount} > {limit}",
        .sound.0,
        .cap.what(),
        .found.how()
    )]
    OverCap {
        cap: Cap,
        found: Found,
        sound: SoundId,
        amount: u64,
        limit: u64,
    },
    #[error("the load was cancelled")]
    Cancelled,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BankWarning {
    Undecodable { sound: SoundId, reason: String },
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LoadStats {
    pub decode_threads: usize,
    pub files: usize,
    pub peak_raw_bytes: u64,
    pub elapsed: Duration,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Sound {
    stereo: bool,
    samples: Vec<i16>,
}

impl Sound {
    #[must_use]
    pub fn mono(samples: Vec<i16>) -> Self {
        Self {
            stereo: false,
            samples,
        }
    }

    #[must_use]
    pub fn stereo(samples: Vec<i16>) -> Self {
        Self {
            stereo: true,
            samples,
        }
    }

    #[must_use]
    pub fn is_stereo(&self) -> bool {
        self.stereo
    }

    #[must_use]
    pub fn samples(&self) -> &[i16] {
        &self.samples
    }

    #[must_use]
    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    pub fn frames(&self) -> u64 {
        (self.samples.len() / self.channels()) as u64
    }

    #[must_use]
    pub fn bytes(&self) -> u64 {
        self.samples.len() as u64 * 2
    }

    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    fn channels(&self) -> usize {
        if self.stereo { 2 } else { 1 }
    }

    pub(crate) fn scale_through_clipper(&mut self, gain: f32, cancel: &dyn Fn() -> bool) -> bool {
        for chunk in self
            .samples
            .chunks_mut(crate::BLOCK_FRAMES * crate::CHANNELS)
        {
            if cancel() {
                return false;
            }
            for s in chunk {
                let y = crate::soft_clip(f32::from(*s) / 32_768.0 * gain);
                *s = (y * 32_768.0).round().clamp(-32_768.0, 32_767.0) as i16;
            }
        }
        true
    }

    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    #[expect(
        clippy::indexing_slicing,
        reason = "the mixer reads only frames below `frames()`, so every sample index is in bounds"
    )]
    pub(crate) fn frame(&self, i: usize) -> (f32, f32) {
        let to_f32 = |s: i16| f32::from(s) / 32_768.0;
        if self.stereo {
            (to_f32(self.samples[2 * i]), to_f32(self.samples[2 * i + 1]))
        } else {
            let x = to_f32(self.samples[i]);
            (x, x)
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FileStamp {
    pub len: u64,
    pub modified: Option<SystemTime>,
    pub identity: Option<u128>,
}

impl FileStamp {
    #[must_use]
    pub fn of(file: &File) -> Option<Self> {
        let m = file.metadata().ok()?;
        Some(Self {
            len: m.len(),
            modified: m.modified().ok(),
            identity: None,
        })
    }
}

pub type Stamper = fn(&File) -> Option<FileStamp>;

#[derive(Clone, Debug)]
enum Kept {
    Sound(Arc<Sound>),
    Silent(String),
}

#[derive(Clone, Debug)]
struct BankFile {
    stamp: FileStamp,
    hash: [u8; 32],
    kept: Kept,
}

#[derive(Clone, Debug)]
pub struct Reuse {
    rate: u32,
    speed: Speed,
    stamper: Stamper,
    files: HashMap<PathBuf, BankFile>,
}

impl Reuse {
    #[must_use]
    pub fn fresh(rate: u32, speed: Speed, stamper: Stamper) -> Self {
        Self {
            rate,
            speed,
            stamper,
            files: HashMap::new(),
        }
    }

    #[must_use]
    pub fn covers(&self, chart: &Chart) -> bool {
        referenced(chart).into_iter().all(|id| {
            chart
                .sounds
                .get(usize::from(id.0))
                .and_then(|s| s.path.as_deref())
                .is_none_or(|p| self.files.contains_key(p))
        })
    }

    #[must_use]
    pub fn files(&self) -> usize {
        self.files.len()
    }

    #[must_use]
    pub fn rate(&self) -> u32 {
        self.rate
    }

    #[must_use]
    pub fn speed(&self) -> Speed {
        self.speed
    }
}

#[derive(Clone, Debug)]
pub struct SoundBank {
    rate: u32,
    speed: Speed,
    slots: Vec<Option<u32>>,
    sounds: Vec<Arc<Sound>>,
    warnings: Vec<BankWarning>,
    stats: LoadStats,
    chart_sounds: Option<[u8; 32]>,
    reads: HashMap<PathBuf, FileRead>,
    files: HashMap<PathBuf, BankFile>,
    stamper: Stamper,
}

impl Default for SoundBank {
    fn default() -> Self {
        Self {
            rate: 0,
            speed: Speed::default(),
            slots: Vec::new(),
            sounds: Vec::new(),
            warnings: Vec::new(),
            stats: LoadStats::default(),
            chart_sounds: None,
            reads: HashMap::new(),
            files: HashMap::new(),
            stamper: FileStamp::of,
        }
    }
}

impl SoundBank {
    #[must_use]
    pub fn from_sounds(rate: u32, sounds: Vec<Sound>) -> Self {
        Self {
            rate,
            slots: (0..sounds.len() as u32).map(Some).collect(),
            sounds: sounds.into_iter().map(Arc::new).collect(),
            ..Self::default()
        }
    }

    #[must_use]
    pub fn reusable(&self, chart: &Chart) -> Reuse {
        let mut files = HashMap::new();
        for id in referenced(chart) {
            let Some(path) = chart
                .sounds
                .get(usize::from(id.0))
                .and_then(|s| s.path.as_deref())
            else {
                continue;
            };
            if files.contains_key(path) {
                continue;
            }
            let Some(file) = self.files.get(path) else {
                continue;
            };
            let now = File::open(path).ok().and_then(|f| (self.stamper)(&f));
            if now == Some(file.stamp) {
                files.insert(path.to_owned(), file.clone());
            }
        }
        Reuse {
            rate: self.rate,
            speed: self.speed,
            stamper: self.stamper,
            files,
        }
    }

    #[must_use]
    pub fn rate(&self) -> u32 {
        self.rate
    }

    #[must_use]
    pub fn speed(&self) -> Speed {
        self.speed
    }

    #[must_use]
    pub fn get(&self, id: SoundId) -> Option<&Sound> {
        self.stored(self.slot(id)?)
    }

    #[must_use]
    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    pub fn slot(&self, id: SoundId) -> Option<u32> {
        self.slots.get(usize::from(id.0)).copied().flatten()
    }

    #[must_use]
    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    pub fn stored(&self, index: u32) -> Option<&Sound> {
        self.sounds.get(index as usize).map(|s| &**s)
    }

    #[must_use]
    pub fn stored_count(&self) -> usize {
        self.sounds.len()
    }

    #[must_use]
    pub fn bytes(&self) -> u64 {
        self.sounds.iter().map(|s| s.bytes()).sum()
    }

    #[must_use]
    pub fn warnings(&self) -> &[BankWarning] {
        &self.warnings
    }

    #[must_use]
    pub fn stats(&self) -> LoadStats {
        self.stats
    }

    #[must_use]
    pub fn file_read(&self, path: &Path) -> Option<FileRead> {
        self.reads.get(path).copied()
    }

    #[must_use]
    pub const fn with_chart_sounds(mut self, digest: [u8; 32]) -> Self {
        self.chart_sounds = Some(digest);
        self
    }

    #[must_use]
    pub const fn chart_sounds(&self) -> Option<[u8; 32]> {
        self.chart_sounds
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileRead {
    Read([u8; 32]),
    Unreadable,
}

fn device_frames(frames: u64, src_rate: u32, rate: u32) -> u64 {
    let n = u128::from(frames) * u128::from(rate);
    u64::try_from(n.div_ceil(u128::from(src_rate.max(1)))).unwrap_or(u64::MAX)
}

fn pcm_bytes(frames: u64, ch: u64) -> u64 {
    frames.saturating_mul(ch * 2)
}

fn cap_bytes(samples: &Vec<i16>) -> u64 {
    samples.capacity() as u64 * 2
}

fn grow(samples: &mut Vec<i16>, extra: u64, r: &mut Reservation<'_>) -> Result<(), u64> {
    let len = samples.len() as u64;
    let need = len + extra;
    let old = samples.capacity() as u64;
    if need <= old {
        return Ok(());
    }
    let new = need.max(old * 2);
    r.resize((old + new) * 2)?;
    samples.reserve_exact(usize::try_from(new - len).unwrap_or(usize::MAX));
    r.resize(cap_bytes(samples))
}

struct Reservation<'a> {
    used: &'a AtomicU64,
    max: u64,
    held: u64,
}

impl<'a> Reservation<'a> {
    fn new(used: &'a AtomicU64, max: u64) -> Self {
        Self { used, max, held: 0 }
    }

    fn resize(&mut self, bytes: u64) -> Result<(), u64> {
        if bytes <= self.held {
            self.used.fetch_sub(self.held - bytes, Ordering::Relaxed);
            self.held = bytes;
            return Ok(());
        }
        let add = bytes - self.held;
        self.held = bytes;
        let total = self.used.fetch_add(add, Ordering::Relaxed) + add;
        if total > self.max { Err(total) } else { Ok(()) }
    }

    fn commit(mut self) {
        self.held = 0;
    }
}

impl Drop for Reservation<'_> {
    fn drop(&mut self) {
        self.used.fetch_sub(self.held, Ordering::Relaxed);
    }
}

struct RawBytes<'a> {
    live: &'a AtomicU64,
    n: u64,
}

impl<'a> RawBytes<'a> {
    fn new(live: &'a AtomicU64) -> Self {
        Self { live, n: 0 }
    }

    fn set(&mut self, n: u64, peak: &AtomicU64) {
        let now = if n >= self.n {
            self.live.fetch_add(n - self.n, Ordering::Relaxed) + (n - self.n)
        } else {
            self.live.fetch_sub(self.n - n, Ordering::Relaxed) - (self.n - n)
        };
        self.n = n;
        peak.fetch_max(now, Ordering::Relaxed);
    }
}

impl Drop for RawBytes<'_> {
    fn drop(&mut self) {
        self.live.fetch_sub(self.n, Ordering::Relaxed);
    }
}

fn read_capped(
    path: &Path,
    (max, regular_only, stamper): (u64, bool, Stamper),
    sound: SoundId,
    raw: &mut RawBytes<'_>,
    peak: &AtomicU64,
) -> Result<(Vec<u8>, Option<FileStamp>), Stop> {
    let io = |e: std::io::Error| Stop::Io(e.kind(), e.to_string());
    let file = File::open(path).map_err(io)?;
    let stamp = stamper(&file);
    let metadata = file.metadata();
    if regular_only && !metadata.as_ref().is_ok_and(std::fs::Metadata::is_file) {
        return Err(Stop::Undecodable("not a regular file".into()));
    }
    let hint = metadata.map_or(0, |m| m.len()).min(max.saturating_add(1));
    raw.set(hint, peak);
    let mut bytes = Vec::with_capacity(usize::try_from(hint).unwrap_or(0));
    file.take(max.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(io)?;
    raw.set(bytes.capacity() as u64, peak);
    if bytes.len() as u64 > max {
        return Err(Stop::Cap(BankError::OverCap {
            cap: Cap::FileSize,
            found: Found::Declared,
            sound,
            amount: bytes.len() as u64,
            limit: max,
        }));
    }
    Ok((bytes, stamp))
}

struct Opened {
    format: Box<dyn FormatReader>,
    track: u32,
    params: AudioCodecParameters,
    declared: Option<u64>,
}

fn open(bytes: Vec<u8>, ext: Option<&str>) -> Result<Opened, String> {
    let mss = MediaSourceStream::new(Box::new(Cursor::new(bytes)), Default::default());
    let mut hint = Hint::new();
    if let Some(ext) = ext {
        hint.with_extension(ext);
    }
    #[cfg(test)]
    inject::built(inject::Built::Probe);
    let format = symphonia::default::get_probe()
        .probe(
            &hint,
            mss,
            FormatOptions::default(),
            MetadataOptions::default(),
        )
        .map_err(|e| e.to_string())?;
    let track = format
        .default_track(TrackType::Audio)
        .ok_or("no audio track")?;
    let params = track
        .codec_params
        .as_ref()
        .and_then(|p| p.audio())
        .ok_or("no audio codec parameters")?
        .clone();
    Ok(Opened {
        track: track.id,
        declared: track.num_frames,
        params,
        format,
    })
}

enum Stop {
    Cap(BankError),
    Undecodable(String),
    Io(ErrorKind, String),
    Cancelled,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Phase {
    File,
    AfterRead,
    BeforeProbe,
    BeforeCodec,
    Packet,
    BeforeResampler,
    Chunk,
    Measure,
    Scale,
}

impl From<String> for Stop {
    fn from(reason: String) -> Self {
        Self::Undecodable(reason)
    }
}

enum Outcome {
    Stored(Sound),
    Duplicate(usize),
    Stopped(Stop),
}

struct Shared<'a> {
    rate: u32,
    speed: Speed,
    limits: &'a BankLimits,
    max_frames: u64,
    max_bytes: u64,
    used: &'a AtomicU64,
    declared: AtomicU64,
    raw_live: AtomicU64,
    raw_peak: AtomicU64,
    regular_only: bool,
    stop: AtomicBool,
    cancel: &'a (dyn Fn() -> bool + Sync),
    cancelled: AtomicBool,
    taken: &'a Mutex<HashMap<[u8; 32], usize>>,
    stamper: Stamper,
}

impl Shared<'_> {
    fn stopped(&self) -> bool {
        if self.stop.load(Ordering::Relaxed) {
            return true;
        }
        if (self.cancel)() {
            self.cancel_all();
            return true;
        }
        false
    }

    fn cancel_all(&self) {
        self.cancelled.store(true, Ordering::Relaxed);
        self.stop.store(true, Ordering::Relaxed);
    }

    fn asks(&self, path: &Path, phase: Phase) -> bool {
        #[cfg(test)]
        if inject::checkpoint(path, phase) {
            self.cancel_all();
            return true;
        }
        #[cfg(not(test))]
        let _ = (path, phase);
        self.stopped()
    }
}

struct Processed {
    hash: Option<[u8; 32]>,
    stamp: Option<FileStamp>,
    outcome: Outcome,
}

fn process(i: usize, path: &Path, sound: SoundId, shared: &Shared<'_>) -> Processed {
    let stopped = |stop| Processed {
        hash: None,
        stamp: None,
        outcome: Outcome::Stopped(stop),
    };
    #[cfg(test)]
    let _current = inject::Current::enter(path);
    if shared.asks(path, Phase::File) {
        return stopped(Stop::Cancelled);
    }
    let mut raw = RawBytes::new(&shared.raw_live);
    let max = shared.limits.max_file_bytes;
    let read = read_capped(
        path,
        (max, shared.regular_only, shared.stamper),
        sound,
        &mut raw,
        &shared.raw_peak,
    );
    let (bytes, stamp) = match read {
        Ok(read) => read,
        Err(stop) => return stopped(stop),
    };
    #[cfg(test)]
    inject::built(inject::Built::Read);
    if shared.asks(path, Phase::AfterRead) {
        return stopped(Stop::Cancelled);
    }
    let hash: [u8; 32] = Sha256::digest(&bytes).into();
    let processed = |outcome| Processed {
        hash: Some(hash),
        stamp,
        outcome,
    };
    {
        let mut taken = shared.taken.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(&owner) = taken.get(&hash) {
            return processed(Outcome::Duplicate(owner));
        }
        taken.insert(hash, i);
    }
    let ext = path.extension().and_then(|e| e.to_str());
    let decoded = panic::catch_unwind(AssertUnwindSafe(|| decode(bytes, ext, path, sound, shared)))
        .unwrap_or_else(|_| {
            Err(Stop::Undecodable(
                "the decoder failed on malformed data".into(),
            ))
        });
    processed(match decoded {
        Ok(s) => Outcome::Stored(s),
        Err(stop) => Outcome::Stopped(stop),
    })
}

fn decode(
    bytes: Vec<u8>,
    ext: Option<&str>,
    path: &Path,
    sound: SoundId,
    shared: &Shared<'_>,
) -> Result<Sound, Stop> {
    let max_bytes = shared.max_bytes;
    if shared.asks(path, Phase::BeforeProbe) {
        return Err(Stop::Cancelled);
    }
    let mut opened = open(bytes, ext)?;
    let src_rate = opened
        .params
        .sample_rate
        .ok_or_else(|| Stop::Undecodable("no sample rate".into()))?;
    if !(MIN_RATE..=MAX_RATE).contains(&src_rate) {
        return Err(
            format!("sample rate {src_rate} Hz is outside {MIN_RATE}-{MAX_RATE} Hz").into(),
        );
    }
    let ch: u64 = match opened.params.channels.as_ref().map_or(2, |c| c.count()) {
        0 | 1 => 1,
        _ => 2,
    };
    let mut declared = Reservation::new(&shared.declared, max_bytes);
    if let Some(n) = opened.declared {
        let frames = device_frames(n, src_rate, shared.rate);
        if frames > shared.max_frames {
            return Err(Stop::Cap(BankError::OverCap {
                cap: Cap::SoundLength,
                found: Found::Declared,
                sound,
                amount: frames,
                limit: shared.max_frames,
            }));
        }
        let stored = shared.speed.stretch(frames);
        declared
            .resize(pcm_bytes(n.max(frames).max(stored), ch))
            .map_err(|total| {
                Stop::Cap(BankError::OverCap {
                    cap: Cap::BankMemory,
                    found: Found::Declared,
                    sound,
                    amount: total,
                    limit: max_bytes,
                })
            })?;
    }
    if shared.asks(path, Phase::BeforeCodec) {
        return Err(Stop::Cancelled);
    }
    #[cfg(test)]
    inject::built(inject::Built::Codec);
    let mut decoder = symphonia::default::get_codecs()
        .make_audio_decoder(&opened.params, &AudioDecoderOptions::default())
        .map_err(|e| e.to_string())?;
    let mut reservation = Reservation::new(shared.used, max_bytes);
    let over_bank = |total| {
        Stop::Cap(BankError::OverCap {
            cap: Cap::BankMemory,
            found: Found::WhileDecoding,
            sound,
            amount: total,
            limit: max_bytes,
        })
    };
    let mut samples: Vec<i16> = Vec::new();
    if let Some(n) = opened.declared {
        grow(&mut samples, n * ch, &mut reservation).map_err(over_bank)?;
    }
    let mut scratch: Vec<i16> = Vec::new();
    let mut src_frames = 0u64;
    loop {
        if shared.asks(path, Phase::Packet) {
            return Err(Stop::Cancelled);
        }
        let packet = match opened.format.next_packet() {
            Ok(Some(p)) => p,
            Ok(None) => break,
            Err(SymphoniaError::IoError(e)) if e.kind() == ErrorKind::UnexpectedEof => break,
            Err(e) => return Err(e.to_string().into()),
        };
        if packet.track_id != opened.track {
            continue;
        }
        let buf = decoder.decode(&packet).map_err(|e| e.to_string())?;
        let frames = buf.frames();
        let sc = buf.spec().channels().count().max(1);
        buf.copy_to_vec_interleaved::<i16>(&mut scratch);
        src_frames += frames as u64;
        let dev = device_frames(src_frames, src_rate, shared.rate);
        if dev > shared.max_frames {
            return Err(Stop::Cap(BankError::OverCap {
                cap: Cap::SoundLength,
                found: Found::WhileDecoding,
                sound,
                amount: dev,
                limit: shared.max_frames,
            }));
        }
        grow(&mut samples, frames as u64 * ch, &mut reservation).map_err(over_bank)?;
        for f in 0..frames {
            for c in 0..ch as usize {
                samples.push(scratch.get(f * sc + c.min(sc - 1)).copied().unwrap_or(0));
            }
        }
        #[cfg(test)]
        inject::check(path, src_frames)?;
    }
    let out_frames = device_frames(src_frames, src_rate, shared.rate);
    let held = cap_bytes(&samples);
    let plan = plan_conversion(src_rate, shared.rate, shared.speed, ch as usize);
    if let Some(stage) = plan.device {
        reservation
            .resize(held + pcm_bytes(out_frames, ch) + stage.workspace_bound())
            .map_err(over_bank)?;
        samples = stage
            .convert_until(&samples, out_frames, &|phase| shared.asks(path, phase))?
            .ok_or(Stop::Cancelled)?;
    } else if samples.capacity() > samples.len() {
        reservation
            .resize(held + pcm_bytes(src_frames, ch))
            .map_err(over_bank)?;
        samples.shrink_to_fit();
    }
    if let Some(stage) = plan.speed {
        let frames = shared.speed.stretch(out_frames);
        reservation
            .resize(cap_bytes(&samples) + pcm_bytes(frames, ch) + stage.workspace_bound())
            .map_err(over_bank)?;
        samples = stage
            .convert_until(&samples, frames, &|phase| shared.asks(path, phase))?
            .ok_or(Stop::Cancelled)?;
    }
    reservation.resize(cap_bytes(&samples)).map_err(over_bank)?;
    reservation.commit();
    declared.commit();
    Ok(if ch == 2 {
        Sound::stereo(samples)
    } else {
        Sound::mono(samples)
    })
}

fn resample(
    samples: &[i16],
    ch: usize,
    src_rate: u32,
    rate: u32,
    out_frames: u64,
    stopped: &dyn Fn(Phase) -> bool,
) -> Result<Option<Vec<i16>>, String> {
    if stopped(Phase::BeforeResampler) {
        return Ok(None);
    }
    #[cfg(test)]
    inject::built(inject::Built::Resampler);
    let mut resampler = Fft::<f32>::new(
        src_rate as usize,
        rate as usize,
        CHUNK,
        ch,
        FixedSync::Input,
    )
    .map_err(|e| e.to_string())?;
    let mut skip = resampler.output_delay();
    let mut input = vec![0.0f32; resampler.input_frames_max() * ch];
    let mut output = vec![0.0f32; resampler.output_frames_max() * ch];
    let want = usize::try_from(out_frames).map_err(|e| e.to_string())? * ch;
    let mut out: Vec<i16> = Vec::with_capacity(want);
    let mut pos = 0;
    while out.len() < want {
        if stopped(Phase::Chunk) {
            return Ok(None);
        }
        let need = resampler.input_frames_next();
        for (k, x) in input[..need * ch].iter_mut().enumerate() {
            *x = samples
                .get(pos + k)
                .map_or(0.0, |&s| f32::from(s) / 32_768.0);
        }
        pos += need * ch;
        let frames_out = output.len() / ch;
        let src =
            InterleavedSlice::new(&input[..need * ch], ch, need).map_err(|e| e.to_string())?;
        let mut dst = InterleavedSlice::new_mut(&mut output[..], ch, frames_out)
            .map_err(|e| e.to_string())?;
        let (_, produced) = resampler
            .process_into_buffer(&src, &mut dst, None)
            .map_err(|e| e.to_string())?;
        let dropped = skip.min(produced);
        skip -= dropped;
        for &x in &output[dropped * ch..produced * ch] {
            if out.len() == want {
                break;
            }
            out.push((x * 32_768.0).round().clamp(-32_768.0, 32_767.0) as i16);
        }
    }
    Ok(Some(out))
}

pub trait Width: Sync {
    fn at_file(&self, worker: usize) -> bool;

    fn start(&self, worker: usize, cap: usize) -> bool;

    fn retire(&self, worker: usize);
}

pub struct FullWidth;

impl Width for FullWidth {
    fn at_file(&self, _: usize) -> bool {
        true
    }

    fn start(&self, _: usize, _: usize) -> bool {
        true
    }

    fn retire(&self, _: usize) {}
}

struct Retire<'a> {
    width: &'a dyn Width,
    worker: usize,
    running: &'a AtomicUsize,
    decoding: &'a AtomicUsize,
    took: bool,
}

impl Drop for Retire<'_> {
    fn drop(&mut self) {
        if self.took {
            self.decoding.fetch_sub(1, Ordering::SeqCst);
        }
        self.width.retire(self.worker);
        self.running.fetch_sub(1, Ordering::SeqCst);
    }
}

fn pool<T: Send>(
    cap: usize,
    jobs: usize,
    width: &dyn Width,
    halt: &(dyn Fn() + Sync),
    f: impl Fn(usize) -> T + Sync,
) -> (Option<Vec<T>>, usize) {
    let cap = cap.max(1);
    let next = AtomicUsize::new(0);
    let running = AtomicUsize::new(1);
    let decoding = AtomicUsize::new(1);
    let most = AtomicUsize::new(1);
    let mut done: Vec<(usize, T)> = thread::scope(|s| {
        let (next, f, running, decoding, most) = (&next, &f, &running, &decoding, &most);
        let mut extras = Vec::new();
        let mut started = 0;
        let mut out = Vec::new();
        loop {
            if !width.at_file(0) {
                halt();
                break;
            }
            let mine = next.fetch_add(1, Ordering::Relaxed);
            if mine >= jobs {
                break;
            }
            if next.load(Ordering::Relaxed) < jobs {
                let mut now = running.load(Ordering::SeqCst);
                while now < cap {
                    let k = started + 1;
                    if !width.start(k, cap) {
                        break;
                    }
                    started = k;
                    running.fetch_add(1, Ordering::SeqCst);
                    let retire = Retire {
                        width,
                        worker: k,
                        running,
                        decoding,
                        took: false,
                    };
                    let worker = move || {
                        let mut retire = retire;
                        let mut out = Vec::new();
                        while width.at_file(k) {
                            let i = next.fetch_add(1, Ordering::Relaxed);
                            if i >= jobs {
                                break;
                            }
                            if !retire.took {
                                retire.took = true;
                                let now = decoding.fetch_add(1, Ordering::SeqCst) + 1;
                                most.fetch_max(now, Ordering::SeqCst);
                            }
                            out.push((i, f(i)));
                        }
                        out
                    };
                    #[cfg(test)]
                    let spawned = if inject::spawn_refused() {
                        drop(worker);
                        Err(std::io::Error::other("refused (test)"))
                    } else {
                        thread::Builder::new().spawn_scoped(s, worker)
                    };
                    #[cfg(not(test))]
                    let spawned = thread::Builder::new().spawn_scoped(s, worker);
                    match spawned {
                        Ok(handle) => {
                            extras.push(handle);
                            now += 1;
                        }
                        Err(_) => break,
                    }
                }
            }
            out.push((mine, f(mine)));
        }
        for extra in extras {
            out.extend(extra.join().unwrap_or_else(|e| panic::resume_unwind(e)));
        }
        out
    });
    let most = most.into_inner();
    if done.len() < jobs {
        return (None, most);
    }
    done.sort_by_key(|(i, _)| *i);
    (Some(done.into_iter().map(|(_, t)| t).collect()), most)
}

fn referenced(chart: &Chart) -> Vec<SoundId> {
    let mut used = vec![false; chart.sounds.len()];
    let mut mark = |id: Option<SoundId>| {
        if let Some(u) = id.and_then(|id| used.get_mut(usize::from(id.0))) {
            *u = true;
        }
    };
    for note in chart.lanes.iter().flatten() {
        mark(note.sound);
        if let NoteKind::Long { end_sound, .. } = note.kind {
            mark(end_sound);
        }
    }
    for event in &chart.bgm {
        mark(Some(event.sound));
    }
    (0..chart.sounds.len() as u16)
        .map(SoundId)
        .filter(|id| used[usize::from(id.0)])
        .collect()
}

pub fn load_bank(chart: &Chart, rate: u32, limits: &BankLimits) -> Result<SoundBank, BankError> {
    load_bank_at(chart, rate, Speed::NORMAL, limits)
}

pub fn load_bank_at(
    chart: &Chart,
    rate: u32,
    speed: Speed,
    limits: &BankLimits,
) -> Result<SoundBank, BankError> {
    load_bank_reporting(chart, rate, speed, limits, &|_, _| {}, &|| false)
}

pub fn load_bank_reporting(
    chart: &Chart,
    rate: u32,
    speed: Speed,
    limits: &BankLimits,
    progress: &(dyn Fn(usize, usize) + Sync),
    cancel: &(dyn Fn() -> bool + Sync),
) -> Result<SoundBank, BankError> {
    load_bank_width(chart, rate, speed, limits, progress, cancel, &FullWidth)
}

pub fn load_bank_width(
    chart: &Chart,
    rate: u32,
    speed: Speed,
    limits: &BankLimits,
    progress: &(dyn Fn(usize, usize) + Sync),
    cancel: &(dyn Fn() -> bool + Sync),
    width: &dyn Width,
) -> Result<SoundBank, BankError> {
    let reuse = Reuse::fresh(rate, speed, FileStamp::of);
    load_bank_reusing(chart, limits, &reuse, progress, cancel, width)
}

pub fn load_bank_reusing(
    chart: &Chart,
    limits: &BankLimits,
    reuse: &Reuse,
    progress: &(dyn Fn(usize, usize) + Sync),
    cancel: &(dyn Fn() -> bool + Sync),
    width: &dyn Width,
) -> Result<SoundBank, BankError> {
    let (rate, speed) = (reuse.rate, reuse.speed);
    if !(MIN_RATE..=MAX_RATE).contains(&rate) {
        return Err(BankError::RateOutOfRange { rate });
    }
    let started = Instant::now();

    let mut paths: Vec<(&Path, Vec<SoundId>)> = Vec::new();
    let mut path_index: HashMap<&Path, usize> = HashMap::new();
    for id in referenced(chart) {
        let Some(path) = chart.sounds[usize::from(id.0)].path.as_deref() else {
            continue;
        };
        let i = *path_index.entry(path).or_insert_with(|| {
            paths.push((path, Vec::new()));
            paths.len() - 1
        });
        paths[i].1.push(id);
    }
    let kept: Vec<Option<&BankFile>> = paths.iter().map(|(p, _)| reuse.files.get(*p)).collect();
    let todo: Vec<usize> = (0..paths.len()).filter(|&i| kept[i].is_none()).collect();
    let mut shared_bytes = 0;
    let mut taken = HashMap::new();
    let mut seen: Vec<*const Sound> = Vec::new();
    for (i, file) in kept.iter().enumerate() {
        let Some(file) = file else { continue };
        taken.entry(file.hash).or_insert(i);
        if let Kept::Sound(sound) = &file.kept
            && !seen.contains(&Arc::as_ptr(sound))
        {
            seen.push(Arc::as_ptr(sound));
            shared_bytes += sound.bytes();
            if shared_bytes > limits.max_bank_bytes {
                return Err(BankError::OverCap {
                    cap: Cap::BankMemory,
                    found: Found::Declared,
                    sound: paths[i].1[0],
                    amount: shared_bytes,
                    limit: limits.max_bank_bytes,
                });
            }
        }
    }
    let cores = thread::available_parallelism().map_or(1, usize::from);
    let threads = limits.max_decode_threads.min(cores).min(todo.len()).max(1);

    let used = AtomicU64::new(shared_bytes);
    let taken = Mutex::new(taken);
    let shared = Shared {
        rate,
        speed,
        limits,
        max_frames: u64::from(limits.max_sound_seconds) * u64::from(rate),
        max_bytes: limits.max_bank_bytes,
        used: &used,
        declared: AtomicU64::new(shared_bytes),
        raw_live: AtomicU64::new(0),
        raw_peak: AtomicU64::new(0),
        regular_only: false,
        stop: AtomicBool::new(false),
        cancel,
        cancelled: AtomicBool::new(false),
        taken: &taken,
        stamper: reuse.stamper,
    };
    let finished = AtomicUsize::new(0);
    let halt = || {
        shared.cancelled.store(true, Ordering::Relaxed);
        shared.stop.store(true, Ordering::Relaxed);
    };
    let (results, workers) = pool(threads, todo.len(), width, &halt, |j| {
        let i = todo[j];
        let r = process(i, paths[i].0, paths[i].1[0], &shared);
        if matches!(r.outcome, Outcome::Stopped(Stop::Cap(_))) {
            shared.stop.store(true, Ordering::Relaxed);
        }
        progress(finished.fetch_add(1, Ordering::Relaxed) + 1, todo.len());
        r
    });
    let results = match results {
        Some(results) if !shared.cancelled.load(Ordering::Relaxed) && !(shared.cancel)() => results,
        _ => return Err(BankError::Cancelled),
    };
    let mut read: Vec<Option<Processed>> = (0..paths.len()).map(|_| None).collect();
    for (j, r) in results.into_iter().enumerate() {
        read[todo[j]] = Some(r);
    }
    for r in read.iter().flatten() {
        if let Outcome::Stopped(Stop::Cap(e)) = &r.outcome {
            return Err(e.clone());
        }
    }

    let mut stored: Vec<Option<u32>> = vec![None; paths.len()];
    let mut dup_of: Vec<Option<usize>> = vec![None; paths.len()];
    let mut reasons: Vec<String> = vec![String::new(); paths.len()];
    let mut hashes: Vec<Option<[u8; 32]>> = vec![None; paths.len()];
    let mut stamps: Vec<Option<FileStamp>> = vec![None; paths.len()];
    let mut sounds: Vec<Arc<Sound>> = Vec::new();
    let push = |sound: Arc<Sound>, sounds: &mut Vec<Arc<Sound>>| {
        sounds.push(sound);
        (sounds.len() - 1) as u32
    };
    for i in 0..paths.len() {
        if let Some(file) = kept[i] {
            hashes[i] = Some(file.hash);
            stamps[i] = Some(file.stamp);
            match &file.kept {
                Kept::Sound(sound) => {
                    let at = sounds.iter().position(|s| Arc::ptr_eq(s, sound));
                    stored[i] = Some(
                        at.map_or_else(|| push(Arc::clone(sound), &mut sounds), |at| at as u32),
                    );
                }
                Kept::Silent(reason) => reasons[i].clone_from(reason),
            }
            continue;
        }
        let Some(r) = read[i].take() else { continue };
        hashes[i] = r.hash;
        stamps[i] = r.stamp;
        match r.outcome {
            Outcome::Stored(s) => stored[i] = Some(push(Arc::new(s), &mut sounds)),
            Outcome::Duplicate(owner) => dup_of[i] = Some(owner),
            Outcome::Stopped(Stop::Undecodable(reason) | Stop::Io(_, reason)) => {
                reasons[i] = reason;
            }
            Outcome::Stopped(Stop::Cap(_) | Stop::Cancelled) => {}
        }
    }
    let mut slots = vec![None; chart.sounds.len()];
    let mut warnings = Vec::new();
    let mut files = HashMap::new();
    let mut reads = HashMap::new();
    for (i, (path, ids)) in paths.iter().enumerate() {
        reads.insert(
            (*path).to_owned(),
            hashes[i].map_or(FileRead::Unreadable, FileRead::Read),
        );
        let from = dup_of[i].unwrap_or(i);
        for &id in ids {
            match stored[from] {
                Some(slot) => slots[usize::from(id.0)] = Some(slot),
                None => warnings.push(BankWarning::Undecodable {
                    sound: id,
                    reason: reasons[from].clone(),
                }),
            }
        }
        let came_to = match stored[from] {
            Some(slot) => sounds.get(slot as usize).cloned().map(Kept::Sound),
            None if hashes[from].is_some() => Some(Kept::Silent(reasons[from].clone())),
            None => None,
        };
        if let (Some(stamp), Some(hash), Some(kept)) = (stamps[i], hashes[i], came_to) {
            files.insert((*path).to_owned(), BankFile { stamp, hash, kept });
        }
    }
    warnings.sort_by_key(|BankWarning::Undecodable { sound, .. }| *sound);
    Ok(SoundBank {
        rate,
        speed,
        slots,
        sounds,
        warnings,
        chart_sounds: None,
        reads,
        stats: LoadStats {
            decode_threads: workers,
            files: todo.len(),
            peak_raw_bytes: shared.raw_peak.load(Ordering::Relaxed),
            elapsed: started.elapsed(),
        },
        files,
        stamper: reuse.stamper,
    })
}

#[derive(Debug)]
pub struct PickBudget {
    limit: u64,
    used: AtomicU64,
    taken: Mutex<HashMap<[u8; 32], usize>>,
    files: AtomicUsize,
}

impl PickBudget {
    #[must_use]
    pub fn new(limit: u64) -> Self {
        Self {
            limit,
            used: AtomicU64::new(0),
            taken: Mutex::new(HashMap::new()),
            files: AtomicUsize::new(0),
        }
    }

    #[must_use]
    pub const fn limit(&self) -> u64 {
        self.limit
    }

    #[must_use]
    pub fn used(&self) -> u64 {
        self.used.load(Ordering::Relaxed)
    }

    #[cfg(feature = "dev-tools")]
    pub fn charge(&self, bytes: u64) -> Result<(), FileRefusal> {
        self.used
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |used| {
                used.checked_add(bytes).filter(|&n| n <= self.limit)
            })
            .map(|_| ())
            .map_err(|_| FileRefusal::OverCap(Cap::BankMemory))
    }
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum FileRefusal {
    #[error("it cannot be decoded: {0}")]
    Undecodable(String),
    #[error("it exceeds the {} cap", .0.what())]
    OverCap(Cap),
    #[error("its decode was cancelled")]
    Cancelled,
    #[error("it cannot be read: {0}")]
    Io(ErrorKind),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Decoded {
    Sound { sound: Sound, digest: [u8; 32] },
    Same { digest: [u8; 32] },
}

pub fn decode_one(
    path: &Path,
    rate: u32,
    budget: &PickBudget,
    limits: &BankLimits,
    cancel: &(dyn Fn() -> bool + Sync),
) -> Result<Decoded, FileRefusal> {
    if !(MIN_RATE..=MAX_RATE).contains(&rate) {
        return Err(FileRefusal::Undecodable(format!(
            "the device rate {rate} Hz is outside {MIN_RATE}-{MAX_RATE} Hz"
        )));
    }
    let shared = Shared {
        rate,
        speed: Speed::NORMAL,
        limits,
        max_frames: u64::from(limits.max_sound_seconds) * u64::from(rate),
        max_bytes: budget.limit,
        used: &budget.used,
        declared: AtomicU64::new(budget.used()),
        raw_live: AtomicU64::new(0),
        raw_peak: AtomicU64::new(0),
        regular_only: true,
        stop: AtomicBool::new(false),
        cancel,
        cancelled: AtomicBool::new(false),
        taken: &budget.taken,
        stamper: FileStamp::of,
    };
    let index = budget.files.fetch_add(1, Ordering::Relaxed);
    let Processed {
        hash: digest,
        mut outcome,
        ..
    } = process(index, path, SoundId(0), &shared);
    if let Outcome::Stored(sound) = &mut outcome
        && crate::loudness::normalize_checked(sound, rate, &|phase| shared.asks(path, phase))
            .is_none()
    {
        budget
            .used
            .fetch_sub(cap_bytes(&sound.samples), Ordering::Relaxed);
        outcome = Outcome::Stopped(Stop::Cancelled);
    }
    if let (Outcome::Stopped(_), Some(hash)) = (&outcome, digest) {
        let mut taken = budget.taken.lock().unwrap_or_else(|e| e.into_inner());
        if taken.get(&hash) == Some(&index) {
            taken.remove(&hash);
        }
    }
    match (outcome, digest) {
        (Outcome::Stored(sound), Some(digest)) => Ok(Decoded::Sound { sound, digest }),
        (Outcome::Duplicate(_), Some(digest)) => Ok(Decoded::Same { digest }),
        (Outcome::Stored(_) | Outcome::Duplicate(_), None) => {
            Err(FileRefusal::Undecodable("its bytes were not hashed".into()))
        }
        (Outcome::Stopped(Stop::Cap(BankError::OverCap { cap, .. })), _) => {
            Err(FileRefusal::OverCap(cap))
        }
        (Outcome::Stopped(Stop::Cap(e)), _) => Err(FileRefusal::Undecodable(e.to_string())),
        (Outcome::Stopped(Stop::Undecodable(reason)), _) => Err(FileRefusal::Undecodable(reason)),
        (Outcome::Stopped(Stop::Io(kind, _)), _) => Err(FileRefusal::Io(kind)),
        (Outcome::Stopped(Stop::Cancelled), _) => Err(FileRefusal::Cancelled),
    }
}

#[cfg(test)]
mod inject {
    use std::cell::{Cell, RefCell};
    use std::path::{Path, PathBuf};
    use std::sync::Mutex;

    use super::{Phase, Stop};

    #[derive(Clone, Copy)]
    pub enum Fault {
        Fail,
        Panic,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Built {
        Read,
        Probe,
        Codec,
        Resampler,
    }

    static FAULTS: Mutex<Vec<(PathBuf, Fault)>> = Mutex::new(Vec::new());

    static ARMED: Mutex<Vec<(PathBuf, Phase, usize)>> = Mutex::new(Vec::new());

    static ASKED: Mutex<Vec<(PathBuf, Phase)>> = Mutex::new(Vec::new());

    static BUILT: Mutex<Vec<(PathBuf, Built)>> = Mutex::new(Vec::new());

    thread_local! {
        static REFUSE_SPAWNS: Cell<usize> = const { Cell::new(0) };
        static CURRENT: RefCell<Option<PathBuf>> = const { RefCell::new(None) };
    }

    pub struct Current;

    impl Current {
        pub fn enter(path: &Path) -> Self {
            CURRENT.with(|c| *c.borrow_mut() = Some(path.to_owned()));
            Self
        }
    }

    impl Drop for Current {
        fn drop(&mut self) {
            CURRENT.with(|c| *c.borrow_mut() = None);
        }
    }

    pub fn arm_phase(path: &Path, phase: Phase, n: usize) {
        ARMED.lock().unwrap().push((path.to_owned(), phase, n));
    }

    pub fn checkpoint(path: &Path, phase: Phase) -> bool {
        let mut asked = ASKED.lock().unwrap();
        asked.push((path.to_owned(), phase));
        let seen = asked
            .iter()
            .filter(|(p, q)| p == path && *q == phase)
            .count();
        ARMED
            .lock()
            .unwrap()
            .iter()
            .any(|(p, q, n)| p == path && *q == phase && seen >= *n)
    }

    pub fn asked(path: &Path) -> Vec<Phase> {
        ASKED
            .lock()
            .unwrap()
            .iter()
            .filter(|(p, _)| p == path)
            .map(|&(_, q)| q)
            .collect()
    }

    pub fn built(what: Built) {
        CURRENT.with(|c| {
            if let Some(path) = c.borrow().as_ref() {
                BUILT.lock().unwrap().push((path.clone(), what));
            }
        });
    }

    pub fn builds(path: &Path, what: Built) -> usize {
        BUILT
            .lock()
            .unwrap()
            .iter()
            .filter(|(p, b)| p == path && *b == what)
            .count()
    }

    pub fn refuse_spawns(n: usize) {
        REFUSE_SPAWNS.with(|r| r.set(n));
    }

    pub fn spawn_refused() -> bool {
        REFUSE_SPAWNS.with(|r| {
            let left = r.get();
            r.set(left.saturating_sub(1));
            left > 0
        })
    }

    pub fn arm(path: &Path, fault: Fault) {
        FAULTS.lock().unwrap().push((path.to_owned(), fault));
    }

    pub fn check(path: &Path, frames: u64) -> Result<(), Stop> {
        let fault = FAULTS
            .lock()
            .unwrap()
            .iter()
            .find(|(p, _)| p == path)
            .map(|&(_, f)| f);
        match fault {
            Some(_) if frames == 0 => Ok(()),
            Some(Fault::Fail) => Err(Stop::Undecodable(format!("injected after {frames} frames"))),
            Some(Fault::Panic) => panic!("injected panic after {frames} frames"),
            None => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use bms_model::{ChartBuilder, SoundId, TimeUs};

    use super::inject::{self, Fault};
    use super::*;

    #[test]
    fn workspace_bound_matches_the_pinned_resampler() {
        let lock = std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../Cargo.lock"),
        )
        .unwrap();
        for (name, version) in BOUND_DERIVED_FOR {
            let pinned: Vec<&str> = lock
                .split("[[package]]")
                .filter_map(|p| {
                    let mut lines = p.lines().map(str::trim);
                    lines.find(|l| *l == format!("name = \"{name}\""))?;
                    lines.find_map(|l| l.strip_prefix("version = \"")?.strip_suffix('"'))
                })
                .collect();
            assert_eq!(
                pinned,
                [version],
                "{name} is pinned at {pinned:?}; derive the workspace bound again for it"
            );
        }
    }

    #[test]
    fn device_frames_round_up_and_keep_equal_rates_exact() {
        assert_eq!(device_frames(44_100, 44_100, 48_000), 48_000);
        assert_eq!(device_frames(1, 44_100, 48_000), 2);
        assert_eq!(device_frames(147, 44_100, 48_000), 160);
        assert_eq!(device_frames(148, 44_100, 48_000), 162);
        assert_eq!(device_frames(12_345, 48_000, 48_000), 12_345);
        assert_eq!(device_frames(0, 22_050, 48_000), 0);
    }

    fn wav(samples: &[i16], known: bool) -> Vec<u8> {
        let data_len = (samples.len() * 2) as u32;
        let (riff_len, data_len) = if known {
            (36 + data_len, data_len)
        } else {
            (u32::MAX, u32::MAX)
        };
        let mut b = Vec::new();
        b.extend_from_slice(b"RIFF");
        b.extend_from_slice(&riff_len.to_le_bytes());
        b.extend_from_slice(b"WAVEfmt ");
        b.extend_from_slice(&16u32.to_le_bytes());
        for v in [1u16, 1] {
            b.extend_from_slice(&v.to_le_bytes());
        }
        for v in [8_000u32, 16_000] {
            b.extend_from_slice(&v.to_le_bytes());
        }
        for v in [2u16, 16] {
            b.extend_from_slice(&v.to_le_bytes());
        }
        b.extend_from_slice(b"data");
        b.extend_from_slice(&data_len.to_le_bytes());
        for s in samples {
            b.extend_from_slice(&s.to_le_bytes());
        }
        b
    }

    fn failure_then_healthy(fault: Fault, known: bool, name: &str) {
        let dir = unit_dir();
        let broken = dir.path().join(format!("{name}.wav"));
        let healthy = dir.path().join("healthy.wav");
        std::fs::write(&broken, wav(&[100; 500], known)).unwrap();
        std::fs::write(&healthy, wav(&[200; 1_000], known)).unwrap();
        inject::arm(&broken, fault);
        let mut chart = ChartBuilder::new(120_000)
            .sound("broken.wav")
            .sound("healthy.wav")
            .bgm(TimeUs(0), SoundId(0))
            .bgm(TimeUs(1), SoundId(1))
            .build()
            .unwrap();
        chart.sounds[0].path = Some(broken);
        chart.sounds[1].path = Some(healthy);
        let limits = BankLimits {
            max_bank_bytes: 2_000,
            max_decode_threads: 1,
            ..BankLimits::default()
        };
        let bank = load_bank(&chart, 8_000, &limits).unwrap();
        assert_eq!(bank.get(SoundId(0)), None);
        assert_eq!(bank.get(SoundId(1)).unwrap().frames(), 1_000);
        assert_eq!(bank.warnings().len(), 1);
    }

    #[test]
    fn a_failed_decode_returns_its_charge() {
        failure_then_healthy(Fault::Fail, false, "fails");
        failure_then_healthy(Fault::Fail, true, "fails-known");
    }

    #[test]
    fn a_decode_panic_is_contained_and_returns_its_charge() {
        failure_then_healthy(Fault::Panic, false, "panics");
        failure_then_healthy(Fault::Panic, true, "panics-known");
    }

    fn unit_dir() -> tempfile::TempDir {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/tmp");
        std::fs::create_dir_all(&root).unwrap();
        tempfile::Builder::new()
            .prefix("audio-unit-")
            .tempdir_in(root)
            .unwrap()
    }

    fn chart_at(path: &Path) -> Chart {
        let mut chart = ChartBuilder::new(120_000)
            .sound("long.wav")
            .bgm(TimeUs(0), SoundId(0))
            .build()
            .unwrap();
        chart.sounds[0].path = Some(path.to_owned());
        chart
    }

    fn count(log: &[Phase], phase: Phase) -> usize {
        log.iter().filter(|&&q| q == phase).count()
    }

    #[test]
    fn a_cancel_stops_the_decode_at_the_next_packet() {
        let dir = unit_dir();
        let bytes = wav(&[100; 160_000], true);
        let path = dir.path().join("long.wav");
        let whole_path = dir.path().join("whole.wav");
        std::fs::write(&path, &bytes).unwrap();
        std::fs::write(&whole_path, &bytes).unwrap();
        let chart = chart_at(&path);
        let limits = BankLimits {
            max_decode_threads: 1,
            ..BankLimits::default()
        };
        inject::arm_phase(&path, Phase::Packet, 4);
        let cancelled =
            load_bank_reporting(&chart, 8_000, Speed::NORMAL, &limits, &|_, _| {}, &|| false);
        assert!(
            matches!(cancelled, Err(BankError::Cancelled)),
            "{cancelled:?}"
        );
        let log = inject::asked(&path);
        assert_eq!(count(&log, Phase::Packet), 4, "{log:?}");
        assert_eq!(log.last(), Some(&Phase::Packet), "{log:?}");
        let whole = load_bank_reporting(
            &chart_at(&whole_path),
            8_000,
            Speed::NORMAL,
            &limits,
            &|_, _| {},
            &|| false,
        )
        .unwrap();
        assert_eq!(whole.get(SoundId(0)).unwrap().frames(), 160_000);
        assert!(count(&inject::asked(&whole_path), Phase::Packet) > 4);
    }

    #[test]
    fn a_cancel_stops_the_conversion_at_the_next_chunk() {
        let dir = unit_dir();
        let bytes = wav(&[100; 160_000], true);
        let path = dir.path().join("long.wav");
        let whole_path = dir.path().join("whole.wav");
        std::fs::write(&path, &bytes).unwrap();
        std::fs::write(&whole_path, &bytes).unwrap();
        let limits = BankLimits {
            max_decode_threads: 1,
            ..BankLimits::default()
        };
        let load = |path: &Path, rate: u32, cancel: &(dyn Fn() -> bool + Sync)| {
            load_bank_reporting(
                &chart_at(path),
                rate,
                Speed::NORMAL,
                &limits,
                &|_, _| {},
                cancel,
            )
        };
        inject::arm_phase(&path, Phase::Chunk, 3);
        let cancelled = load(&path, 48_000, &|| false);
        assert!(
            matches!(cancelled, Err(BankError::Cancelled)),
            "{cancelled:?}"
        );
        let whole = load(&whole_path, 48_000, &|| false).unwrap();
        assert_eq!(whole.get(SoundId(0)).unwrap().frames(), 960_000);
        let (log, all) = (inject::asked(&path), inject::asked(&whole_path));
        assert_eq!(
            count(&log, Phase::Packet),
            count(&all, Phase::Packet),
            "{log:?}"
        );
        assert_eq!(count(&log, Phase::BeforeResampler), 1, "{log:?}");
        assert_eq!(count(&log, Phase::Chunk), 3, "{log:?}");
        assert_eq!(log.last(), Some(&Phase::Chunk), "{log:?}");
        assert!(count(&all, Phase::Chunk) > 3);
    }

    fn wav_at(rate: u32, frames: usize) -> Vec<u8> {
        let mut b = wav(&ramp_samples(frames), true);
        b[24..28].copy_from_slice(&rate.to_le_bytes());
        b[28..32].copy_from_slice(&(rate * 2).to_le_bytes());
        b
    }

    fn ramp_samples(frames: usize) -> Vec<i16> {
        (0..frames).map(|i| (i % 2_000) as i16 - 1_000).collect()
    }

    fn runs(log: &[Phase]) -> Vec<Phase> {
        let mut out: Vec<Phase> = Vec::new();
        for &q in log {
            if out.last() != Some(&q) {
                out.push(q);
            }
        }
        out
    }

    #[test]
    fn a_cancelled_decode_builds_nothing_past_its_check() {
        let dir = unit_dir();
        let bytes = wav_at(22_050, 22_050);
        let limits = BankLimits::default();
        let decode = |name: &str, armed: Option<Phase>| {
            let path = dir.path().join(format!("{name}.wav"));
            std::fs::write(&path, &bytes).unwrap();
            if let Some(phase) = armed {
                inject::arm_phase(&path, phase, 1);
            }
            let budget = PickBudget::new(128 * 1024 * 1024);
            let got = decode_one(&path, 48_000, &budget, &limits, &|| false);
            let built = [
                inject::Built::Read,
                inject::Built::Probe,
                inject::Built::Codec,
                inject::Built::Resampler,
            ]
            .map(|b| inject::builds(&path, b));
            (got, built, inject::asked(&path))
        };
        let (whole, built, all) = decode("unarmed", None);
        assert!(matches!(whole, Ok(Decoded::Sound { .. })), "{whole:?}");
        assert_eq!(built, [1, 1, 1, 1]);
        assert_eq!(
            runs(&all),
            [
                Phase::File,
                Phase::AfterRead,
                Phase::BeforeProbe,
                Phase::BeforeCodec,
                Phase::Packet,
                Phase::BeforeResampler,
                Phase::Chunk,
                Phase::Measure,
                Phase::Scale
            ],
            "{all:?}"
        );
        assert_eq!(count(&all, Phase::BeforeResampler), 1);
        let packets = count(&all, Phase::Packet);
        for (phase, want) in [
            (Phase::AfterRead, [1, 0, 0, 0]),
            (Phase::BeforeProbe, [1, 0, 0, 0]),
            (Phase::BeforeCodec, [1, 1, 0, 0]),
            (Phase::BeforeResampler, [1, 1, 1, 0]),
        ] {
            let (got, built, log) = decode(&format!("{phase:?}"), Some(phase));
            assert_eq!(got, Err(FileRefusal::Cancelled), "{phase:?}");
            assert_eq!(built, want, "{phase:?}: read, probe, codec, resampler");
            assert_eq!(log.last(), Some(&phase), "{phase:?}: {log:?}");
            if phase == Phase::BeforeResampler {
                assert_eq!(count(&log, Phase::Packet), packets, "every packet decoded");
            }
        }
    }

    #[test]
    fn a_cancel_after_the_measurement_refuses_the_file_and_returns_its_charge() {
        let dir = unit_dir();
        let bytes = wav_at(48_000, 48_000);
        let limits = BankLimits::default();
        let unarmed = dir.path().join("unarmed.wav");
        std::fs::write(&unarmed, &bytes).unwrap();
        let budget = PickBudget::new(128 * 1024 * 1024);
        let whole = decode_one(&unarmed, 48_000, &budget, &limits, &|| false);
        assert!(matches!(whole, Ok(Decoded::Sound { .. })), "{whole:?}");
        let scales = count(&inject::asked(&unarmed), Phase::Scale);
        assert!(scales > 1, "{scales}");
        for n in [1, scales] {
            let path = dir.path().join(format!("scale-{n}.wav"));
            std::fs::write(&path, &bytes).unwrap();
            inject::arm_phase(&path, Phase::Scale, n);
            let budget = PickBudget::new(128 * 1024 * 1024);
            let got = decode_one(&path, 48_000, &budget, &limits, &|| false);
            assert_eq!(got, Err(FileRefusal::Cancelled), "{n}");
            let log = inject::asked(&path);
            assert_eq!(log.last(), Some(&Phase::Scale), "{n}: {log:?}");
            assert!(log.contains(&Phase::Measure), "{n}: {log:?}");
            assert_eq!(budget.used(), 0, "{n}");
            let copy = dir.path().join(format!("copy-{n}.wav"));
            std::fs::write(&copy, &bytes).unwrap();
            let again = decode_one(&copy, 48_000, &budget, &limits, &|| false);
            assert!(matches!(again, Ok(Decoded::Sound { .. })), "{n}: {again:?}");
        }
    }

    #[test]
    fn progress_counts_every_distinct_file_once() {
        let dir = unit_dir();
        let files = ["a", "b", "same-as-a", "broken"].map(|n| dir.path().join(format!("{n}.wav")));
        std::fs::write(&files[0], wav(&[100; 400], true)).unwrap();
        std::fs::write(&files[1], wav(&[200; 300], true)).unwrap();
        std::fs::write(&files[2], wav(&[100; 400], true)).unwrap();
        std::fs::write(&files[3], b"not a sound").unwrap();
        let mut builder = ChartBuilder::new(120_000);
        for (i, _) in files.iter().enumerate() {
            builder = builder
                .sound(&format!("{i}.wav"))
                .bgm(TimeUs(i as i64), SoundId(i as u16));
        }
        let mut chart = builder.build().unwrap();
        for (sound, path) in chart.sounds.iter_mut().zip(&files) {
            sound.path = Some(path.clone());
        }
        let limits = BankLimits {
            max_decode_threads: 3,
            ..BankLimits::default()
        };
        let seen = std::sync::Mutex::new(Vec::new());
        let bank = load_bank_reporting(
            &chart,
            8_000,
            Speed::NORMAL,
            &limits,
            &|done, n| {
                seen.lock().unwrap().push((done, n));
            },
            &|| false,
        )
        .unwrap();
        let mut seen = seen.into_inner().unwrap();
        seen.sort_unstable();
        assert_eq!(seen, [(1, 4), (2, 4), (3, 4), (4, 4)]);
        let plain = load_bank(&chart, 8_000, &limits).unwrap();
        for i in 0..4 {
            let frames = |b: &SoundBank| b.get(SoundId(i)).map(Sound::frames);
            assert_eq!(frames(&bank), frames(&plain), "sound {i}");
        }
        assert_eq!(bank.warnings(), plain.warnings());
    }

    fn distinct(n: usize) -> (tempfile::TempDir, Chart) {
        let dir = unit_dir();
        let mut builder = ChartBuilder::new(120_000);
        for i in 0..n {
            builder = builder
                .sound(&format!("{i}.wav"))
                .bgm(TimeUs(i as i64), SoundId(i as u16));
        }
        let mut chart = builder.build().unwrap();
        for (i, sound) in chart.sounds.iter_mut().enumerate() {
            let path = dir.path().join(format!("{i}.wav"));
            std::fs::write(&path, wav(&[100 + i as i16; 400], true)).unwrap();
            sound.path = Some(path);
        }
        (dir, chart)
    }

    fn cap(threads: usize, files: usize) -> usize {
        let cores = thread::available_parallelism().map_or(1, usize::from);
        threads.min(cores).min(files).max(1)
    }

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Zero {
        Stop,
        DrainThenStop,
        Panic,
    }

    const PROBE_WAIT: Duration = Duration::from_secs(60);

    struct Probe {
        grant: fn(usize) -> usize,
        extra: fn(&Probe, usize) -> bool,
        zero: Option<(usize, Zero)>,
        meet: Vec<(usize, usize)>,
        files0: AtomicUsize,
        alive: AtomicUsize,
        panicked: AtomicBool,
        held: AtomicBool,
        asks: Mutex<HashMap<usize, usize>>,
        arrived: (Mutex<usize>, std::sync::Condvar),
        calls: Mutex<Vec<(usize, thread::ThreadId)>>,
        started: Mutex<Vec<usize>>,
        retired: Mutex<Vec<usize>>,
    }

    impl Probe {
        fn new(grant: fn(usize) -> usize) -> Self {
            Self {
                grant,
                extra: |_, _| true,
                zero: None,
                meet: Vec::new(),
                files0: AtomicUsize::new(0),
                alive: AtomicUsize::new(0),
                panicked: AtomicBool::new(false),
                held: AtomicBool::new(false),
                asks: Mutex::new(HashMap::new()),
                arrived: (Mutex::new(0), std::sync::Condvar::new()),
                calls: Mutex::new(Vec::new()),
                started: Mutex::new(Vec::new()),
                retired: Mutex::new(Vec::new()),
            }
        }

        fn calls(&self) -> Vec<(usize, thread::ThreadId)> {
            self.calls.lock().unwrap().clone()
        }

        fn sorted(list: &Mutex<Vec<usize>>) -> Vec<usize> {
            let mut l = list.lock().unwrap().clone();
            l.sort_unstable();
            l
        }

        fn started(&self) -> Vec<usize> {
            Self::sorted(&self.started)
        }

        fn retired(&self) -> Vec<usize> {
            Self::sorted(&self.retired)
        }

        fn meet(&self, worker: usize) {
            let nth = {
                let mut asks = self.asks.lock().unwrap();
                let n = asks.entry(worker).or_default();
                *n += 1;
                *n
            };
            if !self.meet.contains(&(worker, nth)) {
                return;
            }
            let (count, changed) = &self.arrived;
            let mut c = count.lock().unwrap();
            *c += 1;
            changed.notify_all();
            let began = Instant::now();
            while *c < self.meet.len() {
                assert!(began.elapsed() < PROBE_WAIT, "worker {worker} met no one");
                c = changed.wait_timeout(c, PROBE_WAIT).unwrap().0;
            }
        }

        fn wait(what: &str, done: impl Fn() -> bool) {
            let began = Instant::now();
            while !done() {
                assert!(began.elapsed() < PROBE_WAIT, "{what} never happened");
                thread::yield_now();
            }
        }
    }

    impl Width for Probe {
        fn at_file(&self, worker: usize) -> bool {
            self.calls
                .lock()
                .unwrap()
                .push((worker, thread::current().id()));
            self.meet(worker);
            if worker > 0 {
                return (self.extra)(self, worker);
            }
            let n = self.files0.fetch_add(1, Ordering::SeqCst) + 1;
            match self.zero {
                Some((at, how)) if at == n => match how {
                    Zero::Stop => false,
                    Zero::DrainThenStop => {
                        Self::wait("the drain", || self.alive.load(Ordering::SeqCst) == 0);
                        false
                    }
                    Zero::Panic => {
                        if self.alive.load(Ordering::SeqCst) > 0 {
                            Self::wait("the extra's hold", || self.held.load(Ordering::SeqCst));
                        }
                        self.panicked.store(true, Ordering::SeqCst);
                        panic!("worker 0 (test)")
                    }
                },
                _ => true,
            }
        }

        fn start(&self, worker: usize, _cap: usize) -> bool {
            let n = self.files0.load(Ordering::SeqCst);
            if 1 + self.alive.load(Ordering::SeqCst) >= (self.grant)(n) {
                return false;
            }
            self.alive.fetch_add(1, Ordering::SeqCst);
            self.started.lock().unwrap().push(worker);
            true
        }

        fn retire(&self, worker: usize) {
            self.retired.lock().unwrap().push(worker);
            self.alive.fetch_sub(1, Ordering::SeqCst);
        }
    }

    fn load_on(chart: &Chart, threads: usize, width: &dyn Width) -> Result<SoundBank, BankError> {
        load_seen(chart, threads, width, &|_, _| {})
    }

    fn load_seen(
        chart: &Chart,
        threads: usize,
        width: &dyn Width,
        progress: &(dyn Fn(usize, usize) + Sync),
    ) -> Result<SoundBank, BankError> {
        let limits = BankLimits {
            max_decode_threads: threads,
            ..BankLimits::default()
        };
        load_bank_width(
            chart,
            8_000,
            Speed::NORMAL,
            &limits,
            progress,
            &|| false,
            width,
        )
    }

    #[test]
    fn pool_runs_worker_zero_on_the_callers_thread() {
        let (_dir, chart) = distinct(3);
        let me = thread::current().id();
        for grant in [|_| 1, |_| 2] {
            let mut width = Probe::new(grant);
            if grant(1) > 1 && cap(3, 3) > 1 {
                width.meet = vec![(0, 2), (1, 2)];
            }
            let decoded_here = AtomicBool::new(false);
            let progress = |_, _| {
                if thread::current().id() == me {
                    decoded_here.store(true, Ordering::SeqCst);
                }
            };
            let bank = load_seen(&chart, 3, &width, &progress).unwrap();
            assert!(decoded_here.load(Ordering::SeqCst), "no file decoded here");
            assert_eq!(bank.sounds.len(), 3);
            let calls = width.calls();
            assert!(calls.iter().any(|&(w, _)| w == 0));
            assert!(
                calls.iter().all(|&(w, t)| (w == 0) == (t == me)),
                "{calls:?}"
            );
            assert_eq!(bank.stats().decode_threads, grant(1).min(cap(3, 3)));
        }
    }

    #[test]
    fn a_width_widened_mid_decode_adds_a_worker() {
        let (_dir, chart) = distinct(6);
        if cap(2, 6) < 2 {
            eprintln!("one core: no second worker to add");
            return;
        }
        let mut width = Probe::new(|n| if n < 2 { 1 } else { 2 });
        width.meet = vec![(0, 3), (1, 2)];
        let bank = load_on(&chart, 2, &width).unwrap();
        assert_eq!(bank.sounds.len(), 6);
        assert_eq!(bank.stats().decode_threads, 2);
        let calls = width.calls();
        let first_extra = calls.iter().position(|&(w, _)| w > 0).unwrap();
        let zeros_before = calls[..first_extra].iter().filter(|c| c.0 == 0).count();
        assert!(zeros_before >= 2, "{calls:?}");
        assert_eq!(width.retired(), width.started());
    }

    #[test]
    fn workers_never_pass_the_pools_cap() {
        let (_dir, chart) = distinct(3);
        let cap = cap(2, 3);
        let mut width = Probe::new(|_| 8);
        if cap > 1 {
            width.meet = vec![(0, 2), (1, 2)];
        }
        let bank = load_on(&chart, 2, &width).unwrap();
        assert_eq!(bank.stats().decode_threads, cap);
        assert_eq!(width.started(), (1..cap).collect::<Vec<_>>());
        assert_eq!(width.retired(), width.started());
    }

    #[test]
    fn a_worker_told_to_stop_retires_and_the_rest_decode() {
        let (_dir, chart) = distinct(4);
        let mut width = Probe::new(|_| 2);
        width.extra = |_, _| false;
        let bank = load_on(&chart, 2, &width).unwrap();
        assert_eq!(bank.sounds.len(), 4);
        assert_eq!(
            bank.stats().decode_threads,
            1,
            "a worker with no file counted"
        );
        let mut asked: Vec<usize> = width
            .calls()
            .iter()
            .filter(|c| c.0 > 0)
            .map(|c| c.0)
            .collect();
        asked.sort_unstable();
        assert_eq!(width.started(), asked, "each asked once");
        assert_eq!(width.retired(), asked, "each retired once");
        if cap(2, 4) >= 2 {
            assert!(!asked.is_empty());
        }
    }

    #[test]
    fn worker_zeros_stop_cancels_the_load() {
        let (_dir, chart) = distinct(4);
        let mut alone = Probe::new(|_| 1);
        alone.zero = Some((2, Zero::Stop));
        let got = load_on(&chart, 2, &alone);
        assert!(matches!(got, Err(BankError::Cancelled)), "{got:?}");
        if cap(2, 4) < 2 {
            eprintln!("one core: no other worker");
            return;
        }
        let mut beside = Probe::new(|_| 2);
        beside.zero = Some((2, Zero::DrainThenStop));
        let got = load_on(&chart, 2, &beside);
        assert!(matches!(got, Err(BankError::Cancelled)), "{got:?}");
        assert_eq!(beside.started(), [1]);
    }

    #[test]
    fn a_refused_worker_spawn_retires_its_share() {
        let (_dir, chart) = distinct(4);
        if cap(2, 4) < 2 {
            eprintln!("one core: no worker to refuse");
            return;
        }
        let width = Probe::new(|_| 2);
        inject::refuse_spawns(1);
        let bank = load_on(&chart, 2, &width).unwrap();
        inject::refuse_spawns(0);
        assert_eq!(bank.sounds.len(), 4);
        assert!(width.retired().contains(&1), "{:?}", width.retired());
        assert_eq!(width.retired(), width.started());
        assert!(
            width.calls().iter().all(|c| c.0 != 1),
            "the refused worker ran"
        );
    }

    #[test]
    fn decode_threads_counts_the_workers_that_ran() {
        let (_dir, chart) = distinct(3);
        let bank = load_on(&chart, 3, &Probe::new(|_| 1)).unwrap();
        assert_eq!(bank.stats().decode_threads, 1);
        let cap = cap(3, 3);
        let mut all = Probe::new(|_| usize::MAX);
        all.meet = (0..cap).map(|w| (w, 2)).collect();
        let bank = load_on(&chart, 3, &all).unwrap();
        assert_eq!(bank.stats().decode_threads, cap);
        if cap < 2 {
            return;
        }
        let (_dir, two) = distinct(2);
        let mut late = Probe::new(|_| 2);
        late.extra = |p, _| {
            Probe::wait("worker 0's third ask", || {
                p.files0.load(Ordering::SeqCst) >= 3
            });
            true
        };
        let bank = load_on(&two, 2, &late).unwrap();
        assert_eq!(late.started(), [1]);
        assert_eq!(
            bank.stats().decode_threads,
            1,
            "a worker with no file counted"
        );
    }

    #[test]
    fn a_panicking_worker_retires_every_worker_once() {
        let (_dir, chart) = distinct(4);
        let mut extra = Probe::new(|_| 2);
        extra.extra = |_, _| panic!("an extra (test)");
        let mut zero = Probe::new(|_| 2);
        zero.zero = Some((2, Zero::Panic));
        zero.extra = |p, _| {
            if p.calls().iter().filter(|c| c.0 > 0).count() > 1 {
                p.held.store(true, Ordering::SeqCst);
                Probe::wait("worker 0's panic", || p.panicked.load(Ordering::SeqCst));
            }
            true
        };
        for (name, width) in [("extra", &extra), ("zero", &zero)] {
            let got = panic::catch_unwind(AssertUnwindSafe(|| load_on(&chart, 2, width)));
            let started = width.started();
            if name == "zero" || !started.is_empty() {
                assert!(got.is_err(), "{name}: no panic");
            }
            assert_eq!(width.retired(), started, "{name}");
        }
        if cap(2, 4) >= 2 {
            assert!(!extra.started().is_empty());
            assert_eq!(zero.started(), [1]);
            let calls = zero.calls();
            assert!(
                calls.iter().filter(|c| c.0 == 1).count() >= 2,
                "the other worker never asked again: {calls:?}"
            );
        }
    }
}
