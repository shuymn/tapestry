#![allow(dead_code)]

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

pub struct Counting;

static ALLOCS: AtomicU64 = AtomicU64::new(0);
static FREES: AtomicU64 = AtomicU64::new(0);
static WATCH_ALL: AtomicBool = AtomicBool::new(false);
static LARGEST: AtomicU64 = AtomicU64::new(0);

thread_local! {
    static TRACK: Cell<bool> = const { Cell::new(false) };
    static LIVE: Cell<i64> = const { Cell::new(0) };
    static PEAK: Cell<i64> = const { Cell::new(0) };
    static TOTAL: Cell<u64> = const { Cell::new(0) };
}

pub fn track(on: bool) {
    TRACK.set(on);
}

pub fn allocations() -> u64 {
    ALLOCS.load(Ordering::Relaxed)
}

pub fn frees() -> u64 {
    FREES.load(Ordering::Relaxed)
}

pub fn reset_peak() {
    PEAK.set(LIVE.get());
}

pub fn peak_bytes(since: i64) -> u64 {
    u64::try_from(PEAK.get() - since).unwrap_or(0)
}

pub fn allocated_bytes() -> u64 {
    TOTAL.get()
}

pub fn live_bytes() -> i64 {
    LIVE.get()
}

pub fn watch_all(on: bool) {
    LARGEST.store(0, Ordering::Relaxed);
    WATCH_ALL.store(on, Ordering::Relaxed);
}

pub fn largest() -> u64 {
    LARGEST.load(Ordering::Relaxed)
}

pub fn self_check() {
    let (allocated, freed) = (allocations(), frees());
    drop(std::hint::black_box(vec![1u8; 8]));
    assert_eq!(
        allocations() - allocated,
        1,
        "the allocation was not counted"
    );
    assert_eq!(frees() - freed, 1, "the free was not counted");
    ALLOCS.fetch_sub(1, Ordering::Relaxed);
    FREES.fetch_sub(1, Ordering::Relaxed);
}

fn note(size: usize) {
    if WATCH_ALL.load(Ordering::Relaxed) {
        LARGEST.fetch_max(size as u64, Ordering::Relaxed);
    }
    if TRACK.try_with(Cell::get).unwrap_or(false) {
        ALLOCS.fetch_add(1, Ordering::Relaxed);
        let _ = TOTAL.try_with(|total| total.set(total.get() + size as u64));
        let _ = LIVE.try_with(|live| {
            let now = live.get() + size as i64;
            live.set(now);
            let _ = PEAK.try_with(|peak| peak.set(peak.get().max(now)));
        });
    }
}

fn freed(size: usize) {
    if TRACK.try_with(Cell::get).unwrap_or(false) {
        let _ = LIVE.try_with(|live| live.set(live.get() - size as i64));
    }
}

// SAFETY: delegates to `System`; only adds counters, which never allocate.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        note(layout.size());
        // SAFETY: same contract as the caller's.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        if TRACK.try_with(Cell::get).unwrap_or(false) {
            FREES.fetch_add(1, Ordering::Relaxed);
        }
        freed(layout.size());
        // SAFETY: same contract as the caller's.
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        note(new_size);
        freed(layout.size());
        // SAFETY: same contract as the caller's.
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}
