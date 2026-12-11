#![deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]

use super::ImageRef;
use crate::atlas::uv::FrameUv;
use crate::canvas::f32_of;
use crate::selection::Ratio;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RatioSource {
    ListPosition,
    ExRate,
    JudgeRate(u8),
    ComboRate,
    SystemVolume,
    KeyVolume,
    BackgroundVolume,
    Score(ScoreRate),
    LoadProgress,
    SongProgress,
}

impl RatioSource {
    #[must_use]
    pub const fn play(self) -> bool {
        matches!(
            self,
            Self::Score(_) | Self::LoadProgress | Self::SongProgress
        )
    }

    #[must_use]
    pub fn field(self) -> Option<(u16, u64)> {
        use crate::play::schema::field;
        match self {
            Self::LoadProgress => Some((field::LOAD_PERCENT, 100)),
            Self::SongProgress => Some((
                field::TIME_PROGRESS_PPM,
                u64::from(crate::play::schema::PROGRESS_FULL.unsigned_abs()),
            )),
            Self::ListPosition
            | Self::ExRate
            | Self::JudgeRate(_)
            | Self::ComboRate
            | Self::SystemVolume
            | Self::KeyVolume
            | Self::BackgroundVolume
            | Self::Score(_) => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ScoreRate {
    Current,
    Judged,
    PacedBest,
    Best,
    PacedTarget,
    Target,
}

impl ScoreRate {
    pub const ALL: [Self; 6] = [
        Self::Current,
        Self::Judged,
        Self::PacedBest,
        Self::Best,
        Self::PacedTarget,
        Self::Target,
    ];

    #[must_use]
    pub const fn index(self) -> usize {
        self as usize
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SliderDirection {
    Up,
    Right,
    Down,
    Left,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RatioForm {
    /// The image cut to the ratio of its width from the left, or with
    /// `vertical` of its height from the bottom, the uv cut alike
    /// (`skin/SkinGraph.java:98-106`).
    Bar { vertical: bool },
    /// The image moved `range` reference pixels times the ratio
    /// (`skin/SkinSlider.java:117-119`), the range exact as a cover
    /// paint's slider's ([`Slider`](crate::Slider)); a press on its travel
    /// gives a command when `changeable`.
    Slider {
        direction: SliderDirection,
        range: Ratio,
        changeable: bool,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RatioBarDef {
    pub image: u32,
    pub form: RatioForm,
    pub source: RatioSource,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct RatioBar {
    pub(crate) def: RatioBarDef,
    pub(crate) image: ImageRef,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum RatioBarError {
    #[error("the ratio bar's image does not exist")]
    UnknownImage,
    #[error(
        "the slider's range is past the coordinate range or its denominator outside 1 to {}",
        crate::MAX_RANGE_DENOMINATOR
    )]
    Range,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SliderCommand {
    pub source: RatioSource,
    pub value: Ratio,
}

pub const SLIDER_STEPS: u64 = 1_000_000;

/// `r` as a fraction, divided once and never clamped: the source's graph
/// draws its rate as it is (`skin/SkinGraph.java:86-106`,
/// `skin/property/FloatPropertyFactory.java:58-61`).
#[expect(
    clippy::cast_precision_loss,
    reason = "a ratio's terms below 2^53 are exact; a fraction is the intent"
)]
pub(crate) fn fraction(r: Ratio) -> f32 {
    let f = r.numerator as f64 / r.denominator as f64;
    f32_of(f)
}

pub(crate) fn cut(
    vertical: bool,
    [x, y, w, h]: [f32; 4],
    frame: FrameUv,
    f: f32,
) -> ([f32; 4], FrameUv) {
    let [u0, v0, u1, v1] = frame.uv;
    let f = f.min(1.0);
    let (rect, uv) = if vertical {
        (
            [x, y + h * (1.0 - f), w, h * f],
            [u0, v1 - (v1 - v0) * f, u1, v1],
        )
    } else {
        ([x, y, w * f, h], [u0, v0, u0 + (u1 - u0) * f, v1])
    };
    (rect, FrameUv { uv, ..frame })
}

pub(crate) fn slide(
    direction: SliderDirection,
    range: Ratio,
    [x, y, w, h]: [f32; 4],
    f: f32,
) -> [f32; 4] {
    #[expect(
        clippy::cast_precision_loss,
        reason = "a checked range's terms are at most 2^28, exact in f64"
    )]
    let d = f32_of(f64::from(f) * range.numerator as f64 / range.denominator as f64);
    match direction {
        SliderDirection::Up => [x, y - d, w, h],
        SliderDirection::Right => [x + d, y, w, h],
        SliderDirection::Down => [x, y + d, w, h],
        SliderDirection::Left => [x - d, y, w, h],
    }
}

/// A slider's travel as drawn in the last build, in target pixels: the
/// band a press reads, as the source's (`skin/SkinSlider.java:124-178`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Hit {
    pub(crate) source: RatioSource,
    pub(crate) direction: SliderDirection,
    pub(crate) rect: [f32; 4],
    pub(crate) range: f32,
    pub(crate) scale: f32,
    pub(crate) target: [u32; 2],
}

impl Hit {
    pub(crate) fn at(&self, [px, py]: [f32; 2]) -> Option<SliderCommand> {
        let [x, y, w, h] = self.rect;
        let b = y + h;
        let r = self.range;
        let (inside, along) = match self.direction {
            SliderDirection::Up => (x <= px && px <= x + w && b - r <= py && py <= b, b - py),
            SliderDirection::Down => (x <= px && px <= x + w && b <= py && py <= b + r, py - b),
            SliderDirection::Right => (x <= px && px <= x + r && y <= py && py <= b, px - x),
            SliderDirection::Left => (x - r <= px && px <= x && y <= py && py <= b, x - px),
        };
        if !inside || r <= 0.0 {
            return None;
        }
        let steps = if along < self.scale {
            0
        } else if r - along < self.scale {
            SLIDER_STEPS
        } else {
            let v = (f64::from(along) / f64::from(r)).clamp(0.0, 1.0);
            #[expect(
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss,
                clippy::cast_precision_loss,
                reason = "rounded in [0, 10^6]"
            )]
            let s = (v * SLIDER_STEPS as f64).round() as u64;
            s
        };
        Some(SliderCommand {
            source: self.source,
            value: Ratio::new(steps, SLIDER_STEPS)?,
        })
    }
}
