mod image_support;

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::fs::File;
use std::path::Path;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicUsize, Ordering};

use image::{ImageFormat, RgbImage};
use image_support::dir;
use skin_model::bga::{BgaBinding, CELL_GUTTER, probe, read_picture, resolve};
use skin_model::chart_image::{Absent, ChartDir, FileIdentity};

static SIZE: AtomicUsize = AtomicUsize::new(0);
static SKIP: AtomicUsize = AtomicUsize::new(0);
static REFUSED: AtomicBool = AtomicBool::new(false);
static LARGEST: AtomicUsize = AtomicUsize::new(0);
static LOG: [AtomicUsize; 32] = [const { AtomicUsize::new(0) }; 32];
static LOG_LEN: AtomicUsize = AtomicUsize::new(0);
const LOGGED: usize = 4 << 10;
static LIVE: AtomicIsize = AtomicIsize::new(0);
static PEAK: AtomicIsize = AtomicIsize::new(0);

thread_local! {
    static WATCHED: Cell<bool> = const { Cell::new(false) };
}

static SERIAL: Mutex<()> = Mutex::new(());

struct Refusing;

impl Refusing {
    fn refuses(size: usize) -> bool {
        if !WATCHED.with(Cell::get) {
            return false;
        }
        LARGEST.fetch_max(size, Ordering::SeqCst);
        if size >= LOGGED {
            let i = LOG_LEN.fetch_add(1, Ordering::SeqCst);
            if let Some(slot) = LOG.get(i) {
                slot.store(size, Ordering::SeqCst);
            }
        }
        if size == 0 || SIZE.load(Ordering::SeqCst) != size {
            return false;
        }
        if SKIP.load(Ordering::SeqCst) > 0 {
            SKIP.fetch_sub(1, Ordering::SeqCst);
            return false;
        }
        SIZE.store(0, Ordering::SeqCst);
        REFUSED.store(true, Ordering::SeqCst);
        true
    }

    fn live(by: isize) {
        if WATCHED.with(Cell::get) {
            let now = LIVE.fetch_add(by, Ordering::SeqCst) + by;
            PEAK.fetch_max(now, Ordering::SeqCst);
        }
    }
}

fn signed(n: usize) -> isize {
    isize::try_from(n).unwrap_or(isize::MAX)
}

