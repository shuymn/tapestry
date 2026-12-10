//! The `.cim` reader over self-made streams: each format's conversion,
//! each refusal, and the decoded bytes charged before each allocation.

use miniz_oxide::deflate::compress_to_vec_zlib;

use super::*;

/// A stream's content: the big-endian header, then `pixels`.
fn content(w: u32, h: u32, code: u32, pixels: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    for v in [w, h, code] {
        out.extend_from_slice(&v.to_be_bytes());
    }
    out.extend_from_slice(pixels);
    out
}

fn cim(w: u32, h: u32, code: u32, pixels: &[u8]) -> Vec<u8> {
    compress_to_vec_zlib(&content(w, h, code, pixels), 6)
}

fn header(w: u32, h: u32, format: CimFormat) -> CimHeader {
    CimHeader {
        dims: [w, h],
        format,
    }
}

/// The texels of a decoded image, row by row.
fn texels(image: &RgbaImage) -> Vec<[u8; 4]> {
    image.pixels().map(|p| p.0).collect()
}

/// A zlib stream of `content` whose first `pad` encoded bytes (after the
/// 2-byte zlib header) are empty stored blocks, so that nothing of the
/// content inflates before them; `pad` is a multiple of 5.
pub(crate) fn padded(content: &[u8], pad: usize) -> Vec<u8> {
    stored(&[(pad, content)])
}

/// A zlib stream of stored blocks: for each piece, `pad` encoded bytes of
/// empty stored blocks, then its bytes in one block, the last one final.
fn stored(pieces: &[(usize, &[u8])]) -> Vec<u8> {
    let mut out = vec![0x78, 0x01];
    let (mut a, mut b) = (1_u32, 0_u32);
    for (i, &(pad, bytes)) in pieces.iter().enumerate() {
        assert_eq!(pad % 5, 0);
        for _ in 0..pad / 5 {
            // A stored block, not final, of no bytes.
            out.extend_from_slice(&[0x00, 0x00, 0x00, 0xFF, 0xFF]);
        }
        let len = u16::try_from(bytes.len()).unwrap();
        out.push(u8::from(i + 1 == pieces.len()));
        out.extend_from_slice(&len.to_le_bytes());
        out.extend_from_slice(&(!len).to_le_bytes());
        out.extend_from_slice(bytes);
        for &x in bytes {
            a = (a + u32::from(x)) % 65_521;
            b = (b + a) % 65_521;
        }
    }
    out.extend_from_slice(&((b << 16) | a).to_be_bytes());
    out
}

fn failed(h: Halt) -> DecodeError {
    match h {
        Halt::Failed(e) => e,
        Halt::Cancelled => panic!("cancelled with nothing to cancel it"),
    }
}

fn decoded_within(bytes: Vec<u8>, expect: CimHeader, limit: u64) -> Result<RgbaImage, DecodeError> {
    super::decode_within(bytes, expect, limit, &|| false).map_err(failed)
}

fn decoded(bytes: Vec<u8>, expect: CimHeader) -> Result<RgbaImage, DecodeError> {
    decode(bytes, expect, &|| false).map_err(failed)
}

fn refusal(bytes: Vec<u8>, expect: CimHeader) -> DecodeError {
    decoded(bytes, expect).unwrap_err()
}

fn is_cim(e: &DecodeError, why: CimError) -> bool {
    matches!(e, DecodeError::Cim(w) if *w == why)
}

/// A format, its code, its pixels and their RGBA8.
type Conversion = (CimFormat, u32, Vec<u8>, Vec<[u8; 4]>);

