mod image_support;

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::fs::File;
use std::io::Write;
use std::sync::Mutex;
use std::sync::atomic::{AtomicI64, AtomicU64, Ordering};

use image::codecs::png::{CompressionType, FilterType, PngEncoder};
use image::{ExtendedColorType, ImageEncoder, ImageFormat, RgbImage};
use image_support::{
    LIMITS, bmp_header, chunk, content, dir, file, load, load_files, png_header, png_header_with,
    png_start, save, solid, texel, whole, write,
};
use skin_model::{
    ATLAS_TABLE_BYTES, AtlasError, AtlasLimits, CELL_TABLE_BYTES, FileAt, ImageDef, ImageError,
    KeptLayers, MAX_FILE_BYTES, MAX_IMAGE_TEXELS, MAX_SKIN_FRAMES, MAX_STREAMED_TEXELS,
    MAX_TOTAL_FILE_BYTES, MAX_TOTAL_TEXELS, Sheet, TexelCap, Unbanded, Variant,
};

struct Peak;

static STATE: AtomicU64 = AtomicU64::new(0);
static PEAK: AtomicI64 = AtomicI64::new(0);
static SERIAL: Mutex<()> = Mutex::new(());

thread_local! {
    static TRACK: Cell<bool> = const { Cell::new(false) };
}

const HEAD: usize = 16;

fn tracking() -> bool {
    TRACK.try_with(Cell::get).unwrap_or(false)
}

const GEN_SHIFT: u32 = 40;
const LIVE_MASK: u64 = (1 << GEN_SHIFT) - 1;

fn generation(state: u64) -> u64 {
    state >> GEN_SHIFT
}

fn live_of(state: u64) -> i64 {
    i64::try_from(state & LIVE_MASK).unwrap_or(i64::MAX)
}

fn live() -> i64 {
    live_of(STATE.load(Ordering::Relaxed))
}

fn add(n: usize) -> u64 {
    let n = u64::try_from(n).unwrap_or(LIVE_MASK);
    let mut state = STATE.load(Ordering::Relaxed);
    loop {
        let sum = ((state & LIVE_MASK) + n.min(LIVE_MASK)).min(LIVE_MASK);
        let next = (state & !LIVE_MASK) | sum;
        match STATE.compare_exchange_weak(state, next, Ordering::Relaxed, Ordering::Relaxed) {
            Ok(_) => {
                PEAK.fetch_max(live_of(next), Ordering::Relaxed);
                return generation(next);
            }
            Err(now) => state = now,
        }
    }
}

fn sub(tag: u64, n: usize) {
    let n = u64::try_from(n).unwrap_or(LIVE_MASK);
    let mut state = STATE.load(Ordering::Relaxed);
    while tag != 0 && generation(state) == tag {
        let next = (state & !LIVE_MASK) | (state & LIVE_MASK).saturating_sub(n);
        match STATE.compare_exchange_weak(state, next, Ordering::Relaxed, Ordering::Relaxed) {
            Ok(_) => return,
            Err(now) => state = now,
        }
    }
}

fn outer(layout: Layout) -> (Layout, usize) {
    let head = layout.align().max(HEAD);
    // SAFETY: the alignment is a power of two and the size cannot overflow
    // for any layout the program can allocate.
    let outer = unsafe { Layout::from_size_align_unchecked(layout.size() + head, head) };
    (outer, head)
}

// SAFETY: delegates to `System` with room for a generation tag before each block.
unsafe impl GlobalAlloc for Peak {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let (outer, head) = outer(layout);
        // SAFETY: `outer` has a non-zero size.
        let base = unsafe { System.alloc(outer) };
        if base.is_null() {
            return base;
        }
        let tag = if tracking() { add(layout.size()) } else { 0 };
        // SAFETY: `head` bytes lie before the returned block, the tag in
        // its last 8, aligned to 8.
        unsafe {
            let user = base.add(head);
            user.sub(8).cast::<u64>().write(tag);
            user
        }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        let (outer, head) = outer(layout);
        // SAFETY: `ptr` came from `alloc` with this layout.
        unsafe {
            let tag = ptr.sub(8).cast::<u64>().read();
            sub(tag, layout.size());
            System.dealloc(ptr.sub(head), outer);
        }
    }
}

#[global_allocator]
static GLOBAL: Peak = Peak;

struct Tracking;

impl Tracking {
    fn start() -> Self {
        TRACK.with(|t| t.set(true));
        Self
    }
}

