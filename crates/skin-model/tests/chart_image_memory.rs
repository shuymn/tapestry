mod image_support;

use std::alloc::{GlobalAlloc, Layout, System};
use std::fs::File;
use std::sync::atomic::{AtomicUsize, Ordering};

use image_support::{dir, save, solid};
use skin_model::chart_image::{ChartDir, FileIdentity, Fitted, Slot, derive, read_source};

static NOW: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);

struct Tracking;

// SAFETY: every call is forwarded to the system allocator unchanged; the
// counters only observe the sizes.
unsafe impl GlobalAlloc for Tracking {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // SAFETY: as the caller's contract for `alloc`.
        let p = unsafe { System.alloc(layout) };
        if !p.is_null() {
            let now = NOW.fetch_add(layout.size(), Ordering::SeqCst) + layout.size();
            PEAK.fetch_max(now, Ordering::SeqCst);
        }
        p
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        NOW.fetch_sub(layout.size(), Ordering::SeqCst);
        // SAFETY: as the caller's contract for `dealloc`.
        unsafe { System.dealloc(ptr, layout) };
    }
}

#[global_allocator]
static ALLOC: Tracking = Tracking;

fn peak<T>(f: impl FnOnce() -> T) -> (usize, T) {
    let base = NOW.load(Ordering::SeqCst);
    PEAK.store(base, Ordering::SeqCst);
    let out = f();
    (PEAK.load(Ordering::SeqCst) - base, out)
}

fn bytes(f: &Fitted) -> usize {
    f.levels().iter().map(|l| l.len()).sum()
}

fn fixed(_: &File) -> Option<FileIdentity> {
    Some(FileIdentity(1))
}

const SOURCE_MAX: usize = 50_988_032;
const FIT_MAX: usize = 67_718_480;
const DERIVE_PEAK_MAX: usize = 101_317_988 + 4_096;

#[test]
fn the_worst_cases_units_hold() {
    let d = dir();
    save(d.path(), "s.png", &solid(3_209, 3_921, [10, 20, 30, 255]));
    let root = ChartDir::new(d.path()).unwrap();
    let source = read_source(&root, "s.png", &[], &|| false, &fixed)
        .image
        .unwrap();
    assert_eq!(source.content(), [3_209, 3_921]);
    assert_eq!(bytes(&source), SOURCE_MAX);
    let slot = |side| Slot::new([side, side]).unwrap();
    let (grew, full) = peak(|| derive(&source, slot(4_096), &|| false).unwrap());
    assert_eq!(full.content(), [3_209, 3_921]);
    assert_eq!(bytes(&full), FIT_MAX);
    assert!(grew <= DERIVE_PEAK_MAX, "{grew} > {DERIVE_PEAK_MAX}");
    drop(full);
    let (grew, small) = peak(|| derive(&source, slot(3_904), &|| false).unwrap());
    assert!(small.content()[1] < 3_921);
    assert!(grew <= DERIVE_PEAK_MAX, "{grew} > {DERIVE_PEAK_MAX}");
    assert!(bytes(&small) <= FIT_MAX);
}
