#![deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]

use super::digits::{Digits, DigitsDef, NumberError};
use super::lanes::LaneFrameGeometry;
use super::{Brush, Frame, ImageRef, tint};
use crate::expr::{Program, State};
use crate::layout::Anchor;
use crate::place::{Affine, Bounds, Follow, LaneMap, Native, union};
use crate::play::schema::{Grade, field, timer};
use crate::quad::{Blend, ClipId, QuadBatch, RunKey};
use crate::skin::{MAX_COORD, TimerRef, radians};
use crate::track::Track;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JudgeSlot {
    Perfect,
    Great,
    Good,
    Bad,
    Poor,
    EmptyPoor,
    PerfectAtMax,
}

impl JudgeSlot {
    pub const COUNT: usize = 7;
    pub const ALL: [Self; Self::COUNT] = [
        Self::Perfect,
        Self::Great,
        Self::Good,
        Self::Bad,
        Self::Poor,
        Self::EmptyPoor,
        Self::PerfectAtMax,
    ];

    #[must_use]
    pub const fn index(self) -> usize {
        self as usize
    }

    const fn of(g: Grade) -> Self {
        match g {
            Grade::Perfect => Self::Perfect,
            Grade::Great => Self::Great,
            Grade::Good => Self::Good,
            Grade::Bad => Self::Bad,
            Grade::Poor => Self::Poor,
            Grade::EmptyPoor => Self::EmptyPoor,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Attach {
    Top,
    Bottom,
}

#[derive(Clone, Debug)]
pub struct GradePart {
    pub image: u32,
    pub track: Track,
    pub timer: TimerRef,
    pub pivot: Anchor,
    pub blend: Blend,
    pub visible: Option<Program>,
    pub native: Option<Native>,
    pub follow: Follow,
    pub attachment: Option<Track>,
}

#[derive(Clone, Debug)]
pub struct ComboPart {
    pub digits: DigitsDef,
    pub track: Track,
    pub timer: TimerRef,
    pub attach: Attach,
    pub pivot: Anchor,
    pub blend: Blend,
    pub visible: Option<Program>,
    pub native: Option<Native>,
}

#[derive(Clone, Debug)]
pub struct JudgeDef {
    pub grades: [Option<GradePart>; JudgeSlot::COUNT],
    pub combos: [Option<ComboPart>; JudgeSlot::COUNT],
    pub shift: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JudgePart {
    Grade(JudgeSlot),
    Combo(JudgeSlot),
    Attachment(JudgeSlot),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum JudgeError {
    #[error("the judge has no grade image")]
    Empty,
    #[error("the judge element is bound to lanes")]
    Bound,
    #[error("the {slot:?} grade image does not exist")]
    UnknownImage { slot: JudgeSlot },
    #[error("the {part:?} timer does not exist")]
    UnknownTimer { part: JudgePart },
    #[error("the {part:?} visibility is not a bool")]
    VisibleNotBool { part: JudgePart },
    #[error("the {part:?} keys leave ±{MAX_COORD}")]
    Coordinates { part: JudgePart },
    #[error("the {slot:?} grade's attachment keys are not timed as its own")]
    AttachmentTiming { slot: JudgeSlot },
    #[error("the {slot:?} combo")]
    Combo {
        slot: JudgeSlot,
        #[source]
        error: NumberError,
    },
}

fn resolve<T>(parts: &[Option<T>; JudgeSlot::COUNT], slot: JudgeSlot) -> Option<&T> {
    let own = parts.get(slot.index()).and_then(Option::as_ref);
    if slot == JudgeSlot::PerfectAtMax {
        own.or_else(|| {
            parts
                .get(JudgeSlot::Perfect.index())
                .and_then(Option::as_ref)
        })
    } else {
        own
    }
}

impl JudgeDef {
    pub(crate) fn tracks(&self) -> impl Iterator<Item = (JudgePart, &Track)> + '_ {
        let grades = JudgeSlot::ALL
            .into_iter()
            .zip(&self.grades)
            .filter_map(|(s, g)| g.as_ref().map(|g| (JudgePart::Grade(s), &g.track)));
        let attachments = JudgeSlot::ALL
            .into_iter()
            .zip(&self.grades)
            .filter_map(|(s, g)| {
                Some((JudgePart::Attachment(s), g.as_ref()?.attachment.as_ref()?))
            });
        let combos = JudgeSlot::ALL
            .into_iter()
            .zip(&self.combos)
            .filter_map(|(s, c)| c.as_ref().map(|c| (JudgePart::Combo(s), &c.track)));
        grades.chain(attachments).chain(combos)
    }

    pub(crate) fn mistimed_attachment(&self) -> Option<JudgeSlot> {
        JudgeSlot::ALL
            .into_iter()
            .zip(&self.grades)
            .find_map(|(s, g)| {
                let g = g.as_ref()?;
                let a = g.attachment.as_ref()?;
                (!a.same_timing(&g.track)).then_some(s)
            })
    }

    pub(crate) fn timers(&self) -> impl Iterator<Item = (JudgePart, TimerRef)> + '_ {
        let grades = JudgeSlot::ALL
            .into_iter()
            .zip(&self.grades)
            .filter_map(|(s, g)| g.as_ref().map(|g| (JudgePart::Grade(s), g.timer)));
        let combos = JudgeSlot::ALL
            .into_iter()
            .zip(&self.combos)
            .filter_map(|(s, c)| c.as_ref().map(|c| (JudgePart::Combo(s), c.timer)));
        grades.chain(combos)
    }

    pub(crate) fn visibles(&self) -> impl Iterator<Item = (JudgePart, &Program)> + '_ {
        let grades = JudgeSlot::ALL
            .into_iter()
            .zip(&self.grades)
            .filter_map(|(s, g)| Some((JudgePart::Grade(s), g.as_ref()?.visible.as_ref()?)));
        let combos = JudgeSlot::ALL
            .into_iter()
            .zip(&self.combos)
            .filter_map(|(s, c)| Some((JudgePart::Combo(s), c.as_ref()?.visible.as_ref()?)));
        grades.chain(combos)
    }

    fn states(&self) -> impl Iterator<Item = (&GradePart, Option<&ComboPart>)> + '_ {
        JudgeSlot::ALL.into_iter().filter_map(|s| {
            let grade = resolve(&self.grades, s)?;
            Some((grade, resolve(&self.combos, s)))
        })
    }

    pub(crate) fn quads(&self) -> u32 {
        self.states()
            .map(|(_, c)| 1 + c.map_or(0, |c| u32::from(c.digits.cells)))
            .max()
            .unwrap_or(0)
    }

    pub(crate) fn bounds(&self) -> Option<Bounds> {
        let mut out = None;
        for (grade, combo) in self.states() {
            let Some(mut g) = grade.track.bounds() else {
                continue;
            };
            if let Some(c) = combo {
                let attachment = grade.attachment.as_ref().unwrap_or(&grade.track);
                let mut corner: Option<Bounds> = None;
                for [x, y, _, h] in attachment.rects() {
                    let (x, y, h) = (i64::from(x), i64::from(y), i64::from(h));
                    let cy = match c.attach {
                        Attach::Top => y,
                        Attach::Bottom => y + h,
                    };
                    corner = Some(union(corner, [x, cy, x, cy]));
                }
                let strip = c.digits.bounds(&c.track);
                if let (Some([cx0, cy0, cx1, cy1]), Some([sx0, sy0, sx1, sy1])) = (corner, strip) {
                    out = Some(union(out, [cx0 + sx0, cy0 + sy0, cx1 + sx1, cy1 + sy1]));
                }
                if self.shift {
                    let e = (c.digits.max_width(&c.track) + 1) / 2;
                    g = [g[0] - e, g[1], g[2] + e, g[3]];
                }
            }
            out = Some(union(out, g));
        }
        out
    }
}

#[derive(Clone, Debug)]
pub(crate) struct GradeImage {
    pub(crate) image: ImageRef,
    pub(crate) track: Track,
    pub(crate) slot: usize,
    pub(crate) pivot: [f32; 2],
    pub(crate) blend: Blend,
    pub(crate) visible: Option<Program>,
    pub(crate) native: Option<Native>,
    pub(crate) follow: Follow,
    pub(crate) attachment: Option<Track>,
}

#[derive(Clone, Debug)]
pub(crate) struct ComboStrip {
    pub(crate) digits: Digits,
    pub(crate) track: Track,
    pub(crate) slot: usize,
    pub(crate) attach: Attach,
    pub(crate) pivot: [f32; 2],
    pub(crate) blend: Blend,
    pub(crate) visible: Option<Program>,
    pub(crate) native: Option<Native>,
}

#[derive(Clone, Debug)]
pub(crate) struct Judge {
    pub(crate) grades: [Option<GradeImage>; JudgeSlot::COUNT],
    pub(crate) combos: [Option<ComboStrip>; JudgeSlot::COUNT],
    pub(crate) shift: bool,
}

pub(crate) struct JudgeDraw<'a> {
    pub(crate) at: Frame<'a>,
    pub(crate) grade: Option<Grade>,
    pub(crate) state: &'a State<'a>,
    pub(crate) affine: Affine,
    pub(crate) map: LaneMap,
    pub(crate) lanes: Option<&'a LaneFrameGeometry>,
    pub(crate) color: [f32; 4],
    pub(crate) clip: Option<ClipId>,
    pub(crate) scale: f32,
}

