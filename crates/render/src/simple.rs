//! The simple skin: a hard-coded 16:9 layout authored at 1920×1080 and scaled
//! by the renderer (design.md "Rendering and Skins").
//!
//! Notes and bar lines sit at their stored display positions, and the
//! attempt's [`ExactPlayhead`], prepared in `prepare`, gives the playhead at
//! the expected display time, sampled once a frame, so every note reaches
//! the judgment line at exactly its judgment µs (design.md "Rendering and
//! Skins", exact playhead). The scale comes from the frame's exact
//! original-lane gain `H`
//! ([`LaneView::gain`](skin_model::LaneView::gain)): one measure of four
//! beats takes `1 / H` of the original lane, from the lane top to the
//! unlifted judgment line, through
//! [`Gain::px_per_pos`](skin_model::Gain::px_per_pos) as the declarative
//! skins' lanes take it. Notes move through scroll positions at that
//! scale, so BPM changes speed them up or slow them down and STOPs freeze
//! them, as the chart intends, and nothing jumps while `H` holds.
//!
//! The effective covers follow the lanes widget's geometry (design.md
//! "Play Adjustments"): LIFT raises the judgment line by its share of the
//! original lane; SUDDEN+ covers its share of what the lift leaves from
//! the lane top down, and HIDDEN+ its share of it up from the raised line,
//! each a solid rectangle over the notes. With no field left (LIFT or
//! SUDDEN+ at 1 000 ‰) or no gain, only the judgment line is drawn: no
//! note and no bar line. A line of text right of the lanes shows the native
//! readouts ([`native_values`]).
//!
//! Only notes whose positions meet the visible range are visited, found per
//! lane by binary search on positions. A note judged by an effect is hidden
//! through a per-note bit set sized in `prepare`.

#![deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]

use bms_model::{Chart, LANE_COUNT, Lane, Note, NoteKind, Position, TimeUs};
use eval::{InputFacts, JudgeEvent, JudgeEventKind, NoteFacts, Section};
use game::ResultGraphs;
use rules::{GaugeValue, Judgment, LnMode};
use skin_model::{BuildError, ExactPlayhead, NativeValues, PrepareError, native_values};

use crate::atlas::{GLYPH_H, GLYPH_W, glyph_uv, solid_uv};
use crate::{
    AttemptInput, Blend, FrameInput, Gpu, LoadingFrame, PlaySkin, SkinError, Sprite, SpriteBatch,
};

/// The layout, in layout pixels of the 1920×1080 base resolution, and the
/// placement of notes in it.
pub mod layout {
    use bms_model::{Lane, Position};
    pub use skin_model::Scale;
    use skin_model::{Gain, LaneView};

    /// Base width the layout is authored at.
    pub const WIDTH: f32 = 1920.0;
    /// Base height the layout is authored at.
    pub const HEIGHT: f32 = 1080.0;
    /// Left edge of the scratch lane.
    pub const LANE_LEFT: f32 = 160.0;
    /// Width of the scratch lane.
    pub const SCRATCH_W: f32 = 96.0;
    /// Width of each key lane.
    pub const KEY_W: f32 = 64.0;
    /// Right edge of the last key lane.
    pub const LANES_RIGHT: f32 = LANE_LEFT + SCRATCH_W + 7.0 * KEY_W;
    /// Top of the lanes, where the original lane starts.
    pub const LANE_TOP: f32 = 80.0;
    /// The judgment line with no lift: the original lane's end.
    pub const JUDGE_Y: f32 = 880.0;
    /// Bottom of the lanes: a late note keeps falling below the judgment
    /// line until here, or until its miss is judged.
    pub const LANE_BOTTOM: f32 = 960.0;
    /// Height of a note; a note's position is its vertical center.
    pub const NOTE_H: f32 = 16.0;
    /// The original lane's length, which the gain scales: one measure at
    /// `H` 1.
    pub const LANE_LEN: f32 = JUDGE_Y - LANE_TOP;

    /// Left edge and width of `lane`.
    #[must_use]
    pub fn lane_x(lane: Lane) -> (f32, f32) {
        match lane.index() {
            0 => (LANE_LEFT, SCRATCH_W),
            k => (LANE_LEFT + SCRATCH_W + (k - 1) as f32 * KEY_W, KEY_W),
        }
    }

    /// Where the covers put the lane for one frame, in layout pixels: the
    /// lanes widget's geometry over the original lane [`LANE_LEN`], each
    /// amount at most 1 000 ‰.
    #[derive(Clone, Copy, Debug, PartialEq)]
    pub struct Field {
        /// The judgment line, raised by the lift's share of the lane.
        pub line_y: f64,
        /// SUDDEN+'s height from the lane top: its share of what the lift
        /// leaves.
        pub cover_px: f64,
        /// HIDDEN+'s height up from the raised line: its share of what the
        /// lift leaves.
        pub hidden_px: f64,
        /// The scroll's length, from the uncovered top to the line; exactly
        /// 0 only when LIFT or SUDDEN+ is at 1 000 ‰.
        pub span: f64,
    }

    impl Field {
        /// The field of the effective covers in `view`.
        #[must_use]
        pub fn of(view: &LaneView) -> Self {
            let (lift, cover, hidden) = (
                view.lift.min(1_000),
                view.cover.min(1_000),
                view.hidden.min(1_000),
            );
            let len = f64::from(LANE_LEN);
            let left = len * f64::from(1_000 - lift) / 1_000.0;
            let span = left * f64::from(1_000 - cover) / 1_000.0;
            Self {
                line_y: f64::from(JUDGE_Y) - (len - left),
                cover_px: left - span,
                hidden_px: left * f64::from(hidden) / 1_000.0,
                span,
            }
        }
    }

    /// The scale of a frame whose playhead stands at `at_line`, with the
    /// gain `gain` over the original lane and the judgment line at
    /// `line_y` ([`Field::line_y`]). For a fixed gain the pixels per
    /// position never change, whatever the BPM at the playhead.
    #[must_use]
    pub fn scale(at_line: Position, gain: Gain, line_y: f64) -> Scale {
        Scale::from_gain(at_line, gain, f64::from(LANE_LEN), line_y)
    }

    /// The vertical center of something at display position `pos` in a
    /// frame whose playhead stands at `at_line`, with the gain `gain` and
    /// no lift.
    #[must_use]
    pub fn note_y(pos: Position, at_line: Position, gain: Gain) -> f32 {
        scale(at_line, gain, f64::from(JUDGE_Y)).y(pos)
    }
}

use layout::{Field, LANE_BOTTOM, LANE_LEFT, LANE_TOP, LANES_RIGHT, NOTE_H, Scale};

type Rgba = [f32; 4];

const LANE_BG: Rgba = [0.04, 0.04, 0.05, 1.0];
const SCRATCH_BG: Rgba = [0.07, 0.04, 0.04, 1.0];
const SEPARATOR: Rgba = [0.18, 0.18, 0.2, 1.0];
const BAR_LINE: Rgba = [0.5, 0.5, 0.5, 1.0];
const JUDGE_LINE: Rgba = [1.0, 0.2, 0.2, 1.0];
const NOTE_WHITE: Rgba = [0.95, 0.95, 0.95, 1.0];
const NOTE_BLUE: Rgba = [0.35, 0.55, 1.0, 1.0];
const NOTE_SCRATCH: Rgba = [1.0, 0.35, 0.35, 1.0];
const MINE: Rgba = [0.6, 0.1, 0.1, 1.0];
/// A long note's body has two looks: active while it is held (a BAD head
/// included), inactive otherwise (before its head, after a miss or a
/// release), drawn darker.
const LN_BODY_ACTIVE: f32 = 0.6;
const LN_BODY_INACTIVE: f32 = 0.3;
const GAUGE_BG: Rgba = [0.12, 0.12, 0.12, 1.0];
const GAUGE_FILL: Rgba = [0.2, 0.85, 0.3, 1.0];
pub(crate) const TEXT: Rgba = [0.9, 0.9, 0.9, 1.0];
const READY_TEXT: Rgba = [1.0, 0.9, 0.4, 1.0];
const BEAM: Rgba = [0.25, 0.3, 0.55, 0.8];
const BOMB: Rgba = [1.0, 0.6, 0.15, 1.0];
/// SUDDEN+ and HIDDEN+.
const COVER: Rgba = [0.1, 0.1, 0.12, 1.0];

/// Height of a mine.
const MINE_H: f32 = 8.0;
/// Height of the judgment line.
const JUDGE_LINE_H: f32 = 6.0;
/// Height of a bar line.
const BAR_LINE_H: f32 = 2.0;
/// How long a key beam fades after its lane's release.
const BEAM_US: i64 = 100_000;
/// How long a bomb fades after a hit.
const BOMB_US: i64 = 200_000;
/// Side of a bomb at its start.
const BOMB_SIDE: f32 = 112.0;
/// How long the judgment text stays.
const JUDGMENT_US: i64 = 600_000;
/// Center of the judgment text, and its scale in layout pixels per texel.
const JUDGMENT_X: f32 = (LANE_LEFT + LANES_RIGHT) / 2.0;
const JUDGMENT_Y: f32 = 560.0;
const JUDGMENT_SCALE: f32 = 5.0;
/// Top of the combo, below the judgment text.
const COMBO_Y: f32 = 610.0;
/// The gauge bar under the lanes.
const GAUGE_Y: f32 = 1000.0;
const GAUGE_H: f32 = 24.0;
/// The score, right of the lanes.
const SCORE_X: f32 = 760.0;
const SCORE_Y: f32 = 120.0;
const SCORE_SCALE: f32 = 4.0;
const SMALL_SCALE: f32 = 3.0;
/// The native readouts' line, right of the lanes under the gauge's
/// percentage, clear of every lane column: glyphs 10×14.
const HUD_X: f32 = LANES_RIGHT + 16.0;
const HUD_Y: f32 = 1040.0;
const HUD_SCALE: f32 = 2.0;
/// The longest native line: every value at its widest is 95 bytes.
const HUD_BYTES: usize = 128;

/// One bit per note of a lane.
#[derive(Clone, Debug, Default)]
struct Bits(Vec<u64>);

impl Bits {
    fn sized(n: usize) -> Self {
        Self(vec![0; n.div_ceil(64)])
    }

    /// Sets bit `i`; an index past the lane is ignored.
    fn set(&mut self, i: usize) {
        if let Some(w) = self.0.get_mut(i / 64) {
            *w |= 1 << (i % 64);
        }
    }

    fn get(&self, i: usize) -> bool {
        self.0.get(i / 64).is_some_and(|w| w & (1 << (i % 64)) != 0)
    }
}

/// The hard-coded play screen.
#[derive(Debug)]
pub struct SimpleSkin {
    lanes: [Vec<Note>; LANE_COUNT],
    bar_lines: Vec<Position>,
    /// The prepared attempt's playhead; `None` with no attempt prepared
    /// (none yet, a chart loaded since, or a refused preparation), which
    /// draws no note and no bar line. A rearm keeps it.
    playhead: Option<ExactPlayhead>,
    /// Notes never drawn: with a practice round's section, every note
    /// that is not one of its targets. The rest are drawn by the play
    /// view's note facts ([`PlayView::notes`](game::PlayView::notes)): a
    /// judged tap and a hit mine are gone, and a long note, never hidden,
    /// is drawn until its end passes the judgment line, its body active
    /// while its lane's visual hold is on it.
    masked: [Bits; LANE_COUNT],
    /// A practice round's section, its span alone.
    section: Option<Section>,
    /// The long-note judgment mode the notes are drawn by: LN, the only
    /// mode judged (design.md "LN Judgment Modes").
    ln_mode: LnMode,
    /// Latest hit per lane, for the bomb.
    hit: [Option<TimeUs>; LANE_COUNT],
    /// Latest judgment shown, and when.
    judgment: Option<(Judgment, TimeUs)>,
}

impl Default for SimpleSkin {
    fn default() -> Self {
        Self::new()
    }
}

impl SimpleSkin {
    /// A skin with no attempt prepared: it draws the empty lanes.
    #[must_use]
    pub fn new() -> Self {
        Self {
            lanes: Default::default(),
            bar_lines: Vec::new(),
            playhead: None,
            masked: Default::default(),
            section: None,
            ln_mode: LnMode::Ln,
            hit: [None; LANE_COUNT],
            judgment: None,
        }
    }

