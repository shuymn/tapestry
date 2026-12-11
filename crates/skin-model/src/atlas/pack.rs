#![deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]

use etagere::{AllocatorOptions, AtlasAllocator, size2};

use super::{ALIGN, GUTTER, MIN_PAGE_SIDE, PAGE_SIDE_STEP};
use crate::image::decode::{self, Site};

pub(crate) const PLAN_BATCH: usize = 256;

#[cfg(test)]
thread_local! {
    pub(crate) static RECT_UNITS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    pub(crate) static SIDE_STARTS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    pub(crate) static PLACE_ATTEMPTS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    pub(crate) static ALLOC_CALLS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    pub(crate) static PLACED: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    pub(crate) static PACKINGS_HERE: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    pub(crate) static UNION_UNITS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
pub(crate) fn bump(counter: &'static std::thread::LocalKey<std::cell::Cell<u64>>) {
    counter.with(|c| c.set(c.get() + 1));
}

pub(crate) struct Work<'a> {
    cancel: Option<&'a dyn Fn() -> bool>,
    count: usize,
}

impl<'a> Work<'a> {
    pub(crate) fn new(cancel: &'a dyn Fn() -> bool) -> Self {
        Self {
            cancel: Some(cancel),
            count: 0,
        }
    }

    pub(crate) const fn never() -> Self {
        Self {
            cancel: None,
            count: 0,
        }
    }

    pub(crate) fn unit(&mut self, site: Site) -> Result<(), PackError> {
        if self.cancel.is_none() {
            return Ok(());
        }
        #[cfg(test)]
        if site == Site::PlanPlaceWork {
            bump(&PLACE_ATTEMPTS);
        }
        #[cfg(any(test, feature = "dev-tools"))]
        crate::dev::work_unit();
        self.count += 1;
        if self.count >= PLAN_BATCH {
            self.phase(site)
        } else {
            Ok(())
        }
    }

    pub(crate) fn phase(&mut self, site: Site) -> Result<(), PackError> {
        let Some(cancel) = self.cancel else {
            return Ok(());
        };
        self.count = 0;
        decode::checkpoint(cancel, site).map_err(|_| PackError::Cancelled)
    }
}

