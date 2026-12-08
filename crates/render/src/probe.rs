//! wgpu frees an array at the device's next maintenance (a submit) after
//! its last handle drops, so a reading right after a drop may show it held.

#![deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]

use std::cell::Cell;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU8, AtomicU32, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use windows::Win32::Graphics::Dxgi::{
    DXGI_MEMORY_SEGMENT_GROUP, DXGI_MEMORY_SEGMENT_GROUP_LOCAL,
    DXGI_MEMORY_SEGMENT_GROUP_NON_LOCAL, DXGI_QUERY_VIDEO_MEMORY_INFO, IDXGIAdapter3,
};

static SINK: OnceLock<fn(&'static str, i64)> = OnceLock::new();
static CALLER: AtomicU8 = AtomicU8::new(OTHER);
static FRAME: AtomicBool = AtomicBool::new(false);
static DXGI: OnceLock<IDXGIAdapter3> = OnceLock::new();
static IN_PLAY: AtomicBool = AtomicBool::new(false);
pub(crate) static CREATE_US: AtomicI64 = AtomicI64::new(-1);
pub(crate) static WRITE_US: AtomicI64 = AtomicI64::new(-1);
pub(crate) static POP_US: AtomicI64 = AtomicI64::new(-1);
pub(crate) static POST: AtomicU32 = AtomicU32::new(0);
static FIRST_USE: AtomicU64 = AtomicU64::new(0);
static FIRST_USE_CALLER: AtomicU8 = AtomicU8::new(OTHER);

pub const OTHER: u8 = 0;
pub const SELECT: u8 = 1;
pub const RESULT: u8 = 2;
pub const ATTEMPT: u8 = 3;
pub const SELECT_SKIN: u8 = 4;
pub const LOADING: u8 = 5;

pub fn set_sink(f: fn(&'static str, i64)) {
    let _ = SINK.set(f);
}

pub fn on() -> bool {
    SINK.get().is_some()
}

pub fn mark(tag: &'static str, v: i64) {
    if let Some(f) = SINK.get() {
        own(|| f(tag, v));
    }
}

thread_local! {
    static OWN: Cell<Duration> = const { Cell::new(Duration::ZERO) };
    static IN_OWN: Cell<bool> = const { Cell::new(false) };
}

pub fn own<R>(f: impl FnOnce() -> R) -> R {
    if IN_OWN.with(|c| c.replace(true)) {
        return f();
    }
    let t = Instant::now();
    let r = f();
    let took = t.elapsed();
    OWN.with(|c| c.set(c.get().saturating_add(took)));
    IN_OWN.with(|c| c.set(false));
    r
}

pub fn own_time() -> Duration {
    if on() {
        OWN.with(Cell::get)
    } else {
        Duration::ZERO
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Span {
    at: Option<Instant>,
    own: Duration,
}

impl Span {
    pub fn start() -> Self {
        if on() {
            Self::at(Instant::now())
        } else {
            Self {
                at: None,
                own: Duration::ZERO,
            }
        }
    }

    pub fn at(at: Instant) -> Self {
        Self {
            at: Some(at),
            own: own_time(),
        }
    }

    pub fn elapsed(&self) -> Duration {
        self.at.map_or(Duration::ZERO, |at| {
            at.elapsed()
                .saturating_sub(own_time().saturating_sub(self.own))
        })
    }

    pub fn own_since(&self) -> Duration {
        own_time().saturating_sub(self.own)
    }

    pub fn own_before(&self, base: Duration) -> Duration {
        self.own.saturating_sub(base)
    }

    pub fn until(&self, to: Self) -> Duration {
        match (self.at, to.at) {
            (Some(from), Some(at)) => at
                .saturating_duration_since(from)
                .saturating_sub(to.own.saturating_sub(self.own)),
            _ => Duration::ZERO,
        }
    }
}

pub fn set_caller(c: u8) -> u8 {
    CALLER.swap(c, Ordering::Relaxed)
}

pub(crate) fn caller() -> u8 {
    CALLER.load(Ordering::Relaxed)
}

pub fn arm_frame(on: bool) {
    FRAME.store(on, Ordering::Relaxed);
}

pub(crate) fn frame_armed() -> bool {
    FRAME.load(Ordering::Relaxed)
}

pub(crate) fn us(d: std::time::Duration) -> i64 {
    i64::try_from(d.as_micros()).unwrap_or(i64::MAX)
}

macro_rules! cmark {
    ($fam:literal, $fig:literal, $v:expr) => {{
        let v: i64 = $v;
        let tag: &'static str = match $crate::probe::caller() {
            $crate::probe::SELECT => concat!($fam, ":select:", $fig),
            $crate::probe::RESULT => concat!($fam, ":result:", $fig),
            $crate::probe::ATTEMPT => concat!($fam, ":attempt:", $fig),
            $crate::probe::SELECT_SKIN => concat!($fam, ":selskin:", $fig),
            $crate::probe::LOADING => concat!($fam, ":loading:", $fig),
            _ => concat!($fam, ":other:", $fig),
        };
        $crate::probe::mark(tag, v);
    }};
}
pub(crate) use cmark;

pub(crate) fn set_dxgi(a: IDXGIAdapter3) {
    let _ = DXGI.set(a);
}

fn vram(g: DXGI_MEMORY_SEGMENT_GROUP) -> i64 {
    let mut i = DXGI_QUERY_VIDEO_MEMORY_INFO::default();
    DXGI.get()
        // SAFETY: a plain query of the adapter's memory use into a local.
        .and_then(|a| unsafe { a.QueryVideoMemoryInfo(0, g, &mut i) }.ok())
        .map_or(-1, |()| i64::try_from(i.CurrentUsage).unwrap_or(-1))
}

/// In play the probe reads no memory and arms no completion callback:
/// both allocate inside wgpu.
pub fn set_in_play(on: bool) {
    IN_PLAY.store(on, Ordering::Relaxed);
}

pub(crate) fn in_play() -> bool {
    IN_PLAY.load(Ordering::Relaxed)
}

pub fn count_down(n: &AtomicU32) -> bool {
    let mut v = n.load(Ordering::Relaxed);
    while v > 0 {
        match n.compare_exchange_weak(v, v - 1, Ordering::Relaxed, Ordering::Relaxed) {
            Ok(_) => return true,
            Err(now) => v = now,
        }
    }
    false
}

/// The allocator's report allocates inside wgpu.
pub(crate) fn mem(d: &wgpu::Device, l: &'static str, n: &'static str, r: &'static str) {
    if !on() {
        return;
    }
    own(|| read_mem(d, l, n, r));
}

fn read_mem(d: &wgpu::Device, l: &'static str, n: &'static str, r: &'static str) {
    if in_play() {
        mark(l, -2);
        mark(n, -2);
        mark(r, -2);
        return;
    }
    mark(l, vram(DXGI_MEMORY_SEGMENT_GROUP_LOCAL));
    mark(n, vram(DXGI_MEMORY_SEGMENT_GROUP_NON_LOCAL));
    mark(
        r,
        d.generate_allocator_report()
            .map_or(-1, |x| i64::try_from(x.total_reserved_bytes).unwrap_or(-1)),
    );
}

pub(crate) fn chart_image(
    index: usize,
    bytes: impl FnOnce() -> usize,
    written: Span,
    waiting: Span,
) {
    if !on() {
        return;
    }
    let wait = waiting.elapsed();
    let write = written.until(waiting);
    let bytes = own(bytes);
    cmark!("ci", "image", i64::try_from(index).unwrap_or(-1));
    cmark!("ci", "bytes", i64::try_from(bytes).unwrap_or(-1));
    cmark!("ci", "write_us", us(write));
    cmark!("ci", "wait_us", us(wait));
}

pub fn arm_post(frames: u32) {
    if on() {
        POST.fetch_max(frames, Ordering::Relaxed);
    }
}

pub fn post_left() -> u32 {
    POST.load(Ordering::Relaxed)
}

pub fn await_first_use(key: u64) {
    own(|| {
        let replaced = FIRST_USE.swap(key, Ordering::Relaxed);
        let was = FIRST_USE_CALLER.swap(caller(), Ordering::Relaxed);
        if replaced != 0 {
            mark("fu:superseded", i64::from(was));
        }
    });
}

pub fn discard_first_use(key: u64) {
    own(|| {
        if FIRST_USE
            .compare_exchange(key, 0, Ordering::Relaxed, Ordering::Relaxed)
            .is_ok()
        {
            mark(
                "fu:discarded",
                i64::from(FIRST_USE_CALLER.load(Ordering::Relaxed)),
            );
        }
    });
}

pub fn first_use(key: u64) -> Option<u8> {
    own(|| {
        (key != 0 && FIRST_USE.load(Ordering::Relaxed) == key)
            .then(|| FIRST_USE_CALLER.load(Ordering::Relaxed))
    })
}

pub fn end_first_use(key: u64) {
    let _ = FIRST_USE.compare_exchange(key, 0, Ordering::Relaxed, Ordering::Relaxed);
}

pub(crate) fn array_key(b: &wgpu::Texture) -> u64 {
    use std::hash::{Hash as _, Hasher as _};
    own(|| {
        let mut h = std::collections::hash_map::DefaultHasher::new();
        b.hash(&mut h);
        h.finish().max(1)
    })
}

pub(crate) static STEPS: AtomicU64 = AtomicU64::new(0);

pub fn steps() -> u64 {
    STEPS.load(Ordering::Relaxed)
}

pub const PASS_OTHER: u8 = 0;
pub const PASS_HELD: u8 = 1;
pub const PASS_PRESENTING: u8 = 2;
pub const PASS_BETWEEN: u8 = 3;

static PASS: AtomicU8 = AtomicU8::new(PASS_OTHER);
static GPU_WAITS: AtomicU8 = AtomicU8::new(0);
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GpuWait {
    pub pass: u8,
    pub elapsed_us: u64,
    pub bound_us: Option<u64>,
}

static GPU_WAIT_LOG: std::sync::Mutex<Vec<GpuWait>> = std::sync::Mutex::new(Vec::new());
const GPU_WAIT_ROOM: usize = 65_536;

pub fn set_pass(kind: u8) {
    PASS.store(kind, Ordering::Relaxed);
}

pub fn count_gpu_waits(scope: Option<bool>) {
    let mut log = GPU_WAIT_LOG
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    log.clear();
    log.reserve(GPU_WAIT_ROOM);
    GPU_WAITS.store(
        match scope {
            None => 0,
            Some(false) => 1,
            Some(true) => 2,
        },
        Ordering::SeqCst,
    );
}

pub fn gpu_waits() -> Vec<GpuWait> {
    GPU_WAIT_LOG
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone()
}

pub(crate) fn gpu_wait(took: Duration, bound: Option<Duration>, pacing: bool) {
    let scope = GPU_WAITS.load(Ordering::Relaxed);
    if scope == 0 || (pacing && scope < 2) {
        return;
    }
    let mut log = GPU_WAIT_LOG
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let us = |d: Duration| u64::try_from(d.as_micros()).unwrap_or(u64::MAX);
    if log.len() < log.capacity() {
        log.push(GpuWait {
            pass: PASS.load(Ordering::Relaxed),
            elapsed_us: us(took),
            bound_us: bound.map(us),
        });
    }
}
