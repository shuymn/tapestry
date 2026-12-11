//! The barrier waits before the VM is dropped, so while a destruction is
//! held the VM is still open (`lua_close` has not run).

use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Condvar, Mutex, PoisonError};

static LIVE: AtomicUsize = AtomicUsize::new(0);
static STEPS: AtomicU64 = AtomicU64::new(0);
static PASSES: AtomicU64 = AtomicU64::new(0);

static BARRIER: Mutex<Barrier> = Mutex::new(Barrier {
    held: false,
    waiting: 0,
});
static RELEASED: Condvar = Condvar::new();

struct Barrier {
    held: bool,
    waiting: usize,
}

#[must_use]
pub fn live() -> usize {
    LIVE.load(Ordering::SeqCst)
}

#[must_use]
pub fn passes() -> u64 {
    PASSES.load(Ordering::SeqCst)
}

thread_local! {
    static THREAD_PASSES: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

#[must_use]
pub fn thread_passes() -> u64 {
    THREAD_PASSES.with(std::cell::Cell::get)
}

#[must_use]
pub fn steps() -> u64 {
    STEPS.load(Ordering::SeqCst)
}

pub fn hold() {
    BARRIER.lock().unwrap_or_else(PoisonError::into_inner).held = true;
}

pub fn release() {
    BARRIER.lock().unwrap_or_else(PoisonError::into_inner).held = false;
    RELEASED.notify_all();
}

#[must_use]
pub fn waiting() -> usize {
    BARRIER
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .waiting
}

#[cfg(test)]
thread_local! {
    static THREAD_LIVE: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
pub(super) fn thread_live() -> usize {
    THREAD_LIVE.with(std::cell::Cell::get)
}

pub(super) fn opened() -> Open {
    LIVE.fetch_add(1, Ordering::SeqCst);
    PASSES.fetch_add(1, Ordering::SeqCst);
    THREAD_PASSES.with(|n| n.set(n.get() + 1));
    #[cfg(test)]
    THREAD_LIVE.with(|n| n.set(n.get() + 1));
    Open
}

pub(crate) struct Open;

impl Drop for Open {
    fn drop(&mut self) {
        LIVE.fetch_sub(1, Ordering::SeqCst);
        #[cfg(test)]
        THREAD_LIVE.with(|n| n.set(n.get() - 1));
    }
}

thread_local! {
    static PANIC_HOST: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

pub fn panic_next_host_call() {
    PANIC_HOST.with(|p| p.set(true));
}

pub(super) fn host_call() {
    assert!(
        !PANIC_HOST.with(|p| p.replace(false)),
        "an injected host panic"
    );
}

thread_local! {
    static PANIC_HOLDING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

pub fn panic_holding_context() {
    PANIC_HOLDING.with(|p| p.set(true));
}

pub(super) fn holding_context() {
    assert!(
        !PANIC_HOLDING.with(|p| p.replace(false)),
        "an injected panic holding the context"
    );
}

pub(super) fn step() {
    STEPS.fetch_add(1, Ordering::SeqCst);
}

pub(super) fn closing() {
    let mut b = BARRIER.lock().unwrap_or_else(PoisonError::into_inner);
    b.waiting += 1;
    while b.held {
        b = RELEASED.wait(b).unwrap_or_else(PoisonError::into_inner);
    }
    b.waiting -= 1;
}
