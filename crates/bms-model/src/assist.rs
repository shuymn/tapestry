use crate::{
    Chart, ChartTimeline, ModelError, NoteAnchors, NoteKind, Position, ScrollMap, ScrollSegment,
    TimeUs, TimelineError, TimelinePoint,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct AssistOptions {
    pub expand_judge: bool,
    pub constant: bool,
    pub judge_area: bool,
    pub legacy_note: bool,
    pub mark_note: bool,
    pub bpm_guide: bool,
    pub no_mine: bool,
}

impl AssistOptions {
    pub const NONE: Self = Self {
        expand_judge: false,
        constant: false,
        judge_area: false,
        legacy_note: false,
        mark_note: false,
        bpm_guide: false,
        no_mine: false,
    };

    pub const COUNT: usize = 7;

    #[must_use]
    pub const fn flags(self) -> [bool; Self::COUNT] {
        [
            self.expand_judge,
            self.constant,
            self.judge_area,
            self.legacy_note,
            self.mark_note,
            self.bpm_guide,
            self.no_mine,
        ]
    }

    #[must_use]
    pub const fn from_flags(f: [bool; Self::COUNT]) -> Self {
        Self {
            expand_judge: f[0],
            constant: f[1],
            judge_area: f[2],
            legacy_note: f[3],
            mark_note: f[4],
            bpm_guide: f[5],
            no_mine: f[6],
        }
    }

    #[must_use]
    pub fn bits(self) -> u8 {
        self.flags()
            .into_iter()
            .enumerate()
            .fold(0, |b, (i, on)| b | (u8::from(on) << i))
    }

    #[must_use]
    pub fn from_bits(bits: u8) -> Option<Self> {
        if bits >> Self::COUNT != 0 {
            return None;
        }
        let mut flags = [false; Self::COUNT];
        for (i, f) in flags.iter_mut().enumerate() {
            *f = bits & (1 << i) != 0;
        }
        Some(Self::from_flags(flags))
    }

    #[must_use]
    pub fn applied(self, original: &Chart) -> bool {
        let notes = || original.lanes.iter().flatten();
        let scroll_changes = scroll_changes(original);
        self.expand_judge
            || (self.constant && scroll_changes)
            || (self.bpm_guide && scroll_changes)
            || (self.legacy_note && notes().any(|n| matches!(n.kind, NoteKind::Long { .. })))
            || (self.no_mine && notes().any(|n| matches!(n.kind, NoteKind::Mine { .. })))
    }

    pub fn apply(self, mut chart: Chart) -> Result<Chart, ModelError> {
        if self.legacy_note {
            for note in chart.lanes.iter_mut().flatten() {
                if let NoteKind::Long { .. } = note.kind {
                    note.kind = NoteKind::Tap;
                    note.anchors = NoteAnchors {
                        head: note.anchors.head,
                        end: note.anchors.head,
                    };
                }
            }
        }
        if self.no_mine {
            for lane in &mut chart.lanes {
                lane.retain(|n| !matches!(n.kind, NoteKind::Mine { .. }));
            }
        }
        if self.constant_applies(&chart) {
            chart = constant(chart)?;
        }
        Ok(chart)
    }

    #[must_use]
    pub fn constant_applies(self, chart: &Chart) -> bool {
        self.constant && scroll_changes(chart)
    }
}

#[must_use]
pub fn assist_applied(options: AssistOptions, original: &Chart) -> bool {
    options.applied(original)
}

fn scroll_changes(chart: &Chart) -> bool {
    let tempo = chart.timeline.meta();
    tempo.min < tempo.max || chart.scroll.segments().iter().any(|s| s.slope == 0)
}

fn constant(mut chart: Chart) -> Result<Chart, ModelError> {
    let rate = chart.scroll.initial_rate();
    let at = |t: TimeUs| {
        rate.checked_mul(i128::from(t.0))
            .map(Position)
            .ok_or(ModelError::PositionOverflow)
    };
    let meta = *chart.timeline.meta();
    let points = chart
        .timeline
        .points()
        .iter()
        .map(|p| {
            Ok(TimelinePoint {
                at: p.at,
                pos: at(p.at)?,
                tempo: meta.initial,
            })
        })
        .collect::<Result<Vec<_>, ModelError>>()?;
    let bar_ids = chart.timeline.bar_ids().to_vec();
    if bar_ids.len() != chart.bar_lines.len() {
        return Err(ModelError::Timeline(TimelineError::BarCount {
            count: chart.bar_lines.len(),
        }));
    }
    chart.bar_lines = bar_ids
        .iter()
        .map(|&id| {
            points
                .get(id.index())
                .map(|p| p.pos)
                .ok_or(ModelError::Timeline(TimelineError::BarRow {
                    index: id.index(),
                }))
        })
        .collect::<Result<_, _>>()?;
    for note in chart.lanes.iter_mut().flatten() {
        note.pos = at(note.time)?;
        if let NoteKind::Long { end, end_pos, .. } = &mut note.kind {
            *end_pos = at(*end)?;
        }
    }
    chart.timeline = ChartTimeline::new(points, bar_ids, meta.initial, meta.speed)
        .map_err(ModelError::Timeline)?;
    chart.scroll = ScrollMap::from_segments(
        rate,
        vec![ScrollSegment {
            start: TimeUs(0),
            anchor: Position(0),
            slope: rate,
        }],
    )?;
    Ok(chart)
}

#[cfg(test)]
mod tests;