impl Drop for Tracking {
    fn drop(&mut self) {
        TRACK.with(|t| t.set(false));
    }
}

fn measure_then<T>(f: impl FnOnce() -> T, check: impl FnOnce(&T)) -> (T, i64) {
    let _guard = SERIAL
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let next = generation(STATE.load(Ordering::Relaxed)) + 1;
    STATE.store(next << GEN_SHIFT, Ordering::Relaxed);
    PEAK.store(0, Ordering::Relaxed);
    let out = {
        let _tracking = Tracking::start();
        f()
    };
    check(&out);
    (out, PEAK.load(Ordering::Relaxed))
}

fn measure<T>(f: impl FnOnce() -> T) -> (T, i64) {
    measure_then(f, |_| {})
}

const MIB: i64 = 1 << 20;
const AT0: FileAt = FileAt { file: 0, hi: false };

#[test]
fn the_count_works() {
    let ((), peak) = measure_then(
        || {
            let v = std::hint::black_box(vec![1_u8; 3 << 20]);
            drop(v);
            let w = std::hint::black_box(vec![1_u8; 1 << 20]);
            drop(w);
        },
        |()| assert_eq!(live(), 0),
    );
    assert_eq!(peak, 3 * MIB);
    let (kept, _) = measure(|| std::hint::black_box(vec![1_u8; 2 << 20]));
    let ((), peak) = measure_then(
        || {
            let v = std::hint::black_box(vec![1_u8; 1 << 20]);
            drop(kept);
            drop(v);
        },
        |()| assert_eq!(live(), 0),
    );
    assert_eq!(peak, MIB);
}

fn load_small(root: &std::path::Path, names: &[&str]) -> Result<Sheet, ImageError> {
    let (result, peak) = measure(|| load_files(root, names));
    assert!(peak < 8 * MIB, "{names:?}: peak {peak}");
    result
}

#[test]
fn headers_are_checked_before_pixels() {
    let d = dir();
    let root = d.path();
    write(root, "wide.png", &png_header(16_385, 1));
    let err = load_small(root, &["wide.png"]).unwrap_err();
    assert!(matches!(
        err,
        ImageError::TooWide {
            at: AT0,
            w: 16_385,
            h: 1
        }
    ));
    assert_eq!(4_096 * 3_072, MAX_IMAGE_TEXELS);
    assert_eq!(8_192 * 8_192, MAX_STREAMED_TEXELS);
    write(root, "cap.png", &png_header(4_096, 3_072));
    load_small(root, &["cap.png"]).unwrap();
    write(root, "big.png", &png_header(4_096, 3_073));
    load_small(root, &["big.png"]).unwrap();
    write(root, "banded.png", &png_header(8_192, 8_192));
    load_small(root, &["banded.png"]).unwrap();
    write(root, "huge.png", &png_header(8_192, 8_193));
    let err = load_small(root, &["huge.png"]).unwrap_err();
    assert!(
        matches!(
            err,
            ImageError::TooManyTexels {
                at: AT0,
                cap: TexelCap::Banded
            }
        ),
        "{err:?}"
    );
    let actl = chunk(b"acTL", &[0, 0, 0, 1, 0, 0, 0, 0]);
    let cases: [(&str, Vec<u8>, Vec<u8>, Unbanded); 4] = [
        (
            "adam7.png",
            png_header_with(4_096, 3_073, true, &[]),
            png_header_with(4_096, 3_072, true, &[]),
            Unbanded::Interlaced,
        ),
        (
            "anim.png",
            png_header_with(4_096, 3_073, false, &actl),
            png_header_with(4_096, 3_072, false, &actl),
            Unbanded::Animated,
        ),
        (
            "big.jpg",
            jpeg_sized(4_096, 3_073),
            jpeg_sized(4_096, 3_072),
            Unbanded::Format,
        ),
        (
            "big.bmp",
            bmp_header(4_096, 3_073),
            bmp_header(4_096, 3_072),
            Unbanded::Format,
        ),
    ];
    for (name, over, at_cap, why) in cases {
        write(root, name, &over);
        let err = load_small(root, &[name]).unwrap_err();
        assert!(
            matches!(
                err,
                ImageError::TooManyTexels {
                    at: AT0,
                    cap: TexelCap::FullDecode(w)
                } if w == why
            ),
            "{name}: {err:?}"
        );
        write(root, name, &at_cap);
        load_small(root, &[name]).unwrap();
    }
    write(root, "one.png", &png_header(1, 1));
    assert_eq!(18 * MAX_IMAGE_TEXELS, MAX_TOTAL_TEXELS);
    let mut names = vec!["cap.png"; 18];
    names.push("one.png");
    load_small(root, &names[..18]).unwrap();
    let err = load_small(root, &names).unwrap_err();
    assert!(matches!(
        err,
        ImageError::TotalTooLarge {
            at: FileAt {
                file: 18,
                hi: false
            }
        }
    ));
    write(root, "huge.bmp", &bmp_header(100_000, 100_000));
    load_small(root, &["huge.bmp"]).unwrap_err();
    write(root, "wide.bmp", &bmp_header(20_000, 1));
    let err = load_small(root, &["wide.bmp"]).unwrap_err();
    assert!(
        matches!(err, ImageError::TooWide { at: AT0, .. }),
        "{err:?}"
    );
    write(root, "zero.png", &png_header(0, 4));
    assert!(load_small(root, &["zero.png"]).is_err());
}

