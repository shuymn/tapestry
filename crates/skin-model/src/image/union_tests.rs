use std::cell::{Cell as Counter, RefCell};
use std::path::Path;

use ::image::{ImageFormat, Rgba, RgbaImage};

use super::decode::{SITE, Site};
use super::*;
use crate::atlas::AtlasError;
use crate::atlas::pack::{PLAN_BATCH, UNION_UNITS};
use crate::quad::Filter;
use crate::{Root, SheetBuilder};

const FILES: u32 = 40;

fn png(dir: &Path, name: &str) {
    RgbaImage::from_pixel(8, 8, Rgba([1, 2, 3, 255]))
        .save_with_format(dir.join(name), ImageFormat::Png)
        .unwrap();
}

fn sheet(dir: &Path, names: &[String], grid: [u16; 2], solid: u8) -> Sheet {
    let mut b = SheetBuilder::new(&Root::new(dir).unwrap());
    for name in names {
        let file = b
            .admit_file(FileDef {
                path: name.clone(),
                hi: None,
            })
            .unwrap();
        b.add_image(ImageDef {
            file,
            rect: None,
            grid,
            cycle: None,
            filter: Filter::Nearest,
        })
        .unwrap();
    }
    b.add_solid_image(SolidImageDef {
        size: [4, 4],
        color: [solid, 0, 0, 255],
        filter: Filter::Nearest,
        grid: None,
    })
    .unwrap();
    b.finish()
}

fn sheets() -> (tempfile::TempDir, Sheet, Sheet) {
    let dir = tempfile::tempdir().unwrap();
    let names: Vec<String> = (0..FILES).map(|f| format!("f{f}.png")).collect();
    for n in &names {
        png(dir.path(), n);
    }
    png(dir.path(), "own.png");
    let a = sheet(dir.path(), &names, [2, 2], 1);
    let mut rev: Vec<String> = names.iter().rev().cloned().collect();
    rev.push("own.png".to_owned());
    let b = sheet(dir.path(), &rev, [1, 1], 2);
    (dir, a, b)
}

fn expected_units(a: &Sheet, b: &Sheet) -> u64 {
    let mut files: Vec<&File> = a.files.iter().collect();
    let mut units = a.cells.len() as u64;
    for c in b.cells.iter() {
        if let CellSource::File(f) = c.source {
            let file = &b.files[f as usize];
            match files
                .iter()
                .position(|g| g.lo == file.lo && g.hi == file.hi)
            {
                Some(i) => units += i as u64 + 1,
                None => {
                    units += files.len() as u64;
                    files.push(file);
                }
            }
        }
        units += 1;
    }
    units
}

type Asks = Vec<(Site, u64)>;

fn union(a: &Sheet, b: &Sheet, stop: usize) -> (Result<Option<Sheet>, AtlasError>, Asks) {
    UNION_UNITS.with(|c| c.set(0));
    let asks = RefCell::new(Vec::new());
    let cancel = || {
        let mut asks = asks.borrow_mut();
        asks.push((
            SITE.with(Counter::get).unwrap(),
            UNION_UNITS.with(Counter::get),
        ));
        asks.len() == stop
    };
    let r = a.union_checked(b, &cancel);
    (r, asks.into_inner())
}

#[test]
fn a_union_asks_after_every_batch_of_its_units() {
    let (_dir, a, b) = sheets();
    let (r, asks) = union(&a, &b, 0);
    let u = r.unwrap().unwrap();
    let total = UNION_UNITS.with(Counter::get);

    let expected = expected_units(&a, &b);
    assert_eq!(total, expected, "control");
    assert!(total > 3 * PLAN_BATCH as u64, "control: {total}");

    assert_eq!(
        asks.len() as u64,
        total / PLAN_BATCH as u64,
        "asks: {asks:?}"
    );
    for (k, &(site, units)) in asks.iter().enumerate() {
        assert_eq!(site, Site::UnionWork, "site at {k}");
        assert_eq!(units, (k as u64 + 1) * PLAN_BATCH as u64, "bound at {k}");
    }

    let plain = a.union(&b).unwrap();
    assert_eq!(
        format!("{:?}", u.cells),
        format!("{:?}", plain.cells),
        "same"
    );
    assert_eq!(u.files.len(), plain.files.len(), "same");
    assert_eq!(u32::try_from(u.files.len()).unwrap(), FILES + 1, "same");

    for k in 1..=asks.len() {
        let (r, seen) = union(&a, &b, k);
        assert!(
            matches!(r, Err(AtlasError::Cancelled)),
            "stop at {k}: {r:?}"
        );
        assert_eq!(seen.len(), k, "stop at {k}");
        assert_eq!(
            UNION_UNITS.with(Counter::get),
            (k * PLAN_BATCH) as u64,
            "stop at {k}"
        );
    }
}

#[test]
fn a_union_of_another_folder_is_none_unasked() {
    let (_dir, a, _) = sheets();
    let (_other, _, b) = sheets();
    let (r, asks) = union(&a, &b, 1);
    assert!(matches!(r, Ok(None)), "{r:?}");
    assert!(asks.is_empty(), "{asks:?}");
}
