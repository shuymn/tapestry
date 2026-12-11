use std::cell::RefCell;
use std::fmt;
use std::rc::Rc;

use eval::GaugeState;
use replay::EndStatus;
use rules::{GaugeKind, GaugeRule, GaugeValue};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GaugeIndex(pub usize);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum FailureAction {
    #[default]
    Close,
    PlayToEnd,
    AutoShift,
}

impl FailureAction {
    pub const ALL: [Self; 3] = [Self::Close, Self::PlayToEnd, Self::AutoShift];

    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Close => "close",
            Self::PlayToEnd => "play-to-end",
            Self::AutoShift => "auto-shift",
        }
    }
}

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
}

pub trait SessionPolicy {
    fn id(&self) -> &str;
    fn initial_gauge(&self, rules: &[GaugeRule]) -> GaugeIndex;
    fn displayed_gauge(&self, rules: &[GaugeRule], gauges: &[GaugeState]) -> GaugeIndex;
    fn on_survival_failure(&self) -> FailureAction;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DefaultPolicy {
    pub displayed: usize,
    pub on_failure: FailureAction,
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
            action @ (FailureAction::PlayToEnd | FailureAction::AutoShift) => action.name(),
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
        let chosen = (floor_idx + 1..=selected)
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SessionEvent {
    Select,
    Load,
    Start { attempt: u32 },
    Retry { attempt: u32 },
    End { attempt: u32, status: EndStatus },
    Result { attempt: u32 },
}

pub trait SessionEventSink {
    fn on_event(&mut self, ev: &SessionEvent);
}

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

#[derive(Clone, Copy, Debug, Default)]
pub struct NoSessionEvents;

impl SessionEventSink for NoSessionEvents {
    fn on_event(&mut self, _ev: &SessionEvent) {}
}