fn png_data_at(w: u32, h: u32, at: usize) -> Vec<u8> {
    let mut out = png_start(w, h);
    while out.len() + 12 < at {
        let n = (at - out.len() - 12).min(60_000);
        out.extend_from_slice(&chunk(b"prVt", &vec![7; n]));
    }
    out.extend_from_slice(&png_header(w, h)[png_start(w, h).len()..]);
    out
}

fn jpeg_frame_at(at: usize) -> Vec<u8> {
    let mut plain = Vec::new();
    RgbImage::from_pixel(8, 8, image::Rgb([9, 9, 9]))
        .write_to(&mut std::io::Cursor::new(&mut plain), ImageFormat::Jpeg)
        .unwrap();
    let mut out = plain[..2].to_vec();
    while out.len() + plain.len() < at {
        let n = (at - out.len() - plain.len()).clamp(2, 60_000);
        out.extend_from_slice(&[0xFF, 0xE9]);
        out.extend_from_slice(&u16::try_from(n + 2).unwrap().to_be_bytes());
        out.extend_from_slice(&vec![7; n]);
    }
    out.extend_from_slice(&plain[2..]);
    out
}

fn jpeg_sized(w: u16, h: u16) -> Vec<u8> {
    let mut out = jpeg_frame_at(0);
    let sof = out
        .windows(2)
        .position(|m| m == [0xFF, 0xC0])
        .expect("a baseline frame header");
    out[sof + 5..sof + 7].copy_from_slice(&h.to_be_bytes());
    out[sof + 7..sof + 9].copy_from_slice(&w.to_be_bytes());
    out
}

#[test]
fn a_header_must_lie_within_its_first_mebibyte() {
    let d = dir();
    let root = d.path();
    write(root, "late.png", &png_data_at(4, 4, (1 << 20) + 100));
    let err = load_small(root, &["late.png"]).unwrap_err();
    assert!(
        matches!(err, ImageError::HeaderTooLarge { at: AT0 }),
        "{err:?}"
    );
    write(root, "early.png", &png_data_at(4, 4, (1 << 20) - 100));
    load_small(root, &["early.png"]).unwrap();

    write(root, "late.jpg", &jpeg_frame_at((1 << 20) + 100));
    let err = load_small(root, &["late.jpg"]).unwrap_err();
    assert!(
        matches!(err, ImageError::HeaderTooLarge { at: AT0 }),
        "{err:?}"
    );
    write(root, "early.jpg", &jpeg_frame_at((1 << 20) - 100));
    let sheet = load_small(root, &["early.jpg"]).unwrap();
    sheet.atlas(Variant::Lo, LIMITS, &|| false).unwrap();
}

