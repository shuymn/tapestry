//! The decision screen's state (design.md "Play Lifecycle", the decision
//! screen): from a chart's choice to its deadline, every look and every
//! reply between the choice and the practice page or the loading state's
//! opening is classified here, at one point, in one order (terminal causes
//! first, then latched refusals, then the deadline's route), so no wait can
//! act on a reply before it.
//!
//! The state is pure: the caller supplies the time and its looks (a
//! terminal cause, the presses taken, [`DecisionPresses`]) and acts on
//! the [`Verdict`]. The App
//! serves it between its own waits; a rig serves it inside the waits it
//! owns, through the same [`Decision`] moved to it and back.
//!
//! The presentation is chosen once, at the choice ([`DecisionShown`]); a
//! decision skin that cannot draw after it is taken over by the built-in
//! presentation ([`Decision::apply_takeover`]), named by the screen's
//! [`DecisionLifetime`], so a takeover of a screen that ended changes
//! nothing.

use bms_model::{Deadline, TimeUs};

use crate::PreparationRefusal;

/// The built-in presentation's time from the choice (design.md "Play
/// Lifecycle", the decision screen).
pub const DECISION_TIME: TimeUs = TimeUs(1_500_000);

/// The built-in presentation's input time from the choice: its leave
/// time, from which it is skipped and cancelled as a decision skin is
/// (design.md "Play Lifecycle", leaving the decision screen early).
pub const DECISION_INPUT: TimeUs = TimeUs(500_000);

/// One decision screen's lifetime: minted by App at the choice, before
/// the rig chooses its presentation, so whatever the rig claims for the
/// screen is named by it, and a takeover is applied only to the lifetime
/// that is still active.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct DecisionLifetime(pub u64);

/// The presentation a decision screen shows, chosen once, at the choice
/// (design.md "Play Lifecycle", the decision screen).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DecisionShown {
    /// The built-in presentation, for [`DECISION_TIME`], left from
    /// [`DECISION_INPUT`] on.
    BuiltIn,
    /// The decision skin, drawing the prepared labels of `slot`'s
    /// generation `generation`: its fade-out starts at the choice plus `scene`,
    /// and the screen ends at the choice plus `scene` plus `fadeout`; a
    /// command acts from the choice plus `input` on.
    Skin {
        /// The label slot the choice claimed.
        slot: u8,
        /// The labels' generation in that slot.
        generation: u64,
        /// The skin's scene time.
        scene: TimeUs,
        /// The skin's fade-out time.
        fadeout: TimeUs,
        /// The skin's input time.
        input: TimeUs,
    },
}

impl DecisionShown {
    /// How long the screen lasts from the choice.
    #[must_use]
    pub const fn time(self) -> TimeUs {
        match self {
            Self::BuiltIn => DECISION_TIME,
            Self::Skin { scene, fadeout, .. } => TimeUs(scene.0.saturating_add(fadeout.0)),
        }
    }

    /// How long its fade-out plays: none for the built-in presentation.
    #[must_use]
    pub const fn fadeout(self) -> TimeUs {
        match self {
            Self::BuiltIn => TimeUs(0),
            Self::Skin { fadeout, .. } => fadeout,
        }
    }

    /// When a command acts from, after the choice: its input time (a
    /// skin's declaration, the built-in presentation's [`DECISION_INPUT`]),
    /// at most its whole time (design.md "Play Lifecycle", leaving the
    /// decision screen early).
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

/// A player's command on the decision screen (design.md "Play Lifecycle",
/// leaving the decision screen early).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DecisionCommand {
    /// A white key or Enter: the screen ends once its fade-out has
    /// played, on the route chosen at the choice.
    Skip,
    /// Escape, a black key, the quit key, or START and SELECT pressed
    /// together: back to selection once the fade-out has played.
    Cancel,
}

/// The presses a look took, each kind's earliest observed at or after the
/// time it asked from ([`Decision::accepts_from`]), by when it was
/// observed: what [`Decision::press`] decides on.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DecisionPresses {
    /// The earliest skip.
    pub skip: Option<TimeUs>,
    /// The earliest cancel.
    pub cancel: Option<TimeUs>,
}