    /// Prepares an attempt on `chart`: its playhead first
    /// ([`ExactPlayhead::prepare`], over the practice round's `section` when
    /// there is one), then the chart's notes and bar lines and a fresh play
    /// state. With a section, every note that is not one of its targets is
    /// masked, so only the targets are drawn (design.md "Mid-Chart Start
    /// and Section Repeat"); the notes keep their indices, which effects
    /// and the note facts name. The previous attempt goes first, so a refusal leaves
    /// none and the skin draws the empty lanes until the next attempt. This
    /// is all of `prepare`; the skin needs nothing from the GPU.
    ///
    /// # Errors
    ///
    /// The playhead's refusal: a chart whose presentation is invalid, or
    /// a row past the playhead's domain.
    #[expect(
        clippy::indexing_slicing,
        reason = "preparation before play: `from_fn` passes lane indices below LANE_COUNT"
    )]
    pub fn prepare_attempt(
        &mut self,
        chart: &Chart,
        section: Option<&Section>,
    ) -> Result<(), PrepareError> {
        *self = Self::new();
        let playhead = ExactPlayhead::prepare(chart, section.map(|s| (s.start, s.end)))?;
        self.playhead = Some(playhead);
        self.lanes = chart.lanes.clone();
        self.bar_lines = chart.bar_lines.clone();
        self.masked = std::array::from_fn(|l| Bits::sized(self.lanes[l].len()));
        self.section = section.map(|s| Section {
            start: s.start,
            end: s.end,
            lead_in: s.lead_in,
            initial_gauges: Vec::new(),
        });
        self.mask();
        Ok(())
    }

    /// The frame's scale: the playhead sampled once at the display time,
    /// held at chart time 0 before it
    /// ([`ExactPlayhead::lane_position`]), with the lanes' gain and the judgment line of `field`; `None` with
    /// no attempt prepared, no gain or no field left, when no note and no
    /// bar line is drawn.
    // Source: SF-029
    fn scale(&self, f: &FrameInput<'_>, field: &Field) -> Option<Scale> {
        let playhead = self.playhead.as_ref()?;
        let gain = f.lanes.gain?;
        (field.span > 0.0).then(|| {
            layout::scale(
                playhead.lane_position(f.now, f.display_offset),
                gain,
                field.line_y,
            )
        })
    }

    /// Masks every note that is not one of the practice section's
    /// targets, if there is a section.
    fn mask(&mut self) {
        let Some(section) = &self.section else {
            return;
        };
        for (notes, masked) in self.lanes.iter().zip(&mut self.masked) {
            for (i, note) in notes.iter().enumerate() {
                if !section.is_target(note) {
                    masked.set(i);
                }
            }
        }
    }

    #[expect(
        clippy::indexing_slicing,
        reason = "every index is a `Lane::index`, below LANE_COUNT, the length of the per-lane arrays"
    )]
    fn apply(&mut self, ev: &JudgeEvent) {
        match ev.kind {
            JudgeEventKind::Judged {
                lane,
                note,
                judgment,
                deviation,
                release,
                ..
            } => {
                let l = lane.index();
                let long = match self.lanes[l].get(note).map(|n| (n.time, n.kind)) {
                    Some((head, NoteKind::Long { end, .. })) => Some((head, end)),
                    Some((_, NoteKind::Tap | NoteKind::Mine { .. })) | None => None,
                };
                self.judgment = Some((judgment, ev.time));
                // A long note's completion, finished by a release or at its
                // end after a head press before it: its press already gave
                // the feedback, even when that press's `LnHeld` was
                // dropped, so its judgment adds only its text.
                let completion = long.is_some_and(|(head, end)| {
                    release.is_some()
                        || (ev.time == end
                            && deviation.is_some_and(|d| {
                                i128::from(head.0) + i128::from(d.0) < i128::from(end.0)
                            }))
                });
                if !completion {
                    self.feedback(l, judgment, ev.time);
                }
            }
            JudgeEventKind::LnHeld { lane, judgment, .. } => {
                self.judgment = Some((judgment, ev.time));
                self.feedback(lane.index(), judgment, ev.time);
            }
            JudgeEventKind::EmptyPoor { .. } => {
                self.judgment = Some((Judgment::Poor, ev.time));
            }
            JudgeEventKind::PlaySound { .. }
            | JudgeEventKind::LnHoldEnded { .. }
            | JudgeEventKind::MineHit { .. }
            | JudgeEventKind::Gauge { .. }
            | JudgeEventKind::SongEnd => {}
        }
    }

    /// A judgment's bomb on lane `l`, unless it is a POOR.
    #[expect(
        clippy::indexing_slicing,
        reason = "callers pass a `Lane::index`, below LANE_COUNT"
    )]
    fn feedback(&mut self, l: usize, judgment: Judgment, at: TimeUs) {
        if judgment != Judgment::Poor {
            self.hit[l] = Some(at);
        }
    }

    fn lanes_and_lines(out: &mut SpriteBatch) {
        for lane in Lane::all() {
            let (x, w) = layout::lane_x(lane);
            let bg = if lane == Lane::SCRATCH {
                SCRATCH_BG
            } else {
                LANE_BG
            };
            rect(
                out,
                Blend::Alpha,
                x,
                LANE_TOP,
                w,
                LANE_BOTTOM - LANE_TOP,
                bg,
            );
            rect(
                out,
                Blend::Alpha,
                x,
                LANE_TOP,
                1.0,
                LANE_BOTTOM - LANE_TOP,
                SEPARATOR,
            );
        }
        rect(
            out,
            Blend::Alpha,
            LANES_RIGHT,
            LANE_TOP,
            1.0,
            LANE_BOTTOM - LANE_TOP,
            SEPARATOR,
        );
    }

    fn bar_lines(&self, out: &mut SpriteBatch, scale: &Scale, from: Position, to: Position) {
        let start = self.bar_lines.partition_point(|&p| p < from);
        for &p in self.bar_lines.iter().skip(start).take_while(|&&p| p <= to) {
            let y = scale.y(p);
            if !cap(
                out,
                LANE_LEFT,
                LANES_RIGHT - LANE_LEFT,
                y,
                BAR_LINE_H,
                BAR_LINE,
            ) {
                return;
            }
        }
    }

    /// Every lane's notes between `from` and `to`, each by the frame's
    /// note `facts`; a visual hold reads off once its long note's end is
    /// at or before `now`, even while the facts, which follow the
    /// finalized watermark, still have it.
    fn notes(
        &self,
        out: &mut SpriteBatch,
        scale: &Scale,
        (from, to): (Position, Position),
        facts: &NoteFacts,
        now: TimeUs,
    ) {
        for lane in Lane::all() {
            let l = lane.index();
            #[expect(
                clippy::indexing_slicing,
                reason = "`l` is a `Lane::index`, below LANE_COUNT"
            )]
            let notes = &self.lanes[l];
            let (x, w) = layout::lane_x(lane);
            let color = note_color(lane);
            let held = facts.hold(lane).filter(|h| h.end > now).map(|h| h.note);
            // Positions never decrease along a lane (`Chart::validate`), so
            // the notes meeting [from, to] are one run.
            let start = notes.partition_point(|n| n.end_pos() < from);
            for (i, note) in notes.iter().enumerate().skip(start) {
                if note.pos > to {
                    break;
                }
                #[expect(
                    clippy::indexing_slicing,
                    reason = "`l` is a `Lane::index`, below LANE_COUNT"
                )]
                if self.masked[l].get(i)
                    || (!matches!(note.kind, NoteKind::Long { .. }) && facts.is_done(lane, i))
                {
                    continue;
                }
                let head = scale.y(note.pos);
                let pushed = match note.kind {
                    NoteKind::Tap => cap(out, x, w, head, NOTE_H, color),
                    NoteKind::Mine { .. } => cap(out, x, w, head, MINE_H, MINE),
                    NoteKind::Long { end_pos, .. } => {
                        // Judged or not, a long note is drawn until its end
                        // passes the judgment line, and once its head's time
                        // has passed the head stays on the line.
                        if end_pos < scale.at_line {
                            continue;
                        }
                        let tail = scale.y(end_pos);
                        let head = head.min(scale.line_y as f32);
                        let body = if body_active(self.ln_mode, held == Some(i)) {
                            shade(color, LN_BODY_ACTIVE)
                        } else {
                            shade(color, LN_BODY_INACTIVE)
                        };
                        let body_ok = match clip(tail, head) {
                            Some((y0, y1)) => rect(out, Blend::Alpha, x, y0, w, y1 - y0, body),
                            None => true,
                        };
                        body_ok
                            && cap(out, x, w, tail, NOTE_H, color)
                            && cap(out, x, w, head, NOTE_H, color)
                    }
                };
                if !pushed {
                    // Full: the rest of the frame is dropped, so the work
                    // stays bounded by the batch.
                    return;
                }
            }
        }
    }

    /// Each lane's key beam from the view's `input`, whatever effects were
    /// dropped: whole while the lane is held, notes or none, fading from
    /// its release; and its bomb from the effects.
    fn effects(&self, out: &mut SpriteBatch, input: &InputFacts, at: TimeUs, line_y: f32) {
        for lane in Lane::all() {
            let (x, w) = layout::lane_x(lane);
            let key = input.lane(lane);
            let beam = if key.held {
                Some(1.0)
            } else {
                key.released.and_then(|t| fade(at, t, BEAM_US))
            };
            if let Some(f) = beam {
                let c = [BEAM[0], BEAM[1], BEAM[2], BEAM[3] * f];
                rect(out, Blend::Add, x, LANE_TOP, w, line_y - LANE_TOP, c);
            }
            #[expect(clippy::indexing_slicing, reason = "`Lane::index` is below LANE_COUNT")]
            if let Some(f) = self.hit[lane.index()].and_then(|t| fade(at, t, BOMB_US)) {
                let side = BOMB_SIDE * (0.5 + 0.5 * f);
                let cx = x + w / 2.0;
                let c = [BOMB[0], BOMB[1], BOMB[2], f];
                rect(
                    out,
                    Blend::Add,
                    cx - side / 2.0,
                    line_y - side / 2.0,
                    side,
                    side,
                    c,
                );
            }
        }
    }

    /// The judgment line centred on `line_y`.
    fn line(out: &mut SpriteBatch, line_y: f32) {
        let w = LANES_RIGHT - LANE_LEFT;
        let y = line_y - JUDGE_LINE_H / 2.0;
        rect(out, Blend::Alpha, LANE_LEFT, y, w, JUDGE_LINE_H, JUDGE_LINE);
    }

    /// SUDDEN+ from the lane top down and HIDDEN+ up from the raised line,
    /// each a solid rectangle across the lanes over the notes; with
    /// HIDDEN+ the judgment line is drawn again over it.
    fn covers(out: &mut SpriteBatch, field: &Field) {
        let w = LANES_RIGHT - LANE_LEFT;
        if field.cover_px > 0.0 {
            rect(
                out,
                Blend::Alpha,
                LANE_LEFT,
                LANE_TOP,
                w,
                field.cover_px as f32,
                COVER,
            );
        }
        if field.hidden_px > 0.0 {
            let top = field.line_y - field.hidden_px;
            rect(
                out,
                Blend::Alpha,
                LANE_LEFT,
                top as f32,
                w,
                field.hidden_px as f32,
                COVER,
            );
            Self::line(out, field.line_y as f32);
        }
    }

    /// The native readouts in one line right of the lanes ([`hud_line`]).
    fn native_hud(out: &mut SpriteBatch, v: &NativeValues, covers: &skin_model::CoverSettings) {
        let line = hud_line(v, covers);
        text(out, HUD_X, HUD_Y, HUD_SCALE, TEXT, line.bytes());
    }

    fn hud(&self, f: &FrameInput<'_>, out: &mut SpriteBatch, at: TimeUs) {
        if let Some((j, t)) = self.judgment
            && fade(at, t, JUDGMENT_US).is_some()
        {
            let (name, color) = judgment_text(j);
            let width = text_width(name.len(), JUDGMENT_SCALE);
            text(
                out,
                JUDGMENT_X - width / 2.0,
                JUDGMENT_Y,
                JUDGMENT_SCALE,
                color,
                name,
            );
            let combo = f.view.tally.combo;
            if combo > 0 && j != Judgment::Poor {
                let mut buf = [0; 10];
                let digits = decimal(combo, &mut buf);
                let width = text_width(digits.len(), JUDGMENT_SCALE);
                text(
                    out,
                    JUDGMENT_X - width / 2.0,
                    COMBO_Y,
                    JUDGMENT_SCALE,
                    TEXT,
                    digits,
                );
            }
        }
        if f.now.0 < 0 {
            ready_text(out);
        }
        let mut buf = [0; 10];
        text(out, SCORE_X, SCORE_Y, SCORE_SCALE, TEXT, b"EX");
        let score = decimal(f.view.tally.ex_score, &mut buf);
        let x = SCORE_X + text_width(3, SCORE_SCALE);
        text(out, x, SCORE_Y, SCORE_SCALE, TEXT, score);

        let w = LANES_RIGHT - LANE_LEFT;
        rect(out, Blend::Alpha, LANE_LEFT, GAUGE_Y, w, GAUGE_H, GAUGE_BG);
        if let Some(g) = f.view.gauges.get(f.gauge) {
            let v = g.value.0.clamp(0, GaugeValue::FULL.0);
            let filled = w * (v as f32 / GaugeValue::FULL.0 as f32);
            rect(
                out,
                Blend::Alpha,
                LANE_LEFT,
                GAUGE_Y,
                filled,
                GAUGE_H,
                GAUGE_FILL,
            );
            let percent = u32::try_from(v / GaugeValue::PERCENT).unwrap_or(0);
            let digits = decimal(percent, &mut buf);
            let x = LANES_RIGHT + 16.0;
            let y = GAUGE_Y + 2.0;
            text(out, x, y, SMALL_SCALE, GAUGE_FILL, digits);
            let x = x + text_width(digits.len(), SMALL_SCALE);
            text(out, x, y, SMALL_SCALE, GAUGE_FILL, b"%");
        }
    }
}

impl PlaySkin for SimpleSkin {
    /// The attempt's playhead, the chart's notes and bar lines, the
    /// section's targets only, and fresh feedback: nothing of the preset
    /// ([`prepare_attempt`](Self::prepare_attempt)). A refusal leaves no
    /// attempt.
    fn prepare(&mut self, _gpu: &Gpu, a: &AttemptInput<'_>) -> Result<(), SkinError> {
        self.prepare_attempt(a.chart, a.section())
            .map_err(|e| SkinError {
                reason: e.to_string(),
            })
    }

    /// A chart's load prepares nothing: the previous attempt, its playhead
    /// included, is dropped, and the next attempt's preparation makes its
    /// own.
    fn load_chart(&mut self, _chart: &Chart, _section: Option<&Section>) -> Result<(), SkinError> {
        *self = Self::new();
        Ok(())
    }

    /// The lanes, the judgment line where the frame's lift puts it, its
    /// covers and the gauge's frame, whatever the frame: never refuses.
    fn build_loading(
        &mut self,
        f: &LoadingFrame<'_>,
        out: &mut SpriteBatch,
    ) -> Result<(), BuildError> {
        let field = Field::of(&f.lanes);
        Self::lanes_and_lines(out);
        Self::line(out, field.line_y as f32);
        Self::covers(out, &field);
        let w = LANES_RIGHT - LANE_LEFT;
        rect(out, Blend::Alpha, LANE_LEFT, GAUGE_Y, w, GAUGE_H, GAUGE_BG);
        Ok(())
    }

    /// What the effects built up starts over: no lane hit and no
    /// judgment shown; the chart, the section's mask and the prepared
    /// playhead stay, and the notes and the key beams follow the next
    /// frame's view.
    fn rearm(&mut self) {
        self.hit = [None; LANE_COUNT];
        self.judgment = None;
    }

    /// Refuses only a frame whose readouts are malformed
    /// ([`native_values`]), before pushing anything.
    fn build(&mut self, f: &FrameInput<'_>, out: &mut SpriteBatch) -> Result<(), BuildError> {
        let native = native_values(&f.lanes, &f.readouts)?;
        for ev in f.effects {
            self.apply(ev);
        }
        let field = Field::of(&f.lanes);
        let line_y = field.line_y as f32;
        let half = NOTE_H / 2.0;
        let range = self.scale(f, &field).map(|s| {
            let (from, to) = s.positions(LANE_BOTTOM - line_y + half, line_y - LANE_TOP + half);
            (s, from, to)
        });
        Self::lanes_and_lines(out);
        if let Some((scale, from, to)) = range {
            self.bar_lines(out, &scale, from, to);
        }
        Self::line(out, line_y);
        if let Some((scale, from, to)) = range {
            self.notes(out, &scale, (from, to), &f.view.notes, f.now);
        }
        Self::covers(out, &field);
        // Feedback ages on the frame's own clock: the display offset moves
        // notes only.
        self.hud(f, out, f.now);
        Self::native_hud(out, &native, &f.readouts.covers);
        self.effects(out, &f.view.input, f.now, line_y);
        Ok(())
    }

    /// Itself, the chart's notes and bar lines copied for the attempt, its
    /// mask bits, by their allocations, and the playhead's
    /// representatives; the playhead's timeline is the chart's.
    fn attempt_bytes(&self) -> u64 {
        let lanes: usize = self
            .lanes
            .iter()
            .map(|l| l.capacity() * size_of::<Note>())
            .sum();
        let bits: usize = self
            .masked
            .iter()
            .map(|b| b.0.capacity() * size_of::<u64>())
            .sum();
        let bytes = size_of::<Self>()
            + lanes
            + self.bar_lines.capacity() * size_of::<Position>()
            + self.playhead.as_ref().map_or(0, ExactPlayhead::heap_bytes)
            + bits;
        u64::try_from(bytes).unwrap_or(u64::MAX)
    }
}

/// The share of an effect started at `t` still shown at `at`, from 1 down,
/// or `None` once it has faded. An effect stamped after `at` shows whole.
fn fade(at: TimeUs, t: TimeUs, len: i64) -> Option<f32> {
    let age = at.0.saturating_sub(t.0).max(0);
    (age < len).then(|| 1.0 - age as f32 / len as f32)
}

/// The part of `[y0, y1)` inside the lanes, if any.
fn clip(y0: f32, y1: f32) -> Option<(f32, f32)> {
    let (y0, y1) = (y0.max(LANE_TOP), y1.min(LANE_BOTTOM));
    (y1 > y0).then_some((y0, y1))
}

/// Pushes a note-like cap of height `h` centered at `y`, clipped to the
/// lanes. Returns `false` only when the batch is full.
fn cap(out: &mut SpriteBatch, x: f32, w: f32, y: f32, h: f32, color: Rgba) -> bool {
    match clip(y - h / 2.0, y + h / 2.0) {
        Some((y0, y1)) => rect(out, Blend::Alpha, x, y0, w, y1 - y0, color),
        None => true,
    }
}

/// Pushes a solid rectangle; `false` when the batch is full.
fn rect(out: &mut SpriteBatch, blend: Blend, x: f32, y: f32, w: f32, h: f32, c: Rgba) -> bool {
    out.push(
        blend,
        Sprite {
            rect: [x, y, w, h],
            uv: solid_uv(),
            color: c,
            ..Sprite::default()
        },
    )
}

fn text_width(chars: usize, scale: f32) -> f32 {
    chars as f32 * (GLYPH_W + 1) as f32 * scale
}

