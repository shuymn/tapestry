#![deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]

pub mod control;

use std::sync::atomic::{AtomicU64, Ordering, fence};

pub const SLOTS: usize = 4;

pub const MAX_PIXELS: u64 = 4_194_304;

pub const MAX_SIDE: u32 = 8_192;

pub const MAX_FRAME_US: i64 = 3_600_000_000;

pub const HEADER_WORDS: usize = 16;

pub const SLOT_HEADER_WORDS: usize = 8;

pub const CHUNK_WORDS: usize = 8_192;

pub const VERSION: u64 = 7;

const MAGIC: u64 = u64::from_le_bytes(*b"TAPRING1");

const H_MAGIC: usize = 0;
const H_VERSION: usize = 1;
const H_SLOTS: usize = 2;
const H_WIDTH: usize = 3;
const H_HEIGHT: usize = 4;
const H_BYTES: usize = 5;

pub const WATERMARK_WORD: usize = 6;

pub const PROGRESS_WORD: usize = 7;

pub const STATE_WORD: usize = 8;

const H_RESERVED: [usize; 2] = [9, 10];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Decoding,
    Waiting,
    Ended,
}

impl State {
    #[must_use]
    pub const fn word(self) -> u64 {
        match self {
            Self::Decoding => 1,
            Self::Waiting => 2,
            Self::Ended => 3,
        }
    }

    #[must_use]
    pub const fn of(word: u64) -> Option<Self> {
        match word {
            1 => Some(Self::Decoding),
            2 => Some(Self::Waiting),
            3 => Some(Self::Ended),
            _ => None,
        }
    }
}

#[must_use]
pub fn supervision<W: Words + ?Sized>(ring: &W) -> Option<(u64, Option<State>)> {
    let progress = word(ring, PROGRESS_WORD)?.load(Ordering::Acquire);
    let state = word(ring, STATE_WORD)?.load(Ordering::Acquire);
    Some((progress, State::of(state)))
}

#[must_use]
pub fn watermark<W: Words + ?Sized>(ring: &W) -> Option<u64> {
    Some(word(ring, WATERMARK_WORD)?.load(Ordering::Acquire))
}

const S_STATE: usize = 0;
const S_SEQ: usize = 1;
const S_RUN: usize = 2;
const S_STAMP: usize = 3;
const S_INDEX: usize = 4;
const S_BYTES: usize = 5;
const S_DURATION: usize = 6;
const S_CHROMA: usize = 7;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ChromaLocation {
    Left,
    #[default]
    Centre,
    TopLeft,
    Top,
    BottomLeft,
    Bottom,
}

impl ChromaLocation {
    #[must_use]
    pub const fn word(self) -> u64 {
        match self {
            Self::Left => 1,
            Self::Centre => 2,
            Self::TopLeft => 3,
            Self::Top => 4,
            Self::BottomLeft => 5,
            Self::Bottom => 6,
        }
    }

    #[must_use]
    pub const fn of(word: u64) -> Option<Self> {
        match word {
            1 => Some(Self::Left),
            2 => Some(Self::Centre),
            3 => Some(Self::TopLeft),
            4 => Some(Self::Top),
            5 => Some(Self::BottomLeft),
            6 => Some(Self::Bottom),
            _ => None,
        }
    }

    #[must_use]
    pub const fn quarters(self) -> (i8, i8) {
        match self {
            Self::Left => (-1, 0),
            Self::Centre => (0, 0),
            Self::TopLeft => (-1, -1),
            Self::Top => (0, -1),
            Self::BottomLeft => (-1, 1),
            Self::Bottom => (0, 1),
        }
    }
}

const FREE: u64 = 0;
const WRITING: u64 = 1;
const READY: u64 = 2;

pub trait Words {
    fn words(&self, start: usize, len: usize) -> Option<&[AtomicU64]>;
}

impl Words for [AtomicU64] {
    fn words(&self, start: usize, len: usize) -> Option<&[AtomicU64]> {
        self.get(start..start.checked_add(len)?)
    }
}

fn word<W: Words + ?Sized>(ring: &W, i: usize) -> Option<&AtomicU64> {
    ring.words(i, 1)?.first()
}

