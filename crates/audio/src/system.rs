#![deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]

use std::sync::Arc;

use rtrb::chunks::WriteChunkUninit;
use rtrb::{Consumer, Producer};

use crate::CHANNELS;
use crate::bank::Sound;

pub const SYSTEM_VOICES: usize = 32;
pub const RESERVED_KINDS: [SystemKind; 4] = [
    SystemKind::Select,
    SystemKind::Clear,
    SystemKind::Fail,
    SystemKind::Decide,
];
pub const RESTART_FLOOR_US: u64 = 20_000;
pub const SYSTEM_STARTS: usize = 64;
pub const SYSTEM_INSTALLS: usize = 2;
pub const SYSTEM_RETURNS: usize = 3;
pub const SYSTEM_KINDS: usize = 13;
pub const PREVIEW_FADE_US: u64 = 150_000;
pub const PREVIEW_STARTS: usize = 4;

#[derive(Debug)]
pub struct PreviewStart {
    pub sound: Arc<Sound>,
    pub seq: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PreviewState {
    Fading(u64),
    Playing(u64),
}

#[derive(Debug)]
struct Preview {
    sound: Option<Arc<Sound>>,
    seq: u64,
    pos: u64,
    fade: u64,
    faded: u64,
}

impl Preview {
    fn new(rate: u32) -> Self {
        Self {
            sound: None,
            seq: 0,
            pos: 0,
            fade: (u64::from(rate) * PREVIEW_FADE_US).div_ceil(1_000_000),
            faded: 0,
        }
    }

    fn release(&mut self) {
        if let Some(sound) = self.sound.take() {
            debug_assert!(
                Arc::strong_count(&sound) > 1 || std::thread::panicking(),
                "a song preview freed on the audio thread"
            );
            drop(sound);
        }
    }

    fn duck(&self, frames: usize) -> Duck {
        let Some(sound) = &self.sound else {
            return Duck::OFF;
        };
        let start_at = usize::try_from(self.fade.saturating_sub(self.faded))
            .unwrap_or(usize::MAX)
            .min(frames);
        let remaining =
            usize::try_from(sound.frames().saturating_sub(self.pos)).unwrap_or(usize::MAX);
        Duck {
            faded: self.faded,
            fade: self.fade,
            start_at,
            end_at: start_at.saturating_add(remaining),
        }
    }

    fn mix(&mut self, duck: Duck, block: &mut [[f32; CHANNELS]], volume: f32) -> bool {
        let Some(sound) = &self.sound else {
            return false;
        };
        let end = duck.end_at.min(block.len());
        let began = self.pos == 0 && duck.start_at < end;
        for frame in block.iter_mut().take(end).skip(duck.start_at) {
            let at = usize::try_from(self.pos).unwrap_or(usize::MAX);
            let (l, r) = sound.frame(at);
            for (x, s) in frame.iter_mut().zip([l, r]) {
                *x += s * volume;
            }
            self.pos += 1;
        }
        let frames = u64::try_from(block.len()).unwrap_or(u64::MAX);
        self.faded = self.faded.saturating_add(frames).min(self.fade);
        if self.pos >= sound.frames() {
            self.release();
        }
        began
    }

    fn state(&self) -> Option<PreviewState> {
        self.sound.as_ref()?;
        Some(if self.pos == 0 {
            PreviewState::Fading(self.seq)
        } else {
            PreviewState::Playing(self.seq)
        })
    }
}

#[derive(Clone, Copy, Debug)]
struct Duck {
    faded: u64,
    fade: u64,
    start_at: usize,
    end_at: usize,
}

impl Duck {
    const OFF: Self = Self {
        faded: 0,
        fade: 0,
        start_at: 0,
        end_at: 0,
    };

    #[expect(
        clippy::cast_precision_loss,
        reason = "a fade of 150 ms of frames is exact in an f32"
    )]
    fn gain(&self, i: usize) -> f32 {
        if i >= self.end_at {
            1.0
        } else if i >= self.start_at {
            0.0
        } else {
            let done = self
                .faded
                .saturating_add(u64::try_from(i).unwrap_or(u64::MAX));
            1.0 - done as f32 / self.fade as f32
        }
    }
}

