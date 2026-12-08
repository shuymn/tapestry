//! What a play reserves right after recording opens, before it is handed
//! to audio and the screen, measured: the bytes the
//! constructors allocate for the logic step and the live play's buffers match
//! [`Reservation`], the recording policy's account (design.md "Recording
//! Capacity").
//!
//! A global allocator sums the bytes allocated on threads that opted in;
//! this file holds a single test. It runs in the dev profile only: it
//! measures a buffer that is built and dropped unread, which an optimized
//! build may leave out.

mod common;

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::sync::atomic::{AtomicUsize, Ordering};

use bms_model::{ChartBuilder, ChartProfile, ChartSummary, TimeUs};
use common::{MS, device, lane};
use eval::{InputStart, JudgeEvent};
use game::{
    JUDGE_BIN_COPIES, JudgeBins, Logic, LogicConfig, Reservation, SMALL_PARTS_BYTES,
    TABLE_BYTES_PER_OBJECT, VIEW_NOTE_COPIES, audio_link_at,
};
use input::source_queue;

struct Summing;

static BYTES: AtomicUsize = AtomicUsize::new(0);

thread_local! {
    static TRACK: Cell<bool> = const { Cell::new(false) };
}

fn add(n: usize) {
    if TRACK.try_with(Cell::get).unwrap_or(false) {
        BYTES.fetch_add(n, Ordering::Relaxed);
    }
}

