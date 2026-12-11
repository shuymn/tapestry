#![deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]

use std::fmt;

use bms_model::Position;

use super::scroll::Scale;
use super::{Brush, ImageRef};
use crate::atlas::uv::FrameUv;
use crate::canvas::f32_of;
use crate::expr::Program;
use crate::place::{Bind, Follow, Native, Place};
use crate::quad::{Blend, Filter, Quad};
use crate::skin::{MAX_COORD, MAX_ELEMENTS, TimerRef};
use crate::track::Track;

pub const MAX_BAR_GROUPS: usize = MAX_ELEMENTS;

const _: () = assert!(MAX_BAR_GROUPS <= 1 << 16);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BarLine {
    #[default]
    Bar,
    Bpm,
    Stop,
}

#[derive(Clone, Debug, PartialEq)]
pub struct BarGroupDef {
    pub image: u32,
    pub track: Track,
    pub timer: TimerRef,
    pub visible: Option<Program>,
    pub blend: Blend,
    pub place: Place,
    pub line: BarLine,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum BarGroupError {
    #[error("the group's timer does not exist")]
    UnknownTimer,
    #[error("the group's visibility is not a bool")]
    VisibleNotBool,
    #[error("the group's keys leave ±{MAX_COORD}")]
    Coordinates,
    #[error("the group is outside the lanes element's region")]
    Region,
    #[error("the group fills the canvas")]
    Fill,
}

#[derive(Clone, Debug)]
pub(crate) struct BarGroup {
    pub(crate) image: ImageRef,
    pub(crate) track: Track,
    pub(crate) slot: usize,
    pub(crate) visible: Option<Program>,
    pub(crate) blend: Blend,
    pub(crate) pivot: [f32; 2],
    pub(crate) bind: Bind,
    pub(crate) native: Option<Native>,
    pub(crate) follow: Follow,
    pub(crate) line: BarLine,
}

#[derive(Clone, Copy)]
pub(crate) struct Template {
    pub(crate) brush: Brush,
    pub(crate) x: f32,
    pub(crate) w: f32,
    pub(crate) h: f32,
    pub(crate) base: f64,
    pub(crate) frame: FrameUv,
    pub(crate) filter: Filter,
}

impl Template {
    pub(crate) fn quad(&self, travel: f64) -> Quad {
        let y = f32_of(self.base + travel);
        self.brush
            .quad([self.x, y, self.w, self.h], self.frame, self.filter)
    }
}

#[derive(Clone, Copy)]
struct GroupFrame {
    template: Template,
    cursor: usize,
    end: usize,
}

#[derive(Clone)]
pub(crate) struct BarScratch {
    frames: Box<[Option<GroupFrame>]>,
    heap: Box<[u16]>,
}

impl BarScratch {
    pub(crate) fn heap_bytes(&self) -> usize {
        size_of_val(&*self.frames) + size_of_val(&*self.heap)
    }
}

impl fmt::Debug for BarScratch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BarScratch")
            .field("groups", &self.frames.len())
            .finish_non_exhaustive()
    }
}

impl BarScratch {
    pub(crate) fn new(groups: usize) -> Self {
        Self {
            frames: vec![None; groups].into_boxed_slice(),
            heap: vec![0; groups].into_boxed_slice(),
        }
    }

    pub(crate) fn capacity(&self) -> usize {
        self.frames.len()
    }

    #[must_use]
    pub(crate) const fn group_bytes() -> usize {
        size_of::<Option<GroupFrame>>() + size_of::<u16>()
    }
}

#[derive(Clone, Copy)]
pub(crate) struct Field<'a> {
    pub(crate) bars: &'a [Position],
    pub(crate) scale: &'a Scale,
    pub(crate) band: [f32; 2],
}

pub(crate) fn extent(q: &Quad) -> [f32; 2] {
    let [x, y, w, h] = q.rect;
    if q.angle == 0.0 {
        return [y.min(y + h), y.max(y + h)];
    }
    let (s, k) = q.angle.sin_cos();
    let [px, py] = q.pivot;
    let mut lo = f32::INFINITY;
    let mut hi = f32::NEG_INFINITY;
    for cx in [x, x + w] {
        for cy in [y, y + h] {
            let ty = py + ((cx - px) * s + (cy - py) * k);
            lo = lo.min(ty);
            hi = hi.max(ty);
        }
    }
    [lo, hi]
}

pub(crate) fn meets([e0, e1]: [f32; 2], [b0, b1]: [f32; 2]) -> bool {
    e1.min(b1) > e0.max(b0)
}

pub(crate) fn travel(scale: &Scale, p: Position) -> f64 {
    #[expect(
        clippy::cast_precision_loss,
        reason = "a position difference, as the scale's own `y`"
    )]
    let ahead = p.minus(scale.at_line) as f64;
    -(ahead * scale.px_per_pos)
}

