#![deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
#![deny(clippy::float_arithmetic, clippy::float_cmp)]

pub(crate) mod schema;
pub(crate) mod view;

use bms_model::TimeUs;

use self::schema::{HIDDEN, LANE_SOURCE_MAX, VALUE_MAX, field, timer};
use self::view::{
    BestView, DEVIATION_SLOTS, GRAPH_COLUMNS, GaugeColumn, GaugeHistory, ResultLabels,
    ResultNumber, ResultStatus, ResultView, Timelines, TimingStats,
};
use crate::JUDGE_CLASS_MAX;
use crate::chart_image::{ChartKey, ChartTable};
use crate::expr::{State, TIMER_OFF};
use crate::select::value;
use crate::widget::Starts;
use crate::widget::glyphs::{self, GlyphLine};
use crate::widget::text::MAX_TEXT_BYTES;
use crate::widget::text::{ChartText, ScreenText, TextTable};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ResultTimers {
    pub screen: Option<TimeUs>,
    pub fadeout: Option<TimeUs>,
}

pub const MAX_RESULT_OUTRO: TimeUs = TimeUs(10_000_000);

/// What a result skin declares for its screen's timing (design.md "State
/// Model", Result), in µs: the source's `fadeout`, `input` and `scene`
/// (`skin/json/JsonSkin.java:14-16`), each 0 when not declared.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ResultTiming {
    pub outro: TimeUs,
    pub input: TimeUs,
    pub scene: Option<TimeUs>,
}

#[derive(Clone, Copy, Debug)]
pub struct ResultFrame<'a> {
    pub now: TimeUs,
    pub target: [u32; 2],
    pub layout: &'a crate::layout::Layout,
    pub timers: ResultTimers,
    pub app: crate::AppReadouts,
    pub replay_slots: [i32; 4],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ResultError {
    #[error("the skin or the state is not a result skin's")]
    Kind,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Strings {
    title: String,
    subtitle: String,
    artist: String,
    subartist: String,
    genre: String,
    target: String,
}

impl Strings {
    pub(crate) fn chart(&self) -> ChartText<'_> {
        ChartText {
            title: &self.title,
            subtitle: &self.subtitle,
            artist: &self.artist,
            subartist: &self.subartist,
            genre: &self.genre,
        }
    }

    pub(crate) fn screen(&self) -> ScreenText<'_> {
        ScreenText {
            target: &self.target,
            ..ScreenText::default()
        }
    }

    pub(crate) fn set(&mut self, labels: &ResultLabels) {
        for (to, from) in [
            (&mut self.title, labels.title.as_str()),
            (&mut self.subtitle, &labels.subtitle),
            (&mut self.artist, &labels.artist),
            (&mut self.subartist, &labels.subartist),
            (&mut self.genre, &labels.genre),
            (
                &mut self.target,
                crate::widget::text::target_name(&labels.target),
            ),
        ] {
            let len = kept(from).map(char::len_utf8).sum();
            if to.capacity() < len {
                *to = String::with_capacity(len);
            }
            to.clear();
            to.extend(kept(from));
        }
    }

    pub(crate) fn capacity(&self) -> usize {
        [
            &self.title,
            &self.subtitle,
            &self.artist,
            &self.subartist,
            &self.genre,
            &self.target,
        ]
        .into_iter()
        .map(String::capacity)
        .sum()
    }
}

#[derive(Clone, Debug)]
pub struct ResultScreen {
    pub(crate) live: bool,
    pub(crate) skin: u64,
    fields: Box<[i32]>,
    starts: Box<[Option<TimeUs>]>,
    ms: Box<[i32]>,
    pub(crate) strings: Strings,
    pub(crate) text: TextTable,
    pub(crate) bitmap: Box<[Option<GlyphLine>]>,
    timing: Option<TimingStats>,
    timelines: Option<Timelines>,
    gauge: Box<GaugeHistory>,
    has_gauge: bool,
    deviations: Box<[u32; DEVIATION_SLOTS]>,
    has_deviations: bool,
    areas: Option<[[i16; 2]; 5]>,
    pub(crate) prepared: Option<TimeUs>,
    chart: ChartTable,
    chart_live: Option<ChartKey>,
}

const NO_GAUGE: GaugeHistory = GaugeHistory {
    columns: [GaugeColumn {
        low: rules::GaugeValue(0),
        high: rules::GaugeValue(0),
        last: rules::GaugeValue(0),
    }; GRAPH_COLUMNS],
    max: rules::GaugeValue(0),
    border: rules::GaugeValue(0),
    look: crate::GaugeLook::Normal,
    reached: 0,
    no_input_from: None,
};

