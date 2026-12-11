//! The `song list` widget (docs/stage3.md R6, S10-09d): the selection
//! screen's rows over the snapshot's visible window, one placement per
//! slot, the cursor's row in the selected placement at the center slot.
//!
//! Slot `i` shows row `cursor + i − center` of the window. A slot whose
//! row the window lacks draws nothing; the player's window carries the
//! list's ring, so a short list fills every slot by repeating. A slot
//! whose placement does not draw draws none of its parts. The parts draw
//! in passes over every slot: the bars, then the row texts, the lamps, the
//! levels and the labels.
//!
//! A part's track is an offset from its placement's anchor: the placement's
//! sampled rect's bottom-left corner, `(x, y + h)` with y down, as the
//! source draws every part at its bar's bottom-left in its y-up
//! coordinates (`select/BarRenderer.java:141-142`,
//! `skin/SkinImage.java:153-159`). A part's keys are written relative to
//! that corner: x as authored, y the top of the part below the corner
//! (`−(y + h)` of the source's y-up values).

#![deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]

use std::cell::Cell;

use bms_model::{LnMode, TimeUs};

use super::digits::{Align, Digits, DigitsDef};
use super::glyphs::GlyphLine;
use super::text::{FontRef, Overflow, Text, TextTable};
use super::{Brush, Frame, ImageRef, Starts, sample};
use crate::atlas::uv::UvTable;
use crate::expr::{Program, State};
use crate::layout::Anchor;
use crate::pointer::{RowHit, RowRef, RowRefKind};
use crate::quad::{Blend, QuadBatch, RunKey};
use crate::selection::{OwnLamp, RowKind, RowScore, RowView};
use crate::skin::TimerRef;
use crate::track::Track;
use crate::widget::gauge::GaugeLook;

/// The most placements a song list has: the source's own
/// (`select/SkinBar.java:31`).
pub const MAX_PLACEMENTS: usize = 60;

pub const LEVEL_STYLES: usize = 6;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RowStyle {
    Chart,
    Folder,
    All,
}

impl RowStyle {
    pub const COUNT: usize = 3;

    #[must_use]
    pub const fn of(kind: RowKind) -> Option<Self> {
        match kind {
            RowKind::Chart => Some(Self::Chart),
            RowKind::Folder { .. } => Some(Self::Folder),
            RowKind::All { .. } => Some(Self::All),
            RowKind::Heading => None,
        }
    }

