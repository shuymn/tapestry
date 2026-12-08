#![deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]

use bms_model::{Chart, LANE_COUNT, Lane, LnMode, Note, NoteKind, Position, TimeUs, TimelineId};

use super::bar::{BarGroup, BarGroupDef, BarLine, BarScratch, Field, Template};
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

pub const LANE_QUADS: u32 = 8_192;
pub const LANE_VISITS: u32 = 2 * LANE_QUADS;
pub const LANE_RESERVED: u32 = 1;

pub const AREA_COLORS: [[f32; 4]; 5] = [
    [0.0, 0.0, 1.0, 32.0 / 255.0],
    [0.0, 1.0, 0.0, 32.0 / 255.0],
    [1.0, 1.0, 0.0, 32.0 / 255.0],
    [1.0, 128.0 / 255.0, 0.0, 32.0 / 255.0],
    [1.0, 0.0, 0.0, 32.0 / 255.0],
];

pub const MARK_DIM: f32 = 0.4;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct JudgeArea {
    pub keys: [[TimeUs; 2]; 5],
    pub scratch: [[TimeUs; 2]; 5],
}

impl JudgeArea {
    #[must_use]
    pub fn of(tables: &rules::PerLaneClass<rules::LaneTable>) -> Self {
        let class = |t: &rules::LaneTable| {
            let w = &t.windows;
            [
                [w.perfect.early, w.perfect.late],
                [w.great.early, w.great.late],
                [w.good.early, w.good.late],
                [w.bad.early, w.bad.late],
                [t.empty_poor.ahead, t.empty_poor.behind],
            ]
        };
        Self {
            keys: class(&tables.keys),
            scratch: class(&tables.scratch),
        }
    }

