//! The lanes widget: notes, long notes, mines, bar groups and the judgment
//! line on lanes a skin authors as rects, drawn as the simple skin draws
//! them (crates/render/src/simple.rs) or as the source player draws an
//! imported skin ([`LaneStyle`]).
//!
//! Its work per frame is bounded twice: [`LANE_VISITS`] candidates
//! (notes and bars of each group met, drawn or skipped) and [`LANE_QUADS`]
//! quads for them, which the bar groups ([`BarGroupDef`]) and the notes
//! share. The judgment line is reserved and drawn whatever the notes
//! spent.
//!
//! The lift raises the judgment line by its share of the lane; the lane
//! cover (SUDDEN+) then takes its share of the length left above the
//! lift, and the notes scroll over what both leave. Together they may
//! cover the whole lane, as in the source player. The hidden cover
//! (HIDDEN+) takes its own share of the length left above the lift, over
//! the notes: it changes neither the scroll nor what is drawn under it.
//! That coverage is logical: the lanes paint no cover, which skins paint
//! as elements of their own ([`CoverPaintDef`](crate::CoverPaintDef)).

#![deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]

use bms_model::{LANE_COUNT, Lane, LnMode, Note, NoteKind, Position, TimeUs, TimelineId};

use super::bar::{BarGroup, BarGroupDef, BarScratch, Field, Template};
use super::scroll::{Gain, Scale};
use super::{Brush, ImageRef, Starts, sample, tint};
use crate::atlas::uv::{FrameUv, UvTable};
use crate::canvas::f32_of;
use crate::expr::State;
use crate::place::{Affine, Placement};
use eval::NoteFacts;

use crate::play::reducer::{BodyLook, is_target};
use crate::play::{Notes, Play};
use crate::quad::{Filter, Quad, QuadBatch, RunKey};
use crate::skin::{MAX_COORD, TimerRef, radians};

/// The quads one frame's bars and notes may take.
pub const LANE_QUADS: u32 = 8_192;
/// The candidates one frame may visit: each bar a group's window and each
/// note the visible range meets, whether drawn, judged, outside the
/// section or culled.
pub const LANE_VISITS: u32 = 2 * LANE_QUADS;
/// The quads reserved beyond [`LANE_QUADS`]: the judgment line.
pub const LANE_RESERVED: u32 = 1;

/// Which side of the key lanes the scratch lane is on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    Left,
    Right,
}

/// The images of the lanes' parts, each a sheet image index. Per-lane
/// parts are indexed by [`Lane::index`]. A part left out is not drawn.
/// The bar lines are groups of their own ([`LanesDef::bar_groups`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LaneParts {
    pub note: [u32; LANE_COUNT],
    pub head: [u32; LANE_COUNT],
    pub tail: [u32; LANE_COUNT],
    /// A long note's body while its hold is shown.
    pub body_on: [u32; LANE_COUNT],
    /// A long note's body otherwise.
    pub body_off: [u32; LANE_COUNT],
    pub mine: [u32; LANE_COUNT],
    pub line: Option<u32>,
    /// `None` draws an HCN with the LN parts: held or reactive `body_on`,
    /// inactive or damage `body_off`.
    pub hcn: Option<HcnParts>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HcnParts {
    pub head: [u32; LANE_COUNT],
    pub tail: [u32; LANE_COUNT],
    pub held: [u32; LANE_COUNT],
    pub inactive: [u32; LANE_COUNT],
    pub reactive: [u32; LANE_COUNT],
    pub damage: [u32; LANE_COUNT],
}

impl HcnParts {
    const fn of(p: &LaneParts) -> Self {
        Self {
            head: p.head,
            tail: p.tail,
            held: p.body_on,
            inactive: p.body_off,
            reactive: p.body_on,
            damage: p.body_off,
        }
    }
}

/// How the lanes place and keep their notes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum LaneStyle {
    /// As the simple skin (crates/render/src/simple.rs): notes centred on
    /// their position against `line`; a tap or mine stays until judged,
    /// hit or its time passes; a long note shows both caps, its body
    /// between their centres, until its end's position passes the line.
    Simple,
    /// As the source player draws an imported skin
    /// (`play/LaneRenderer.java:288-727` at `0.8.9`), see [`SourceLanes`].
    Source(SourceLanes),
}

/// The source player's lane geometry, unrounded, in reference pixels (y
/// down).
///
/// A note's lower edge sits `offset_y` above the raised judgment line
/// `bottom − lift` at its judgment time, and every note, cap and mine of
/// a lane is that lane's `note_h` high: lanes may differ, and the lanes'
/// common geometry (the region, its bottom and the source's line) does
/// not depend on any of them. A tap or mine is drawn while its time has
/// not passed, judged or not (`:546-560`, `:589-593`); nothing is drawn
/// below the line. A long note is drawn while its end's time has not
/// passed and its end is ahead of its head, or of the line once the head
/// has passed it (`:552`, `:577`); its body runs from its end cap's lower
/// edge to its head cap's upper edge, and its end cap is drawn only when
/// its release is judged on its own (`:701-727`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SourceLanes {
    /// Where a note's lower edge sits at its judgment time with no lift
    /// and no offset: the source lane region's lower edge.
    pub bottom: f32,
    /// The source lane region's height: the lift and SUDDEN+ take their
    /// shares of it.
    pub height: f32,
    /// How far above the line a note's lower edge sits (the source's `y`
    /// offset), at least 0.
    pub offset_y: f32,
    /// Each lane's note height by [`Lane::index`], the source's note size
    /// plus its `h` offset, unrounded: every note, cap and mine of that
    /// lane is this high.
    pub note_h: [f32; LANE_COUNT],
}

impl SourceLanes {
    /// The tallest note height that fits lanes whose top is `top`: the
    /// largest `f32` at most `bottom − offset_y − top`, that room computed
    /// in `f64` from the stored `f32` values. A note of at most this
    /// height lies within `[top, bottom]` at its judgment time with no
    /// lift. The one definition of a fitting height: the load check
    /// applies it to every lane, and the importer to the heights it
    /// converts.
    #[must_use]
    pub fn max_note_h(&self, top: i32) -> f32 {
        let room = f64::from(self.bottom) - f64::from(self.offset_y) - f64::from(top);
        #[expect(
            clippy::cast_possible_truncation,
            reason = "rounded to the nearest f32, then stepped down below the room"
        )]
        let r = room as f32;
        if f64::from(r) > room {
            r.next_down()
        } else {
            r
        }
    }
}

