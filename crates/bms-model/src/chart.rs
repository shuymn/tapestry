//! The resolved chart: notes per lane, BGM, sounds and scroll, with times in
//! integer µs and display positions in 2^-80 beat.

use std::path::PathBuf;

use crate::{ChartBga, ChartTimeline, ModelError, NoteAnchors, Position, ScrollMap, Tempo, TimeUs};

/// Number of lanes: the scratch and seven keys.
pub const LANE_COUNT: usize = 8;

/// A lane: 0 is the scratch, 1-7 are the keys.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Lane(u8);

impl Lane {
    /// The scratch lane.
    pub const SCRATCH: Self = Self(0);

    /// Returns the lane with `index`, or `None` if it is not below
    /// [`LANE_COUNT`].
    #[must_use]
    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    pub const fn new(index: u8) -> Option<Self> {
        if (index as usize) < LANE_COUNT {
            Some(Self(index))
        } else {
            None
        }
    }

    /// The lane's index into [`Chart::lanes`].
    #[must_use]
    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    pub const fn index(self) -> usize {
        self.0 as usize
    }

    /// Every lane, scratch first.
    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    pub fn all() -> impl Iterator<Item = Self> {
        (0..LANE_COUNT as u8).map(Self)
    }
}

/// An index into [`Chart::sounds`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SoundId(pub u16);

/// A note in a lane.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Note {
    /// Time of the note (the start, for a long note).
    pub time: TimeUs,
    /// Display position of the note (the head, for a long note).
    pub pos: Position,
    /// Sound played when the note is hit, if any.
    pub sound: Option<SoundId>,
    /// What kind of note this is.
    pub kind: NoteKind,
    /// The timeline rows of its head and end ([`Chart::timeline`]).
    pub anchors: NoteAnchors,
}

impl Note {
    /// The last time the note occupies its lane: the end of a long note,
    /// otherwise its time.
    #[must_use]
    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    pub const fn end(&self) -> TimeUs {
        match self.kind {
            NoteKind::Long { end, .. } => end,
            NoteKind::Tap | NoteKind::Mine { .. } => self.time,
        }
    }

    /// The last display position the note occupies: the end of a long
    /// note, otherwise its position.
    #[must_use]
    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    pub const fn end_pos(&self) -> Position {
        match self.kind {
            NoteKind::Long { end_pos, .. } => end_pos,
            NoteKind::Tap | NoteKind::Mine { .. } => self.pos,
        }
    }
}

/// The kind of a note.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoteKind {
    /// A note hit once.
    Tap,
    /// A long note held from its time to `end`.
    Long {
        /// Time the long note ends.
        end: TimeUs,
        /// Display position of the end.
        end_pos: Position,
        /// Sound played at the end, if any.
        end_sound: Option<SoundId>,
    },
    /// A mine, to be avoided.
    Mine {
        /// Damage as written in the chart; the rule preset interprets it.
        damage: i32,
    },
}

/// A sound played automatically, not tied to a lane.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BgmEvent {
    /// Time the sound starts.
    pub time: TimeUs,
    /// The sound.
    pub sound: SoundId,
}

/// An entry of the sound table (`#WAV`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct SoundRef {
    /// The file name as written in the chart.
    pub name: String,
    /// The resolved file, confined to the chart folder, or `None` while
    /// unresolved or when no file was found.
    pub path: Option<PathBuf>,
}

/// A judgment header: `#RANK`, `#DEFEXRANK` or `#TOTAL`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum JudgmentHeaderName {
    /// `#RANK`.
    Rank,
    /// `#DEFEXRANK`.
    DefExRank,
    /// `#TOTAL`.
    Total,
}

/// A judgment header's value in canonical form: its lexical class and, for
/// a number, its exact value in units of `10^-18` ([`HeaderValue::ONE`])
/// within the decimal bounds of design.md "Chart Time" (`|n| < 10^30`). The
/// text, its whitespace and its line are not kept.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum HeaderValue {
    /// An integer token, `[+-]?[0-9]+` (`120`, `+3`, `007`).
    Integer(i128),
    /// Any other decimal, written with a point or an exponent (`120.0`,
    /// `120.5`, `1E2`). Its value says whether it has a fractional part.
    Decimal(i128),
    /// Text that is not a number within the decimal bounds.
    NotANumber,
}

