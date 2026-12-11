//! Pointer input on a selection skin (docs/stage3.md S10-09e): what a
//! press at a point asks of the targets the last build drew, and whether a
//! hover-gated element draws under the pointer.
//!
//! The last [`build_selection`](crate::Skin::build_selection) records each
//! pointer target it drew, in draw order, in target pixels: each changeable
//! slider's travel, each action element's region, each search text's input
//! box and each song list element, with the rect of every slot whose bar
//! drew. [`Skin::hit_at`](crate::Skin::hit_at) walks them topmost first, as
//! the source walks its objects (`skin/Skin.java:394-410`); a song list
//! tries its slots in its clickable order (`select/BarRenderer.java:80-101`).
//! Every rect's edges are inside it, as the source's.
//!
//! Every target and hover rect is taken from the element's region, its
//! destination before a stretch fits its image in it or an alignment moves
//! its text: the source computes `region` from the destination in
//! `SkinObject.prepare`, tests the `mouseRect` and a press against it
//! (`skin/SkinObject.java:591-607, 671-700`) and stretches only the rect
//! `draw` draws (`skin/SkinObject.java:623-643`). A search text's input box
//! is that region moved by its alignment (`skin/SkinText.java:162-169`).
//!
//! Beside the targets, the state keeps each search text's input box as
//! the last build sampled it, and each build clears them all first: a
//! press says which of those boxes hold its point ([`SearchBoxes`]), and
//! the screen, which alone knows the focus and which box gave it, blurs a
//! press outside the focused box's bounds, so a box the last build did
//! not sample takes any press as outside (`skin/SkinTextInput.java:77-81`).
//!
//! A hit never changes the skin's state: the screen carries the command out
//! and validates a row by its [`RowRef`], a fixed-size `Copy` identity that
//! never holds a path.

#![deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]

use std::cell::Cell;

use crate::selection::RowKind;
use crate::track::Track;
use crate::widget::digits::Align;
use crate::widget::ratio_bar::{Hit, SliderCommand};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum RowRefKind {
    All,
    Folder,
    Chart,
}

