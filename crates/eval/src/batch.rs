use bms_model::{Chart, LnMode, TimeUs};
use rules::{GaugeKind, GaugeValue, RulePreset};

use crate::EvalError;
use crate::evaluator::{Conditions, Evaluator, JudgeAssist, JudgeEvent, JudgeEventKind, Tally};
use crate::input::{DeviceProfile, InputStart, PhysicalInputEvent, Section, evaluation_time};
use crate::merge::{Staged, merge};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct EvalInput {
    pub events: Vec<PhysicalInputEvent>,
    pub device: DeviceProfile,
    pub start: InputStart,
    pub finalized: Option<TimeUs>,
    pub section: Option<Section>,
    pub ln_mode: LnMode,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GaugePoint {
    pub time: TimeUs,
    pub value: GaugeValue,
    pub reference: GaugeValue,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GaugeResult {
    pub start: GaugeValue,
    pub value: GaugeValue,
    pub reference: GaugeValue,
    pub failed_at: Option<TimeUs>,
    pub cleared: bool,
    pub history: Vec<GaugePoint>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Evaluation {
    pub events: Vec<JudgeEvent>,
    pub tally: Tally,
    pub gauges: Vec<GaugeResult>,
    pub completed: bool,
    pub final_deadline: TimeUs,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ComboLamp {
    #[default]
    None,
    FullCombo,
    Perfect,
    Max,
}

impl Evaluation {
    #[must_use]
    pub fn combo_lamp(&self, preset: &RulePreset) -> ComboLamp {
        let broken = self.events.iter().any(|ev| {
            matches!(ev.kind, JudgeEventKind::Judged { judgment, .. }
                if *preset.score.breaks_combo.get(judgment))
        });
        let empty_poor = preset.empty_poor.breaks_combo && self.tally.empty_poor > 0;
        if !self.completed || broken || empty_poor {
            return ComboLamp::None;
        }
        let c = &self.tally.counts;
        if c.good != 0 || c.bad != 0 || c.poor != 0 {
            ComboLamp::FullCombo
        } else if c.great != 0 {
            ComboLamp::Perfect
        } else {
            ComboLamp::Max
        }
    }
}

pub fn evaluate(
    chart: &Chart,
    input: &EvalInput,
    rule: &RulePreset,
) -> Result<Evaluation, EvalError> {
    evaluate_with(chart, input, rule, JudgeAssist::Off)
}

pub fn evaluate_with(
    chart: &Chart,
    input: &EvalInput,
    rule: &RulePreset,
    judge: JudgeAssist,
) -> Result<Evaluation, EvalError> {
    let merged = merge_log(&input.events, &input.device);
    let mut ev = Evaluator::new(
        chart,
        rule,
        Conditions {
            ln_mode: input.ln_mode,
            judge,
        },
        &input.device,
        &input.start,
        input.section.as_ref(),
        merged.len(),
    )?;
    let last_input = merged.last().map(|e| evaluation_time(e, &input.device));
    let inputs = merged.len();
    for e in merged {
        ev.push_input(e).map_err(EvalError::Input)?;
    }
    let to = input
        .finalized
        .unwrap_or_else(|| last_input.map_or(ev.final_deadline(), |t| t.max(ev.final_deadline())));
    let mut events = Vec::with_capacity(ev.max_events(inputs));
    let _ = ev.advance_to(to, &mut events);
    let completed = ev.is_complete();
    let mut histories = vec![Vec::new(); rule.gauges.len()];
    for e in &events {
        if let JudgeEventKind::Gauge {
            gauge,
            value,
            reference,
        } = e.kind
            && let Some(h) = histories.get_mut(gauge)
        {
            h.push(GaugePoint {
                time: e.time,
                value,
                reference,
            });
        }
    }
    let gauges = rule
        .gauges
        .iter()
        .zip(ev.gauges())
        .zip(histories)
        .enumerate()
        .map(|(i, ((rule, state), history))| {
            let passed = match rule.kind {
                GaugeKind::EndThreshold { clear } => state.value >= clear,
                GaugeKind::Survival { .. } => state.failed_at.is_none(),
            };
            GaugeResult {
                start: input
                    .section
                    .as_ref()
                    .and_then(|s| s.initial_gauges.get(i))
                    .copied()
                    .unwrap_or(rule.start),
                value: state.value,
                reference: state.reference,
                failed_at: state.failed_at,
                cleared: completed && passed,
                history,
            }
        })
        .collect();
    Ok(Evaluation {
        tally: *ev.tally(),
        gauges,
        completed,
        final_deadline: ev.final_deadline(),
        events,
    })
}

fn merge_log(events: &[PhysicalInputEvent], device: &DeviceProfile) -> Vec<PhysicalInputEvent> {
    let mut sources: Vec<_> = events.iter().map(|e| e.source).collect();
    sources.sort_unstable();
    sources.dedup();
    let mut staged: Vec<Staged> = sources
        .iter()
        .map(|&s| Staged::with_capacity(s, events.iter().filter(|e| e.source == s).count()))
        .collect();
    for e in events {
        if let Ok(i) = sources.binary_search(&e.source) {
            let _ = staged[i].push(*e);
        }
    }
    let mut out = Vec::with_capacity(events.len());
    merge(&mut staged, device, TimeUs(i64::MAX), &mut out);
    out
}
