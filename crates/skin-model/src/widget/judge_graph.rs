#![deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]

use bms_model::TimeUs;

use super::{Brush, Frame, ImageRef, tint};
use crate::atlas::uv::FrameUv;
use crate::canvas::f32_of;
use crate::pixmap::{Rgba8, over};
use crate::place::Native;
use crate::quad::QuadBatch;
use crate::result::view::{MAX_TIMELINE_BINS, TIMELINE_CHANNELS, Timelines};

const NOTE_CHANNELS: usize = bms_model::NOTE_CATEGORIES;
const CURSOR_PIECES: usize = 6;
#[expect(clippy::cast_possible_truncation, reason = "6")]
const CURSOR_QUADS: u32 = CURSOR_PIECES as u32;

pub const CHIP_GRID_CELLS: u32 = 100;
const MIN_SCALE: u32 = 20;
const BACK_QUADS: u32 = 10 * 53 + 52;
#[expect(
    clippy::cast_possible_truncation,
    reason = "MAX_TIMELINE_BINS fits u32, asserted below"
)]
const BINS: u32 = MAX_TIMELINE_BINS as u32;
const _: () = assert!(MAX_TIMELINE_BINS <= u32::MAX as usize);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JudgeGraphKind {
    Judgment,
    EarlyLate,
    Notes,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum GraphFit {
    #[default]
    Stretch,
    Inner,
    Outer {
        trim: bool,
    },
    Width {
        trim: bool,
    },
    Height {
        trim: bool,
    },
    NoLarger,
    Exact {
        trim: bool,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct JudgeGraphDef {
    pub kind: JudgeGraphKind,
    pub delay: TimeUs,
    pub reverse: bool,
    pub back: bool,
    pub chips: u32,
    pub solid: u32,
    pub fit: GraphFit,
}

impl JudgeGraphDef {
    #[must_use]
    pub fn quads(&self) -> u32 {
        let back = if self.back { BACK_QUADS } else { 0 };
        let cursors = if self.kind == JudgeGraphKind::Notes {
            CURSOR_QUADS
        } else {
            0
        };
        back + BINS * channels(self.kind) + cursors
    }

    #[must_use]
    pub fn play_quads(&self) -> u32 {
        let back = if self.back { BACK_QUADS } else { 0 };
        back + BINS * channels(self.kind) + CURSOR_QUADS
    }
}

fn channels(kind: JudgeGraphKind) -> u32 {
    match kind {
        JudgeGraphKind::Judgment => 6,
        JudgeGraphKind::EarlyLate => 10,
        JudgeGraphKind::Notes => 7,
    }
}

const JUDGMENT_COLORS: [Rgba8; 6] = [
    Rgba8::rgb(0x55_5555, 0xff),
    Rgba8::rgb(0x00_88ff, 0xff),
    Rgba8::rgb(0x00_ff88, 0xff),
    Rgba8::rgb(0xff_ff00, 0xff),
    Rgba8::rgb(0xff_8800, 0xff),
    Rgba8::rgb(0xff_0000, 0xff),
];
const EARLY_LATE_COLORS: [Rgba8; 10] = [
    Rgba8::rgb(0x55_5555, 0xff),
    Rgba8::rgb(0x44_ff44, 0xff),
    Rgba8::rgb(0x00_88ff, 0xff),
    Rgba8::rgb(0x00_66cc, 0xff),
    Rgba8::rgb(0x00_4488, 0xff),
    Rgba8::rgb(0x00_2244, 0xff),
    Rgba8::rgb(0xff_8800, 0xff),
    Rgba8::rgb(0xcc_6600, 0xff),
    Rgba8::rgb(0x88_4400, 0xff),
    Rgba8::rgb(0x44_2200, 0xff),
];

const NOTE_COLORS: [Rgba8; NOTE_CHANNELS] = [
    Rgba8::rgb(0x44_ff44, 0xff),
    Rgba8::rgb(0x22_8822, 0xff),
    Rgba8::rgb(0xff_4444, 0xff),
    Rgba8::rgb(0x44_44ff, 0xff),
    Rgba8::rgb(0x22_2288, 0xff),
    Rgba8::rgb(0xcc_cccc, 0xff),
    Rgba8::rgb(0x88_0000, 0xff),
];
const PLAY_CURSOR: Rgba8 = Rgba8::rgb(0xff_ffff, 0xff);
const START_CURSOR: Rgba8 = Rgba8::rgb(0x80_ff80, 0xff);
const END_CURSOR: Rgba8 = Rgba8::rgb(0xff_8080, 0xff);

const BASE: Rgba8 = Rgba8::rgb(0, 0xcc);
const LINE: Rgba8 = Rgba8::rgb(0x1f_1f1f, 0xff);
const LINE_60: Rgba8 = Rgba8::rgb(0x3f_3f3f, 0xff);

fn stripe(m: u32) -> Rgba8 {
    if m == 0 {
        return BASE;
    }
    let c = u8::try_from(7 * 10 * m * 255 / 1_000).unwrap_or(u8::MAX);
    Rgba8([c, c, 0, 0xff])
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct JudgeGraph {
    pub(crate) def: JudgeGraphDef,
    pub(crate) chips: ImageRef,
    pub(crate) solid: ImageRef,
}

pub(crate) struct GraphDraw<'a> {
    pub(crate) at: Frame<'a>,
    pub(crate) data: GraphData<'a>,
    pub(crate) screen: Option<i64>,
}

#[derive(Clone, Copy)]
pub(crate) enum GraphData<'a> {
    Timelines(Option<&'a Timelines>),
    Notes {
        bins: &'a [[u16; NOTE_CHANNELS]],
        cursors: Cursors,
    },
    Live {
        bins: &'a [[u32; TIMELINE_CHANNELS]],
        notes: &'a [u32],
        cursors: Cursors,
    },
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Cursors {
    pub(crate) seconds: u32,
    pub(crate) play: Option<i64>,
    pub(crate) section: Option<[i64; 2]>,
}

impl Cursors {
    fn pieces(&self) -> [Option<([f64; 2], Rgba8)>; CURSOR_PIECES] {
        let len = f64::from(self.seconds.max(1));
        #[expect(clippy::cast_precision_loss, reason = "µs far below 2^53")]
        let at = |us: i64| {
            let left = us as f64 / (len * 1_000_000.0);
            [left, left + 3.0 / (5.0 * len)]
        };
        let [start, end] = self.section.map_or([None; 2], |s| s.map(Some));
        let marks = [
            start.map(|t| (at(t), START_CURSOR)),
            end.map(|t| (at(t), END_CURSOR)),
            self.play.map(|t| (at(t), PLAY_CURSOR)),
        ];
        let mut out = [None; CURSOR_PIECES];
        let mut n = 0;
        for (k, mark) in marks.iter().enumerate() {
            let Some((x, color)) = *mark else {
                continue;
            };
            let mut parts = [Some(x), None, None];
            for cut in marks.iter().skip(k + 1).flatten().map(|&(x, _)| x) {
                let mut next = [None; 3];
                let mut j = 0;
                for q in parts
                    .into_iter()
                    .flatten()
                    .flat_map(|p| subtract(p, cut))
                    .flatten()
                {
                    if let Some(slot) = next.get_mut(j) {
                        *slot = Some(q);
                        j += 1;
                    }
                }
                parts = next;
            }
            for p in parts.into_iter().flatten() {
                if let Some(slot) = out.get_mut(n) {
                    *slot = Some((p, color));
                    n += 1;
                }
            }
        }
        out
    }
}

fn subtract([l, r]: [f64; 2], [cl, cr]: [f64; 2]) -> [Option<[f64; 2]>; 2] {
    let left = (cl > l).then(|| [l, r.min(cl)]).filter(|[a, b]| b > a);
    let right = (cr < r).then(|| [l.max(cr), r]).filter(|[a, b]| b > a);
    [left, right]
}

fn bin_counts(kind: JudgeGraphKind, b: &[u32; TIMELINE_CHANNELS], notes: u32) -> [u32; 10] {
    let [pg, gr_e, gd_e, bd_e, pr_e, gr_l, gd_l, bd_l, pr_l] = *b;
    let counted = b.iter().fold(0_u32, |s, &c| s.saturating_add(c));
    let grey = notes.saturating_sub(counted);
    match kind {
        JudgeGraphKind::Judgment => [
            grey,
            pg,
            gr_e.saturating_add(gr_l),
            gd_e.saturating_add(gd_l),
            bd_e.saturating_add(bd_l),
            pr_e.saturating_add(pr_l),
            0,
            0,
            0,
            0,
        ],
        JudgeGraphKind::EarlyLate => [grey, pg, gr_e, gd_e, bd_e, pr_e, gr_l, gd_l, bd_l, pr_l],
        JudgeGraphKind::Notes => [0; 10],
    }
}

pub(crate) fn scale(largest: u32) -> u32 {
    if largest <= MIN_SCALE {
        MIN_SCALE
    } else {
        (largest / 10 * 10 + 10).min(CHIP_GRID_CELLS)
    }
}

impl JudgeGraph {
    pub(crate) fn draw(
        &self,
        d: &GraphDraw<'_>,
        rect: [f32; 4],
        brush: &Brush,
        out: &mut QuadBatch,
    ) {
        let [.., w, h] = brush.affine.rect([0.0, 0.0, brush.map.w(rect[2]), rect[3]]);
        if !(w > 0.0 && h > 0.0) {
            return;
        }
        let kind = self.def.kind;
        let (n, largest) = match d.data {
            GraphData::Timelines(None) => return,
            GraphData::Timelines(Some(tl)) => (
                tl.bins().len(),
                tl.notes().iter().copied().max().unwrap_or(0),
            ),
            GraphData::Notes { bins, .. } => {
                let sum = |b: &[u16; NOTE_CHANNELS]| b.iter().map(|&c| u32::from(c)).sum::<u32>();
                (bins.len(), bins.iter().map(sum).max().unwrap_or(0))
            }
            GraphData::Live { notes, .. } => {
                (notes.len(), notes.iter().copied().max().unwrap_or(0))
            }
        };
        let scale = scale(largest);
        let n = u32::try_from(n).unwrap_or(BINS);
        let texels = [n.saturating_mul(5), scale.saturating_mul(5)];
        let (fitted, clip) = fitted_region(rect, brush, self.def.fit, texels);
        let g = Geometry::new(fitted, clip, brush.pivot, n, scale);
        if self.def.back
            && let Some(f) = self.solid.frame(d.at.starts, d.at.now, d.at.uvs)
            && !self.back(&g, f, brush, out)
        {
            return;
        }
        let Some(f) = self.chips.frame(d.at.starts, d.at.now, d.at.uvs) else {
            return;
        };
        let reveal = self.reveal(d.screen);
        let clip = g.x + g.w * reveal;
        let colors: &[Rgba8] = match kind {
            JudgeGraphKind::Judgment => &JUDGMENT_COLORS,
            JudgeGraphKind::EarlyLate => &EARLY_LATE_COLORS,
            JudgeGraphKind::Notes => &NOTE_COLORS,
        };
        let used = colors.len();
        let count = |i: usize| -> Option<[u32; 10]> {
            match d.data {
                GraphData::Timelines(tl) => {
                    let tl = tl?;
                    Some(bin_counts(kind, tl.bins().get(i)?, *tl.notes().get(i)?))
                }
                GraphData::Notes { bins, .. } => {
                    let b = bins.get(i)?;
                    let mut c = [0; 10];
                    for (c, &v) in c.iter_mut().zip(b) {
                        *c = u32::from(v);
                    }
                    Some(c)
                }
                GraphData::Live { bins, notes, .. } => {
                    Some(bin_counts(kind, bins.get(i)?, *notes.get(i)?))
                }
            }
        };
        for i in 0..n {
            let column @ [left, right] = g.column(i);
            if left >= clip {
                break;
            }
            let Some(counts) = usize::try_from(i).ok().and_then(count) else {
                break;
            };
            let mut cell = 0_u32;
            for c in 0..used {
                let ch = if self.def.reverse { used - 1 - c } else { c };
                let k = counts
                    .get(ch)
                    .copied()
                    .unwrap_or(0)
                    .min(scale.saturating_sub(cell));
                if k == 0 {
                    continue;
                }
                let color = colors.get(ch).copied().unwrap_or(BASE).unit();
                if !g.chips(
                    column,
                    [cell, k],
                    right.min(clip),
                    f,
                    self.chips,
                    brush,
                    color,
                    out,
                ) {
                    return;
                }
                cell += k;
                if cell >= scale {
                    break;
                }
            }
        }
        if let GraphData::Notes { cursors, .. } | GraphData::Live { cursors, .. } = d.data {
            let filter = self.solid.filter;
            let Some(f) = self.solid.frame(d.at.starts, d.at.now, d.at.uvs) else {
                return;
            };
            for ([l, r], color) in cursors.pieces().into_iter().flatten() {
                let (l, r) = (l.max(0.0), r.min(1.0));
                if r <= l {
                    continue;
                }
                let x = f64::from(g.x);
                let w = f64::from(g.w);
                let rect = [x + w * l, f64::from(g.y), w * (r - l), f64::from(g.h)].map(f32_of);
                if !g.push(brush, tint(brush.color, color.unit()), rect, f, filter, out) {
                    return;
                }
            }
        }
    }

    fn reveal(&self, screen: Option<i64>) -> f32 {
        let delay = self.def.delay.0;
        if delay <= 0 {
            return 1.0;
        }
        screen.map_or(0.0, |t| f32_of((f64_of(t) / f64_of(delay)).min(1.0)))
    }

    fn back(&self, g: &Geometry, f: FrameUv, brush: &Brush, out: &mut QuadBatch) -> bool {
        let filter = self.solid.filter;
        let lines = g.n.div_ceil(10);
        for m in 0..g.scale / 10 {
            let color = tint(brush.color, stripe(m).unit());
            let [top, height] = g.rows(10 * m, 10);
            let mut from = g.x;
            for l in 0..=lines {
                let [left, right] = if l < lines {
                    g.line(10 * l)
                } else {
                    [g.x + g.w; 2]
                };
                if left > from
                    && !g.push(
                        brush,
                        color,
                        [from, top, left - from, height],
                        f,
                        filter,
                        out,
                    )
                {
                    return false;
                }
                from = right;
            }
        }
        for l in 0..lines {
            let i = 10 * l;
            let line = if i % 60 == 0 { LINE_60 } else { LINE };
            let color = tint(brush.color, over(line.unit(), stripe(0).unit()));
            let [left, right] = g.line(i);
            if !g.push(brush, color, [left, g.y, right - left, g.h], f, filter, out) {
                return false;
            }
        }
        true
    }
}

pub(crate) fn placed(rect: [f32; 4], brush: &Brush) -> [f32; 4] {
    let [x, y, w, h] = rect;
    brush.affine.rect([brush.map.x(x), y, brush.map.w(w), h])
}

pub(crate) fn fitted_region(
    rect: [f32; 4],
    brush: &Brush,
    fit: GraphFit,
    texels: [u32; 2],
) -> ([f32; 4], Option<[f32; 4]>) {
    let placed = placed(rect, brush);
    let [px, py, pw, ph] = placed.map(f64::from);
    let [tw, th] = texels.map(|t| f64::from(t.max(1)));
    let (sx, sy) = (pw / tw, ph / th);
    let width = |nw: f64| [px + (pw - nw) / 2.0, py, nw, ph].map(f32_of);
    let height = |nh: f64| [px, py + (ph - nh) / 2.0, pw, nh].map(f32_of);
    let (fitted, trim) = match fit {
        GraphFit::Stretch => (placed, false),
        GraphFit::Inner if sx <= sy => (height(th * sx), false),
        GraphFit::Inner => (width(tw * sy), false),
        GraphFit::Outer { trim } if sx >= sy => (height(th * sx), trim),
        GraphFit::Outer { trim } => (width(tw * sy), trim),
        GraphFit::Width { trim } => (height(th * sx), trim),
        GraphFit::Height { trim } => (width(tw * sy), trim),
        GraphFit::NoLarger => (Native::NoLarger(texels).fit(placed, brush.scale), false),
        GraphFit::Exact { trim } => (Native::Exact(texels).fit(placed, brush.scale), trim),
    };
    (fitted, trim.then_some(placed))
}

pub(crate) fn cut(
    rect: [f32; 4],
    uv: [f32; 4],
    clip: Option<[f32; 4]>,
) -> Option<([f32; 4], [f32; 4])> {
    let Some(clip) = clip else {
        return Some((rect, uv));
    };
    let cut @ [cx, cy, cw, ch] = intersect(rect, clip)?;
    let [x, y, w, h] = rect;
    let [l, t, r, b] = uv;
    let u = |at: f32| l + (r - l) * (at - x) / w;
    let v = |at: f32| t + (b - t) * (at - y) / h;
    Some((cut, [u(cx), v(cy), u(cx + cw), v(cy + ch)]))
}

pub(crate) fn drawn_pivot(
    fitted: [f32; 4],
    clip: Option<[f32; 4]>,
    [fx, fy]: [f32; 2],
) -> [f32; 2] {
    let [dx, dy, dw, dh] = clip
        .map_or(Some(fitted), |c| intersect(fitted, c))
        .unwrap_or(fitted);
    [dx + fx * dw, dy + fy * dh]
}

pub(crate) fn intersect(a: [f32; 4], b: [f32; 4]) -> Option<[f32; 4]> {
    let [ax, ay, aw, ah] = a;
    let [bx, by, bw, bh] = b;
    let (x0, y0) = (ax.max(bx), ay.max(by));
    let (x1, y1) = ((ax + aw).min(bx + bw), (ay + ah).min(by + bh));
    (x1 > x0 && y1 > y0).then_some([x0, y0, x1 - x0, y1 - y0])
}

struct Geometry {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    clip: Option<[f32; 4]>,
    pivot: [f32; 2],
    n: u32,
    scale: u32,
}

fn f64_of(v: i64) -> f64 {
    #[expect(clippy::cast_precision_loss, reason = "a time far below 2^53 µs")]
    let f = v as f64;
    f
}

impl Geometry {
    fn new(
        fitted @ [x, y, w, h]: [f32; 4],
        clip: Option<[f32; 4]>,
        [fx, fy]: [f32; 2],
        n: u32,
        scale: u32,
    ) -> Self {
        Self {
            x,
            y,
            w,
            h,
            clip,
            pivot: drawn_pivot(fitted, clip, [fx, fy]),
            n: n.max(1),
            scale: scale.max(1),
        }
    }

    fn push(
        &self,
        brush: &Brush,
        color: [f32; 4],
        rect: [f32; 4],
        f: FrameUv,
        filter: crate::quad::Filter,
        out: &mut QuadBatch,
    ) -> bool {
        let Some((rect, uv)) = cut(rect, f.uv, self.clip) else {
            return true;
        };
        let f = FrameUv { uv, layer: f.layer };
        let b = Brush { color, ..*brush };
        b.push_placed(out, rect, self.pivot, f, filter)
    }

    fn column(&self, i: u32) -> [f32; 2] {
        let at = |i: u32| {
            f32_of(f64::from(self.x) + f64::from(self.w) * f64::from(i) / f64::from(self.n))
        };
        [at(i), at(i + 1)]
    }

    fn line(&self, i: u32) -> [f32; 2] {
        let [left, right] = self.column(i);
        [left, left + (right - left) / 5.0]
    }

    fn rows(&self, from: u32, k: u32) -> [f32; 2] {
        let cell = f64::from(self.h) / f64::from(self.scale);
        let bottom = f64::from(self.y) + f64::from(self.h);
        let top = bottom - cell * f64::from(from + k);
        [f32_of(top), f32_of(cell * f64::from(k))]
    }

    #[expect(clippy::too_many_arguments, reason = "one run's parts")]
    fn chips(
        &self,
        [left, bin_right]: [f32; 2],
        [from, k]: [u32; 2],
        right: f32,
        f: FrameUv,
        image: ImageRef,
        brush: &Brush,
        color: [f32; 4],
        out: &mut QuadBatch,
    ) -> bool {
        if right <= left || bin_right <= left {
            return true;
        }
        let [l, t, r, b] = f.uv;
        let cut = (right - left) / (bin_right - left);
        let fk = f32_of(f64::from(k) / f64::from(CHIP_GRID_CELLS));
        let uv = FrameUv {
            uv: [l, b - (b - t) * fk, l + (r - l) * cut, b],
            layer: f.layer,
        };
        let [top, height] = self.rows(from, k);
        let color = tint(brush.color, color);
        self.push(
            brush,
            color,
            [left, top, right - left, height],
            uv,
            image.filter,
            out,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::{BASE, LINE, LINE_60, Rgba8, scale, stripe};

    #[test]
    fn background_colours_are_the_sources() {
        assert_eq!(BASE, Rgba8([0, 0, 0, 0xcc]));
        assert_eq!(stripe(0), BASE);
        assert_eq!(stripe(1), Rgba8([0x11, 0x11, 0, 0xff]));
        assert_eq!(stripe(2), Rgba8([0x23, 0x23, 0, 0xff]));
        assert_eq!(stripe(9), Rgba8([0xa0, 0xa0, 0, 0xff]));
        assert_eq!(
            (LINE.0, LINE_60.0),
            ([0x1f, 0x1f, 0x1f, 0xff], [0x3f, 0x3f, 0x3f, 0xff])
        );
    }

    #[test]
    fn the_scale_steps_by_ten() {
        let got: Vec<u32> = [0, 20, 21, 29, 30, 95, 99, 100, 113, 150]
            .into_iter()
            .map(scale)
            .collect();
        assert_eq!(got, [20, 20, 30, 30, 40, 100, 100, 100, 100, 100]);
    }
}