// SAFETY: every call the allocator does not refuse is forwarded to the
// system allocator unchanged; a refusal returns null, as an allocator out
// of memory does.
unsafe impl GlobalAlloc for Refusing {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if Self::refuses(layout.size()) {
            return std::ptr::null_mut();
        }
        Self::live(signed(layout.size()));
        // SAFETY: as the caller's contract for `alloc`.
        unsafe { System.alloc(layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        if Self::refuses(layout.size()) {
            return std::ptr::null_mut();
        }
        Self::live(signed(layout.size()));
        // SAFETY: as the caller's contract for `alloc_zeroed`.
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        if Self::refuses(new_size) {
            return std::ptr::null_mut();
        }
        Self::live(signed(new_size));
        Self::live(-signed(layout.size()));
        // SAFETY: as the caller's contract for `realloc`.
        unsafe { System.realloc(ptr, layout, new_size) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        Self::live(-signed(layout.size()));
        // SAFETY: as the caller's contract for `dealloc`.
        unsafe { System.dealloc(ptr, layout) };
    }
}

#[global_allocator]
static ALLOC: Refusing = Refusing;

fn fixed(_: &File) -> Option<FileIdentity> {
    Some(FileIdentity(1))
}

fn never() -> bool {
    false
}

fn byte(v: u32) -> u8 {
    u8::try_from(v % 256).unwrap()
}

const LIMIT: u64 = 161 << 20;

struct Made {
    out: Result<[u32; 2], Absent>,
    refused: bool,
    largest: usize,
    log: Vec<usize>,
    peak: usize,
}

fn cell(root: &Path, name: &str, content: [u32; 2], limit: u64, size: usize, skip: usize) -> Made {
    let dir = ChartDir::new(root).unwrap();
    let BgaBinding::Resolved { path, key, .. } = resolve(&dir, name, &fixed) else {
        panic!("{name} resolves");
    };
    let native = probe(&path, &key, &fixed).unwrap();
    SKIP.store(skip, Ordering::SeqCst);
    REFUSED.store(false, Ordering::SeqCst);
    SIZE.store(size, Ordering::SeqCst);
    LOG_LEN.store(0, Ordering::SeqCst);
    LIVE.store(0, Ordering::SeqCst);
    PEAK.store(0, Ordering::SeqCst);
    WATCHED.with(|w| w.set(true));
    let read = read_picture(&path, &key, native, &never, &fixed, Some(limit));
    LARGEST.store(0, Ordering::SeqCst);
    let out = read.and_then(|r| r.cell(content, &never, Some(limit)));
    WATCHED.with(|w| w.set(false));
    SIZE.store(0, Ordering::SeqCst);
    let largest = LARGEST.load(Ordering::SeqCst);
    let logged = LOG_LEN.load(Ordering::SeqCst).min(LOG.len());
    let log = LOG
        .iter()
        .take(logged)
        .map(|s| s.load(Ordering::SeqCst))
        .collect();
    Made {
        out: out.map(|c| c.padded),
        refused: REFUSED.load(Ordering::SeqCst),
        largest,
        log,
        peak: usize::try_from(PEAK.load(Ordering::SeqCst)).unwrap_or(0),
    }
}

// Covers: T08
#[test]
fn each_buffer_of_a_bga_picture_refused_leaves_it_absent() {
    let _serial = SERIAL
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let d = dir();
    let big = RgbImage::from_fn(640, 480, |x, y| image::Rgb([byte(x), byte(y), 7]));
    big.save_with_format(d.path().join("big.bmp"), ImageFormat::Bmp)
        .unwrap();
    let small = RgbImage::from_fn(100, 50, |x, y| image::Rgb([byte(x), byte(y), 9]));
    small
        .save_with_format(d.path().join("small.bmp"), ImageFormat::Bmp)
        .unwrap();
    let file = 54 + 640 * 480 * 3;
    let gutter = usize::try_from(CELL_GUTTER).unwrap();
    let padded = |[w, h]: [usize; 2]| (w + 2 * gutter) * (h + 2 * gutter) * 4;
    let cases = [
        ("big.bmp", [64, 48], file, 0, "the header's read"),
        ("big.bmp", [64, 48], file, 1, "the whole file's read"),
        ("big.bmp", [64, 48], 640 * 480 * 3, 0, "the native image"),
        ("big.bmp", [64, 48], 640 * 480 * 4, 0, "the RGBA8 copy"),
        ("big.bmp", [64, 48], 64 * 48 * 4, 0, "the downscale"),
        (
            "big.bmp",
            [64, 48],
            640 * 4 * 8,
            0,
            "the downscale's row sums",
        ),
        ("big.bmp", [64, 48], padded([64, 48]), 0, "the cell"),
        ("small.bmp", [64, 64], 256 * 256 * 4, 0, "the canvas"),
    ];
    let log = cell(d.path(), "big.bmp", [64, 48], LIMIT, 0, 0).log;
    let buffers = [
        file,
        file,
        640 * 480 * 3,
        640 * 480 * 4,
        64 * 48 * 4,
        640 * 4 * 8,
        padded([64, 48]),
    ];
    assert_eq!(log, buffers, "the cell's buffers of 4 KiB or more");
    for (name, content, size, skip, what) in cases {
        let control = cell(d.path(), name, content, LIMIT, 0, 0);
        assert!(
            control.out.is_ok() && !control.refused,
            "{what}: the control reads"
        );
        let made = cell(d.path(), name, content, LIMIT, size, skip);
        assert!(
            made.refused,
            "{what}: an allocation of {size} bytes was made"
        );
        assert_eq!(made.out, Err(Absent::Refused), "{what}");
    }
}

// Covers: T08
#[test]
fn a_picture_whose_decoder_could_pass_the_limit_is_refused_before_it_decodes() {
    let _serial = SERIAL
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let d = dir();
    let rgb = RgbImage::from_fn(640, 480, |x, y| image::Rgb([byte(x), byte(y), 7]));
    rgb.save_with_format(d.path().join("big.jpg"), ImageFormat::Jpeg)
        .unwrap();
    let native = 640 * 480 * 3;
    let refused = cell(d.path(), "big.jpg", [64, 48], 3_000_000, 0, 0);
    assert_eq!(refused.out, Err(Absent::Refused));
    assert!(
        refused.largest < native,
        "{} bytes at once before the refusal",
        refused.largest
    );
    let read = cell(d.path(), "big.jpg", [64, 48], LIMIT, 0, 0);
    assert!(read.out.is_ok());
    assert!(read.largest >= native, "the decode made its native image");
}

// Covers: T08
#[test]
fn each_phase_of_a_bga_picture_is_held_to_the_limit_at_its_edge() {
    let _serial = SERIAL
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let d = dir();
    let rgb = |w, h| RgbImage::from_fn(w, h, |x, y| image::Rgb([byte(x), byte(y), 7]));
    rgb(640, 480)
        .save_with_format(d.path().join("big.jpg"), ImageFormat::Jpeg)
        .unwrap();
    rgb(640, 480)
        .save_with_format(d.path().join("rgb.bmp"), ImageFormat::Bmp)
        .unwrap();
    rgb(100, 50)
        .save_with_format(d.path().join("small.bmp"), ImageFormat::Bmp)
        .unwrap();
    rgb(200, 200)
        .save_with_format(d.path().join("square.bmp"), ImageFormat::Bmp)
        .unwrap();
    image::RgbaImage::from_pixel(300, 300, image::Rgba([1, 2, 3, 255]))
        .save_with_format(d.path().join("rgba.bmp"), ImageFormat::Bmp)
        .unwrap();
    let len = |name: &str| fs_len(&d.path().join(name));
    let gutter = u64::from(CELL_GUTTER);
    let padded = |w: u64, h: u64| (w + 2 * gutter) * (h + 2 * gutter) * 4;
    let jpeg = 8 * len("big.jpg") + (64 << 10) + 8 * 671 * 511 + 3_410 * 671 + 640 * 480 * 3;
    let cases = [
        ("decoding", "big.jpg", [64, 48], jpeg, 640 * 480 * 3),
        (
            "converting",
            "rgb.bmp",
            [64, 48],
            2 * 640 * 480 * 4,
            640 * 480 * 3,
        ),
        (
            "placing on the canvas",
            "square.bmp",
            [64, 64],
            200 * 200 * 4 + 256 * 256 * 4,
            200 * 200 * 3,
        ),
        (
            "downscaling",
            "small.bmp",
            [64, 64],
            256 * 256 * 4 + 64 * 64 * 4 + 256 * 4 * 8,
            100 * 50 * 3,
        ),
        (
            "the cell",
            "rgba.bmp",
            [300, 300],
            300 * 300 * 4 + padded(300, 300),
            300 * 300 * 4,
        ),
    ];
    for (what, name, content, edge, native) in cases {
        let read = cell(d.path(), name, content, edge, 0, 0);
        assert!(read.out.is_ok(), "{what}: read at {edge}: {:?}", read.out);
        let edge_bytes = usize::try_from(edge).unwrap();
        assert!(
            read.peak <= edge_bytes,
            "{what}: {} bytes live at once over the checked {edge}",
            read.peak
        );
        let refused = cell(d.path(), name, content, edge - 1, 0, 0);
        assert_eq!(
            refused.out,
            Err(Absent::Refused),
            "{what}: refused below {edge}"
        );
        assert!(
            refused.largest < usize::try_from(native).unwrap(),
            "{what}: {} bytes at once before the refusal",
            refused.largest
        );
    }
}

fn fs_len(path: &Path) -> u64 {
    std::fs::metadata(path).unwrap().len()
}