/// The order the notes of different lanes are painted in, a later note
/// over an earlier one where lanes overlap.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum NoteOrder {
    /// Lane by lane in [`Lane::index`] order, each lane's notes in chart
    /// order.
    #[default]
    LaneMajor,
    /// Every lane's notes merged by their heads: by the head's timeline
    /// row ([`NoteAnchors::head`](bms_model::NoteAnchors::head)), then the
    /// lane's place in `lanes`, then the note's place in its lane. Rows
    /// are exact identities, so heads whose distinct source positions
    /// floor to one µs and one position keep their positions' order. `lanes` lists every [`Lane::index`] once, first painted
    /// first. A long note's parts stay together at its head's place.
    Timeline { lanes: [u8; LANE_COUNT] },
}

impl NoteOrder {
    /// The source player's order: the seven keys, then the scratch
    /// (`play/LaneProperty.java:46-50`, `play/LaneRenderer.java:470-518`).
    pub const SOURCE: Self = Self::Timeline {
        lanes: [1, 2, 3, 4, 5, 6, 7, 0],
    };

    /// Each lane's rank in the order, by [`Lane::index`]; `None` unless a
    /// timeline order lists every lane once.
    fn ranks(self) -> Option<[u8; LANE_COUNT]> {
        let Self::Timeline { lanes } = self else {
            return Some([0, 1, 2, 3, 4, 5, 6, 7]);
        };
        let mut ranks = [0_u8; LANE_COUNT];
        let mut seen = 0_u16;
        for (rank, &lane) in (0_u8..).zip(&lanes) {
            let slot = ranks.get_mut(usize::from(lane))?;
            if seen & (1 << lane) != 0 {
                return None;
            }
            seen |= 1 << lane;
            *slot = rank;
        }
        Some(ranks)
    }
}

/// A part of the lanes, for errors.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LanePart {
    Note,
    Head,
    Tail,
    BodyOn,
    BodyOff,
    Mine,
    HcnHead,
    HcnTail,
    HcnHeld,
    HcnInactive,
    HcnReactive,
    HcnDamage,
    /// The bar group at this index of [`LanesDef::bar_groups`].
    BarGroup(usize),
    Line,
}

/// The lanes as a skin authors them, in reference pixels.
#[derive(Clone, Debug, PartialEq)]
pub struct LanesDef {
    /// How notes are placed and kept.
    pub style: LaneStyle,
    /// The order notes of different lanes are painted in.
    pub note_order: NoteOrder,
    /// `(x, w)` per [`Lane::index`], at 100 % lane width; key lanes may
    /// overlap or coincide, and the scratch lane lies wholly beside them.
    pub lanes: [[i32; 2]; LANE_COUNT],
    /// The side the author drew the scratch lane on.
    pub scratch: Side,
    /// The lanes' top: notes are cut to `[top, bottom]`. In the
    /// simple style, the top of the original lane the gain scales
    /// ([`LaneView::gain`]).
    pub top: i32,
    /// The simple style's judgment line.
    pub line: i32,
    /// The lanes' bottom: where a late note leaves them in the simple
    /// style. The source style cuts at [`SourceLanes::bottom`].
    pub bottom: i32,
    /// The simple style's note and cap height, at least 1; the source
    /// style's heights are its own ([`SourceLanes::note_h`]) and this is
    /// unused there.
    pub note_h: u16,
    /// The simple style's mine height, at least 1; unused by the source
    /// style.
    pub mine_h: u16,
    pub line_h: u16,
    pub parts: LaneParts,
    /// The bar groups, drawn at every bar line in this order, each in the
    /// lanes element's region ([`BarGroupDef`]); at most
    /// [`MAX_BAR_GROUPS`](crate::MAX_BAR_GROUPS).
    pub bar_groups: Vec<BarGroupDef>,
}

/// What the lanes show this frame: the gain and the covers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LaneView {
    /// The exact original-lane gain ([`Gain`]): one measure takes `1 / H`
    /// of the lane's length, not shortened by either cover. `None` in
    /// structural and loading frames, which draw only the judgment line.
    pub gain: Option<Gain>,
    /// The lane cover, in ‰ (at most 1 000) of the length left above the
    /// lift: the lane's length less the lift's.
    pub cover: u16,
    /// The lift, in ‰ (at most 1 000) of the lane's length, not shortened
    /// by either cover: the line moves up by it. The lane's length is
    /// `line − top` in the simple style and the region's height in the
    /// source style.
    pub lift: u16,
    /// The hidden cover, in ‰ (at most 1 000) of the length left above
    /// the lift, as the lane cover. The caller passes 0 while the player
    /// has it off.
    pub hidden: u16,
}

impl LaneView {
    /// No gain and no cover: a frame without a presentation snapshot.
    pub const NONE: Self = Self {
        gain: None,
        cover: 0,
        lift: 0,
        hidden: 0,
    };
}

/// Why the lanes were refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum LanesError {
    #[error("the skin defines lanes but no lanes element")]
    MissingElement,
    #[error("the skin has a lanes element but no lanes")]
    MissingDef,
    #[error("lane {lane}'s width is below 1")]
    LaneWidth { lane: usize },
    #[error("the lanes leave ±{MAX_COORD}")]
    Span,
    #[error("the lanes need top < line ≤ bottom within ±{MAX_COORD} and heights of at least 1")]
    Heights,
    #[error("a key lane is not on the scratch lane's side")]
    ScratchNotAtSide,
    #[error("the note order does not list every lane once")]
    NoteOrder,
    #[error("the source geometry needs a positive height and an offset of at least 0")]
    Source,
    #[error(
        "lane {lane}'s source note height is not positive, or its note at its judgment time \
         leaves the lanes"
    )]
    SourceHeight { lane: usize },
    #[error("a {part:?} image does not exist")]
    UnknownPart { part: LanePart },
    #[error("the lanes have {n} bar groups, more than {max}", max = super::bar::MAX_BAR_GROUPS)]
    TooManyBarGroups { n: usize },
    #[error("bar group {group}")]
    BarGroup {
        group: usize,
        #[source]
        error: super::bar::BarGroupError,
    },
}