#[test]
fn atlas_caps_come_before_its_pages() {
    let d = dir();
    let root = d.path();
    save(root, "a.png", &solid(112 * 5, 112, [255; 4]));
    let five = ImageDef {
        grid: [5, 1],
        ..whole(0)
    };
    let sheet = load(root, vec![file("a.png")], vec![five]).unwrap();
    let limits = AtlasLimits {
        max_side: 256,
        max_layers: 2,
        reserved_layers: 1,
    };
    let page = 256 * 256 * 4;
    let (err, peak) = measure(|| sheet.atlas(Variant::Lo, limits, &|| false).unwrap_err());
    assert!(matches!(err, AtlasError::TooManyPages), "{err:?}");
    assert!(peak < page, "peak {peak}");
    let roomier = AtlasLimits {
        max_layers: 3,
        ..limits
    };
    assert_eq!(
        sheet
            .atlas(Variant::Lo, roomier, &|| false)
            .unwrap()
            .pages()
            .len(),
        2
    );
    save(root, "b.png", &solid(250, 4, [255; 4]));
    let sheet = load_files(root, &["b.png"]).unwrap();
    let (err, peak) = measure(|| sheet.atlas(Variant::Lo, limits, &|| false).unwrap_err());
    assert!(
        matches!(err, AtlasError::CellTooLarge { w: 250, h: 4 }),
        "{err:?}"
    );
    assert!(peak < page, "peak {peak}");
    for cell in [[8_176, 1], [1, 8_176], [8_176, 8_176]] {
        assert!(skin_model::cell_fits_page(cell), "{cell:?}");
    }
    let largest = AtlasLimits {
        max_side: 8_192,
        ..limits
    };
    for (w, h) in [(8_177, 1), (1, 8_177)] {
        assert!(!skin_model::cell_fits_page([w, h]));
        save(root, "c.png", &solid(w, h, [255; 4]));
        let sheet = load_files(root, &["c.png"]).unwrap();
        let err = sheet.atlas(Variant::Lo, largest, &|| false).unwrap_err();
        assert!(
            matches!(err, AtlasError::CellTooLarge { w: a, h: b } if (a, b) == (w, h)),
            "{err:?}"
        );
    }
    assert!(!skin_model::cell_fits_page([u32::MAX, 1]));
    for bad in [
        AtlasLimits {
            reserved_layers: 2,
            ..limits
        },
        AtlasLimits {
            max_side: 255,
            ..limits
        },
        AtlasLimits {
            max_layers: 70_000,
            reserved_layers: 65_500,
            ..limits
        },
    ] {
        assert!(
            matches!(
                sheet.atlas(Variant::Lo, bad, &|| false),
                Err(AtlasError::Limits)
            ),
            "{bad:?}"
        );
    }
}

#[test]
fn a_file_whose_dimensions_changed_is_refused() {
    let d = dir();
    save(d.path(), "a.png", &solid(4, 4, [255; 4]));
    let sheet = load_files(d.path(), &["a.png"]).unwrap();
    save(d.path(), "a.png", &solid(5, 4, [255; 4]));
    let err = sheet.atlas(Variant::Lo, LIMITS, &|| false).unwrap_err();
    assert!(
        matches!(
            err,
            AtlasError::Image(ImageError::DimensionsChanged { at: AT0 })
        ),
        "{err:?}"
    );
}

#[test]
fn files_grown_since_load_are_charged_again() {
    let d = dir();
    let root = d.path();
    save(root, "a.png", &solid(4, 4, [255; 4]));
    let sheet = load_files(root, &["a.png"]).unwrap();
    let f = File::options()
        .write(true)
        .open(root.join("a.png"))
        .unwrap();
    f.set_len(MAX_FILE_BYTES + 1).unwrap();
    let err = sheet.atlas(Variant::Lo, LIMITS, &|| false).unwrap_err();
    assert!(
        matches!(err, AtlasError::Image(ImageError::FileTooLarge { at: AT0 })),
        "{err:?}"
    );
    let names: Vec<String> = (0..9).map(|i| format!("{i}.png")).collect();
    let refs: Vec<&str> = names.iter().map(String::as_str).collect();
    for n in &names {
        save(root, n, &solid(4, 4, [255; 4]));
    }
    let sheet = load_files(root, &refs).unwrap();
    for n in &names {
        let f = File::options().write(true).open(root.join(n)).unwrap();
        f.set_len(MAX_FILE_BYTES).unwrap();
    }
    assert_eq!(8 * MAX_FILE_BYTES, MAX_TOTAL_FILE_BYTES);
    let err = sheet.atlas(Variant::Lo, LIMITS, &|| false).unwrap_err();
    assert!(
        matches!(
            err,
            AtlasError::Image(ImageError::TotalBytesTooLarge {
                at: FileAt { file: 8, hi: false }
            })
        ),
        "{err:?}"
    );
}

#[test]
fn one_file_decodes_within_its_bound() {
    for padded in [false, true] {
        one_file_decodes_within_its_bound_at(padded);
    }
}

