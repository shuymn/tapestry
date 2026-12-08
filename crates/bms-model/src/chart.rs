use std::path::PathBuf;

use crate::{ChartBga, ChartTimeline, ModelError, NoteAnchors, Position, ScrollMap, Tempo, TimeUs};

pub const LANE_COUNT: usize = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Lane(u8);

impl Lane {
    pub const SCRATCH: Self = Self(0);

    #[must_use]
    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    pub const fn new(index: u8) -> Option<Self> {
        if (index as usize) < LANE_COUNT {
            Some(Self(index))
        } else {
            None
        }
    }

    #[must_use]
    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    pub const fn index(self) -> usize {
        self.0 as usize
    }

    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    pub fn all() -> impl Iterator<Item = Self> {
        (0..LANE_COUNT as u8).map(Self)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SoundId(pub u16);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Note {
    pub time: TimeUs,
    pub pos: Position,
    pub sound: Option<SoundId>,
    pub kind: NoteKind,
    pub anchors: NoteAnchors,
}

impl Note {
    #[must_use]
    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    pub const fn end(&self) -> TimeUs {
        match self.kind {
            NoteKind::Long { end, .. } => end,
            NoteKind::Tap | NoteKind::Mine { .. } => self.time,
        }
    }

    #[must_use]
    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    pub const fn end_pos(&self) -> Position {
        match self.kind {
            NoteKind::Long { end_pos, .. } => end_pos,
            NoteKind::Tap | NoteKind::Mine { .. } => self.pos,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoteKind {
    Tap,
    Long {
        end: TimeUs,
        end_pos: Position,
        end_sound: Option<SoundId>,
    },
    Mine {
        damage: i32,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BgmEvent {
    pub time: TimeUs,
    pub sound: SoundId,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct SoundRef {
    pub name: String,
    pub path: Option<PathBuf>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum JudgmentHeaderName {
    Rank,
    DefExRank,
    Total,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum HeaderValue {
    Integer(i128),
    Decimal(i128),
    NotANumber,
}

impl HeaderValue {
    pub const ONE: i128 = 1_000_000_000_000_000_000;

    #[must_use]
    pub fn integer(n: i64) -> Self {
        Self::Integer(i128::from(n) * Self::ONE)
    }

    #[must_use]
    pub fn decimal_milli(milli: i64) -> Self {
        Self::Decimal(i128::from(milli) * (Self::ONE / 1_000))
    }

    #[must_use]
    pub const fn number(self) -> Option<i128> {
        match self {
            Self::Integer(v) | Self::Decimal(v) => Some(v),
            Self::NotANumber => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct JudgmentHeader {
    pub name: JudgmentHeaderName,
    pub value: HeaderValue,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum LnMode {
    #[default]
    Ln,
    Cn,
    Hcn,
}

impl LnMode {
    pub const ALL: [Self; 3] = [Self::Ln, Self::Cn, Self::Hcn];

    #[must_use]
    pub const fn in_effect(has_long_notes: bool, declared: Option<Self>, chosen: Self) -> Self {
        match (has_long_notes, declared) {
            (false, _) => Self::Ln,
            (true, Some(declared)) => declared,
            (true, None) => chosen,
        }
    }

    #[must_use]
    pub const fn long_judgments(self) -> u32 {
        match self {
            Self::Ln => 1,
            Self::Cn | Self::Hcn => 2,
        }
    }

    #[must_use]
    pub const fn judgments(self, kind: &NoteKind) -> u32 {
        match kind {
            NoteKind::Tap => 1,
            NoteKind::Long { .. } => self.long_judgments(),
            NoteKind::Mine { .. } => 0,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ChartMeta {
    pub title: String,
    pub judgment_headers: Vec<JudgmentHeader>,
    pub ln_mode: Option<LnMode>,
    pub length: TimeUs,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct ChartIdentity {
    pub sha256: [u8; 32],
    pub md5: [u8; 16],
    pub resolved_hash: [u8; 32],
    pub played_hash: [u8; 32],
    pub loader_version: u32,
    pub random_results: Vec<u32>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Chart {
    pub lanes: [Vec<Note>; LANE_COUNT],
    pub bgm: Vec<BgmEvent>,
    pub sounds: Vec<SoundRef>,
    pub bar_lines: Vec<Position>,
    pub scroll: ScrollMap,
    pub timeline: ChartTimeline,
    pub meta: ChartMeta,
    pub identity: ChartIdentity,
    pub bga: Option<ChartBga>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ChartSummary {
    pub taps: u32,
    pub longs: u32,
    pub mines: u32,
    pub length: TimeUs,
    pub last_note_end: TimeUs,
    pub tempo_start: Tempo,
    pub tempo_min: Tempo,
    pub tempo_max: Tempo,
}

impl ChartSummary {
    #[must_use]
    pub fn of(chart: &Chart) -> Self {
        let (mut taps, mut longs, mut mines) = (0_u32, 0_u32, 0_u32);
        let mut last_note_end = TimeUs(0);
        for note in chart.lanes.iter().flatten() {
            let count = match note.kind {
                NoteKind::Tap => &mut taps,
                NoteKind::Long { .. } => &mut longs,
                NoteKind::Mine { .. } => &mut mines,
            };
            *count = count.saturating_add(1);
            last_note_end = last_note_end.max(note.end());
        }
        let bgm = chart.bgm.iter().map(|e| e.time).max().unwrap_or(TimeUs(0));
        let meta = chart.timeline.meta();
        Self {
            taps,
            longs,
            mines,
            length: bgm.max(last_note_end),
            last_note_end,
            tempo_start: meta.initial,
            tempo_min: meta.min,
            tempo_max: meta.max,
        }
    }
}

impl Chart {
    #[must_use]
    pub fn ln_mode_in_effect(&self, chosen: LnMode) -> LnMode {
        let long = self
            .lanes
            .iter()
            .flatten()
            .any(|n| matches!(n.kind, NoteKind::Long { .. }));
        LnMode::in_effect(long, self.meta.ln_mode, chosen)
    }

    #[must_use]
    pub fn last_object(&self) -> TimeUs {
        let notes = self.lanes.iter().flatten().map(Note::end);
        let bgm = self.bgm.iter().map(|b| b.time);
        notes.chain(bgm).fold(TimeUs(0), TimeUs::max)
    }

    pub fn validate(&self) -> Result<(), ModelError> {
        for lane in Lane::all() {
            let notes = &self.lanes[lane.index()];
            for (index, note) in notes.iter().enumerate() {
                if matches!(note.kind, NoteKind::Long { end, .. } if end < note.time) {
                    return Err(ModelError::LongEndBeforeStart { lane, index });
                }
                if note.end_pos() < note.pos {
                    return Err(ModelError::PositionsUnsorted { lane, index });
                }
                if let Some(prev) = index.checked_sub(1).map(|i| notes[i]) {
                    if note.time < prev.time {
                        return Err(ModelError::Unsorted { lane, index });
                    }
                    if note.time < prev.end() {
                        return Err(ModelError::Overlap { lane, index });
                    }
                    if note.pos < prev.end_pos() {
                        return Err(ModelError::PositionsUnsorted { lane, index });
                    }
                }
                let end_sound = match note.kind {
                    NoteKind::Long { end_sound, .. } => end_sound,
                    NoteKind::Tap | NoteKind::Mine { .. } => None,
                };
                for sound in [note.sound, end_sound].into_iter().flatten() {
                    self.check_sound(sound)?;
                }
            }
        }
        for (index, event) in self.bgm.iter().enumerate() {
            if index > 0 && event.time < self.bgm[index - 1].time {
                return Err(ModelError::BgmUnsorted { index });
            }
            self.check_sound(event.sound)?;
        }
        if let Some(index) = self.bar_lines.windows(2).position(|w| w[1] < w[0]) {
            return Err(ModelError::BarLinesUnsorted { index: index + 1 });
        }
        Ok(())
    }

    fn check_sound(&self, sound: SoundId) -> Result<(), ModelError> {
        if usize::from(sound.0) < self.sounds.len() {
            Ok(())
        } else {
            Err(ModelError::UnknownSound { sound })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::LnMode;

    #[test]
    fn the_mode_in_effect_is_ln_without_long_notes_then_the_charts_then_the_players() {
        use LnMode::{Cn, Hcn, Ln};
        for chosen in LnMode::ALL {
            for declared in [None, Some(Ln), Some(Cn), Some(Hcn)] {
                assert_eq!(LnMode::in_effect(false, declared, chosen), Ln);
                assert_eq!(
                    LnMode::in_effect(true, declared, chosen),
                    declared.unwrap_or(chosen)
                );
            }
        }
        assert_eq!(LnMode::in_effect(true, Some(Cn), Hcn), Cn);
        assert_eq!(LnMode::in_effect(true, None, Hcn), Hcn);
    }
}