impl LanesDef {
    /// Every part's image, with its part.
    pub(crate) fn images(&self) -> impl Iterator<Item = (LanePart, u32)> + '_ {
        let p = &self.parts;
        let lanes = [
            (LanePart::Note, &p.note),
            (LanePart::Head, &p.head),
            (LanePart::Tail, &p.tail),
            (LanePart::BodyOn, &p.body_on),
            (LanePart::BodyOff, &p.body_off),
            (LanePart::Mine, &p.mine),
        ];
        let hcn = p.hcn.as_ref().into_iter().flat_map(|h| {
            [
                (LanePart::HcnHead, &h.head),
                (LanePart::HcnTail, &h.tail),
                (LanePart::HcnHeld, &h.held),
                (LanePart::HcnInactive, &h.inactive),
                (LanePart::HcnReactive, &h.reactive),
                (LanePart::HcnDamage, &h.damage),
            ]
        });
        lanes
            .into_iter()
            .chain(hcn)
            .flat_map(|(part, images)| images.iter().map(move |&i| (part, i)))
            .chain(p.line.map(|i| (LanePart::Line, i)))
            .chain(
                self.bar_groups
                    .iter()
                    .enumerate()
                    .map(|(g, b)| (LanePart::BarGroup(g), b.image)),
            )
    }

    /// The lane's length `H`, rounded up to a whole reference pixel: the
    /// farthest a follower moves either way. For checked lanes it is at
    /// most 2^22.
    pub(crate) fn reach(&self) -> i64 {
        match self.style {
            LaneStyle::Simple => i64::from(self.line) - i64::from(self.top),
            #[expect(
                clippy::cast_possible_truncation,
                reason = "a checked source height is positive and at most 2^21"
            )]
            LaneStyle::Source(s) => f64::from(s.height).ceil() as i64,
        }
    }

    /// Checks the geometry: every width at least 1, every lane within
    /// ±[`MAX_COORD`], `top < line ≤ bottom` within it, heights of at
    /// least 1, every key lane wholly on the scratch lane's side (key
    /// lanes may overlap each other), for the source style its geometry
    /// ([`LanesError::Source`]), and a timeline order listing every lane
    /// once ([`LanesError::NoteOrder`]).
    pub(crate) fn check(&self) -> Result<(), LanesError> {
        let max = i64::from(MAX_COORD);
        let within = |v: i64| (-max..=max).contains(&v);
        for (lane, &[x, w]) in self.lanes.iter().enumerate() {
            if w < 1 {
                return Err(LanesError::LaneWidth { lane });
            }
            let (x, w) = (i64::from(x), i64::from(w));
            if !(within(x) && within(w) && within(x + w)) {
                return Err(LanesError::Span);
            }
        }
        let [top, line, bottom] = [self.top, self.line, self.bottom].map(i64::from);
        let simple = matches!(self.style, LaneStyle::Simple);
        if !(within(top) && within(bottom) && top < line && line <= bottom)
            || self.line_h == 0
            || (simple && (self.note_h == 0 || self.mine_h == 0))
        {
            return Err(LanesError::Heights);
        }
        let [scratch, keys @ ..] = self
            .lanes
            .map(|[x, w]| [i64::from(x), i64::from(x) + i64::from(w)]);
        let beside = keys.iter().all(|&[x0, x1]| match self.scratch {
            Side::Left => x0 >= scratch[1],
            Side::Right => x1 <= scratch[0],
        });
        if !beside {
            return Err(LanesError::ScratchNotAtSide);
        }
        if let LaneStyle::Source(s) = self.style {
            let [y, h, o] = [s.bottom, s.height, s.offset_y].map(f64::from);
            #[expect(clippy::cast_precision_loss, reason = "within ±2^21, exact in f64")]
            let ok = y.abs() <= max as f64 && h > 0.0 && h <= 2.0 * max as f64 && o >= 0.0;
            if !ok {
                return Err(LanesError::Source);
            }
            // Each lane's note at its judgment time, with no lift, lies
            // within `[top, bottom]` (`bottom` is the source's).
            let max_h = s.max_note_h(self.top);
            for (lane, &n) in s.note_h.iter().enumerate() {
                if !(n > 0.0 && n <= max_h) {
                    return Err(LanesError::SourceHeight { lane });
                }
            }
        }
        if self.note_order.ranks().is_none() {
            return Err(LanesError::NoteOrder);
        }
        Ok(())
    }
}

/// The lanes' current geometry: `(x, w)` per lane and of the span, before
/// the region's transform.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Geometry {
    pub(crate) lanes: [[f64; 2]; LANE_COUNT],
    pub(crate) span: [f64; 2],
}

impl Geometry {
    /// The geometry of a skin without lanes: unit widths, so a bind map
    /// never divides by zero.
    pub(crate) const NONE: Self = Self {
        lanes: [[0.0, 1.0]; LANE_COUNT],
        span: [0.0, 1.0],
    };
}

/// The parts as a build reads them.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Parts {
    pub(crate) note: [ImageRef; LANE_COUNT],
    pub(crate) head: [ImageRef; LANE_COUNT],
    pub(crate) tail: [ImageRef; LANE_COUNT],
    pub(crate) body_on: [ImageRef; LANE_COUNT],
    pub(crate) body_off: [ImageRef; LANE_COUNT],
    pub(crate) mine: [ImageRef; LANE_COUNT],
    pub(crate) line: Option<ImageRef>,
    pub(crate) hcn_head: [ImageRef; LANE_COUNT],
    pub(crate) hcn_tail: [ImageRef; LANE_COUNT],
    pub(crate) hcn_held: [ImageRef; LANE_COUNT],
    pub(crate) hcn_inactive: [ImageRef; LANE_COUNT],
    pub(crate) hcn_reactive: [ImageRef; LANE_COUNT],
    pub(crate) hcn_damage: [ImageRef; LANE_COUNT],
}

