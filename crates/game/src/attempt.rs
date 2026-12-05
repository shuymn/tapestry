//! A play's attempt as the screen prepares it (design.md "Play Lifecycle"):
//! what the attempt is fixed with, read from the chart and the play preset
//! once the preset has been refreshed for it, and how its preparation
//! ended. Everything here is ordinary game data: the player translates it
//! into whatever a skin takes, so the game depends on no skin crate.

use std::sync::Arc;

use bms_model::{Chart, ChartProfile, JudgmentHeader, NoteKind, Speed, Tempo, TimeUs};
use chart_transform::TransformId;
use eval::Section;
use rules::{DefaultTotal, GaugeRule, HeaderPolicy, LnMode, RulePreset};

use crate::bests::ScoreTarget;
use crate::policy::GaugeIndex;
use crate::practice::mapped;
use crate::prepare::ChartLabels;
use crate::tempo::AttemptTempo;

/// How a play's preparation on the screen ended ([`crate::Rig::poll_preparation`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Preparation {
    /// The attempt is prepared: recording may open.
    Ready,
    /// The player left while it was prepared: the quit key returns to
    /// where the chart was chosen, a close ends the run. Recording never
    /// opens.
    Cancelled,
    /// The screen cannot draw this attempt, and the device is still
    /// healthy: the attempt is refused with the reason, and the screen
    /// stays usable for the menus.
    Refused(PreparationRefusal),
    /// A reuse-only preparation (a retry's, begun during its result's
    /// outro by [`Rig::begin_outro_preparation`](crate::Rig::begin_outro_preparation))
    /// reached a stage that would import, or drain, adopt or wait on a
    /// pack: nothing was imported and what it staged is discarded, and
    /// the attempt is prepared again in the ordinary mode (design.md
    /// "Play Lifecycle", Preparing each attempt, a retry from an
    /// outro). Only that preparation answers it.
    Missed,
}

/// Why the screen refused to prepare an attempt: an owned diagnostic, with
/// where it was found when that is known (a skin file and its position),
/// for selection, the practice page or the console.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub struct PreparationRefusal {
    /// Where the problem was found, if known.
    pub location: Option<String>,
    /// What it is.
    pub reason: String,
}

impl std::fmt::Display for PreparationRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if let Some(at) = &self.location {
            write!(f, "{at}: ")?;
        }
        f.write_str(&self.reason)
    }
}

/// A play's best and target EX scores, read once when the play begins
/// ([`crate::Loaded::begin_play`]) and kept by every preparation of its
/// attempt (stage 3, S10-10; design.md "Personal Bests",
/// skin projections).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ScoreBasis {
    /// The best EX score under the play's key before this play: 0 for a
    /// known-empty best, an unavailable one (no library or a failed read)
    /// and a practice round.
    pub best: u32,
    /// Whether the best was read: `false` for an unavailable one and a
    /// practice round, which reads none.
    pub best_known: bool,
    /// The target EX score ([`crate::score_target`]): 0 in a practice
    /// round.
    pub target: u32,
    /// The target setting the play was paced against, read with `target`:
    /// `None` in a practice round, which has no target, so a result names
    /// the choice whatever `target` came to (design.md "Personal Bests",
    /// Target).
    pub setting: Option<ScoreTarget>,
    /// Whether a `#RANDOM` drew from the attempt's seed
    /// ([`Ingested::seeded`](crate::Ingested::seeded)): its best may come
    /// from another draw, so the play measures nothing against it.
    pub seeded: bool,
}

/// What an attempt plays.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AttemptKind {
    /// The whole chart, its READY state `lead_in` long.
    Full {
        /// From recording's opening to chart time 0.
        lead_in: TimeUs,
    },
    /// A practice round of this section, in the chart's real time.
    Section(Section),
}

