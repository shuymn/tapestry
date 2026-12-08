use std::collections::{HashMap, HashSet};

use bms_model::TimeUs;

use crate::{
    DefaultTotal, GaugeDelta, GaugeKind, GaugeRule, GaugeValue, JudgeRank, JudgeWindows, Judgment,
    LaneClass, LaneTable, LnEndWindows, MineRule, RuleError, RulePreset, SCALE_FULL_MILLI, Side,
    TotalCorrection, WindowPolicy,
};

impl RulePreset {
    pub fn validate(&self) -> Result<(), RuleError> {
        if !self.implementation.is_supported() {
            return Err(RuleError::UnsupportedImplementation {
                name: self.implementation.name(),
                version: self.implementation.version(),
            });
        }
        if self.id.is_empty() {
            return Err(RuleError::EmptyName { field: "id" });
        }
        for class in LaneClass::ALL {
            check_table(class, self.tables.get(class))?;
        }
        let field = match self.window_policy {
            WindowPolicy::Thousandths(_) => "rank_scale",
            WindowPolicy::Scaled(_) | WindowPolicy::Interpolated(_) => "rank_percent",
        };
        let ranks = (0..5).map(|r| Some(JudgeRank::Rank(r))).chain([None]);
        for rank in ranks {
            if self.window_policy.prepare(&self.tables, rank).is_none() {
                return Err(RuleError::OutOfRange { field });
            }
        }
        let hcn = self.hcn;
        if !(1..=crate::MAX_WINDOW_EDGE.0).contains(&hcn.interval.0) || hcn.den == 0 {
            return Err(RuleError::OutOfRange { field: "hcn" });
        }
        if let DefaultTotal::Fixed { milli } = self.default_total
            && milli <= 0
        {
            return Err(RuleError::OutOfRange {
                field: "default_total.milli",
            });
        }
        let MineRule::WhileHeld { per_unit } = self.mine;
        if !(GaugeValue::EMPTY..=GaugeValue::FULL).contains(&per_unit) {
            return Err(RuleError::OutOfRange {
                field: "mine.per_unit",
            });
        }
        if self.gauges.is_empty() {
            return Err(RuleError::NoGauges);
        }
        let mut ids = HashSet::new();
        let mut lamps = HashMap::new();
        for gauge in &self.gauges {
            if !ids.insert(gauge.id.as_str()) {
                return Err(RuleError::DuplicateGauge {
                    id: gauge.id.clone(),
                });
            }
            if let Some(first) = lamps.insert(gauge.lamp, gauge.id.as_str()) {
                return Err(RuleError::DuplicateLamp {
                    rank: gauge.lamp,
                    first: first.to_owned(),
                    second: gauge.id.clone(),
                });
            }
            check_gauge(gauge)?;
        }
        Ok(())
    }
}

fn check_table(class: LaneClass, table: &LaneTable) -> Result<(), RuleError> {
    let field = |keys, scratch| match class {
        LaneClass::Keys => keys,
        LaneClass::Scratch => scratch,
    };
    check_windows(class, &table.windows)?;
    if table.windows.scaled(SCALE_FULL_MILLI).is_none() {
        return Err(RuleError::OutOfRange {
            field: field("keys.windows", "scratch.windows"),
        });
    }
    check_ln_end(class, &table.ln_end, &table.windows)?;
    if table.ln_end.scaled(SCALE_FULL_MILLI).is_none() {
        return Err(RuleError::OutOfRange {
            field: field("keys.ln_end", "scratch.ln_end"),
        });
    }
    let range = table.empty_poor;
    non_negative(
        range.ahead,
        field("keys.empty_poor.ahead", "scratch.empty_poor.ahead"),
    )?;
    non_negative(
        range.behind,
        field("keys.empty_poor.behind", "scratch.empty_poor.behind"),
    )
}

