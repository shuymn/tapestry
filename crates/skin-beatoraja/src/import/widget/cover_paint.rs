//! Offset 4 moves the paint down by SUDDEN+'s share of the lane, offset 3 up by
//! the lift's (`play/LaneRenderer.java:324-333` at `0.8.9`), as for any
//! follower. Nothing cuts the paint to the lanes or replaces it
//! (`skin/SkinImage.java:136-149`, `skin/SkinSlider.java:109-120`), and the
//! logical coverage never depends on it.
//!
//! A `disapearLine` at or above 0 trims the paint
//! (`play/SkinHidden.java:60-90`): nothing while its unstretched destination's
//! upper edge is at or below the line, that destination's part above the line
//! while the line crosses it, the whole paint otherwise; the line is fixed, or
//! rises with the lift when `isDisapearLineLinkLift` (default false for LIFT,
//! true for HIDDEN+, `skin/json/JsonSkin.java:380-407`).

use skin_model::{
    CoverImage, CoverMotion, CoverPaintDef, CoverTrim, Follow, MAX_COORD, MAX_RANGE_DENOMINATOR,
    Native, Ratio, ScreenKind, Slider, SliderDirection, SliderRate, Source, Track,
};

use super::super::geom::{HEIGHT, Q, Rect};
use super::super::policy::{CriticalPart, Role};
use super::super::report::{LaneApprox, NoteKind, Object, Span};
use super::super::track::Stretch;
use super::super::{Common, Cx, Dst, OFFSET_HIDDEN, OFFSET_LIFT, Opts, Prop};
use super::{Painted, SrcImage};
use crate::error::ImportError;

const RATE_LANECOVER: i32 = 4;
const RATE_MUSIC_PROGRESS: i32 = 6;
const DOWN: i32 = 2;

struct Unread {
    ty: bool,
    ref_num: bool,
    event: bool,
}

