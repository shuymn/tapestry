//! A skin's `.cim` images on the skin images' one path: admission reads
//! and checks their header through the reader, and the atlas reads them
//! again through it and draws their pixels; their refusals carry their
//! reasons. Every file is made here.

mod image_support;

use image_support::{LIMITS, atlas, content, dir, file, load, load_files, texel, whole, write};
use miniz_oxide::deflate::compress_to_vec_zlib;
use skin_model::{
    AdmitError, CimError, FileAt, FileDef, ImageDef, ImageError, Root, SheetBuilder, TexelCap,
    Unbanded, Variant,
};

const AT0: FileAt = FileAt { file: 0, hi: false };

/// Whether an error is the refusal a case expects.
type Refused = fn(&ImageError) -> bool;

fn cim(w: u32, h: u32, code: u32, pixels: &[u8]) -> Vec<u8> {
    let mut raw = Vec::new();
    for v in [w, h, code] {
        raw.extend_from_slice(&v.to_be_bytes());
    }
    raw.extend_from_slice(pixels);
    compress_to_vec_zlib(&raw, 6)
}

/// A `w`×`h` RGB888 image whose texel (x, y) is `[x, y, 7]`.
fn ramp(w: u32, h: u32) -> Vec<u8> {
    let mut out = Vec::new();
    for y in 0..h {
        for x in 0..w {
            out.extend_from_slice(&[x as u8, y as u8, 7]);
        }
    }
    out
}

// Covers: T02
#[test]
fn a_skin_draws_a_cim_image() {
    let d = dir();
    write(d.path(), "ramp.cim", &cim(8, 4, 3, &ramp(8, 4)));
    let cut = ImageDef {
        rect: Some([2, 1, 4, 2]),
        ..whole(0)
    };
    let sheet = load(d.path(), vec![file("ramp.cim")], vec![cut]).unwrap();
    let a = atlas(&sheet);
    let ([l, t, w, h], page) = content(&a, 0, 1);
    assert_eq!([w, h], [4, 2]);
    for dy in 0..h {
        for dx in 0..w {
            let want = [2 + dx as u8, 1 + dy as u8, 7, 255];
            assert_eq!(texel(&a, page, 0, l + dx, t + dy), want, "({dx}, {dy})");
        }
    }
}

/// An alpha-format image keeps its alpha through the atlas: zero RGB,
/// premultiplied as it is, each texel's alpha as stored.
// Covers: T02
#[test]
fn an_alpha_cim_keeps_its_alpha_in_the_atlas() {
    let d = dir();
    write(d.path(), "a.cim", &cim(4, 1, 1, &[0, 64, 128, 255]));
    let sheet = load_files(d.path(), &["a.cim"]).unwrap();
    let a = atlas(&sheet);
    let ([l, t, ..], page) = content(&a, 0, 1);
    let got: Vec<[u8; 4]> = (0..4).map(|x| texel(&a, page, 0, l + x, t)).collect();
    assert_eq!(
        got,
        [[0, 0, 0, 0], [0, 0, 0, 64], [0, 0, 0, 128], [0, 0, 0, 255]]
    );
}

#[test]
fn a_cim_name_is_read_in_any_case() {
    let d = dir();
    write(d.path(), "a.CIM", &cim(2, 2, 4, &[255; 16]));
    let mut b = SheetBuilder::new(&Root::new(d.path()).unwrap());
    let f = b.admit_file(file("a.CIM")).unwrap();
    assert_eq!(b.file_dims(f), Some([2, 2]));
}