pub(crate) fn window(t: &Template, f: &Field<'_>) -> Option<[usize; 2]> {
    let sy = f64::from(t.brush.affine.scale[1]);
    let k = f.scale.px_per_pos;
    if !(sy > 0.0 && k > 0.0 && sy.is_finite() && k.is_finite()) {
        return None;
    }
    let q0 = t.quad(0.0);
    let [e0, e1] = extent(&q0).map(f64::from);
    let [b0, b1] = f.band.map(f64::from);
    let (c0, c1) = (b0 - e1, b1 - e0);
    let [qx, qy, qw, qh] = q0.rect.map(f64::from);
    let [px, py] = q0.pivot.map(f64::from);
    let [ax, ay] = t.brush.affine.offset.map(f64::from);
    let sx = f64::from(t.brush.affine.scale[0]);
    let (x, w, h) = (f64::from(t.x), f64::from(t.w), f64::from(t.h));
    let (t0, t1) = (c0 / sy, c1 / sy);
    let terms = [
        1.0,
        x,
        x + w,
        t.base,
        t.base + h,
        sx * x,
        sx * (x + w),
        sy * t.base,
        sy * (t.base + h),
        ax,
        ay,
        qx,
        qx + qw,
        qy,
        qy + qh,
        px,
        py,
        2.0 * (qx.abs() + qw.abs() + px.abs()),
        2.0 * (qy.abs() + qh.abs() + py.abs()),
        e0,
        e1,
        b0,
        b1,
        c0,
        c1,
        t0,
        t1,
        t.base + t0,
        t.base + t1,
        sy * (t.base + t0),
        sy * (t.base + t1),
    ];
    let m = terms.iter().fold(0.0_f64, |m, v| m.max(v.abs()));
    if !m.is_finite() {
        return None;
    }
    let margin = 256.0 * f64::from(f32::EPSILON) * m;
    let lo = (-(c1 + margin) / (sy * k)).floor();
    let hi = (-(c0 - margin) / (sy * k)).ceil();
    if !(lo.is_finite() && hi.is_finite()) {
        return None;
    }
    // A relative bound past `i128` leaves its end open; otherwise `as`
    // saturates the far side of each bound and the sum saturates past
    // the range, either only widening the window.
    let at = f.scale.at_line.0;
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_precision_loss,
        reason = "checked against the range first; `as` saturates, which only widens"
    )]
    let (from, to) = (
        if lo < i128::MIN as f64 {
            i128::MIN
        } else {
            at.saturating_add(lo as i128)
        },
        if hi >= i128::MAX as f64 {
            i128::MAX
        } else {
            at.saturating_add(hi as i128)
        },
    );
    let start = f.bars.partition_point(|p| p.0 < from);
    let end = f.bars.partition_point(|p| p.0 <= to);
    (start < end).then_some([start, end])
}

pub(crate) struct Candidate {
    #[cfg_attr(not(test), expect(dead_code, reason = "the oracle reads it"))]
    pub(crate) bar: usize,
    pub(crate) group: usize,
    pub(crate) quad: Option<Quad>,
}

impl BarScratch {
    pub(crate) fn set(&mut self, group: usize, t: Option<Template>, f: &Field<'_>) {
        let record = t.and_then(|template| {
            let [cursor, end] = window(&template, f)?;
            Some(GroupFrame {
                template,
                cursor,
                end,
            })
        });
        if let Some(slot) = self.frames.get_mut(group) {
            *slot = record;
        }
    }

    pub(crate) fn walk(&mut self, f: &Field<'_>, mut each: impl FnMut(Candidate) -> bool) {
        let mut len = 0;
        for g in 0..self.frames.len() {
            if self.frames.get(g).is_some_and(Option::is_some)
                && let Ok(i) = u16::try_from(g)
            {
                self.push(&mut len, i);
            }
        }
        while let Some(g) = self.pop(&mut len) {
            let gi = usize::from(g);
            let Some(Some(rec)) = self.frames.get_mut(gi) else {
                return;
            };
            let bar = rec.cursor;
            let Some(&p) = f.bars.get(bar) else {
                return;
            };
            let q = rec.template.quad(travel(f.scale, p));
            let quad = meets(extent(&q), f.band).then_some(q);
            rec.cursor += 1;
            let more = rec.cursor < rec.end;
            if !each(Candidate {
                bar,
                group: gi,
                quad,
            }) {
                return;
            }
            if more {
                self.push(&mut len, g);
            }
        }
    }

    fn key(&self, g: u16) -> (usize, u16) {
        let cursor = self
            .frames
            .get(usize::from(g))
            .and_then(|r| r.as_ref())
            .map_or(usize::MAX, |r| r.cursor);
        (cursor, g)
    }

    fn push(&mut self, len: &mut usize, g: u16) {
        let mut i = *len;
        let Some(slot) = self.heap.get_mut(i) else {
            return;
        };
        *slot = g;
        *len += 1;
        while i > 0 {
            let parent = (i - 1) / 2;
            let (Some(&a), Some(&b)) = (self.heap.get(i), self.heap.get(parent)) else {
                return;
            };
            if self.key(a) >= self.key(b) {
                return;
            }
            self.heap.swap(i, parent);
            i = parent;
        }
    }

    fn pop(&mut self, len: &mut usize) -> Option<u16> {
        if *len == 0 {
            return None;
        }
        let top = *self.heap.first()?;
        *len -= 1;
        self.heap.swap(0, *len);
        let mut i = 0;
        loop {
            let (l, r) = (2 * i + 1, 2 * i + 2);
            let mut least = i;
            for c in [l, r] {
                if c < *len
                    && let (Some(&a), Some(&b)) = (self.heap.get(c), self.heap.get(least))
                    && self.key(a) < self.key(b)
                {
                    least = c;
                }
            }
            if least == i {
                return Some(top);
            }
            self.heap.swap(i, least);
            i = least;
        }
    }
}

#[cfg(test)]
mod tests;
