#![deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]

use super::{Brush, Frame, ImageRef};
use crate::atlas::uv::FrameUv;
use crate::expr::Program;
use crate::place::{Bounds, union};
use crate::quad::QuadBatch;
use crate::skin::MAX_COORD;
use crate::track::Track;

pub const I32_DIGITS: u8 = 10;
pub const MAX_CELLS: u8 = I32_DIGITS + 1;

pub const MAX_DIGIT_OFFSETS: usize = 65_536;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DigitOffset {
    pub dx: i32,
    pub dy: i32,
    pub dw: i32,
    pub dh: i32,
}

impl DigitOffset {
    fn in_range(self) -> bool {
        [self.dx, self.dy, self.dw, self.dh]
            .iter()
            .all(|v| (-MAX_COORD..=MAX_COORD).contains(v))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GlyphSet {
    Ten,
    Eleven,
    TwentyFour,
}

impl GlyphSet {
    #[must_use]
    pub const fn glyphs(self) -> u16 {
        match self {
            Self::Ten => 10,
            Self::Eleven => 11,
            Self::TwentyFour => 24,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Align {
    Right,
    Left,
    Center,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pad {
    Blank,
    Zero,
    Glyph,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DigitsDef {
    pub image: u32,
    pub set: GlyphSet,
    pub cells: u8,
    pub align: Align,
    pub pad: Pad,
    pub space: i32,
    pub offsets: Vec<DigitOffset>,
}

#[derive(Clone, Debug)]
pub struct NumberDef {
    pub digits: DigitsDef,
    pub value: Program,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum NumberError {
    #[error("the value is not an int")]
    NotInt,
    #[error("the image's frames are not a positive multiple of the set's glyphs")]
    Glyphs,
    #[error("the cells are not 1 to {MAX_CELLS}")]
    Cells,
    #[error("ten glyphs have no padding glyph")]
    PadGlyph,
    #[error("a signed strip with padding needs a cell besides the sign")]
    SignCells,
    #[error("the space leaves ±{MAX_COORD}")]
    Space,
    #[error("the image does not exist")]
    UnknownImage,
    #[error("{n} digit offsets for fewer cells")]
    OffsetCount { n: usize },
    #[error("digit offset {cell} leaves ±{MAX_COORD}")]
    OffsetRange { cell: usize },
}

impl DigitsDef {
    pub(crate) fn check_image(&self, frames: Option<u16>) -> Result<(), NumberError> {
        let frames = frames.ok_or(NumberError::UnknownImage)?;
        let g = self.set.glyphs();
        if frames == 0 || !frames.is_multiple_of(g) {
            return Err(NumberError::Glyphs);
        }
        Ok(())
    }

    pub(crate) fn check(&self) -> Result<(), NumberError> {
        if !(1..=MAX_CELLS).contains(&self.cells) {
            return Err(NumberError::Cells);
        }
        if self.pad == Pad::Glyph && self.set == GlyphSet::Ten {
            return Err(NumberError::PadGlyph);
        }
        if self.set == GlyphSet::TwentyFour && self.pad != Pad::Blank && self.cells < 2 {
            return Err(NumberError::SignCells);
        }
        if !(-MAX_COORD..=MAX_COORD).contains(&self.space) {
            return Err(NumberError::Space);
        }
        let n = self.offsets.len();
        if n > usize::from(self.cells) {
            return Err(NumberError::OffsetCount { n });
        }
        if let Some(cell) = self.offsets.iter().position(|o| !o.in_range()) {
            return Err(NumberError::OffsetRange { cell });
        }
        Ok(())
    }

    pub(crate) fn bounds(&self, track: &Track) -> Option<Bounds> {
        track.rects().fold(None, |acc, [x, y, w, h]| {
            let (x, y, w, h) = (i64::from(x), i64::from(y), i64::from(w), i64::from(h));
            let c = (i64::from(self.cells) - 1) * (w + i64::from(self.space));
            let ends = [x, x + w, x + c, x + c + w];
            let x0 = ends.iter().copied().min().unwrap_or(x);
            let x1 = ends.iter().copied().max().unwrap_or(x);
            Some(union(acc, [x0, y.min(y + h), x1, y.max(y + h)]))
        })
    }

    pub(crate) fn max_width(&self, track: &Track) -> i64 {
        track
            .rects()
            .map(|[_, _, w, _]| {
                i64::from(self.cells) * (i64::from(w) + i64::from(self.space)).abs()
            })
            .max()
            .unwrap_or(0)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Cells {
    pub(crate) glyph: [Option<u8>; MAX_CELLS as usize],
    pub(crate) blanks: u8,
    pub(crate) half: u8,
}

const SIGN: u8 = 11;
const PAD: u8 = 10;

#[derive(Clone, Debug)]
pub(crate) struct Digits {
    pub(crate) image: ImageRef,
    pub(crate) set: GlyphSet,
    pub(crate) cells: u8,
    pub(crate) align: Align,
    pub(crate) pad: Pad,
    pub(crate) space: f32,
    pub(crate) offsets: Box<[DigitOffset]>,
}

impl Digits {
    #[expect(
        clippy::cast_precision_loss,
        reason = "the space is within ±2^20, exact in f32"
    )]
    pub(crate) fn new(d: DigitsDef, image: impl Fn(u32) -> ImageRef) -> Self {
        Self {
            image: image(d.image),
            set: d.set,
            cells: d.cells,
            align: d.align,
            pad: d.pad,
            space: d.space as f32,
            offsets: d.offsets.into_boxed_slice(),
        }
    }

    pub(crate) fn lay(&self, v: i32) -> Cells {
        let n = usize::from(self.cells.min(MAX_CELLS));
        let signed = self.set == GlyphSet::TwentyFour;
        let sign_cell = signed && self.pad != Pad::Blank;
        let mut out = Cells {
            glyph: [None; MAX_CELLS as usize],
            blanks: 0,
            half: if signed && v < 0 { 12 } else { 0 },
        };
        let mut m = v.unsigned_abs();
        let mut sign = signed;
        for j in (0..n).rev() {
            let glyph = if sign_cell && j == 0 {
                Some(SIGN)
            } else if m > 0 || j + 1 == n {
                let d = u8::try_from(m % 10).unwrap_or(0);
                m /= 10;
                Some(d)
            } else {
                match self.pad {
                    Pad::Zero => Some(0),
                    Pad::Glyph => Some(PAD),
                    Pad::Blank if sign => {
                        sign = false;
                        Some(SIGN)
                    }
                    Pad::Blank => None,
                }
            };
            if glyph.is_none() {
                out.blanks += 1;
            }
            if let Some(g) = out.glyph.get_mut(j) {
                *g = glyph;
            }
        }
        out
    }

    pub(crate) fn draw(
        &self,
        v: i32,
        rect: [f32; 4],
        brush: &Brush,
        at: &Frame<'_>,
        out: &mut QuadBatch,
    ) -> Option<f32> {
        let filter = self.image.filter;
        if self.offsets.is_empty() {
            self.draw_cells(v, rect, at, |_, r, f| brush.push(out, r, f, filter))
        } else {
            self.draw_cells(v, rect, at, |j, r, f| {
                let d = self.offsets.get(j).copied().unwrap_or_default();
                brush.push_offset(out, r, d, f, filter)
            })
        }
    }

    fn draw_cells(
        &self,
        v: i32,
        [x, y, w, h]: [f32; 4],
        at: &Frame<'_>,
        mut push: impl FnMut(usize, [f32; 4], FrameUv) -> bool,
    ) -> Option<f32> {
        let cells = self.lay(v);
        let g = self.set.glyphs();
        let sets = self.image.frames / g;
        let set = self.image.group(at.starts, at.now, sets);
        let base = self
            .image
            .first
            .saturating_add(set.saturating_mul(u32::from(g)))
            .saturating_add(u32::from(cells.half));
        let p = f64::from(w) + f64::from(self.space);
        let b = f64::from(cells.blanks);
        let s = match self.align {
            Align::Right => 0.0,
            Align::Left => p * b,
            Align::Center => p * b / 2.0,
        };
        let n = usize::from(self.cells.min(MAX_CELLS));
        for (j, glyph) in (0_u8..).zip(cells.glyph.iter().take(n)) {
            let Some(glyph) = *glyph else {
                continue;
            };
            let Some(f) = at.uvs.get(base.saturating_add(u32::from(glyph))) else {
                continue;
            };
            let cx = crate::canvas::f32_of(f64::from(x) + p * f64::from(j) - s);
            if !push(usize::from(j), [cx, y, w, h], f) {
                return None;
            }
        }
        Some(crate::canvas::f32_of(p * (f64::from(self.cells) - b)))
    }
}

#[derive(Clone, Debug)]
pub(crate) struct Number {
    pub(crate) digits: Digits,
    pub(crate) value: Program,
}
