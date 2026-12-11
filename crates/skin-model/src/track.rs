#![deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]

use bms_model::TimeUs;

use crate::MAX_ELAPSED_MS;

pub const MAX_TRACK_KEYS: usize = 256;
pub const MAX_KEY_US: i64 = MAX_ELAPSED_MS as i64 * 1000;
pub const MAX_GEOMETRY: i32 = 1 << 24;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Prop {
    X,
    Y,
    W,
    H,
    Alpha,
    R,
    G,
    B,
    Angle,
}

impl Prop {
    pub const ALL: [Self; 9] = [
        Self::X,
        Self::Y,
        Self::W,
        Self::H,
        Self::Alpha,
        Self::R,
        Self::G,
        Self::B,
        Self::Angle,
    ];

    const fn range(self) -> (i32, i32) {
        match self {
            Self::Alpha | Self::R | Self::G | Self::B => (0, 255),
            Self::X | Self::Y | Self::W | Self::H | Self::Angle => (-MAX_GEOMETRY, MAX_GEOMETRY),
        }
    }

    const fn default(self) -> i32 {
        match self {
            Self::Alpha | Self::R | Self::G | Self::B => 255,
            Self::X | Self::Y | Self::W | Self::H | Self::Angle => 0,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KeyDef {
    pub at: TimeUs,
    pub props: [Option<i32>; 9],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ease {
    Linear,
    In,
    Out,
    Step,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum End {
    Hold,
    Hide,
    Loop { from: TimeUs },
}

impl End {
    #[must_use]
    pub fn settles_by_cap(self, last: i64) -> bool {
        match self {
            Self::Hold => true,
            Self::Hide => last < MAX_KEY_US,
            Self::Loop { .. } => false,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Track {
    at: Box<[i64]>,
    v: Box<[[i32; 9]]>,
    ease: Ease,
    end: End,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Sample {
    pub rect: [f32; 4],
    pub color: [f32; 4],
    pub angle: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum TrackError {
    #[error("the track has no keys")]
    NoKeys,
    #[error("the track has {n} keys, more than {MAX_TRACK_KEYS}")]
    TooManyKeys { n: usize },
    #[error("the first key is at {at} µs, before 0")]
    NegativeStart { at: i64 },
    #[error("key {index} is before the key before it")]
    NotIncreasing { index: usize },
    #[error("key {index} is after {MAX_KEY_US} µs")]
    KeyTooLate { index: usize },
    #[error("the loop point {from} µs is outside [-{MAX_KEY_US}, {last}) µs")]
    LoopOutside { from: i64, last: i64 },
    #[error("key {index}'s {prop:?} is out of range")]
    OutOfRange { index: usize, prop: Prop },
}

impl Track {
    pub fn new(keys: &[KeyDef], ease: Ease, end: End) -> Result<Self, TrackError> {
        let (Some(first), Some(last)) = (keys.first(), keys.last()) else {
            return Err(TrackError::NoKeys);
        };
        if keys.len() > MAX_TRACK_KEYS {
            return Err(TrackError::TooManyKeys { n: keys.len() });
        }
        if first.at.0 < 0 {
            return Err(TrackError::NegativeStart { at: first.at.0 });
        }
        for (index, pair) in keys.windows(2).enumerate() {
            if let [a, b] = pair
                && b.at < a.at
            {
                return Err(TrackError::NotIncreasing { index: index + 1 });
            }
        }
        if let Some(index) = keys.iter().position(|k| k.at.0 > MAX_KEY_US) {
            return Err(TrackError::KeyTooLate { index });
        }
        if let End::Loop { from } = end
            && !(-MAX_KEY_US <= from.0 && from < last.at)
        {
            return Err(TrackError::LoopOutside {
                from: from.0,
                last: last.at.0,
            });
        }
        for (index, key) in keys.iter().enumerate() {
            for (prop, value) in Prop::ALL.into_iter().zip(key.props) {
                let (lo, hi) = prop.range();
                if value.is_some_and(|v| !(lo..=hi).contains(&v)) {
                    return Err(TrackError::OutOfRange { index, prop });
                }
            }
        }
        let mut prev = Prop::ALL.map(Prop::default);
        let v = keys
            .iter()
            .map(|key| {
                for (p, value) in prev.iter_mut().zip(key.props) {
                    if let Some(value) = value {
                        *p = value;
                    }
                }
                prev
            })
            .collect();
        Ok(Self {
            at: keys.iter().map(|k| k.at.0).collect(),
            v,
            ease,
            end,
        })
    }

    #[must_use]
    pub fn key_count(&self) -> usize {
        self.at.len()
    }

    pub(crate) fn settles_by_cap(&self) -> bool {
        self.end
            .settles_by_cap(self.at.last().copied().unwrap_or(0))
    }

    pub(crate) fn same_timing(&self, other: &Self) -> bool {
        self.at == other.at && self.ease == other.ease && self.end == other.end
    }

    pub(crate) fn rects(&self) -> impl Iterator<Item = [i32; 4]> + '_ {
        self.v.iter().map(|&[x, y, w, h, ..]| [x, y, w, h])
    }

    pub(crate) fn bounds(&self) -> Option<[i64; 4]> {
        self.rects().fold(None, |acc, [x, y, w, h]| {
            let (x, y, w, h) = (i64::from(x), i64::from(y), i64::from(w), i64::from(h));
            let r = [x.min(x + w), y.min(y + h), x.max(x + w), y.max(y + h)];
            Some(crate::place::union(acc, r))
        })
    }

    pub(crate) fn is_still(&self) -> bool {
        self.v
            .iter()
            .all(|&[x, y, w, h, _, _, _, _, angle]| [x, y, w, h, angle] == [0; 5])
    }

    /// The track at local time `t_us` (µs since its timer started), or
    /// `None` when it is not drawn: before the first key, after the last
    /// under [`End::Hide`], or where a loop wraps to before the first key
    /// (`SkinObject.java:358-374` at `0.8.9`: the time wraps first, then a
    /// time before the first key draws nothing). Allocates nothing and
    /// never panics.
    #[must_use]
    pub fn sample(&self, t_us: i64) -> Option<Sample> {
        let (&k0, &kn) = (self.at.first()?, self.at.last()?);
        if t_us < k0 {
            return None;
        }
        let t = match self.end {
            End::Hold if t_us >= kn => return self.v.last().map(Self::exact),
            End::Hold => t_us,
            End::Hide if t_us > kn => return None,
            End::Hide => t_us,
            End::Loop { from } if t_us > from.0 => wrap(t_us, from.0, kn)?,
            End::Loop { .. } => t_us,
        };
        let i = self.at.partition_point(|&k| k <= t).checked_sub(1)?;
        let a = self.v.get(i)?;
        let (Some(&at_a), Some(&at_b), Some(b)) =
            (self.at.get(i), self.at.get(i + 1), self.v.get(i + 1))
        else {
            return Some(Self::exact(a));
        };
        // Keys lie in [0, MAX_KEY_US] and `at_b > at_a`, so 0 < d < 2^34
        // and 0 ≤ x < d.
        let d = i128::from(at_b - at_a);
        let x = i128::from(t - at_a);
        let (num, den) = match self.ease {
            Ease::Linear => (x, d),
            Ease::In => (x * x, d * d),
            Ease::Out => (x * (2 * d - x), d * d),
            Ease::Step => return Some(Self::exact(a)),
        };
        let mut out = [0.0; 9];
        for ((o, &va), &vb) in out.iter_mut().zip(a).zip(b) {
            *o = lerp(va, vb, num, den);
        }
        Some(Self::from_values(out))
    }

    fn exact(v: &[i32; 9]) -> Sample {
        // Every value is within ±2^24, so exact in `f32`.
        Self::from_values(v.map(|x| x as f32))
    }

    fn from_values([x, y, w, h, alpha, r, g, b, angle]: [f32; 9]) -> Sample {
        Sample {
            rect: [x, y, w, h],
            color: [r / 255.0, g / 255.0, b / 255.0, alpha / 255.0],
            angle,
        }
    }
}

fn wrap(t: i64, from: i64, kn: i64) -> Option<i64> {
    let (t, from, kn) = (i128::from(t), i128::from(from), i128::from(kn));
    let period = kn - from;
    if period <= 0 {
        return None;
    }
    i64::try_from(from + (t - from).rem_euclid(period)).ok()
}

fn lerp(a: i32, b: i32, num: i128, den: i128) -> f32 {
    if a == b {
        // Most props hold between keys; `a` is within ±2^24, exact in
        // `f32`, and needs no division.
        return a as f32;
    }
    let delta = (i128::from(b) - i128::from(a)) * num;
    let q = delta.div_euclid(den);
    let r = delta - q * den;
    // `a + q` lies between two values within ±2^24, exact in `f32`.
    let whole = (i128::from(a) + q) as f32;
    #[expect(
        clippy::cast_possible_truncation,
        reason = "the fraction r / den is in [0, 1); rounding it is the only loss"
    )]
    let frac = (r as f64 / den as f64) as f32;
    whole + frac
}