/// `etagere` 0.3.0 numbers its items with `u16`, `u16::MAX` meaning none.
/// With one column and no deallocation, an allocator starts with one item
/// and each allocation adds at most two: one when it splits the free shelf
/// it lands on, one when it splits the free item it takes. So `N`
/// allocations make at most `1 + 2N` items, and `N = 32 767` keeps that
/// within 65 535.
pub(crate) const MAX_CELLS_PER_PAGE: usize = 32_767;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Place {
    pub page: u32,
    pub alloc: [u32; 4],
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Packing {
    pub side: u32,
    pub pages: u32,
    pub places: Vec<Place>,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum PackError {
    TooManyPages,
    Misaligned,
    Cancelled,
}

fn round_up(n: u32, to: u32) -> Option<u32> {
    n.checked_add(to - 1).map(|n| n / to * to)
}

pub(crate) fn padded([w, h]: [u32; 2]) -> Option<[u32; 2]> {
    let pad = |n: u32| n.checked_add(2 * GUTTER).and_then(|n| round_up(n, ALIGN));
    Some([pad(w)?, pad(h)?])
}

pub(crate) fn side_cap(max_side: u32) -> u32 {
    max_side / PAGE_SIDE_STEP * PAGE_SIDE_STEP
}

pub(crate) fn candidates(
    padded: &[[u32; 2]],
    cap: u32,
    min_side: u32,
) -> impl Iterator<Item = u32> {
    let largest = padded.iter().flatten().copied().max().unwrap_or(0);
    let start = round_up(largest.max(MIN_PAGE_SIDE).max(min_side), PAGE_SIDE_STEP);
    std::iter::successors(start, |s| s.checked_add(PAGE_SIDE_STEP)).take_while(move |&s| s <= cap)
}

pub(crate) fn order(padded: &[[u32; 2]]) -> Vec<usize> {
    let mut order: Vec<usize> = (0..padded.len()).collect();
    order.sort_unstable_by_key(|&i| {
        let [w, h] = padded.get(i).copied().unwrap_or([0, 0]);
        (std::cmp::Reverse(h), std::cmp::Reverse(w), i)
    });
    order
}

fn allocator(side: i32, align: u32) -> AtlasAllocator {
    let a = i32::try_from(align).unwrap_or(1);
    AtlasAllocator::with_options(
        size2(side, side),
        &AllocatorOptions {
            alignment: size2(a, a),
            vertical_shelves: false,
            num_columns: 1,
        },
    )
}

#[cfg(test)]
pub(crate) fn pack_side(
    padded: &[[u32; 2]],
    order: &[usize],
    side: u32,
    max_pages: u32,
    per_page: usize,
) -> Result<Option<Packing>, PackError> {
    pack_side_aligned(
        padded,
        order,
        side,
        max_pages,
        per_page,
        ALIGN,
        &mut Work::never(),
    )
}

pub(crate) fn pack_side_aligned(
    padded: &[[u32; 2]],
    order: &[usize],
    side: u32,
    max_pages: u32,
    per_page: usize,
    align: u32,
    work: &mut Work<'_>,
) -> Result<Option<Packing>, PackError> {
    let align = align.max(1);
    let Ok(side_i) = i32::try_from(side) else {
        return Ok(None);
    };
    let mut pages: Vec<(AtlasAllocator, usize)> = Vec::new();
    let mut places = vec![
        Place {
            page: 0,
            alloc: [0; 4],
        };
        padded.len()
    ];
    work.phase(Site::PlanPlace)?;
    for &i in order {
        let Some(&[w, h]) = padded.get(i) else {
            continue;
        };
        let (Ok(w), Ok(h)) = (i32::try_from(w), i32::try_from(h)) else {
            return Ok(None);
        };
        let size = size2(w, h);
        let mut existing = None;
        for (page, (alloc, count)) in (0_u32..).zip(pages.iter_mut()) {
            if *count >= per_page {
                continue;
            }
            #[cfg(test)]
            bump(&ALLOC_CALLS);
            let a = alloc.allocate(size);
            work.unit(Site::PlanPlaceWork)?;
            if let Some(a) = a {
                #[cfg(test)]
                bump(&PLACED);
                *count += 1;
                existing = Some((page, a.rectangle));
                break;
            }
        }
        let (page, r) = if let Some(place) = existing {
            place
        } else {
            let page = u32::try_from(pages.len()).unwrap_or(u32::MAX);
            if page >= max_pages || per_page == 0 {
                return Ok(None);
            }
            let mut alloc = allocator(side_i, align);
            #[cfg(test)]
            bump(&ALLOC_CALLS);
            let a = alloc.allocate(size);
            work.unit(Site::PlanPlaceWork)?;
            let Some(a) = a else {
                return Ok(None);
            };
            #[cfg(test)]
            bump(&PLACED);
            pages.push((alloc, 1));
            (page, a.rectangle)
        };
        let rect = [r.min.x, r.min.y, r.width(), r.height()].map(|v| u32::try_from(v).ok());
        let [Some(x), Some(y), Some(rw), Some(rh)] = rect else {
            return Err(PackError::Misaligned);
        };
        let aligned = [x, y, rw, rh].iter().all(|v| v % align == 0);
        let [pw, ph] = [w, h].map(|v| u32::try_from(v).unwrap_or(u32::MAX));
        if !aligned || rw < pw || rh < ph || x + rw > side || y + rh > side {
            return Err(PackError::Misaligned);
        }
        if let Some(p) = places.get_mut(i) {
            *p = Place {
                page,
                alloc: [x, y, rw, rh],
            };
        }
    }
    Ok(Some(Packing {
        side,
        pages: u32::try_from(pages.len()).unwrap_or(u32::MAX),
        places,
    }))
}

pub(crate) fn cost(reserved: u32, pages: u32, side: u32) -> u64 {
    (u64::from(reserved) + u64::from(pages)) * u64::from(side) * u64::from(side)
}

fn least_cost(reserved: u32, area: u64, side: u32) -> u64 {
    let s2 = u64::from(side) * u64::from(side);
    let reserved = u64::from(reserved) * s2;
    (reserved + s2).max(reserved.saturating_add(area))
}

pub(crate) fn pack(
    padded: &[[u32; 2]],
    cap: u32,
    max_pages: u32,
    reserved: u32,
    min_side: u32,
    work: &mut Work<'_>,
) -> Result<Packing, PackError> {
    work.phase(Site::PlanSort)?;
    if padded.is_empty() {
        work.phase(Site::PlanScan)?;
        let Some(side) = candidates(padded, cap, min_side).next() else {
            return Err(PackError::TooManyPages);
        };
        return Ok(Packing {
            side,
            pages: 0,
            places: Vec::new(),
        });
    }
    let order = order(padded);
    work.phase(Site::PlanScan)?;
    let area = padded
        .iter()
        .map(|&[w, h]| u64::from(w) * u64::from(h))
        .sum::<u64>();
    let mut best: Option<Packing> = None;
    for side in candidates(padded, cap, min_side) {
        let pages = match &best {
            Some(b) => {
                let old = cost(reserved, b.pages, b.side);
                if least_cost(reserved, area, side) > old {
                    break;
                }
                let s2 = u64::from(side) * u64::from(side);
                let within = (old / s2).saturating_sub(u64::from(reserved));
                u32::try_from(within).unwrap_or(u32::MAX).min(max_pages)
            }
            None => max_pages,
        };
        #[cfg(test)]
        bump(&SIDE_STARTS);
        work.phase(Site::PlanSide)?;
        if let Some(p) =
            pack_side_aligned(padded, &order, side, pages, MAX_CELLS_PER_PAGE, ALIGN, work)?
        {
            best = Some(p);
        }
    }
    best.ok_or(PackError::TooManyPages)
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::{
        MAX_CELLS_PER_PAGE, Work, candidates, cost, order, pack, pack_side, padded, side_cap,
    };

    fn overlap(a: [u32; 4], b: [u32; 4]) -> bool {
        a[0] < b[0] + b[2] && b[0] < a[0] + a[2] && a[1] < b[1] + b[3] && b[1] < a[1] + a[3]
    }

    #[test]
    fn a_full_count_of_tiny_cells_splits_at_the_page_cap() {
        let sizes = vec![padded([1, 1]).unwrap(); 65_536];
        assert_eq!(sizes[0], [24, 24]);
        let order = order(&sizes);
        let p = pack_side(&sizes, &order, 8_192, 64, MAX_CELLS_PER_PAGE)
            .unwrap()
            .unwrap();
        assert_eq!(MAX_CELLS_PER_PAGE, 32_767);
        assert_eq!(p.pages, 3);
        let mut per_page = [0_usize; 3];
        for place in &p.places {
            per_page[place.page as usize] += 1;
        }
        assert_eq!(per_page, [32_767, 32_767, 2]);
        let blocks = 8_192 / 8;
        let mut taken = vec![false; 3 * blocks * blocks];
        for place in &p.places {
            let [x, y, w, h] = place.alloc.map(|v| v as usize / 8);
            assert!(w >= 3 && h >= 3, "{place:?}");
            for by in y..y + h {
                for bx in x..x + w {
                    let at = (place.page as usize * blocks + by) * blocks + bx;
                    assert!(!taken[at], "{place:?} overlaps at block {bx}, {by}");
                    taken[at] = true;
                }
            }
        }
    }

    #[test]
    fn the_largest_side_fits_etagere() {
        // etagere asserts each side fits u16 and the area i32.
        assert!(u16::try_from(super::super::MAX_PAGE_SIDE).is_ok());
        let area = i64::from(super::super::MAX_PAGE_SIDE).pow(2);
        assert!(i32::try_from(area).is_ok());
        assert_eq!(side_cap(8_192), 8_192);
        assert_eq!(side_cap(8_191), 8_064);
        assert_eq!(side_cap(300), 256);
        assert_eq!(side_cap(127), 0);
    }

    #[test]
    fn a_side_between_powers_of_two_is_chosen_when_cheaper() {
        let mut sizes = vec![[2_064, 2_064]];
        sizes.extend([[2_048, 2_048]; 30]);
        sizes.extend([[1_936, 1_096]; 6]);
        let p = pack(&sizes, 8_192, 64, 1, 0, &mut Work::never()).unwrap();
        assert_eq!((p.side, p.pages), (4_224, 9));
        let chosen = cost(1, p.pages, p.side);
        assert_eq!(chosen, 10 * 4_224 * 4_224);
        let order = order(&sizes);
        for side in [4_096, 8_192] {
            let q = pack_side(&sizes, &order, side, 64, MAX_CELLS_PER_PAGE)
                .unwrap()
                .unwrap();
            assert!(cost(1, q.pages, side) > chosen, "{side}: {}", q.pages);
        }
        assert_eq!(
            pack(&sizes, 8_192, 64, 1, 0, &mut Work::never()).unwrap(),
            p
        );
    }

    fn cells() -> impl Strategy<Value = Vec<[u32; 2]>> {
        prop::collection::vec((0_u32..600, 0_u32..600), 1..300)
            .prop_map(|v| v.into_iter().map(|(w, h)| [w + 1, h + 1]).collect())
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(48))]

        #[test]
        fn packing_places_every_cell_once_aligned_and_apart(
            contents in cells(),
            side_exp in 9_u32..14,
            layers in 1_u32..20,
            reserved in 0_u32..3,
        ) {
            let cap = 1_u32 << side_exp;
            let sizes: Vec<[u32; 2]> = contents.iter().map(|&c| padded(c).unwrap()).collect();
            let largest = sizes.iter().flatten().copied().max().unwrap();
            prop_assume!(largest <= cap);
            let Ok(p) = pack(&sizes, cap, layers, reserved, 0, &mut Work::never()) else {
                let order = order(&sizes);
                for side in candidates(&sizes, cap, 0) {
                    let fit = pack_side(&sizes, &order, side, layers, MAX_CELLS_PER_PAGE).unwrap();
                    prop_assert!(fit.is_none());
                }
                return Ok(());
            };
            prop_assert!(p.pages >= 1 && p.pages <= layers);
            prop_assert!(p.side.is_multiple_of(128) && p.side >= 256 && p.side <= cap);
            prop_assert_eq!(p.places.len(), sizes.len());
            for (i, (place, size)) in p.places.iter().zip(&sizes).enumerate() {
                let [x, y, w, h] = place.alloc;
                prop_assert!(place.page < p.pages);
                prop_assert!(x % 8 == 0 && y % 8 == 0 && w % 8 == 0 && h % 8 == 0, "{:?}", place);
                prop_assert!(w >= size[0] && h >= size[1]);
                prop_assert!(x + w <= p.side && y + h <= p.side);
                for other in &p.places[..i] {
                    if other.page == place.page {
                        prop_assert!(!overlap(other.alloc, place.alloc));
                    }
                }
            }
            let order = order(&sizes);
            let want = |pages: u32, side: u32| (u64::from(reserved + pages) * u64::from(side) * u64::from(side), pages);
            for side in candidates(&sizes, cap, 0) {
                if let Some(q) = pack_side(&sizes, &order, side, layers, MAX_CELLS_PER_PAGE).unwrap() {
                    prop_assert!(want(p.pages, p.side) <= want(q.pages, q.side));
                }
            }
            prop_assert_eq!(pack(&sizes, cap, layers, reserved, 0, &mut Work::never()).unwrap(), p);
        }
    }
}