// Covers: T02
#[test]
fn each_format_converts_to_rgba8() {
    let cases: [Conversion; 6] = [
        // One byte, the alpha: zero RGB with it.
        (
            CimFormat::Alpha,
            1,
            vec![0x00, 0x80, 0xFF],
            vec![[0, 0, 0, 0], [0, 0, 0, 0x80], [0, 0, 0, 255]],
        ),
        (
            CimFormat::LuminanceAlpha,
            2,
            vec![10, 200, 255, 0],
            vec![[10, 10, 10, 200], [255, 255, 255, 0]],
        ),
        (
            CimFormat::Rgb888,
            3,
            vec![1, 2, 3, 250, 251, 252],
            vec![[1, 2, 3, 255], [250, 251, 252, 255]],
        ),
        (
            CimFormat::Rgba8888,
            4,
            vec![1, 2, 3, 4, 5, 6, 7, 8],
            vec![[1, 2, 3, 4], [5, 6, 7, 8]],
        ),
        // Little-endian: 0xF800 is red, 0x07E0 green, 0x001F blue; 3 of 31
        // widens to 25 (24.68), 1 of 63 to 4 (4.05), 30 of 31 to 247.
        (
            CimFormat::Rgb565,
            5,
            [0xF800_u16, 0x07E0, 0x001F, (3 << 11) | (1 << 5) | 30]
                .iter()
                .flat_map(|v| v.to_le_bytes())
                .collect(),
            vec![
                [255, 0, 0, 255],
                [0, 255, 0, 255],
                [0, 0, 255, 255],
                [25, 4, 247, 255],
            ],
        ),
        // Red in the top nibble, alpha in the low one; 4 bits widen by 17.
        (
            CimFormat::Rgba4444,
            6,
            [0x1234_u16, 0xF00F]
                .iter()
                .flat_map(|v| v.to_le_bytes())
                .collect(),
            vec![[17, 34, 51, 68], [255, 0, 0, 255]],
        ),
    ];
    for (format, code, pixels, want) in cases {
        let w = u32::try_from(want.len()).unwrap();
        let bytes = cim(w, 1, code, &pixels);
        let probe = Inflater::new(&bytes).header(false).map(probe).unwrap();
        assert_eq!(probe.dims, [w, 1]);
        assert_eq!(probe.mode.unwrap(), Mode::Cim(format), "{format:?}");
        let image = decoded(bytes, header(w, 1, format)).unwrap();
        assert_eq!(texels(&image), want, "{format:?}");
    }
}

#[test]
fn every_field_width_widens_to_the_nearest() {
    for bits in [4, 5, 6] {
        let max = (1_u16 << bits) - 1;
        assert_eq!(widen(0, bits), 0);
        assert_eq!(widen(max, bits), 255);
        for v in 0..=max {
            let exact = f64::from(v) * 255.0 / f64::from(max);
            assert!(
                (f64::from(widen(v, bits)) - exact).abs() <= 0.5,
                "{v}/{max}"
            );
        }
    }
}

#[test]
fn rows_run_top_first() {
    let bytes = cim(2, 2, 3, &[1, 1, 1, 2, 2, 2, 3, 3, 3, 4, 4, 4]);
    let image = decoded(bytes, header(2, 2, CimFormat::Rgb888)).unwrap();
    assert_eq!(image.get_pixel(1, 0).0, [2, 2, 2, 255]);
    assert_eq!(image.get_pixel(0, 1).0, [3, 3, 3, 255]);
}

// Covers: T02
#[test]
fn a_corrupt_stream_is_refused() {
    let rgb = header(1, 1, CimFormat::Rgb888);
    // Not zlib at all: a PNG's signature.
    let png = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec();
    assert!(is_cim(&refusal(png, rgb), CimError::Zlib));
    // A checksum that does not match.
    let mut bad = cim(1, 1, 3, &[1, 2, 3]);
    let last = bad.len() - 1;
    bad[last] ^= 1;
    assert!(is_cim(&refusal(bad, rgb), CimError::Zlib));
}

// Covers: T02
#[test]
fn a_stream_short_of_its_pixels_is_refused() {
    let rgb = header(2, 1, CimFormat::Rgb888);
    // The content ends one byte short.
    let short = cim(2, 1, 3, &[1, 2, 3, 4, 5]);
    assert!(is_cim(&refusal(short, rgb), CimError::Short));
    // The file ends inside the stream.
    let mut cut = cim(2, 1, 3, &[1, 2, 3, 4, 5, 6]);
    cut.truncate(cut.len() - 5);
    assert!(is_cim(&refusal(cut, rgb), CimError::Short));
    // The file ends inside the header.
    let mut cut = cim(2, 1, 3, &[1, 2, 3, 4, 5, 6]);
    cut.truncate(4);
    assert!(is_cim(&refusal(cut, rgb), CimError::Short));
    // A prefix of a longer file is not short: its header lies past it.
    let mut cut = cim(2, 1, 3, &[1, 2, 3, 4, 5, 6]);
    cut.truncate(4);
    assert!(matches!(
        Inflater::new(&cut).header(true),
        Err(DecodeError::HeaderTooLarge)
    ));
}

