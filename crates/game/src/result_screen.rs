use std::collections::VecDeque;
use std::sync::Arc;
use std::time::{Duration, Instant};

use bms_model::{Chart, TimeUs};
use eval::{Evaluation, Tally};
use replay::PlayRecord;
use replay::verify::Coverage;
use rules::{GaugeValue, RulePreset};
use rules_toml::PresetFileError;

use crate::bests::{BestCompare, BestKey, BestLookup, BestView, PlayerTotals};
use crate::presets::Shelf;
use crate::result_figures::{ResultBasis, ResultFigures};
use crate::result_graphs::{Axis, ResultGraphs, listed};
use crate::results::{ReEvaluate, ReEvaluationError, ResultContext};
use crate::session::PlayReport;

pub const RESULT_CACHE: usize = 32;

pub const SHOWN_GAUGES: usize = 6;

pub const NOTICES: usize = 2;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum EntryId {
    BuiltIn(String),
    UserFile(String),
    AsPlayed([u8; 32]),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ViewEntry {
    pub id: EntryId,
    pub name: String,
    pub chosen: bool,
    pub preset: Option<Arc<RulePreset>>,
    pub hash: Option<[u8; 32]>,
    pub error: Option<PresetFileError>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GaugeEnd {
    pub gauge: u16,
    pub value: GaugeValue,
    pub cleared: bool,
    pub failed_at: Option<TimeUs>,
    pub started_at_default: bool,
}

pub const SUMMARY_BYTES: usize = size_of::<ArcBlock>();

#[expect(dead_code, reason = "measured for its size only")]
struct ArcBlock {
    strong: usize,
    weak: usize,
    value: ResultGraphs,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ViewSummary {
    pub tally: Tally,
    pub gauges: [Option<GaugeEnd>; SHOWN_GAUGES],
    pub more_gauges: u16,
    pub coverage: Coverage,
    pub as_played: bool,
    pub graphs: Arc<ResultGraphs>,
    pub figures: ResultFigures,
    pub best: Option<BestCompare>,
}

impl ViewSummary {
    #[must_use]
    #[expect(clippy::too_many_arguments, reason = "each a part of the view")]
    pub fn of(
        e: &Evaluation,
        chart: &Chart,
        preset: &RulePreset,
        basis: ResultBasis,
        axis: Axis,
        coverage: Coverage,
        as_played: bool,
        defaults: &[bool],
        displayed: Option<&str>,
    ) -> Self {
        let count = e.gauges.len().min(preset.gauges.len());
        let emphasized = (count > 0).then(|| {
            displayed
                .and_then(|id| preset.gauges.iter().take(count).position(|g| g.id == id))
                .unwrap_or(0)
        });
        let (list, n) = listed(count, emphasized);
        let list = list.get(..n).unwrap_or_default();
        let mut gauges = [None; SHOWN_GAUGES];
        for (slot, &i) in gauges.iter_mut().zip(list) {
            *slot = e.gauges.get(i).map(|g| GaugeEnd {
                gauge: u16::try_from(i).unwrap_or(u16::MAX),
                value: g.value,
                cleared: g.cleared,
                failed_at: g.failed_at,
                started_at_default: defaults.get(i).copied().unwrap_or(false),
            });
        }
        let graphs = ResultGraphs::of(
            e,
            chart,
            &preset.gauges,
            list,
            emphasized,
            axis,
            basis.timeline,
            coverage,
        );
        Self {
            tally: e.tally,
            gauges,
            more_gauges: u16::try_from(e.gauges.len().saturating_sub(n)).unwrap_or(u16::MAX),
            coverage,
            as_played,
            graphs: Arc::new(graphs),
            figures: ResultFigures::of(e, chart, preset, basis.notes, emphasized)
                .assisted(basis.assisted),
            best: None,
        }
    }

    fn slot_of(&self, preset: &RulePreset, id: &str) -> Option<usize> {
        self.graphs.traces.iter().position(|t| {
            t.as_ref()
                .and_then(|t| preset.gauges.get(usize::from(t.gauge)))
                .is_some_and(|g| g.id == id)
        })
    }

    fn emphasize(&mut self, slot: usize) -> bool {
        let to = u8::try_from(slot).ok();
        if self.graphs.emphasized == to {
            return false;
        }
        let Some(end) = self.gauges.get(slot).copied().flatten() else {
            return false;
        };
        Arc::make_mut(&mut self.graphs).emphasized = to;
        self.figures.gauge_permille = crate::result_figures::permille(end.value);
        true
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ViewStatus<'a> {
    NothingRecorded,
    CannotLoad(&'a PresetFileError),
    OverBudget { needed: usize, budget: usize },
    Failed(&'a ReEvaluationError),
    Ready(&'a ViewSummary),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Notice {
    Reloaded(String),
    NextPlayUsesIt(String),
    Removed(String),
    Failed(PresetFileError),
    ListingFailed(PresetFileError),
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Landed {
    Nothing,
    CannotLoad,
    OverBudget { needed: usize, budget: usize },
    Hash([u8; 32]),
}

#[derive(Clone, Debug)]
struct Cached {
    hash: [u8; 32],
    summary: Result<ViewSummary, ReEvaluationError>,
    used: u64,
}

#[derive(Clone, Debug)]
pub struct ResultScreen {
    entries: Vec<ViewEntry>,
    cursor: usize,
    revision: u64,
    listing_error: Option<PresetFileError>,
    played: [u8; 32],
    own: Option<Result<ViewSummary, ReEvaluationError>>,
    axis: Option<Axis>,
    displayed: Option<String>,
    chosen: Option<String>,
    basis: ResultBasis,
    cache: Vec<Cached>,
    uses: u64,
    landed: Landed,
    notices: VecDeque<Notice>,
    budget: usize,
    evaluations: u64,
    last_evaluation: Option<Duration>,
    totals: Option<Option<PlayerTotals>>,
}

impl ResultScreen {
    #[must_use]
    pub fn new(report: &PlayReport, shelf: &Shelf, chart: &Chart, budget: usize) -> Self {
        let played = report
            .record
            .as_ref()
            .map_or_else(|| replay::preset_hash(&report.preset), |r| r.preset.sha256);
        let displayed = report
            .preset
            .gauges
            .get(report.displayed_gauge.0)
            .map(|g| g.id.clone());
        let section = report
            .record
            .as_ref()
            .and_then(|r| r.play_type.practice())
            .map(|p| (p.start, p.end));
        let origin = section.map_or(TimeUs(0), |(start, _)| start);
        let ln_mode = report.record.as_ref().map_or_else(
            || chart.ln_mode_in_effect(bms_model::LnMode::Ln),
            |r| r.ln_mode,
        );
        let basis = ResultBasis {
            assisted: report.assisted,
            ..ResultBasis::of(chart, ln_mode, section, report.seeded)
        };
        let axis = report
            .result
            .as_ref()
            .and_then(|s| s.evaluation.as_ref().ok())
            .map(|e| Axis {
                origin,
                end: e.final_deadline,
            });
        let own = report
            .record
            .as_ref()
            .zip(report.result.as_ref())
            .map(|(rec, s)| {
                let coverage = if rec.status.end == replay::EndStatus::EndedMidway {
                    Coverage::EndedMidway(rec.status.finalized)
                } else {
                    Coverage::Recorded
                };
                s.evaluation
                    .as_ref()
                    .map(|e| {
                        let axis = Axis {
                            origin,
                            end: e.final_deadline,
                        };
                        ViewSummary::of(
                            e,
                            chart,
                            &report.preset,
                            basis,
                            axis,
                            coverage,
                            true,
                            &[],
                            displayed.as_deref(),
                        )
                    })
                    .map_err(Clone::clone)
            });
        let mut screen = Self {
            entries: Vec::new(),
            cursor: 0,
            revision: shelf.revision(),
            listing_error: shelf.listing_error().cloned(),
            played,
            own,
            axis,
            displayed,
            chosen: None,
            basis,
            cache: Vec::new(),
            uses: 0,
            landed: Landed::Nothing,
            notices: VecDeque::new(),
            budget,
            evaluations: 0,
            last_evaluation: None,
            totals: None,
        };
        screen.entries = screen.snapshot(report, shelf);
        if let Some(e) = shelf.listing_error() {
            screen.notify(Notice::ListingFailed(e.clone()));
        }
        screen.cursor = screen.played_entry();
        screen.land(report, chart);
        screen
    }

    #[must_use]
    pub fn entries(&self) -> &[ViewEntry] {
        &self.entries
    }

    #[must_use]
    pub const fn cursor(&self) -> usize {
        self.cursor
    }

    #[must_use]
    pub const fn played(&self) -> [u8; 32] {
        self.played
    }

    #[must_use]
    pub fn own_cleared(&self) -> Option<bool> {
        match &self.own {
            Some(Ok(own)) => Some(own.figures.cleared),
            _ => None,
        }
    }

    #[must_use]
    pub fn viewed(&self) -> Option<&ViewEntry> {
        self.entries.get(self.cursor)
    }

    #[must_use]
    pub fn status(&self) -> ViewStatus<'_> {
        match &self.landed {
            Landed::Nothing => ViewStatus::NothingRecorded,
            Landed::CannotLoad => self
                .viewed()
                .and_then(|e| e.error.as_ref())
                .map_or(ViewStatus::NothingRecorded, ViewStatus::CannotLoad),
            &Landed::OverBudget { needed, budget } => ViewStatus::OverBudget { needed, budget },
            Landed::Hash(h) => {
                let summary = if *h == self.played {
                    self.own.as_ref()
                } else {
                    self.cache.iter().find(|c| c.hash == *h).map(|c| &c.summary)
                };
                match summary {
                    Some(Ok(s)) => ViewStatus::Ready(s),
                    Some(Err(e)) => ViewStatus::Failed(e),
                    None => ViewStatus::NothingRecorded,
                }
            }
        }
    }

    #[must_use]
    pub fn file_error(&self) -> Option<&PresetFileError> {
        self.viewed()
            .filter(|e| e.preset.is_some())
            .and_then(|e| e.error.as_ref())
    }

    pub fn notices(&self) -> impl Iterator<Item = &Notice> {
        self.notices.iter()
    }

    #[must_use]
    pub const fn evaluations(&self) -> u64 {
        self.evaluations
    }

    #[must_use]
    pub const fn last_evaluation(&self) -> Option<Duration> {
        self.last_evaluation
    }

    #[must_use]
    pub const fn axis(&self) -> Option<Axis> {
        self.axis
    }

    #[must_use]
    pub fn cached(&self) -> usize {
        self.cache.len()
    }

    pub fn step(&mut self, by: isize, report: &PlayReport, chart: &Chart) -> bool {
        let n = self.entries.len();
        if n <= 1 {
            return false;
        }
        let shift = by.rem_euclid(isize::try_from(n).unwrap_or(isize::MAX));
        self.cursor = (self.cursor + shift.unsigned_abs()) % n;
        self.land(report, chart);
        true
    }

    pub fn step_gauge(&mut self) -> bool {
        let Some(preset) = self.viewed().and_then(|e| e.preset.clone()) else {
            return false;
        };
        let ViewStatus::Ready(summary) = self.status() else {
            return false;
        };
        let traces = &summary.graphs.traces;
        let n = traces.iter().take_while(|t| t.is_some()).count();
        if n < 2 {
            return false;
        }
        let at = summary.graphs.emphasized.map_or(0, usize::from);
        let next = traces
            .get((at + 1) % n)
            .copied()
            .flatten()
            .and_then(|t| preset.gauges.get(usize::from(t.gauge)));
        let Some(rule) = next else {
            return false;
        };
        self.chosen = Some(rule.id.clone());
        self.emphasize_viewed()
    }

    fn emphasize_viewed(&mut self) -> bool {
        let Some(preset) = self.viewed().and_then(|e| e.preset.clone()) else {
            return false;
        };
        let ids = [self.chosen.clone(), self.displayed.clone()];
        let Some(summary) = self.viewed_summary_mut() else {
            return false;
        };
        let slot = ids
            .iter()
            .flatten()
            .find_map(|id| summary.slot_of(&preset, id))
            .or_else(|| {
                summary
                    .graphs
                    .traces
                    .iter()
                    .position(|t| t.is_some_and(|t| t.gauge == 0))
            });
        slot.is_some_and(|s| summary.emphasize(s))
    }

    fn viewed_summary_mut(&mut self) -> Option<&mut ViewSummary> {
        let Landed::Hash(hash) = self.landed else {
            return None;
        };
        let summary = if hash == self.played {
            self.own.as_mut()
        } else {
            self.cache
                .iter_mut()
                .find(|c| c.hash == hash)
                .map(|c| &mut c.summary)
        };
        summary.and_then(|s| s.as_mut().ok())
    }

    pub fn sync(&mut self, report: &PlayReport, shelf: &Shelf, chart: &Chart) -> bool {
        if shelf.revision() == self.revision {
            return false;
        }
        self.revision = shelf.revision();
        let new = self.snapshot(report, shelf);
        let old = std::mem::replace(&mut self.entries, new);
        let viewed = old.get(self.cursor).map(|e| e.id.clone());
        match (shelf.listing_error(), self.listing_error.take()) {
            (Some(e), before) if before.as_ref() != Some(e) => {
                self.notify(Notice::ListingFailed(e.clone()));
            }
            (None, Some(_)) => self
                .notices
                .retain(|n| !matches!(n, Notice::ListingFailed(_))),
            _ => {}
        }
        self.listing_error = shelf.listing_error().cloned();
        let mut found = Vec::new();
        for new in &self.entries {
            let Some(before) = old.iter().find(|o| o.id == new.id) else {
                found.extend(new.error.clone().map(Notice::Failed));
                continue;
            };
            let reloaded = new.hash.is_some() && new.hash != before.hash;
            if reloaded && (new.chosen || viewed.as_ref() == Some(&new.id)) {
                found.push(Notice::Reloaded(new.name.clone()));
            }
            if reloaded && new.chosen {
                found.push(Notice::NextPlayUsesIt(new.name.clone()));
            }
            match (&new.error, &before.error) {
                (Some(e), b) if b.as_ref() != Some(e) => found.push(Notice::Failed(e.clone())),
                (None, Some(b)) => self
                    .notices
                    .retain(|n| !matches!(n, Notice::Failed(f) if f.path == b.path)),
                _ => {}
            }
        }
        for notice in found {
            self.notify(notice);
        }
        let at = viewed.and_then(|id| self.entries.iter().position(|e| e.id == id));
        self.cursor = match at {
            Some(i) => i,
            None => {
                if let Some(o) = old.get(self.cursor)
                    && !matches!(o.id, EntryId::AsPlayed(_))
                {
                    self.notify(Notice::Removed(o.name.clone()));
                }
                self.played_entry()
            }
        };
        self.land(report, chart);
        true
    }

    #[must_use]
    pub const fn basis(&self) -> ResultBasis {
        self.basis
    }

    pub fn read_totals(&mut self, read: &mut dyn FnMut() -> Option<PlayerTotals>) {
        if self.totals.is_none() {
            self.totals = Some(read());
        }
    }

    #[must_use]
    pub const fn totals(&self) -> Option<Option<PlayerTotals>> {
        self.totals
    }

    pub fn compare_best(
        &mut self,
        report: &PlayReport,
        lookup: &mut dyn FnMut(&BestKey, &RulePreset) -> BestLookup,
    ) {
        let (Landed::Hash(hash), Some(record)) = (&self.landed, &report.record) else {
            return;
        };
        let hash = *hash;
        let Some(preset) = self.viewed().and_then(|e| e.preset.clone()) else {
            return;
        };
        let random = self.basis.random;
        let own = hash == self.played;
        let summary = if own {
            self.own.as_mut()
        } else {
            self.cache
                .iter_mut()
                .find(|c| c.hash == hash)
                .map(|c| &mut c.summary)
        };
        let Some(Ok(summary)) = summary else {
            return;
        };
        if summary.best.is_some() {
            return;
        }
        let before = match &report.best {
            _ if self.basis.sectioned => BestLookup::Unavailable,
            Some(BestView::Counted { previous, .. }) if own => {
                BestLookup::previous(previous.as_ref())
            }
            _ => lookup(
                &BestKey {
                    chart_sha256: record.chart.identity.sha256,
                    preset_sha256: hash,
                    ln_mode: record.ln_mode,
                },
                &preset,
            ),
        };
        summary.best = Some(BestCompare::of(
            &before,
            &summary.tally,
            &summary.figures,
            random,
        ));
    }

    fn notify(&mut self, notice: Notice) {
        if self.notices.len() == NOTICES {
            self.notices.pop_front();
        }
        self.notices.push_back(notice);
    }

    fn played_entry(&self) -> usize {
        self.entries
            .iter()
            .position(|e| e.hash == Some(self.played))
            .unwrap_or(0)
    }

    fn snapshot(&self, report: &PlayReport, shelf: &Shelf) -> Vec<ViewEntry> {
        let mut entries: Vec<ViewEntry> = shelf
            .entries()
            .into_iter()
            .map(|e| ViewEntry {
                id: if e.built_in {
                    EntryId::BuiltIn(e.name.to_owned())
                } else {
                    EntryId::UserFile(e.name.to_owned())
                },
                name: e.name.to_owned(),
                chosen: e.chosen,
                hash: e.preset.map(replay::preset_hash),
                preset: e.preset.map(|p| Arc::new(p.clone())),
                error: e.error.cloned(),
            })
            .collect();
        if !entries.iter().any(|e| e.hash == Some(self.played)) {
            let at = entries
                .iter()
                .position(|e| e.name == report.preset.id)
                .unwrap_or(entries.len());
            entries.insert(
                at,
                ViewEntry {
                    id: EntryId::AsPlayed(self.played),
                    name: report.preset.id.clone(),
                    chosen: false,
                    preset: Some(Arc::new(report.preset.clone())),
                    hash: Some(self.played),
                    error: None,
                },
            );
        }
        entries
    }

    fn land(&mut self, report: &PlayReport, chart: &Chart) {
        self.resolve(report, chart);
        self.emphasize_viewed();
    }

    fn resolve(&mut self, report: &PlayReport, chart: &Chart) {
        let Some(record) = &report.record else {
            self.landed = Landed::Nothing;
            return;
        };
        let Some(entry) = self.entries.get(self.cursor) else {
            self.landed = Landed::Nothing;
            return;
        };
        let (Some(preset), Some(hash)) = (entry.preset.clone(), entry.hash) else {
            self.landed = Landed::CannotLoad;
            return;
        };
        self.landed = Landed::Hash(hash);
        if hash == self.played {
            return;
        }
        self.uses += 1;
        if let Some(c) = self.cache.iter_mut().find(|c| c.hash == hash) {
            c.used = self.uses;
            return;
        }
        if let Some(needed) = what_if_bytes(chart, &preset, record)
            && needed > self.budget
        {
            self.landed = Landed::OverBudget {
                needed,
                budget: self.budget,
            };
            return;
        }
        if self.cache.len() >= RESULT_CACHE
            && let Some(lru) = self
                .cache
                .iter()
                .enumerate()
                .min_by_key(|(_, c)| c.used)
                .map(|(i, _)| i)
        {
            self.cache.swap_remove(lru);
        }
        let began = Instant::now();
        let evaluated = ReEvaluate::under(
            &ResultContext {
                record,
                chart,
                preset: &report.preset,
                live: &report.live,
                tally: &report.tally,
            },
            &preset,
        );
        self.last_evaluation = Some(began.elapsed());
        self.evaluations += 1;
        let summary = evaluated.map(|r| {
            let axis = *self.axis.get_or_insert(Axis {
                origin: record.play_type.practice().map_or(TimeUs(0), |p| p.start),
                end: r.evaluation.final_deadline,
            });
            ViewSummary::of(
                &r.evaluation,
                chart,
                &preset,
                self.basis,
                axis,
                r.coverage,
                r.as_played,
                &r.started_at_default,
                self.displayed.as_deref(),
            )
        });
        self.cache.push(Cached {
            hash,
            summary,
            used: self.uses,
        });
    }
}

#[must_use]
pub fn what_if_bytes(chart: &Chart, preset: &RulePreset, record: &PlayRecord) -> Option<usize> {
    replay::verify::batch_bytes(record, chart, preset)
        .ok()
        .map(|b| b.saturating_add(SUMMARY_BYTES))
}