impl HeaderValue {
    /// The value 1 in the units of [`Integer`](Self::Integer) and
    /// [`Decimal`](Self::Decimal).
    pub const ONE: i128 = 1_000_000_000_000_000_000;

    /// The integer token `n`.
    #[must_use]
    pub fn integer(n: i64) -> Self {
        Self::Integer(i128::from(n) * Self::ONE)
    }

    /// A decimal of `milli` thousandths (`120.5` is
    /// `decimal_milli(120_500)`).
    #[must_use]
    pub fn decimal_milli(milli: i64) -> Self {
        Self::Decimal(i128::from(milli) * (Self::ONE / 1_000))
    }

    /// The exact value in units of `10^-18`, or `None` for
    /// [`NotANumber`](Self::NotANumber).
    #[must_use]
    pub const fn number(self) -> Option<i128> {
        match self {
            Self::Integer(v) | Self::Decimal(v) => Some(v),
            Self::NotANumber => None,
        }
    }
}

/// One judgment-header declaration a chart keeps (design.md "Chart Model").
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct JudgmentHeader {
    /// Which header.
    pub name: JudgmentHeaderName,
    /// Its value in canonical form.
    pub value: HeaderValue,
}

/// A long-note judgment mode: one a chart declares, one a player chooses,
/// or the one a play is judged in (design.md "LN Judgment Modes").
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum LnMode {
    /// One judgment per long note.
    #[default]
    Ln,
    /// The head and the end judged.
    Cn,
    /// The head and the end judged, with the gauge changing while held.
    Hcn,
}

impl LnMode {
    /// Every mode, in the order a player steps through them.
    pub const ALL: [Self; 3] = [Self::Ln, Self::Cn, Self::Hcn];

    /// The mode a play is judged in: LN for a chart without long notes,
    /// which every mode plays alike, else the chart's `declared` mode, else
    /// the player's `chosen` one.
    #[must_use]
    pub const fn in_effect(has_long_notes: bool, declared: Option<Self>, chosen: Self) -> Self {
        match (has_long_notes, declared) {
            (false, _) => Self::Ln,
            (true, Some(declared)) => declared,
            (true, None) => chosen,
        }
    }

    /// The judgments a long note gives in this mode: its head and end are
    /// two under CN and HCN.
    #[must_use]
    pub const fn long_judgments(self) -> u32 {
        match self {
            Self::Ln => 1,
            Self::Cn | Self::Hcn => 2,
        }
    }

    /// The judgments a note of `kind` gives in this mode: a tap one, a long
    /// note [`long_judgments`](Self::long_judgments), a mine none.
    #[must_use]
    pub const fn judgments(self, kind: &NoteKind) -> u32 {
        match kind {
            NoteKind::Tap => 1,
            NoteKind::Long { .. } => self.long_judgments(),
            NoteKind::Mine { .. } => 0,
        }
    }
}

/// Header values of a chart.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ChartMeta {
    /// `#TITLE`.
    pub title: String,
    /// The active `#RANK`, `#DEFEXRANK` and `#TOTAL` declarations, those
    /// left after `#RANDOM`/`#IF` resolution, in file order. Which one
    /// counts, and what it means, is a preset's header policy.
    pub judgment_headers: Vec<JudgmentHeader>,
    /// The long-note judgment mode, if declared.
    pub ln_mode: Option<LnMode>,
    /// The chart's length at 1×, at whatever speed it is loaded: the
    /// latest of every note's end and every BGM event's time
    /// ([`ChartSummary::length`] of the 1× chart). The loader fills it; a
    /// chart built in code leaves it at 0.
    pub length: TimeUs,
}