pub(crate) fn text(out: &mut SpriteBatch, x: f32, y: f32, scale: f32, color: Rgba, s: &[u8]) {
    let advance = (GLYPH_W + 1) as f32 * scale;
    for (i, &c) in s.iter().enumerate() {
        if c == b' ' {
            continue;
        }
        out.push(
            Blend::Alpha,
            Sprite {
                rect: [
                    x + i as f32 * advance,
                    y,
                    GLYPH_W as f32 * scale,
                    GLYPH_H as f32 * scale,
                ],
                uv: glyph_uv(c),
                color,
                ..Sprite::default()
            },
        );
    }
}

/// Left edge and top of a text screen's first line, in layout pixels.
const SCREEN_LEFT: f32 = 80.0;
const SCREEN_TOP: f32 = 80.0;
/// Scale of a text screen's glyphs, and the distance between its lines.
const SCREEN_SCALE: f32 = 4.0;
const SCREEN_LINE: f32 = 40.0;

/// A screen of text lines in the bitmap font, top left, one line every 40
/// layout pixels (glyphs 20×28): the end screen. Characters the font does
/// not have draw as spaces, and lines below the layout are left out.
pub fn text_screen(lines: &[&str], out: &mut SpriteBatch) {
    for (i, line) in lines.iter().enumerate() {
        let y = SCREEN_TOP + i as f32 * SCREEN_LINE;
        if y >= layout::HEIGHT {
            return;
        }
        text(out, SCREEN_LEFT, y, SCREEN_SCALE, TEXT, line.as_bytes());
    }
}

/// Left edge and top of the result screen's first line, the scale of its
/// glyphs and the distance between its lines: the measurement overlay's
/// size, so 27 lines end above the graphs.
const RESULT_SCALE: f32 = 3.0;
const RESULT_LINE: f32 = 28.0;

/// The result screen's row of the first gauge cell; each row holds two,
/// the second [`RESULT_CELL_COLUMN`] columns in.
pub const RESULT_GAUGE_ROW: usize = 13;
/// The column of a gauge row's second cell.
pub const RESULT_CELL_COLUMN: usize = 39;

/// The graphs' band, in layout pixels.
const BAND_TOP: f32 = 860.0;
const BAND_BOTTOM: f32 = 1040.0;
const BAND_H: f32 = BAND_BOTTOM - BAND_TOP;
/// The gauge graph: 4 px a column from x = 80.
const GRAPH_LEFT: f32 = 80.0;
const GRAPH_COLUMN_W: f32 = 4.0;
/// The deviation histogram: 8 px a bar from x = 1280, the count before
/// the bins, the 64 bins, then the count after them.
const HISTOGRAM_LEFT: f32 = 1280.0;
const BAR_W: f32 = 8.0;
/// The scale of the histogram's labels.
const LABEL_SCALE: f32 = 2.0;
/// The side of a gauge cell's colour square.
const LEGEND_SIDE: f32 = 12.0;

const BAND_BG: Rgba = [0.07, 0.07, 0.08, 1.0];
const NO_INPUT: Rgba = [0.45, 0.45, 0.45, 0.8];
const FAILED: Rgba = [1.0, 0.25, 0.25, 1.0];
const EARLY: Rgba = [0.35, 0.6, 1.0, 1.0];
const LATE: Rgba = [1.0, 0.55, 0.25, 1.0];
const CENTER: Rgba = [0.6, 0.6, 0.6, 1.0];
/// A listed gauge's colour, by its slot.
const TRACE: [Rgba; game::SHOWN_GAUGES] = [
    [0.3, 0.85, 0.35, 1.0],
    [1.0, 0.4, 0.4, 1.0],
    [0.35, 0.6, 1.0, 1.0],
    [1.0, 0.85, 0.3, 1.0],
    [0.8, 0.45, 1.0, 1.0],
    [0.3, 0.9, 0.9, 1.0],
];
/// How much of its colour a gauge that is not emphasized keeps.
const DIM: f32 = 0.5;

/// The colour of the gauge in `slot`, dimmed unless it is emphasized.
fn trace_color(slot: usize, emphasized: bool) -> Rgba {
    let [r, g, b, a] = TRACE.get(slot).copied().unwrap_or(TEXT);
    if emphasized {
        [r, g, b, a]
    } else {
        [r * DIM, g * DIM, b * DIM, a]
    }
}

/// The result screen (design.md "Play Lifecycle"): its lines, glyphs
/// 15×21 one every 28 layout pixels from the top left, stopping above the
/// graphs; with `graphs`, a colour square left of each listed gauge's
/// cell, the gauge graph bottom left and the deviation histogram bottom
/// right ([`result_graphs`]).
pub fn result_screen(
    lines: &[impl AsRef<str>],
    graphs: Option<&ResultGraphs>,
    out: &mut SpriteBatch,
) {
    let glyph_h = GLYPH_H as f32 * RESULT_SCALE;
    for (i, line) in lines.iter().enumerate() {
        let y = SCREEN_TOP + i as f32 * RESULT_LINE;
        if y + glyph_h > BAND_TOP {
            break;
        }
        text(
            out,
            SCREEN_LEFT,
            y,
            RESULT_SCALE,
            TEXT,
            line.as_ref().as_bytes(),
        );
    }
    if let Some(g) = graphs {
        result_graphs(g, out);
    }
}

/// The graphs under a result's text: a colour square left of each listed
/// gauge's cell; the gauge graph, a column from each column's lowest to
/// its highest value, the emphasized gauge last and wider with its clear
/// or failure line, a tick where a survival gauge failed, a dim line where
/// a what-if's input ends, and nothing from the column the evaluation did
/// not reach; and the histogram of the press deviations, early bars and
/// late bars either side of 0 ms. Allocates nothing.
pub fn result_graphs(g: &ResultGraphs, out: &mut SpriteBatch) {
    let advance = (GLYPH_W + 1) as f32 * RESULT_SCALE;
    let graph_w = game::GRAPH_COLUMNS as f32 * GRAPH_COLUMN_W;
    rect(
        out,
        Blend::Alpha,
        GRAPH_LEFT,
        BAND_TOP,
        graph_w,
        BAND_H,
        BAND_BG,
    );
    let bars = game::TIMING_BINS + 2;
    rect(
        out,
        Blend::Alpha,
        HISTOGRAM_LEFT,
        BAND_TOP,
        bars as f32 * BAR_W,
        BAND_H,
        BAND_BG,
    );
    let top = g.top.0.max(1) as f32;
    let y_of = |v: GaugeValue| BAND_BOTTOM - v.0.clamp(0, g.top.0) as f32 / top * BAND_H;
    let reached = usize::from(g.reached).min(game::GRAPH_COLUMNS);
    let emphasized = g.emphasized.map(usize::from);
    for (slot, trace) in g.traces.iter().enumerate() {
        if trace.is_none() {
            continue;
        }
        let row = RESULT_GAUGE_ROW + slot / 2;
        let column = slot % 2 * RESULT_CELL_COLUMN;
        let x = SCREEN_LEFT + column as f32 * advance - LEGEND_SIDE - 3.0;
        let y = SCREEN_TOP + row as f32 * RESULT_LINE + 4.0;
        let color = trace_color(slot, true);
        rect(out, Blend::Alpha, x, y, LEGEND_SIDE, LEGEND_SIDE, color);
    }
    // The emphasized gauge last, over the others.
    let order = (0..game::SHOWN_GAUGES)
        .filter(|&s| Some(s) != emphasized)
        .chain(emphasized);
    for slot in order {
        let Some(Some(trace)) = g.traces.get(slot) else {
            continue;
        };
        let bold = Some(slot) == emphasized;
        let color = trace_color(slot, bold);
        let (w, min_h) = if bold {
            (GRAPH_COLUMN_W, 3.0)
        } else {
            (2.0, 2.0)
        };
        if bold {
            let line = match trace.mark {
                rules::GaugeKind::EndThreshold { clear } => clear,
                rules::GaugeKind::Survival { fails_below } => fails_below,
            };
            let [r, gr, b, _] = color;
            let width = reached as f32 * GRAPH_COLUMN_W;
            rect(
                out,
                Blend::Alpha,
                GRAPH_LEFT,
                y_of(line) - 0.5,
                width,
                1.0,
                [r, gr, b, 0.6],
            );
        }
        for (c, col) in trace.columns.iter().take(reached).enumerate() {
            let x = GRAPH_LEFT + c as f32 * GRAPH_COLUMN_W + (GRAPH_COLUMN_W - w) / 2.0;
            let (y0, y1) = (y_of(col.high), y_of(col.low));
            let h = (y1 - y0).max(min_h);
            rect(out, Blend::Alpha, x, y1 - h, w, h, color);
        }
        if let Some(f) = trace.failed.filter(|&f| usize::from(f) < reached) {
            let x = GRAPH_LEFT + f32::from(f) * GRAPH_COLUMN_W;
            rect(out, Blend::Alpha, x, BAND_TOP, 2.0, BAND_H, FAILED);
        }
    }
    if let Some(n) = g.no_input_from.filter(|&n| usize::from(n) < reached) {
        let x = GRAPH_LEFT + f32::from(n) * GRAPH_COLUMN_W;
        rect(out, Blend::Alpha, x, BAND_TOP, 2.0, BAND_H, NO_INPUT);
    }
    timing(&g.timing, out);
}

/// The histogram of `t`: the count before the bins, each bin, the count
/// after them, as bars up to the largest count, and the 0 ms line with
/// the labels −64, 0 and +64 under it. Without a press, only the line and
/// the labels.
fn timing(t: &game::Timing, out: &mut SpriteBatch) {
    let counts = || {
        std::iter::once(t.earlier)
            .chain(t.bins.iter().copied())
            .chain(std::iter::once(t.later))
    };
    let most = counts().max().unwrap_or(0);
    let half = game::TIMING_BINS / 2 + 1;
    if most > 0 {
        for (i, n) in counts().enumerate().filter(|&(_, n)| n > 0) {
            let h = (n as f32 / most as f32 * BAND_H).max(1.0);
            let color = if i < half { EARLY } else { LATE };
            let x = HISTOGRAM_LEFT + i as f32 * BAR_W;
            rect(
                out,
                Blend::Alpha,
                x + 1.0,
                BAND_BOTTOM - h,
                BAR_W - 2.0,
                h,
                color,
            );
        }
    }
    let center = HISTOGRAM_LEFT + half as f32 * BAR_W;
    rect(
        out,
        Blend::Alpha,
        center - 1.0,
        BAND_TOP,
        2.0,
        BAND_H,
        CENTER,
    );
    let y = BAND_BOTTOM + 6.0;
    let last = HISTOGRAM_LEFT + (game::TIMING_BINS + 1) as f32 * BAR_W;
    for (x, label) in [
        (HISTOGRAM_LEFT + BAR_W, &b"-64"[..]),
        (center, b"0"),
        (last, b"+64"),
    ] {
        let w = text_width(label.len(), LABEL_SCALE);
        text(out, x - w / 2.0, y, LABEL_SCALE, TEXT, label);
    }
}

/// "READY" where the judgment shows, during the lead-in before chart time 0
/// (design.md "Play Lifecycle").
fn ready_text(out: &mut SpriteBatch) {
    let label = b"READY";
    let x = JUDGMENT_X - text_width(label.len(), JUDGMENT_SCALE) / 2.0;
    text(out, x, JUDGMENT_Y, JUDGMENT_SCALE, READY_TEXT, label);
}

/// A line of text in a fixed buffer; what passes its end is dropped.
struct HudLine {
    buf: [u8; HUD_BYTES],
    len: usize,
}

impl HudLine {
    fn push(&mut self, s: &[u8]) {
        for &c in s {
            if let Some(b) = self.buf.get_mut(self.len) {
                *b = c;
                self.len += 1;
            }
        }
    }

    fn number(&mut self, n: u32) {
        let mut buf = [0; 10];
        self.push(decimal(n, &mut buf));
    }

    /// `n` hundredths as `units.hh`.
    fn hundredths(&mut self, n: u32) {
        self.number(n / 100);
        let h = n % 100;
        self.push(&[b'.', b'0' + (h / 10) as u8, b'0' + (h % 10) as u8]);
    }

    /// `v` while its cover is `on`, else `OFF`.
    fn cover(&mut self, name: &[u8], v: u16, on: bool) {
        self.push(b"  ");
        self.push(name);
        if on {
            self.number(u32::from(v));
        } else {
            self.push(b"OFF");
        }
    }

    fn bytes(&self) -> &[u8] {
        self.buf.get(..self.len).unwrap_or(&[])
    }
}

/// The native HUD's line: `HI-SPEED 3.20 FLOATING  GREEN 300 (TARGET 300)
/// SUDDEN+ 200  LIFT OFF  HIDDEN+ OFF` (two spaces between the groups).
/// The hi-speed is the gain in hundredths, rounded, then the mode,
/// FLOATING or CLASSIC; GREEN is the current green number, with the
/// target in Floating; each cover shows its white number while on and
/// OFF while off. An unavailable value shows `-`.
fn hud_line(v: &NativeValues, covers: &skin_model::CoverSettings) -> HudLine {
    let mut line = HudLine {
        buf: [0; HUD_BYTES],
        len: 0,
    };
    line.push(b"HI-SPEED ");
    match v.hispeed_x100 {
        Some(h) => line.hundredths(h),
        None => line.push(b"-"),
    }
    line.push(if v.floating {
        b" FLOATING".as_slice()
    } else {
        b" CLASSIC".as_slice()
    });
    line.push(b"  GREEN ");
    match v.duration {
        Some(d) => line.number(d.green),
        None => line.push(b"-"),
    }
    if let Some(g) = v.target_green {
        line.push(b" (TARGET ");
        line.number(g);
        line.push(b")");
    }
    line.cover(b"SUDDEN+ ", v.sudden_white, covers.cover_enabled);
    line.cover(b"LIFT ", v.lift_white, covers.lift_enabled);
    line.cover(b"HIDDEN+ ", v.hidden_white, covers.hidden_enabled);
    line
}

/// `n` in decimal, written at the end of `buf`.
#[expect(
    clippy::indexing_slicing,
    reason = "`i` counts down from the buffer's length, and a u32 has at most 10 digits"
)]
fn decimal(mut n: u32, buf: &mut [u8; 10]) -> &[u8] {
    let mut i = buf.len();
    loop {
        i -= 1;
        buf[i] = b'0' + (n % 10) as u8;
        n /= 10;
        if n == 0 {
            return &buf[i..];
        }
    }
}

/// Whether a long note's body is drawn active under `mode`, given whether it
/// is held: in LN mode exactly while held.
const fn body_active(mode: LnMode, held: bool) -> bool {
    match mode {
        LnMode::Ln => held,
    }
}

const fn note_color(lane: Lane) -> Rgba {
    match lane.index() {
        0 => NOTE_SCRATCH,
        k if k % 2 == 1 => NOTE_WHITE,
        _ => NOTE_BLUE,
    }
}

fn shade(c: Rgba, k: f32) -> Rgba {
    [c[0] * k, c[1] * k, c[2] * k, c[3]]
}

const fn judgment_text(j: Judgment) -> (&'static [u8], Rgba) {
    match j {
        Judgment::Perfect => (b"PERFECT", [0.6, 0.95, 1.0, 1.0]),
        Judgment::Great => (b"GREAT", [1.0, 0.85, 0.3, 1.0]),
        Judgment::Good => (b"GOOD", [0.5, 1.0, 0.5, 1.0]),
        Judgment::Bad => (b"BAD", [0.9, 0.5, 1.0, 1.0]),
        Judgment::Poor => (b"POOR", [1.0, 0.4, 0.4, 1.0]),
    }
}

#[cfg(test)]
mod tests {
    use bms_model::ChartBuilder;
    use eval::{GaugeState, NoteHold};
    use game::PlayView;

    use skin_model::{FrameReadouts, Gain, LaneView};

    use super::layout::JUDGE_Y;
    use super::*;