fn sample(
    d: &JudgeDraw<'_>,
    track: &Track,
    slot: usize,
    visible: Option<&Program>,
) -> Option<crate::track::Sample> {
    super::sample(d.at.starts, d.at.now, d.state, slot, visible, track).map(|(_, s)| s)
}

impl Judge {
    pub(crate) fn draw(&self, d: &JudgeDraw<'_>, out: &mut QuadBatch) {
        let Some(grade) = d.grade else {
            return;
        };
        let mut slot = JudgeSlot::of(grade);
        if slot == JudgeSlot::Perfect && d.at.starts.at(usize::from(timer::GAUGE_MAX)).is_some() {
            slot = JudgeSlot::PerfectAtMax;
        }
        let Some(g) = resolve(&self.grades, slot) else {
            return;
        };
        let Some((gt, gs)) = super::sample(
            d.at.starts,
            d.at.now,
            d.state,
            g.slot,
            g.visible.as_ref(),
            &g.track,
        ) else {
            return;
        };
        let anchor = match &g.attachment {
            Some(a) => a.sample(gt).map(|s| s.rect),
            None => Some(gs.rect),
        };
        let [gx, gy, gw, gh] = g.follow.translate(gs.rect, d.lanes);
        let combo = d
            .state
            .fields
            .get(usize::from(field::COMBO))
            .copied()
            .unwrap_or(0);
        let mut shift = 0.0_f32;
        if combo > 0
            && let Some(anchor) = anchor
            && let Some(c) = resolve(&self.combos, slot)
            && let Some(cs) = sample(d, &c.track, c.slot, c.visible.as_ref())
        {
            let [ax, ay, _, ah] = g.follow.translate(anchor, d.lanes);
            let [cx, cy, cw, ch] = cs.rect;
            let top = match c.attach {
                Attach::Top => ay,
                Attach::Bottom => ay + ah,
            };
            let brush = Brush {
                key: RunKey {
                    blend: c.blend,
                    clip: d.clip,
                },
                affine: d.affine,
                map: d.map,
                pivot: c.pivot,
                angle: radians(cs.angle),
                color: tint(cs.color, d.color),
                native: c.native,
                scale: d.scale,
            };
            let rect = [ax + cx, top + cy, cw, ch];
            let Some(width) = c.digits.draw(combo, rect, &brush, &d.at, out) else {
                return;
            };
            if self.shift {
                shift = width / 2.0;
            }
        }
        if g.follow.hides(d.lanes) {
            return;
        }
        let Some(f) = g.image.frame(d.at.starts, d.at.now, d.at.uvs) else {
            return;
        };
        let brush = Brush {
            key: RunKey {
                blend: g.blend,
                clip: d.clip,
            },
            affine: d.affine,
            map: d.map,
            pivot: g.pivot,
            angle: radians(gs.angle),
            color: tint(gs.color, d.color),
            native: g.native,
            scale: d.scale,
        };
        brush.push(out, [gx - shift, gy, gw, gh], f, g.image.filter);
    }
}