    #[must_use]
    pub fn of_lane(&self, lane: Lane) -> &[[TimeUs; 2]; 5] {
        if lane == Lane::SCRATCH {
            &self.scratch
        } else {
            &self.keys
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LaneAssist {
    pub judge_area: Option<JudgeArea>,
    pub mark_note: bool,
    pub bpm_guide: bool,
}

impl LaneAssist {
    pub const OFF: Self = Self {
        judge_area: None,
        mark_note: false,
        bpm_guide: false,
    };
}

/// The played chart's tempo changes (a row whose tempo differs from the
/// row before it, the first from the initial tempo) and STOPs (a segment
/// of the scroll that stands still), each list in chart order.
#[must_use]
pub fn guide_positions(chart: &Chart) -> (Vec<Position>, Vec<Position>) {
    let mut tempo = chart.timeline.meta().initial;
    let mut bpm = Vec::new();
    for p in chart.timeline.points() {
        if p.tempo != tempo {
            tempo = p.tempo;
            if bpm.last() != Some(&p.pos) {
                bpm.push(p.pos);
            }
        }
    }
    let mut stops = Vec::new();
    for s in chart.scroll.segments().iter().filter(|s| s.slope == 0) {
        if stops.last() != Some(&s.anchor) {
            stops.push(s.anchor);
        }
    }
    (bpm, stops)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    Left,
    Right,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LaneParts {
    pub note: [u32; LANE_COUNT],
    pub head: [u32; LANE_COUNT],
    pub tail: [u32; LANE_COUNT],
    pub body_on: [u32; LANE_COUNT],
    pub body_off: [u32; LANE_COUNT],
    pub mine: [u32; LANE_COUNT],
    pub line: Option<u32>,
    pub hcn: Option<HcnParts>,
    pub processed: [Option<u32>; LANE_COUNT],
    pub area: Option<u32>,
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

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum LaneStyle {
    Simple,
    Source(SourceLanes),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SourceLanes {
    pub bottom: f32,
    pub height: f32,
    pub offset_y: f32,
    pub note_h: [f32; LANE_COUNT],
}

impl SourceLanes {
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

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum NoteOrder {
    #[default]
    LaneMajor,
    Timeline {
        lanes: [u8; LANE_COUNT],
    },
}

impl NoteOrder {
    pub const SOURCE: Self = Self::Timeline {
        lanes: [1, 2, 3, 4, 5, 6, 7, 0],
    };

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
    BarGroup(usize),
    Line,
    Processed,
    Area,
}

#[derive(Clone, Debug, PartialEq)]
pub struct LanesDef {
    pub style: LaneStyle,
    pub note_order: NoteOrder,
    pub lanes: [[i32; 2]; LANE_COUNT],
    pub scratch: Side,
    pub top: i32,
    pub line: i32,
    pub bottom: i32,
    pub note_h: u16,
    pub mine_h: u16,
    pub line_h: u16,
    pub parts: LaneParts,
    pub bar_groups: Vec<BarGroupDef>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LaneView {
    pub gain: Option<Gain>,
    pub cover: u16,
    pub lift: u16,
    pub hidden: u16,
}

impl LaneView {
    pub const NONE: Self = Self {
        gain: None,
        cover: 0,
        lift: 0,
        hidden: 0,
    };
}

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
                p.processed
                    .iter()
                    .flatten()
                    .map(|&i| (LanePart::Processed, i)),
            )
            .chain(p.area.map(|i| (LanePart::Area, i)))
            .chain(
                self.bar_groups
                    .iter()
                    .enumerate()
                    .map(|(g, b)| (LanePart::BarGroup(g), b.image)),
            )
    }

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

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Geometry {
    pub(crate) lanes: [[f64; 2]; LANE_COUNT],
    pub(crate) span: [f64; 2],
}

impl Geometry {
    pub(crate) const NONE: Self = Self {
        lanes: [[0.0, 1.0]; LANE_COUNT],
        span: [0.0, 1.0],
    };
}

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
    pub(crate) processed: [Option<ImageRef>; LANE_COUNT],
    pub(crate) area: Option<ImageRef>,
}

#[derive(Clone, Debug)]
pub(crate) struct Lanes {
    lanes: [[i64; 2]; LANE_COUNT],
    span: [i64; 2],
    keys: [i64; 2],
    scratch: Side,
    style: LaneStyle,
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
                processed: p.processed.map(|i| i.map(&image)),
                area: p.area.map(&image),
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
                    line: g.line,
                })
                .collect(),
        }
    }

    pub(crate) fn rect(&self) -> [i64; 4] {
        let [s0, s1] = self.span;
        [s0, i64::from(self.top), s1, i64::from(self.bottom)]
    }

    #[expect(clippy::cast_precision_loss, reason = "within ±2^21, exact in f64")]
    pub(crate) fn authored(&self) -> Geometry {
        let [s0, s1] = self.span;
        Geometry {
            lanes: self.lanes.map(|[x, w]| [x as f64, w as f64]),
            span: [s0 as f64, (s1 - s0) as f64],
        }
    }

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
        let q2 = 2 * s0 + i64::from(fx_halves) * (s1 - s0);
        let k = f64::from(pct);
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

pub(crate) struct Draw<'a> {
    pub(crate) play: Option<(&'a Play, &'a NoteFacts)>,
    pub(crate) starts: Starts<'a>,
    pub(crate) state: &'a State<'a>,
    pub(crate) now: TimeUs,
    pub(crate) display: TimeUs,
    pub(crate) view: LaneView,
    pub(crate) frame: &'a LaneFrameGeometry,
    pub(crate) complete: bool,
    pub(crate) geometry: &'a Geometry,
    pub(crate) placement: &'a Placement,
    pub(crate) affine: Affine,
    pub(crate) color: [f32; 4],
    pub(crate) key: RunKey,
    pub(crate) uvs: &'a UvTable,
    pub(crate) scale: f32,
}

#[derive(Clone, Copy)]
struct Shown {
    frame: Option<FrameUv>,
    filter: Filter,
}

impl Draw<'_> {
    fn shown(&self, part: &ImageRef) -> Shown {
        Shown {
            frame: part.frame(self.starts, self.now, self.uvs),
            filter: part.filter,
        }
    }
}

struct Pen<'a, 'b> {
    d: &'b Draw<'a>,
    out: &'b mut QuadBatch,
    top: f32,
    bottom: f32,
    visits: u32,
    quads: u32,
    stopped: bool,
}

