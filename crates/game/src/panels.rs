//! The select screen's option panels (design.md "Input", **Option
//! panels**): which item each control of an open panel edits, and the
//! step it takes. The table is tapestry's own and the same with every
//! selection skin and with the built-in page; a skin only draws the
//! values. Every value is an integer or a choice, so the reducer is exact
//! on every platform.

use bms_model::AssistOptions;

use crate::bests::ScoreTarget;
use crate::hispeed::{CoverKind, HiSpeedReference, PlayOptions, SpeedMode};
use crate::policy::{FailureAction, GaugeShiftFloor};
use crate::settings::{BgaExpand, BgaMode, BgaSettings, LaneOptionSetting, LnModeSetting};

/// A control of an open panel: a lane key's fresh press, or one line of
/// the scratch (the keyboard's Up and Down act as its up and down steps).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PanelControl {
    /// Lane key 1 to 7: the white keys are odd, the black keys even.
    Key(u8),
    /// The scratch's down step: toward the next value.
    Down,
    /// The scratch's up step: toward the previous value.
    Up,
}

/// Toward the next value of an item, or the previous.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    Next,
    Prev,
}

/// What a control of an open panel does ([`edit`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PanelEdit {
    /// `lane_option` ("Lane Options"), around OFF, MIRROR, RANDOM,
    /// R-RANDOM, S-RANDOM.
    LaneOption(Step),
    /// The displayed gauge, around the chosen preset's gauges.
    Gauge(Step),
    /// `[hispeed] mode`: Floating ↔ Classic.
    SpeedMode,
    /// `[hispeed] reference`: the next of start, max, main, min.
    Reference,
    /// The list's order: the next, as the order key does. The select
    /// screen's own, not a stored setting.
    Order,
    /// `target`, clamped at `"a-"` and `"next"`.
    Target(Step),
    /// The targeted cover's switch, its amount kept.
    CoverOn,
    /// The panel's cover target: the next of SUDDEN+, LIFT, HIDDEN+,
    /// wrapping.
    CoverTarget,
    /// The targeted cover's amount: +10 ‰ for [`Step::Next`], −10 ‰ for
    /// [`Step::Prev`], clamped to 0 and 1000.
    CoverAmount(Step),
    /// `[bga] mode`, around on, autoplay, off.
    BgaMode(Step),
    /// `[bga] expand`, around full, keep-aspect, off.
    BgaExpand(Step),
    /// `on_failure`, around close, play-to-end, auto-shift.
    OnFailure(Step),
    /// `gauge_shift_floor`, around assist-easy, easy, normal.
    GaugeShiftFloor(Step),
    LnMode(Step),
    Assist(AssistItem),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AssistItem {
    ExpandJudge,
    Constant,
    JudgeArea,
    LegacyNote,
    MarkNote,
    BpmGuide,
    NoMine,
}

impl AssistItem {
    pub const ALL: [Self; AssistOptions::COUNT] = [
        Self::ExpandJudge,
        Self::Constant,
        Self::JudgeArea,
        Self::LegacyNote,
        Self::MarkNote,
        Self::BpmGuide,
        Self::NoMine,
    ];

    #[must_use]
    pub const fn of_event(event: u16) -> Option<Self> {
        match event {
            301 => Some(Self::ExpandJudge),
            302 => Some(Self::Constant),
            303 => Some(Self::JudgeArea),
            304 => Some(Self::LegacyNote),
            305 => Some(Self::MarkNote),
            306 => Some(Self::BpmGuide),
            307 => Some(Self::NoMine),
            _ => None,
        }
    }

    #[must_use]
    pub const fn get(self, options: AssistOptions) -> bool {
        match self {
            Self::ExpandJudge => options.expand_judge,
            Self::Constant => options.constant,
            Self::JudgeArea => options.judge_area,
            Self::LegacyNote => options.legacy_note,
            Self::MarkNote => options.mark_note,
            Self::BpmGuide => options.bpm_guide,
            Self::NoMine => options.no_mine,
        }
    }