impl DecisionPresses {
    /// A `kind` press observed at `at`, kept when it is the earliest.
    pub fn note(&mut self, kind: DecisionCommand, at: TimeUs) {
        let slot = match kind {
            DecisionCommand::Skip => &mut self.skip,
            DecisionCommand::Cancel => &mut self.cancel,
        };
        *slot = Some(slot.map_or(at, |s| TimeUs(s.0.min(at.0))));
    }
}

/// The decision skin of `lifetime` cannot draw any more (refused at `at`,
/// for `why`): the built-in presentation takes over
/// ([`Decision::apply_takeover`]).
#[must_use]
#[derive(Debug, PartialEq, Eq)]
pub struct DecisionTakeover {
    /// The lifetime whose skin was refused.
    pub lifetime: DecisionLifetime,
    /// When it was refused, on the rig's clock.
    pub at: TimeUs,
    /// Why.
    pub why: String,
}

/// Where the decision screen is when it looks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Origin {
    /// The chart's read runs.
    Read,
    /// The play's load (bank, loudness, the screen's chart) runs.
    Load,
    /// The play's load is ready; the screen waits for its deadline.
    Ready,
    /// Practice: the chart is read; its page's jobs run until the deadline.
    Jobs,
    /// Practice past the deadline, the 1× read still running: the
    /// decision presentation stays, and a cancel leaves at once.
    Waiting,
    /// The play's loading state, entered at the deadline, before its
    /// opening.
    Loading,
}

/// What a wait's completed reply was, as far as the decision screen cares.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reply {
    /// A refusal the player goes back from (the chart, the preset, the
    /// preset shelf, the bank, the unload): held until the deadline.
    Refusal,
    /// A failure the run ends with (the read refused or panicked, a page
    /// job's panic a Start was responsible for).
    Fatal,
}

/// What the caller does after a look.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    /// Nothing: go on waiting, or act on the reply.
    Continue,
    /// The deadline: the play's visible loading entry, or the practice
    /// page's entry, now and once.
    Step,
    /// The run ends (a close, a thread's failure, a fatal reply).
    End,
    /// Back to selection with the refusal latched; no loading state, no
    /// page, no preparation.
    Return,
    /// Back to selection by the player: an accepted cancel once its
    /// fade-out has played, or at once past the deadline while practice
    /// waits for its read.
    Back,
}

impl Verdict {
    /// Whether the decision screen is left: the run ends, or selection
    /// returns. A wait that gets one stops and hands it to its caller.
    #[must_use]
    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    pub const fn leaves(self) -> bool {
        matches!(self, Self::End | Self::Return | Self::Back)
    }
}

/// How a wait the decision screen serves ended: its operation done, or the
/// screen left by the verdict a look returned (the operation left running,
/// its answer going nowhere). A wait never decides a transition itself; it
/// hands the classified one to its caller.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Served<T> {
    /// The operation answered.
    Done(T),
    /// A look left the decision screen with this verdict.
    Left(Verdict),
}

/// The decision screen of one choice, or none ([`Decision::off`]). One
/// owner at a time: it moves into a wait the rig owns and back, never
/// copied, so whatever a look changes there (a takeover, a leave) reaches
/// the one App routes.
#[must_use]
#[derive(Debug, PartialEq, Eq)]
pub struct Decision {
    /// The deadline on the rig's clock; none when the screen is off.
    deadline: Option<Deadline>,
    /// The choice's instant, on the rig's clock.
    origin: TimeUs,
    /// The presentation shown; none when the screen is off.
    shown: Option<DecisionShown>,
    /// The screen's lifetime while it is active: none when the screen is
    /// off, and from its step (the play's loading state, the practice
    /// page's entry) or its leave on.
    lifetime: Option<DecisionLifetime>,
    /// The choice was to practice.
    practice: bool,
    /// The deadline's step ran.
    stepped: bool,
    /// A refusal is held to the deadline.
    latched: bool,
    /// Practice past the deadline, waiting for its read.
    waiting: bool,
    /// When a command acts from, on the rig's clock.
    leave: TimeUs,
    /// The command accepted, the first that acted.
    accepted: Option<DecisionCommand>,
    /// When an accepted command started the fade-out, if it did.
    fade: Option<TimeUs>,
    /// How the screen was left inside a wait the rig owns, for the caller
    /// to route once the wait returns.
    left: Option<Verdict>,
    /// Why the deadline's step was refused, for the caller to return with
    /// ([`refuse_step`](Self::refuse_step)).
    refusal: Option<PreparationRefusal>,
}