// Covers: T02
#[test]
fn a_stream_past_its_pixels_is_refused() {
    let rgb = header(2, 1, CimFormat::Rgb888);
    let long = cim(2, 1, 3, &[1, 2, 3, 4, 5, 6, 7]);
    assert!(is_cim(&refusal(long, rgb), CimError::Overrun));
    // Far past them: the inflation stops at the pixels' end.
    let long = cim(2, 1, 3, &vec![9; 1 << 20]);
    assert!(is_cim(&refusal(long, rgb), CimError::Overrun));
}

// Covers: T02
#[test]
fn bytes_after_the_stream_are_refused() {
    let rgb = header(2, 1, CimFormat::Rgb888);
    let mut trailing = cim(2, 1, 3, &[1, 2, 3, 4, 5, 6]);
    trailing.push(0);
    assert!(is_cim(&refusal(trailing, rgb), CimError::Trailing));
    // A second stream after the first is trailing bytes too.
    let mut two = cim(2, 1, 3, &[1, 2, 3, 4, 5, 6]);
    two.extend(cim(2, 1, 3, &[1, 2, 3, 4, 5, 6]));
    assert!(is_cim(&refusal(two, rgb), CimError::Trailing));
}

// Covers: T02
#[test]
fn an_unknown_format_is_refused_at_the_header() {
    for code in [0, 7, u32::MAX] {
        let bytes = cim(1, 1, code, &[0; 4]);
        assert!(matches!(
            Inflater::new(&bytes).header(false),
            Err(DecodeError::Cim(CimError::Format(c))) if c == code
        ));
    }
}

#[test]
fn a_header_past_the_full_decode_cap_has_no_mode() {
    // 4 096 × 3 072 is the cap; one row more decodes by no path.
    let at = cim(4_096, 3_072, 4, &[]);
    let at = Inflater::new(&at).header(false).map(probe).unwrap();
    assert_eq!(at.mode.unwrap(), Mode::Cim(CimFormat::Rgba8888));
    let past = cim(4_096, 3_073, 4, &[]);
    let past = Inflater::new(&past).header(false).map(probe).unwrap();
    assert_eq!(past.mode.unwrap_err(), Unbanded::Format);
}

// Covers: T08
#[test]
fn a_changed_header_is_refused_before_any_pixel_memory() {
    let bytes = cim(2, 1, 3, &[1, 2, 3, 4, 5, 6]);
    assert!(matches!(
        refusal(bytes.clone(), header(1, 2, CimFormat::Rgb888)),
        DecodeError::Changed
    ));
    assert!(matches!(
        refusal(bytes, header(2, 1, CimFormat::Rgba8888)),
        DecodeError::HeaderChanged
    ));
    // An admission's dimensions past the caps are refused, never sized.
    let past = cim(4_096, 3_073, 4, &[]);
    assert!(matches!(
        refusal(past, header(4_096, 3_073, CimFormat::Rgba8888)),
        DecodeError::Refused
    ));
}