    pub const fn flag(self, options: &mut AssistOptions) -> &mut bool {
        match self {
            Self::ExpandJudge => &mut options.expand_judge,
            Self::Constant => &mut options.constant,
            Self::JudgeArea => &mut options.judge_area,
            Self::LegacyNote => &mut options.legacy_note,
            Self::MarkNote => &mut options.mark_note,
            Self::BpmGuide => &mut options.bpm_guide,
            Self::NoMine => &mut options.no_mine,
        }
    }
}

/// The panels: 0 is START's, 1 SELECT's, 2 both held.
pub const PANELS: usize = 3;

/// What `control` does under `panel` (0 to 2), or `None` where the table
/// leaves it empty (design.md "Input", Option panels).
#[must_use]
pub const fn edit(panel: usize, control: PanelControl) -> Option<PanelEdit> {
    use PanelControl::{Down, Key, Up};
    use PanelEdit as E;
    use Step::{Next, Prev};
    Some(match (panel, control) {
        (0, Key(1)) => E::LaneOption(Next),
        (0, Key(2)) => E::LaneOption(Prev),
        (0, Key(3)) => E::Gauge(Next),
        (0, Key(4)) => E::Gauge(Prev),
        (0, Key(5)) => E::SpeedMode,
        (0, Key(6)) => E::Reference,
        (0, Key(7)) => E::Order,
        (0, Down) => E::Target(Next),
        (0, Up) => E::Target(Prev),
        (1, Key(1)) => E::Assist(AssistItem::ExpandJudge),
        (1, Key(2)) => E::Assist(AssistItem::Constant),
        (1, Key(3)) => E::Assist(AssistItem::JudgeArea),
        (1, Key(4)) => E::Assist(AssistItem::LegacyNote),
        (1, Key(5)) => E::Assist(AssistItem::MarkNote),
        (1, Key(6)) => E::Assist(AssistItem::BpmGuide),
        (1, Key(7)) => E::Assist(AssistItem::NoMine),
        (1, Down) => E::LnMode(Next),
        (1, Up) => E::LnMode(Prev),
        (2, Key(1)) => E::BgaMode(Next),
        (2, Key(2)) => E::BgaMode(Prev),
        (2, Key(3)) => E::BgaExpand(Next),
        (2, Key(4)) => E::BgaExpand(Prev),
        (2, Key(5)) => E::OnFailure(Next),
        (2, Key(6)) => E::CoverOn,
        (2, Key(7)) => E::CoverTarget,
        (2, Down) => E::CoverAmount(Next),
        (2, Up) => E::CoverAmount(Prev),
        _ => return None,
    })
}

/// The values the panels edit, as the select screen holds them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PanelValues {
    /// `[hispeed]` and `[covers]`, through their validated store.
    pub options: PlayOptions,
    /// `lane_option`.
    pub lane_option: LaneOptionSetting,
    pub ln_mode: LnModeSetting,
    pub assist: AssistOptions,
    /// The displayed gauge, by its index in a preset.
    pub gauge: usize,
    /// How many gauges the chosen preset has; none without one.
    pub gauges: usize,
    /// `target`.
    pub target: ScoreTarget,
    /// `on_failure`.
    pub on_failure: FailureAction,
    pub gauge_shift_floor: GaugeShiftFloor,
    /// `[bga]`.
    pub bga: BgaSettings,
    /// The panel's cover target: SUDDEN+ at each entry into selection.
    pub cover: CoverKind,
}

/// `items` stepped once from `at` toward `step`, wrapping at both ends.
fn wrap<T: Copy + PartialEq>(items: &[T], at: T, step: Step) -> T {
    let n = items.len();
    let i = items.iter().position(|&v| v == at).unwrap_or(0);
    let j = match step {
        Step::Next => (i + 1) % n,
        Step::Prev => (i + n - 1) % n,
    };
    items.get(j).copied().unwrap_or(at)
}