/// Loaded lanes.
#[derive(Clone, Debug)]
pub(crate) struct Lanes {
    /// `(x, w)` per lane, as authored.
    lanes: [[i64; 2]; LANE_COUNT],
    /// The span's left and right edges, and the key block's.
    span: [i64; 2],
    keys: [i64; 2],
    scratch: Side,
    style: LaneStyle,
    /// Each lane's rank by [`Lane::index`] under a timeline order; `None`
    /// paints lane by lane.
    timeline: Option<[u8; LANE_COUNT]>,
    top: i32,
    line: i32,
    bottom: i32,
    note_h: f32,
    mine_h: f32,
    line_h: f32,
    parts: Parts,
    pub(crate) bar_groups: Box<[BarGroup]>,
}

impl Lanes {
    /// Lanes from a checked definition, with its parts and its groups'
    /// images and timer slots resolved; the groups' tracks and programs
    /// move.
    pub(crate) fn new(
        def: LanesDef,
        image: impl Fn(u32) -> ImageRef,
        slot: impl Fn(TimerRef) -> usize,
    ) -> Self {
        let lanes = def.lanes.map(|[x, w]| [i64::from(x), i64::from(w)]);
        let edges = |l: &[[i64; 2]]| {
            l.iter().fold([i64::MAX, i64::MIN], |[a, b], &[x, w]| {
                [a.min(x), b.max(x + w)]
            })
        };
        let keys = lanes.get(1..).map_or([0, 0], edges);
        let p = &def.parts;
        let h = p.hcn.unwrap_or_else(|| HcnParts::of(p));
        Self {
            lanes,
            span: edges(&lanes),
            keys,
            scratch: def.scratch,
            style: def.style,
            timeline: match def.note_order {
                NoteOrder::LaneMajor => None,
                order @ NoteOrder::Timeline { .. } => order.ranks(),
            },
            top: def.top,
            line: def.line,
            bottom: def.bottom,
            note_h: f32::from(def.note_h),
            mine_h: f32::from(def.mine_h),
            line_h: f32::from(def.line_h),
            parts: Parts {
                note: p.note.map(&image),
                head: p.head.map(&image),
                tail: p.tail.map(&image),
                body_on: p.body_on.map(&image),
                body_off: p.body_off.map(&image),
                mine: p.mine.map(&image),
                line: p.line.map(&image),
                hcn_head: h.head.map(&image),
                hcn_tail: h.tail.map(&image),
                hcn_held: h.held.map(&image),
                hcn_inactive: h.inactive.map(&image),
                hcn_reactive: h.reactive.map(&image),
                hcn_damage: h.damage.map(&image),
            },
            bar_groups: def
                .bar_groups
                .into_iter()
                .map(|g| BarGroup {
                    image: image(g.image),
                    track: g.track,
                    slot: slot(g.timer),
                    visible: g.visible,
                    blend: g.blend,
                    pivot: g.place.pivot.fractions(),
                    bind: g.place.bind,
                    native: g.place.native,
                    follow: g.place.follow,
                })
                .collect(),
        }
    }

    /// The widget's own rect: the span from the top to the bottom, as
    /// `[x0, y0, x1, y1]`.
    pub(crate) fn rect(&self) -> [i64; 4] {
        let [s0, s1] = self.span;
        [s0, i64::from(self.top), s1, i64::from(self.bottom)]
    }

    /// The authored geometry.
    #[expect(clippy::cast_precision_loss, reason = "within ±2^21, exact in f64")]
    pub(crate) fn authored(&self) -> Geometry {
        let [s0, s1] = self.span;
        Geometry {
            lanes: self.lanes.map(|[x, w]| [x as f64, w as f64]),
            span: [s0 as f64, (s1 - s0) as f64],
        }
    }

    /// The geometry with the scratch lane on `scratch` and every lane
    /// scaled to `pct` % about the span's point at `fx_halves` halves of
    /// its width.
    ///
    /// On the other side, the scratch lane is mirrored in the span and the
    /// key block moves whole to the other end, keeping each key's offset
    /// in it. Coordinates are within ±2^20 and `pct` at most 200, so the
    /// integer steps are exact and `f64` rounds only the division by 100.
    pub(crate) fn geometry(&self, scratch: Side, pct: u16, fx_halves: u8) -> Geometry {
        let [s0, s1] = self.span;
        let [k0, k1] = self.keys;
        let mirrored = scratch != self.scratch;
        let mut lanes = self.lanes;
        if mirrored {
            for (i, lane) in lanes.iter_mut().enumerate() {
                let [x, w] = *lane;
                lane[0] = if i == 0 {
                    s0 + s1 - x - w
                } else {
                    s0 + s1 - k1 + (x - k0)
                };
            }
        }
        // Twice the scaling point, an integer.
        let q2 = 2 * s0 + i64::from(fx_halves) * (s1 - s0);
        let k = f64::from(pct);
        // `x' = Q + (x − Q)·k/100`, as `(2x − 2Q)·k / 200 + Q`.
        #[expect(clippy::cast_precision_loss, reason = "within ±2^30, exact in f64")]
        let map = |x: i64| ((2 * x - q2) as f64 * k / 200.0) + q2 as f64 / 2.0;
        #[expect(clippy::cast_precision_loss, reason = "within ±2^21, exact in f64")]
        let width = |w: i64| w as f64 * k / 100.0;
        let lanes = lanes.map(|[x, w]| [map(x), width(w)]);
        let (a, b) = (map(s0), map(s1));
        Geometry {
            lanes,
            span: [a, b - a],
        }
    }
}

/// What the lanes draw from this frame.
pub(crate) struct Draw<'a> {
    /// The attempt whose notes and bar lines the lanes draw, with the
    /// frame's note facts; `None` draws the judgment line alone (the
    /// loading state's chart-free lanes).
    pub(crate) play: Option<(&'a Play, &'a NoteFacts)>,
    /// The timers' starts, which the parts' cycles and the bar groups read.
    pub(crate) starts: Starts<'a>,
    /// The frame's fields and timers, which the bar groups' visibilities
    /// read.
    pub(crate) state: &'a State<'a>,
    /// The frame's clock, which image cycles age on.
    pub(crate) now: TimeUs,
    /// The display clock, which positions follow.
    pub(crate) display: TimeUs,
    pub(crate) view: LaneView,
    /// The frame's geometry, computed once for every element.
    pub(crate) frame: &'a LaneFrameGeometry,
    /// Whether evaluation is complete: a section attempt rings out
    /// without notes.
    pub(crate) complete: bool,
    pub(crate) geometry: &'a Geometry,
    /// The regions' placement, whose bind maps the bar groups read.
    pub(crate) placement: &'a Placement,
    pub(crate) affine: Affine,
    pub(crate) color: [f32; 4],
    pub(crate) key: RunKey,
    pub(crate) uvs: &'a UvTable,
    /// Target pixels per canvas pixel.
    pub(crate) scale: f32,
}

