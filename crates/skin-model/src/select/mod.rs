#![deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
#![deny(clippy::float_arithmetic, clippy::float_cmp)]

pub(crate) mod schema;

use std::cell::Cell;
use std::sync::Arc;

use bms_model::{LnMode, NOTE_CATEGORIES, Tempo, TimeUs};

use self::schema::{VALUE_MAX, field, timer};
use crate::chart_image::{ChartImage, ChartKey, ChartTable};
use crate::expr::{State, TIMER_OFF};
use crate::layout::Layout;
use crate::play::timers::app_fields;
use crate::pointer::{RowHit, SearchBounds, Target};
use crate::selection::ChartGraphs;
use crate::selection::{
    ChartLabels, Ratio, RowKind, RowScore, RowView, SelectionLabels, SelectionOrder,
    SelectionPlace, SelectionSettings, SelectionView, SpeedReference, SpeedView,
};
use crate::widget::Starts;
use crate::widget::bpm_graph::{BpmGraphDef, BpmInput, BpmRaster};
use crate::widget::glyphs::{self, GlyphLine};
use crate::widget::song_list::{LampKey, RowBind, RowStyle};
use crate::widget::text::{ChartText, MAX_TEXT_BYTES, ScreenText, TargetNames, TextTable};
use crate::{AppReadouts, BuildError, GaugeLook};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SelectionTimers {
    pub screen: Option<TimeUs>,
    pub change: Option<TimeUs>,
    pub panels: [Option<TimeUs>; 3],
}

#[derive(Clone, Copy, Debug)]
pub struct SelectionFrame<'a> {
    pub now: TimeUs,
    pub target: [u32; 2],
    pub layout: &'a Layout,
    pub timers: SelectionTimers,
    pub app: AppReadouts,
    pub pointer: Option<[f32; 2]>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum SelectionError {
    #[error("the skin or the state is not a selection skin's")]
    Kind,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Strings {
    pub(crate) title: String,
    pub(crate) subtitle: String,
    pub(crate) artist: String,
    pub(crate) subartist: String,
    pub(crate) genre: String,
    pub(crate) query: String,
    pub(crate) place: String,
    pub(crate) targets: TargetNames,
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
            query: &self.query,
            place: &self.place,
            target: &self.targets.chosen,
            before: &self.targets.before,
            after: &self.targets.after,
        }
    }

    fn target_strings(&self) -> impl Iterator<Item = &String> {
        std::iter::once(&self.targets.chosen)
            .chain(&self.targets.before)
            .chain(&self.targets.after)
    }
}

#[derive(Clone, Debug)]
pub struct Selection {
    pub(crate) live: bool,
    movies: crate::movie::MovieShows,
    pub(crate) skin: u64,
    fields: Box<[i32]>,
    starts: Box<[Option<TimeUs>]>,
    ms: Box<[i32]>,
    pub(crate) strings: Strings,
    pub(crate) text: TextTable,
    pub(crate) bitmap: Box<[Option<GlyphLine>]>,
    pub(crate) rows: Box<[RowBind]>,
    pub(crate) row_strings: Box<[String]>,
    pub(crate) row_text: TextTable,
    pub(crate) row_bitmap: Box<[Option<GlyphLine>]>,
    pub(crate) position: Option<Ratio>,
    pub(crate) ex_rate: Option<Ratio>,
    pub(crate) judge_rates: [Option<Ratio>; 5],
    pub(crate) combo_rate: Option<Ratio>,
    pub(crate) system_volume: Option<Ratio>,
    pub(crate) key_volume: Option<Ratio>,
    pub(crate) background_volume: Option<Ratio>,
    pub(crate) targets: Box<[Cell<Option<Target>>]>,
    pub(crate) row_hits: Box<[Cell<Option<RowHit>>]>,
    pub(crate) search: Box<[Cell<Option<SearchBounds>>]>,
    pub(crate) prepared: Option<TimeUs>,
    chart: Option<ChartTable>,
    chart_live: Option<ChartKey>,
    graphs: Option<Arc<ChartGraphs>>,
    bpm: Box<[BpmRaster]>,
}

