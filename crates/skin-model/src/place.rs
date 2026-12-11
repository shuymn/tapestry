#![deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]

use bms_model::{LANE_COUNT, Lane};

use crate::canvas::{Canvas, Fit, f32_of};
use crate::layout::{Adjust, Anchor, Controls, Layout, Region, RegionDef};
use crate::widget::lanes::{Geometry, LaneFrameGeometry, Lanes, Side};

pub const MIN_VISIBLE: i32 = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Place {
    pub region: Region,
    pub pivot: Anchor,
    pub bind: Bind,
    pub fill: Fill,
    pub native: Option<Native>,
    pub follow: Follow,
    pub angle: AngleFollow,
}

impl Place {
    pub const SCREEN: Self = Self {
        region: Region::Screen,
        pivot: Anchor::TopLeft,
        bind: Bind::None,
        fill: Fill::None,
        native: None,
        follow: Follow::NONE,
        angle: AngleFollow::None,
    };
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum AngleFollow {
    #[default]
    None,
    Turntable,
}

pub const TURNTABLE_UNITS_PER_DEGREE: i32 = 6_000;

impl AngleFollow {
    pub(crate) fn degrees(self, turntable: i32) -> f32 {
        match self {
            Self::None => 0.0,
            Self::Turntable => f32_of(f64::from(turntable) / f64::from(TURNTABLE_UNITS_PER_DEGREE)),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Follow {
    pub lift: bool,
    pub cover: bool,
    pub hidden: bool,
}

impl Follow {
    pub const NONE: Self = Self {
        lift: false,
        cover: false,
        hidden: false,
    };
    pub const LIFT: Self = Self {
        lift: true,
        ..Self::NONE
    };
    pub const COVER: Self = Self {
        cover: true,
        ..Self::NONE
    };
    pub const LIFT_AND_COVER: Self = Self {
        lift: true,
        cover: true,
        hidden: false,
    };
    pub const HIDDEN: Self = Self {
        hidden: true,
        ..Self::NONE
    };

    pub(crate) fn dy(self, g: Option<&LaneFrameGeometry>) -> f64 {
        let Some(g) = g else {
            return 0.0;
        };
        let mut dy = if self.cover { g.cover_px } else { 0.0 };
        if self.lift {
            dy -= g.lift_px;
        }
        if self.hidden {
            dy -= g.hidden_px;
        }
        dy
    }

    pub(crate) fn hides(self, g: Option<&LaneFrameGeometry>) -> bool {
        self.hidden && g.is_some_and(|g| !g.hidden_on)
    }

    pub(crate) fn translate(self, rect: [f32; 4], g: Option<&LaneFrameGeometry>) -> [f32; 4] {
        if self == Self::NONE {
            return rect;
        }
        let [x, y, w, h] = rect;
        [x, f32_of(f64::from(y) + self.dy(g)), w, h]
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Native {
    NoLarger([u32; 2]),
    Exact([u32; 2]),
}

impl Native {
    pub(crate) fn fit(self, [x, y, w, h]: [f32; 4], scale: f32) -> [f32; 4] {
        let (Self::NoLarger([iw, ih]) | Self::Exact([iw, ih])) = self;
        if iw == 0 || ih == 0 || scale <= 0.0 {
            return [x, y, w, h];
        }
        let s = f64::from(scale);
        let (iw, ih) = (f64::from(iw), f64::from(ih));
        let (fw, fh) = (f64::from(w), f64::from(h));
        let k = match self {
            Self::NoLarger(_) => (fw * s / iw).min(fh * s / ih).min(1.0),
            Self::Exact(_) => 1.0,
        };
        let (nw, nh) = (iw * k / s, ih * k / s);
        [
            f32_of(f64::from(x) + (fw - nw) / 2.0),
            f32_of(f64::from(y) + (fh - nh) / 2.0),
            f32_of(nw),
            f32_of(nh),
        ]
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Bind {
    None,
    Lane(Lane),
    Lanes,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fill {
    None,
    Cover,
    Stretch,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Affine {
    pub scale: [f32; 2],
    pub offset: [f32; 2],
}

impl Affine {
    pub const IDENTITY: Self = Self {
        scale: [1.0, 1.0],
        offset: [0.0, 0.0],
    };

    #[must_use]
    pub fn point(&self, [x, y]: [f32; 2]) -> [f32; 2] {
        let ([sx, sy], [ox, oy]) = (self.scale, self.offset);
        [sx * x + ox, sy * y + oy]
    }

    #[must_use]
    pub fn rect(&self, [x, y, w, h]: [f32; 4]) -> [f32; 4] {
        let [sx, sy] = self.scale;
        let [x, y] = self.point([x, y]);
        [x, y, sx * w, sy * h]
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RegionPlacement {
    pub affine: Affine,
    pub visible: bool,
    pub bounds: Option<[f32; 4]>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Placement {
    regions: [RegionPlacement; Region::COUNT],
    cover: Affine,
    stretch: Affine,
    current: Geometry,
    authored: Geometry,
}

pub(crate) type Bounds = [i64; 4];

pub(crate) fn union(a: Option<Bounds>, b: Bounds) -> Bounds {
    a.map_or(b, |[x0, y0, x1, y1]| {
        [x0.min(b[0]), y0.min(b[1]), x1.max(b[2]), y1.max(b[3])]
    })
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Regions {
    pub(crate) fit: Fit,
    pub(crate) defs: [RegionDef; Region::COUNT],
    pub(crate) fixed: [Option<Bounds>; Region::COUNT],
    pub(crate) authored: [Option<Bounds>; Region::COUNT],
    pub(crate) lanes: [Option<Bounds>; LANE_COUNT],
    pub(crate) span: Option<Bounds>,
    pub(crate) lanes_in: Option<Region>,
}

fn interval(a: f64, b: f64, c: f64) -> [f64; 2] {
    let m = (b - a).min(f64::from(MIN_VISIBLE));
    [m - b, c - m - a]
}

fn contains_zero([lo, hi]: [f64; 2]) -> bool {
    lo <= 0.0 && 0.0 <= hi
}

fn clamp(v: f64, [lo, hi]: [f64; 2]) -> f64 {
    v.max(lo).min(hi)
}

#[derive(Clone, Copy)]
struct Axis {
    base: f64,
    range: [f64; 2],
}

impl Axis {
    const FREE: [f64; 2] = [f64::NEG_INFINITY, f64::INFINITY];

    fn new(b: [f64; 2], a: [f64; 2], p: f64, s: f64, shift: f64, c: f64) -> Self {
        let base = p * (1.0 - s) + shift;
        let range = interval(s * b[0] + base, s * b[1] + base, c);
        let author = interval(a[0] + shift, a[1] + shift, c);
        let range = if contains_zero(author) {
            range
        } else {
            [range[0].min(0.0), range[1].max(0.0)]
        };
        Self { base, range }
    }
}

#[expect(
    clippy::cast_precision_loss,
    reason = "box edges are within ±2^26: a glyph strip of 11 cells of ±2^21 pitch from a corner within ±2^21"
)]
fn f(v: i64) -> f64 {
    v as f64
}

impl Regions {
    pub(crate) fn controls(&self, r: Region) -> Controls {
        let has = self.authored.get(r.index()).is_some_and(Option::is_some);
        if !has || self.fit == Fit::Fixed {
            return Controls::default();
        }
        let optional = self.defs.get(r.index()).is_some_and(|d| d.optional);
        match r {
            Region::Playfield => Controls {
                position: true,
                scale: true,
                lane_width: self.lanes_in == Some(Region::Playfield),
                hide: false,
            },
            Region::Judge => Controls {
                position: true,
                scale: true,
                lane_width: false,
                hide: true,
            },
            Region::Left | Region::Right | Region::Top | Region::Bottom => Controls {
                position: true,
                scale: true,
                lane_width: false,
                hide: optional,
            },
            Region::Screen => Controls::default(),
        }
    }

    pub(crate) fn effective(&self, r: Region, layout: &Layout) -> Adjust {
        let c = self.controls(r);
        let a = layout.get(r);
        let id = Adjust::IDENTITY;
        Adjust {
            x: if c.position { a.x } else { id.x },
            y: if c.position { a.y } else { id.y },
            scale: if c.scale { a.scale } else { id.scale },
            visible: if c.hide { a.visible } else { id.visible },
        }
    }

    pub(crate) fn lane_width(&self, layout: &Layout) -> u16 {
        if self.controls(Region::Playfield).lane_width {
            layout.lane_width()
        } else {
            100
        }
    }

    fn anchor(&self, r: Region) -> Anchor {
        self.defs
            .get(r.index())
            .map_or(Anchor::TopLeft, |d| d.anchor)
    }

    fn current(&self, r: Region, authored: &Geometry, current: &Geometry) -> Option<[f64; 4]> {
        let fixed = self.fixed.get(r.index()).copied().flatten();
        let mut out = fixed.map(|b| b.map(f));
        if self.lanes_in == Some(r) {
            let bound = self
                .lanes
                .iter()
                .zip(authored.lanes.iter().zip(&current.lanes))
                .map(|(b, (a, c))| (*b, *a, *c))
                .chain(std::iter::once((self.span, authored.span, current.span)));
            for (b, a, c) in bound {
                let Some([x0, y0, x1, y1]) = b else {
                    continue;
                };
                let map = |x: i64| c[0] + (f(x) - a[0]) * c[1] / a[1];
                let m = [map(x0), f(y0), map(x1), f(y1)];
                out = Some(out.map_or(m, |o| {
                    [
                        o[0].min(m[0]),
                        o[1].min(m[1]),
                        o[2].max(m[2]),
                        o[3].max(m[3]),
                    ]
                }));
            }
        }
        out
    }

    pub(crate) fn place(
        &self,
        lanes: Option<&Lanes>,
        canvas: &Canvas,
        layout: &Layout,
        scratch: Side,
    ) -> Placement {
        let [cw, ch] = canvas.size().map(f64::from);
        let identity = RegionPlacement {
            affine: Affine::IDENTITY,
            visible: true,
            bounds: None,
        };
        let fx = self.anchor(Region::Playfield).halves()[0];
        let (authored, current) = lanes.map_or((Geometry::NONE, Geometry::NONE), |l| {
            (
                l.authored(),
                l.geometry(scratch, self.lane_width(layout), fx),
            )
        });
        let k = (cw / 1_920.0).max(ch / 1_080.0);
        let mut out = Placement {
            regions: [identity; Region::COUNT],
            cover: Affine {
                scale: [f32_of(k); 2],
                offset: [f32_of(cw / 2.0 - 960.0 * k), f32_of(ch / 2.0 - 540.0 * k)],
            },
            stretch: Affine {
                scale: [f32_of(cw / 1_920.0), f32_of(ch / 1_080.0)],
                offset: [0.0, 0.0],
            },
            current,
            authored,
        };
        if self.fit == Fit::Fixed {
            return out;
        }
        let inset = f64::from(layout.inset()).clamp(0.0, ((cw - 1_920.0) / 2.0).max(0.0));
        let shift = |r: Region| {
            let [fx, fy] = self.anchor(r).fractions().map(f64::from);
            let i = if r == Region::Screen { 0.0 } else { inset };
            [i + fx * (cw - 2.0 * i - 1_920.0), fy * (ch - 1_080.0)]
        };
        let axes = |r: Region| -> Option<([f64; 4], [Axis; 2], f64)> {
            let now = self.current(r, &authored, &current)?;
            let author = self.authored.get(r.index()).copied().flatten()?.map(f);
            let a = self.effective(r, layout);
            let s = f64::from(a.scale) / 100.0;
            let [fx, fy] = self.anchor(r).fractions().map(f64::from);
            let p = [
                author[0] + fx * (author[2] - author[0]),
                author[1] + fy * (author[3] - author[1]),
            ];
            let sh = shift(if r == Region::Judge {
                Region::Playfield
            } else {
                r
            });
            let [nx0, ny0, nx1, ny1] = now;
            let [ax0, ay0, ax1, ay1] = author;
            let [px, py] = p;
            let [shx, shy] = sh;
            let x = Axis::new([nx0, nx1], [ax0, ax1], px, s, shx, cw);
            let y = Axis::new([ny0, ny1], [ay0, ay1], py, s, shy, ch);
            Some((now, [x, y], s))
        };
        let range_of = |r: Region, ax: &Axis| {
            if self.controls(r).position {
                ax.range
            } else {
                [0.0, 0.0]
            }
        };
        let requested = |r: Region| {
            let a = self.effective(r, layout);
            [f64::from(a.x), f64::from(a.y)]
        };
        let mut set = |r: Region, now: [f64; 4], s: f64, o: [f64; 2], visible: bool| {
            if let Some(slot) = out.regions.get_mut(r.index()) {
                let [x0, y0, x1, y1] = now;
                *slot = RegionPlacement {
                    affine: Affine {
                        scale: [f32_of(s); 2],
                        offset: o.map(f32_of),
                    },
                    visible,
                    bounds: Some([
                        f32_of(s * x0 + o[0]),
                        f32_of(s * y0 + o[1]),
                        f32_of(s * (x1 - x0)),
                        f32_of(s * (y1 - y0)),
                    ]),
                };
            }
        };
        let play = axes(Region::Playfield);
        let judge_axes = axes(Region::Judge);
        let judge_visible = self.effective(Region::Judge, layout).visible;
        let judge = judge_axes.filter(|_| judge_visible);
        let mut t_play = [0.0; 2];
        let mut t_judge = [0.0; 2];
        let want_play = requested(Region::Playfield);
        let want_judge = requested(Region::Judge);
        for i in 0..2 {
            let p = play
                .as_ref()
                .and_then(|(_, ax, _)| ax.get(i))
                .map_or([0.0, 0.0], |ax| range_of(Region::Playfield, ax));
            let j = judge
                .as_ref()
                .and_then(|(_, ax, _)| ax.get(i))
                .map_or(Axis::FREE, |ax| ax.range);
            let local = clamp(
                want_judge.get(i).copied().unwrap_or(0.0),
                [j[0] - p[1], j[1] - p[0]],
            );
            let both = [p[0].max(j[0] - local), p[1].min(j[1] - local)];
            let tp = clamp(want_play.get(i).copied().unwrap_or(0.0), both);
            if let (Some(a), Some(b)) = (t_play.get_mut(i), t_judge.get_mut(i)) {
                *a = tp;
                *b = local;
            }
        }
        if let Some((now, [ax, ay], s)) = play {
            let o = [ax.base + t_play[0], ay.base + t_play[1]];
            set(Region::Playfield, now, s, o, true);
        }
        if let Some((now, [ax, ay], s)) = judge_axes {
            let o = [
                ax.base + t_judge[0] + t_play[0],
                ay.base + t_judge[1] + t_play[1],
            ];
            set(Region::Judge, now, s, o, judge_visible);
        }
        for r in [Region::Left, Region::Right, Region::Top, Region::Bottom] {
            let Some((now, [ax, ay], s)) = axes(r) else {
                continue;
            };
            let [wx, wy] = requested(r);
            let o = [
                ax.base + clamp(wx, range_of(r, &ax)),
                ay.base + clamp(wy, range_of(r, &ay)),
            ];
            set(r, now, s, o, self.effective(r, layout).visible);
        }
        let screen = shift(Region::Screen);
        if let Some(slot) = out.regions.get_mut(Region::Screen.index()) {
            slot.affine.offset = screen.map(f32_of);
        }
        out
    }
}

impl Placement {
    #[must_use]
    pub fn region(&self, r: Region) -> RegionPlacement {
        self.regions
            .get(r.index())
            .copied()
            .unwrap_or(RegionPlacement {
                affine: Affine::IDENTITY,
                visible: true,
                bounds: None,
            })
    }

    #[must_use]
    pub fn lane(&self, lane: Lane) -> [f32; 2] {
        self.current
            .lanes
            .get(lane.index())
            .map_or([0.0; 2], |l| l.map(f32_of))
    }

    pub(crate) fn affine(&self, region: Region, fill: Fill) -> Affine {
        match fill {
            Fill::None => self.region(region).affine,
            Fill::Cover => self.cover,
            Fill::Stretch => self.stretch,
        }
    }

    pub(crate) fn geometry(&self) -> &Geometry {
        &self.current
    }

    pub(crate) fn bind(&self, bind: Bind) -> LaneMap {
        let pair = match bind {
            Bind::None => None,
            Bind::Lane(l) => self
                .authored
                .lanes
                .get(l.index())
                .zip(self.current.lanes.get(l.index()))
                .map(|(a, c)| (*a, *c)),
            Bind::Lanes => Some((self.authored.span, self.current.span)),
        };
        LaneMap(pair.map(|([ax, aw], [cx, cw])| [ax, cx, cw / aw]))
    }
}

#[derive(Clone, Copy)]
pub(crate) struct LaneMap(Option<[f64; 3]>);

impl LaneMap {
    #[cfg(test)]
    pub(crate) const IDENTITY: Self = Self(None);

    pub(crate) fn x(self, x: f32) -> f32 {
        self.0
            .map_or(x, |[ax, cx, r]| f32_of(cx + (f64::from(x) - ax) * r))
    }

    pub(crate) fn w(self, w: f32) -> f32 {
        self.0.map_or(w, |[_, _, r]| f32_of(f64::from(w) * r))
    }
}