/// A part as one frame draws it: its current frame (`None` draws nothing
/// but still spends its quad) and its filter.
#[derive(Clone, Copy)]
struct Shown {
    frame: Option<FrameUv>,
    filter: Filter,
}

impl Draw<'_> {
    /// `part`'s frame this frame.
    fn shown(&self, part: &ImageRef) -> Shown {
        Shown {
            frame: part.frame(self.starts, self.now, self.uvs),
            filter: part.filter,
        }
    }
}

/// The quads drawn so far and the budgets they draw on.
struct Pen<'a, 'b> {
    d: &'b Draw<'a>,
    out: &'b mut QuadBatch,
    top: f32,
    bottom: f32,
    visits: u32,
    quads: u32,
    /// Whether a budget ran out or the batch filled: nothing more is
    /// visited.
    stopped: bool,
}

/// A part's rect, cut to `[top, bottom]`, and the share of its height cut
/// from each end.
struct Cut {
    rect: [f32; 4],
    /// The kept part as fractions of the uncut height, when cut.
    from: Option<f32>,
    to: Option<f32>,
}

/// `[y0, y0 + h)` cut to `[top, bottom]`, with `SimpleSkin`'s `clip`.
fn cut(x: f32, w: f32, y0: f32, y1: f32, top: f32, bottom: f32) -> Option<Cut> {
    let (c0, c1) = (y0.max(top), y1.min(bottom));
    if c1 <= c0 {
        return None;
    }
    let h = y1 - y0;
    Some(Cut {
        rect: [x, c0, w, c1 - c0],
        from: (y0 < top).then(|| (c0 - y0) / h),
        to: (y1 > bottom).then(|| (c1 - y0) / h),
    })
}

impl<'a, 'b> Pen<'a, 'b> {
    /// A pen over the frame's lanes, cut to their top and bottom
    /// (coordinates within ±2^20 are exact in `f32`), nothing spent.
    fn new(d: &'b Draw<'a>, out: &'b mut QuadBatch) -> Self {
        Self {
            d,
            out,
            top: f32_of(d.frame.top),
            bottom: f32_of(d.frame.bottom),
            visits: 0,
            quads: 0,
            stopped: false,
        }
    }

    /// Charges one candidate; `false` once the visits are spent.
    fn visit(&mut self) -> bool {
        if self.stopped {
            return false;
        }
        if self.visits == LANE_VISITS {
            self.stop();
            return false;
        }
        self.visits += 1;
        true
    }

    /// Stops the frame's lanes with one drop.
    fn stop(&mut self) {
        self.stopped = true;
        self.out.count_drop();
    }

    /// Charges one quad and pushes it with `push`; `false` once the quads
    /// are spent or the batch is full.
    fn charged(&mut self, push: impl FnOnce(&mut Self) -> bool) -> bool {
        if self.stopped {
            return false;
        }
        if self.quads == LANE_QUADS {
            self.stop();
            return false;
        }
        self.quads += 1;
        if !push(self) {
            self.stopped = true;
            return false;
        }
        true
    }

    /// Pushes a note quad; `false` once the quads are spent or the batch
    /// is full.
    fn counted(&mut self, part: Shown, cut: &Cut) -> bool {
        self.charged(|pen| pen.push(part, cut))
    }

    /// Pushes a bar's quad with `key`; `false` once the quads are spent or
    /// the batch is full.
    fn bar(&mut self, key: RunKey, quad: Quad) -> bool {
        self.charged(|pen| pen.out.push(key, quad))
    }

    /// A cap of height `h` centred at `y`, cut to the lanes.
    fn cap(&mut self, part: Shown, x: f32, w: f32, y: f32, h: f32) -> bool {
        self.span(part, x, w, y - h / 2.0, y + h / 2.0)
    }

    /// `part` over `[y0, y1)`, cut to the lanes.
    fn span(&mut self, part: Shown, x: f32, w: f32, y0: f32, y1: f32) -> bool {
        match cut(x, w, y0, y1, self.top, self.bottom) {
            Some(c) => self.counted(part, &c),
            None => true,
        }
    }

    /// Pushes `part` over the cut rect, its uv cut alike, transformed;
    /// `false` when the batch refused it.
    fn push(&mut self, part: Shown, cut: &Cut) -> bool {
        let d = self.d;
        let Some(f) = part.frame else {
            return true;
        };
        let [u0, v0, u1, v1] = f.uv;
        let along = |t: f32| v0 + (v1 - v0) * t;
        let uv = [u0, cut.from.map_or(v0, along), u1, cut.to.map_or(v1, along)];
        let rect = d.affine.rect(cut.rect);
        self.out.push(
            d.key,
            Quad {
                rect,
                uv,
                color: d.color,
                pivot: [rect[0], rect[1]],
                angle: 0.0,
                layer: f.layer,
                filter: part.filter,
            },
        )
    }
}

/// The lanes' logical geometry for one frame, in reference pixels, y
/// down: computed once per build from the frame's [`LaneView`], before
/// any element draws, and read by the lanes and by every element that
/// follows the covers ([`Follow`](crate::Follow)) or paints one
/// ([`CoverMotion`](crate::CoverMotion)). It depends on the amounts only,
/// never on which parts or paints exist or are drawn.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct LaneFrameGeometry {
    /// How far the lift raises the line.
    pub(crate) lift_px: f64,
    /// SUDDEN+'s share: how far what follows it moves down.
    pub(crate) cover_px: f64,
    /// How far the hidden cover rises by its own share, above the lift.
    pub(crate) hidden_px: f64,
    /// Whether HIDDEN+ is on: a hidden-cover follower draws only then
    /// ([`Follow::hides`](crate::Follow)).
    pub(crate) hidden_on: bool,
    /// The raised judgment line.
    pub(crate) line_y: f64,
    /// The original lane's length, which the gain scales.
    pub(crate) len: f64,
    /// The scroll's length: from the uncovered top to the line; exactly 0
    /// only when LIFT or the lane cover is at 1 000 ‰.
    pub(crate) span: f64,
    /// The lanes' top and bottom, where notes are cut.
    pub(crate) top: f64,
    pub(crate) bottom: f64,
}