impl Decision {
    /// No decision screen: every look continues.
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

    /// The decision screen of a choice made at `now` in `lifetime`,
    /// showing `shown` (none: no screen) for its time, to practice with
    /// `practice`.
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

    /// Whether a decision screen is shown.
    #[must_use]
    pub const fn on(&self) -> bool {
        self.deadline.is_some()
    }

    /// The deadline, when on.
    #[must_use]
    pub const fn deadline(&self) -> Option<TimeUs> {
        match self.deadline {
            Some(d) => Some(d.at()),
            None => None,
        }
    }

    /// The choice's instant.
    #[must_use]
    pub const fn origin(&self) -> TimeUs {
        self.origin
    }

    /// The deadline a takeover would give the screen
    /// ([`apply_takeover`](Self::apply_takeover)): the choice plus
    /// [`DECISION_TIME`], whatever is shown now. The render thread, where a
    /// takeover begins, moves an armed reveal there itself (design.md
    /// "Screen Transitions and Loading", the decision's end).
    #[must_use]
    pub const fn takeover_deadline(&self) -> TimeUs {
        Deadline::after(self.origin, DECISION_TIME).at()
    }

    /// The presentation shown, when on.
    #[must_use]
    pub const fn shown(&self) -> Option<DecisionShown> {
        self.shown
    }

    /// The screen's lifetime while it is active: from the choice to its
    /// step or its leave.
    #[must_use]
    pub const fn lifetime(&self) -> Option<DecisionLifetime> {
        self.lifetime
    }