fn stopped(stops: &[u64; SYSTEM_KINDS], kind: SystemKind, seq: u64) -> bool {
    stops.get(kind.index()).is_some_and(|&word| seq < word)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BuiltIn {
    Tone,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SystemKind {
    Select,
    Decide,
    Scratch,
    FolderOpen,
    FolderClose,
    OptionOpen,
    OptionClose,
    OptionChange,
    PlayReady,
    PlayStop,
    Clear,
    Fail,
    ResultClose,
}

impl SystemKind {
    pub const ALL: [Self; SYSTEM_KINDS] = [
        Self::Select,
        Self::Decide,
        Self::Scratch,
        Self::FolderOpen,
        Self::FolderClose,
        Self::OptionOpen,
        Self::OptionClose,
        Self::OptionChange,
        Self::PlayReady,
        Self::PlayStop,
        Self::Clear,
        Self::Fail,
        Self::ResultClose,
    ];

    #[must_use]
    pub const fn index(self) -> usize {
        self as usize
    }

    #[must_use]
    pub const fn built_in(self) -> Option<BuiltIn> {
        match self {
            Self::Decide => Some(BuiltIn::Tone),
            _ => None,
        }
    }

    #[must_use]
    pub fn is_reserved(self) -> bool {
        self.reserved().is_some()
    }

    fn reserved(self) -> Option<usize> {
        RESERVED_KINDS.iter().position(|&k| k == self)
    }

    #[must_use]
    pub const fn restarts(self) -> bool {
        matches!(self, Self::Scratch)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct GenId(pub u64);

#[cfg(debug_assertions)]
thread_local! {
    static IN_STEP: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

struct Stepping {
    #[cfg(debug_assertions)]
    was: bool,
}

impl Stepping {
    fn enter() -> Self {
        Self {
            #[cfg(debug_assertions)]
            was: IN_STEP.replace(true),
        }
    }
}

impl Drop for Stepping {
    fn drop(&mut self) {
        #[cfg(debug_assertions)]
        IN_STEP.set(self.was);
    }
}

#[derive(Debug)]
pub struct SystemGeneration {
    id: GenId,
    rate: u32,
    sounds: Vec<Arc<Sound>>,
    kinds: [Option<u8>; SYSTEM_KINDS],
    bytes: u64,
    empty: bool,
}

impl SystemGeneration {
    #[must_use]
    pub fn new(id: GenId, rate: u32) -> Self {
        Self {
            id,
            rate,
            sounds: Vec::with_capacity(SYSTEM_KINDS),
            kinds: [None; SYSTEM_KINDS],
            bytes: 0,
            empty: false,
        }
    }

    #[must_use]
    pub fn empty(id: GenId) -> Self {
        Self {
            id,
            rate: 0,
            sounds: Vec::new(),
            kinds: [None; SYSTEM_KINDS],
            bytes: 0,
            empty: true,
        }
    }

    #[must_use]
    pub fn with(mut self, kind: SystemKind, sound: Arc<Sound>) -> Self {
        if self.empty {
            return self;
        }
        let at = match self.sounds.iter().position(|s| Arc::ptr_eq(s, &sound)) {
            Some(at) => at,
            None => {
                self.bytes += sound.bytes();
                self.sounds.push(sound);
                self.sounds.len() - 1
            }
        };
        if let (Some(slot), Ok(at)) = (self.kinds.get_mut(kind.index()), u8::try_from(at)) {
            *slot = Some(at);
        }
        self
    }

    #[must_use]
    pub const fn id(&self) -> GenId {
        self.id
    }

    #[must_use]
    pub const fn rate(&self) -> u32 {
        self.rate
    }

    #[must_use]
    pub const fn bytes(&self) -> u64 {
        self.bytes
    }

    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.empty
    }

    #[must_use]
    pub fn sound(&self, kind: SystemKind) -> Option<&Arc<Sound>> {
        self.sounds.get(usize::from(self.index(kind)?))
    }

    fn index(&self, kind: SystemKind) -> Option<u8> {
        self.kinds.get(kind.index()).copied().flatten()
    }

    fn stored(&self, at: u8) -> Option<&Sound> {
        self.sounds.get(usize::from(at)).map(|s| &**s)
    }
}

impl Drop for SystemGeneration {
    fn drop(&mut self) {
        #[cfg(debug_assertions)]
        debug_assert!(
            !IN_STEP.get() || std::thread::panicking(),
            "a system generation freed during an audio step"
        );
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SystemStart {
    pub kind: SystemKind,
    pub looped: bool,
    pub generation: Option<GenId>,
    pub seq: u64,
}

#[derive(Debug)]
pub struct SystemInstall {
    pub generation: SystemGeneration,
    pub seq: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SystemSnapshot {
    pub tone: bool,
    pub cutoff: u64,
    pub starts: usize,
    pub installs: usize,
    pub stops: [u64; SYSTEM_KINDS],
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ApplyReport {
    pub installed: Option<GenId>,
    pub taken: u32,
    pub blocked: bool,
    pub tone: bool,
}

#[derive(Clone, Copy, Debug)]
struct Voice {
    active: bool,
    kind: SystemKind,
    generation: GenId,
    sound: u8,
    pos: u64,
    looped: bool,
    seq: u64,
}

impl Voice {
    const IDLE: Self = Self {
        active: false,
        kind: SystemKind::Select,
        generation: GenId(0),
        sound: 0,
        pos: 0,
        looped: false,
        seq: 0,
    };
}

#[derive(Clone, Copy, Debug)]
struct Restarting {
    voice: Voice,
    floor: u64,
    since: u64,
    waiting: Option<Voice>,
}

impl Restarting {
    fn new(rate: u32) -> Self {
        Self {
            voice: Voice::IDLE,
            floor: (u64::from(rate) * RESTART_FLOOR_US).div_ceil(1_000_000),
            since: u64::MAX,
            waiting: None,
        }
    }

    const fn start(&mut self, v: Voice) {
        if self.since >= self.floor {
            self.voice = v;
            self.since = 0;
            self.waiting = None;
        } else {
            self.waiting = Some(v);
        }
    }

    fn due(&self, frames: usize) -> Option<usize> {
        self.waiting?;
        let at = usize::try_from(self.floor.saturating_sub(self.since)).ok()?;
        (at < frames).then_some(at)
    }

    fn mix(
        &mut self,
        generations: [Option<&SystemGeneration>; 2],
        block: &mut [[f32; CHANNELS]],
        volume: f32,
    ) {
        let split = self
            .due(block.len())
            .and_then(|at| block.split_at_mut_checked(at));
        let Some((before, after)) = split else {
            mix_voice(&mut self.voice, generations, block, volume);
            let frames = u64::try_from(block.len()).unwrap_or(u64::MAX);
            self.since = self.since.saturating_add(frames);
            return;
        };
        mix_voice(&mut self.voice, generations, before, volume);
        if let Some(v) = self.waiting.take() {
            self.voice = v;
        }
        mix_voice(&mut self.voice, generations, after, volume);
        self.since = u64::try_from(after.len()).unwrap_or(u64::MAX);
    }
}

fn mix_voice(
    v: &mut Voice,
    generations: [Option<&SystemGeneration>; 2],
    block: &mut [[f32; CHANNELS]],
    volume: f32,
) {
    mix_voice_at(v, generations, block, |_| volume);
}

fn mix_voice_at(
    v: &mut Voice,
    generations: [Option<&SystemGeneration>; 2],
    block: &mut [[f32; CHANNELS]],
    volume: impl Fn(usize) -> f32,
) {
    if !v.active {
        return;
    }
    let sound = generations
        .into_iter()
        .flatten()
        .find(|g| g.id() == v.generation)
        .and_then(|g| g.stored(v.sound));
    let Some(sound) = sound.filter(|s| s.frames() > 0) else {
        v.active = false;
        return;
    };
    let frames = sound.frames();
    for (i, frame) in block.iter_mut().enumerate() {
        if v.pos >= frames {
            if !v.looped {
                break;
            }
            v.pos = 0;
        }
        let at = usize::try_from(v.pos).unwrap_or(usize::MAX);
        let (l, r) = sound.frame(at);
        let gain = volume(i);
        for (x, s) in frame.iter_mut().zip([l, r]) {
            *x += s * gain;
        }
        v.pos += 1;
    }
    if !v.looped && v.pos >= frames {
        v.active = false;
    }
}

const TONE_PARTIALS: [(f32, f32); 2] = [(880.0, 0.6), (1_320.0, 0.4)];
const TONE_SECONDS: f32 = 0.6;
const TONE_ATTACK_SECONDS: f32 = 0.005;
const TONE_LEVEL: f32 = 0.25;

#[derive(Debug)]
struct Tone {
    rate: f32,
    length: u32,
    at: Option<u32>,
}

impl Tone {
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::cast_precision_loss,
        reason = "a rate up to MAX_RATE and a length under a second fit an f32 and a u32"
    )]
    fn new(rate: u32) -> Self {
        let rate = rate as f32;
        Self {
            rate,
            length: (TONE_SECONDS * rate) as u32,
            at: None,
        }
    }

    const fn start(&mut self) {
        self.at = Some(0);
    }

    const fn sounding(&self) -> bool {
        self.at.is_some()
    }

    #[expect(
        clippy::cast_precision_loss,
        reason = "a frame under a second of samples is exact in an f32"
    )]
    fn sample(&self, at: u32) -> f32 {
        let t = at as f32 / self.rate;
        let attack = (t / TONE_ATTACK_SECONDS).min(1.0);
        let fall = 1.0 - t / TONE_SECONDS;
        let envelope = attack * fall * fall;
        let sum: f32 = TONE_PARTIALS
            .iter()
            .map(|&(f, w)| w * (std::f32::consts::TAU * f * t).sin())
            .sum();
        sum * envelope * TONE_LEVEL
    }

    fn next(&mut self, volume: f32) -> Option<f32> {
        let at = self.at?;
        if at >= self.length {
            self.at = None;
            return None;
        }
        self.at = Some(at + 1);
        Some(self.sample(at) * volume)
    }
}

#[derive(Debug)]
pub struct SystemVoices {
    voices: [Voice; SYSTEM_VOICES],
    reserved: [Voice; RESERVED_KINDS.len()],
    restarting: Restarting,
    current: Option<SystemGeneration>,
    retired: Option<SystemGeneration>,
    pending: Option<SystemStart>,
    tone: Tone,
    preview: Preview,
    previews_played: u64,
    tone_held: bool,
    failed: bool,
    refused: u64,
    install_waits: u64,
    #[cfg(feature = "dev-tools")]
    tones_started: u64,
}

#[derive(Clone, Copy, Debug)]
struct SendsBack {
    current: bool,
    retired: bool,
}

impl SendsBack {
    fn slots(self) -> usize {
        usize::from(self.current) + usize::from(self.retired)
    }
}

impl SystemVoices {
    #[must_use]
    pub fn new(rate: u32) -> Self {
        Self {
            voices: [Voice::IDLE; SYSTEM_VOICES],
            reserved: [Voice::IDLE; RESERVED_KINDS.len()],
            restarting: Restarting::new(rate),
            current: None,
            retired: None,
            pending: None,
            tone: Tone::new(rate),
            preview: Preview::new(rate),
            previews_played: 0,
            tone_held: false,
            failed: false,
            refused: 0,
            install_waits: 0,
            #[cfg(feature = "dev-tools")]
            tones_started: 0,
        }
    }

    #[must_use]
    pub fn sounding(&self) -> usize {
        self.every().filter(|v| v.active).count()
    }

    #[must_use]
    pub fn reserved_sounding(&self) -> usize {
        self.reserved.iter().filter(|v| v.active).count()
    }

    #[must_use]
    pub const fn restart_waiting(&self) -> bool {
        self.restarting.waiting.is_some()
    }

    fn every(&self) -> impl Iterator<Item = &Voice> {
        self.voices
            .iter()
            .chain(&self.reserved)
            .chain(std::iter::once(&self.restarting.voice))
    }

    fn every_mut(&mut self) -> impl Iterator<Item = &mut Voice> {
        self.voices
            .iter_mut()
            .chain(&mut self.reserved)
            .chain(std::iter::once(&mut self.restarting.voice))
    }

    #[must_use]
    pub fn current(&self) -> Option<GenId> {
        self.current.as_ref().map(SystemGeneration::id)
    }

    #[cfg(feature = "dev-tools")]
    #[must_use]
    pub fn current_sound(&self, kind: SystemKind) -> Option<&Arc<Sound>> {
        self.current.as_ref()?.sound(kind)
    }

    #[must_use]
    pub fn retired(&self) -> Option<GenId> {
        self.retired.as_ref().map(SystemGeneration::id)
    }

    #[must_use]
    pub const fn pending(&self) -> Option<SystemStart> {
        self.pending
    }

    #[must_use]
    pub const fn tone_sounding(&self) -> bool {
        self.tone.sounding()
    }

    #[must_use]
    pub const fn tone_held(&self) -> bool {
        self.tone_held
    }

    #[must_use]
    pub const fn refused(&self) -> u64 {
        self.refused
    }

    #[must_use]
    pub const fn install_waits(&self) -> u64 {
        self.install_waits
    }

    pub const fn start_tone(&mut self) {
        if !self.failed {
            self.sound_tone();
        }
    }

    const fn sound_tone(&mut self) {
        self.tone.start();
        #[cfg(feature = "dev-tools")]
        {
            self.tones_started += 1;
        }
    }

    #[cfg(feature = "dev-tools")]
    #[must_use]
    pub const fn tones_started(&self) -> u64 {
        self.tones_started
    }

    #[cfg(feature = "dev-tools")]
    #[must_use]
    pub fn reserved_voice(&self, kind: SystemKind) -> Option<(GenId, bool)> {
        self.reserved
            .get(kind.reserved()?)
            .filter(|v| v.active)
            .map(|v| (v.generation, v.looped))
    }

    pub fn apply(
        &mut self,
        snap: &SystemSnapshot,
        starts: &mut Consumer<SystemStart>,
        installs: &mut Consumer<SystemInstall>,
        returns: &mut Producer<SystemGeneration>,
    ) -> ApplyReport {
        let _stepping = Stepping::enter();
        let mut report = ApplyReport::default();
        let mut stops = snap.stops;
        let installs_left = snap.installs.min(installs.slots());
        let held_at = self.scan_installs(snap.cutoff, installs, installs_left, &mut stops);
        self.stop_below(&stops);
        report.blocked = self.merge(
            snap,
            &stops,
            held_at,
            starts,
            installs,
            returns,
            &mut report,
        );
        if report.blocked {
            self.install_waits += 1;
        }
        let asked = snap.tone || self.tone_held;
        if self.failed {
            if asked {
                self.refused += 1;
            }
            self.tone_held = false;
        } else if asked {
            if report.blocked {
                self.tone_held = true;
            } else {
                self.sound_tone();
                self.tone_held = false;
                report.tone = true;
            }
        }
        report
    }

    fn scan_installs(
        &self,
        cutoff: u64,
        installs: &mut Consumer<SystemInstall>,
        left: usize,
        stops: &mut [u64; SYSTEM_KINDS],
    ) -> Option<u64> {
        let Ok(chunk) = installs.read_chunk(left) else {
            return None;
        };
        let (a, b) = chunk.as_slices();
        let mut retired = self.retired.is_some();
        let mut current = self.current.is_some();
        for install in a.iter().chain(b) {
            if install.seq > cutoff {
                break;
            }
            if install.generation.is_empty() {
                for word in stops.iter_mut() {
                    *word = (*word).max(install.seq);
                }
                retired = false;
            } else if retired {
                return Some(install.seq);
            } else {
                retired = current;
            }
            current = true;
        }
        None
    }

    fn stop_below(&mut self, stops: &[u64; SYSTEM_KINDS]) {
        for v in self.every_mut().filter(|v| v.active) {
            if stopped(stops, v.kind, v.seq) {
                v.active = false;
            }
        }
        if self.pending.is_some_and(|p| stopped(stops, p.kind, p.seq)) {
            self.pending = None;
        }
        let waiting = &mut self.restarting.waiting;
        if waiting.is_some_and(|w| stopped(stops, w.kind, w.seq)) {
            *waiting = None;
        }
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "the snapshot, its raised stops and the three rings are one step's inputs"
    )]
    fn merge(
        &mut self,
        snap: &SystemSnapshot,
        stops: &[u64; SYSTEM_KINDS],
        held_at: Option<u64>,
        starts: &mut Consumer<SystemStart>,
        installs: &mut Consumer<SystemInstall>,
        returns: &mut Producer<SystemGeneration>,
        report: &mut ApplyReport,
    ) -> bool {
        let mut starts_left = snap.starts.min(starts.slots());
        let mut installs_left = snap.installs.min(installs.slots());
        loop {
            let start = starts
                .peek()
                .ok()
                .copied()
                .filter(|s| starts_left > 0 && s.seq <= snap.cutoff);
            let install = installs
                .peek()
                .ok()
                .map(|i| (i.seq, i.generation.is_empty()))
                .filter(|&(seq, _)| installs_left > 0 && seq <= snap.cutoff);
            match (start, install) {
                (Some(s), install) if install.is_none_or(|(seq, _)| s.seq < seq) => {
                    let _ = starts.pop();
                    starts_left -= 1;
                    report.taken += 1;
                    self.resolve(s, stops);
                }
                (_, Some((seq, empty))) => {
                    if held_at == Some(seq) || (!empty && self.retired.is_some()) {
                        return true;
                    }
                    let back = self.sends_back(empty);
                    let Ok(room) = returns.write_chunk_uninit(back.slots()) else {
                        return true;
                    };
                    let Ok(install) = installs.pop() else {
                        return false;
                    };
                    installs_left -= 1;
                    report.installed = Some(install.generation.id());
                    self.install(install.generation, back, room);
                }
                _ => return false,
            }
        }
    }

    fn resolve(&mut self, s: SystemStart, stops: &[u64; SYSTEM_KINDS]) {
        if self.failed {
            self.refused += 1;
            return;
        }
        if stopped(stops, s.kind, s.seq) {
            return;
        }
        let current = self.current();
        match s.generation {
            None => self.play(s),
            Some(g) if Some(g) == current => self.play(s),
            Some(g) if current.is_none_or(|c| g > c) => self.pending = Some(s),
            Some(_) => {}
        }
    }

    fn play(&mut self, s: SystemStart) {
        let found = self
            .current
            .as_ref()
            .and_then(|g| Some((g.id(), g.index(s.kind)?)));
        let Some((generation, sound)) = found else {
            match s.kind.built_in() {
                Some(BuiltIn::Tone) => self.sound_tone(),
                None => {}
            }
            return;
        };
        let started = Voice {
            active: true,
            kind: s.kind,
            generation,
            sound,
            pos: 0,
            looped: s.looped,
            seq: s.seq,
        };
        if s.kind.restarts() {
            self.restarting.start(started);
            return;
        }
        let free = match s.kind.reserved() {
            Some(at) => self.reserved.get_mut(at).filter(|v| !v.active),
            None => self.voices.iter_mut().find(|v| !v.active),
        };
        let Some(v) = free else {
            self.refused += 1;
            return;
        };
        *v = started;
    }

    fn has_voice(&self, id: GenId) -> bool {
        self.every().any(|v| v.active && v.generation == id)
            || self.restarting.waiting.is_some_and(|w| w.generation == id)
    }

    fn sends_back(&self, empty: bool) -> SendsBack {
        let current = self
            .current
            .as_ref()
            .is_some_and(|old| empty || !(self.retired.is_none() && self.has_voice(old.id())));
        SendsBack {
            current,
            retired: empty && self.retired.is_some(),
        }
    }

    fn install(
        &mut self,
        generation: SystemGeneration,
        back: SendsBack,
        room: WriteChunkUninit<'_, SystemGeneration>,
    ) {
        let id = generation.id();
        if generation.is_empty() {
            for v in self.every_mut() {
                v.active = false;
            }
            self.restarting.waiting = None;
        }
        let old = self.current.replace(generation);
        let (old_back, old_kept) = if back.current {
            (old, None)
        } else {
            (None, old)
        };
        let retired_back = if back.retired {
            self.retired.take()
        } else {
            None
        };
        if old_kept.is_some() {
            self.retired = old_kept;
        }
        room.fill_from_iter(old_back.into_iter().chain(retired_back));
        match self.pending {
            Some(p) if p.generation == Some(id) => {
                self.pending = None;
                self.play(p);
            }
            Some(p) if p.generation.is_some_and(|g| g < id) => self.pending = None,
            _ => {}
        }
    }

    pub fn apply_previews(
        &mut self,
        stop: u64,
        readable: usize,
        previews: &mut Consumer<PreviewStart>,
    ) {
        let _stepping = Stepping::enter();
        if self.preview.sound.is_some() && self.preview.seq < stop {
            self.preview.release();
        }
        for _ in 0..readable {
            let Ok(start) = previews.pop() else {
                break;
            };
            let PreviewStart { sound, seq } = start;
            let mut next = Preview {
                sound: Some(sound),
                seq,
                pos: 0,
                fade: self.preview.fade,
                faded: 0,
            };
            if self.failed || seq < stop {
                next.release();
                continue;
            }
            self.preview.release();
            self.preview = next;
        }
    }

    #[must_use]
    pub fn preview_state(&self) -> Option<PreviewState> {
        self.preview.state()
    }

    #[must_use]
    pub const fn previews_played(&self) -> u64 {
        self.previews_played
    }

    #[cfg(feature = "dev-tools")]
    #[must_use]
    pub const fn preview_sound(&self) -> Option<&Arc<Sound>> {
        self.preview.sound.as_ref()
    }

    pub fn sweep(&mut self, returns: &mut Producer<SystemGeneration>) {
        let _stepping = Stepping::enter();
        if let Some(id) = self.retired()
            && !self.has_voice(id)
            && let Ok(room) = returns.write_chunk_uninit(1)
        {
            room.fill_from_iter(self.retired.take());
        }
    }

    pub fn fail(&mut self) {
        for v in self.every_mut() {
            v.active = false;
        }
        self.restarting.waiting = None;
        if self.pending.take().is_some() {
            self.refused += 1;
        }
        self.tone.at = None;
        self.tone_held = false;
        self.preview.release();
        self.failed = true;
    }

    pub fn mix_into(&mut self, buf: &mut [f32], volume: f32) {
        let _stepping = Stepping::enter();
        let (block, _) = buf.as_chunks_mut::<CHANNELS>();
        let sounds = self.tone.sounding()
            || self.preview.sound.is_some()
            || self.restarting.due(block.len()).is_some()
            || self.every().any(|v| v.active);
        let Self {
            voices,
            reserved,
            restarting,
            current,
            retired,
            tone,
            preview,
            previews_played,
            ..
        } = self;
        let generations = [current.as_ref(), retired.as_ref()];
        if !sounds {
            restarting.mix(generations, block, volume);
            return;
        }
        let duck = preview.duck(block.len());
        for v in voices.iter_mut() {
            mix_voice(v, generations, block, volume);
        }
        for v in reserved.iter_mut() {
            if v.kind == SystemKind::Select {
                mix_voice_at(v, generations, block, |i| volume * duck.gain(i));
            } else {
                mix_voice(v, generations, block, volume);
            }
        }
        if preview.mix(duck, block, volume) {
            *previews_played += 1;
        }
        restarting.mix(generations, block, volume);
        for frame in block {
            let tone = tone.next(volume);
            for x in frame {
                *x = tone.map_or(*x, |s| *x + s).clamp(-1.0, 1.0);
            }
        }
    }
}