// Covers: T08
#[test]
fn decoded_bytes_are_charged_before_each_allocation() {
    // 4 × 2 RGB888: 24 native bytes, then a 32-byte RGBA8 copy.
    let pixels: Vec<u8> = (0..24).collect();
    let rgb = header(4, 2, CimFormat::Rgb888);
    let whole = cim(4, 2, 3, &pixels);
    assert!(decoded_within(whole.clone(), rgb, 24 + 32).is_ok());
    // Short of the copy: refused after the native pixels, before the copy.
    assert!(matches!(
        decoded_within(whole, rgb, 24 + 31),
        Err(DecodeError::Refused)
    ));
    // Short of the native pixels: refused before the buffer is allocated
    // or a pixel inflated, so a stream cut short is refused for the charge,
    // not for its end.
    let short = cim(4, 2, 3, &pixels[..3]);
    assert!(matches!(
        decoded_within(short.clone(), rgb, 23),
        Err(DecodeError::Refused)
    ));
    assert!(is_cim(
        &decoded_within(short, rgb, 24 + 32).unwrap_err(),
        CimError::Short
    ));
    // RGBA8888 is its own copy: the native pixels are all it charges.
    let rgba = cim(2, 1, 4, &[1, 2, 3, 4, 5, 6, 7, 8]);
    assert!(decoded_within(rgba, header(2, 1, CimFormat::Rgba8888), 8).is_ok());
    // The bound is the native pixels and their copy at the texel cap.
    assert_eq!(DECODED_BYTES, 8 * MAX_IMAGE_TEXELS);
}

#[test]
fn only_cim_names_are_read_by_it() {
    use std::path::Path;
    assert!(names(Path::new("a/b.cim")));
    assert!(names(Path::new("b.CIM")));
    assert!(!names(Path::new("b.png")));
    assert!(!names(Path::new("cim")));
    assert!(!names(Path::new("b.cim.png")));
}

// Covers: T08
#[test]
fn a_header_past_the_prefix_is_refused_on_reload_too() {
    let rgb = header(2, 1, CimFormat::Rgb888);
    let raw = content(2, 1, 3, &[1, 2, 3, 4, 5, 6]);
    let prefix = usize::try_from(HEADER_BYTES).unwrap();
    // The header's last byte is within the prefix: read whole.
    let within = padded(&raw, (prefix - 2 - 5 - 12) / 5 * 5);
    assert!(decoded(within, rgb).is_ok());
    // The header inflates only past the prefix: refused before any pixel
    // memory, at admission and at reload alike.
    let past = padded(&raw, prefix / 5 * 5 + 5);
    assert!(matches!(
        Inflater::new(&past).header(false),
        Err(DecodeError::HeaderTooLarge)
    ));
    assert!(matches!(
        Inflater::new(&past[..prefix]).header(true),
        Err(DecodeError::HeaderTooLarge)
    ));
    assert!(matches!(refusal(past, rgb), DecodeError::HeaderTooLarge));
}

#[test]
fn a_cancel_stops_the_inflation_part_way() {
    let side = 1_024;
    let pixels = vec![7_u8; 4 * side * side];
    let side = u32::try_from(side).unwrap();
    let bytes = cim(side, side, 4, &pixels);
    let expect = header(side, side, CimFormat::Rgba8888);
    let run = |stop_at: u32| {
        let asked = std::cell::Cell::new(0_u32);
        let cancel = || {
            if decode::SITE.with(std::cell::Cell::get) != Some(Site::Band) {
                return false;
            }
            asked.set(asked.get() + 1);
            asked.get() >= stop_at
        };
        let r = decode(bytes.clone(), expect, &cancel);
        (r, asked.get())
    };
    let (r, asked) = run(2);
    assert!(matches!(r, Err(Halt::Cancelled)), "{r:?}");
    assert_eq!(asked, 2);
    let (r, asked) = run(u32::MAX);
    assert_eq!(texels(&r.unwrap()), vec![[7; 4]; 1 << 20]);
    assert!(asked > 2, "{asked}");
}

#[test]
fn the_whole_decode_is_noted_after_the_inflate_steps() {
    let pixels = vec![9_u8; 4 * 512 * 1_024];
    let bytes = cim(512, 1_024, 4, &pixels);
    let expect = header(512, 1_024, CimFormat::Rgba8888);
    let _ = crate::dev::take_kinds();
    let at_steps = std::cell::RefCell::new(Vec::new());
    let cancel = || {
        if decode::SITE.with(std::cell::Cell::get) == Some(Site::Band) {
            at_steps.borrow_mut().push(crate::dev::take_kinds());
        }
        false
    };
    decode(bytes, expect, &cancel).unwrap();
    let whole = 1 << crate::dev::kind::WHOLE_DECODE;
    assert!(!at_steps.borrow().is_empty());
    assert!(at_steps.borrow().iter().all(|&k| k == 0), "{at_steps:?}");
    assert_eq!(crate::dev::take_kinds() & whole, whole);
}