impl ResultScreen {
    pub(crate) fn new(
        skin: u64,
        live: bool,
        whens: usize,
        text_slots: usize,
        outputs: usize,
    ) -> Self {
        let slots = usize::from(timer::BUILTIN).saturating_add(whens);
        Self {
            live,
            skin,
            fields: vec![0; field::COUNT.saturating_add(crate::output::slots(outputs))]
                .into_boxed_slice(),
            starts: vec![None; slots].into_boxed_slice(),
            ms: vec![TIMER_OFF; slots].into_boxed_slice(),
            strings: Strings::default(),
            text: TextTable::new(vec![None; text_slots]),
            bitmap: vec![None; text_slots].into_boxed_slice(),
            timing: None,
            timelines: None,
            gauge: Box::new(NO_GAUGE),
            has_gauge: false,
            deviations: Box::new([0; DEVIATION_SLOTS]),
            has_deviations: false,
            areas: None,
            prepared: None,
            chart: ChartTable::ABSENT,
            chart_live: None,
        }
    }

    pub fn set_chart_images(&mut self, table: ChartTable) {
        self.chart = table;
    }

    #[must_use]
    pub fn chart_images(&self) -> &ChartTable {
        &self.chart
    }

    pub fn set_chart_live(&mut self, live: Option<ChartKey>) {
        self.chart_live = live;
    }

    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    pub(crate) fn drawable_chart(&self) -> &ChartTable {
        if self.chart.drawable(self.chart_live) {
            &self.chart
        } else {
            &ChartTable::ABSENT
        }
    }

    pub(crate) fn inert(skin: u64) -> Self {
        let mut s = Self::new(skin, false, 0, 0, 0);
        s.starts = Box::default();
        s.ms = Box::default();
        s
    }

    #[must_use]
    pub fn state(&self) -> State<'_> {
        State {
            fields: &self.fields,
            timers: &self.ms,
        }
    }

    #[must_use]
    pub fn timing(&self) -> Option<TimingStats> {
        self.timing
    }

    #[must_use]
    pub fn timelines(&self) -> Option<&Timelines> {
        self.timelines.as_ref()
    }

    pub(crate) fn gauge(&self) -> Option<&GaugeHistory> {
        self.has_gauge.then_some(&*self.gauge)
    }

    pub(crate) fn deviations(&self) -> Option<&[u32; DEVIATION_SLOTS]> {
        self.has_deviations.then_some(&*self.deviations)
    }

    pub(crate) fn areas(&self) -> Option<[[i16; 2]; 5]> {
        self.areas
    }

    pub fn outputs_mut(&mut self) -> &mut [i32] {
        self.fields.get_mut(field::COUNT..).unwrap_or_default()
    }

    pub fn runtime_parts(&mut self) -> (&mut [i32], &[i32]) {
        (&mut self.fields, &self.ms)
    }

    pub(crate) fn ready(&self) -> bool {
        self.fields
            .get(usize::from(field::RESULT_VALID))
            .is_some_and(|&v| v != 0)
    }

    #[must_use]
    pub fn resident_bytes(&self) -> u64 {
        let strings = self.strings.capacity();
        let bytes = size_of::<Self>()
            + size_of_val(&*self.starts)
            + size_of_val(&*self.ms)
            + size_of_val(&*self.gauge)
            + size_of_val(&*self.deviations)
            + self.text.heap_bytes()
            + glyphs::lines_bytes(&self.bitmap)
            + strings
            + self
                .timelines
                .as_ref()
                .map_or(0, |t| size_of_val(t.bins()) + size_of_val(t.notes()));
        u64::try_from(bytes).unwrap_or(u64::MAX)
    }

    pub(crate) fn starts(&self) -> Starts<'_> {
        Starts(&self.starts)
    }

    pub(crate) fn slots(&self) -> usize {
        self.ms.len()
    }

    pub(crate) fn update(&mut self, view: &ResultView, labels: &ResultLabels) {
        if let Some(to) = self.fields.get_mut(..field::COUNT) {
            to.copy_from_slice(&ResultFields::of(view).0);
        }
        let ready = view.status == ResultStatus::Ready;
        self.timing = view.timing.filter(|_| ready);
        self.timelines = view.timelines.clone().filter(|_| ready);
        self.has_gauge = false;
        if let Some(g) = view.gauge.as_deref().filter(|_| ready) {
            *self.gauge = *g;
            self.has_gauge = true;
        }
        self.has_deviations = false;
        if let Some(d) = view.deviations.as_deref().filter(|_| ready) {
            *self.deviations = *d;
            self.has_deviations = true;
        }
        self.areas = view.timing_areas.filter(|_| ready);
        self.strings.set(labels);
    }

    pub(crate) fn fill(
        &mut self,
        now: TimeUs,
        timers: &ResultTimers,
        (app, slots): (&crate::AppReadouts, &[i32; 4]),
        whens: &[crate::expr::Program],
    ) -> Result<(), crate::BuildError> {
        let app = crate::play::timers::app_fields(app).ok_or(crate::BuildError::InvalidReadouts)?;
        let at = usize::from(field::APP_FPS);
        if let Some(to) = self.fields.get_mut(at..at + app.len()) {
            to.copy_from_slice(&app);
        }
        let at = usize::from(field::REPLAY_SLOT_1);
        if let Some(to) = self.fields.get_mut(at..at + slots.len()) {
            for (to, &s) in to.iter_mut().zip(slots) {
                *to = s.clamp(
                    crate::result::schema::SLOT_EMPTY,
                    crate::result::schema::SLOT_SAVED,
                );
            }
        }
        for (start, at) in self.starts.iter_mut().zip([timers.screen, timers.fadeout]) {
            *start = at;
        }
        crate::play::timers::read_screen_timers(
            usize::from(timer::BUILTIN),
            now,
            &self.fields,
            &mut self.starts,
            &mut self.ms,
            whens,
            |_| true,
        );
        Ok(())
    }
}

