#![deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]

use super::ImageRef;
use super::lanes::{LaneFrameGeometry, LaneView};
use super::ratio_bar::SliderDirection;
use crate::canvas::f32_of;
use crate::place::{Affine, LaneMap};
use crate::play::schema::PROGRESS_FULL;
use crate::quad::ClipRect;
use crate::selection::Ratio;
use crate::track::Track;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CoverImage {
    Image(u32),
    Choice(u32),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CoverMotion {
    #[default]
    None,
    Lift,
    Hidden,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CoverTrim {
    #[default]
    None,
    Fixed(i32),
    Lift(i32),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CoverPaintDef {
    pub image: CoverImage,
    pub slider: Option<Slider>,
    pub motion: CoverMotion,
    pub trim: CoverTrim,
    pub gate_track: Option<Track>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Slider {
    pub range: Ratio,
    pub rate: SliderRate,
    pub direction: SliderDirection,
}

impl Slider {
    #[must_use]
    pub const fn sudden(range: u32) -> Self {
        Self {
            range: Ratio {
                numerator: range as u64,
                denominator: 1,
            },
            rate: SliderRate::Sudden,
            direction: SliderDirection::Down,
        }
    }
}

pub const MAX_RANGE_DENOMINATOR: u64 = 256;

pub(crate) fn range_within(r: Ratio) -> bool {
    (1..=MAX_RANGE_DENOMINATOR).contains(&r.denominator)
        && r.numerator <= u64::from(crate::MAX_COORD.unsigned_abs()) * r.denominator
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SliderRate {
    Sudden,
    Progress,
    Program(u16),
}

pub const MAX_SLIDE: f64 = 1_099_511_627_776.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum CoverPaintError {
    #[error("its image does not exist")]
    UnknownImage,
    #[error("its image choice table does not exist")]
    UnknownChoice,
    #[error(
        "its slider range is above {} or its denominator outside 1 to {MAX_RANGE_DENOMINATOR}",
        crate::MAX_COORD
    )]
    Range,
    #[error("it has a slider and a motion, a trim or a gate track")]
    SliderMotion,
    #[error("it has a gate track but no trim")]
    GateWithoutTrim,
    #[error("its gate track's keys leave ±{}", crate::MAX_COORD)]
    GateCoordinates,
    #[error("its gate track has a negative width or height")]
    GateSize,
    #[error("its trim line is beyond ±{}", crate::MAX_COORD)]
    TrimRange,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SlideStop {
    NoValue,
    Beyond,
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum PaintImage {
    Image(ImageRef),
    Choice(usize),
}

#[derive(Clone, Debug)]
pub(crate) struct CoverPaint {
    pub(crate) image: PaintImage,
    pub(crate) slider: Option<Slider>,
    pub(crate) motion: CoverMotion,
    pub(crate) trim: CoverTrim,
    pub(crate) gate: Option<Track>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum TrimOutcome {
    Suppressed,
    Unclipped,
    Clipped(ClipRect),
}

impl CoverPaint {
    pub(crate) fn slider_offset(
        &self,
        view: LaneView,
        progress: i32,
        fields: &[i32],
        base: usize,
    ) -> Result<[f64; 2], SlideStop> {
        let Some(s) = self.slider else {
            return Ok([0.0, 0.0]);
        };
        #[expect(
            clippy::cast_precision_loss,
            reason = "a checked range's terms are at most 2^28, exact in f64"
        )]
        let (n, den) = (s.range.numerator as f64, s.range.denominator as f64);
        let d = match s.rate {
            SliderRate::Sudden | SliderRate::Progress => {
                let rate = if s.rate == SliderRate::Sudden {
                    let c = u64::from(view.cover.min(1_000));
                    let l = u64::from(view.lift.min(1_000));
                    c * (1_000 - l)
                } else {
                    u64::from(progress.clamp(0, PROGRESS_FULL).unsigned_abs())
                };
                #[expect(clippy::cast_precision_loss, reason = "below 2^20, exact in f64")]
                let rate = rate as f64;
                n * rate / (den * 1_000_000.0)
            }
            SliderRate::Program(k) => {
                let at = base.saturating_add(usize::from(k).saturating_mul(2));
                if fields.get(at.saturating_add(1)) != Some(&1) {
                    return Err(SlideStop::NoValue);
                }
                #[expect(
                    clippy::cast_sign_loss,
                    reason = "the slot holds the f32's bits (`present::exec`)"
                )]
                let v = f32::from_bits(fields.get(at).copied().unwrap_or(0) as u32);
                let v = if v.is_finite() { f64::from(v) } else { 0.0 };
                let d = v * n / den;
                if d.abs() > MAX_SLIDE {
                    return Err(SlideStop::Beyond);
                }
                d
            }
        };
        Ok(match s.direction {
            SliderDirection::Up => [0.0, -d],
            SliderDirection::Right => [d, 0.0],
            SliderDirection::Down => [0.0, d],
            SliderDirection::Left => [-d, 0.0],
        })
    }

    pub(crate) fn motion_dy(&self, g: Option<&LaneFrameGeometry>) -> f64 {
        let Some(g) = g else {
            return 0.0;
        };
        match self.motion {
            CoverMotion::None => 0.0,
            CoverMotion::Lift => -g.lift_px,
            CoverMotion::Hidden => -g.lift_px - g.hidden_px,
        }
    }

    /// The trim line this frame, y down: the fixed base, or the linked one
    /// raised by `L` (`play/SkinHidden.java:60-68`); `None` without one.
    fn trim_y(&self, g: Option<&LaneFrameGeometry>) -> Option<f64> {
        match self.trim {
            CoverTrim::None => None,
            CoverTrim::Fixed(y) => Some(f64::from(y)),
            CoverTrim::Lift(y) => Some(f64::from(y) - g.map_or(0.0, |g| g.lift_px)),
        }
    }

    /// How the paint draws against its gate `[x, y, w, h]` (reference
    /// pixels, sampled, before `dy` moves it): whole without a trim line;
    /// not at all when the gate's upper edge is at or below the line; clipped
    /// to the gate's part above the line, through the lane `map` and the
    /// `affine` and never rotated, when the line crosses the gate, and not
    /// at all when that part has no area on the canvas; whole otherwise
    /// (`play/SkinHidden.java:73-90`, `skin/Skin.java:567`).
    pub(crate) fn outcome(
        &self,
        [x, y, w, h]: [f32; 4],
        dy: f64,
        g: Option<&LaneFrameGeometry>,
        map: LaneMap,
        affine: Affine,
    ) -> TrimOutcome {
        let Some(t) = self.trim_y(g) else {
            return TrimOutcome::Unclipped;
        };
        let top = f64::from(y) + dy;
        if top >= t {
            return TrimOutcome::Suppressed;
        }
        if t >= top + f64::from(h) {
            return TrimOutcome::Unclipped;
        }
        let rect = affine.rect([map.x(x), f32_of(top), map.w(w), f32_of(t - top)]);
        ClipRect::new(rect).map_or(TrimOutcome::Suppressed, TrimOutcome::Clipped)
    }
}

#[cfg(test)]
mod tests {
    use super::{CoverMotion, CoverPaint, CoverTrim, PaintImage, Slider, SliderRate, range_within};
    use crate::selection::Ratio;
    use crate::widget::lanes::LaneView;
    use crate::widget::ratio_bar::SliderDirection;

    #[test]
    fn a_rate_s_motion_rounds_once() {
        let range = Ratio {
            numerator: 15_402_619,
            denominator: 22,
        };
        assert!(range_within(range));
        let paint = CoverPaint {
            image: PaintImage::Choice(0),
            slider: Some(Slider {
                range,
                rate: SliderRate::Progress,
                direction: SliderDirection::Down,
            }),
            motion: CoverMotion::None,
            trim: CoverTrim::None,
            gate: None,
        };
        assert_eq!(
            paint.slider_offset(LaneView::NONE, 543_496, &[], 0),
            Ok([0.0, 380_511.900_728_363_66])
        );
    }
}
