use ::audio::{AudioEngine, FrameLine, ScheduledSound, SeekError, SeekPlan, SeekSource};
use bms_model::TimeUs;

use crate::practice::RESTORE_RETRY;

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum RestoreError {
    #[error("the round's audio restore was not prepared")]
    NotPrepared,
    #[error("the round's audio schedule is not the engine's")]
    Schedule,
    #[error("the round's audio restore cannot be planned")]
    Plan(#[source] SeekError),
}

#[derive(Clone, Debug)]
pub struct Restorer {
    source: SeekSource,
    schedule: Vec<ScheduledSound>,
}

#[derive(Clone, Debug)]
pub struct Restore {
    first: SeekPlan,
    fallback: SeekPlan,
    at: TimeUs,
}

impl Restorer {
    #[must_use]
    pub const fn new(source: SeekSource, schedule: Vec<ScheduledSound>) -> Self {
        Self { source, schedule }
    }

    pub fn check(&self) -> Result<(), RestoreError> {
        if self.source.matches(&self.schedule) {
            Ok(())
        } else {
            Err(RestoreError::Schedule)
        }
    }

    pub fn plan(&self, line: FrameLine, at: TimeUs) -> Result<Box<Restore>, RestoreError> {
        let plan = |t| SeekPlan::new(&self.source, &self.schedule, line, t);
        let first = plan(at).map_err(RestoreError::Plan)?;
        let fallback =
            plan(TimeUs(at.0.saturating_add(RESTORE_RETRY.0))).map_err(RestoreError::Plan)?;
        Ok(Box::new(Restore {
            first,
            fallback,
            at,
        }))
    }
}

impl Restore {
    #[must_use]
    pub const fn at(&self) -> TimeUs {
        self.at
    }

    #[must_use]
    pub const fn fallback_at(&self) -> TimeUs {
        TimeUs(self.at.0.saturating_add(RESTORE_RETRY.0))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RestoreRefusal {
    Source,
    Line,
    Late,
    RingingOut,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Restored {
    First,
    Fallback,
    Refused(RestoreRefusal),
}

impl Restored {
    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    pub(crate) const fn code(self) -> u8 {
        match self {
            Self::First => 1,
            Self::Fallback => 2,
            Self::Refused(RestoreRefusal::Source) => 3,
            Self::Refused(RestoreRefusal::Line) => 4,
            Self::Refused(RestoreRefusal::Late) => 5,
            Self::Refused(RestoreRefusal::RingingOut) => 6,
        }
    }

    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    pub(crate) const fn from_code(code: u8) -> Option<Self> {
        Some(match code {
            1 => Self::First,
            2 => Self::Fallback,
            3 => Self::Refused(RestoreRefusal::Source),
            4 => Self::Refused(RestoreRefusal::Line),
            5 => Self::Refused(RestoreRefusal::Late),
            6 => Self::Refused(RestoreRefusal::RingingOut),
            _ => return None,
        })
    }
}

#[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
const fn refusal(e: SeekError) -> RestoreRefusal {
    match e {
        SeekError::Source => RestoreRefusal::Source,
        SeekError::Line { .. } => RestoreRefusal::Line,
        SeekError::Late { .. } => RestoreRefusal::Late,
        SeekError::RingingOut => RestoreRefusal::RingingOut,
    }
}

impl Restore {
    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    pub fn apply(&self, engine: &mut AudioEngine) -> Restored {
        let outcome = match engine.seek(&self.first) {
            Ok(()) => return Restored::First,
            Err(SeekError::Late { .. }) => match engine.seek(&self.fallback) {
                Ok(()) => return Restored::Fallback,
                Err(e) => Restored::Refused(refusal(e)),
            },
            Err(e) => Restored::Refused(refusal(e)),
        };
        engine.stop();
        outcome
    }
}