impl PanelValues {
    /// Applies `edit`; whether a value changed. A step at a clamped end and
    /// a value the store refuses change nothing. [`PanelEdit::Order`] is
    /// the select screen's and changes nothing here.
    pub fn apply(&mut self, edit: PanelEdit) -> bool {
        let before = *self;
        match edit {
            PanelEdit::Order => {}
            PanelEdit::LaneOption(step) => {
                self.lane_option = wrap(&LaneOptionSetting::ALL, self.lane_option, step);
            }
            PanelEdit::LnMode(step) => {
                self.ln_mode = wrap(&LnModeSetting::ALL, self.ln_mode, step);
            }
            PanelEdit::Assist(item) => {
                let flag = item.flag(&mut self.assist);
                *flag = !*flag;
            }
            PanelEdit::Gauge(step) => {
                if self.gauges > 0 {
                    // An index the preset does not have shows its first.
                    let at = if self.gauge < self.gauges {
                        self.gauge
                    } else {
                        0
                    };
                    self.gauge = match step {
                        Step::Next => (at + 1) % self.gauges,
                        Step::Prev => (at + self.gauges - 1) % self.gauges,
                    };
                }
            }
            PanelEdit::SpeedMode => self.hispeed(|h| {
                h.mode = match h.mode {
                    SpeedMode::Floating => SpeedMode::Classic,
                    SpeedMode::Classic => SpeedMode::Floating,
                };
            }),
            PanelEdit::Reference => self.hispeed(|h| {
                h.reference = wrap(
                    &[
                        HiSpeedReference::Start,
                        HiSpeedReference::Maximum,
                        HiSpeedReference::Main,
                        HiSpeedReference::Minimum,
                    ],
                    h.reference,
                    Step::Next,
                );
            }),
            PanelEdit::Target(step) => {
                let all = ScoreTarget::ALL;
                if let Some(i) = all.iter().position(|&t| t == self.target) {
                    let j = match step {
                        Step::Next => i + 1,
                        Step::Prev => i.wrapping_sub(1),
                    };
                    if let Some(&t) = all.get(j) {
                        self.target = t;
                    }
                }
            }
            PanelEdit::CoverOn => {
                let kind = self.cover;
                self.covers(|c| {
                    let cover = c.get_mut(kind);
                    cover.on = !cover.on;
                });
            }
            PanelEdit::CoverTarget => {
                self.cover = wrap(
                    &[CoverKind::Sudden, CoverKind::Lift, CoverKind::Hidden],
                    self.cover,
                    Step::Next,
                );
            }
            PanelEdit::CoverAmount(step) => {
                let kind = self.cover;
                self.covers(|c| {
                    let cover = c.get_mut(kind);
                    cover.amount = match step {
                        Step::Next => cover.amount.saturating_add(10).min(1000),
                        Step::Prev => cover.amount.saturating_sub(10),
                    };
                });
            }
            PanelEdit::BgaMode(step) => {
                self.bga.mode = wrap(
                    &[BgaMode::On, BgaMode::Autoplay, BgaMode::Off],
                    self.bga.mode,
                    step,
                );
            }
            PanelEdit::BgaExpand(step) => {
                self.bga.expand = wrap(
                    &[BgaExpand::Full, BgaExpand::KeepAspect, BgaExpand::Off],
                    self.bga.expand,
                    step,
                );
            }
            PanelEdit::OnFailure(step) => {
                self.on_failure = wrap(&FailureAction::ALL, self.on_failure, step);
            }
            PanelEdit::GaugeShiftFloor(step) => {
                self.gauge_shift_floor = wrap(&GaugeShiftFloor::ALL, self.gauge_shift_floor, step);
            }
        }
        *self != before
    }

    /// `f` applied to the speed settings, through the store: a value it
    /// refuses changes nothing.
    fn hispeed(&mut self, f: impl FnOnce(&mut crate::hispeed::HiSpeedSettings)) {
        let mut h = self.options.hispeed();
        f(&mut h);
        let _ = self.options.set_hispeed(h);
    }

    /// `f` applied to the covers, through the store.
    fn covers(&mut self, f: impl FnOnce(&mut crate::hispeed::Covers)) {
        let mut c = self.options.covers();
        f(&mut c);
        let _ = self.options.set_covers(c);
    }
}

#[cfg(test)]
mod tests {
    use super::{AssistItem, PanelControl, PanelEdit, PanelValues, Step, edit};
    use crate::bests::ScoreTarget;
    use crate::hispeed::{CoverKind, HiSpeedReference, PlayOptions, SpeedMode};
    use crate::policy::{FailureAction, GaugeShiftFloor};
    use crate::settings::{BgaExpand, BgaMode, BgaSettings, LaneOptionSetting, LnModeSetting};

