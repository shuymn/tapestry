use ::audio::{Channel, ScheduledSound};
use bms_model::{Chart, NoteKind, Speed, TimeUs};
use eval::{DeviceProfile, EvalError, Evaluator, InputStart, Section};
use rules::{GaugeValue, RulePreset};

pub const LEAD_IN: TimeUs = TimeUs(2_000_000);
pub const RESTORE_AHEAD: TimeUs = TimeUs(200_000);
pub const RESTORE_RETRY: TimeUs = TimeUs(500_000);

pub const RING_OUT: TimeUs = TimeUs(1_500_000);
pub const FADE: TimeUs = TimeUs(500_000);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Practice {
    pub start: TimeUs,
    pub end: TimeUs,
    pub lead_in: TimeUs,
    pub initial_gauges: Vec<GaugeValue>,
    pub repeat: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Reset {
    Refused {
        gauge: String,
        set: GaugeValue,
        start: GaugeValue,
    },
    Lost {
        gauge: String,
        set: GaugeValue,
        shown: Option<(String, GaugeValue)>,
    },
}

impl std::fmt::Display for Reset {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Refused { gauge, set, start } => write!(
                f,
                "the gauge {gauge} no longer accepts {}; it starts at {}",
                Percent(*set),
                Percent(*start)
            ),
            Self::Lost { gauge, set, shown } => {
                write!(f, "the gauge {gauge} ({}) left the preset", Percent(*set))?;
                match shown {
                    Some((id, start)) => write!(f, "; showing {id} at {}", Percent(*start)),
                    None => Ok(()),
                }
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Unfit {
    pub resets: Vec<Reset>,
    pub refused: Option<PracticeError>,
}

impl std::fmt::Display for Unfit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut sep = "";
        if let Some(e) = &self.refused {
            write!(f, "{}", crate::Chain(e))?;
            sep = "; ";
        }
        for reset in &self.resets {
            write!(f, "{sep}{reset}")?;
            sep = "; ";
        }
        Ok(())
    }
}

#[must_use]
pub fn reset_notice(resets: &[Reset]) -> Option<String> {
    let notice = resets
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join("; ");
    (!notice.is_empty()).then_some(notice)
}

struct Percent(GaugeValue);

impl std::fmt::Display for Percent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let v = self.0.0;
        let sign = if v < 0 { "-" } else { "" };
        let (whole, frac) = (
            v.unsigned_abs() / GaugeValue::PERCENT.unsigned_abs(),
            v.unsigned_abs() % GaugeValue::PERCENT.unsigned_abs(),
        );
        if frac == 0 {
            return write!(f, "{sign}{whole}%");
        }
        let digits = format!("{frac:05}");
        write!(f, "{sign}{whole}.{}%", digits.trim_end_matches('0'))
    }
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum PracticeError {
    #[error("an autoplay session cannot practice a section")]
    Autoplay,
    #[error("the section cannot be evaluated")]
    Section(#[source] EvalError),
    #[error("the section has no notes to play")]
    NoTargets,
}

#[must_use]
pub(crate) fn mapped(t: TimeUs, speed: Speed) -> TimeUs {
    let real = (i128::from(t.0) * 20).div_euclid(i128::from(speed.twentieths()));
    TimeUs(i64::try_from(real).unwrap_or(if real < 0 { i64::MIN } else { i64::MAX }))
}

impl Practice {
    #[must_use]
    pub fn section(&self, speed: Speed) -> Section {
        Section {
            start: mapped(self.start, speed),
            end: mapped(self.end, speed),
            lead_in: self.lead_in,
            initial_gauges: self.initial_gauges.clone(),
        }
    }
}

#[must_use]
pub fn chart_end(chart: &Chart, speed: Speed) -> TimeUs {
    let last = chart
        .lanes
        .iter()
        .flatten()
        .map(|n| n.end().0)
        .max()
        .unwrap_or(0);
    let k = i128::from(speed.twentieths());
    let end = (i128::from(last) + 1) * k;
    let end = end.div_euclid(20) + i128::from(end.rem_euclid(20) != 0);
    TimeUs(i64::try_from(end).unwrap_or(i64::MAX))
}

#[must_use]
pub fn mid_chart_start(
    chart: &Chart,
    speed: Speed,
    preset: &RulePreset,
    start: TimeUs,
) -> Practice {
    Practice {
        start,
        end: chart_end(chart, speed),
        lead_in: LEAD_IN,
        initial_gauges: preset.gauges.iter().map(|g| g.start).collect(),
        repeat: false,
    }
}

pub(crate) fn check(
    chart: &Chart,
    preset: &RulePreset,
    section: &Section,
) -> Result<(), PracticeError> {
    let playable = |n: &bms_model::Note| matches!(n.kind, NoteKind::Tap | NoteKind::Long { .. });
    if !chart
        .lanes
        .iter()
        .flatten()
        .any(|n| playable(n) && section.is_target(n))
    {
        return Err(PracticeError::NoTargets);
    }
    let device = DeviceProfile {
        sources: Vec::new(),
    };
    Evaluator::new(
        chart,
        preset,
        chart.ln_mode_in_effect(bms_model::LnMode::Ln),
        &device,
        &InputStart::default(),
        Some(section),
        0,
    )
    .map(|_| ())
    .map_err(PracticeError::Section)
}

#[must_use]
pub(crate) fn schedule(chart: &Chart, section: &Section) -> Vec<ScheduledSound> {
    crate::autoplay::schedule_where(chart, |n| !section.is_target(n), Channel::Background)
}

#[cfg(test)]
mod tests {
    use rules::GaugeValue;

    use super::{Reset, reset_notice};

    #[test]
    fn a_reset_says_its_values() {
        let refused = Reset::Refused {
            gauge: "normal".to_owned(),
            set: GaugeValue(2_050_000),
            start: GaugeValue(2_000_000),
        };
        let lost = Reset::Lost {
            gauge: "hard".to_owned(),
            set: GaugeValue(1),
            shown: None,
        };
        assert_eq!(
            reset_notice(&[refused, lost]).as_deref(),
            Some(
                "the gauge normal no longer accepts 20.5%; it starts at 20%; \
                 the gauge hard (0.00001%) left the preset"
            )
        );
        assert_eq!(reset_notice(&[]), None);
    }
}