fn check_windows(class: LaneClass, windows: &JudgeWindows) -> Result<(), RuleError> {
    for side in [Side::Early, Side::Late] {
        let mut previous = -1;
        for (judgment, window) in windows.table() {
            let edge = match side {
                Side::Early => window.early,
                Side::Late => window.late,
            };
            if edge.0 <= previous {
                return Err(RuleError::WindowsNotAscending {
                    class,
                    side,
                    judgment,
                });
            }
            previous = edge.0;
        }
    }
    Ok(())
}

fn check_ln_end(
    class: LaneClass,
    ln_end: &LnEndWindows,
    windows: &JudgeWindows,
) -> Result<(), RuleError> {
    for side in [Side::Early, Side::Late] {
        let mut previous = 0;
        for (judgment, window) in ln_end.table() {
            let edge = match side {
                Side::Early => window.early,
                Side::Late => window.late,
            };
            if edge.0 < previous {
                return Err(RuleError::LnEndFalling { class, judgment });
            }
            previous = edge.0;
        }
    }
    let early = ln_end.table().into_iter().zip(windows.table());
    for ((judgment, edge), (_, window)) in early {
        if edge.early < window.early {
            return Err(RuleError::LnEndNarrowerThanNote { class, judgment });
        }
    }
    Ok(())
}

fn non_negative(t: TimeUs, field: &'static str) -> Result<(), RuleError> {
    if t.0 < 0 {
        return Err(RuleError::OutOfRange { field });
    }
    Ok(())
}

