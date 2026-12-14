use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use bms_model::{TimeSource, TimeUs};
use game::{
    AppRig, Chain, LoadRefusal, Loaded, Loading, Pick, PracticeInput, PracticeScreen, Refused,
    ResultScreen, SessionError,
};

#[cfg(feature = "dev-tools")]
use crate::controls::Controls;
use crate::end_screen::{LoadTimes, preset_error_text, shelf_error_text, view_log};
use crate::loading_state::LoadInput;
use crate::loading_text::{ChosenChart, LoadingText, Stage};
use crate::log_file;
use crate::play::{PlayerRig, ready_score, since};
use crate::render_side::{LoadingSink, RenderLink, RenderMsg, ScreenError, SkinState};
use crate::result_input::{Owner, Pad, ResultInput};
use crate::select::{Acted, Arrived, ListQuery, MenuInput, MenuKey, MenuQueue, SelectScreen};
#[cfg(feature = "dev-tools")]
use crate::{dev::SelectStep, dev::scenario::InputRef, input_side::Mode};

#[cfg(feature = "dev-tools")]
type Feed = (input::AutoplayInput, usize, Vec<eval::ControlId>);
use crate::selection_skin::SkinFeed;
use crate::shelf::{Polled, Shelf, file_name};
use crate::ui_text::{Label, Message};
use crate::window::ImeSwitch;

pub(crate) struct Looks<'r> {
    controls: &'r crate::controls::Controls,
    failures: &'r crate::failures::Failures,
}

impl Looks<'_> {
    pub(crate) fn terminal(&self) -> Option<crate::page_jobs::Terminal> {
        (self.controls.quitting() || self.failures.any()).then_some(crate::page_jobs::Terminal)
    }
}

macro_rules! looks {
    ($rig:ident) => {
        crate::selection::Looks {
            controls: $rig.controls,
            failures: &$rig.failures,
        }
    };
}
pub(crate) use looks;

#[cfg(feature = "dev-tools")]
const PICK_BATCH: usize = crate::select::QUEUED_KEYS / 2;

#[cfg(feature = "dev-tools")]
const QUERY_BATCH: usize = crate::select::QUEUED_KEYS / 2;

#[cfg(test)]
#[derive(Debug, Default)]
pub struct Decodes {
    pub begun: Mutex<Vec<(bms_model::Speed, usize)>>,
    pub decodes: Mutex<Vec<(bms_model::Speed, usize, usize)>>,
    pub ended: std::sync::atomic::AtomicUsize,
    pub analysis: Mutex<Option<usize>>,
    pub hook: Option<Hook>,
    pub at_file: Option<FileHook>,
    pub refuse_meter: std::sync::atomic::AtomicBool,
    pub no_digest: std::sync::atomic::AtomicBool,
}

#[cfg(test)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Probe {
    Decode(bms_model::Speed),
    Wait(game::coord::JobKind),
    BeforeMeasure,
    Analysis,
    Screen,
    Barrier,
    Joined,
}

#[cfg(test)]
#[derive(Clone)]
pub struct Hook(pub Arc<HookFn>);

#[cfg(test)]
#[derive(Clone)]
pub struct FileHook(pub Arc<dyn Fn(usize) + Send + Sync>);

#[cfg(test)]
impl std::fmt::Debug for FileHook {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("FileHook")
    }
}

#[cfg(test)]
pub type HookFn = dyn Fn(Probe, &crate::controls::Controls, &dyn Fn() -> bool) + Send + Sync;

#[cfg(test)]
impl std::fmt::Debug for Hook {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Hook")
    }
}

#[cfg(test)]
fn probe(
    decodes: Option<&Decodes>,
    at: Probe,
    controls: &crate::controls::Controls,
    stop: &dyn Fn() -> bool,
) {
    if let Some(Hook(hook)) = decodes.and_then(|d| d.hook.as_ref()) {
        hook(at, controls, stop);
    }
}

#[cfg(test)]
#[derive(Clone, Copy, Default)]
pub struct DecodeProbe<'a> {
    pub load: Option<(&'a Decodes, &'a crate::controls::Controls)>,
    pub at_file: Option<&'a (dyn Fn(usize) + Sync)>,
}

struct PermitWidth<'a, 'c> {
    ctx: &'a game::coord::Ctx<'c>,
    leases: game::coord::WorkerLeases<'a>,
    held: Mutex<Vec<(usize, game::coord::WorkerLease)>>,
    cancel: &'a (dyn Fn() -> bool + Sync),
    #[cfg(test)]
    at_file: Option<&'a (dyn Fn(usize) + Sync)>,
}

impl audio::Width for PermitWidth<'_, '_> {
    fn at_file(&self, worker: usize) -> bool {
        #[cfg(test)]
        if let Some(at_file) = self.at_file {
            at_file(worker);
        }
        if worker == 0 {
            !self.ctx.checkpoint() && !(self.cancel)()
        } else {
            self.ctx.wanted() == game::coord::Class::Foreground
        }
    }

    fn start(&self, worker: usize, cap: usize) -> bool {
        if self.ctx.class() != Some(game::coord::Class::Foreground) {
            return false;
        }
        let mut held = self.held.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(lease) = self.leases.reserve(self.ctx, cap, held.len()) else {
            return false;
        };
        held.push((worker, lease));
        true
    }

    fn retire(&self, worker: usize) {
        let mut held = self.held.lock().unwrap_or_else(PoisonError::into_inner);
        let lease = held
            .iter()
            .position(|(w, _)| *w == worker)
            .map(|i| held.swap_remove(i).1);
        drop(held);
        if let Some(lease) = lease {
            lease.retire();
        }
    }
}

pub(crate) fn stamp_sound(file: &std::fs::File) -> Option<audio::FileStamp> {
    audio::FileStamp::of(file).map(|stamp| audio::FileStamp {
        identity: crate::chart_images::file_identity(file).map(|id| id.0),
        ..stamp
    })
}

pub(crate) fn decode_on_permits(
    ctx: &game::coord::Ctx<'_>,
    coord: &game::coord::Coordinator,
    (chart, reuse, keyed): (&bms_model::Chart, &audio::Reuse, Option<&std::path::Path>),
    progress: &(dyn Fn(usize, usize) + Sync),
    cancel: &(dyn Fn() -> bool + Sync),
    #[cfg(test)] hooks: DecodeProbe<'_>,
) -> Result<audio::SoundBank, audio::BankError> {
    #[cfg(test)]
    let (rate, speed) = (reuse.rate(), reuse.speed());
    #[cfg(test)]
    if let Some((d, controls)) = hooks.load {
        d.begun
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push((speed, coord.held(game::coord::Class::Foreground)));
        probe(Some(d), Probe::Decode(speed), controls, &|| ctx.cancelled());
        if d.no_digest.load(std::sync::atomic::Ordering::SeqCst) {
            d.ended.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            return Ok(audio::SoundBank::from_sounds(rate, Vec::new()));
        }
    }
    let width = PermitWidth {
        ctx,
        leases: game::coord::WorkerLeases::new(coord),
        held: Mutex::new(Vec::new()),
        cancel,
        #[cfg(test)]
        at_file: hooks.at_file,
    };
    let limits = audio::BankLimits::default();
    let bank = audio::load_bank_reusing(chart, &limits, reuse, progress, cancel, &width).and_then(
        |bank| match keyed {
            None => Ok(bank),
            Some(path) => match crate::loudness::chart_sounds(
                path,
                chart,
                &bank,
                limits.max_file_bytes,
                cancel,
            ) {
                Ok(Some(digest)) => Ok(bank.with_chart_sounds(digest)),
                Ok(None) => Ok(bank),
                Err(crate::loudness::Cancelled) => Err(audio::BankError::Cancelled),
            },
        },
    );
    #[cfg(test)]
    if let Some((d, _)) = hooks.load {
        if let Ok(bank) = &bank {
            let left = width
                .held
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .len();
            d.decodes
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push((speed, bank.stats().decode_threads, left));
        }
        d.ended.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }
    bank
}

struct JobHost<'a, 'c> {
    controls: &'a crate::controls::Controls,
    #[cfg(test)]
    coord: &'a game::coord::Coordinator,
    ctx: &'a game::coord::Ctx<'c>,
    #[cfg(test)]
    decodes: Option<&'a Decodes>,
}

impl crate::loudness::Host for JobHost<'_, '_> {
    fn at_normal(&mut self) -> anyhow::Result<(bms_model::Chart, Arc<audio::SoundBank>)> {
        anyhow::bail!("a load measures its 1× bank only")
    }

    fn measuring(&mut self, _name: &str) {}

    fn cancelled(&mut self) -> bool {
        #[cfg(test)]
        if let Some(d) = self.decodes {
            let mut first = d.analysis.lock().unwrap_or_else(PoisonError::into_inner);
            if first.is_none() {
                *first = Some(self.coord.held(game::coord::Class::Foreground));
                drop(first);
                let ctx = self.ctx;
                probe(Some(d), Probe::Analysis, self.controls, &|| ctx.cancelled());
            }
        }
        #[cfg(feature = "dev-tools")]
        crate::dev::press_due(self.controls, crate::dev::LoadPhase::Measuring);
        self.ctx.cancelled() || cancelled(self.controls)
    }
}

pub struct Selection {
    pub shelf: Shelf,
    pub screen: SelectScreen,
    pub menu: Arc<MenuQueue>,
    pub pointer: crate::pointer::PointerPass,
    pub dropped_pointer: u64,
    pub preset_refusal: bool,
    pub ime: Option<ImeSwitch>,
    pub rate: u32,
    pub chosen_at: TimeUs,
    pub loading: Option<LoadingText>,
    pub chosen_difficulty: Option<(std::path::PathBuf, u8)>,
    pub practicing: bool,
    pub practice_speed: bms_model::Speed,
    pub decision: Option<(crate::menu_screen::MenuPage, String)>,
    pub entered_at: TimeUs,
    pub dirty: bool,
    pub search_pending: bool,
    pub preset_steps: std::collections::VecDeque<game::PresetStep>,
    pub covers_turned: [bool; 3],
    pub panel_edits: Vec<game::PanelEdit>,
    pub panel_cover: game::CoverKind,
    pub panel_view: Option<crate::select::PanelView>,
    pub volumes_set: [Option<u32>; 3],
    #[cfg(feature = "dev-tools")]
    pub act_origin: crate::dev::present_shot::VolumeOrigin,
    pub cues: crate::select::SelectCues,
    pub feed: SkinFeed,
    #[cfg(feature = "dev-tools")]
    pub script: Option<crate::dev::SelectScript>,
    pub coord: game::coord::Coordinator,
    pub spawner: game::coord::Spawner,
    pub page: crate::page_jobs::PageJobs,
    pub rest: CursorRest,
    pub graphs: crate::preview_graphs::GraphCache,
    pub replays: crate::replay_cache::ReplayCache,
    pub prefetch: EntryPrefetch,
    #[cfg(test)]
    pub decodes: Option<Arc<Decodes>>,
    #[cfg(test)]
    pub after_bank: Option<Arc<dyn Fn() + Send + Sync>>,
    #[cfg(test)]
    pub unload_fault: Option<game::AudioLoadError>,
    #[cfg(feature = "dev-tools")]
    pub witness: Arc<crate::bank_witness::BankWitness>,
}

pub(crate) const REST: TimeUs = TimeUs(150_000);

#[derive(Debug, Default)]
pub struct EntryPrefetch {
    made: u64,
    sent: Option<(
        u64,
        u64,
        skin_model::SelectionView,
        skin_model::SelectionLabels,
    )>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RestedChart {
    path: std::path::PathBuf,
    names: library::ChartNames,
}

#[derive(Debug, Default)]
pub struct CursorRest {
    chart: Option<RestedChart>,
    since: TimeUs,
    asked: bool,
    list_revision: u64,
}

impl CursorRest {
    fn rearm(&mut self, now: TimeUs) {
        self.asked = false;
        self.since = TimeUs(now.0.saturating_sub(REST.0));
    }
}

#[derive(Clone, Copy)]
pub(crate) struct CursorImages<'a> {
    pub worker: &'a crate::chart_images::ChartImageWorker,
    pub drawn: bool,
}

impl Selection {
    fn cursor_chart(&self, drawn: bool) -> Option<(&std::path::Path, &library::ChartNames)> {
        if !drawn {
            return None;
        }
        let entry = self.screen.selected()?;
        Some((&entry.path, entry.images.as_ref()?))
    }

    fn track_cursor(&mut self, images: CursorImages<'_>, now: TimeUs) {
        let chart = self.cursor_chart(images.drawn);
        let same = self
            .rest
            .chart
            .as_ref()
            .map(|c| (c.path.as_path(), &c.names))
            == chart;
        if !same {
            let chart = chart.map(|(path, names)| RestedChart {
                path: path.to_owned(),
                names: names.clone(),
            });
            let row = chart.as_ref().map(|c| crate::chart_images::CursorId {
                dir: crate::chart_images::folder(&c.path),
                names: [c.names.stagefile.clone(), c.names.banner.clone()],
            });
            images.worker.cursor_changed(&self.coord, row);
            self.rest = CursorRest {
                chart,
                since: now,
                asked: false,
                list_revision: self.rest.list_revision,
            };
        }
    }

    fn rest_request(
        &mut self,
        images: CursorImages<'_>,
        now: TimeUs,
    ) -> Option<crate::chart_images::CursorRequest> {
        if self.rest.asked {
            return None;
        }
        let chart = self.rest.chart.as_ref()?;
        if now.0.saturating_sub(self.rest.since.0) < REST.0 {
            return None;
        }
        let dir = crate::chart_images::folder(&chart.path);
        let names = [chart.names.stagefile.clone(), chart.names.banner.clone()];
        let neighbours = self.neighbours(&dir, &names);
        self.rest.asked = true;
        #[cfg(feature = "dev-tools")]
        crate::dev::loop_probe::mark("cur:rest", 0);
        Some(
            images
                .worker
                .cursor_request(dir, names, neighbours, &self.coord),
        )
    }

    fn neighbours(
        &self,
        dir: &std::path::Path,
        names: &[library::Name; 2],
    ) -> Vec<crate::chart_images::CursorId> {
        let mut ids: Vec<crate::chart_images::CursorId> = Vec::new();
        for entry in self.screen.charts_near(crate::chart_images::FILL_REACH) {
            let Some(n) = entry.images.as_ref() else {
                continue;
            };
            let id = crate::chart_images::CursorId {
                dir: crate::chart_images::folder(&entry.path),
                names: [n.stagefile.clone(), n.banner.clone()],
            };
            let own = id.dir == dir && id.names == *names;
            let none = id.names.iter().all(|n| *n == library::Name::None);
            if !own && !none && !ids.contains(&id) {
                ids.push(id);
            }
        }
        ids
    }

    fn rest_due(&self) -> Option<TimeUs> {
        (self.rest.chart.is_some() && !self.rest.asked)
            .then(|| TimeUs(self.rest.since.0.saturating_add(REST.0)))
    }

    fn rest_entered(&mut self, images: CursorImages<'_>, now: TimeUs) {
        images.worker.cursor_changed(&self.coord, None);
        images.worker.entered();
        self.rest = CursorRest {
            chart: None,
            since: now,
            asked: false,
            list_revision: self.rest.list_revision,
        };
    }
}

impl Selection {
    fn read_list(&mut self) -> Result<(), library::LibraryError> {
        let limit = crate::select::LIMIT + 1;
        loop {
            match self.screen.list_query() {
                ListQuery::Search(search) => {
                    let found = self.shelf.search(&search)?;
                    self.screen.set_entries(found);
                    return Ok(());
                }
                ListQuery::Top {
                    one_root,
                    sort,
                    counts,
                } => {
                    if counts {
                        let counts = self.shelf.listed_md5s()?;
                        self.screen.set_counts(counts);
                    }
                    let roots = self.shelf.top()?;
                    let charts = roots.iter().map(|r| r.charts).sum();
                    let level = match roots.as_slice() {
                        [root] if one_root => self.shelf.level(&root.key, sort, limit)?,
                        _ => library::Level {
                            folders: roots,
                            ..library::Level::default()
                        },
                    };
                    self.screen.set_top(level, charts);
                    return Ok(());
                }
                ListQuery::Level { key, sort } => {
                    let level = self.shelf.level(&key, sort, limit)?;
                    let arrived = self.screen.set_level(level);
                    if self.arrived(arrived) {
                        return Ok(());
                    }
                }
                ListQuery::Table => {
                    let counts = self.shelf.listed_md5s()?;
                    self.screen.set_counts(counts);
                    let arrived = self.screen.set_table();
                    if self.arrived(arrived) {
                        return Ok(());
                    }
                }
                ListQuery::TableLevel { md5s, sort } => {
                    let level = self.shelf.charts_by_md5(md5s, sort, limit)?;
                    let arrived = self.screen.set_table_level(level);
                    if self.arrived(arrived) {
                        return Ok(());
                    }
                }
            }
        }
    }

    fn arrived(&mut self, arrived: Arrived) -> bool {
        match arrived {
            Arrived::Listed => true,
            Arrived::Climbed => false,
            Arrived::Unentered { path } => {
                log::info!("select: {} lists no chart, not entered", path.join(" > "));
                self.notice(Label::EmptyPlace.text().to_owned());
                false
            }
        }
    }

    fn refresh(&mut self) {
        self.search_pending = false;
        self.feed.list_revision = self.feed.list_revision.saturating_add(1);
        self.graphs.refreshed();
        match self.read_list() {
            Ok(()) => {}
            Err(e) => {
                let line = format!("library: {}", Chain(&e));
                eprintln!("{line}");
                log::warn!("{line}");
            }
        }
        if self.screen.take_entered() {
            // Source: SF-012
            self.cues.add(audio::SystemKind::FolderOpen, 1);
        }
        self.refresh_bests();
        self.dirty = true;
    }

    fn take_scan(&mut self, now: Instant) {
        match self.shelf.poll(now) {
            Polled::NothingNew => {}
            Polled::PassEndedUnchanged => self.dirty = true,
            Polled::ListChanged => self.refresh(),
        }
    }

    fn step_ln_mode(&mut self) {
        self.panel_edits
            .push(game::PanelEdit::LnMode(game::PanelStep::Next));
    }

    fn refresh_bests(&mut self) {
        match self.shelf.totals() {
            Ok(t) => self
                .screen
                .set_totals(crate::bests::view_totals(crate::bests::game_totals(&t))),
            Err(e) => {
                let line = format!("library: the totals cannot be read: {}", Chain(&e));
                eprintln!("{line}");
                log::warn!("{line}");
            }
        }
        self.dirty = true;
        let Some(preset) = self.screen.bests_preset() else {
            return;
        };
        let hash = replay::preset_hash(preset);
        for ln_mode in bms_model::LnMode::ALL {
            match self.shelf.bests(&hash, ln_mode) {
                Ok(bests) => self.screen.set_bests(ln_mode, bests),
                Err(e) => {
                    let line = format!("library: the bests cannot be read: {}", Chain(&e));
                    eprintln!("{line}");
                    log::warn!("{line}");
                }
            }
        }
        self.dirty = true;
    }

    fn act(&mut self, input: MenuInput) -> Option<Pick> {
        match self.screen.input_cued(input, &mut self.cues) {
            Acted::Nothing => None,
            Acted::Changed => {
                self.dirty = true;
                None
            }
            Acted::Search => {
                self.search_pending = true;
                self.dirty = true;
                None
            }
            Acted::Focus(on) => {
                self.pointer.search_box = None;
                if let Some(ime) = &self.ime {
                    ime.set(on);
                }
                self.dirty = true;
                None
            }
            Acted::Choose(path) => {
                self.preset_refusal = false;
                Some(Pick::Play(path))
            }
            Acted::Practice(path) => {
                self.preset_refusal = false;
                Some(Pick::Practice(path))
            }
            Acted::Replay { path, sha256, slot } => {
                self.preset_refusal = false;
                match self.replays.read(&sha256, slot) {
                    Ok(playback) => Some(Pick::Replay(path, Arc::new(playback))),
                    Err(e) => {
                        let line = format!(
                            "select: replay slot {} of {} refused: {}",
                            slot.number(),
                            path.display(),
                            Chain(&e)
                        );
                        eprintln!("{line}");
                        log::warn!("{line}");
                        self.notice(format!(
                            "REPLAY SLOT {} REFUSED: {}",
                            slot.number(),
                            crate::end_screen::slot_error_text(&e)
                        ));
                        self.dirty = true;
                        None
                    }
                }
            }
            Acted::LnMode => {
                self.step_ln_mode();
                None
            }
            Acted::Preset(step) => {
                self.preset_steps.push_back(step);
                // Source: SF-012
                self.cues.add(audio::SystemKind::OptionChange, 1);
                None
            }
        }
    }

    fn drain_at(
        &mut self,
        pad: &mut Pad,
        level: Option<&input::PanelLevel>,
        now: TimeUs,
    ) -> Option<Pick> {
        while let Some((event, panel, stamp, at)) = pad.pop_stamped() {
            self.menu.push_stamped(
                MenuInput::Pad { event, panel },
                Some(crate::select::Observed { stamp, at }),
            );
        }
        pad.report_dropped("select");
        if let Some(pick) = self.pass(level, now) {
            return Some(pick);
        }
        if self.search_pending {
            self.refresh();
        }
        let dropped = self.menu.take_dropped();
        if dropped > 0 {
            let line = format!("select: {dropped} keys dropped, the window's queue was full");
            eprintln!("{line}");
            log::warn!("{line}");
        }
        let refused = self.pointer.shared.dropped();
        if refused > self.dropped_pointer {
            let line = format!(
                "select: {} pointer presses or notches refused, the window's queue was full",
                refused - self.dropped_pointer
            );
            eprintln!("{line}");
            log::warn!("{line}");
            self.dropped_pointer = refused;
        }
        None
    }

    fn pass(&mut self, level: Option<&input::PanelLevel>, now: TimeUs) -> Option<Pick> {
        if self.pointer.take() == crate::pointer::Taken::Waiting {
            return None;
        }
        while let Some((slot, built)) = self.pointer.next_answer() {
            if let Some(pick) = self.dispatch_pointer(slot, built, level, now) {
                return Some(pick);
            }
        }
        let mut taken = 0;
        while taken < crate::select::MENU_PASS {
            if self.menu.front_is_pointer() {
                let menu = &self.menu;
                let mut left = crate::select::MENU_PASS - taken;
                self.pointer.flight = self.pointer.shared.submit(self.feed.lifetime, || {
                    while left > 0 && menu.front_is_pointer() {
                        left -= 1;
                        match menu.pop_observed() {
                            Some(Some((input, _))) => {
                                return crate::pointer::PointerRequest::of(&input);
                            }
                            Some(None) => {}
                            None => return None,
                        }
                    }
                    None
                });
                taken = crate::select::MENU_PASS - left;
                if self.pointer.flight.is_some() {
                    return None;
                }
                continue;
            }
            let Some(entry) = self.menu.pop_observed() else {
                break;
            };
            taken += 1;
            let Some((input, _)) = entry else {
                continue;
            };
            let shown = self.shown_panel();
            let control = match &input {
                MenuInput::Key(key) => shown.zip(crate::select::key_panel_control(*key)),
                MenuInput::Pad { event, panel } => panel
                    .filter(|_| !self.screen.searching())
                    .map(|p| (p, crate::select::panel_control(*event))),
                _ => None,
            };
            let input = match control {
                Some((panel, control)) => match game::panel_edit(panel, control) {
                    Some(game::PanelEdit::Order) => MenuInput::Key(MenuKey::Order),
                    Some(edit) => {
                        self.panel_edits.push(edit);
                        continue;
                    }
                    None => continue,
                },
                None => input,
            };
            let acts = match input {
                MenuInput::Key(key) => crate::select::acts_under_panel(key, shown),
                MenuInput::Pad { .. } => shown.is_none(),
                MenuInput::Text(_) | MenuInput::Preedit(_) => true,
                MenuInput::Pointer { .. } | MenuInput::Wheel { .. } => false,
            };
            if !acts {
                continue;
            }
            let pick = self.take_reading(input, level, now);
            #[cfg(test)]
            self.dispatched(crate::pointer::Dispatched::Input);
            if pick.is_some() {
                return pick;
            }
        }
        if let Some(drag) = self.pointer.shared.take_drag(self.menu.presses_taken()) {
            self.refresh_pending();
            let facts = self.pointer_facts();
            let act = crate::pointer::resolve_drag(&drag, &facts);
            #[cfg(feature = "dev-tools")]
            {
                self.act_origin = crate::dev::present_shot::VolumeOrigin::Drag;
            }
            let pick = self.pointer_act(act, level, now);
            #[cfg(feature = "dev-tools")]
            {
                self.act_origin = crate::dev::present_shot::VolumeOrigin::Other;
            }
            #[cfg(test)]
            self.dispatched(crate::pointer::Dispatched::Drag(act));
            return pick;
        }
        None
    }

    #[cfg(test)]
    fn dispatched(&mut self, what: crate::pointer::Dispatched) {
        let cursor = self.screen.cursor();
        if let Some(log) = &mut self.pointer.log {
            log.push((what, cursor));
        }
    }

    fn pointer_facts(&self) -> crate::pointer::Facts {
        let held = self.shown_panel();
        crate::pointer::Facts {
            lifetime: self.feed.lifetime,
            word: self.pointer.shared.word(),
            list_revision: self.feed.list_revision,
            count: self.screen.selectable(),
            cursor: self.screen.cursor(),
            searching: self.screen.searching(),
            search_box: self.pointer.search_box,
            composing: self.screen.composing(),
            panel: held.is_some(),
        }
    }

    fn refresh_pending(&mut self) {
        if self.search_pending {
            self.refresh();
        }
    }

    fn dispatch_pointer(
        &mut self,
        slot: crate::pointer::PointerSlot,
        built: Option<crate::pointer::Built>,
        level: Option<&input::PanelLevel>,
        now: TimeUs,
    ) -> Option<Pick> {
        self.refresh_pending();
        let facts = self.pointer_facts();
        let screen = &self.screen;
        let press = skin_model::PressHit {
            hit: slot.hit,
            inside_search: slot.inside_search,
        };
        let resolved = crate::pointer::resolve(slot.request, press, built, &facts, |i| {
            screen.row_kind_at(i)
        });
        if resolved.unfocus {
            let _ = self.take_reading(MenuInput::Key(MenuKey::Tab), level, now);
        }
        #[cfg(feature = "dev-tools")]
        {
            self.act_origin = match slot.request {
                crate::pointer::PointerRequest::Press { .. } => {
                    crate::dev::present_shot::VolumeOrigin::Press
                }
                crate::pointer::PointerRequest::Wheel { .. } => {
                    crate::dev::present_shot::VolumeOrigin::Other
                }
            };
        }
        let pick = self.pointer_act(resolved.act, level, now);
        #[cfg(feature = "dev-tools")]
        {
            self.act_origin = crate::dev::present_shot::VolumeOrigin::Other;
        }
        if let (
            crate::pointer::PointerAct::Key(MenuKey::Tab),
            Some(skin_model::PointerHit::Search { index }),
        ) = (resolved.act, slot.hit)
            && self.screen.searching()
        {
            self.pointer.search_box = Some(index);
        }
        #[cfg(test)]
        self.dispatched(match slot.request {
            crate::pointer::PointerRequest::Press { .. } => {
                crate::pointer::Dispatched::Press(resolved.act)
            }
            crate::pointer::PointerRequest::Wheel { .. } => {
                crate::pointer::Dispatched::Notch(resolved.act)
            }
        });
        pick
    }

    fn pointer_act(
        &mut self,
        act: crate::pointer::PointerAct,
        level: Option<&input::PanelLevel>,
        now: TimeUs,
    ) -> Option<Pick> {
        let rows = match act {
            crate::pointer::PointerAct::Nothing => return None,
            crate::pointer::PointerAct::Key(key) => {
                return self.take_reading(MenuInput::Key(key), level, now);
            }
            crate::pointer::PointerAct::Cover(kind) => {
                if let Some(turned) = self.covers_turned.get_mut(cover_index(kind)) {
                    *turned = !*turned;
                }
                return None;
            }
            crate::pointer::PointerAct::LnMode => {
                self.step_ln_mode();
                return None;
            }
            crate::pointer::PointerAct::Assist(item) => {
                self.panel_edits.push(game::PanelEdit::Assist(item));
                return None;
            }
            crate::pointer::PointerAct::Panel(edit) => {
                self.panel_edits.push(edit);
                return None;
            }
            crate::pointer::PointerAct::Volume(channel, percent) => {
                #[cfg(feature = "dev-tools")]
                crate::dev::present_shot::volume_reached(channel, percent, self.act_origin);
                if let Some(set) = self.volumes_set.get_mut(channel.index()) {
                    *set = Some(percent);
                }
                return None;
            }
            crate::pointer::PointerAct::MoveTo(index) => {
                if self.screen.move_to(index) {
                    self.dirty = true;
                }
                return None;
            }
            crate::pointer::PointerAct::Rows(rows) => rows,
        };
        let steps = usize::try_from(rows.unsigned_abs()).unwrap_or(usize::MAX);
        // Source: SF-012
        // Source: SF-016
        if let Some(to) = self.screen.ring_to(rows > 0, steps) {
            self.cues
                .add(audio::SystemKind::Scratch, rows.unsigned_abs());
            if self.screen.move_to(to) {
                self.dirty = true;
            }
        }
        None
    }

    #[cfg(test)]
    fn drain(&mut self, pad: &mut Pad) -> Option<Pick> {
        self.drain_at(pad, None, TimeUs(0))
    }

    fn shown_panel(&self) -> Option<usize> {
        self.feed.panel().filter(|_| !self.screen.searching())
    }

    fn take_reading(
        &mut self,
        input: MenuInput,
        level: Option<&input::PanelLevel>,
        now: TimeUs,
    ) -> Option<Pick> {
        let searching = self.screen.searching();
        let pick = self.take(input);
        if self.screen.searching() != searching {
            self.panels(level, now);
        }
        pick
    }

    fn take(&mut self, input: MenuInput) -> Option<Pick> {
        let edit = matches!(
            input,
            MenuInput::Text(_)
                | MenuInput::Preedit(_)
                | MenuInput::Key(
                    MenuKey::Order
                        | MenuKey::OrderBack
                        | MenuKey::Backspace
                        | MenuKey::BackspaceHeld
                )
        );
        if self.search_pending && !edit {
            self.refresh();
        }
        self.act(input)
    }

    fn panels(&mut self, level: Option<&input::PanelLevel>, now: TimeUs) {
        let Some(level) = level else {
            return;
        };
        if self.feed.panels(level.read(), self.screen.searching(), now) {
            self.dirty = true;
        }
        // Source: SF-012
        self.cues.panel(self.shown_panel().is_some());
    }

    fn drain_owned(
        &mut self,
        menus: &mut ResultInput,
        level: Option<&input::PanelLevel>,
        now: TimeUs,
    ) -> Option<Pick> {
        if menus.owner() != Owner::Select {
            return None;
        }
        self.drain_at(&mut menus.pad, level, now)
    }

    pub fn started(&mut self, notices: Vec<String>, window: Option<(usize, usize)>) {
        for notice in notices {
            self.notice(notice);
        }
        self.feed.window = window;
    }

    fn notice(&mut self, text: String) {
        if self.screen.add_notice(text) {
            self.preset_refusal = false;
        }
        self.dirty = true;
    }

    fn notice_shown(&mut self) {
        if self.screen.notice_shown() {
            self.dirty = true;
        }
    }

    fn refused(&mut self, chart: &std::path::Path, text: String, preset: bool) {
        self.screen.select_path(chart);
        self.notice(text);
        self.preset_refusal |= preset;
    }

    fn presets(&mut self, name: String, error: Option<String>, opened: bool) {
        self.screen.set_preset(name, error);
        if opened && self.preset_refusal {
            self.screen.clear_notice();
            self.preset_refusal = false;
        }
        self.dirty = true;
    }

    fn save_error(&mut self, error: Option<&str>, now: bool) {
        if now {
            self.screen.clear_notice();
            self.preset_refusal = false;
        }
        self.screen
            .set_save_error(error.map(|why| Message::SaveFailed { why }.text()));
        self.dirty = true;
    }

    fn admit(
        &mut self,
        chosen: Option<Pick>,
        skin: &mut SkinState,
        render: &RenderLink,
        images: CursorImages<'_>,
        now: TimeUs,
    ) -> Option<Pick> {
        let pick = chosen?;
        let Err(notice) = skin.ready() else {
            return Some(pick);
        };
        let path = pick.chart();
        println!("select: not admitted {}: {notice}", file_name(path));
        self.refused(path, notice, false);
        self.show(render, images, None, now);
        None
    }

    fn show(
        &mut self,
        render: &RenderLink,
        images: CursorImages<'_>,
        status: Option<&str>,
        now: TimeUs,
    ) {
        self.track_cursor(images, now);
        if self.dirty {
            self.dirty = false;
            let shelf = self.shelf.status();
            let mut page = self.screen.page(status.unwrap_or(&shelf));
            let panel = self
                .shown_panel()
                .zip(self.panel_view.as_ref())
                .map(|(panel, view)| (panel, crate::select::panel_lines(panel, view)));
            if let Some((_, lines)) = &panel {
                page = crate::select::with_panel(page, lines.clone());
            }
            #[cfg(feature = "dev-tools")]
            if self.script.is_some()
                && let (Some(line), Some(row)) =
                    (self.screen.cursor_line(), self.screen.cursor_name())
            {
                println!("dev: select cursor: line {line}: {row}");
            }
            #[cfg(feature = "dev-tools")]
            if self.script.is_some()
                && let Some(notice) = page.lines.iter().find(|l| {
                    l.style == crate::menu_screen::LineStyle::Notice && !l.text.is_empty()
                })
            {
                println!("dev: select notice: {}", notice.text);
            }
            #[cfg(feature = "dev-tools")]
            if self.script.is_some() {
                for line in &page.lines {
                    if matches!(
                        line.style,
                        crate::menu_screen::LineStyle::Title | crate::menu_screen::LineStyle::Help
                    ) {
                        println!("dev: select page: {}", line.text);
                    }
                }
            }
            let mut update = self.update_of(page, now);
            update.strip.panel = panel;
            if images.drawn {
                let refreshed = self.feed.list_revision != self.rest.list_revision;
                update.cursor_chart = images.worker.update_chart(refreshed);
                if refreshed
                    && self.rest.asked
                    && let Some(chart) = &self.rest.chart
                {
                    let dir = crate::chart_images::folder(&chart.path);
                    let names = [chart.names.stagefile.clone(), chart.names.banner.clone()];
                    images.worker.refill(self.neighbours(&dir, &names));
                }
            }
            self.rest.list_revision = self.feed.list_revision;
            self.prefetched(&mut update);
            render.show_selection(update);
        }
    }

    pub(crate) fn prefetch_entry(
        &mut self,
        now: TimeUs,
    ) -> Option<(u64, crate::selection_skin::SelectionUpdate)> {
        self.feed.window?;
        let mut entry = self.feed.clone();
        entry.enter(now);
        let feed = std::mem::replace(&mut self.feed, entry);
        let copy = self.screen.clone();
        let screen = std::mem::replace(&mut self.screen, copy);
        let (search_pending, dirty) = (self.search_pending, self.dirty);
        self.refresh();
        let shelf = self.shelf.status();
        let page = self.screen.page(&shelf);
        let update = self.update_of(page, now);
        self.feed = feed;
        self.screen = screen;
        (self.search_pending, self.dirty) = (search_pending, dirty);
        self.prefetch.made = self.prefetch.made.saturating_add(1);
        let id = self.prefetch.made;
        self.prefetch.sent = Some((
            id,
            update.lifetime,
            update.view.clone(),
            update.labels.clone(),
        ));
        Some((id, update))
    }

    #[cfg(all(test, feature = "dev-tools"))]
    pub(crate) fn prefetch_held(&self) -> Option<u64> {
        self.prefetch.sent.as_ref().map(|(id, ..)| *id)
    }

    fn prefetched(&mut self, update: &mut crate::selection_skin::SelectionUpdate) {
        let Some((id, lifetime, view, labels)) = &self.prefetch.sent else {
            return;
        };
        let id = *id;
        if update.lifetime == *lifetime && update.view == *view && update.labels == *labels {
            update.prefetched = Some(id);
            #[cfg(feature = "dev-tools")]
            println!(
                "dev: selection: entry {} revision {} names prepared entry {id}",
                update.lifetime, update.revision
            );
            return;
        }
        #[cfg(feature = "dev-tools")]
        println!(
            "dev: selection: entry {} revision {} names no prepared entry ({id}'s {} differ)",
            update.lifetime,
            update.revision,
            if update.lifetime != *lifetime {
                "lifetime"
            } else if update.view != *view {
                "rows"
            } else {
                "labels"
            }
        );
        self.prefetch.sent = None;
    }

    pub(crate) fn update_of(
        &mut self,
        page: crate::menu_screen::MenuPage,
        now: TimeUs,
    ) -> crate::selection_skin::SelectionUpdate {
        let mut update = self.feed.update(&self.screen, page, now);
        let graphs = self.graphs.sync(self.screen.selected(), &self.shelf);
        let replays = self.replays.sync(self.screen.selected().map(|e| &e.sha256));
        if let Some(selected) = update.view.selected.as_mut() {
            selected.graphs = graphs;
            selected.replays = replays;
        }
        update
    }

    #[cfg(feature = "dev-tools")]
    fn decision_ready_step(
        &mut self,
        render: &RenderLink,
        controls: &Controls,
        pad: Option<&crate::dev::scenario::Pad>,
    ) {
        let Some(script) = &mut self.script else {
            return;
        };
        if script.front() != Some(&SelectStep::DecisionReady) {
            return;
        }
        let selected = self.screen.selected();
        if script
            .origin()
            .is_some_and(|o| o.kind == crate::dev::scenario::StepKind::Pad)
            && (selected.is_none() || !pad.is_some_and(crate::dev::scenario::Pad::choice_waiting))
        {
            script.done();
            return;
        }
        let ready = selected.is_some_and(|e| {
            let l = decision_labels(&e.header);
            render.decision_ready(
                &e.path,
                crate::decision_side::labels_revision(&l),
                &crate::decision_side::decision_strings(&l),
            )
        });
        if !ready {
            if script.expired() {
                script.fail("the decision skin's labels were not ready".to_owned());
                controls.close();
            }
            return;
        }
        #[cfg(all(test, feature = "dev-tools"))]
        render.ready_gate().pass();
        script.skin_decision = script.origin();
        script.done();
    }

    #[cfg(feature = "dev-tools")]
    fn script(
        &mut self,
        controls: &Controls,
        wakes: u64,
        drawn: u64,
        captures: Option<&crate::dev::scenario::Captures>,
        pad: Option<&crate::dev::scenario::Pad>,
    ) -> bool {
        let listed = |screen: &SelectScreen, name: &str| {
            screen
                .entries()
                .iter()
                .position(|e| e.path.file_name().is_some_and(|n| n == name))
        };
        let Some(script) = &mut self.script else {
            return false;
        };
        let mut typed = Vec::new();
        loop {
            script.announce();
            match script.front().cloned() {
                None => return false,
                Some(SelectStep::Pick(name)) => {
                    let Some(at) = listed(&self.screen, &name) else {
                        script.scanning(self.shelf.has_scan());
                        if !script.waiting() {
                            controls.close();
                        }
                        return false;
                    };
                    if move_to(&self.screen, &self.menu, self.screen.chart_row(at)) {
                        return true;
                    }
                }
                Some(SelectStep::Folder(name)) => {
                    let Some(at) = self.screen.folder_row(&name) else {
                        script.scanning(self.shelf.has_scan());
                        if !script.waiting() {
                            controls.close();
                        }
                        return false;
                    };
                    if move_to(&self.screen, &self.menu, at) {
                        return true;
                    }
                    typed.push(MenuInput::Key(MenuKey::Enter));
                }
                Some(SelectStep::AllCharts) => {
                    if move_to(&self.screen, &self.menu, 0) {
                        return true;
                    }
                    typed.push(MenuInput::Key(MenuKey::Enter));
                }
                Some(SelectStep::Up) => typed.push(MenuInput::Key(MenuKey::Escape)),
                Some(SelectStep::Row(name)) => {
                    let row = self.screen.cursor_name();
                    if row.as_deref() != Some(name.as_str()) {
                        script.fail(format!("the cursor is on {row:?}, not on {name}"));
                        controls.close();
                        return false;
                    }
                }
                Some(SelectStep::PickPath(target)) => {
                    script.scanning(self.shelf.has_scan());
                    if script.expired() {
                        let why = format!("{} was not listed", target.path.display());
                        script.fail(why);
                        controls.close();
                        return false;
                    }
                    if type_query(&self.screen, &self.menu, "") {
                        return true;
                    }
                    let paths = self.screen.entries().iter().map(|e| e.path.as_path());
                    let Some(at) =
                        crate::dev::scenario::find(paths, &target, &mut script.identities)
                    else {
                        return false;
                    };
                    if move_to(&self.screen, &self.menu, self.screen.chart_row(at)) {
                        return true;
                    }
                }
                Some(SelectStep::Wait(name)) => {
                    if listed(&self.screen, &name).is_none() {
                        script.scanning(self.shelf.has_scan());
                        if !script.waiting() {
                            controls.close();
                        }
                        return false;
                    }
                }
                Some(SelectStep::Search(text)) => typed.extend([
                    MenuInput::Key(MenuKey::Tab),
                    MenuInput::Text(text),
                    MenuInput::Key(MenuKey::Enter),
                ]),
                Some(SelectStep::Query(text)) => {
                    if script.expired() {
                        script.fail(format!("the search \"{text}\" was not typed"));
                        controls.close();
                        return false;
                    }
                    if type_query(&self.screen, &self.menu, &text) {
                        return true;
                    }
                }
                Some(SelectStep::PickSearched(text)) => {
                    let n = self.screen.entries().len();
                    if self.shelf.passes() == 0 || n == 0 {
                        script.scanning(self.shelf.has_scan());
                        if script.expired() {
                            script.fail(format!("search \"{text}\" listed no chart"));
                            controls.close();
                        }
                        return false;
                    }
                    if n > 1 {
                        script.fail(format!("search \"{text}\" listed {n} charts; give a path"));
                        controls.close();
                        return false;
                    }
                    if move_to(&self.screen, &self.menu, self.screen.chart_row(0)) {
                        return true;
                    }
                }
                Some(SelectStep::Idle(ms)) => {
                    let from = *script.idle_from.get_or_insert(wakes);
                    if !script.slept(ms) {
                        return false;
                    }
                    println!(
                        "dev: the input thread woke {} times in {ms} ms on the select screen",
                        wakes - from
                    );
                }
                Some(SelectStep::Sleep(ms)) => {
                    if !script.slept(ms) {
                        return false;
                    }
                }
                Some(SelectStep::File(path)) => {
                    if !path.exists() {
                        if script.watchdog_expired() {
                            script.fail(format!("{} never appeared", path.display()));
                            controls.close();
                        }
                        return false;
                    }
                }
                Some(SelectStep::Enter) => {
                    if self.feed.panel().is_some() && !self.screen.searching() {
                        if script.expired() {
                            script.fail("an option panel stayed open".to_owned());
                            controls.close();
                        }
                        return false;
                    }
                    script.choices.1 = script.choices.0;
                    typed.push(MenuInput::Key(MenuKey::Enter));
                }
                Some(SelectStep::Pad(step)) => {
                    let Some(pad) = pad else {
                        script.fail("a pad step outside a scenario".to_owned());
                        controls.close();
                        return false;
                    };
                    match script.pad_wait {
                        None => match pad.send(&step) {
                            Ok(Some(target)) => {
                                script.pad_wait = Some((target, false));
                                return false;
                            }
                            Ok(None) => {}
                            Err(why) => {
                                script.fail(why);
                                controls.close();
                                return false;
                            }
                        },
                        Some((target, seen)) => {
                            if pad.fed() < target {
                                if script.watchdog_expired() {
                                    script.fail("the controller's presses were not fed".to_owned());
                                    controls.close();
                                }
                                return false;
                            }
                            if !seen {
                                script.pad_wait = Some((target, true));
                                return false;
                            }
                        }
                    }
                }
                Some(SelectStep::Returns) => {
                    if script.choices.0 <= script.choices.1 {
                        if script.expired() {
                            script.fail("no choice was made".to_owned());
                            controls.close();
                        }
                        return false;
                    }
                }
                Some(SelectStep::PadLeave(_)) => {
                    script.fail("a result command on the select screen".to_owned());
                    controls.close();
                    return false;
                }
                Some(SelectStep::DecisionReady) => return false,
                Some(SelectStep::PrevPreset) => typed.push(MenuInput::Key(MenuKey::PrevPreset)),
                Some(SelectStep::NextPreset) => typed.push(MenuInput::Key(MenuKey::NextPreset)),
                Some(SelectStep::PracticeKey(_)) => {
                    typed.push(MenuInput::Key(MenuKey::Practice));
                }
                Some(
                    SelectStep::PracticeSet(_)
                    | SelectStep::PracticeStart
                    | SelectStep::Rounds(_)
                    | SelectStep::PracticeBack,
                ) => {
                    if let Some(why) = script.refusal() {
                        let chosen = script.last_done().map_or(0, |o| o.index);
                        let why = format!("the chart chosen at step {chosen} was refused: {why}");
                        script.fail(why);
                        controls.close();
                    } else if script.expired() {
                        script.fail("the practice screen did not open".to_owned());
                        controls.close();
                    }
                    return false;
                }
                Some(SelectStep::Capture(k)) => match captures.and_then(|c| c.status(k)) {
                    Some(st)
                        if matches!(
                            st.axis,
                            crate::dev::scenario::Axis::Select(_)
                                | crate::dev::scenario::Axis::SelectMovie(_)
                        ) =>
                    {
                        if st.state == crate::dev::scenario::CaptureState::Unarmed {
                            return false;
                        }
                        if st.hold && !st.ended() {
                            if script.hold_expired()
                                && let Some(c) = captures
                            {
                                expired(script, c.expire(None), controls);
                            }
                            return false;
                        }
                    }
                    _ => {
                        if let Some(c) = captures {
                            c.arm(k);
                        }
                    }
                },
                Some(SelectStep::CloseMeasuring) => script.close_measuring = true,
                Some(SelectStep::QuitMeasuring) => script.quit_measuring = true,
                Some(SelectStep::QuitDecoding) => script.quit_decoding = true,
                Some(SelectStep::SlowLoad(ms)) => script.slow_load.get_or_insert_default().ms = ms,
                Some(SelectStep::QuitLoading) => {
                    script.slow_load.get_or_insert_default().quit = true
                }
                Some(SelectStep::Specializing(at, s)) => crate::dev::specializing(at, s),
                Some(SelectStep::SpecializingAtAudio) => crate::dev::specializing_at_audio(),
                Some(SelectStep::CloseLoading) => {
                    script.slow_load.get_or_insert_default().close = true;
                }
                Some(SelectStep::SlowMeasuring(ms)) => crate::dev::slow_measuring(ms),
                Some(SelectStep::SlowDecoding(ms)) => crate::dev::slow_decoding(ms),
                Some(SelectStep::SlowPreparing(ms)) => crate::dev::slow_preparing(ms),
                Some(SelectStep::SlowSpecializing(ms)) => crate::dev::slow_specializing(ms),
                Some(SelectStep::SlowChartLoad(ms)) => crate::dev::slow_chart_load(ms),
                Some(SelectStep::PressLoading(ms)) => crate::dev::press_loading(ms),
                Some(SelectStep::HoldBackground) => crate::dev::hold_background(),
                Some(SelectStep::HoldPreload(at)) => crate::result_skin::gaps::hold(at),
                Some(SelectStep::ReleasePreload { on_adopt }) => {
                    if on_adopt {
                        crate::result_skin::gaps::release_on_adopt();
                    } else {
                        crate::result_skin::gaps::release();
                    }
                }
                Some(SelectStep::PreloadHeld) => {
                    if crate::result_skin::gaps::held().is_none() {
                        if script.watchdog_expired() {
                            script.fail("the preload pack never held".to_owned());
                            controls.close();
                        }
                        return false;
                    }
                }
                Some(SelectStep::Background(running)) => {
                    let done = if running {
                        crate::dev::background_held()
                    } else {
                        self.shelf.background().1
                    };
                    if !done {
                        if script.watchdog_expired() {
                            let what = if running {
                                "held nothing at its gate"
                            } else {
                                "kept a job"
                            };
                            script.fail(format!("the background measurement {what}"));
                            controls.close();
                        }
                        return false;
                    }
                }
                Some(SelectStep::Play(_)) => {
                    if let Some(why) = script.refusal() {
                        let chosen = script.last_done().map_or(0, |o| o.index);
                        let why = format!("the chart chosen at step {chosen} was refused: {why}");
                        script.fail(why);
                        controls.close();
                    } else if script.expired() {
                        script.fail("no chart was chosen".to_owned());
                        controls.close();
                    }
                    return false;
                }
                Some(SelectStep::Close) => {
                    script.done();
                    controls.close();
                    return false;
                }
                Some(SelectStep::Stay) => {}
                Some(SelectStep::Drawn) => {
                    let from = *script.drawn_from.get_or_insert(drawn);
                    if drawn <= from {
                        if script.expired() {
                            script.fail("the select screen was not drawn".to_owned());
                            controls.close();
                        }
                        return false;
                    }
                }
                Some(
                    step @ (SelectStep::Back
                    | SelectStep::Retry
                    | SelectStep::Next
                    | SelectStep::Prev),
                ) => {
                    script.fail(format!("{step:?} on the select screen"));
                    controls.close();
                    return false;
                }
            }
            script.done();
            if !typed.is_empty() {
                for input in typed {
                    self.menu.push(input);
                }
                return true;
            }
        }
    }

    #[cfg(feature = "dev-tools")]
    fn script_result(
        &mut self,
        controls: &Controls,
        captures: Option<&crate::dev::scenario::Captures>,
        pad: Option<&crate::dev::scenario::Pad>,
        at: ResultAt,
    ) {
        if let Some(script) = &mut self.script {
            script_result(script, controls, &self.menu, captures, pad, at);
        }
    }

    #[cfg(feature = "dev-tools")]
    pub fn script_failure(&self) -> Option<String> {
        self.script
            .as_ref()
            .and_then(|s| s.failure().map(str::to_owned))
    }
}

const fn cover_index(kind: game::CoverKind) -> usize {
    match kind {
        game::CoverKind::Sudden => 0,
        game::CoverKind::Lift => 1,
        game::CoverKind::Hidden => 2,
    }
}

pub(crate) fn refused_before_reveal() -> game::PreparationRefusal {
    game::PreparationRefusal {
        location: None,
        reason: "the loading state was refused before its reveal".to_owned(),
    }
}

fn shelf_shown(
    shelf: Result<&game::Shelf, &game::ShelfError>,
) -> (String, Option<(String, String)>) {
    match shelf {
        Ok(shelf) => (
            shelf.chosen_name().to_owned(),
            shelf
                .chosen_error()
                .or(shelf.listing_error())
                .map(|e| (preset_error_text(e), Chain(e).to_string())),
        ),
        Err(e) => (
            "-".to_owned(),
            Some((shelf_error_text(e), Chain(e).to_string())),
        ),
    }
}

#[cfg(feature = "dev-tools")]
pub fn script_result(
    script: &mut crate::dev::SelectScript,
    controls: &Controls,
    menu: &MenuQueue,
    captures: Option<&crate::dev::scenario::Captures>,
    pad: Option<&crate::dev::scenario::Pad>,
    at: ResultAt,
) {
    if script.left_result {
        if let Some((sent, origin)) = script.leave_sent
            && !at.leaving
            && sent.elapsed() >= script.hold_bound()
        {
            script.leave_sent = None;
            let why = format!(
                "the result did not accept the command within the render bound: sent {} ms \
                 before, the bound {} ms; {}",
                sent.elapsed().as_millis(),
                script.hold_bound().as_millis(),
                gate(at)
            );
            match origin {
                Some(o) => script.fail_at(o, &why),
                None => script.fail(why),
            }
            controls.close();
        }
        return;
    }
    script.announce();
    loop {
        match script.front().cloned() {
            Some(SelectStep::Capture(k)) => match captures.and_then(|c| c.status(k)) {
                Some(st) if st.local => {
                    let (Some(c), Some(id)) = (captures, at.id) else {
                        script.fail("a result capture with no result".to_owned());
                        controls.close();
                        return;
                    };
                    if st.state == crate::dev::scenario::CaptureState::Unarmed {
                        c.arm_result(k, id.seq, at.page, at.view);
                    }
                    if st.hold && !c.status(k).is_some_and(|st| st.ended()) {
                        if script.hold_expired() {
                            expired(script, c.expire(Some(id.seq)), controls);
                        }
                        return;
                    }
                }
                _ => {
                    if let Some(c) = captures {
                        c.arm(k);
                    }
                }
            },
            Some(SelectStep::SlowSpecializing(ms)) => crate::dev::slow_specializing(ms),
            Some(SelectStep::Drawn) => {
                if !at.drawn {
                    if script.hold_expired() {
                        script.fail("the result's page was not drawn".to_owned());
                        controls.close();
                    }
                    return;
                }
            }
            Some(step @ (SelectStep::Next | SelectStep::Prev)) => match script.sent_views {
                None => {
                    if !may_act(script, captures, at, controls, true)
                        || !takes_input(script, at, controls)
                    {
                        return;
                    }
                    script.sent_views = Some(at.views);
                    menu.push(MenuInput::Key(if step == SelectStep::Next {
                        MenuKey::Right
                    } else {
                        MenuKey::Left
                    }));
                    return;
                }
                Some(sent) if at.views > sent && at.drawn => {}
                Some(_) => {
                    if script.hold_expired() {
                        script.fail(
                            "the view the command changed to was not published and drawn within the render bound"
                                .to_owned(),
                        );
                        controls.close();
                    }
                    return;
                }
            },
            Some(step @ (SelectStep::Back | SelectStep::Retry | SelectStep::Close)) => {
                let leaves = step != SelectStep::Close;
                if !may_act(script, captures, at, controls, leaves)
                    || (leaves && !takes_input(script, at, controls))
                {
                    return;
                }
                if leaves {
                    script.leave_sent = Some((Instant::now(), script.origin()));
                }
                script.done();
                script.left_result = true;
                match step {
                    SelectStep::Back => controls.command(game::Command::Quit),
                    SelectStep::Retry => controls.command(game::Command::Retry),
                    _ => controls.close(),
                }
                return;
            }
            Some(SelectStep::PadLeave(retry)) => {
                if !may_act(script, captures, at, controls, true)
                    || !takes_input(script, at, controls)
                {
                    return;
                }
                let key = if retry {
                    crate::dev::scenario::PadControl::Key(5)
                } else {
                    crate::dev::scenario::PadControl::Key(1)
                };
                match pad.map(|p| p.tap(key)) {
                    Some(Ok(_)) => {}
                    Some(Err(why)) => {
                        script.fail(why);
                        controls.close();
                        return;
                    }
                    None => {
                        script.fail("a pad command outside a scenario".to_owned());
                        controls.close();
                        return;
                    }
                }
                script.leave_sent = Some((Instant::now(), script.origin()));
                script.done();
                script.left_result = true;
                return;
            }
            Some(SelectStep::Stay) => {
                let bound = script.hold_bound();
                let expired = script.hold_expired();
                if let Some(why) = stay_failure(at, bound, expired, script.held_for()) {
                    script.fail(why);
                    controls.close();
                }
                return;
            }
            Some(step) => {
                script.fail(format!("{step:?} on a result"));
                controls.close();
                return;
            }
            None => return,
        }
        script.done();
        script.announce();
    }
}

#[cfg(feature = "dev-tools")]
fn stay_failure(at: ResultAt, bound: Duration, expired: bool, waited: Duration) -> Option<String> {
    match (at.drawn, at.scene, expired) {
        _ if at.left => None,
        (false, _, true) => Some("the result was not drawn within the render bound".to_owned()),
        (false, _, false) => None,
        (true, scene, true) => Some(format!(
            "the result did not leave by its scene time within the render bound: {}, {}, \
             waited {} ms of {} ms",
            scene.map_or("no scene time in force".to_owned(), |s| format!(
                "its scene time {} ms",
                s.0 / 1_000
            )),
            if at.leaving {
                "its outro begun"
            } else {
                "no leaving accepted"
            },
            waited.as_millis(),
            bound.as_millis()
        )),
        _ if at.leaving => None,
        (true, None, false) => {
            Some("stay needs a result skin's scene time; none is in force".to_owned())
        }
        (true, Some(scene), false) if Duration::from_micros(scene.0.unsigned_abs()) > bound => {
            Some(format!(
                "stay waits for the result skin's scene time, {} ms, longer than the render bound of {} ms",
                scene.0 / 1_000,
                bound.as_millis()
            ))
        }
        _ => None,
    }
}

#[cfg(feature = "dev-tools")]
fn takes_input(script: &mut crate::dev::SelectScript, at: ResultAt, controls: &Controls) -> bool {
    let waited = match (script.input_since, at.accepts) {
        (None, true) => return true,
        (None, false) => {
            script.input_since = Some(Instant::now());
            Duration::ZERO
        }
        (Some(since), _) => since.elapsed(),
    };
    let bound = script.hold_bound();
    if waited >= bound {
        script.fail(format!(
            "the result did not take input within the render bound: {}; waited {} ms of {} ms",
            gate(at),
            waited.as_millis(),
            bound.as_millis()
        ));
        controls.close();
        return false;
    }
    at.accepts
}

#[cfg(feature = "dev-tools")]
fn gate(at: ResultAt) -> String {
    let ms = |t: TimeUs| t.0 / 1_000;
    match (at.input, at.origin) {
        (Some(input), Some(origin)) => format!(
            "its input time {} ms from its start at {} ms, now {} ms after the start",
            ms(input),
            ms(origin),
            ms(TimeUs(at.now.0.saturating_sub(origin.0)))
        ),
        (Some(input), None) => format!("its input time {} ms, the result not started", ms(input)),
        (None, _) => "no input time in force".to_owned(),
    }
}

#[cfg(feature = "dev-tools")]
fn may_act(
    script: &mut crate::dev::SelectScript,
    captures: Option<&crate::dev::scenario::Captures>,
    at: ResultAt,
    controls: &Controls,
    drawn: bool,
) -> bool {
    if let (Some(c), Some(id)) = (captures, at.id)
        && c.held(Some(id.seq))
    {
        if script.hold_expired() {
            expired(script, c.expire(Some(id.seq)), controls);
        }
        return false;
    }
    !drawn || at.drawn || script.hold_expired()
}

#[cfg(feature = "dev-tools")]
#[derive(Clone, Copy, Debug)]
pub struct ResultAt {
    pub id: Option<crate::measure::ResultId>,
    pub page: u64,
    pub view: Option<u64>,
    pub drawn: bool,
    pub views: u64,
    pub leaving: bool,
    pub left: bool,
    pub scene: Option<TimeUs>,
    pub accepts: bool,
    pub input: Option<TimeUs>,
    pub origin: Option<TimeUs>,
    pub now: TimeUs,
}

#[cfg(feature = "dev-tools")]
pub(crate) fn accepts_input(
    timing: Option<game::ResultTiming>,
    origin: Option<TimeUs>,
    now: TimeUs,
) -> bool {
    match (timing, origin) {
        (None, _) => true,
        (Some(_), None) => false,
        (timing, start) => game::gated(timing, now, start) != game::Outro::Gated,
    }
}

#[cfg(feature = "dev-tools")]
fn expired(
    script: &mut crate::dev::SelectScript,
    settled: crate::dev::scenario::Settled,
    controls: &Controls,
) {
    if settled.failed.is_empty() {
        script.fail("the capture did not resolve within the render bound".to_owned());
    }
    for (o, why) in settled.failed {
        script.fail_at(o, &why);
    }
    controls.close();
}

#[cfg(feature = "dev-tools")]
pub(crate) fn report_captures(
    script: Option<&mut crate::dev::SelectScript>,
    settled: crate::dev::scenario::Settled,
    controls: &Controls,
) {
    for (o, path) in &settled.written {
        println!("dev: scenario: {o}: wrote {}", path.display());
    }
    if settled.failed.is_empty() {
        return;
    }
    if let Some(script) = script {
        for (o, why) in &settled.failed {
            script.fail_at(*o, why);
        }
    }
    controls.close();
}

fn take_launch_input(
    menus: &mut ResultInput,
    render: &RenderLink,
    controls: &crate::controls::Controls,
) -> bool {
    if menus.owner() == Owner::None {
        if render.launch_ended().is_none() {
            return false;
        }
        menus.take_over_at(Owner::Select, || controls.now());
    }
    true
}

fn recover(
    menus: &mut ResultInput,
    owner: Owner,
    input: &crate::input_side::InputLink,
    in_play: &mut bool,
    end_page: &mut Option<crate::render_side::EndPage>,
    shelf: Option<&mut Shelf>,
) {
    *end_page = None;
    menus.take_over(owner);
    *in_play = false;
    input.idle();
    if let Some(shelf) = shelf {
        shelf.release();
    }
}

#[cfg(feature = "dev-tools")]
#[derive(Debug, PartialEq, Eq)]
enum Driven {
    Key(MenuKey),
    Wait,
    Failed,
    Close,
}

#[cfg(feature = "dev-tools")]
fn drive_practice_select(script: &mut crate::dev::SelectScript) -> Driven {
    use crate::dev::SelectStep;
    loop {
        match script.front().cloned() {
            Some(SelectStep::Sleep(ms)) => {
                if !script.slept(ms) {
                    return Driven::Wait;
                }
            }
            Some(SelectStep::HoldPreload(at)) => crate::result_skin::gaps::hold(at),
            Some(SelectStep::ReleasePreload { on_adopt }) => {
                if on_adopt {
                    crate::result_skin::gaps::release_on_adopt();
                } else {
                    crate::result_skin::gaps::release();
                }
            }
            Some(SelectStep::PreloadHeld) => {
                if crate::result_skin::gaps::held().is_none() {
                    if script.watchdog_expired() {
                        script.fail("the preload pack never held".to_owned());
                        return Driven::Failed;
                    }
                    return Driven::Wait;
                }
            }
            Some(SelectStep::PracticeBack) => {
                script.done();
                return Driven::Key(MenuKey::Escape);
            }
            Some(SelectStep::Close) => {
                script.done();
                return Driven::Close;
            }
            _ => return Driven::Wait,
        }
        script.done();
    }
}

#[cfg(feature = "dev-tools")]
fn drive_practice(
    script: &mut crate::dev::SelectScript,
    sc: &mut crate::dev::scenario::State,
) -> Driven {
    let Some(screen) = &sc.practice else {
        return Driven::Wait;
    };
    let fail = |script: &mut crate::dev::SelectScript, why: String| {
        script.fail(why);
        Driven::Failed
    };
    script.announce();
    let key = match script.front().cloned() {
        Some(SelectStep::PracticeSet(goal)) => {
            if goal.to > screen.measures().len() {
                let why = format!(
                    "to {} is past the chart's {} measures",
                    goal.to,
                    screen.measures().len()
                );
                return fail(script, why);
            }
            if (screen.value().0 - goal.value.0) % rules::GaugeValue::PERCENT != 0 {
                let why = format!(
                    "gauge {} is off the page's 1 % steps from {}",
                    crate::practice_page::percent(goal.value),
                    crate::practice_page::percent(screen.value())
                );
                return fail(script, why);
            }
            let distance = distance(screen, &goal);
            if sc.shown && sc.nearest.is_none_or(|n| distance < n) {
                sc.nearest = Some(distance);
                script.progressed();
            }
            if script.expired() {
                return fail(script, format!("the practice page did not reach {goal:?}"));
            }
            match toward(screen, &goal) {
                Some(key) => key,
                None => {
                    script.done();
                    script.announce();
                    if !matches!(script.front(), Some(SelectStep::PracticeStart)) {
                        return Driven::Wait;
                    }
                    start_key(screen)
                }
            }
        }
        Some(SelectStep::PracticeStart) => start_key(screen),
        Some(SelectStep::PracticeBack) => MenuKey::Escape,
        Some(SelectStep::Rounds(_)) => {
            let why = match screen.notice() {
                Some(why) => format!("the practice was refused: {why}"),
                None if sc.rounds == 0 && crate::dev::take_specialization_quit() => {
                    println!("dev: the rounds ended at the Start's cancelled specialization");
                    script.done();
                    return Driven::Wait;
                }
                None if sc.rounds > 0 => "the rounds ended before their last".to_owned(),
                None if script.expired() => "no round started".to_owned(),
                None => return Driven::Wait,
            };
            return fail(script, why);
        }
        None => return Driven::Wait,
        Some(step) => return fail(script, format!("{step:?} on the practice page")),
    };
    if !sc.shown {
        return Driven::Wait;
    }
    let last = match script.front() {
        Some(SelectStep::PracticeBack) => true,
        Some(SelectStep::PracticeStart) => {
            key == MenuKey::Enter && screen.row() == game::PracticeRow::Start && !screen.editing()
        }
        _ => false,
    };
    if last {
        script.done();
    }
    sc.shown = false;
    Driven::Key(key)
}

#[cfg(feature = "dev-tools")]
fn distance(screen: &PracticeScreen, goal: &crate::dev::scenario::PracticeGoal) -> u64 {
    let steps = |a: i64, b: i64, step: i64| (a - b).unsigned_abs() / step.unsigned_abs();
    let index = |a: usize, b: usize| a.abs_diff(b) as u64;
    index(screen.from(), goal.from)
        + index(screen.to(), goal.to)
        + u64::from(
            screen
                .speed()
                .twentieths()
                .abs_diff(goal.speed.twentieths()),
        )
        + steps(screen.lead_in().0, goal.lead_in.0, game::LEAD_IN_STEP.0)
        + steps(screen.value().0, goal.value.0, rules::GaugeValue::PERCENT)
        + u64::from(screen.repeat() != goal.repeat)
}

#[cfg(feature = "dev-tools")]
fn toward(screen: &PracticeScreen, goal: &crate::dev::scenario::PracticeGoal) -> Option<MenuKey> {
    use game::PracticeRow;
    if screen.editing() {
        return Some(MenuKey::Escape);
    }
    let step = |up: bool| if up { MenuKey::Right } else { MenuKey::Left };
    let rows = [
        (PracticeRow::To, (goal.to > screen.to()).then(|| step(true))),
        (
            PracticeRow::From,
            (goal.from != screen.from()).then(|| step(goal.from > screen.from())),
        ),
        (
            PracticeRow::To,
            (goal.to != screen.to()).then(|| step(goal.to > screen.to())),
        ),
        (
            PracticeRow::Speed,
            (goal.speed != screen.speed())
                .then(|| step(goal.speed.twentieths() > screen.speed().twentieths())),
        ),
        (
            PracticeRow::LeadIn,
            (goal.lead_in != screen.lead_in()).then(|| step(goal.lead_in > screen.lead_in())),
        ),
        (
            PracticeRow::Gauge,
            (goal.value != screen.value()).then(|| step(goal.value > screen.value())),
        ),
        (
            PracticeRow::Repeat,
            (goal.repeat != screen.repeat()).then(|| step(true)),
        ),
    ];
    let (row, key) = rows.into_iter().find_map(|(r, k)| k.map(|k| (r, k)))?;
    Some(row_key(screen, row).unwrap_or(key))
}

#[cfg(feature = "dev-tools")]
fn row_key(screen: &PracticeScreen, row: game::PracticeRow) -> Option<MenuKey> {
    let at = |r| game::PracticeRow::ALL.iter().position(|&x| x == r);
    let (now, to) = (at(screen.row())?, at(row)?);
    match now.cmp(&to) {
        std::cmp::Ordering::Less => Some(MenuKey::Down),
        std::cmp::Ordering::Greater => Some(MenuKey::Up),
        std::cmp::Ordering::Equal => None,
    }
}

#[cfg(feature = "dev-tools")]
fn start_key(screen: &PracticeScreen) -> MenuKey {
    if screen.editing() {
        return MenuKey::Escape;
    }
    row_key(screen, game::PracticeRow::Start).unwrap_or(MenuKey::Enter)
}

#[cfg(feature = "dev-tools")]
fn move_to(screen: &SelectScreen, menu: &MenuQueue, at: usize) -> bool {
    let cursor = screen.cursor();
    if cursor == at {
        return false;
    }
    let key = if at > cursor {
        MenuKey::Down
    } else {
        MenuKey::Up
    };
    for _ in 0..at.abs_diff(cursor).min(PICK_BATCH) {
        menu.push(MenuInput::Key(key));
    }
    #[cfg(feature = "dev-tools")]
    crate::dev::loop_probe::mark("cur:move", i64::try_from(at).unwrap_or(-1));
    true
}

#[cfg(feature = "dev-tools")]
fn type_query(screen: &SelectScreen, menu: &MenuQueue, text: &str) -> bool {
    if !screen.searching() {
        if screen.query() == text {
            return false;
        }
        menu.push(MenuInput::Key(MenuKey::Tab));
        return true;
    }
    let left = screen.query().chars().count();
    if left > 0 {
        for _ in 0..left.min(QUERY_BATCH) {
            menu.push(MenuInput::Key(MenuKey::Backspace));
        }
        return true;
    }
    menu.push(MenuInput::Text(text.to_owned()));
    menu.push(MenuInput::Key(MenuKey::Enter));
    true
}

#[derive(Debug, thiserror::Error)]
pub enum ChartLoadError {
    #[error("autoplay cannot play the chart")]
    Autoplay(#[source] game::AutoplayError),
    #[error("the sounds cannot be loaded")]
    Sounds(#[source] audio::BankError),
    #[error("audio")]
    Audio(#[source] game::AudioLoadError),
    #[error("the screen cannot draw the chart")]
    Screen(#[source] ScreenError),
    #[error("the screen failed while it loaded the chart")]
    ScreenFailed,
    #[error("no song selection")]
    NoSelection,
}

#[cfg(test)]
pub static LOAD_HOLD: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

#[cfg(test)]
pub static LOAD_HELD: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

#[cfg(test)]
fn hold_load(controls: &crate::controls::Controls) {
    use std::sync::atomic::Ordering;
    while LOAD_HOLD.load(Ordering::Acquire) {
        LOAD_HELD.store(true, Ordering::Release);
        if cancelled(controls) {
            break;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    LOAD_HELD.store(false, Ordering::Release);
}

fn cancelled(controls: &crate::controls::Controls) -> bool {
    let left = controls.look().is_some_and(game::Verdict::leaves);
    left || controls.quitting() || controls.leaving()
}

pub(crate) fn take_presses(
    controls: &crate::controls::Controls,
    menu: Option<&MenuQueue>,
    pad: &mut crate::result_input::Pad,
    from: TimeUs,
) -> game::DecisionPresses {
    let mut presses = menu.map_or_else(game::DecisionPresses::default, |m| m.take_presses(from));
    if let Some(at) = controls.take_quit_since(from) {
        presses.note(game::DecisionCommand::Cancel, at);
    }
    while let Some((event, _, _, at)) = pad.pop_stamped() {
        if at.0 < from.0 {
            continue;
        }
        if event.is_white() {
            presses.note(game::DecisionCommand::Skip, at);
        } else if event.is_black() {
            presses.note(game::DecisionCommand::Cancel, at);
        }
    }
    presses
}

pub(crate) fn loading_text(
    sel: &Selection,
    chart: &std::path::Path,
    autoplay: bool,
    (lane_option, assist): (game::LaneOptionSetting, bms_model::AssistOptions),
    playback: Option<&game::Playback>,
) -> LoadingText {
    let entry = sel.screen.selected().filter(|e| e.path == chart);
    let header = entry.map(|e| &e.header);
    let mut title = header
        .and_then(|h| h.title.clone())
        .unwrap_or_else(|| file_name(chart));
    if let Some(sub) = header.and_then(|h| h.subtitle.as_deref()) {
        title.push(' ');
        title.push_str(sub);
    }
    LoadingText {
        title,
        artist: header.and_then(|h| h.artist.clone()).unwrap_or_default(),
        preset: playback.map_or_else(|| sel.screen.preset().to_owned(), |p| p.preset.id.clone()),
        practice: sel.practicing,
        autoplay,
        lane_option: playback.map_or(lane_option.index(), |p| {
            crate::attempt_context::lane_option_of(p.transform.transform_id())
        }),
        chart: entry.map_or_else(ChosenChart::default, |e| {
            let chart = chosen_chart(e, playback.map_or(assist, |p| p.record.assist));
            if sel.practicing {
                practice_start(chart, sel.practice_speed)
            } else {
                chart
            }
        }),
    }
}

fn loading_gauge(
    sel: &Selection,
    gauge: usize,
    playback: Option<&game::Playback>,
) -> Option<skin_model::LoadingGauge> {
    playback
        .map(|p| &p.preset)
        .or_else(|| sel.screen.bests_preset())
        .and_then(|p| crate::play::loading_gauge(p, gauge))
}

fn loading_settings(
    adjust: Option<&game::AdjustDriver>,
) -> Option<game::adjustment::PresentationSnapshot> {
    adjust.map(game::AdjustDriver::snapshot)
}

fn chosen_difficulty(sel: &Selection, chart: &std::path::Path) -> Option<(std::path::PathBuf, u8)> {
    sel.screen
        .selected()
        .filter(|e| e.path == chart)
        .map(|e| (e.path.clone(), e.difficulty))
}

fn decision_labels(h: &library::Header) -> skin_model::ChartLabels {
    let text = |f: &Option<String>| f.clone().unwrap_or_default();
    skin_model::ChartLabels {
        title: text(&h.title),
        subtitle: text(&h.subtitle),
        artist: text(&h.artist),
        subartist: text(&h.subartist),
        genre: text(&h.genre),
        ..skin_model::ChartLabels::default()
    }
}

fn chosen_chart(e: &library::ChartEntry, assist: bms_model::AssistOptions) -> ChosenChart {
    let h = &e.header;
    let mut chart = ChosenChart {
        title: h.title.clone(),
        subtitle: h.subtitle.clone(),
        artist: h.artist.clone(),
        subartist: h.subartist.clone(),
        genre: h.genre.clone(),
        play_level: Some(crate::imports::facts::level_of(
            h.playlevel.as_deref().unwrap_or_default(),
        )),
        difficulty: Some(e.difficulty),
        bga: Some(e.bga),
        length_us: e.summary.as_ref().map(|s| s.length),
        last_note_end: e.summary.as_ref().map(|s| s.last_note_end),
        main: e.tempo_main,
        tempo: e.summary.as_ref().map(|s| bms_model::TempoMeta {
            initial: s.tempo_start,
            min: s.tempo_min,
            max: s.tempo_max,
            speed: bms_model::Speed::NORMAL,
        }),
    };
    if assist.constant
        && let Some(t) = chart.tempo.as_mut()
    {
        t.min = t.initial;
        t.max = t.initial;
        chart.main = Some(t.initial);
    }
    if assist.legacy_note && e.summary.is_some_and(|s| s.longs > 0) {
        chart.last_note_end = None;
    }
    chart
}

fn loaded_chart(mut chart: ChosenChart, attempt: &game::Attempt) -> ChosenChart {
    let meta = *attempt.tempo.meta();
    chart.tempo = Some(bms_model::TempoMeta {
        speed: chart.tempo.map_or(meta.speed, |t| t.speed),
        ..meta
    });
    if let game::AttemptKind::Full { .. } = attempt.kind {
        chart.main = attempt.main;
        chart.last_note_end = Some(attempt.last_note_end);
    }
    chart
}

fn practice_start(mut chart: ChosenChart, speed: bms_model::Speed) -> ChosenChart {
    if let Some(t) = chart.tempo.as_mut() {
        t.speed = speed;
    }
    chart.main = None;
    chart
}

pub(crate) fn show_stage(render: &RenderLink, page: Option<&LoadingText>, stage: Stage) {
    let Some(page) = page else {
        return;
    };
    println!("load: {}", stage.label());
    render
        .loading()
        .report(LoadInput::Stage(stage), Some(page.lines(stage)));
}

const PROGRESS_EVERY: Duration = Duration::from_millis(100);

struct Progress {
    render: LoadingSink,
    shown: Mutex<Option<Instant>>,
    page: Option<LoadingText>,
}

impl Progress {
    const fn new(render: LoadingSink, page: Option<LoadingText>) -> Self {
        Self {
            render,
            shown: Mutex::new(None),
            page,
        }
    }

    fn decoded(&self, done: usize, files: usize) {
        let Some(page) = &self.page else {
            return;
        };
        let mut shown = self.shown.lock().unwrap_or_else(PoisonError::into_inner);
        let now = Instant::now();
        if done < files && shown.is_some_and(|t| now.duration_since(t) < PROGRESS_EVERY) {
            return;
        }
        *shown = Some(now);
        let stage = Stage::Sounds { done, files };
        self.render
            .report(LoadInput::Stage(stage), Some(page.lines(stage)));
    }

    fn completed(&self) {
        if self.page.is_some() {
            self.render.report(LoadInput::BankComplete, None);
        }
    }
}

#[cfg(feature = "dev-tools")]
const HOLD_CHECKPOINT: Duration = Duration::from_millis(200);

#[cfg(feature = "dev-tools")]
const HOLD_MOST: Duration = Duration::from_secs(20);

#[cfg(feature = "dev-tools")]
fn hold(
    controls: &Controls,
    slow: crate::dev::SlowLoad,
    drawn: &dyn Fn() -> u64,
    report: &mut dyn FnMut(u64),
) -> bool {
    println!("dev: the load holds {} ms", slow.ms);
    let began = Instant::now();
    let total = Duration::from_millis(slow.ms);
    let mut acted = false;
    let mut checkpoint = began;
    let mut printed = Vec::new();
    loop {
        if cancelled(controls) {
            return true;
        }
        let held = began.elapsed();
        if checkpoint.elapsed() >= HOLD_CHECKPOINT {
            checkpoint = Instant::now();
            let frames = drawn();
            report(frames);
            printed.push(frames);
        }
        if held >= total && (crate::dev::checkpoints::frames_follow(&printed) || held >= HOLD_MOST)
        {
            return false;
        }
        if !acted && held >= total / 2 && controls.ingress().is_open() {
            acted = true;
            if slow.quit {
                controls.command(game::Command::Quit);
            }
            if slow.close {
                controls.close();
            }
            continue;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

impl PlayerRig<'_> {
    pub(crate) fn left_selection(&mut self) {
        if let Some(sel) = &self.selection {
            self.chart_images.leave_selection(&sel.coord);
        }
        self.render.leave_selection();
        if let Some(sel) = &mut self.selection {
            sel.pointer.leave();
            sel.graphs.clear();
            sel.replays.clear();
        }
        if let Some(sounds) = &mut self.system_sounds {
            sounds.stop(&mut self.audio.control, audio::SystemKind::Select);
        }
        self.song_preview.leave(&mut self.audio.control);
    }

    fn release_banks(
        &mut self,
        kept: Option<&Arc<audio::SoundBank>>,
    ) -> Result<game::Served<crate::page_jobs::Settlement>, game::AudioLoadError> {
        let settled = self.release_owners(kept);
        let unload = self.unload_switch()?;
        if let game::Served::Left(left) = self.switch_served(unload)? {
            return Ok(game::Served::Left(left));
        }
        #[cfg(feature = "dev-tools")]
        if let Some(sel) = &self.selection {
            sel.witness.check(kept);
        }
        Ok(game::Served::Done(settled))
    }

    fn release_owners(
        &mut self,
        kept: Option<&Arc<audio::SoundBank>>,
    ) -> crate::page_jobs::Settlement {
        self.restorer = None;
        let looks = looks!(self);
        let controls = self.controls;
        let settled = self.selection.as_mut().map(|sel| {
            sel.page
                .settle(kept.is_some(), &mut || {
                    let left = controls.look().is_some_and(game::Verdict::leaves);
                    looks
                        .terminal()
                        .or_else(|| left.then_some(crate::page_jobs::Terminal))
                })
                .failure()
        });
        #[cfg(test)]
        {
            let decodes = self.selection.as_ref().and_then(|s| s.decodes.clone());
            probe(decodes.as_deref(), Probe::Barrier, self.controls, &|| false);
        }
        crate::page_jobs::Settlement::of(settled.flatten())
    }

    fn unload_switch(&mut self) -> Result<game::Switch, game::AudioLoadError> {
        #[cfg(test)]
        if let Some(fault) = self.selection.as_mut().and_then(|s| s.unload_fault.take()) {
            return Err(fault);
        }
        Ok(self.audio.control.unload_switch())
    }

    fn switch_served(
        &mut self,
        mut switch: game::Switch,
    ) -> Result<game::Served<()>, game::AudioLoadError> {
        loop {
            if let game::SwitchPoll::Done(done) = self.audio.control.poll_switch(&mut switch) {
                return done.map(game::Served::Done);
            }
            if let Some(left) = self.controls.look().filter(|v| v.leaves()) {
                return Ok(game::Served::Left(left));
            }
            if let Some(expired) = self.audio.control.expired(&switch) {
                return Err(expired);
            }
            std::thread::sleep(Duration::from_micros(500));
        }
    }

    fn feed_settings(&mut self) {
        let options = self
            .adjust
            .as_ref()
            .map(game::AdjustDriver::options)
            .or_else(|| self.files.play_options());
        let tuning = self.controls.tuning();
        let gauge = self.gauge;
        let on_failure = self.files.on_failure();
        let target = self.files.target();
        let bga = crate::selection_skin::bga_view(self.bga_session);
        let choices = self.files.choices();
        let cover = self.selection.as_ref().map(|s| s.panel_cover);
        if let Some(sel) = &mut self.selection {
            sel.screen.set_ln_mode(choices.ln_mode.mode());
            sel.panel_view = options.zip(cover).map(|(options, cover)| {
                let preset = sel.screen.bests_preset();
                crate::select::PanelView {
                    values: game::PanelValues {
                        assist: choices.assist,
                        options,
                        lane_option: choices.lane_option,
                        ln_mode: choices.ln_mode,
                        gauge: choices.gauge,
                        gauges: preset.map_or(0, |p| p.gauges.len()),
                        target: choices.target,
                        on_failure: choices.on_failure,
                        gauge_shift_floor: choices.gauge_shift_floor,
                        bga: choices.bga,
                        cover,
                    },
                    gauge: preset.and_then(|p| {
                        let policy = game::DefaultPolicy {
                            displayed: choices.gauge,
                            on_failure: choices.on_failure,
                            floor: choices.gauge_shift_floor,
                        };
                        p.gauges
                            .get(game::resolve_displayed(&policy, p).0)
                            .map(|g| g.id.clone())
                    }),
                    order: sel.screen.order_label(),
                }
            });
            sel.feed.target = target;
            sel.feed.settings = crate::selection_skin::settings_of(
                options,
                sel.screen.bests_preset(),
                gauge,
                on_failure,
                sel.screen.order_view(),
                tuning,
            )
            .map(|s| skin_model::SelectionSettings {
                bga,
                lane_option: choices.lane_option.index(),
                assist: choices.assist,
                gauge_shift_floor: crate::selection_skin::shift_floor(choices.gauge_shift_floor),
                ..s
            });
        }
    }

    fn turn_covers(&mut self) {
        let Some(sel) = &mut self.selection else {
            return;
        };
        let turned = std::mem::take(&mut sel.covers_turned);
        if turned == [false; 3] {
            return;
        }
        let kinds = [
            game::CoverKind::Sudden,
            game::CoverKind::Lift,
            game::CoverKind::Hidden,
        ];
        let mut changed = 0;
        for (kind, _) in kinds.into_iter().zip(turned).filter(|&(_, t)| t) {
            let failed = match &mut self.adjust {
                Some(driver) => {
                    let on = !driver.options().covers().get(kind).on;
                    driver.set_cover_on(kind, on).err().map(|e| e.to_string())
                }
                None => self.files.play_options().and_then(|mut options| {
                    let mut covers = options.covers();
                    let cover = covers.get_mut(kind);
                    cover.on = !cover.on;
                    match options.set_covers(covers) {
                        Ok(()) => {
                            self.files.set_options(options);
                            None
                        }
                        Err(e) => Some(e.to_string()),
                    }
                }),
            };
            match failed {
                Some(why) => log::warn!("select: the {kind:?} switch was not turned: {why}"),
                None => changed += 1,
            }
        }
        self.feed_settings();
        if let Some(sel) = &mut self.selection {
            sel.dirty = true;
            // Source: SF-012
            sel.cues.add(audio::SystemKind::OptionChange, changed);
        }
    }

    fn edit_panels(&mut self) {
        let Some(sel) = &mut self.selection else {
            return;
        };
        if sel.panel_edits.is_empty() {
            return;
        }
        let edits = std::mem::take(&mut sel.panel_edits);
        let Some(options) = self
            .adjust
            .as_ref()
            .map(game::AdjustDriver::options)
            .or_else(|| self.files.play_options())
        else {
            return;
        };
        let choices = self.files.choices();
        let mut values = game::PanelValues {
            assist: choices.assist,
            options,
            lane_option: choices.lane_option,
            ln_mode: choices.ln_mode,
            gauge: choices.gauge,
            gauges: sel.screen.bests_preset().map_or(0, |p| p.gauges.len()),
            target: choices.target,
            on_failure: choices.on_failure,
            gauge_shift_floor: choices.gauge_shift_floor,
            bga: choices.bga,
            cover: sel.panel_cover,
        };
        let mut changed = 0;
        for edit in edits {
            let before = values;
            if !values.apply(edit) {
                continue;
            }
            if values.options != before.options
                && let Some(driver) = &mut self.adjust
                && let Err(why) = driver.set_options(values.options)
            {
                log::warn!("select: the panel's {edit:?} changed nothing: {why}");
                values = before;
                continue;
            }
            changed += 1;
        }
        if self.adjust.is_none() && values.options != options {
            self.files.set_options(values.options);
        }
        self.files.set_choices(crate::tuning::PanelChoices {
            lane_option: values.lane_option,
            ln_mode: values.ln_mode,
            assist: values.assist,
            gauge: values.gauge,
            on_failure: values.on_failure,
            gauge_shift_floor: values.gauge_shift_floor,
            target: values.target,
            bga: values.bga,
        });
        self.gauge = values.gauge;
        self.bga_session.settings = values.bga;
        sel.panel_cover = values.cover;
        self.feed_settings();
        if let Some(sel) = &mut self.selection {
            if values.ln_mode != choices.ln_mode {
                sel.refresh_bests();
            }
            sel.dirty = true;
            // Source: SF-012
            sel.cues.add(audio::SystemKind::OptionChange, changed);
        }
    }

    fn play_cues(&mut self) {
        let Some(sel) = &mut self.selection else {
            return;
        };
        let control = &mut self.audio.control;
        match self.system_sounds.as_mut() {
            Some(sounds) => sel.cues.take(|kind| sounds.start(control, kind, None)),
            None => sel.cues.take(|_| {}),
        }
    }

    fn set_volumes(&mut self) {
        let Some(sel) = &mut self.selection else {
            return;
        };
        let set = std::mem::take(&mut sel.volumes_set);
        if set == [None; 3] {
            return;
        }
        let tuning = self.controls.tuning();
        for (channel, percent) in game::Channel::ALL.into_iter().zip(set) {
            if let Some(percent) = percent {
                tuning.set_volume(channel, percent);
            }
        }
        self.feed_settings();
        if let Some(sel) = &mut self.selection {
            sel.dirty = true;
        }
    }

    pub(crate) fn loading_active(&self) -> bool {
        self.selection.as_ref().is_some_and(|s| s.loading.is_some())
    }

    fn look(&mut self) -> Option<Pick> {
        self.selection.as_ref()?;
        self.reimports_on_selection();
        let sel = self.selection.as_mut()?;
        let before = sel.feed.published();
        sel.take_scan(Instant::now());
        if let Some(why) = self.render.take_selection_refusal() {
            log::warn!("select: the selection skin was refused, the built-in page draws: {why}");
            sel.notice(crate::imports::notice(
                skin_model::ScreenKind::Selection,
                &why,
            ));
        }
        if let Some(why) = self.render.take_decision_refusal() {
            log::warn!(
                "select: the decision skin was refused, the built-in presentation draws: {why}"
            );
            sel.notice(crate::imports::notice(
                skin_model::ScreenKind::Decision,
                &why,
            ));
        }
        sel.panels(self.panels.as_ref(), self.clock.now());
        let reads = take_launch_input(&mut self.result_input, &self.render, self.controls);
        #[cfg(not(feature = "dev-tools"))]
        let _ = reads;
        #[cfg_attr(
            not(feature = "dev-tools"),
            expect(unused_mut, reason = "scripts choose too")
        )]
        let mut chosen = sel.drain_owned(
            &mut self.result_input,
            self.panels.as_ref(),
            self.clock.now(),
        );
        sel.panels(self.panels.as_ref(), self.clock.now());
        #[cfg(feature = "dev-tools")]
        if chosen.is_none() {
            sel.decision_ready_step(
                &self.render,
                self.controls,
                self.scenario.as_ref().map(|s| &*s.pad),
            );
        }
        #[cfg(feature = "dev-tools")]
        if chosen.is_none()
            && reads
            && sel.script(
                self.controls,
                self.input.wakes(),
                self.render.selection_drawn(),
                self.scenario.as_ref().map(|s| &s.captures),
                self.scenario.as_ref().map(|s| &*s.pad),
            )
        {
            chosen = sel.drain_owned(
                &mut self.result_input,
                self.panels.as_ref(),
                self.clock.now(),
            );
        }
        self.turn_covers();
        self.edit_panels();
        self.set_volumes();
        self.play_cues();
        let sel = self.selection.as_mut()?;
        let now = self.clock.now();
        let images = CursorImages {
            worker: &self.chart_images,
            drawn: self.selection_chart,
        };
        let chosen = sel.admit(chosen, &mut self.skin, &self.render, images, now);
        if let Some(pick) = &chosen {
            let path = pick.chart();
            let what = match pick {
                Pick::Practice(_) => " to practice".to_owned(),
                Pick::Replay(_, playback) => {
                    format!(" to play replay slot {} back", playback.slot.number())
                }
                Pick::Play(_) => String::new(),
            };
            #[cfg(feature = "dev-tools")]
            if let Some(script) = &mut sel.script {
                script.chose();
            }
            #[cfg(feature = "dev-tools")]
            if let Some(sc) = &self.scenario {
                sc.pad.at_choice();
            }
            self.preload_claim = match pick {
                Pick::Play(_) | Pick::Replay(..) => sel.shelf.claim_preload(),
                Pick::Practice(_) => None,
            };
            sel.shelf.choose(path);
            sel.chosen_at = self.clock.now();
            self.ready_figure_due = true;
            #[cfg(feature = "dev-tools")]
            crate::dev::stages_begin(self.clock, sel.chosen_at);
            #[cfg(feature = "dev-tools")]
            crate::dev::loop_probe::mark("cur:chose", 0);
            let name = file_name(path);
            let after = since(sel.entered_at, sel.chosen_at).as_millis();
            println!("select: chose {name}{what} {after} ms after entering selection");
            log::info!("select: chose {}{what}", path.display());
            sel.dirty = true;
            sel.practicing = matches!(pick, Pick::Practice(_));
            #[cfg(feature = "dev-tools")]
            if let Some(sc) = &self.scenario {
                let settled = sc.captures.leave(None, crate::dev::scenario::Leaving::Left);
                report_captures(sel.script.as_mut(), settled, self.controls);
            }
        } else {
            for line in crate::play::take_notices(&self.system_notices) {
                sel.notice(line);
            }
            if sel.screen.clear_waits() {
                sel.dirty = true;
            }
            sel.show(&self.render, images, None, now);
            let preview = sel
                .screen
                .selected()
                .and_then(crate::song_preview::PreviewKey::of);
            self.song_preview.shown(self.render.launch_ended());
            self.song_preview
                .cursor(&mut self.audio.control, preview, now);
            self.song_preview.poll(&mut self.audio.control, now);
            if sel.feed.published() != before {
                sel.notice_shown();
            }
            if self.selection_chart {
                if self.chart_images.take_rearm() {
                    sel.rest.rearm(now);
                }
                if let Some(request) = sel.rest_request(images, now) {
                    self.chart_images.rest(request);
                }
                self.chart_images.cursor_step(
                    &sel.coord,
                    sel.spawner,
                    &self.render.chart_publisher(),
                );
                if self.chart_images.take_changed() {
                    sel.dirty = true;
                    sel.show(&self.render, images, None, now);
                }
            }
            #[cfg(feature = "dev-tools")]
            if let (Some(sc), Some(script)) = (&self.scenario, &sel.script)
                && let Some(&SelectStep::Capture(k)) = script.front()
                && let Some(st) = sc.captures.status(k)
                && matches!(
                    st.axis,
                    crate::dev::scenario::Axis::Select(_)
                        | crate::dev::scenario::Axis::SelectMovie(_)
                )
            {
                let (lifetime, revision) = sel.feed.published();
                sc.captures.arm_select(k, lifetime, revision);
            }
        }
        self.poll_preload();
        if chosen.is_some() {
            self.reimport_at_choice();
        }
        chosen
    }

    pub(crate) fn pause_scan(&mut self) {
        let Some(sel) = &mut self.selection else {
            return;
        };
        let controls = self.controls;
        let render = &self.render;
        let Selection {
            shelf,
            screen,
            loading,
            ..
        } = sel;
        let began = Instant::now();
        let paused = shelf.wait_paused(
            crate::shelf::PAUSE_SLICE,
            || controls.quitting() || controls.leaving(),
            crate::shelf::PAUSE_NOTICE,
            || {
                println!("library: waiting for the scan to pause");
                if loading.is_some() {
                    show_stage(render, loading.as_ref(), Stage::Scan);
                } else {
                    let page = screen.page(Label::ScanPauseWait.text());
                    render.send(RenderMsg::Menu(Box::new(page)));
                }
            },
        );
        match paused {
            crate::shelf::Paused::Acknowledged => {
                let line = format!(
                    "library: the scan paused before READY in {} ms",
                    began.elapsed().as_millis()
                );
                println!("{line}");
                log::info!("{line}");
            }
            crate::shelf::Paused::Idle => println!("library: no scan before READY"),
            crate::shelf::Paused::Cancelled => {
                println!("library: the wait for the scan was cancelled");
                return;
            }
        }
        shelf.store_loudness();
    }

    pub(crate) fn print_view(&mut self, screen: &ResultScreen) {
        if let (Some(t), Some(entry)) = (screen.last_evaluation(), screen.viewed())
            && screen.evaluations() > self.evaluated
        {
            println!("result: evaluated {} in {} ms", entry.name, t.as_millis());
            self.evaluated = screen.evaluations();
        }
        let view = view_log(screen);
        if view.is_some() && view != self.viewed {
            if let Some((_, line)) = &view {
                println!("{line}");
                log::info!("{line}");
            }
            self.viewed = view;
            #[cfg(feature = "dev-tools")]
            {
                self.views_shown += 1;
            }
        }
    }

    pub(crate) fn result_shown(&mut self) {
        if let Some(sel) = &mut self.selection {
            sel.shelf.release();
        }
        if let Some((id, update)) = self.prepare_entry() {
            self.render.prefetch_selection(id, update);
        }
        #[cfg(feature = "dev-tools")]
        self.poll_result_script();
    }

    pub(crate) fn startup_ended(&mut self, shelf: Result<&game::Shelf, &game::ShelfError>) {
        self.render
            .launch_step(crate::ui_text::Label::PreparingSelection.text());
        let (name, error) = shelf_shown(shelf);
        if let Some(sel) = &mut self.selection {
            sel.presets(name, error.map(|(shown, _)| shown), shelf.is_ok());
            sel.save_error(self.files.player_error(), false);
            sel.screen
                .set_bests_preset(shelf.ok().map(|s| s.chosen().clone()));
        }
        self.feed_settings();
        let Some((id, update)) = self.prepare_entry() else {
            return;
        };
        let pending = self.render.prefetch_selection_answered(id, update);
        let controls = &self.controls;
        let ready = pending.wait(|| controls.quitting());
        #[cfg(feature = "dev-tools")]
        println!(
            "dev: selection: startup's entry {id} {}",
            if ready { "ready" } else { "not ready" }
        );
        #[cfg(not(feature = "dev-tools"))]
        let _ = ready;
    }

    fn prepare_entry(&mut self) -> Option<(u64, crate::selection_skin::SelectionUpdate)> {
        let sel = self.selection.as_mut()?;
        let prepared = sel.prefetch_entry(self.clock.now());
        #[cfg(feature = "dev-tools")]
        match &prepared {
            Some((id, update)) => println!(
                "dev: selection: entry {id} prepared for lifetime {}",
                update.lifetime
            ),
            None => println!("dev: selection: no entry prepared: no selection skin's list"),
        }
        prepared
    }

    #[cfg(feature = "dev-tools")]
    pub(crate) fn poll_result_script(&mut self) {
        let timing = self
            .presenter
            .timing(&self.render)
            .map(crate::play::flow_timing);
        let origin = self.presenter.origin(&self.render);
        let now = self.clock.now();
        let at = ResultAt {
            id: self.scenario.as_ref().and_then(|s| s.result_id),
            page: self.render.end_pages_shown(),
            view: self.presenter.desired_key(),
            drawn: self.render.end_page_drawn(),
            views: self.views_shown,
            leaving: self.result_outro.is_some() || self.result_leaving,
            left: self.result_leaving,
            scene: timing.and_then(|t| t.scene),
            accepts: self.view_shown() && accepts_input(timing, origin, now),
            input: timing.map(|t| t.input),
            origin,
            now,
        };
        let Some(sel) = &mut self.selection else {
            if let Some(script) = &mut self.result_script {
                script_result(
                    script,
                    self.controls,
                    &self.result_input.menu,
                    None,
                    None,
                    at,
                );
            }
            return;
        };
        sel.script_result(
            self.controls,
            self.scenario.as_ref().map(|s| &s.captures),
            self.scenario.as_ref().map(|s| &*s.pad),
            at,
        );
    }

    #[cfg(feature = "dev-tools")]
    pub(crate) fn result_steps(&self) -> Option<&crate::dev::SelectScript> {
        self.selection
            .as_ref()
            .and_then(|s| s.script.as_ref())
            .or(self.result_script.as_ref())
    }

    #[cfg(feature = "dev-tools")]
    pub(crate) fn result_began(&mut self) {
        for script in [
            self.selection.as_mut().and_then(|s| s.script.as_mut()),
            self.result_script.as_mut(),
        ]
        .into_iter()
        .flatten()
        {
            script.left_result = false;
            script.sent_views = None;
        }
        self.finish_result(crate::dev::scenario::Leaving::Left);
        let generation = self.generation;
        let Some(sc) = &mut self.scenario else {
            return;
        };
        sc.result_seq += 1;
        let id = crate::measure::ResultId {
            seq: sc.result_seq,
            generation,
        };
        sc.result_id = Some(id);
        sc.captures.begin_result(id);
    }

    #[cfg(feature = "dev-tools")]
    pub(crate) fn finish_result(&mut self, how: crate::dev::scenario::Leaving) {
        let Some(sc) = &mut self.scenario else {
            return;
        };
        let Some(id) = sc.result_id.take() else {
            return;
        };
        let settled = sc.captures.leave(Some(id.seq), how);
        report_captures(
            self.selection.as_mut().and_then(|s| s.script.as_mut()),
            settled,
            self.controls,
        );
    }

    #[cfg(feature = "dev-tools")]
    pub(crate) fn finish_selection(&mut self, how: crate::dev::scenario::Leaving) {
        let Some(sc) = &self.scenario else {
            return;
        };
        let settled = sc.captures.leave(None, how);
        report_captures(
            self.selection.as_mut().and_then(|s| s.script.as_mut()),
            settled,
            self.controls,
        );
    }

    #[cfg(feature = "dev-tools")]
    pub(crate) fn scenario_pending(&mut self) {
        let (Some(sc), Some(script)) = (
            &mut self.scenario,
            self.selection.as_mut().and_then(|s| s.script.as_mut()),
        ) else {
            return;
        };
        script.announce();
        if let Some(&SelectStep::Rounds(r)) = script.front()
            && sc.rounds >= r
        {
            sc.rounds = 0;
            sc.pending = None;
            script.done();
            self.controls.command(game::Command::Quit);
            return;
        }
        sc.pending = matches!(
            script.front(),
            Some(SelectStep::Play(_) | SelectStep::Rounds(_))
        )
        .then(|| script.origin())
        .flatten();
    }

    #[cfg(feature = "dev-tools")]
    pub(crate) fn scenario_started(&mut self) {
        let (Some(sc), Some(script)) = (
            &mut self.scenario,
            self.selection.as_mut().and_then(|s| s.script.as_mut()),
        ) else {
            return;
        };
        sc.pending = None;
        match script.front() {
            Some(&SelectStep::Play(p)) => {
                script.done();
                sc.until = p.until;
                sc.after_fault = p.after_fault;
                sc.pad_lands = p.pad;
                sc.captures.bind(self.generation);
            }
            Some(&SelectStep::Rounds(_)) => {
                sc.until = None;
                sc.after_fault = false;
                sc.pad_lands = None;
                sc.captures.bind(self.generation);
                sc.rounds = sc.rounds.saturating_add(1);
            }
            _ => {
                script.fail("a play started where this step was due".to_owned());
                self.controls.close();
            }
        }
    }

    #[cfg(feature = "dev-tools")]
    fn script_practice(&mut self) -> bool {
        if self.scenario.is_none() {
            let Some(script) = self.selection.as_mut().and_then(|s| s.script.as_mut()) else {
                return false;
            };
            return match drive_practice_select(script) {
                Driven::Key(key) => {
                    self.result_input.menu.push(MenuInput::Key(key));
                    true
                }
                Driven::Wait => false,
                Driven::Failed | Driven::Close => {
                    self.controls.close();
                    false
                }
            };
        }
        let (Some(sc), Some(script)) = (
            &mut self.scenario,
            self.selection.as_mut().and_then(|s| s.script.as_mut()),
        ) else {
            return false;
        };
        match drive_practice(script, sc) {
            Driven::Key(key) => {
                self.result_input.menu.push(MenuInput::Key(key));
                true
            }
            Driven::Wait => false,
            Driven::Failed | Driven::Close => {
                self.controls.close();
                false
            }
        }
    }

    #[cfg(feature = "dev-tools")]
    pub(crate) fn scenario_ended(&mut self, report: &game::PlayReport) {
        let (Some(sc), Some(script)) = (
            &mut self.scenario,
            self.selection.as_mut().and_then(|s| s.script.as_mut()),
        ) else {
            return;
        };
        if let Some(lands) = sc.pad_lands.take()
            && let (Some(why), Some(o)) = (lands.missed(report), script.last_done())
        {
            script.fail_at(o, why);
            self.controls.close();
            return;
        }
        let Some((sent, at)) = sc.sent.take() else {
            return;
        };
        if let (Some(why), Some(o)) = (sent.missed(report, self.autoplay, at), script.last_done()) {
            script.fail_at(o, why);
            self.controls.close();
        }
    }

    #[cfg(feature = "dev-tools")]
    pub(crate) fn scenario_over(&mut self) {
        let (Some(sc), Some(script)) = (
            &mut self.scenario,
            self.selection.as_mut().and_then(|s| s.script.as_mut()),
        ) else {
            return;
        };
        let play = script.last_done();
        let mut failed = false;
        if sc.until.take().is_some()
            && let Some(o) = play
        {
            let unfired = sc.after_fault
                && !crate::dev::scenario::FAULT_FIRED.load(std::sync::atomic::Ordering::Acquire);
            script.fail_at(
                o,
                if unfired {
                    "the play ended before the development fault fired (after = \"fault\")"
                } else {
                    "the play ended before at_ms"
                },
            );
            failed = true;
        }
        match sc.captures.settle(self.generation, self.figures.is_some()) {
            Ok(crate::dev::scenario::Settled {
                written,
                failed: refused,
            }) => {
                for (o, path) in written {
                    println!("dev: scenario: {o}: wrote {}", path.display());
                }
                for (o, why) in refused {
                    script.fail_at(o, &why);
                    failed = true;
                }
            }
            Err(()) => {
                if let Some(o) = play {
                    script.fail_at(o, "the render thread did not answer");
                }
                failed = true;
            }
        }
        if failed {
            self.controls.close();
        }
    }

    #[cfg(feature = "dev-tools")]
    pub(crate) fn scenario_input(&mut self, feed: Option<Feed>) -> Option<Feed> {
        let Some(sc) = &self.scenario else {
            return feed;
        };
        match (sc.chart_input, feed) {
            (Some(InputRef::Auto), Some((input, capacity, recorded))) => {
                let sources = input::SourceConfig {
                    queue_capacity: capacity,
                    ..crate::source_config()
                };
                self.input.switch(Mode::Autoplay(input), sources);
                self.recorded.keyboard = recorded;
                None
            }
            (Some(InputRef::Log(k)), feed) => {
                if let Some(log) = sc.logs.get(usize::from(k)) {
                    let script = crate::input_side::Script {
                        log: log.clone(),
                        current: log.clone(),
                        sources: crate::source_config(),
                        loading: None,
                    };
                    self.input
                        .switch(Mode::Script(Box::new(script)), crate::source_config());
                }
                self.recorded = sc.recorded.clone();
                feed
            }
            (_, feed) => feed,
        }
    }
}

fn page_background_ready(sel: &mut Selection, chart: &std::path::Path, name: &str) -> bool {
    let was = sel.shelf.paused();
    let ready = sel.shelf.background_ready(chart, name);
    if !was && sel.shelf.paused() {
        sel.page.hold_pause();
    }
    ready
}

enum PageBegin {
    Failed(game::coord::LoadFailure),
    Refused(game::AudioLoadError),
}

impl PlayerRig<'_> {
    pub(crate) fn begin_retry_loading(&mut self, end: TimeUs) {
        let Some(sel) = &mut self.selection else {
            return;
        };
        let Some(chart) = sel.screen.selected().map(|e| e.path.clone()) else {
            return;
        };
        let playback = self.playback.as_deref();
        let page = loading_text(
            sel,
            &chart,
            self.autoplay,
            (self.files.choices().lane_option, self.files.assist()),
            playback,
        );
        let gauge = loading_gauge(sel, self.gauge, playback);
        self.render
            .begin_loading_held(&page, gauge, loading_settings(self.adjust.as_ref()));
        self.controls
            .set_reveal_withdraw(self.render.reveal_withdrawer());
        if self.controls.quitting() {
            self.render.close_reveal();
        }
        self.render.arm_reveal(end, self.clock.now());
        show_stage(&self.render, Some(&page), Stage::Screen);
        sel.loading = Some(page);
    }

    pub(crate) fn redraw_bank(
        &mut self,
        loaded: &Loaded,
    ) -> Result<game::Preparation, game::LiveError<ScreenError>> {
        let refused = |reason: String| {
            game::Preparation::Refused(game::PreparationRefusal {
                location: None,
                reason,
            })
        };
        let chart = loaded.chart();
        let schedule = match loaded.engine_schedule() {
            Ok(schedule) => audio::BgmSchedule::new(schedule),
            Err(e) => return Ok(refused(Chain(&ChartLoadError::Autoplay(e)).to_string())),
        };
        let reuse = self.audio.control.seek_source().bank().reusable(chart);
        let shared = reuse.files();
        let covered = reuse.covers(chart);
        if !covered {
            self.controls.enter_pad(input::PadMeaning::Leave);
        }
        let bank = if !covered && self.selection.is_some() {
            match self.redraw_detour(loaded, reuse)? {
                Ok(bank) => bank,
                Err(preparation) => return Ok(preparation),
            }
        } else {
            if !covered && let Err(e) = self.audio.control.unload() {
                return Ok(refused(Chain(&ChartLoadError::Audio(e)).to_string()));
            }
            let controls = self.controls;
            match audio::load_bank_reusing(
                chart,
                &audio::BankLimits::default(),
                &reuse,
                &|_, _| {},
                &|| !covered && (controls.quitting() || controls.leaving()),
                &audio::FullWidth,
            ) {
                Ok(bank) => Arc::new(bank),
                Err(audio::BankError::Cancelled) => return Ok(game::Preparation::Cancelled),
                Err(e) => return Ok(refused(Chain(&ChartLoadError::Sounds(e)).to_string())),
            }
        };
        println!(
            "retry: the draw's bank shares {shared} files and decoded {}",
            bank.stats().files
        );
        log_file::warnings("sounds", bank.warnings().iter().map(|w| format!("{w:?}")));
        if let Err(e) = self.audio.control.load(bank, schedule) {
            return Ok(refused(Chain(&ChartLoadError::Audio(e)).to_string()));
        }
        Ok(game::Preparation::Ready)
    }

    fn redraw_detour(
        &mut self,
        loaded: &Loaded,
        reuse: audio::Reuse,
    ) -> Result<Result<Arc<audio::SoundBank>, game::Preparation>, game::LiveError<ScreenError>>
    {
        let refused = |e: ChartLoadError| {
            Ok(Err(game::Preparation::Refused(game::PreparationRefusal {
                location: None,
                reason: Chain(&e).to_string(),
            })))
        };
        let Some(sel) = &mut self.selection else {
            return refused(ChartLoadError::NoSelection);
        };
        let playback = loaded.playback().map(Arc::as_ref);
        let mut page = loading_text(
            sel,
            loaded.path(),
            self.autoplay,
            (self.files.choices().lane_option, self.files.assist()),
            playback,
        );
        page.chart = loaded_chart(page.chart, &loaded.attempt());
        let gauge = loading_gauge(sel, self.gauge, playback);
        self.render
            .begin_loading(&page, gauge, loading_settings(self.adjust.as_ref()));
        println!("retry: the draw's sounds load");
        show_stage(
            &self.render,
            Some(&page),
            Stage::Sounds { done: 0, files: 0 },
        );
        sel.loading = Some(page.clone());
        let progress = Arc::new(Progress::new(self.render.loading(), Some(page)));
        match self.release_banks(None) {
            Err(e) => return refused(ChartLoadError::Audio(e)),
            Ok(game::Served::Left(_)) => return Ok(Err(game::Preparation::Cancelled)),
            Ok(game::Served::Done(settled)) => {
                if let Some(failure) = settled.failure() {
                    return Err(game::LiveError::Load(failure));
                }
            }
        }
        if cancelled(self.controls) {
            return Ok(Err(game::Preparation::Cancelled));
        }
        let speed = loaded.config().speed;
        match self.decode_bank(
            (loaded.path(), loaded.chart(), false),
            speed,
            Some(reuse),
            &progress,
        ) {
            Ok(Got::Ready(bank)) => Ok(Ok(bank)),
            Ok(Got::Cancelled) => Ok(Err(game::Preparation::Cancelled)),
            Ok(Got::Failed(failure)) => Err(game::LiveError::Load(failure)),
            Err(e) => refused(e),
        }
    }

    fn end_decision(&mut self) {
        if let Some(claim) = self.decision_claim.take() {
            self.render.end_decision(claim.lifetime);
        }
    }

    fn begin_page_when_ready(&mut self) -> Result<(), PageBegin> {
        let Some(sel) = &mut self.selection else {
            return Ok(());
        };
        let Some(path) = sel.page.pending_path().map(std::path::Path::to_path_buf) else {
            return Ok(());
        };
        let name = file_name(&path);
        if sel.page.unloading().is_none() {
            if !page_background_ready(sel, &path, &name) {
                return Ok(());
            }
            if let Some(failure) = self.release_owners(None).failure() {
                return Err(PageBegin::Failed(failure));
            }
            let unload = self.unload_switch().map_err(PageBegin::Refused)?;
            if let Some(sel) = &mut self.selection {
                sel.page.set_unloading(Some(unload));
            }
        }
        let Some(sel) = &mut self.selection else {
            return Ok(());
        };
        let Some(unload) = sel.page.unloading() else {
            return Ok(());
        };
        let answered = match self.audio.control.poll_switch(unload) {
            game::SwitchPoll::Done(answered) => answered,
            game::SwitchPoll::Pending => match self.audio.control.expired(unload) {
                Some(expired) => Err(expired),
                None => return Ok(()),
            },
        };
        sel.page.set_unloading(None);
        answered.map_err(PageBegin::Refused)?;
        if !page_background_ready(sel, &path, &name) {
            return Ok(());
        }
        #[cfg(feature = "dev-tools")]
        sel.witness.check(None);
        sel.page
            .begin_pending(
                &sel.coord,
                sel.spawner,
                #[cfg(feature = "dev-tools")]
                &sel.witness,
            )
            .release(&mut sel.shelf);
        Ok(())
    }

    fn watching<T>(
        &mut self,
        chart: &std::path::Path,
        decision: game::Decision,
        f: impl FnOnce(&mut Self) -> T,
    ) -> (T, game::Decision) {
        if !decision.on() {
            return (f(self), decision);
        }
        let reveal = self.render.reveal_handle();
        let name = file_name(chart);
        let origin = if decision.practice() {
            game::Origin::Read
        } else {
            game::Origin::Load
        };
        self.controls
            .watch_decision(crate::controls::DecisionWatch {
                decision,
                origin,
                reveal: Box::new(move || {
                    let at_step = reveal();
                    if at_step == crate::render_side::AtStep::Revealed {
                        #[cfg(feature = "dev-tools")]
                        crate::dev::stage("decision_end");
                        println!("load: the play screen loads {name}");
                    }
                    at_step
                }),
                failures: self.failures.clone(),
                screen: Some(self.render.recovery_handle()),
                early: self.early_watch(),
                keys: Some(crate::controls::WatchKeys {
                    menu: self.selection.as_ref().map(|s| Arc::clone(&s.menu)),
                    pad: crate::result_input::Pad {
                        receiver: self.result_input.pad.receiver.take(),
                        dropped: self.result_input.pad.dropped,
                    },
                    claim: Box::new(self.render.decision_claimer()),
                    accepted: Box::new(self.render.decision_accepter()),
                }),
            });
        let out = f(self);
        let (decision, keys) = self
            .controls
            .unwatch_decision_keys()
            .unwrap_or((game::Decision::off(), None));
        if let Some(keys) = keys
            && keys.pad.receiver.is_some()
        {
            self.result_input.pad.receiver = keys.pad.receiver;
            self.result_input.pad.dropped = keys.pad.dropped;
        }
        (out, decision)
    }

    pub(crate) fn report_loaded(&mut self, loaded: &Loaded, attempt: &game::Attempt) {
        let Some(page) = self.selection.as_mut().and_then(|s| s.loading.as_mut()) else {
            return;
        };
        page.chart = loaded_chart(std::mem::take(&mut page.chart), attempt);
        let chart = page.chart.clone();
        let loading = self.render.loading();
        loading.report(LoadInput::Score(ready_score(loaded, attempt)), None);
        loading.report(LoadInput::Chart(chart), None);
    }

    fn load_watched(&mut self, loaded: &Loaded) -> Result<Loading, ChartLoadError> {
        self.report_loaded(loaded, &loaded.attempt());
        self.screen_load_failure = None;
        if let Some((driver, mut pump)) = self.adjustments_watched()
            && let Ok(game::Served::Left(_)) = driver.attach_loaded_served(loaded, &mut pump)
        {
            println!("load: cancelled");
            return Ok(Loading::Cancelled);
        }
        let sel = self.selection.as_mut().ok_or(ChartLoadError::NoSelection)?;
        if loaded.section().is_some() {
            // A Start decodes its own: a page bank still waiting is given up.
            if let Some((_, pause)) = sel.page.take_pending() {
                pause.hand_over();
                sel.shelf.stop_awaiting();
            }
        }
        if self.preload_claim.is_none() {
            self.preload_claim = sel.shelf.claim_preload();
        }
        sel.shelf.choose(loaded.path());
        let chosen_at = sel.chosen_at;
        let page = sel.loading.clone();
        #[cfg(feature = "dev-tools")]
        let slow = sel.script.as_mut().and_then(|s| s.slow_load.take());
        let chart = loaded.chart();
        let warnings = loaded.warnings();
        log::info!("loaded the chart ({} warnings)", warnings.len());
        log_file::warnings("chart", warnings.iter());
        log_file::missing_sounds(
            chart
                .sounds
                .iter()
                .filter(|s| s.path.is_none())
                .map(|s| s.name.as_str()),
        );
        let read = self.clock.now();
        let (schedule, feed) = if self.autoplay {
            let made = loaded.autoplay().map_err(ChartLoadError::Autoplay)?;
            let capacity = made.queue_capacity();
            let feed = (
                input::AutoplayInput::new(made.events),
                capacity,
                made.recorded,
            );
            (made.schedule, Some(feed))
        } else {
            (loaded.audio_schedule(), None)
        };
        let screen = self
            .render
            .begin_load(Arc::new(chart.clone()), loaded.section().cloned());
        let rounds = loaded.section().map(|_| schedule.clone());
        let speed = loaded.config().speed;
        let waiting = self.clock.now();
        let sel = self.selection.as_mut().ok_or(ChartLoadError::NoSelection)?;
        let controls = self.controls;
        let render = &self.render;
        let waited = sel.shelf.wait_background(
            loaded.path(),
            &file_name(loaded.path()),
            || cancelled(controls),
            || show_stage(render, page.as_ref(), Stage::Loudness),
        );
        if waited == Loading::Cancelled {
            println!("load: cancelled");
            return Ok(Loading::Cancelled);
        }
        let background = since(waiting, self.clock.now());
        show_stage(
            &self.render,
            page.as_ref(),
            Stage::Sounds { done: 0, files: 0 },
        );
        #[cfg(feature = "dev-tools")]
        if let Some(slow) = slow
            && hold(
                self.controls,
                slow,
                &|| self.render.loading_drawn(),
                &mut |n| println!("dev: presented loading frames: {n}"),
            )
        {
            println!("load: cancelled");
            return Ok(Loading::Cancelled);
        }
        let progress = Arc::new(Progress::new(self.render.loading(), page.clone()));
        let practised = loaded
            .section()
            .and(self.selection.as_ref())
            .and_then(|s| s.page.chart_of(loaded.path()).cloned());
        let mut retried = false;
        let bank = loop {
            let known = speed != bms_model::Speed::NORMAL
                && self.selection.as_ref().is_some_and(|s| s.page.gain_known());
            let mut reused = None;
            if let Some(practised) = practised.as_ref().filter(|_| !known) {
                let bank = match self.page_bank(practised, &progress)? {
                    Got::Ready(bank) => bank,
                    Got::Cancelled => {
                        println!("load: cancelled");
                        return Ok(Loading::Cancelled);
                    }
                    Got::Failed(failure) => return Ok(Loading::Failed(failure)),
                };
                show_stage(&self.render, page.as_ref(), Stage::Loudness);
                match self.page_gain(practised, &bank, loaded.source())? {
                    Got::Ready(()) => {}
                    Got::Cancelled => {
                        println!("load: cancelled");
                        return Ok(Loading::Cancelled);
                    }
                    Got::Failed(failure) => return Ok(Loading::Failed(failure)),
                }
                if speed == bms_model::Speed::NORMAL {
                    reused = Some(bank);
                }
            }
            match self
                .release_banks(reused.as_ref())
                .map_err(ChartLoadError::Audio)?
            {
                game::Served::Left(_) => {
                    println!("load: cancelled");
                    return Ok(Loading::Cancelled);
                }
                game::Served::Done(settled) => {
                    if let Some(failure) = settled.failure() {
                        return Ok(Loading::Failed(failure));
                    }
                }
            }
            if cancelled(self.controls) {
                println!("load: cancelled");
                return Ok(Loading::Cancelled);
            }
            let bank = match reused {
                Some(bank) => bank,
                None => {
                    match self.decode_bank((loaded.path(), chart, true), speed, None, &progress)? {
                        Got::Ready(bank) => bank,
                        Got::Cancelled => {
                            println!("load: cancelled");
                            return Ok(Loading::Cancelled);
                        }
                        Got::Failed(failure) => return Ok(Loading::Failed(failure)),
                    }
                }
            };
            if practised.is_some()
                && speed != bms_model::Speed::NORMAL
                && !self.speed_gain(chart, &bank, &mut retried)?
            {
                drop(bank);
                continue;
            }
            break bank;
        };
        log_file::warnings("sounds", bank.warnings().iter().map(|w| format!("{w:?}")));
        let decoded = self.clock.now();
        self.readmit_early();
        if let Some(claim) = &self.preload_claim {
            claim.promote();
        }
        if self.preload_claim.is_some() {
            self.poll_preload();
        }
        #[cfg(test)]
        if let Some(gate) = self.selection.as_ref().and_then(|s| s.after_bank.as_ref()) {
            gate();
        }
        if cancelled(self.controls) {
            println!("load: cancelled");
            return Ok(Loading::Cancelled);
        }
        let install = self
            .audio
            .control
            .switch(Arc::clone(&bank), audio::BgmSchedule::new(schedule))
            .map_err(ChartLoadError::Audio)?;
        if let game::Served::Left(_) = self.switch_served(install).map_err(ChartLoadError::Audio)? {
            println!("load: cancelled");
            return Ok(Loading::Cancelled);
        }
        self.restorer = rounds.map(|s| game::Restorer::new(self.audio.control.seek_source(), s));
        let engine = self.clock.now();
        let sel = self.selection.as_mut().ok_or(ChartLoadError::NoSelection)?;
        let name = sel
            .screen
            .selected()
            .map_or_else(|| "the chart".to_owned(), |e| file_name(&e.path));
        if let Some(key) = sel.shelf.look_up(chart, &bank, &name, loaded.path())
            && practised.is_none()
        {
            show_stage(&self.render, page.as_ref(), Stage::Loudness);
            match self.measure_scoped(chart, &bank, key, &name, loaded.source())? {
                Got::Ready(m) => {
                    let sel = self.selection.as_mut().ok_or(ChartLoadError::NoSelection)?;
                    sel.shelf.keep_measured(key, m);
                }
                Got::Cancelled => {
                    println!("load: cancelled");
                    return Ok(Loading::Cancelled);
                }
                Got::Failed(failure) => return Ok(Loading::Failed(failure)),
            }
        }
        #[cfg(feature = "dev-tools")]
        crate::dev::print_adjustments("measuring", self.adjust.as_ref());
        let measured = self.clock.now();
        if cancelled(self.controls) {
            println!("load: cancelled");
            return Ok(Loading::Cancelled);
        }
        show_stage(&self.render, page.as_ref(), Stage::Screen);
        #[cfg(test)]
        let (decodes, controls) = (
            self.selection.as_ref().and_then(|s| s.decodes.clone()),
            self.controls,
        );
        wait_chart_load(
            screen,
            &self.render,
            self.adjust.as_mut(),
            &self.input,
            self.controls,
            #[cfg(test)]
            &|| probe(decodes.as_deref(), Probe::Screen, controls, &|| false),
        )
        .map_err(|e| match e {
            ScreenError::Render(r) if r.is_refusal() => {
                ChartLoadError::Screen(ScreenError::Render(r))
            }
            lost => {
                self.screen_load_failure = Some(lost);
                ChartLoadError::ScreenFailed
            }
        })?;
        if self.controls.decision_left() {
            println!("load: cancelled");
            return Ok(Loading::Cancelled);
        }
        #[cfg(feature = "dev-tools")]
        crate::dev::print_adjustments("chart-load", self.adjust.as_ref());
        let ready = self.clock.now();
        #[cfg(feature = "dev-tools")]
        let feed = self.scenario_input(feed);
        if let Some((input, capacity, recorded)) = feed {
            self.input.feed(input, capacity);
            self.recorded.keyboard = recorded;
        }
        self.playback = loaded.playback().cloned();
        self.input.replay(
            loaded
                .playback()
                .map(|p| crate::input_side::ReplayFeed::of(&p.record)),
        );
        self.times = LoadTimes::default();
        self.load_start = chosen_at;
        self.pending_retry = None;
        self.retry_from = None;
        let ms = |from: TimeUs, to: TimeUs| since(from, to).as_millis();
        println!(
            "load: the chart is ready {} ms after its choice (chart {} ms, sounds {} ms, loudness {} ms, audio {} ms, screen {} ms)",
            ms(chosen_at, ready),
            ms(chosen_at, read),
            ms(read, decoded).saturating_sub(background.as_millis()),
            ms(engine, measured) + background.as_millis(),
            ms(decoded, engine),
            ms(measured, ready),
        );
        Ok(Loading::Ready)
    }
}

impl AppRig for PlayerRig<'_> {
    type BankError = ChartLoadError;

    #[cfg(feature = "dev-tools")]
    fn configure(&mut self, config: &mut game::SessionConfig, parts: &mut game::Parts) {
        let Some(sc) = &mut self.scenario else {
            return;
        };
        parts.seeds = Box::new(game::FixedSeeds::new(1));
        let id = parts.transform.id();
        let lane = game::LaneOptionSetting::ALL
            .iter()
            .position(|o| o.option().transform_id() == id)
            .and_then(|i| u8::try_from(i).ok())
            .unwrap_or(0);
        crate::dev::scenario::set_attempt_facts(lane, parts.policy.on_survival_failure());
        let script = self.selection.as_ref().and_then(|s| s.script.as_ref());
        let input = match script.and_then(crate::dev::SelectScript::front) {
            Some(&SelectStep::Play(p)) => p.input,
            Some(&SelectStep::PracticeKey(input)) => input,
            Some(&SelectStep::PracticeSet(goal)) => goal.input,
            _ => {
                sc.chart_input = None;
                return;
            }
        };
        sc.chart_input = Some(input);
        sc.practice = None;
        sc.rounds = 0;
        sc.nearest = None;
        match input {
            InputRef::Auto => {
                config.autoplay = Some(game::AutoKeySounds::Scheduled);
                parts.records = None;
                self.autoplay = true;
            }
            InputRef::Log(_) => {
                config.autoplay = None;
                self.autoplay = false;
            }
        }
    }

    fn choose(&mut self) -> Option<Pick> {
        self.poll_system_sounds();
        self.look()
    }

    fn entered_loading(&mut self, chart: &std::path::Path) {
        #[cfg(feature = "dev-tools")]
        crate::dev::stage("decision_end");
        self.left_selection();
        self.chart_images.renew();
        self.bga.renew();
        self.enter_attempt();
        self.begin_loading_epoch();
        let Some(sel) = &mut self.selection else {
            return;
        };
        sel.chosen_difficulty = chosen_difficulty(sel, chart);
        let page = loading_text(
            sel,
            chart,
            self.autoplay,
            (self.files.choices().lane_option, self.files.assist()),
            None,
        );
        println!("load: the play screen loads {}", file_name(chart));
        let gauge = loading_gauge(sel, self.gauge, None);
        self.render
            .begin_loading(&page, gauge, loading_settings(self.adjust.as_ref()));
        show_stage(&self.render, Some(&page), Stage::Chart);
        sel.loading = Some(page);
    }

    fn load_cancelled(&self) -> bool {
        cancelled(self.controls)
    }

    fn decision_shown(
        &mut self,
        pick: &Pick,
        lifetime: game::DecisionLifetime,
    ) -> Option<game::DecisionShown> {
        let chart = pick.chart();
        let labels = self
            .selection
            .as_ref()
            .and_then(|s| s.screen.selected())
            .filter(|e| e.path == *chart)
            .map(|e| decision_labels(&e.header));
        #[cfg(not(feature = "dev-tools"))]
        let pinned = labels.and_then(|l| {
            let strings = crate::decision_side::decision_strings(&l);
            let revision = crate::decision_side::labels_revision(&l);
            self.render
                .pin_decision(chart, revision, &strings, lifetime.0)
        });
        #[cfg(feature = "dev-tools")]
        let (pinned, built_in) = {
            let wanted = labels.map(|l| {
                (
                    crate::decision_side::labels_revision(&l),
                    crate::decision_side::decision_strings(&l),
                )
            });
            match self.render.pin_decision_or_why(
                chart,
                wanted.as_ref().map(|(r, s)| (*r, s)),
                lifetime.0,
            ) {
                Ok(p) => (Some(p), None),
                Err(why) => (None, Some(why)),
            }
        };
        #[cfg(feature = "dev-tools")]
        if let Some(script) = self.selection.as_mut().and_then(|s| s.script.as_mut())
            && let Some(origin) = script.skin_decision.take()
            && pinned.is_none()
        {
            script.fail_at(
                origin,
                "the decision skin's labels were not pinned at the choice",
            );
            self.controls.close();
        }
        let (slot, shown, timing) = match pinned {
            Some((slot, generation, timing)) => (
                Some((slot, generation)),
                game::DecisionShown::Skin {
                    slot: u8::try_from(slot).unwrap_or(u8::MAX),
                    generation,
                    scene: timing.scene,
                    fadeout: timing.fadeout,
                    input: timing.input,
                },
                timing,
            ),
            None => {
                self.render.begin_decision(lifetime.0);
                (
                    None,
                    game::DecisionShown::BuiltIn,
                    skin_model::DecisionTiming::default(),
                )
            }
        };
        self.decision_claim = Some(crate::decision_side::ShownDecision {
            lifetime: lifetime.0,
            origin: TimeUs(0),
            timing,
            slot,
            #[cfg(feature = "dev-tools")]
            built_in,
        });
        Some(shown)
    }

    fn entered_decision(&mut self, pick: &Pick, d: game::Decision) -> game::Decision {
        #[cfg(feature = "dev-tools")]
        crate::dev::loop_probe::mark("g:entered_decision", 0);
        self.left_selection();
        #[cfg(feature = "dev-tools")]
        crate::dev::loop_probe::mark("g:left_selection_done", 0);
        self.chart_images.renew();
        self.bga.renew();
        self.controls.close_epoch();
        self.controls
            .enter_pad_at(input::PadMeaning::Decision, d.leave_time());
        if let Some(ime) = self.selection.as_ref().and_then(|s| s.ime.as_ref()) {
            ime.set(false);
        }
        let chart = pick.chart();
        let Some(sel) = &mut self.selection else {
            return d;
        };
        sel.chosen_difficulty = chosen_difficulty(sel, chart);
        let playback = match pick {
            Pick::Replay(_, playback) => Some(playback.as_ref()),
            Pick::Play(_) | Pick::Practice(_) => None,
        };
        let page = loading_text(
            sel,
            chart,
            self.autoplay,
            (self.files.choices().lane_option, self.files.assist()),
            playback,
        );
        println!("decision: {} chosen", file_name(chart));
        let shown = page.decision();
        let claimed = self
            .decision_claim
            .as_mut()
            .filter(|c| d.lifetime().is_some_and(|l| l.0 == c.lifetime))
            .map(|c| {
                c.origin = d.origin();
                *c
            });
        #[cfg(feature = "dev-tools")]
        if let (Some(sc), Some(c)) = (&self.scenario, claimed) {
            sc.captures.bind_decision(c.lifetime, c.origin);
        }
        #[cfg(feature = "dev-tools")]
        crate::dev::loop_probe::mark("g:show_decision", 0);
        #[cfg(feature = "dev-tools")]
        crate::dev::transitions::mark_decision_end(&d);
        self.render.show_decision(shown.clone(), claimed);
        sel.decision = Some((shown, file_name(chart)));
        // Source: SF-009
        match self.system_sounds.as_mut() {
            Some(sounds) => sounds.start(&mut self.audio.control, audio::SystemKind::Decide, None),
            None => {
                crate::system_sounds::built_in(&self.audio.control, audio::SystemKind::Decide);
            }
        }
        if matches!(pick, Pick::Play(_) | Pick::Replay(..)) {
            let gauge = loading_gauge(sel, self.gauge, playback);
            self.render
                .begin_loading_held(&page, gauge, loading_settings(self.adjust.as_ref()));
            self.controls
                .set_reveal_withdraw(self.render.reveal_withdrawer());
            if let Some(at) = d.deadline() {
                if self.controls.quitting() {
                    self.render.close_reveal();
                }
                self.render.arm_reveal(at, d.takeover_deadline());
            }
            show_stage(&self.render, Some(&page), Stage::Chart);
            sel.loading = Some(page);
        }
        self.end_early();
        if matches!(pick, Pick::Play(_) | Pick::Replay(..))
            && self.pending.is_some()
            && let Some(lifetime) = d.lifetime()
        {
            let link = crate::play::early::EarlyLink::new(self.render.early_sender());
            let gate = crate::play::early::EarlyGate::new(self.render.early_refusal());
            gate.set_order(self.render.reveal_order(self.render.loading_lifetime()));
            self.early = Some(crate::play::early::EarlyPrep::new(gate, lifetime.0).with_link(link));
        }
        let ((), d) = self.watching(chart, d, |rig| {
            rig.next_window_scene();
            if let Some((driver, mut pump)) = rig.adjustments_watched() {
                let _ = driver.enter_attempt_served(None, &mut pump);
            }
        });
        d
    }

    fn take_decision_takeover(&mut self) -> Option<game::DecisionTakeover> {
        self.render.take_decision_takeover()
    }

    fn decision_taken_over(&mut self, d: &game::Decision) {
        self.controls.decision_taken_over(d);
    }

    #[cfg(feature = "dev-tools")]
    fn decision_revised(&mut self, d: &game::Decision) {
        crate::dev::transitions::mark_decision_end(d);
    }

    fn screen_load_failed(&mut self) -> Option<ScreenError> {
        self.screen_load_failure.take()
    }

    fn begin_recovery(&mut self) {
        self.before_rebuild();
        let _ = self.render.serve_recovery(None, false);
    }

    fn poll_recovery(&mut self, until: TimeUs) -> Option<Result<(), ScreenError>> {
        let left = until.0.saturating_sub(self.clock.now().0).max(0);
        let until = Instant::now() + Duration::from_micros(left.unsigned_abs());
        match self.render.serve_recovery(Some(until), true) {
            crate::render_side::Recovered::Nothing => Some(Ok(())),
            crate::render_side::Recovered::Running => None,
            crate::render_side::Recovered::Answered(answered) => Some(answered),
        }
    }

    fn decision_tick(&mut self, origin: game::Origin) -> Result<(), game::LiveError<ScreenError>> {
        match origin {
            game::Origin::Jobs => self.poll_page()?,
            game::Origin::Loading => {}
            _ => self.poll_preload(),
        }
        self.step_early();
        Ok(())
    }

    fn chart_read(&mut self, loaded: &Loaded) {
        self.begin_early(loaded);
    }

    fn refuse_reveal(&mut self) {
        self.render.refuse_reveal();
    }

    fn early_refusal(&self) -> Option<game::PreparationRefusal> {
        self.early
            .as_ref()
            .and_then(|e| e.gate().refused().or_else(|| e.gate().late_refused()))
    }

    fn deadline_step(&mut self) -> game::StepOutcome {
        match self.render.reveal_at_step() {
            crate::render_side::AtStep::Pending => return game::StepOutcome::Pending,
            crate::render_side::AtStep::Refused => {
                let committed = self.early.as_ref().map(|e| e.gate().commit_reveal());
                let r = match committed {
                    Some(crate::play::early::Committed::Refused(r)) => r,
                    _ => refused_before_reveal(),
                };
                return game::StepOutcome::Refused(r);
            }
            crate::render_side::AtStep::Revealed => {}
        }
        if let Some(e) = &self.early
            && let crate::play::early::Committed::Refused(r) = e.gate().commit_reveal()
        {
            return game::StepOutcome::Refused(r);
        }
        #[cfg(feature = "dev-tools")]
        crate::dev::stage("decision_end");
        self.end_decision();
        if let Some((_, name)) = self.selection.as_ref().and_then(|s| s.decision.as_ref()) {
            println!("load: the play screen loads {name}");
        }
        self.begin_loading_epoch();
        self.controls.open_epoch();
        self.controls.enter_pad(input::PadMeaning::Leave);
        self.controls.next_scene();
        game::StepOutcome::Stepped
    }

    fn closed_epoch(&mut self) {
        self.render.refuse_reveal();
        self.end_decision();
        self.controls.open_epoch();
        self.controls.enter_pad(input::PadMeaning::None);
        if let Some(sel) = &mut self.selection {
            sel.decision = None;
            sel.page.hand_to_page();
        }
    }

    fn decision_presses(&mut self, from: TimeUs) -> game::DecisionPresses {
        let menu = self.selection.as_ref().map(|s| &s.menu);
        take_presses(
            self.controls,
            menu.map(AsRef::as_ref),
            &mut self.result_input.pad,
            from,
        )
    }

    fn claim_decision(&mut self, practice: bool, command: game::DecisionCommand) -> bool {
        self.render.claim_decision(practice, command)
    }

    fn decision_accepted(&mut self, d: &game::Decision, command: game::DecisionCommand) {
        self.render.decision_accepted(d, command);
    }

    fn load_chart(
        &mut self,
        loaded: &Loaded,
        decision: &mut game::Decision,
    ) -> Result<Loading, ChartLoadError> {
        self.chart_images_at_choice(loaded);
        let stepped = decision.stepped();
        let lent = std::mem::replace(decision, game::Decision::off());
        let (loading, served) = self.watching(loaded.path(), lent, |rig| {
            #[cfg(test)]
            hold_load(rig.controls);
            rig.load_watched(loaded)
        });
        *decision = served;
        if decision.stepped() && !stepped {
            self.accepted_at_o1 = None;
        }
        loading
    }

    fn show_refusal(&mut self, refusal: &LoadRefusal<ChartLoadError>) {
        #[cfg(feature = "dev-tools")]
        crate::dev::transitions::game_mark_now("refusal", 0);
        let name = file_name(&refusal.chart);
        let why = Chain(&refusal.reason).to_string();
        println!("select: refused {name}: {why}");
        log::warn!("select: refused {}: {why}", refusal.chart.display());
        let (shown, preset) = match &refusal.reason {
            Refused::Chart(SessionError::Preset(e)) => {
                (format!("{}: {}", refusal.reason, shelf_error_text(e)), true)
            }
            _ => (why, false),
        };
        if let Some(sel) = &mut self.selection {
            #[cfg(feature = "dev-tools")]
            if let Some(script) = &mut sel.script {
                script.refused(Chain(&refusal.reason).to_string());
            }
            sel.refused(&refusal.chart, format!("{name}: {shown}"), preset);
            let images = CursorImages {
                worker: &self.chart_images,
                drawn: self.selection_chart,
            };
            sel.show(&self.render, images, None, self.clock.now());
        }
    }

    fn presets_changed(&mut self, shelf: Result<&game::Shelf, &game::ShelfError>) {
        let (name, error) = shelf_shown(shelf);
        let error = error.map(|(shown, chain)| {
            let line = format!("presets: {chain}");
            eprintln!("{line}");
            log::warn!("{line}");
            shown
        });
        let chosen = shelf
            .ok()
            .map(game::Shelf::chosen_name)
            .filter(|n| *n != self.files.preset());
        if chosen.is_some()
            && let Some(driver) = &self.adjust
        {
            self.files.set_options(driver.options());
        }
        let failed = chosen.is_some_and(|n| {
            let t = self.controls.tuning().get();
            let written = self.files.choose_preset(n, t, self.queue.periods());
            println!("select: preset {n}");
            log::info!("select: preset {n}");
            written.is_err_and(|e| {
                log::warn!("select: player.toml cannot be written: {e}");
                true
            })
        });
        if let Some(sel) = &mut self.selection {
            sel.presets(name, error, shelf.is_ok());
            sel.save_error(self.files.player_error(), failed);
            sel.screen
                .set_bests_preset(shelf.ok().map(|s| s.chosen().clone()));
            sel.refresh_bests();
        }
        self.feed_settings();
        if let Some(sel) = &mut self.selection {
            let images = CursorImages {
                worker: &self.chart_images,
                drawn: self.selection_chart,
            };
            sel.show(&self.render, images, None, self.clock.now());
        }
    }

    fn left_chart(&mut self) -> Result<(), game::LiveError<ScreenError>> {
        self.end_early();
        self.preload_claim = None;
        self.chart_images.forget();
        self.bga.forget();
        let looks = looks!(self);
        let Some(sel) = &mut self.selection else {
            return Ok(());
        };
        sel.coord.advance(game::coord::Scope::Choice);
        sel.page
            .leave(Some(&mut sel.shelf), &mut || looks.terminal())
            .failure()
            .map_or(Ok(()), |f| Err(game::LiveError::Load(f)))
    }

    fn entered_selection(&mut self) {
        self.input.idle();
        self.leave_result();
        self.preload_claim = None;
        self.reimport.cancel();
        #[cfg(feature = "dev-tools")]
        self.finish_result(crate::dev::scenario::Leaving::Left);
        self.chart_images.drop_images();
        self.bga.drop_images();
        self.result_skin.drop_images();
        self.enter_scene();
        #[cfg(feature = "dev-tools")]
        if let Some(sc) = &self.scenario {
            sc.pad.entered_selection();
        }
        if let Some(driver) = &mut self.adjust {
            driver.invalidate();
        }
        self.show_cursor(true);
        let launching = self.render.launch_ended().is_none();
        recover(
            &mut self.result_input,
            if launching {
                Owner::None
            } else {
                Owner::Select
            },
            &self.input,
            &mut self.in_play,
            &mut self.end_page,
            self.selection.as_mut().map(|s| &mut s.shelf),
        );
        if launching {
            self.result_input.withhold();
        }
        self.render.clear_end();
        self.render.clear_loading();
        self.feed_settings();
        if let Some(sel) = &mut self.selection {
            let now = self.clock.now();
            let images = CursorImages {
                worker: &self.chart_images,
                drawn: self.selection_chart,
            };
            sel.rest_entered(images, now);
            sel.entered(now);
            sel.panels(self.panels.as_ref(), now);
            self.render.enter_selection(sel.feed.lifetime);
            sel.pointer.enter(sel.feed.lifetime);
            println!("select: {} charts listed", sel.screen.listed());
            sel.show(&self.render, images, None, now);
        }
        let PlayerRig {
            system_sounds,
            audio,
            controls,
            input,
            failures,
            ..
        } = self;
        let controls: &crate::controls::Controls = controls;
        if let Some(sounds) = system_sounds {
            // Source: SF-011
            sounds.enter_selection(&mut audio.control, || {
                crate::play::run_ends(controls, input, failures)
            });
        }
    }

    fn entry_ended(&mut self) -> bool {
        self.system_sounds
            .as_mut()
            .is_some_and(crate::system_sounds::SystemSounds::take_entry_end)
    }

    fn recovered_selection(&mut self) {
        let Some(sel) = &mut self.selection else {
            return;
        };
        sel.dirty = true;
        let images = CursorImages {
            worker: &self.chart_images,
            drawn: self.selection_chart,
        };
        sel.show(&self.render, images, None, self.clock.now());
    }

    fn practice_read(
        &mut self,
        loaded: &Loaded,
        decision: &mut game::Decision,
    ) -> Result<Loading, ChartLoadError> {
        let sel = self.selection.as_mut().ok_or(ChartLoadError::NoSelection)?;
        let chart = crate::page_jobs::PageChart {
            path: loaded.path().to_owned(),
            chart: Arc::new(loaded.chart().clone()),
            name: file_name(loaded.path()),
            rate: sel.rate,
        };
        sel.page.defer(chart, decision.on());
        match self.begin_page_when_ready() {
            Ok(()) => Ok(Loading::Ready),
            Err(PageBegin::Failed(failure)) => Ok(Loading::Failed(failure)),
            Err(PageBegin::Refused(e)) => Err(ChartLoadError::Audio(e)),
        }
    }

    fn poll_page(&mut self) -> Result<(), game::LiveError<ScreenError>> {
        self.gate_preload();
        match self.begin_page_when_ready() {
            Ok(()) => {}
            Err(PageBegin::Failed(failure)) => return Err(game::LiveError::Load(failure)),
            Err(PageBegin::Refused(e)) => {
                crate::loudness::log_line(
                    &format!("practice: the page's bank cannot begin ({e}); a Start decodes it"),
                    true,
                );
                if let Some(sel) = &mut self.selection
                    && let Some((_, pause)) = sel.page.take_pending()
                {
                    pause.release(&mut sel.shelf);
                }
            }
        }
        let Some(sel) = &mut self.selection else {
            return Ok(());
        };
        sel.page
            .poll(&sel.coord, sel.spawner, &mut sel.shelf)
            .map_err(game::LiveError::Load)?;
        self.poll_preload();
        Ok(())
    }

    fn start_ready(&mut self) -> Result<(), String> {
        let now = self.clock.now();
        self.skin.ready().inspect_err(|notice| {
            println!("practice: not started: {notice}");
        })?;
        if let Some(sel) = self.selection.as_mut() {
            sel.chosen_at = now;
            self.ready_figure_due = true;
            #[cfg(feature = "dev-tools")]
            crate::dev::stages_begin(self.clock, now);
        }
        Ok(())
    }

    fn entered_practice(&mut self, screen: &PracticeScreen) {
        let quit = self.finish_reimport();
        self.leave_result();
        self.preload_claim = None;
        self.gate_preload();
        #[cfg(feature = "dev-tools")]
        self.finish_result(crate::dev::scenario::Leaving::Left);
        self.result_skin.drop_images();
        self.enter_scene();
        self.left_selection();
        self.show_cursor(true);
        recover(
            &mut self.result_input,
            Owner::Practice,
            &self.input,
            &mut self.in_play,
            &mut self.end_page,
            self.selection.as_mut().map(|s| &mut s.shelf),
        );
        self.render.clear_end();
        self.render.clear_loading();
        if let Some(sel) = &mut self.selection {
            sel.loading = None;
        }
        if let Some(ime) = self.selection.as_ref().and_then(|s| s.ime.as_ref()) {
            ime.set(false);
        }
        if quit {
            println!("practice: left before the page: the quit key");
            return;
        }
        match screen.notice() {
            Some(why) => println!("practice: refused: {why}"),
            None => println!("practice: on the practice screen"),
        }
        self.show_practice(screen);
    }

    fn show_practice(&mut self, screen: &PracticeScreen) {
        if let Some(sel) = &mut self.selection {
            sel.practice_speed = screen.speed();
        }
        let name = self
            .selection
            .as_ref()
            .and_then(|s| s.screen.selected())
            .map_or_else(String::new, |e| {
                e.header.title.clone().unwrap_or_else(|| file_name(&e.path))
            });
        let page = crate::practice_page::page(screen, &name);
        self.render.send(RenderMsg::PracticePage(Box::new(page)));
        #[cfg(feature = "dev-tools")]
        if let Some(sc) = &mut self.scenario {
            sc.practice = Some(screen.clone());
            sc.shown = true;
        }
    }

    fn take_preset_step(&mut self) -> Option<game::PresetStep> {
        self.selection.as_mut()?.preset_steps.pop_front()
    }

    fn panel_settings(&mut self, player: &mut game::PlayerSettings) {
        self.files.choices().apply_to(player);
        let options = self
            .adjust
            .as_ref()
            .map(game::AdjustDriver::options)
            .or_else(|| self.files.play_options());
        if let Some(options) = options {
            player.set_options(&options);
        }
    }

    fn selection_wake(&self) -> Option<TimeUs> {
        let sel = self.selection.as_ref()?;
        let slice = i64::try_from(crate::play::IMAGE_SLICE.as_micros()).unwrap_or(i64::MAX);
        let slice_from_now = || TimeUs(self.clock.now().0.saturating_add(slice));
        let images = self.selection_chart;
        let waiting = ((images && self.chart_images.cursor_waiting())
            || self.song_preview.waiting())
        .then(slice_from_now);
        [
            images.then(|| sel.rest_due()).flatten(),
            waiting,
            self.song_preview.due(),
        ]
        .into_iter()
        .flatten()
        .min()
    }

    fn take_practice(&mut self) -> Option<PracticeInput> {
        if let Some(input) = self.result_input.take_practice() {
            return Some(input);
        }
        #[cfg(feature = "dev-tools")]
        if self.script_practice() {
            return self.result_input.take_practice();
        }
        None
    }
}

impl Selection {
    fn entered(&mut self, now: TimeUs) {
        self.entered_at = now;
        self.feed.enter(now);
        // Source: SF-012
        self.cues.entered();
        self.panel_edits.clear();
        self.panel_cover = game::CoverKind::Sudden;
        self.loading = None;
        self.screen.end_composition();
        self.shelf.release();
        if let Some(ime) = &self.ime {
            ime.set(self.screen.searching());
        }
        self.refresh();
    }
}

fn wait_chart_load(
    screen: crate::render_side::PendingLoad,
    render: &RenderLink,
    mut adjust: Option<&mut game::AdjustDriver>,
    input: &crate::input_side::InputLink,
    controls: &crate::controls::Controls,
    #[cfg(test)] on_serve: &dyn Fn(),
) -> Result<(), ScreenError> {
    screen.wait_serving(render, || {
        #[cfg(test)]
        on_serve();
        #[cfg(feature = "dev-tools")]
        crate::dev::press_due(controls, crate::dev::LoadPhase::ChartLoad);
        crate::play::serve_adjustments(adjust.as_deref_mut(), input, controls.tuning());
        controls.look().is_some_and(game::Verdict::leaves)
    })
}

#[cfg(all(test, feature = "dev-tools"))]
mod job_tests;

#[cfg(all(test, feature = "dev-tools"))]
pub(crate) mod image_tests;

mod page_start;
use page_start::Got;

#[cfg(test)]
pub(crate) mod tests {
    #[cfg(feature = "dev-tools")]
    mod pointer;
    #[cfg(feature = "dev-tools")]
    mod previews;

    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use bms_model::TimeUs;
    use game::DataRoot;

    use super::{CursorImages, Selection, chosen_chart};
    use crate::result_input::{Pad, ResultInput};
    use crate::select::{MenuInput, MenuKey, MenuQueue, SelectScreen};
    use crate::shelf::{Shelf, open};

    fn entry(header: library::Header, bga: bool) -> library::ChartEntry {
        library::ChartEntry {
            ln_mode: None,
            path: std::path::PathBuf::from("a.bms"),
            size: 0,
            mtime_ns: 0,
            sha256: [0; 32],
            md5: [0; 16],
            header,
            random: false,
            bga,
            summary: None,
            tempo_main: None,
            facts: None,
            rank: None,
            images: None,
            info: None,
            difficulty: 0,
        }
    }

    pub(crate) struct F2Side {
        set: input::SourceSet,
        reader: game::adjustment::PresentationReader,
    }

    impl F2Side {
        pub(crate) fn new() -> (game::AdjustDriver, Self) {
            use game::{
                AdjustDriver, AdjustmentConfig, Covers, DeviceSettings, HiSpeedSettings,
                KeyConfigs, PlayOptions, SpeedMode,
            };
            use input::{DeviceId, DeviceKind, PresentationFocus, SourceConfig, SourceSet};

            let device = DeviceSettings::default();
            let keys = KeyConfigs {
                keyboard: device.keyboard.clone(),
                controller: device.controller.clone(),
                controller_device: None,
            };
            let plan = AdjustmentConfig::default().plan(&keys, None, None).unwrap();
            let options = PlayOptions::new(
                HiSpeedSettings {
                    mode: SpeedMode::Classic,
                    classic_hispeed_x100: 320,
                    green_target: 300,
                    ..HiSpeedSettings::default()
                },
                Covers::default(),
            )
            .unwrap();
            let (driver, tap, reader) = AdjustDriver::new(&plan, options, 0).unwrap();
            let mut set = SourceSet::new(SourceConfig {
                max_devices: 2,
                max_sources: 2,
                max_held: 8,
                queue_capacity: 64,
                max_arrivals: 2,
            })
            .unwrap();
            set.set_presentation_focus(PresentationFocus::new());
            set.begin_batch(TimeUs(0));
            set.connect(DeviceId(1), DeviceKind::Keyboard);
            set.end_batch(TimeUs(1));
            set.set_adjustment(tap);
            (driver, Self { set, reader })
        }

        pub(crate) fn press(&mut self) {
            const F2: u32 = 0x3C;
            let packet = |value| input::Packet {
                device: input::DeviceId(1),
                control: eval::ControlId(F2),
                value,
                background: false,
            };
            self.set.begin_batch(TimeUs(10_000));
            self.set.packet(&packet(1));
            self.set.packet(&packet(0));
            self.set.end_batch(TimeUs(10_001));
            self.set.tick_presentation(TimeUs(11_000));
        }

        pub(crate) fn published(&mut self) -> bool {
            let deadline = Instant::now() + Duration::from_secs(60);
            loop {
                if Self::stepped(self.reader.read()) {
                    return true;
                }
                if Instant::now() >= deadline {
                    return false;
                }
                std::thread::sleep(Duration::from_millis(2));
            }
        }

        pub(crate) fn stepped(snapshot: &game::adjustment::PresentationSnapshot) -> bool {
            snapshot.options.hispeed().classic_hispeed_x100 == 345
        }
    }

    #[test]
    fn an_adjustment_during_the_charts_load_is_published_before_it_ends() {
        let (mut driver, mut f2) = F2Side::new();
        let controls = Arc::new(crate::controls::Controls::new(input::QpcClock::start()));
        let (_hook, input) = crate::input_side::link(
            Arc::clone(&controls),
            crate::input_side::Mode::Clock,
            input::Waker::new().unwrap(),
        );
        let mut render = crate::render_side::tests::Installers::default().spawn_bare();
        render.set_timeouts(Duration::from_secs(120), Duration::from_secs(5));
        let (answer, rx) = std::sync::mpsc::sync_channel(1);
        let load = crate::render_side::PendingLoad::answered_on(rx);
        let side = std::thread::spawn(move || {
            f2.press();
            let published = f2.published();
            answer.send(Ok(())).unwrap();
            published
        });
        super::wait_chart_load(load, &render, Some(&mut driver), &input, &controls, &|| {})
            .unwrap();
        assert!(side.join().unwrap(), "not published while the load waited");
        assert!(F2Side::stepped(&driver.snapshot()));
        render.exit();
    }

    #[test]
    fn the_chosen_charts_level_comes_from_its_entry() {
        let level = |text: Option<&str>| {
            let header = library::Header {
                playlevel: text.map(str::to_owned),
                ..library::Header::default()
            };
            chosen_chart(&entry(header, false), bms_model::AssistOptions::NONE).play_level
        };
        assert_eq!(level(Some("12")), Some(12));
        assert_eq!(level(Some("１２")), Some(0));
        assert_eq!(level(Some("12+")), Some(0));
        assert_eq!(level(None), Some(0));
    }

    #[test]
    fn the_chosen_charts_difficulty_and_bga_come_from_its_entry() {
        let chosen = |stored, bga| {
            let header = library::Header {
                difficulty: Some("2".to_owned()),
                ..library::Header::default()
            };
            let c = chosen_chart(
                &library::ChartEntry {
                    difficulty: stored,
                    ..entry(header, bga)
                },
                bms_model::AssistOptions::NONE,
            );
            (c.difficulty, c.bga)
        };
        assert_eq!(chosen(4, true), (Some(4), Some(true)));
        assert_eq!(chosen(5, false), (Some(5), Some(false)));
        assert_eq!(chosen(0, false), (Some(0), Some(false)));
    }

    #[test]
    fn the_chosen_charts_length_and_tempos_come_from_its_summary() {
        let mut e = entry(library::Header::default(), false);
        assert_eq!(
            chosen_chart(&e, bms_model::AssistOptions::NONE).length_us,
            None
        );
        assert_eq!(
            chosen_chart(&e, bms_model::AssistOptions::NONE).last_note_end,
            None
        );
        assert_eq!(chosen_chart(&e, bms_model::AssistOptions::NONE).tempo, None);
        assert_eq!(chosen_chart(&e, bms_model::AssistOptions::NONE).main, None);
        let bpm = |b: i64| bms_model::Tempo::from_milli(b * 1_000).unwrap();
        e.summary = Some(bms_model::ChartSummary {
            taps: 1,
            longs: 0,
            mines: 0,
            length: bms_model::TimeUs(125_400_000),
            last_note_end: bms_model::TimeUs(120_000_000),
            tempo_start: bpm(120),
            tempo_min: bpm(60),
            tempo_max: bpm(240),
        });
        e.tempo_main = Some(bpm(180));
        assert_eq!(
            chosen_chart(&e, bms_model::AssistOptions::NONE).length_us,
            Some(bms_model::TimeUs(125_400_000))
        );
        assert_eq!(
            chosen_chart(&e, bms_model::AssistOptions::NONE).last_note_end,
            Some(bms_model::TimeUs(120_000_000))
        );
        assert_eq!(
            chosen_chart(&e, bms_model::AssistOptions::NONE).main,
            Some(bpm(180))
        );
        let fast = bms_model::Speed::from_twentieths(30).unwrap();
        let practice =
            super::practice_start(chosen_chart(&e, bms_model::AssistOptions::NONE), fast);
        assert_eq!(practice.tempo.map(|t| t.speed), Some(fast));
        assert_eq!(practice.main, None);
        assert_eq!(
            chosen_chart(&e, bms_model::AssistOptions::NONE).tempo,
            Some(bms_model::TempoMeta {
                initial: bpm(120),
                min: bpm(60),
                max: bpm(240),
                speed: bms_model::Speed::NORMAL,
            })
        );
    }

    #[test]
    fn a_main_referenced_loading_frame_equals_ready() {
        use crate::loading_state::{LifetimeState, LoadInput};
        use crate::loading_text::{ChosenChart, LoadingText, Stage};
        let dir = tempfile::tempdir().unwrap();
        let songs = dir.path().join("songs");
        std::fs::create_dir_all(&songs).unwrap();
        let text = "#BPM 120\n#BPM01 150.5\n#BPM02 200\n#00108:01\n#00111:01\n\
                    #00211:0101\n#00308:02\n#00311:01\n";
        std::fs::write(songs.join("a.bms"), text).unwrap();
        let (lib, _) = library::Library::open(&dir.path().join("library.db")).unwrap();
        lib.scan(
            std::slice::from_ref(&songs),
            library::ScanOptions::default(),
        )
        .unwrap()
        .finish()
        .unwrap();
        let chosen = chosen_chart(
            &lib.charts().unwrap().remove(0),
            bms_model::AssistOptions::NONE,
        );
        let hispeed = game::HiSpeedSettings {
            reference: game::HiSpeedReference::Main,
            ..game::HiSpeedSettings::default()
        };
        let covers = game::Covers {
            sudden: game::Cover {
                amount: 250,
                on: true,
            },
            lift: game::Cover {
                amount: 100,
                on: true,
            },
            ..game::Covers::default()
        };
        let lead_in = TimeUs(-2_000_000);
        let mut adjust = game::adjustment::Adjustment::new(
            game::PlayOptions::new(hispeed, covers).unwrap(),
            game::adjustment::ControlRoles::default(),
            lead_in,
            0,
        );
        let settings = adjust.snapshot();
        let loading = |chart: ChosenChart| {
            let text = LoadingText {
                chart,
                ..LoadingText::default()
            };
            let update = LifetimeState::new(1, TimeUs(0), &text, None, Some(settings))
                .apply(LoadInput::Stage(Stage::Chart));
            crate::render_side::loading_frame_of(
                1,
                TimeUs(0),
                Some(&update),
                None,
                0,
                skin_model::AppReadouts::LAUNCH,
            )
            .readouts
        };
        let first = loading(chosen.clone());
        let loaded =
            bms_parser::load_bms(text.as_bytes(), &songs, &bms_parser::LoadOptions::default())
                .unwrap();
        let tempo = game::AttemptTempo::prepare(&loaded.chart, None);
        adjust
            .attach(lead_in, tempo.references().ok(), tempo.speed(), &tempo)
            .unwrap();
        let s = adjust.snapshot();
        let head = TimeUs(lead_in.0 + s.display_offset_us);
        let (_, ready) = render::presentation::frame(
            &s,
            game::adjustment::TempoMap::bpm_at(&tempo, head),
            tempo.references().ok(),
            tempo.speed(),
            true,
        );
        assert!(ready.hispeed_x100.is_some(), "{ready:?}");
        assert!(ready.duration_variants.iter().all(Option::is_some));
        assert_eq!(
            (
                first.bpm_current_x100,
                first.hispeed_x100,
                first.duration,
                first.duration_variants
            ),
            (
                ready.bpm_current_x100,
                ready.hispeed_x100,
                ready.duration,
                ready.duration_variants
            )
        );
        let practice = loading(super::practice_start(chosen, bms_model::Speed::NORMAL));
        let [_, _, main, main_uncovered, ..] = practice.duration_variants;
        assert_eq!(
            (
                practice.hispeed_x100,
                practice.duration,
                main,
                main_uncovered
            ),
            (None, None, None, None)
        );
    }

    #[cfg(feature = "dev-tools")]
    #[test]
    fn a_slow_load_holds_until_its_checkpoints_show_frames_following() {
        let controls = crate::controls::Controls::new(input::QpcClock::start());
        let began = Instant::now();
        let drawn = || {
            let ms = u64::try_from(began.elapsed().as_millis()).unwrap();
            if ms < 300 { 0 } else { 1 + (ms - 300) / 40 }
        };
        let slow = crate::dev::SlowLoad {
            ms: 0,
            quit: false,
            close: false,
        };
        let mut reported = Vec::new();
        assert!(!super::hold(&controls, slow, &drawn, &mut |n| reported.push(n)));
        assert!(
            crate::dev::checkpoints::frames_follow(&reported),
            "{reported:?}"
        );
        assert!(began.elapsed() < Duration::from_secs(600));
    }

    #[test]
    fn a_chart_is_admitted_only_once_its_skin_is_installed() {
        use std::sync::atomic::Ordering;

        use crate::menu_screen::LineStyle;
        use crate::render_side::SkinState;
        use crate::render_side::tests::{Installers, bundle, wait_until};

        let notice = |sel: &Selection| {
            let page = sel.screen.page("");
            page.lines
                .into_iter()
                .find(|l| l.style == LineStyle::Notice)
                .map(|l| l.text)
                .unwrap_or_default()
        };

        let dir = tempfile::tempdir().unwrap();
        let mut sel = selection(dir.path());
        let screens = Installers::default();
        let render = screens.spawn_bare();
        let mut skin = SkinState::Ready;
        let choose = |sel: &mut Selection, skin: &mut SkinState, keys: &[MenuKey]| {
            for key in keys {
                sel.menu.push(MenuInput::Key(*key));
            }
            let chosen = sel.drain(&mut Pad::default());
            let began = Instant::now();
            let worker = crate::chart_images::ChartImageWorker::default();
            let images = CursorImages {
                worker: &worker,
                drawn: false,
            };
            let admitted = sel.admit(chosen, skin, &render, images, TimeUs(0));
            assert!(began.elapsed() < Duration::from_secs(1), "a look waited");
            if admitted.is_none() {
                sel.screen.notice_shown();
            }
            admitted
        };

        screens.hold_install.store(true, Ordering::Release);
        skin.select(&render, Some(bundle()));
        assert!(choose(&mut sel, &mut skin, &[MenuKey::Enter]).is_none());
        assert_eq!(notice(&sel), "スキンを準備しています");
        assert!(choose(&mut sel, &mut skin, &[MenuKey::Down, MenuKey::Enter]).is_none());
        screens.hold_install.store(false, Ordering::Release);
        assert!(wait_until(|| screens.log().len() == 2));
        let admitted = choose(&mut sel, &mut skin, &[MenuKey::Enter]).expect("installed");
        assert_eq!(played(admitted).file_name().unwrap(), "b.bms");

        screens.refuse_install.store(true, Ordering::Release);
        skin.select(&render, Some(bundle()));
        assert!(wait_until(|| screens.log().len() == 4));
        assert!(choose(&mut sel, &mut skin, &[MenuKey::Enter]).is_none());
        let refused = notice(&sel);
        assert!(
            refused.contains("the skin cannot be installed"),
            "{refused}"
        );
        assert!(choose(&mut sel, &mut skin, &[MenuKey::Up, MenuKey::Enter]).is_none());
        assert_eq!(skin.ready(), Err(refused));
        render.exit();
        assert_eq!(
            screens.log(),
            ["1 install 1", "1 commit 1", "1 refuse 2", "1 discard"]
        );
    }

    fn played(pick: game::Pick) -> std::path::PathBuf {
        match pick {
            game::Pick::Play(path) => path,
            other @ (game::Pick::Practice(_) | game::Pick::Replay(..)) => panic!("{other:?}"),
        }
    }

    fn selection(dir: &std::path::Path) -> Selection {
        let mut sel = unlisted(dir, |library, charts| {
            Shelf::new(
                library,
                charts,
                Duration::from_secs(60),
                None,
                &crate::shelf::tests::coordinator(),
            )
        });
        // The scan pass runs in the OS background mode, which a loaded machine
        // starves for seconds: this bound only catches a pass that never lists the charts.
        let begun = Instant::now();
        while sel.screen.listed() < 3 {
            assert!(
                begun.elapsed() < Duration::from_secs(600),
                "the charts were not listed"
            );
            sel.shelf.poll(Instant::now());
            sel.refresh();
            std::thread::sleep(Duration::from_millis(10));
        }
        sel
    }

    fn unlisted(
        dir: &std::path::Path,
        shelf: impl FnOnce(library::Library, Vec<std::path::PathBuf>) -> Shelf,
    ) -> Selection {
        let charts = dir.join("charts");
        std::fs::create_dir_all(&charts).unwrap();
        for (file, title, artist) in [("a", "A", "Z"), ("b", "B", "Y"), ("c", "C", "X")] {
            let text =
                format!("#TITLE {title}\n#ARTIST {artist}\n#BPM 120\n#00138:01\n#00111:01\n");
            std::fs::write(charts.join(format!("{file}.bms")), text).unwrap();
        }
        let (library, _) = open(&DataRoot::new(dir.join("data"))).unwrap();
        let shelf = shelf(library, vec![charts.clone()]);
        let mut screen = SelectScreen::new(vec![charts]);
        screen.show_all();
        Selection {
            shelf,
            screen,
            menu: Arc::new(MenuQueue::default()),
            pointer: crate::pointer::PointerPass::default(),
            dropped_pointer: 0,
            feed: crate::selection_skin::SkinFeed::default(),
            preset_refusal: false,
            ime: None,
            rate: 48_000,
            chosen_at: TimeUs(0),
            loading: None,
            chosen_difficulty: None,
            decision: None,
            practicing: false,
            practice_speed: bms_model::Speed::NORMAL,
            entered_at: TimeUs(0),
            dirty: false,
            search_pending: false,
            preset_steps: std::collections::VecDeque::new(),
            covers_turned: [false; 3],
            panel_edits: Vec::new(),
            panel_cover: game::CoverKind::Sudden,
            panel_view: None,
            volumes_set: [None; 3],
            #[cfg(feature = "dev-tools")]
            act_origin: crate::dev::present_shot::VolumeOrigin::Other,
            cues: crate::select::SelectCues::default(),
            #[cfg(feature = "dev-tools")]
            script: None,
            coord: crate::shelf::tests::coordinator(),
            spawner: game::coord::Spawner::SYSTEM,
            page: crate::page_jobs::PageJobs::new(Arc::new(crate::priority::Unchanged)),
            rest: crate::selection::CursorRest::default(),
            graphs: crate::preview_graphs::GraphCache::default(),
            replays: crate::replay_cache::ReplayCache::default(),
            prefetch: crate::selection::EntryPrefetch::default(),
            decodes: None,
            after_bank: None,
            unload_fault: None,
            #[cfg(feature = "dev-tools")]
            witness: crate::bank_witness::BankWitness::new(),
        }
    }

    #[test]
    fn the_screen_lists_no_chart_of_another_mode() {
        let dir = tempfile::tempdir().unwrap();
        let charts = dir.path().join("charts");
        std::fs::create_dir_all(&charts).unwrap();
        std::fs::write(charts.join("five.bms"), "#TITLE F\n#00111:01\n").unwrap();
        std::fs::write(charts.join("two.bms"), "#TITLE T\n#00118:01\n#00121:01\n").unwrap();
        let mut sel = selection(dir.path());
        let begun = Instant::now();
        while sel.shelf.status() == "スキャン中" {
            assert!(begun.elapsed() < Duration::from_secs(600), "no pass ended");
            sel.shelf.poll(Instant::now());
            std::thread::sleep(Duration::from_millis(10));
        }
        sel.refresh();
        assert_eq!(sel.screen.listed(), 3);
    }

    #[test]
    fn an_order_change_is_searched_before_the_keys_after_it() {
        let dir = tempfile::tempdir().unwrap();
        let mut sel = selection(dir.path());
        for key in [MenuKey::Order, MenuKey::Down, MenuKey::Enter] {
            sel.menu.push(MenuInput::Key(key));
        }
        let chosen = sel.drain(&mut Pad::default()).expect("Enter chooses");
        assert_eq!(played(chosen).file_name().unwrap(), "c.bms");
    }

    #[test]
    fn a_tables_levels_and_charts_list_and_its_chart_plays() {
        let dir = tempfile::tempdir().unwrap();
        let mut sel = selection(dir.path());
        let listed = sel
            .shelf
            .search(&library::Search {
                text: "",
                sort: library::Sort::Title,
                by_folder: false,
                limit: 10,
            })
            .unwrap();
        let md5 = |title: &str| {
            let e = listed
                .iter()
                .find(|e| e.header.title.as_deref() == Some(title));
            e.unwrap()
                .md5
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect::<String>()
        };
        let header = library::tables::Header::parse(
            br#"{"name": "T", "symbol": "*", "level_order": ["2", "1"]}"#,
        )
        .unwrap();
        let data = format!(
            r#"[{{"level": "3", "md5": "{c}"}}, {{"level": "1", "md5": "{a}"}},
               {{"level": "2", "md5": "{b}"}}, {{"level": "2", "md5": "{unknown}"}}]"#,
            a = md5("A"),
            b = md5("B"),
            c = md5("C"),
            unknown = "ab".repeat(16),
        );
        let table = header.with_data(data.as_bytes()).unwrap().table;
        sel.screen.set_tables(vec![table]);
        let rows = |sel: &Selection| {
            let after = sel.screen.selectable().saturating_sub(1);
            let view = sel.screen.view(0, after, false);
            view.rows
                .into_iter()
                .map(|r| match r.kind {
                    skin_model::RowKind::Folder { charts } => format!("{} {charts}", r.title),
                    _ => r.title,
                })
                .collect::<Vec<_>>()
        };
        let press = |sel: &mut Selection, keys: &[MenuKey]| {
            for &key in keys {
                sel.menu.push(MenuInput::Key(key));
            }
            sel.drain(&mut Pad::default())
        };
        assert!(press(&mut sel, &[MenuKey::Escape]).is_none());
        assert_eq!(rows(&sel), ["", "T 3", "A", "B", "C"]);
        assert!(press(&mut sel, &[MenuKey::Down, MenuKey::Enter]).is_none());
        assert_eq!(rows(&sel), ["*2 1", "*1 1", "*3 1"]);
        assert_eq!(
            sel.screen.view(0, 0, false).place,
            skin_model::SelectionPlace::Folder(vec!["T".to_owned()])
        );
        assert!(press(&mut sel, &[MenuKey::Enter]).is_none());
        assert_eq!(rows(&sel), ["B"]);
        let chosen = played(press(&mut sel, &[MenuKey::Enter]).expect("Enter chooses"));
        assert_eq!(chosen.file_name().unwrap(), "b.bms");
        assert_eq!(
            super::chosen_difficulty(&sel, &chosen).map(|(path, _)| path),
            Some(chosen)
        );
    }

    fn table_selection(dir: &std::path::Path, header: &str, levels: &[(&str, &str)]) -> Selection {
        let mut sel = selection(dir);
        let listed = sel
            .shelf
            .search(&library::Search {
                text: "",
                sort: library::Sort::Title,
                by_folder: false,
                limit: 10,
            })
            .unwrap();
        let md5 = |title: &str| match listed
            .iter()
            .find(|e| e.header.title.as_deref() == Some(title))
        {
            Some(e) => e.md5.iter().map(|b| format!("{b:02x}")).collect(),
            None => title.to_owned(),
        };
        let data = levels
            .iter()
            .map(|(level, chart)| format!(r#"{{"level": "{level}", "md5": "{}"}}"#, md5(chart)))
            .collect::<Vec<_>>()
            .join(", ");
        let header = library::tables::Header::parse(header.as_bytes()).unwrap();
        let table = header.with_data(format!("[{data}]").as_bytes()).unwrap();
        sel.screen.set_tables(vec![table.table]);
        assert!(keys(&mut sel, &[MenuKey::Escape]).is_none());
        sel
    }

    fn table_rows(sel: &Selection) -> Vec<String> {
        let before = sel.screen.cursor();
        let after = sel.screen.selectable().saturating_sub(before + 1);
        let view = sel.screen.view(before, after, false);
        view.rows
            .into_iter()
            .map(|r| match r.kind {
                skin_model::RowKind::Folder { charts } => format!("{} {charts}", r.title),
                _ => r.title,
            })
            .collect()
    }

    fn assert_not_entered(sel: &mut Selection) {
        let rows = table_rows(sel);
        let cursor = sel.screen.cursor();
        let place = sel.screen.view(0, 0, false).place;
        took(sel);
        assert!(keys(sel, &[MenuKey::Enter]).is_none());
        assert_eq!(table_rows(sel), rows);
        assert_eq!(sel.screen.cursor(), cursor);
        assert_eq!(sel.screen.view(0, 0, false).place, place);
        assert_eq!(
            sel.screen.page("").lines[2].text,
            crate::ui_text::Label::EmptyPlace.text(),
            "the notice"
        );
        assert_eq!(took(sel), [0; 6], "no f-open");
    }

    #[test]
    fn a_table_level_listing_no_chart_is_not_entered() {
        let dir = tempfile::tempdir().unwrap();
        let unknown = "ab".repeat(16);
        let mut sel = table_selection(
            dir.path(),
            r#"{"name": "T", "symbol": "*", "level_order": ["1", "?"]}"#,
            &[("1", "A"), ("?", &unknown)],
        );
        assert!(keys(&mut sel, &[MenuKey::Down, MenuKey::Enter]).is_none());
        assert!(keys(&mut sel, &[MenuKey::Down]).is_none());
        assert_eq!(table_rows(&sel), ["*1 1", "*? 0"]);
        assert_eq!(sel.screen.cursor(), 1);
        assert_not_entered(&mut sel);
    }

    #[test]
    fn a_table_with_no_level_is_not_entered() {
        let dir = tempfile::tempdir().unwrap();
        let mut sel = table_selection(dir.path(), r#"{"name": "E", "symbol": "*"}"#, &[]);
        assert!(keys(&mut sel, &[MenuKey::Down]).is_none());
        assert_eq!(table_rows(&sel), ["", "E 0", "A", "B", "C"]);
        assert_not_entered(&mut sel);
    }

    #[test]
    fn a_table_level_with_charts_is_entered_with_f_open() {
        let dir = tempfile::tempdir().unwrap();
        let mut sel = table_selection(dir.path(), r#"{"name": "T", "symbol": "*"}"#, &[("1", "A")]);
        assert!(keys(&mut sel, &[MenuKey::Down, MenuKey::Enter]).is_none());
        took(&mut sel);
        assert!(keys(&mut sel, &[MenuKey::Enter]).is_none());
        assert_eq!(table_rows(&sel), ["A"]);
        assert_eq!(
            sel.screen.view(0, 0, false).place,
            skin_model::SelectionPlace::Folder(vec!["T".to_owned(), "*1".to_owned()])
        );
        assert_eq!(took(&mut sel), [0, 1, 0, 0, 0, 0], "f-open");
    }

    #[test]
    fn controller_events_move_and_choose() {
        use eval::ControlId;
        use input::hid::HidProduct;
        use input::{
            DeviceId, DeviceKind, MenuAction, MenuBindings, MenuEvent, Packet, SourceConfig,
            SourceSet,
        };
        let dir = tempfile::tempdir().unwrap();
        let mut sel = selection(dir.path());
        let product = HidProduct {
            vendor_id: 1,
            product_id: 2,
            interface: None,
        };
        let (tap, pad) = input::menu_queue(MenuBindings {
            product,
            controls: vec![
                (ControlId(1), MenuAction::Press(MenuEvent::Key(1))),
                (ControlId(2), MenuAction::Press(MenuEvent::Down)),
            ],
            step: 2,
            relative: None,
            wrap: None,
        });
        let mut pad = Pad {
            receiver: Some(pad),
            dropped: 0,
        };
        let mut set = SourceSet::new(SourceConfig {
            max_devices: 1,
            max_sources: 1,
            max_held: 4,
            queue_capacity: 4,
            max_arrivals: 1,
        })
        .unwrap();
        set.connect(DeviceId(7), DeviceKind::Controller);
        set.set_product(DeviceId(7), product);
        set.set_menu(tap);
        set.menu_mut().unwrap().set_active(true);
        for (control, value) in [(2, 1), (2, 0), (2, 1), (1, 1)] {
            set.packet(&Packet {
                device: DeviceId(7),
                control: ControlId(control),
                value,
                background: false,
            });
        }
        let chosen = sel.drain(&mut pad).expect("Confirm chooses");
        assert_eq!(played(chosen).file_name().unwrap(), "c.bms");
    }

    #[test]
    fn controller_events_share_the_key_bound() {
        use eval::ControlId;
        use input::{MenuAction, MenuBindings, MenuEvent};
        let dir = tempfile::tempdir().unwrap();
        let mut sel = selection(dir.path());
        let (mut tap, receiver) = input::menu_queue(MenuBindings {
            product: controller_product(),
            controls: vec![(ControlId(1), MenuAction::Press(MenuEvent::Key(1)))],
            step: 1,
            relative: None,
            wrap: None,
        });
        tap.set_active(true);
        let mut pad = Pad {
            receiver: Some(receiver),
            dropped: 0,
        };
        for _ in 0..crate::select::QUEUED_KEYS {
            sel.menu.push(MenuInput::Key(MenuKey::BackspaceHeld));
        }
        tap.offer(
            &input::Packet {
                device: input::DeviceId(7),
                control: ControlId(1),
                value: 1,
                background: false,
            },
            None,
            bms_model::TimeUs(0),
        );
        assert_eq!(
            sel.drain(&mut pad),
            None,
            "the Confirm past the bound chose"
        );
        assert_eq!(sel.menu.dropped(), 1);
        assert_eq!(pad.dropped, 0, "the controller's own queue had room");
    }

    fn panel_keys() -> (input::SourceSet, input::PanelLevel) {
        use input::{
            AdjustmentBindings, DeviceId, DeviceKind, SourceConfig, SourceSet, TapControl,
        };
        let mut set = SourceSet::new(SourceConfig {
            max_devices: 1,
            max_sources: 1,
            max_held: 4,
            queue_capacity: 4,
            max_arrivals: 1,
        })
        .unwrap();
        set.begin_batch(TimeUs(0));
        set.connect(DeviceId(1), DeviceKind::Keyboard);
        set.end_batch(TimeUs(0));
        let (mut tap, _rx) = input::adjustment_queue(AdjustmentBindings {
            controls: vec![
                (TapControl::Key(eval::ControlId(0x12)), 0),
                (TapControl::Key(eval::ControlId(0x11)), 1),
            ],
            latched: 0b11,
            ..AdjustmentBindings::default()
        })
        .unwrap();
        tap.set_panel_roles(0b01, 0b10);
        let level = tap.panel_level();
        set.set_adjustment(tap);
        (set, level)
    }

    fn panel_key(set: &mut input::SourceSet, code: u32, value: i32) {
        set.begin_batch(TimeUs(0));
        set.packet(&input::Packet {
            device: input::DeviceId(1),
            control: eval::ControlId(code),
            value,
            background: false,
        });
        set.end_batch(TimeUs(0));
        set.adjustment_mut().unwrap().publish_panels(true, 0);
    }

    #[test]
    fn keys_under_a_panel_edit_its_items() {
        use eval::ControlId;
        use game::PanelEdit as E;
        use game::PanelStep::{Next, Prev};
        use input::{MenuAction, MenuBindings, MenuEvent};
        let dir = tempfile::tempdir().unwrap();
        let mut sel = selection(dir.path());
        let (mut set, level) = panel_keys();
        let (mut pad_tap, receiver) = input::menu_queue(MenuBindings {
            product: controller_product(),
            controls: (1..=7)
                .map(|k| {
                    (
                        ControlId(u32::from(k)),
                        MenuAction::Press(MenuEvent::Key(k)),
                    )
                })
                .chain([
                    (ControlId(8), MenuAction::Press(MenuEvent::Down)),
                    (ControlId(9), MenuAction::Press(MenuEvent::Up)),
                ])
                .collect(),
            step: 1,
            relative: None,
            wrap: None,
        });
        pad_tap.set_active(true);
        let mut pad = Pad {
            receiver: Some(receiver),
            dropped: 0,
        };
        let mut send = |panel: Option<usize>, control: u8| {
            pad_tap.set_panel(panel);
            for value in [1, 0] {
                pad_tap.offer(
                    &input::Packet {
                        device: input::DeviceId(7),
                        control: ControlId(u32::from(control)),
                        value,
                        background: false,
                    },
                    None,
                    bms_model::TimeUs(0),
                );
            }
        };
        sel.feed.enter(TimeUs(0));
        let look = |sel: &mut Selection, set: &mut input::SourceSet, code, value| {
            panel_key(set, code, value);
            sel.panels(Some(&level), TimeUs(1));
        };
        let cursor = |sel: &Selection| {
            sel.screen
                .view(0, 0, false)
                .rows
                .first()
                .map(|r| r.key.clone())
        };
        let before = cursor(&sel);
        look(&mut sel, &mut set, 0x12, 1);
        assert_eq!(sel.feed.panel(), Some(0));
        for key in [
            MenuKey::Down,
            MenuKey::Up,
            MenuKey::Enter,
            MenuKey::Practice,
            MenuKey::PracticeOrEnter,
            MenuKey::Escape,
            MenuKey::Backspace,
            MenuKey::Left,
            MenuKey::Right,
            MenuKey::PageDown,
            MenuKey::End,
        ] {
            sel.menu.push(MenuInput::Key(key));
        }
        for control in 1..=9 {
            send(Some(0), control);
        }
        assert_eq!(sel.drain(&mut pad), None);
        assert_eq!(cursor(&sel), before, "nothing moved the list");
        assert!(sel.preset_steps.is_empty(), "key 7 stepped no preset");
        assert_eq!(sel.screen.order(), 1, "key 7 stepped the order");
        assert_eq!(
            std::mem::take(&mut sel.panel_edits),
            [
                E::Target(Next),
                E::Target(Prev),
                E::LaneOption(Next),
                E::LaneOption(Prev),
                E::Gauge(Next),
                E::Gauge(Prev),
                E::SpeedMode,
                E::Reference,
                E::Target(Next),
                E::Target(Prev),
            ]
        );
        keys(&mut sel, &[MenuKey::Tab]);
        assert!(sel.screen.searching());
        keys(&mut sel, &[MenuKey::Tab, MenuKey::NextPreset]);
        assert!(!sel.screen.searching());
        assert_eq!(sel.preset_steps.len(), 1, "F12 stepped the preset");
        sel.preset_steps.clear();
        look(&mut sel, &mut set, 0x12, 0);
        look(&mut sel, &mut set, 0x11, 1);
        assert_eq!(sel.feed.panel(), Some(1));
        keys(
            &mut sel,
            &[
                MenuKey::Down,
                MenuKey::Up,
                MenuKey::Digit(game::ReplaySlot::ALL[2]),
            ],
        );
        for control in 1..=9 {
            send(Some(1), control);
        }
        assert_eq!(sel.drain(&mut pad), None);
        assert_eq!(
            std::mem::take(&mut sel.panel_edits),
            [
                E::LnMode(Next),
                E::LnMode(Prev),
                E::Assist(game::AssistItem::ExpandJudge),
                E::Assist(game::AssistItem::Constant),
                E::Assist(game::AssistItem::JudgeArea),
                E::Assist(game::AssistItem::LegacyNote),
                E::Assist(game::AssistItem::MarkNote),
                E::Assist(game::AssistItem::BpmGuide),
                E::Assist(game::AssistItem::NoMine),
                E::LnMode(Next),
                E::LnMode(Prev),
            ]
        );
        assert_eq!(cursor(&sel), before, "nothing moved the list");
        look(&mut sel, &mut set, 0x12, 1);
        assert_eq!(sel.feed.panel(), Some(2));
        keys(&mut sel, &[MenuKey::Down, MenuKey::Up, MenuKey::Order]);
        assert_eq!(sel.screen.order(), 2, "the next order");
        keys(&mut sel, &[MenuKey::OrderBack]);
        for control in 1..=9 {
            send(Some(2), control);
        }
        assert_eq!(sel.drain(&mut pad), None);
        assert_eq!(sel.screen.order(), 1);
        assert_eq!(
            std::mem::take(&mut sel.panel_edits),
            [
                E::CoverAmount(Next),
                E::CoverAmount(Prev),
                E::BgaMode(Next),
                E::BgaMode(Prev),
                E::BgaExpand(Next),
                E::BgaExpand(Prev),
                E::OnFailure(Next),
                E::CoverOn,
                E::CoverTarget,
                E::CoverAmount(Next),
                E::CoverAmount(Prev),
            ]
        );
        assert_eq!(cursor(&sel), before, "nothing moved the list");
        look(&mut sel, &mut set, 0x12, 0);
        look(&mut sel, &mut set, 0x11, 0);
        assert_eq!(sel.feed.panel(), None);
        let chosen = keys(&mut sel, &[MenuKey::Enter]).expect("Enter chooses");
        assert_eq!(played(chosen).file_name().unwrap(), "a.bms");
        send(Some(2), 6);
        assert_eq!(sel.drain(&mut pad), None);
        assert_eq!(sel.panel_edits, [E::CoverOn]);
        send(None, 1);
        assert!(sel.drain(&mut pad).is_some());
    }

    #[test]
    fn the_search_box_keeps_the_panels_closed() {
        let dir = tempfile::tempdir().unwrap();
        let mut sel = selection(dir.path());
        let (mut set, level) = panel_keys();
        sel.feed.window = Some((3, 7));
        sel.feed.enter(TimeUs(0));
        let panels = |sel: &mut Selection, t: i64| {
            sel.panels(Some(&level), TimeUs(t));
            let page = sel.screen.page("");
            sel.feed.update(&sel.screen, page, TimeUs(t)).events.panels
        };
        panel_key(&mut set, 0x12, 1);
        assert_eq!(panels(&mut sel, 10), [Some(TimeUs(10)), None, None]);
        keys(&mut sel, &[MenuKey::Tab]);
        assert!(sel.screen.searching());
        assert_eq!(panels(&mut sel, 20), [None; 3]);
        panel_key(&mut set, 0x12, 0);
        panel_key(&mut set, 0x12, 1);
        assert_eq!(panels(&mut sel, 30), [None; 3]);
        keys(&mut sel, &[MenuKey::Tab]);
        assert!(!sel.screen.searching());
        assert_eq!(panels(&mut sel, 40), [Some(TimeUs(40)), None, None]);
    }

    fn took(sel: &mut Selection) -> [u32; 6] {
        use audio::SystemKind;
        let kinds = [
            SystemKind::Scratch,
            SystemKind::FolderOpen,
            SystemKind::FolderClose,
            SystemKind::OptionOpen,
            SystemKind::OptionClose,
            SystemKind::OptionChange,
        ];
        let counted = kinds.map(|k| sel.cues.count(k));
        let mut taken = [0; 6];
        sel.cues.take(|k| {
            if let Some(i) = kinds.iter().position(|&x| x == k) {
                taken[i] += 1;
            }
        });
        assert_eq!(taken, counted, "a take starts each counted cue once");
        taken
    }

    #[cfg(feature = "dev-tools")]
    #[test]
    fn the_volume_arm_leaves_its_witness() {
        let dir = tempfile::tempdir().unwrap();
        let (mut sel, _) = tree(dir.path(), &[&["c1.bms"]]);
        let from = crate::dev::present_shot::volumes_reached().unwrap().len();
        sel.pointer_act(
            crate::pointer::PointerAct::Volume(game::Channel::Background, 75),
            None,
            TimeUs(0),
        );
        let got = crate::dev::present_shot::volumes_reached().unwrap();
        let got: Vec<(u8, u32, crate::dev::present_shot::VolumeOrigin)> = got
            .get(from..)
            .unwrap()
            .iter()
            .map(|v| (v.slider, v.percent, v.origin))
            .collect();
        assert_eq!(
            got,
            [(19, 75, crate::dev::present_shot::VolumeOrigin::Other)]
        );
    }

    // Source: SF-012
    #[test]
    fn each_input_path_asks_for_its_cues() {
        use crate::pointer::PointerAct;
        use eval::ControlId;
        use input::{MenuAction, MenuBindings, MenuEvent};
        let dir = tempfile::tempdir().unwrap();
        let (mut sel, _) = tree(
            dir.path(),
            &[&["c1.bms", "c2.bms", "c3.bms", "c4.bms", "c5.bms"]],
        );
        let (mut tap, receiver) = input::menu_queue(MenuBindings {
            product: controller_product(),
            controls: vec![(ControlId(2), MenuAction::Press(MenuEvent::Down))],
            step: 1,
            relative: None,
            wrap: None,
        });
        tap.set_active(true);
        let mut pad = Pad {
            receiver: Some(receiver),
            dropped: 0,
        };
        assert_eq!(sel.screen.cursor(), 0);
        assert_eq!(sel.screen.row_kind_at(0), Some(skin_model::RowRefKind::All));
        keys(&mut sel, &[MenuKey::Enter]);
        assert_eq!(took(&mut sel), [0, 1, 0, 0, 0, 0], "Enter on a place");
        keys(&mut sel, &[MenuKey::Up]);
        assert_eq!(sel.screen.selectable(), 5);
        assert_eq!(sel.screen.cursor(), 4);
        assert_eq!(
            took(&mut sel),
            [1, 0, 0, 0, 0, 0],
            "Up on the first row wraps"
        );
        keys(&mut sel, &[MenuKey::Down]);
        assert_eq!(sel.screen.cursor(), 0);
        assert_eq!(
            took(&mut sel),
            [1, 0, 0, 0, 0, 0],
            "Down on the last row wraps"
        );
        keys(&mut sel, &[MenuKey::Down; 3]);
        assert_eq!(took(&mut sel), [3, 0, 0, 0, 0, 0], "three rows down");
        keys(&mut sel, &[MenuKey::Down]);
        assert_eq!(sel.screen.cursor(), 4);
        assert_eq!(took(&mut sel), [1, 0, 0, 0, 0, 0], "one row, to the end");
        keys(&mut sel, &[MenuKey::Home]);
        assert_eq!(took(&mut sel), [1, 0, 0, 0, 0, 0], "Home over four rows");
        tap.offer(
            &input::Packet {
                device: input::DeviceId(7),
                control: ControlId(2),
                value: 1,
                background: false,
            },
            None,
            TimeUs(0),
        );
        assert_eq!(sel.drain(&mut pad), None);
        assert_eq!(sel.screen.cursor(), 1);
        assert_eq!(took(&mut sel), [1, 0, 0, 0, 0, 0], "a controller step");
        keys(&mut sel, &[MenuKey::PageDown]);
        assert_eq!(sel.screen.cursor(), 4);
        assert_eq!(took(&mut sel), [1, 0, 0, 0, 0, 0], "Page Down over three");
        let none = None;
        assert_eq!(sel.pointer_act(PointerAct::Rows(-3), none, TimeUs(0)), None);
        assert_eq!(sel.screen.cursor(), 1);
        assert_eq!(took(&mut sel), [3, 0, 0, 0, 0, 0], "three notches up");
        sel.pointer_act(PointerAct::MoveTo(3), none, TimeUs(0));
        assert_eq!(sel.screen.cursor(), 3);
        sel.pointer_act(
            PointerAct::Volume(game::Channel::System, 17),
            none,
            TimeUs(0),
        );
        assert_eq!(took(&mut sel), [0; 6], "a click and a volume slider");
        sel.pointer_act(PointerAct::Rows(-5), none, TimeUs(0));
        assert_eq!(sel.screen.cursor(), 3);
        assert_eq!(
            took(&mut sel),
            [5, 0, 0, 0, 0, 0],
            "five notches, a whole lap"
        );
        keys(&mut sel, &[MenuKey::Escape]);
        assert_eq!(took(&mut sel), [0, 0, 1, 0, 0, 0], "a place left");
        keys(&mut sel, &[MenuKey::Escape, MenuKey::Backspace]);
        assert_eq!(took(&mut sel), [0; 6], "Back at Top");
        keys(&mut sel, &[MenuKey::Tab]);
        sel.menu.push(MenuInput::Text("c2".to_owned()));
        keys(&mut sel, &[MenuKey::Enter]);
        assert!(!sel.screen.searching());
        assert_eq!(sel.screen.selectable(), 1, "the query's one chart");
        keys(&mut sel, &[MenuKey::Escape]);
        assert_eq!(sel.screen.selectable(), 6, "Top again");
        assert_eq!(took(&mut sel), [0; 6], "a query cleared");
        keys(&mut sel, &[MenuKey::Order, MenuKey::OrderBack]);
        assert_eq!(took(&mut sel), [0, 0, 0, 0, 0, 2], "two order steps");
        keys(&mut sel, &[MenuKey::NextPreset]);
        assert_eq!(sel.preset_steps.len(), 1);
        assert_eq!(took(&mut sel), [0, 0, 0, 0, 0, 1], "a preset step");
    }

    // Source: SF-016
    #[test]
    fn the_wheel_over_an_empty_list_takes_no_step() {
        use crate::pointer::PointerAct;
        let dir = tempfile::tempdir().unwrap();
        let (mut sel, _) = tree(dir.path(), &[&["a.bms", "b.bms"]]);
        keys(&mut sel, &[MenuKey::Tab]);
        sel.menu.push(MenuInput::Text("zz".to_owned()));
        keys(&mut sel, &[]);
        sel.screen.set_entries(Vec::new());
        keys(&mut sel, &[MenuKey::Enter]);
        assert!(!sel.screen.searching());
        assert_eq!(sel.screen.selectable(), 0);
        took(&mut sel);
        sel.dirty = false;
        for rows in [2, -1] {
            assert_eq!(
                sel.pointer_act(PointerAct::Rows(rows), None, TimeUs(0)),
                None
            );
            assert_eq!(took(&mut sel), [0; 6], "{rows} notches");
            assert!(!sel.dirty, "{rows} notches");
        }
    }

    // Source: SF-012
    #[test]
    fn the_panel_cues_follow_the_panel_shown() {
        let dir = tempfile::tempdir().unwrap();
        let mut sel = selection(dir.path());
        let (mut set, level) = panel_keys();
        sel.feed.enter(TimeUs(0));
        let look = |sel: &mut Selection, set: &mut input::SourceSet, code, value| {
            panel_key(set, code, value);
            sel.panels(Some(&level), TimeUs(1));
            took(sel)
        };
        assert_eq!(
            look(&mut sel, &mut set, 0x12, 1),
            [0, 0, 0, 1, 0, 0],
            "START"
        );
        assert_eq!(look(&mut sel, &mut set, 0x11, 1), [0; 6], "both: panel 3");
        assert_eq!(sel.feed.panel(), Some(2));
        assert_eq!(look(&mut sel, &mut set, 0x12, 0), [0; 6], "SELECT: panel 2");
        assert_eq!(
            look(&mut sel, &mut set, 0x11, 0),
            [0, 0, 0, 0, 1, 0],
            "none"
        );
        assert_eq!(look(&mut sel, &mut set, 0x12, 1), [0, 0, 0, 1, 0, 0]);
        let tab = |sel: &mut Selection| {
            sel.menu.push(MenuInput::Key(MenuKey::Tab));
            assert_eq!(
                sel.drain_at(&mut Pad::default(), Some(&level), TimeUs(2)),
                None
            );
            took(sel)
        };
        assert_eq!(tab(&mut sel), [0, 0, 0, 0, 1, 0], "focus hides the panel");
        assert!(sel.screen.searching());
        assert_eq!(tab(&mut sel), [0, 0, 0, 1, 0, 0], "and shows it again");
        assert_eq!(sel.feed.panel(), Some(0));
        sel.entered(TimeUs(3));
        assert_eq!(
            look(&mut sel, &mut set, 0x12, 0),
            [0; 6],
            "released meanwhile"
        );
        assert_eq!(look(&mut sel, &mut set, 0x12, 1), [0, 0, 0, 1, 0, 0]);
        sel.entered(TimeUs(4));
        sel.panels(Some(&level), TimeUs(4));
        assert_eq!(took(&mut sel), [0, 0, 0, 1, 0, 0], "held through the entry");
    }

    #[cfg(feature = "dev-tools")]
    #[test]
    fn a_focus_change_in_a_look_moves_the_panel_for_the_keys_after_it() {
        use eval::ControlId;
        use game::AppRig as _;
        use input::MenuEvent;
        let dir = tempfile::tempdir().unwrap();
        let sel = selection(dir.path());
        let (mut set, level) = panel_keys();
        crate::tests::on_rig(game::DeviceSettings::default(), |rig, _| {
            rig.adjust = None;
            rig.panels = Some(level);
            rig.selection = Some(sel);
            panel_key(&mut set, 0x12, 1);
            rig.entered_selection();
            let menu = Arc::clone(&rig.selection.as_ref().unwrap().menu);
            let look = |rig: &mut crate::play::PlayerRig<'_>, inputs: &[MenuInput]| {
                for input in inputs {
                    menu.push(input.clone());
                }
                let chosen = rig.look();
                let sel = rig.selection.as_ref().unwrap();
                (chosen, sel.screen.searching(), sel.feed.panel())
            };
            let (chosen, searching, panel) = look(rig, &[MenuInput::Key(MenuKey::Tab)]);
            assert!(chosen.is_none() && searching && panel.is_none());
            let (chosen, searching, panel) = look(
                rig,
                &[MenuInput::Key(MenuKey::Tab), MenuInput::Key(MenuKey::Enter)],
            );
            assert!(chosen.is_none(), "Enter under panel 1 chose");
            assert!(!searching);
            assert_eq!(panel, Some(0));
            look(
                rig,
                &[
                    MenuInput::Key(MenuKey::Tab),
                    MenuInput::Text("ab".to_owned()),
                    MenuInput::Key(MenuKey::Tab),
                ],
            );
            assert_eq!(rig.selection.as_ref().unwrap().screen.query(), "ab");
            let (_, searching, panel) = look(
                rig,
                &[
                    MenuInput::Key(MenuKey::Tab),
                    MenuInput::Key(MenuKey::Backspace),
                ],
            );
            assert!(searching && panel.is_none());
            assert_eq!(rig.selection.as_ref().unwrap().screen.query(), "a");
            let (mut pad_tap, receiver) = input::menu_queue(input::MenuBindings {
                product: controller_product(),
                controls: vec![
                    (ControlId(1), input::MenuAction::Press(MenuEvent::Key(1))),
                    (ControlId(2), input::MenuAction::Press(MenuEvent::Key(2))),
                ],
                step: 1,
                relative: None,
                wrap: None,
            });
            pad_tap.set_active(true);
            rig.result_input.pad = Pad {
                receiver: Some(receiver),
                dropped: 0,
            };
            let mut send = |panel: Option<usize>, control: u32| {
                pad_tap.set_panel(panel);
                pad_tap.offer(
                    &input::Packet {
                        device: input::DeviceId(7),
                        control: ControlId(control),
                        value: 1,
                        background: false,
                    },
                    None,
                    bms_model::TimeUs(0),
                );
            };
            send(Some(0), 2);
            let (_, searching, panel) = look(rig, &[]);
            assert!(!searching, "Back left the box");
            assert_eq!(panel, Some(0));
            send(None, 1);
            let (chosen, _, _) = look(rig, &[]);
            assert!(chosen.is_none(), "Confirm under panel 1 chose");
        });
    }

    #[cfg(feature = "dev-tools")]
    #[test]
    fn a_panel_edit_shows_and_persists() {
        use eval::ControlId;
        use game::AppRig as _;
        use input::MenuEvent;
        let dir = tempfile::tempdir().unwrap();
        let sel = selection(dir.path());
        let (mut set, level) = panel_keys();
        crate::tests::on_rig(game::DeviceSettings::default(), |rig, _| {
            rig.adjust = None;
            rig.panels = Some(level.clone());
            rig.selection = Some(sel);
            rig.entered_selection();
            let (mut pad_tap, receiver) = input::menu_queue(input::MenuBindings {
                product: controller_product(),
                controls: (1..=7)
                    .map(|k| {
                        (
                            ControlId(u32::from(k)),
                            input::MenuAction::Press(MenuEvent::Key(k)),
                        )
                    })
                    .collect(),
                step: 1,
                relative: None,
                wrap: None,
            });
            pad_tap.set_active(true);
            rig.result_input.pad = Pad {
                receiver: Some(receiver),
                dropped: 0,
            };
            let mut send = |panel: Option<usize>, control: u8| {
                pad_tap.set_panel(panel);
                pad_tap.offer(
                    &input::Packet {
                        device: input::DeviceId(7),
                        control: ControlId(u32::from(control)),
                        value: 1,
                        background: false,
                    },
                    None,
                    bms_model::TimeUs(0),
                );
            };
            let menu = Arc::clone(&rig.selection.as_ref().unwrap().menu);
            let look = |rig: &mut crate::play::PlayerRig<'_>, keys: &[MenuKey]| {
                for &k in keys {
                    menu.push(MenuInput::Key(k));
                }
                rig.look()
            };
            panel_key(&mut set, 0x12, 1);
            send(Some(0), 2);
            send(Some(0), 5);
            send(Some(0), 6);
            assert!(look(rig, &[MenuKey::Down]).is_none());
            let h = rig.files.play_options().unwrap().hispeed();
            assert_eq!(h.mode, game::SpeedMode::Classic);
            assert_eq!(h.reference, game::HiSpeedReference::Maximum);
            assert_eq!(rig.files.target(), game::ScoreTarget::Next);
            assert_eq!(
                rig.files.choices().lane_option,
                game::LaneOptionSetting::SRandom
            );
            let page = |rig: &crate::play::PlayerRig<'_>| {
                let sel = rig.selection.as_ref().unwrap();
                let view = sel.panel_view.as_ref().unwrap();
                crate::select::panel_lines(sel.feed.panel().unwrap(), view)
            };
            for item in ["[hispeed] mode: classic", "lane_option: s-random"] {
                assert!(
                    page(rig).iter().any(|l| l.ends_with(item)),
                    "{item}: {:?}",
                    page(rig)
                );
            }
            let shown = rig.selection.as_ref().unwrap().feed.settings.unwrap();
            assert_eq!(shown.lane_option, 4);
            panel_key(&mut set, 0x11, 1);
            send(Some(2), 1);
            send(Some(2), 5);
            assert!(look(rig, &[]).is_none());
            assert_eq!(rig.files.choices().bga.mode, game::BgaMode::Autoplay);
            assert_eq!(rig.bga_session.settings.mode, game::BgaMode::Autoplay);
            assert_eq!(rig.files.on_failure(), game::FailureAction::PlayToEnd);
            let shown = rig.selection.as_ref().unwrap().feed.settings.unwrap();
            assert_eq!(
                shown.bga,
                skin_model::SelectionBga {
                    index: 1,
                    shown: rig.autoplay,
                }
            );
            assert_eq!(shown.gauge_shift, skin_model::GaugeShift::PlayToEnd);
            send(Some(2), 7);
            send(Some(2), 6);
            assert!(look(rig, &[]).is_none());
            assert!(look(rig, &[MenuKey::Down, MenuKey::Down]).is_none());
            let covers = rig.files.play_options().unwrap().covers();
            assert_eq!((covers.lift.on, covers.lift.amount), (true, 20));
            assert_eq!(covers.sudden, game::Covers::default().sudden);
            assert!(
                page(rig).iter().any(|l| l.ends_with("[covers] lift: 20")),
                "{:?}",
                page(rig)
            );
            panel_key(&mut set, 0x12, 0);
            assert!(look(rig, &[]).is_none());
            assert_eq!(rig.selection.as_ref().unwrap().feed.panel(), Some(1));
            let options = rig.files.play_options();
            let choices = rig.files.choices();
            for control in 1..=7 {
                send(Some(1), control);
            }
            let sel = rig.selection.as_mut().unwrap();
            assert!(sel.drain(&mut rig.result_input.pad).is_none());
            assert_eq!(
                sel.panel_edits,
                game::AssistItem::ALL.map(game::PanelEdit::Assist)
            );
            rig.edit_panels();
            assert_eq!(took(rig.selection.as_mut().unwrap()), [0, 0, 0, 0, 0, 7]);
            let all = bms_model::AssistOptions::from_bits(0x7f).unwrap();
            assert_eq!(
                rig.files.choices(),
                crate::tuning::PanelChoices {
                    assist: all,
                    ..choices
                }
            );
            assert_eq!(rig.files.assist(), all);
            let sel = rig.selection.as_mut().unwrap();
            for k in [MenuKey::Down, MenuKey::Down, MenuKey::Up] {
                sel.menu.push(MenuInput::Key(k));
            }
            assert!(sel.drain(&mut rig.result_input.pad).is_none());
            rig.edit_panels();
            assert_eq!(took(rig.selection.as_mut().unwrap()), [0, 0, 0, 0, 0, 3]);
            assert_eq!(rig.files.play_options(), options);
            assert_eq!(
                rig.files.choices(),
                crate::tuning::PanelChoices {
                    ln_mode: game::LnModeSetting::Cn,
                    assist: all,
                    ..choices
                }
            );
            assert_eq!(
                page(rig),
                [
                    "オプションパネル 2 (SELECT)",
                    "  白1  [assist] expand_judge: on",
                    "  黒2  [assist] constant: on",
                    "  白3  [assist] judge_area: on",
                    "  黒4  [assist] legacy_note: on",
                    "  白5  [assist] mark_note: on",
                    "  黒6  [assist] bpm_guide: on",
                    "  白7  [assist] no_mine: on",
                    "  皿↓/皿↑  ln_mode: cn",
                ]
            );
            panel_key(&mut set, 0x12, 0);
            panel_key(&mut set, 0x11, 0);
            assert!(look(rig, &[]).is_none());
            assert_eq!(rig.selection.as_ref().unwrap().feed.panel(), None);
            let mut next = game::PlayerSettings::default();
            rig.panel_settings(&mut next);
            assert_eq!(next.target, game::ScoreTarget::Next);
            assert_eq!(next.lane_option, game::LaneOptionSetting::SRandom);
            assert_eq!(next.ln_mode, game::LnModeSetting::Cn);
            assert_eq!(next.assist.options(), all);
            assert_eq!(game::Parts::unsaved(&next).transform.id().id, "s-random");
            assert_eq!(next.on_failure, game::FailureAction::PlayToEnd);
            assert_eq!(next.bga.mode, game::BgaMode::Autoplay);
            assert_eq!(next.hispeed.mode, game::SpeedMode::Classic);
            let path = rig.files.root().player_settings();
            assert!(!path.exists(), "written at the next settings write");
            rig.persist();
            let written: game::PlayerSettings = game::load_settings(&path).unwrap();
            assert_eq!(written.target, game::ScoreTarget::Next);
            assert_eq!(written.lane_option, game::LaneOptionSetting::SRandom);
            assert_eq!(written.ln_mode, game::LnModeSetting::Cn);
            assert_eq!(written.assist.options(), all);
            assert_eq!(written.on_failure, game::FailureAction::PlayToEnd);
            assert_eq!(written.bga.mode, game::BgaMode::Autoplay);
            assert_eq!(written.hispeed.mode, game::SpeedMode::Classic);
            assert_eq!(written.hispeed.reference, game::HiSpeedReference::Maximum);
            assert_eq!((written.covers.lift_on, written.covers.lift), (true, 20));
            let sel = rig.selection.as_mut().unwrap();
            sel.panel_edits = vec![
                game::PanelEdit::Target(game::PanelStep::Next),
                game::PanelEdit::Target(game::PanelStep::Prev),
            ];
            rig.edit_panels();
            let sel = rig.selection.as_mut().unwrap();
            assert_eq!(took(sel), [0, 0, 0, 0, 0, 1]);
            assert_eq!(rig.files.target(), game::ScoreTarget::Max);
        });
    }

    #[cfg(feature = "dev-tools")]
    type Jobs = std::sync::mpsc::Sender<Box<dyn FnOnce(&mut input::SourceSet) + Send>>;

    #[cfg(feature = "dev-tools")]
    pub(super) fn input_thread(
        end: crate::tests::InputEnd,
    ) -> (input::ClockedThread, Jobs, input::Waker, input::QpcClock) {
        use input::{DeviceId, DeviceKind, SourceConfig, SourceSet};
        let crate::tests::InputEnd {
            mut hook,
            waker,
            clock,
        } = end;
        let mut sources = SourceSet::new(SourceConfig {
            max_devices: 2,
            max_sources: 2,
            max_held: 16,
            queue_capacity: 64,
            max_arrivals: 2,
        })
        .unwrap();
        sources.begin_batch(TimeUs(0));
        sources.connect(DeviceId(1), DeviceKind::Keyboard);
        sources.end_batch(TimeUs(0));
        let (tx, rx) = std::sync::mpsc::channel::<Box<dyn FnOnce(&mut input::SourceSet) + Send>>();
        let thread = input::ClockedThread::spawn(clock, sources, &waker, move |s, now| {
            while let Ok(job) = rx.try_recv() {
                job(s);
            }
            hook.wake(s, now)
        })
        .unwrap();
        (thread, tx, waker, clock)
    }

    #[cfg(feature = "dev-tools")]
    fn key_batch(s: &mut input::SourceSet, at: TimeUs, code: u32, value: i32) {
        s.begin_batch(at);
        s.packet(&input::Packet {
            device: input::DeviceId(1),
            control: eval::ControlId(code),
            value,
            background: false,
        });
        s.end_batch(at);
    }

    #[cfg(feature = "dev-tools")]
    #[test]
    fn the_entry_reads_the_level_its_fence_published() {
        use bms_model::TimeSource as _;
        use game::AppRig as _;
        let panels = |rig: &mut crate::play::PlayerRig<'_>| {
            let sel = rig.selection.as_mut().unwrap();
            let page = sel.screen.page("");
            let at = sel.feed.update(&sel.screen, page.clone(), TimeUs(0)).events;
            (at.panels, at.entered)
        };
        let gated = |rig: &mut crate::play::PlayerRig<'_>,
                     before: Box<dyn FnOnce(&mut input::SourceSet) + Send>,
                     f: &mut dyn FnMut(&mut crate::play::PlayerRig<'_>)| {
            let (reached, reached_rx) = std::sync::mpsc::channel();
            let (resume_tx, resume) = std::sync::mpsc::channel();
            rig.input.fence_gate(crate::input_side::FenceGate {
                before,
                reached,
                resume,
            });
            f(rig);
            assert!(
                reached_rx.recv_timeout(Duration::from_secs(60)).is_ok(),
                "the gate was reached"
            );
            resume_tx.send(()).unwrap();
        };
        for back_from_practice in [true, false] {
            let dir = tempfile::tempdir().unwrap();
            let sel = selection(dir.path());
            crate::tests::on_rig_hooked(
                game::Settings {
                    device: game::DeviceSettings::default(),
                    player: game::PlayerSettings::default(),
                },
                crate::render_side::tests::Installers::default().spawn_bare(),
                input::QpcClock::start(),
                |rig, _, end| {
                    let level = rig.panels.clone().expect("installed with the tap");
                    rig.selection = Some(sel);
                    let (thread, jobs, waker, clock) = input_thread(end);
                    let press = |code, value| {
                        jobs.send(Box::new(move |s: &mut input::SourceSet| {
                            key_batch(s, clock.now(), code, value);
                        }))
                        .unwrap();
                        waker.wake();
                    };
                    if back_from_practice {
                        rig.entered_selection();
                        press(0x12, 1);
                        assert!(crate::render_side::tests::wait_until(|| level.read().start));
                        gated(
                            rig,
                            Box::new(move |s| key_batch(s, clock.now(), 0x12, 0)),
                            &mut |rig| rig.entered_selection(),
                        );
                        assert_eq!(panels(rig).0, [None; 3]);
                    } else {
                        press(0x12, 1);
                        let (seen, seen_rx) = std::sync::mpsc::channel();
                        jobs.send(Box::new(move |_: &mut input::SourceSet| {
                            seen.send(()).unwrap();
                        }))
                        .unwrap();
                        waker.wake();
                        seen_rx.recv_timeout(Duration::from_secs(60)).unwrap();
                        assert!(!level.read().start);
                        gated(rig, Box::new(|_| {}), &mut |rig| rig.entered_selection());
                        let (open, entered) = panels(rig);
                        assert_eq!(open, [Some(entered), None, None]);
                    }
                    thread.stop().unwrap();
                },
            );
        }
    }

    #[cfg(feature = "dev-tools")]
    fn at_fence(
        rig: &mut crate::play::PlayerRig<'_>,
        before: Box<dyn FnOnce(&mut input::SourceSet) + Send>,
        f: &mut dyn FnMut(&mut crate::play::PlayerRig<'_>),
        held: &mut dyn FnMut(),
    ) {
        let (reached, reached_rx) = std::sync::mpsc::channel();
        let (resume_tx, resume) = std::sync::mpsc::channel();
        rig.input.fence_gate(crate::input_side::FenceGate {
            before,
            reached,
            resume,
        });
        f(rig);
        assert!(
            reached_rx.recv_timeout(Duration::from_secs(60)).is_ok(),
            "the gate was reached"
        );
        held();
        resume_tx.send(()).unwrap();
    }

    // Source: SF-009
    #[cfg(feature = "dev-tools")]
    #[test]
    fn the_decision_screen_is_out_before_its_fence() {
        use audio::SystemKind;
        decision_sound_per_choice(None);
        let fx = crate::system_sounds::tests::Fixture::new();
        fx.sound("bgm/A", SystemKind::Select, 96_000);
        fx.sound("bgm/A", SystemKind::Decide, 48_000);
        decision_sound_per_choice(Some(&fx));
    }

    #[cfg(feature = "dev-tools")]
    fn decision_sound_per_choice(set: Option<&crate::system_sounds::tests::Fixture>) {
        use crate::system_sounds::tests::wait;
        use audio::SystemKind;
        use game::AppRig as _;
        if let Some(fx) = set {
            let root = fx.root();
            crate::system_sounds::arm(move |setup, _| setup.root = root);
        }
        let dir = tempfile::tempdir().unwrap();
        let sel = selection(dir.path());
        let chart = dir.path().join("x.bms");
        crate::tests::on_rig_hooked(
            game::Settings {
                device: game::DeviceSettings::default(),
                player: game::PlayerSettings::default(),
            },
            crate::render_side::tests::Installers::default().spawn_bare(),
            input::QpcClock::start(),
            |rig, _, end| {
                rig.selection = Some(sel);
                let (thread, _jobs, _waker, _clock) = input_thread(end);
                let probe = rig.audio.control.failure_probe();
                let decide = |p: &game::OutputProbe| p.reserved(SystemKind::Decide);
                let installed = if set.is_some() {
                    wait("the set installed", || {
                        rig.poll_system_sounds();
                        rig.audio.control.system_installed().is_some()
                    });
                    let a = rig.audio.control.system_installed().unwrap();
                    rig.audio
                        .control
                        .system_start(SystemKind::Select, true, Some(a))
                        .unwrap();
                    assert_eq!(probe.system_starts(SystemKind::Select), 1);
                    wait("the control loop", || {
                        probe.reserved(SystemKind::Select) == Some((a, true))
                    });
                    rig.audio.control.system_stop(SystemKind::Select);
                    wait("the control loop's stop", || {
                        probe.reserved(SystemKind::Select).is_none()
                    });
                    Some(a)
                } else {
                    rig.audio.control.play_tone();
                    wait("the control tone", || probe.tones_started() == 1);
                    None
                };
                let (tones, requests) = (probe.tones_started(), probe.tone_requests());
                let sounded = |n: u64| match installed {
                    Some(a) => {
                        wait("the set's decision sound", || decide(&probe).is_some());
                        assert_eq!(decide(&probe), Some((a, false)), "choice {n}");
                    }
                    None => wait("the tone", || probe.tones_started() == tones + n),
                };
                let sent = rig.render.decisions_sent();
                let fenced = probe.clone();
                let (seen_tx, seen) = std::sync::mpsc::channel();
                let pick = game::Pick::Play(chart.clone());
                at_fence(
                    rig,
                    Box::new(move |_| {
                        let _ = seen_tx.send((sent(), fenced.system_starts(SystemKind::Decide)));
                    }),
                    &mut |rig| {
                        let _ = rig.entered_decision(&pick, game::Decision::off());
                    },
                    &mut || {},
                );
                assert_eq!(
                    seen.recv_timeout(Duration::from_secs(60)).unwrap(),
                    (1, 1),
                    "the presentation and the decision sound before the fence"
                );
                sounded(1);
                if installed.is_some() {
                    wait("the decision sound's end", || decide(&probe).is_none());
                }
                let sent = rig.render.decisions_sent();
                rig.closed_epoch();
                let _ = rig
                    .entered_decision(&game::Pick::Practice(chart.clone()), game::Decision::off());
                assert_eq!(
                    (sent(), probe.system_starts(SystemKind::Decide)),
                    (2, 2),
                    "a decision sound a choice"
                );
                sounded(2);
                assert_eq!(probe.tone_requests(), requests, "a tone request");
                if installed.is_some() {
                    assert_eq!(probe.tones_started(), tones, "a tone");
                }
                thread.stop().unwrap();
            },
        );
    }

    #[cfg(feature = "dev-tools")]
    type AtFence<'e> = (
        &'e (dyn Fn(&crate::controls::Controls) + Sync),
        &'e (dyn Fn(&crate::controls::Controls) -> bool + Sync),
    );

    #[cfg(feature = "dev-tools")]
    fn entry_held(
        rig: &mut crate::play::PlayerRig<'_>,
        pick: &game::Pick,
        decision: game::Decision,
        event: Option<AtFence<'_>>,
    ) -> game::Decision {
        use game::AppRig as _;
        let (at_tx, at_rx) = std::sync::mpsc::channel::<()>();
        let (go_tx, go_rx) = std::sync::mpsc::channel::<()>();
        let (reached, reached_rx) = std::sync::mpsc::channel();
        let (resume_tx, resume) = std::sync::mpsc::channel();
        rig.input.fence_gate(crate::input_side::FenceGate {
            before: Box::new(move |_| {
                at_tx.send(()).unwrap();
                let _ = go_rx.recv_timeout(Duration::from_secs(60));
            }),
            reached,
            resume,
        });
        let controls = rig.controls;
        let decision = std::thread::scope(|s| {
            let go = go_tx.clone();
            s.spawn(move || {
                at_rx
                    .recv_timeout(Duration::from_secs(60))
                    .expect("the input thread at the fence");
                if let Some((act, met)) = event {
                    act(controls);
                    let began = Instant::now();
                    while !met(controls) && began.elapsed() < Duration::from_secs(60) {
                        std::thread::park_timeout(Duration::from_millis(1));
                    }
                    let _ = go.send(());
                }
            });
            let decision = rig.entered_decision(pick, decision);
            let _ = go_tx.send(());
            decision
        });
        assert!(
            reached_rx.recv_timeout(Duration::from_secs(60)).is_ok(),
            "the fence answered"
        );
        resume_tx.send(()).unwrap();
        decision
    }

    #[cfg(feature = "dev-tools")]
    fn entered_held(
        pick: impl Fn(&std::path::Path) -> game::Pick,
        due: bool,
        event: Option<AtFence<'_>>,
        check: impl FnOnce(&crate::play::PlayerRig<'_>, game::Decision),
    ) {
        use bms_model::TimeSource as _;
        let dir = tempfile::tempdir().unwrap();
        let sel = selection(dir.path());
        let chart = dir.path().join("x.bms");
        crate::tests::on_rig_hooked(
            game::Settings {
                device: game::DeviceSettings::default(),
                player: game::PlayerSettings::default(),
            },
            crate::render_side::tests::Installers::default().spawn_bare(),
            input::QpcClock::start(),
            |rig, _, end| {
                rig.selection = Some(sel);
                let (thread, _jobs, _waker, _clock) = input_thread(end);
                let pick = pick(&chart);
                let practice = matches!(pick, game::Pick::Practice(_));
                let now = rig.clock.now();
                let begun = if due {
                    TimeUs(now.0 - game::DECISION_TIME.0)
                } else {
                    now
                };
                let decision = game::Decision::begin(
                    begun,
                    game::DecisionLifetime(1),
                    Some(game::DecisionShown::BuiltIn),
                    practice,
                );
                let decision = entry_held(rig, &pick, decision, event);
                check(rig, decision);
                thread.stop().unwrap();
            },
        );
    }

    #[cfg(feature = "dev-tools")]
    #[test]
    fn a_close_inside_the_entry_fence_ends_the_run_cleanly() {
        let play = |c: &std::path::Path| game::Pick::Play(c.to_owned());
        let left = |c: &crate::controls::Controls| {
            c.with_watched(|d| d.is_none_or(|d| d.left().is_some()))
        };
        let close = |c: &crate::controls::Controls| c.close();
        entered_held(play, false, Some((&close, &left)), |rig, d| {
            assert_eq!(d.left(), Some(game::Verdict::End));
            assert!(rig.controls.quitting());
            assert!(!rig.failures.any(), "the close latched as a failure");
        });
        entered_held(play, false, None, |rig, d| {
            assert_eq!(d.left(), None);
            assert!(rig.failures.input().is_some(), "the control: a timeout");
        });
    }

    #[cfg(feature = "dev-tools")]
    #[test]
    fn the_deadline_inside_the_entry_fence_steps_once() {
        let play = |c: &std::path::Path| game::Pick::Play(c.to_owned());
        let stepped = |c: &crate::controls::Controls| c.ingress().is_open();
        let nothing = |_: &crate::controls::Controls| {};
        entered_held(play, true, Some((&nothing, &stepped)), |rig, d| {
            assert!(d.stepped(), "no step inside the fence");
            assert_eq!(d.left(), None);
            assert!(rig.controls.ingress().is_open());
            assert!(!rig.failures.any());
        });
    }

    #[cfg(feature = "dev-tools")]
    #[test]
    fn a_practice_deadline_inside_the_entry_fence_waits_for_the_read() {
        let practice = |c: &std::path::Path| game::Pick::Practice(c.to_owned());
        let waiting = |c: &crate::controls::Controls| {
            c.with_watched(|d| d.is_none_or(game::Decision::waiting))
        };
        let nothing = |_: &crate::controls::Controls| {};
        entered_held(practice, true, Some((&nothing, &waiting)), |rig, d| {
            assert!(d.waiting(), "not waiting for the read");
            assert!(!d.stepped(), "stepped in a rig's wait");
            assert_eq!(d.left(), None);
            assert!(!rig.controls.ingress().is_open());
        });
    }

    #[cfg(feature = "dev-tools")]
    #[test]
    fn takeover_inside_a_rig_wait_reaches_the_watched_decision() {
        use bms_model::TimeSource as _;
        let dir = tempfile::tempdir().unwrap();
        let sel = selection(dir.path());
        let chart = dir.path().join("x.bms");
        crate::tests::on_rig_hooked(
            game::Settings {
                device: game::DeviceSettings::default(),
                player: game::PlayerSettings::default(),
            },
            crate::render_side::tests::Installers::default().spawn_bare(),
            input::QpcClock::start(),
            |rig, _, end| {
                crate::dev::transitions::start_game_marks(input::QpcClock::start());
                rig.selection = Some(sel);
                let (thread, _jobs, _waker, _clock) = input_thread(end);
                let origin = rig.clock.now();
                let lifetime = game::DecisionLifetime(4);
                let decision = game::Decision::begin(
                    origin,
                    lifetime,
                    Some(game::DecisionShown::Skin {
                        slot: 0,
                        generation: 1,
                        scene: TimeUs(2_500_000),
                        fadeout: TimeUs(500_000),
                        input: TimeUs(0),
                    }),
                    false,
                );
                let handle = rig.render.recovery_handle();
                let leave = move |_: &crate::controls::Controls| {
                    handle.leave_takeover(game::DecisionTakeover {
                        lifetime,
                        at: origin,
                        why: "refused".to_owned(),
                    });
                };
                let taken = |c: &crate::controls::Controls| {
                    c.with_watched(|d| {
                        d.is_none_or(|d| d.shown() == Some(game::DecisionShown::BuiltIn))
                    })
                };
                let d = entry_held(
                    rig,
                    &game::Pick::Play(chart.clone()),
                    decision,
                    Some((&leave, &taken)),
                );
                assert_eq!(d.shown(), Some(game::DecisionShown::BuiltIn));
                assert_eq!(d.deadline(), Some(TimeUs(origin.0 + 1_500_000)));
                assert_eq!(d.origin(), origin);
                assert_eq!(d.left(), None);
                assert_eq!(rig.render.take_decision_takeover(), None, "taken twice");
                let last = crate::dev::transitions::kept_game_marks()
                    .into_iter()
                    .rev()
                    .find(|m| m.1 == "decision-end");
                assert_eq!(
                    last,
                    Some((
                        u64::try_from(origin.0 + 1_500_000).unwrap(),
                        "decision-end",
                        4
                    ))
                );
                thread.stop().unwrap();
            },
        );
    }

    #[cfg(feature = "dev-tools")]
    #[test]
    fn a_panel_held_through_the_decision_screen_is_masked_at_the_fence() {
        use bms_model::TimeSource as _;
        use game::AppRig as _;
        let dir = tempfile::tempdir().unwrap();
        let sel = selection(dir.path());
        crate::tests::on_rig_hooked(
            game::Settings {
                device: game::DeviceSettings::default(),
                player: game::PlayerSettings::default(),
            },
            crate::render_side::tests::Installers::default().spawn_bare(),
            input::QpcClock::start(),
            |rig, _, end| {
                let level = rig.panels.clone().expect("installed with the tap");
                rig.selection = Some(sel);
                let (thread, jobs, waker, clock) = input_thread(end);
                let press = |code, value| {
                    jobs.send(Box::new(move |s: &mut input::SourceSet| {
                        key_batch(s, clock.now(), code, value);
                    }))
                    .unwrap();
                    waker.wake();
                };
                let boundary = || {
                    let (seen, seen_rx) = std::sync::mpsc::channel();
                    jobs.send(Box::new(move |_: &mut input::SourceSet| {
                        seen.send(()).unwrap();
                    }))
                    .unwrap();
                    waker.wake();
                    seen_rx.recv_timeout(Duration::from_secs(60)).unwrap();
                    waker.wake();
                };
                rig.entered_selection();
                rig.controls.close_epoch();
                boundary();
                boundary();
                press(0x12, 1);
                boundary();
                boundary();
                rig.closed_epoch();
                let mut shown = None;
                at_fence(
                    rig,
                    Box::new(|_| {}),
                    &mut |rig| rig.entered_selection(),
                    &mut || shown = Some(level.read().start),
                );
                assert_eq!(
                    shown,
                    Some(false),
                    "held through the screen: a panel at the fence"
                );
                press(0x12, 0);
                press(0x12, 1);
                assert!(crate::render_side::tests::wait_until(|| level.read().start));
                thread.stop().unwrap();
            },
        );
    }

    #[test]
    fn a_back_is_taken_by_its_observation_time() {
        use bms_model::TimeUs;
        use eval::ControlId;
        use input::{MenuAction, MenuBindings, MenuEvent};
        let controls = crate::controls::Controls::new(input::QpcClock::start());
        let (mut tap, receiver) = input::menu_queue(MenuBindings {
            product: controller_product(),
            controls: vec![(ControlId(3), MenuAction::Press(MenuEvent::Key(2)))],
            step: 1,
            relative: None,
            wrap: None,
        });
        tap.set_activity(Arc::clone(controls.tuning().activity()));
        tap.set_active(true);
        let back = |tap: &mut input::MenuTap, at: i64| {
            for value in [1, 0] {
                tap.offer(
                    &input::Packet {
                        device: input::DeviceId(7),
                        control: ControlId(3),
                        value,
                        background: false,
                    },
                    None,
                    TimeUs(at),
                );
            }
        };
        let mut pad = Pad {
            receiver: Some(receiver),
            dropped: 0,
        };
        let queue = MenuQueue::gated(Arc::clone(controls.tuning()));
        let deadline = TimeUs(100);
        controls.close_epoch();
        back(&mut tap, 99);
        assert_eq!(
            super::take_presses(&controls, Some(&queue), &mut pad, deadline),
            game::DecisionPresses::default(),
            "a Back from before T left"
        );
        back(&mut tap, 100);
        assert_eq!(
            super::take_presses(&controls, Some(&queue), &mut pad, deadline).cancel,
            Some(deadline),
            "a Back at T did not leave"
        );
    }

    #[cfg(feature = "dev-tools")]
    #[derive(Clone, Default)]
    struct PanelFrames(Arc<std::sync::Mutex<Vec<PanelFrame>>>);

    #[cfg(feature = "dev-tools")]
    type PanelFrame = ([bool; 3], [Option<TimeUs>; 3]);

    #[cfg(feature = "dev-tools")]
    impl crate::render_side::FrameSink for PanelFrames {
        fn frame(
            &mut self,
            screen: &dyn crate::render_side::Screen,
            _drawn: &crate::measure::Drawn<'_>,
        ) {
            let Some(observed) = screen.selection_observations() else {
                return;
            };
            let [.., a, b, c, t1, t2, t3] = observed.as_slice() else {
                return;
            };
            let drawn =
                |o: &skin_model::ElementObservation| o.outcome == skin_model::Outcome::Sampled;
            let timer = |o: &skin_model::ElementObservation| drawn(o).then_some(o.t).flatten();
            self.0.lock().unwrap().push((
                [drawn(a), drawn(b), drawn(c)],
                [timer(t1), timer(t2), timer(t3)],
            ));
        }
    }

    #[cfg(feature = "dev-tools")]
    #[test]
    fn the_rig_draws_the_panel_open() {
        use bms_model::TimeSource as _;
        use game::AppRig as _;
        use game::Preparation;
        use skin_model::ScreenKind;

        let dir = crate::selection_skin::panels_fixture();
        let limits = crate::render_common::offscreen(1_920, 1_080);
        let skin = crate::selection_skin::fixture_bundle(&limits, dir.path(), "s.json");
        let frames = PanelFrames::default();
        let make: crate::render_side::MakeScreen = Box::new(|_| {
            let r = render::Renderer::new(
                render::Target::Offscreen {
                    width: 1_920,
                    height: 1_080,
                },
                render::AdapterChoice::Warp,
            )?;
            Ok(Box::new(crate::menu_screen::MenuScreen::new(
                r,
                Some(render::text::Fonts::runtime()?),
            )) as Box<dyn crate::render_side::Screen>)
        });
        let clock = input::QpcClock::start();
        let link = crate::render_side::spawn(
            make,
            None,
            None,
            clock,
            crate::render_side::tests::view(),
            crate::render_side::tests::measure(clock),
            Box::new(frames.clone()),
        )
        .unwrap();
        assert_eq!(
            link.select(ScreenKind::Selection, Some(skin))
                .wait()
                .unwrap(),
            Preparation::Ready
        );
        let charts = tempfile::tempdir().unwrap();
        let (sel, _) = tree(charts.path(), &[&["a.bms"]]);
        let (mut set, level) = panel_keys();
        let settings = game::Settings {
            device: game::DeviceSettings::default(),
            player: game::PlayerSettings::default(),
        };
        let last = || frames.0.lock().unwrap().last().copied();
        crate::tests::on_rig_hooked(settings, link, clock, |rig, _, _| {
            assert!(rig.panels.is_some(), "installed with the tap");
            rig.adjust = None;
            rig.panels = Some(level);
            rig.selection = Some(sel);
            let opened_since = |since: TimeUs, want: [bool; 3]| {
                let (open, timers) = last().unwrap();
                let bound = clock.now().0 - since.0;
                assert_eq!(open, want);
                for (p, timer) in timers.into_iter().enumerate() {
                    assert_eq!(timer.is_some(), want[p], "{timers:?}");
                    if let Some(t) = timer {
                        assert!(
                            (0..=bound).contains(&t.0),
                            "panel {p}: {t:?} not in 0..={bound}"
                        );
                    }
                }
            };
            panel_key(&mut set, 0x12, 1);
            let since = clock.now();
            rig.entered_selection();
            assert!(
                crate::render_side::tests::wait_until(|| last().is_some_and(|(open, timers)| open
                    == [true, false, false]
                    && timers[0].is_some())),
                "{:?}",
                last()
            );
            opened_since(since, [true, false, false]);
            let menu = Arc::clone(&rig.selection.as_ref().unwrap().menu);
            for (key, keys, want) in [
                (Some((0x12, 0)), vec![], [false; 3]),
                (Some((0x12, 1)), vec![MenuKey::Enter], [true, false, false]),
                (None, vec![MenuKey::Tab], [false; 3]),
                (None, vec![MenuKey::Tab], [true, false, false]),
                (Some((0x11, 1)), vec![], [false, false, true]),
                (Some((0x12, 0)), vec![], [false, true, false]),
                (Some((0x11, 0)), vec![], [false; 3]),
                (Some((0x11, 1)), vec![], [false, true, false]),
                (Some((0x12, 1)), vec![], [false, false, true]),
                (Some((0x12, 0)), vec![], [false, true, false]),
                (Some((0x11, 0)), vec![], [false; 3]),
            ] {
                if let Some((code, value)) = key {
                    panel_key(&mut set, code, value);
                }
                for k in &keys {
                    menu.push(MenuInput::Key(*k));
                }
                let view = |rig: &crate::play::PlayerRig<'_>| {
                    rig.selection.as_ref().unwrap().screen.view(0, 0, false)
                };
                let before = view(rig);
                let since = clock.now();
                assert!(rig.look().is_none(), "{key:?} {keys:?}");
                assert_eq!(view(rig), before, "{key:?} {keys:?}");
                assert!(rig.render.fence(Duration::from_secs(60)));
                let seen = frames.0.lock().unwrap().len();
                assert!(
                    crate::render_side::tests::wait_until(|| frames.0.lock().unwrap().len() > seen),
                    "no frame"
                );
                opened_since(since, want);
            }
        });
    }

    #[cfg(feature = "dev-tools")]
    #[derive(Clone, Default)]
    struct StripFrames(Arc<std::sync::Mutex<Vec<Vec<String>>>>);

    #[cfg(feature = "dev-tools")]
    impl crate::render_side::FrameSink for StripFrames {
        fn frame(
            &mut self,
            screen: &dyn crate::render_side::Screen,
            _drawn: &crate::measure::Drawn<'_>,
        ) {
            if screen.selection_observations().is_some() {
                self.0.lock().unwrap().push(screen.selection_strip().0);
            }
        }
    }

    #[cfg(feature = "dev-tools")]
    fn panel_edit_over(dir: &tempfile::TempDir) -> (game::ScoreTarget, Vec<String>, Vec<String>) {
        use game::AppRig as _;
        use game::Preparation;
        use skin_model::ScreenKind;

        let limits = crate::render_common::offscreen(1_920, 1_080);
        let skin = crate::selection_skin::fixture_bundle(&limits, dir.path(), "s.json");
        let frames = StripFrames::default();
        let make: crate::render_side::MakeScreen = Box::new(|_| {
            let r = render::Renderer::new(
                render::Target::Offscreen {
                    width: 1_920,
                    height: 1_080,
                },
                render::AdapterChoice::Warp,
            )?;
            Ok(Box::new(crate::menu_screen::MenuScreen::new(
                r,
                Some(render::text::Fonts::runtime()?),
            )) as Box<dyn crate::render_side::Screen>)
        });
        let clock = input::QpcClock::start();
        let link = crate::render_side::spawn(
            make,
            None,
            None,
            clock,
            crate::render_side::tests::view(),
            crate::render_side::tests::measure(clock),
            Box::new(frames.clone()),
        )
        .unwrap();
        assert_eq!(
            link.select(ScreenKind::Selection, Some(skin))
                .wait()
                .unwrap(),
            Preparation::Ready
        );
        let charts = tempfile::tempdir().unwrap();
        let (sel, _) = tree(charts.path(), &[&["a.bms"]]);
        let (mut set, level) = panel_keys();
        let settings = game::Settings {
            device: game::DeviceSettings::default(),
            player: game::PlayerSettings::default(),
        };
        crate::tests::on_rig_hooked(settings, link, clock, |rig, _, _| {
            rig.adjust = None;
            rig.panels = Some(level);
            rig.selection = Some(sel);
            panel_key(&mut set, 0x12, 1);
            rig.entered_selection();
            let menu = Arc::clone(&rig.selection.as_ref().unwrap().menu);
            menu.push(MenuInput::Key(MenuKey::Down));
            assert!(rig.look().is_none());
            assert!(rig.render.fence(Duration::from_secs(60)));
            let seen = frames.0.lock().unwrap().len();
            assert!(
                crate::render_side::tests::wait_until(|| frames.0.lock().unwrap().len() > seen),
                "no frame"
            );
            let sel = rig.selection.as_ref().unwrap();
            assert_eq!(sel.feed.panel(), Some(0));
            let listed = crate::select::panel_lines(0, sel.panel_view.as_ref().unwrap());
            let strip = frames.0.lock().unwrap().last().cloned().unwrap();
            (rig.files.target(), listed, strip)
        })
        .0
    }

    #[cfg(feature = "dev-tools")]
    #[test]
    fn the_panel_overlay_follows_the_skin_and_the_key_table_does_not() {
        let target = game::PlayerSettings::default().target.offset(1);
        let target_line = format!("target: {}", crate::ui_text::Label::Target(target).text());
        let (bare_target, bare_listed, bare_strip) =
            panel_edit_over(&crate::selection_skin::fixture());
        assert_eq!(bare_target, target);
        assert!(
            bare_listed.iter().any(|l| l.ends_with(&target_line)),
            "{bare_listed:?}"
        );
        assert_eq!(bare_strip, bare_listed);
        let (drawn_target, drawn_listed, drawn_strip) =
            panel_edit_over(&crate::selection_skin::panels_fixture());
        assert_eq!(drawn_target, target);
        assert_eq!(drawn_listed, bare_listed);
        assert_eq!(drawn_strip, Vec::<String>::new());
    }

    #[test]
    fn select_input_survives_the_select_loop_drain() {
        let dir = tempfile::tempdir().unwrap();
        let mut sel = selection(dir.path());
        let mut result = ResultInput::new(Arc::clone(&sel.menu), None);
        for key in [MenuKey::Down, MenuKey::Down, MenuKey::Enter] {
            sel.menu.push(MenuInput::Key(key));
        }
        assert_eq!(result.take(), None);
        let chosen = sel.drain(&mut result.pad).expect("Enter chooses");
        assert_eq!(played(chosen).file_name().unwrap(), "c.bms");
    }

    const fn controller_product() -> input::hid::HidProduct {
        input::hid::HidProduct {
            vendor_id: 1,
            product_id: 2,
            interface: None,
        }
    }

    fn controller() -> (
        ResultInput,
        input::SourceSet,
        crate::input_side::Hook,
        crate::input_side::InputLink,
        std::sync::Arc<crate::controls::Controls>,
    ) {
        use eval::ControlId;
        use input::{MenuAction, MenuBindings, MenuEvent};
        controller_with(MenuBindings {
            product: controller_product(),
            controls: vec![(ControlId(2), MenuAction::Press(MenuEvent::Down))],
            step: 2,
            relative: None,
            wrap: None,
        })
    }

    fn controller_with(
        bindings: input::MenuBindings,
    ) -> (
        ResultInput,
        input::SourceSet,
        crate::input_side::Hook,
        crate::input_side::InputLink,
        std::sync::Arc<crate::controls::Controls>,
    ) {
        use input::{DeviceId, DeviceKind, SourceConfig};
        let product = bindings.product;
        let (tap, pad) = input::menu_queue(bindings);
        let mut set = input::SourceSet::new(SourceConfig {
            max_devices: 1,
            max_sources: 1,
            max_held: 4,
            queue_capacity: 4,
            max_arrivals: 1,
        })
        .unwrap();
        set.begin_batch(TimeUs(0));
        set.connect(DeviceId(7), DeviceKind::Controller);
        set.set_product(DeviceId(7), product);
        set.end_batch(TimeUs(0));
        set.set_menu(tap);
        let controls = Arc::new(crate::controls::Controls::new(input::QpcClock::start()));
        controls.set_latch(set.gate().handle());
        controls.set_game(std::thread::current());
        let (hook, link) = crate::input_side::link(
            Arc::clone(&controls),
            crate::input_side::Mode::Clock,
            input::Waker::new().unwrap(),
        );
        let menus = ResultInput::new(Arc::new(MenuQueue::default()), Some(pad));
        (menus, set, hook, link, controls)
    }

    fn press_down(set: &mut input::SourceSet, hook: &mut crate::input_side::Hook, at: i64) {
        press(set, hook, 2, at);
    }

    fn press(
        set: &mut input::SourceSet,
        hook: &mut crate::input_side::Hook,
        control: u32,
        at: i64,
    ) {
        set.begin_batch(TimeUs(at));
        for value in [1, 0] {
            set.packet(&input::Packet {
                device: input::DeviceId(7),
                control: eval::ControlId(control),
                value,
                background: false,
            });
        }
        set.end_batch(TimeUs(at));
        hook.wake(set, TimeUs(at));
    }

    #[test]
    fn controller_navigates_the_practice_page_after_a_logic_refusal() {
        recovers_to_the_practice_page(false);
    }

    #[test]
    fn controller_navigates_after_result_back_to_practice() {
        recovers_to_the_practice_page(true);
    }

    fn recovers_to_the_practice_page(from_result: bool) {
        use crate::result_input::Owner;
        let dir = tempfile::tempdir().unwrap();
        let mut sel = selection(dir.path());
        let (mut menus, mut set, mut hook, link, _controls) = controller();
        menus.menu = Arc::clone(&sel.menu);
        menus.release();
        if from_result {
            assert!(menus.enter());
        }
        let mut in_play = true;
        let mut end_page = Some(crate::render_side::EndPage::default());
        sel.shelf.pause();
        set.menu_mut().unwrap().set_active(true);
        press_down(&mut set, &mut hook, 1_000);
        sel.menu.push(MenuInput::Key(MenuKey::Down));
        assert_eq!(hook.wake(&mut set, TimeUs(2_000)), input::Phase::Tail);
        super::recover(
            &mut menus,
            Owner::Practice,
            &link,
            &mut in_play,
            &mut end_page,
            Some(&mut sel.shelf),
        );
        assert_eq!(hook.wake(&mut set, TimeUs(3_000)), input::Phase::Idle);
        assert!(!in_play);
        assert_eq!(end_page, None);
        assert!(!sel.shelf.paused());
        assert_eq!(menus.owner(), Owner::Practice);
        assert_eq!(menus.take_practice(), None);
        let chart = bms_parser::load_bms(
            b"#BPM 120\n#00111:01\n",
            std::path::Path::new("."),
            &Default::default(),
        )
        .unwrap()
        .chart;
        let mut screen = game::PracticeScreen::new(&chart, &rules::tapestry(), 0);
        press_down(&mut set, &mut hook, 4_000);
        assert_eq!(menus.take(), None);
        let input = menus.take_practice().expect("the press reaches the page");
        assert_eq!(input, game::PracticeInput::Down);
        screen.input(input);
        assert_eq!(screen.row(), game::PracticeRow::To);
        assert_eq!(menus.take_practice(), None);
    }

    #[test]
    fn selection_takes_nothing_queued_for_the_practice_page() {
        use crate::result_input::Owner;
        let dir = tempfile::tempdir().unwrap();
        let mut sel = selection(dir.path());
        let mut menus = ResultInput::new(Arc::clone(&sel.menu), None);
        menus.take_over(Owner::Practice);
        sel.menu.push(MenuInput::Key(MenuKey::Down));
        sel.menu.push(MenuInput::Key(MenuKey::Enter));
        assert_eq!(sel.drain_owned(&mut menus, None, TimeUs(0)), None);
        assert_eq!(menus.take_practice(), Some(game::PracticeInput::Down));
        assert_eq!(menus.take_practice(), Some(game::PracticeInput::Confirm));
        menus.take_over(Owner::Select);
        sel.menu.push(MenuInput::Key(MenuKey::Enter));
        assert!(sel.drain_owned(&mut menus, None, TimeUs(0)).is_some());
    }

    #[cfg(feature = "dev-tools")]
    fn practice_script(
        measures: usize,
        steps: Vec<crate::dev::SelectStep>,
        preset: &rules::RulePreset,
    ) -> (crate::dev::SelectScript, crate::dev::scenario::State) {
        use std::fmt::Write as _;
        let mut text = "#BPM 240\n".to_owned();
        for m in 1..measures {
            writeln!(text, "#{m:03}11:01").unwrap();
        }
        let chart = bms_parser::load_bms(
            text.as_bytes(),
            std::path::Path::new("."),
            &Default::default(),
        )
        .unwrap()
        .chart;
        let screen = game::PracticeScreen::new(&chart, preset, 0);
        assert_eq!(screen.measures().len(), measures);
        let o = crate::dev::scenario::Origin {
            index: 1,
            kind: crate::dev::scenario::StepKind::Practice,
        };
        let script =
            crate::dev::SelectScript::compiled(steps.into_iter().map(|s| (s, o)).collect());
        (script, scenario_state(Some(screen)))
    }

    #[cfg(feature = "dev-tools")]
    fn scenario_state(practice: Option<game::PracticeScreen>) -> crate::dev::scenario::State {
        crate::dev::scenario::State {
            logs: Vec::new(),
            captures: crate::dev::scenario::Captures::of(Vec::new()),
            transitions: crate::dev::transitions::Transitions::default(),
            shots: None,
            recorded: crate::input_side::Recorded {
                keyboard: Vec::new(),
                controller: Vec::new(),
                controller_device: None,
                scratch: game::ScratchConfig::default(),
            },
            chart_input: None,
            pending: None,
            until: None,
            after_fault: false,
            sent: None,
            pad_lands: None,
            practice,
            shown: true,
            rounds: 0,
            nearest: None,
            result_id: None,
            result_seq: 0,
            pad: std::sync::Arc::default(),
        }
    }

    #[cfg(feature = "dev-tools")]
    #[test]
    fn a_scenario_s_logged_play_keeps_the_startup_bga_answer() {
        use crate::dev::SelectStep;
        use crate::dev::scenario::{InputRef, Origin, PlayStep, StepKind};
        let dir = tempfile::tempdir().unwrap();
        let mut sel = unlisted(dir.path(), |library, charts| {
            Shelf::new(
                library,
                charts,
                Duration::from_secs(60),
                None,
                &crate::shelf::tests::coordinator(),
            )
        });
        let o = Origin {
            index: 1,
            kind: StepKind::Play,
        };
        let play = |input| {
            SelectStep::Play(PlayStep {
                input,
                until: None,
                after_fault: false,
                pad: None,
            })
        };
        sel.script = Some(crate::dev::SelectScript::compiled(vec![
            (play(InputRef::Log(0)), o),
            (play(InputRef::Auto), o),
        ]));
        let bga = game::BgaSettings {
            mode: game::BgaMode::Autoplay,
            expand: game::BgaExpand::Off,
        };
        let settings = game::Settings {
            device: game::DeviceSettings::default(),
            player: game::PlayerSettings {
                bga,
                ..game::PlayerSettings::default()
            },
        };
        let render = crate::render_side::tests::Installers::default().spawn_bare();
        let (got, _) = crate::tests::on_rig_with(settings, render, |rig, settings| {
            rig.autoplay = true;
            rig.bga_session = crate::bga_session(settings, true);
            rig.scenario = Some(scenario_state(None));
            rig.selection = Some(sel);
            let mut parts = game::Parts::unsaved(&settings.player);
            let mut config = crate::session_config(
                replay::ReceiveMethod::Scripted,
                Some(game::AutoKeySounds::Scheduled),
            );
            game::AppRig::configure(rig, &mut config, &mut parts);
            let logged = (rig.autoplay, config.autoplay, rig.bga_session);
            let script = rig.selection.as_mut().and_then(|s| s.script.as_mut());
            script.unwrap().done();
            game::AppRig::configure(rig, &mut config, &mut parts);
            (logged, (rig.autoplay, rig.bga_session))
        });
        let startup = game::BgaSession {
            settings: bga,
            autoplay: true,
        };
        assert_eq!(got.0, (false, None, startup), "the logged play");
        assert!(got.0.2.shown(), "the logged play shows the BGA");
        assert_eq!(got.1, (true, startup), "the autoplay");
        let device = game::BgaSession {
            settings: bga,
            autoplay: false,
        };
        assert!(!device.shown(), "a play from the devices");
    }

    #[cfg(feature = "dev-tools")]
    fn drive(
        script: &mut crate::dev::SelectScript,
        state: &mut crate::dev::scenario::State,
        per_key: Duration,
        looks: usize,
    ) -> (Vec<MenuKey>, super::Driven) {
        let mut keys = Vec::new();
        for _ in 0..looks {
            script.age(per_key);
            match super::drive_practice(script, state) {
                super::Driven::Key(key) => {
                    keys.push(key);
                    let screen = state.practice.as_mut().unwrap();
                    let input = crate::practice_page::practice_key(key).unwrap();
                    if screen.input(input) == game::PracticeActed::Changed {
                        state.shown = true;
                    }
                }
                other => return (keys, other),
            }
        }
        (keys, super::Driven::Wait)
    }

    #[cfg(feature = "dev-tools")]
    #[test]
    fn a_dev_select_run_steps_on_the_practice_page() {
        let mut script =
            crate::dev::SelectScript::parse("sleep=0,practice-back,sleep=0,close").unwrap();
        assert!(matches!(
            super::drive_practice_select(&mut script),
            super::Driven::Key(MenuKey::Escape)
        ));
        assert!(matches!(
            super::drive_practice_select(&mut script),
            super::Driven::Close
        ));
        assert!(script.front().is_none());
        let mut script = crate::dev::SelectScript::parse("pick=a.bme,practice-back").unwrap();
        assert!(matches!(
            super::drive_practice_select(&mut script),
            super::Driven::Wait
        ));
        assert!(matches!(
            script.front(),
            Some(crate::dev::SelectStep::Pick(_))
        ));
        let mut script = crate::dev::SelectScript::parse("sleep=60000,practice-back").unwrap();
        assert!(matches!(
            super::drive_practice_select(&mut script),
            super::Driven::Wait
        ));
        assert!(matches!(
            script.front(),
            Some(crate::dev::SelectStep::Sleep(60_000))
        ));
    }

    #[cfg(feature = "dev-tools")]
    #[test]
    fn a_far_practice_page_is_set_one_key_per_showing() {
        use crate::dev::SelectStep;
        let goal = crate::dev::scenario::PracticeGoal {
            from: 99,
            to: 100,
            speed: bms_model::Speed::from_twentieths(15).unwrap(),
            lead_in: TimeUs(2_000_000),
            value: game::PracticeScreen::new(
                &bms_model::ChartBuilder::new(150_000).build().unwrap(),
                &rules::tapestry(),
                0,
            )
            .value(),
            repeat: true,
            input: crate::dev::scenario::InputRef::Log(0),
        };
        let (mut script, mut state) = practice_script(
            101,
            vec![SelectStep::PracticeSet(goal), SelectStep::PracticeStart],
            &rules::tapestry(),
        );
        let (keys, ended) = drive(&mut script, &mut state, Duration::from_millis(250), 400);
        assert_eq!(ended, super::Driven::Wait, "{:?}", script.failure());
        assert!(keys.len() > 80, "{}", keys.len());
        assert_eq!(keys.last(), Some(&MenuKey::Enter));
        assert_eq!(script.front(), None);
        let screen = state.practice.as_ref().unwrap();
        assert_eq!((screen.from(), screen.to()), (99, 100));
        assert_eq!(screen.speed(), goal.speed);
        assert_eq!(screen.row(), game::PracticeRow::Start);
    }

    #[cfg(feature = "dev-tools")]
    #[test]
    fn an_unreachable_practice_value_still_times_out() {
        use crate::dev::SelectStep;
        let goal = crate::dev::scenario::PracticeGoal {
            from: 0,
            to: 2,
            speed: bms_model::Speed::NORMAL,
            lead_in: TimeUs(2_000_000),
            value: rules::GaugeValue(200 * rules::GaugeValue::PERCENT),
            repeat: true,
            input: crate::dev::scenario::InputRef::Log(0),
        };
        let (mut script, mut state) =
            practice_script(2, vec![SelectStep::PracticeSet(goal)], &rules::tapestry());
        let (keys, ended) = drive(&mut script, &mut state, Duration::from_millis(250), 400);
        assert_eq!(ended, super::Driven::Wait);
        assert!(!keys.is_empty());
        script.age(crate::dev::STEP_TIMEOUT);
        assert_eq!(
            super::drive_practice(&mut script, &mut state),
            super::Driven::Failed
        );
        let failure = script.failure().unwrap();
        assert!(failure.contains("did not reach"), "{failure}");
    }

    #[cfg(feature = "dev-tools")]
    #[test]
    fn a_gauge_goal_off_the_pages_steps_fails() {
        use crate::dev::SelectStep;
        let mut preset = rules::tapestry();
        preset.gauges[0].start = rules::GaugeValue(2_050_000);
        let goal = crate::dev::scenario::PracticeGoal {
            from: 0,
            to: 2,
            speed: bms_model::Speed::NORMAL,
            lead_in: TimeUs(2_000_000),
            value: rules::GaugeValue(20 * rules::GaugeValue::PERCENT),
            repeat: true,
            input: crate::dev::scenario::InputRef::Log(0),
        };
        let (mut script, mut state) =
            practice_script(2, vec![SelectStep::PracticeSet(goal)], &preset);
        let (_, ended) = drive(&mut script, &mut state, Duration::from_millis(250), 160);
        assert_eq!(ended, super::Driven::Failed);
        let failure = script.failure().unwrap();
        assert!(failure.starts_with("step 1 (practice): "), "{failure}");
    }

    #[test]
    fn menu_input_from_the_play_is_dropped_at_the_result() {
        let menu = Arc::new(MenuQueue::default());
        let mut result = ResultInput::new(Arc::clone(&menu), None);
        for key in [MenuKey::Right, MenuKey::Left, MenuKey::Down] {
            menu.push(MenuInput::Key(key));
        }
        assert!(result.enter());
        assert!(!result.enter());
        assert_eq!(result.take(), None);
        menu.push(MenuInput::Text("x".to_owned()));
        menu.push(MenuInput::Key(MenuKey::Enter));
        menu.push(MenuInput::Key(MenuKey::Left));
        assert_eq!(result.take(), Some(game::MenuCommand::PrevPreset));
        assert_eq!(result.take(), None);
    }

    #[test]
    fn a_preset_refusal_clears_once_the_shelf_opens() {
        let dir = tempfile::tempdir().unwrap();
        let mut sel = selection(dir.path());
        let notice = |sel: &Selection| sel.screen.page("").lines[2].text.clone();
        let chart = dir.path().join("charts").join("a.bms");
        sel.presets("-".to_owned(), Some("mine.toml: broken".to_owned()), false);
        sel.refused(&chart, "a.bms: the preset cannot open".to_owned(), true);
        assert_eq!(notice(&sel), "a.bms: the preset cannot open");
        sel.presets("mine".to_owned(), None, true);
        assert_eq!(notice(&sel), "a.bms: the preset cannot open");
        sel.dirty = false;
        sel.notice_shown();
        assert!(sel.dirty);
        assert_eq!(notice(&sel), "");
        sel.presets("-".to_owned(), Some("mine.toml: broken".to_owned()), false);
        sel.refused(&chart, "a.bms: the preset cannot open".to_owned(), true);
        sel.notice_shown();
        sel.presets("-".to_owned(), Some("mine.toml: broken".to_owned()), false);
        assert_eq!(notice(&sel), "a.bms: the preset cannot open");
        sel.presets("mine".to_owned(), None, true);
        assert_eq!(notice(&sel), "");
        sel.refused(&chart, "a.bms: no adapter reads it".to_owned(), false);
        sel.screen.notice_shown();
        sel.presets(
            "tapestry".to_owned(),
            Some("presets: denied".to_owned()),
            true,
        );
        assert_eq!(notice(&sel), "a.bms: no adapter reads it");
        sel.screen.set_notice(None);
        assert_eq!(notice(&sel), "presets: denied");
    }

    #[test]
    fn a_choice_retires_the_preset_refusal() {
        let dir = tempfile::tempdir().unwrap();
        let mut sel = selection(dir.path());
        let notice = |sel: &Selection| sel.screen.page("").lines[2].text.clone();
        let chart = dir.path().join("charts").join("a.bms");
        sel.presets("-".to_owned(), Some("mine.toml: broken".to_owned()), false);
        sel.refused(&chart, "a.bms: the preset cannot open".to_owned(), true);
        keys(&mut sel, &[MenuKey::Enter]).expect("Enter chooses");
        sel.refused(&chart, "a.bms: no adapter reads it".to_owned(), false);
        sel.notice_shown();
        assert_eq!(notice(&sel), "a.bms: no adapter reads it");
        sel.presets("mine".to_owned(), None, true);
        assert_eq!(notice(&sel), "a.bms: no adapter reads it");
    }

    #[test]
    fn preset_keys_step_only_outside_the_search_box() {
        use game::PresetStep::{Next, Prev};
        let dir = tempfile::tempdir().unwrap();
        let mut sel = selection(dir.path());
        for key in [
            MenuKey::NextPreset,
            MenuKey::PrevPreset,
            MenuKey::NextPreset,
        ] {
            sel.menu.push(MenuInput::Key(key));
        }
        assert_eq!(sel.drain(&mut Pad::default()), None);
        assert_eq!(
            Vec::from(std::mem::take(&mut sel.preset_steps)),
            [Next, Prev, Next]
        );
        for input in [
            MenuInput::Key(MenuKey::Tab),
            MenuInput::Key(MenuKey::NextPreset),
            MenuInput::Preedit("か".to_owned()),
            MenuInput::Key(MenuKey::PrevPreset),
            MenuInput::Preedit(String::new()),
            MenuInput::Key(MenuKey::NextPreset),
        ] {
            sel.menu.push(input);
        }
        assert_eq!(sel.drain(&mut Pad::default()), None);
        assert!(sel.screen.searching());
        assert!(sel.preset_steps.is_empty());
        for key in [MenuKey::Enter, MenuKey::PrevPreset, MenuKey::Enter] {
            sel.menu.push(MenuInput::Key(key));
        }
        assert!(sel.drain(&mut Pad::default()).is_some());
        assert_eq!(Vec::from(std::mem::take(&mut sel.preset_steps)), [Prev]);
    }

    #[test]
    fn controller_key_7_steps_the_preset_on_select_only() {
        use crate::result_input::Owner;
        let dir = tempfile::tempdir().unwrap();
        let mut sel = selection(dir.path());
        let (key1, key2, key7) = (11, 12, 17);
        let config = game::KeyConfig {
            lanes: [(key1, 1), (key2, 2), (key7, 7)]
                .map(|(control, lane)| game::LaneKey { control, lane })
                .to_vec(),
            retry: None,
            quit: None,
            ..game::KeyConfig::default()
        };
        let bindings = crate::select::menu_bindings(
            &config,
            Some(controller_product()),
            &game::ScratchConfig::default(),
        )
        .unwrap();
        let (mut menus, mut set, mut hook, link, _controls) = controller_with(bindings);
        menus.menu = Arc::clone(&sel.menu);
        menus.release();
        assert!(menus.enter());
        set.menu_mut().unwrap().set_active(true);
        press(&mut set, &mut hook, key7, 1_000);
        assert_eq!(menus.take(), Some(game::MenuCommand::Retry));
        press(&mut set, &mut hook, key7, 2_000);
        let (mut in_play, mut end_lines) = (false, None);
        super::recover(
            &mut menus,
            Owner::Select,
            &link,
            &mut in_play,
            &mut end_lines,
            Some(&mut sel.shelf),
        );
        assert_eq!(hook.wake(&mut set, TimeUs(3_000)), input::Phase::Idle);
        assert_eq!(sel.drain_owned(&mut menus, None, TimeUs(0)), None);
        assert!(sel.preset_steps.is_empty());
        press(&mut set, &mut hook, key2, 4_000);
        assert_eq!(sel.drain_owned(&mut menus, None, TimeUs(0)), None);
        assert!(sel.preset_steps.is_empty());
        assert_eq!(sel.screen.selected().map(|c| &c.path), None);
        press(&mut set, &mut hook, key7, 5_000);
        assert_eq!(sel.drain_owned(&mut menus, None, TimeUs(0)), None);
        assert_eq!(
            Vec::from(std::mem::take(&mut sel.preset_steps)),
            [game::PresetStep::Next]
        );
        press(&mut set, &mut hook, key1, 6_000);
        assert_eq!(sel.drain_owned(&mut menus, None, TimeUs(0)), None);
        press(&mut set, &mut hook, key1, 6_500);
        assert!(sel.drain_owned(&mut menus, None, TimeUs(0)).is_some());
        assert!(sel.preset_steps.is_empty());
        menus.take_over(Owner::Practice);
        press(&mut set, &mut hook, key7, 7_000);
        assert_eq!(menus.take_practice(), Some(game::PracticeInput::Confirm));
    }

    #[test]
    fn a_save_error_replaces_the_refusal_until_written() {
        let dir = tempfile::tempdir().unwrap();
        let mut sel = selection(dir.path());
        let notice = |sel: &Selection| sel.screen.page("").lines[2].text.clone();
        let chart = dir.path().join("charts").join("a.bms");
        sel.refused(&chart, "a.bms: the preset cannot open".to_owned(), true);
        sel.screen.notice_shown();
        sel.presets("beatoraja-style".to_owned(), None, true);
        sel.save_error(Some("denied"), true);
        assert_eq!(notice(&sel), "player.toml を保存できません: denied");
        assert!(!sel.preset_refusal);
        sel.refused(&chart, "a.bms: no adapter reads it".to_owned(), false);
        sel.save_error(Some("denied"), false);
        assert_eq!(notice(&sel), "a.bms: no adapter reads it");
        sel.screen.set_notice(None);
        assert_eq!(notice(&sel), "player.toml を保存できません: denied");
        sel.save_error(None, false);
        assert_eq!(notice(&sel), "");
        sel.refused(&chart, "a.bms: no adapter reads it".to_owned(), false);
        sel.screen.notice_shown();
        sel.save_error(Some("denied"), true);
        assert_eq!(notice(&sel), "player.toml を保存できません: denied");
        sel.refused(&chart, "a.bms: no adapter reads it".to_owned(), false);
        sel.save_error(Some("denied"), true);
        assert_eq!(notice(&sel), "a.bms: no adapter reads it");
        sel.dirty = false;
        sel.notice_shown();
        assert!(sel.dirty);
        assert_eq!(notice(&sel), "player.toml を保存できません: denied");
    }

    #[test]
    fn a_notice_set_again_is_joined_once() {
        let dir = tempfile::tempdir().unwrap();
        let mut sel = selection(dir.path());
        let notice = |sel: &Selection| sel.screen.page("").lines[2].text.clone();
        let chart = dir.path().join("charts").join("a.bms");
        sel.refused(&chart, "a.bms: no adapter reads it".to_owned(), false);
        sel.notice("the selection skin was refused".to_owned());
        sel.refused(&chart, "a.bms: no adapter reads it".to_owned(), false);
        assert_eq!(
            notice(&sel),
            "a.bms: no adapter reads it / the selection skin was refused"
        );
        for i in 0..crate::select::NOTICES {
            sel.notice(format!("notice {i}"));
        }
        let kept: Vec<_> = [
            "a.bms: no adapter reads it",
            "the selection skin was refused",
        ]
        .map(str::to_owned)
        .into_iter()
        .chain((0..crate::select::NOTICES - 2).map(|i| format!("notice {i}")))
        .chain(["…".to_owned()])
        .collect();
        assert_eq!(notice(&sel), kept.join(" / "));
        sel.notice_shown();
        sel.notice("a.bms: no adapter reads it".to_owned());
        assert_eq!(notice(&sel), "a.bms: no adapter reads it");
        sel.notice("the decision skin was refused".to_owned());
        sel.screen.clear_notice();
        sel.notice("a.bms: no adapter reads it".to_owned());
        assert_eq!(
            notice(&sel),
            "the decision skin was refused / a.bms: no adapter reads it"
        );
        sel.notice_shown();
        assert_eq!(notice(&sel), "a.bms: no adapter reads it");
    }

    #[test]
    fn the_select_screen_picks_the_file_error_else_the_listing_error() {
        let dir = tempfile::tempdir().unwrap();
        let presets = dir.path().join("presets");
        std::fs::create_dir_all(&presets).unwrap();
        let mine = presets.join("mine.toml");
        let write = |text: &str| {
            std::fs::write(&mine, text).unwrap();
            std::fs::File::options()
                .write(true)
                .open(&mine)
                .unwrap()
                .set_modified(std::time::SystemTime::now() + Duration::from_secs(60))
                .unwrap();
        };
        let shown = |shelf: &game::Shelf| {
            let (name, error) = super::shelf_shown(Ok(shelf));
            (name, error.map(|(text, _)| text))
        };
        write(&game::preset_to_toml(&rules::tapestry()));
        let mut chosen = game::Shelf::open(presets.clone(), "mine").unwrap();
        assert_eq!(shown(&chosen), ("mine".to_owned(), None));
        write("windows = [");
        chosen.check();
        let (name, error) = shown(&chosen);
        assert_eq!(name, "mine");
        let error = error.unwrap();
        assert!(error.starts_with("mine.toml: "), "{error}");
        assert!(!error.contains(&*presets.to_string_lossy()), "{error}");
        write(&game::preset_to_toml(&rules::tapestry()));
        chosen.check();
        assert_eq!(shown(&chosen), ("mine".to_owned(), None));
        let mut built_in = game::Shelf::open(presets.clone(), "tapestry").unwrap();
        let kept = dir.path().join("kept");
        std::fs::rename(&presets, &kept).unwrap();
        std::fs::write(&presets, b"").unwrap();
        built_in.check();
        let (name, error) = shown(&built_in);
        assert_eq!(name, "tapestry");
        assert!(error.unwrap().starts_with("presets: "));
        std::fs::remove_file(&presets).unwrap();
        std::fs::rename(&kept, &presets).unwrap();
        built_in.check();
        assert_eq!(shown(&built_in), ("tapestry".to_owned(), None));
        let refused = game::Shelf::open(presets.clone(), "nothing").unwrap_err();
        let (name, error) = super::shelf_shown(Err(&refused));
        assert_eq!(name, "-");
        let (text, chain) = error.unwrap();
        assert!(text.contains("`nothing`"), "{text}");
        assert!(!chain.is_empty());
    }

    #[test]
    fn consecutive_search_edits_are_searched_once() {
        let dir = tempfile::tempdir().unwrap();
        let mut sel = selection(dir.path());
        sel.menu.push(MenuInput::Key(MenuKey::Tab));
        let _ = sel.drain(&mut Pad::default());
        for c in ["c", "x"] {
            sel.menu.push(MenuInput::Text(c.to_owned()));
        }
        sel.menu.push(MenuInput::Key(MenuKey::Backspace));
        assert!(sel.drain(&mut Pad::default()).is_none());
        assert!(!sel.search_pending);
        assert_eq!(sel.screen.listed(), 1);
    }

    #[test]
    fn the_ln_mode_key_steps_the_mode_as_panel_two_does() {
        let dir = tempfile::tempdir().unwrap();
        let mut sel = selection(dir.path());
        sel.menu
            .push(MenuInput::Key(MenuKey::Digit(game::ReplaySlot::ALL[2])));
        assert!(sel.drain(&mut Pad::default()).is_none());
        assert_eq!(
            sel.panel_edits,
            [game::PanelEdit::LnMode(game::PanelStep::Next)]
        );
    }

    #[test]
    fn the_ln_mode_event_steps_the_mode_as_the_key_does() {
        let dir = tempfile::tempdir().unwrap();
        let mut sel = selection(dir.path());
        let act = crate::pointer::PointerAct::LnMode;
        assert!(sel.pointer_act(act, None, TimeUs(0)).is_none());
        assert_eq!(
            sel.panel_edits,
            [game::PanelEdit::LnMode(game::PanelStep::Next)]
        );
    }

    #[cfg(feature = "dev-tools")]
    #[test]
    fn the_assist_events_toggle_and_save_their_options() {
        use game::AppRig as _;
        let dir = tempfile::tempdir().unwrap();
        let sel = selection(dir.path());
        crate::tests::on_rig(game::DeviceSettings::default(), |rig, _| {
            rig.selection = Some(sel);
            rig.entered_selection();
            for item in [game::AssistItem::Constant, game::AssistItem::NoMine] {
                let act = crate::pointer::PointerAct::Assist(item);
                let sel = rig.selection.as_mut().unwrap();
                assert!(sel.pointer_act(act, None, TimeUs(0)).is_none());
                assert_eq!(sel.panel_edits, [game::PanelEdit::Assist(item)]);
                rig.edit_panels();
                assert_eq!(took(rig.selection.as_mut().unwrap()), [0, 0, 0, 0, 0, 1]);
            }
            let want = bms_model::AssistOptions {
                constant: true,
                no_mine: true,
                ..bms_model::AssistOptions::NONE
            };
            assert_eq!(rig.files.assist(), want);
            rig.persist();
            let path = rig.files.root().player_settings();
            let written: game::PlayerSettings = game::load_settings(&path).unwrap();
            assert_eq!(written.assist.options(), want);
            assert_eq!(
                crate::tuning::PanelChoices::of(&written),
                rig.files.choices()
            );
        });
    }

    #[cfg(feature = "dev-tools")]
    #[test]
    fn the_failure_events_step_and_save_their_settings() {
        use game::AppRig as _;
        use game::PanelStep::{Next, Prev};
        let dir = tempfile::tempdir().unwrap();
        let sel = selection(dir.path());
        crate::tests::on_rig(game::DeviceSettings::default(), |rig, _| {
            rig.selection = Some(sel);
            rig.entered_selection();
            for edit in [
                game::PanelEdit::OnFailure(Next),
                game::PanelEdit::OnFailure(Next),
                game::PanelEdit::GaugeShiftFloor(Prev),
            ] {
                let act = crate::pointer::PointerAct::Panel(edit);
                let sel = rig.selection.as_mut().unwrap();
                assert!(sel.pointer_act(act, None, TimeUs(0)).is_none());
                assert_eq!(sel.panel_edits, [edit]);
                rig.edit_panels();
                assert_eq!(took(rig.selection.as_mut().unwrap()), [0, 0, 0, 0, 0, 1]);
            }
            assert_eq!(rig.files.on_failure(), game::FailureAction::AutoShift);
            let choices = rig.files.choices();
            assert_eq!(choices.gauge_shift_floor, game::GaugeShiftFloor::Easy);
            let shown = rig.selection.as_ref().unwrap().feed.settings.unwrap();
            assert_eq!(shown.gauge_shift, skin_model::GaugeShift::AutoShift);
            assert_eq!(shown.gauge_shift_floor, skin_model::ShiftFloor::Easy);
            rig.persist();
            let path = rig.files.root().player_settings();
            let written: game::PlayerSettings = game::load_settings(&path).unwrap();
            assert_eq!(written.on_failure, game::FailureAction::AutoShift);
            assert_eq!(written.gauge_shift_floor, game::GaugeShiftFloor::Easy);
            assert_eq!(crate::tuning::PanelChoices::of(&written), choices);
        });
    }

    #[cfg(feature = "dev-tools")]
    #[test]
    fn the_ln_mode_event_reads_the_bests_again() {
        use game::AppRig as _;
        let dir = tempfile::tempdir().unwrap();
        let mut sel = selection(dir.path());
        let preset = rules::tapestry();
        sel.screen.set_bests_preset(Some(preset.clone()));
        let chart = sel.screen.selected().unwrap().sha256;
        let c = library::Contribution {
            assist: None,
            key: library::Key {
                preset_sha256: replay::preset_hash(&preset),
                ln_mode: bms_model::LnMode::Ln,
                chart_sha256: chart,
            },
            id: library::PlayId {
                path: "ab/1-1.tprl".to_owned(),
                body_sha256: [7; 32],
                size: 1,
                mtime_ns: 1,
            },
            best: Some(library::Best {
                ex: 2,
                bp: 0,
                cleared: vec![0b1],
                combo_lamp: eval::ComboLamp::None,
                play: library::Breakdown {
                    body_sha256: [7; 32],
                    ex: 2,
                    ..Default::default()
                },
                ..Default::default()
            }),
            progress: None,
            clear: true,
            ineligible: None,
            sums: library::Sums::default(),
            kind: library::PlayKind::Normal,
        };
        let line = |sel: &Selection| {
            sel.screen
                .page("")
                .lines
                .into_iter()
                .find(|l| l.text.ends_with(" A  / Z"))
                .unwrap()
                .text
        };
        let lamp = preset.gauges[0].id.to_uppercase();
        let shown = format!("    {lamp:11}     2 ☆-   A  / Z");
        crate::tests::on_rig(game::DeviceSettings::default(), |rig, _| {
            rig.selection = Some(sel);
            rig.entered_selection();
            let sel = rig.selection.as_mut().unwrap();
            sel.shelf.best_writer().unwrap().ingest(&c).unwrap();
            assert_ne!(line(sel), shown);
            let act = crate::pointer::PointerAct::LnMode;
            assert!(sel.pointer_act(act, None, TimeUs(0)).is_none());
            rig.edit_panels();
            assert_eq!(rig.files.choices().ln_mode, game::LnModeSetting::Cn);
            let sel = rig.selection.as_mut().unwrap();
            assert_eq!(line(sel), shown);
            assert_eq!(sel.screen.view(0, 0, false).ln_mode, bms_model::LnMode::Cn);
            assert_eq!(took(sel), [0, 0, 0, 0, 0, 1]);
        });
    }

    #[test]
    fn bests_refresh_on_entering_selection() {
        let dir = tempfile::tempdir().unwrap();
        let mut sel = selection(dir.path());
        let preset = rules::tapestry();
        sel.screen.set_bests_preset(Some(preset.clone()));
        sel.entered(TimeUs(1));
        let line = |sel: &Selection| {
            sel.screen
                .page("")
                .lines
                .into_iter()
                .find(|l| l.text.ends_with(" A  / Z"))
                .unwrap()
                .text
        };
        assert!(line(&sel).starts_with(&format!("{} ☆", " ".repeat(4 + 17))));
        let chart = sel.screen.selected().unwrap().sha256;
        let c = library::Contribution {
            assist: None,
            key: library::Key {
                preset_sha256: replay::preset_hash(&preset),
                ln_mode: bms_model::LnMode::Ln,
                chart_sha256: chart,
            },
            id: library::PlayId {
                path: "ab/1-1.tprl".to_owned(),
                body_sha256: [7; 32],
                size: 1,
                mtime_ns: 1,
            },
            best: Some(library::Best {
                ex: 2,
                bp: 0,
                cleared: vec![0b1],
                combo_lamp: eval::ComboLamp::None,
                play: library::Breakdown {
                    body_sha256: [7; 32],
                    ex: 2,
                    ..Default::default()
                },
                ..Default::default()
            }),
            progress: None,
            clear: true,
            ineligible: None,
            sums: library::Sums::default(),
            kind: library::PlayKind::Normal,
        };
        sel.shelf.best_writer().unwrap().ingest(&c).unwrap();
        assert!(line(&sel).starts_with(&format!("{} ☆", " ".repeat(4 + 17))));
        sel.entered(TimeUs(5));
        assert_eq!(sel.entered_at, TimeUs(5));
        let lamp = preset.gauges[0].id.to_uppercase();
        assert_eq!(line(&sel), format!("    {lamp:11}     2 ☆-   A  / Z"));
    }

    fn entry_update(sel: &mut Selection, now: TimeUs) -> crate::selection_skin::SelectionUpdate {
        sel.entered(now);
        let shelf = sel.shelf.status();
        let page = sel.screen.page(&shelf);
        let mut update = sel.update_of(page, now);
        sel.prefetched(&mut update);
        update
    }

    #[test]
    fn a_prepared_entry_is_the_entrys_only_while_its_generation_holds() {
        let dir = tempfile::tempdir().unwrap();
        let (mut sel, roots) = tree(dir.path(), &[&["a.bms", "b.bms"]]);
        let preset = rules::tapestry();
        sel.screen.set_bests_preset(Some(preset.clone()));
        assert_eq!(sel.prefetch_entry(TimeUs(1)), None, "no skin, nothing");
        sel.feed.window = Some((3, 7));
        sel.entered(TimeUs(1));
        let (id, prepared) = sel.prefetch_entry(TimeUs(2)).unwrap();
        let u = entry_update(&mut sel, TimeUs(3));
        assert_eq!(u.prefetched, Some(id));
        assert_eq!(
            (u.lifetime, u.revision, &u.view),
            (prepared.lifetime, prepared.revision, &prepared.view)
        );
        let shelf = sel.shelf.status();
        let mut later = sel.update_of(sel.screen.page(&shelf), TimeUs(3));
        sel.prefetched(&mut later);
        assert_eq!(later.prefetched, Some(id));
        keys(&mut sel, &[MenuKey::Down]);
        let mut moved = sel.update_of(sel.screen.page(&shelf), TimeUs(3));
        sel.prefetched(&mut moved);
        assert_eq!(moved.prefetched, None);
        keys(&mut sel, &[MenuKey::Up]);
        let mut back = sel.update_of(sel.screen.page(&shelf), TimeUs(3));
        assert_eq!(back.view, prepared.view);
        sel.prefetched(&mut back);
        assert_eq!(back.prefetched, None);
        let (_, prepared) = sel.prefetch_entry(TimeUs(4)).unwrap();
        keys(&mut sel, &[MenuKey::Down]);
        let u = entry_update(&mut sel, TimeUs(5));
        assert_eq!(u.prefetched, None, "the place");
        let at_cursor = |v: &skin_model::SelectionView| v.rows[v.cursor.unwrap()].key.clone();
        assert_ne!(at_cursor(&u.view), at_cursor(&prepared.view));
        let (_, prepared) = sel.prefetch_entry(TimeUs(6)).unwrap();
        write_chart(&roots[0], "c.bms");
        settle(&mut sel);
        let u = entry_update(&mut sel, TimeUs(7));
        assert_eq!(u.prefetched, None, "the list");
        let titles = |v: &skin_model::SelectionView| {
            v.rows.iter().map(|r| r.title.clone()).collect::<Vec<_>>()
        };
        assert!(
            titles(&u.view).contains(&"c".to_owned()),
            "{:?}",
            titles(&u.view)
        );
        assert!(!titles(&prepared.view).contains(&"c".to_owned()));
        let (_, prepared) = sel.prefetch_entry(TimeUs(8)).unwrap();
        let chart = sel.screen.selected().unwrap().sha256;
        sel.shelf
            .best_writer()
            .unwrap()
            .ingest(&counted(&preset, chart))
            .unwrap();
        let u = entry_update(&mut sel, TimeUs(9));
        assert_eq!(u.prefetched, None, "the bests");
        let cursor = |v: &skin_model::SelectionView| v.rows[v.cursor.unwrap()].score;
        assert_ne!(cursor(&u.view), cursor(&prepared.view));
    }

    fn first_update(sel: &mut Selection, now: TimeUs) -> crate::selection_skin::SelectionUpdate {
        let shelf = sel.shelf.status();
        let page = sel.screen.page(&shelf);
        let mut update = sel.update_of(page, now);
        sel.prefetched(&mut update);
        update
    }

    fn two_passes(sel: &mut Selection, mut poll: impl FnMut(&mut Selection)) {
        let target = sel.shelf.passes() + 2;
        let begun = Instant::now();
        while sel.shelf.passes() < target {
            assert!(
                begun.elapsed() < Duration::from_secs(600),
                "the scan stopped passing"
            );
            poll(sel);
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    fn passed(sel: &mut Selection) {
        two_passes(sel, |sel| {
            assert!(sel.shelf.pass_finished(Duration::from_secs(600)));
            sel.take_scan(Instant::now());
        });
    }

    fn play_saved(root: &std::path::Path, records: &std::path::Path) {
        let text = std::fs::read_to_string(root.join("hidden.bms")).unwrap();
        let record = crate::bests::common::record_of(&text, 0, Vec::new());
        let folder = records.join(crate::bests::common::hex(&record.chart.identity.sha256));
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("1-1.tprl"), replay::encode(&record)).unwrap();
    }

    #[test]
    fn a_launch_keeps_the_prepared_entry_unless_its_catch_up_counts_a_play() {
        for (counts, polled_mid_pass) in [(false, false), (false, true), (true, false)] {
            let case = format!("counts {counts}, polled mid-pass {polled_mid_pass}");
            let dir = tempfile::tempdir().unwrap();
            let records = dir.path().join("records");
            let root = dir.path().join("root0");
            for file in ["a.bms", "b.bms", "hidden.bms"] {
                write_chart(&root, file);
            }
            if !counts {
                play_saved(&root, &records);
            }
            let roots = [root.clone()];
            let mut first = launched(dir.path(), &roots, Some(records.clone()));
            settle(&mut first);
            let baseline = first.screen.view(0, 0, false).totals;
            drop(first);
            if counts {
                play_saved(&root, &records);
            }
            let mut sel = launched(dir.path(), &roots, Some(records.clone()));
            sel.screen.set_bests_preset(Some(rules::tapestry()));
            sel.feed.window = Some((3, 7));
            let (id, prepared) = sel.prefetch_entry(TimeUs(1)).unwrap();
            sel.entered(TimeUs(2));
            let revision = sel.feed.list_revision;
            sel.dirty = false;
            if polled_mid_pass {
                two_passes(&mut sel, |sel| sel.take_scan(Instant::now()));
            } else {
                passed(&mut sel);
            }
            assert!(sel.dirty, "{case}");
            let u = first_update(&mut sel, TimeUs(3));
            assert_eq!(u.view.list_revision, sel.feed.list_revision, "{case}");
            if counts {
                assert!(sel.feed.list_revision > revision, "{case}");
                assert_eq!(u.prefetched, None, "{case}");
                assert_eq!(u.view.totals.plays, baseline.plays + 1, "{case}");
            } else {
                assert_eq!(sel.feed.list_revision, revision, "{case}");
                assert_eq!(u.prefetched, Some(id), "{case}");
                assert_eq!(u.view.list_revision, prepared.view.list_revision, "{case}");
            }
        }
    }

    #[test]
    fn a_launch_over_a_changed_root_list_lets_the_prepared_entry_go() {
        let dir = tempfile::tempdir().unwrap();
        let outer = dir.path().join("root0");
        write_chart(&outer, "A/x.bms");
        write_chart(&outer, "Z/q/w.bms");
        let alone = [outer.clone()];
        let nested = [outer.clone(), outer.join("A")];
        settle(&mut launched(dir.path(), &alone, None));
        for (what, roots, top_lists_roots) in
            [("added", &nested[..], true), ("dropped", &alone, false)]
        {
            let mut sel = launched(dir.path(), roots, None);
            sel.feed.window = Some((3, 7));
            let (_, prepared) = sel.prefetch_entry(TimeUs(1)).unwrap();
            sel.entered(TimeUs(2));
            let revision = sel.feed.list_revision;
            passed(&mut sel);
            assert!(sel.feed.list_revision > revision, "{what}");
            let u = first_update(&mut sel, TimeUs(3));
            assert_eq!(u.prefetched, None, "{what}");
            assert_ne!(u.view.list_revision, prepared.view.list_revision, "{what}");
            assert_eq!(
                list(&sel).contains(&folder_row("root0", 2)),
                top_lists_roots,
                "{what}: {:?}",
                list(&sel)
            );
        }
    }

    #[test]
    fn a_scan_pass_that_writes_nothing_keeps_the_prepared_entry() {
        let dir = tempfile::tempdir().unwrap();
        let (mut sel, _) = tree(dir.path(), &[&["a.bms", "b.bms"]]);
        settle(&mut sel);
        sel.feed.window = Some((3, 7));
        let (id, prepared) = sel.prefetch_entry(TimeUs(1)).unwrap();
        sel.entered(TimeUs(2));
        let revision = sel.feed.list_revision;
        sel.dirty = false;
        passed(&mut sel);
        assert_eq!(sel.feed.list_revision, revision);
        assert!(sel.dirty, "the page's scan status");
        assert_eq!(sel.shelf.status(), "");
        let u = first_update(&mut sel, TimeUs(3));
        assert_eq!(u.prefetched, Some(id));
        assert_eq!(u.view.list_revision, prepared.view.list_revision);
        assert_eq!(u.view.list_revision, sel.feed.list_revision);
    }

    #[test]
    fn a_scan_pass_that_writes_lets_the_prepared_entry_go() {
        let dir = tempfile::tempdir().unwrap();
        let records = dir.path().join("records");
        let root = dir.path().join("root0");
        for file in ["a.bms", "b.bms", "hidden.bms"] {
            write_chart(&root, file);
        }
        let (mut sel, _) = over_with(dir.path(), vec![root.clone()], Some(records.clone()));
        sel.screen.set_bests_preset(Some(rules::tapestry()));
        settle(&mut sel);
        sel.feed.window = Some((3, 7));
        let titles = |v: &skin_model::SelectionView| {
            v.rows.iter().map(|r| r.title.clone()).collect::<Vec<_>>()
        };
        let mut step = 0;
        let mut written = |sel: &mut Selection, what: &str, change: &dyn Fn(&Selection)| {
            step += 2;
            let (_, prepared) = sel.prefetch_entry(TimeUs(step)).unwrap();
            sel.entered(TimeUs(step));
            let revision = sel.feed.list_revision;
            change(sel);
            passed(sel);
            assert!(sel.feed.list_revision > revision, "{what}");
            let u = first_update(sel, TimeUs(step + 1));
            assert_eq!(u.prefetched, None, "{what}");
            assert_ne!(u.view.list_revision, prepared.view.list_revision, "{what}");
            assert_eq!(u.view.list_revision, sel.feed.list_revision, "{what}");
            (prepared, u)
        };
        let (before, after) = written(&mut sel, "added", &|_| write_chart(&root, "c.bms"));
        assert!(!titles(&before.view).contains(&"c".to_owned()));
        assert!(titles(&after.view).contains(&"c".to_owned()));
        let (before, after) = written(&mut sel, "removed", &|_| {
            std::fs::remove_file(root.join("c.bms")).unwrap();
        });
        assert!(titles(&before.view).contains(&"c".to_owned()));
        assert!(!titles(&after.view).contains(&"c".to_owned()));
        let (before, after) = written(&mut sel, "a best", &|sel| {
            play_saved(&root, &records);
            sel.shelf.best_writer().unwrap().request_pass().unwrap();
        });
        assert_ne!(before.view.totals, after.view.totals);
    }

    fn scanned(sel: &mut Selection) {
        two_passes(sel, |sel| {
            sel.shelf.poll(Instant::now());
        });
    }

    #[test]
    fn preparing_the_entry_leaves_the_live_place_and_cursor() {
        let dir = tempfile::tempdir().unwrap();
        let (mut sel, roots) = tree(dir.path(), &[&["a.bms", "b.bms", "c.bms"]]);
        sel.feed.window = Some((3, 7));
        sel.entered(TimeUs(1));
        let name = |sel: &Selection| {
            sel.screen
                .selected()
                .and_then(|c| c.path.file_name())
                .map(|n| n.to_string_lossy().into_owned())
        };
        for _ in 0..8 {
            if name(&sel).as_deref() == Some("b.bms") {
                break;
            }
            keys(&mut sel, &[MenuKey::Down]);
        }
        assert_eq!(name(&sel).as_deref(), Some("b.bms"));
        std::fs::remove_file(roots[0].join("b.bms")).unwrap();
        scanned(&mut sel);
        let (_, prepared) = sel.prefetch_entry(TimeUs(2)).unwrap();
        let at_cursor = |v: &skin_model::SelectionView| v.rows[v.cursor.unwrap()].title.clone();
        assert_ne!(at_cursor(&prepared.view), "b");
        assert_eq!(name(&sel).as_deref(), Some("b.bms"), "the live cursor");
        write_chart(&roots[0], "b.bms");
        scanned(&mut sel);
        let u = entry_update(&mut sel, TimeUs(3));
        assert_eq!(
            name(&sel).as_deref(),
            Some("b.bms"),
            "restored at the entry"
        );
        assert_eq!(at_cursor(&u.view), "b");
        assert_eq!(u.prefetched, None);
    }

    pub(crate) fn counted(preset: &rules::RulePreset, chart: [u8; 32]) -> library::Contribution {
        library::Contribution {
            assist: None,
            key: library::Key {
                preset_sha256: replay::preset_hash(preset),
                ln_mode: bms_model::LnMode::Ln,
                chart_sha256: chart,
            },
            id: library::PlayId {
                path: "ab/1-1.tprl".to_owned(),
                body_sha256: [7; 32],
                size: 1,
                mtime_ns: 1,
            },
            best: Some(library::Best {
                ex: 2,
                bp: 0,
                cleared: vec![0b1],
                combo_lamp: eval::ComboLamp::None,
                play: library::Breakdown {
                    body_sha256: [7; 32],
                    ex: 2,
                    ..Default::default()
                },
                ..Default::default()
            }),
            progress: None,
            clear: true,
            ineligible: None,
            sums: library::Sums::default(),
            kind: library::PlayKind::Normal,
        }
    }

    #[cfg(feature = "dev-tools")]
    #[test]
    fn the_totals_follow_selection_entry_catch_up_and_preset_changes() {
        use game::AppRig as _;
        use skin_model::PlayerTotals;
        let screens = crate::render_side::tests::Installers::default();
        let render = screens.spawn_bare();
        let dir = tempfile::tempdir().unwrap();
        let records = dir.path().join("records");
        let root = dir.path().join("root0");
        write_chart(&root, "hidden.bms");
        let (sel, _) = over_with(dir.path(), vec![root.clone()], Some(records.clone()));
        let presets = dir.path().join("presets");
        std::fs::create_dir_all(&presets).unwrap();
        let preset = rules::tapestry();
        let count = |sel: &Selection, n: u8| {
            let v = u32::from(n);
            let c = library::Contribution {
                assist: None,
                key: library::Key {
                    preset_sha256: replay::preset_hash(&preset),
                    ln_mode: bms_model::LnMode::Ln,
                    chart_sha256: [n; 32],
                },
                id: library::PlayId {
                    path: format!("x/{n}.tprl"),
                    body_sha256: [n; 32],
                    size: 1,
                    mtime_ns: 1,
                },
                best: None,
                progress: None,
                clear: false,
                ineligible: Some(library::Ineligible::NotFullPlay),
                sums: library::Sums {
                    counts: [v, 2 * v, 3 * v, 4 * v, 5 * v],
                    play_us: 1_000_000 * u64::from(n),
                },
                kind: library::PlayKind::Normal,
            };
            sel.shelf.best_writer().unwrap().ingest(&c).unwrap();
        };
        let at = |plays: u64, clears: u64, sum: u64, poor: u64, play_us: u64| PlayerTotals {
            plays,
            clears,
            counts: [sum, 2 * sum, 3 * sum, 4 * sum, 5 * sum + poor],
            play_us,
        };
        crate::selection::tests::on_selection(sel, &screens, render, |rig| {
            let totals = |rig: &crate::play::PlayerRig<'_>| {
                rig.selection
                    .as_ref()
                    .unwrap()
                    .screen
                    .view(0, 0, false)
                    .totals
            };
            assert_eq!(totals(rig), PlayerTotals::default());
            count(rig.selection.as_ref().unwrap(), 1);
            assert_eq!(totals(rig), PlayerTotals::default(), "not read yet");
            rig.entered_selection();
            assert_eq!(totals(rig), at(1, 0, 1, 0, 1_000_000), "entry");
            let text = std::fs::read_to_string(root.join("hidden.bms")).unwrap();
            let record = crate::bests::common::record_of(&text, 0, Vec::new());
            let folder = records.join(crate::bests::common::hex(&record.chart.identity.sha256));
            std::fs::create_dir_all(&folder).unwrap();
            std::fs::write(folder.join("1-1.tprl"), replay::encode(&record)).unwrap();
            let sel = rig.selection.as_ref().unwrap();
            sel.shelf.best_writer().unwrap().request_pass().unwrap();
            let begun = Instant::now();
            while totals(rig).plays < 2 {
                assert!(
                    begun.elapsed() < Duration::from_secs(600),
                    "the catch-up never counted the record"
                );
                rig.look();
                std::thread::sleep(Duration::from_millis(10));
            }
            assert_eq!(totals(rig), at(2, 1, 1, 1, 3_000_000), "catch-up");
            let shelf = game::Shelf::open(presets.clone(), rig.files.preset()).unwrap();
            count(rig.selection.as_ref().unwrap(), 2);
            rig.presets_changed(Ok(&shelf));
            assert_eq!(totals(rig), at(3, 1, 3, 1, 5_000_000), "a preset");
            count(rig.selection.as_ref().unwrap(), 3);
            let broken = game::Shelf::open(presets.clone(), "missing").unwrap_err();
            rig.presets_changed(Err(&broken));
            assert!(
                rig.selection
                    .as_ref()
                    .unwrap()
                    .screen
                    .bests_preset()
                    .is_none()
            );
            assert_eq!(totals(rig), at(4, 1, 6, 1, 8_000_000), "no preset");
        });
    }

    #[cfg(feature = "dev-tools")]
    fn search(sel: &mut Selection, text: &str) {
        for input in [
            MenuInput::Key(MenuKey::Tab),
            MenuInput::Text(text.to_owned()),
            MenuInput::Key(MenuKey::Enter),
        ] {
            sel.menu.push(input);
        }
        assert!(sel.drain(&mut Pad::default()).is_none());
        assert_eq!(sel.screen.query(), text);
    }

    #[cfg(feature = "dev-tools")]
    fn run_steps(sel: &mut Selection, steps: Vec<crate::dev::SelectStep>) {
        use crate::dev::scenario::{Origin, StepKind};
        let o = Origin {
            index: 1,
            kind: StepKind::Select,
        };
        sel.script = Some(crate::dev::SelectScript::compiled(
            steps.into_iter().map(|s| (s, o)).collect(),
        ));
        let controls = crate::controls::Controls::new(input::QpcClock::start());
        let begun = Instant::now();
        while sel.script.as_ref().unwrap().front().is_some() {
            assert!(
                begun.elapsed() < Duration::from_secs(600),
                "the steps never ended"
            );
            if sel.script(&controls, 0, 0, None, None) {
                let mut batch = Vec::new();
                while let Some(input) = sel.menu.pop() {
                    batch.push(input);
                }
                let keys = batch
                    .iter()
                    .filter(|i| matches!(i, MenuInput::Key(_)))
                    .count();
                assert!(
                    keys <= crate::select::QUEUED_KEYS / 2,
                    "{keys} keys in one batch"
                );
                for input in batch {
                    sel.menu.push(input);
                }
                assert!(sel.drain(&mut Pad::default()).is_none());
            } else {
                sel.shelf.poll(Instant::now());
                std::thread::sleep(Duration::from_millis(10));
            }
        }
        assert_eq!(sel.script.as_ref().unwrap().failure(), None);
        assert_eq!(sel.menu.dropped(), 0, "a key was dropped");
    }

    #[cfg(feature = "dev-tools")]
    #[test]
    fn a_query_replaces_the_search_text() {
        use crate::dev::SelectStep;
        let dir = tempfile::tempdir().unwrap();
        let mut sel = selection(dir.path());
        for (n, text) in [(63, "B"), (crate::select::QUEUED_KEYS * 2 + 5, "C")] {
            search(&mut sel, &"x".repeat(n));
            assert_eq!(sel.screen.listed(), 0);
            run_steps(
                &mut sel,
                vec![
                    SelectStep::Query(text.to_owned()),
                    SelectStep::PickSearched(text.to_owned()),
                ],
            );
            assert_eq!(sel.screen.query(), text);
            assert!(!sel.screen.searching());
            assert_eq!(sel.screen.listed(), 1);
            let chosen = sel.screen.selected().unwrap().path.clone();
            assert_eq!(
                chosen.file_name().unwrap(),
                format!("{}.bms", text.to_lowercase()).as_str()
            );
            run_steps(&mut sel, vec![SelectStep::Query(String::new())]);
        }
    }

    #[cfg(feature = "dev-tools")]
    #[test]
    fn a_path_pick_after_a_search_clears_it() {
        use crate::dev::SelectStep;
        use crate::dev::scenario::Target;
        let dir = tempfile::tempdir().unwrap();
        let mut sel = selection(dir.path());
        search(&mut sel, "B");
        let path = std::path::absolute(dir.path().join("charts").join("c.bms")).unwrap();
        let target = Target {
            identity: std::fs::canonicalize(&path).unwrap(),
            path,
        };
        run_steps(&mut sel, vec![SelectStep::PickPath(target)]);
        assert_eq!(sel.screen.query(), "");
        assert_eq!(sel.screen.listed(), 3);
        let chosen = sel.screen.selected().unwrap().path.clone();
        assert_eq!(chosen.file_name().unwrap(), "c.bms");
    }

    #[cfg(feature = "dev-tools")]
    type Gate = Arc<(std::sync::Mutex<bool>, std::sync::Condvar)>;

    #[cfg(feature = "dev-tools")]
    fn gated(dir: &std::path::Path, steps: &str) -> (Selection, Gate) {
        let gate: Gate = Arc::default();
        let held = Arc::clone(&gate);
        let mut sel = unlisted(dir, move |library, charts| {
            let options = library::ScanOptions {
                on_thread_start: Some(Arc::new(move || {
                    let (open, changed) = &*held;
                    let mut open = open.lock().unwrap();
                    while !*open {
                        open = changed.wait(open).unwrap();
                    }
                })),
                ..library::ScanOptions::default()
            };
            Shelf::with_options(library, charts, Duration::from_secs(60), options)
        });
        sel.script = Some(crate::dev::SelectScript::parse(steps).unwrap());
        (sel, gate)
    }

    #[cfg(feature = "dev-tools")]
    fn open_gate(gate: &Gate) {
        *gate.0.lock().unwrap() = true;
        gate.1.notify_all();
    }

    #[cfg(feature = "dev-tools")]
    #[test]
    fn a_pick_waits_for_a_running_pass() {
        let dir = tempfile::tempdir().unwrap();
        let (mut sel, gate) = gated(dir.path(), "pick=c.bms");
        let controls = crate::controls::Controls::new(input::QpcClock::start());
        assert!(!sel.script(&controls, 0, 0, None, None));
        sel.script.as_mut().unwrap().age(crate::dev::STEP_TIMEOUT);
        assert!(!sel.script(&controls, 0, 0, None, None));
        assert_eq!(sel.script.as_ref().unwrap().failure(), None);
        open_gate(&gate);
        let begun = Instant::now();
        while sel.script.as_ref().unwrap().front().is_some() {
            assert!(
                begun.elapsed() < Duration::from_secs(600),
                "the chart was not picked"
            );
            sel.take_scan(Instant::now());
            if sel.script(&controls, 0, 0, None, None) {
                assert!(sel.drain(&mut Pad::default()).is_none());
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(sel.script.as_ref().unwrap().failure(), None);
        let chosen = sel.screen.selected().unwrap().path.clone();
        assert_eq!(chosen.file_name().unwrap(), "c.bms");
    }

    #[cfg(feature = "dev-tools")]
    #[test]
    fn drawn_on_the_select_screen_waits_for_a_presented_frame() {
        let dir = tempfile::tempdir().unwrap();
        let (mut sel, gate) = gated(dir.path(), "drawn,close");
        let controls = crate::controls::Controls::new(input::QpcClock::start());
        assert!(!sel.script(&controls, 0, 5, None, None));
        assert!(!sel.script(&controls, 0, 5, None, None));
        assert_eq!(
            sel.script.as_ref().unwrap().front(),
            Some(&crate::dev::SelectStep::Drawn)
        );
        assert!(!sel.script(&controls, 0, 6, None, None));
        assert_eq!(sel.script.as_ref().unwrap().front(), None);
        assert_eq!(sel.script.as_ref().unwrap().failure(), None);

        open_gate(&gate);

        let dir = tempfile::tempdir().unwrap();
        let (mut sel, gate) = gated(dir.path(), "drawn,close");
        assert!(!sel.script(&controls, 0, 5, None, None));
        sel.script.as_mut().unwrap().age(crate::dev::STEP_TIMEOUT);
        assert!(!sel.script(&controls, 0, 5, None, None));
        assert_eq!(
            sel.script.as_ref().unwrap().failure(),
            Some("the select screen was not drawn")
        );
        open_gate(&gate);
    }

    #[cfg(feature = "dev-tools")]
    #[test]
    fn a_pick_fails_at_the_watchdog_of_a_running_pass() {
        let dir = tempfile::tempdir().unwrap();
        let (mut sel, gate) = gated(dir.path(), "pick=c.bms");
        let controls = crate::controls::Controls::new(input::QpcClock::start());
        assert!(!sel.script(&controls, 0, 0, None, None));
        sel.script.as_mut().unwrap().age(crate::dev::STEP_WATCHDOG);
        assert!(!sel.script(&controls, 0, 0, None, None));
        let failure = sel.script.as_ref().unwrap().failure().unwrap().to_owned();
        assert!(failure.contains("scan passes included"), "{failure}");
        open_gate(&gate);
    }

    #[cfg(feature = "dev-tools")]
    #[test]
    fn a_pick_times_out_with_no_pass_running() {
        let dir = tempfile::tempdir().unwrap();
        let mut sel = selection(dir.path());
        let begun = Instant::now();
        while sel.shelf.has_scan() {
            assert!(
                begun.elapsed() < Duration::from_secs(600),
                "the pass never ended"
            );
            sel.shelf.poll(Instant::now());
            std::thread::sleep(Duration::from_millis(10));
        }
        sel.script = Some(crate::dev::SelectScript::parse("pick=z.bms").unwrap());
        let controls = crate::controls::Controls::new(input::QpcClock::start());
        assert!(!sel.script(&controls, 0, 0, None, None));
        assert_eq!(sel.script.as_ref().unwrap().failure(), None);
        sel.script.as_mut().unwrap().age(crate::dev::STEP_TIMEOUT);
        assert!(!sel.script(&controls, 0, 0, None, None));
        let failure = sel.script.as_ref().unwrap().failure().unwrap().to_owned();
        assert!(failure.contains("waited 20 s"), "{failure}");
    }

    #[cfg(feature = "dev-tools")]
    #[test]
    fn a_background_step_outlasts_the_step_timeout() {
        use crate::dev::scenario::{Origin, StepKind};
        use crate::dev::{STEP_TIMEOUT, STEP_WATCHDOG, SelectScript, SelectStep};
        let dir = tempfile::tempdir().unwrap();
        let mut sel = selection(dir.path());
        sel.shelf.pause();
        let path = dir.path().join("charts").join("a.bms");
        sel.shelf.leave_to_background(crate::background::Job {
            source: game::ChartSource::new(path, 0, [0; 32]),
            rate: 48_000,
            name: "a.bms".to_owned(),
        });
        assert_eq!(sel.shelf.background(), (false, false));
        let controls = crate::controls::Controls::new(input::QpcClock::start());
        let o = Origin {
            index: 1,
            kind: StepKind::Select,
        };
        for (running, what) in [(true, "held nothing at its gate"), (false, "kept a job")] {
            sel.script = Some(SelectScript::compiled(vec![(
                SelectStep::Background(running),
                o,
            )]));
            sel.script.as_mut().unwrap().age(STEP_TIMEOUT);
            assert!(!sel.script(&controls, 0, 0, None, None));
            let script = sel.script.as_mut().unwrap();
            assert_eq!(script.failure(), None);
            assert!(script.front().is_some());
            script.age(STEP_WATCHDOG);
            assert!(!sel.script(&controls, 0, 0, None, None));
            let failure = sel.script.as_ref().unwrap().failure().unwrap();
            assert!(failure.contains(what), "{failure}");
        }
    }

    #[cfg(feature = "dev-tools")]
    #[test]
    fn a_file_step_waits_for_its_file() {
        use crate::dev::scenario::{Origin, StepKind};
        use crate::dev::{STEP_TIMEOUT, STEP_WATCHDOG, SelectScript, SelectStep};
        let dir = tempfile::tempdir().unwrap();
        let mut sel = selection(dir.path());
        let controls = crate::controls::Controls::new(input::QpcClock::start());
        let o = Origin {
            index: 1,
            kind: StepKind::Select,
        };
        let go = dir.path().join("go");
        sel.script = Some(SelectScript::compiled(vec![(
            SelectStep::File(go.clone()),
            o,
        )]));
        sel.script.as_mut().unwrap().age(STEP_TIMEOUT);
        assert!(!sel.script(&controls, 0, 0, None, None));
        assert!(sel.script.as_ref().unwrap().front().is_some());
        std::fs::write(&go, "").unwrap();
        sel.script(&controls, 0, 0, None, None);
        let script = sel.script.as_ref().unwrap();
        assert_eq!((script.front(), script.failure()), (None, None));
        sel.script = Some(SelectScript::compiled(vec![(
            SelectStep::File(dir.path().join("never")),
            o,
        )]));
        sel.script.as_mut().unwrap().age(STEP_WATCHDOG);
        assert!(!sel.script(&controls, 0, 0, None, None));
        let failure = sel.script.as_ref().unwrap().failure().unwrap();
        assert!(failure.contains("never appeared"), "{failure}");
    }

    // Source: SF-016
    #[test]
    fn the_skin_window_wraps_across_folder_and_chart_rows() {
        use skin_model::{RowKey, RowKind};
        let dir = tempfile::tempdir().unwrap();
        let (mut sel, _) = tree(dir.path(), &[&["f/s/x.bms", "a.bms", "b.bms"]]);
        let window = |sel: &Selection| {
            let v = sel.screen.view(2, 2, false);
            v.rows
                .iter()
                .map(|r| {
                    let label = match (&r.kind, &r.key) {
                        (RowKind::All { .. }, RowKey::All) => "all".to_owned(),
                        (RowKind::Folder { .. }, RowKey::Folder(f)) => {
                            format!("folder {}", f.path().file_name().unwrap().to_string_lossy())
                        }
                        (RowKind::Chart, RowKey::Chart(p)) => {
                            p.file_name().unwrap().to_string_lossy().into_owned()
                        }
                        other => panic!("a row's kind and key disagree: {other:?}"),
                    };
                    (r.index.unwrap(), label)
                })
                .collect::<Vec<_>>()
        };
        let rows = |want: &[(u32, &str)]| {
            want.iter()
                .map(|&(i, l)| (i, l.to_owned()))
                .collect::<Vec<_>>()
        };
        assert_eq!(sel.screen.selectable(), 4);
        assert_eq!(
            window(&sel),
            rows(&[
                (2, "a.bms"),
                (3, "b.bms"),
                (0, "all"),
                (1, "folder f"),
                (2, "a.bms")
            ])
        );
        keys(&mut sel, &[MenuKey::Up]);
        assert_eq!(sel.screen.cursor(), 3);
        assert_eq!(
            window(&sel),
            rows(&[
                (1, "folder f"),
                (2, "a.bms"),
                (3, "b.bms"),
                (0, "all"),
                (1, "folder f")
            ])
        );
        keys(&mut sel, &[MenuKey::Down, MenuKey::Down]);
        assert_eq!(sel.screen.cursor(), 1);
        keys(&mut sel, &[MenuKey::Enter]);
        assert!(matches!(
            sel.screen.view(0, 0, false).place,
            skin_model::SelectionPlace::Folder(_)
        ));
        assert_eq!(window(&sel), rows(&[(0, "x.bms"); 5]));
        keys(&mut sel, &[MenuKey::Escape]);
        assert_eq!(sel.screen.cursor(), 1);
        assert_eq!(
            window(&sel),
            rows(&[
                (3, "b.bms"),
                (0, "all"),
                (1, "folder f"),
                (2, "a.bms"),
                (3, "b.bms")
            ])
        );
    }

    pub(crate) fn tree(
        dir: &std::path::Path,
        roots: &[&[&str]],
    ) -> (Selection, Vec<std::path::PathBuf>) {
        let roots: Vec<_> = roots
            .iter()
            .enumerate()
            .map(|(i, files)| {
                let root = dir.join(format!("root{i}"));
                for file in *files {
                    write_chart(&root, file);
                }
                root
            })
            .collect();
        over(dir, roots)
    }

    pub(crate) fn over(
        dir: &std::path::Path,
        roots: Vec<std::path::PathBuf>,
    ) -> (Selection, Vec<std::path::PathBuf>) {
        over_with(dir, roots, None)
    }

    fn over_with(
        dir: &std::path::Path,
        roots: Vec<std::path::PathBuf>,
        records: Option<std::path::PathBuf>,
    ) -> (Selection, Vec<std::path::PathBuf>) {
        let mut sel = launched(dir, &roots, records);
        let listed: usize = roots.iter().map(|r| walk_count(r)).sum();
        settle(&mut sel);
        if roots.len() > 1 {
            return (sel, roots);
        }
        assert_eq!(sel.screen.listed(), listed, "{:?}", list(&sel));
        (sel, roots)
    }

    fn launched(
        dir: &std::path::Path,
        roots: &[std::path::PathBuf],
        records: Option<std::path::PathBuf>,
    ) -> Selection {
        let (library, _) = open(&DataRoot::new(dir.join("data"))).unwrap();
        let shelf = Shelf::new(
            library,
            roots.to_vec(),
            Duration::ZERO,
            records,
            &crate::shelf::tests::coordinator(),
        );
        Selection {
            shelf,
            screen: SelectScreen::new(roots.to_vec()),
            menu: Arc::new(MenuQueue::default()),
            pointer: crate::pointer::PointerPass::default(),
            dropped_pointer: 0,
            feed: crate::selection_skin::SkinFeed::default(),
            preset_refusal: false,
            ime: None,
            rate: 48_000,
            chosen_at: TimeUs(0),
            loading: None,
            chosen_difficulty: None,
            decision: None,
            practicing: false,
            practice_speed: bms_model::Speed::NORMAL,
            entered_at: TimeUs(0),
            dirty: false,
            search_pending: false,
            preset_steps: std::collections::VecDeque::new(),
            covers_turned: [false; 3],
            panel_edits: Vec::new(),
            panel_cover: game::CoverKind::Sudden,
            panel_view: None,
            volumes_set: [None; 3],
            #[cfg(feature = "dev-tools")]
            act_origin: crate::dev::present_shot::VolumeOrigin::Other,
            cues: crate::select::SelectCues::default(),
            #[cfg(feature = "dev-tools")]
            script: None,
            coord: crate::shelf::tests::coordinator(),
            spawner: game::coord::Spawner::SYSTEM,
            page: crate::page_jobs::PageJobs::new(Arc::new(crate::priority::Unchanged)),
            rest: crate::selection::CursorRest::default(),
            graphs: crate::preview_graphs::GraphCache::default(),
            replays: crate::replay_cache::ReplayCache::default(),
            prefetch: crate::selection::EntryPrefetch::default(),
            decodes: None,
            after_bank: None,
            unload_fault: None,
            #[cfg(feature = "dev-tools")]
            witness: crate::bank_witness::BankWitness::new(),
        }
    }

    fn walk_count(dir: &std::path::Path) -> usize {
        let mut n = 0;
        for e in std::fs::read_dir(dir).unwrap() {
            let path = e.unwrap().path();
            if path.is_dir() {
                n += walk_count(&path);
            } else if !path
                .file_name()
                .unwrap()
                .to_str()
                .unwrap()
                .starts_with("hidden")
            {
                n += 1;
            }
        }
        n
    }

    fn write_chart(root: &std::path::Path, file: &str) {
        let path = root.join(file);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let stem = path.file_stem().unwrap().to_str().unwrap();
        let lane = if stem.starts_with("hidden") {
            "11"
        } else {
            "38"
        };
        std::fs::write(&path, format!("#TITLE {stem}\n#BPM 120\n#001{lane}:01\n")).unwrap();
    }

    pub(crate) fn settle(sel: &mut Selection) {
        scanned(sel);
        sel.refresh();
    }

    pub(crate) fn keys(sel: &mut Selection, pressed: &[MenuKey]) -> Option<game::Pick> {
        for key in pressed {
            sel.menu.push(MenuInput::Key(*key));
        }
        sel.drain(&mut Pad::default())
    }

    fn list(sel: &Selection) -> Vec<String> {
        let page = sel.screen.page("");
        page.lines[3..page.lines.len() - 1]
            .iter()
            .filter(|l| !l.text.is_empty())
            .map(|l| {
                let text = l.text.trim_start();
                let name = text.rsplit("☆-").next().unwrap().trim();
                if l.style == crate::menu_screen::LineStyle::Cursor {
                    format!(">{name}")
                } else {
                    name.to_owned()
                }
            })
            .collect()
    }

    fn cursor(sel: &Selection) -> (String, usize) {
        let lines = list(sel);
        let at = lines.iter().position(|l| l.starts_with('>')).unwrap();
        (lines[at][1..].to_owned(), at)
    }

    #[test]
    fn the_skins_update_follows_the_cursor_and_the_place() {
        use crate::selection_skin::SkinFeed;
        let dir = tempfile::tempdir().unwrap();
        let (mut sel, _) = tree(
            dir.path(),
            &[&["s1/song/a.bms", "s2/song/b.bms", "d.bms", "song/c.bms"]],
        );
        sel.feed = SkinFeed::default();
        sel.feed.window = Some((3, 7));
        let at = |sel: &mut Selection, t: i64| {
            let page = sel.screen.page("");
            sel.feed.update(&sel.screen, page, TimeUs(t))
        };
        sel.feed.enter(TimeUs(100));
        let u = at(&mut sel, 100);
        assert_eq!((u.lifetime, u.revision), (1, 1));
        assert_eq!(u.labels, crate::select::labels(game::ScoreTarget::Max));
        assert_eq!((u.view.rows.len(), u.view.cursor), (7, Some(3)));
        assert_eq!(
            (u.events.entered, u.events.changed),
            (TimeUs(100), TimeUs(100))
        );
        keys(&mut sel, &[MenuKey::Down]);
        let u = at(&mut sel, 200);
        assert_eq!((u.view.rows.len(), u.view.cursor), (7, Some(3)));
        assert_eq!(u.events.changed, TimeUs(200));
        let lists = u.list_revision;
        sel.refresh();
        let u = at(&mut sel, 300);
        assert_eq!(u.events.changed, TimeUs(200));
        assert!(u.list_revision > lists);
        keys(&mut sel, &[MenuKey::Enter]);
        let u = at(&mut sel, 400);
        assert_eq!(
            u.view.place,
            skin_model::SelectionPlace::Folder(vec!["s1".to_owned()])
        );
        assert_eq!(u.events.changed, TimeUs(400));
        keys(&mut sel, &[MenuKey::Escape, MenuKey::Home, MenuKey::Enter]);
        let u = at(&mut sel, 500);
        assert_eq!(u.view.place, skin_model::SelectionPlace::All);
        assert_eq!((u.view.rows.len(), u.view.cursor), (7, Some(3)));
        assert!(
            u.view
                .rows
                .iter()
                .all(|r| r.kind == skin_model::RowKind::Chart)
        );
        assert_eq!(u.events.changed, TimeUs(500));
        sel.feed.enter(TimeUs(600));
        let u = at(&mut sel, 600);
        assert_eq!((u.lifetime, u.revision), (2, 1));
        assert_eq!(
            (u.events.entered, u.events.changed),
            (TimeUs(600), TimeUs(600))
        );
        sel.feed.window = None;
        assert_eq!(at(&mut sel, 700).view.rows.len(), 1);
    }

    #[test]
    fn startup_gives_the_updates_the_skins_window_and_the_notice() {
        let dir = tempfile::tempdir().unwrap();
        let (mut sel, _) = tree(dir.path(), &[&["a.bms", "b.bms", "c.bms"]]);
        sel.started(vec!["refused".to_owned()], Some((3, 7)));
        sel.feed.enter(TimeUs(0));
        let page = sel.screen.page("");
        let u = sel.feed.update(&sel.screen, page, TimeUs(0));
        assert_eq!((u.view.rows.len(), u.view.cursor), (7, Some(3)));
        assert_eq!(u.strip.notice.as_deref(), Some("refused"));
    }

    #[cfg(feature = "dev-tools")]
    pub(crate) fn on_selection<R>(
        sel: Selection,
        screens: &crate::render_side::tests::Installers,
        render: crate::render_side::RenderLink,
        f: impl FnOnce(&mut crate::play::PlayerRig<'_>) -> R,
    ) -> R {
        on_selection_at(sel, screens, render, input::QpcClock::start(), f)
    }

    #[cfg(feature = "dev-tools")]
    pub(crate) fn on_selection_at<R>(
        sel: Selection,
        screens: &crate::render_side::tests::Installers,
        render: crate::render_side::RenderLink,
        clock: input::QpcClock,
        f: impl FnOnce(&mut crate::play::PlayerRig<'_>) -> R,
    ) -> R {
        use game::AppRig as _;
        let settings = game::Settings {
            device: game::DeviceSettings::default(),
            player: game::PlayerSettings::default(),
        };
        let (out, _) = crate::tests::on_rig_hooked(settings, render, clock, |rig, _, _| {
            rig.adjust = None;
            rig.selection = Some(sel);
            rig.entered_selection();
            assert!(crate::render_side::tests::wait_until(|| {
                screens
                    .selections
                    .lock()
                    .unwrap()
                    .iter()
                    .any(|s| s.lifetime == 1)
            }));
            f(rig)
        });
        out
    }

    #[cfg(feature = "dev-tools")]
    #[test]
    fn a_press_during_the_launch_screen_s_fade_confirms_nothing() {
        use game::AppRig as _;
        let dir = tempfile::tempdir().unwrap();
        let (mut sel, roots) = tree(dir.path(), &[&["a.bms"]]);
        sel.screen.show_all();
        assert!(sel.screen.select_path(&roots[0].join("a.bms")));
        let screens = crate::render_side::tests::Installers::default();
        use bms_model::TimeSource as _;
        use std::sync::atomic::Ordering;
        screens.splash.store(true, Ordering::Release);
        screens.launch.store(true, Ordering::Release);
        let clock = input::QpcClock::start();
        let render = screens.spawn_bare_on(clock);
        render.set_launch_elapsed(Some(Duration::from_secs(5)));
        let settings = game::Settings {
            device: game::DeviceSettings::default(),
            player: game::PlayerSettings::default(),
        };
        let enter = |rig: &mut crate::play::PlayerRig<'_>| {
            let at = rig.clock.now();
            rig.selection.as_ref().unwrap().menu.push_stamped(
                MenuInput::Key(MenuKey::Enter),
                Some(crate::select::Observed {
                    stamp: input::Ingress::INITIAL,
                    at,
                }),
            );
        };
        let drawn = || {
            screens
                .selections
                .lock()
                .unwrap()
                .iter()
                .filter(|s| s.lifetime == 1)
                .count()
        };
        let (out, _) = crate::tests::on_rig_hooked(settings, render, clock, |rig, _, _| {
            rig.adjust = None;
            rig.result_input = ResultInput::new(Arc::clone(&sel.menu), None);
            rig.selection = Some(sel);
            rig.entered_selection();
            assert!(rig.render.fence(Duration::from_secs(60)));
            assert_eq!(rig.render.launch_ended(), None);
            enter(rig);
            assert!(rig.choose().is_none(), "chose under the launch screen");
            assert_eq!(drawn(), 0);
            screens.unpresented_selection.store(true, Ordering::Release);
            rig.render
                .set_launch_elapsed(Some(Duration::from_millis(5_300)));
            assert!(crate::render_side::tests::wait_until(|| drawn() >= 3));
            assert_eq!(rig.render.launch_ended(), None, "ended unpresented");
            assert!(rig.choose().is_none(), "the press under it chose");
            enter(rig);
            assert!(rig.choose().is_none(), "chose before selection showed");
            screens
                .unpresented_selection
                .store(false, Ordering::Release);
            assert!(crate::render_side::tests::wait_until(|| {
                rig.render.launch_ended().is_some()
            }));
            assert!(rig.choose().is_none(), "a press before it chose");
            enter(rig);
            rig.choose().is_some()
        });
        assert!(out, "a press after selection showed chose nothing");
    }

    #[cfg(feature = "dev-tools")]
    struct CloseOnDrop<'a>(&'a crate::controls::Controls);

    #[cfg(feature = "dev-tools")]
    impl Drop for CloseOnDrop<'_> {
        fn drop(&mut self) {
            self.0.close();
        }
    }

    #[cfg(feature = "dev-tools")]
    #[test]
    fn a_device_recovery_keeps_the_entry_and_an_entry_again_starts_anew() {
        use std::sync::atomic::Ordering;
        let dir = tempfile::tempdir().unwrap();
        let (sel, _) = tree(dir.path(), &[&["a.bms"]]);
        let menu = Arc::clone(&sel.menu);
        let screens = crate::render_side::tests::Installers::default();
        let render = screens.spawn_bare();
        assert_eq!(
            render
                .select(
                    skin_model::ScreenKind::Selection,
                    Some(crate::render_side::tests::bundle())
                )
                .wait()
                .unwrap(),
            game::Preparation::Ready
        );
        let settings = game::Settings {
            device: game::DeviceSettings::default(),
            player: game::PlayerSettings::default(),
        };
        let mut app_settings = settings.clone();
        app_settings.player.preset = "missing".to_owned();
        let seen = || screens.selections.lock().unwrap().clone();
        let skinned = |lifetime: u64| {
            seen()
                .into_iter()
                .find(|s| s.lifetime == lifetime && s.state.is_some())
        };
        let (ran, _) = crate::tests::on_rig_with(settings, render, |rig, _| {
            rig.adjust = None;
            rig.selection = Some(sel);
            let controls = rig.controls;
            let mut app = game::App::new(
                DataRoot::new(dir.path().join("app")),
                app_settings,
                crate::session_config(replay::ReceiveMethod::Scripted, None),
                Box::new(|s: &game::Settings| game::Parts::unsaved(&s.player)),
                Box::new(game::NoSessionEvents),
            );
            std::thread::scope(|s| {
                s.spawn(|| {
                    let _close = CloseOnDrop(controls);
                    assert!(crate::render_side::tests::wait_until(
                        || skinned(1).is_some()
                    ));
                    let first = skinned(1).unwrap();
                    screens.fail.store(true, Ordering::Release);
                    assert!(crate::render_side::tests::wait_until(|| {
                        screens.builds.load(Ordering::Acquire) >= 2
                    }));
                    screens.fail.store(false, Ordering::Release);
                    assert!(crate::render_side::tests::wait_until(|| {
                        seen().iter().any(|s| s.device != first.device)
                    }));
                    let again = seen()
                        .into_iter()
                        .find(|s| s.device != first.device)
                        .unwrap();
                    assert_eq!(
                        (again.lifetime, again.state, again.events.entered),
                        (1, first.state, first.events.entered),
                        "{again:?}"
                    );
                    assert_eq!(again.events.changed, first.events.changed);
                    menu.push(MenuInput::Key(MenuKey::End));
                    menu.push(MenuInput::Key(MenuKey::Enter));
                    assert!(crate::render_side::tests::wait_until(
                        || skinned(2).is_some()
                    ));
                    let next = skinned(2).unwrap();
                    assert_ne!(next.state, first.state);
                    assert!(next.events.entered > first.events.entered, "{next:?}");
                    assert!(seen().iter().all(|s| s.lifetime <= 2), "{:?}", seen());
                });
                app.run(rig)
            })
        });
        assert!(ran.is_ok(), "{ran:?}");
    }

    #[cfg(feature = "dev-tools")]
    #[test]
    fn leaving_for_a_chart_or_the_practice_page_draws_no_later_update() {
        use bms_model::TimeSource as _;
        use game::AppRig as _;
        for practice in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let (sel, roots) = tree(dir.path(), &[&["a.bms"]]);
            let chart = roots[0].join("a.bms");
            let screens = crate::render_side::tests::Installers::default();
            let drawn = on_selection(sel, &screens, screens.spawn_bare(), |rig| {
                if practice {
                    let c = bms_model::ChartBuilder::new(120_000).build().unwrap();
                    rig.entered_practice(&game::PracticeScreen::new(&c, &rules::tapestry(), 0));
                } else {
                    rig.entered_loading(&chart);
                }
                let sel = rig.selection.as_mut().unwrap();
                sel.dirty = true;
                let images = CursorImages {
                    worker: &rig.chart_images,
                    drawn: rig.selection_chart,
                };
                sel.show(&rig.render, images, None, rig.clock.now());
                assert!(rig.render.fence(Duration::from_secs(5)));
                screens
                    .selections
                    .lock()
                    .unwrap()
                    .iter()
                    .map(|s| s.revision)
                    .collect::<Vec<_>>()
            });
            assert!(
                drawn.contains(&1) && !drawn.contains(&2),
                "{practice}: {drawn:?}"
            );
        }
    }

    #[cfg(feature = "dev-tools")]
    fn result_controller() -> (
        ResultInput,
        input::SourceSet,
        crate::input_side::Hook,
        crate::input_side::InputLink,
    ) {
        let config = game::KeyConfig {
            lanes: [(12, 2), (17, 7)]
                .map(|(control, lane)| game::LaneKey { control, lane })
                .to_vec(),
            retry: None,
            quit: None,
            ..game::KeyConfig::default()
        };
        let bindings = crate::select::menu_bindings(
            &config,
            Some(controller_product()),
            &game::ScratchConfig::default(),
        )
        .unwrap();
        let (mut menus, mut set, hook, link, _controls) = controller_with(bindings);
        menus.release();
        assert!(menus.enter());
        set.menu_mut().unwrap().set_active(true);
        (menus, set, hook, link)
    }

    #[cfg(feature = "dev-tools")]
    fn later(rig: &crate::play::PlayerRig<'_>) -> TimeUs {
        use bms_model::TimeSource as _;
        let t = rig.clock.now();
        while rig.clock.now() == t {}
        rig.clock.now()
    }

    #[cfg(feature = "dev-tools")]
    #[test]
    fn the_state_clock_starts_where_a_play_state_is_entered() {
        use bms_model::TimeSource as _;
        use game::{AppRig as _, Rig as _};
        let dir = tempfile::tempdir().unwrap();
        let (sel, roots) = tree(dir.path(), &[&["a.bms"]]);
        let chart = roots[0].join("a.bms");
        let screens = crate::render_side::tests::Installers::default();
        on_selection(sel, &screens, screens.spawn_bare(), |rig| {
            let turntable =
                |rig: &crate::play::PlayerRig<'_>| rig.play_states.current().map(|s| s.origin);
            let before = later(rig);
            rig.play_state_began();
            let play = rig.state_clock.origin().unwrap();
            assert!(play >= before && play <= rig.clock.now(), "{play:?}");
            assert_eq!(Some(play), turntable(rig));
            later(rig);
            rig.entered_loading(&chart);
            rig.prepare_screen().unwrap();
            assert_eq!(rig.state_clock.origin(), Some(play));
            rig.entered_selection();
            let before = later(rig);
            rig.play_state_began();
            let next = rig.state_clock.origin().unwrap();
            assert!(next >= before && next > play);
            assert_eq!(Some(next), turntable(rig));
            let c = bms_model::ChartBuilder::new(120_000).build().unwrap();
            let page = game::PracticeScreen::new(&c, &rules::tapestry(), 0);
            rig.entered_selection();
            rig.selection.as_mut().unwrap().practicing = true;
            let before = later(rig);
            rig.play_state_began();
            let session = rig.state_clock.origin().unwrap();
            assert!(session >= before);
            later(rig);
            rig.entered_practice(&page);
            rig.entered_loading(&chart);
            rig.prepare_screen().unwrap();
            later(rig);
            rig.prepare_screen().unwrap();
            later(rig);
            rig.turntable_resumed();
            rig.prepare_screen().unwrap();
            rig.entered_practice(&page);
            rig.entered_loading(&chart);
            assert_eq!(rig.state_clock.origin(), Some(session));
            assert_eq!(turntable(rig), Some(session));
            rig.entered_selection();
            let before = later(rig);
            rig.play_state_began();
            assert!(rig.state_clock.origin().unwrap() >= before);
        });
    }

    #[cfg(feature = "dev-tools")]
    fn pad_retry(set: &mut input::SourceSet, hook: &mut crate::input_side::Hook, at: TimeUs) {
        set.menu_mut().unwrap().set_active(true);
        press(set, hook, 17, at.0);
    }

    #[cfg(feature = "dev-tools")]
    #[test]
    fn every_accepted_retry_starts_the_state_clock_afresh() {
        use bms_model::TimeSource as _;
        use game::{AppRig as _, Command, MenuCommand, Rig as _};
        let dir = tempfile::tempdir().unwrap();
        let (sel, roots) = tree(dir.path(), &[&["a.bms"]]);
        let chart = roots[0].join("a.bms");
        let screens = crate::render_side::tests::Installers::default();
        on_selection(sel, &screens, screens.spawn_bare(), |rig| {
            rig.play_state_began();
            rig.entered_loading(&chart);
            let key = |rig: &mut crate::play::PlayerRig<'_>| {
                later(rig);
                rig.controls.command(Command::Retry);
                rig.controls.retry_at().unwrap()
            };
            let begun =
                |rig: &mut crate::play::PlayerRig<'_>, receipt: Option<TimeUs>, after: TimeUs| {
                    later(rig);
                    rig.play_state_began();
                    rig.prepare_screen().unwrap();
                    let origin = rig.state_clock.origin().unwrap();
                    assert_eq!(Some(origin), rig.play_states.current().map(|s| s.origin));
                    assert!(origin > after, "{origin:?} {after:?}");
                    assert_eq!(rig.retry_from, receipt);
                    origin
                };
            type Takes = fn(&mut crate::play::PlayerRig<'_>) -> bool;
            let plays: [(&str, Takes); 2] = [
                ("take", |rig| rig.take() == Some(Command::Retry)),
                ("take_closing", |rig| {
                    rig.take_closing() == Some(Command::Retry)
                }),
            ];
            for (taken_by, take) in plays {
                let receipt = key(rig);
                assert!(take(rig), "{taken_by}");
                begun(rig, Some(receipt), receipt);
            }
            let (menus, mut set, mut hook, _link) = result_controller();
            rig.result_input = menus;
            let first = key(rig);
            assert_eq!(rig.take_menu(), Some(MenuCommand::Retry));
            pad_retry(&mut set, &mut hook, later(rig));
            assert_eq!(rig.take_menu(), Some(MenuCommand::Retry));
            rig.withdraw_result(Some(MenuCommand::Retry));
            begun(rig, Some(first), first);
            rig.result_input.enter();
            set.menu_mut().unwrap().set_active(true);
            press(&mut set, &mut hook, 12, later(rig).0);
            pad_retry(&mut set, &mut hook, later(rig));
            assert_eq!(rig.take_menu(), Some(MenuCommand::Back));
            assert_eq!(rig.take_menu(), Some(MenuCommand::Retry));
            rig.withdraw_result(Some(MenuCommand::Back));
            assert_eq!(rig.pending_retry, None);
            for after_outro in [true, false] {
                rig.result_input.enter();
                key(rig);
                assert_eq!(rig.take_menu(), Some(MenuCommand::Retry));
                let accepted = key(rig);
                assert_eq!(rig.take_menu(), Some(MenuCommand::Retry));
                rig.accept_leaving(MenuCommand::Retry);
                if after_outro {
                    key(rig);
                    assert_eq!(rig.take_menu(), Some(MenuCommand::Retry));
                    pad_retry(&mut set, &mut hook, later(rig));
                    assert_eq!(rig.take_menu(), Some(MenuCommand::Retry));
                    let end = TimeUs(rig.clock.now().0 + 2_000);
                    while rig.clock.now() < end {}
                }
                let served = later(rig);
                rig.serve_leaving(MenuCommand::Retry);
                let origin = begun(rig, Some(accepted), served);
                let outro = if after_outro { 2_000 } else { 1 };
                assert!(origin.0 - accepted.0 >= outro, "{after_outro}");
            }
            rig.result_input.enter();
            pad_retry(&mut set, &mut hook, later(rig));
            let before = later(rig);
            assert_eq!(rig.take_menu(), Some(MenuCommand::Retry));
            let after = rig.clock.now();
            rig.accept_leaving(MenuCommand::Retry);
            rig.serve_leaving(MenuCommand::Retry);
            later(rig);
            rig.play_state_began();
            rig.prepare_screen().unwrap();
            let received = rig.retry_from.unwrap();
            assert!(received >= before && received <= after, "{received:?}");
            key(rig);
            assert_eq!(rig.take_menu(), Some(MenuCommand::Retry));
            rig.prepare_screen().unwrap();
            let withdrawing = key(rig);
            assert_eq!(rig.take_menu(), Some(MenuCommand::Retry));
            rig.withdraw_result(Some(MenuCommand::Retry));
            begun(rig, Some(withdrawing), withdrawing);
        });
    }

    #[cfg(feature = "dev-tools")]
    #[test]
    fn a_runtime_refusal_is_the_notice_of_the_next_update() {
        use game::AppRig as _;
        use std::sync::atomic::Ordering;
        let dir = tempfile::tempdir().unwrap();
        let (sel, _) = tree(dir.path(), &[&["a.bms"]]);
        let screens = crate::render_side::tests::Installers::default();
        let render = screens.spawn_bare();
        let skin = crate::render_side::tests::bundle();
        assert_eq!(
            render
                .select(skin_model::ScreenKind::Selection, Some(skin))
                .wait()
                .unwrap(),
            game::Preparation::Ready
        );
        let next = on_selection(sel, &screens, render, |rig| {
            screens.refuse_selection.store(true, Ordering::Release);
            assert!(crate::render_side::tests::wait_until(|| {
                screens
                    .selections
                    .lock()
                    .unwrap()
                    .iter()
                    .any(|s| s.state.is_none())
            }));
            let before = screens.updates.lock().unwrap().len();
            assert!(rig.choose().is_none());
            assert!(crate::render_side::tests::wait_until(|| {
                screens.updates.lock().unwrap().len() > before
            }));
            screens.updates.lock().unwrap().last().unwrap().clone()
        });
        assert_eq!((next.lifetime, next.revision), (1, 2));
        let notice = next.strip.notice.unwrap_or_default();
        assert!(notice.contains("refused for the test"), "{notice}");
    }

    const ALL: &str = "▶ 全譜面";

    fn all_row(n: u64) -> String {
        format!("{ALL}  ({n})")
    }

    fn folder_row(name: &str, n: u64) -> String {
        format!("▶ {name}  ({n})")
    }

    #[test]
    fn selection_opens_on_top_with_the_all_charts_row_first() {
        let dir = tempfile::tempdir().unwrap();
        let (sel, _) = tree(
            dir.path(),
            &[&[
                "s1/song/a.bms",
                "s2/song/b.bms",
                "d.bms",
                "song/c.bms",
                "hidden/hidden.bms",
            ]],
        );
        assert_eq!(
            list(&sel),
            [
                format!(">{}", all_row(4)),
                folder_row("s1", 1),
                folder_row("s2", 1),
                "c".to_owned(),
                "d".to_owned(),
            ]
        );
    }

    #[test]
    fn each_place_is_named_in_the_title() {
        let dir = tempfile::tempdir().unwrap();
        let (mut sel, _) = tree(dir.path(), &[&["曲集/x/a.bms", "曲集/y/b.bms"]]);
        let title = |sel: &Selection| sel.screen.page("").lines[0].text.clone();
        let order = "  並び順: タイトル  プリセット: ";
        assert!(title(&sel).starts_with(&format!("曲選択  2 譜面{order}")));
        assert_eq!(
            list(&sel),
            [format!(">{}", all_row(2)), folder_row("曲集", 2)]
        );
        keys(&mut sel, &[MenuKey::Down, MenuKey::Enter]);
        assert!(
            title(&sel).starts_with(&format!("曲選択  曲集  2 譜面{order}")),
            "{}",
            title(&sel)
        );
        keys(&mut sel, &[MenuKey::Escape, MenuKey::Up, MenuKey::Enter]);
        assert!(
            title(&sel).starts_with(&format!("曲選択  全譜面  2 譜面{order}")),
            "{}",
            title(&sel)
        );
        let page = sel.screen.page("");
        assert!(
            page.lines.iter().any(|l| l.text == r"▼ 曲集\x"),
            "{:?}",
            page.lines
        );
    }

    #[test]
    fn several_roots_are_rows_and_a_root_of_charts_stays_a_level() {
        let dir = tempfile::tempdir().unwrap();
        let (mut sel, roots) = tree(dir.path(), &[&["a.bms", "b.bms"], &["s/song/c.bms"]]);
        assert_eq!(
            list(&sel),
            [
                format!(">{}", all_row(3)),
                folder_row("root0", 2),
                folder_row("root1", 1),
            ]
        );
        keys(&mut sel, &[MenuKey::Down, MenuKey::Enter]);
        assert_eq!(list(&sel), [">a", "b"]);
        std::fs::remove_file(roots[0].join("a.bms")).unwrap();
        std::fs::remove_file(roots[0].join("b.bms")).unwrap();
        settle(&mut sel);
        assert_eq!(
            list(&sel),
            [all_row(1), format!(">{}", folder_row("root1", 1))]
        );
    }

    #[test]
    fn a_folder_is_entered_and_returned_from_on_its_row_and_line() {
        let dir = tempfile::tempdir().unwrap();
        let (mut sel, _) = tree(
            dir.path(),
            &[&[
                "s1/song/a.bms",
                "s2/song/b.bms",
                "s2/song2/c.bms",
                "s3/song/d.bms",
            ]],
        );
        keys(&mut sel, &[MenuKey::Down, MenuKey::Down]);
        let left = cursor(&sel);
        assert_eq!(left, (folder_row("s2", 2), 2));
        for back in [
            MenuKey::Escape,
            MenuKey::Backspace,
            crate::select::event_key(input::MenuEvent::Key(2)),
        ] {
            let enter = crate::select::event_key(input::MenuEvent::Key(1));
            keys(&mut sel, &[enter]);
            assert_eq!(list(&sel), [">b", "c"]);
            keys(&mut sel, &[MenuKey::Down]);
            assert_eq!(cursor(&sel), ("c".to_owned(), 1));
            keys(&mut sel, &[back]);
            assert_eq!(cursor(&sel), left, "{back:?}");
        }
        keys(&mut sel, &[MenuKey::Enter, MenuKey::Down]);
        let chosen = keys(&mut sel, &[MenuKey::Enter]).expect("a chart is chosen");
        assert_eq!(played(chosen).file_name().unwrap(), "c.bms");
        keys(&mut sel, &[MenuKey::Escape, MenuKey::Home]);
        let before = list(&sel);
        assert!(keys(&mut sel, &[MenuKey::Escape]).is_none());
        assert_eq!(list(&sel), before, "Top stays");
    }

    #[test]
    fn the_all_charts_row_enters_the_list_and_returns() {
        let dir = tempfile::tempdir().unwrap();
        let (mut sel, _) = tree(dir.path(), &[&["s1/song/a.bms", "s2/song/b.bms"]]);
        keys(&mut sel, &[MenuKey::Enter]);
        let lines = list(&sel);
        assert_eq!(lines.len(), 4, "{lines:?}");
        assert!(lines[0].starts_with('▼'), "{lines:?}");
        assert_eq!(lines[1], ">a");
        assert_eq!(sel.screen.listed(), 2);
        keys(&mut sel, &[MenuKey::Backspace]);
        assert_eq!(cursor(&sel), (all_row(2), 0));
    }

    pub(crate) fn slot_record(chart: [u8; 32]) -> replay::PlayRecord {
        let preset = rules::tapestry();
        let profile = game::DeviceSettings::default().profile(&[input::DeviceKind::Keyboard], &[]);
        let mut chart_record = replay::ChartRecord::default();
        chart_record.identity.sha256 = chart;
        chart_record.identity.loader_version = bms_parser::LOADER_VERSION;
        chart_record.transform = replay::TransformRecord {
            id: "passthrough".to_owned(),
            version: 1,
        };
        replay::PlayRecord {
            assist: Default::default(),
            ln_mode: bms_model::LnMode::Ln,
            start_tuning: Some(replay::StartTuning::default()),
            versions: replay::Versions {
                evaluator: rules::Implementation::STANDARD_VERSION,
                app: "0.0.0-test".to_owned(),
                provenance: replay::BuildProvenance::Development,
            },
            chart: chart_record,
            preset: replay::PresetRecord::of(&preset),
            session_policy: "default".to_owned(),
            devices: replay::DeviceRecord {
                sources: vec![replay::SourceRecord {
                    kind: replay::DeviceKind::Keyboard,
                    receive: replay::ReceiveMethod::RawInput,
                    profile: profile.sources[0].clone(),
                    axis_out_of_range: 0,
                }],
                audio_offset: TimeUs(0),
                display_offset: TimeUs(0),
                wake: replay::WakePolicy::Timer {
                    heartbeat_us: 1_000,
                },
            },
            play_type: replay::PlayType::Full,
            speed: bms_model::Speed::NORMAL,
            start: eval::InputStart {
                opened_at: TimeUs(-1_000_000),
                held: Vec::new(),
            },
            events: Vec::new(),
            arrivals: Vec::new(),
            status: replay::Status {
                end: replay::EndStatus::PlayedToEnd,
                finalized: TimeUs(1_000_000),
                incomplete: replay::Incomplete::default(),
            },
        }
    }

    #[test]
    fn the_replay_keys_pick_a_checked_slot_or_refuse_it() {
        let dir = tempfile::tempdir().unwrap();
        let (mut sel, _) = tree(dir.path(), &[&["s/song/a.bms", "b.bms"]]);
        let store = game::ReplaySlots::new(
            dir.path().join("replays"),
            crate::sound_sets_disk::link_count,
        );
        sel.replays = crate::replay_cache::ReplayCache::new(store.clone());
        let [one, two, three, four] = game::ReplaySlot::ALL;
        assert!(keys(&mut sel, &[MenuKey::Down, MenuKey::Replay(two)]).is_none());
        let chart = keys(&mut sel, &[MenuKey::Down]).map_or_else(
            || sel.screen.selected().unwrap().sha256,
            |p| panic!("{p:?}"),
        );
        let record = slot_record(chart);
        store.save(&chart, two, &replay::encode(&record)).unwrap();
        store.save(&chart, three, b"TPRL not a record").unwrap();
        store
            .save(&chart, four, &replay::encode(&slot_record([0x11; 32])))
            .unwrap();
        assert_eq!(sel.replays.sync(Some(&chart)), [false, true, true, true]);

        let picked = keys(&mut sel, &[MenuKey::Replay(two)]).expect("played back");
        let game::Pick::Replay(path, playback) = picked else {
            panic!("{picked:?}");
        };
        assert_eq!(path, sel.screen.selected().unwrap().path);
        assert_eq!(playback.slot, two);
        assert_eq!(playback.record, record);

        for (slot, why) in [
            (one, "THE SLOT IS EMPTY"),
            (three, "THE RECORD CANNOT BE DECODED"),
            (four, "THE RECORD IS ANOTHER CHART'S"),
        ] {
            assert!(keys(&mut sel, &[MenuKey::Replay(slot)]).is_none());
            let page = sel.screen.page("");
            let notice = format!("REPLAY SLOT {} REFUSED: {why}", slot.number());
            assert!(
                page.lines
                    .iter()
                    .any(|l| l.text.to_uppercase().ends_with(&notice)),
                "{notice}: {:?}",
                page.lines.iter().map(|l| &l.text).collect::<Vec<_>>()
            );
        }
    }

    #[test]
    fn practice_acts_only_on_a_chart() {
        let dir = tempfile::tempdir().unwrap();
        let (mut sel, _) = tree(dir.path(), &[&["s/song/a.bms", "b.bms"]]);
        assert!(keys(&mut sel, &[MenuKey::Practice]).is_none());
        assert_eq!(cursor(&sel).0, all_row(2));
        assert!(keys(&mut sel, &[MenuKey::Down, MenuKey::Practice]).is_none());
        assert_eq!(cursor(&sel).0, folder_row("s", 1));
        let picked = keys(&mut sel, &[MenuKey::Down, MenuKey::Practice]).expect("practiced");
        assert!(matches!(picked, game::Pick::Practice(_)), "{picked:?}");
    }

    #[test]
    fn the_search_box_keeps_its_keys_and_a_held_backspace_does_not_climb() {
        let dir = tempfile::tempdir().unwrap();
        let (mut sel, _) = tree(dir.path(), &[&["s/song/ab.bms", "s/song/cd.bms", "e.bms"]]);
        keys(&mut sel, &[MenuKey::Down, MenuKey::Enter]);
        assert_eq!(list(&sel), [">ab", "cd"]);
        keys(&mut sel, &[MenuKey::BackspaceHeld]);
        assert_eq!(list(&sel), [">ab", "cd"], "held, it does not climb");
        keys(&mut sel, &[MenuKey::Tab]);
        sel.menu.push(MenuInput::Text("abc".to_owned()));
        keys(&mut sel, &[MenuKey::BackspaceHeld]);
        assert_eq!(sel.screen.search().text, "ab");
        keys(&mut sel, &[MenuKey::Backspace]);
        assert_eq!(sel.screen.search().text, "a");
        keys(&mut sel, &[MenuKey::Escape]);
        assert!(!sel.screen.searching(), "Escape left the box");
        assert_eq!(sel.screen.search().text, "a");
        assert_eq!(sel.screen.listed(), 1, "the results stay");
    }

    #[test]
    fn a_query_covers_the_place_and_returns_to_it() {
        let dir = tempfile::tempdir().unwrap();
        let (mut sel, _) = tree(
            dir.path(),
            &[&["s/x/xa.bms", "s/x/xb.bms", "s/x/xc.bms", "t/u/xz.bms"]],
        );
        keys(&mut sel, &[MenuKey::Down, MenuKey::Enter, MenuKey::Down]);
        let place = cursor(&sel);
        assert_eq!(place, ("xb".to_owned(), 1));
        keys(&mut sel, &[MenuKey::Tab]);
        sel.menu.push(MenuInput::Text("x".to_owned()));
        keys(&mut sel, &[MenuKey::Enter]);
        assert_eq!(sel.screen.listed(), 4, "the whole library");
        assert!(sel.screen.page("").lines[0].text.contains("検索結果"));
        keys(&mut sel, &[MenuKey::Escape]);
        assert_eq!(sel.screen.search().text, "");
        assert_eq!(cursor(&sel), place);
        keys(&mut sel, &[MenuKey::Tab]);
        sel.menu.push(MenuInput::Text("x".to_owned()));
        keys(&mut sel, &[MenuKey::Backspace, MenuKey::Enter]);
        assert_eq!(cursor(&sel), place);
        keys(&mut sel, &[MenuKey::Tab]);
        sel.menu.push(MenuInput::Text("x".to_owned()));
        keys(&mut sel, &[MenuKey::Enter, MenuKey::Down, MenuKey::Tab]);
        assert_eq!(cursor(&sel).0, "xc");
        sel.menu.push(MenuInput::Key(MenuKey::Backspace));
        sel.menu.push(MenuInput::Text("x".to_owned()));
        keys(&mut sel, &[MenuKey::Enter, MenuKey::Escape]);
        assert_eq!(cursor(&sel), place);
    }

    #[test]
    fn a_querys_end_finds_the_row_by_the_rule() {
        let dir = tempfile::tempdir().unwrap();
        let (mut sel, roots) = tree(
            dir.path(),
            &[&["s/x/a.bms", "s/x/b.bms", "s/x/c.bms", "t/u/z.bms"]],
        );
        keys(&mut sel, &[MenuKey::Down, MenuKey::Enter, MenuKey::Down]);
        assert_eq!(cursor(&sel).0, "b");
        keys(&mut sel, &[MenuKey::Tab]);
        sel.menu.push(MenuInput::Text("b".to_owned()));
        keys(&mut sel, &[MenuKey::Enter]);
        std::fs::remove_file(roots[0].join("s/x/b.bms")).unwrap();
        write_chart(&roots[0], "s/x/bb.bms");
        settle(&mut sel);
        keys(&mut sel, &[MenuKey::Escape]);
        assert_eq!(cursor(&sel).0, "c");
        assert_eq!(list(&sel), ["a", "bb", ">c"]);
    }

    #[test]
    fn a_refresh_keeps_a_folders_cursor_by_the_rule() {
        let dir = tempfile::tempdir().unwrap();
        let (mut sel, roots) = tree(
            dir.path(),
            &[&["s/x/m.bms", "s/x/n.bms", "s/x/o.bms", "t/u/z.bms"]],
        );
        let root = &roots[0];
        keys(&mut sel, &[MenuKey::Down, MenuKey::Enter, MenuKey::Down]);
        assert_eq!(cursor(&sel), ("n".to_owned(), 1));
        write_chart(root, "s/y/a.bms");
        write_chart(root, "s/y/z.bms");
        settle(&mut sel);
        assert_eq!(list(&sel), ["a", "m", ">n", "o", "z"]);
        std::fs::remove_file(root.join("s/x/n.bms")).unwrap();
        settle(&mut sel);
        assert_eq!(list(&sel), ["a", "m", ">o", "z"]);
        std::fs::remove_file(root.join("s/x/o.bms")).unwrap();
        std::fs::remove_file(root.join("s/y/z.bms")).unwrap();
        settle(&mut sel);
        assert_eq!(list(&sel), ["a", ">m"]);
        std::fs::remove_dir_all(root.join("t")).unwrap();
        write_chart(root, "r/q/k.bms");
        settle(&mut sel);
        assert_eq!(list(&sel), ["a", ">m"]);
        keys(&mut sel, &[MenuKey::Escape]);
        assert_eq!(
            list(&sel),
            [
                all_row(3),
                folder_row("r", 1),
                format!(">{}", folder_row("s", 2))
            ]
        );
    }

    #[test]
    fn the_all_chart_list_is_entered_on_its_first_row() {
        let dir = tempfile::tempdir().unwrap();
        let (mut sel, _) = tree(dir.path(), &[&["a/z.bms", "b/a.bms"]]);
        assert_eq!(
            list(&sel),
            [format!(">{}", all_row(2)), "a".to_owned(), "z".to_owned()]
        );
        keys(&mut sel, &[MenuKey::Enter]);
        assert_eq!(cursor(&sel).0, "z", "{:?}", list(&sel));
        keys(&mut sel, &[MenuKey::Escape]);
        assert_eq!(cursor(&sel).0, all_row(2));
    }

    #[test]
    fn an_overlapping_root_reached_through_another_stays_a_level() {
        let dir = tempfile::tempdir().unwrap();
        let outer = dir.path().join("root0");
        write_chart(&outer, "A/x.bms");
        write_chart(&outer, "A/B/y.bms");
        write_chart(&outer, "Z/q/w.bms");
        let (mut sel, _) = over(dir.path(), vec![outer.clone(), outer.join("A")]);
        assert_eq!(
            list(&sel),
            [
                format!(">{}", all_row(5)),
                folder_row("root0", 3),
                folder_row("A", 2),
            ]
        );
        keys(&mut sel, &[MenuKey::Down, MenuKey::Enter]);
        assert_eq!(
            list(&sel),
            [format!(">{}", folder_row("A", 2)), folder_row("Z", 1)]
        );
        keys(&mut sel, &[MenuKey::Enter]);
        assert_eq!(list(&sel), [">x", "y"]);
        std::fs::remove_file(outer.join("A/B/y.bms")).unwrap();
        settle(&mut sel);
        assert_eq!(list(&sel), [">x"]);
    }

    #[test]
    fn a_newly_populated_root_stays_open() {
        let dir = tempfile::tempdir().unwrap();
        let outer = dir.path().join("root0");
        std::fs::create_dir_all(outer.join("A")).unwrap();
        write_chart(&outer, "Z/q/w.bms");
        let (mut sel, _) = over(dir.path(), vec![outer.clone(), outer.join("A")]);
        keys(&mut sel, &[MenuKey::Down, MenuKey::Enter]);
        write_chart(&outer, "A/x.bms");
        write_chart(&outer, "A/B/y.bms");
        settle(&mut sel);
        keys(&mut sel, &[MenuKey::Home, MenuKey::Enter]);
        assert_eq!(list(&sel), [">x", "y"]);
        std::fs::remove_file(outer.join("A/B/y.bms")).unwrap();
        settle(&mut sel);
        assert_eq!(list(&sel), [">x"]);
    }

    #[test]
    fn a_place_no_longer_a_level_goes_up() {
        let dir = tempfile::tempdir().unwrap();
        let (mut sel, roots) = tree(
            dir.path(),
            &[&[
                "a/x.bms",
                "a/b/y.bms",
                "p/q/r/deep.bms",
                "p/q/r2/deep2.bms",
                "p/t/u/w.bms",
            ]],
        );
        let root = &roots[0];
        keys(&mut sel, &[MenuKey::Down, MenuKey::Enter]);
        assert_eq!(list(&sel), [">x", "y"]);
        std::fs::remove_file(root.join("a/b/y.bms")).unwrap();
        settle(&mut sel);
        assert_eq!(cursor(&sel).0, folder_row("p", 3));
        write_chart(root, "a/b/y.bms");
        settle(&mut sel);
        keys(
            &mut sel,
            &[MenuKey::Home, MenuKey::Down, MenuKey::Enter, MenuKey::Tab],
        );
        assert_eq!(sel.screen.listed(), 2);
        sel.menu.push(MenuInput::Text("y".to_owned()));
        keys(&mut sel, &[MenuKey::Enter]);
        std::fs::remove_file(root.join("a/b/y.bms")).unwrap();
        settle(&mut sel);
        keys(&mut sel, &[MenuKey::Escape]);
        assert_eq!(cursor(&sel).0, folder_row("p", 3));
        keys(&mut sel, &[MenuKey::Enter]);
        assert_eq!(cursor(&sel).0, folder_row("q", 2));
        keys(&mut sel, &[MenuKey::Enter]);
        assert_eq!(list(&sel), [">deep", "deep2"]);
        std::fs::remove_dir_all(root.join("p/q")).unwrap();
        settle(&mut sel);
        assert_eq!(list(&sel), [format!(">{}", folder_row("t", 1))]);
    }

    #[test]
    fn a_song_folder_gaining_a_subfolder_becomes_a_row() {
        let dir = tempfile::tempdir().unwrap();
        let (mut sel, roots) = tree(dir.path(), &[&["s/a.bms", "z.bms"]]);
        keys(&mut sel, &[MenuKey::Down]);
        assert_eq!(cursor(&sel).0, "a");
        write_chart(&roots[0], "s/t/u/b.bms");
        settle(&mut sel);
        assert_eq!(
            list(&sel),
            [all_row(3), folder_row("s", 2), ">z".to_owned()]
        );
    }

    #[test]
    fn a_folder_is_its_directory_and_an_order_moves_only_charts() {
        let dir = tempfile::tempdir().unwrap();
        let (mut sel, roots) = tree(
            dir.path(),
            &[&["b/x/same.bms", "a/y/same.bms", "n.bms", "m.bms"]],
        );
        std::fs::write(roots[0].join("m.bms"), "#TITLE m\n#ARTIST z\n#00138:01\n").unwrap();
        std::fs::write(roots[0].join("n.bms"), "#TITLE n\n#ARTIST a\n#00138:01\n").unwrap();
        settle(&mut sel);
        let names = |sel: &Selection| -> Vec<String> {
            let page = sel.screen.page("");
            page.lines[4..8]
                .iter()
                .map(|l| l.text.trim().to_owned())
                .collect()
        };
        let by_title = names(&sel);
        assert_eq!(by_title[0], folder_row("a", 1));
        assert_eq!(by_title[1], folder_row("b", 1));
        assert!(by_title[2].contains(" m "), "{by_title:?}");
        keys(&mut sel, &[MenuKey::Order]);
        let by_artist = names(&sel);
        assert_eq!(by_artist[..2], by_title[..2]);
        assert!(by_artist[2].contains(" n "), "{by_artist:?}");
    }

    #[derive(Debug, PartialEq, Eq)]
    struct Read {
        rows: Vec<RowRead>,
        cursor: Option<usize>,
        position: Option<skin_model::Ratio>,
        place: skin_model::SelectionPlace,
        folder_charts: Vec<u32>,
        query: String,
        labels: skin_model::ChartLabels,
        notes: Option<(u32, u32, u32)>,
        bpm: Option<(bms_model::Tempo, bms_model::Tempo, bms_model::Tempo)>,
        length: Option<TimeUs>,
        random: bool,
        score: skin_model::RowScore,
        max_ex: Option<u64>,
    }

    #[derive(Debug, PartialEq, Eq)]
    struct RowRead {
        key: skin_model::RowKey,
        kind: skin_model::RowKind,
        title: String,
        level: String,
        difficulty: Option<u8>,
        score: skin_model::RowScore,
    }

    fn read(view: &skin_model::SelectionView) -> Read {
        use skin_model::RowKind;
        let selected = view.selected.as_ref().expect("a chart is selected");
        let summary = selected.summary;
        Read {
            rows: view
                .rows
                .iter()
                .map(|r| RowRead {
                    key: r.key.clone(),
                    kind: r.kind,
                    title: r.title.clone(),
                    level: r.level.clone(),
                    difficulty: r.difficulty,
                    score: r.score,
                })
                .collect(),
            cursor: view.cursor,
            position: view.position,
            place: view.place.clone(),
            folder_charts: view
                .rows
                .iter()
                .filter_map(|r| match r.kind {
                    RowKind::Folder { charts } | RowKind::All { charts } => Some(charts),
                    RowKind::Chart | RowKind::Heading => None,
                })
                .collect(),
            query: view.query.clone(),
            labels: selected.labels.clone(),
            notes: summary.map(|s| (s.taps, s.longs, s.mines)),
            bpm: summary.map(|s| (s.tempo_start, s.tempo_min, s.tempo_max)),
            length: summary.map(|s| s.length),
            random: selected.random,
            score: selected.score,
            max_ex: selected.max_ex,
        }
    }

    #[test]
    fn rows_that_are_not_charts_carry_no_chart_facts() {
        use skin_model::{RowKind, RowView};
        let facts = |r: &RowView| (r.level_value, r.features.is_some(), r.random);
        let dir = tempfile::tempdir().unwrap();
        let (mut sel, roots) = tree(dir.path(), &[&["s/x/a.bms", "s/y/b.bms"]]);
        std::fs::write(
            roots[0].join("c.bms"),
            "#TITLE c\n#PLAYLEVEL 9\n#BPM 120\n#00138:01\n\
             #RANDOM 2\n#IF 1\n#00118:01\n#ENDIF\n",
        )
        .unwrap();
        settle(&mut sel);
        let v = sel.screen.view(0, 10, true);
        let kinds: Vec<_> = v.rows.iter().map(|r| r.kind).collect();
        assert_eq!(
            kinds,
            [
                RowKind::All { charts: 3 },
                RowKind::Folder { charts: 2 },
                RowKind::Chart
            ]
        );
        assert_eq!(facts(&v.rows[0]), (0, false, false));
        assert_eq!(facts(&v.rows[1]), (0, false, false));
        assert_eq!(facts(&v.rows[2]), (9, true, true));
        keys(&mut sel, &[MenuKey::Enter]);
        let v = sel.screen.view(10, 10, true);
        let headings: Vec<_> = v
            .rows
            .iter()
            .filter(|r| r.kind == RowKind::Heading)
            .collect();
        assert_eq!(headings.len(), 3, "{:?}", v.rows);
        for h in headings {
            assert_eq!(facts(h), (0, false, false));
        }
    }

    #[test]
    fn a_nested_place_names_every_folder_entered() {
        use skin_model::SelectionPlace;
        let place = |sel: &Selection| sel.screen.view(0, 0, false).place;
        let names = |n: &[&str]| SelectionPlace::Folder(n.iter().map(|&s| s.to_owned()).collect());
        let dir = tempfile::tempdir().unwrap();
        let (mut sel, _) = tree(dir.path(), &[&["A/B/x/1.bms", "A/B/y/2.bms", "A/z/3.bms"]]);
        settle(&mut sel);
        assert_eq!(place(&sel), SelectionPlace::Top);
        keys(&mut sel, &[MenuKey::Down, MenuKey::Enter]);
        assert_eq!(place(&sel), names(&["A"]));
        keys(&mut sel, &[MenuKey::Enter]);
        assert_eq!(place(&sel), names(&["A", "B"]));
        keys(&mut sel, &[MenuKey::Escape]);
        assert_eq!(place(&sel), names(&["A"]));

        let dir = tempfile::tempdir().unwrap();
        let (mut sel, _) = tree(dir.path(), &[&["a/x/1.bms", "a/y/2.bms"], &["b/z/3.bms"]]);
        settle(&mut sel);
        keys(&mut sel, &[MenuKey::Down, MenuKey::Enter]);
        assert_eq!(place(&sel), names(&["root0"]));
        keys(&mut sel, &[MenuKey::Enter]);
        assert_eq!(place(&sel), names(&["root0", "a"]));
    }

    #[test]
    fn a_consumer_reads_every_selection_fact_from_the_view() {
        use skin_model::{
            ChartLabels, FolderId, OwnLamp, Ratio, RowKey, RowKind, RowScore, SelectionPlace,
        };
        let dir = tempfile::tempdir().unwrap();
        let (mut sel, roots) = tree(dir.path(), &[&["s/x/a.bms"]]);
        std::fs::write(
            roots[0].join("c.bms"),
            "#TITLE c\n#SUBTITLE sub\n#ARTIST art\n#SUBARTIST sa\n#GENRE g\n#PLAYLEVEL 7\n\
             #DIFFICULTY 4\n#BPM 150\n#BPM01 300\n\
             #00111:01\n#00118:01\n#001D3:01\n#00108:01\n#00211:01\n",
        )
        .unwrap();
        settle(&mut sel);
        let mut preset = rules::tapestry();
        preset.gauges[0].id = "easy".to_owned();
        let c = sel
            .shelf
            .search(&library::Search {
                text: "c",
                sort: library::Sort::Title,
                by_folder: false,
                limit: 1,
            })
            .unwrap()
            .remove(0);
        sel.screen.set_bests_preset(Some(preset));
        sel.screen.set_bests(
            bms_model::LnMode::Ln,
            std::collections::HashMap::from([(
                c.sha256,
                library::Score {
                    assist: None,
                    plays: 3,
                    clears: 0,
                    best: Some(library::Best {
                        ex: 3,
                        bp: 1,
                        cleared: vec![1],
                        combo_lamp: eval::ComboLamp::None,
                        ..Default::default()
                    }),
                },
            )]),
        );
        keys(&mut sel, &[MenuKey::Down, MenuKey::Down]);
        let bpm =
            |n: u128| bms_model::Tempo::from_units(n * bms_model::Tempo::UNITS_PER_BPM).unwrap();
        let other = |key, kind, title: &str| RowRead {
            key,
            kind,
            title: title.to_owned(),
            level: String::new(),
            difficulty: None,
            score: RowScore::Unplayed,
        };
        let best = RowScore::Best {
            plays: 3,
            ex: 3,
            bp: 1,
            lamp: OwnLamp::Cleared {
                gauge: 0,
                rank: rules::tapestry().gauges[0].lamp,
                look: skin_model::GaugeLook::Easy,
            },
        };
        let chart = |score| RowRead {
            key: RowKey::Chart(roots[0].join("c.bms")),
            kind: RowKind::Chart,
            title: "c".to_owned(),
            level: "7".to_owned(),
            difficulty: Some(4),
            score,
        };
        let mut want = Read {
            rows: vec![
                other(RowKey::All, RowKind::All { charts: 2 }, ""),
                other(
                    RowKey::Folder(FolderId::new(roots[0].join("s"))),
                    RowKind::Folder { charts: 1 },
                    "s",
                ),
                chart(best),
            ],
            cursor: Some(2),
            position: Ratio::new(2, 2),
            place: SelectionPlace::Top,
            folder_charts: vec![2, 1],
            query: String::new(),
            labels: ChartLabels {
                title: "c".to_owned(),
                subtitle: "sub".to_owned(),
                artist: "art".to_owned(),
                subartist: "sa".to_owned(),
                genre: "g".to_owned(),
                level: "7".to_owned(),
                level_value: 7,
                difficulty: Some(4),
            },
            notes: Some((3, 0, 1)),
            bpm: Some((bpm(150), bpm(150), bpm(300))),
            length: Some(TimeUs(2_400_000)),
            random: false,
            score: best,
            max_ex: Some(6),
        };
        assert_eq!(read(&sel.screen.view(5, 5, true)), want);
        keys(&mut sel, &[MenuKey::Tab]);
        sel.menu.push(MenuInput::Text("c".to_owned()));
        keys(&mut sel, &[MenuKey::Enter]);
        let view = sel.screen.view(5, 5, true);
        let got = read(&view);
        want.score = RowScore::Unplayed;
        want.rows = vec![
            other(
                RowKey::Heading(FolderId::new(roots[0].clone())),
                RowKind::Heading,
                &roots[0].display().to_string(),
            ),
            chart(RowScore::Unplayed),
        ];
        want.cursor = Some(1);
        want.position = None;
        want.place = SelectionPlace::Results;
        want.folder_charts = Vec::new();
        want.query = "c".to_owned();
        assert_eq!(got, want);
    }

    #[cfg(feature = "dev-tools")]
    pub(crate) fn capture_state(
        captures: crate::dev::scenario::Captures,
    ) -> crate::dev::scenario::State {
        crate::dev::scenario::State {
            logs: Vec::new(),
            captures,
            transitions: crate::dev::transitions::Transitions::default(),
            shots: None,
            recorded: crate::input_side::Recorded {
                keyboard: Vec::new(),
                controller: Vec::new(),
                controller_device: None,
                scratch: game::ScratchConfig::default(),
            },
            chart_input: None,
            pending: None,
            until: None,
            after_fault: false,
            sent: None,
            pad_lands: None,
            practice: None,
            shown: false,
            rounds: 0,
            nearest: None,
            result_id: None,
            result_seq: 0,
            pad: std::sync::Arc::default(),
        }
    }

    #[cfg(feature = "dev-tools")]
    fn one_capture(
        dir: &std::path::Path,
        axis: crate::dev::scenario::Axis,
    ) -> crate::dev::scenario::Captures {
        let c = crate::dev::scenario::Captures::of(vec![(TimeUs(0), dir.join("c.png"))]);
        c.set_axis(0, axis);
        c.set_hold(0, true);
        c
    }

    #[cfg(feature = "dev-tools")]
    fn capture_origin() -> crate::dev::scenario::Origin {
        crate::dev::scenario::Origin {
            index: 1,
            kind: crate::dev::scenario::StepKind::Capture,
        }
    }

    #[cfg(feature = "dev-tools")]
    #[test]
    fn a_select_capture_is_armed_with_the_looks_publication() {
        use crate::dev::scenario::{Axis, CaptureState};
        use game::AppRig as _;
        let dir = tempfile::tempdir().unwrap();
        let sel = selection(dir.path());
        let captures = one_capture(dir.path(), Axis::Select(TimeUs(0)));
        crate::tests::on_rig(game::DeviceSettings::default(), |rig, _| {
            rig.adjust = None;
            rig.selection = Some(sel);
            rig.entered_selection();
            rig.scenario = Some(capture_state(captures.clone()));
            let s = rig.selection.as_mut().unwrap();
            s.script = Some(crate::dev::SelectScript::compiled(vec![(
                crate::dev::SelectStep::Capture(0),
                capture_origin(),
            )]));
            s.dirty = true;
            let before = s.feed.published();
            assert!(rig.look().is_none());
            let after = rig.selection.as_ref().unwrap().feed.published();
            assert!(after.1 > before.1, "{before:?} {after:?}");
            assert!(
                matches!(
                    captures.states()[0],
                    CaptureState::Selecting { lifetime, revision, .. } if (lifetime, revision) == after
                ),
                "{:?}",
                captures.states()
            );
        });
    }

    #[cfg(feature = "dev-tools")]
    #[test]
    fn held_select_capture_defers_the_next_step() {
        use crate::dev::scenario::{Axis, CaptureState};
        let dir = tempfile::tempdir().unwrap();
        let mut sel = selection(dir.path());
        let captures = one_capture(dir.path(), Axis::Select(TimeUs(0)));
        let o = capture_origin();
        sel.script = Some(crate::dev::SelectScript::compiled(vec![
            (crate::dev::SelectStep::Capture(0), o),
            (crate::dev::SelectStep::Up, o),
        ]));
        let controls = crate::controls::Controls::new(input::QpcClock::start());
        assert!(!sel.script(&controls, 0, 0, Some(&captures), None));
        captures.arm_select(0, 1, 1);
        assert!(!sel.script(&controls, 0, 0, Some(&captures), None));
        assert!(!sel.script(&controls, 0, 0, Some(&captures), None));
        assert_eq!(
            sel.script.as_ref().unwrap().front(),
            Some(&crate::dev::SelectStep::Capture(0))
        );
        assert!(
            sel.menu.pop().is_none(),
            "a step ran while the capture held"
        );
        captures.set_state(0, CaptureState::Succeeded);
        assert!(sel.script(&controls, 0, 0, Some(&captures), None));
        assert_eq!(sel.menu.pop(), Some(MenuInput::Key(MenuKey::Escape)));
    }

    #[cfg(feature = "dev-tools")]
    #[test]
    fn a_result_back_ends_its_identity() {
        use crate::dev::scenario::{Axis, CaptureState};
        use game::AppRig as _;
        let dir = tempfile::tempdir().unwrap();
        let captures = one_capture(dir.path(), Axis::Result(TimeUs(400_000)));
        crate::tests::on_rig(game::DeviceSettings::default(), |rig, _| {
            rig.adjust = None;
            rig.scenario = Some(capture_state(captures.clone()));
            rig.generation = 3;
            captures.arm(0);
            captures.bind(3);
            assert_eq!(captures.states()[0], CaptureState::AwaitingResult(3));
            rig.result_began();
            let id = rig.scenario.as_ref().unwrap().result_id;
            assert_eq!(id.map(|i| (i.seq, i.generation)), Some((1, 3)));
            assert!(matches!(
                captures.states()[0],
                CaptureState::Resulting { seq: 1, .. }
            ));
            rig.entered_selection();
            assert_eq!(rig.scenario.as_ref().unwrap().result_id, None);
            assert_eq!(
                captures.states()[0],
                CaptureState::Failed(
                    "the result left before a frame at 400 ms on its result axis".to_owned()
                )
            );
            rig.entered_selection();
        });
    }

    #[cfg(feature = "dev-tools")]
    #[test]
    fn a_withdrawn_result_is_superseded() {
        use crate::dev::scenario::{Axis, CaptureState};
        let dir = tempfile::tempdir().unwrap();
        let captures = one_capture(dir.path(), Axis::Result(TimeUs(0)));
        crate::tests::on_rig(game::DeviceSettings::default(), |rig, _| {
            rig.scenario = Some(capture_state(captures.clone()));
            rig.result_began();
            captures.arm_result(0, 1, 0, None);
            rig.result_began();
            let sc = rig.scenario.as_ref().unwrap();
            assert_eq!(sc.result_id.map(|i| i.seq), Some(2));
            assert!(matches!(captures.states()[0], CaptureState::Failed(_)));
        });
    }

    #[cfg(feature = "dev-tools")]
    #[test]
    fn a_retry_ends_its_results_identity() {
        crate::tests::on_rig(game::DeviceSettings::default(), |rig, _| {
            rig.scenario = Some(capture_state(
                crate::dev::scenario::Captures::of(Vec::new()),
            ));
            rig.result_began();
            rig.before_rebuild();
            assert!(rig.scenario.as_ref().unwrap().result_id.is_some());
            rig.result_leaving = true;
            rig.before_rebuild();
            assert!(rig.scenario.as_ref().unwrap().result_id.is_none());
        });
    }

    #[cfg(feature = "dev-tools")]
    #[test]
    fn entered_practice_finishes_a_result() {
        use game::AppRig as _;
        let (_, state) = practice_script(3, Vec::new(), &rules::tapestry());
        let screen = state.practice.clone().unwrap();
        crate::tests::on_rig(game::DeviceSettings::default(), |rig, _| {
            rig.adjust = None;
            rig.scenario = Some(capture_state(
                crate::dev::scenario::Captures::of(Vec::new()),
            ));
            rig.result_began();
            rig.entered_practice(&screen);
            assert!(rig.scenario.as_ref().unwrap().result_id.is_none());
        });
    }

    #[cfg(feature = "dev-tools")]
    #[test]
    fn the_quit_key_leaves_a_practice_entry_a_reimport_holds() {
        use std::sync::atomic::{AtomicBool, Ordering};

        use game::AppRig as _;

        use crate::reimport::tests::{Calls, held, session, target};
        use crate::reimport::{Installed, Reimport};
        let _serial = crate::imports::tests::serial();
        let (_, state) = practice_script(3, Vec::new(), &rules::tapestry());
        let screen = state.practice.clone().unwrap();
        crate::tests::on_rig(game::DeviceSettings::default(), |rig, _| {
            rig.adjust = None;
            rig.scenario = Some(capture_state(
                crate::dev::scenario::Captures::of(Vec::new()),
            ));
            let calls = Calls::default();
            let release = Arc::new(AtomicBool::new(false));
            rig.reimport = Reimport::new(Installed {
                play: None,
                decision: Some(crate::imports::tests::choice("/work/decision", "d.json")),
                result: None,
                session: session(game::BgaMode::On),
                target: Some(target()),
                build: Some(held(&calls, &release)),
            });
            rig.bga_session.settings.mode = game::BgaMode::Off;
            rig.reimport_at_choice();
            assert!(rig.reimport.running());
            let late = Arc::clone(&release);
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_secs(120));
                late.store(true, Ordering::Release);
            });
            rig.controls.quit_leaves();
            rig.controls.command(game::Command::Quit);
            rig.entered_practice(&screen);
            assert!(!rig.reimport.running(), "the import ended");
            assert!(!release.load(Ordering::Acquire), "cancelled, not let go");
            assert!(
                rig.scenario.as_ref().unwrap().practice.is_none(),
                "the page is not opened"
            );
            assert!(rig.controls.leaving(), "the quit stays pending");
            assert_eq!(rig.controls.take(), Some(game::Command::Quit));
        });
    }

    #[cfg(feature = "dev-tools")]
    #[test]
    fn a_play_runs_result_capture_ends_at_shutdown() {
        use crate::dev::scenario::{Axis, CaptureState};
        let dir = tempfile::tempdir().unwrap();
        let captures = one_capture(dir.path(), Axis::Result(TimeUs(5_000)));
        crate::tests::on_rig(game::DeviceSettings::default(), |rig, _| {
            rig.scenario = Some(capture_state(captures.clone()));
            rig.result_began();
            captures.arm_result(0, 1, 0, None);
        });
        assert_eq!(
            captures.states()[0],
            CaptureState::Failed(
                "the run ended before a frame at 5 ms on its result axis".to_owned()
            )
        );
    }

    #[cfg(feature = "dev-tools")]
    fn result_steps(steps: Vec<crate::dev::SelectStep>) -> (crate::dev::SelectScript, MenuQueue) {
        let o = capture_origin();
        let script =
            crate::dev::SelectScript::compiled(steps.into_iter().map(|s| (s, o)).collect());
        (script, MenuQueue::default())
    }

    #[cfg(feature = "dev-tools")]
    fn result_at(page: u64, view: u64, drawn: bool, scene: bool) -> super::ResultAt {
        result_views(page, view, drawn, scene, view)
    }

    #[cfg(feature = "dev-tools")]
    fn result_views(page: u64, view: u64, drawn: bool, scene: bool, views: u64) -> super::ResultAt {
        result_leaving(page, view, drawn, scene, views, false)
    }

    #[cfg(feature = "dev-tools")]
    fn result_leaving(
        page: u64,
        view: u64,
        drawn: bool,
        scene: bool,
        views: u64,
        leaving: bool,
    ) -> super::ResultAt {
        super::ResultAt {
            id: Some(crate::measure::ResultId {
                seq: 4,
                generation: 2,
            }),
            page,
            view: Some(view),
            drawn,
            scene: scene.then_some(TimeUs(1_500_000)),
            views,
            leaving,
            left: false,
            accepts: true,
            input: None,
            origin: None,
            now: TimeUs(0),
        }
    }

    #[cfg(feature = "dev-tools")]
    fn result_left() -> super::ResultAt {
        super::ResultAt {
            left: true,
            ..result_leaving(1, 1, true, true, 1, true)
        }
    }

    #[cfg(feature = "dev-tools")]
    #[test]
    fn a_result_capture_after_a_view_command_waits_for_its_publication() {
        use crate::dev::scenario::{Axis, CaptureState};
        let dir = tempfile::tempdir().unwrap();
        let captures = one_capture(dir.path(), Axis::Result(TimeUs(400_000)));
        captures.set_local(0);
        let (mut script, menu) = result_steps(vec![
            crate::dev::SelectStep::Next,
            crate::dev::SelectStep::Capture(0),
            crate::dev::SelectStep::Back,
        ]);
        crate::tests::on_rig(game::DeviceSettings::default(), |rig, _| {
            let mut run = |at| {
                super::script_result(&mut script, rig.controls, &menu, Some(&captures), None, at)
            };
            run(result_at(3, 7, true, false));
            assert_eq!(menu.pop(), Some(MenuInput::Key(MenuKey::Right)));
            run(result_at(3, 7, true, false));
            run(result_at(4, 8, false, false));
            assert_eq!(captures.states()[0], CaptureState::Unarmed);
            run(result_at(4, 8, true, false));
            assert_eq!(
                captures.states()[0],
                CaptureState::Resulting {
                    seq: 4,
                    page: 4,
                    view: Some(8)
                }
            );
        });
    }

    #[cfg(feature = "dev-tools")]
    #[test]
    fn a_view_command_holds_back_until_its_publication_is_drawn() {
        let (mut script, menu) = result_steps(vec![
            crate::dev::SelectStep::Next,
            crate::dev::SelectStep::Back,
        ]);
        crate::tests::on_rig(game::DeviceSettings::default(), |rig, _| {
            let controls = rig.controls;
            let mut run = |at| super::script_result(&mut script, controls, &menu, None, None, at);
            run(result_at(3, 7, true, false));
            assert_eq!(menu.pop(), Some(MenuInput::Key(MenuKey::Right)));
            run(result_at(3, 7, true, false));
            run(result_views(4, 7, true, false, 7));
            run(result_at(5, 8, false, false));
            assert_eq!(controls.take(), None, "back overtook the view command");
            run(result_at(5, 8, true, false));
            assert_eq!(controls.take(), Some(game::Command::Quit));
            assert!(menu.pop().is_none());
        });
    }

    #[cfg(feature = "dev-tools")]
    #[test]
    fn a_held_result_capture_holds_the_next_capture() {
        use crate::dev::scenario::{Axis, CaptureState};
        let dir = tempfile::tempdir().unwrap();
        let captures = crate::dev::scenario::Captures::of(vec![
            (TimeUs(0), dir.path().join("a.png")),
            (TimeUs(0), dir.path().join("b.png")),
        ]);
        for i in 0..2 {
            captures.set_axis(i, Axis::Result(TimeUs(400_000 * (1 - i as i64))));
            captures.set_hold(i, true);
            captures.set_local(i);
        }
        let (mut script, menu) = result_steps(vec![
            crate::dev::SelectStep::Capture(0),
            crate::dev::SelectStep::Capture(1),
            crate::dev::SelectStep::Back,
        ]);
        crate::tests::on_rig(game::DeviceSettings::default(), |rig, _| {
            let mut run = |at| {
                super::script_result(&mut script, rig.controls, &menu, Some(&captures), None, at)
            };
            run(result_at(3, 7, true, false));
            assert!(matches!(
                captures.states()[0],
                CaptureState::Resulting { .. }
            ));
            assert_eq!(captures.states()[1], CaptureState::Unarmed);
            run(result_at(3, 7, true, false));
            assert_eq!(captures.states()[1], CaptureState::Unarmed);
            captures.set_state(0, CaptureState::Succeeded);
            run(result_at(3, 7, true, false));
            assert_eq!(
                captures.states()[1],
                CaptureState::Resulting {
                    seq: 4,
                    page: 3,
                    view: Some(7)
                }
            );
        });
    }

    #[cfg(feature = "dev-tools")]
    #[test]
    fn stay_waits_for_its_page_within_the_bound() {
        let stay = |bound: Duration, at| {
            let (mut script, menu) = result_steps(vec![crate::dev::SelectStep::Stay]);
            script.set_hold_bound(bound);
            crate::tests::on_rig(game::DeviceSettings::default(), |rig, _| {
                super::script_result(&mut script, rig.controls, &menu, None, None, at);
            });
            script.failure().map(str::to_owned)
        };
        let long = Duration::from_secs(600);
        assert_eq!(stay(long, result_at(1, 1, false, false)), None);
        assert_eq!(
            stay(Duration::ZERO, result_at(1, 1, false, false)).as_deref(),
            Some("step 1 (capture): the result was not drawn within the render bound")
        );
        assert_eq!(
            stay(long, result_at(1, 1, true, false)).as_deref(),
            Some("step 1 (capture): stay needs a result skin's scene time; none is in force")
        );
        assert_eq!(stay(long, result_at(1, 1, true, true)), None);
        assert_eq!(stay(long, result_leaving(1, 1, true, false, 1, true)), None);
        let hour = super::ResultAt {
            scene: Some(TimeUs(3_600_000_000)),
            ..result_at(1, 1, true, true)
        };
        assert_eq!(
            stay(Duration::from_secs(60), hour).as_deref(),
            Some(
                "step 1 (capture): stay waits for the result skin's scene time, 3600000 ms, \
                 longer than the render bound of 60000 ms"
            )
        );
        assert_eq!(
            stay(Duration::ZERO, result_at(1, 1, true, true)).as_deref(),
            Some(
                "step 1 (capture): the result did not leave by its scene time within the render \
                 bound: its scene time 1500 ms, no leaving accepted, waited 0 ms of 0 ms"
            )
        );
        assert_eq!(stay(Duration::ZERO, result_left()), None);
        for scene in [true, false] {
            let crossing = result_leaving(1, 1, true, scene, 1, true);
            assert_eq!(stay(long, crossing), None, "scene {scene}");
            let failure = stay(Duration::ZERO, crossing);
            assert!(
                failure.as_deref().is_some_and(|f| f.starts_with(
                    "step 1 (capture): the result did not leave by its scene time within the \
                     render bound: "
                ) && f.contains("its outro begun")),
                "scene {scene}: {failure:?}"
            );
        }
    }

    #[cfg(feature = "dev-tools")]
    fn before_input() -> super::ResultAt {
        super::ResultAt {
            accepts: false,
            input: Some(TimeUs(1_000_000)),
            origin: Some(TimeUs(5_000_000)),
            now: TimeUs(5_400_000),
            ..result_at(3, 7, true, false)
        }
    }

    #[cfg(feature = "dev-tools")]
    fn after_input() -> super::ResultAt {
        super::ResultAt {
            accepts: true,
            now: TimeUs(6_100_000),
            ..before_input()
        }
    }

    #[cfg(feature = "dev-tools")]
    #[test]
    fn a_command_before_the_input_time_waits_for_it() {
        use crate::dev::SelectStep;
        for (step, sent) in [
            (SelectStep::Back, Some(game::Command::Quit)),
            (SelectStep::Retry, Some(game::Command::Retry)),
            (SelectStep::Next, None),
        ] {
            let (mut script, menu) = result_steps(vec![step.clone()]);
            crate::tests::on_rig(game::DeviceSettings::default(), |rig, _| {
                let controls = rig.controls;
                let mut run =
                    |at| super::script_result(&mut script, controls, &menu, None, None, at);
                run(before_input());
                run(before_input());
                assert_eq!(controls.take(), None, "{step:?} sent before the input time");
                assert!(menu.pop().is_none(), "{step:?} sent before the input time");
                run(result_at(3, 7, true, false));
                assert_eq!(controls.take(), sent, "{step:?}");
                if sent.is_none() {
                    assert_eq!(menu.pop(), Some(MenuInput::Key(MenuKey::Right)));
                }
            });
            assert_eq!(script.failure(), None, "{step:?}");
        }
    }

    #[cfg(feature = "dev-tools")]
    #[test]
    fn close_does_not_wait_for_the_input_time() {
        let (mut script, menu) = result_steps(vec![crate::dev::SelectStep::Close]);
        crate::tests::on_rig(game::DeviceSettings::default(), |rig, _| {
            super::script_result(&mut script, rig.controls, &menu, None, None, before_input());
            assert!(rig.controls.quitting());
        });
    }

    #[cfg(feature = "dev-tools")]
    #[test]
    fn a_command_held_past_the_bound_fails() {
        let (mut script, menu) = result_steps(vec![crate::dev::SelectStep::Back]);
        script.set_hold_bound(Duration::ZERO);
        crate::tests::on_rig(game::DeviceSettings::default(), |rig, _| {
            super::script_result(&mut script, rig.controls, &menu, None, None, before_input());
            assert_eq!(rig.controls.take(), None);
            assert!(rig.controls.quitting());
        });
        assert_eq!(
            script.failure(),
            Some(
                "step 1 (capture): the result did not take input within the render bound: its \
                 input time 1000 ms from its start at 5000 ms, now 400 ms after the start; \
                 waited 0 ms of 0 ms"
            )
        );
    }

    #[cfg(feature = "dev-tools")]
    #[test]
    fn each_command_waits_for_the_gate_on_its_own_deadline() {
        use crate::dev::SelectStep;
        let (mut script, menu) = result_steps(vec![SelectStep::Next, SelectStep::Back]);
        script.set_hold_bound(Duration::from_millis(300));
        crate::tests::on_rig(game::DeviceSettings::default(), |rig, _| {
            let controls = rig.controls;
            let mut run = |at| super::script_result(&mut script, controls, &menu, None, None, at);
            run(before_input());
            std::thread::sleep(Duration::from_millis(100));
            run(after_input());
            assert_eq!(menu.pop(), Some(MenuInput::Key(MenuKey::Right)));
            std::thread::sleep(Duration::from_millis(250));
            run(super::ResultAt {
                page: 4,
                view: Some(8),
                views: 8,
                ..after_input()
            });
            assert_eq!(controls.take(), Some(game::Command::Quit));
        });
        assert_eq!(script.failure(), None);
    }

    #[cfg(feature = "dev-tools")]
    #[test]
    fn a_gate_opening_after_the_deadline_does_not_release_the_command() {
        use crate::dev::SelectStep;
        for (step, sent) in [
            (SelectStep::Back, Some(game::Command::Quit)),
            (SelectStep::Next, None),
        ] {
            for (bound, late) in [
                (Duration::from_millis(30), true),
                (Duration::from_secs(60), false),
            ] {
                let (mut script, menu) = result_steps(vec![step.clone()]);
                script.set_hold_bound(bound);
                crate::tests::on_rig(game::DeviceSettings::default(), |rig, _| {
                    let controls = rig.controls;
                    let mut run =
                        |at| super::script_result(&mut script, controls, &menu, None, None, at);
                    run(before_input());
                    assert!(!controls.quitting(), "{step:?}: failed before its deadline");
                    std::thread::sleep(Duration::from_millis(60));
                    run(after_input());
                    let key = menu.pop();
                    if late {
                        assert_eq!(controls.take(), None, "{step:?}: sent past its deadline");
                        assert_eq!(key, None, "{step:?}: sent past its deadline");
                        assert!(controls.quitting(), "{step:?}");
                    } else {
                        assert_eq!(controls.take(), sent, "{step:?}");
                        assert_eq!(key.is_some(), sent.is_none(), "{step:?}");
                    }
                });
                let failure = script.failure().map(str::to_owned);
                if late {
                    assert!(
                        failure.as_deref().is_some_and(|f| f.starts_with(
                            "step 1 (capture): the result did not take input within the render \
                             bound: its input time 1000 ms from its start at 5000 ms, now 1100 ms \
                             after the start; waited "
                        ) && f.ends_with(" of 30 ms")),
                        "{step:?}: {failure:?}"
                    );
                } else {
                    assert_eq!(failure, None, "{step:?}");
                }
            }
        }
    }

    #[cfg(feature = "dev-tools")]
    #[test]
    fn a_leaving_command_not_accepted_fails_its_step() {
        for leaving in [false, true] {
            let (mut script, menu) = result_steps(vec![crate::dev::SelectStep::Back]);
            script.set_hold_bound(Duration::ZERO);
            crate::tests::on_rig(game::DeviceSettings::default(), |rig, _| {
                let controls = rig.controls;
                let mut run =
                    |at| super::script_result(&mut script, controls, &menu, None, None, at);
                run(after_input());
                assert_eq!(controls.take(), Some(game::Command::Quit));
                assert!(!controls.quitting());
                run(super::ResultAt {
                    leaving,
                    ..after_input()
                });
                assert_eq!(controls.quitting(), !leaving, "leaving {leaving}");
            });
            let failure = script.failure().map(str::to_owned);
            if leaving {
                assert_eq!(failure, None);
            } else {
                assert!(
                    failure.as_deref().is_some_and(|f| f.starts_with(
                        "step 1 (capture): the result did not accept the command within the \
                         render bound: sent "
                    ) && f.ends_with(
                        " ms before, the bound 0 ms; its input time 1000 ms from its start at \
                         5000 ms, now 1100 ms after the start"
                    )),
                    "{failure:?}"
                );
            }
        }
    }

    #[cfg(feature = "dev-tools")]
    #[test]
    fn the_scripted_gate_is_the_results() {
        let timing = Some(game::ResultTiming {
            outro: TimeUs(200_000),
            input: TimeUs(1_000_000),
            scene: None,
        });
        let start = Some(TimeUs(5_000_000));
        assert!(super::accepts_input(None, None, TimeUs(0)));
        assert!(!super::accepts_input(timing, None, TimeUs(9_000_000)));
        assert!(!super::accepts_input(timing, start, TimeUs(5_999_999)));
        assert!(super::accepts_input(timing, start, TimeUs(6_000_000)));
    }
}
