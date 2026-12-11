use bms_model::{Chart, Speed, TimeUs};
use rules::{GaugeRule, GaugeValue, RulePreset};

use crate::Loaded;
use crate::practice::{LEAD_IN, Practice, chart_end};

pub const MIN_LEAD_IN: TimeUs = TimeUs(1_000_000);
pub const MAX_LEAD_IN: TimeUs = TimeUs(10_000_000);
pub const LEAD_IN_STEP: TimeUs = TimeUs(500_000);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PracticeRow {
    From,
    To,
    Speed,
    LeadIn,
    Gauge,
    Repeat,
    Start,
}

impl PracticeRow {
    pub const ALL: [Self; 7] = [
        Self::From,
        Self::To,
        Self::Speed,
        Self::LeadIn,
        Self::Gauge,
        Self::Repeat,
        Self::Start,
    ];

    fn index(self) -> usize {
        Self::ALL.iter().position(|&r| r == self).unwrap_or(0)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PracticeInput {
    Up,
    Down,
    Left,
    Right,
    Confirm,
    Back,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PracticeActed {
    Nothing,
    Changed,
    Start,
    Back,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PracticeScreen {
    measures: Vec<TimeUs>,
    from: usize,
    to: usize,
    speed: Speed,
    lead_in: TimeUs,
    gauge: usize,
    rule: Option<GaugeRule>,
    value: GaugeValue,
    repeat: bool,
    row: PracticeRow,
    editing: bool,
    notice: Option<String>,
}

#[must_use]
pub fn measures(chart: &Chart) -> Vec<TimeUs> {
    let timeline = &chart.timeline;
    let bars = timeline.bar_ids();
    if bars.is_empty() {
        return vec![TimeUs(0)];
    }
    // `ChartTimeline::new` refuses a bar row it does not hold, so every
    // bar row indexes a row.
    let points = timeline.points();
    bars.iter().map(|id| points[id.index()].at).collect()
}

impl PracticeScreen {
    #[must_use]
    pub fn new(chart: &Chart, preset: &RulePreset, displayed: usize) -> Self {
        let measures = measures(chart);
        let gauge = displayed.min(preset.gauges.len().saturating_sub(1));
        let rule = preset.gauges.get(gauge).cloned();
        let value = rule.as_ref().map_or(GaugeValue::EMPTY, |r| r.start);
        Self {
            to: measures.len(),
            measures,
            from: 0,
            speed: Speed::NORMAL,
            lead_in: LEAD_IN,
            gauge,
            rule,
            value,
            repeat: true,
            row: PracticeRow::From,
            editing: false,
            notice: None,
        }
    }

    #[must_use]
    pub fn measures(&self) -> &[TimeUs] {
        &self.measures
    }

    #[must_use]
    pub const fn from(&self) -> usize {
        self.from
    }

    #[must_use]
    pub const fn to(&self) -> usize {
        self.to
    }

    #[must_use]
    pub const fn speed(&self) -> Speed {
        self.speed
    }

    #[must_use]
    pub const fn lead_in(&self) -> TimeUs {
        self.lead_in
    }

    #[must_use]
    pub const fn gauge(&self) -> usize {
        self.gauge
    }

    #[must_use]
    pub fn gauge_name(&self) -> Option<&str> {
        self.rule.as_ref().map(|r| r.id.as_str())
    }

    #[must_use]
    pub const fn value(&self) -> GaugeValue {
        self.value
    }

    #[must_use]
    pub const fn repeat(&self) -> bool {
        self.repeat
    }

    #[must_use]
    pub const fn row(&self) -> PracticeRow {
        self.row
    }

    #[must_use]
    pub const fn editing(&self) -> bool {
        self.editing
    }

    #[must_use]
    pub fn notice(&self) -> Option<&str> {
        self.notice.as_deref()
    }

    pub fn set_notice(&mut self, notice: Option<String>) {
        self.notice = notice;
    }

    pub const fn quit(&mut self) -> PracticeActed {
        if self.editing {
            self.editing = false;
            PracticeActed::Changed
        } else {
            PracticeActed::Back
        }
    }

    pub fn input(&mut self, input: PracticeInput) -> PracticeActed {
        use PracticeInput::{Back, Confirm, Down, Left, Right, Up};
        let changed = |c: bool| {
            if c {
                PracticeActed::Changed
            } else {
                PracticeActed::Nothing
            }
        };
        if self.editing {
            return match input {
                Up | Right => changed(self.step(true)),
                Down | Left => changed(self.step(false)),
                Confirm | Back => {
                    self.editing = false;
                    PracticeActed::Changed
                }
            };
        }
        match input {
            Up => changed(self.move_row(-1)),
            Down => changed(self.move_row(1)),
            Left => changed(self.step(false)),
            Right => changed(self.step(true)),
            Confirm if self.row == PracticeRow::Start => {
                self.notice = None;
                PracticeActed::Start
            }
            Confirm => {
                self.editing = true;
                PracticeActed::Changed
            }
            Back => PracticeActed::Back,
        }
    }

    fn move_row(&mut self, by: isize) -> bool {
        let last = PracticeRow::ALL.len() - 1;
        let to = self.row.index().saturating_add_signed(by).min(last);
        let row = PracticeRow::ALL.get(to).copied().unwrap_or(self.row);
        let moved = row != self.row;
        self.row = row;
        moved
    }

    fn step(&mut self, up: bool) -> bool {
        match self.row {
            PracticeRow::From => {
                let to = if up {
                    self.from + 1
                } else {
                    self.from.saturating_sub(1)
                };
                let ok = to < self.to && to != self.from;
                if ok {
                    self.from = to;
                }
                ok
            }
            PracticeRow::To => {
                let to = if up { self.to + 1 } else { self.to - 1 };
                let ok = to > self.from && to <= self.measures.len();
                if ok {
                    self.to = to;
                }
                ok
            }
            PracticeRow::Speed => {
                let k = self.speed.twentieths();
                let k = if up { k + 1 } else { k.saturating_sub(1) };
                match Speed::from_twentieths(k) {
                    Some(s) => {
                        self.speed = s;
                        true
                    }
                    None => false,
                }
            }
            PracticeRow::LeadIn => {
                let step = if up { LEAD_IN_STEP.0 } else { -LEAD_IN_STEP.0 };
                let to = TimeUs(self.lead_in.0 + step);
                let ok = (MIN_LEAD_IN..=MAX_LEAD_IN).contains(&to);
                if ok {
                    self.lead_in = to;
                }
                ok
            }
            PracticeRow::Gauge => {
                let step = if up {
                    GaugeValue::PERCENT
                } else {
                    -GaugeValue::PERCENT
                };
                let to = GaugeValue(self.value.0.saturating_add(step));
                let ok = self
                    .rule
                    .as_ref()
                    .is_some_and(|r| eval::accepts_initial(r, to));
                if ok {
                    self.value = to;
                }
                ok
            }
            PracticeRow::Repeat => {
                self.repeat = !self.repeat;
                true
            }
            PracticeRow::Start => false,
        }
    }

    fn set_away(&self) -> bool {
        self.rule.as_ref().is_some_and(|r| self.value != r.start)
    }

    pub fn sync(&mut self, loaded: &Loaded) {
        let gauges = &loaded.preset().gauges;
        let position = |id: &str| gauges.iter().position(|g| g.id == id);
        let found = self
            .rule
            .as_ref()
            .and_then(|r| position(&r.id).or_else(|| loaded.replacement(&r.id).and_then(position)));
        self.gauge = found.unwrap_or_else(|| self.gauge.min(gauges.len().saturating_sub(1)));
        self.rule = gauges.get(self.gauge).cloned();
        self.value = self.rule.as_ref().map_or(GaugeValue::EMPTY, |r| {
            loaded
                .initial_gauge(&r.id)
                .filter(|v| eval::accepts_initial(r, *v))
                .unwrap_or(r.start)
        });
    }

    #[must_use]
    pub fn practice(&self, loaded: &Loaded) -> Practice {
        let at = |i: usize| self.measures.get(i).copied();
        let start = at(self.from).unwrap_or(TimeUs(0));
        let end = match at(self.to) {
            Some(t) if self.to < self.measures.len() => t,
            _ => chart_end(loaded.chart(), loaded.config().speed),
        };
        let initial_gauges = loaded
            .preset()
            .gauges
            .iter()
            .map(|g| match &self.rule {
                Some(r)
                    if r.id == g.id && self.set_away() && eval::accepts_initial(g, self.value) =>
                {
                    self.value
                }
                _ => g.start,
            })
            .collect();
        Practice {
            start,
            end,
            lead_in: self.lead_in,
            initial_gauges,
            repeat: self.repeat,
        }
    }
}

#[cfg(test)]
mod tests {
    use bms_model::{Speed, TimeUs};
    use rules::GaugeValue;

    use super::{PracticeActed, PracticeInput, PracticeRow, PracticeScreen, measures};

    fn load(text: &str) -> bms_model::Chart {
        bms_parser::load_bms(
            text.as_bytes(),
            std::path::Path::new("."),
            &Default::default(),
        )
        .unwrap()
        .chart
    }

    #[test]
    fn measures_are_the_bar_lines_stored_times() {
        let chart = load("#BPM 7\n#00111:01\n#00211:01\n#00311:01\n");
        let m = measures(&chart);
        assert_eq!(m[0], TimeUs(0));
        assert_eq!(m[1], TimeUs(34_285_714));
        assert_eq!(chart.lanes[1][0].time, m[1]);
        let chart = load("#BPM 7\n#00211:01\n");
        let m = measures(&chart);
        assert_eq!(m[1], TimeUs(34_285_714));
        assert!(chart.scroll.position_at(m[1]) < chart.bar_lines[1]);
        let chart = load("#BPM 120\n#STOP01 192\n#00211:01\n#00209:01\n");
        let m = measures(&chart);
        let on_bar = chart.lanes[1]
            .iter()
            .find(|n| n.pos == chart.bar_lines[2])
            .unwrap();
        assert_eq!(m[2], on_bar.time);
        let built = bms_model::ChartBuilder::new(150_000).build().unwrap();
        assert_eq!(measures(&built), [TimeUs(0)]);
    }

    #[test]
    fn bar_lines_at_one_time_stay_separate_measures() {
        let chart = load("#BPM 1000000\n#00102:0.001\n#00311:01\n");
        assert_eq!(chart.bar_lines.len(), 4);
        assert!(chart.bar_lines[1] < chart.bar_lines[2]);
        let m = measures(&chart);
        assert_eq!(m, [TimeUs(0), TimeUs(240), TimeUs(240), TimeUs(480)]);
    }

    #[test]
    fn a_bar_line_keeps_its_own_row_across_a_stop() {
        let mut chart = load("#BPM 120\n#STOP01 48\n#00209:01\n#00311:01\n");
        let timeline = &chart.timeline;
        let bar = timeline.bar_ids()[2];
        let start = *timeline.point(bar).unwrap();
        let after = bms_model::TimelineId(bar.0 + 1);
        let end = *timeline.point(after).unwrap();
        assert_eq!(
            (start.at, end.at, end.pos),
            (TimeUs(4_000_000), TimeUs(4_500_000), start.pos)
        );
        let mut bars = timeline.bar_ids().to_vec();
        bars[2] = after;
        let meta = *timeline.meta();
        chart.timeline = bms_model::ChartTimeline::new(
            timeline.points().to_vec(),
            bars,
            meta.initial,
            meta.speed,
        )
        .unwrap();
        assert_eq!(chart.validate_presentation_links(), Ok(()));
        let m = measures(&chart);
        assert_eq!(m[2], TimeUs(4_500_000));
    }

    #[test]
    fn practice_screen_keeps_values_in_bounds() {
        use PracticeInput::{Back, Confirm, Down, Left, Right, Up};
        let chart = load("#BPM 120\n#00111:01\n#00211:01\n#00311:01\n");
        let preset = rules::tapestry();
        let mut s = PracticeScreen::new(&chart, &preset, 99);
        let n = s.measures().len();
        assert!(n >= 3, "{n}");
        assert_eq!((s.from(), s.to()), (0, n));
        assert_eq!(s.gauge(), preset.gauges.len() - 1);
        assert_eq!(s.value(), preset.gauges[s.gauge()].start);
        assert_eq!(
            (s.speed(), s.lead_in(), s.repeat()),
            (Speed::NORMAL, crate::LEAD_IN, true)
        );
        assert_eq!(s.input(Up), PracticeActed::Nothing);
        for _ in 0..n + 3 {
            s.input(Right);
        }
        assert_eq!(s.from(), n - 1);
        assert_eq!(s.input(Down), PracticeActed::Changed);
        assert_eq!(s.row(), PracticeRow::To);
        assert_eq!(s.input(Left), PracticeActed::Nothing);
        assert_eq!(s.to(), n);
        assert_eq!(s.input(Right), PracticeActed::Nothing);
        s.input(Up);
        for _ in 0..n + 3 {
            s.input(Left);
        }
        assert_eq!(s.from(), 0);
        s.input(Down);
        for _ in 0..n + 3 {
            s.input(Left);
        }
        assert_eq!(s.to(), 1);
        s.input(Down);
        assert_eq!(s.input(Confirm), PracticeActed::Changed);
        assert!(s.editing());
        for _ in 0..30 {
            s.input(Down);
        }
        assert_eq!(s.speed(), Speed::SLOWEST);
        for _ in 0..30 {
            s.input(Up);
        }
        assert_eq!(s.speed(), Speed::FASTEST);
        assert_eq!(s.input(Back), PracticeActed::Changed);
        assert!(!s.editing());
        s.input(Down);
        for _ in 0..30 {
            s.input(Left);
        }
        assert_eq!(s.lead_in(), TimeUs(1_000_000));
        for _ in 0..30 {
            s.input(Right);
        }
        assert_eq!(s.lead_in(), TimeUs(10_000_000));
        s.input(Down);
        let rule = preset.gauges[s.gauge()].clone();
        for _ in 0..200 {
            s.input(Left);
        }
        assert!(eval::accepts_initial(&rule, s.value()));
        assert!(!eval::accepts_initial(
            &rule,
            GaugeValue(s.value().0 - GaugeValue::PERCENT)
        ));
        for _ in 0..200 {
            s.input(Right);
        }
        assert!(eval::accepts_initial(&rule, s.value()));
        assert!(s.value() <= rule.max);
        s.input(Down);
        s.input(Right);
        assert!(!s.repeat());
        s.input(Down);
        assert_eq!(s.row(), PracticeRow::Start);
        assert_eq!(s.input(Down), PracticeActed::Nothing);
        assert_eq!(s.input(Left), PracticeActed::Nothing);
        s.set_notice(Some("refused".to_owned()));
        assert_eq!(s.input(Confirm), PracticeActed::Start);
        assert_eq!(s.notice(), None);
        assert_eq!(s.input(Back), PracticeActed::Back);
    }

    #[test]
    fn the_quit_key_ends_the_editing_first() {
        use PracticeInput::{Confirm, Down};
        let chart = load("#BPM 120\n#00111:01\n#00211:01\n");
        let mut s = PracticeScreen::new(&chart, &rules::tapestry(), 0);
        s.input(Down);
        s.input(Down);
        assert_eq!(s.input(Confirm), PracticeActed::Changed);
        s.input(Down);
        let speed = s.speed();
        assert!(s.editing());
        assert_eq!(s.quit(), PracticeActed::Changed);
        assert!(!s.editing());
        assert_eq!(s.speed(), speed, "the value edited is kept");
        assert_eq!(s.row(), PracticeRow::Speed);
        assert_eq!(s.quit(), PracticeActed::Back);
    }
}