struct Cut {
    rect: [f32; 4],
    from: Option<f32>,
    to: Option<f32>,
}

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

    fn stop(&mut self) {
        self.stopped = true;
        self.out.count_drop();
    }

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

    fn counted(&mut self, part: Shown, cut: &Cut, color: [f32; 4]) -> bool {
        self.charged(|pen| pen.push(part, cut, color))
    }

    fn bar(&mut self, key: RunKey, quad: Quad) -> bool {
        self.charged(|pen| pen.out.push(key, quad))
    }

    fn cap(&mut self, part: Shown, x: f32, w: f32, y: f32, h: f32) -> bool {
        self.span(part, x, w, y - h / 2.0, y + h / 2.0)
    }

    fn span(&mut self, part: Shown, x: f32, w: f32, y0: f32, y1: f32) -> bool {
        self.span_in(part, x, w, [y0, y1], self.d.color)
    }

    fn span_in(
        &mut self,
        part: Shown,
        x: f32,
        w: f32,
        [y0, y1]: [f32; 2],
        color: [f32; 4],
    ) -> bool {
        match cut(x, w, y0, y1, self.top, self.bottom) {
            Some(c) => self.counted(part, &c, color),
            None => true,
        }
    }

    fn push(&mut self, part: Shown, cut: &Cut, color: [f32; 4]) -> bool {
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
                color,
                pivot: [rect[0], rect[1]],
                angle: 0.0,
                layer: f.layer,
                filter: part.filter,
            },
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct LaneFrameGeometry {
    pub(crate) lift_px: f64,
    pub(crate) cover_px: f64,
    pub(crate) hidden_px: f64,
    pub(crate) hidden_on: bool,
    pub(crate) line_y: f64,
    pub(crate) len: f64,
    pub(crate) span: f64,
    pub(crate) top: f64,
    pub(crate) bottom: f64,
}

