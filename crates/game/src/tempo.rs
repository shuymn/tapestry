pub use bms_model::MAIN_HISTOGRAM_LIMIT;
use bms_model::{Chart, ChartTimeline, MainError, Speed, Tempo, TempoMeta, TimeUs};
use eval::Section;

use crate::adjustment::TempoMap;
use crate::hispeed::{HiSpeedReference, Ratio, References};

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ReferenceError {
    #[error("the {0:?} reference tempo has no exact ratio")]
    Unavailable(HiSpeedReference),
    #[error("the main tempo's {needed}-byte histogram was not allocated (limit {limit} bytes)")]
    Histogram { needed: usize, limit: usize },
    #[error("a note endpoint names timeline row {0}, which the timeline does not hold")]
    Link(u32),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AttemptTempo {
    timeline: ChartTimeline,
    section: Option<(TimeUs, TimeUs)>,
    references: Result<References, ReferenceError>,
}

impl AttemptTempo {
    #[must_use]
    pub fn prepare(chart: &Chart, section: Option<&Section>) -> Self {
        Self::prepare_within(chart, section, MAIN_HISTOGRAM_LIMIT)
    }

    #[must_use]
    pub fn prepare_within(chart: &Chart, section: Option<&Section>, limit: usize) -> Self {
        Self {
            timeline: chart.timeline.clone(),
            section: section.map(|s| (s.start, s.end)),
            references: references(chart, section, limit),
        }
    }

    #[must_use]
    pub const fn timeline(&self) -> &ChartTimeline {
        &self.timeline
    }

    #[must_use]
    pub fn meta(&self) -> &TempoMeta {
        self.timeline.meta()
    }

    #[must_use]
    pub fn speed(&self) -> Speed {
        self.timeline.meta().speed
    }

    #[must_use]
    pub const fn section(&self) -> Option<(TimeUs, TimeUs)> {
        self.section
    }

    pub const fn references(&self) -> Result<References, ReferenceError> {
        self.references
    }
}

impl TempoMap for AttemptTempo {
    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    fn bpm_at(&self, head: TimeUs) -> Option<Ratio> {
        ratio(self.timeline.tempo_at(head))
    }
}

#[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
fn ratio(tempo: Tempo) -> Option<Ratio> {
    let (num, den) = tempo.ratio()?;
    Ratio::new(num, den)
}

fn references(
    chart: &Chart,
    section: Option<&Section>,
    limit: usize,
) -> Result<References, ReferenceError> {
    let meta = chart.timeline.meta();
    let exact = |tempo, reference| ratio(tempo).ok_or(ReferenceError::Unavailable(reference));
    let start = exact(meta.initial, HiSpeedReference::Start)?;
    let maximum = exact(meta.max, HiSpeedReference::Maximum)?;
    let minimum = exact(meta.min, HiSpeedReference::Minimum)?;
    let main = exact(main(chart, section, limit)?, HiSpeedReference::Main)?;
    Ok(References {
        start,
        maximum,
        main,
        minimum,
    })
}

pub(crate) fn whole_main(chart: &Chart, limit: usize) -> Result<Tempo, ReferenceError> {
    main(chart, None, limit)
}

fn main(chart: &Chart, section: Option<&Section>, limit: usize) -> Result<Tempo, ReferenceError> {
    let keep = |note: &bms_model::Note| section.is_none_or(|s| s.is_target(note));
    let main = bms_model::main_tempo(chart, keep, limit).map_err(|e| match e {
        MainError::Histogram { needed, limit } => ReferenceError::Histogram { needed, limit },
        MainError::Link(row) => ReferenceError::Link(row),
    })?;
    Ok(main.unwrap_or(chart.timeline.meta().initial))
}

#[cfg(test)]
mod tests {
    use bms_model::{Chart, ChartBuilder, ChartTimeline, Lane, LnMode, Tempo, TimeUs};
    use eval::Section;

    use super::{AttemptTempo, ReferenceError};
    use crate::adjustment::TempoMap;
    use crate::hispeed::{HiSpeedReference, Ratio, References};

    const MS: i64 = 1_000;

    fn lane(i: u8) -> Lane {
        Lane::new(i).unwrap()
    }

    fn at(ms: i64) -> TimeUs {
        TimeUs(ms * MS)
    }

    fn bpm(n: u64) -> Ratio {
        Ratio::integer(n)
    }

    fn section(start: i64, end: i64) -> Section {
        Section {
            start: at(start),
            end: at(end),
            lead_in: at(1_000),
            initial_gauges: Vec::new(),
        }
    }

    fn main(chart: &Chart, section: Option<&Section>) -> Ratio {
        AttemptTempo::prepare(chart, section)
            .references()
            .unwrap()
            .main
    }

    fn weighted() -> Chart {
        ChartBuilder::new(150_000)
            .tap(lane(1), at(100))
            .tap(lane(2), at(200))
            .bpm(at(1_000), 300_000)
            .tap(lane(1), at(1_100))
            .mine(lane(2), at(1_200), 1)
            .mine(lane(2), at(1_300), 1)
            .mine(lane(2), at(1_400), 1)
            .long(lane(3), at(1_500), at(1_900))
            .build()
            .unwrap()
    }

    #[test]
    fn main_weighs_taps_heads_and_declared_ends() {
        let mut chart = weighted();
        for (mode, expected) in [
            (None, 150),
            (Some(LnMode::Ln), 150),
            (Some(LnMode::Cn), 300),
            (Some(LnMode::Hcn), 300),
        ] {
            chart.meta.ln_mode = mode;
            assert_eq!(main(&chart, None), bpm(expected), "{mode:?}");
        }
    }

    #[test]
    fn a_tie_goes_to_the_earliest_weighted_occurrence() {
        let chart = ChartBuilder::new(150_000)
            .bpm(at(1_000), 300_000)
            .tap(lane(1), at(1_100))
            .bpm(at(2_000), 150_000)
            .tap(lane(1), at(2_100))
            .build()
            .unwrap();
        assert_eq!(main(&chart, None), bpm(300));
    }

    #[test]
    fn no_weight_is_the_initial_tempo() {
        let chart = ChartBuilder::new(150_000)
            .bpm(at(0), 300_000)
            .mine(lane(1), at(100), 1)
            .build()
            .unwrap();
        let refs = AttemptTempo::prepare(&chart, None).references().unwrap();
        assert_eq!(
            refs,
            References {
                start: bpm(150),
                maximum: bpm(300),
                main: bpm(150),
                minimum: bpm(150),
            }
        );
    }

    #[test]
    fn a_section_weighs_main_by_its_targets_only() {
        let chart = weighted();
        let part = section(1_000, 2_000);
        let tempo = AttemptTempo::prepare(&chart, Some(&part));
        assert_eq!(tempo.section(), Some((at(1_000), at(2_000))));
        assert_eq!(
            tempo.references(),
            Ok(References {
                start: bpm(150),
                maximum: bpm(300),
                main: bpm(300),
                minimum: bpm(150),
            })
        );
        let cut = section(0, 1_600);
        assert_eq!(main(&chart, Some(&cut)), bpm(150));
        assert_eq!(main(&chart, Some(&section(3_000, 4_000))), bpm(150));
    }

    #[test]
    fn the_histogram_is_charged_before_it_is_allocated() {
        let chart = ChartBuilder::new(150_000)
            .tap(lane(1), at(100))
            .bpm(at(1_000), 300_000)
            .tap(lane(1), at(1_100))
            .bpm(at(2_000), 150_000)
            .tap(lane(1), at(2_100))
            .build()
            .unwrap();
        let needed = 3 * 32;
        let refused = AttemptTempo::prepare_within(&chart, None, needed - 1);
        assert_eq!(
            refused.references(),
            Err(ReferenceError::Histogram {
                needed,
                limit: needed - 1
            })
        );
        let fits = AttemptTempo::prepare_within(&chart, None, needed);
        assert_eq!(fits.references().unwrap().main, bpm(150));
    }

    #[test]
    fn an_endpoint_counts_at_its_own_row_not_its_us() {
        let mut chart = ChartBuilder::new(150_000)
            .tap(lane(1), at(1_000))
            .tap(lane(2), at(1_000))
            .tap(lane(1), at(2_000))
            .build()
            .unwrap();
        let t = &chart.timeline;
        let (first, last) = (t.points()[1], t.points()[2]);
        let change = bms_model::TimelinePoint {
            pos: bms_model::Position(first.pos.0 + 1),
            tempo: Tempo::from_milli(300_000).unwrap(),
            ..first
        };
        let late = bms_model::TimelinePoint {
            tempo: change.tempo,
            ..last
        };
        let points = vec![t.points()[0], first, change, late];
        chart.timeline =
            ChartTimeline::new(points, Vec::new(), t.meta().initial, t.meta().speed).unwrap();
        let row = |i| bms_model::NoteAnchors {
            head: bms_model::TimelineId(i),
            end: bms_model::TimelineId(i),
        };
        chart.lanes[1][0].anchors = row(1);
        chart.lanes[2][0].anchors = row(1);
        chart.lanes[1][1].anchors = row(3);
        assert_eq!(chart.validate_presentation_links(), Ok(()));
        assert_eq!(chart.timeline.tempo_at(at(1_000)), change.tempo);
        assert_eq!(main(&chart, None), bpm(150));
    }

    #[test]
    fn a_long_note_end_counts_at_its_own_tempo() {
        let mut chart = ChartBuilder::new(150_000)
            .tap(lane(1), at(200))
            .long(lane(2), at(500), at(1_500))
            .bpm(at(1_000), 300_000)
            .tap(lane(1), at(2_000))
            .tap(lane(1), at(2_500))
            .build()
            .unwrap();
        for mode in [LnMode::Cn, LnMode::Hcn] {
            chart.meta.ln_mode = Some(mode);
            assert_eq!(main(&chart, None), bpm(300), "{mode:?}");
        }
        chart.meta.ln_mode = None;
        assert_eq!(main(&chart, None), bpm(150));
    }

    fn retimed(chart: &Chart, row: Option<usize>, tempo: Tempo) -> Chart {
        let t = &chart.timeline;
        let mut points = t.points().to_vec();
        let mut initial = t.meta().initial;
        match row {
            Some(i) => points[i..].iter_mut().for_each(|p| p.tempo = tempo),
            None => initial = tempo,
        }
        let mut chart = chart.clone();
        chart.timeline =
            ChartTimeline::new(points, t.bar_ids().to_vec(), initial, t.meta().speed).unwrap();
        chart
    }

    #[test]
    fn a_tempo_without_a_ratio_is_unavailable() {
        let fine = Tempo::from_units(150 * Tempo::UNITS_PER_BPM + 1).unwrap();
        assert_eq!(fine.ratio(), None);
        let chart = ChartBuilder::new(120_000)
            .tap(lane(1), at(100))
            .bpm(at(1_000), 90_000)
            .tap(lane(1), at(1_100))
            .build()
            .unwrap();
        let late = AttemptTempo::prepare(&retimed(&chart, Some(2), fine), None);
        assert_eq!(
            late.references(),
            Err(ReferenceError::Unavailable(HiSpeedReference::Maximum))
        );
        assert_eq!(late.bpm_at(at(999)), Some(bpm(120)));
        assert_eq!(late.bpm_at(at(1_000)), None);
        let early = AttemptTempo::prepare(&retimed(&chart, None, fine), None);
        assert_eq!(
            early.references(),
            Err(ReferenceError::Unavailable(HiSpeedReference::Start))
        );
        assert_eq!(early.bpm_at(TimeUs(-1)), None);
        assert_eq!(early.bpm_at(TimeUs(0)), Some(bpm(120)));
    }
}