    fn values() -> PanelValues {
        PanelValues {
            options: PlayOptions::default(),
            lane_option: LaneOptionSetting::Off,
            ln_mode: LnModeSetting::Ln,
            assist: bms_model::AssistOptions::NONE,
            gauge: 0,
            gauges: 3,
            target: ScoreTarget::Max,
            on_failure: FailureAction::Close,
            gauge_shift_floor: GaugeShiftFloor::Normal,
            bga: BgaSettings::default(),
            cover: CoverKind::Sudden,
        }
    }

    #[test]
    fn each_control_edits_its_tables_item() {
        use PanelControl::{Down, Key, Up};
        use PanelEdit as E;
        use Step::{Next, Prev};
        let table: [[Option<PanelEdit>; 9]; 3] = [
            [
                Some(E::LaneOption(Next)),
                Some(E::LaneOption(Prev)),
                Some(E::Gauge(Next)),
                Some(E::Gauge(Prev)),
                Some(E::SpeedMode),
                Some(E::Reference),
                Some(E::Order),
                Some(E::Target(Next)),
                Some(E::Target(Prev)),
            ],
            [
                Some(E::Assist(AssistItem::ExpandJudge)),
                Some(E::Assist(AssistItem::Constant)),
                Some(E::Assist(AssistItem::JudgeArea)),
                Some(E::Assist(AssistItem::LegacyNote)),
                Some(E::Assist(AssistItem::MarkNote)),
                Some(E::Assist(AssistItem::BpmGuide)),
                Some(E::Assist(AssistItem::NoMine)),
                Some(E::LnMode(Next)),
                Some(E::LnMode(Prev)),
            ],
            [
                Some(E::BgaMode(Next)),
                Some(E::BgaMode(Prev)),
                Some(E::BgaExpand(Next)),
                Some(E::BgaExpand(Prev)),
                Some(E::OnFailure(Next)),
                Some(E::CoverOn),
                Some(E::CoverTarget),
                Some(E::CoverAmount(Next)),
                Some(E::CoverAmount(Prev)),
            ],
        ];
        let controls = [
            Key(1),
            Key(2),
            Key(3),
            Key(4),
            Key(5),
            Key(6),
            Key(7),
            Down,
            Up,
        ];
        for (panel, row) in table.iter().enumerate() {
            for (control, want) in controls.iter().zip(row) {
                assert_eq!(edit(panel, *control), *want, "panel {panel} {control:?}");
            }
            // No key 0 or 8, and no fourth panel.
            assert_eq!(edit(panel, Key(0)), None);
            assert_eq!(edit(panel, Key(8)), None);
        }
        for control in controls {
            assert_eq!(edit(3, control), None);
        }
    }

    #[test]
    fn the_ln_mode_wraps_both_ways() {
        let mut v = values();
        let mut seen = Vec::new();
        for _ in 0..3 {
            assert!(v.apply(PanelEdit::LnMode(Step::Next)));
            seen.push(v.ln_mode);
        }
        assert_eq!(
            seen,
            [LnModeSetting::Cn, LnModeSetting::Hcn, LnModeSetting::Ln]
        );
        assert!(v.apply(PanelEdit::LnMode(Step::Prev)));
        assert_eq!(v.ln_mode, LnModeSetting::Hcn);
    }

    #[test]
    fn each_assist_key_toggles_its_own_option_alone() {
        for (i, item) in AssistItem::ALL.into_iter().enumerate() {
            let key = u8::try_from(i + 1).unwrap();
            assert_eq!(
                edit(1, PanelControl::Key(key)),
                Some(PanelEdit::Assist(item))
            );
            let mut v = values();
            assert!(v.apply(PanelEdit::Assist(item)));
            assert_eq!(v.assist.bits(), 1 << i, "{item:?}");
            assert_eq!(
                PanelValues {
                    assist: values().assist,
                    ..v
                },
                values()
            );
            assert!(v.apply(PanelEdit::Assist(item)));
            assert_eq!(v, values());
            let event = 301 + u16::try_from(i).unwrap();
            assert_eq!(AssistItem::of_event(event), Some(item));
            let mut on = bms_model::AssistOptions::NONE;
            *item.flag(&mut on) = true;
            assert!(item.get(on) && !item.get(bms_model::AssistOptions::NONE));
        }
        assert_eq!(AssistItem::of_event(300), None);
        assert_eq!(AssistItem::of_event(308), None);
    }