    pub(crate) const fn index(self) -> usize {
        self as usize
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LampKey {
    NoPlay,
    Failed,
    Assist,
    AssistEasy,
    Easy,
    Normal,
    Hard,
    ExHard,
    FullCombo,
    Perfect,
    Max,
}

impl LampKey {
    pub const COUNT: usize = 11;
    pub const ALL: [Self; Self::COUNT] = [
        Self::NoPlay,
        Self::Failed,
        Self::Assist,
        Self::AssistEasy,
        Self::Easy,
        Self::Normal,
        Self::Hard,
        Self::ExHard,
        Self::FullCombo,
        Self::Perfect,
        Self::Max,
    ];

    #[must_use]
    pub const fn of(score: RowScore) -> Self {
        match score {
            RowScore::Unplayed | RowScore::NoBest { lamp: None, .. } => Self::NoPlay,
            RowScore::NoBest {
                lamp: Some(lamp), ..
            }
            | RowScore::Best { lamp, .. } => match lamp {
                OwnLamp::Failed => Self::Failed,
                OwnLamp::Assist => Self::Assist,
                OwnLamp::FullCombo => Self::FullCombo,
                OwnLamp::Perfect => Self::Perfect,
                OwnLamp::Max => Self::Max,
                OwnLamp::Cleared { look, .. } => match look {
                    GaugeLook::AssistEasy => Self::AssistEasy,
                    GaugeLook::Easy => Self::Easy,
                    GaugeLook::Normal => Self::Normal,
                    GaugeLook::Hard => Self::Hard,
                    GaugeLook::ExHard => Self::ExHard,
                    GaugeLook::Hazard => Self::FullCombo,
                },
            },
        }
    }

    #[must_use]
    pub const fn index(self) -> usize {
        self as usize
    }

    /// The source's clear type index of this key (`ClearType.java`): an
    /// assisted play's clear is its assist clear (2), an assist-easy gauge's
    /// clear its light assist-easy clear (3).
    #[must_use]
    pub const fn clear_type(self) -> i32 {
        match self {
            Self::NoPlay => 0,
            Self::Failed => 1,
            Self::Assist => 2,
            Self::AssistEasy => 3,
            Self::Easy => 4,
            Self::Normal => 5,
            Self::Hard => 6,
            Self::ExHard => 7,
            Self::FullCombo => 8,
            Self::Perfect => 9,
            Self::Max => 10,
        }
    }
}

/// A chart row's labels, in the order they draw
/// (`select/BarRenderer.java:389-406`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RowLabel {
    LongNotes,
    Cn,
    Hcn,
    Mines,
    Random,
}

impl RowLabel {
    pub const COUNT: usize = 5;
    pub const DRAWN: usize = Self::COUNT - 2;
    pub const ALL: [Self; Self::COUNT] = [
        Self::LongNotes,
        Self::Cn,
        Self::Hcn,
        Self::Mines,
        Self::Random,
    ];
}

#[derive(Clone, Debug)]
pub struct PartDef {
    pub track: Track,
    pub timer: TimerRef,
    pub visible: Option<Program>,
    pub blend: Blend,
    pub pivot: Anchor,
}

#[derive(Clone, Debug)]
pub struct PlacementDef {
    pub part: PartDef,
    pub images: [Option<u32>; RowStyle::COUNT],
}

#[derive(Clone, Debug)]
pub struct RowTextDef {
    pub part: PartDef,
    pub font: FontRef,
    pub align: Align,
    pub overflow: Overflow,
}

#[derive(Clone, Debug)]
pub struct LevelDef {
    pub part: PartDef,
    pub digits: DigitsDef,
}

#[derive(Clone, Debug)]
pub struct ImagePartDef {
    pub part: PartDef,
    pub image: u32,
}

#[derive(Clone, Debug)]
pub struct SongListDef {
    pub placements: Vec<[PlacementDef; 2]>,
    pub center: u8,
    pub text: [Option<RowTextDef>; RowStyle::COUNT],
    pub level: [Option<LevelDef>; LEVEL_STYLES],
    pub lamp: [Option<ImagePartDef>; LampKey::COUNT],
    pub label: [Option<ImagePartDef>; RowLabel::COUNT],
    /// The slots a press may hit, in the order it tries them, each below
    /// the placements' count; a slot may repeat
    /// (`select/BarRenderer.java:80-101`).
    pub clickable: Vec<u8>,
}

impl SongListDef {
    pub(crate) fn parts(&self) -> impl Iterator<Item = &PartDef> {
        self.placements
            .iter()
            .flat_map(|p| p.iter().map(|p| &p.part))
            .chain(self.text.iter().flatten().map(|t| &t.part))
            .chain(self.level.iter().flatten().map(|l| &l.part))
            .chain(self.lamp.iter().flatten().map(|l| &l.part))
            .chain(self.label.iter().flatten().map(|l| &l.part))
    }

    pub(crate) fn images(&self) -> impl Iterator<Item = u32> + '_ {
        self.placements
            .iter()
            .flat_map(|p| p.iter().flat_map(|p| p.images.iter().flatten().copied()))
            .chain(self.lamp.iter().flatten().map(|l| l.image))
            .chain(self.label.iter().flatten().map(|l| l.image))
    }

