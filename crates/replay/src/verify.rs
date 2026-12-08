use std::path::Path;

use bms_model::{Chart, LnMode, ModelError, TimeUs};
use bms_parser::{LOADER_VERSION, LoadError, LoadOptions};
use eval::{
    Conditions, EvalError, EvalInput, Evaluation, Evaluator, JudgeAssist, Section, accepts_initial,
    evaluation_time,
};
use rules::{CanonicalError, Implementation, RulePreset};

use chart_transform::{ChartTransform, LaneOption};

use crate::{EndStatus, PlayRecord, preset_hash};

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum VerifyError {
    #[error("the record has no played attempt: it was cancelled before playback")]
    NoPlayedAttempt,
    #[error("the record was made by evaluator version {0}, which this build does not run")]
    UnsupportedEvaluator(u32),
    #[error("the record's preset copy cannot be decoded")]
    PresetCopy(#[source] CanonicalError),
    #[error("the record was made by loader version {0}, which this build does not run")]
    UnsupportedLoader(u32),
    #[error("the chart cannot be loaded")]
    Load(#[source] LoadError),
    #[error("the chart resolves to another chart than the record's")]
    ResolvedChartMismatch,
    #[error("the chart plays at the record's speed otherwise than the record's")]
    PlayedChartMismatch,
    #[error("the record's chart transform {id:?} version {version} is unknown")]
    UnknownTransform { id: String, version: u32 },
    #[error("the transformed chart is invalid")]
    InvalidTransformedChart(#[source] ModelError),
    #[error("the record was judged in {recorded:?}, but the chart is judged in {in_effect:?}")]
    LnModeMismatch { recorded: LnMode, in_effect: LnMode },
    #[error("the record cannot be evaluated")]
    Eval(#[source] EvalError),
    #[error("evaluating the record needs {needed} bytes, over the budget of {budget}")]
    TooLarge { needed: usize, budget: usize },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Coverage {
    Recorded,
    NoInputAfter(TimeUs),
    EndedMidway(TimeUs),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReEvaluation {
    pub evaluation: Evaluation,
    pub as_played: bool,
    pub coverage: Coverage,
    pub started_at_default: Vec<bool>,
}

fn practice_section(record: &PlayRecord, preset: &RulePreset) -> Option<(Section, Vec<bool>)> {
    let practice = record.play_type.practice()?;
    let (initial_gauges, started_at_default) = preset
        .gauges
        .iter()
        .map(|rule| {
            practice
                .initial_gauges
                .iter()
                .find(|g| g.id == rule.id)
                .map(|g| g.value)
                .filter(|&v| accepts_initial(rule, v))
                .map_or((rule.start, true), |v| (v, false))
        })
        .unzip();
    let section = Section {
        start: practice.start,
        end: practice.end,
        lead_in: practice.lead_in,
        initial_gauges,
    };
    Some((section, started_at_default))
}

fn recorded_preset(record: &PlayRecord) -> Result<RulePreset, VerifyError> {
    if !record.played() {
        return Err(VerifyError::NoPlayedAttempt);
    }
    let evaluator = record.versions.evaluator;
    if evaluator != Implementation::STANDARD_VERSION {
        return Err(VerifyError::UnsupportedEvaluator(evaluator));
    }
    RulePreset::from_canonical_bytes(&record.preset.canonical_bytes)
        .map_err(VerifyError::PresetCopy)
}

pub fn check_record(record: &PlayRecord) -> Result<RulePreset, VerifyError> {
    let preset = recorded_preset(record)?;
    let loader = record.chart.identity.loader_version;
    if loader != LOADER_VERSION {
        return Err(VerifyError::UnsupportedLoader(loader));
    }
    Ok(preset)
}

#[must_use]
pub fn conditions(record: &PlayRecord, chart: &Chart) -> Conditions {
    Conditions {
        ln_mode: chart.ln_mode_in_effect(record.ln_mode),
        judge: JudgeAssist::of(record.assist.expand_judge),
    }
}

pub fn batch_bytes(
    record: &PlayRecord,
    chart: &Chart,
    preset: &RulePreset,
) -> Result<usize, EvalError> {
    let device = record.devices.profile();
    let probe = Evaluator::new(
        chart,
        preset,
        conditions(record, chart),
        &device,
        &record.start,
        None,
        0,
    )?;
    Ok(probe.batch_bytes(record.events.len(), record.start.held.len()))
}

pub fn admit(
    record: &PlayRecord,
    chart: &Chart,
    preset: &RulePreset,
    budget: usize,
) -> Result<(), VerifyError> {
    let needed = batch_bytes(record, chart, preset).map_err(VerifyError::Eval)?;
    if needed > budget {
        return Err(VerifyError::TooLarge { needed, budget });
    }
    Ok(())
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecordedChart {
    pub chart: Chart,
    pub assisted: bool,
}

pub fn load_recorded_chart(
    record: &PlayRecord,
    bytes: &[u8],
    dir: &Path,
) -> Result<Chart, VerifyError> {
    load_recorded(record, bytes, dir).map(|r| r.chart)
}

pub fn load_recorded(
    record: &PlayRecord,
    bytes: &[u8],
    dir: &Path,
) -> Result<RecordedChart, VerifyError> {
    check_record(record)?;
    let recorded = &record.chart;
    let opts = LoadOptions {
        seed: recorded.random_seed,
        speed: record.speed,
        ..LoadOptions::default()
    };
    let loaded = bms_parser::load_bms(bytes, dir, &opts).map_err(VerifyError::Load)?;
    if loaded.chart.identity.resolved_hash != recorded.identity.resolved_hash {
        return Err(VerifyError::ResolvedChartMismatch);
    }
    if loaded.chart.identity.played_hash != recorded.identity.played_hash {
        return Err(VerifyError::PlayedChartMismatch);
    }
    let Some(transform) = LaneOption::of(&recorded.transform.id, recorded.transform.version) else {
        return Err(VerifyError::UnknownTransform {
            id: recorded.transform.id.clone(),
            version: recorded.transform.version,
        });
    };
    let chart = transformed(&transform, loaded.chart, recorded.random_seed)?;
    let in_effect = chart.ln_mode_in_effect(record.ln_mode);
    if in_effect != record.ln_mode {
        return Err(VerifyError::LnModeMismatch {
            recorded: record.ln_mode,
            in_effect,
        });
    }
    let assisted = record.assist.applied(&chart);
    let chart = record
        .assist
        .apply(chart)
        .map_err(VerifyError::InvalidTransformedChart)?;
    chart
        .validate()
        .map_err(VerifyError::InvalidTransformedChart)?;
    Ok(RecordedChart { chart, assisted })
}

fn transformed(
    transform: &dyn ChartTransform,
    chart: Chart,
    seed: u64,
) -> Result<Chart, VerifyError> {
    let chart = transform.apply(chart, seed);
    chart
        .validate()
        .map_err(VerifyError::InvalidTransformedChart)?;
    Ok(chart)
}

pub fn evaluate_record(
    record: &PlayRecord,
    chart: &Chart,
    preset_override: Option<&RulePreset>,
) -> Result<ReEvaluation, VerifyError> {
    let recorded = recorded_preset(record)?;
    evaluate_under(record, chart, preset_override.unwrap_or(&recorded)).map_err(VerifyError::Eval)
}

pub fn evaluate_under(
    record: &PlayRecord,
    chart: &Chart,
    preset: &RulePreset,
) -> Result<ReEvaluation, EvalError> {
    let watermark = record.status.finalized;
    let as_played = preset_hash(preset) == record.preset.sha256;
    let aborted = record.status.end == EndStatus::EndedMidway;
    let device = record.devices.profile();
    let (section, started_at_default) = practice_section(record, preset).unzip();
    let (events, finalized, no_input_after) = if as_played || aborted {
        (record.events.clone(), watermark, None)
    } else {
        let played = record
            .events
            .iter()
            .filter(|e| evaluation_time(e, &device) <= watermark)
            .copied()
            .collect();
        let deadline = Evaluator::new(
            chart,
            preset,
            conditions(record, chart),
            &device,
            &record.start,
            section.as_ref(),
            0,
        )?
        .final_deadline();
        (played, deadline, Some(watermark).filter(|&w| deadline > w))
    };
    let input = EvalInput {
        events,
        device,
        start: record.start.clone(),
        finalized: Some(finalized),
        section,
        ln_mode: chart.ln_mode_in_effect(record.ln_mode),
    };
    let judge = JudgeAssist::of(record.assist.expand_judge);
    let mut evaluation = eval::evaluate_with(chart, &input, preset, judge)?;
    let coverage = if aborted {
        if !as_played {
            for g in &mut evaluation.gauges {
                g.cleared = false;
            }
        }
        Coverage::EndedMidway(watermark)
    } else if let Some(t) = no_input_after {
        Coverage::NoInputAfter(t)
    } else {
        Coverage::Recorded
    };
    Ok(ReEvaluation {
        evaluation,
        as_played,
        coverage,
        started_at_default: started_at_default.unwrap_or_default(),
    })
}

#[cfg(test)]
mod tests;
