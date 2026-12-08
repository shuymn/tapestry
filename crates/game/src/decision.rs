use bms_model::{Deadline, TimeUs};

use crate::PreparationRefusal;

pub const DECISION_TIME: TimeUs = TimeUs(1_500_000);

pub const DECISION_INPUT: TimeUs = TimeUs(500_000);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct DecisionLifetime(pub u64);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DecisionShown {
    BuiltIn,
    Skin {
        slot: u8,
        generation: u64,
        scene: TimeUs,
        fadeout: TimeUs,
        input: TimeUs,
    },
}

impl DecisionShown {
    #[must_use]
    pub const fn time(self) -> TimeUs {
        match self {
            Self::BuiltIn => DECISION_TIME,
            Self::Skin { scene, fadeout, .. } => TimeUs(scene.0.saturating_add(fadeout.0)),
        }
    }

    #[must_use]
    pub const fn fadeout(self) -> TimeUs {
        match self {
            Self::BuiltIn => TimeUs(0),
            Self::Skin { fadeout, .. } => fadeout,
        }
    }

    #[must_use]
    pub const fn leave(self) -> TimeUs {
        let time = self.time();
        let input = match self {
            Self::BuiltIn => DECISION_INPUT,
            Self::Skin { input, .. } => input,
        };
        if input.0 < time.0 {
            TimeUs(if input.0 > 0 { input.0 } else { 0 })
        } else {
            time
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DecisionCommand {
    Skip,
    Cancel,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DecisionPresses {
    pub skip: Option<TimeUs>,
    pub cancel: Option<TimeUs>,
}

impl DecisionPresses {
    pub fn note(&mut self, kind: DecisionCommand, at: TimeUs) {
        let slot = match kind {
            DecisionCommand::Skip => &mut self.skip,
            DecisionCommand::Cancel => &mut self.cancel,
        };
        *slot = Some(slot.map_or(at, |s| TimeUs(s.0.min(at.0))));
    }
}

#[must_use]
#[derive(Debug, PartialEq, Eq)]
pub struct DecisionTakeover {
    pub lifetime: DecisionLifetime,
    pub at: TimeUs,
    pub why: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Origin {
    Read,
    Load,
    Ready,
    Jobs,
    Waiting,
    Loading,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reply {
    Refusal,
    Fatal,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    Continue,
    Step,
    End,
    Return,
    Back,
}

impl Verdict {
    #[must_use]
    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    pub const fn leaves(self) -> bool {
        matches!(self, Self::End | Self::Return | Self::Back)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Served<T> {
    Done(T),
    Left(Verdict),
}

#[must_use]
#[derive(Debug, PartialEq, Eq)]
pub struct Decision {
    deadline: Option<Deadline>,
    origin: TimeUs,
    shown: Option<DecisionShown>,
    lifetime: Option<DecisionLifetime>,
    practice: bool,
    stepped: bool,
    latched: bool,
    waiting: bool,
    leave: TimeUs,
    accepted: Option<DecisionCommand>,
    fade: Option<TimeUs>,
    left: Option<Verdict>,
    refusal: Option<PreparationRefusal>,
}

impl Decision {
    pub const fn off() -> Self {
        Self {
            deadline: None,
            origin: TimeUs(0),
            shown: None,
            lifetime: None,
            practice: false,
            stepped: false,
            latched: false,
            waiting: false,
            leave: TimeUs(0),
            accepted: None,
            fade: None,
            left: None,
            refusal: None,
        }
    }

    pub fn begin(
        now: TimeUs,
        lifetime: DecisionLifetime,
        shown: Option<DecisionShown>,
        practice: bool,
    ) -> Self {
        Self {
            deadline: shown.map(|s| Deadline::after(now, s.time())),
            leave: shown.map_or(now, |s| Deadline::after(now, s.leave()).at()),
            origin: now,
            shown,
            lifetime: shown.map(|_| lifetime),
            practice,
            ..Self::off()
        }
    }

    #[must_use]
    pub const fn on(&self) -> bool {
        self.deadline.is_some()
    }

    #[must_use]
    pub const fn deadline(&self) -> Option<TimeUs> {
        match self.deadline {
            Some(d) => Some(d.at()),
            None => None,
        }
    }

    #[must_use]
    pub const fn origin(&self) -> TimeUs {
        self.origin
    }

    #[must_use]
    pub const fn takeover_deadline(&self) -> TimeUs {
        Deadline::after(self.origin, DECISION_TIME).at()
    }

    #[must_use]
    pub const fn shown(&self) -> Option<DecisionShown> {
        self.shown
    }

    #[must_use]
    pub const fn lifetime(&self) -> Option<DecisionLifetime> {
        self.lifetime
    }

    pub fn apply_takeover(&mut self, takeover: DecisionTakeover, now: TimeUs) -> bool {
        if self.lifetime != Some(takeover.lifetime) {
            return false;
        }
        self.shown = Some(DecisionShown::BuiltIn);
        if self.accepted.is_some() {
            if let Some(d) = self.deadline
                && !d.passed(now)
            {
                self.deadline = Some(Deadline::at_time(now));
            }
            return true;
        }
        let deadline = Deadline::after(self.origin, DECISION_TIME);
        self.deadline = Some(deadline);
        self.leave = Deadline::after(self.origin, DecisionShown::BuiltIn.leave()).at();
        if !deadline.passed(now) {
            self.waiting = false;
        }
        true
    }

    #[must_use]
    pub const fn practice(&self) -> bool {
        self.practice
    }

    #[must_use]
    pub const fn stepped(&self) -> bool {
        self.stepped
    }

    #[must_use]
    pub const fn latched(&self) -> bool {
        self.latched
    }

    #[must_use]
    pub const fn waiting(&self) -> bool {
        self.waiting
    }

    #[must_use]
    pub const fn leave_time(&self) -> TimeUs {
        self.leave
    }

    #[must_use]
    pub const fn accepted(&self) -> Option<DecisionCommand> {
        self.accepted
    }

    #[must_use]
    pub const fn fade(&self) -> Option<TimeUs> {
        self.fade
    }

    #[must_use]
    pub const fn accepts_from(&self) -> Option<TimeUs> {
        let Some(deadline) = self.deadline else {
            return None;
        };
        if self.stepped || self.lifetime.is_none() {
            return None;
        }
        match self.accepted {
            None => Some(self.leave),
            Some(DecisionCommand::Skip) if self.practice => Some(deadline.at()),
            Some(_) => None,
        }
    }

    pub fn press(&mut self, presses: DecisionPresses, now: TimeUs) -> Option<DecisionCommand> {
        self.press_if(presses, now, |_| true)
    }

    pub fn press_if(
        &mut self,
        presses: DecisionPresses,
        now: TimeUs,
        claim: impl FnOnce(DecisionCommand) -> bool,
    ) -> Option<DecisionCommand> {
        use DecisionCommand::{Cancel, Skip};
        let from = self.accepts_from()?;
        let deadline = self.deadline?;
        let practice = self.practice;
        let ok = |at: Option<TimeUs>| {
            at.filter(|at| at.0 >= from.0 && (practice || at.0 < deadline.at().0))
        };
        let (skip, cancel) = (ok(presses.skip), ok(presses.cancel));
        let command = match self.accepted {
            None => match (skip, cancel) {
                (Some(s), Some(c)) if s.0 < c.0 => Skip,
                (_, Some(_)) => Cancel,
                (Some(_), None) => Skip,
                (None, None) => return None,
            },
            Some(Skip) if cancel.is_some() && deadline.passed(now) => Cancel,
            Some(_) => return None,
        };
        if !claim(command) {
            return None;
        }
        let first = self.accepted.is_none();
        self.accepted = Some(command);
        let fadeout = self.shown.map_or(TimeUs(0), DecisionShown::fadeout);
        let fade_start = deadline.at().0.saturating_sub(fadeout.0);
        if first && now.0 < fade_start {
            self.deadline = Some(Deadline::after(now, fadeout));
            self.fade = Some(now);
        }
        Some(command)
    }

    #[must_use]
    pub fn past(&self, now: TimeUs) -> bool {
        self.deadline.is_none_or(|d| d.passed(now))
    }

    #[must_use]
    pub const fn left(&self) -> Option<Verdict> {
        self.left
    }

    pub const fn take_left(&mut self) -> Option<Verdict> {
        self.left.take()
    }

    pub const fn leave(&mut self, verdict: Verdict) {
        self.left = Some(verdict);
        self.lifetime = None;
    }

    pub fn classify(
        &mut self,
        origin: Origin,
        now: TimeUs,
        terminal: bool,
        reply: Option<Reply>,
    ) -> Verdict {
        let seen = self.route(origin, now, terminal, reply);
        if seen.leaves() {
            self.lifetime = None;
        }
        seen
    }

    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    pub const fn commit_step(&mut self) {
        self.stepped = true;
        self.waiting = false;
        self.lifetime = None;
    }

    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    pub fn refuse_step(&mut self, why: PreparationRefusal) -> Verdict {
        self.latched = true;
        self.lifetime = None;
        self.refusal = Some(why);
        Verdict::Return
    }

    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    pub fn take_refusal(&mut self) -> Option<PreparationRefusal> {
        self.refusal.take()
    }

    fn route(
        &mut self,
        origin: Origin,
        now: TimeUs,
        terminal: bool,
        reply: Option<Reply>,
    ) -> Verdict {
        if terminal || reply == Some(Reply::Fatal) {
            return Verdict::End;
        }
        if self.accepted == Some(DecisionCommand::Cancel)
            && self.deadline.is_some_and(|d| d.passed(now))
        {
            return Verdict::Back;
        }
        if reply == Some(Reply::Refusal) {
            self.latched = true;
            if matches!(origin, Origin::Loading | Origin::Waiting) || self.deadline.is_none() {
                return Verdict::Return;
            }
        }
        if let Some(deadline) = self.deadline
            && deadline.passed(now)
        {
            if self.latched {
                return Verdict::Return;
            }
            if !self.stepped {
                if self.practice && origin == Origin::Read {
                    self.waiting = true;
                } else {
                    return Verdict::Step;
                }
            }
        }
        Verdict::Continue
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(ms: i64) -> TimeUs {
        TimeUs(ms * 1_000)
    }

    fn play() -> Decision {
        Decision::begin(
            at(0),
            DecisionLifetime(1),
            Some(DecisionShown::BuiltIn),
            false,
        )
    }

    fn practice() -> Decision {
        Decision::begin(
            at(0),
            DecisionLifetime(1),
            Some(DecisionShown::BuiltIn),
            true,
        )
    }

    #[test]
    fn a_command_is_accepted_only_when_claimed() {
        let mut d = practice();
        let presses = DecisionPresses {
            skip: Some(at(1_500)),
            cancel: Some(at(1_500)),
        };
        let mut asked = None;
        let refused = d.press_if(presses, at(1_500), |c| {
            asked = Some(c);
            false
        });
        assert_eq!(refused, None);
        assert_eq!(asked, Some(DecisionCommand::Cancel));
        assert_eq!(d.accepted(), None);
        assert_eq!(d.deadline(), Some(at(1_500)));
        assert_eq!(d.accepts_from(), Some(at(500)));
        let skin = DecisionShown::Skin {
            slot: 1,
            generation: 1,
            scene: at(1_000),
            fadeout: at(500),
            input: at(100),
        };
        let mut d = Decision::begin(at(0), DecisionLifetime(1), Some(skin), false);
        let presses = DecisionPresses {
            skip: Some(at(200)),
            cancel: None,
        };
        assert_eq!(d.press_if(presses, at(300), |_| false), None);
        assert_eq!((d.accepted(), d.fade()), (None, None));
        assert_eq!(d.deadline(), Some(at(1_500)));
        assert_eq!(
            d.press_if(presses, at(300), |c| c == DecisionCommand::Skip),
            Some(DecisionCommand::Skip)
        );
        assert_eq!(d.fade(), Some(at(300)));
    }

    #[test]
    fn past_turns_at_the_deadline() {
        let shown = DecisionShown::Skin {
            slot: 1,
            generation: 7,
            scene: TimeUs(1_000_000),
            fadeout: TimeUs(250_041),
            input: TimeUs(0),
        };
        let mut d = Decision::begin(TimeUs(2_000), DecisionLifetime(1), Some(shown), false);
        let due = TimeUs(1_252_041);
        assert_eq!(d.deadline(), Some(due));
        assert!(!d.past(TimeUs(due.0 - 1)));
        assert!(d.past(due));
        assert_eq!(
            d.classify(Origin::Load, TimeUs(due.0 - 1), false, None),
            Verdict::Continue
        );
        assert_eq!(d.classify(Origin::Load, due, false, None), Verdict::Step);
    }

    #[test]
    fn off_continues_and_returns_a_refusal_at_once() {
        let mut d = Decision::off();
        assert_eq!(
            d.classify(Origin::Read, at(10_000), false, None),
            Verdict::Continue
        );
        assert_eq!(
            d.classify(Origin::Load, at(0), false, Some(Reply::Refusal)),
            Verdict::Return
        );
    }

    #[test]
    fn terminal_then_refusal_then_the_deadline() {
        let mut d = play();
        assert_eq!(
            d.classify(Origin::Load, at(1_500), true, Some(Reply::Refusal)),
            Verdict::End
        );
        let mut d = play();
        assert_eq!(
            d.classify(Origin::Read, at(1_500), false, Some(Reply::Fatal)),
            Verdict::End
        );
        assert!(!d.stepped());
        let mut d = play();
        assert_eq!(
            d.classify(Origin::Read, at(1_500), false, Some(Reply::Refusal)),
            Verdict::Return
        );
        assert!(!d.stepped(), "no loading state");
        let mut d = play();
        assert_eq!(
            d.classify(Origin::Read, at(1_499), false, Some(Reply::Refusal)),
            Verdict::Continue,
            "held to the deadline"
        );
        assert_eq!(
            d.classify(Origin::Ready, at(1_500), false, None),
            Verdict::Return
        );
    }

    #[test]
    fn the_step_runs_once_then_refusals_return_at_once() {
        let mut d = play();
        assert_eq!(
            d.classify(Origin::Load, at(1_499), false, None),
            Verdict::Continue
        );
        assert_eq!(
            d.classify(Origin::Load, at(1_500), false, None),
            Verdict::Step
        );
        d.commit_step();
        assert_eq!(
            d.classify(Origin::Load, at(1_600), false, None),
            Verdict::Continue
        );
        assert_eq!(
            d.classify(Origin::Loading, at(1_700), false, Some(Reply::Refusal)),
            Verdict::Return
        );
    }

    fn cancel(ms: i64) -> DecisionPresses {
        DecisionPresses {
            skip: None,
            cancel: Some(at(ms)),
        }
    }

    fn skip(ms: i64) -> DecisionPresses {
        DecisionPresses {
            skip: Some(at(ms)),
            cancel: None,
        }
    }

    #[test]
    fn a_late_practice_read_waits_and_a_cancel_goes_back_past_the_time() {
        let mut d = practice();
        assert_eq!(d.accepts_from(), Some(at(500)));
        assert_eq!(d.press(cancel(499), at(1_600)), None, "observed before");
        assert_eq!(
            d.classify(Origin::Read, at(1_000), false, None),
            Verdict::Continue
        );
        assert_eq!(
            d.classify(Origin::Read, at(1_500), false, None),
            Verdict::Continue
        );
        assert!(d.waiting());
        assert_eq!(d.press(skip(1_550), at(1_550)), Some(DecisionCommand::Skip));
        assert_eq!(d.fade(), None, "past the fade-out a skip changes nothing");
        assert_eq!(
            d.classify(Origin::Read, at(1_560), false, None),
            Verdict::Continue
        );
        assert_eq!(
            d.press(cancel(1_600), at(1_600)),
            Some(DecisionCommand::Cancel),
            "an accepted skip whose fade-out has played does not block it"
        );
        assert_eq!(
            d.classify(Origin::Read, at(1_600), false, None),
            Verdict::Back
        );
        let mut d = practice();
        assert_eq!(
            d.classify(Origin::Read, at(1_500), false, None),
            Verdict::Continue
        );
        assert_eq!(
            d.classify(Origin::Jobs, at(1_700), false, None),
            Verdict::Step
        );
        d.commit_step();
        assert!(!d.waiting());
        assert_eq!(
            d.classify(Origin::Waiting, at(1_550), false, Some(Reply::Refusal)),
            Verdict::Return
        );
    }

    #[test]
    fn a_read_in_time_steps_at_the_deadline() {
        let mut d = practice();
        assert_eq!(
            d.classify(Origin::Jobs, at(900), false, None),
            Verdict::Continue
        );
        assert_eq!(
            d.classify(Origin::Jobs, at(1_500), false, None),
            Verdict::Step
        );
    }

    fn skin(scene: i64, fadeout: i64) -> DecisionShown {
        skin_input(scene, fadeout, 0)
    }

    fn skin_input(scene: i64, fadeout: i64, input: i64) -> DecisionShown {
        DecisionShown::Skin {
            slot: 1,
            generation: 7,
            scene: at(scene),
            fadeout: at(fadeout),
            input: at(input),
        }
    }

    #[test]
    fn the_built_in_presentation_is_skipped_and_cancelled_as_a_skin() {
        let input = DECISION_INPUT.0 / 1_000;
        let mut d = play();
        assert_eq!(d.leave_time(), at(input));
        for presses in [skip(input - 1), cancel(input - 1)] {
            assert_eq!(d.press(presses, at(input + 100)), None, "{presses:?}");
        }
        assert_eq!(
            d.press(skip(input), at(input + 100)),
            Some(DecisionCommand::Skip)
        );
        assert_eq!(d.deadline(), Some(at(input + 100)));
        assert_eq!(
            d.classify(Origin::Load, at(input + 100), false, None),
            Verdict::Step
        );
        let mut d = play();
        assert_eq!(
            d.press(cancel(input), at(input + 100)),
            Some(DecisionCommand::Cancel)
        );
        assert_eq!(
            d.classify(Origin::Load, at(input + 100), false, None),
            Verdict::Back
        );
        let mut d = play();
        for presses in [skip(1_500), cancel(1_500)] {
            assert_eq!(d.press(presses, at(1_500)), None, "{presses:?}");
        }
        assert_eq!(
            d.classify(Origin::Load, at(1_500), false, None),
            Verdict::Step
        );
    }

    #[test]
    fn a_skip_past_the_input_time_starts_the_fade_out() {
        let mut d = Decision::begin(
            at(0),
            DecisionLifetime(1),
            Some(skin_input(2_000, 500, 800)),
            false,
        );
        assert_eq!(d.leave_time(), at(800));
        assert_eq!(d.press(skip(799), at(1_000)), None, "before the input time");
        assert_eq!(d.accepted(), None);
        assert_eq!(d.press(skip(800), at(1_000)), Some(DecisionCommand::Skip));
        assert_eq!(d.fade(), Some(at(1_000)));
        assert_eq!(d.deadline(), Some(at(1_500)));
        assert_eq!(d.accepts_from(), None);
        assert_eq!(d.press(cancel(1_100), at(1_100)), None, "the first decides");
        assert_eq!(
            d.classify(Origin::Load, at(1_499), false, None),
            Verdict::Continue
        );
        assert_eq!(
            d.classify(Origin::Load, at(1_500), false, None),
            Verdict::Step
        );
    }

    #[test]
    fn a_cancel_goes_back_once_its_fade_out_has_played() {
        let begun = || {
            Decision::begin(
                at(0),
                DecisionLifetime(1),
                Some(skin_input(2_000, 500, 800)),
                false,
            )
        };
        let mut d = begun();
        let both = DecisionPresses {
            skip: Some(at(950)),
            cancel: Some(at(900)),
        };
        assert_eq!(d.press(both, at(1_000)), Some(DecisionCommand::Cancel));
        assert_eq!(d.deadline(), Some(at(1_500)));
        assert_eq!(
            d.classify(Origin::Load, at(1_200), false, Some(Reply::Refusal)),
            Verdict::Continue
        );
        assert_eq!(
            d.classify(Origin::Load, at(1_500), false, None),
            Verdict::Back
        );
        let mut d = begun();
        assert_eq!(
            d.press(cancel(2_100), at(2_100)),
            Some(DecisionCommand::Cancel)
        );
        assert_eq!(d.fade(), None, "the fade-out already runs");
        assert_eq!(d.deadline(), Some(at(2_500)));
        assert_eq!(
            d.classify(Origin::Ready, at(2_500), false, None),
            Verdict::Back
        );
        let mut d = begun();
        assert_eq!(d.press(cancel(2_500), at(2_500)), None);
    }

    #[test]
    fn a_practice_skip_then_a_cancel_once_its_fade_out_has_played() {
        let mut d = Decision::begin(
            at(0),
            DecisionLifetime(1),
            Some(skin_input(1_000, 500, 200)),
            true,
        );
        assert_eq!(d.press(skip(300), at(300)), Some(DecisionCommand::Skip));
        assert_eq!(d.deadline(), Some(at(800)));
        assert_eq!(d.accepts_from(), Some(at(800)));
        assert_eq!(d.press(cancel(700), at(900)), None, "during the fade-out");
        assert_eq!(
            d.classify(Origin::Read, at(800), false, None),
            Verdict::Continue
        );
        assert!(d.waiting());
        assert_eq!(d.press(cancel(900), at(900)), Some(DecisionCommand::Cancel));
        assert_eq!(
            d.classify(Origin::Read, at(900), false, None),
            Verdict::Back
        );
        let mut d = Decision::begin(
            at(0),
            DecisionLifetime(1),
            Some(skin_input(1_000, 500, 200)),
            true,
        );
        assert_eq!(d.press(skip(300), at(300)), Some(DecisionCommand::Skip));
        assert_eq!(
            d.classify(Origin::Jobs, at(800), false, None),
            Verdict::Step
        );
    }

    #[test]
    fn a_takeover_keeps_an_accepted_command() {
        let begun = |practice| {
            Decision::begin(
                at(0),
                DecisionLifetime(1),
                Some(skin_input(2_000, 500, 800)),
                practice,
            )
        };
        let mut d = begun(false);
        assert_eq!(d.press(skip(900), at(1_000)), Some(DecisionCommand::Skip));
        assert!(d.apply_takeover(takeover(1, 1_100), at(1_100)));
        assert_eq!(d.deadline(), Some(at(1_100)));
        assert_eq!(
            d.classify(Origin::Load, at(1_100), false, None),
            Verdict::Step
        );
        let mut d = begun(true);
        assert_eq!(
            d.press(cancel(900), at(1_000)),
            Some(DecisionCommand::Cancel)
        );
        assert!(d.apply_takeover(takeover(1, 1_100), at(1_100)));
        assert_eq!(
            d.classify(Origin::Read, at(1_100), false, None),
            Verdict::Back
        );
        let mut d = begun(true);
        assert_eq!(d.press(skip(900), at(1_000)), Some(DecisionCommand::Skip));
        assert!(d.apply_takeover(takeover(1, 1_100), at(1_100)));
        assert_eq!(
            d.classify(Origin::Read, at(1_100), false, None),
            Verdict::Continue
        );
        assert!(d.waiting());
        let mut d = begun(false);
        assert!(d.apply_takeover(takeover(1, 100), at(100)));
        assert_eq!(d.leave_time(), at(DECISION_INPUT.0 / 1_000));
        assert_eq!(d.press(skip(499), at(600)), None);
        assert_eq!(d.press(skip(600), at(700)), Some(DecisionCommand::Skip));
        assert_eq!(d.deadline(), Some(at(700)));
    }

    #[test]
    fn the_leave_time_is_at_most_the_screen_s_time() {
        assert_eq!(skin_input(1_000, 500, 3_000).leave(), at(1_500));
        assert_eq!(skin_input(1_000, 500, 0).leave(), at(0));
        assert_eq!(DecisionShown::BuiltIn.leave(), DECISION_INPUT);
    }

    fn takeover(lifetime: u64, ms: i64) -> DecisionTakeover {
        DecisionTakeover {
            lifetime: DecisionLifetime(lifetime),
            at: at(ms),
            why: String::new(),
        }
    }

    #[test]
    fn a_skin_s_deadline_is_its_scene_plus_fadeout() {
        let mut d = Decision::begin(
            at(7_000),
            DecisionLifetime(3),
            Some(skin(2_500, 500)),
            false,
        );
        assert_eq!(d.origin(), at(7_000));
        assert_eq!(d.lifetime(), Some(DecisionLifetime(3)));
        assert_eq!(
            d.classify(Origin::Load, at(9_999), false, None),
            Verdict::Continue
        );
        assert_eq!(
            d.classify(Origin::Load, at(10_000), false, None),
            Verdict::Step
        );
        assert_eq!(
            d.lifetime(),
            Some(DecisionLifetime(3)),
            "classified, not committed"
        );
        d.commit_step();
        assert_eq!(d.lifetime(), None, "the step ends the lifetime");
        let off = Decision::begin(at(7_000), DecisionLifetime(3), None, false);
        assert!(!off.on());
        assert_eq!(off.lifetime(), None, "no screen, no lifetime");
    }

    #[test]
    fn a_takeover_applies_only_to_the_active_lifetime() {
        let begun =
            || Decision::begin(at(7_000), DecisionLifetime(3), Some(skin(2_500, 500)), true);
        let mut d = begun();
        assert!(!d.apply_takeover(takeover(4, 8_000), at(8_000)));
        assert_eq!(d.deadline(), Some(at(10_000)));
        let armed = d.takeover_deadline();
        assert!(d.apply_takeover(takeover(3, 8_000), at(8_000)));
        assert_eq!(d.deadline(), Some(at(8_500)));
        assert_eq!(d.deadline(), Some(armed));
        assert_eq!(d.shown(), Some(DecisionShown::BuiltIn));
        assert_eq!(d.origin(), at(7_000));
        let mut d = begun();
        assert_eq!(
            d.classify(Origin::Jobs, at(10_000), false, None),
            Verdict::Step
        );
        d.commit_step();
        assert!(!d.apply_takeover(takeover(3, 10_100), at(10_100)));
        assert_eq!(d.deadline(), Some(at(10_000)));
        let mut d = begun();
        d.leave(Verdict::End);
        assert!(!d.apply_takeover(takeover(3, 8_000), at(8_000)));
        assert_eq!(d.deadline(), Some(at(10_000)));
        let mut d = begun();
        assert_eq!(
            d.classify(Origin::Read, at(8_000), true, None),
            Verdict::End
        );
        assert!(
            !d.apply_takeover(takeover(3, 8_000), at(8_000)),
            "a leaving verdict ends the lifetime"
        );
    }

    #[test]
    fn a_step_is_committed_or_refused_by_its_caller() {
        let mut d = play();
        assert_eq!(
            d.classify(Origin::Load, at(1_500), false, None),
            Verdict::Step
        );
        assert!(!d.stepped());
        assert_eq!(
            d.classify(Origin::Load, at(1_501), false, None),
            Verdict::Step,
            "classified again until committed"
        );
        d.commit_step();
        assert!(d.stepped());
        let mut d = play();
        assert_eq!(
            d.classify(Origin::Load, at(1_500), false, None),
            Verdict::Step
        );
        let why = PreparationRefusal {
            location: None,
            reason: "refused at the step".to_owned(),
        };
        assert_eq!(d.refuse_step(why.clone()), Verdict::Return);
        assert_eq!(d.take_refusal(), Some(why));
        assert_eq!(d.take_refusal(), None);
        assert!(!d.stepped(), "left unstepped");
        assert!(d.latched());
        assert_eq!(d.lifetime(), None);
        assert_eq!(
            d.classify(Origin::Ready, at(1_600), false, None),
            Verdict::Return
        );
    }

    #[test]
    fn a_lengthening_takeover_ends_the_wait_until_its_deadline() {
        let mut d = Decision::begin(at(0), DecisionLifetime(1), Some(skin(1_000, 0)), true);
        assert_eq!(
            d.classify(Origin::Read, at(1_000), false, None),
            Verdict::Continue
        );
        assert!(d.waiting());
        assert!(d.apply_takeover(takeover(1, 1_200), at(1_200)));
        assert!(!d.waiting());
        assert_eq!(
            d.classify(Origin::Read, at(1_300), false, None),
            Verdict::Continue
        );
        assert!(!d.waiting(), "before its deadline");
        assert_eq!(
            d.classify(Origin::Read, at(1_500), false, None),
            Verdict::Continue
        );
        assert!(d.waiting());
        let mut d = Decision::begin(at(0), DecisionLifetime(1), Some(skin(1_000, 0)), true);
        assert_eq!(
            d.classify(Origin::Read, at(1_000), false, None),
            Verdict::Continue
        );
        assert!(d.apply_takeover(takeover(1, 1_200), at(1_200)));
        assert_eq!(
            d.press(cancel(1_300), at(1_300)),
            Some(DecisionCommand::Cancel)
        );
        assert_eq!(
            d.classify(Origin::Read, at(1_300), false, None),
            Verdict::Back
        );
    }
}