#[test]
fn a_short_stream_under_large_dimensions_ends_at_its_first_step() {
    let mut bytes = stored(&[(0, &content(4_096, 3_072, 4, &[])), (0, &[])]);
    bytes.truncate(2 + 5 + HEADER_LEN);
    let expect = header(4_096, 3_072, CimFormat::Rgba8888);
    let asked = std::cell::Cell::new(0_u32);
    let cancel = || {
        if decode::SITE.with(std::cell::Cell::get) == Some(Site::Band) {
            asked.set(asked.get() + 1);
        }
        false
    };
    let e = decode(bytes, expect, &cancel).map_err(failed).unwrap_err();
    assert!(is_cim(&e, CimError::Short), "{e:?}");
    assert_eq!(asked.get(), 1);
}

fn asks(bytes: &[u8], expect: CimHeader, stop_at: u32) -> (Result<RgbaImage, Halt>, u32) {
    let asked = std::cell::Cell::new(0_u32);
    let cancel = || {
        if decode::SITE.with(std::cell::Cell::get) != Some(Site::Band) {
            return false;
        }
        asked.set(asked.get() + 1);
        asked.get() >= stop_at
    };
    let r = decode(bytes.to_vec(), expect, &cancel);
    (r, asked.get())
}

const PAD: usize = (3 << 20) / 5 * 5;

#[test]
fn a_cancel_is_asked_through_padding_in_the_pixels() {
    let head = content(1, 1, 4, &[]);
    let bytes = stored(&[(0, &head), (PAD, &[1, 2, 3, 4])]);
    let expect = header(1, 1, CimFormat::Rgba8888);
    let (r, asked) = asks(&bytes, expect, u32::MAX);
    assert_eq!(texels(&r.unwrap()), vec![[1, 2, 3, 4]]);
    assert!(asked >= 3, "{asked}");
    let (r, at) = asks(&bytes, expect, 2);
    assert!(matches!(r, Err(Halt::Cancelled)), "{r:?}");
    assert_eq!(at, 2);
}

#[test]
fn a_cancel_is_asked_through_padding_after_the_pixels() {
    let whole = content(1, 1, 4, &[1, 2, 3, 4]);
    let bytes = stored(&[(0, &whole), (PAD, &[])]);
    let expect = header(1, 1, CimFormat::Rgba8888);
    let (r, asked) = asks(&bytes, expect, u32::MAX);
    assert_eq!(texels(&r.unwrap()), vec![[1, 2, 3, 4]]);
    assert!(asked > 3, "{asked}");
    let (r, at) = asks(&bytes, expect, asked - 1);
    assert!(matches!(r, Err(Halt::Cancelled)), "{r:?}");
    assert_eq!(at, asked - 1);
}

#[test]
fn a_cancel_is_asked_before_the_conversion() {
    let pixels = [10, 20, 30, 40];
    let converted = cim(2, 1, 2, &pixels);
    let native = cim(1, 1, 4, &pixels);
    let (r, converted_asks) = asks(
        &converted,
        header(2, 1, CimFormat::LuminanceAlpha),
        u32::MAX,
    );
    assert_eq!(
        texels(&r.unwrap()),
        vec![[10, 10, 10, 20], [30, 30, 30, 40]]
    );
    let (r, native_asks) = asks(&native, header(1, 1, CimFormat::Rgba8888), u32::MAX);
    assert_eq!(texels(&r.unwrap()), vec![[10, 20, 30, 40]]);
    assert_eq!(converted_asks, native_asks + 1);
    let (r, _) = asks(
        &converted,
        header(2, 1, CimFormat::LuminanceAlpha),
        converted_asks,
    );
    assert!(matches!(r, Err(Halt::Cancelled)), "{r:?}");
}