fn check_gauge(gauge: &GaugeRule) -> Result<(), RuleError> {
    let fail = |field| RuleError::GaugeOutOfBounds {
        id: gauge.id.clone(),
        field,
    };
    if gauge.id.is_empty() {
        return Err(RuleError::EmptyName { field: "gauge id" });
    }
    let ordered = GaugeValue::EMPTY <= gauge.min
        && gauge.min <= gauge.start
        && gauge.start <= gauge.max
        && gauge.max <= GaugeValue::FULL;
    if !ordered {
        return Err(fail("min, start, max"));
    }
    if let GaugeKind::Survival { fails_below } = gauge.kind {
        if gauge.min != GaugeValue::EMPTY {
            return Err(fail("min"));
        }
        if gauge.start == GaugeValue::EMPTY {
            return Err(fail("start"));
        }
        if !(GaugeValue::EMPTY..=gauge.start).contains(&fails_below) {
            return Err(fail("fails_below"));
        }
    }
    let bounded = gauge.min..=gauge.max;
    if let GaugeKind::EndThreshold { clear } = gauge.kind
        && !bounded.contains(&clear)
    {
        return Err(fail("clear"));
    }
    let deltas = Judgment::ALL
        .iter()
        .map(|&j| (*gauge.change.get(j), "change"))
        .chain([(gauge.empty_poor, "empty_poor")]);
    for (delta, field) in deltas.clone() {
        let usable = match delta {
            GaugeDelta::Fixed(v) => (-GaugeValue::FULL.0..=GaugeValue::FULL.0).contains(&v.0),
            GaugeDelta::TotalShare { den, .. } => den != 0,
        };
        if !usable {
            return Err(fail(field));
        }
    }
    if gauge.correction != TotalCorrection::None
        && deltas
            .clone()
            .any(|(d, _)| matches!(d, GaugeDelta::TotalShare { .. }))
    {
        return Err(RuleError::CorrectedShare {
            id: gauge.id.clone(),
        });
    }
    let mut previous = None;
    for low in &gauge.low_damage {
        if low.den == 0
            || low.num > low.den
            || !bounded.contains(&low.below)
            || previous.is_some_and(|p| low.below <= p)
        {
            return Err(fail("low_damage"));
        }
        previous = Some(low.below);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use bms_model::TimeUs;

    use crate::{GaugeValue, Judgment, LaneClass, RuleError, Side, WindowPolicy, tapestry};

    #[test]
    fn tapestry_preset_validates() {
        assert_eq!(tapestry().validate(), Ok(()));
    }

    #[test]
    fn lamp_ranks_must_be_distinct() {
        let ranked = |ranks: [u16; 2]| {
            let mut preset = tapestry();
            for (gauge, rank) in preset.gauges.iter_mut().zip(ranks) {
                gauge.lamp = rank;
            }
            preset.validate()
        };
        assert_eq!(
            ranked([2, 2]),
            Err(RuleError::DuplicateLamp {
                rank: 2,
                first: "normal".to_owned(),
                second: "survival".to_owned(),
            })
        );
        assert_eq!(ranked([0, 5]), Ok(()));
        assert_eq!(ranked([5, 0]), Ok(()));
        let mut preset = crate::beatoraja_style();
        let hard = preset.gauges.iter_mut().find(|g| g.id == "hard");
        hard.expect("beatoraja-style has a hard gauge").lamp = 2;
        assert_eq!(
            preset.validate(),
            Err(RuleError::DuplicateLamp {
                rank: 2,
                first: "normal".to_owned(),
                second: "hard".to_owned(),
            })
        );
    }

    #[test]
    fn descending_windows_are_rejected_in_either_table() {
        let mut preset = tapestry();
        preset.tables.keys.windows.good.late = TimeUs(44_000);
        assert_eq!(
            preset.validate(),
            Err(RuleError::WindowsNotAscending {
                class: LaneClass::Keys,
                side: Side::Late,
                judgment: Judgment::Good,
            })
        );

        let mut preset = tapestry();
        preset.tables.scratch.windows.bad.early = preset.tables.scratch.windows.good.early;
        assert_eq!(
            preset.validate(),
            Err(RuleError::WindowsNotAscending {
                class: LaneClass::Scratch,
                side: Side::Early,
                judgment: Judgment::Bad,
            })
        );

        let mut preset = tapestry();
        preset.tables.scratch.windows.perfect.early = TimeUs(-1);
        assert_eq!(
            preset.validate(),
            Err(RuleError::WindowsNotAscending {
                class: LaneClass::Scratch,
                side: Side::Early,
                judgment: Judgment::Perfect,
            })
        );
    }

    #[test]
    fn a_scale_not_positive_is_refused() {
        let with_rank_0 = |milli| {
            let mut preset = tapestry();
            let WindowPolicy::Thousandths(scale) = &mut preset.window_policy else {
                panic!("tapestry scales in thousandths");
            };
            scale.rank_milli[0] = milli;
            preset.validate()
        };
        assert_eq!(with_rank_0(1), Ok(()));
        for milli in [0, -1] {
            assert_eq!(
                with_rank_0(milli),
                Err(RuleError::OutOfRange {
                    field: "rank_scale"
                })
            );
        }
        let mut preset = crate::beatoraja_style();
        let WindowPolicy::Scaled(scale) = &mut preset.window_policy else {
            panic!("beatoraja-style scales by percentages");
        };
        scale.absent_percent = 0;
        assert_eq!(
            preset.validate(),
            Err(RuleError::OutOfRange {
                field: "rank_percent"
            })
        );
    }

    #[test]
    fn only_the_supported_standard_version_validates() {
        let with = |version| {
            let mut preset = tapestry();
            preset.implementation = crate::Implementation::Standard { version };
            preset.validate()
        };
        assert_eq!(with(5), Ok(()));
        for version in [0, 1, 2, 3, 4, 6, u32::MAX] {
            assert_eq!(
                with(version),
                Err(RuleError::UnsupportedImplementation {
                    name: "standard",
                    version
                })
            );
        }
    }

    #[test]
    fn ln_end_edges_may_tie_but_not_fall() {
        let with = |p: i64, g: i64, d: i64| {
            let mut preset = tapestry();
            let ln_end = &mut preset.tables.scratch.ln_end;
            ln_end.perfect.early = TimeUs(p);
            ln_end.great.early = TimeUs(g);
            ln_end.good.early = TimeUs(d);
            preset.validate()
        };
        let late = |good: i64, bad: i64| {
            let mut preset = tapestry();
            let ln_end = &mut preset.tables.keys.ln_end;
            ln_end.good.late = TimeUs(good);
            ln_end.bad.late = TimeUs(bad);
            preset.validate()
        };
        assert_eq!(late(250_000, 250_000), Ok(()));
        assert_eq!(late(200_000, 400_000), Ok(()));
        assert_eq!(
            late(200_000, 199_999),
            Err(RuleError::LnEndFalling {
                class: LaneClass::Keys,
                judgment: Judgment::Bad,
            })
        );
        let falls = |judgment| {
            Err(RuleError::LnEndFalling {
                class: LaneClass::Scratch,
                judgment,
            })
        };
        assert_eq!(with(100_000, 150_000, 200_000), Ok(()));
        assert_eq!(with(100_000, 150_000, 250_000), Ok(()));
        assert_eq!(with(100_000, 150_000, 250_001), falls(Judgment::Bad));
        assert_eq!(with(100_000, 100_001, 100_002), Ok(()));
        assert_eq!(with(100_000, 100_000, 200_000), Ok(()));
        assert_eq!(with(100_000, 150_000, 150_000), Ok(()));
        assert_eq!(with(120_000, 120_000, 120_000), Ok(()));
        assert_eq!(with(100_000, 99_999, 200_000), falls(Judgment::Great));
        assert_eq!(with(100_000, 150_000, 149_999), falls(Judgment::Good));
        assert_eq!(with(-1, 150_000, 200_000), falls(Judgment::Perfect));
        assert_eq!(crate::lr2_style().validate(), Ok(()));
    }

    #[test]
    fn ln_end_edges_are_at_least_the_note_windows_early_edges() {
        let mut preset = tapestry();
        preset.tables.keys.windows.perfect.early = TimeUs(0);
        let with = |p: i64, g: i64, d: i64| {
            let mut preset = preset.clone();
            let ln_end = &mut preset.tables.keys.ln_end;
            ln_end.perfect.early = TimeUs(p);
            ln_end.great.early = TimeUs(g);
            ln_end.good.early = TimeUs(d);
            preset.validate()
        };
        let narrower = |class, judgment| Err(RuleError::LnEndNarrowerThanNote { class, judgment });
        let keys = LaneClass::Keys;
        assert_eq!(with(0, 45_000, 100_000), Ok(()));
        assert_eq!(with(0, 44_999, 100_000), narrower(keys, Judgment::Great));
        assert_eq!(with(0, 45_000, 99_999), narrower(keys, Judgment::Good));
        let mut bad = preset.clone();
        bad.tables.keys.windows.bad.early = TimeUs(bad.tables.keys.ln_end.bad.early.0 + 1);
        assert_eq!(bad.validate(), narrower(keys, Judgment::Bad));
        let mut wide = preset.clone();
        wide.tables.scratch.windows.perfect.early = TimeUs(30_000);
        wide.tables.scratch.ln_end.perfect.early = TimeUs(29_999);
        assert_eq!(
            wide.validate(),
            narrower(LaneClass::Scratch, Judgment::Perfect)
        );
        wide.tables.scratch.ln_end.perfect.early = TimeUs(30_000);
        assert_eq!(wide.validate(), Ok(()));
    }

    #[test]
    fn edges_are_capped_at_2_pow_32_before_and_after_the_rank_scale() {
        let cap: i64 = 1 << 32;
        let unscaled = || {
            let mut preset = tapestry();
            preset.window_policy = WindowPolicy::Thousandths(crate::RankScale {
                rank_milli: [100_000; 4],
                absent_milli: 100_000,
            });
            preset
        };
        let with_bad = |top: i64| {
            let mut preset = unscaled();
            preset.tables.keys.windows.bad.late = TimeUs(top);
            preset.validate()
        };
        assert_eq!(with_bad(cap), Ok(()));
        assert_eq!(
            with_bad(cap + 1),
            Err(RuleError::OutOfRange {
                field: "keys.windows"
            })
        );
        let with_good_end = |top: i64| {
            let mut preset = unscaled();
            preset.tables.scratch.ln_end.bad.late = TimeUs(top);
            preset.validate()
        };
        assert_eq!(with_good_end(cap), Ok(()));
        assert_eq!(
            with_good_end(cap + 1),
            Err(RuleError::OutOfRange {
                field: "scratch.ln_end"
            })
        );
        let scaled = |edge: i64, ln_end: bool| {
            let mut preset = tapestry();
            if ln_end {
                preset.tables.scratch.ln_end.bad.late = TimeUs(edge);
            } else {
                preset.tables.keys.windows.bad.late = TimeUs(edge);
            }
            preset.validate()
        };
        let rank = Err(RuleError::OutOfRange {
            field: "rank_scale",
        });
        assert_eq!(cap * 4 / 5, 3_435_973_836);
        for ln_end in [false, true] {
            assert_eq!(scaled(3_435_973_836, ln_end), Ok(()));
            assert_eq!(scaled(3_435_973_837, ln_end), Ok(()));
            assert_eq!(scaled(3_435_973_838, ln_end), rank);
        }
        let mut preset = crate::beatoraja_style();
        preset.tables.scratch.windows.bad.late = TimeUs(3_435_973_837);
        assert_eq!(preset.validate(), Ok(()));
        preset.tables.scratch.windows.bad.late = TimeUs(3_435_973_838);
        assert_eq!(
            preset.validate(),
            Err(RuleError::OutOfRange {
                field: "rank_percent"
            })
        );
    }

    #[test]
    fn hcn_ticks_need_a_usable_interval_and_rate() {
        let with = |interval: i64, den: u32| {
            let mut preset = tapestry();
            preset.hcn.interval = TimeUs(interval);
            preset.hcn.den = den;
            preset.validate()
        };
        let refused = Err(RuleError::OutOfRange { field: "hcn" });
        assert_eq!(with(1, 1), Ok(()));
        assert_eq!(with(1 << 32, 2), Ok(()));
        assert_eq!(with(0, 2), refused);
        assert_eq!(with(-1, 2), refused);
        assert_eq!(with((1 << 32) + 1, 2), refused);
        assert_eq!(with(200_000, 0), refused);
    }

    #[test]
    fn negative_empty_poor_distances_are_rejected() {
        let with = |ahead: i64, behind: i64| {
            let mut preset = tapestry();
            preset.tables.scratch.empty_poor.ahead = TimeUs(ahead);
            preset.tables.scratch.empty_poor.behind = TimeUs(behind);
            preset.validate()
        };
        assert_eq!(with(0, 0), Ok(()));
        assert_eq!(
            with(0, -1),
            Err(RuleError::OutOfRange {
                field: "scratch.empty_poor.behind"
            })
        );
        assert_eq!(
            with(-1, 0),
            Err(RuleError::OutOfRange {
                field: "scratch.empty_poor.ahead"
            })
        );
    }

    #[test]
    fn gauge_values_outside_bounds_are_rejected() {
        let out = |edit: fn(&mut crate::RulePreset)| {
            let mut preset = tapestry();
            edit(&mut preset);
            preset.validate()
        };
        let bounds = |field| {
            Err(RuleError::GaugeOutOfBounds {
                id: "normal".to_owned(),
                field,
            })
        };
        assert_eq!(
            out(|p| p.gauges[0].max = GaugeValue(GaugeValue::FULL.0 + 1)),
            bounds("min, start, max")
        );
        assert_eq!(
            out(|p| p.gauges[0].start = GaugeValue(GaugeValue::PERCENT)),
            bounds("min, start, max")
        );
        assert_eq!(
            out(|p| p.gauges[0].kind = crate::GaugeKind::EndThreshold {
                clear: GaugeValue(GaugeValue::FULL.0 + 1)
            }),
            bounds("clear")
        );
        assert_eq!(
            out(|p| p.gauges[0].change.good = crate::GaugeDelta::TotalShare { num: 1, den: 0 }),
            bounds("change")
        );
        assert_eq!(
            out(|p| p.gauges[1].id = "normal".to_owned()),
            Err(RuleError::DuplicateGauge {
                id: "normal".to_owned()
            })
        );
        assert_eq!(
            out(|p| p.gauges[1].min = GaugeValue(2 * GaugeValue::PERCENT)),
            Err(RuleError::GaugeOutOfBounds {
                id: "survival".to_owned(),
                field: "min",
            })
        );
        assert_eq!(
            out(|p| p.gauges[1].start = GaugeValue::EMPTY),
            Err(RuleError::GaugeOutOfBounds {
                id: "survival".to_owned(),
                field: "start",
            })
        );
        assert_eq!(out(|p| p.gauges.clear()), Err(RuleError::NoGauges));
    }

    #[test]
    fn gauge_policies_are_checked() {
        use crate::{DefaultTotal, GaugeKind, LowDamage, TotalCorrection};
        let out = |edit: &dyn Fn(&mut crate::RulePreset)| {
            let mut preset = tapestry();
            edit(&mut preset);
            preset.validate()
        };
        let survival = |field| {
            Err(RuleError::GaugeOutOfBounds {
                id: "survival".to_owned(),
                field,
            })
        };
        let pct = |n| GaugeValue(n * GaugeValue::PERCENT);
        let fails_below = |v| {
            move |p: &mut crate::RulePreset| {
                p.gauges[1].kind = GaugeKind::Survival { fails_below: v };
            }
        };
        assert_eq!(out(&fails_below(GaugeValue::FULL)), Ok(()));
        assert_eq!(out(&fails_below(pct(2))), Ok(()));
        assert_eq!(
            out(&fails_below(GaugeValue(GaugeValue::FULL.0 + 1))),
            survival("fails_below")
        );
        assert_eq!(out(&fails_below(GaugeValue(-1))), survival("fails_below"));
        assert_eq!(
            out(&|p| {
                fails_below(pct(2))(p);
                p.gauges[1].start = GaugeValue(2 * GaugeValue::PERCENT - 1);
            }),
            survival("fails_below")
        );
        let band = |below, num, den| LowDamage {
            below: pct(below),
            num,
            den,
        };
        let bands = |b: Vec<LowDamage>| {
            move |p: &mut crate::RulePreset| p.gauges[1].low_damage.clone_from(&b)
        };
        assert_eq!(out(&bands(vec![band(10, 2, 5), band(20, 1, 2)])), Ok(()));
        assert_eq!(out(&bands(Vec::new())), Ok(()));
        for b in [
            vec![band(20, 1, 2), band(10, 2, 5)],
            vec![band(10, 1, 2), band(10, 1, 2)],
            vec![band(10, 3, 2)],
            vec![band(10, 1, 0)],
            vec![band(101, 1, 2)],
        ] {
            assert_eq!(out(&bands(b.clone())), survival("low_damage"), "{b:?}");
        }
        assert_eq!(
            out(&|p| p.gauges[1].correction = TotalCorrection::ScaleDamage),
            Ok(())
        );
        assert_eq!(
            out(&|p| p.gauges[0].correction = TotalCorrection::LimitIncrease),
            Err(RuleError::CorrectedShare {
                id: "normal".to_owned()
            })
        );
        assert_eq!(
            out(&|p| p.default_total = DefaultTotal::Fixed { milli: 0 }),
            Err(RuleError::OutOfRange {
                field: "default_total.milli"
            })
        );
        assert_eq!(out(&|p| p.default_total = DefaultTotal::NotesCurve), Ok(()));
    }
}