    const MS: i64 = 1_000;
    /// 150 BPM, in thousandths.
    const BPM: i64 = 150_000;
    /// `H` 8/3: 600 ms of 150 BPM (1.5 beats) from the lane top to the
    /// line, 533.33 px a beat.
    const LANES: LaneView = LaneView {
        gain: Gain::new(8, 3),
        ..LaneView::NONE
    };
    /// `H` 12/5: 480 px a beat, 120 px a quarter beat.
    const FAST: LaneView = LaneView {
        gain: Gain::new(12, 5),
        ..LaneView::NONE
    };

    fn lane(i: u8) -> Lane {
        Lane::new(i).unwrap()
    }

    fn view() -> PlayView {
        PlayView {
            playing: true,
            ..PlayView::blank(game::JudgeBins::boxed())
        }
    }

    /// What the evaluator's note facts become after `ev`, for tests that
    /// drive frames with effects: a judged tap or a hit mine is done, a long
    /// note's head press before its end (held, or a BAD head) takes it and
    /// starts the lane's hold, and its hold's end or its completion ends it. Drops are modelled
    /// by changing the facts without effects.
    fn follow(notes: &mut NoteFacts, chart: &Chart, ev: &JudgeEvent) {
        let end_of = |lane: Lane, note: usize| match chart.lanes[lane.index()].get(note)?.kind {
            NoteKind::Long { end, .. } => Some(end),
            NoteKind::Tap | NoteKind::Mine { .. } => None,
        };
        match ev.kind {
            JudgeEventKind::Judged {
                lane,
                note,
                deviation,
                release,
                ..
            } => {
                notes.set_done(lane, note);
                let Some(end) = end_of(lane, note) else {
                    return;
                };
                if deviation.is_some() && release.is_none() && ev.time < end {
                    notes.set_hold(
                        lane,
                        Some(NoteHold {
                            note,
                            start: ev.time,
                            end,
                        }),
                    );
                } else if notes.hold(lane).is_some_and(|h| h.note == note) {
                    // Its completion ends its hold.
                    notes.set_hold(lane, None);
                }
            }
            JudgeEventKind::LnHeld { lane, note, .. } => {
                notes.set_done(lane, note);
                if let Some(end) = end_of(lane, note) {
                    notes.set_hold(
                        lane,
                        Some(NoteHold {
                            note,
                            start: ev.time,
                            end,
                        }),
                    );
                }
            }
            JudgeEventKind::LnHoldEnded { lane, note } => {
                if notes.hold(lane).is_some_and(|h| h.note == note) {
                    notes.set_hold(lane, None);
                }
            }
            JudgeEventKind::MineHit { lane, note } => notes.set_done(lane, note),
            JudgeEventKind::EmptyPoor { .. }
            | JudgeEventKind::PlaySound { .. }
            | JudgeEventKind::Gauge { .. }
            | JudgeEventKind::SongEnd => {}
        }
    }

    /// A play view whose note facts follow `effects` on `chart`.
    fn view_of(chart: &Chart, effects: &[JudgeEvent]) -> PlayView {
        let mut notes = NoteFacts::new(chart);
        for ev in effects {
            follow(&mut notes, chart, ev);
        }
        PlayView { notes, ..view() }
    }

    fn frame<'a>(view: &'a PlayView, now: i64, effects: &'a [JudgeEvent]) -> FrameInput<'a> {
        FrameInput {
            app: skin_model::AppReadouts::LAUNCH,
            state_us: 0,
            screen_us: 0,
            now: TimeUs(now),
            display_offset: TimeUs(0),
            lanes: LANES,
            readouts: FrameReadouts::UNAVAILABLE,
            view,
            effects,
            gauge: 0,
            overlay: &[],
            target: [1920, 1080],
            turntable: 0,
        }
    }

    /// A declarative skin's frame ([`crate::skin_frame`]) carries the
    /// play view's Closing and fade-out starts as they are.
    #[test]
    fn a_skin_frame_carries_the_views_closing_and_fade_out() {
        let v = PlayView {
            closing: Some(TimeUs(2_500_000)),
            fading: Some(TimeUs(8_000_000)),
            ..view()
        };
        let f = crate::skin_frame(&frame(&v, 8_500_000, &[]));
        assert_eq!(f.closing, Some(TimeUs(2_500_000)));
        assert_eq!(f.fading, Some(TimeUs(8_000_000)));
    }

    /// The alpha sprites drawn in `lane`'s column with `color`.
    fn in_lane(batch: &SpriteBatch, lane: Lane, color: Rgba) -> Vec<[f32; 4]> {
        let (x, _) = layout::lane_x(lane);
        batch
            .blended(Blend::Alpha)
            .filter(|s| s.rect[0] == x && s.color == color)
            .map(|s| s.rect)
            .collect()
    }

    fn skin(chart: &Chart) -> SimpleSkin {
        let mut s = SimpleSkin::new();
        s.prepare_attempt(chart, None).unwrap();
        s
    }

    fn build(skin: &mut SimpleSkin, f: &FrameInput<'_>) -> SpriteBatch {
        let mut batch = SpriteBatch::with_capacity(4096);
        skin.build(f, &mut batch).unwrap();
        batch
    }

    #[test]
    fn note_on_the_line_and_at_the_top() {
        // 150 BPM over 600 ms: 1.5 beats on 800 px. A note at the line is
        // centered on y = 880; one exactly 600 ms ahead is centered on the
        // lane top (80) and shows its lower half, 80..88.
        let chart = ChartBuilder::new(BPM)
            .tap(lane(3), TimeUs(1_000 * MS))
            .build()
            .unwrap();
        let mut s = skin(&chart);
        let v = view();
        let at_line = build(&mut s, &frame(&v, 1_000 * MS, &[]));
        assert_eq!(
            in_lane(&at_line, lane(3), NOTE_WHITE),
            [[384.0, 872.0, 64.0, 16.0]]
        );
        let at_top = build(&mut s, &frame(&v, 400 * MS, &[]));
        assert_eq!(
            in_lane(&at_top, lane(3), NOTE_WHITE),
            [[384.0, 80.0, 64.0, 8.0]]
        );
        // 6 ms earlier the note sits 8 px higher (800 px / 600 ms), wholly
        // above the lane.
        let above = build(&mut s, &frame(&v, 394 * MS, &[]));
        assert_eq!(in_lane(&above, lane(3), NOTE_WHITE), Vec::<[f32; 4]>::new());
    }

    /// A long note's sprites in `lane`: active body, inactive body, caps.
    fn long_parts(batch: &SpriteBatch, l: Lane) -> [Vec<[f32; 4]>; 3] {
        let color = note_color(l);
        [
            in_lane(batch, l, shade(color, LN_BODY_ACTIVE)),
            in_lane(batch, l, shade(color, LN_BODY_INACTIVE)),
            in_lane(batch, l, color),
        ]
    }

    fn event(seq: u64, at: i64, origin: Option<i64>, kind: JudgeEventKind) -> JudgeEvent {
        JudgeEvent {
            seq,
            time: TimeUs(at),
            origin: origin.map(TimeUs),
            kind,
        }
    }

    fn ln_held(at: i64, note: usize) -> JudgeEvent {
        let kind = JudgeEventKind::LnHeld {
            lane: lane(2),
            note,
            judgment: Judgment::Great,
            deviation: TimeUs(0),
            presses: 0,
        };
        event(0, at, Some(at), kind)
    }

    fn ln_hold_ended(at: i64, note: usize) -> JudgeEvent {
        let kind = JudgeEventKind::LnHoldEnded {
            lane: lane(2),
            note,
        };
        event(1, at, Some(at), kind)
    }

    #[allow(clippy::too_many_arguments)]
    fn ln_judged(
        at: i64,
        note: usize,
        judgment: Judgment,
        deviation: Option<i64>,
        release: Option<i64>,
        origin: Option<i64>,
    ) -> JudgeEvent {
        let kind = JudgeEventKind::Judged {
            lane: lane(2),
            note,
            judgment,
            deviation: deviation.map(TimeUs),
            release: release.map(TimeUs),
            combo: 1,
            presses: 0,
        };
        event(2, at, origin, kind)
    }

    /// A long note on key 2 from 1 s to 1.3 s.
    fn long_note() -> Chart {
        ChartBuilder::new(BPM)
            .long(lane(2), TimeUs(1_000 * MS), TimeUs(1_300 * MS))
            .build()
            .unwrap()
    }

    #[test]
    fn a_long_note_stays_drawn_whatever_its_judgment_in_its_state() {
        // Displayed at 1.15 s, 800 px per 600 ms: the head 150 ms past the
        // line is pinned to it (y 880), the tail 150 ms ahead at y 680. The
        // body from 680 to 880 is active only while its head was pressed
        // and the lane stays held, whatever the judgment.
        let chart = long_note();
        let v = view();
        let caps = vec![[320.0, 672.0, 64.0, 16.0], [320.0, 872.0, 64.0, 16.0]];
        let body = vec![[320.0, 680.0, 64.0, 200.0]];
        let none = Vec::<[f32; 4]>::new();
        let cases: [(&str, Vec<JudgeEvent>, bool); 6] = [
            ("never pressed", vec![], false),
            (
                "head missed",
                vec![ln_judged(1_180 * MS, 0, Judgment::Poor, None, None, None)],
                false,
            ),
            ("held", vec![ln_held(1_000 * MS, 0)], true),
            (
                "released early",
                vec![
                    ln_held(1_000 * MS, 0),
                    ln_hold_ended(1_100 * MS, 0),
                    ln_judged(
                        1_100 * MS,
                        0,
                        Judgment::Bad,
                        Some(0),
                        Some(-200 * MS),
                        Some(1_100 * MS),
                    ),
                ],
                false,
            ),
            (
                "a BAD head decided at its press",
                vec![ln_judged(
                    850 * MS,
                    0,
                    Judgment::Bad,
                    Some(-150 * MS),
                    None,
                    Some(850 * MS),
                )],
                true,
            ),
            (
                "a BAD head released",
                vec![
                    ln_judged(
                        850 * MS,
                        0,
                        Judgment::Bad,
                        Some(-150 * MS),
                        None,
                        Some(850 * MS),
                    ),
                    ln_hold_ended(1_100 * MS, 0),
                ],
                false,
            ),
        ];
        for (name, effects, active) in cases {
            let mut s = skin(&chart);
            let v = view_of(&chart, &effects);
            let batch = build(&mut s, &frame(&v, 1_150 * MS, &effects));
            let expected = if active {
                [body.clone(), none.clone(), caps.clone()]
            } else {
                [none.clone(), body.clone(), caps.clone()]
            };
            assert_eq!(long_parts(&batch, lane(2)), expected, "{name}");
        }
        // Before its head reaches the line, the head is drawn where it is:
        // at 0.85 s the head is 150 ms ahead (y 680) and the tail 450 ms
        // (y 280).
        let mut s = skin(&chart);
        let batch = build(&mut s, &frame(&v, 850 * MS, &[]));
        assert_eq!(
            long_parts(&batch, lane(2)),
            [
                none.clone(),
                vec![[320.0, 280.0, 64.0, 400.0]],
                vec![[320.0, 272.0, 64.0, 16.0], [320.0, 672.0, 64.0, 16.0]]
            ]
        );
        // A tap still disappears when judged.
        let tap = ChartBuilder::new(BPM)
            .tap(lane(3), TimeUs(1_000 * MS))
            .build()
            .unwrap();
        let mut s = skin(&tap);
        let judged = event(
            0,
            1_000 * MS,
            Some(1_000 * MS),
            JudgeEventKind::Judged {
                lane: lane(3),
                note: 0,
                judgment: Judgment::Great,
                deviation: Some(TimeUs(0)),
                release: None,
                combo: 1,
                presses: 0,
            },
        );
        let judged_view = view_of(&tap, &[judged]);
        let batch = build(&mut s, &frame(&judged_view, 1_000 * MS, &[judged]));
        assert!(in_lane(&batch, lane(3), NOTE_WHITE).is_empty());
    }

    /// Each note's state comes from the frame's note facts, never from its
    /// effects (#83): with every effect dropped, a judged tap and a hit
    /// mine are gone and a held long note's body is active; effects that
    /// disagree with the facts, late or of another note, change nothing
    /// drawn but their feedback.
    #[test]
    fn note_state_comes_from_the_facts_not_the_effects() {
        // A tap on key 1 and a mine on key 3 at 1.1 s, key 2's long note
        // from 1 s to 1.3 s; drawn at 1.05 s, all on screen.
        let chart = ChartBuilder::new(BPM)
            .tap(lane(1), TimeUs(1_100 * MS))
            .mine(lane(3), TimeUs(1_100 * MS), 10)
            .long(lane(2), TimeUs(1_000 * MS), TimeUs(1_300 * MS))
            .build()
            .unwrap();
        let mine = |batch: &SpriteBatch| in_lane(batch, lane(3), MINE).len();
        let tap = |batch: &SpriteBatch| in_lane(batch, lane(1), note_color(lane(1))).len();
        let active = |batch: &SpriteBatch| long_parts(batch, lane(2))[0].len();
        let fresh = view_of(&chart, &[]);
        let mut s = skin(&chart);
        let batch = build(&mut s, &frame(&fresh, 1_050 * MS, &[]));
        assert_eq!((tap(&batch), mine(&batch), active(&batch)), (1, 1, 0));
        // Every effect dropped: the facts alone.
        let mut v = view_of(&chart, &[]);
        v.notes.set_done(lane(1), 0);
        v.notes.set_done(lane(3), 0);
        v.notes.set_done(lane(2), 0);
        v.notes.set_hold(
            lane(2),
            Some(NoteHold {
                note: 0,
                start: TimeUs(1_000 * MS),
                end: TimeUs(1_300 * MS),
            }),
        );
        let mut s = skin(&chart);
        let batch = build(&mut s, &frame(&v, 1_050 * MS, &[]));
        assert_eq!((tap(&batch), mine(&batch), active(&batch)), (0, 0, 1));
        // Effects the facts do not show yet, or no longer: a judged tap, a
        // mine hit and a held head arriving before the facts that decide
        // them leave the notes as the facts have them, and a late end of
        // the hold leaves the body active; each starts only its feedback.
        let early = [
            ln_held(1_000 * MS, 0),
            event(
                3,
                1_040 * MS,
                Some(1_040 * MS),
                JudgeEventKind::Judged {
                    lane: lane(1),
                    note: 0,
                    judgment: Judgment::Great,
                    deviation: Some(TimeUs(-60 * MS)),
                    release: None,
                    combo: 1,
                    presses: 0,
                },
            ),
            event(
                4,
                1_040 * MS,
                None,
                JudgeEventKind::MineHit {
                    lane: lane(3),
                    note: 0,
                },
            ),
        ];
        let mut s = skin(&chart);
        let batch = build(&mut s, &frame(&fresh, 1_050 * MS, &early));
        assert_eq!((tap(&batch), mine(&batch), active(&batch)), (1, 1, 0));
        assert!(batch.blended(Blend::Add).any(|s| s.color[..3] == BOMB[..3]));
        let late = [ln_hold_ended(1_000 * MS, 0)];
        let batch = build(&mut s, &frame(&v, 1_060 * MS, &late));
        assert_eq!((tap(&batch), mine(&batch), active(&batch)), (0, 0, 1));
        // A negative display offset moves the notes only: the hold still
        // reads off at the long note's end on the frame's own clock.
        let f = |now: i64| FrameInput {
            display_offset: TimeUs(-100 * MS),
            ..frame(&v, now, &[])
        };
        assert_eq!(active(&build(&mut s, &f(1_299 * MS))), 1);
        assert_eq!(active(&build(&mut s, &f(1_300 * MS))), 0);
    }