impl Selection {
    pub(crate) fn new(
        skin: u64,
        live: bool,
        whens: usize,
        text_slots: usize,
        rows: usize,
        [targets, row_hits, search]: [usize; 3],
        outputs: usize,
    ) -> Self {
        let slots = usize::from(timer::BUILTIN).saturating_add(whens);
        Self {
            live,
            movies: crate::movie::MovieShows::default(),
            skin,
            fields: vec![0; field::COUNT.saturating_add(crate::output::slots(outputs))]
                .into_boxed_slice(),
            starts: vec![None; slots].into_boxed_slice(),
            ms: vec![TIMER_OFF; slots].into_boxed_slice(),
            strings: Strings::default(),
            text: TextTable::new(vec![None; text_slots]),
            bitmap: vec![None; text_slots].into_boxed_slice(),
            rows: vec![RowBind::default(); rows].into_boxed_slice(),
            row_strings: vec![String::new(); rows].into_boxed_slice(),
            row_text: TextTable::new(vec![None; rows]),
            row_bitmap: vec![None; rows].into_boxed_slice(),
            position: None,
            ex_rate: None,
            judge_rates: [None; 5],
            combo_rate: None,
            system_volume: None,
            key_volume: None,
            background_volume: None,
            targets: vec![Cell::new(None); targets].into_boxed_slice(),
            row_hits: vec![Cell::new(None); row_hits].into_boxed_slice(),
            search: vec![Cell::new(None); search].into_boxed_slice(),
            prepared: None,
            chart: None,
            chart_live: None,
            graphs: None,
            bpm: Box::default(),
        }
    }

    pub fn set_movies(&mut self, movies: crate::movie::MovieShows) {
        self.movies = movies;
    }

    pub(crate) const fn movies(&self) -> &crate::movie::MovieShows {
        &self.movies
    }

    pub(crate) fn inert(skin: u64) -> Self {
        let mut s = Self::new(skin, false, 0, 0, 0, [0, 0, 0], 0);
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
    pub fn resident_bytes(&self) -> u64 {
        let strings = [
            &self.strings.title,
            &self.strings.subtitle,
            &self.strings.artist,
            &self.strings.subartist,
            &self.strings.genre,
            &self.strings.query,
            &self.strings.place,
        ]
        .into_iter()
        .chain(self.strings.target_strings())
        .chain(self.row_strings.iter())
        .map(String::capacity)
        .sum::<usize>();
        let bytes = size_of::<Self>()
            + size_of_val(&*self.starts)
            + size_of_val(&*self.ms)
            + self.text.heap_bytes()
            + glyphs::lines_bytes(&self.bitmap)
            + size_of_val(&*self.rows)
            + size_of_val(&*self.row_strings)
            + strings
            + self.row_text.heap_bytes()
            + glyphs::lines_bytes(&self.row_bitmap)
            + size_of_val(&*self.targets)
            + size_of_val(&*self.row_hits)
            + size_of_val(&*self.search)
            + self.graph_bytes();
        u64::try_from(bytes).unwrap_or(u64::MAX)
    }

    pub(crate) fn starts(&self) -> Starts<'_> {
        Starts(&self.starts)
    }

    pub fn outputs_mut(&mut self) -> &mut [i32] {
        self.fields.get_mut(field::COUNT..).unwrap_or_default()
    }

    pub fn runtime_parts(&mut self) -> (&mut [i32], &[i32]) {
        (&mut self.fields, &self.ms)
    }

    pub(crate) fn slots(&self) -> usize {
        self.ms.len()
    }