impl Lanes {
    /// Draws the lanes into `out`: the bar groups, with `scratch` when
    /// they have any, the judgment line and every lane's notes; without a
    /// play or a gain, the judgment line alone at the frame's line.
    /// Allocates nothing.
    pub(crate) fn draw(&self, d: &Draw<'_>, scratch: Option<&mut BarScratch>, out: &mut QuadBatch) {
        let g = d.frame;
        let (Some((play, facts)), Some(gain)) = (d.play, d.view.gain) else {
            self.line(&mut Pen::new(d, out), f32_of(g.line_y));
            return;
        };
        let Some(notes) = play.notes() else {
            return;
        };
        let mut pen = Pen::new(d, out);
        // With no scroll left (LIFT or the cover at 1 000 ‰) nothing is
        // scaled or visited: both styles draw only the line, where the
        // source would draw every future tap and mine (docs/stage3.md R6).
        if g.span <= 0.0 {
            self.line(&mut pen, f32_of(g.line_y));
            return;
        }
        // The frame's one sample of the playhead, taken when the play was
        // filled for this build at the same display time.
        let scale = Scale::from_gain(play.lane_position(), gain, g.len, g.line_y);
        let ringing_out = d.complete && notes.section.is_some();
        if let Some(scratch) = scratch {
            self.bars(&mut pen, notes, &scale, scratch);
        }
        match self.style {
            LaneStyle::Simple => self.simple(&mut pen, play, notes, facts, &scale, ringing_out),
            LaneStyle::Source(s) => self.source(&mut pen, play, notes, &scale, s, ringing_out),
        }
    }

    /// The judgment line, centred on the raised line `line`.
    fn line(&self, pen: &mut Pen<'_, '_>, line: f32) {
        let d = pen.d;
        if let Some(part) = self.parts.line.map(|p| d.shown(&p)) {
            let [sx, sw] = d.geometry.span.map(f32_of);
            pen.push(
                part,
                &Cut {
                    rect: [sx, line - self.line_h / 2.0, sw, self.line_h],
                    from: None,
                    to: None,
                },
            );
        }
    }

    /// The bar groups at every bar line: each group sampled once and its
    /// window found, then the candidates in chart order, a bar's groups
    /// in group order, each spending a visit and each drawn one a quad of
    /// the pen's budgets.
    fn bars(&self, pen: &mut Pen<'_, '_>, notes: &Notes, scale: &Scale, scratch: &mut BarScratch) {
        let d = pen.d;
        let [b0, b1] = [d.frame.top, d.frame.bottom].map(|y| d.affine.point([0.0, f32_of(y)])[1]);
        let field = Field {
            bars: &notes.bars,
            scale,
            band: [b0.min(b1), b0.max(b1)],
        };
        for (i, g) in self.bar_groups.iter().enumerate() {
            scratch.set(i, self.template(d, g), &field);
        }
        scratch.walk(&field, |c| {
            if !pen.visit() {
                return false;
            }
            let Some(quad) = c.quad else {
                return true;
            };
            let blend = self
                .bar_groups
                .get(c.group)
                .map_or(d.key.blend, |g| g.blend);
            let key = RunKey {
                blend,
                clip: d.key.clip,
            };
            pen.bar(key, quad)
        });
    }

    /// Group `g`'s template this frame, on the frame's clock: none while
    /// its timer is off, it is hidden, it follows HIDDEN+ while HIDDEN+ is
    /// off, its track does not draw, its image shows no frame or its quad,
    /// natively sized, has no area.
    fn template(&self, d: &Draw<'_>, g: &BarGroup) -> Option<Template> {
        if g.follow.hides(Some(d.frame)) {
            return None;
        }
        let (_, s) = sample(
            d.starts,
            d.now,
            d.state,
            g.slot,
            g.visible.as_ref(),
            &g.track,
        )?;
        let frame = g.image.frame(d.starts, d.now, d.uvs)?;
        let [x, y, w, h] = s.rect;
        let t = Template {
            brush: Brush {
                key: RunKey {
                    blend: g.blend,
                    clip: d.key.clip,
                },
                affine: d.affine,
                map: d.placement.bind(g.bind),
                pivot: g.pivot,
                angle: radians(s.angle),
                color: tint(s.color, d.color),
                native: g.native,
                scale: d.scale,
            },
            x,
            w,
            h,
            base: f64::from(y) + g.follow.dy(Some(d.frame)),
            frame,
            filter: g.image.filter,
        };
        let [.., qw, qh] = t.quad(0.0).rect;
        (qw != 0.0 && qh != 0.0).then_some(t)
    }

    /// The frame's geometry for `view`, each amount at most 1 000 ‰: the
    /// lift takes its share of the lane, the cover its share of what the
    /// lift leaves, and the notes scroll over what both leave, which may
    /// be nothing (`play/LaneRenderer.java:198-213, 322-333`); the hidden
    /// cover takes its share of what the lift leaves, over the notes
    /// (`:335-345`). The source style's lane is its region's height, the
    /// simple style's the length from the top to the line. Edges keep
    /// their fractions; only drawing converts them to `f32`. `hidden_on`
    /// is whether HIDDEN+ is on.
    pub(crate) fn frame_geometry(&self, view: LaneView, hidden_on: bool) -> LaneFrameGeometry {
        let (lift, cover, hidden) = (
            view.lift.min(1_000),
            view.cover.min(1_000),
            view.hidden.min(1_000),
        );
        let (len, line, bottom) = match self.style {
            LaneStyle::Simple => (
                f64::from(self.line - self.top),
                f64::from(self.line),
                f64::from(self.bottom),
            ),
            LaneStyle::Source(s) => (
                f64::from(s.height),
                f64::from(s.bottom),
                f64::from(s.bottom),
            ),
        };
        let left = len * f64::from(1_000 - lift) / 1_000.0;
        let span = left * f64::from(1_000 - cover) / 1_000.0;
        let lift_px = len - left;
        LaneFrameGeometry {
            lift_px,
            cover_px: left - span,
            hidden_px: left * f64::from(hidden) / 1_000.0,
            hidden_on,
            line_y: line - lift_px,
            len,
            span,
            top: f64::from(self.top),
            bottom,
        }
    }

