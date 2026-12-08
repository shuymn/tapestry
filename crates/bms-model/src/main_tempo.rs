use crate::{Chart, LnMode, MAX_TIMELINE_POINTS, Note, NoteKind, Tempo, TimelineId};

#[derive(Clone, Copy, Debug)]
struct Bin {
    tempo: Tempo,
    weight: u64,
    earliest: TimelineId,
}

pub const MAIN_HISTOGRAM_LIMIT: usize = MAX_TIMELINE_POINTS * size_of::<Bin>();

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MainError {
    Histogram { needed: usize, limit: usize },
    Link(u32),
}

pub fn main_tempo(
    chart: &Chart,
    keep: impl Fn(&Note) -> bool,
    limit: usize,
) -> Result<Option<Tempo>, MainError> {
    let timeline = &chart.timeline;
    let runs = timeline.points().chunk_by(|a, b| a.tempo == b.tempo);
    let count = runs.clone().count();
    let needed = count.saturating_mul(size_of::<Bin>());
    let refused = MainError::Histogram { needed, limit };
    if needed > limit {
        return Err(refused);
    }
    let mut bins: Vec<Bin> = Vec::new();
    bins.try_reserve_exact(count).map_err(|_| refused)?;
    bins.extend(runs.filter_map(|run| {
        run.first().map(|p| Bin {
            tempo: p.tempo,
            weight: 0,
            earliest: TimelineId(u32::MAX),
        })
    }));
    bins.sort_unstable_by_key(|b| b.tempo);
    bins.dedup_by_key(|b| b.tempo);
    let tails = matches!(chart.meta.ln_mode, Some(LnMode::Cn | LnMode::Hcn));
    for note in chart.lanes.iter().flatten() {
        if !keep(note) {
            continue;
        }
        let (head, end) = match note.kind {
            NoteKind::Tap => (true, false),
            NoteKind::Long { .. } => (true, tails),
            NoteKind::Mine { .. } => (false, false),
        };
        let ids = [
            head.then_some(note.anchors.head),
            end.then_some(note.anchors.end),
        ];
        for id in ids.into_iter().flatten() {
            let tempo = timeline.point(id).ok_or(MainError::Link(id.0))?.tempo;
            let bin = bins
                .binary_search_by_key(&tempo, |b| b.tempo)
                .ok()
                .and_then(|i| bins.get_mut(i))
                .ok_or(MainError::Link(id.0))?;
            bin.weight += 1;
            bin.earliest = bin.earliest.min(id);
        }
    }
    let heaviest = bins
        .iter()
        .filter(|b| b.weight > 0)
        .min_by_key(|b| (std::cmp::Reverse(b.weight), b.earliest));
    Ok(heaviest.map(|b| b.tempo))
}

#[cfg(test)]
mod tests {
    use super::{MAIN_HISTOGRAM_LIMIT, MainError, main_tempo};
    use crate::{Chart, ChartBuilder, Lane, Tempo, TimeUs};

    fn tempo(bpm: i64) -> Tempo {
        Tempo::from_milli(bpm * 1_000).unwrap()
    }

    fn chart(slow: i64, fast: i64) -> Chart {
        let lane = Lane::new(1).unwrap();
        let mut b = ChartBuilder::new(150_000).bpm(TimeUs(10_000_000), 180_000);
        for k in 0..slow {
            b = b.tap(lane, TimeUs(100_000 + k * 100_000));
        }
        for k in 0..fast {
            b = b.tap(lane, TimeUs(10_100_000 + k * 100_000));
        }
        b.build().unwrap()
    }

    fn main(chart: &Chart) -> Tempo {
        main_tempo(chart, |_| true, MAIN_HISTOGRAM_LIMIT)
            .unwrap()
            .unwrap()
    }

    #[test]
    fn the_most_noted_tempo() {
        assert_eq!(main(&chart(10, 30)), tempo(180));
    }

    #[test]
    fn a_tie_goes_to_the_earliest() {
        assert_eq!(main(&chart(10, 10)), tempo(150));
    }

    #[test]
    fn mines_alone_give_the_initial_tempo() {
        let lane = Lane::new(1).unwrap();
        let chart = ChartBuilder::new(150_000)
            .bpm(TimeUs(1_000_000), 180_000)
            .mine(lane, TimeUs(1_100_000), 1)
            .mine(lane, TimeUs(1_200_000), 1)
            .mine(lane, TimeUs(1_300_000), 1)
            .build()
            .unwrap();
        assert_eq!(main_tempo(&chart, |_| true, MAIN_HISTOGRAM_LIMIT), Ok(None));
    }

    #[test]
    fn keep_filters_the_notes() {
        let chart = chart(10, 30);
        let early = main_tempo(
            &chart,
            |n| n.time < TimeUs(10_000_000),
            MAIN_HISTOGRAM_LIMIT,
        );
        assert_eq!(early, Ok(Some(tempo(150))));
    }

    #[test]
    fn a_histogram_past_its_limit_is_refused() {
        assert!(matches!(
            main_tempo(&chart(1, 1), |_| true, 1),
            Err(MainError::Histogram { limit: 1, .. })
        ));
    }
}