    pub(crate) fn take_graphs(
        &mut self,
        graphs: Option<&Arc<ChartGraphs>>,
        plan: &[(BpmGraphDef, [u32; 2])],
    ) {
        let same = match (&self.graphs, graphs) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        };
        if same && self.bpm.len() == plan.len() {
            return;
        }
        self.graphs = graphs.cloned();
        self.bpm = plan
            .iter()
            .map(|(def, [cols, rows])| match self.graphs.as_deref() {
                Some(g) => bpm_raster(def, g, *cols, *rows),
                None => BpmRaster::default(),
            })
            .collect();
    }

    pub(crate) fn notes_graph(
        &self,
    ) -> Option<(
        &[[u16; NOTE_CATEGORIES]],
        crate::widget::judge_graph::Cursors,
    )> {
        let g = self.graphs.as_deref()?;
        let cursors = crate::widget::judge_graph::Cursors {
            seconds: u32::try_from(g.bins.len())
                .unwrap_or(u32::MAX)
                .saturating_mul(g.bin_seconds.max(1)),
            play: None,
            section: None,
        };
        Some((&g.bins, cursors))
    }

    pub(crate) fn bpm_raster(&self, slot: usize) -> Option<&BpmRaster> {
        self.bpm.get(slot)
    }

    #[cfg(feature = "dev-tools")]
    #[must_use]
    pub fn bpm_runs_addr(&self, slot: usize) -> Option<usize> {
        self.bpm
            .get(slot)
            .filter(|r| !r.runs.is_empty())
            .map(|r| r.runs.as_ptr().addr())
    }

    fn graph_bytes(&self) -> usize {
        size_of_val(&*self.bpm)
            + self
                .bpm
                .iter()
                .map(|b| size_of_val(&*b.runs))
                .sum::<usize>()
    }

    pub fn set_chart_images(&mut self, table: Option<ChartTable>) {
        self.chart = table;
    }

    pub fn set_chart_live(&mut self, live: Option<ChartKey>) {
        self.chart_live = live;
    }

    #[must_use]
    pub fn drawable_chart(&self) -> Option<&ChartTable> {
        self.chart.as_ref().filter(|t| t.drawable(self.chart_live))
    }

    pub fn write_chart_fields(&mut self) {
        for (slot, which) in [
            (field::SELECTED_STAGEFILE, ChartImage::Stage),
            (field::SELECTED_BANNER, ChartImage::Banner),
        ] {
            let v = self.chart.is_some_and(|t| t.present(which));
            if let Some(f) = self.fields.get_mut(usize::from(slot)) {
                *f = i32::from(v);
            }
        }
    }

    pub(crate) fn update(&mut self, view: &SelectionView, labels: &SelectionLabels, center: usize) {
        let cursor = view.cursor.and_then(|c| view.rows.get(c));
        let mut fields = fields(view, cursor);
        let from = usize::from(field::SETTINGS);
        if let (Some(to), Some(kept)) =
            (fields.get_mut(from..), self.fields.get(from..field::COUNT))
        {
            to.copy_from_slice(kept);
        }
        if let Some(to) = self.fields.get_mut(..field::COUNT) {
            to.copy_from_slice(&fields);
        }
        self.strings_from(view, labels, cursor);
        let at = view.cursor;
        for (i, (bind, s)) in self
            .rows
            .iter_mut()
            .zip(self.row_strings.iter_mut())
            .enumerate()
        {
            let row = at
                .and_then(|c| (c + i).checked_sub(center))
                .and_then(|r| view.rows.get(r));
            *bind = row.map_or_else(RowBind::default, |r| RowBind::of(r, view.list_revision));
            s.clear();
            if let Some(row) = row {
                row_text(row, labels, s);
            }
        }
        self.position = view.position;
        self.ex_rate = view
            .selected
            .as_ref()
            .and_then(|c| match (c.score, c.max_ex) {
                (RowScore::Best { ex, .. }, Some(max)) => Ratio::new(u64::from(ex), max),
                _ => None,
            });
        let selected = view.selected.as_ref();
        let play = selected.and_then(|c| c.best).map(|b| b.play);
        let counts = play.map(|p| judgments(&p.tally));
        for (i, rate) in self.judge_rates.iter_mut().enumerate() {
            *rate = play.zip(counts).and_then(|(p, counts)| {
                let count = counts.get(i).copied().unwrap_or(0);
                Ratio::new(u64::from(count), u64::from(p.notes))
            });
        }
        self.combo_rate = selected.and_then(|c| {
            let s = c.summary?;
            let combo = c.best.map_or(0, |b| b.max_combo);
            Ratio::new(u64::from(combo), u64::from(s.taps) + u64::from(s.longs))
        });
    }

    fn strings_from(
        &mut self,
        view: &SelectionView,
        labels: &SelectionLabels,
        cursor: Option<&RowView>,
    ) {
        let s = &mut self.strings;
        for f in [
            &mut s.title,
            &mut s.subtitle,
            &mut s.artist,
            &mut s.subartist,
            &mut s.genre,
            &mut s.query,
            &mut s.place,
        ] {
            f.clear();
        }
        match (cursor.map(|r| r.kind), view.selected.as_ref()) {
            (Some(RowKind::Chart), Some(c)) => {
                let ChartLabels {
                    title,
                    subtitle,
                    artist,
                    subartist,
                    genre,
                    ..
                } = &c.labels;
                push(&mut s.title, title);
                push(&mut s.subtitle, subtitle);
                push(&mut s.artist, artist);
                push(&mut s.subartist, subartist);
                push(&mut s.genre, genre);
            }
            (Some(RowKind::Folder { .. }), _) => {
                push(&mut s.title, cursor.map_or("", |r| r.title.as_str()));
            }
            (Some(RowKind::All { .. }), _) => push(&mut s.title, &labels.all_charts),
            _ => {}
        }
        push(&mut s.query, &view.query);
        let t = &mut s.targets;
        for (to, from) in std::iter::once((&mut t.chosen, &labels.targets.chosen))
            .chain(t.before.iter_mut().zip(&labels.targets.before))
            .chain(t.after.iter_mut().zip(&labels.targets.after))
        {
            to.clear();
            push(to, crate::widget::text::target_name(from));
        }
        match &view.place {
            SelectionPlace::Top => {}
            SelectionPlace::Folder(names) => {
                for name in names {
                    push(&mut s.place, name);
                    push(&mut s.place, " > ");
                }
            }
            SelectionPlace::All => {
                push(&mut s.place, &labels.all_charts);
                push(&mut s.place, " > ");
            }
            SelectionPlace::Results => {
                push(&mut s.place, &labels.search_results);
                push(&mut s.place, " > ");
            }
        }
    }

    pub(crate) fn settings(&mut self, s: &SelectionSettings) {
        let mut set = |slot: u16, v: i32| {
            if let Some(f) = self.fields.get_mut(usize::from(slot)) {
                *f = v;
            }
        };
        set(
            field::SETTINGS_DISPLAY_OFFSET,
            s.display_offset_ms.clamp(-VALUE_MAX, VALUE_MAX),
        );
        set(
            field::SETTINGS_VOLUME_SYSTEM,
            s.system_volume.number.clamp(0, 100),
        );
        let (floating, duration, green, fix) = match s.speed {
            SpeedView::Classic => (0, 0, 0, 0),
            SpeedView::Floating { reference, green } => {
                let g = i32::try_from(green).unwrap_or(VALUE_MAX).min(VALUE_MAX);
                let ms = value(u64::from(green) * 5 / 3);
                let fix = match reference {
                    SpeedReference::Start => 1,
                    SpeedReference::Maximum => 2,
                    SpeedReference::Main => 3,
                    SpeedReference::Minimum => 4,
                };
                (1, ms, g, fix)
            }
        };
        set(field::SETTINGS_FLOATING, floating);
        set(field::SETTINGS_DURATION, duration);
        set(field::SETTINGS_GREEN, green);
        set(field::SETTINGS_FIX_HISPEED, fix);
        set(
            field::SETTINGS_ORDER,
            match s.order {
                SelectionOrder::Title => 0,
                SelectionOrder::Artist => 1,
                SelectionOrder::Level => 4,
                SelectionOrder::Modified => -1,
            },
        );
        set(
            field::SETTINGS_GAUGE,
            s.gauge.map_or(-1, GaugeLook::schema_value),
        );
        let [sudden, lift, hidden] = s.covers_on;
        set(field::SETTINGS_SUDDEN, i32::from(sudden));
        set(field::SETTINGS_LIFT, i32::from(lift));
        set(field::SETTINGS_HIDDEN, i32::from(hidden));
        set(field::SETTINGS_GAUGE_SHIFT, s.gauge_shift.schema_value());
        set(
            field::SETTINGS_GAUGE_SHIFT_FLOOR,
            s.gauge_shift_floor.schema_value(),
        );
        set(
            field::SETTINGS_JUDGE_ALGORITHM,
            match s.assignment {
                Some(rules::Assignment::ComboPriority) => 0,
                Some(rules::Assignment::NearestTiesEarlier) => 1,
                None => -1,
            },
        );
        set(
            field::SETTINGS_VOLUME_KEY,
            s.key_volume.number.clamp(0, 100),
        );
        set(
            field::SETTINGS_VOLUME_BACKGROUND,
            s.background_volume.number.clamp(0, 100),
        );
        set(field::SETTINGS_BGA, i32::from(s.bga.index.min(2)));
        set(field::SETTINGS_BGA_SHOWN, i32::from(s.bga.shown));
        set(
            field::SETTINGS_LANE_OPTION,
            i32::from(s.lane_option).min(crate::LANE_OPTION_MAX),
        );
        let bits = s.assist.bits();
        for (slot, bit) in (field::ASSIST_EXPAND_JUDGE..=field::ASSIST_NO_MINE).zip(0..) {
            set(slot, i32::from((bits >> bit) & 1));
        }
        self.system_volume = Some(s.system_volume.ratio);
        self.key_volume = Some(s.key_volume.ratio);
        self.background_volume = Some(s.background_volume.ratio);
    }

    pub(crate) fn fill(
        &mut self,
        now: TimeUs,
        timers: &SelectionTimers,
        app: &AppReadouts,
        whens: &[crate::expr::Program],
    ) -> Result<(), BuildError> {
        let app = app_fields(app).ok_or(BuildError::InvalidReadouts)?;
        let at = usize::from(field::APP_FPS);
        if let Some(to) = self.fields.get_mut(at..at + app.len()) {
            to.copy_from_slice(&app);
        }
        let [p1, p2, p3] = timers.panels;
        for (start, at) in self
            .starts
            .iter_mut()
            .zip([timers.screen, timers.change, p1, p2, p3])
        {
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

fn bpm_raster(def: &BpmGraphDef, graphs: &ChartGraphs, cols: u32, rows: u32) -> BpmRaster {
    match (&graphs.rows, graphs.main) {
        (Some(data), Some(Some(main))) => def.prepare(
            &BpmInput {
                rows: data,
                main,
                length_ms: i64::from(graphs.length_ms),
            },
            cols,
            rows,
        ),
        _ => BpmRaster::default(),
    }
}

pub(crate) fn push(out: &mut String, src: &str) {
    let room = (MAX_TEXT_BYTES * 2).saturating_sub(out.len());
    let mut end = src.len().min(room);
    while !src.is_char_boundary(end) {
        end -= 1;
    }
    out.push_str(src.get(..end).unwrap_or_default());
}

fn row_text(row: &RowView, labels: &SelectionLabels, out: &mut String) {
    match RowStyle::of(row.kind) {
        Some(RowStyle::Chart) => {
            push(out, &row.title);
            if !row.subtitle.is_empty() {
                push(out, " ");
                push(out, &row.subtitle);
            }
        }
        Some(RowStyle::Folder) => push(out, &row.title),
        Some(RowStyle::All) => push(out, &labels.all_charts),
        None => {}
    }
}

pub(crate) fn value(v: u64) -> i32 {
    i32::try_from(v).map_or(VALUE_MAX, |v| v.min(VALUE_MAX))
}

fn bpm(t: Tempo) -> i32 {
    value(u64::try_from(t.units() / Tempo::UNITS_PER_BPM).unwrap_or(u64::MAX))
}

const RANK_LOW: [u128; 8] = [0, 6, 9, 12, 15, 18, 21, 24];

pub(crate) fn rank(ex: u64, max: u64) -> i32 {
    let (ex, max) = (u128::from(ex), u128::from(max));
    let k = RANK_LOW
        .iter()
        .rposition(|&low| 27 * ex >= low * max)
        .unwrap_or(0);
    i32::try_from(k).unwrap_or(0)
}

pub(crate) fn next_rank(ex: u64, max: u64) -> u64 {
    let (e, m) = (u128::from(ex), u128::from(max));
    let next = RANK_LOW
        .iter()
        .skip(1)
        .find(|&&low| 27 * e < low * m)
        .map_or(m.saturating_sub(e), |&low| {
            (low * m).div_ceil(27).saturating_sub(e)
        });
    u64::try_from(next).unwrap_or(u64::MAX)
}

pub(crate) fn player_fields(t: &crate::PlayerTotals) -> [i32; 12] {
    let secs = t.play_us / 1_000_000;
    let [perfect, great, good, bad, poor] = t.counts;
    let notes = perfect
        .saturating_add(great)
        .saturating_add(good)
        .saturating_add(bad);
    [
        secs / 3_600,
        secs / 60 % 60,
        secs % 60,
        t.plays,
        t.clears,
        t.plays.saturating_sub(t.clears),
        perfect,
        great,
        good,
        bad,
        poor,
        notes,
    ]
    .map(value)
}

const fn judgments(t: &eval::Tally) -> [u32; 5] {
    let c = &t.counts;
    [c.perfect, c.great, c.good, c.bad, c.poor]
}

fn fields(view: &SelectionView, cursor: Option<&RowView>) -> [i32; field::COUNT] {
    let mut f = [0; field::COUNT];
    let mut set = |slot: u16, v: i32| {
        if let Some(s) = f.get_mut(usize::from(slot)) {
            *s = v;
        }
    };
    match cursor.map(|r| r.kind) {
        Some(RowKind::Chart) => set(field::CURSOR_CHART, 1),
        Some(RowKind::Folder { charts }) => {
            set(field::CURSOR_FOLDER, 1);
            set(field::CURSOR_CHARTS, value(u64::from(charts)));
        }
        Some(RowKind::All { charts }) => {
            set(field::CURSOR_ALL, 1);
            set(field::CURSOR_CHARTS, value(u64::from(charts)));
        }
        Some(RowKind::Heading) | None => {}
    }
    for (slot, v) in (field::PLAYER_TIME_H..).zip(player_fields(&view.totals)) {
        set(slot, v);
    }
    set(
        field::LN_MODE,
        match view.ln_mode {
            LnMode::Ln => 0,
            LnMode::Cn => 1,
            LnMode::Hcn => 2,
        },
    );
    let Some(c) = view.selected.as_ref() else {
        return f;
    };
    match c.score {
        RowScore::Unplayed => {}
        RowScore::NoBest { plays, .. } => {
            set(field::SELECTED_PLAYED, 1);
            set(field::SELECTED_PLAYS, value(plays));
        }
        RowScore::Best { plays, ex, bp, .. } => {
            set(field::SELECTED_PLAYED, 1);
            set(field::SELECTED_PLAYS, value(plays));
            set(field::SELECTED_BEST, 1);
            set(field::SELECTED_EX, value(u64::from(ex)));
            set(field::SELECTED_BP, value(u64::from(bp)));
        }
    }
    if let RowScore::NoBest { plays, .. } | RowScore::Best { plays, .. } = c.score {
        set(field::SELECTED_CLEARS, value(c.clears));
        set(field::SELECTED_FAILS, value(plays.saturating_sub(c.clears)));
    }
    if let Some(b) = c.best {
        set(field::SELECTED_MAX_COMBO, value(u64::from(b.max_combo)));
        let p = &b.play;
        let t = &p.tally;
        set(field::SELECTED_POINT, value(p.point()));
        let [perfect, great, good, bad, poor] = judgments(t).map(u64::from);
        let empty = u64::from(t.empty_poor);
        let counts = [
            perfect,
            great,
            good,
            bad,
            poor,
            empty,
            u64::from(t.fast()),
            u64::from(t.slow()),
            u64::from(t.early.perfect),
            u64::from(t.late.perfect),
            u64::from(t.early.great),
            u64::from(t.late.great),
            u64::from(t.early.good),
            u64::from(t.late.good),
            u64::from(t.early.bad),
            u64::from(t.late.bad),
            u64::from(t.early.poor),
            u64::from(t.late.poor),
            u64::from(t.empty_poor_early),
            u64::from(t.empty_poor_late),
            bad + poor,
            poor + empty,
            bad + poor + empty,
        ];
        for (slot, v) in (field::SELECTED_COUNT_PERFECT..).zip(counts) {
            set(slot, value(v));
        }
        let notes = u64::from(p.notes);
        if notes > 0 {
            set(field::SELECTED_PLAY_NOTES_VALID, 1);
        }
        for (slot, n) in (field::SELECTED_RATE_PERFECT..).zip([perfect, great, good, bad, poor]) {
            if let Some(rate) = (n * 100).checked_div(notes) {
                set(slot, value(rate));
            }
        }
    }
    let lamp = LampKey::of(c.score).index();
    set(field::SELECTED_LAMP, i32::try_from(lamp).unwrap_or(0));
    if let Some(max) = c.max_ex {
        set(field::SELECTED_MAX_EX_VALID, 1);
        set(field::SELECTED_MAX_EX, value(max));
        if let RowScore::Best { ex, .. } = c.score
            && max > 0
        {
            let (e, m) = (u128::from(ex), u128::from(max));
            set(field::SELECTED_RATE_VALID, 1);
            set(
                field::SELECTED_RATE_PERCENT,
                value(u64::try_from(100 * e / m).unwrap_or(u64::MAX)),
            );
            set(
                field::SELECTED_RATE_HUNDREDTHS,
                i32::try_from(10_000 * e / m % 100).unwrap_or(0),
            );
            set(field::SELECTED_RANK, rank(u64::from(ex), max));
            set(
                field::SELECTED_NEXT_RANK,
                value(next_rank(u64::from(ex), max)),
            );
        }
    }
    if let Some(s) = c.summary {
        set(field::SELECTED_SUMMARY, 1);
        set(
            field::SELECTED_NOTES,
            value(u64::from(s.taps) + u64::from(s.longs)),
        );
        set(field::SELECTED_BPM_MAX, bpm(s.tempo_max));
        set(field::SELECTED_BPM_MIN, bpm(s.tempo_min));
        set(
            field::SELECTED_BPM_CHANGE,
            i32::from(s.tempo_min != s.tempo_max),
        );
        let secs = u64::try_from(s.length.0.max(0) / 1_000_000).unwrap_or(0);
        set(field::SELECTED_LENGTH_MIN, value(secs / 60));
        set(
            field::SELECTED_LENGTH_SEC,
            i32::try_from(secs % 60).unwrap_or(0),
        );
    }
    set(
        field::SELECTED_LEVEL,
        c.labels.level_value.clamp(-VALUE_MAX, VALUE_MAX),
    );
    set(field::SELECTED_BGA, i32::from(c.bga));
    set(field::SELECTED_TEXT, i32::from(c.text));
    set(field::SELECTED_STOP, i32::from(c.stop));
    for (slot, held) in (field::SELECTED_REPLAY_1..).zip(c.replays) {
        set(slot, i32::from(held));
    }
    if let Some(i) = c.info {
        set(field::SELECTED_INFO_VALID, 1);
        for (slot, (v, max)) in (field::SELECTED_KEY_TAPS..).zip([
            (i.key_taps, VALUE_MAX),
            (i.key_longs, VALUE_MAX),
            (i.scratch_taps, VALUE_MAX),
            (i.scratch_longs, VALUE_MAX),
            (i.density_peak, VALUE_MAX),
            (i.density_end, VALUE_MAX),
            (i.density_end_hundredths, 99),
            (i.density_average, VALUE_MAX),
            (i.density_average_hundredths, 99),
            (i.total, VALUE_MAX),
        ]) {
            set(slot, v.clamp(0, max));
        }
        if let Some(bpm) = i.main_bpm {
            set(field::SELECTED_MAIN_BPM, bpm.clamp(0, VALUE_MAX));
            set(field::SELECTED_MAIN_BPM_VALID, 1);
        }
    }
    if let Some(k) = c
        .judge_class
        .filter(|&k| i32::from(k) <= crate::JUDGE_CLASS_MAX)
    {
        set(field::SELECTED_JUDGE_CLASS, i32::from(k));
        set(field::SELECTED_JUDGE_CLASS_VALID, 1);
    }
    f
}

#[cfg(test)]
mod tests {
    use super::{next_rank, rank};

    #[test]
    fn every_rank_threshold_is_exact() {
        for (k, low) in [6_u64, 9, 12, 15, 18, 21, 24].into_iter().enumerate() {
            let k = i32::try_from(k).unwrap() + 1;
            assert_eq!(rank(2 * low, 54), k, "at {low}/27");
            assert_eq!(rank(2 * low - 1, 54), k - 1, "below {low}/27");
        }
        assert_eq!(rank(81, 54), 7);
    }

    #[test]
    fn ranks_and_the_next_rank_are_exact() {
        let max = 54;
        assert_eq!(rank(0, max), 0);
        assert_eq!(rank(11, max), 0);
        assert_eq!(rank(12, max), 1);
        assert_eq!(rank(47, max), 6);
        assert_eq!(rank(48, max), 7);
        assert_eq!(rank(54, max), 7);
        assert_eq!(next_rank(11, max), 1);
        assert_eq!(next_rank(12, max), 6);
        assert_eq!(next_rank(49, max), 5);
        for (ex, max, next) in [
            (0, 54, 12),
            (5, 54, 7),
            (6, 54, 6),
            (48, 54, 6),
            (54, 54, 0),
            (55, 54, 0),
            (0, 27, 6),
            (2, 27, 4),
            (0, 5, 2),
            (0, 10, 3),
            (1, 10, 2),
            (0, 4, 1),
            (0, 0, 0),
        ] {
            assert_eq!(next_rank(ex, max), next, "ex {ex} of {max}");
        }
    }

    #[test]
    fn the_next_rank_is_the_smallest_gain_that_raises_it() {
        for max in 1..=300 {
            for ex in 0..=max {
                let (n, r) = (next_rank(ex, max), rank(ex, max));
                if r == 7 {
                    assert_eq!(n, max - ex, "ex {ex} of {max}");
                } else {
                    assert!(n > 0, "ex {ex} of {max}");
                    assert!(rank(ex + n, max) > r, "ex {ex} of {max}");
                    assert_eq!(rank(ex + n - 1, max), r, "ex {ex} of {max}");
                }
            }
        }
    }
}