    /// The simple skin's judgment line and notes, over some scroll.
    fn simple(
        &self,
        pen: &mut Pen<'_, '_>,
        play: &Play,
        notes: &Notes,
        facts: &NoteFacts,
        scale: &Scale,
        ringing_out: bool,
    ) {
        let pad = self.note_h.max(self.mine_h) / 2.0;
        let window = scale.positions(
            f32_of(f64::from(self.bottom) - scale.line_y) + pad,
            f32_of(scale.line_y - f64::from(self.top)) + pad,
        );
        self.line(pen, f32_of(scale.line_y));
        if ringing_out {
            return;
        }
        self.walk(pen, notes, window, |pen, l, i, n| {
            self.simple_note(pen, play, facts, scale, l, i, n)
        });
    }

    /// Note `i` of lane `l` as the simple skin draws it; `false` once the
    /// frame's lanes stop. A judged tap and a hit mine are gone, by the
    /// frame's note facts.
    #[expect(
        clippy::too_many_arguments,
        reason = "the frame's facts and scale beside the note"
    )]
    fn simple_note(
        &self,
        pen: &mut Pen<'_, '_>,
        play: &Play,
        facts: &NoteFacts,
        scale: &Scale,
        l: &LaneOf<'_>,
        i: usize,
        n: &Note,
    ) -> bool {
        let d = pen.d;
        let Some(notes) = play.notes() else {
            return true;
        };
        if !matches!(n.kind, NoteKind::Long { .. }) && facts.is_done(l.lane, i) {
            return true;
        }
        let (x, w, line) = (l.x, l.w, f32_of(scale.line_y));
        let head = scale.y(n.pos);
        match n.kind {
            // A mine leaves at its time, hit or not.
            NoteKind::Mine { .. } if n.time < d.display => true,
            NoteKind::Mine { .. } => pen.cap(l.mine, x, w, head, self.mine_h),
            _ if !is_target(notes.section, n.time, n.end()) => true,
            NoteKind::Tap => pen.cap(l.note, x, w, head, self.note_h),
            NoteKind::Long { end_pos, .. } => {
                // Judged or not, a long note is drawn until its end passes
                // the line, and once its head's time has passed the head
                // stays on the line.
                if end_pos < scale.at_line {
                    return true;
                }
                let tail = scale.y(end_pos);
                let head = head.min(line);
                let body = l.body(d, play, i);
                pen.span(body, x, w, tail, head)
                    && pen.cap(l.tail, x, w, tail, self.note_h)
                    && pen.cap(l.head, x, w, head, self.note_h)
            }
        }
    }

    /// The source player's judgment line and notes ([`SourceLanes`]), over
    /// some scroll.
    fn source(
        &self,
        pen: &mut Pen<'_, '_>,
        play: &Play,
        notes: &Notes,
        scale: &Scale,
        s: SourceLanes,
        ringing_out: bool,
    ) {
        self.line(pen, f32_of(scale.line_y));
        // A note's lower edge sits `offset_y` above its position's y; the
        // tallest lane's note pads every lane's window, which can only
        // visit more candidates, each drawn at its own height.
        let pad = s.note_h.iter().copied().fold(0.0_f32, f32::max);
        let window = scale.positions(
            f32_of(f64::from(s.bottom) - scale.line_y) + s.offset_y + pad,
            f32_of(scale.line_y - f64::from(self.top)) + pad,
        );
        if ringing_out {
            return;
        }
        self.walk(pen, notes, window, |pen, l, i, n| {
            self.source_note(pen, play, scale, s.offset_y, l, i, n)
        });
    }

    /// Note `i` of lane `l` as the source player draws it; `false` once
    /// the frame's lanes stop.
    // Not a source copy: the reason names an argument, the skin's offset.
    #[expect(
        clippy::too_many_arguments,
        reason = "the frame's scale and the source's offset beside the note"
    )]
    fn source_note(
        &self,
        pen: &mut Pen<'_, '_>,
        play: &Play,
        scale: &Scale,
        offset_y: f32,
        l: &LaneOf<'_>,
        i: usize,
        n: &Note,
    ) -> bool {
        let d = pen.d;
        let Some(notes) = play.notes() else {
            return true;
        };
        if !is_target(notes.section, n.time, n.end()) {
            return true;
        }
        let (x, w, oy, nh) = (l.x, l.w, offset_y, l.note_h);
        match n.kind {
            // Judged or not, until its time passes.
            NoteKind::Tap | NoteKind::Mine { .. } => {
                if n.time < d.display {
                    return true;
                }
                let y = scale.y(n.pos);
                let part = if n.kind == NoteKind::Tap {
                    l.note
                } else {
                    l.mine
                };
                pen.span(part, x, w, y - oy - nh, y - oy)
            }
            NoteKind::Long { end, end_pos, .. } => {
                // Until its end's time passes and while its end is ahead of
                // its head, which stays on the line once passed.
                let head_pos = n.pos.max(scale.at_line);
                if d.display >= end || end_pos <= head_pos {
                    return true;
                }
                let (head, tail) = (scale.y(head_pos) - oy, scale.y(end_pos) - oy);
                let body = l.body(d, play, i);
                pen.span(body, x, w, tail, head - nh)
                    && (!play.separate_end_judgment() || pen.span(l.tail, x, w, tail - nh, tail))
                    && pen.span(l.head, x, w, head - nh, head)
            }
        }
    }

    /// Every lane's notes meeting `[from, to]`, up to the lane's section
    /// end: from the first whose end is at or past `from` (positions never
    /// decrease along a lane, `Chart::validate`, so they are one run)
    /// while their position is at most `to`: lane by lane, or under a timeline
    /// order merged by their heads' timeline rows, then lane rank and index
    /// in the lane, the least first. Rows are exact identities: heads whose
    /// distinct source positions floor to one µs and one position keep
    /// their positions' order. Each candidate is charged a visit before
    /// `emit` draws it or skips it; `false` from `emit` stops the frame's
    /// lanes. At most eight cursors live on the stack; each choice scans
    /// them once.
    fn walk<'n>(
        &'n self,
        pen: &mut Pen<'_, '_>,
        notes: &'n Notes,
        (from, to): (Position, Position),
        mut emit: impl FnMut(&mut Pen<'_, '_>, &LaneOf<'n>, usize, &'n Note) -> bool,
    ) {
        let d = pen.d;
        let cursor = |lane: Lane| {
            let lane = LaneOf::new(self, d, notes, lane)?;
            let next = lane
                .list
                .partition_point(|n| n.end_pos() < from)
                .max(lane.lo);
            Some(LaneCursor { lane, next })
        };
        let Some(ranks) = self.timeline else {
            for lane in Lane::all() {
                let Some(mut c) = cursor(lane) else {
                    continue;
                };
                while let Some((i, n)) = c.take(to) {
                    if !pen.visit() || !emit(pen, &c.lane, i, n) {
                        return;
                    }
                }
            }
            return;
        };
        let mut cursors: [Option<LaneCursor<'n>>; LANE_COUNT] =
            std::array::from_fn(|l| u8::try_from(l).ok().and_then(Lane::new).and_then(cursor));
        // Each cursor's next head as its ordering key, refreshed when the
        // cursor moves.
        type Key = (TimelineId, u8, usize);
        let key = |c: &Option<LaneCursor<'n>>, rank: u8| -> Option<Key> {
            let c = c.as_ref()?;
            let n = c.peek(to)?;
            Some((n.anchors.head, rank, c.next))
        };
        let mut heads: [Option<Key>; LANE_COUNT] =
            std::array::from_fn(|k| key(cursors.get(k)?, *ranks.get(k)?));
        loop {
            let mut best: Option<(usize, Key)> = None;
            for (k, head) in heads.iter().enumerate() {
                if let &Some(h) = head
                    && best.is_none_or(|(_, b)| h < b)
                {
                    best = Some((k, h));
                }
            }
            let Some((k, (.., rank, _))) = best else {
                return;
            };
            let (Some(slot), Some(head)) = (cursors.get_mut(k), heads.get_mut(k)) else {
                return;
            };
            let Some(c) = slot.as_mut() else {
                return;
            };
            let Some((i, n)) = c.take(to) else {
                return;
            };
            if !pen.visit() || !emit(pen, &c.lane, i, n) {
                return;
            }
            *head = key(slot, rank);
        }
    }
}