/// What one attempt is fixed with, made afresh for every play, the first,
/// each retry and each practice round, after the play preset was
/// refreshed for it ([`crate::Loaded::attempt`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Attempt {
    /// The play's number in the session, from 1.
    pub number: u32,
    /// The play preset's name and version: the preset this attempt is
    /// evaluated under, whatever a result screen views.
    pub preset: (String, u32),
    /// The play preset's gauges, in its order.
    pub gauges: Vec<GaugeRule>,
    /// The gauge shown, by its index in `gauges`, as the session policy
    /// resolved it once for the attempt ([`crate::Loaded::displayed`]):
    /// what the loading gauge, the play's frames, the report and what
    /// closes the play all use. [`Attempt::new`] gives the first;
    /// [`crate::Loaded::attempt`] sets the policy's.
    pub displayed: GaugeIndex,
    /// Whether an empty POOR breaks the combo.
    pub empty_poor_breaks_combo: bool,
    /// Whether an empty POOR is counted as a POOR.
    pub empty_poor_counted: bool,
    /// The long-note mode for a chart that declares none.
    pub ln_default: LnMode,
    /// The whole chart or a section.
    pub kind: AttemptKind,
    /// The end of the attempt's notes on its play clock ([`NoteEnd`]):
    /// where a skin's `last_note` timer starts, kept apart from any
    /// remaining-time readout.
    pub last_note_end: TimeUs,
    /// A full play's finish point ([`crate::Loaded::finish`]): where its
    /// readouts end and its rhythm clock stops following the tempo; a
    /// practice round, which has none, does not read it.
    pub finish: TimeUs,
    /// The chart's labels, from the ingestion that read the chart.
    pub labels: ChartLabels,
    /// The chart's gauge total as the reference player's song information
    /// gives it ([`song_total`]).
    pub song_total: i32,
    /// The chart's judgment-header declarations, as its ingestion kept
    /// them, from which a skin derives the class it shows whatever rank the
    /// preset judges with.
    pub judgment_headers: Vec<JudgmentHeader>,
    /// The tempo provider and reference tempos, from the chart as loaded
    /// at the attempt's speed over its section.
    pub tempo: AttemptTempo,
    /// The play's best and target. [`Attempt::new`] gives none read (0,
    /// unknown, target 0); [`crate::Loaded::attempt`] gives the play's.
    pub score: ScoreBasis,
    /// The best paced by its play ([`crate::best_series`]): entry `p` the
    /// best play's EX after `p` judged targets, `targets + 1` entries
    /// ending at the best. `None` from [`Attempt::new`], and for a play
    /// whose best has no progress, which paces the best by the line.
    pub pace: Option<Arc<[u32]>>,
    /// The chart's 1× profile as its ingestion built it, shared by every
    /// attempt of the load; `None` from [`Attempt::new`], `Some` from
    /// [`crate::Loaded::attempt`].
    pub profile: Option<Arc<ChartProfile>>,
    /// The whole chart's MAIN tempo, computed once per load, not the
    /// section's that [`tempo`](Self::tempo) gives in practice; `None`
    /// from [`Attempt::new`] and when its histogram is refused.
    pub main: Option<Tempo>,
    /// The preset's key judge areas for the chart's rank
    /// ([`judge_areas`](crate::judge_areas)), which a play skin's
    /// visualizers band their offsets by.
    pub areas: [[i16; 2]; 5],
    /// The speed the chart is loaded at: [`Speed::NORMAL`] from
    /// [`Attempt::new`], the play's from [`crate::Loaded::attempt`].
    pub speed: Speed,
    /// The transform the chart was arranged by ([`crate::Parts::transform`]),
    /// which a skin shows as the lane option: the pass-through from
    /// [`Attempt::new`], the load's from [`crate::Loaded::attempt`].
    pub transform: TransformId,
}

/// What an attempt's notes end at (design.md "Play Lifecycle"; the skin
/// runtime's `last_note_end`), by what it plays.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoteEnd {
    /// The whole chart, played or autoplayed: the last note's time, a long
    /// note's end and a mine included; 0 for a chart without notes.
    Play,
    /// A practice round: the section's end in the chart's 1× time, mapped
    /// exactly to the real time of a chart loaded at `speed`, whatever
    /// notes the chart has.
    Practice {
        /// The section's end, in the chart's 1× time.
        end: TimeUs,
        /// The speed the chart is loaded at.
        speed: Speed,
    },
}

impl NoteEnd {
    /// The end on `chart`'s play clock, as each variant says.
    #[must_use]
    pub fn of(self, chart: &Chart) -> TimeUs {
        match self {
            Self::Play => chart
                .lanes
                .iter()
                .flatten()
                .map(|n| n.end())
                .max()
                .unwrap_or(TimeUs(0)),
            Self::Practice { end, speed } => mapped(end, speed),
        }
    }
}

/// A full play's finish anchor on `chart`'s play clock (design.md "Play
/// Lifecycle", Audio tail; the source's `playtime` less its margin,
/// `play/BMSPlayer.java:198-199` at 0.8.9): the last note's end
/// ([`NoteEnd::Play`]) for a played chart, or, autoplayed, its last
/// object, background sounds included ([`Chart::last_object`]).
#[must_use]
pub fn finish_anchor(chart: &Chart, autoplay: bool) -> TimeUs {
    if autoplay {
        chart.last_object()
    } else {
        NoteEnd::Play.of(chart)
    }
}

