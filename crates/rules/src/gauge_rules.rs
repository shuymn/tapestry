use crate::{
    GaugeDelta, GaugeKind, GaugeRule, GaugeValue, LowDamage, PerJudgment, TotalCorrection,
};

pub(crate) const fn centi(n: i64) -> GaugeDelta {
    GaugeDelta::Fixed(GaugeValue::centi_percent(n))
}

pub(crate) const fn pct(n: i64) -> GaugeValue {
    GaugeValue(n * GaugeValue::PERCENT)
}

pub(crate) fn end_gauge(
    id: &str,
    lamp: u16,
    clear: i64,
    up: [(u32, u32); 2],
    damage: [i64; 3],
) -> GaugeRule {
    let [best, good] = up.map(|(num, den)| GaugeDelta::TotalShare { num, den });
    let [bad, poor, empty] = damage.map(|d| centi(-d));
    GaugeRule {
        id: id.to_owned(),
        lamp,
        kind: GaugeKind::EndThreshold { clear: pct(clear) },
        start: pct(20),
        min: pct(2),
        max: GaugeValue::FULL,
        change: PerJudgment {
            perfect: best,
            great: best,
            good,
            bad,
            poor,
        },
        empty_poor: empty,
        correction: TotalCorrection::None,
        low_damage: Vec::new(),
    }
}

pub(crate) fn survival_gauge(
    id: &str,
    lamp: u16,
    fails_below: GaugeValue,
    change: [i64; 6],
    correction: TotalCorrection,
    low_damage: Vec<LowDamage>,
) -> GaugeRule {
    let [perfect, great, good, bad, poor, empty] = change.map(centi);
    GaugeRule {
        id: id.to_owned(),
        lamp,
        kind: GaugeKind::Survival { fails_below },
        start: GaugeValue::FULL,
        min: GaugeValue::EMPTY,
        max: GaugeValue::FULL,
        change: PerJudgment {
            perfect,
            great,
            good,
            bad,
            poor,
        },
        empty_poor: empty,
        correction,
        low_damage,
    }
}
