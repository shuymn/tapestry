use std::cell::Cell;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use crate::image::decode::SITE;

pub mod site {
    pub const READ: u8 = 0;
    pub const BAND: u8 = 1;
    pub const TRAILING: u8 = 2;
    pub const MIP: u8 = 3;
    pub const PAGE: u8 = 4;
    pub const DECODED: u8 = 5;
    pub const FITTED: u8 = 6;
    pub const PLAN_RECTS: u8 = 7;
    pub const PLAN_SORT: u8 = 8;
    pub const PLAN_SCAN: u8 = 9;
    pub const PLAN_SIDE: u8 = 10;
    pub const PLAN_PLACE: u8 = 11;
    pub const PLAN_RECT_WORK: u8 = 12;
    pub const PLAN_PLACE_WORK: u8 = 13;
    pub const PLAN_END: u8 = 14;
    pub const UNION_WORK: u8 = 15;
    pub const CALLER: u8 = 16;
}

pub mod kind {
    pub const METADATA: u8 = 0;
    pub const WHOLE_DECODE: u8 = 1;
    pub const BLIT: u8 = 2;
    pub const HELD: u8 = 3;
    pub const BINDING: u8 = 4;
    pub const COUNT: u8 = 5;
}

thread_local! {
    static KINDS: Cell<u32> = const { Cell::new(0) };
}

pub(crate) static PACKINGS: AtomicU64 = AtomicU64::new(0);

pub type Hook = Arc<dyn Fn() + Send + Sync>;

static HOOKED: AtomicBool = AtomicBool::new(false);
static WORK_HOOK: Mutex<Option<Hook>> = Mutex::new(None);
static DECODE_HOOK: Mutex<Option<Hook>> = Mutex::new(None);

#[must_use]
pub fn last_site() -> Option<u8> {
    SITE.with(|s| s.get().map(crate::image::decode::Site::code))
}

#[must_use]
pub fn take_kinds() -> u32 {
    KINDS.with(|k| k.replace(0))
}

#[must_use]
pub fn packings() -> u64 {
    PACKINGS.load(Ordering::Relaxed)
}

pub fn set_work_hook(hook: Option<Hook>) {
    set(&WORK_HOOK, hook);
}

pub fn set_decode_hook(hook: Option<Hook>) {
    set(&DECODE_HOOK, hook);
}

fn set(slot: &Mutex<Option<Hook>>, hook: Option<Hook>) {
    *slot.lock().unwrap_or_else(PoisonError::into_inner) = hook;
    let any = [&WORK_HOOK, &DECODE_HOOK]
        .iter()
        .any(|s| s.lock().unwrap_or_else(PoisonError::into_inner).is_some());
    HOOKED.store(any, Ordering::Relaxed);
}

fn call(slot: &Mutex<Option<Hook>>) {
    if !HOOKED.load(Ordering::Relaxed) {
        return;
    }
    let hook = slot.lock().unwrap_or_else(PoisonError::into_inner).clone();
    if let Some(hook) = hook {
        hook();
    }
}

pub(crate) fn note(kind: u8) {
    KINDS.with(|k| k.set(k.get() | 1 << kind));
}

pub(crate) fn work_unit() {
    call(&WORK_HOOK);
}

pub(crate) fn whole_decode() {
    note(kind::WHOLE_DECODE);
    call(&DECODE_HOOK);
}