impl Attempt {
    /// The attempt numbered `number` of `chart` under `preset`: the whole
    /// chart with a `lead_in` READY state, or the round of `section`, its
    /// notes ending at `last_note_end` ([`NoteEnd::of`]) and a full play
    /// finishing at `finish` ([`crate::Loaded::finish`]), with `chart`'s
    /// tempo provider over the same section ([`AttemptTempo::prepare`]).
    #[must_use]
    #[expect(clippy::too_many_arguments, reason = "each a part of the attempt")]
    pub fn new(
        number: u32,
        preset: &RulePreset,
        lead_in: TimeUs,
        section: Option<&Section>,
        last_note_end: TimeUs,
        finish: TimeUs,
        labels: &ChartLabels,
        chart: &Chart,
    ) -> Self {
        let kind = match section {
            Some(s) => AttemptKind::Section(s.clone()),
            None => AttemptKind::Full { lead_in },
        };
        Self {
            number,
            preset: (preset.id.clone(), preset.version),
            gauges: preset.gauges.clone(),
            displayed: GaugeIndex(0),
            empty_poor_breaks_combo: preset.empty_poor.breaks_combo,
            empty_poor_counted: preset.empty_poor.counted,
            ln_default: preset.ln_mode.default,
            kind,
            last_note_end,
            finish,
            labels: labels.clone(),
            song_total: song_total(chart),
            judgment_headers: chart.meta.judgment_headers.clone(),
            tempo: AttemptTempo::prepare(chart, section),
            score: ScoreBasis::default(),
            pace: None,
            profile: None,
            main: None,
            areas: crate::judge_areas(chart, preset),
            speed: Speed::NORMAL,
            transform: chart_transform::PASSTHROUGH,
        }
    }
}

/// `chart`'s gauge total as the reference player's song information gives
/// it, whatever the play preset (beatoraja `IntegerPropertyFactory.java:
/// 389-394`, `(int) getTotal()`): its `#TOTAL` read as the reference decoder
/// reads it, a number above 0 ([`HeaderPolicy::DefExRankFirst`]), else the
/// default the reference sets for an absent one, `max(260, 7.605 n /
/// (0.01 n + 6.5))` (`play/BMSPlayerRule.java:68-80`). `n` is the whole
/// chart's notes as the reference counts them in its default long-note
/// mode, each tap and each long note once and no mine (jbms-parser
/// `TimeLine.getTotalNotes`). Both are truncated exactly, the default as
/// the gauge computes it ([`DefaultTotal::NotesCurve`]); the reference's
/// `double` default shows one less at 4 420 notes (663 exactly, 662 in
/// `double`), a byproduct not reproduced (design.md "Design Principles").
/// Past `i32` it saturates.
#[must_use]
pub fn song_total(chart: &Chart) -> i32 {
    if let Some(milli) = HeaderPolicy::DefExRankFirst
        .read(&chart.meta.judgment_headers)
        .total_milli
    {
        return i32::try_from(milli / 1_000).unwrap_or(i32::MAX);
    }
    let notes = chart
        .lanes
        .iter()
        .flatten()
        .filter(|n| !matches!(n.kind, NoteKind::Mine { .. }))
        .count();
    i32::try_from(DefaultTotal::NotesCurve.milli(notes) / 1_000).unwrap_or(i32::MAX)
}

#[cfg(test)]
mod tests {
    use bms_model::{BgmEvent, ChartBuilder, Lane, SoundId, Speed, TimeUs};

    use super::NoteEnd;

    const MS: i64 = 1_000;

    /// The whole chart's notes end at the last note's time, a long note's
    /// end and a mine included, whatever background sounds follow; a
    /// round's at its 1× section end mapped to the loaded speed, exactly
    /// at the edge of the time range too.
    #[test]
    fn the_note_end_follows_what_the_attempt_plays() {
        let lane = |i| Lane::new(i).unwrap();
        let mut chart = ChartBuilder::new(150_000)
            .tap(lane(1), TimeUs(1_000 * MS))
            .long(lane(2), TimeUs(2_000 * MS), TimeUs(3_500 * MS))
            .tap(lane(3), TimeUs(5_000 * MS))
            .mine(lane(4), TimeUs(9_000 * MS), 1)
            .build()
            .unwrap();
        assert_eq!(NoteEnd::Play.of(&chart), TimeUs(9_000 * MS));
        chart.bgm.push(BgmEvent {
            time: TimeUs(12_000 * MS),
            sound: SoundId(1),
        });
        assert_eq!(NoteEnd::Play.of(&chart), TimeUs(9_000 * MS));
        // 4 000 ms · 100 / 75.
        let practice = NoteEnd::Practice {
            end: TimeUs(4_000 * MS),
            speed: Speed::from_twentieths(15).unwrap(),
        };
        assert_eq!(practice.of(&chart), TimeUs(5_333_333));
        let practice = NoteEnd::Practice {
            end: TimeUs(4_000 * MS),
            speed: Speed::NORMAL,
        };
        assert_eq!(practice.of(&chart), TimeUs(4_000 * MS));
        // floor(i64::MAX · 100 / 150).
        let practice = NoteEnd::Practice {
            end: TimeUs(i64::MAX),
            speed: Speed::from_twentieths(30).unwrap(),
        };
        assert_eq!(practice.of(&chart), TimeUs(6_148_914_691_236_517_204));
    }