    #[test]
    fn a_held_long_notes_judgment_adds_its_text_but_no_second_bomb() {
        let chart = long_note();
        let mut s = skin(&chart);
        let bombs = |batch: &SpriteBatch| {
            batch
                .blended(Blend::Add)
                .filter(|s| s.color[..3] == BOMB[..3])
                .count()
        };
        let v = view_of(&chart, &[ln_held(1_000 * MS, 0)]);
        let held = build(&mut s, &frame(&v, 1_000 * MS, &[ln_held(1_000 * MS, 0)]));
        assert_eq!(bombs(&held), 1);
        assert_eq!(
            glyphs(&held, judgment_text(Judgment::Great).1),
            uvs(b"GREAT")
        );
        // Judged by its release 250 ms later: the press's bomb (200 ms) has
        // faded and no new one starts; the text shows the judgment, and the
        // note is still drawn, inactive.
        let judged = ln_judged(
            1_250 * MS,
            0,
            Judgment::Good,
            Some(0),
            Some(-50 * MS),
            Some(1_250 * MS),
        );
        let released = ln_hold_ended(1_250 * MS, 0);
        let v = view_of(&chart, &[ln_held(1_000 * MS, 0), released, judged]);
        let batch = build(&mut s, &frame(&v, 1_250 * MS, &[released, judged]));
        assert_eq!(bombs(&batch), 0);
        assert_eq!(
            glyphs(&batch, judgment_text(Judgment::Good).1),
            uvs(b"GOOD")
        );
        let [active, inactive, caps] = long_parts(&batch, lane(2));
        assert!(active.is_empty());
        assert_eq!(inactive.len(), 1);
        assert_eq!(caps.len(), 2);
        // Its `LnHeld` and `LnHoldEnded` dropped: the completion, known by
        // its release, still starts no bomb, and the hold from the facts
        // drew the body active until then.
        let mut s = skin(&chart);
        let held = view_of(&chart, &[ln_held(1_000 * MS, 0)]);
        let batch = build(&mut s, &frame(&held, 1_100 * MS, &[]));
        assert_eq!(long_parts(&batch, lane(2))[0].len(), 1);
        assert_eq!(bombs(&batch), 0);
        let batch = build(&mut s, &frame(&v, 1_250 * MS, &[judged]));
        assert_eq!(bombs(&batch), 0);
        assert_eq!(
            glyphs(&batch, judgment_text(Judgment::Good).1),
            uvs(b"GOOD")
        );
        // Held through its end, judged there: no bomb either.
        let at_end = ln_judged(1_300 * MS, 0, Judgment::Great, Some(0), None, None);
        let batch = build(&mut s, &frame(&v, 1_300 * MS, &[at_end]));
        assert_eq!(bombs(&batch), 0);
    }

    /// The long note's sprites drawn at `now` with `offset`, after `effects`.
    fn drawn(chart: &Chart, now: i64, offset: i64, effects: &[JudgeEvent]) -> usize {
        let v = view_of(chart, effects);
        let mut s = skin(chart);
        let f = FrameInput {
            display_offset: TimeUs(offset),
            ..frame(&v, now, effects)
        };
        long_parts(&build(&mut s, &f), lane(2))
            .iter()
            .map(Vec::len)
            .sum()
    }

    /// The events the evaluator emits up to logic time `to` for key 2
    /// pressed at `press` and released at `release` (µs), with the tapestry
    /// preset and one keyboard source, and the play view of its note facts
    /// then.
    fn evaluated(chart: &Chart, press: i64, release: i64, to: i64) -> (Vec<JudgeEvent>, PlayView) {
        let device = eval::DeviceProfile {
            sources: vec![eval::SourceProfile {
                input_offset: TimeUs(0),
                bindings: vec![eval::Binding {
                    control: eval::ControlId(2),
                    lane: lane(2),
                }],
                axes: Vec::new(),
            }],
        };
        let preset = rules::tapestry();
        let key = |at: i64, value: i32| eval::PhysicalInputEvent {
            received: TimeUs(at),
            source: eval::SourceId(0),
            kind: eval::InputKind::Control {
                control: eval::ControlId(2),
                value,
            },
        };
        let mut ev = eval::Evaluator::new(
            chart,
            &preset,
            &device,
            &eval::InputStart::default(),
            None,
            4,
        )
        .unwrap();
        ev.push_input(key(press, 1)).unwrap();
        ev.push_input(key(release, 0)).unwrap();
        let mut out = Vec::new();
        ev.advance_to(TimeUs(to), &mut out).unwrap();
        let notes = ev.notes().clone();
        (out, PlayView { notes, ..view() })
    }

    #[test]
    fn a_long_note_turns_inactive_at_its_logic_end_while_its_tail_still_shows() {
        // The long note from 1 s to 1.3 s, drawn with a display offset of
        // −100 ms, so its tail is still 100 ms ahead of the line when its
        // logic end passes. A GOOD-or-better head (on time) and a BAD head
        // (150 ms early), each released exactly at the end or held through
        // it (released at 1.5 s, judged by the end deadline): the body is
        // active at logic 1.29 s, and inactive from the logic end on, with
        // the tail drawn (at 1.31 s, 90 ms ahead: y 760).
        let chart = long_note();
        let end = 1_300 * MS;
        let offset = -100 * MS;
        let tail = [320.0, 752.0, 64.0, 16.0];
        for press in [1_000 * MS, 850 * MS] {
            for release in [end, 1_500 * MS] {
                for (now, active) in [(end - 10 * MS, true), (end, false), (end + 10 * MS, false)] {
                    let (effects, v) = evaluated(&chart, press, release, now);
                    let mut s = skin(&chart);
                    let f = FrameInput {
                        display_offset: TimeUs(offset),
                        ..frame(&v, now, &effects)
                    };
                    let [on, off, caps] = long_parts(&build(&mut s, &f), lane(2));
                    let case = format!("press {press}, release {release}, at {now}");
                    assert_eq!(
                        (on.len(), off.len()),
                        (usize::from(active), usize::from(!active)),
                        "{case}"
                    );
                    if now == end + 10 * MS {
                        assert_eq!(caps[0], tail, "{case}");
                    }
                }
            }
        }
    }

    /// The long notes' sprites in `l` drawn at `now`, after the events the
    /// evaluator emits up to then for key 2 pressed at `press` and released
    /// at `release`.
    fn played(chart: &Chart, l: u8, press: i64, release: i64, now: i64) -> [Vec<[f32; 4]>; 3] {
        let (effects, v) = evaluated(chart, press, release, now);
        let mut s = skin(chart);
        long_parts(&build(&mut s, &frame(&v, now, &effects)), lane(l))
    }

    #[test]
    fn a_long_note_is_drawn_until_its_end_active_only_while_held() {
        // Key 2's long note from 1 s to 2 s, and key 3's from 1.3 s to 2.3 s,
        // never pressed. Played with real evaluator events, key 2's body is
        // drawn at each check time, active or inactive, whatever its judgment.
        let chart = ChartBuilder::new(BPM)
            .long(lane(2), TimeUs(1_000 * MS), TimeUs(2_000 * MS))
            .long(lane(3), TimeUs(1_300 * MS), TimeUs(2_300 * MS))
            .build()
            .unwrap();
        let v = view();
        let end = 2_000 * MS;
        // (case, press, release, [(at, active)]), in ms.
        type Case = (&'static str, i64, i64, &'static [(i64, bool)]);
        let cases: [Case; 6] = [
            (
                "a missed head",
                2_500,
                2_550,
                &[(1_170, false), (1_200, false), (1_900, false)],
            ),
            (
                "a BAD head released before the end",
                850,
                1_400,
                &[
                    (849, false),
                    (850, true),
                    (1_399, true),
                    (1_400, false),
                    (1_900, false),
                ],
            ),
            (
                "a BAD head held through its end",
                850,
                2_500,
                &[(850, true), (1_999, true)],
            ),
            (
                "a release before the end",
                1_000,
                1_400,
                &[(1_399, true), (1_400, false), (1_900, false)],
            ),
            (
                "released at its end",
                1_000,
                2_000,
                &[(1_000, true), (1_999, true)],
            ),
            (
                "held through its end",
                1_000,
                2_500,
                &[(1_000, true), (1_999, true)],
            ),
        ];
        for (name, press, release, checks) in cases {
            let (press, release) = (press * MS, release * MS);
            for &(at, active) in checks {
                let at = at * MS;
                let [on, off, caps] = played(&chart, 2, press, release, at);
                assert_eq!(
                    (on.len(), off.len()),
                    (usize::from(active), usize::from(!active)),
                    "{name} at {at}"
                );
                assert!(!caps.is_empty(), "{name} at {at}");
                // Key 3's long note is drawn as without any effect.
                let mut s = skin(&chart);
                let plain = long_parts(&build(&mut s, &frame(&v, at, &[])), lane(3));
                assert!(!plain[1].is_empty(), "{name} at {at}");
                assert_eq!(
                    played(&chart, 3, press, release, at),
                    plain,
                    "{name} at {at}"
                );
            }
            // At its end the tail is on the line with both caps and no body;
            // once the end passes the line nothing is drawn.
            let [on, off, caps] = played(&chart, 2, press, release, end);
            assert_eq!((on.len(), off.len(), caps.len()), (0, 0, 2), "{name}");
            let past = played(&chart, 2, press, release, end + 1);
            assert_eq!(past, <[Vec<[f32; 4]>; 3]>::default(), "{name}");
        }
    }

    #[test]
    fn a_long_note_is_culled_once_its_tail_passes_below_the_line() {
        let chart = long_note();
        let end = 1_300 * MS;
        // Before the crossing: body and caps; at it, the tail on the line
        // and no body left: both caps; 1 µs after: nothing, judged or not.
        assert_eq!(drawn(&chart, end - 1, 0, &[]), 3);
        assert_eq!(drawn(&chart, end, 0, &[]), 2);
        assert_eq!(drawn(&chart, end + 1, 0, &[]), 0);
        let held = [ln_held(1_000 * MS, 0)];
        assert_eq!(drawn(&chart, end, 0, &held), 2);
        assert_eq!(drawn(&chart, end + 1, 0, &held), 0);
        // The display offset moves the crossing: 150 ms later on screen,
        // so 150 ms earlier on the frame's clock.
        let offset = 150 * MS;
        assert_eq!(drawn(&chart, end - offset, offset, &[]), 2);
        assert_eq!(drawn(&chart, end - offset + 1, offset, &[]), 0);
        // A STOP of 200 ms at the end holds the tail on the line for it.
        let stopped = ChartBuilder::new(BPM)
            .long(lane(2), TimeUs(1_000 * MS), TimeUs(end))
            .stop(TimeUs(end), TimeUs(200 * MS))
            .build()
            .unwrap();
        assert_eq!(drawn(&stopped, end - 1, 0, &[]), 3);
        assert_eq!(drawn(&stopped, end + 100 * MS, 0, &[]), 2);
        assert_eq!(drawn(&stopped, end + 200 * MS, 0, &[]), 2);
        assert_eq!(drawn(&stopped, end + 200 * MS + 1, 0, &[]), 0);
    }

    #[test]
    fn dense_notes_below_a_pixel_stay_bounded_by_the_batch() {
        // 3 000 taps 100 µs apart in each of two lanes: at 800 px per
        // 600 ms they are 0.1333 px apart, and 6 000 are visible.
        let mut b = ChartBuilder::new(BPM);
        for i in 0..3_000 {
            b = b.tap(lane(1), TimeUs(1_000 * MS + i * 100));
            b = b.tap(lane(7), TimeUs(1_000 * MS + i * 100));
        }
        let chart = b.build().unwrap();
        let mut s = skin(&chart);
        let v = view();
        let f = frame(&v, 1_000 * MS, &[]);
        let mut batch = SpriteBatch::with_capacity(4_000);
        s.build(&f, &mut batch).unwrap();
        assert!(batch.is_full());
        assert!(batch.dropped() >= 1);
        let lane1 = in_lane(&batch, lane(1), NOTE_WHITE);
        assert_eq!(lane1.len(), 3_000);
        let gap = lane1[0][1] - lane1[1][1];
        assert!((gap - 800.0 / 6_000.0).abs() < 1e-3, "gap {gap}");
        let mut roomy = SpriteBatch::with_capacity(8_192);
        s.build(&f, &mut roomy).unwrap();
        assert_eq!(roomy.dropped(), 0);
        assert_eq!(in_lane(&roomy, lane(7), NOTE_WHITE).len(), 3_000);
    }

    /// Loads BMS `text` as a session does: the loader, then the transform
    /// and the validation of its output.
    fn loaded(text: &str) -> Chart {
        use game::ChartTransform;
        let dir = tempfile::tempdir().unwrap();
        let opts = bms_parser::LoadOptions::default();
        let chart = bms_parser::load_bms(text.as_bytes(), dir.path(), &opts)
            .unwrap()
            .chart;
        let chart = game::Passthrough.apply(chart, 0);
        chart.validate().unwrap();
        chart
    }

    /// Quarter-beat measures at 9,990,400 BPM: measure k starts at beat
    /// k/4, k × 1.5014416... µs, so its notes sound on floored µs (1, 3, 4,
    /// 6, 7, 9, ..., 13). Taps on key 1 at measures 1-6, a long note on key
    /// 2 from measure 2 to 5, a last tap on key 3 at measure 9.
    fn high_bpm() -> Chart {
        let mut text = String::from("#BPM 9990400\n#LNTYPE 1\n#WAV01 a.wav\n");
        for m in 0..=9 {
            text.push_str(&format!("#{m:03}02:0.0625\n"));
        }
        for m in 1..=6 {
            text.push_str(&format!("#{m:03}11:01\n"));
        }
        text.push_str("#00252:01\n#00552:01\n#00913:01\n");
        loaded(&text)
    }

    #[test]
    fn loaded_notes_and_bar_lines_sit_at_their_exact_beats() {
        let chart = high_bpm();
        let mut s = skin(&chart);
        let v = view();
        // The playhead at 1 µs, `H` 12/5: 120 px a quarter beat.
        let f = FrameInput {
            lanes: FAST,
            ..frame(&v, 1, &[])
        };
        let batch = build(&mut s, &f);
        // By hand: measure 1's tap is judged at its floored µs, 1, so the
        // playhead there is measure 1's beat, 1/4, and the tap is centred
        // on the line, y = 880 exactly (the sampled scroll map put it 40 px
        // higher, a µs of scroll short of its beat). Beat k/4 is then
        // k - 1 quarter beats ahead, 120 px each above the line.
        let y = |k: i32| 880.0 - 120.0 * f64::from(k - 1);
        assert_eq!(
            in_lane(&batch, lane(1), NOTE_WHITE).first(),
            Some(&[256.0, 872.0, 64.0, 16.0])
        );
        let centers = |rects: Vec<[f32; 4]>| -> Vec<f64> {
            rects.iter().map(|r| f64::from(r[1] + r[3] / 2.0)).collect()
        };
        let close = |got: Vec<f64>, want: Vec<f64>| {
            assert_eq!(got.len(), want.len(), "{got:?} vs {want:?}");
            for (g, w) in got.iter().zip(&want) {
                assert!((g - w).abs() < 1e-3, "{got:?} vs {want:?}");
            }
        };
        close(
            centers(in_lane(&batch, lane(1), NOTE_WHITE)),
            (1..=6).map(y).collect(),
        );
        // The long note's end cap (measure 5), then its head (measure 2).
        close(
            centers(in_lane(&batch, lane(2), NOTE_BLUE)),
            vec![y(5), y(2)],
        );
        let bars: Vec<[f32; 4]> = batch
            .blended(Blend::Alpha)
            .filter(|s| s.color == BAR_LINE && s.rect[3] == BAR_LINE_H)
            .map(|s| s.rect)
            .collect();
        // Bar lines 1-7 lie wholly inside the lanes (y from 80 to 960).
        close(centers(bars), (1..=7).map(y).collect());
    }