fn one_file_decodes_within_its_bound_at(padded: bool) {
    let d = dir();
    let (w, h) = (4_096_u32, 3_072_u32);
    let texels = i64::from(w) * i64::from(h);
    assert_eq!(u64::from(w) * u64::from(h), MAX_IMAGE_TEXELS);
    {
        let pixels = vec![0x80_u8; usize::try_from(texels * 8).unwrap()];
        let mut f = std::io::BufWriter::new(File::create(d.path().join("deep.png")).unwrap());
        PngEncoder::new_with_quality(&mut f, CompressionType::Default, FilterType::NoFilter)
            .write_image(&pixels, w, h, ExtendedColorType::Rgba16)
            .unwrap();
        f.flush().unwrap();
    }
    if padded {
        let f = File::options()
            .write(true)
            .open(d.path().join("deep.png"))
            .unwrap();
        f.set_len(MAX_FILE_BYTES).unwrap();
    }
    let encoded =
        i64::try_from(std::fs::metadata(d.path().join("deep.png")).unwrap().len()).unwrap();
    let corner = ImageDef {
        rect: Some([0, 0, 8, 8]),
        ..whole(0)
    };
    let sheet = load(d.path(), vec![file("deep.png")], vec![corner]).unwrap();
    let (atlas, peak) = measure(|| sheet.atlas(Variant::Lo, LIMITS, &|| false).unwrap());
    assert_eq!(atlas.side(), 256);
    let pages = 256 * 256 * 4 + 128 * 128 * 4 + 64 * 64 * 4 + 32 * 32 * 4;
    let file = (encoded + 8 * texels).max(12 * texels);
    assert!(
        peak <= pages + file + MIB,
        "peak {peak}, bound {}",
        pages + file + MIB
    );
    assert!(peak >= 12 * texels, "peak {peak}");
    if padded {
        assert_eq!(file, 160 * MIB);
        assert!(peak >= encoded + 8 * texels, "peak {peak}");
    }
}

fn cim(w: u32, h: u32, code: u32, pixels: &[u8]) -> Vec<u8> {
    let mut raw = Vec::with_capacity(12 + pixels.len());
    for v in [w, h, code] {
        raw.extend_from_slice(&v.to_be_bytes());
    }
    raw.extend_from_slice(pixels);
    miniz_oxide::deflate::compress_to_vec_zlib(&raw, 1)
}

// Covers: T08
#[test]
fn a_cim_header_is_checked_before_pixels() {
    let d = dir();
    let root = d.path();
    write(root, "cap.cim", &cim(4_096, 3_072, 4, &[]));
    load_small(root, &["cap.cim"]).unwrap();
    write(root, "big.cim", &cim(4_096, 3_073, 4, &[]));
    let err = load_small(root, &["big.cim"]).unwrap_err();
    assert!(
        matches!(
            err,
            ImageError::TooManyTexels {
                at: AT0,
                cap: TexelCap::FullDecode(Unbanded::Format)
            }
        ),
        "{err:?}"
    );
    write(root, "wide.cim", &cim(16_385, 1, 4, &[]));
    let err = load_small(root, &["wide.cim"]).unwrap_err();
    assert!(
        matches!(err, ImageError::TooWide { at: AT0, .. }),
        "{err:?}"
    );
}

// Covers: T08
#[test]
fn a_cim_decodes_within_its_bound() {
    let d = dir();
    let (w, h) = (4_096_u32, 3_072_u32);
    let texels = i64::from(w) * i64::from(h);
    assert_eq!(u64::from(w) * u64::from(h), MAX_IMAGE_TEXELS);
    let pixels = vec![0x40_u8; usize::try_from(texels * 3).unwrap()];
    write(d.path(), "deep.cim", &cim(w, h, 3, &pixels));
    drop(pixels);
    let encoded =
        i64::try_from(std::fs::metadata(d.path().join("deep.cim")).unwrap().len()).unwrap();
    let corner = ImageDef {
        rect: Some([0, 0, 8, 8]),
        ..whole(0)
    };
    let sheet = load(d.path(), vec![file("deep.cim")], vec![corner]).unwrap();
    let (atlas, peak) = measure(|| sheet.atlas(Variant::Lo, LIMITS, &|| false).unwrap());
    assert_eq!(atlas.side(), 256);
    let pages = page_bytes(1, 256);
    let file = (encoded + 3 * texels).max(7 * texels);
    assert!(
        peak <= pages + file + MIB,
        "peak {peak}, bound {}",
        pages + file + MIB
    );
    assert!(peak >= 7 * texels, "peak {peak}");
    assert_eq!(texel(&atlas, 0, 0, 1, 1), [0x40, 0x40, 0x40, 255]);
}