/// What identifies the chart a play used. The loader fills it; a chart built
/// in code leaves it at the default (all zero, loader version 0).
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct ChartIdentity {
    /// SHA-256 of the file bytes.
    pub sha256: [u8; 32],
    /// MD5 of the file bytes.
    pub md5: [u8; 16],
    /// Hash of the resolved objects and the sound names as written, at 1×:
    /// the same at every practice speed.
    pub resolved_hash: [u8; 32],
    /// The same hash over the chart as loaded at its practice speed, so a
    /// record also pins the real timeline it was played on; equal to
    /// `resolved_hash` at 1×.
    pub played_hash: [u8; 32],
    /// Version of the loader rules that resolved the chart.
    pub loader_version: u32,
    /// The value chosen by each `#RANDOM`, in order.
    pub random_results: Vec<u32>,
}

/// A fully resolved chart in integer microseconds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Chart {
    /// Notes per lane, indexed by [`Lane::index`], each sorted by time.
    pub lanes: [Vec<Note>; LANE_COUNT],
    /// BGM events sorted by time.
    pub bgm: Vec<BgmEvent>,
    /// The sound table, indexed by [`SoundId`].
    pub sounds: Vec<SoundRef>,
    /// Display positions of the bar lines, sorted; their rows are
    /// [`ChartTimeline::bar_ids`].
    pub bar_lines: Vec<Position>,
    /// The playhead's display position over time.
    pub scroll: ScrollMap,
    /// The timeline the notes and bar lines name, with the tempo
    /// metadata. [`Chart::validate`] does not read it;
    /// [`Chart::validate_presentation_links`] checks the links.
    pub timeline: ChartTimeline,
    /// Header values.
    pub meta: ChartMeta,
    /// What identifies the chart.
    pub identity: ChartIdentity,
    /// Its BGA, read for presentation alone, or `None` when it has none
    /// or its BGA timing failed (design.md "Chart Model"). Nothing judged
    /// reads it: [`Chart::validate`], the hashes, the summary and
    /// [`ChartMeta::length`] ignore it.
    pub bga: Option<ChartBga>,
}

/// What a song list shows of a chart's content before it is chosen
/// (design.md "Loading and Song Selection", Summaries), read from a chart by
/// [`ChartSummary::of`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ChartSummary {
    /// Notes hit once.
    pub taps: u32,
    /// Long notes, each judged once.
    pub longs: u32,
    /// Mines.
    pub mines: u32,
    /// The latest of every note's end and every BGM event's time, without
    /// any sound's duration.
    pub length: TimeUs,
    /// The latest note's end, mines included, 0 without notes: a played
    /// chart's finish anchor (design.md "Play Lifecycle", Audio tail).
    pub last_note_end: TimeUs,
    /// The tempo before time 0.
    pub tempo_start: Tempo,
    /// The slowest tempo.
    pub tempo_min: Tempo,
    /// The fastest tempo.
    pub tempo_max: Tempo,
}

impl ChartSummary {
    /// The summary of `chart`.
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
    /// The LN mode this chart is judged in when the player chose `chosen`
    /// ([`LnMode::in_effect`]).
    #[must_use]
    pub fn ln_mode_in_effect(&self, chosen: LnMode) -> LnMode {
        let long = self
            .lanes
            .iter()
            .flatten()
            .any(|n| matches!(n.kind, NoteKind::Long { .. }));
        LnMode::in_effect(long, self.meta.ln_mode, chosen)
    }

    /// The chart's last resolved object: the latest note end (mines
    /// included) or background sound start, at least 0. A sound's tail is
    /// not an object.
    #[must_use]
    pub fn last_object(&self) -> TimeUs {
        let notes = self.lanes.iter().flatten().map(Note::end);
        let bgm = self.bgm.iter().map(|b| b.time);
        notes.chain(bgm).fold(TimeUs(0), TimeUs::max)
    }

    /// Checks the invariants consumers rely on. The timeline and its links
    /// are not checked here ([`Chart::validate_presentation_links`]).
    ///
    /// # Errors
    ///
    /// Returns the first violation: a lane out of time order, a long note
    /// that ends before it starts, a note starting before the end of the
    /// previous note in its lane, a display position before the
    /// end position of the previous note or a long note's end position
    /// before its head's, BGM out of time order, bar lines out of position
    /// order, or a sound outside the sound table.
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
