#![deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]

use std::cell::{Cell, RefCell};

use bms_model::TimeUs;

use super::{Fail, Val};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Skip {
    After,
    Gate,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Converted {
    Bool(bool),
    Int(i32, bool),
    Float(u32, bool),
    Long(Option<i64>),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Event {
    Ran {
        k: u16,
        result: Result<Val, Fail>,
        conv: Converted,
    },
    Timer {
        k: u16,
        on: bool,
        start: Option<i64>,
        elapsed_us: Option<i64>,
        installed: Option<TimeUs>,
    },
    Skipped {
        k: u16,
        why: Skip,
    },
    Sampled {
        slot: usize,
        age_us: i64,
    },
}

thread_local! {
    static ARMED: Cell<bool> = const { Cell::new(false) };
    static EVENTS: RefCell<Vec<Event>> = const { RefCell::new(Vec::new()) };
}

pub fn arm() {
    ARMED.with(|a| a.set(true));
}

pub fn disarm() {
    ARMED.with(|a| a.set(false));
    let _ = take();
}

#[must_use]
pub fn take() -> Vec<Event> {
    EVENTS.with(|e| {
        e.try_borrow_mut()
            .map(|mut v| std::mem::take(&mut *v))
            .unwrap_or_default()
    })
}

pub(crate) fn record(event: impl FnOnce() -> Event) {
    if ARMED.with(Cell::get) {
        EVENTS.with(|e| {
            if let Ok(mut v) = e.try_borrow_mut() {
                v.push(event());
            }
        });
    }
}
