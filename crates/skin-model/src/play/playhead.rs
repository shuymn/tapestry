#![deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]

use bms_model::{
    Chart, ChartTimeline, DOMAIN, LANE_COUNT, Note, NoteKind, Position, TimeUs, TimelineId,
    TimelinePoint,
};

use super::PrepareError;
use super::reducer::is_target;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExactPlayhead {
    timeline: ChartTimeline,
    reps: Box<[TimelineId]>,
    initial_rate: i128,
    terminal_rate: i128,
}

#[derive(Clone, Copy, Default)]
struct Cursor {
    note: usize,
    end: bool,
}

impl ExactPlayhead {
    pub fn prepare(chart: &Chart, section: Option<(TimeUs, TimeUs)>) -> Result<Self, PrepareError> {
        chart
            .validate_presentation()
            .map_err(PrepareError::Presentation)?;
        let timeline = chart.timeline.clone();
        let points = timeline.points();
        // Rows start at 0 and never decrease, so the first past the domain
        // is the first past its end.
        let inside = points.partition_point(|p| p.at.0 <= DOMAIN);
        if let Some(p) = points.get(inside) {
            return Err(PrepareError::TimeOutOfDomain {
                row: row_id(inside),
                at: p.at,
            });
        }
        let buckets = points.chunk_by(|a, b| a.at == b.at);
        let mut reps = Vec::with_capacity(buckets.clone().count());
        let mut cursors = [Cursor::default(); LANE_COUNT];
        let mut first = 0_usize;
        for bucket in buckets {
            let last = first + bucket.len() - 1;
            let mut chosen: Option<usize> = None;
            for (notes, cursor) in chart.lanes.iter().zip(&mut cursors) {
                // A lane's endpoints never decrease in identity (the links
                // are checked), and earlier buckets consumed every one up
                // to their last row, so each endpoint met here is in this
                // bucket.
                while let Some((id, note)) = endpoint(notes, *cursor) {
                    if id > last {
                        break;
                    }
                    if is_target(section, note.time, note.end()) && chosen.is_none_or(|c| id < c) {
                        chosen = Some(id);
                    }
                    *cursor = advance(note, *cursor);
                }
            }
            reps.push(row_id(chosen.unwrap_or(last)));
            first = last + 1;
        }
        let terminal_rate = chart
            .scroll
            .segments()
            .last()
            .map_or(chart.scroll.initial_rate(), |s| s.slope);
        Ok(Self {
            timeline,
            reps: reps.into_boxed_slice(),
            initial_rate: chart.scroll.initial_rate(),
            terminal_rate,
        })
    }

    #[must_use]
    pub(crate) fn timeline(&self) -> &ChartTimeline {
        &self.timeline
    }

    #[must_use]
    pub fn representatives(&self) -> &[TimelineId] {
        &self.reps
    }

    #[must_use]
    pub fn heap_bytes(&self) -> usize {
        size_of_val(&*self.reps)
    }

    #[must_use]
    pub const fn initial_rate(&self) -> i128 {
        self.initial_rate
    }

    #[must_use]
    pub fn position_at(&self, at: TimeUs) -> Position {
        let t = at.0.clamp(-DOMAIN, DOMAIN);
        let after = self.reps.partition_point(|&id| self.row(id).at.0 <= t);
        let Some(a) = after.checked_sub(1).map(|i| self.rep(i)) else {
            let b = self.rep(0);
            let back = i128::from(b.at.0.saturating_sub(t));
            return Position(
                b.pos
                    .0
                    .saturating_sub(back.saturating_mul(self.initial_rate)),
            );
        };
        if after >= self.reps.len() {
            let ahead = i128::from(t.saturating_sub(a.at.0));
            return Position(
                a.pos
                    .0
                    .saturating_add(ahead.saturating_mul(self.terminal_rate)),
            );
        }
        let b = self.rep(after);
        interpolate(a, b, t)
    }

    // Source: SF-029
    #[must_use]
    pub fn lane_position(&self, now: TimeUs, offset: TimeUs) -> Position {
        self.position_at(TimeUs(now.0.max(0).saturating_add(offset.0)))
    }

    fn rep(&self, i: usize) -> TimelinePoint {
        self.reps.get(i).map_or(EMPTY, |&id| self.row(id))
    }

    fn row(&self, id: TimelineId) -> TimelinePoint {
        self.timeline.point(id).copied().unwrap_or(EMPTY)
    }
}

const EMPTY: TimelinePoint = TimelinePoint {
    at: TimeUs(0),
    pos: Position(0),
    tempo: bms_model::Tempo::MIN,
};

fn interpolate(a: TimelinePoint, b: TimelinePoint, t: i64) -> Position {
    // Times are within [0, 2^32] (preparation refuses rows past the
    // domain) and increase strictly between representatives; positions
    // never decrease, and differ by less than 2^127.
    let d = u128::from(b.at.0.abs_diff(a.at.0));
    let e = u128::from(t.abs_diff(a.at.0));
    let delta = b.pos.0.abs_diff(a.pos.0);
    let Some(q) = delta.checked_div(d) else {
        return a.pos;
    };
    let r = delta % d;
    // q·e ≤ Δ, and r·e < d² ≤ 2^64.
    let inc = q.saturating_mul(e).saturating_add(r.saturating_mul(e) / d);
    Position(
        a.pos
            .0
            .saturating_add(i128::try_from(inc).unwrap_or(i128::MAX)),
    )
}

fn endpoint(notes: &[Note], cursor: Cursor) -> Option<(usize, &Note)> {
    let note = notes.get(cursor.note)?;
    let id = if cursor.end {
        note.anchors.end
    } else {
        note.anchors.head
    };
    Some((id.index(), note))
}

const fn advance(note: &Note, cursor: Cursor) -> Cursor {
    match note.kind {
        NoteKind::Long { .. } if !cursor.end => Cursor {
            note: cursor.note,
            end: true,
        },
        _ => Cursor {
            note: cursor.note + 1,
            end: false,
        },
    }
}

fn row_id(index: usize) -> TimelineId {
    TimelineId(u32::try_from(index).unwrap_or(u32::MAX))
}