    /// The decision skin of `takeover`'s lifetime cannot draw any more,
    /// seen at `now`: while that lifetime is active, the built-in
    /// presentation takes over and the deadline becomes the choice plus
    /// [`DECISION_TIME`], earlier or later than the skin's own, and the
    /// leave time the choice plus [`DECISION_INPUT`] (design.md "Play
    /// Lifecycle", the decision screen);
    /// one already due routes at the next classification. After an
    /// accepted command the screen ends at once instead, as the built-in
    /// presentation has no fade-out to play (leaving the decision screen
    /// early). No clock restarts: the choice stays the origin. Whether it
    /// was applied: a takeover of another lifetime, or of one that ended,
    /// changes nothing.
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
        // A deadline still ahead: no longer past it.
        if !deadline.passed(now) {
            self.waiting = false;
        }
        true
    }

    /// Whether the choice was to practice.
    #[must_use]
    pub const fn practice(&self) -> bool {
        self.practice
    }

    /// Whether the deadline's step ran.
    #[must_use]
    pub const fn stepped(&self) -> bool {
        self.stepped
    }

    /// Whether a refusal is held.
    #[must_use]
    pub const fn latched(&self) -> bool {
        self.latched
    }

    /// Whether practice waits past the deadline for its read.
    #[must_use]
    pub const fn waiting(&self) -> bool {
        self.waiting
    }

    /// When a command acts from while none was accepted: the
    /// presentation's leave time (design.md "Play Lifecycle", leaving the
    /// decision screen early).
    #[must_use]
    pub const fn leave_time(&self) -> TimeUs {
        self.leave
    }

    /// The command accepted, if one was.
    #[must_use]
    pub const fn accepted(&self) -> Option<DecisionCommand> {
        self.accepted
    }

    /// When an accepted command started the fade-out (timer 2), if it
    /// did: the presentation's fade-out starts there instead of at its
    /// scene time.
    #[must_use]
    pub const fn fade(&self) -> Option<TimeUs> {
        self.fade
    }

    /// From when a press may act, if one may: the leave time while no
    /// command was accepted; on the practice path after a skip, a cancel
    /// observed once its fade-out has played; else none, every press
    /// discarded. None once the screen has stepped or was left.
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

    /// The presses a look took (`presses`, observed at or after
    /// [`accepts_from`](Self::accepts_from)), at `now`: the earliest one
    /// that may act is accepted, and every other is discarded, by the one
    /// rule of design.md "Play Lifecycle", leaving the decision screen
    /// early. A play's press observed at or after its deadline is the next
    /// screen's, never this one's. An accepted command starts the
    /// fade-out now, unless it already runs or has played: the deadline
    /// becomes now plus the fade-out ([`fade`](Self::fade)). On the
    /// practice path past the fade-out a skip changes nothing, and a
    /// cancel, even after an accepted skip, returns at the next
    /// classification. The command accepted, if one was.
    pub fn press(&mut self, presses: DecisionPresses, now: TimeUs) -> Option<DecisionCommand> {
        self.press_if(presses, now, |_| true)
    }

    /// [`press`](Self::press), the command it would accept taken only when
    /// `claim` grants it: a play's command only while its loading state is
    /// not revealed, a cancel withdrawing the armed reveal in the same
    /// step (design.md "Play Lifecycle", leaving the decision screen
    /// early). Refused, nothing changes and the presses are discarded.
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

    /// Whether the screen is off, or its deadline was stepped or passed.
    #[must_use]
    pub fn past(&self, now: TimeUs) -> bool {
        self.deadline.is_none_or(|d| d.passed(now))
    }

    /// How a wait the rig owns left the screen, if it did.
    #[must_use]
    pub const fn left(&self) -> Option<Verdict> {
        self.left
    }

    /// How a wait the rig owns left the screen, taken.
    pub const fn take_left(&mut self) -> Option<Verdict> {
        self.left.take()
    }

    /// A wait the rig owns ends on `verdict` (not [`Verdict::Continue`]);
    /// the caller routes it when the wait returns.
    pub const fn leave(&mut self, verdict: Verdict) {
        self.left = Some(verdict);
        self.lifetime = None;
    }

    /// Classifies a look at `now` from `origin`: `terminal` when the run is
    /// ending or a thread failed, `reply` a wait's completed reply. In this
    /// order, and nothing acts before it: a terminal cause or a fatal reply
    /// ends the run; at the deadline an accepted cancel goes back
    /// ([`press`](Self::press)), a refusal with it dropped; a refusal is
    /// latched (and returns at once once the loading state or the wait for
    /// a late read is reached); at the deadline a latched refusal returns,
    /// else the step is due (practice whose read still runs waits
    /// instead). Every leaving verdict ends the screen's lifetime. A
    /// [`Verdict::Step`] changes nothing: the caller commits it
    /// ([`commit_step`](Self::commit_step)) once the step's effect is
    /// decided, or refuses it ([`refuse_step`](Self::refuse_step)); until
    /// then every look classifies the step again.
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

    /// The step [`classify`](Self::classify) returned is taken: stepped
    /// once, no longer waiting, and the screen's lifetime over.
    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    pub const fn commit_step(&mut self) {
        self.stepped = true;
        self.waiting = false;
        self.lifetime = None;
    }

    /// The step [`classify`](Self::classify) returned is refused at its
    /// commit (the play's preparation refused, or the loading state
    /// refused, before the reveal) for `why`: a refusal latched, the
    /// decision left unstepped and its lifetime over, `why` kept for the
    /// return ([`take_refusal`](Self::take_refusal));
    /// [`Verdict::Return`], the verdict the look gives instead.
    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    pub fn refuse_step(&mut self, why: PreparationRefusal) -> Verdict {
        self.latched = true;
        self.lifetime = None;
        self.refusal = Some(why);
        Verdict::Return
    }

    /// Why the deadline's step was refused, taken once.
    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    pub fn take_refusal(&mut self) -> Option<PreparationRefusal> {
        self.refusal.take()
    }

    /// [`classify`](Self::classify)'s verdict, before the lifetime ends.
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

    /// A command is accepted only when the rig claims it: refused, the
    /// presses are discarded and nothing changes; granted, the command is
    /// the one the rule chose (design.md "Play Lifecycle", leaving the
    /// decision screen early).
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

    /// The screen's deadline is a deadline on the rig's clock: past from
    /// its own microsecond, not one before, and the step runs there.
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

    /// Off, every look continues; a refusal returns at once.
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

    /// The order: a terminal cause before a refusal and the deadline; a
    /// fatal reply before the deadline (E3c); a refusal with the deadline
    /// due returns without the step (E3b); without the deadline it is held
    /// (the positive control).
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

    /// The step runs once at the deadline; after it a refusal returns at
    /// once (E4).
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

    /// Practice whose read outlasts the deadline waits: no step; with the
    /// built-in presentation a cancel before its leave time does nothing,
    /// past the deadline it goes back at once, its press counted by when
    /// it was observed; once read, the next look steps (the page's entry).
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

    /// A practice read done before the deadline steps at the deadline, not
    /// earlier (W2).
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

    /// The built-in presentation is left by a skin's rule from its own
    /// input time: a press observed before it is discarded, a skip at it
    /// ends the screen when taken on the chosen route and a cancel goes
    /// back, as it has no fade-out to play; a press observed at its
    /// deadline is the loading state's.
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

    /// A skin's leave time is its input time: a press observed before it
    /// is discarded however late it is taken, one at it skips, starting
    /// the fade-out when taken; the screen then ends at the fade-out's end
    /// on the chosen route, and every later command is discarded.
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

    /// A cancel starts the fade-out the same way and goes back once it has
    /// played; a refusal latched meanwhile is dropped with it. One accepted
    /// with the fade-out already running keeps its end. Of a skip and a
    /// cancel taken together, the earlier observed decides.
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
        // A play's press observed at its deadline is not the screen's.
        let mut d = begun();
        assert_eq!(d.press(cancel(2_500), at(2_500)), None);
    }

    /// On the practice path a skip's fade-out ends the screen only once the
    /// read is done: a cancel observed during the fade-out is discarded,
    /// one observed once it has played returns at once.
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
        // A read done during the skip's fade-out: the page at its end.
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

    /// A takeover after an accepted command keeps it and ends the screen at
    /// once, on its route; one before any moves the leave time to the
    /// built-in presentation's, earlier than the skin's here.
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
        // The practice path still waits for its read after a skip.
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

    /// A skin's input time past its whole time leaves at the whole time;
    /// one not declared (0) acts from the choice.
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

    /// A skinned screen from a choice at 7,000 ms ends at the choice plus
    /// `scene` plus `fadeout`: not at 2,999 ms from it, at 3,000.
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

    /// A takeover of the active lifetime: the built-in presentation, the
    /// deadline at the choice plus 1.5 s whatever the skin's was, the
    /// choice kept; another lifetime's, or one after the step or a leave,
    /// changes nothing.
    #[test]
    fn a_takeover_applies_only_to_the_active_lifetime() {
        let begun =
            || Decision::begin(at(7_000), DecisionLifetime(3), Some(skin(2_500, 500)), true);
        let mut d = begun();
        assert!(!d.apply_takeover(takeover(4, 8_000), at(8_000)));
        assert_eq!(d.deadline(), Some(at(10_000)));
        // The deadline the render thread's armed reveal moves to at its own
        // takeover is the one the game's takeover gives.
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

    /// A step classified and not committed is classified again by the
    /// next look and leaves the decision unstepped; committed, it is
    /// stepped once; refused at its commit, the decision returns, latched
    /// and unstepped, and every later look returns.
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

    /// A takeover lengthening a screen practice waits past (1.0 → 1.5 s):
    /// no longer past its time, so it no longer waits until the new
    /// deadline, and a cancel acts by the built-in presentation's leave
    /// time, ending the screen at once as it has no fade-out.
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
