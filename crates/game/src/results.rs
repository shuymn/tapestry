use bms_model::{Chart, TimeUs};
use eval::{EvalError, Evaluation, JudgeEvent, JudgeEventKind, Tally};
use replay::PlayRecord;
use replay::verify::ReEvaluation;
use rules::{Implementation, Judgment, RulePreset};

#[derive(Clone, Copy, Debug)]
pub struct ResultContext<'a> {
    pub record: &'a PlayRecord,
    pub chart: &'a Chart,
    pub preset: &'a RulePreset,
    pub live: &'a [JudgeEvent],
    pub tally: &'a Tally,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RecommendedOffset {
    pub median: TimeUs,
    pub spread: TimeUs,
    pub samples: usize,
}

pub const MIN_OFFSET_SAMPLES: usize = 32;

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ReEvaluationError {
    #[error("the record has no played attempt: it was cancelled before playback")]
    NoPlayedAttempt,
    #[error("the record was made by evaluator version {0}, which this build does not run")]
    UnsupportedEvaluator(u32),
    #[error("the record names another preset")]
    PresetMismatch,
    #[error("the record cannot be evaluated")]
    Eval(#[source] EvalError),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResultSummary {
    pub evaluation: Result<Evaluation, ReEvaluationError>,
    pub matches_live: bool,
    pub recommended_offset: Option<RecommendedOffset>,
}

pub trait ResultExtension {
    fn on_play_end(&mut self, ctx: &ResultContext<'_>) -> ResultSummary;
}

#[derive(Clone, Copy, Debug, Default)]
pub struct ReEvaluate;

impl ReEvaluate {
    pub fn under(
        ctx: &ResultContext<'_>,
        preset: &RulePreset,
    ) -> Result<ReEvaluation, ReEvaluationError> {
        check_reevaluable(ctx.record)?;
        replay::verify::evaluate_under(ctx.record, ctx.chart, preset)
            .map_err(ReEvaluationError::Eval)
    }
}

fn check_reevaluable(rec: &PlayRecord) -> Result<(), ReEvaluationError> {
    if !rec.played() {
        Err(ReEvaluationError::NoPlayedAttempt)
    } else if rec.versions.evaluator == Implementation::STANDARD_VERSION {
        Ok(())
    } else {
        Err(ReEvaluationError::UnsupportedEvaluator(
            rec.versions.evaluator,
        ))
    }
}

impl ResultExtension for ReEvaluate {
    fn on_play_end(&mut self, ctx: &ResultContext<'_>) -> ResultSummary {
        let rec = ctx.record;
        let evaluation = if replay::preset_hash(ctx.preset) == rec.preset.sha256 {
            Self::under(ctx, ctx.preset).map(|r| r.evaluation)
        } else {
            check_reevaluable(rec).and(Err(ReEvaluationError::PresetMismatch))
        };
        ResultSummary {
            matches_live: evaluation
                .as_ref()
                .is_ok_and(|e| e.events == ctx.live && e.tally == *ctx.tally),
            recommended_offset: evaluation.as_ref().ok().and_then(|e| recommend(&e.events)),
            evaluation,
        }
    }
}

pub fn press_deviations(events: &[JudgeEvent]) -> impl Iterator<Item = (Judgment, TimeUs)> {
    events.iter().filter_map(|e| match e.kind {
        JudgeEventKind::Judged {
            judgment,
            deviation: Some(d),
            end: false,
            ..
        } => Some((judgment, d)),
        _ => None,
    })
}

fn recommend(events: &[JudgeEvent]) -> Option<RecommendedOffset> {
    let mut d: Vec<i64> = press_deviations(events).map(|(_, d)| d.0).collect();
    let n = d.len();
    if n < MIN_OFFSET_SAMPLES {
        return None;
    }
    d.sort_unstable();
    Some(RecommendedOffset {
        median: TimeUs(d[n / 2]),
        spread: TimeUs(d[3 * n / 4] - d[n / 4]),
        samples: n,
    })
}

#[cfg(test)]
mod tests {
    use bms_model::{Lane, TimeUs};
    use eval::{JudgeEvent, JudgeEventKind};
    use rules::Judgment;

    use super::{MIN_OFFSET_SAMPLES, RecommendedOffset, recommend};

    fn judged(deviation: Option<i64>) -> JudgeEvent {
        JudgeEvent {
            seq: 0,
            time: TimeUs(0),
            origin: None,
            kind: JudgeEventKind::Judged {
                end: false,
                lane: Lane::SCRATCH,
                note: 0,
                judgment: Judgment::Great,
                deviation: deviation.map(TimeUs),
                release: None,
                combo: 0,
                presses: 0,
            },
        }
    }

    #[test]
    fn recommendation_needs_enough_presses_and_takes_median_and_quartiles() {
        let mut events: Vec<JudgeEvent> = (0..32)
            .map(|i| judged(Some((((i * 13) % 32) - 15) * 1_000)))
            .collect();
        events.push(judged(None));
        events.push(JudgeEvent {
            kind: JudgeEventKind::SongEnd,
            ..judged(None)
        });
        assert_eq!(MIN_OFFSET_SAMPLES, 32);
        assert_eq!(
            recommend(&events),
            Some(RecommendedOffset {
                median: TimeUs(1_000),
                spread: TimeUs(9_000 - -7_000),
                samples: 32,
            })
        );
        events.remove(0);
        assert_eq!(recommend(&events), None);
    }
}