fn stream_png(path: &std::path::Path, w: u32, h: u32, texel: impl Fn(u32, u32) -> [u8; 4]) {
    let f = std::io::BufWriter::new(File::create(path).unwrap());
    let mut enc = png::Encoder::new(f, w, h);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    enc.set_compression(png::Compression::Fast);
    enc.set_filter(png::Filter::Up);
    let mut header = enc.write_header().unwrap();
    let mut out = header.stream_writer().unwrap();
    let mut row = Vec::with_capacity(usize::try_from(w).unwrap() * 4);
    for y in 0..h {
        row.clear();
        row.extend((0..w).flat_map(|x| texel(x, y)));
        out.write_all(&row).unwrap();
    }
    out.finish().unwrap();
}

fn page_bytes(pages: usize, side: u32) -> i64 {
    let side = i64::from(side);
    let one: i64 = (0..4).map(|k| (side >> k) * (side >> k) * 4).sum();
    i64::try_from(pages).unwrap() * one
}

fn banded_bound(encoded: i64) -> i64 {
    (2 * encoded).max(encoded + 16 * MIB) + MIB
}

const LIMITS_8K: AtlasLimits = AtlasLimits {
    max_side: 8_192,
    max_layers: 2,
    reserved_layers: 1,
};

#[test]
fn a_sheet_past_the_full_decode_cap_decodes_in_bands_within_its_bound() {
    let d = dir();
    let (w, h) = (6_400_u32, 7_941_u32);
    let (cw, ch) = (1_280_u32, 720_u32);
    assert!(u64::from(w) * u64::from(h) > 4 * MAX_IMAGE_TEXELS);
    let colour = |c: u32, r: u32| {
        let i = u8::try_from(r * 5 + c).unwrap();
        [i * 4, 255 - i, 77, if i % 2 == 1 { 128 } else { 255 }]
    };
    stream_png(&d.path().join("close.png"), w, h, |x, y| {
        colour((x / cw).min(4), (y / ch).min(10))
    });
    let encoded =
        i64::try_from(std::fs::metadata(d.path().join("close.png")).unwrap().len()).unwrap();
    let frames = ImageDef {
        rect: Some([0, 0, 5 * cw, 11 * ch]),
        grid: [5, 11],
        ..whole(0)
    };
    let sheet = load(d.path(), vec![file("close.png")], vec![frames]).unwrap();
    let (atlas, peak) = measure(|| sheet.atlas(Variant::Lo, LIMITS_8K, &|| false).unwrap());
    let pages = page_bytes(atlas.pages().len(), atlas.side());
    let bound = pages + banded_bound(encoded);
    assert!(
        peak <= bound,
        "peak {peak}, bound {bound}, encoded {encoded}"
    );
    assert!(peak >= pages + encoded, "peak {peak}");
    assert_eq!(sheet.frame_count(), 55);
    for i in 0..55 {
        let [r, g, b, a] = colour(i % 5, i / 5);
        let pre = |c: u8| u8::try_from((u32::from(c) * u32::from(a) + 127) / 255).unwrap();
        let ([x, y, ..], page) = content(&atlas, i, 1);
        assert_eq!(
            texel(&atlas, page, 0, x, y),
            [pre(r), pre(g), pre(b), a],
            "frame {i}"
        );
    }
}

#[test]
fn many_tall_thin_cells_route_within_the_bound() {
    let d = dir();
    let (w, h) = (1_100_u32, 12_000_u32);
    assert!(u64::from(w) * u64::from(h) > MAX_IMAGE_TEXELS);
    let colour = |x: u32, y: u32| {
        let [lo, hi] = u16::try_from(x).unwrap().to_le_bytes();
        [lo, hi, u8::try_from(y / 4_000).unwrap(), 255]
    };
    stream_png(&d.path().join("thin.png"), w, h, colour);
    let encoded =
        i64::try_from(std::fs::metadata(d.path().join("thin.png")).unwrap().len()).unwrap();
    let images = (0..w)
        .map(|x| ImageDef {
            rect: Some([x, (x % 3) * 4_000, 1, 4_000]),
            ..whole(0)
        })
        .collect();
    let sheet = load(d.path(), vec![file("thin.png")], images).unwrap();
    let limits = AtlasLimits {
        max_side: 8_192,
        max_layers: 2,
        reserved_layers: 0,
    };
    let (atlas, peak) = measure(|| sheet.atlas(Variant::Lo, limits, &|| false).unwrap());
    let pages = page_bytes(atlas.pages().len(), atlas.side());
    let bound = pages + banded_bound(encoded);
    assert!(
        peak <= bound,
        "peak {peak}, bound {bound}, encoded {encoded}"
    );
    for x in 0..w {
        let ([u, v, _, ch], page) = content(&atlas, x, 0);
        for v in [v, v + ch - 1] {
            assert_eq!(
                texel(&atlas, page, 0, u, v),
                colour(x, (x % 3) * 4_000),
                "cell {x}"
            );
        }
    }
}

