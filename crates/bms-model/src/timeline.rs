use std::sync::Arc;

use crate::{Position, Speed, TimeUs};

pub const MAX_TIMELINE_POINTS: usize = 1_001_001;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TimelineId(pub u32);

impl TimelineId {
    #[must_use]
    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    pub const fn index(self) -> usize {
        self.0 as usize
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct NoteAnchors {
    pub head: TimelineId,
    pub end: TimelineId,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Tempo(u128);

impl Tempo {
    pub const UNITS_PER_BPM: u128 = 1_000_000_000_000_000_000;
    pub const MIN: Self = Self(1_000_000_000_000);
    pub const MAX: Self = Self(1_000_000_000_000_000_000_000_000_000_000 - 1);

    #[must_use]
    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    pub const fn from_units(units: u128) -> Option<Self> {
        if units >= Self::MIN.0 && units <= Self::MAX.0 {
            Some(Self(units))
        } else {
            None
        }
    }

    #[must_use]
    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    pub const fn from_milli(milli: i64) -> Option<Self> {
        if milli <= 0 {
            return None;
        }
        Self::from_units(milli.unsigned_abs() as u128 * 1_000_000_000_000_000)
    }

    #[must_use]
    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    pub const fn units(self) -> u128 {
        self.0
    }

    #[must_use]
    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    pub const fn ratio(self) -> Option<(u64, u64)> {
        let g = gcd(self.0, Self::UNITS_PER_BPM);
        let numer = self.0 / g;
        let denom = Self::UNITS_PER_BPM / g;
        if numer > u64::MAX as u128 {
            return None;
        }
        Some((numer as u64, denom as u64))
    }
}

#[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
const fn gcd(mut a: u128, mut b: u128) -> u128 {
    while b != 0 {
        (a, b) = (b, a % b);
    }
    a
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct TimelinePoint {
    pub at: TimeUs,
    pub pos: Position,
    pub tempo: Tempo,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct TempoMeta {
    pub initial: Tempo,
    pub min: Tempo,
    pub max: Tempo,
    pub speed: Speed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TempoEvent {
    pub at: TimeUs,
    pub tempo: Tempo,
    pub id: TimelineId,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TimelineError {
    PointCount { count: usize },
    BarCount { count: usize },
    Origin,
    TimeOrder { index: usize },
    PositionOrder { index: usize },
    BarRow { index: usize },
    RemapLength,
}

impl std::fmt::Display for TimelineError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match *self {
            Self::PointCount { count } => write!(
                f,
                "the timeline has {count} rows, not 1 to {MAX_TIMELINE_POINTS}"
            ),
            Self::BarCount { count } => write!(
                f,
                "the timeline has {count} bar lines, more than {MAX_TIMELINE_POINTS}"
            ),
            Self::Origin => f.write_str("the first timeline row is not at time 0 and position 0"),
            Self::TimeOrder { index } => write!(f, "timeline row {index} is out of time order"),
            Self::PositionOrder { index } => {
                write!(f, "timeline row {index} is out of position order")
            }
            Self::BarRow { index } => write!(f, "bar line {index} names no row in order"),
            Self::RemapLength => f.write_str("new row times do not match the rows"),
        }
    }
}

impl std::error::Error for TimelineError {}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct TimelineData {
    points: Box<[TimelinePoint]>,
    bar_ids: Box<[TimelineId]>,
    meta: TempoMeta,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ChartTimeline(Arc<TimelineData>);

fn check_times<I: Iterator<Item = TimeUs>>(mut times: I) -> Result<(), TimelineError> {
    if times.next() != Some(TimeUs(0)) {
        return Err(TimelineError::Origin);
    }
    let mut prev = TimeUs(0);
    for (i, at) in times.enumerate() {
        if at < prev {
            return Err(TimelineError::TimeOrder { index: i + 1 });
        }
        prev = at;
    }
    Ok(())
}

impl ChartTimeline {
    pub fn new(
        points: Vec<TimelinePoint>,
        bar_ids: Vec<TimelineId>,
        initial: Tempo,
        speed: Speed,
    ) -> Result<Self, TimelineError> {
        if points.is_empty() || points.len() > MAX_TIMELINE_POINTS {
            return Err(TimelineError::PointCount {
                count: points.len(),
            });
        }
        if bar_ids.len() > MAX_TIMELINE_POINTS {
            return Err(TimelineError::BarCount {
                count: bar_ids.len(),
            });
        }
        check_times(points.iter().map(|p| p.at))?;
        if points[0].pos != Position(0) {
            return Err(TimelineError::Origin);
        }
        if let Some(i) = points.windows(2).position(|w| w[1].pos < w[0].pos) {
            return Err(TimelineError::PositionOrder { index: i + 1 });
        }
        let mut prev = TimelineId(0);
        for (index, &id) in bar_ids.iter().enumerate() {
            if id.index() >= points.len() || id < prev {
                return Err(TimelineError::BarRow { index });
            }
            prev = id;
        }
        let (mut min, mut max) = (initial, initial);
        for p in &points {
            min = min.min(p.tempo);
            max = max.max(p.tempo);
        }
        Ok(Self(Arc::new(TimelineData {
            points: points.into_boxed_slice(),
            bar_ids: bar_ids.into_boxed_slice(),
            meta: TempoMeta {
                initial,
                min,
                max,
                speed,
            },
        })))
    }

    pub fn remap(&mut self, times: &[TimeUs], speed: Speed) -> Result<(), TimelineError> {
        if times.len() != self.0.points.len() {
            return Err(TimelineError::RemapLength);
        }
        check_times(times.iter().copied())?;
        let data = Arc::make_mut(&mut self.0);
        for (p, &at) in data.points.iter_mut().zip(times) {
            p.at = at;
        }
        data.meta.speed = speed;
        Ok(())
    }

    #[must_use]
    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    pub fn points(&self) -> &[TimelinePoint] {
        &self.0.points
    }

    #[must_use]
    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    pub fn point(&self, id: TimelineId) -> Option<&TimelinePoint> {
        self.0.points.get(id.index())
    }

    #[must_use]
    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    pub fn bar_ids(&self) -> &[TimelineId] {
        &self.0.bar_ids
    }

    #[must_use]
    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    pub fn meta(&self) -> &TempoMeta {
        &self.0.meta
    }

    #[must_use]
    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    pub fn tempo_at(&self, at: TimeUs) -> Tempo {
        let count = self.0.points.partition_point(|p| p.at <= at);
        count
            .checked_sub(1)
            .and_then(|i| self.0.points.get(i))
            .map_or(self.0.meta.initial, |p| p.tempo)
    }

    #[must_use]
    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    pub fn tempo_events(&self) -> TempoEvents<'_> {
        TempoEvents {
            rest: &self.0.points,
            next_id: 0,
            current: self.0.meta.initial,
        }
    }
}

#[derive(Clone, Debug)]
pub struct TempoEvents<'a> {
    rest: &'a [TimelinePoint],
    next_id: u32,
    current: Tempo,
}

impl Iterator for TempoEvents<'_> {
    type Item = TempoEvent;

    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    fn next(&mut self) -> Option<TempoEvent> {
        while let Some(first) = self.rest.first() {
            let len = self.rest.iter().take_while(|p| p.at == first.at).count();
            let (bucket, rest) = self.rest.split_at_checked(len)?;
            self.rest = rest;
            let last = bucket.last()?;
            let count = u32::try_from(len).ok()?;
            let id = TimelineId(self.next_id + count - 1);
            self.next_id += count;
            if last.tempo != self.current {
                self.current = last.tempo;
                return Some(TempoEvent {
                    at: last.at,
                    tempo: last.tempo,
                    id,
                });
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::{
        ChartTimeline, MAX_TIMELINE_POINTS, Tempo, TempoEvent, TimelineError, TimelineId,
        TimelinePoint,
    };
    use crate::{Position, Speed, TimeUs};

    fn bpm(n: u128) -> Tempo {
        Tempo::from_units(n * Tempo::UNITS_PER_BPM).unwrap()
    }

    fn row(at: i64, pos: i128, tempo: u128) -> TimelinePoint {
        TimelinePoint {
            at: TimeUs(at),
            pos: Position(pos),
            tempo: bpm(tempo),
        }
    }

    #[test]
    fn row_layouts_are_the_charged_sizes() {
        assert_eq!(size_of::<TimelinePoint>(), 48);
        assert_eq!(size_of::<TimelineId>(), 4);
        assert_eq!(size_of::<TimeUs>(), 8);
        assert_eq!(size_of::<ChartTimeline>(), size_of::<usize>());
    }

    #[test]
    fn tempo_range_and_ratio() {
        assert_eq!(Tempo::from_units(999_999_999_999), None);
        assert_eq!(Tempo::from_units(10_u128.pow(12)), Some(Tempo::MIN));
        assert_eq!(Tempo::from_units(10_u128.pow(30)), None);
        assert_eq!(Tempo::from_milli(0), None);
        assert_eq!(Tempo::from_milli(150_500).unwrap().ratio(), Some((301, 2)));
        assert_eq!(bpm(150).ratio(), Some((150, 1)));
        let fine = Tempo::from_units(150 * Tempo::UNITS_PER_BPM + 1).unwrap();
        assert_eq!(fine.ratio(), None);
        assert_eq!(Tempo::MIN.ratio(), Some((1, 1_000_000)));
    }

    #[test]
    fn rows_are_checked_before_storage() {
        let new = |points: Vec<TimelinePoint>, bars: Vec<u32>| {
            ChartTimeline::new(
                points,
                bars.into_iter().map(TimelineId).collect(),
                bpm(120),
                Speed::NORMAL,
            )
            .map(|_| ())
        };
        assert_eq!(
            new(vec![], vec![]),
            Err(TimelineError::PointCount { count: 0 })
        );
        assert_eq!(
            new(vec![row(1, 0, 120)], vec![]),
            Err(TimelineError::Origin)
        );
        assert_eq!(
            new(vec![row(0, 1, 120)], vec![]),
            Err(TimelineError::Origin)
        );
        assert_eq!(
            new(vec![row(0, 0, 120), row(5, 5, 120), row(4, 6, 120)], vec![]),
            Err(TimelineError::TimeOrder { index: 2 })
        );
        assert_eq!(
            new(vec![row(0, 0, 120), row(5, 5, 120), row(6, 4, 120)], vec![]),
            Err(TimelineError::PositionOrder { index: 2 })
        );
        let two = || vec![row(0, 0, 120), row(5, 5, 120)];
        assert_eq!(new(two(), vec![0, 1, 1]), Ok(()));
        assert_eq!(
            new(two(), vec![1, 0]),
            Err(TimelineError::BarRow { index: 1 })
        );
        assert_eq!(new(two(), vec![2]), Err(TimelineError::BarRow { index: 0 }));
        assert_eq!(new(vec![row(0, 0, 120), row(0, 0, 120)], vec![]), Ok(()));
        let full = vec![row(0, 0, 120); MAX_TIMELINE_POINTS];
        assert_eq!(new(full.clone(), vec![]), Ok(()));
        let mut over = full;
        over.push(row(0, 0, 120));
        assert_eq!(
            new(over, vec![]),
            Err(TimelineError::PointCount {
                count: MAX_TIMELINE_POINTS + 1
            })
        );
    }

    #[test]
    fn the_initial_tempo_and_extrema_survive_a_change_at_zero() {
        let points = vec![
            row(0, 0, 300),
            row(400_000, 10, 300),
            row(800_000, 10, 300),
            row(900_000, 20, 75),
        ];
        let t = ChartTimeline::new(points, vec![], bpm(150), Speed::NORMAL).unwrap();
        let meta = t.meta();
        assert_eq!(
            (meta.initial, meta.min, meta.max),
            (bpm(150), bpm(75), bpm(300))
        );
        assert_eq!(t.tempo_at(TimeUs(-1)), bpm(150));
        assert_eq!(t.tempo_at(TimeUs(0)), bpm(300));
        assert_eq!(t.tempo_at(TimeUs(600_000)), bpm(300));
        assert_eq!(t.tempo_at(TimeUs(900_000)), bpm(75));
        assert_eq!(t.tempo_at(TimeUs(i64::MAX)), bpm(75));
        let events: Vec<TempoEvent> = t.tempo_events().collect();
        assert_eq!(
            events,
            [
                TempoEvent {
                    at: TimeUs(0),
                    tempo: bpm(300),
                    id: TimelineId(0)
                },
                TempoEvent {
                    at: TimeUs(900_000),
                    tempo: bpm(75),
                    id: TimelineId(3)
                },
            ]
        );
    }

    #[test]
    fn rows_sharing_a_us_coalesce_later_wins_for_tempo() {
        let points = vec![
            row(0, 0, 120),
            row(10, 1, 90),
            row(10, 2, 180),
            row(20, 3, 60),
            row(20, 4, 180),
        ];
        let t = ChartTimeline::new(points, vec![], bpm(120), Speed::NORMAL).unwrap();
        assert_eq!(t.tempo_at(TimeUs(10)), bpm(180));
        assert_eq!(t.point(TimelineId(1)).unwrap().tempo, bpm(90));
        assert_eq!(t.point(TimelineId(5)), None);
        let events: Vec<(i64, Tempo, u32)> = t
            .tempo_events()
            .map(|e| (e.at.0, e.tempo, e.id.0))
            .collect();
        assert_eq!(events, [(10, bpm(180), 2)]);
    }

    #[test]
    fn remap_rewrites_times_only_and_in_place() {
        let points = vec![row(0, 0, 150), row(1_000, 5, 150), row(2_001, 9, 300)];
        let mut t =
            ChartTimeline::new(points, vec![TimelineId(1)], bpm(150), Speed::NORMAL).unwrap();
        let before = t.points().as_ptr();
        let half = Speed::SLOWEST;
        assert_eq!(t.remap(&[TimeUs(0)], half), Err(TimelineError::RemapLength));
        assert_eq!(
            t.remap(&[TimeUs(0), TimeUs(5), TimeUs(4)], half),
            Err(TimelineError::TimeOrder { index: 2 })
        );
        assert_eq!(t.meta().speed, Speed::NORMAL);
        t.remap(&[TimeUs(0), TimeUs(2_000), TimeUs(4_002)], half)
            .unwrap();
        assert_eq!(t.points().as_ptr(), before);
        assert_eq!(t.points()[2], row(4_002, 9, 300));
        assert_eq!(t.bar_ids(), [TimelineId(1)]);
        assert_eq!(t.meta().speed, half);
        assert_eq!(t.meta().max, bpm(300));
        let shared = t.clone();
        t.remap(&[TimeUs(0), TimeUs(1), TimeUs(2)], Speed::NORMAL)
            .unwrap();
        assert_eq!(shared.points()[2].at, TimeUs(4_002));
        assert_ne!(t.points().as_ptr(), shared.points().as_ptr());
    }
}