// Covers: T08
#[test]
fn admission_refuses_a_cim_by_its_header() {
    let d = dir();
    let cases: [(&str, Vec<u8>, Refused); 6] = [
        ("wide.cim", cim(16_385, 1, 4, &[]), |e| {
            matches!(
                e,
                ImageError::TooWide {
                    at: AT0,
                    w: 16_385,
                    h: 1
                }
            )
        }),
        // One row past the full-decode cap: a `.cim` is never decoded in
        // bands.
        ("big.cim", cim(4_096, 3_073, 4, &[]), |e| {
            matches!(
                e,
                ImageError::TooManyTexels {
                    at: AT0,
                    cap: TexelCap::FullDecode(Unbanded::Format)
                }
            )
        }),
        ("empty.cim", cim(0, 4, 4, &[]), |e| {
            matches!(e, ImageError::EmptyFile { at: AT0 })
        }),
        ("format.cim", cim(1, 1, 9, &[0; 4]), |e| {
            matches!(
                e,
                ImageError::Cim {
                    at: AT0,
                    why: CimError::Format(9)
                }
            )
        }),
        ("zlib.cim", b"not a zlib stream at all".to_vec(), |e| {
            matches!(
                e,
                ImageError::Cim {
                    at: AT0,
                    why: CimError::Zlib
                }
            )
        }),
        ("cut.cim", cim(2, 2, 4, &[0; 16])[..5].to_vec(), |e| {
            matches!(
                e,
                ImageError::Cim {
                    at: AT0,
                    why: CimError::Short
                }
            )
        }),
    ];
    for (name, bytes, refused) in cases {
        write(d.path(), name, &bytes);
        let e = load_files(d.path(), &[name]).unwrap_err();
        assert!(refused(&e), "{name}: {e:?}");
    }
    // At the cap, the header alone is admitted: no pixel is read.
    write(d.path(), "cap.cim", &cim(4_096, 3_072, 4, &[]));
    load_files(d.path(), &["cap.cim"]).unwrap();
}

// Covers: T08
#[test]
fn the_atlas_reads_a_cim_again_through_the_reader() {
    let d = dir();
    let good = cim(2, 2, 3, &ramp(2, 2));
    // Each rewrite between admission and the atlas, and its refusal there.
    let mut trailing = good.clone();
    trailing.push(0);
    let cases: [(Vec<u8>, Refused); 5] = [
        (cim(2, 2, 3, &ramp(2, 2)[..11]), |e| {
            matches!(
                e,
                ImageError::Cim {
                    at: AT0,
                    why: CimError::Short
                }
            )
        }),
        (cim(2, 2, 3, &[ramp(2, 2), vec![0]].concat()), |e| {
            matches!(
                e,
                ImageError::Cim {
                    at: AT0,
                    why: CimError::Overrun
                }
            )
        }),
        (trailing, |e| {
            matches!(
                e,
                ImageError::Cim {
                    at: AT0,
                    why: CimError::Trailing
                }
            )
        }),
        (cim(4, 1, 3, &ramp(4, 1)), |e| {
            matches!(e, ImageError::DimensionsChanged { at: AT0 })
        }),
        (cim(2, 2, 4, &[0; 16]), |e| {
            matches!(e, ImageError::HeaderChanged { at: AT0 })
        }),
    ];
    for (rewritten, refused) in cases {
        write(d.path(), "a.cim", &good);
        let sheet = load_files(d.path(), &["a.cim"]).unwrap();
        write(d.path(), "a.cim", &rewritten);
        let e = sheet.atlas(Variant::Lo, LIMITS, &|| false).unwrap_err();
        let skin_model::AtlasError::Image(e) = e else {
            panic!("{e:?}");
        };
        assert!(refused(&e), "{e:?}");
    }
}

// Covers: T08
#[test]
fn a_validating_decode_reads_a_cim_through_the_reader() {
    let d = dir();
    write(d.path(), "a.cim", &cim(2, 1, 3, &ramp(2, 1)));
    let mut b = SheetBuilder::new(&Root::new(d.path()).unwrap());
    let f = b.admit_file(file("a.cim")).unwrap();
    b.validate_file(f, &|| false).unwrap();
    write(d.path(), "a.cim", &cim(2, 1, 3, &ramp(1, 1)));
    let mut b = SheetBuilder::new(&Root::new(d.path()).unwrap());
    let f = b.admit_file(file("a.cim")).unwrap();
    let e = b.validate_file(f, &|| false).unwrap_err().unwrap();
    assert!(
        matches!(
            e,
            ImageError::Cim {
                at: AT0,
                why: CimError::Short
            }
        ),
        "{e:?}"
    );
}