    #[test]
    fn each_fractional_endpoint_is_anchored_on_the_prepared_head() {
        // At every endpoint's judgment µs, whatever the display offset, the
        // frame's one sample of the playhead is the endpoint's stored
        // position, so it is centred on the line before any pixel is
        // rounded; in a practice round (from 4 µs to 12 µs: the taps at
        // measures 3-6) every target's the same. The sampled scroll map
        // missed each by about half a µs of scroll. A frame before chart
        // time 0 is READY's, whose sample stays where play starts from.
        let chart = high_bpm();
        let v = view();
        let round = Section {
            start: TimeUs(4),
            end: TimeUs(12),
            lead_in: TimeUs(0),
            initial_gauges: Vec::new(),
        };
        for section in [None, Some(&round)] {
            let mut s = SimpleSkin::new();
            s.prepare_attempt(&chart, section).unwrap();
            let mut checked = 0;
            for note in chart.lanes.iter().flatten() {
                if section.is_some_and(|r| !r.is_target(note)) {
                    continue;
                }
                let mut ends = vec![(note.time, note.pos)];
                if let NoteKind::Long { end, end_pos, .. } = note.kind {
                    ends.push((end, end_pos));
                }
                for (t, pos) in ends {
                    assert_ne!(chart.scroll.position_at(t), pos, "{t:?} is whole");
                    for offset in [0, 3, -2] {
                        let f = FrameInput {
                            display_offset: TimeUs(offset),
                            lanes: FAST,
                            ..frame(&v, t.0 - offset, &[])
                        };
                        let scale = s.scale(&f, &Field::of(&f.lanes)).unwrap();
                        if f.now.0 < 0 {
                            let playhead = s.playhead.as_ref().unwrap();
                            let start = playhead.position_at(TimeUs(offset));
                            assert_eq!(scale.at_line, start, "{t:?} offset {offset}");
                        } else {
                            assert_eq!(scale.at_line, pos, "{t:?} offset {offset}");
                            assert_eq!(scale.y(pos), JUDGE_Y);
                        }
                        checked += 1;
                    }
                }
            }
            assert_eq!(checked, if section.is_some() { 4 * 3 } else { 9 * 3 });
        }
    }

    /// `slots` object pairs with `01` at `index`.
    fn one_of(slots: usize, index: usize) -> String {
        (0..slots)
            .map(|i| if i == index { "01" } else { "00" })
            .collect()
    }

    #[test]
    fn notes_and_bar_lines_share_the_playheads_stop_plateau() {
        // 150 BPM, a beat every 400 ms: a STOP of a beat at beat 3 with no
        // note there, a tap on key 1 and a bar line at beat 4. Through the
        // STOP, 1.2 s to 1.6 s, the playhead holds beat 3, so both hold a
        // beat ahead, 800 px / 1.5 = 533.33 px above the line, and move on
        // after it.
        let chart = loaded("#BPM 150\n#STOP01 48\n#WAV01 a.wav\n#00009:00000001\n#00111:01\n");
        let mut s = skin(&chart);
        let v = view();
        let mut at = |now: i64| {
            let batch = build(&mut s, &frame(&v, now, &[]));
            let bars: Vec<[f32; 4]> = batch
                .blended(Blend::Alpha)
                .filter(|s| s.color == BAR_LINE && s.rect[3] == BAR_LINE_H)
                .map(|s| s.rect)
                .collect();
            (in_lane(&batch, lane(1), NOTE_WHITE), bars)
        };
        let held = at(1_200 * MS);
        let y = 880.0 - 800.0 / 1.5;
        assert_eq!(held.0.len(), 1);
        assert!((held.0[0][1] + NOTE_H / 2.0 - y).abs() < 1e-3, "{held:?}");
        assert!(
            held.1
                .iter()
                .any(|b| (b[1] + BAR_LINE_H / 2.0 - y).abs() < 1e-3)
        );
        for now in [1_300 * MS, 1_599_999, 1_600 * MS] {
            assert_eq!(at(now), held, "{now}");
        }
        for now in [1_199_999, 1_600_001] {
            assert_ne!(at(now).0, held.0, "{now}");
        }
        // A STOP sharing its µs with a tap at another position (2003rds
        // and 2001sts of a measure both floor to 799 600 µs) follows the
        // playhead's representative rule: the tap meets the line at its µs,
        // and the curve rises through the STOP to the STOP's position.
        let alias = loaded(&format!(
            "#BPM 150\n#STOP01 48\n#WAV01 a.wav\n#00011:{}\n#00009:{}\n#00111:01\n",
            one_of(2001, 1000),
            one_of(2003, 1001)
        ));
        let mut s = skin(&alias);
        let tap = alias.lanes[1][0];
        assert_eq!(tap.time, TimeUs(799_600));
        let playhead = ExactPlayhead::prepare(&alias, None).unwrap();
        for now in (799_000..1_300_000)
            .step_by(997)
            .chain([799_600, 1_199_600])
        {
            let f = frame(&v, now, &[]);
            let scale = s.scale(&f, &Field::of(&f.lanes)).unwrap();
            assert_eq!(scale.at_line, playhead.position_at(TimeUs(now)), "{now}");
        }
        let on_line = build(&mut s, &frame(&v, 799_600, &[]));
        assert_eq!(
            in_lane(&on_line, lane(1), NOTE_WHITE).first(),
            Some(&[256.0, 872.0, 64.0, 16.0])
        );
        let rising = |now| {
            s.scale(&frame(&v, now, &[]), &Field::of(&LANES))
                .unwrap()
                .at_line
        };
        assert!(rising(1_000_000) > rising(799_600));
    }

    // Source: SF-029
    #[test]
    fn the_lanes_stand_still_through_ready_where_play_starts() {
        // 150 BPM: a tap 200 ms in, measure 0's bar line at 0 and measure
        // 1's at 1.6 s, with a 15 ms display offset. Before chart time 0
        // the notes and bar lines draw as at chart time 0, plus the
        // offset, and move on from there.
        let chart = loaded(
            "#BPM 150
#WAV01 a.wav
#00011:0001000000000000
",
        );
        let mut s = skin(&chart);
        let v = view();
        let drawn = |s: &mut SimpleSkin, now: i64| {
            let f = FrameInput {
                display_offset: TimeUs(15 * MS),
                ..frame(&v, now, &[])
            };
            let at_line = s.scale(&f, &Field::of(&f.lanes)).unwrap().at_line;
            let batch = build(s, &f);
            let bars: Vec<[f32; 4]> = batch
                .blended(Blend::Alpha)
                .filter(|q| q.color == BAR_LINE && q.rect[3] == BAR_LINE_H)
                .map(|q| q.rect)
                .collect();
            (at_line, in_lane(&batch, lane(1), NOTE_WHITE), bars)
        };
        let start = drawn(&mut s, 0);
        assert_eq!(
            start.0,
            ExactPlayhead::prepare(&chart, None)
                .unwrap()
                .position_at(TimeUs(15 * MS))
        );
        assert_eq!(start.1.len(), 1);
        assert!(!start.2.is_empty());
        for now in [-1_000 * MS, -500 * MS, -1] {
            assert_eq!(drawn(&mut s, now), start, "{now}");
        }
        // 16 ms in, the tap has come 16 ms of 600 nearer the line on the
        // 800 px lane: no jump at the start.
        let moved = drawn(&mut s, 16 * MS);
        let dy = moved.1[0][1] - start.1[0][1];
        assert!((dy - 16.0 * 800.0 / 600.0).abs() < 1e-3, "{dy}");
    }

    #[test]
    fn a_rearm_keeps_the_playhead_and_starts_the_feedback_over() {
        // A whole play and a practice round: a judged tap (key 1's at
        // 1.1 s, a target of both) is hidden; each rearm keeps the very
        // representatives, the attempt's memory and the section's mask,
        // and the rearmed candidate's fresh facts draw the tap again.
        let (chart, round) = sectioned();
        for section in [None, Some(&round)] {
            let mut s = SimpleSkin::new();
            s.prepare_attempt(&chart, section).unwrap();
            let reps = s.playhead.as_ref().unwrap().representatives().as_ptr();
            let bytes = s.attempt_bytes();
            let fresh = notes_drawn(&mut s);
            let judged = event(
                0,
                900 * MS,
                Some(900 * MS),
                JudgeEventKind::Judged {
                    lane: lane(1),
                    note: 1,
                    judgment: Judgment::Perfect,
                    deviation: Some(TimeUs(-200 * MS)),
                    release: None,
                    combo: 1,
                    presses: 0,
                },
            );
            let judged_view = view_of(&chart, &[judged]);
            build(&mut s, &frame(&judged_view, 900 * MS, &[judged]));
            assert_eq!(
                notes_drawn_in(&mut s, &judged_view).0,
                fresh.0 - 1,
                "{section:?}"
            );
            for k in 0..3 {
                s.rearm();
                let playhead = s.playhead.as_ref().unwrap();
                assert_eq!(playhead.representatives().as_ptr(), reps, "rearm {k}");
                assert_eq!(s.attempt_bytes(), bytes, "rearm {k}");
                assert_eq!((s.judgment, s.hit), (None, [None; 8]));
                assert_eq!(notes_drawn(&mut s), fresh, "rearm {k}");
            }
        }
    }

    #[test]
    fn a_refused_or_dropped_attempt_leaves_nothing_drawn() {
        // A chart with a row past the playhead's domain, and one with two
        // notes at one µs at two positions, are refused before anything of
        // them is kept, and the previous attempt is gone too: the frame
        // draws the lanes and the line, no note and no bar line. A chart's
        // load drops a prepared attempt the same way.
        let chart = ChartBuilder::new(BPM)
            .tap(lane(1), TimeUs(1_000 * MS))
            .build()
            .unwrap();
        let past = ChartBuilder::new(BPM)
            .tap(lane(1), TimeUs(1_000))
            .tap(lane(2), TimeUs(bms_model::DOMAIN + 1))
            .build()
            .unwrap();
        let conflict = loaded(&format!(
            "#BPM 150\n#WAV01 a.wav\n#00011:{}\n#00012:{}\n",
            one_of(2001, 1000),
            one_of(2003, 1001)
        ));
        let v = view();
        let bare = u64::try_from(size_of::<SimpleSkin>()).unwrap();
        let drawn = |s: &mut SimpleSkin| {
            let batch = build(s, &frame(&v, 900 * MS, &[]));
            assert!(batch.blended(Blend::Alpha).any(|s| s.color == JUDGE_LINE));
            batch
                .blended(Blend::Alpha)
                .filter(|s| [NOTE_WHITE, NOTE_BLUE, BAR_LINE].contains(&s.color))
                .count()
        };
        let mut s = skin(&chart);
        assert!(drawn(&mut s) > 0);
        assert!(matches!(
            s.prepare_attempt(&past, None),
            Err(PrepareError::TimeOutOfDomain { .. })
        ));
        assert!(s.playhead.is_none());
        assert_eq!(s.attempt_bytes(), bare);
        assert_eq!(drawn(&mut s), 0);
        s.prepare_attempt(&chart, None).unwrap();
        assert!(matches!(
            s.prepare_attempt(&conflict, None),
            Err(PrepareError::Presentation(_))
        ));
        assert_eq!((s.attempt_bytes(), drawn(&mut s)), (bare, 0));
        s.prepare_attempt(&chart, None).unwrap();
        assert!(drawn(&mut s) > 0);
        s.load_chart(&chart, None).unwrap();
        assert!(s.playhead.is_none());
        assert_eq!((s.attempt_bytes(), drawn(&mut s)), (bare, 0));
    }

    #[test]
    fn the_attempts_memory_counts_the_representatives() {
        // Itself, the notes and bar lines copied, a mask bit per note and
        // 4 bytes per stored µs of the timeline, which is the chart's.
        let chart = high_bpm();
        let mut s = SimpleSkin::new();
        s.prepare_attempt(&chart, None).unwrap();
        let notes: usize = chart.lanes.iter().map(Vec::len).sum();
        let words: usize = chart.lanes.iter().map(|l| l.len().div_ceil(64)).sum();
        let mut times: Vec<TimeUs> = chart.timeline.points().iter().map(|p| p.at).collect();
        times.dedup();
        let want = size_of::<SimpleSkin>()
            + notes * size_of::<Note>()
            + chart.bar_lines.len() * size_of::<Position>()
            + words * size_of::<u64>()
            + times.len() * 4;
        assert_eq!(s.attempt_bytes(), u64::try_from(want).unwrap());
    }

    #[test]
    fn bar_lines_of_equal_measures_are_drawn_evenly() {
        // Quarter-beat measures at 9,990,400 BPM last 1.5014... µs each, so
        // their floored times step by 1 or 2 µs; their positions are
        // exactly a quarter beat apart, 120 px at `H` 12/5.
        let mut text = String::from("#BPM 9990400\n#WAV01 a.wav\n");
        for m in 0..=64 {
            text.push_str(&format!("#{m:03}02:0.0625\n"));
        }
        text.push_str("#06411:01\n");
        let chart = loaded(&text);
        let mut s = skin(&chart);
        let v = view();
        let f = FrameInput {
            lanes: FAST,
            ..frame(&v, 40, &[])
        };
        let batch = build(&mut s, &f);
        let ys: Vec<f32> = batch
            .blended(Blend::Alpha)
            .filter(|s| s.color == BAR_LINE && s.rect[3] == BAR_LINE_H)
            .map(|s| s.rect[1])
            .collect();
        assert!(ys.len() >= 6, "{ys:?}");
        let quarter = 120.0;
        for w in ys.windows(2) {
            let gap = w[0] - w[1];
            assert!((gap - quarter).abs() < 1e-2, "{ys:?}");
        }
    }

    #[test]
    fn drawn_notes_are_those_whose_span_meets_the_visible_range() {
        // 150 BPM: a beat is 400 ms, 1.5 beats over 800 px at 600 ms. Taps
        // every sixteenth beat on key 1 for 8 measures; a long note on key
        // 2 from measure 1 to measure 6; a tap on key 3 in measure 7.
        let mut text = String::from("#BPM 150\n#LNTYPE 1\n#WAV01 a.wav\n");
        let sixteenths = "01".repeat(64);
        for m in 0..8 {
            text.push_str(&format!("#{m:03}11:{sixteenths}\n"));
        }
        text.push_str("#00152:01\n#00652:01\n#00713:01\n");
        let chart = loaded(&text);
        let mut s = skin(&chart);
        let v = view();
        // Display at 3.31 s, beat 8.275: the judgment line is past measure
        // 2's start and the long note covers the lanes.
        let now = 3_310 * MS;
        let batch = build(&mut s, &frame(&v, now, &[]));
        // Independently: tap k sits at k/16 beat; its center is drawn
        // 800 px per 1.5 beats above the line for each beat ahead, and it
        // shows while its center is within half a note of the lanes.
        let playhead = 8.275;
        let expected = (0..8 * 64)
            .filter(|&k| {
                let ahead = f64::from(k) / 16.0 - playhead;
                let y = 880.0 - ahead * 800.0 / 1.5;
                y > f64::from(LANE_TOP - NOTE_H / 2.0) && y < f64::from(LANE_BOTTOM + NOTE_H / 2.0)
            })
            .count();
        assert!(expected > 20);
        assert_eq!(in_lane(&batch, lane(1), NOTE_WHITE).len(), expected);
        // The long note's head has passed the line, so it is pinned there:
        // its body runs from the lane top to the line, under its head cap.
        let body = shade(NOTE_BLUE, LN_BODY_INACTIVE);
        assert_eq!(
            in_lane(&batch, lane(2), body),
            [[320.0, LANE_TOP, 64.0, JUDGE_Y - LANE_TOP]]
        );
        assert_eq!(
            in_lane(&batch, lane(2), NOTE_BLUE),
            [[320.0, JUDGE_Y - NOTE_H / 2.0, 64.0, NOTE_H]]
        );
        assert!(in_lane(&batch, lane(3), NOTE_WHITE).is_empty());
    }