impl Cx<'_> {
    fn push_paint_def(
        &mut self,
        c: Common,
        def: CoverPaintDef,
        track: Track,
        native: Option<Native>,
    ) -> Result<(), ImportError> {
        let index = u32::try_from(self.widgets.cover_paints.len()).unwrap_or(u32::MAX);
        self.widgets.cover_paints.push(def);
        self.push_native(c, Source::CoverPaint(index), track, native)
    }

    pub(super) fn push_paint(
        &mut self,
        c: Common,
        image: CoverImage,
        range: Option<Ratio>,
        track: Track,
        native: Option<Native>,
    ) -> Result<(), ImportError> {
        let def = CoverPaintDef {
            image,
            slider: range.map(|range| Slider {
                range,
                rate: SliderRate::Sudden,
                direction: SliderDirection::Down,
            }),
            motion: CoverMotion::None,
            trim: CoverTrim::None,
            gate_track: None,
        };
        self.push_paint_def(c, def, track, native)
    }

    fn paint_image(
        &mut self,
        c: &Common,
        rec: u32,
        s: &SrcImage,
    ) -> Result<Option<Painted>, ImportError> {
        self.paint_rects(
            c,
            |cx| cx.add_cover_image(c, rec, s),
            |cx| cx.src_image_rects(c, rec, s),
        )
    }

    pub(super) fn paint_rects(
        &mut self,
        c: &Common,
        fit5: impl FnOnce(&mut Self) -> Result<Option<(u32, Rect)>, ImportError>,
        baked: impl FnOnce(&mut Self) -> Result<Option<Painted>, ImportError>,
    ) -> Result<Option<Painted>, ImportError> {
        let at = c.span;
        if c.stretch_mode == 5 {
            if !c.track.identical() {
                self.drop_el(c.role, at, NoteKind::Stretch(c.stretch_mode))?;
                return Ok(None);
            }
            let Some((image, r)) = fit5(self)? else {
                return Ok(None);
            };
            let rect = r.model().ok_or_else(|| self.range(at, "dst"))?;
            return Ok(Some((image, vec![rect; c.track.keys.len()], None)));
        }
        if c.stretch == Stretch::Trimmed {
            self.drop_el(c.role, at, NoteKind::Stretch(c.stretch_mode))?;
            return Ok(None);
        }
        baked(self)
    }

    pub(super) fn cover_paint_image(
        &mut self,
        dst: Dst,
        rec: u32,
        s: &SrcImage,
        role: Role,
        range: Option<Ratio>,
    ) -> Result<(), ImportError> {
        self.cover_paint_with(dst, role, range, |cx, c| cx.paint_image(c, rec, s))
    }

    pub(super) fn cover_paint_with(
        &mut self,
        dst: Dst,
        role: Role,
        range: Option<Ratio>,
        paint: impl FnOnce(&mut Self, &Common) -> Result<Option<Painted>, ImportError>,
    ) -> Result<(), ImportError> {
        let Some(c) = self.image_common(&dst, true, role)? else {
            return Ok(());
        };
        let Some((image, rects, native)) = paint(self, &c)? else {
            return Ok(());
        };
        let t = self.model_track(&c, &rects)?;
        self.push_paint(c, CoverImage::Image(image), range, t, native)
    }

    pub(in super::super) fn lift_cover(&mut self, dst: Dst, rec: u32) -> Result<(), ImportError> {
        self.moving_cover(dst, rec, CoverMotion::Lift)
    }

    pub(in super::super) fn hidden_cover(&mut self, dst: Dst, rec: u32) -> Result<(), ImportError> {
        self.moving_cover(dst, rec, CoverMotion::Hidden)
    }

    fn moving_cover(&mut self, dst: Dst, rec: u32, motion: CoverMotion) -> Result<(), ImportError> {
        let at = dst.span;
        let (role, allow, linked): (Role, &[i32], bool) = match motion {
            CoverMotion::Hidden => (
                Role::Decorative.or_failure(dst.failure),
                &[OFFSET_LIFT, OFFSET_HIDDEN],
                true,
            ),
            CoverMotion::Lift | CoverMotion::None => {
                (Role::Critical(CriticalPart::Lift), &[OFFSET_LIFT], false)
            }
        };
        let [line, link] = self
            .def
            .fields(rec, ["disapearLine", "isDisapearLineLinkLift"]);
        let line = self.int_or(line, "disapearLine", -1)?;
        let link = match link {
            Some(f) => self.def.bool(f, "isDisapearLineLinkLift")?,
            None => linked,
        };
        let s = self.src_image(rec)?;
        let trim = if line < 0 {
            CoverTrim::None
        } else {
            let y = self.trim_base(at, line)?;
            if link {
                CoverTrim::Lift(y)
            } else {
                CoverTrim::Fixed(y)
            }
        };
        let o = Opts {
            follow: true,
            allow,
            ..Opts::default()
        };
        let Some(c) = self.common_with(role, &dst, o)? else {
            return Ok(());
        };
        let raw = if trim == CoverTrim::None {
            Vec::new()
        } else {
            let mut raw = Vec::with_capacity(c.track.keys.len());
            let mut negative = false;
            for k in &c.track.keys {
                let r = self.key_rect(&c, k)?;
                raw.push(r.model().ok_or_else(|| self.range(at, "dst"))?);
                negative |= r.w < Q::int(0) || r.h < Q::int(0);
            }
            if negative {
                return self.drop_el(role, at, NoteKind::UnsupportedField { field: "dst" });
            }
            raw
        };
        let Some((image, rects, native)) = self.paint_image(&c, rec, &s)? else {
            return Ok(());
        };
        let gate_track = if trim == CoverTrim::None || raw == rects {
            None
        } else {
            self.budget.keys(raw.len()).map_err(|l| self.limit(at, l))?;
            Some(self.model_track(&c, &raw)?)
        };
        let t = self.model_track(&c, &rects)?;
        let part = match role {
            Role::Critical(part) => part,
            Role::Decorative | Role::Essential(_) => CriticalPart::Cover,
        };
        if motion == CoverMotion::Hidden && !c.track.fixed_color() {
            self.lane_approx(at, part, LaneApprox::HiddenDisable)?;
        }
        if c.follow == Follow::NONE {
            self.lane_approx(at, part, LaneApprox::CoverMotion)?;
        }
        let def = CoverPaintDef {
            image: CoverImage::Image(image),
            slider: None,
            motion,
            trim,
            gate_track,
        };
        self.push_paint_def(c, def, t, native)
    }

    fn trim_base(&self, at: super::super::report::Span, line: i32) -> Result<i32, ImportError> {
        let max = i128::from(MAX_COORD);
        Q::int(line)
            .mul(self.r)
            .and_then(|v| Q::int(HEIGHT).sub(v))
            .and_then(Q::round)
            .filter(|y| (-max..=max).contains(y))
            .and_then(|y| i32::try_from(y).ok())
            .ok_or_else(|| self.range(at, "disapearLine"))
    }

    /// A `slider` (`skin/json/JsonSkinObjectLoader.java:393-417`) without a
    /// callable `value`, a value property or a numeric reference: one of type 4
    /// moving down is SUDDEN+'s paint, play-critical unless it is proven
    /// outside the lanes as an offset-4 image is; one of type 6
    /// (`musicprogress`, `skin/property/FloatPropertyFactory.java:128-136`) in
    /// any of the four directions (`skin/SkinSlider.java:116-120`: 0 up, 1
    /// right, 2 down, 3 left, the source's y up) is a decorative paint moved by
    /// `time.progress_ppm`, with a D4 note: the progress is a floored share in
    /// parts per million, where the source divides in `float`, and a practice
    /// round's runs over its own section (stage3.md R3). Its range is scaled
    /// from the skin's height to 1 080 reference pixels, the same ratio as from
    /// its width to 1 920 for a horizontal one
    /// (`JsonSkinObjectLoader.java:398-415`, every accepted size being 16:9),
    /// and truncated once, exactly.
    pub(in super::super) fn slider(&mut self, dst: Dst, rec: u32) -> Result<(), ImportError> {
        let at = dst.span;
        let [ty, angle, range, value, ref_num, changeable, event] = self.def.fields(
            rec,
            [
                "type",
                "angle",
                "range",
                "value",
                "isRefNum",
                "changeable",
                "event",
            ],
        );
        let typed = ty.is_some();
        let ty = self.int_or(ty, "type", 0)?;
        let angle = self.int_or(angle, "angle", 0)?;
        let range = self.int_or(range, "range", 0)?;
        let value = self.callback_prop(value, "value")?;
        let ref_num = match ref_num {
            Some(f) => self.def.bool(f, "isRefNum")?,
            None => false,
        };
        if let Some(f) = changeable {
            self.def.bool(f, "changeable")?;
        }
        if let Prop::Callable(id) = value
            && self.kind == ScreenKind::Play
        {
            let unread = Unread {
                ty: typed,
                ref_num,
                event: event.is_some(),
            };
            return self.value_slider(dst, rec, id, (angle, range), unread);
        }
        let field = |field| NoteKind::UnsupportedField { field };
        let rate = match ty {
            RATE_LANECOVER => Some(SliderRate::Sudden),
            RATE_MUSIC_PROGRESS => Some(SliderRate::Progress),
            _ => None,
        };
        let direction = match angle {
            0 => Some(SliderDirection::Up),
            1 => Some(SliderDirection::Right),
            DOWN => Some(SliderDirection::Down),
            3 => Some(SliderDirection::Left),
            _ => None,
        };
        let checked = if value != Prop::Null {
            Err(field("value"))
        } else if ref_num {
            Err(field("isRefNum"))
        } else {
            match (rate, direction) {
                (None, _) => Err(NoteKind::Unsupported {
                    object: Object::Slider,
                }),
                (Some(SliderRate::Sudden), _) if angle != DOWN => Err(field("angle")),
                (Some(_), None) => Err(field("angle")),
                _ if range < 0 => Err(field("range")),
                (Some(rate), Some(direction)) => Ok((rate, direction)),
            }
        };
        let (rate, direction) = match checked {
            Ok(v) => v,
            Err(why) => return self.drop_el(Role::Decorative.or_failure(dst.failure), at, why),
        };
        let r = self.slider_range(at, range)?;
        if event.is_some() {
            self.ignored(at, NoteKind::Ignored { field: "event" });
        }
        let s = self.src_image(rec)?;
        if rate == SliderRate::Progress {
            let slider = Slider {
                range: r,
                rate,
                direction,
            };
            return self.progress_slider(dst, rec, &s, slider);
        }
        let role = if self.offset4_outside(&dst)? {
            Role::Decorative.or_failure(dst.failure)
        } else {
            Role::Critical(CriticalPart::Cover)
        };
        self.cover_paint_image(dst, rec, &s, role, Some(r))
    }

    pub(in crate::import) fn slider_range(
        &self,
        at: Span,
        range: i32,
    ) -> Result<Ratio, ImportError> {
        Q::new(HEIGHT * i128::from(range), i128::from(self.height))
            .and_then(Q::ratio)
            .filter(|r| {
                r.denominator <= MAX_RANGE_DENOMINATOR
                    && r.numerator <= u64::from(MAX_COORD.unsigned_abs()) * r.denominator
            })
            .ok_or_else(|| self.range(at, "range"))
    }

    fn value_slider(
        &mut self,
        dst: Dst,
        rec: u32,
        id: u32,
        (angle, range): (i32, i32),
        unread: Unread,
    ) -> Result<(), ImportError> {
        let at = dst.span;
        let base = Role::Decorative.or_failure(dst.failure);
        let Some(v) = self.slider_value(at, id, base)? else {
            return Ok(());
        };
        let role = v.role;
        let field = |field| NoteKind::UnsupportedField { field };
        let direction = match angle {
            0 => SliderDirection::Up,
            1 => SliderDirection::Right,
            DOWN => SliderDirection::Down,
            3 => SliderDirection::Left,
            _ => return self.drop_el(role, at, field("angle")),
        };
        if range < 0 {
            return self.drop_el(role, at, field("range"));
        }
        let r = self.slider_range(at, range)?;
        for (unread, field) in [
            (unread.ty, "type"),
            (unread.ref_num, "isRefNum"),
            (unread.event, "event"),
        ] {
            if unread {
                self.ignored(at, NoteKind::Ignored { field });
            }
        }
        let s = self.src_image(rec)?;
        self.budget
            .keys(dst.keys.len())
            .map_err(|l| self.limit(at, l))?;
        let Some(mut c) = self.image_common(&dst, true, role)? else {
            return Ok(());
        };
        c.display_deviation |= v.deviates;
        let Some((image, rects, native)) = self.paint_image(&c, rec, &s)? else {
            return Ok(());
        };
        let t = self.model_track(&c, &rects)?;
        let Some(k) = self.keep_slider_value(v, (&c, &dst.timer), at)? else {
            return Ok(());
        };
        let def = CoverPaintDef {
            image: CoverImage::Image(image),
            slider: Some(Slider {
                range: r,
                rate: SliderRate::Program(k),
                direction,
            }),
            motion: CoverMotion::None,
            trim: CoverTrim::None,
            gate_track: None,
        };
        self.push_paint_def(c, def, t, native)
    }

    fn progress_slider(
        &mut self,
        dst: Dst,
        rec: u32,
        s: &SrcImage,
        slider: Slider,
    ) -> Result<(), ImportError> {
        let at = dst.span;
        self.budget
            .keys(dst.keys.len())
            .map_err(|l| self.limit(at, l))?;
        let role = Role::Decorative.or_failure(dst.failure);
        let Some(mut c) = self.image_common(&dst, true, role)? else {
            return Ok(());
        };
        c.display_deviation = true;
        let Some((image, rects, native)) = self.paint_image(&c, rec, s)? else {
            return Ok(());
        };
        let t = self.model_track(&c, &rects)?;
        let def = CoverPaintDef {
            image: CoverImage::Image(image),
            slider: Some(slider),
            motion: CoverMotion::None,
            trim: CoverTrim::None,
            gate_track: None,
        };
        self.push_paint_def(c, def, t, native)
    }
}
