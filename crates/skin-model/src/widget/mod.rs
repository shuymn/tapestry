#![deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]

pub(crate) mod bar;
pub(crate) mod bpm_graph;
pub(crate) mod compose;
pub(crate) mod cover_paint;
pub(crate) mod digits;
pub(crate) mod gauge;
pub(crate) mod gauge_graph;
pub(crate) mod glyphs;
pub(crate) mod hit_error;
pub(crate) mod image_choice;
pub(crate) mod judge;
pub(crate) mod judge_graph;
pub(crate) mod lanes;
pub(crate) mod ratio_bar;
pub(crate) mod scroll;
pub(crate) mod song_list;
pub(crate) mod text;
pub(crate) mod timing_graph;
pub(crate) mod timing_vis;

use bms_model::TimeUs;

use self::digits::DigitOffset;
use crate::atlas::uv::{Cycle, FrameUv, UvTable};
use crate::canvas::f32_of;
use crate::expr::{Program, State};
use crate::place::{Affine, LaneMap, Native};
use crate::play::timers::elapsed_us;
use crate::quad::{ClipRect, Filter, Quad, QuadBatch, RunKey};
use crate::track::{Sample, Track};

#[derive(Clone, Copy, Debug)]
pub(crate) struct ImageRef {
    pub(crate) first: u32,
    pub(crate) frames: u16,
    pub(crate) cycle: Option<Cycle>,
    pub(crate) filter: Filter,
}

#[derive(Clone, Copy)]
pub(crate) struct Starts<'a>(pub(crate) &'a [Option<TimeUs>]);

impl Starts<'_> {
    pub(crate) fn at(self, slot: usize) -> Option<TimeUs> {
        self.0.get(slot).copied().flatten()
    }
}

impl ImageRef {
    pub(crate) fn frame(&self, starts: Starts<'_>, now: TimeUs, uvs: &UvTable) -> Option<FrameUv> {
        let shown = self.group(starts, now, self.frames);
        self.first.checked_add(shown).and_then(|i| uvs.get(i))
    }

    pub(crate) fn group(&self, starts: Starts<'_>, now: TimeUs, groups: u16) -> u32 {
        self.cycle.map_or(0, |c| {
            starts
                .at(c.slot)
                .map_or(0, |at| c.frame(elapsed_us(now, at), groups))
        })
    }
}

#[derive(Clone, Copy)]
pub(crate) struct Frame<'a> {
    pub(crate) starts: Starts<'a>,
    pub(crate) now: TimeUs,
    pub(crate) uvs: &'a UvTable,
}

#[derive(Clone, Copy)]
pub(crate) struct Brush {
    pub(crate) key: RunKey,
    pub(crate) affine: Affine,
    pub(crate) map: LaneMap,
    pub(crate) pivot: [f32; 2],
    pub(crate) angle: f32,
    pub(crate) color: [f32; 4],
    pub(crate) native: Option<Native>,
    pub(crate) scale: f32,
}

impl Brush {
    pub(crate) fn quad(&self, [x, y, w, h]: [f32; 4], f: FrameUv, filter: Filter) -> Quad {
        let [fx, fy] = self.pivot;
        let Some(native) = self.native else {
            let pivot = [x + fx * w, y + fy * h];
            return self.quad_about([x, y, w, h], pivot, f, filter);
        };
        let placed = self.affine.rect([self.map.x(x), y, self.map.w(w), h]);
        self.quad_at(native.fit(placed, self.scale), f, filter)
    }

    fn quad_at(&self, rect @ [qx, qy, qw, qh]: [f32; 4], f: FrameUv, filter: Filter) -> Quad {
        let [fx, fy] = self.pivot;
        Quad {
            rect,
            uv: f.uv,
            color: self.color,
            pivot: [qx + fx * qw, qy + fy * qh],
            angle: self.angle,
            layer: f.layer,
            filter,
        }
    }

