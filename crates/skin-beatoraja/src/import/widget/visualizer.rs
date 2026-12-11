//! A play skin's `timingvisualizer` and `hiterrorvisualizer`
//! (`skin/json/JsonSkin.java:285-321`,
//! `skin/json/JsonSkinObjectLoader.java:488-499`,
//! `skin/SkinTimingVisualizer.java:56-74`,
//! `skin/SkinHitErrorVisualizer.java:56-82` at `0.8.9`), as the model's
//! visualizers drawn on a white system image.

use skin_model::{
    EmaMode, HitErrorDef, MAX_COORD, MAX_HIT_ERROR_WIDTH, MAX_HIT_ERROR_WINDOW, MAX_JUDGE_WIDTH,
    Rgba8, Source, TimingVisualizerDef,
};

use super::super::policy::Role;
use super::super::report::{NoteKind, Severity, Span};
use super::super::{Cx, Dst};
use super::result_graphs::colour;
use crate::error::ImportError;

const RED: Rgba8 = Rgba8([0xff, 0, 0, 0xff]);
const CLEAR: Rgba8 = Rgba8([0; 4]);

/// The timing visualizer's colours (`JsonSkin.java:312-318`): the line, the centre, then PERFECT to BAD.
const TIMING_NAMES: [(&str, &str); 6] = [
    ("lineColor", "00FF00FF"),
    ("centerColor", "FFFFFFFF"),
    ("PGColor", "000088FF"),
    ("GRColor", "008800FF"),
    ("GDColor", "888800FF"),
    ("BDColor", "880000FF"),
];
const TIMING_POOR: &str = "000000FF";

/// The hit-error visualizer's colours (`JsonSkin.java:293-300`): the line, the centre, the average, then PERFECT to BAD.
const HIT_NAMES: [(&str, &str); 7] = [
    ("lineColor", "99CCFF80"),
    ("centerColor", "FFFFFFFF"),
    ("emaColor", "FF0000FF"),
    ("PGColor", "99CCFF80"),
    ("GRColor", "F2CB3080"),
    ("GDColor", "14CC8f80"),
    ("BDColor", "FF1AB380"),
];
const HIT_POOR: &str = "CC292980";

/// The EMA mode of `emaMode` (`SkinHitErrorVisualizer.java:165-187`).
fn ema_mode(mode: i32) -> EmaMode {
    match mode {
        1 => EmaMode::Line,
        2 => EmaMode::Triangle,
        3 => EmaMode::Both,
        _ => EmaMode::Off,
    }
}

fn finite(alpha: f32) -> f32 {
    if alpha.is_nan() {
        0.0
    } else {
        alpha.clamp(f32::MIN, f32::MAX)
    }
}

fn within(v: i32, range: std::ops::RangeInclusive<u32>) -> Option<u32> {
    u32::try_from(v).ok().filter(|v| range.contains(v))
}