fn stream_png16(path: &std::path::Path, w: u32, h: u32, texel: impl Fn(u32, u32) -> [u16; 4]) {
    let f = std::io::BufWriter::new(File::create(path).unwrap());
    let mut enc = png::Encoder::new(f, w, h);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Sixteen);
    enc.set_compression(png::Compression::Fast);
    enc.set_filter(png::Filter::Up);
    let mut header = enc.write_header().unwrap();
    let mut out = header.stream_writer().unwrap();
    let mut row = Vec::with_capacity(usize::try_from(w).unwrap() * 8);
    for y in 0..h {
        row.clear();
        row.extend((0..w).flat_map(|x| texel(x, y)).flat_map(u16::to_be_bytes));
        out.write_all(&row).unwrap();
    }
    out.finish().unwrap();
}

#[test]
fn one_files_routing_is_freed_before_the_next_file_is_read() {
    let d = dir();
    save(d.path(), "many.png", &solid(2_049, 16, [9, 8, 7, 255]));
    let deep = d.path().join("deep.png");
    let colour = [0x8080_u16, 0x4000, 0xFFFF, 0xFFFF];
    stream_png16(&deep, 16_384, 1_025, |_, _| colour);
    let f = File::options().write(true).open(&deep).unwrap();
    f.set_len(MAX_FILE_BYTES).unwrap();
    drop(f);
    let encoded = i64::try_from(MAX_FILE_BYTES).unwrap();
    assert_eq!(banded_bound(encoded), 129 * MIB);
    let images = |many: u32, deep: u32| {
        let mut v: Vec<ImageDef> = (0..16)
            .flat_map(|r| {
                [0, 1_024].map(|x| ImageDef {
                    rect: Some([x, r, 1_024, 1]),
                    grid: [1_024, 1],
                    ..whole(many)
                })
            })
            .collect();
        v.push(ImageDef {
            rect: Some([2_048, 0, 1, 1]),
            ..whole(many)
        });
        v.push(ImageDef {
            rect: Some([0, 0, 8, 1_025]),
            ..whole(deep)
        });
        v
    };
    let build = |files: [&str; 2], many: u32, deep: u32| {
        let sheet = load(d.path(), files.map(file).to_vec(), images(many, deep)).unwrap();
        assert_eq!(sheet.frame_count(), 32_770);
        let limits = AtlasLimits {
            max_side: 8_192,
            max_layers: 2,
            reserved_layers: 0,
        };
        let (atlas, peak) = measure(|| sheet.atlas(Variant::Lo, limits, &|| false).unwrap());
        let pages = page_bytes(atlas.pages().len(), atlas.side());
        let bound = pages + banded_bound(encoded);
        assert!(peak <= bound, "peak {peak}, bound {bound}");
        let ([x, y, ..], page) = content(&atlas, 32_769, 0);
        let want = colour.map(|v| u8::try_from((u32::from(v) + 128) / 257).unwrap());
        assert_eq!(texel(&atlas, page, 0, x, y), want);
        peak - pages
    };
    let deep_first = build(["deep.png", "many.png"], 1, 0);
    let many_first = build(["many.png", "deep.png"], 0, 1);
    assert!(
        many_first <= deep_first + (256 << 10),
        "many first {many_first}, deep first {deep_first}"
    );
}

fn growing_png(path: &std::path::Path) {
    stream_png16(path, 16_384, 1_025, |_, _| [0x8080, 0x4000, 0xFFFF, 0xFFFF]);
    let f = File::options().write(true).open(path).unwrap();
    f.set_len(1 << 20).unwrap();
}

const GROW_PAGES: u32 = 4;

fn planning_asks(sheet: &Sheet, limits: AtlasLimits) -> u32 {
    let asks = Cell::new(0_u32);
    let count = || {
        asks.set(asks.get() + 1);
        false
    };
    assert!(
        sheet
            .plan_atlas(Variant::Lo, limits, KeptLayers::NONE, &count)
            .is_ok()
    );
    asks.get()
}