    /// A full play's finish anchor: the last note's end when played; the
    /// last object, a background sound after the last note included, when
    /// autoplayed.
    #[test]
    fn the_finish_anchor_is_the_last_note_or_the_last_object() {
        let lane = |i| Lane::new(i).unwrap();
        let mut chart = ChartBuilder::new(150_000)
            .tap(lane(1), TimeUs(1_000 * MS))
            .long(lane(2), TimeUs(2_000 * MS), TimeUs(3_500 * MS))
            .build()
            .unwrap();
        chart.bgm.push(BgmEvent {
            time: TimeUs(6_000 * MS),
            sound: SoundId(1),
        });
        assert_eq!(super::finish_anchor(&chart, false), TimeUs(3_500 * MS));
        assert_eq!(super::finish_anchor(&chart, true), TimeUs(6_000 * MS));
    }

    /// Without notes, the whole chart ends at 0 whatever background
    /// sounds it has, and a round at its section's end still.
    #[test]
    fn the_note_end_without_notes() {
        let mut empty = ChartBuilder::new(150_000).build().unwrap();
        empty.bgm.push(BgmEvent {
            time: TimeUs(7_000 * MS),
            sound: SoundId(1),
        });
        assert_eq!(NoteEnd::Play.of(&empty), TimeUs(0));
        let practice = NoteEnd::Practice {
            end: TimeUs(4_000 * MS),
            speed: Speed::NORMAL,
        };
        assert_eq!(practice.of(&empty), TimeUs(4_000 * MS));
    }

    /// A chart of `taps` taps on key 1, one long note on key 2 and one mine
    /// on key 3, with `headers` declared.
    fn counted(taps: i64, headers: &[bms_model::HeaderValue]) -> bms_model::Chart {
        let lane = |i| Lane::new(i).unwrap();
        let mut b = ChartBuilder::new(150_000)
            .long(lane(2), TimeUs(0), TimeUs(500 * MS))
            .mine(lane(3), TimeUs(0), 1);
        for t in 0..taps {
            b = b.tap(lane(1), TimeUs(t * MS));
        }
        let mut chart = b.build().unwrap();
        chart.meta.judgment_headers = headers
            .iter()
            .map(|&value| bms_model::JudgmentHeader {
                name: bms_model::JudgmentHeaderName::Total,
                value,
            })
            .collect();
        chart
    }

    /// The song total is the `#TOTAL` the reference decoder reads (above 0,
    /// the last such one), truncated, else `max(260, 7.605 n / (0.01 n +
    /// 6.5))` truncated exactly over the taps and long notes, each once, no
    /// mine: 260 to 337 notes, 663 at 4 420 notes (the reference's `double`
    /// shows 662), whatever the preset.
    #[test]
    fn the_song_total_is_the_references() {
        use bms_model::HeaderValue;
        let total = |taps, headers: &[HeaderValue]| super::song_total(&counted(taps, headers));
        assert_eq!(total(3, &[]), 260);
        // 336 taps and the long note: 337 notes; one more passes 260.
        assert_eq!(total(336, &[]), 260);
        assert_eq!(total(337, &[]), 260);
        // 1 000 notes: 460.909.
        assert_eq!(total(999, &[]), 460);
        assert_eq!(total(4_419, &[]), 663);
        assert_eq!(total(4_418, &[]), 662);
        assert_eq!(total(4_420, &[]), 663);
        assert_eq!(
            total(3, &[HeaderValue::decimal_milli(300_700)]),
            300,
            "truncated"
        );
        assert_eq!(total(3, &[HeaderValue::decimal_milli(500)]), 0);
        for refused in [
            HeaderValue::integer(0),
            HeaderValue::integer(-5),
            HeaderValue::NotANumber,
        ] {
            assert_eq!(
                total(3, &[HeaderValue::integer(200), refused]),
                200,
                "{refused:?} keeps the earlier one"
            );
            assert_eq!(total(3, &[refused]), 260, "{refused:?} alone");
        }
        assert_eq!(
            total(3, &[HeaderValue::Integer(10_i128.pow(29))]),
            i32::MAX,
            "saturates"
        );
    }
}