    pub(crate) fn quads(&self) -> u32 {
        let text = self
            .text
            .iter()
            .flatten()
            .map(|t| match t.font {
                FontRef::Bitmap(_) => {
                    u32::try_from(super::text::MAX_TEXT_BYTES).unwrap_or(u32::MAX)
                }
                FontRef::Default | FontRef::File(_) => 1,
            })
            .max()
            .unwrap_or(0);
        let cells = self
            .level
            .iter()
            .flatten()
            .map(|l| u32::from(l.digits.cells))
            .max()
            .unwrap_or(0);
        let per_slot = 2_u32
            .saturating_add(text)
            .saturating_add(cells)
            .saturating_add(u32::try_from(RowLabel::DRAWN).unwrap_or(u32::MAX));
        per_slot.saturating_mul(u32::try_from(self.placements.len()).unwrap_or(u32::MAX))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum SongListError {
    #[error("the song list has no placement")]
    NoPlacements,
    #[error("the song list has {n} placements, more than {MAX_PLACEMENTS}")]
    TooManyPlacements { n: usize },
    #[error("the song list's center slot {center} is past its placements")]
    Center { center: u8 },
    #[error("the song list's clickable slot {slot} is past its placements")]
    Clickable { slot: u8 },
    #[error("a song list part's image does not exist")]
    UnknownImage,
    #[error("a song list part's timer does not exist")]
    UnknownTimer,
    #[error("a song list part's visibility is not a bool")]
    VisibleNotBool,
    #[error("a song list part's keys leave the coordinate range")]
    Coordinates,
    #[error("a song list row text's font does not exist")]
    UnknownFont,
    #[error("a song list row text has a key whose height is not positive or width is negative")]
    TextSize,
    #[error("a song list level")]
    Level(#[source] super::digits::NumberError),
}

#[derive(Clone, Debug)]
pub(crate) struct Part<T> {
    pub(crate) track: Track,
    pub(crate) slot: usize,
    pub(crate) visible: Option<Program>,
    pub(crate) blend: Blend,
    pub(crate) pivot: [f32; 2],
    pub(crate) content: T,
}

impl<T> Part<T> {
    pub(crate) fn new(def: PartDef, slot: usize, content: T) -> Self {
        Self {
            track: def.track,
            slot,
            visible: def.visible,
            blend: def.blend,
            pivot: def.pivot.fractions(),
            content,
        }
    }
}

pub(crate) type Placement = Part<[Option<ImageRef>; RowStyle::COUNT]>;

#[derive(Clone, Debug)]
pub(crate) struct SongList {
    pub(crate) placements: Box<[[Placement; 2]]>,
    pub(crate) center: usize,
    pub(crate) text: [Option<Part<(Text, FontRef)>>; RowStyle::COUNT],
    pub(crate) level: [Option<Part<Digits>>; LEVEL_STYLES],
    pub(crate) lamp: [Option<Part<ImageRef>>; LampKey::COUNT],
    pub(crate) label: [Option<Part<ImageRef>>; RowLabel::COUNT],
    pub(crate) clickable: Box<[u8]>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct RowBind {
    pub(crate) style: Option<RowStyle>,
    pub(crate) lamp: Option<LampKey>,
    pub(crate) level: Option<(i32, usize)>,
    pub(crate) labels: [bool; RowLabel::COUNT],
    pub(crate) row: Option<RowRef>,
}

impl RowBind {
    pub(crate) fn of(row: &RowView, list_revision: u64) -> Self {
        let Some(style) = RowStyle::of(row.kind) else {
            return Self::default();
        };
        let id = row
            .index
            .zip(RowRefKind::of(row.kind))
            .map(|(index, kind)| RowRef {
                list_revision,
                index,
                kind,
            });
        if style != RowStyle::Chart {
            return Self {
                style: Some(style),
                row: id,
                ..Self::default()
            };
        }
        let features = row.features;
        Self {
            row: id,
            style: Some(style),
            lamp: Some(LampKey::of(row.score)),
            level: Some((
                row.level_value,
                row.difficulty.map_or(0, usize::from).min(LEVEL_STYLES - 1),
            )),
            labels: [
                features.is_some_and(|f| f.long_notes && f.ln_mode == LnMode::Ln),
                features.is_some_and(|f| f.long_notes && f.ln_mode == LnMode::Cn),
                features.is_some_and(|f| f.long_notes && f.ln_mode == LnMode::Hcn),
                features.is_some_and(|f| f.mines),
                row.random,
            ],
        }
    }
}

pub(crate) struct ListDraw<'a> {
    pub(crate) starts: Starts<'a>,
    pub(crate) now: TimeUs,
    pub(crate) state: &'a State<'a>,
    pub(crate) rows: &'a [RowBind],
    pub(crate) text: &'a TextTable,
    pub(crate) bitmap: &'a [Option<GlyphLine>],
    pub(crate) uvs: &'a UvTable,
    pub(crate) brush: Brush,
    pub(crate) hits: &'a [Cell<Option<RowHit>>],
    pub(crate) origin: [f32; 2],
}

impl SongList {
    fn placed(&self, d: &ListDraw<'_>) -> [Option<(Brush, [f32; 4])>; MAX_PLACEMENTS] {
        let mut out = [None; MAX_PLACEMENTS];
        for (i, (placed, p)) in out.iter_mut().zip(self.placements.iter()).enumerate() {
            if d.rows.get(i).and_then(|r| r.style).is_none() {
                continue;
            }
            let [off, on] = p;
            let p = if i == self.center { on } else { off };
            *placed = self.place(d, p, None);
        }
        out
    }

    pub(crate) fn draw(&self, d: &ListDraw<'_>, out: &mut QuadBatch) {
        let placed = self.placed(d);
        let at = Frame {
            starts: d.starts,
            now: d.now,
            uvs: d.uvs,
        };
        let slots = || {
            placed
                .iter()
                .zip(d.rows.iter())
                .enumerate()
                .filter_map(|(i, (p, r))| p.map(|(_, [x, y, _, h])| (i, [x, y + h], r)))
        };
        for (i, (p, row)) in placed.iter().zip(d.rows.iter()).enumerate() {
            let (Some((brush, rect)), Some(style)) = (p, row.style) else {
                continue;
            };
            let Some([off, on]) = self.placements.get(i) else {
                continue;
            };
            let p = if i == self.center { on } else { off };
            let Some(image) = p.content.get(style.index()).copied().flatten() else {
                continue;
            };
            if let Some(f) = image.frame(d.starts, d.now, d.uvs) {
                brush.push(out, *rect, f, image.filter);
                if let (Some(cell), Some(row)) = (d.hits.get(i), row.row) {
                    let [x, y, w, h] = *rect;
                    let [x, y, w, h] = brush.affine.rect([brush.map.x(x), y, brush.map.w(w), h]);
                    let ([ox, oy], s) = (d.origin, brush.scale);
                    cell.set(Some(RowHit {
                        rect: [ox + x * s, oy + y * s, w * s, h * s],
                        row,
                    }));
                }
            }
        }
        for (i, anchor, row) in slots() {
            let Some(t) = row
                .style
                .and_then(|s| self.text.get(s.index()))
                .and_then(Option::as_ref)
            else {
                continue;
            };
            let Some((brush, rect)) = self.place(d, t, Some(anchor)) else {
                continue;
            };
            let slot = u16::try_from(i).unwrap_or(u16::MAX);
            if t.content.0.bitmap.is_some() {
                if let Some(Some(line)) = d.bitmap.get(i) {
                    t.content.0.draw_glyphs(line, rect, &brush, d.uvs, out);
                }
            } else if let Some(image) = d.text.get(slot) {
                t.content.0.draw(image, rect, &brush, out);
            }
        }
        for (_, anchor, row) in slots() {
            let Some(l) = row
                .lamp
                .and_then(|k| self.lamp.get(k.index()))
                .and_then(Option::as_ref)
            else {
                continue;
            };
            self.image(d, l, anchor, out);
        }
        for (_, anchor, row) in slots() {
            let Some((v, style)) = row.level else {
                continue;
            };
            let Some(l) = self.level.get(style).and_then(Option::as_ref) else {
                continue;
            };
            if let Some((brush, rect)) = self.place(d, l, Some(anchor)) {
                l.content.draw(v, rect, &brush, &at, out);
            }
        }
        for (_, anchor, row) in slots() {
            for (shown, l) in row.labels.iter().zip(self.label.iter()) {
                if let (true, Some(l)) = (*shown, l) {
                    self.image(d, l, anchor, out);
                }
            }
        }
    }

    fn image(&self, d: &ListDraw<'_>, p: &Part<ImageRef>, anchor: [f32; 2], out: &mut QuadBatch) {
        if let Some((brush, rect)) = self.place(d, p, Some(anchor))
            && let Some(f) = p.content.frame(d.starts, d.now, d.uvs)
        {
            brush.push(out, rect, f, p.content.filter);
        }
    }

    fn place<T>(
        &self,
        d: &ListDraw<'_>,
        p: &Part<T>,
        anchor: Option<[f32; 2]>,
    ) -> Option<(Brush, [f32; 4])> {
        let (_, s) = sample(
            d.starts,
            d.now,
            d.state,
            p.slot,
            p.visible.as_ref(),
            &p.track,
        )?;
        let [x, y, w, h] = s.rect;
        let [ax, ay] = anchor.unwrap_or([0.0, 0.0]);
        let brush = Brush {
            key: RunKey {
                blend: p.blend,
                clip: d.brush.key.clip,
            },
            pivot: p.pivot,
            angle: crate::skin::radians(s.angle),
            color: super::tint(s.color, d.brush.color),
            ..d.brush
        };
        Some((brush, [x + ax, y + ay, w, h]))
    }
}
