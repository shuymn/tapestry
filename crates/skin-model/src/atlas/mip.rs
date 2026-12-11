#![deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]

use image::RgbaImage;

use super::GUTTER;

pub(crate) fn premultiply(c: u8, a: u8) -> u8 {
    u8::try_from((u16::from(c) * u16::from(a) + 127) / 255).unwrap_or(u8::MAX)
}

fn to_usize(n: u32) -> usize {
    usize::try_from(n).unwrap_or(usize::MAX)
}

pub(crate) fn blit(
    page: &mut [u8],
    side: u32,
    src: &RgbaImage,
    src_rect: [u32; 4],
    alloc: [u32; 4],
) {
    let [_, _, w, h] = src_rect;
    if w == 0 || h == 0 {
        return;
    }
    scatter(page, side, src, 0, src_rect, alloc);
    complete(page, side, h, alloc);
}

pub(crate) fn scatter(
    page: &mut [u8],
    side: u32,
    band: &RgbaImage,
    band_top: u32,
    src_rect: [u32; 4],
    alloc: [u32; 4],
) {
    let [sx, sy, w, h] = src_rect;
    let [ax, ay, aw, _] = alloc;
    if w == 0 || h == 0 {
        return;
    }
    let first = sy.max(band_top);
    let end = sy
        .saturating_add(h)
        .min(band_top.saturating_add(band.height()));
    let band_w = to_usize(band.width());
    let raw = band.as_raw();
    for y in first..end {
        let dy = GUTTER + (y - sy);
        let start = (to_usize(ay + dy) * to_usize(side) + to_usize(ax)) * 4;
        let Some(row) = page.get_mut(start..start + to_usize(aw) * 4) else {
            continue;
        };
        let by = to_usize(y - band_top);
        for (dx, texel) in (0..aw).zip(row.as_chunks_mut::<4>().0) {
            let rx = sx + dx.saturating_sub(GUTTER).min(w - 1);
            let at = (by * band_w + to_usize(rx)) * 4;
            let Some(&[r, g, b, a]) = raw.get(at..at + 4) else {
                continue;
            };
            *texel = [premultiply(r, a), premultiply(g, a), premultiply(b, a), a];
        }
    }
}

pub(crate) fn complete(page: &mut [u8], side: u32, h: u32, alloc: [u32; 4]) {
    let [ax, ay, aw, ah] = alloc;
    if h == 0 {
        return;
    }
    let row_at = |dy: u32| (to_usize(ay + dy) * to_usize(side) + to_usize(ax)) * 4;
    let len = to_usize(aw) * 4;
    let last = GUTTER + h - 1;
    for dy in (0..GUTTER).chain(last + 1..ah) {
        let from = row_at(if dy < GUTTER { GUTTER } else { last });
        let to = row_at(dy);
        let fits = |at: usize| at.checked_add(len).is_some_and(|e| e <= page.len());
        if fits(from) && fits(to) {
            page.copy_within(from..from + len, to);
        }
    }
}

pub(crate) fn blit_solid(page: &mut [u8], side: u32, [r, g, b, a]: [u8; 4], alloc: [u32; 4]) {
    let [ax, ay, aw, ah] = alloc;
    let texel = [premultiply(r, a), premultiply(g, a), premultiply(b, a), a];
    for dy in 0..ah {
        let start = (to_usize(ay + dy) * to_usize(side) + to_usize(ax)) * 4;
        let Some(row) = page.get_mut(start..start + to_usize(aw) * 4) else {
            continue;
        };
        for t in row.as_chunks_mut::<4>().0 {
            *t = texel;
        }
    }
}

pub(crate) fn blit_grid(
    page: &mut [u8],
    side: u32,
    [r, g, b, a]: [u8; 4],
    lit: [u8; 2],
    [w, h]: [u32; 2],
    alloc: [u32; 4],
) {
    let [ax, ay, aw, ah] = alloc;
    let texel = [premultiply(r, a), premultiply(g, a), premultiply(b, a), a];
    let cell = u32::from(crate::image::GRID_CELL);
    let [lit_x, lit_y] = lit.map(u32::from);
    let content = |d: u32, n: u32| d.saturating_sub(GUTTER).min(n.saturating_sub(1));
    for dy in 0..ah {
        let start = (to_usize(ay + dy) * to_usize(side) + to_usize(ax)) * 4;
        let Some(row) = page.get_mut(start..start + to_usize(aw) * 4) else {
            continue;
        };
        let row_lit = content(dy, h) % cell >= cell.saturating_sub(lit_y);
        for (dx, t) in (0..aw).zip(row.as_chunks_mut::<4>().0) {
            let painted = row_lit && content(dx, w) % cell < lit_x;
            *t = if painted { texel } else { [0; 4] };
        }
    }
}

fn mean(a: u8, b: u8, c: u8, d: u8) -> u8 {
    let sum = u16::from(a) + u16::from(b) + u16::from(c) + u16::from(d);
    u8::try_from((sum + 2) / 4).unwrap_or(u8::MAX)
}

pub fn downsample_rgba(src: &[u8], width: u32, dst: &mut [u8]) {
    let row = to_usize(width) * 4;
    let half_row = row / 2;
    if row == 0 {
        return;
    }
    for (pair, out) in src
        .chunks_exact(2 * row)
        .zip(dst.chunks_exact_mut(half_row))
    {
        let Some((top, bottom)) = pair.split_at_checked(row) else {
            continue;
        };
        for ((t, b), o) in top
            .as_chunks::<8>()
            .0
            .iter()
            .zip(bottom.as_chunks::<8>().0)
            .zip(out.as_chunks_mut::<4>().0)
        {
            let &[t0, t1, t2, t3, t4, t5, t6, t7] = t;
            let &[b0, b1, b2, b3, b4, b5, b6, b7] = b;
            *o = [
                mean(t0, t4, b0, b4),
                mean(t1, t5, b1, b5),
                mean(t2, t6, b2, b6),
                mean(t3, t7, b3, b7),
            ];
        }
    }
}