    /// Taps on key 1 at 1.0, 1.1, 1.2 and 1.3 s; a long note on key 2 from
    /// 1.15 s to 1.3 s and one on key 3 from 1.15 s to 1.2 s; and the
    /// section `[1.1 s, 1.25 s)`, whose targets are the taps at 1.1 and
    /// 1.2 s and key 3's long note.
    fn sectioned() -> (Chart, Section) {
        let mut b = ChartBuilder::new(BPM)
            .long(lane(2), TimeUs(1_150 * MS), TimeUs(1_300 * MS))
            .long(lane(3), TimeUs(1_150 * MS), TimeUs(1_200 * MS));
        for t in [1_000, 1_100, 1_200, 1_300] {
            b = b.tap(lane(1), TimeUs(t * MS));
        }
        let section = Section {
            start: TimeUs(1_100 * MS),
            end: TimeUs(1_250 * MS),
            lead_in: TimeUs(0),
            initial_gauges: Vec::new(),
        };
        (b.build().unwrap(), section)
    }

    /// The taps on key 1 and the long notes' sprites on keys 2 and 3 drawn
    /// at 0.9 s, when every note is on screen.
    fn notes_drawn(s: &mut SimpleSkin) -> (usize, usize, usize) {
        notes_drawn_in(s, &view())
    }

    /// [`notes_drawn`] with the note facts of `v`.
    fn notes_drawn_in(s: &mut SimpleSkin, v: &PlayView) -> (usize, usize, usize) {
        let batch = build(s, &frame(v, 900 * MS, &[]));
        let sprites = |l| long_parts(&batch, lane(l)).iter().map(Vec::len).sum();
        (
            in_lane(&batch, lane(1), note_color(lane(1))).len(),
            sprites(2),
            sprites(3),
        )
    }

    #[test]
    fn only_section_targets_are_drawn() {
        let (chart, section) = sectioned();
        let mut s = SimpleSkin::new();
        s.prepare_attempt(&chart, Some(&section)).unwrap();
        let (taps, crossing, inside) = notes_drawn(&mut s);
        assert_eq!(taps, 2);
        assert_eq!(crossing, 0);
        assert!(inside > 0);
        // The drawn taps are those at 1.1 and 1.2 s, which keep their
        // indices: an effect on note 1 still finds it.
        assert!(!s.masked[1].get(1) && !s.masked[1].get(2));
        assert!(s.masked[1].get(0) && s.masked[1].get(3));
    }

    #[test]
    fn a_full_play_after_a_section_draws_every_note() {
        let (chart, section) = sectioned();
        let mut s = SimpleSkin::new();
        s.prepare_attempt(&chart, Some(&section)).unwrap();
        s.prepare_attempt(&chart, None).unwrap();
        let (taps, crossing, inside) = notes_drawn(&mut s);
        assert_eq!(taps, 4);
        assert!(crossing > 0 && inside > 0);
    }

    #[test]
    fn the_gain_sets_the_pixels_per_beat_over_the_original_lane() {
        // `H` 1 puts a measure of four beats on the 800 px lane: 200 px a
        // beat, whatever the lift.
        let beat = (1_u128 << 80) as f64;
        let one = Gain::new(1, 1).unwrap();
        for line in [880.0, 600.0] {
            let s = layout::scale(Position(0), one, line);
            assert!((s.px_per_pos * beat - 200.0).abs() < 1e-9);
            assert_eq!(s.y(Position(0)), line as f32);
        }
        assert_eq!(layout::note_y(Position(1 << 80), Position(0), one), 680.0);
    }

    #[test]
    fn effects_for_unknown_notes_and_gauges_are_ignored() {
        let chart = ChartBuilder::new(BPM)
            .tap(lane(5), TimeUs(1_000 * MS))
            .build()
            .unwrap();
        let mut s = skin(&chart);
        let mut v = view();
        let stray = JudgeEvent {
            seq: 0,
            time: TimeUs(500 * MS),
            origin: None,
            kind: JudgeEventKind::MineHit {
                lane: lane(5),
                note: 4_000,
            },
        };
        let batch = build(&mut s, &frame(&v, 700 * MS, &[stray]));
        assert_eq!(in_lane(&batch, lane(5), NOTE_WHITE).len(), 1);
        // No gauge at index 0: only the bar's background.
        assert!(batch.blended(Blend::Alpha).all(|s| s.color != GAUGE_FILL));
        v.gauges.push(GaugeState {
            value: GaugeValue(GaugeValue::PERCENT * 40),
            reference: GaugeValue(GaugeValue::PERCENT * 41),
            failed_at: None,
        });
        let batch = build(&mut s, &frame(&v, 700 * MS, &[]));
        let fill: Vec<_> = batch
            .blended(Blend::Alpha)
            .filter(|s| s.color == GAUGE_FILL && s.uv == solid_uv())
            .map(|s| s.rect)
            .collect();
        // 40 % of the 544 px bar.
        assert_eq!(fill, [[160.0, 1000.0, 217.6, 24.0]]);
    }

    #[test]
    fn display_offset_moves_notes_but_not_feedback() {
        // A press judged GREAT at 1 s and released there, drawn at 1 s
        // with a 150 ms display offset: the 100 ms beam fading from the
        // release and the 200 ms bomb are fresh, though the display time
        // is past both lifetimes' halves.
        let chart = ChartBuilder::new(BPM)
            .tap(lane(3), TimeUs(1_200 * MS))
            .tap(lane(6), TimeUs(1_000 * MS))
            .build()
            .unwrap();
        let mut s = skin(&chart);
        let mut v = view();
        v.input.press(lane(6), TimeUs(1_000 * MS));
        v.input.release(lane(6), TimeUs(1_000 * MS));
        let press = JudgeEvent {
            seq: 0,
            time: TimeUs(1_000 * MS),
            origin: Some(TimeUs(999 * MS)),
            kind: JudgeEventKind::Judged {
                lane: lane(6),
                note: 0,
                judgment: Judgment::Great,
                deviation: Some(TimeUs(0)),
                release: None,
                combo: 1,
                presses: 0,
            },
        };
        let effects = [press];
        let f = FrameInput {
            display_offset: TimeUs(150 * MS),
            ..frame(&v, 1_000 * MS, &effects)
        };
        let batch = build(&mut s, &f);
        let (x, _) = layout::lane_x(lane(6));
        let beam: Vec<f32> = batch
            .blended(Blend::Add)
            .filter(|s| s.rect[0] == x && s.color[..3] == BEAM[..3])
            .map(|s| s.color[3])
            .collect();
        assert_eq!(beam, [BEAM[3]]);
        let bombs: Vec<f32> = batch
            .blended(Blend::Add)
            .filter(|s| s.color[..3] == BOMB[..3])
            .map(|s| s.rect[2])
            .collect();
        assert_eq!(bombs, [BOMB_SIDE]);
        // The lane 3 note is 200 ms ahead of 1 s but 50 ms ahead of the
        // display time: 66.67 px above the line.
        let note = in_lane(&batch, lane(3), NOTE_WHITE);
        assert_eq!(note.len(), 1);
        assert!((note[0][1] + NOTE_H / 2.0 - (880.0 - 200.0 / 3.0)).abs() < 1e-3);
    }

    /// The glyphs drawn in `color`, in drawing order.
    fn glyphs(batch: &SpriteBatch, color: Rgba) -> Vec<[f32; 4]> {
        batch
            .blended(Blend::Alpha)
            .filter(|s| s.color == color)
            .map(|s| s.uv)
            .collect()
    }

    fn uvs(s: &[u8]) -> Vec<[f32; 4]> {
        s.iter().map(|&c| glyph_uv(c)).collect()
    }

    #[test]
    fn ready_shows_only_its_text_before_chart_zero() {
        let chart = ChartBuilder::new(BPM).build().unwrap();
        let mut s = skin(&chart);
        let v = view();
        for now in [-1_000 * MS, -350 * MS, -1] {
            let batch = build(&mut s, &frame(&v, now, &[]));
            assert_eq!(glyphs(&batch, READY_TEXT), uvs(b"READY"), "at {now}");
        }
        let batch = build(&mut s, &frame(&v, 0, &[]));
        assert!(glyphs(&batch, READY_TEXT).is_empty());
    }

    /// A frame of `chart` at `now` with the lanes `lanes`.
    fn with_lanes(s: &mut SimpleSkin, v: &PlayView, now: i64, lanes: LaneView) -> SpriteBatch {
        build(
            s,
            &FrameInput {
                lanes,
                ..frame(v, now, &[])
            },
        )
    }

    /// The cover rects, top first.
    fn cover_rects(batch: &SpriteBatch) -> Vec<[f32; 4]> {
        batch
            .blended(Blend::Alpha)
            .filter(|s| s.color == COVER)
            .map(|s| s.rect)
            .collect()
    }

    fn line_rects(batch: &SpriteBatch) -> Vec<[f32; 4]> {
        batch
            .blended(Blend::Alpha)
            .filter(|s| s.color == JUDGE_LINE)
            .map(|s| s.rect)
            .collect()
    }

    /// Every note, mine and bar line drawn.
    fn note_geometry(batch: &SpriteBatch) -> usize {
        batch
            .blended(Blend::Alpha)
            .filter(|s| {
                [NOTE_WHITE, NOTE_BLUE, NOTE_SCRATCH, MINE, BAR_LINE].contains(&s.color)
                    || [NOTE_WHITE, NOTE_BLUE]
                        .into_iter()
                        .any(|c| s.color == shade(c, LN_BODY_INACTIVE))
            })
            .count()
    }

    /// 150 BPM: taps on key 1 at 0, 0.8 and 1.6 s, a long note on key 2
    /// from 0.8 to 1.6 s and bar lines every 1.6 s: at 1.3 s the last
    /// tap, the long note and a bar line are in the lane.
    fn field_chart() -> Chart {
        loaded(
            "#BPM 150\n#LNTYPE 1\n#WAV01 a.wav\n#00011:0101\n#00052:0001\n#00152:01\n#00111:01\n",
        )
    }

    /// LIFT raises the judgment line by its share of the original lane and
    /// the notes with it, at the same pixels per beat; SUDDEN+ covers its
    /// share of what the lift leaves from the top, HIDDEN+ its share up
    /// from the raised line, with the line drawn again over it.
    #[test]
    fn covers_follow_the_lanes_widgets_geometry() {
        let chart = ChartBuilder::new(BPM)
            .tap(lane(3), TimeUs(1_000 * MS))
            .build()
            .unwrap();
        let mut s = skin(&chart);
        let v = view();
        let lanes = LaneView {
            cover: 250,
            lift: 100,
            hidden: 500,
            ..LANES
        };
        let batch = with_lanes(&mut s, &v, 1_000 * MS, lanes);
        // Lift 80 px: the line at 800; what is left is 720 px, SUDDEN+
        // 180 of it from 80, HIDDEN+ 360 of it up from 800.
        assert_eq!(
            cover_rects(&batch),
            [[160.0, 80.0, 544.0, 180.0], [160.0, 440.0, 544.0, 360.0]]
        );
        assert_eq!(
            line_rects(&batch),
            [[160.0, 797.0, 544.0, 6.0], [160.0, 797.0, 544.0, 6.0]]
        );
        // The note on the raised line; 0.3 s earlier, 0.75 beats at 533.33
        // px a beat above it.
        assert_eq!(
            in_lane(&batch, lane(3), NOTE_WHITE),
            [[384.0, 792.0, 64.0, 16.0]]
        );
        let earlier = with_lanes(&mut s, &v, 700 * MS, lanes);
        assert_eq!(
            in_lane(&earlier, lane(3), NOTE_WHITE),
            [[384.0, 392.0, 64.0, 16.0]]
        );
        // Off covers paint nothing.
        let open = with_lanes(&mut s, &v, 1_000 * MS, LANES);
        assert!(cover_rects(&open).is_empty());
        assert_eq!(line_rects(&open), [[160.0, 877.0, 544.0, 6.0]]);
    }

    /// With no field left (LIFT or SUDDEN+ at 1 000 ‰) or no gain, only
    /// the judgment line is drawn, no note and no bar line; a normal field
    /// draws them.
    #[test]
    fn a_zero_field_or_no_gain_draws_no_note_geometry() {
        let chart = field_chart();
        let mut s = skin(&chart);
        let v = view_of(&chart, &[]);
        let at = 1_300 * MS;
        assert!(note_geometry(&with_lanes(&mut s, &v, at, LANES)) >= 4);
        let cases = [
            LaneView {
                lift: 1_000,
                ..LANES
            },
            LaneView {
                cover: 1_000,
                ..LANES
            },
            LaneView::NONE,
        ];
        for lanes in cases {
            let batch = with_lanes(&mut s, &v, at, lanes);
            assert_eq!(note_geometry(&batch), 0, "{lanes:?}");
            assert_eq!(line_rects(&batch).len(), 1, "{lanes:?}");
        }
        // LIFT 1000 puts the line at the lane top; SUDDEN+ 1000 covers the
        // whole lane above it.
        let lifted = with_lanes(&mut s, &v, at, cases[0]);
        assert_eq!(line_rects(&lifted), [[160.0, 77.0, 544.0, 6.0]]);
        let covered = with_lanes(&mut s, &v, at, cases[1]);
        assert_eq!(cover_rects(&covered), [[160.0, 80.0, 544.0, 800.0]]);
    }

    /// The native line: each value, or OFF for a cover that is off and
    /// `-` for what is unavailable; the target in Floating only.
    #[test]
    fn the_native_line_shows_every_value() {
        let covers = skin_model::CoverSettings {
            cover: 200,
            lift: 1_000,
            hidden: 300,
            cover_enabled: true,
            lift_enabled: false,
            hidden_enabled: false,
            adjusting: false,
        };
        let v = NativeValues {
            hispeed_x100: Some(320),
            duration: Some(skin_model::RoundedDuration {
                ms: 500,
                green: 300,
            }),
            target_green: Some(300),
            sudden_white: 200,
            lift_white: 1_000,
            hidden_white: 300,
            floating: true,
        };
        assert_eq!(
            hud_line(&v, &covers).bytes(),
            b"HI-SPEED 3.20 FLOATING  GREEN 300 (TARGET 300)  SUDDEN+ 200  LIFT OFF  HIDDEN+ OFF"
        );
        let classic = NativeValues {
            hispeed_x100: Some(1),
            duration: None,
            target_green: None,
            floating: false,
            ..v
        };
        let all = skin_model::CoverSettings {
            lift_enabled: true,
            hidden_enabled: true,
            ..covers
        };
        assert_eq!(
            hud_line(&classic, &all).bytes(),
            b"HI-SPEED 0.01 CLASSIC  GREEN -  SUDDEN+ 200  LIFT 1000  HIDDEN+ 300"
        );
        let unknown = NativeValues {
            hispeed_x100: None,
            ..classic
        };
        assert!(
            hud_line(&unknown, &all)
                .bytes()
                .starts_with(b"HI-SPEED - CLASSIC")
        );
        // The widest line fits.
        let widest = NativeValues {
            hispeed_x100: Some(2_000),
            duration: Some(skin_model::RoundedDuration {
                ms: u32::MAX,
                green: u32::MAX,
            }),
            target_green: Some(6_000),
            sudden_white: 1_000,
            lift_white: 1_000,
            hidden_white: 1_000,
            floating: true,
        };
        let line = hud_line(&widest, &all);
        assert!(line.bytes().ends_with(b"HIDDEN+ 1000"));
        assert!(line.bytes().len() < HUD_BYTES);
    }

    /// The frame draws the native line from its readouts, glyph by glyph,
    /// and refuses malformed readouts before pushing anything.
    #[test]
    fn the_frame_draws_the_native_line_and_refuses_malformed_readouts() {
        let chart = ChartBuilder::new(BPM).build().unwrap();
        let mut s = skin(&chart);
        let v = view();
        let batch = build(&mut s, &frame(&v, 0, &[]));
        let line: Vec<[f32; 4]> = batch
            .blended(Blend::Alpha)
            .filter(|g| g.rect[1] == HUD_Y && g.color == TEXT)
            .map(|g| g.uv)
            .collect();
        let want: Vec<u8> = b"HI-SPEED 2.67 CLASSIC  GREEN -  SUDDEN+ OFF  LIFT OFF  HIDDEN+ OFF"
            .iter()
            .copied()
            .filter(|&c| c != b' ')
            .collect();
        assert_eq!(line, uvs(&want));
        let malformed = FrameInput {
            readouts: FrameReadouts {
                native: skin_model::NativeReadouts {
                    target_green: Some(0),
                    floating: true,
                    duration: None,
                },
                ..FrameReadouts::UNAVAILABLE
            },
            ..frame(&v, 0, &[])
        };
        let mut out = SpriteBatch::with_capacity(4096);
        assert_eq!(
            s.build(&malformed, &mut out),
            Err(BuildError::InvalidReadouts)
        );
        assert_eq!(out.len(), 0);
    }