/// A lane's next candidate in a frame's walk.
struct LaneCursor<'n> {
    lane: LaneOf<'n>,
    /// The next note's index in its lane.
    next: usize,
}

impl<'n> LaneCursor<'n> {
    /// The next note, while it is before the lane's section end and its
    /// position at most `to`.
    fn peek(&self, to: Position) -> Option<&'n Note> {
        if self.next >= self.lane.hi {
            return None;
        }
        let n = self.lane.list.get(self.next)?;
        (n.pos <= to).then_some(n)
    }

    /// The next note with its index, the cursor moved past it.
    fn take(&mut self, to: Position) -> Option<(usize, &'n Note)> {
        let n = self.peek(to)?;
        let i = self.next;
        self.next = i.checked_add(1)?;
        Some((i, n))
    }
}

/// One lane's notes, geometry and parts for a frame's pass.
struct LaneOf<'n> {
    lane: Lane,
    list: &'n [Note],
    lo: usize,
    hi: usize,
    x: f32,
    w: f32,
    /// The lane's note height in the source style; the simple style's
    /// nominal note height otherwise.
    note_h: f32,
    note: Shown,
    head: Shown,
    tail: Shown,
    on: Shown,
    off: Shown,
    mine: Shown,
    reactive: &'n ImageRef,
    damage: &'n ImageRef,
}

impl<'n> LaneOf<'n> {
    /// `lane`'s, with each part's frame read once for the pass, the caps
    /// and bodies the HCN ones under HCN.
    fn new(lanes: &'n Lanes, d: &Draw<'_>, notes: &'n Notes, lane: Lane) -> Option<Self> {
        let l = lane.index();
        let (Some(list), Some(&(lo, hi)), Some(&[x, w])) = (
            notes.lanes.get(l),
            notes.range.get(l),
            d.geometry.lanes.get(l),
        ) else {
            return None;
        };
        let p = &lanes.parts;
        let hcn = d
            .play
            .is_some_and(|(play, _)| play.ln_mode() == LnMode::Hcn);
        let [head, tail, on, off] = if hcn {
            [&p.hcn_head, &p.hcn_tail, &p.hcn_held, &p.hcn_inactive]
        } else {
            [&p.head, &p.tail, &p.body_on, &p.body_off]
        };
        Some(Self {
            lane,
            list,
            lo,
            hi,
            x: f32_of(x),
            w: f32_of(w),
            note_h: match lanes.style {
                LaneStyle::Source(s) => s.note_h.get(l).copied().unwrap_or(0.0),
                LaneStyle::Simple => lanes.note_h,
            },
            note: d.shown(p.note.get(l)?),
            head: d.shown(head.get(l)?),
            tail: d.shown(tail.get(l)?),
            on: d.shown(on.get(l)?),
            off: d.shown(off.get(l)?),
            mine: d.shown(p.mine.get(l)?),
            reactive: p.hcn_reactive.get(l)?,
            damage: p.hcn_damage.get(l)?,
        })
    }

    fn body(&self, d: &Draw<'_>, play: &Play, note: usize) -> Shown {
        match play.body(self.lane, note) {
            BodyLook::Held => self.on,
            BodyLook::Inactive => self.off,
            BodyLook::Reactive => d.shown(self.reactive),
            BodyLook::Damage => d.shown(self.damage),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A timeline walk's cursors live on the stack: eight of them, fixed.
    #[test]
    fn the_cursors_are_a_fixed_stack_array() {
        let n = size_of::<[Option<LaneCursor<'static>>; LANE_COUNT]>();
        println!(
            "cursors: {n} B, {} B each",
            size_of::<LaneCursor<'static>>()
        );
        assert!(n <= 8 * 256, "{n}");
        let heads = size_of::<[Option<(TimelineId, u8, usize)>; LANE_COUNT]>();
        println!("heads: {heads} B");
        println!("loaded lanes: {} B", size_of::<Lanes>());
    }
}
