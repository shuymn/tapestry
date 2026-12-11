use skin_model::{End, MAX_KEY_US, Native};

use super::asset::Axis;
use super::geom::{Q, Rect};
use super::report::TrackWhy;
use crate::error::ImportError;
use crate::resolve::Definition;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct SrcKey {
    pub(crate) at: i64,
    pub(crate) rect: [i32; 4],
    pub(crate) color: [i32; 4],
    pub(crate) angle: i32,
}

impl SrcKey {
    pub(crate) const NEUTRAL: Self = Self {
        at: 0,
        rect: [0; 4],
        color: [255; 4],
        angle: 0,
    };

    fn same_values(&self, o: &Self) -> bool {
        self.rect == o.rect && self.color == o.color && self.angle == o.angle
    }
}

#[derive(Debug)]
pub(crate) struct Keys {
    pub(crate) keys: Vec<SrcKey>,
    /// The first non-zero `acc` in source order (`SkinObject.java:217`).
    pub(crate) acc: i32,
    pub(crate) clip: bool,
    pub(crate) clamped: Option<u32>,
}

/// Reads the keys `ids` of a destination with the source's inheritance
/// (`JSONSkinLoader.java:425-482` at `0.8.9`): the first key's omitted
/// fields default to 0 (255 for colour), a later key's to the previous
/// key's. Colour is clamped per key, as libGDX's `Color` constructor
/// does (`Color.java:88` at 1.9.9), so an imported skin looks as its
/// author saw it rather than being refused.
pub(crate) fn read(def: &mut Definition, ids: &[u32]) -> Result<Keys, ImportError> {
    const FIELDS: [&str; 15] = [
        "time", "x", "y", "w", "h", "acc", "a", "r", "g", "b", "angle", "clip_x", "clip_y",
        "clip_w", "clip_h",
    ];
    const DEFAULTS: [i32; 15] = [
        0,
        0,
        0,
        0,
        0,
        0,
        255,
        255,
        255,
        255,
        0,
        i32::MIN,
        i32::MIN,
        i32::MIN,
        i32::MIN,
    ];
    let mut keys = Vec::with_capacity(ids.len());
    let mut prev: Option<[i32; 15]> = None;
    let (mut acc, mut clip, mut clamped) = (0, false, None);
    for &id in ids {
        let fields = def.fields(id, FIELDS);
        let mut v = [i32::MIN; 15];
        for ((slot, field), name) in v.iter_mut().zip(fields).zip(FIELDS) {
            if let Some(f) = field {
                *slot = def.int(f, name)?;
            }
        }
        for (i, slot) in v.iter_mut().enumerate() {
            if *slot == i32::MIN {
                *slot = match prev {
                    Some(p) => p.get(i).copied().unwrap_or(i32::MIN),
                    None => DEFAULTS.get(i).copied().unwrap_or(i32::MIN),
                };
            }
        }
        let [t, x, y, w, h, a_cc, a, r, g, b, angle, cx, cy, cw, ch] = v;
        if acc == 0 {
            acc = a_cc;
        }
        clip |= [cx, cy, cw, ch].iter().all(|&c| c != i32::MIN);
        let color = [a, r, g, b];
        if clamped.is_none() && color.iter().any(|c| !(0..=255).contains(c)) {
            clamped = Some(id);
        }
        keys.push(SrcKey {
            at: i64::from(t),
            rect: [x, y, w, h],
            color: color.map(|c| c.clamp(0, 255)),
            angle,
        });
        prev = Some(v);
    }
    Ok(Keys {
        keys,
        acc,
        clip,
        clamped,
    })
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Accepted {
    pub(crate) keys: Vec<SrcKey>,
    pub(crate) end: End,
    fixed: Fixed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Fixed {
    color: bool,
    but_alpha: bool,
}

impl Fixed {
    fn of(keys: &[SrcKey]) -> Self {
        let all = |f: fn(&SrcKey, &SrcKey) -> bool| {
            keys.windows(2).all(|w| match w {
                [a, b] => f(a, b),
                _ => true,
            })
        };
        Self {
            color: all(|a, b| a.color == b.color),
            but_alpha: all(|a, b| {
                let ([_, rgb_a @ ..], [_, rgb_b @ ..]) = (a.color, b.color);
                a.rect == b.rect && a.angle == b.angle && rgb_a == rgb_b
            }),
        }
    }
}

impl Accepted {
    pub(crate) fn identical(&self) -> bool {
        self.fixed.color && self.fixed.but_alpha
    }

    pub(crate) fn fixed_color(&self) -> bool {
        self.fixed.color
    }

    pub(crate) fn fixed_but_alpha(&self) -> bool {
        self.fixed.but_alpha
    }
}

pub(crate) fn accept(mut keys: Vec<SrcKey>, l: i32) -> Result<Option<Accepted>, TrackWhy> {
    keys.sort_by_key(|k| k.at);
    // The source decides what stays fixed over every key it was given
    // (`SkinObject.java:198-216`), the keys pruned below included.
    let fixed = Fixed::of(&keys);
    let mut out: Vec<SrcKey> = Vec::with_capacity(keys.len());
    let mut iter = keys.into_iter().peekable();
    while let Some(k) = iter.next() {
        let keep = match out.last().filter(|p| p.at == k.at) {
            None => true,
            Some(first) => iter.peek().is_none_or(|n| n.at != k.at) && !first.same_values(&k),
        };
        if keep {
            out.push(k);
        }
    }
    let (Some(first), Some(last)) = (out.first(), out.last()) else {
        return Ok(None);
    };
    let (k0, kn, l) = (first.at, last.at, i64::from(l));
    if k0 < 0 {
        return Err(TrackWhy::NegativeStart);
    }
    if kn.saturating_mul(1000) > MAX_KEY_US {
        return Err(TrackWhy::Limits);
    }
    let end = if l == -1 {
        End::Hide
    } else if kn == 0 || l > kn {
        if first.same_values(last) {
            End::Hold
        } else {
            return Err(TrackWhy::FallbackToFirst);
        }
    } else if l == kn {
        End::Hold
    } else if k0 == kn {
        return Ok(None);
    } else {
        let from = l * 1000;
        if from < -MAX_KEY_US {
            return Err(TrackWhy::Limits);
        }
        End::Loop {
            from: bms_model::TimeUs(from),
        }
    };
    Ok(Some(Accepted {
        keys: out,
        end,
        fixed,
    }))
}

/// A stretch mode (`StretchType.java:16-105`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Stretch {
    Identity,
    Inner,
    Outer,
    FitWidth,
    FitHeight,
    NoExpanding,
    NoResize,
    Trimmed,
}

impl Stretch {
    pub(crate) const fn chart(self) -> Option<skin_model::chart_image::ChartStretch> {
        use skin_model::chart_image::ChartStretch;
        match self {
            Self::Identity => Some(ChartStretch::Fill),
            Self::Inner => Some(ChartStretch::Inner),
            Self::Outer => Some(ChartStretch::Outer),
            Self::FitWidth => Some(ChartStretch::FitWidth),
            Self::FitHeight => Some(ChartStretch::FitHeight),
            Self::NoExpanding => Some(ChartStretch::NoExpanding),
            Self::NoResize => Some(ChartStretch::NoResize),
            Self::Trimmed => None,
        }
    }

    pub(crate) fn of(mode: i32) -> Self {
        match mode {
            1 => Self::Inner,
            2 => Self::Outer,
            4 => Self::FitWidth,
            6 => Self::FitHeight,
            8 => Self::NoExpanding,
            9 => Self::NoResize,
            3 | 5 | 7 | 10 => Self::Trimmed,
            _ => Self::Identity,
        }
    }
}

impl Stretch {
    pub(crate) fn native(self, cell: [u32; 2]) -> Option<Native> {
        match self {
            Self::NoExpanding => Some(Native::NoLarger(cell)),
            Self::NoResize => Some(Native::Exact(cell)),
            _ => None,
        }
    }
}

pub(crate) type Branches = u8;

pub(crate) const ANY_BRANCH: Branches = 0xFF;

fn fit_height(r: Rect, h: Q) -> Option<Rect> {
    Some(Rect {
        y: r.y.add(r.h.sub(h)?.half()?)?,
        h,
        ..r
    })
}

fn fit_width(r: Rect, w: Q) -> Option<Rect> {
    Some(Rect {
        x: r.x.add(r.w.sub(w)?.half()?)?,
        w,
        ..r
    })
}

pub(crate) fn stretch(mode: Stretch, r: Rect, [iw, ih]: [u32; 2]) -> Option<(Rect, Branches)> {
    let (iw, ih) = (Q::int(iw), Q::int(ih));
    let sx = r.w.div(iw)?;
    let sy = r.h.div(ih)?;
    let cmp = |a: Q, b: Q| match a.cmp(&b) {
        std::cmp::Ordering::Less => 0b01,
        std::cmp::Ordering::Greater => 0b10,
        std::cmp::Ordering::Equal => 0b11,
    };
    Some(match mode {
        Stretch::Identity | Stretch::Trimmed => (r, 0b1),
        Stretch::Inner | Stretch::Outer => {
            let b = cmp(sx, sy);
            let height_first = if mode == Stretch::Inner {
                b & 0b01 != 0
            } else {
                b & 0b10 != 0
            };
            let out = if height_first {
                fit_height(r, ih.mul(sx)?)?
            } else {
                fit_width(r, iw.mul(sy)?)?
            };
            (out, b)
        }
        Stretch::FitWidth => (fit_height(r, ih.mul(r.w)?.div(iw)?)?, 0b1),
        Stretch::FitHeight => (fit_width(r, iw.mul(r.h)?.div(ih)?)?, 0b1),
        Stretch::NoExpanding => {
            let one = Q::int(1);
            let scale = one.min(sx).min(sy);
            let b = u8::from(scale == one)
                | (u8::from(scale == sx) << 1)
                | (u8::from(scale == sy) << 2);
            let r = fit_width(r, iw.mul(scale)?)?;
            (fit_height(r, ih.mul(scale)?)?, b)
        }
        Stretch::NoResize => (fit_height(fit_width(r, iw)?, ih)?, 0b1),
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TrimMode {
    Cover,
    Width,
    Height,
}

impl TrimMode {
    pub(crate) fn of(mode: i32) -> Option<Self> {
        match mode {
            3 => Some(Self::Cover),
            5 => Some(Self::Width),
            7 => Some(Self::Height),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Trim {
    Fit(Rect),
    Crop { axis: Axis, kept: Q },
}

pub(crate) fn kept(len: Q, other: Q, [i_len, i_other]: [u32; 2]) -> Option<Option<Q>> {
    let (i_len, i_other) = (Q::int(i_len), Q::int(i_other));
    if len.mul(i_other)? >= other.mul(i_len)? {
        return Some(None);
    }
    if other == Q::ZERO {
        return Some(Some(len));
    }
    Some(Some(len.mul(i_other)?.div(other)?))
}

pub(crate) fn crop_middle(at: u32, len: u32, kept: Q) -> Option<[u32; 2]> {
    let first = Q::int(at).add(Q::int(len).sub(kept)?.half()?)?;
    let (start, end) = (first.round()?, first.add(kept)?.round()?);
    let n = u32::try_from(end.checked_sub(start)?)
        .ok()
        .filter(|&n| n > 0)?;
    Some([u32::try_from(start).ok()?, n])
}

/// `r` under trimmed stretch `mode` against a native frame of `[iw, ih]` texels
/// (`skin/StretchType.java:47-80, 119-153`); `None` on overflow.
pub(crate) fn trim(mode: TrimMode, r: Rect, cell: [u32; 2]) -> Option<Trim> {
    let [iw, ih] = cell;
    let rows = |r: Rect| -> Option<Trim> {
        Some(match kept(r.h, r.w, [ih, iw])? {
            Some(kept) => Trim::Crop {
                axis: Axis::Rows,
                kept,
            },
            None => Trim::Fit(fit_height(r, Q::int(ih).mul(r.w)?.div(Q::int(iw))?)?),
        })
    };
    let cols = |r: Rect| -> Option<Trim> {
        Some(match kept(r.w, r.h, [iw, ih])? {
            Some(kept) => Trim::Crop {
                axis: Axis::Cols,
                kept,
            },
            None => Trim::Fit(fit_width(r, Q::int(iw).mul(r.h)?.div(Q::int(ih))?)?),
        })
    };
    match mode {
        TrimMode::Cover if r.w.mul(Q::int(ih))? >= r.h.mul(Q::int(iw))? => rows(r),
        TrimMode::Cover | TrimMode::Height => cols(r),
        TrimMode::Width => rows(r),
    }
}

pub(crate) fn one_branch(shared: Branches) -> bool {
    shared != 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chart_image_stretches_agree_with_the_baked_ones() {
        use skin_model::chart_image::ChartStretch;
        let modes = [
            (0, ChartStretch::Fill),
            (1, ChartStretch::Inner),
            (2, ChartStretch::Outer),
            (4, ChartStretch::FitWidth),
            (6, ChartStretch::FitHeight),
        ];
        let boxes = [
            [100, 100, 400, 100],
            [-30, 20, 100, 400],
            [0, 0, 640, 480],
            [5, 7, 333, 333],
            [10, 10, 2, 2],
            [11, 13, 3, 2],
            [0, 0, 7, 8],
        ];
        let natives = [
            [200, 100],
            [100, 200],
            [640, 480],
            [1, 1],
            [1_920, 1_080],
            [2, 1],
            [1, 2],
            [25, 25],
        ];
        let height = i32::try_from(super::super::geom::HEIGHT).unwrap();
        for (mode, chart) in modes {
            for b in boxes {
                for n in natives {
                    let [x, y, w, h] = b;
                    let up = Rect {
                        x: Q::int(x),
                        y: Q::int(height - y - h),
                        w: Q::int(w),
                        h: Q::int(h),
                    };
                    let (baked, _) = stretch(Stretch::of(mode), up, n).unwrap();
                    let baked = baked.model().unwrap().map(|v| v as f32);
                    let (placed, native) = chart.place(b.map(|v| v as f32), n);
                    assert_eq!(native, None);
                    assert_eq!(placed, baked, "mode {mode} {b:?} {n:?}");
                }
            }
        }
        for n in natives {
            let r = [0.0, 0.0, 10.0, 10.0];
            assert_eq!(
                ChartStretch::NoExpanding.place(r, n).1,
                Stretch::of(8).native(n)
            );
            assert_eq!(
                ChartStretch::NoResize.place(r, n).1,
                Stretch::of(9).native(n)
            );
        }
    }

    fn key(at: i64, x: i32) -> SrcKey {
        SrcKey {
            at,
            rect: [x, 0, 1, 1],
            color: [255; 4],
            angle: 0,
        }
    }

    #[test]
    fn end_modes_follow_the_sampler() {
        let one = |at, l| accept(vec![key(at, 0)], l);
        assert_eq!(one(0, -1).unwrap().unwrap().end, End::Hide);
        assert_eq!(one(0, -5).unwrap().unwrap().end, End::Hold);
        assert_eq!(one(0, 5).unwrap().unwrap().end, End::Hold);
        assert_eq!(one(10, 10).unwrap().unwrap().end, End::Hold);
        assert_eq!(one(10, 20).unwrap().unwrap().end, End::Hold);
        assert_eq!(one(10, 5), Ok(None));
        assert_eq!(one(10, -5), Ok(None));
        let two = |l| accept(vec![key(10, 0), key(20, 5)], l);
        assert_eq!(
            two(15).unwrap().unwrap().end,
            End::Loop {
                from: bms_model::TimeUs(15_000)
            }
        );
        assert_eq!(two(30), Err(TrackWhy::FallbackToFirst));
        assert_eq!(
            two(5).unwrap().unwrap().end,
            End::Loop {
                from: bms_model::TimeUs(5_000)
            }
        );
        assert_eq!(
            two(0).unwrap().unwrap().end,
            End::Loop {
                from: bms_model::TimeUs(0)
            }
        );
        assert_eq!(
            two(-5).unwrap().unwrap().end,
            End::Loop {
                from: bms_model::TimeUs(-5_000)
            }
        );
        let earliest = i32::try_from(MAX_KEY_US / 1000).unwrap();
        assert_eq!(
            two(-earliest).unwrap().unwrap().end,
            End::Loop {
                from: bms_model::TimeUs(-MAX_KEY_US)
            }
        );
        assert_eq!(two(-earliest - 1), Err(TrackWhy::Limits));
    }

    #[test]
    fn equal_times_keep_the_first_and_last_of_a_run() {
        let xs = |t: &Accepted| t.keys.iter().map(|k| (k.at, k.rect[0])).collect::<Vec<_>>();
        let t = accept(vec![key(0, 0), key(10, 0), key(10, 0)], 0)
            .unwrap()
            .unwrap();
        assert_eq!(xs(&t), [(0, 0), (10, 0)]);
        let t = accept(
            vec![key(0, 0), key(10, 1), key(10, 2), key(10, 3), key(20, 4)],
            -1,
        )
        .unwrap()
        .unwrap();
        assert_eq!(xs(&t), [(0, 0), (10, 1), (10, 3), (20, 4)]);
        let t = accept(vec![key(10, 1), key(10, 2), key(10, 1)], 10)
            .unwrap()
            .unwrap();
        assert_eq!(xs(&t), [(10, 1)]);
        let zero = |l| accept(vec![key(0, 0), key(0, 5)], l);
        assert_eq!(zero(0), Err(TrackWhy::FallbackToFirst));
        assert_eq!(zero(-5), Err(TrackWhy::FallbackToFirst));
        assert_eq!(zero(-1).unwrap().unwrap().end, End::Hide);
        let late = |l| accept(vec![key(10, 0), key(10, 5)], l);
        assert_eq!(late(10).unwrap().unwrap().end, End::Hold);
        assert_eq!(late(5), Ok(None));
        assert_eq!(late(-5), Ok(None));
        assert_eq!(
            accept(vec![key(-10, 0), key(10, 20)], -1),
            Err(TrackWhy::NegativeStart)
        );
    }

    #[test]
    fn piecewise_stretch_records_its_branch() {
        let r = |w: i32, h: i32| Rect {
            x: Q::ZERO,
            y: Q::ZERO,
            w: Q::int(w),
            h: Q::int(h),
        };
        let (_, a) = stretch(Stretch::Inner, r(2, 4), [1, 1]).unwrap();
        let (_, b) = stretch(Stretch::Inner, r(4, 2), [1, 1]).unwrap();
        let (_, c) = stretch(Stretch::Inner, r(3, 3), [1, 1]).unwrap();
        assert!(!one_branch(ANY_BRANCH & a & b));
        assert!(one_branch(ANY_BRANCH & a & c) && one_branch(ANY_BRANCH & b & c));
    }
}