    /// The order changes no stored value.
    #[test]
    fn the_order_changes_nothing_here() {
        let mut v = values();
        assert!(!v.apply(PanelEdit::Order));
        assert_eq!(v, values());
    }

    /// The lane option steps through OFF, MIRROR, RANDOM, R-RANDOM and
    /// S-RANDOM, wrapping at both ends.
    #[test]
    fn the_lane_option_wraps_through_the_options() {
        let mut v = values();
        let mut seen = Vec::new();
        for _ in 0..5 {
            assert!(v.apply(PanelEdit::LaneOption(Step::Next)));
            seen.push(v.lane_option);
        }
        assert_eq!(
            seen,
            [
                LaneOptionSetting::Mirror,
                LaneOptionSetting::Random,
                LaneOptionSetting::RRandom,
                LaneOptionSetting::SRandom,
                LaneOptionSetting::Off,
            ]
        );
        assert!(v.apply(PanelEdit::LaneOption(Step::Prev)));
        assert_eq!(v.lane_option, LaneOptionSetting::SRandom, "wraps back");
        assert_eq!(
            v,
            PanelValues {
                lane_option: LaneOptionSetting::SRandom,
                ..values()
            }
        );
    }

    #[test]
    fn the_gauge_wraps_around_the_presets_gauges() {
        let mut v = values();
        assert!(v.apply(PanelEdit::Gauge(Step::Prev)));
        assert_eq!(v.gauge, 2, "wraps from the first to the last");
        assert!(v.apply(PanelEdit::Gauge(Step::Next)));
        assert_eq!(v.gauge, 0, "and back");
        // An index the preset does not have steps from its first.
        v.gauge = 7;
        assert!(v.apply(PanelEdit::Gauge(Step::Next)));
        assert_eq!(v.gauge, 1);
        // Without a preset nothing steps.
        v.gauges = 0;
        assert!(!v.apply(PanelEdit::Gauge(Step::Next)));
    }

    #[test]
    fn the_speed_mode_and_reference_cycle() {
        let mut v = values();
        assert!(v.apply(PanelEdit::SpeedMode));
        assert_eq!(v.options.hispeed().mode, SpeedMode::Classic);
        assert!(v.apply(PanelEdit::SpeedMode));
        assert_eq!(v.options.hispeed().mode, SpeedMode::Floating);
        let mut seen = Vec::new();
        for _ in 0..4 {
            assert!(v.apply(PanelEdit::Reference));
            seen.push(v.options.hispeed().reference);
        }
        assert_eq!(
            seen,
            [
                HiSpeedReference::Maximum,
                HiSpeedReference::Main,
                HiSpeedReference::Minimum,
                HiSpeedReference::Start,
            ],
            "wraps from min to start"
        );
    }

    #[test]
    fn the_target_is_clamped_at_both_ends() {
        let mut v = values();
        assert!(v.apply(PanelEdit::Target(Step::Next)));
        assert_eq!(v.target, ScoreTarget::Next);
        assert!(!v.apply(PanelEdit::Target(Step::Next)), "clamped at next");
        assert_eq!(v.target, ScoreTarget::Next);
        v.target = ScoreTarget::A;
        assert!(v.apply(PanelEdit::Target(Step::Prev)));
        assert_eq!(v.target, ScoreTarget::AMinus);
        assert!(!v.apply(PanelEdit::Target(Step::Prev)), "clamped at a-");
        assert_eq!(v.target, ScoreTarget::AMinus);
    }

    /// The switch toggled is the targeted cover's alone, its amount kept.
    #[test]
    fn the_cover_switch_is_the_targeted_ones() {
        let mut v = values();
        let mut covers = v.options.covers();
        covers.lift.amount = 250;
        v.options.set_covers(covers).unwrap();
        for kind in [CoverKind::Sudden, CoverKind::Lift, CoverKind::Hidden] {
            v.cover = kind;
            let all = v.options.covers();
            let before = all.get(kind);
            assert!(v.apply(PanelEdit::CoverOn));
            let mut want = all;
            want.get_mut(kind).on = !before.on;
            assert_eq!(v.options.covers(), want, "only {kind:?}'s switch");
            assert!(v.apply(PanelEdit::CoverOn));
            assert_eq!(v.options.covers(), all);
        }
    }

