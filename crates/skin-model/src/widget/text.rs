#![deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]

use std::borrow::Cow;

use super::Brush;
use super::digits::Align;
use super::glyphs::GlyphLine;
use crate::atlas::uv::{FrameUv, UvTable};
use crate::quad::{Filter, QuadBatch};

pub const MAX_TEXT_ELEMENTS: usize = 64;
pub const MAX_TEXT_BYTES: usize = 256;
pub const MAX_TEXT_EM_PX: f32 = 256.0;
pub const MAX_TEXT_EM: f32 = 4_096.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextField {
    Title,
    Subtitle,
    FullTitle,
    Artist,
    Subartist,
    FullArtist,
    Genre,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SelectionText {
    Query,
    Place,
}

pub const TARGET_NEIGHBOURS: u8 = 10;

pub const MAX_TARGET_NAME_CHARS: usize = 16;

pub(crate) fn target_name(name: &str) -> &str {
    name.char_indices()
        .nth(MAX_TARGET_NAME_CHARS)
        .map_or(name, |(at, _)| name.get(..at).unwrap_or(name))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TargetName {
    Chosen,
    Before(u8),
    After(u8),
}

impl TargetName {
    pub(crate) const fn valid(self) -> bool {
        match self {
            Self::Chosen => true,
            Self::Before(n) | Self::After(n) => n >= 1 && n <= TARGET_NEIGHBOURS,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TargetNames {
    pub chosen: String,
    pub before: [String; TARGET_NEIGHBOURS as usize],
    pub after: [String; TARGET_NEIGHBOURS as usize],
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct ScreenText<'a> {
    pub(crate) query: &'a str,
    pub(crate) place: &'a str,
    pub(crate) target: &'a str,
    pub(crate) before: &'a [String],
    pub(crate) after: &'a [String],
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TextValue {
    Field(TextField),
    Selection(SelectionText),
    Target(TargetName),
    FieldOr { field: TextField, empty: String },
    Literal(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FontRef {
    Default,
    File(u32),
    Bitmap(u32),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Overflow {
    Spill,
    Shrink,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TextDef {
    pub value: TextValue,
    pub font: FontRef,
    pub align: Align,
    pub overflow: Overflow,
}

impl TextDef {
    pub(crate) fn quads(&self) -> u32 {
        match (self.font, &self.value) {
            (FontRef::Bitmap(_), TextValue::Literal(s)) => {
                u32::try_from(s.chars().count()).unwrap_or(u32::MAX)
            }
            (
                FontRef::Bitmap(_),
                TextValue::Field(_) | TextValue::FieldOr { .. } | TextValue::Selection(_),
            ) => u32::try_from(MAX_TEXT_BYTES).unwrap_or(u32::MAX),
            (FontRef::Bitmap(_), TextValue::Target(_)) => {
                u32::try_from(MAX_TARGET_NAME_CHARS).unwrap_or(u32::MAX)
            }
            (FontRef::Default | FontRef::File(_), _) => 1,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum TextError {
    #[error("the text is bound to lanes")]
    Bound,
    #[error("the text fills the canvas")]
    Fill,
    #[error("a key's height is not positive or its width is negative")]
    Size,
    #[error("the literal is empty, longer than {MAX_TEXT_BYTES} bytes or has a control character")]
    Literal,
    #[error("the text's font does not exist")]
    UnknownFont,
    #[error("the text names a target more than {TARGET_NEIGHBOURS} away, or none")]
    TargetOffset,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ChartText<'a> {
    pub title: &'a str,
    pub subtitle: &'a str,
    pub artist: &'a str,
    pub subartist: &'a str,
    pub genre: &'a str,
}

#[derive(Clone, Debug, PartialEq)]
pub struct TextRequest {
    pub slot: u16,
    pub text: String,
    pub font: FontRef,
    pub em_px: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TextImage {
    uv: FrameUv,
    ink: [f32; 4],
    left: f32,
    width: f32,
}

impl TextImage {
    #[must_use]
    pub fn new(uv: FrameUv, ink: [f32; 4], advance: f32) -> Option<Self> {
        let [x, _, w, h] = ink;
        let left = x.min(0.0);
        let width = advance.max(x + w) - left;
        let values = ink.into_iter().chain([advance, x + w, left, width]);
        let bounded = values
            .chain(uv.uv)
            .all(|v| v.is_finite() && v.abs() <= MAX_TEXT_EM);
        (bounded && w > 0.0 && h > 0.0 && advance >= 0.0).then_some(Self {
            uv,
            ink,
            left,
            width,
        })
    }

    #[must_use]
    pub fn uv(&self) -> FrameUv {
        self.uv
    }

    #[must_use]
    pub fn width(&self) -> f32 {
        self.width
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct TextTable(Box<[Option<TextImage>]>);

impl TextTable {
    #[must_use]
    pub fn new(images: Vec<Option<TextImage>>) -> Self {
        Self(images.into_boxed_slice())
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.0.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub(crate) fn heap_bytes(&self) -> usize {
        size_of_val(&*self.0)
    }

    #[must_use]
    pub fn get(&self, slot: u16) -> Option<&TextImage> {
        self.0.get(usize::from(slot)).and_then(Option::as_ref)
    }

    pub(crate) fn clear(&mut self) {
        self.0.iter_mut().for_each(|s| *s = None);
    }

    pub(crate) fn set(&mut self, slot: u16, line: Option<TextImage>) {
        if let Some(s) = self.0.get_mut(usize::from(slot)) {
            *s = line;
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TextSlots {
    fields: u8,
    literals: bool,
}

impl TextSlots {
    pub const NONE: Self = Self {
        fields: 0,
        literals: false,
    };
    pub const ALL: Self = Self {
        fields: u8::MAX,
        literals: true,
    };
    pub const LITERALS: Self = Self {
        fields: 0,
        literals: true,
    };

    const fn bit(f: TextField) -> u8 {
        1 << f as u8
    }

    #[must_use]
    pub const fn field(f: TextField) -> Self {
        Self {
            fields: Self::bit(f),
            literals: false,
        }
    }

    #[must_use]
    pub const fn with(self, other: Self) -> Self {
        Self {
            fields: self.fields | other.fields,
            literals: self.literals || other.literals,
        }
    }

    pub(crate) fn names(self, value: &TextValue) -> bool {
        let f = match value {
            TextValue::Literal(_) => return self.literals,
            TextValue::Selection(_) | TextValue::Target(_) => return false,
            TextValue::Field(f) | TextValue::FieldOr { field: f, .. } => *f,
        };
        let parts = match f {
            TextField::FullTitle => Self::bit(TextField::Title) | Self::bit(TextField::Subtitle),
            TextField::FullArtist => Self::bit(TextField::Artist) | Self::bit(TextField::Subartist),
            TextField::Title
            | TextField::Subtitle
            | TextField::Artist
            | TextField::Subartist
            | TextField::Genre => 0,
        };
        self.fields & (Self::bit(f) | parts) != 0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum TextTableError {
    #[error("the table has {got} slots for {expected} text elements")]
    Len { expected: usize, got: usize },
    #[error("the state is not this skin's")]
    Foreign,
}

pub(crate) fn literal_ok(s: &str) -> bool {
    (1..=MAX_TEXT_BYTES).contains(&s.len()) && !s.chars().any(char::is_control)
}

pub(crate) fn clean(s: &str) -> String {
    let mut out = String::with_capacity(s.len().min(MAX_TEXT_BYTES));
    for c in s.chars().filter(|c| !c.is_control()) {
        if out.len() + c.len_utf8() > MAX_TEXT_BYTES {
            break;
        }
        out.push(c);
    }
    out
}

impl TextField {
    fn resolve<'a>(self, chart: &ChartText<'a>) -> Cow<'a, str> {
        let join = |a: &'a str, b: &str| {
            if b.is_empty() {
                Cow::Borrowed(a)
            } else {
                Cow::Owned(format!("{a} {b}"))
            }
        };
        match self {
            Self::Title => Cow::Borrowed(chart.title),
            Self::Subtitle => Cow::Borrowed(chart.subtitle),
            Self::FullTitle => join(chart.title, chart.subtitle),
            Self::Artist => Cow::Borrowed(chart.artist),
            Self::Subartist => Cow::Borrowed(chart.subartist),
            Self::FullArtist => join(chart.artist, chart.subartist),
            Self::Genre => Cow::Borrowed(chart.genre),
        }
    }
}

impl TextValue {
    pub(crate) fn resolve<'a>(&'a self, chart: &ChartText<'a>) -> Cow<'a, str> {
        self.resolve_with(chart, &ScreenText::default())
    }

    pub(crate) fn resolve_with<'a>(
        &'a self,
        chart: &ChartText<'a>,
        screen: &ScreenText<'a>,
    ) -> Cow<'a, str> {
        let near = |names: &'a [String], n: u8| {
            usize::from(n)
                .checked_sub(1)
                .and_then(|i| names.get(i))
                .map_or("", String::as_str)
        };
        match self {
            Self::Literal(s) => Cow::Borrowed(s),
            Self::Selection(SelectionText::Query) => Cow::Borrowed(screen.query),
            Self::Selection(SelectionText::Place) => Cow::Borrowed(screen.place),
            Self::Target(TargetName::Chosen) => Cow::Borrowed(screen.target),
            Self::Target(TargetName::Before(n)) => Cow::Borrowed(near(screen.before, *n)),
            Self::Target(TargetName::After(n)) => Cow::Borrowed(near(screen.after, *n)),
            Self::Field(f) => f.resolve(chart),
            Self::FieldOr { field, empty } => {
                let s = field.resolve(chart);
                if s.is_empty() {
                    Cow::Borrowed(empty)
                } else {
                    s
                }
            }
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Text {
    pub(crate) slot: u16,
    pub(crate) align: Align,
    pub(crate) overflow: Overflow,
    pub(crate) bitmap: Option<u32>,
}

impl Text {
    fn fit(&self, width_em: f32, w: f32, h: f32) -> (f32, f32, f32) {
        let tw = width_em * h;
        let sx = if self.overflow == Overflow::Shrink && tw > w {
            w / tw
        } else {
            1.0
        };
        let d = tw * sx;
        let off = match self.align {
            Align::Left => 0.0,
            Align::Center => (w - d) / 2.0,
            Align::Right => w - d,
        };
        (sx, d, off)
    }

    pub(crate) fn draw(
        &self,
        image: &TextImage,
        [x, y, w, h]: [f32; 4],
        brush: &Brush,
        out: &mut QuadBatch,
    ) {
        let (sx, d, off) = self.fit(image.width, w, h);
        if d <= 0.0 {
            return;
        }
        let [ix, iy, iw, ih] = image.ink;
        let rect = [
            x + off + (ix - image.left) * h * sx,
            y + iy * h,
            iw * h * sx,
            ih * h,
        ];
        let [fx, fy] = brush.pivot;
        let pivot = [x + fx * w, y + fy * h];
        brush.push_about(out, rect, pivot, image.uv, Filter::Linear);
    }

    pub(crate) fn draw_glyphs(
        &self,
        line: &GlyphLine,
        [x, y, w, h]: [f32; 4],
        brush: &Brush,
        uvs: &UvTable,
        out: &mut QuadBatch,
    ) {
        let (sx, _, off) = self.fit(line.width_em, w, h);
        let [fx, fy] = brush.pivot;
        let pivot = [x + fx * w, y + fy * h];
        for q in &line.quads {
            let Some(f) = uvs.get(q.frame) else {
                continue;
            };
            let [u0, v0, u1, v1] = f.uv;
            let [pw, ph] = q.page.map(f32::from);
            let (ku, kv) = ((u1 - u0) / pw, (v1 - v0) / ph);
            let [gx, gy, gw, gh] = q.src.map(f32::from);
            let uv = FrameUv {
                uv: [
                    u0 + gx * ku,
                    v0 + gy * kv,
                    u0 + (gx + gw) * ku,
                    v0 + (gy + gh) * kv,
                ],
                layer: f.layer,
            };
            let [ix, iy, iw, ih] = q.ink;
            let rect = [x + off + ix * h * sx, y + iy * h, iw * h * sx, ih * h];
            brush.push_about(out, rect, pivot, uv, Filter::Linear);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bitmap_target_name_is_charged_its_cap() {
        let def = |value| TextDef {
            value,
            font: FontRef::Bitmap(0),
            align: Align::Left,
            overflow: Overflow::Spill,
        };
        assert_eq!(def(TextValue::Target(TargetName::Chosen)).quads(), 16);
        assert_eq!(def(TextValue::Target(TargetName::After(10))).quads(), 16);
        assert_eq!(def(TextValue::Field(TextField::Title)).quads(), 256);
        assert_eq!(target_name(&"Aé".repeat(16)), "AéAéAéAéAéAéAéAé");
        assert_eq!(target_name("MAX"), "MAX");
    }
}