fn wide(n: usize) -> u64 {
    u64::try_from(n).unwrap_or(u64::MAX)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Geometry {
    width: u32,
    height: u32,
}

impl Geometry {
    #[must_use]
    pub const fn new(width: u32, height: u32) -> Option<Self> {
        if width == 0 || height == 0 || width > MAX_SIDE || height > MAX_SIDE {
            return None;
        }
        if width as u64 * height as u64 > MAX_PIXELS {
            return None;
        }
        Some(Self { width, height })
    }

    #[must_use]
    pub const fn width(self) -> u32 {
        self.width
    }

    #[must_use]
    pub const fn height(self) -> u32 {
        self.height
    }

    #[must_use]
    pub const fn frame_bytes(self) -> usize {
        let (w, h) = (self.width as usize, self.height as usize);
        w * h + 2 * w.div_ceil(2) * h.div_ceil(2)
    }

    #[must_use]
    pub const fn frame_words(self) -> usize {
        self.frame_bytes().div_ceil(8)
    }

    const fn slot_start(self, slot: usize) -> usize {
        HEADER_WORDS + slot * (SLOT_HEADER_WORDS + self.frame_words())
    }

    #[must_use]
    pub const fn frame_start(self, slot: usize) -> usize {
        self.slot_start(slot) + SLOT_HEADER_WORDS
    }

    #[must_use]
    pub const fn words(self) -> usize {
        self.slot_start(SLOTS)
    }

    #[must_use]
    pub const fn bytes(self) -> usize {
        self.words() * 8
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Window {
    pub first: i64,
    pub last: i64,
}

impl Window {
    const fn holds(self, stamp: i64) -> bool {
        self.first <= stamp && stamp <= self.last
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Frame {
    pub seq: u64,
    pub stamp: i64,
    pub duration: i64,
    pub chroma: ChromaLocation,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stamp {
    pub at: i64,
    pub duration: i64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Peek {
    pub due: Option<Due>,
    pub freed: bool,
    pub left: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Due {
    chosen: Found,
    up_to: [Option<Found>; SLOTS],
}

impl Due {
    #[must_use]
    pub const fn stamp(&self) -> i64 {
        self.chosen.stamp
    }

    #[must_use]
    pub const fn seq(&self) -> u64 {
        self.chosen.seq
    }

    #[must_use]
    pub const fn duration(&self) -> i64 {
        self.chosen.duration
    }

    #[must_use]
    pub const fn chroma(&self) -> ChromaLocation {
        self.chosen.chroma
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum Fault {
    #[error("the ring's section is smaller than its geometry")]
    Section,
    #[error("slot {slot}: unknown state {value}")]
    State { slot: u8, value: u64 },
    #[error("slot {slot}: names index {value}")]
    Index { slot: u8, value: u64 },
    #[error("slot {slot}: a frame of {value} bytes")]
    Size { slot: u8, value: u64 },
    #[error("slot {slot}: run {value}, not started")]
    Run { slot: u8, value: u64 },
    #[error("slot {slot}: sequence {value} out of order")]
    Sequence { slot: u8, value: u64 },
    #[error("slot {slot}: stamp {value} outside the run")]
    Stamp { slot: u8, value: i64 },
    #[error("slot {slot}: a duration of {value}")]
    Duration { slot: u8, value: u64 },
    #[error("slot {slot}: changed while it was read")]
    Changed { slot: u8 },
    #[error("slot {slot}: chroma location {value}")]
    Chroma { slot: u8, value: u64 },
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum Setup {
    #[error("the section holds fewer than the ring's {needs} words")]
    Section { needs: usize },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Found {
    slot: usize,
    seq: u64,
    run: u64,
    stamp: i64,
    duration: i64,
    chroma: ChromaLocation,
}

impl Found {
    fn index(&self) -> u8 {
        u8::try_from(self.slot).unwrap_or(u8::MAX)
    }
}

const COPY_WORDS: usize = 512;

#[derive(Clone, Copy)]
struct Plane {
    frame: usize,
    sink: usize,
    row: usize,
    pitch: usize,
}

#[derive(Clone, Copy)]
enum Pick {
    Due(i64),
    First,
}

#[derive(Debug)]
pub struct Reader {
    geometry: Geometry,
    run: u64,
    window: Window,
    taken: u64,
    freed: u64,
    last_stamp: Option<i64>,
    peeked: Option<Found>,
    fault: Option<Fault>,
}

impl Reader {
    pub fn new<W: Words + ?Sized>(
        ring: &W,
        geometry: Geometry,
        window: Window,
    ) -> Result<Self, Setup> {
        let needs = geometry.words();
        if ring.words(0, needs).is_none() {
            return Err(Setup::Section { needs });
        }
        let header = [
            (H_MAGIC, MAGIC),
            (H_VERSION, VERSION),
            (H_SLOTS, wide(SLOTS)),
            (H_WIDTH, u64::from(geometry.width)),
            (H_HEIGHT, u64::from(geometry.height)),
            (H_BYTES, wide(geometry.frame_bytes())),
            (WATERMARK_WORD, 0),
            (PROGRESS_WORD, 0),
            (STATE_WORD, 0),
            (H_RESERVED[0], 0),
            (H_RESERVED[1], 0),
        ];
        for (i, v) in header {
            if let Some(w) = word(ring, i) {
                w.store(v, Ordering::Relaxed);
            }
        }
        for slot in 0..SLOTS {
            if let Some(w) = word(ring, geometry.slot_start(slot) + S_STATE) {
                w.store(FREE, Ordering::Relaxed);
            }
        }
        fence(Ordering::Release);
        Ok(Self {
            geometry,
            run: 1,
            window,
            taken: 0,
            freed: 0,
            last_stamp: None,
            peeked: None,
            fault: None,
        })
    }

    #[must_use]
    pub fn geometry(&self) -> Geometry {
        self.geometry
    }

    #[must_use]
    pub fn run(&self) -> u64 {
        self.run
    }

    #[must_use]
    pub fn freed(&self) -> u64 {
        self.freed
    }

    #[must_use]
    pub fn fault(&self) -> Option<Fault> {
        self.fault
    }

    pub fn start_run(&mut self, window: Window) -> u64 {
        self.run = self.run.saturating_add(1);
        self.window = window;
        self.last_stamp = None;
        self.peeked = None;
        self.run
    }

    #[must_use]
    pub fn pitched_bytes(&self, pitch: [usize; 2]) -> usize {
        let [luma, chroma] = pitch;
        let h = self.geometry.height as usize;
        luma.saturating_mul(h)
            .saturating_add(chroma.saturating_mul(h.div_ceil(2)).saturating_mul(2))
    }

    pub fn peek<W: Words + ?Sized>(&mut self, ring: &W, due: i64) -> Result<Peek, Fault> {
        self.look_at(ring, Pick::Due(due))
    }

    pub fn peek_first<W: Words + ?Sized>(&mut self, ring: &W) -> Result<Peek, Fault> {
        self.look_at(ring, Pick::First)
    }

    fn look_at<W: Words + ?Sized>(&mut self, ring: &W, pick: Pick) -> Result<Peek, Fault> {
        if let Some(f) = self.fault {
            return Err(f);
        }
        let peeked = self.scan(ring, pick);
        match peeked {
            Ok(p) => self.peeked = p.due.map(|d| d.chosen),
            Err(f) => {
                self.peeked = None;
                self.fault = Some(f);
            }
        }
        peeked
    }

    pub fn take<W: Words + ?Sized>(
        &mut self,
        ring: &W,
        due: Due,
        pitch: [usize; 2],
        sink: &mut dyn FnMut(usize, &[u8]) -> bool,
    ) -> Result<Frame, Fault> {
        if let Some(f) = self.fault {
            return Err(f);
        }
        let taken = self.take_due(ring, &due, pitch, sink);
        if let Err(f) = taken {
            self.fault = Some(f);
        }
        taken
    }

    fn take_due<W: Words + ?Sized>(
        &mut self,
        ring: &W,
        due: &Due,
        pitch: [usize; 2],
        sink: &mut dyn FnMut(usize, &[u8]) -> bool,
    ) -> Result<Frame, Fault> {
        let c = &due.chosen;
        if self.peeked.take() != Some(*c) {
            return Err(Fault::Changed { slot: c.index() });
        }
        self.copy(ring, c, pitch, sink)?;
        for a in due.up_to.iter().flatten() {
            self.free(ring, a)?;
        }
        self.last_stamp = Some(c.stamp);
        Ok(Frame {
            seq: c.seq,
            stamp: c.stamp,
            duration: c.duration,
            chroma: c.chroma,
        })
    }

    fn scan<W: Words + ?Sized>(&mut self, ring: &W, pick: Pick) -> Result<Peek, Fault> {
        let committed = word(ring, WATERMARK_WORD)
            .ok_or(Fault::Section)?
            .load(Ordering::Acquire);
        let mut found = [None; SLOTS];
        for (slot, f) in found.iter_mut().enumerate() {
            *f = self.look(ring, slot)?;
        }
        let mut seen = found.iter().flatten();
        while let Some(a) = seen.next() {
            let shared = seen.clone().any(|b| b.seq == a.seq);
            if a.seq <= self.taken || shared {
                return Err(Fault::Sequence {
                    slot: a.index(),
                    value: a.seq,
                });
            }
        }
        let run = self.run;
        let current = || found.iter().flatten().filter(move |a| a.run == run);
        for a in current() {
            if !self.window.holds(a.stamp) {
                return Err(Fault::Stamp {
                    slot: a.index(),
                    value: a.stamp,
                });
            }
            let after_taken = self.last_stamp.is_none_or(|s| a.stamp > s);
            let rises = current().all(|b| b.seq <= a.seq || b.stamp > a.stamp);
            if !after_taken || !rises {
                return Err(Fault::Sequence {
                    slot: a.index(),
                    value: a.seq,
                });
            }
        }
        let mut freed = false;
        for a in found
            .iter()
            .flatten()
            .filter(|a| a.run < run && a.seq <= committed)
        {
            self.free(ring, a)?;
            freed = true;
        }
        let published = current().filter(|a| a.seq <= committed);
        let chosen = match pick {
            Pick::Due(due) => published.filter(|a| a.stamp <= due).max_by_key(|a| a.seq),
            Pick::First => published.min_by_key(|a| a.seq),
        };
        let after = chosen.map_or(0, |c| c.seq);
        let left = current().any(|a| a.seq <= committed && a.seq > after);
        let due = chosen.copied().map(|chosen| {
            let mut up_to = [None; SLOTS];
            for (u, a) in up_to.iter_mut().zip(&found) {
                *u = a.filter(|a| a.run == run && a.seq <= chosen.seq);
            }
            Due { chosen, up_to }
        });
        Ok(Peek { due, freed, left })
    }

    fn look<W: Words + ?Sized>(&self, ring: &W, slot: usize) -> Result<Option<Found>, Fault> {
        let base = self.geometry.slot_start(slot);
        let load = |i: usize| {
            word(ring, base + i)
                .map(|w| w.load(Ordering::Relaxed))
                .ok_or(Fault::Section)
        };
        let state = word(ring, base + S_STATE)
            .ok_or(Fault::Section)?
            .load(Ordering::Acquire);
        let index = u8::try_from(slot).unwrap_or(u8::MAX);
        match state {
            FREE | WRITING => return Ok(None),
            READY => {}
            value => return Err(Fault::State { slot: index, value }),
        }
        let value = load(S_INDEX)?;
        if value != wide(slot) {
            return Err(Fault::Index { slot: index, value });
        }
        let value = load(S_BYTES)?;
        if value != wide(self.geometry.frame_bytes()) {
            return Err(Fault::Size { slot: index, value });
        }
        let run = load(S_RUN)?;
        if run == 0 || run > self.run {
            return Err(Fault::Run {
                slot: index,
                value: run,
            });
        }
        let stamp = load(S_STAMP)?.cast_signed();
        let value = load(S_DURATION)?;
        let duration = value.cast_signed();
        if !(1..=MAX_FRAME_US).contains(&duration) || stamp.checked_add(duration).is_none() {
            return Err(Fault::Duration { slot: index, value });
        }
        let value = load(S_CHROMA)?;
        let chroma = ChromaLocation::of(value).ok_or(Fault::Chroma { slot: index, value })?;
        Ok(Some(Found {
            slot,
            seq: load(S_SEQ)?,
            run,
            stamp,
            duration,
            chroma,
        }))
    }

    fn copy<W: Words + ?Sized>(
        &self,
        ring: &W,
        c: &Found,
        pitch: [usize; 2],
        sink: &mut dyn FnMut(usize, &[u8]) -> bool,
    ) -> Result<(), Fault> {
        let (w, h) = (self.geometry.width as usize, self.geometry.height as usize);
        let (cw, ch) = (w.div_ceil(2), h.div_ceil(2));
        let [luma, chroma] = pitch;
        if luma < w || chroma < cw {
            return Err(Fault::Section);
        }
        let u = luma.checked_mul(h).ok_or(Fault::Section)?;
        let plane = chroma.checked_mul(ch).ok_or(Fault::Section)?;
        let v = u.checked_add(plane).ok_or(Fault::Section)?;
        v.checked_add(plane).ok_or(Fault::Section)?;
        let planes = [
            Plane {
                frame: 0,
                sink: 0,
                row: w,
                pitch: luma,
            },
            Plane {
                frame: w * h,
                sink: u,
                row: cw,
                pitch: chroma,
            },
            Plane {
                frame: w * h + cw * ch,
                sink: v,
                row: cw,
                pitch: chroma,
            },
        ];
        let total = self.geometry.frame_bytes();
        let mut buffer = [[0_u8; 8]; COPY_WORDS];
        let mut at = self.geometry.frame_start(c.slot);
        let mut left = self.geometry.frame_words();
        let mut done = 0;
        while left > 0 {
            let len = left.min(CHUNK_WORDS);
            let src = ring.words(at, len).ok_or(Fault::Section)?;
            if src.len() != len {
                return Err(Fault::Section);
            }
            for words in src.chunks(COPY_WORDS) {
                for (d, s) in buffer.iter_mut().zip(words) {
                    *d = s.load(Ordering::Relaxed).to_le_bytes();
                }
                let n = (words.len() * 8).min(total - done);
                let bytes = buffer.as_flattened().get(..n).ok_or(Fault::Section)?;
                scatter(&planes, done, bytes, sink)?;
                done += n;
            }
            at += len;
            left -= len;
        }
        fence(Ordering::Acquire);
        let base = self.geometry.slot_start(c.slot);
        let load = |i: usize| word(ring, base + i).map(|w| w.load(Ordering::Relaxed));
        let same = load(S_STATE) == Some(READY)
            && load(S_SEQ) == Some(c.seq)
            && load(S_RUN) == Some(c.run)
            && load(S_STAMP) == Some(c.stamp.cast_unsigned())
            && load(S_DURATION) == Some(c.duration.cast_unsigned())
            && load(S_CHROMA) == Some(c.chroma.word())
            && load(S_INDEX) == Some(wide(c.slot))
            && load(S_BYTES) == Some(wide(self.geometry.frame_bytes()));
        if same {
            Ok(())
        } else {
            Err(Fault::Changed { slot: c.index() })
        }
    }

    fn free<W: Words + ?Sized>(&mut self, ring: &W, a: &Found) -> Result<(), Fault> {
        word(ring, self.geometry.slot_start(a.slot) + S_STATE)
            .ok_or(Fault::Section)?
            .store(FREE, Ordering::Release);
        self.taken = self.taken.max(a.seq);
        self.freed = self.freed.saturating_add(1);
        Ok(())
    }
}

fn scatter(
    planes: &[Plane; 3],
    from: usize,
    bytes: &[u8],
    sink: &mut dyn FnMut(usize, &[u8]) -> bool,
) -> Result<(), Fault> {
    let mut rest = bytes;
    let mut b = from;
    while !rest.is_empty() {
        let p = planes
            .iter()
            .rev()
            .find(|p| p.frame <= b)
            .ok_or(Fault::Section)?;
        let i = b - p.frame;
        let (row, x) = (i / p.row, i % p.row);
        let (run, after) = rest.split_at(rest.len().min(p.row - x));
        if !sink(p.sink + row * p.pitch + x, run) {
            return Err(Fault::Section);
        }
        b += run.len();
        rest = after;
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum Refused {
    #[error("not a frame ring of version {VERSION}")]
    Layout,
    #[error("a frame ring of no valid geometry")]
    Geometry,
    #[error("a section smaller than its ring")]
    Section,
    #[error("a frame of {0} bytes for this ring")]
    Frame(usize),
}

#[derive(Debug, PartialEq, Eq)]
pub struct Slot(usize);

impl Slot {
    #[must_use]
    pub fn index(&self) -> usize {
        self.0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Writer {
    geometry: Geometry,
}

impl Writer {
    pub fn attach<W: Words + ?Sized>(ring: &W) -> Result<Self, Refused> {
        let load = |i: usize| {
            word(ring, i)
                .map(|w| w.load(Ordering::Acquire))
                .ok_or(Refused::Section)
        };
        if load(H_MAGIC)? != MAGIC || load(H_VERSION)? != VERSION {
            return Err(Refused::Layout);
        }
        let side = |i| load(i).map(|v| u32::try_from(v).unwrap_or(0));
        let geometry = Geometry::new(side(H_WIDTH)?, side(H_HEIGHT)?).ok_or(Refused::Geometry)?;
        if load(H_SLOTS)? != wide(SLOTS) || load(H_BYTES)? != wide(geometry.frame_bytes()) {
            return Err(Refused::Geometry);
        }
        if ring.words(0, geometry.words()).is_none() {
            return Err(Refused::Section);
        }
        Ok(Self { geometry })
    }

    #[must_use]
    pub fn geometry(self) -> Geometry {
        self.geometry
    }

    pub fn progress<W: Words + ?Sized>(self, ring: &W) {
        if let Some(w) = word(ring, PROGRESS_WORD) {
            w.fetch_add(1, Ordering::Release);
        }
    }

    pub fn state<W: Words + ?Sized>(self, ring: &W, state: State) {
        if let Some(w) = word(ring, STATE_WORD) {
            w.store(state.word(), Ordering::Release);
        }
    }

    #[must_use]
    pub fn claim<W: Words + ?Sized>(self, ring: &W) -> Option<Slot> {
        (0..SLOTS).find_map(|slot| {
            let state = word(ring, self.geometry.slot_start(slot) + S_STATE)?;
            (state.load(Ordering::Acquire) == FREE).then(|| {
                state.store(WRITING, Ordering::Relaxed);
                Slot(slot)
            })
        })
    }

    #[expect(clippy::too_many_arguments, reason = "each a word the slot holds")]
    pub fn publish<W: Words + ?Sized>(
        self,
        ring: &W,
        slot: Slot,
        frame: &[u8],
        seq: u64,
        run: u64,
        stamp: Stamp,
        chroma: ChromaLocation,
    ) -> Result<(), Refused> {
        if frame.len() != self.geometry.frame_bytes() {
            return Err(Refused::Frame(frame.len()));
        }
        let mut at = self.geometry.frame_start(slot.0);
        for bytes in frame.chunks(CHUNK_WORDS * 8) {
            let dst = ring
                .words(at, bytes.len().div_ceil(8))
                .ok_or(Refused::Section)?;
            let (whole, rest) = bytes.as_chunks::<8>();
            for (d, b) in dst.iter().zip(whole) {
                d.store(u64::from_le_bytes(*b), Ordering::Relaxed);
            }
            if let Some(d) = dst.get(whole.len())
                && !rest.is_empty()
            {
                let mut le = [0; 8];
                for (l, b) in le.iter_mut().zip(rest) {
                    *l = *b;
                }
                d.store(u64::from_le_bytes(le), Ordering::Relaxed);
            }
            at += dst.len();
        }
        let base = self.geometry.slot_start(slot.0);
        let fields = [
            (S_SEQ, seq),
            (S_RUN, run),
            (S_STAMP, stamp.at.cast_unsigned()),
            (S_INDEX, wide(slot.0)),
            (S_BYTES, wide(frame.len())),
            (S_DURATION, stamp.duration.cast_unsigned()),
            (S_CHROMA, chroma.word()),
        ];
        for (i, v) in fields {
            word(ring, base + i)
                .ok_or(Refused::Section)?
                .store(v, Ordering::Relaxed);
        }
        word(ring, base + S_STATE)
            .ok_or(Refused::Section)?
            .store(READY, Ordering::Release);
        word(ring, WATERMARK_WORD)
            .ok_or(Refused::Section)?
            .fetch_max(seq, Ordering::Release);
        Ok(())
    }
}