// SAFETY: delegates to `System`; only adds to a counter, which never
// allocates.
unsafe impl GlobalAlloc for Summing {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        add(layout.size());
        // SAFETY: same contract as the caller.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: same contract as the caller.
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        add(new_size);
        // SAFETY: same contract as the caller.
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static GLOBAL: Summing = Summing;

#[test]
fn reservation_matches_what_a_play_allocates() {
    // 300 taps, 40 long notes and 25 mines, over three sources.
    let mut b = ChartBuilder::new(150_000);
    for i in 0..300 {
        let l = lane(u8::try_from(i % 6).unwrap() + 1);
        b = b.tap(l, TimeUs(1_000 * MS + i * 37 * MS));
    }
    for i in 0..40 {
        let t = 2_000 * MS + i * 300 * MS;
        b = b.long(lane(0), TimeUs(t), TimeUs(t + 100 * MS));
    }
    for i in 0..25 {
        b = b.mine(lane(7), TimeUs(1_017 * MS + i * 401 * MS), 3);
    }
    let mut chart = b.build().unwrap();
    chart.meta.length = ChartSummary::of(&chart).length;
    let profile = ChartProfile::of(&chart, &[]);
    let objects: usize = chart.lanes.iter().map(Vec::len).sum();
    let rule = rules::tapestry();
    let dev = device(&[0, 0, 0]);
    let effects = 1_000;
    let r = Reservation::of(&chart, &rule, bms_model::LnMode::Ln, &dev, effects).unwrap();
    // The judgment bins' terms, from the actual sizes and counts: the six
    // copies of the bins and 2 bytes for each of the 365 objects, mines
    // included, each of them in the fixed part.
    assert_eq!(size_of::<JudgeBins>(), 18_448);
    assert_eq!(r.judge_bins, JUDGE_BIN_COPIES * size_of::<JudgeBins>());
    assert_eq!(JUDGE_BIN_COPIES, 1 + VIEW_NOTE_COPIES);
    assert_eq!(r.note_bins, 2 * objects);
    assert_eq!(objects, 365);
    let tens = {
        let mut b = ChartBuilder::new(150_000);
        for i in 0..10_000 {
            b = b.tap(
                lane(u8::try_from(i % 7).unwrap() + 1),
                TimeUs(1_000 * MS + i * 7 * MS),
            );
        }
        b.build().unwrap()
    };
    let r10 = Reservation::of(&tens, &rule, bms_model::LnMode::Ln, &dev, effects).unwrap();
    assert_eq!(r10.note_bins, 20_000);
    assert_eq!(r10.judge_bins, r.judge_bins);
    assert!(r10.fixed >= r10.judge_bins + r10.note_bins + SMALL_PARTS_BYTES);
    // A play's reservations, as `live` makes them: the logic step, the
    // audio command queue and the copy of the events.
    let measure = |inputs: usize| {
        let readers: Vec<_> = (0..3).map(|_| source_queue(4).1).collect();
        let config = LogicConfig {
            judge: eval::JudgeAssist::Off,
            ln_mode: bms_model::LnMode::Ln,
            inputs,
            effects,
        };
        BYTES.store(0, Ordering::Relaxed);
        TRACK.with(|t| t.set(true));
        let (logic, side) = Logic::new(
            &chart,
            &rule,
            &dev,
            &InputStart::default(),
            readers,
            config,
            Vec::new(),
        )
        .unwrap();
        let mut logic = logic;
        assert!(logic.bin_judgments(&chart, &profile));
        let audio = audio_link_at(logic.max_events(), TimeUs(0));
        let live: Vec<JudgeEvent> = Vec::with_capacity(logic.max_events());
        // The view the play's end takes.
        let view = logic.view();
        TRACK.with(|t| t.set(false));
        drop((logic, side, audio, live, view));
        BYTES.load(Ordering::Relaxed)
    };
    let (small, large) = (1_000, 101_000);
    let (at_small, at_large) = (measure(small), measure(large));
    // Every byte that grows with the capacity is counted exactly.
    assert_eq!(at_large - at_small, r.per_input * (large - small));
    // The rest is the chart's tables and small fixed parts, within their
    // allowances.
    assert!(
        at_small <= r.bytes(small),
        "{at_small} > {}",
        r.bytes(small)
    );
    assert!(
        r.bytes(small) - at_small <= objects * TABLE_BYTES_PER_OBJECT + SMALL_PARTS_BYTES,
        "{} unaccounted",
        r.bytes(small) - at_small
    );
    // Every copy of the note facts, the evaluator's and the view's, is
    // counted at its exact size: a chart one note longer on a lane whose
    // bits fill their words takes one more word in each, and the
    // reservation's fixed part still covers it.
    let lane_of = |notes: i64| {
        let mut b = ChartBuilder::new(150_000);
        for i in 0..notes {
            b = b.tap(lane(1), TimeUs(1_000 * MS + i * 50 * MS));
        }
        b.build().unwrap()
    };
    let at_notes = |notes: i64| {
        let chart = lane_of(notes);
        let dev = device(&[0]);
        let readers = vec![source_queue(4).1];
        let config = LogicConfig {
            judge: eval::JudgeAssist::Off,
            ln_mode: bms_model::LnMode::Ln,
            inputs: 0,
            effects,
        };
        BYTES.store(0, Ordering::Relaxed);
        TRACK.with(|t| t.set(true));
        let (logic, side) = Logic::new(
            &chart,
            &rule,
            &dev,
            &InputStart::default(),
            readers,
            config,
            Vec::new(),
        )
        .unwrap();
        let view = logic.view();
        TRACK.with(|t| t.set(false));
        drop((logic, side, view));
        let r = Reservation::of(&chart, &rule, bms_model::LnMode::Ln, &dev, effects).unwrap();
        (BYTES.load(Ordering::Relaxed), r.fixed)
    };
    let ((full, full_r), (over, over_r)) = (at_notes(128), at_notes(129));
    let copies = 1 + VIEW_NOTE_COPIES;
    assert!(over - full >= copies * 8, "{} bytes", over - full);
    assert!(
        full <= full_r && over <= over_r,
        "{full} {full_r} {over} {over_r}"
    );
    // The evaluator's tables grow by the same bytes per note across a
    // power of two (127, 128, 129 notes on one lane), within the per-object
    // allowance: reserved at their size, never grown by doubling. Its note
    // facts' bits, whole words per lane, are taken out.
    let tables = |notes: i64| {
        let mut b = ChartBuilder::new(150_000);
        for i in 0..notes {
            b = b.tap(lane(1), TimeUs(1_000 * MS + i * 50 * MS));
        }
        let chart = b.build().unwrap();
        let one = device(&[0]);
        BYTES.store(0, Ordering::Relaxed);
        TRACK.with(|t| t.set(true));
        let ev = eval::Evaluator::new(
            &chart,
            &rule,
            bms_model::LnMode::Ln,
            &one,
            &InputStart::default(),
            None,
            0,
        )
        .unwrap();
        TRACK.with(|t| t.set(false));
        let bits = ev.note_bytes();
        drop(ev);
        BYTES.load(Ordering::Relaxed) - bits
    };
    let (a, b, c) = (tables(127), tables(128), tables(129));
    assert_eq!(c - b, b - a, "{a} {b} {c}");
    assert!(c - b <= TABLE_BYTES_PER_OBJECT, "{} bytes a note", c - b);
    println!(
        "indicator: {} bytes per input; fixed {} bytes, measured fixed {}",
        r.per_input,
        r.fixed,
        at_small - r.per_input * small
    );
}