    /// The loading frame puts its line and covers where its lanes say.
    #[test]
    fn the_loading_frame_draws_its_covers() {
        let mut s = SimpleSkin::new();
        let mut batch = SpriteBatch::with_capacity(4096);
        let f = LoadingFrame {
            lanes: LaneView {
                cover: 250,
                lift: 100,
                ..LaneView::NONE
            },
            ..crate::test_common::loading_frame(1, TimeUs(0), TimeUs(0))
        };
        assert_eq!(s.build_loading(&f, &mut batch), Ok(()));
        assert_eq!(cover_rects(&batch), [[160.0, 80.0, 544.0, 180.0]]);
        assert_eq!(line_rects(&batch), [[160.0, 797.0, 544.0, 6.0]]);
    }

    /// The loading frame draws the lanes, the judgment line and the gauge's
    /// frame, but no note of the prepared chart, no READY text and nothing
    /// that allocates.
    #[test]
    fn the_loading_frame_draws_the_lanes_without_notes() {
        let chart = ChartBuilder::new(BPM)
            .tap(lane(3), TimeUs(0))
            .build()
            .unwrap();
        let mut s = skin(&chart);
        let mut batch = SpriteBatch::with_capacity(4096);
        let f = crate::test_common::loading_frame(1, TimeUs(0), TimeUs(0));
        assert_eq!(s.build_loading(&f, &mut batch), Ok(()));
        assert!(batch.blended(Blend::Alpha).any(|s| s.color == JUDGE_LINE));
        assert!(batch.blended(Blend::Alpha).any(|s| s.color == LANE_BG));
        assert!(in_lane(&batch, lane(3), NOTE_WHITE).is_empty());
        assert!(in_lane(&batch, lane(3), NOTE_BLUE).is_empty());
        assert!(glyphs(&batch, READY_TEXT).is_empty());
        // The same frame on a play's clock draws the note.
        let v = view();
        let played = build(&mut s, &frame(&v, 0, &[]));
        let notes = [NOTE_WHITE, NOTE_BLUE].map(|c| in_lane(&played, lane(3), c).len());
        assert_eq!(notes.iter().sum::<usize>(), 1);
    }

    #[test]
    fn text_screen_draws_lines_down_to_the_layout_bottom() {
        let mut batch = SpriteBatch::with_capacity(256);
        text_screen(&["AB", "C"], &mut batch);
        let rects: Vec<_> = batch
            .blended(Blend::Alpha)
            .map(|s| (s.rect, s.uv))
            .collect();
        // 4 px per texel: glyphs 20 × 28, advancing 24.
        assert_eq!(
            rects,
            [
                ([80.0, 80.0, 20.0, 28.0], glyph_uv(b'A')),
                ([104.0, 80.0, 20.0, 28.0], glyph_uv(b'B')),
                ([80.0, 120.0, 20.0, 28.0], glyph_uv(b'C')),
            ]
        );
        // Line 25 would start at y = 1080: lines 0 to 24 fit.
        let lines = ["Z"; 30];
        let mut batch = SpriteBatch::with_capacity(256);
        text_screen(&lines, &mut batch);
        let ys: Vec<f32> = batch.blended(Blend::Alpha).map(|s| s.rect[1]).collect();
        assert_eq!(ys.len(), 25);
        assert_eq!(ys[24], 1040.0);
    }

    /// The overlay is the staging's, drawn after the skin's sprites: the
    /// skin's own build leaves it out.
    #[test]
    fn overlay_lines_draw_right_of_the_lanes() {
        let chart = ChartBuilder::new(120_000).build().unwrap();
        let mut s = skin(&chart);
        let v = view();
        let mut staging = crate::Staging::new(4096, &s.canvas([1920, 1080]));
        staging.build(&mut s, &frame(&v, 0, &[])).unwrap();
        let plain = staging.batch().len();
        let lines = ["P5", "9"];
        let f = FrameInput {
            overlay: &lines,
            ..frame(&v, 0, &[])
        };
        assert_eq!(build(&mut s, &f).len(), plain);
        staging.build(&mut s, &f).unwrap();
        let added: Vec<_> = staging.batch().sprites()[plain..]
            .iter()
            .map(|s| (s.rect, s.uv))
            .collect();
        // 3 px per texel: glyphs 15 × 21, advancing 18; lines 28 apart.
        assert_eq!(
            added,
            [
                ([1000.0, 80.0, 15.0, 21.0], glyph_uv(b'P')),
                ([1018.0, 80.0, 15.0, 21.0], glyph_uv(b'5')),
                ([1000.0, 108.0, 15.0, 21.0], glyph_uv(b'9')),
            ]
        );
    }

    /// A skin that pushes `pushes` sprites of alternating blends, so each
    /// takes a run of its own, then refuses the frame with `refuse`.
    struct Pushes {
        pushes: u16,
        refuse: Option<BuildError>,
    }

    impl PlaySkin for Pushes {
        fn prepare(&mut self, _: &Gpu, _: &crate::AttemptInput<'_>) -> Result<(), SkinError> {
            Ok(())
        }

        fn build(&mut self, _: &FrameInput<'_>, out: &mut SpriteBatch) -> Result<(), BuildError> {
            for i in 0..self.pushes {
                let blend = if i % 2 == 0 { Blend::Alpha } else { Blend::Add };
                let sprite = Sprite {
                    rect: [f32::from(i), 0.0, 1.0, 1.0],
                    ..Sprite::default()
                };
                out.push(blend, sprite);
            }
            self.refuse.map_or(Ok(()), Err)
        }
    }

    /// A skin that fills both its sprites and its runs, the last one
    /// additive, leaves the overlay whole: its glyphs follow from the
    /// reserve, in a run of their own, and only the skin's own pushes past
    /// its capacity are dropped.
    #[test]
    fn the_overlay_follows_a_skin_that_fills_its_sprites_and_runs() {
        let mut skin = Pushes {
            pushes: 6,
            refuse: None,
        };
        let mut staging = crate::Staging::new(4, &skin.canvas([1920, 1080]));
        assert_eq!((staging.capacity(), staging.run_capacity()), (4, 4));
        let v = view();
        let lines = ["AB"];
        let f = FrameInput {
            overlay: &lines,
            ..frame(&v, 0, &[])
        };
        staging.build(&mut skin, &f).unwrap();
        let batch = staging.batch();
        let xs: Vec<f32> = batch.sprites()[..4].iter().map(|s| s.rect[0]).collect();
        assert_eq!(xs, [0.0, 1.0, 2.0, 3.0]);
        let glyphs: Vec<_> = batch.sprites()[4..].iter().map(|s| s.uv).collect();
        assert_eq!(glyphs, [glyph_uv(b'A'), glyph_uv(b'B')]);
        assert_eq!(batch.runs().len(), 5);
        let last = batch.runs()[4];
        assert_eq!(
            (last.key.blend, last.key.clip, last.start, last.end),
            (Blend::Alpha, None, 4, 6)
        );
        assert_eq!(batch.dropped(), 2);
        assert_eq!(staging.instances().len(), 6);
    }

    /// A refused frame leaves nothing staged: neither the frame before it
    /// nor the sprites it pushed before refusing, nor the overlay.
    #[test]
    fn a_refused_frame_leaves_nothing_staged() {
        let mut skin = Pushes {
            pushes: 3,
            refuse: None,
        };
        let mut staging = crate::Staging::new(8, &skin.canvas([1920, 1080]));
        let v = view();
        let lines = ["AB"];
        let f = FrameInput {
            overlay: &lines,
            ..frame(&v, 0, &[])
        };
        staging.build(&mut skin, &f).unwrap();
        assert_eq!(staging.instances().len(), 5);
        skin.refuse = Some(BuildError::InconsistentTally);
        assert_eq!(
            staging.build(&mut skin, &f),
            Err(BuildError::InconsistentTally)
        );
        assert!(staging.instances().is_empty());
        assert!(staging.batch().is_empty());
        assert!(staging.batch().runs().is_empty());
    }

    #[test]
    fn decimal_writes_every_digit() {
        let mut buf = [0; 10];
        assert_eq!(decimal(0, &mut buf), b"0");
        assert_eq!(decimal(4_096, &mut buf), b"4096");
        assert_eq!(decimal(u32::MAX, &mut buf), b"4294967295");
    }

    #[test]
    fn effects_fade_and_future_stamps_show_whole() {
        assert_eq!(fade(TimeUs(100), TimeUs(100), 1_000), Some(1.0));
        assert_eq!(fade(TimeUs(600), TimeUs(100), 1_000), Some(0.5));
        assert_eq!(fade(TimeUs(1_100), TimeUs(100), 1_000), None);
        assert_eq!(fade(TimeUs(50), TimeUs(100), 1_000), Some(1.0));
    }

    /// A graph of `listed` gauges, each column of slot `s` from `s` % to
    /// `s + 10` %, the gauge in `emphasized` emphasized, up to `reached`.
    fn graphs(listed: usize, emphasized: Option<u8>, reached: u16) -> ResultGraphs {
        let mut g = ResultGraphs::EMPTY;
        for (s, slot) in g.traces.iter_mut().take(listed).enumerate() {
            let pct = |n: usize| GaugeValue(i64::try_from(n).unwrap() * GaugeValue::PERCENT);
            *slot = Some(game::GaugeTrace {
                gauge: u16::try_from(s).unwrap(),
                columns: [game::GaugeColumn {
                    low: pct(s),
                    high: pct(s + 10),
                    last: pct(s + 10),
                }; game::GRAPH_COLUMNS],
                mark: rules::GaugeKind::Survival {
                    fails_below: GaugeValue::EMPTY,
                },
                failed: None,
            });
        }
        g.emphasized = emphasized;
        g.reached = reached;
        g
    }

    /// The trace sprites of `batch`: inside the graph's x range and its
    /// band, narrower than a column or a column wide.
    fn trace_rects(batch: &SpriteBatch) -> Vec<Sprite> {
        batch
            .blended(Blend::Alpha)
            .filter(|s| {
                let [x, y, w, h] = s.rect;
                (GRAPH_LEFT..GRAPH_LEFT + 288.0 * GRAPH_COLUMN_W).contains(&x)
                    && y >= BAND_TOP - 2.0
                    && y + h <= BAND_BOTTOM + 0.01
                    && w <= GRAPH_COLUMN_W
                    && h < BAND_H
            })
            .copied()
            .collect()
    }

    /// R1: one sprite per drawn column per listed gauge, from its highest
    /// to its lowest value, none from the column the evaluation did not
    /// reach, the emphasized gauge last and a column wide.
    #[test]
    fn result_graph_draws_a_rect_per_column_per_gauge() {
        let mut batch = SpriteBatch::with_capacity(8_192);
        result_graphs(&graphs(3, Some(1), 100), &mut batch);
        let traces = trace_rects(&batch);
        assert_eq!(traces.len(), 3 * 100);
        // Slot 1, emphasized, last: its columns are 4 px wide, from 11 %
        // down to 1 % of the 100 % scale.
        let last = &traces[200..];
        assert!(
            last.iter()
                .all(|s| s.rect[2] == GRAPH_COLUMN_W && s.color == TRACE[1])
        );
        let per_pct = BAND_H / 100.0;
        let [x, y, _, h] = last[99].rect;
        assert_eq!(x, GRAPH_LEFT + 99.0 * GRAPH_COLUMN_W);
        assert!((y - (BAND_BOTTOM - 11.0 * per_pct)).abs() < 0.01, "{y}");
        assert!((h - 10.0 * per_pct).abs() < 0.01, "{h}");
        // The others are thinner and dimmed, and none reaches column 100.
        assert!(traces[..200].iter().all(|s| s.rect[2] < GRAPH_COLUMN_W));
        assert!(
            traces
                .iter()
                .all(|s| s.rect[0] < GRAPH_LEFT + 100.0 * GRAPH_COLUMN_W)
        );
        // Nothing reached: no trace at all.
        let mut batch = SpriteBatch::with_capacity(8_192);
        result_graphs(&graphs(3, Some(1), 0), &mut batch);
        assert!(trace_rects(&batch).is_empty());
    }

    /// A failed survival gauge gets a tick in its column, a what-if's input
    /// end a dim line; a histogram without presses draws only its 0 ms
    /// line and labels; with presses, a bar per nonzero count, the largest
    /// the band's height.
    #[test]
    fn result_graph_marks_failure_input_end_and_presses() {
        let mut g = graphs(2, Some(0), 288);
        if let Some(t) = g.traces[1].as_mut() {
            t.failed = Some(40);
        }
        g.no_input_from = Some(250);
        let mut batch = SpriteBatch::with_capacity(8_192);
        result_graphs(&g, &mut batch);
        let tall = |color: Rgba, x: f32| {
            batch
                .blended(Blend::Alpha)
                .any(|s| s.color == color && s.rect[0] == x && s.rect[3] == BAND_H)
        };
        assert!(tall(FAILED, GRAPH_LEFT + 40.0 * GRAPH_COLUMN_W));
        assert!(tall(NO_INPUT, GRAPH_LEFT + 250.0 * GRAPH_COLUMN_W));
        let bars = |batch: &SpriteBatch| {
            batch
                .blended(Blend::Alpha)
                .filter(|s| s.color == EARLY || s.color == LATE)
                .map(|s| s.rect)
                .collect::<Vec<_>>()
        };
        assert!(bars(&batch).is_empty());
        let center = HISTOGRAM_LEFT + 33.0 * BAR_W;
        assert!(tall(CENTER, center - 1.0));
        g.timing.bins[31] = 4;
        g.timing.bins[32] = 2;
        g.timing.later = 1;
        let mut batch = SpriteBatch::with_capacity(8_192);
        result_graphs(&g, &mut batch);
        let b = bars(&batch);
        assert_eq!(b.len(), 3);
        assert_eq!(
            b[0],
            [
                HISTOGRAM_LEFT + 32.0 * BAR_W + 1.0,
                BAND_TOP,
                BAR_W - 2.0,
                BAND_H
            ]
        );
        assert_eq!(b[1][3], BAND_H / 2.0);
        assert_eq!(b[2][0], HISTOGRAM_LEFT + 65.0 * BAR_W + 1.0);
    }

    /// The worst page: six gauges, each failed, an input end, every bin
    /// pressed, and 27 lines of 76 glyphs, the text stopping above the
    /// graphs; it fits the renderer's batch with room left.
    #[test]
    fn a_full_result_page_drops_no_sprite() {
        let mut g = graphs(6, Some(5), 288);
        for t in g.traces.iter_mut().flatten() {
            t.failed = Some(10);
        }
        g.no_input_from = Some(200);
        g.timing.bins = [1; game::TIMING_BINS];
        g.timing.earlier = 1;
        g.timing.later = 1;
        let lines = vec!["W".repeat(76); 27];
        let mut batch = SpriteBatch::with_capacity(crate::MAX_SPRITES);
        result_screen(&lines, Some(&g), &mut batch);
        assert_eq!(batch.dropped(), 0);
        let glyphs = batch
            .blended(Blend::Alpha)
            .filter(|s| s.uv == glyph_uv(b'W'))
            .collect::<Vec<_>>();
        assert_eq!(glyphs.len(), 27 * 76);
        let lowest = glyphs
            .iter()
            .map(|s| s.rect[1] + s.rect[3])
            .fold(0.0, f32::max);
        assert!(lowest <= BAND_TOP, "{lowest}");
        println!("indicator: worst result page {} sprites", batch.len());
        assert!(batch.len() < 4_000, "{}", batch.len());
    }
}