impl Cx<'_> {
    fn colours<const N: usize>(
        &mut self,
        at: Span,
        fields: [Option<u32>; N],
        names: [(&'static str, &str); N],
    ) -> Result<[Rgba8; N], ImportError> {
        let mut out = [RED; N];
        for ((slot, field), (name, default)) in out.iter_mut().zip(fields).zip(names) {
            let s = match (field, self.opt_string(field, name)?) {
                (Some(_), None) => None,
                (_, s) => Some(s.unwrap_or_else(|| default.to_owned())),
            };
            *slot = self.colour_or_red(at, s.as_deref().and_then(colour), name);
        }
        Ok(out)
    }

    fn poor_colour(
        &mut self,
        at: Span,
        transparent: bool,
        field: Option<u32>,
        default: &str,
    ) -> Result<Rgba8, ImportError> {
        if transparent {
            return Ok(CLEAR);
        }
        let [c] = self.colours(at, [field], [("PRColor", default)])?;
        Ok(c)
    }

    fn colour_or_red(&mut self, at: Span, c: Option<Rgba8>, name: &'static str) -> Rgba8 {
        c.unwrap_or_else(|| {
            self.note(
                Some(at),
                Severity::Fallback,
                NoteKind::InvalidColour { field: name },
            );
            RED
        })
    }

    fn visualizer_ignores(&mut self, dst: &Dst) {
        if !matches!(dst.stretch, -1 | 0) {
            self.ignored(dst.span, NoteKind::Ignored { field: "stretch" });
        }
        if dst.filter != 0 {
            self.ignored(dst.span, NoteKind::Ignored { field: "filter" });
        }
    }

    pub(in super::super) fn timing_visualizer(
        &mut self,
        dst: Dst,
        rec: u32,
    ) -> Result<(), ImportError> {
        let at = dst.span;
        let role = Role::Decorative.or_failure(dst.failure);
        let [width, judge_width, line_width, transparent, decay, poor] = self.def.fields(
            rec,
            [
                "width",
                "judgeWidthMillis",
                "lineWidth",
                "transparent",
                "drawDecay",
                "PRColor",
            ],
        );
        let width = self.int_or(width, "width", 301)?;
        let judge_width = self.int_or(judge_width, "judgeWidthMillis", 150)?;
        let line_width = self.int_or(line_width, "lineWidth", 1)?.clamp(1, 4);
        let transparent = self.int_or(transparent, "transparent", 0)? == 1;
        let decay = self.int_or(decay, "drawDecay", 1)? == 1;
        let Some(judge_width) = within(judge_width, 1..=MAX_JUDGE_WIDTH) else {
            return self.drop_el(
                role,
                at,
                NoteKind::UnsupportedField {
                    field: "judgeWidthMillis",
                },
            );
        };
        let Some(width) = within(width, 1..=MAX_COORD.unsigned_abs()) else {
            return self.drop_el(role, at, NoteKind::UnsupportedField { field: "width" });
        };
        let fields = self.def.fields(rec, TIMING_NAMES.map(|(n, _)| n));
        let [line, center, pg, gr, gd, bd] = self.colours(at, fields, TIMING_NAMES)?;
        let pr = self.poor_colour(at, transparent, poor, TIMING_POOR)?;
        let Some(c) = self.common_with(role, &dst, super::judge_graph::follows())? else {
            return Ok(());
        };
        let mut def = TimingVisualizerDef {
            judge_width,
            width,
            line_width: line_width.unsigned_abs(),
            line,
            center,
            bands: [pg, gr, gd, bd, pr],
            decay,
            solid: 0,
        };
        self.budget
            .widget_quads(def.quads())
            .map_err(|l| self.limit(at, l))?;
        self.visualizer_ignores(&dst);
        def.solid = self.graph_white(at)?;
        let t = self.graph_track(&c)?;
        let index = u32::try_from(self.timing_visualizers.len()).unwrap_or(u32::MAX);
        self.timing_visualizers.push(def);
        self.push(c, Source::TimingVisualizer(index), t)
    }

    pub(in super::super) fn hit_error(&mut self, dst: Dst, rec: u32) -> Result<(), ImportError> {
        let at = dst.span;
        let role = Role::Decorative.or_failure(dst.failure);
        let [
            width,
            judge_width,
            line_width,
            color_mode,
            lines,
            ema,
            alpha,
            window,
            transparent,
            decay,
            poor,
        ] = self.def.fields(
            rec,
            [
                "width",
                "judgeWidthMillis",
                "lineWidth",
                "colorMode",
                "hiterrorMode",
                "emaMode",
                "alpha",
                "windowLength",
                "transparent",
                "drawDecay",
                "PRColor",
            ],
        );
        let width = self.int_or(width, "width", 301)?;
        let judge_width = self.int_or(judge_width, "judgeWidthMillis", 150)?;
        let line_width = self.int_or(line_width, "lineWidth", 1)?.clamp(1, 4);
        let band_colors = self.int_or(color_mode, "colorMode", 1)? == 1;
        let lines = self.int_or(lines, "hiterrorMode", 1)? == 1;
        let ema_mode = ema_mode(self.int_or(ema, "emaMode", 1)?);
        let alpha = finite(match alpha {
            Some(f) => self.def.float(f, "alpha")?,
            None => 0.1,
        });
        let window = self.int_or(window, "windowLength", 30)?;
        let window = window.clamp(1, i32::try_from(MAX_HIT_ERROR_WINDOW).unwrap_or(1));
        let transparent = self.int_or(transparent, "transparent", 0)? == 1;
        let decay = self.int_or(decay, "drawDecay", 1)? == 1;
        let Some(judge_width) = within(judge_width, 1..=MAX_JUDGE_WIDTH) else {
            return self.drop_el(
                role,
                at,
                NoteKind::UnsupportedField {
                    field: "judgeWidthMillis",
                },
            );
        };
        let Some(width) = within(width, 1..=MAX_HIT_ERROR_WIDTH) else {
            return self.drop_el(role, at, NoteKind::UnsupportedField { field: "width" });
        };
        let fields = self.def.fields(rec, HIT_NAMES.map(|(n, _)| n));
        let [line, center, ema, pg, gr, gd, bd] = self.colours(at, fields, HIT_NAMES)?;
        let pr = self.poor_colour(at, transparent, poor, HIT_POOR)?;
        let Some(c) = self.common_with(role, &dst, super::judge_graph::follows())? else {
            return Ok(());
        };
        let mut def = HitErrorDef {
            width,
            judge_width,
            line_width: line_width.unsigned_abs(),
            window: window.unsigned_abs(),
            lines,
            band_colors,
            ema_mode,
            alpha,
            line,
            center,
            ema,
            bands: [pg, gr, gd, bd, pr],
            decay,
            solid: 0,
        };
        self.budget
            .widget_quads(def.quads())
            .map_err(|l| self.limit(at, l))?;
        self.visualizer_ignores(&dst);
        def.solid = self.graph_white(at)?;
        let t = self.graph_track(&c)?;
        let index = u32::try_from(self.hit_errors.len()).unwrap_or(u32::MAX);
        self.hit_errors.push(def);
        self.push(c, Source::HitErrorVisualizer(index), t)
    }
}

#[cfg(test)]
mod tests {
    use skin_model::EmaMode;

    use super::{ema_mode, finite};

    #[test]
    fn a_weight_that_is_not_finite_steps_alike() {
        assert_eq!(finite(0.25).to_bits(), 0.25_f32.to_bits());
        assert_eq!(finite(f32::NAN).to_bits(), 0.0_f32.to_bits());
        assert_eq!(finite(f32::INFINITY).to_bits(), f32::MAX.to_bits());
        assert_eq!(finite(f32::NEG_INFINITY).to_bits(), f32::MIN.to_bits());
    }

    #[test]
    fn ema_modes_draw_only_from_one_to_three() {
        let got: Vec<EmaMode> = (-1..=4).map(ema_mode).collect();
        assert_eq!(
            got,
            [
                EmaMode::Off,
                EmaMode::Off,
                EmaMode::Line,
                EmaMode::Triangle,
                EmaMode::Both,
                EmaMode::Off,
            ]
        );
    }
}