fn grow_once(path: &std::path::Path, asks: &std::cell::Cell<u32>, at: u32) -> bool {
    asks.set(asks.get() + 1);
    if asks.get() == at {
        let f = File::options().write(true).open(path).unwrap();
        f.set_len(MAX_FILE_BYTES).unwrap();
    }
    false
}

#[test]
fn the_most_cells_and_a_file_grown_while_read_stay_within_the_bound() {
    let d = dir();
    let path = d.path().join("grow.png");
    growing_png(&path);
    let images = (0..64)
        .map(|r| ImageDef {
            rect: Some([0, r, 1_024, 1]),
            grid: [1_024, 1],
            ..whole(0)
        })
        .collect();
    let sheet = load(d.path(), vec![file("grow.png")], images).unwrap();
    assert_eq!(sheet.frame_count(), MAX_SKIN_FRAMES);
    let limits = AtlasLimits {
        max_side: 8_192,
        max_layers: 8,
        reserved_layers: 0,
    };
    let at = planning_asks(&sheet, limits) + GROW_PAGES + 1;
    let asks = std::cell::Cell::new(0);
    let grow = || grow_once(&path, &asks, at);
    let (atlas, peak) = measure(|| sheet.atlas(Variant::Lo, limits, &grow).unwrap());
    assert!(asks.get() >= at);
    assert_eq!(atlas.pages().len(), GROW_PAGES as usize);
    let pages = page_bytes(atlas.pages().len(), atlas.side());
    let encoded = i64::try_from(MAX_FILE_BYTES).unwrap();
    let tables = i64::try_from(ATLAS_TABLE_BYTES).unwrap();
    assert_eq!(tables, 2_457_600);
    assert!(i64::try_from(MAX_SKIN_FRAMES * CELL_TABLE_BYTES).unwrap() < tables);
    let bound = pages + tables + banded_bound(encoded);
    assert!(peak <= bound, "peak {peak}, bound {bound}");
    let without_tables = pages + banded_bound(encoded);
    assert!(
        peak > without_tables,
        "peak {peak}, bound without the tables {without_tables}"
    );
}

#[test]
fn no_files_path_is_kept_while_another_is_read() {
    let d = dir();
    let mut root = d.path().to_path_buf();
    for c in ['a', 'b', 'c', 'd', 'e'] {
        root.push(std::iter::repeat_n(c, 230).collect::<String>());
    }
    std::fs::create_dir_all(&root).unwrap();
    let canonical = std::fs::canonicalize(&root).unwrap();
    assert!(canonical.as_os_str().len() > 1_024);
    let grow_path = root.join("grow.png");
    growing_png(&grow_path);
    let mut one = Vec::new();
    solid(1, 1, [1, 2, 3, 255])
        .write_to(&mut std::io::Cursor::new(&mut one), ImageFormat::Png)
        .unwrap();
    let mut names = vec!["grow.png".to_owned()];
    for i in 1..4_096 {
        let name = format!("s{i:04}.png");
        write(&root, &name, &one);
        names.push(name);
    }
    let files = names.iter().map(|n| file(n)).collect();
    let mut images: Vec<ImageDef> = (0..60)
        .map(|r| ImageDef {
            rect: Some([0, r, 1_024, 1]),
            grid: [1_024, 1],
            ..whole(0)
        })
        .collect();
    images.extend((1..4_096).map(whole));
    let sheet = load(&root, files, images).unwrap();
    assert_eq!(sheet.frame_count(), 65_535);
    let limits = AtlasLimits {
        max_side: 8_192,
        max_layers: 8,
        reserved_layers: 0,
    };
    let at = planning_asks(&sheet, limits) + GROW_PAGES + 1;
    let asks = std::cell::Cell::new(0);
    let grow = || grow_once(&grow_path, &asks, at);
    let (atlas, peak) = measure(|| sheet.atlas(Variant::Lo, limits, &grow).unwrap());
    assert!(asks.get() >= at);
    assert_eq!(atlas.pages().len(), GROW_PAGES as usize);
    let pages = page_bytes(atlas.pages().len(), atlas.side());
    let tables = i64::try_from(ATLAS_TABLE_BYTES).unwrap();
    let bound = pages + tables + banded_bound(i64::try_from(MAX_FILE_BYTES).unwrap());
    assert!(
        peak <= bound,
        "peak {peak}, bound {bound}, over the pages {}",
        peak - pages
    );
}