    pub(crate) fn quad_offset(
        &self,
        rect: [f32; 4],
        d: DigitOffset,
        f: FrameUv,
        filter: Filter,
    ) -> Quad {
        if d == DigitOffset::default() || self.scale <= 0.0 || self.scale.is_nan() {
            return self.quad(rect, f, filter);
        }
        let [x, y, w, h] = rect;
        let [px, py, pw, ph] = self.affine.rect([self.map.x(x), y, self.map.w(w), h]);
        let s = f64::from(self.scale);
        let add = |v: f32, dv: i32| f32_of(f64::from(v) + f64::from(dv) / s);
        let moved = [add(px, d.dx), add(py, d.dy), add(pw, d.dw), add(ph, d.dh)];
        let rect = match self.native {
            Some(native) => native.fit(moved, self.scale),
            None => moved,
        };
        self.quad_at(rect, f, filter)
    }

    pub(crate) fn quad_about(
        &self,
        [x, y, w, h]: [f32; 4],
        pivot: [f32; 2],
        f: FrameUv,
        filter: Filter,
    ) -> Quad {
        let (x, w, px) = (self.map.x(x), self.map.w(w), self.map.x(pivot[0]));
        Quad {
            rect: self.affine.rect([x, y, w, h]),
            uv: f.uv,
            color: self.color,
            pivot: self.affine.point([px, pivot[1]]),
            angle: self.angle,
            layer: f.layer,
            filter,
        }
    }

    pub(crate) fn push(
        &self,
        out: &mut QuadBatch,
        rect: [f32; 4],
        f: FrameUv,
        filter: Filter,
    ) -> bool {
        out.push(self.key, self.quad(rect, f, filter))
    }

    pub(crate) fn push_offset(
        &self,
        out: &mut QuadBatch,
        rect: [f32; 4],
        d: DigitOffset,
        f: FrameUv,
        filter: Filter,
    ) -> bool {
        out.push(self.key, self.quad_offset(rect, d, f, filter))
    }

    pub(crate) fn push_clipped(
        &self,
        out: &mut QuadBatch,
        rect: [f32; 4],
        f: FrameUv,
        filter: Filter,
        clip: Option<ClipRect>,
    ) -> bool {
        let quad = self.quad(rect, f, filter);
        match clip {
            Some(c) => out.push_clipped(self.key, quad, c),
            None => out.push(self.key, quad),
        }
    }

    pub(crate) fn push_placed(
        &self,
        out: &mut QuadBatch,
        rect: [f32; 4],
        pivot: [f32; 2],
        f: FrameUv,
        filter: Filter,
    ) -> bool {
        let quad = Quad {
            rect,
            uv: f.uv,
            color: self.color,
            pivot,
            angle: self.angle,
            layer: f.layer,
            filter,
        };
        out.push(self.key, quad)
    }

    pub(crate) fn push_about(
        &self,
        out: &mut QuadBatch,
        rect: [f32; 4],
        pivot: [f32; 2],
        f: FrameUv,
        filter: Filter,
    ) -> bool {
        out.push(self.key, self.quad_about(rect, pivot, f, filter))
    }
}

pub(crate) fn sample(
    starts: Starts<'_>,
    now: TimeUs,
    state: &State<'_>,
    slot: usize,
    visible: Option<&Program>,
    track: &Track,
) -> Option<(i64, Sample)> {
    let start = starts.at(slot)?;
    if visible.is_some_and(|v| !v.eval_bool(state)) {
        return None;
    }
    let t = elapsed_us(now, start);
    #[cfg(feature = "dev-tools")]
    crate::present::trace::record(|| crate::present::trace::Event::Sampled { slot, age_us: t });
    Some((t, track.sample(t)?))
}

pub(crate) fn tint(a: [f32; 4], b: [f32; 4]) -> [f32; 4] {
    let [a0, a1, a2, a3] = a;
    let [b0, b1, b2, b3] = b;
    [a0 * b0, a1 * b1, a2 * b2, a3 * b3]
}