impl Lanes {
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
        if g.span <= 0.0 {
            self.line(&mut pen, f32_of(g.line_y));
            return;
        }
        let scale = Scale::from_gain(play.lane_position(), gain, g.len, g.line_y);
        let ringing_out = d.complete && notes.section.is_some();
        if let Some(scratch) = scratch {
            self.bars(
                &mut pen,
                notes,
                &scale,
                scratch,
                play.lane_assist().bpm_guide,
            );
        }
        self.judge_area(&mut pen, play, &scale);
        match self.style {
            LaneStyle::Simple => self.simple(&mut pen, play, notes, facts, &scale, ringing_out),
            LaneStyle::Source(s) => {
                self.source(&mut pen, (play, facts), notes, &scale, s, ringing_out);
            }
        }
    }

    fn judge_area(&self, pen: &mut Pen<'_, '_>, play: &Play, scale: &Scale) {
        let d = pen.d;
        let (Some(area), Some(image)) = (play.lane_assist().judge_area, self.parts.area.as_ref())
        else {
            return;
        };
        let part = d.shown(image);
        let at = play.line_time();
        let head = play.playhead();
        for lane in Lane::all() {
            let Some(&[x, w]) = d.geometry.lanes.get(lane.index()) else {
                continue;
            };
            let bands = area.of_lane(lane).iter().zip(AREA_COLORS).rev();
            for (&[early, late], color) in bands {
                let ahead = scale.y(head.position_at(TimeUs(at.0.saturating_add(early.0))));
                let behind = scale.y(head.position_at(TimeUs(at.0.saturating_sub(late.0))));
                let span = [ahead.min(behind), ahead.max(behind)];
                if !pen.span_in(part, f32_of(x), f32_of(w), span, tint(color, d.color)) {
                    return;
                }
            }
        }
    }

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
                d.color,
            );
        }
    }

    fn bars(
        &self,
        pen: &mut Pen<'_, '_>,
        notes: &Notes,
        scale: &Scale,
        scratch: &mut BarScratch,
        guides: bool,
    ) {
        self.lines(pen, &notes.bars, BarLine::Bar, scale, scratch);
        if guides {
            self.lines(pen, &notes.bpm, BarLine::Bpm, scale, scratch);
            self.lines(pen, &notes.stops, BarLine::Stop, scale, scratch);
        }
    }

    fn lines(
        &self,
        pen: &mut Pen<'_, '_>,
        at: &[Position],
        line: BarLine,
        scale: &Scale,
        scratch: &mut BarScratch,
    ) {
        let d = pen.d;
        let [b0, b1] = [d.frame.top, d.frame.bottom].map(|y| d.affine.point([0.0, f32_of(y)])[1]);
        let field = Field {
            bars: at,
            scale,
            band: [b0.min(b1), b0.max(b1)],
        };
        for (i, g) in self.bar_groups.iter().enumerate() {
            let t = if g.line == line {
                self.template(d, g)
            } else {
                None
            };
            scratch.set(i, t, &field);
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
        let (x, w, line) = (l.x, l.w, f32_of(scale.line_y));
        let head = scale.y(n.pos);
        if !matches!(n.kind, NoteKind::Long { .. }) && facts.is_done(l.lane, i) {
            let marked = n.kind == NoteKind::Tap
                && n.time >= d.display
                && play.lane_assist().mark_note
                && is_target(notes.section, n.time, n.end());
            if !marked {
                return true;
            }
            let (part, color) = l.marked(d);
            let h = self.note_h;
            return pen.span_in(part, x, w, [head - h / 2.0, head + h / 2.0], color);
        }
        match n.kind {
            NoteKind::Mine { .. } if n.time < d.display => true,
            NoteKind::Mine { .. } => pen.cap(l.mine, x, w, head, self.mine_h),
            _ if !is_target(notes.section, n.time, n.end()) => true,
            NoteKind::Tap => pen.cap(l.note, x, w, head, self.note_h),
            NoteKind::Long { end_pos, .. } => {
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

    fn source(
        &self,
        pen: &mut Pen<'_, '_>,
        (play, facts): (&Play, &NoteFacts),
        notes: &Notes,
        scale: &Scale,
        s: SourceLanes,
        ringing_out: bool,
    ) {
        self.line(pen, f32_of(scale.line_y));
        let pad = s.note_h.iter().copied().fold(0.0_f32, f32::max);
        let window = scale.positions(
            f32_of(f64::from(s.bottom) - scale.line_y) + s.offset_y + pad,
            f32_of(scale.line_y - f64::from(self.top)) + pad,
        );
        if ringing_out {
            return;
        }
        self.walk(pen, notes, window, |pen, l, i, n| {
            self.source_note(pen, (play, facts), scale, s.offset_y, l, i, n)
        });
    }

    // Not a source copy: the reason names an argument, the skin's offset.
    #[expect(
        clippy::too_many_arguments,
        reason = "the frame's scale and the source's offset beside the note"
    )]
    fn source_note(
        &self,
        pen: &mut Pen<'_, '_>,
        (play, facts): (&Play, &NoteFacts),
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
            NoteKind::Tap | NoteKind::Mine { .. } => {
                if n.time < d.display {
                    return true;
                }
                let y = scale.y(n.pos);
                let marked = n.kind == NoteKind::Tap
                    && play.lane_assist().mark_note
                    && facts.is_done(l.lane, i);
                let (part, color) = match n.kind {
                    NoteKind::Tap if marked => l.marked(d),
                    NoteKind::Tap => (l.note, d.color),
                    _ => (l.mine, d.color),
                };
                pen.span_in(part, x, w, [y - oy - nh, y - oy], color)
            }
            NoteKind::Long { end, end_pos, .. } => {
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

struct LaneCursor<'n> {
    lane: LaneOf<'n>,
    next: usize,
}

impl<'n> LaneCursor<'n> {
    fn peek(&self, to: Position) -> Option<&'n Note> {
        if self.next >= self.lane.hi {
            return None;
        }
        let n = self.lane.list.get(self.next)?;
        (n.pos <= to).then_some(n)
    }

    fn take(&mut self, to: Position) -> Option<(usize, &'n Note)> {
        let n = self.peek(to)?;
        let i = self.next;
        self.next = i.checked_add(1)?;
        Some((i, n))
    }
}

struct LaneOf<'n> {
    lane: Lane,
    list: &'n [Note],
    lo: usize,
    hi: usize,
    x: f32,
    w: f32,
    note_h: f32,
    note: Shown,
    head: Shown,
    tail: Shown,
    on: Shown,
    off: Shown,
    mine: Shown,
    processed: Option<&'n ImageRef>,
    reactive: &'n ImageRef,
    damage: &'n ImageRef,
}

impl<'n> LaneOf<'n> {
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
            processed: p.processed.get(l)?.as_ref(),
            reactive: p.hcn_reactive.get(l)?,
            damage: p.hcn_damage.get(l)?,
        })
    }

    fn marked(&self, d: &Draw<'_>) -> (Shown, [f32; 4]) {
        match self.processed {
            Some(p) => (d.shown(p), d.color),
            None => {
                let [r, g, b, a] = d.color;
                (self.note, [r * MARK_DIM, g * MARK_DIM, b * MARK_DIM, a])
            }
        }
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