#[test]
fn a_cim_s_hi_version_is_twice_its_size() {
    let d = dir();
    write(d.path(), "a.cim", &cim(2, 1, 3, &ramp(2, 1)));
    write(d.path(), "a@2x.cim", &cim(4, 2, 3, &ramp(4, 2)));
    let mut b = SheetBuilder::new(&Root::new(d.path()).unwrap());
    b.admit_file(FileDef {
        path: "a.cim".into(),
        hi: Some("a@2x.cim".into()),
    })
    .unwrap();
    b.add_image(whole(0)).unwrap();
    let sheet = b.finish();
    let hi = sheet.atlas(Variant::Hi, LIMITS, &|| false).unwrap();
    let ([l, t, w, h], page) = content(&hi, 0, 1);
    assert_eq!([w, h], [4, 2]);
    assert_eq!(texel(&hi, page, 0, l + 3, t + 1), [3, 1, 7, 255]);
    // An @2x version of another size is refused as any file's is.
    write(d.path(), "a@2x.cim", &cim(4, 4, 3, &ramp(4, 4)));
    let e = SheetBuilder::new(&Root::new(d.path()).unwrap())
        .admit_file(FileDef {
            path: "a.cim".into(),
            hi: Some("a@2x.cim".into()),
        })
        .unwrap_err();
    assert!(matches!(
        e,
        AdmitError::File(ImageError::HiSizeMismatch { file: 0 })
    ));
}

/// A zlib stream of `raw` whose first `pad` encoded bytes after its
/// 2-byte header are empty stored blocks (`pad` a multiple of 5), so no
/// byte of `raw` inflates before them.
fn padded(raw: &[u8], pad: usize) -> Vec<u8> {
    let len = u16::try_from(raw.len()).unwrap();
    let mut out = vec![0x78, 0x01];
    for _ in 0..pad / 5 {
        out.extend_from_slice(&[0x00, 0x00, 0x00, 0xFF, 0xFF]);
    }
    out.push(0x01);
    out.extend_from_slice(&len.to_le_bytes());
    out.extend_from_slice(&(!len).to_le_bytes());
    out.extend_from_slice(raw);
    let (mut a, mut b) = (1_u32, 0_u32);
    for &x in raw {
        a = (a + u32::from(x)) % 65_521;
        b = (b + a) % 65_521;
    }
    out.extend_from_slice(&((b << 16) | a).to_be_bytes());
    out
}

/// Admission reads a header from at most the file's first 1 MiB, and so
/// does the atlas's reload: a file rewritten after admission whose header
/// matches but completes only past that prefix is refused before any
/// pixel memory.
// Covers: T08
#[test]
fn a_reload_reads_the_header_from_the_same_prefix() {
    let d = dir();
    let mut raw = Vec::new();
    for v in [2_u32, 1, 3] {
        raw.extend_from_slice(&v.to_be_bytes());
    }
    raw.extend_from_slice(&ramp(2, 1));
    write(d.path(), "a.cim", &compress_to_vec_zlib(&raw, 6));
    let sheet = load_files(d.path(), &["a.cim"]).unwrap();
    let prefix = usize::try_from(skin_model::HEADER_BYTES).unwrap();
    write(d.path(), "a.cim", &padded(&raw, prefix / 5 * 5 + 5));
    let e = sheet.atlas(Variant::Lo, LIMITS, &|| false).unwrap_err();
    assert!(
        matches!(
            e,
            skin_model::AtlasError::Image(ImageError::HeaderTooLarge { at: AT0 })
        ),
        "{e:?}"
    );
    // Admission refuses the same file the same way.
    let e = load_files(d.path(), &["a.cim"]).unwrap_err();
    assert!(matches!(e, ImageError::HeaderTooLarge { at: AT0 }), "{e:?}");
}
