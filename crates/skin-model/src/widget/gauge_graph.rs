#![deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]

use super::{Brush, Frame, ImageRef, tint};
use crate::atlas::uv::FrameUv;
use crate::canvas::f32_of;
use crate::pixmap::{Rgba8, over};
use crate::quad::{Filter, QuadBatch};
use crate::result::view::{GRAPH_COLUMNS, GaugeColumn, GaugeHistory};
use crate::widget::gauge::GaugeLook;

const LINE: f64 = 2.0;
const REVEAL_US: f64 = 1_500_000.0;
#[expect(
    clippy::cast_precision_loss,
    reason = "GRAPH_COLUMNS is 288, exact in f64"
)]
const COLUMNS: f64 = GRAPH_COLUMNS as f64;
#[expect(
    clippy::cast_possible_truncation,
    reason = "GRAPH_COLUMNS is 288, which fits u32"
)]
const QUADS: u32 = 2 + 5 * GRAPH_COLUMNS as u32 + 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GaugeGraphColors {
    pub border_line: Rgba8,
    pub border_back: Rgba8,
    pub line: Rgba8,
    pub back: Rgba8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GaugeGraphDef {
    pub colors: [GaugeGraphColors; GaugeLook::COUNT],
    pub solid: u32,
}

impl GaugeGraphDef {
    #[must_use]
    pub fn quads(&self) -> u32 {
        QUADS
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct GaugeGraph {
    pub(crate) def: GaugeGraphDef,
    pub(crate) solid: ImageRef,
}

pub(crate) struct GaugeGraphDraw<'a> {
    pub(crate) at: Frame<'a>,
    pub(crate) gauge: Option<&'a GaugeHistory>,
    pub(crate) screen: Option<i64>,
}

struct Region<'a> {
    rect: [f64; 4],
    brush: &'a Brush,
    pivot: [f32; 2],
    f: FrameUv,
    filter: Filter,
}

impl Region<'_> {
    fn piece(
        &self,
        [left, right]: [f64; 2],
        [bottom, top]: [f64; 2],
        clip: f64,
        color: [f32; 4],
        out: &mut QuadBatch,
    ) -> bool {
        let [x, y, _, h] = self.rect;
        let right = right.min(clip);
        let (bottom, top) = (bottom.max(0.0), top.min(h));
        let [.., alpha] = color;
        if right <= left || top <= bottom || alpha <= 0.0 {
            return true;
        }
        let reference = [
            f32_of(x + left),
            f32_of(y + h - top),
            f32_of(right - left),
            f32_of(top - bottom),
        ];
        let placed = self.brush.affine.rect(reference);
        let b = Brush {
            color: tint(self.brush.color, color),
            ..*self.brush
        };
        b.push_placed(out, placed, self.pivot, self.f, self.filter)
    }
}

impl GaugeGraph {
    pub(crate) fn draw(
        &self,
        d: &GaugeGraphDraw<'_>,
        rect: [f32; 4],
        brush: &Brush,
        out: &mut QuadBatch,
    ) {
        let Some(g) = d.gauge else {
            return;
        };
        let Some(f) = self.solid.frame(d.at.starts, d.at.now, d.at.uvs) else {
            return;
        };
        let [x, y, w, h] = rect;
        let mapped = [
            f64::from(brush.map.x(x)),
            f64::from(y),
            f64::from(brush.map.w(w)),
            f64::from(h),
        ];
        let [mx, my, mw, mh] = mapped.map(f32_of);
        let [px, py, pw, ph] = brush.affine.rect([mx, my, mw, mh]);
        if !(mw > 0.0 && mh > 0.0 && pw > 0.0 && ph > 0.0) {
            return;
        }
        let [fx, fy] = brush.pivot;
        let r = Region {
            rect: mapped,
            brush,
            pivot: [px + fx * pw, py + fy * ph],
            f,
            filter: self.solid.filter,
        };
        let Some(colors) = self.def.colors.get(g.look.index()).copied() else {
            return;
        };
        let [_, _, w, h] = mapped;
        let max = value(g.max.0).max(1.0);
        let border = value(g.border.0);
        let back = colors.back.unit();
        let hb = h * border / max;
        if !r.piece([0.0, w], [0.0, hb], w, back, out)
            || !r.piece(
                [0.0, w],
                [hb, h],
                w,
                over(colors.border_back.unit(), back),
                out,
            )
        {
            return;
        }
        let clip = w * reveal(d.screen);
        let line = Line {
            span: h - LINE,
            max,
            border,
            below: colors.line.unit(),
            above: colors.border_line.unit(),
        };
        let reached = usize::from(g.reached).min(GRAPH_COLUMNS);
        for (c, col) in (0_u16..).zip(g.columns.iter().take(reached)) {
            let [left, right] = column(w, c);
            if left >= clip {
                break;
            }
            if !line.column(&r, col, [left, right], clip, out) {
                return;
            }
        }
        if let Some(n) = g.no_input_from
            && usize::from(n) < GRAPH_COLUMNS
        {
            let [left, _] = column(w, n);
            let white = Rgba8::rgb(0xff_ffff, 0xff).unit();
            r.piece([left, left + 1.0], [0.0, h], clip, white, out);
        }
    }
}

fn column(w: f64, c: u16) -> [f64; 2] {
    let at = |c: u16| w * f64::from(c) / COLUMNS;
    [at(c), at(c + 1)]
}

fn value(v: i64) -> f64 {
    #[expect(clippy::cast_precision_loss, reason = "a gauge value far below 2^53")]
    let f = v as f64;
    f
}

fn reveal(screen: Option<i64>) -> f64 {
    screen.map_or(0.0, |t| (value(t) / REVEAL_US).clamp(0.0, 1.0))
}

struct Line {
    span: f64,
    max: f64,
    border: f64,
    below: [f32; 4],
    above: [f32; 4],
}

impl Line {
    fn y(&self, v: i64) -> f64 {
        (value(v) / self.max * self.span).clamp(0.0, self.span.max(0.0))
    }

    fn column(
        &self,
        r: &Region<'_>,
        col: &GaugeColumn,
        [left, right]: [f64; 2],
        clip: f64,
        out: &mut QuadBatch,
    ) -> bool {
        let yb = (self.border / self.max * self.span).clamp(0.0, self.span.max(0.0));
        let (low, high, last) = (col.low.0, col.high.0, col.last.0);
        let [y0, y1, yl] = [self.y(low), self.y(high) + LINE, self.y(last)];
        let border = self.border;
        let split = value(low) < border && border <= value(high);
        let vertical = |row_above_border: bool| {
            if split {
                if row_above_border {
                    self.above
                } else {
                    self.below
                }
            } else if value(high) < border {
                self.below
            } else {
                self.above
            }
        };
        let horizontal = if value(last) < border {
            self.below
        } else {
            self.above
        };
        let vx = [left, left + LINE.min(right - left)];
        let corner = [yl, yl + LINE];
        let spans = [
            ([y0, corner[0]], false),
            (corner, true),
            ([corner[1], y1], false),
        ];
        for ([from, to], in_corner) in spans {
            let cuts: [[f64; 2]; 2] = if split && from < yb && yb < to {
                [[from, yb], [yb, to]]
            } else {
                [[from, to], [to, to]]
            };
            for [a, b] in cuts {
                if b <= a {
                    continue;
                }
                let v = vertical(a >= yb);
                let color = if in_corner { over(horizontal, v) } else { v };
                if !r.piece(vx, [a, b], clip, color, out) {
                    return false;
                }
            }
        }
        r.piece([vx[1], right], corner, clip, horizontal, out)
    }
}
