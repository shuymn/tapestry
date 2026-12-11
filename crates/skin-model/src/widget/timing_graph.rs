#![deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]

use super::judge_graph::{GraphFit, cut, drawn_pivot, fitted_region, placed};
use super::{Brush, Frame, ImageRef, tint};
use crate::atlas::uv::FrameUv;
use crate::canvas::f32_of;
use crate::pixmap::{Rgba8, over};
use crate::quad::QuadBatch;
use crate::result::view::{DEVIATION_SLOTS, TimingStats};

const REACH: i32 = 150;
const MIN_SCALE: u32 = 10;
const TICK: [f32; 4] = [0.0, 0.0, 0.0, 0.25];
const TICK_ROWS: u32 = 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TimingGraphDef {
    pub gx: u16,
    pub colors: [Rgba8; 8],
    pub average: bool,
    pub dev: bool,
    pub solid: u32,
    pub fit: GraphFit,
}

impl TimingGraphDef {
    #[must_use]
    pub fn quads(&self) -> u32 {
        let gx = u32::from(self.gx);
        let k = gx.min(304 + gx.div_ceil(10));
        5 * k + 11
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct TimingGraph {
    pub(crate) def: TimingGraphDef,
    pub(crate) solid: ImageRef,
}

pub(crate) struct TimingGraphDraw<'a> {
    pub(crate) at: Frame<'a>,
    pub(crate) deviations: Option<&'a [u32; DEVIATION_SLOTS]>,
    pub(crate) timing: Option<TimingStats>,
    pub(crate) areas: Option<[[i16; 2]; 5]>,
    pub(crate) ready: bool,
}

pub(crate) fn scale(largest: u32) -> u32 {
    if largest <= MIN_SCALE {
        MIN_SCALE
    } else {
        largest / 10 * 10 + 10
    }
}

struct Layout<'a> {
    c: i32,
    scale: u32,
    deviations: Option<&'a [u32; DEVIATION_SLOTS]>,
    average: Option<i32>,
    dev: Option<[i32; 2]>,
    areas: Option<[[i32; 2]; 5]>,
    colors: [[f32; 4]; 8],
}

impl Layout<'_> {
    fn bar(&self, j: i32) -> u32 {
        let i = j - self.c;
        if !(-REACH..=REACH).contains(&i) {
            return 0;
        }
        let slot = usize::try_from(i + REACH).unwrap_or(usize::MAX);
        self.deviations
            .and_then(|d| d.get(slot).copied())
            .unwrap_or(0)
    }

    fn tick(&self, j: i32) -> bool {
        j >= self.c % 10 && j <= 2 * self.c && (j - self.c % 10) % 10 == 0
    }

    fn area(&self, j: i32) -> [f32; 4] {
        let Some(areas) = self.areas else {
            return [0.0; 4];
        };
        let i = j - self.c;
        let colors = self.colors.get(3..).unwrap_or(&[]);
        let k = if i == 0 {
            Some(0)
        } else {
            areas
                .iter()
                .position(|&[lo, hi]| if i < 0 { lo <= i } else { hi >= i })
        };
        k.and_then(|k| colors.get(k).copied()).unwrap_or([0.0; 4])
    }

    fn overlaid(&self, j: i32) -> bool {
        self.tick(j)
            || self.average == Some(j)
            || self.dev.is_some_and(|d| d.contains(&j))
            || self.bar(j) > 0
    }

    fn color(&self, j: i32, top: u32) -> [f32; 4] {
        let [bars, average, dev, ..] = self.colors;
        let mut c = self.area(j);
        if top < TICK_ROWS && self.tick(j) {
            c = over(TICK, c);
        }
        if self.average == Some(j) {
            c = over(average, c);
        }
        if let Some(d) = self.dev {
            for line in d {
                if line == j {
                    c = over(dev, c);
                }
            }
        }
        let bar = self.bar(j);
        if bar > 0 && top >= self.scale.saturating_sub(bar) {
            c = over(bars, c);
        }
        c
    }
}

fn round_ms(x100: i64) -> i32 {
    i32::try_from((x100 + 50).div_euclid(100)).unwrap_or(i32::MAX)
}

