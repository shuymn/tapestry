#![deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
#![deny(clippy::float_arithmetic, clippy::float_cmp)]

use bms_model::{ChartTimeline, Tempo, TimeUs, TimelineId, TimelinePoint};

const DIVISOR: u128 = 1_200 * Tempo::UNITS_PER_BPM;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Cursor {
    bar: usize,
    row: usize,
    acc: Option<u128>,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Rhythm {
    speed: u128,
    cursor: Option<Cursor>,
}

impl Rhythm {
    pub(crate) fn new(twentieths: u32) -> Self {
        Self {
            speed: u128::from(twentieths),
            cursor: None,
        }
    }

    pub(crate) fn value(&mut self, timeline: &ChartTimeline, now: TimeUs) -> Option<i64> {
        let points = timeline.points();
        let bars = timeline.bar_ids();
        let cursor = match self.cursor {
            Some(c) if points.get(c.row).is_some_and(|p| p.at <= now) => c,
            _ => place(points, bars, now)?,
        };
        let cursor = advance(points, bars, cursor, now);
        self.cursor = Some(cursor);
        let row = points.get(cursor.row)?;
        let tail = u128::from(now.0.checked_sub(row.at.0)?.unsigned_abs())
            .checked_mul(row.tempo.units())?;
        let total = cursor.acc?.checked_add(tail)?.checked_mul(self.speed)?;
        i64::try_from(total / DIVISOR).ok()
    }
}

fn place(points: &[TimelinePoint], bars: &[TimelineId], now: TimeUs) -> Option<Cursor> {
    let row = points.partition_point(|p| p.at <= now).checked_sub(1)?;
    // Bar rows never decrease, nor do their times.
    let bar = bars.partition_point(|&id| points.get(id.index()).is_some_and(|p| p.at <= now));
    let base = bar
        .checked_sub(1)
        .and_then(|i| bars.get(i))
        .map_or(0, |id| id.index());
    let mut acc = Some(0_u128);
    for i in base..row {
        acc = acc.and_then(|a| a.checked_add(span(points, i)?));
    }
    Some(Cursor { bar, row, acc })
}

fn advance(
    points: &[TimelinePoint],
    bars: &[TimelineId],
    mut cursor: Cursor,
    now: TimeUs,
) -> Cursor {
    while points
        .get(cursor.row.saturating_add(1))
        .is_some_and(|p| p.at <= now)
    {
        cursor.acc = cursor
            .acc
            .and_then(|a| a.checked_add(span(points, cursor.row)?));
        cursor.row += 1;
        while bars
            .get(cursor.bar)
            .is_some_and(|id| id.index() <= cursor.row)
        {
            cursor.bar += 1;
            cursor.acc = Some(0);
        }
    }
    cursor
}

fn span(points: &[TimelinePoint], i: usize) -> Option<u128> {
    let (a, b) = (points.get(i)?, points.get(i.checked_add(1)?)?);
    let d = b.at.0.checked_sub(a.at.0)?;
    u128::from(d.unsigned_abs()).checked_mul(a.tempo.units())
}
