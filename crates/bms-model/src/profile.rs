use crate::{
    AssistOptions, Chart, ChartTimeline, Lane, NoteKind, Tempo, TimeUs, TimelineId, TimelinePoint,
};

pub const NOTE_CATEGORIES: usize = 7;
pub const NOTE_BINS: usize = 512;

pub const SCRATCH_LONG_HEAD: usize = 0;
pub const SCRATCH_LONG_BODY: usize = 1;
pub const SCRATCH_TAP: usize = 2;
pub const KEY_LONG_HEAD: usize = 3;
pub const KEY_LONG_BODY: usize = 4;
pub const KEY_TAP: usize = 5;
pub const MINE: usize = 6;

pub const SCROLL_ONE: i128 = crate::HeaderValue::ONE;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SpeedRow {
    pub ms: u32,
    pub tempo: Option<Tempo>,
    pub scroll: i128,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SpeedRows {
    rows: Vec<[u32; 3]>,
    tempos: Vec<Tempo>,
    scrolls: Vec<i128>,
}

const STOPPED: u32 = u32::MAX;

impl SpeedRows {
    #[must_use]
    pub fn len(&self) -> usize {
        self.rows.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    pub fn iter(&self) -> impl ExactSizeIterator<Item = SpeedRow> + Clone + '_ {
        self.rows.iter().map(|&r| self.row(r))
    }

    #[must_use]
    pub fn last(&self) -> Option<SpeedRow> {
        self.rows.last().map(|&r| self.row(r))
    }

    #[must_use]
    pub fn to_vec(&self) -> Vec<SpeedRow> {
        self.iter().collect()
    }

    fn row(&self, [ms, tempo, scroll]: [u32; 3]) -> SpeedRow {
        let at = |i: u32| usize::try_from(i).unwrap_or(usize::MAX);
        SpeedRow {
            ms,
            tempo: self.tempos.get(at(tempo)).copied(),
            scroll: self.scrolls.get(at(scroll)).copied().unwrap_or(SCROLL_ONE),
        }
    }

    fn push(&mut self, row: SpeedRow) {
        fn index<T: PartialEq>(table: &mut Vec<T>, v: T) -> u32 {
            if table.last() != Some(&v) {
                table.push(v);
            }
            u32::try_from(table.len().saturating_sub(1)).unwrap_or(STOPPED - 1)
        }
        let tempo = row.tempo.map_or(STOPPED, |t| index(&mut self.tempos, t));
        let scroll = index(&mut self.scrolls, row.scroll);
        self.rows.push([row.ms, tempo, scroll]);
    }
}

impl FromIterator<SpeedRow> for SpeedRows {
    fn from_iter<I: IntoIterator<Item = SpeedRow>>(iter: I) -> Self {
        let mut rows = Self::default();
        for row in iter {
            rows.push(row);
        }
        rows
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PreviewInputs {
    pub timeline: Option<PreviewTimeline>,
    pub last_shown: Option<TimeUs>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PreviewTimeline {
    pub points: Vec<TimelinePoint>,
    pub stops: Vec<TimelineId>,
    pub scroll: Vec<(TimelineId, i128)>,
    pub initial: Tempo,
}

pub const NO_BIN: u16 = u16::MAX;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct RowIdentity {
    pub rows: u32,
    pub digest: u128,
}

impl RowIdentity {
    #[must_use]
    pub fn of(timeline: &ChartTimeline) -> Self {
        #[expect(
            deprecated,
            reason = "SipHash-2-4 with fixed keys: a stable keyed digest the standard library still ships"
        )]
        fn hasher(k0: u64, k1: u64) -> std::hash::SipHasher {
            std::hash::SipHasher::new_with_keys(k0, k1)
        }
        use std::hash::Hasher;
        let points = timeline.points();
        let rows = u32::try_from(points.len()).unwrap_or(u32::MAX);
        let mut halves = [
            hasher(0x7461_7065_7374_7279, 0x726f_7773_0000_0001),
            hasher(0x7461_7065_7374_7279, 0x726f_7773_0000_0002),
        ];
        for h in &mut halves {
            h.write(
                &u64::try_from(points.len())
                    .unwrap_or(u64::MAX)
                    .to_le_bytes(),
            );
            for p in points {
                h.write(&p.pos.0.to_le_bytes());
                h.write(&p.tempo.units().to_le_bytes());
            }
        }
        let [a, b] = halves.map(|h| h.finish());
        Self {
            rows,
            digest: (u128::from(a) << 64) | u128::from(b),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChartProfile {
    seconds: Vec<[u32; NOTE_CATEGORIES]>,
    bins: Vec<[u16; NOTE_CATEGORIES]>,
    bin_seconds: u32,
    speeds: SpeedRows,
    length_ms: u32,
    row_bins: Box<[u16]>,
    rows: Option<RowIdentity>,
}

impl ChartProfile {
    #[must_use]
    pub fn of(chart: &Chart, stops: &[TimelineId]) -> Self {
        let mut profile = Self::preview(chart, stops, &PreviewInputs::default());
        let (count, width) = (profile.seconds.len(), profile.bin_seconds);
        profile.row_bins = chart
            .timeline
            .points()
            .iter()
            .map(|p| {
                second_of(p.at, count)
                    .and_then(|s| {
                        u16::try_from(s / usize::try_from(width.max(1)).unwrap_or(1)).ok()
                    })
                    .unwrap_or(NO_BIN)
            })
            .collect();
        profile.rows = Some(RowIdentity::of(&chart.timeline));
        profile
    }

    #[must_use]
    pub fn preview(chart: &Chart, stops: &[TimelineId], inputs: &PreviewInputs) -> Self {
        let end = inputs
            .last_shown
            .map_or(chart.meta.length, |t| t.max(chart.meta.length));
        let seconds = seconds(chart, end);
        let (bins, bin_seconds) = condense(&seconds);
        let speeds = match &inputs.timeline {
            Some(t) => speeds(&t.points, t.initial, &t.stops, &t.scroll, inputs.last_shown),
            None => speeds(
                chart.timeline.points(),
                chart.timeline.meta().initial,
                stops,
                &[],
                inputs.last_shown,
            ),
        };
        Self {
            seconds,
            bins,
            bin_seconds,
            speeds,
            length_ms: ms_of(end),
            row_bins: Box::default(),
            rows: None,
        }
    }

    #[must_use]
    pub fn assisted(
        mut self,
        options: AssistOptions,
        constant: bool,
        played: &ChartTimeline,
    ) -> Self {
        if options.legacy_note || options.no_mine {
            for s in &mut self.seconds {
                if options.legacy_note {
                    s[SCRATCH_TAP] = s[SCRATCH_TAP].saturating_add(s[SCRATCH_LONG_HEAD]);
                    s[KEY_TAP] = s[KEY_TAP].saturating_add(s[KEY_LONG_HEAD]);
                    for c in [
                        SCRATCH_LONG_HEAD,
                        SCRATCH_LONG_BODY,
                        KEY_LONG_HEAD,
                        KEY_LONG_BODY,
                    ] {
                        s[c] = 0;
                    }
                }
                if options.no_mine {
                    s[MINE] = 0;
                }
            }
            (self.bins, self.bin_seconds) = condense(&self.seconds);
        }
        if constant {
            let initial = Some(played.meta().initial);
            let last = self.speeds.last().map_or(0, |r| r.ms);
            let ends: &[u32] = if last == 0 { &[0] } else { &[0, last] };
            self.speeds = ends
                .iter()
                .map(|&ms| SpeedRow {
                    ms,
                    tempo: initial,
                    scroll: SCROLL_ONE,
                })
                .collect();
            let rows = u32::try_from(played.points().len()).ok();
            self.rows = self
                .rows
                .filter(|r| Some(r.rows) == rows)
                .map(|_| RowIdentity::of(played));
        }
        self
    }

    #[must_use]
    pub fn row_bins(&self) -> &[u16] {
        &self.row_bins
    }

    #[must_use]
    pub const fn row_identity(&self) -> Option<RowIdentity> {
        self.rows
    }

    #[must_use]
    pub const fn length_ms(&self) -> u32 {
        self.length_ms
    }

    #[must_use]
    pub fn seconds(&self) -> &[[u32; NOTE_CATEGORIES]] {
        &self.seconds
    }

    #[must_use]
    pub fn bins(&self) -> &[[u16; NOTE_CATEGORIES]] {
        &self.bins
    }

    #[must_use]
    pub const fn bin_seconds(&self) -> u32 {
        self.bin_seconds
    }

    #[must_use]
    pub fn speeds(&self) -> &SpeedRows {
        &self.speeds
    }
}

fn second_of(t: TimeUs, count: usize) -> Option<usize> {
    usize::try_from(t.0.div_euclid(1_000_000))
        .ok()
        .filter(|&s| t.0 >= 0 && s < count)
}

// Source: SF-008
fn seconds(chart: &Chart, end: TimeUs) -> Vec<[u32; NOTE_CATEGORIES]> {
    let whole = usize::try_from(end.0.max(0) / 1_000_000).unwrap_or(0);
    let count = whole.saturating_add(2);
    let mut seconds = vec![[0_u32; NOTE_CATEGORIES]; count];
    for lane in Lane::all() {
        let scratch = lane == Lane::SCRATCH;
        let Some(notes) = chart.lanes.get(lane.index()) else {
            continue;
        };
        for note in notes {
            let Some(head) = second_of(note.time, count) else {
                continue;
            };
            let category = match note.kind {
                NoteKind::Tap if scratch => SCRATCH_TAP,
                NoteKind::Tap => KEY_TAP,
                NoteKind::Mine { .. } => MINE,
                NoteKind::Long { end, .. } => {
                    let (head_cat, body) = if scratch {
                        (SCRATCH_LONG_HEAD, SCRATCH_LONG_BODY)
                    } else {
                        (KEY_LONG_HEAD, KEY_LONG_BODY)
                    };
                    let last = second_of(end, count).unwrap_or(count - 1);
                    for s in seconds.iter_mut().take(last + 1).skip(head) {
                        if let Some(c) = s.get_mut(body) {
                            *c = c.saturating_add(1);
                        }
                    }
                    if let Some(c) = seconds.get_mut(head).and_then(|s| s.get_mut(body)) {
                        *c = c.saturating_sub(1);
                    }
                    head_cat
                }
            };
            if let Some(c) = seconds.get_mut(head).and_then(|s| s.get_mut(category)) {
                *c = c.saturating_add(1);
            }
        }
    }
    seconds
}

fn condense(seconds: &[[u32; NOTE_CATEGORIES]]) -> (Vec<[u16; NOTE_CATEGORIES]>, u32) {
    let width = seconds.len().div_ceil(NOTE_BINS).max(1);
    let bins = seconds
        .chunks(width)
        .map(|chunk| {
            let mut fullest: Option<(&[u32; NOTE_CATEGORIES], u64)> = None;
            for s in chunk {
                let sum: u64 = s.iter().map(|&c| u64::from(c)).sum();
                if fullest.is_none_or(|(_, best)| sum > best) {
                    fullest = Some((s, sum));
                }
            }
            fullest.map_or([0; NOTE_CATEGORIES], |(s, _)| {
                s.map(|c| u16::try_from(c).unwrap_or(u16::MAX))
            })
        })
        .collect();
    (bins, u32::try_from(width).unwrap_or(u32::MAX))
}

fn ms_of(t: TimeUs) -> u32 {
    u32::try_from(t.0.max(0) / 1_000).unwrap_or(u32::MAX)
}

const fn wide(a: u128, b: u128) -> (u128, u128) {
    const LOW: u128 = u64::MAX as u128;
    let (a1, a0) = (a >> 64, a & LOW);
    let (b1, b0) = (b >> 64, b & LOW);
    let lo = a0 * b0;
    let mid1 = a1 * b0;
    let mid2 = a0 * b1;
    let hi = a1 * b1;
    let (mid, carry) = mid1.overflowing_add(mid2);
    let carry = if carry { 1_u128 << 64 } else { 0 };
    let (lo, c) = lo.overflowing_add(mid << 64);
    let hi = hi + (mid >> 64) + carry + if c { 1 } else { 0 };
    (hi, lo)
}

const fn effective(tempo: Option<Tempo>, scroll: i128) -> RowSpeed {
    match tempo {
        Some(t) if scroll != 0 => RowSpeed {
            sign: if scroll < 0 { -1 } else { 1 },
            magnitude: wide(t.units(), scroll.unsigned_abs()),
        },
        _ => RowSpeed {
            sign: 0,
            magnitude: (0, 0),
        },
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RowSpeed {
    sign: i8,
    magnitude: (u128, u128),
}

impl RowSpeed {
    #[must_use]
    pub const fn of_tempo(tempo: Tempo) -> Self {
        effective(Some(tempo), SCROLL_ONE)
    }

    #[must_use]
    pub const fn is_positive(self) -> bool {
        self.sign > 0
    }
}

impl Ord for RowSpeed {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.sign.cmp(&other.sign).then_with(|| {
            let by_magnitude = self.magnitude.cmp(&other.magnitude);
            if self.sign < 0 {
                by_magnitude.reverse()
            } else {
                by_magnitude
            }
        })
    }
}

impl PartialOrd for RowSpeed {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl SpeedRow {
    #[must_use]
    pub const fn speed(&self) -> RowSpeed {
        effective(self.tempo, self.scroll)
    }
}

fn speeds(
    points: &[TimelinePoint],
    initial: Tempo,
    stops: &[TimelineId],
    scroll: &[(TimelineId, i128)],
    last_shown: Option<TimeUs>,
) -> SpeedRows {
    let mut state = (Some(initial), SCROLL_ONE);
    let mut rows = SpeedRows::default();
    rows.push(SpeedRow {
        ms: 0,
        tempo: state.0,
        scroll: state.1,
    });
    let emit = |rows: &mut SpeedRows, ms, state: (Option<Tempo>, i128)| {
        let changed = rows
            .last()
            .is_none_or(|r| effective(r.tempo, r.scroll) != effective(state.0, state.1));
        if changed {
            rows.push(SpeedRow {
                ms,
                tempo: state.0,
                scroll: state.1,
            });
        }
    };
    let mut changes = scroll.iter().peekable();
    let mut last = None;
    for (i, p) in points.iter().enumerate() {
        let id = TimelineId(u32::try_from(i).unwrap_or(u32::MAX));
        if let Some(&(_, f)) = changes.next_if(|&&(at, _)| at == id) {
            state.1 = f;
        }
        let ms = ms_of(p.at);
        state.0 = if stops.binary_search(&id).is_ok() {
            None
        } else {
            Some(p.tempo)
        };
        emit(&mut rows, ms, state);
        last = Some(ms);
    }
    let shown = last_shown.map(ms_of);
    let last = last.max(shown);
    if let Some(ms) = last
        && rows.last().is_none_or(|r| r.ms != ms)
    {
        rows.push(SpeedRow {
            ms,
            tempo: state.0,
            scroll: state.1,
        });
    }
    rows.rows.shrink_to_fit();
    rows.tempos.shrink_to_fit();
    rows.scrolls.shrink_to_fit();
    rows
}

#[cfg(test)]
mod tests {
    use super::{
        ChartProfile, NO_BIN, PreviewInputs, PreviewTimeline, RowIdentity, SCROLL_ONE, SpeedRow,
    };
    use crate::ChartTimeline;
    use crate::{
        Chart, ChartBuilder, ChartSummary, Lane, Tempo, TimeUs, TimelineId, TimelinePoint,
    };

    fn with_scroll(
        chart: &Chart,
        last_shown: Option<TimeUs>,
        changes: &[(TimeUs, i128)],
    ) -> PreviewInputs {
        let mut points: Vec<TimelinePoint> = chart.timeline.points().to_vec();
        for &(at, _) in changes {
            if points.iter().all(|p| p.at != at) {
                let k = points.partition_point(|p| p.at < at);
                let before = points[k.saturating_sub(1)];
                points.insert(
                    k,
                    TimelinePoint {
                        at,
                        pos: before.pos,
                        tempo: before.tempo,
                    },
                );
            }
        }
        let scroll = changes
            .iter()
            .map(|&(at, f)| {
                let i = points.iter().position(|p| p.at == at).unwrap();
                (TimelineId(u32::try_from(i).unwrap()), f)
            })
            .collect();
        PreviewInputs {
            timeline: Some(PreviewTimeline {
                points,
                stops: Vec::new(),
                scroll,
                initial: chart.timeline.meta().initial,
            }),
            last_shown,
        }
    }

    fn chart(b: ChartBuilder) -> Chart {
        let mut chart = b.build().unwrap();
        chart.meta.length = ChartSummary::of(&chart).length;
        chart
    }

    fn row(ms: u32, bpm: i64, scroll: i128) -> SpeedRow {
        SpeedRow {
            ms,
            tempo: Some(Tempo::from_milli(bpm * 1_000).unwrap()),
            scroll,
        }
    }

    fn four_taps() -> Chart {
        let lane = Lane::new(1).unwrap();
        chart(
            ChartBuilder::new(120_000)
                .tap(lane, TimeUs(0))
                .tap(lane, TimeUs(1_000_000))
                .tap(lane, TimeUs(2_000_000))
                .tap(lane, TimeUs(3_000_000)),
        )
    }

    fn play_without_rows(chart: &Chart) -> ChartProfile {
        let mut play = ChartProfile::of(chart, &[]);
        assert!(!play.row_bins.is_empty());
        play.row_bins = Box::default();
        play.rows = None;
        play
    }

    #[test]
    fn a_preview_without_inputs_is_the_play_profile() {
        let chart = four_taps();
        let preview = ChartProfile::preview(&chart, &[], &PreviewInputs::default());
        assert!(preview.row_bins().is_empty());
        assert_eq!(preview.row_identity(), None);
        assert_eq!(preview, play_without_rows(&chart));
    }

    #[test]
    fn a_play_profile_bins_its_rows_by_their_1x_second() {
        let chart = four_taps();
        let play = ChartProfile::of(&chart, &[]);
        assert_eq!(play.row_bins(), [0, 1, 2, 3]);
        let rows = play.row_identity().unwrap();
        assert_eq!(rows, RowIdentity::of(&chart.timeline));
        assert_eq!(rows.rows, 4);
        let mut remapped = chart.timeline.clone();
        let halved: Vec<TimeUs> = remapped
            .points()
            .iter()
            .map(|p| TimeUs(p.at.0 / 2))
            .collect();
        remapped
            .remap(&halved, crate::Speed::from_twentieths(30).unwrap())
            .unwrap();
        assert_eq!(RowIdentity::of(&remapped), rows);
        let mut points = chart.timeline.points().to_vec();
        points[2].pos.0 += 1;
        let t = chart.timeline.meta();
        let moved = ChartTimeline::new(points, Vec::new(), t.initial, t.speed).unwrap();
        let other = RowIdentity::of(&moved);
        assert_eq!(other.rows, rows.rows);
        assert_ne!(other.digest, rows.digest);
        let mut short = chart.clone();
        short.meta.length = TimeUs(500_000);
        assert_eq!(
            ChartProfile::of(&short, &[]).row_bins(),
            [0, 1, NO_BIN, NO_BIN]
        );
    }

    // Source: SF-008
    #[test]
    fn a_shown_object_lengthens_the_preview() {
        let chart = four_taps();
        let inputs = PreviewInputs {
            timeline: None,
            last_shown: Some(TimeUs(4_200_000)),
        };
        let preview = ChartProfile::preview(&chart, &[], &inputs);
        assert_eq!(preview.seconds().len(), 6);
        assert_eq!(ChartProfile::of(&chart, &[]).seconds().len(), 5);
        assert_eq!(preview.speeds().last(), Some(row(4_200, 120, SCROLL_ONE)));
        let early = PreviewInputs {
            timeline: None,
            last_shown: Some(TimeUs(500_000)),
        };
        assert_eq!(
            ChartProfile::preview(&chart, &[], &early),
            play_without_rows(&chart)
        );
    }

    #[test]
    fn the_rows_carry_the_scroll_factor() {
        let chart = four_taps();
        let inputs = with_scroll(
            &chart,
            None,
            &[
                (TimeUs(1_000_000), SCROLL_ONE / 2),
                (TimeUs(1_500_000), SCROLL_ONE / 2),
                (TimeUs(2_000_000), 2 * SCROLL_ONE),
                (TimeUs(2_500_000), 0),
            ],
        );
        assert_eq!(
            ChartProfile::preview(&chart, &[], &inputs)
                .speeds()
                .to_vec(),
            [
                row(0, 120, SCROLL_ONE),
                row(1_000, 120, SCROLL_ONE / 2),
                row(2_000, 120, 2 * SCROLL_ONE),
                row(2_500, 120, 0),
                row(3_000, 120, 0),
            ]
        );
        assert_eq!(
            ChartProfile::of(&chart, &[]).speeds().to_vec(),
            [row(0, 120, SCROLL_ONE), row(3_000, 120, SCROLL_ONE)]
        );
    }

    #[test]
    fn a_late_scroll_change_ends_the_rows() {
        let chart = four_taps();
        let inputs = with_scroll(&chart, None, &[(TimeUs(5_000_000), 3 * SCROLL_ONE)]);
        let speeds = ChartProfile::preview(&chart, &[], &inputs);
        assert_eq!(
            speeds.speeds().last(),
            Some(row(5_000, 120, 3 * SCROLL_ONE))
        );
    }

    #[test]
    fn equal_effective_speeds_coalesce() {
        let lane = Lane::new(1).unwrap();
        let mut b = ChartBuilder::new(120_000);
        let mut scroll = Vec::new();
        for k in 0..4_096_i64 {
            let at = TimeUs(1_000_000 + k * 1_000);
            let fast = k % 2 == 0;
            b = b.bpm(at, if fast { 240_000 } else { 120_000 });
            scroll.push((at, if fast { SCROLL_ONE / 2 } else { SCROLL_ONE }));
        }
        let chart = chart(b.tap(lane, TimeUs(6_000_000)));
        let inputs = with_scroll(&chart, None, &scroll);
        assert_eq!(
            ChartProfile::preview(&chart, &[], &inputs)
                .speeds()
                .to_vec(),
            [row(0, 120, SCROLL_ONE), row(6_000, 120, SCROLL_ONE)]
        );
    }

    #[test]
    fn a_zero_scroll_is_speed_zero() {
        let chart = four_taps();
        let inputs = with_scroll(
            &chart,
            None,
            &[
                (TimeUs(500_000), 0),
                (TimeUs(1_000_000), 0),
                (TimeUs(1_500_000), -SCROLL_ONE),
            ],
        );
        assert_eq!(
            ChartProfile::preview(&chart, &[], &inputs)
                .speeds()
                .to_vec(),
            [
                row(0, 120, SCROLL_ONE),
                row(500, 120, 0),
                row(1_500, 120, -SCROLL_ONE),
                row(3_000, 120, -SCROLL_ONE),
            ]
        );
    }

    #[test]
    fn the_preview_length_is_the_content_length() {
        let chart = four_taps();
        let inputs = with_scroll(
            &chart,
            Some(TimeUs(4_200_500)),
            &[(TimeUs(5_000_000), 2 * SCROLL_ONE)],
        );
        let preview = ChartProfile::preview(&chart, &[], &inputs);
        assert_eq!(preview.length_ms(), 4_200);
        assert_eq!(
            preview.speeds().last(),
            Some(row(5_000, 120, 2 * SCROLL_ONE))
        );
        assert_eq!(ChartProfile::of(&chart, &[]).length_ms(), 3_000);
    }

    fn point(at: i64, bpm: i64) -> TimelinePoint {
        TimelinePoint {
            at: TimeUs(at),
            pos: crate::Position(0),
            tempo: Tempo::from_milli(bpm * 1_000).unwrap(),
        }
    }

    fn preview_rows(
        points: Vec<TimelinePoint>,
        stops: &[u32],
        scroll: &[(u32, i128)],
    ) -> Vec<SpeedRow> {
        let inputs = PreviewInputs {
            timeline: Some(PreviewTimeline {
                points,
                stops: stops.iter().map(|&i| TimelineId(i)).collect(),
                scroll: scroll.iter().map(|&(i, f)| (TimelineId(i), f)).collect(),
                initial: Tempo::from_milli(120_000).unwrap(),
            }),
            last_shown: None,
        };
        ChartProfile::preview(&four_taps(), &[], &inputs)
            .speeds()
            .to_vec()
    }

    #[test]
    fn a_scroll_change_applies_at_its_row_not_its_us() {
        let points = vec![
            point(0, 120),
            point(500_000, 120),
            point(500_000, 240),
            point(1_000_000, 240),
        ];
        assert_eq!(
            preview_rows(points, &[], &[(2, 2 * SCROLL_ONE)]),
            [
                row(0, 120, SCROLL_ONE),
                row(500, 240, 2 * SCROLL_ONE),
                row(1_000, 240, 2 * SCROLL_ONE)
            ]
        );
    }

    #[test]
    fn a_scroll_change_at_a_stop_start_holds_through_the_stop() {
        let points = vec![
            point(0, 120),
            point(1_000_000, 120),
            point(1_500_000, 120),
            point(2_000_000, 120),
        ];
        let stopped = SpeedRow {
            ms: 1_000,
            tempo: None,
            scroll: SCROLL_ONE / 2,
        };
        assert_eq!(
            preview_rows(points, &[1], &[(1, SCROLL_ONE / 2)]),
            [
                row(0, 120, SCROLL_ONE),
                stopped,
                row(1_500, 120, SCROLL_ONE / 2),
                row(2_000, 120, SCROLL_ONE / 2)
            ]
        );
    }

    #[test]
    fn row_speeds_order_as_the_speeds() {
        let stop = SpeedRow {
            ms: 0,
            tempo: None,
            scroll: SCROLL_ONE,
        };
        let speeds = [
            row(0, 120, -2 * SCROLL_ONE).speed(),
            row(0, 120, -SCROLL_ONE).speed(),
            stop.speed(),
            row(0, 60, SCROLL_ONE / 2).speed(),
            row(0, 120, SCROLL_ONE / 2).speed(),
            row(0, 120, SCROLL_ONE).speed(),
        ];
        assert!(speeds.windows(2).all(|w| w[0] < w[1]), "{speeds:?}");
        assert_eq!(row(0, 120, 0).speed(), stop.speed());
        assert_eq!(row(0, 240, SCROLL_ONE / 2).speed(), speeds[5]);
        let tempo = Tempo::from_milli(120_000).unwrap();
        assert_eq!(super::RowSpeed::of_tempo(tempo), speeds[5]);
        assert!(speeds[3].is_positive() && !speeds[2].is_positive() && !speeds[1].is_positive());
    }
}
