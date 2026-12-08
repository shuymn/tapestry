mod common;

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::sync::atomic::{AtomicIsize, Ordering};

use bms_model::{Chart, ChartBuilder, LnMode, TimeUs};
use common::{MS, device, lane};
use eval::{Evaluator, InputStart, TABLE_BYTES_PER_OBJECT};

struct Live;

static LIVE: AtomicIsize = AtomicIsize::new(0);

thread_local! {
    static TRACK: Cell<bool> = const { Cell::new(false) };
}

fn add(n: isize) {
    if TRACK.try_with(Cell::get).unwrap_or(false) {
        LIVE.fetch_add(n, Ordering::Relaxed);
    }
}

fn size(n: usize) -> isize {
    isize::try_from(n).unwrap_or(isize::MAX)
}

// SAFETY: delegates to `System`; only adds to a counter, which never
// allocates.
unsafe impl GlobalAlloc for Live {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        add(size(layout.size()));
        // SAFETY: same contract as the caller.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        add(-size(layout.size()));
        // SAFETY: same contract as the caller.
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        add(size(new_size) - size(layout.size()));
        // SAFETY: same contract as the caller.
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static GLOBAL: Live = Live;

const LONGS: i64 = 1_000;

fn longs() -> Chart {
    let mut b = ChartBuilder::new(150_000);
    for i in 0..LONGS {
        let t = 1_000 * MS + i * 40 * MS;
        let l = lane(u8::try_from(i % 7).unwrap() + 1);
        b = b.long(l, TimeUs(t), TimeUs(t + 100 * MS));
    }
    b.build().unwrap()
}

fn built(chart: &Chart, mode: LnMode) -> (usize, usize, usize) {
    let preset = rules::tapestry();
    let device = device(&[0]);
    let start = InputStart::default();
    LIVE.store(0, Ordering::Relaxed);
    TRACK.with(|t| t.set(true));
    let e = Evaluator::new(chart, &preset, mode, &device, &start, None, 0).unwrap();
    TRACK.with(|t| t.set(false));
    let live = usize::try_from(LIVE.load(Ordering::Relaxed)).unwrap();
    (live, e.table_bytes(), e.note_bytes())
}

#[test]
fn table_bytes_counts_the_hcn_bodies() {
    let mut chart = longs();
    chart.meta.ln_mode = None;
    let objects = usize::try_from(LONGS).unwrap();
    let (ln_live, ln, notes) = built(&chart, LnMode::Ln);
    let (cn_live, cn, _) = built(&chart, LnMode::Cn);
    let (hcn_live, hcn, _) = built(&chart, LnMode::Hcn);
    let flat = objects * TABLE_BYTES_PER_OBJECT + notes;
    assert_eq!((ln, cn), (flat, flat));
    assert_eq!(ln_live, cn_live);
    let bodies = hcn_live - ln_live;
    assert!(bodies > 0 && bodies % objects == 0, "{bodies}");
    assert_eq!(hcn - ln, bodies);
    assert!(hcn_live <= hcn, "{hcn_live} > {hcn}");
}
