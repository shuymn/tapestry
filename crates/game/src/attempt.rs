use std::sync::Arc;

use bms_model::{AssistOptions, Chart, ChartProfile, JudgmentHeader, LnMode, Speed, Tempo, TimeUs};
use chart_transform::TransformId;
use eval::Section;
use rules::{DefaultTotal, GaugeRule, HeaderPolicy, LaneTable, PerLaneClass, RulePreset};

use crate::bests::ScoreTarget;
use crate::policy::GaugeIndex;
use crate::practice::mapped;
use crate::prepare::ChartLabels;
use crate::tempo::AttemptTempo;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Preparation {
    Ready,
    Cancelled,
    Refused(PreparationRefusal),
    Missed,
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub struct PreparationRefusal {
    pub location: Option<String>,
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

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ScoreBasis {
    pub best: u32,
    pub best_known: bool,
    pub target: u32,
    pub setting: Option<ScoreTarget>,
    pub seeded: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AttemptKind {
    Full { lead_in: TimeUs },
    Section(Section),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Attempt {
    pub number: u32,
    pub preset: (String, u32),
    pub gauges: Vec<GaugeRule>,
    pub displayed: GaugeIndex,
    pub empty_poor_breaks_combo: bool,
    pub empty_poor_counted: bool,
    pub ln_mode: LnMode,
    pub kind: AttemptKind,
    pub last_note_end: TimeUs,
    pub finish: TimeUs,
    pub labels: ChartLabels,
    pub song_total: i32,
    pub judgment_headers: Vec<JudgmentHeader>,
    pub tempo: AttemptTempo,
    pub score: ScoreBasis,
    pub pace: Option<Arc<[u32]>>,
    pub profile: Option<Arc<ChartProfile>>,
    pub main: Option<Tempo>,
    pub areas: [[i16; 2]; 5],
    pub speed: Speed,
    pub transform: TransformId,
    pub replay: bool,
    pub assist: AssistOptions,
    pub windows: Option<PerLaneClass<LaneTable>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoteEnd {
    Play,
    Practice { end: TimeUs, speed: Speed },
}

impl NoteEnd {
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

#[must_use]
pub fn finish_anchor(chart: &Chart, autoplay: bool) -> TimeUs {
    if autoplay {
        chart.last_object()
    } else {
        NoteEnd::Play.of(chart)
    }
}

impl Attempt {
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
        ln_mode: LnMode,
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
            ln_mode,
            kind,
            last_note_end,
            finish,
            labels: labels.clone(),
            song_total: song_total(chart, ln_mode),
            judgment_headers: chart.meta.judgment_headers.clone(),
            tempo: AttemptTempo::prepare(chart, section),
            score: ScoreBasis::default(),
            pace: None,
            profile: None,
            main: None,
            areas: crate::judge_areas(chart, preset),
            speed: Speed::NORMAL,
            transform: chart_transform::PASSTHROUGH,
            replay: false,
            assist: AssistOptions::NONE,
            windows: windows(chart, preset, false),
        }
    }
}

#[must_use]
pub fn windows(
    chart: &Chart,
    preset: &RulePreset,
    expand_judge: bool,
) -> Option<PerLaneClass<LaneTable>> {
    let headers = preset.headers.read(&chart.meta.judgment_headers);
    let tables = preset.window_policy.prepare(&preset.tables, headers.rank)?;
    Some(if expand_judge {
        tables.expanded()
    } else {
        tables
    })
}

#[must_use]
pub fn song_total(chart: &Chart, ln_mode: LnMode) -> i32 {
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
        .map(|n| ln_mode.judgments(&n.kind) as usize)
        .sum();
    i32::try_from(DefaultTotal::NotesCurve.milli(notes) / 1_000).unwrap_or(i32::MAX)
}

#[cfg(test)]
mod tests {
    use bms_model::{BgmEvent, ChartBuilder, Lane, SoundId, Speed, TimeUs};

    use super::NoteEnd;

    const MS: i64 = 1_000;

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
        let practice = NoteEnd::Practice {
            end: TimeUs(i64::MAX),
            speed: Speed::from_twentieths(30).unwrap(),
        };
        assert_eq!(practice.of(&chart), TimeUs(6_148_914_691_236_517_204));
    }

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

    #[test]
    fn the_song_total_is_the_references() {
        use bms_model::HeaderValue;
        let total = |taps, headers: &[HeaderValue]| {
            super::song_total(&counted(taps, headers), bms_model::LnMode::Ln)
        };
        assert_eq!(total(3, &[]), 260);
        assert_eq!(total(336, &[]), 260);
        assert_eq!(total(337, &[]), 260);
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
