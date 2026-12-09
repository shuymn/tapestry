//! Session policy and session events: two extension points that sit
//! outside the evaluator (design.md "Session Policy Lives Outside the
//! Evaluator", "Screen Transition and Session Events").

use std::cell::RefCell;
use std::fmt;
use std::rc::Rc;

use eval::GaugeState;
use replay::EndStatus;
use rules::{GaugeKind, GaugeRule, GaugeValue};
use serde::{Deserialize, Serialize};

/// Which of the preset's gauges is shown, by its index in the preset.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GaugeIndex(pub usize);

/// What the session does when the displayed survival gauge fails
/// (`on_failure` in `player.toml`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum FailureAction {
    /// The play stops there: it enters Closing, ended midway, then shows
    /// its result (design.md "Play Lifecycle", Closing).
    #[default]
    Close,
    /// The play goes on to the end; the failure stays in the record and
    /// starts no `failed` timer.
    PlayToEnd,
    /// The play goes on to the end, the shown gauge following
    /// [`SessionPolicy::displayed_gauge`] no lower than the floor.
    AutoShift,
}

impl FailureAction {
    pub const ALL: [Self; 3] = [Self::Close, Self::PlayToEnd, Self::AutoShift];

    /// The value `player.toml` writes.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Close => "close",
            Self::PlayToEnd => "play-to-end",
            Self::AutoShift => "auto-shift",
        }
    }
}

/// The lowest gauge auto-shift steps down to (`gauge_shift_floor` in
/// `player.toml`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum GaugeShiftFloor {
    AssistEasy,
    Easy,
    #[default]
    Normal,
}

impl GaugeShiftFloor {
    pub const ALL: [Self; 3] = [Self::AssistEasy, Self::Easy, Self::Normal];

    #[must_use]
    pub const fn rank(self) -> u8 {
        match self {
            Self::AssistEasy => 0,
            Self::Easy => 1,
            Self::Normal => 2,
        }
    }

    /// The value `player.toml` writes.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::AssistEasy => "assist-easy",
            Self::Easy => "easy",
            Self::Normal => "normal",
        }
    }
}

/// The session policy extension point. It never changes evaluation.
pub trait SessionPolicy {
    /// The id recorded in the input log.
    fn id(&self) -> &str;
    /// The gauge shown before play: on selection, while loading and in
    /// READY until something is judged.
    fn initial_gauge(&self, rules: &[GaugeRule]) -> GaugeIndex;
    /// The gauge shown in play, given every gauge's rule and state in the
    /// preset's order.
    fn displayed_gauge(&self, rules: &[GaugeRule], gauges: &[GaugeState]) -> GaugeIndex;
    /// What to do when the displayed survival gauge fails.
    fn on_survival_failure(&self) -> FailureAction;
}

/// The stage 1 policy: the gauge chosen in `player.toml` is shown, and its
/// survival failure does what `on_failure` chooses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DefaultPolicy {
    /// The gauge to show; an index the preset does not have shows the
    /// first.
    pub displayed: usize,
    /// What the displayed survival gauge's failure does.
    pub on_failure: FailureAction,
    /// The lowest gauge auto-shift shows.
    pub floor: GaugeShiftFloor,
}

#[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
fn floor_rank(rule: &GaugeRule) -> Option<u8> {
    match rule.kind {
        GaugeKind::EndThreshold { .. } => Some(match rule.id.as_str() {
            "assist_easy" => 0,
            "easy" => 1,
            _ => 2,
        }),
        GaugeKind::Survival { .. } => None,
    }
}

#[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
fn qualified(rule: &GaugeRule, state: &GaugeState) -> bool {
    match rule.kind {
        GaugeKind::Survival { .. } => state.failed_at.is_none() && state.value > GaugeValue::EMPTY,
        GaugeKind::EndThreshold { clear } => {
            state.value > GaugeValue::EMPTY && state.value >= clear
        }
    }
}

impl SessionPolicy for DefaultPolicy {
    fn id(&self) -> &str {
        match self.on_failure {
            FailureAction::Close => "close-on-failure",
            FailureAction::PlayToEnd => "play-to-end",
            FailureAction::AutoShift => "auto-shift",
        }
    }

    fn initial_gauge(&self, rules: &[GaugeRule]) -> GaugeIndex {
        GaugeIndex(if self.displayed < rules.len() {
            self.displayed
        } else {
            0
        })
    }

    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    fn displayed_gauge(&self, rules: &[GaugeRule], gauges: &[GaugeState]) -> GaugeIndex {
        let n = rules.len().min(gauges.len());
        let selected = if self.displayed < n {
            self.displayed
        } else {
            0
        };
        if self.on_failure != FailureAction::AutoShift {
            return GaugeIndex(selected);
        }
        let floor = self.floor.rank();
        let pinned = rules
            .get(selected)
            .and_then(floor_rank)
            .is_some_and(|rank| rank <= floor);
        let floor_idx = if pinned {
            selected
        } else {
            rules
                .iter()
                .take(selected + 1)
                .position(|r| floor_rank(r).is_some_and(|rank| rank >= floor))
                .unwrap_or(0)
        };
        let chosen = (floor_idx..=selected)
            .rev()
            .find(|&i| {
                rules
                    .get(i)
                    .zip(gauges.get(i))
                    .is_some_and(|(rule, state)| qualified(rule, state))
            })
            .unwrap_or(floor_idx);
        GaugeIndex(chosen)
    }

    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    fn on_survival_failure(&self) -> FailureAction {
        self.on_failure
    }
}

/// A change of screen or play state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SessionEvent {
    /// Song selection was entered.
    Select,
    /// The chart was loaded.
    Load,
    /// A play started; `attempt` counts from 1.
    Start {
        /// The play's number in the session.
        attempt: u32,
    },
    /// A retry ended the play `attempt`.
    Retry {
        /// The play that was retried.
        attempt: u32,
    },
    /// The play `attempt` ended.
    End {
        /// The play.
        attempt: u32,
        /// How it ended.
        status: EndStatus,
    },
    /// The result of the play `attempt` is shown.
    Result {
        /// The play.
        attempt: u32,
    },
}

/// The screen transition and session events extension point: receives
/// only. The bounded queue, separate thread and endpoint are later work
/// (design.md "Local Event Endpoint").
pub trait SessionEventSink {
    /// One event.
    fn on_event(&mut self, ev: &SessionEvent);
}

/// A handle to one session event sink, reported to through a shared
/// borrow: a run's selection and each chart it loads hold handles to the
/// same sink, and a play reports its start while its logic step borrows
/// the chart.
#[derive(Clone)]
pub(crate) struct SharedEvents(Rc<RefCell<Box<dyn SessionEventSink>>>);

impl SharedEvents {
    pub(crate) fn new(sink: Box<dyn SessionEventSink>) -> Self {
        Self(Rc::new(RefCell::new(sink)))
    }

    pub(crate) fn on_event(&self, ev: &SessionEvent) {
        self.0.borrow_mut().on_event(ev);
    }
}

impl fmt::Debug for SharedEvents {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SharedEvents")
    }
}

/// Receives events and does nothing.
#[derive(Clone, Copy, Debug, Default)]
pub struct NoSessionEvents;

impl SessionEventSink for NoSessionEvents {
    fn on_event(&mut self, _ev: &SessionEvent) {}
}
