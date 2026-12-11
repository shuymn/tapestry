#![deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
#![deny(clippy::float_arithmetic, clippy::float_cmp)]

use crate::expr::{Program, State};
use crate::image::CycleDef;
use crate::place::Native;
use crate::track::Track;

use super::ImageRef;

pub const MAX_IMAGE_CHOICE_REFS: usize = 65_536;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ImageSpan {
    pub image: u32,
    pub first: u16,
    pub frames: u16,
}

#[derive(Clone, Debug)]
pub struct ImageChoicePart {
    pub span: ImageSpan,
    pub cycle: Option<CycleDef>,
    pub track: Option<Track>,
    pub native: Option<Native>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PastTable {
    Hide,
    First,
}

#[derive(Clone, Debug)]
pub struct ImageChoiceDef {
    pub value: Program,
    pub choices: Vec<Option<ImageChoicePart>>,
    pub past_table: PastTable,
}

#[derive(Debug, thiserror::Error)]
pub enum ImageChoiceError {
    #[error("the selector is not an int")]
    NotInt,
    #[error("the table has no entries")]
    Empty,
    #[error("entry {choice}'s image does not exist")]
    UnknownImage { choice: usize },
    #[error("entry {choice}'s frames are empty or outside its image")]
    Span { choice: usize },
    #[error("entry {choice}'s cycle period is outside 1 µs to the longest key time")]
    Cycle { choice: usize },
    #[error("entry {choice}'s cycle timer does not exist")]
    UnknownTimer { choice: usize },
    #[error("entry {choice}'s track's keys leave the model's coordinates")]
    Coordinates { choice: usize },
}

impl ImageChoiceDef {
    pub(crate) fn tracks(&self) -> impl Iterator<Item = &Track> + '_ {
        self.choices
            .iter()
            .flatten()
            .filter_map(|c| c.track.as_ref())
    }

    pub(crate) fn uses_element_track(&self) -> bool {
        self.choices.iter().flatten().any(|c| c.track.is_none())
    }
}

#[derive(Clone, Debug)]
pub(crate) struct ChoicePart {
    pub(crate) image: ImageRef,
    pub(crate) track: Option<Track>,
    pub(crate) native: Option<Native>,
}

#[derive(Clone, Debug)]
pub(crate) struct ImageChoice {
    pub(crate) value: Program,
    pub(crate) parts: Box<[Option<ChoicePart>]>,
    pub(crate) past_table: PastTable,
}

impl ImageChoice {
    pub(crate) fn select(&self, state: &State<'_>) -> Option<&ChoicePart> {
        let v = usize::try_from(self.value.eval(state)).ok()?;
        match (self.parts.get(v), self.past_table) {
            (Some(part), _) => part.as_ref(),
            (None, PastTable::Hide) => None,
            (None, PastTable::First) => self.parts.first()?.as_ref(),
        }
    }

    #[cfg(feature = "dev-tools")]
    pub(crate) fn index_of(&self, part: &ChoicePart) -> Option<u32> {
        let at = self
            .parts
            .iter()
            .position(|p| p.as_ref().is_some_and(|p| std::ptr::eq(p, part)))?;
        u32::try_from(at).ok()
    }
}