    /// The target steps SUDDEN+, LIFT, HIDDEN+ and wraps back to SUDDEN+;
    /// the amount steps the targeted cover's.
    #[test]
    fn the_cover_target_wraps_and_aims_the_amount() {
        let mut v = values();
        let mut seen = Vec::new();
        for _ in 0..3 {
            assert!(v.apply(PanelEdit::CoverTarget));
            seen.push(v.cover);
        }
        assert_eq!(
            seen,
            [CoverKind::Lift, CoverKind::Hidden, CoverKind::Sudden],
            "wraps from HIDDEN+ to SUDDEN+"
        );
        assert_eq!(v.options, values().options, "no cover changed");
        assert!(v.apply(PanelEdit::CoverTarget));
        assert_eq!(v.cover, CoverKind::Lift);
        // The amount steps whether the switch is on or off.
        assert!(!v.options.covers().lift.on);
        assert!(v.apply(PanelEdit::CoverAmount(Step::Next)));
        assert_eq!(v.options.covers().lift.amount, 10);
        assert_eq!(v.options.covers().sudden.amount, 0);
        assert!(v.apply(PanelEdit::CoverAmount(Step::Prev)));
        assert!(!v.apply(PanelEdit::CoverAmount(Step::Prev)), "clamped at 0");
        assert_eq!(v.options.covers().lift.amount, 0);
        let mut covers = v.options.covers();
        covers.lift.amount = 995;
        v.options.set_covers(covers).unwrap();
        assert!(v.apply(PanelEdit::CoverAmount(Step::Next)));
        assert_eq!(
            v.options.covers().lift.amount,
            1000,
            "a step past reaches it"
        );
        assert!(
            !v.apply(PanelEdit::CoverAmount(Step::Next)),
            "clamped at 1000"
        );
    }

    #[test]
    fn the_bga_and_failure_settings_cycle() {
        let mut v = values();
        let mut modes = Vec::new();
        for _ in 0..3 {
            assert!(v.apply(PanelEdit::BgaMode(Step::Next)));
            modes.push(v.bga.mode);
        }
        assert_eq!(modes, [BgaMode::Autoplay, BgaMode::Off, BgaMode::On]);
        assert!(v.apply(PanelEdit::BgaMode(Step::Prev)));
        assert_eq!(v.bga.mode, BgaMode::Off, "wraps back from on");
        let mut expands = Vec::new();
        for _ in 0..3 {
            assert!(v.apply(PanelEdit::BgaExpand(Step::Next)));
            expands.push(v.bga.expand);
        }
        assert_eq!(
            expands,
            [BgaExpand::Off, BgaExpand::Full, BgaExpand::KeepAspect],
            "wraps from off to full"
        );
        assert!(v.apply(PanelEdit::BgaExpand(Step::Prev)));
        assert_eq!(v.bga.expand, BgaExpand::Full);
        let mut failures = Vec::new();
        for _ in 0..3 {
            assert!(v.apply(PanelEdit::OnFailure(Step::Next)));
            failures.push(v.on_failure);
        }
        assert_eq!(
            failures,
            [
                FailureAction::PlayToEnd,
                FailureAction::AutoShift,
                FailureAction::Close
            ],
            "wraps from auto-shift to close"
        );
        assert!(v.apply(PanelEdit::OnFailure(Step::Prev)));
        assert_eq!(v.on_failure, FailureAction::AutoShift);
        let mut floors = Vec::new();
        for _ in 0..3 {
            assert!(v.apply(PanelEdit::GaugeShiftFloor(Step::Next)));
            floors.push(v.gauge_shift_floor);
        }
        assert_eq!(
            floors,
            [
                GaugeShiftFloor::AssistEasy,
                GaugeShiftFloor::Easy,
                GaugeShiftFloor::Normal
            ],
            "wraps from normal to assist-easy"
        );
        assert!(v.apply(PanelEdit::GaugeShiftFloor(Step::Prev)));
        assert_eq!(v.gauge_shift_floor, GaugeShiftFloor::Easy);
    }
}