fn kept(src: &str) -> impl Iterator<Item = char> + '_ {
    let mut len = 0_usize;
    let shown = src
        .chars()
        .filter(|c| !c.is_control())
        .take_while(move |c| {
            len += c.len_utf8();
            len <= MAX_TEXT_BYTES * 2
        });
    let only_control = !src.is_empty() && src.chars().all(char::is_control);
    shown.chain(src.chars().next().filter(|_| only_control))
}

fn signed(v: i64) -> i32 {
    i32::try_from(v.clamp(-i64::from(VALUE_MAX), i64::from(VALUE_MAX))).unwrap_or(0)
}

fn rate_bp(target: u32, notes: u32) -> i32 {
    let q = (u128::from(target) * 10_000)
        .checked_div(u128::from(notes) * 2)
        .unwrap_or(0);
    value(u64::try_from(q).unwrap_or(u64::MAX))
}

fn number(n: ResultNumber) -> i32 {
    match n {
        ResultNumber::Shown(v) => signed(i64::from(v)),
        ResultNumber::Hidden => HIDDEN,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ResultFields(pub [i32; field::COUNT]);

impl ResultFields {
    #[must_use]
    pub fn of(view: &ResultView) -> Self {
        Self(fields(view))
    }

    #[must_use]
    pub fn state(&self) -> State<'_> {
        State {
            fields: &self.0,
            timers: &[],
        }
    }
}

fn fields(view: &ResultView) -> [i32; field::COUNT] {
    let mut f = [0; field::COUNT];
    let mut set = |slot: u16, v: i32| {
        if let Some(s) = f.get_mut(usize::from(slot)) {
            *s = v;
        }
    };
    let c = &view.chart;
    if let Some(level) = c.level {
        set(field::CHART_LEVEL, signed(i64::from(level)));
        set(field::CHART_LEVEL_VALID, 1);
    }
    if let Some(total) = c.total {
        set(field::CHART_TOTAL, value(u64::from(total)));
        set(field::CHART_TOTAL_VALID, 1);
    }
    if let Some(b) = c.bpm {
        set(field::CHART_BPM_MIN_X100, value(u64::from(b.min_x100)));
        set(field::CHART_BPM_MAX_X100, value(u64::from(b.max_x100)));
        set(field::CHART_BPM_CHANGES, i32::from(b.changes));
        set(field::CHART_BPM_VALID, 1);
    }
    set(
        field::CHART_DIFFICULTY,
        c.difficulty
            .filter(|d| (1..=5).contains(d))
            .map_or(0, i32::from),
    );
    if let Some(length) = c.length {
        set(
            field::CHART_LENGTH_MS,
            value(u64::try_from(length.0 / 1_000).unwrap_or(0)),
        );
        set(field::CHART_LENGTH_VALID, 1);
    }
    if let Some(notes) = c.notes {
        set(field::CHART_NOTES, value(u64::from(notes)));
        set(field::CHART_NOTES_VALID, 1);
        set(field::TARGET_RATE_BP, rate_bp(c.target, notes));
    }
    set(field::TARGET_EX, value(u64::from(c.target)));
    set(
        field::LANE_OPTION,
        i32::from(c.lane_option).min(crate::LANE_OPTION_MAX),
    );
    for (slot, &source) in (field::LANE_SOURCE_1..).zip(&c.lane_sources) {
        set(slot, i32::from(source).min(LANE_SOURCE_MAX));
    }
    if let Some(k) = c.judge_class.filter(|&k| i32::from(k) <= JUDGE_CLASS_MAX) {
        set(field::CHART_JUDGE_CLASS, i32::from(k));
        set(field::CHART_JUDGE_CLASS_VALID, 1);
    }
    set(field::CHART_STAGEFILE, i32::from(c.images.stage));
    set(field::CHART_BACKBMP, i32::from(c.images.back));
    for (slot, v) in (field::PLAYER_TIME_H..).zip(crate::select::player_fields(&view.totals)) {
        set(slot, v);
    }
    if view.status != ResultStatus::Ready {
        return f;
    }
    let s = &view.score;
    let t = &s.tally;
    set(field::RESULT_VALID, 1);
    for (slot, v) in (field::EX_SCORE..).zip([t.ex_score, t.max_combo, t.bp]) {
        set(slot, value(u64::from(v)));
    }
    let counts = [
        t.counts.perfect,
        t.counts.great,
        t.counts.good,
        t.counts.bad,
        t.counts.poor,
        t.empty_poor,
        t.fast(),
        t.slow(),
        t.early.perfect,
        t.late.perfect,
        t.early.great,
        t.late.great,
        t.early.good,
        t.late.good,
        t.early.bad,
        t.late.bad,
        t.early.poor,
        t.late.poor,
        t.empty_poor_early,
        t.empty_poor_late,
    ];
    for (slot, v) in (field::COUNT_PERFECT..).zip(counts) {
        set(slot, value(u64::from(v)));
    }
    set(field::GAUGE, i32::from(s.gauge_permille.min(1_000)));
    if let Some(r) = s.rate {
        set(field::RESULT_RATE_VALID, 1);
        set(field::RATE_CURRENT_BP, value(u64::from(r.rate_bp)));
        set(field::RESULT_GRADE, i32::from(r.grade.min(7)));
    }
    set(field::RESULT_NEXT_RANK, value(u64::from(s.next_rank)));
    set(field::RESULT_CLEAR, s.clear.clear_type());
    set(field::RESULT_CLEARED, i32::from(s.cleared));
    if let Some(d) = s.duration_us {
        set(field::DURATION_VALID, 1);
        set(field::DURATION_10US, value(u64::from(d / 10)));
    }
    if let Some(timing) = view.timing {
        set(field::TIMING_VALID, 1);
        set(field::TIMING_MEAN_X100, signed(i64::from(timing.mean_x100)));
        set(field::TIMING_SD_X100, value(u64::from(timing.sd_x100)));
    }
    if let BestView::Known(b) = view.best {
        set(field::BEST_KNOWN, 1);
        set(field::BEST_EX, value(u64::from(b.ex)));
        set(field::BEST_EX_DIFF, signed(i64::from(b.ex_diff)));
        set(field::BEST_BP, number(b.bp));
        set(field::BEST_BP_DIFF, number(b.bp_diff));
        set(field::BEST_CLEAR, b.clear.clear_type());
        set(field::BEST_MAX_COMBO, number(b.max_combo));
        set(field::BEST_MAX_COMBO_DIFF, number(b.max_combo_diff));
        set(field::BEST_EX_UPDATED, i32::from(b.ex_updated));
        set(field::BEST_BP_UPDATED, i32::from(b.bp_updated));
        if let Some(r) = b.rate {
            set(field::BEST_RATE_VALID, 1);
            set(field::BEST_RATE_BP, value(u64::from(r.rate_bp)));
            set(field::BEST_GRADE, i32::from(r.grade.min(7)));
            set(field::BEST_RATE_UPDATED, i32::from(r.updated));
        }
    }
    f
}

#[cfg(test)]
mod tests {
    use super::{number, signed};
    use crate::result::view::ResultNumber;

    #[test]
    fn shown_values_stay_inside_the_reserved_bounds() {
        assert_eq!(number(ResultNumber::Shown(i32::MIN)), -(i32::MAX - 1));
        assert_eq!(number(ResultNumber::Shown(i32::MAX)), i32::MAX - 1);
        assert_eq!(number(ResultNumber::Shown(-3)), -3);
        assert_eq!(number(ResultNumber::Hidden), i32::MIN);
        assert_eq!(signed(i64::MIN), -(i32::MAX - 1));
    }
}