impl TimingGraph {
    pub(crate) fn draw(
        &self,
        d: &TimingGraphDraw<'_>,
        rect: [f32; 4],
        brush: &Brush,
        out: &mut QuadBatch,
    ) {
        if !d.ready {
            return;
        }
        let [.., pw, ph] = placed(rect, brush);
        if !(pw > 0.0 && ph > 0.0) {
            return;
        }
        let Some(f) = self.solid.frame(d.at.starts, d.at.now, d.at.uvs) else {
            return;
        };
        let def = &self.def;
        let gx = i32::from(def.gx);
        if gx == 0 {
            return;
        }
        let c = gx / 2;
        let deviations = d.deviations.filter(|_| d.timing.is_some());
        let largest = deviations
            .and_then(|s| s.iter().copied().max())
            .unwrap_or(0);
        let scale = scale(largest);
        let average = d.timing.map(|t| c + round_ms(i64::from(t.mean_x100)));
        let dev = d.timing.and_then(|t| {
            let a = c + round_ms(i64::from(t.mean_x100));
            let s = round_ms(i64::from(t.sd_x100));
            def.dev.then_some([a + s, a - s])
        });
        let l = Layout {
            c,
            scale,
            deviations,
            average: average.filter(|_| def.average),
            dev,
            areas: d.areas.map(|a| {
                a.map(|[lo, hi]| [i32::from(lo).clamp(-c, c), i32::from(hi).clamp(-c, c)])
            }),
            colors: def.colors.map(Rgba8::unit),
        };
        let n = u32::from(def.gx);
        let (fitted @ [x, y, w, h], clip) = fitted_region(rect, brush, def.fit, [n, scale]);
        if !(w > 0.0 && h > 0.0) {
            return;
        }
        let g = Grid {
            x: f64::from(x),
            y: f64::from(y),
            w: f64::from(w),
            h: f64::from(h),
            gx: f64::from(n),
            scale: f64::from(scale),
            pivot: drawn_pivot(fitted, clip, brush.pivot),
            clip,
            brush,
            f,
            image: self.solid,
        };
        let mut run: Option<(i32, [f32; 4])> = None;
        for j in 0..=gx {
            let overlaid = j < gx && l.overlaid(j);
            let area = if j < gx { l.area(j) } else { [0.0; 4] };
            if let Some((from, color)) = run
                && (j == gx || overlaid || color != area)
            {
                if !g.push([from, j], [0, scale], color, out) {
                    return;
                }
                run = None;
            }
            if j == gx {
                break;
            }
            if overlaid {
                if !g.column(&l, j, out) {
                    return;
                }
            } else if run.is_none() {
                run = Some((j, area));
            }
        }
    }
}

struct Grid<'a> {
    x: f64,
    y: f64,
    w: f64,
    h: f64,
    gx: f64,
    scale: f64,
    pivot: [f32; 2],
    clip: Option<[f32; 4]>,
    brush: &'a Brush,
    f: FrameUv,
    image: ImageRef,
}

impl Grid<'_> {
    fn push(
        &self,
        [from, to]: [i32; 2],
        [top, bottom]: [u32; 2],
        color: [f32; 4],
        out: &mut QuadBatch,
    ) -> bool {
        let [.., alpha] = color;
        if to <= from || bottom <= top || alpha <= 0.0 {
            return true;
        }
        let col = |j: i32| self.x + self.w * f64::from(j) / self.gx;
        let row = |r: u32| self.y + self.h * f64::from(r) / self.scale;
        let rect = [
            f32_of(col(from)),
            f32_of(row(top)),
            f32_of(col(to) - col(from)),
            f32_of(row(bottom) - row(top)),
        ];
        let b = Brush {
            color: tint(self.brush.color, color),
            ..*self.brush
        };
        let Some((rect, uv)) = cut(rect, self.f.uv, self.clip) else {
            return true;
        };
        let f = FrameUv {
            uv,
            layer: self.f.layer,
        };
        b.push_placed(out, rect, self.pivot, f, self.image.filter)
    }

    fn column(&self, l: &Layout<'_>, j: i32, out: &mut QuadBatch) -> bool {
        let scale = l.scale;
        let bar_top = scale.saturating_sub(l.bar(j));
        let mut cuts = [0, TICK_ROWS.min(scale), bar_top, scale];
        cuts.sort_unstable();
        for pair in cuts.windows(2) {
            let &[top, bottom] = pair else {
                continue;
            };
            if bottom > top && !self.push([j, j + 1], [top, bottom], l.color(j, top), out) {
                return false;
            }
        }
        true
    }
}
