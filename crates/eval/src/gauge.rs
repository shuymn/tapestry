#![deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]

use bms_model::TimeUs;
use rules::{
    CorrectionFactors, Factor, GaugeDelta, GaugeKind, GaugeRule, GaugeValue, Judgment, MineRule,
};

#[must_use]
pub fn accepts_initial(rule: &GaugeRule, v: GaugeValue) -> bool {
    (rule.min..=rule.max).contains(&v)
        && match rule.kind {
            GaugeKind::EndThreshold { .. } => true,
            GaugeKind::Survival { fails_below } => v > GaugeValue::EMPTY && v >= fails_below,
        }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Cause {
    Judged(Judgment),
    EmptyPoor,
    Mine(i32),
    HcnTick { gain: bool, num: u32, den: u32 },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GaugeState {
    pub value: GaugeValue,
    pub reference: GaugeValue,
    pub failed_at: Option<TimeUs>,
}

pub(crate) fn increment(total_milli: i64, notes: usize) -> i128 {
    let notes = i128::try_from(notes).unwrap_or(i128::MAX);
    (i128::from(total_milli) * 100).div_euclid(notes.max(1))
}

fn times((num, den): (i128, i128), f: Factor) -> (i128, i128) {
    (num.saturating_mul(f.num), den.saturating_mul(f.den))
}

fn change(
    rule: &GaugeRule,
    mine: &MineRule,
    cause: Cause,
    increment: i128,
    correction: CorrectionFactors,
    before: GaugeValue,
) -> i128 {
    let base = match cause {
        Cause::Judged(j) => *rule.change.get(j),
        Cause::EmptyPoor => rule.empty_poor,
        Cause::Mine(damage) => return i128::from(mine.change(damage).0),
        Cause::HcnTick { gain: true, .. } => rule.change.great,
        Cause::HcnTick { gain: false, .. } => rule.change.bad,
    };
    let mut d = match base {
        GaugeDelta::Fixed(v) => (i128::from(v.0), 1),
        GaugeDelta::TotalShare { num, den } => {
            (increment.saturating_mul(i128::from(num)), i128::from(den))
        }
    };
    if d.0 > 0 {
        d = times(d, correction.increase);
    } else if d.0 < 0 {
        d = times(d, correction.damage);
    }
    if let Cause::HcnTick { num, den, .. } = cause {
        d = times(
            d,
            Factor {
                num: i128::from(num),
                den: i128::from(den),
            },
        );
    }
    if d.0 < 0
        && let Some(band) = rule.low_damage.iter().find(|b| b.applies_at(before))
    {
        d = times(
            d,
            Factor {
                num: i128::from(band.num),
                den: i128::from(band.den),
            },
        );
    }
    d.0.div_euclid(d.1.max(1))
}

fn step(rule: &GaugeRule, before: GaugeValue, delta: i128) -> GaugeValue {
    let next = i128::from(before.0)
        .saturating_add(delta)
        .clamp(i128::from(rule.min.0), i128::from(rule.max.0));
    GaugeValue(i64::try_from(next).unwrap_or(rule.max.0))
}

#[derive(Clone, Debug)]
pub(crate) struct Gauges {
    states: Vec<GaugeState>,
    corrections: Vec<CorrectionFactors>,
    increment: i128,
}

impl Gauges {
    pub(crate) fn new(
        rules: &[GaugeRule],
        total_milli: i64,
        notes: usize,
        initial: Option<&[GaugeValue]>,
    ) -> Self {
        let states: Vec<GaugeState> = rules
            .iter()
            .enumerate()
            .map(|(i, r)| {
                let start = initial.and_then(|v| v.get(i)).copied().unwrap_or(r.start);
                GaugeState {
                    value: start,
                    reference: start,
                    failed_at: None,
                }
            })
            .collect();
        Self {
            states,
            corrections: rules
                .iter()
                .map(|r| r.correction.factors(total_milli, notes))
                .collect(),
            increment: increment(total_milli, notes),
        }
    }

    pub(crate) fn accepts(rules: &[GaugeRule], initial: &[GaugeValue]) -> bool {
        rules.len() == initial.len()
            && rules
                .iter()
                .zip(initial)
                .all(|(r, &v)| accepts_initial(r, v))
    }

    pub(crate) fn states(&self) -> &[GaugeState] {
        &self.states
    }

    pub(crate) fn apply(
        &mut self,
        rules: &[GaugeRule],
        mine: &MineRule,
        cause: Cause,
        time: TimeUs,
    ) {
        let gauges = rules.iter().zip(&mut self.states).zip(&self.corrections);
        for ((rule, state), &correction) in gauges {
            let d = change(
                rule,
                mine,
                cause,
                self.increment,
                correction,
                state.reference,
            );
            state.reference = step(rule, state.reference, d);
            if state.failed_at.is_some() {
                continue;
            }
            state.value = state.reference;
            if let GaugeKind::Survival { fails_below } = rule.kind
                && (state.value <= GaugeValue::EMPTY || state.value < fails_below)
            {
                state.value = GaugeValue::EMPTY;
                state.failed_at = Some(time);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::increment;

    #[test]
    fn increment_floors_and_survives_extreme_totals() {
        assert_eq!(increment(160_000, 1), 16_000_000);
        assert_eq!(increment(160_000, 10_000), 1_600);
        assert_eq!(increment(160_000, usize::MAX), 0);
        assert_eq!(increment(100_001, 3), 3_333_366);
        assert_eq!(increment(i64::MAX, 1), i128::from(i64::MAX) * 100);
    }
}
