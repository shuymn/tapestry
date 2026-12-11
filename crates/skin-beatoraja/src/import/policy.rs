use std::fmt;

use skin_model::End;

use super::report::{NoteKind, Notes, Severity, Span};
use super::track::Accepted;
use crate::error::ImportError;
use crate::tree::Arena;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CriticalPart {
    ExScore,
    MaxCombo,
    Lanes,
    Judge,
    Gauge,
    Cover,
    Lift,
    Failure,
}

impl fmt::Display for CriticalPart {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::ExScore => "EX score number",
            Self::MaxCombo => "max combo number",
            Self::Lanes => "note lanes",
            Self::Judge => "judgment display",
            Self::Gauge => "gauge",
            Self::Cover => "SUDDEN+ cover",
            Self::Lift => "LIFT cover",
            Self::Failure => "failure presentation",
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EssentialPart {
    SongList,
    SelectedRow,
    RowTitle,
    ResultScore,
    ResultStatus,
}

impl fmt::Display for EssentialPart {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::SongList => "song list",
            Self::SelectedRow => "selected row",
            Self::RowTitle => "row title",
            Self::ResultScore => "EX score",
            Self::ResultStatus => "clear status",
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Role {
    Critical(CriticalPart),
    Essential(EssentialPart),
    Decorative,
}

impl Role {
    pub(crate) fn refuses(self) -> bool {
        !matches!(self, Self::Decorative)
    }

    pub(crate) fn or_failure(self, failure: bool) -> Self {
        match self {
            Self::Decorative if failure => Self::Critical(CriticalPart::Failure),
            r => r,
        }
    }
}

pub(crate) fn unsupported(
    arena: &Arena,
    role: Role,
    at: Span,
    why: NoteKind,
    notes: &mut Notes,
) -> Result<(), ImportError> {
    match role {
        Role::Critical(part) => Err(ImportError::Critical {
            at: arena.loc_at(at.file, at.offset),
            part,
            why,
        }),
        Role::Essential(part) => Err(ImportError::Essential {
            at: Some(arena.loc_at(at.file, at.offset)),
            part,
            why: Some(why),
        }),
        Role::Decorative => {
            notes.push(Some(at), Severity::Dropped, why);
            Ok(())
        }
    }
}

pub(crate) fn untimed_ok(track: &Accepted) -> bool {
    track.fixed_but_alpha()
}

/// A track settles exactly when it holds: `loop` at the last key, or past it where the
/// source's first key (`SkinObject.java:365-371, 573-574`) shows the last's
/// values. A `loop` before the last key repeats and one of -1 hides
/// (`:361-364`).
pub(crate) fn settles(track: &Accepted) -> bool {
    !untimed_ok(track) && track.end == End::Hold
}

pub(crate) fn start_dependent(track: &Accepted, untimed: bool, untimed_cycle: bool) -> bool {
    untimed_cycle
        || (untimed
            && (!track.identical()
                || track.keys.first().is_some_and(|k| k.at != 0)
                || matches!(track.end, End::Hide)))
}