impl RowRefKind {
    #[must_use]
    pub const fn of(kind: RowKind) -> Option<Self> {
        match kind {
            RowKind::All { .. } => Some(Self::All),
            RowKind::Folder { .. } => Some(Self::Folder),
            RowKind::Chart => Some(Self::Chart),
            RowKind::Heading => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct RowRef {
    pub list_revision: u64,
    pub index: u32,
    pub kind: RowRefKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Button {
    Left,
    Right,
    Middle,
    Back,
    Forward,
}

impl Button {
    /// The step a press of this button gives an action of
    /// [`ClickType::Plus`]: +1 for the left, middle and back buttons, −1
    /// for the right and forward ones (`skin/SkinObject.java:671-700`).
    #[must_use]
    pub const fn step(self) -> i8 {
        match self {
            Self::Left | Self::Middle | Self::Back => 1,
            Self::Right | Self::Forward => -1,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PointerHit {
    Slider(SliderCommand),
    Action { event: u16, arg: i8 },
    Row { row: RowRef, button: Button },
    Search { index: u8 },
}

/// How an action's argument comes from the press (the source's click
/// types 0 to 3, `skin/SkinObject.java:671-700`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ClickType {
    Plus,
    Minus,
    Halves,
    TopBottom,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ActionDef {
    pub event: u16,
    pub click: ClickType,
}

/// A hover rect: the element draws only while the pointer is inside it.
/// In reference pixels, scaled as the element's region is, an offset from
/// the element's region's bottom-left corner in y-up space: `x` right, `y`
/// up (`skin/SkinObject.java:603-607`, `skin/Skin.java:183-184`). Each
/// value within ±[`MAX_COORD`](crate::MAX_COORD).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct HoverRect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PointerDef {
    pub element: u32,
    pub action: Option<ActionDef>,
    pub hover: Option<HoverRect>,
    pub search: bool,
    /// Its region: its destination before a stretch or a text alignment
    /// moved what it draws, keyed as its element's track is (the same key
    /// times, ease and end) and sampled at the same time; only its rects
    /// are read. Its action, search box and hover rect are placed on it
    /// (`skin/SkinObject.java:591-607, 671-700`). `None`: the element's
    /// own track is its region, an image choice's whichever entry draws
    /// (an entry's track places only what it draws).
    pub region: Option<Track>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum PointerError {
    #[error("it names no element")]
    UnknownElement,
    #[error("another entry names the same element")]
    Duplicate,
    #[error("an action on an element that is not an image or an image choice")]
    ActionSource,
    #[error("a search box on an element that is not text showing the query")]
    SearchSource,
    #[error("its hover rect or its region leaves the coordinate range")]
    Coordinates,
    #[error("its region, or an entry of its image choice, is not keyed as its element's track")]
    RegionTiming,
}

pub const MAX_SEARCH_BOXES: usize = crate::widget::text::MAX_TEXT_ELEMENTS;
const _: () = assert!(MAX_SEARCH_BOXES <= 64, "a search box is a bit of a u64");

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct SearchBoxes(pub u64);

impl SearchBoxes {
    pub const NONE: Self = Self(0);

    /// Whether a press is outside the focused search text: `focused` its
    /// index, or `None` for focus no box gave (the keyboard's), which every
    /// box holds. The source commits the focused text on a press outside
    /// its own bounds before it walks the targets
    /// (`skin/Skin.java:394-397`, `skin/SkinTextInput.java:77-81`).
    #[must_use]
    pub const fn outside(self, focused: Option<u8>) -> bool {
        match focused {
            Some(i) => i >= 64 || (self.0 >> i) & 1 == 0,
            None => self.0 == 0,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PressHit {
    pub hit: Option<PointerHit>,
    pub inside_search: SearchBoxes,
}

impl PressHit {
    pub const NONE: Self = Self {
        hit: None,
        inside_search: SearchBoxes::NONE,
    };
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct SearchBounds {
    pub(crate) rect: [f32; 4],
    pub(crate) target: [u32; 2],
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Target {
    Slider(Hit),
    Action {
        rect: [f32; 4],
        def: ActionDef,
        target: [u32; 2],
    },
    Search {
        rect: [f32; 4],
        index: u8,
        target: [u32; 2],
    },
    List {
        first: u16,
        target: [u32; 2],
    },
}

impl Target {
    const fn target(&self) -> [u32; 2] {
        match self {
            Self::Slider(h) => h.target,
            Self::Action { target, .. }
            | Self::Search { target, .. }
            | Self::List { target, .. } => *target,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct RowHit {
    pub(crate) rect: [f32; 4],
    pub(crate) row: RowRef,
}

pub(crate) fn contains([x, y, w, h]: [f32; 4], [px, py]: [f32; 2]) -> bool {
    x <= px && px <= x + w && y <= py && py <= y + h
}

fn arg(click: ClickType, [x, y, w, h]: [f32; 4], [px, py]: [f32; 2], button: Button) -> i8 {
    let half = |upper: bool| if upper { 1 } else { -1 };
    match click {
        ClickType::Plus => button.step(),
        ClickType::Minus => -button.step(),
        ClickType::Halves => half(px >= x + w / 2.0),
        ClickType::TopBottom => half(py <= y + h / 2.0),
    }
}

pub(crate) fn hit(
    targets: &[Cell<Option<Target>>],
    rows: &[Cell<Option<RowHit>>],
    search: &[Cell<Option<SearchBounds>>],
    clickable: &[u8],
    point: [f32; 2],
    target: [u32; 2],
    button: Button,
) -> PressHit {
    let mut inside = 0_u64;
    for (i, b) in search.iter().take(MAX_SEARCH_BOXES).enumerate() {
        if b.get()
            .is_some_and(|b| b.target == target && contains(b.rect, point))
        {
            inside |= 1 << i;
        }
    }
    let hit = targets
        .iter()
        .rev()
        .filter_map(Cell::get)
        .filter(|t| t.target() == target)
        .find_map(|t| match t {
            Target::Slider(h) => h.at(point).map(PointerHit::Slider),
            Target::Action { rect, def, .. } => contains(rect, point).then(|| PointerHit::Action {
                event: def.event,
                arg: arg(def.click, rect, point, button),
            }),
            Target::Search { rect, index, .. } => {
                contains(rect, point).then_some(PointerHit::Search { index })
            }
            Target::List { first, .. } => clickable.iter().find_map(|&slot| {
                let cell = usize::from(first).checked_add(usize::from(slot))?;
                let h = rows.get(cell).and_then(Cell::get)?;
                contains(h.rect, point).then_some(PointerHit::Row { row: h.row, button })
            }),
        });
    PressHit {
        hit,
        inside_search: SearchBoxes(inside),
    }
}

/// What dragging to `point` asks of the topmost slider among `targets`
/// drawn at `target` whose travel holds it (`skin/Skin.java:412-419`).
pub(crate) fn drag(
    targets: &[Cell<Option<Target>>],
    point: [f32; 2],
    target: [u32; 2],
) -> Option<SliderCommand> {
    targets
        .iter()
        .rev()
        .filter_map(Cell::get)
        .filter(|t| t.target() == target)
        .find_map(|t| match t {
            Target::Slider(h) => h.at(point),
            Target::Action { .. } | Target::Search { .. } | Target::List { .. } => None,
        })
}

#[expect(
    clippy::cast_precision_loss,
    reason = "within ±2^20, checked at load: exact"
)]
const fn coord(v: i32) -> f32 {
    v as f32
}

pub(crate) fn hover_rect(hover: HoverRect, [x, y, _, h]: [f32; 4], [sx, sy]: [f32; 2]) -> [f32; 4] {
    let bottom = y + h;
    [
        x + coord(hover.x) * sx,
        bottom - (coord(hover.y) + coord(hover.h)) * sy,
        coord(hover.w) * sx,
        coord(hover.h) * sy,
    ]
}

pub(crate) fn hovered(
    hover: HoverRect,
    rect: [f32; 4],
    scale: [f32; 2],
    pointer: Option<[f32; 2]>,
) -> bool {
    pointer.is_some_and(|p| contains(hover_rect(hover, rect, scale), p))
}

/// A search text's input box on its region `[x, y, w, h]` (any units, x
/// right): the region moved left by none, half or all of its width as the
/// text aligns left, centred or right (`skin/SkinText.java:162-169`).
pub(crate) fn input_box(align: Align, [x, y, w, h]: [f32; 4]) -> [f32; 4] {
    let left = match align {
        Align::Left => x,
        Align::Center => x - w / 2.0,
        Align::Right => x - w,
    };
    [left, y, w, h]
}

pub(crate) fn hover_in(hover: HoverRect, max: i32) -> bool {
    [hover.x, hover.y, hover.w, hover.h]
        .into_iter()
        .all(|v| v.unsigned_abs() <= max.unsigned_abs())
}

#[cfg(test)]
mod tests {
    use super::{Button, ClickType, arg};

    #[test]
    fn halves_split_at_the_middle_line() {
        let r = [10.0, 100.0, 40.0, 20.0];
        let b = Button::Left;
        assert_eq!(arg(ClickType::Halves, r, [30.0, 105.0], b), 1);
        assert_eq!(arg(ClickType::Halves, r, [29.0, 105.0], b), -1);
        assert_eq!(arg(ClickType::Halves, r, [10.0, 105.0], b), -1);
        assert_eq!(arg(ClickType::Halves, r, [50.0, 105.0], b), 1);
        assert_eq!(arg(ClickType::TopBottom, r, [20.0, 110.0], b), 1);
        assert_eq!(arg(ClickType::TopBottom, r, [20.0, 111.0], b), -1);
        assert_eq!(arg(ClickType::TopBottom, r, [20.0, 100.0], b), 1);
        assert_eq!(arg(ClickType::TopBottom, r, [20.0, 120.0], b), -1);
    }
}
