use std::fmt;
use std::path::{Path, PathBuf};

use bms_model::TimeUs;

use bms_model::Speed;

use crate::attempt::PreparationRefusal;
use crate::coord::{Caps, Coordinator, JobKind, Joined, LoadFailure, Spawner};
use crate::decision::{
    Decision, DecisionCommand, DecisionLifetime, DecisionPresses, DecisionShown, DecisionTakeover,
    Origin, Reply, Verdict,
};
use crate::error::Chain;
use crate::live::{Leave, LiveError, Rig, run_over, threads_over};
use crate::logic::LogicError;
use crate::opening::{LoadingRig, load_and_open};
use crate::policy::{SessionEvent, SessionEventSink, SharedEvents};
use crate::practice::PracticeError;
use crate::practice_screen::{PracticeActed, PracticeInput, PracticeScreen};
use crate::presets::{PollDeadline, PresetStep, Shelf, ShelfError, UnknownPreset};
use crate::session::Command;
use crate::session::{
    Loaded, Parts, PendingLoad, SessionConfig, SessionError, Settings, read_for_load,
};
use crate::settings::{DataRoot, PlayerSettings};

pub const IDLE_WAIT: TimeUs = TimeUs(250_000);

const PENDING_WAIT: TimeUs = TimeUs(1_000);

pub const LOAD_SLICE: std::time::Duration = std::time::Duration::from_millis(1);

pub trait AppRig: LoadingRig {
    type BankError: std::error::Error + Send + Sync + 'static;

    fn choose(&mut self) -> Option<Pick>;
    fn load_chart(
        &mut self,
        loaded: &Loaded,
        decision: &mut Decision,
    ) -> Result<Loading, Self::BankError>;
    fn load_cancelled(&self) -> bool {
        self.quitting()
    }
    fn entered_loading(&mut self, chart: &Path);
    fn show_refusal(&mut self, refusal: &LoadRefusal<Self::BankError>);
    fn entered_selection(&mut self);
    fn recovered_selection(&mut self) {
        self.entered_selection();
    }
    fn entry_ended(&mut self) -> bool {
        false
    }
    fn presets_changed(&mut self, shelf: Result<&Shelf, &ShelfError>) {
        let _ = shelf;
    }
    #[cfg(feature = "dev-tools")]
    fn configure(&mut self, config: &mut SessionConfig, parts: &mut Parts) {
        let _ = (config, parts);
    }
    fn practice_read(
        &mut self,
        loaded: &Loaded,
        decision: &mut Decision,
    ) -> Result<Loading, Self::BankError> {
        let _ = (loaded, decision);
        Ok(Loading::Ready)
    }
    fn decision_shown(&mut self, pick: &Pick, lifetime: DecisionLifetime) -> Option<DecisionShown> {
        let _ = (pick, lifetime);
        None
    }
    fn entered_decision(&mut self, pick: &Pick, d: Decision) -> Decision {
        let _ = pick;
        d
    }
    fn take_decision_takeover(&mut self) -> Option<DecisionTakeover> {
        None
    }
    fn decision_taken_over(&mut self, d: &Decision) {
        let _ = d;
    }
    #[cfg(feature = "dev-tools")]
    fn decision_revised(&mut self, d: &Decision) {
        let _ = d;
    }
    fn decision_tick(&mut self, origin: Origin) -> Result<(), LiveError<Self::ScreenError>> {
        let _ = origin;
        Ok(())
    }
    fn deadline_step(&mut self) -> StepOutcome {
        StepOutcome::Stepped
    }
    fn refuse_reveal(&mut self) {}
    fn chart_read(&mut self, loaded: &Loaded) {
        let _ = loaded;
    }
    fn early_refusal(&self) -> Option<PreparationRefusal> {
        None
    }
    fn closed_epoch(&mut self) {}
    fn decision_presses(&mut self, from: TimeUs) -> DecisionPresses {
        let _ = from;
        DecisionPresses::default()
    }
    fn claim_decision(&mut self, practice: bool, command: DecisionCommand) -> bool {
        let _ = (practice, command);
        true
    }
    fn decision_accepted(&mut self, d: &Decision, command: DecisionCommand) {
        let _ = (d, command);
    }
    fn begin_recovery(&mut self) {}
    fn screen_load_failed(&mut self) -> Option<Self::ScreenError> {
        None
    }
    fn poll_recovery(&mut self, until: TimeUs) -> Option<Result<(), Self::ScreenError>> {
        let _ = until;
        Some(self.prepare_screen())
    }
    fn poll_page(&mut self) -> Result<(), LiveError<Self::ScreenError>> {
        Ok(())
    }
    fn left_chart(&mut self) -> Result<(), LiveError<Self::ScreenError>> {
        Ok(())
    }
    fn entered_practice(&mut self, screen: &PracticeScreen) {
        let _ = screen;
    }
    fn show_practice(&mut self, screen: &PracticeScreen) {
        let _ = screen;
    }
    fn take_practice(&mut self) -> Option<PracticeInput> {
        None
    }
    fn start_ready(&mut self) -> Result<(), String> {
        Ok(())
    }
    fn take_preset_step(&mut self) -> Option<PresetStep> {
        None
    }
    fn panel_settings(&mut self, player: &mut PlayerSettings) {
        let _ = player;
    }
    fn selection_wake(&self) -> Option<TimeUs> {
        None
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Pick {
    Play(PathBuf),
    Practice(PathBuf),
    Replay(PathBuf, std::sync::Arc<crate::Playback>),
}

impl Pick {
    #[must_use]
    pub fn chart(&self) -> &Path {
        match self {
            Self::Play(chart) | Self::Practice(chart) | Self::Replay(chart, _) => chart,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Loading {
    Ready,
    Cancelled,
    Failed(LoadFailure),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StepOutcome {
    Stepped,
    Refused(PreparationRefusal),
    Pending,
}

#[derive(Debug, thiserror::Error)]
pub enum Refused<B> {
    #[error("the chart cannot be loaded")]
    Chart(#[source] SessionError),
    #[error("the chart's sounds cannot be loaded")]
    Bank(#[source] B),
    #[error("the chart cannot be played")]
    Play(#[source] LogicError),
    #[error("the chart cannot be practiced")]
    Practice(#[source] PracticeError),
    #[error("the play cannot be prepared")]
    Preparation(#[source] PreparationRefusal),
}

#[derive(Debug)]
pub struct LoadRefusal<B> {
    pub chart: PathBuf,
    pub reason: Refused<B>,
}

enum Chosen<B> {
    Left(Leave),
    Refused(Refused<B>),
}

type Went<R> = Result<Chosen<<R as AppRig>::BankError>, LiveError<<R as Rig>::ScreenError>>;

pub struct App {
    root: DataRoot,
    settings: Settings,
    config: SessionConfig,
    parts: Box<dyn FnMut(&Settings) -> Parts>,
    events: SharedEvents,
    shelf: Result<Shelf, ShelfError>,
    reopen: PollDeadline,
    coord: Coordinator,
    spawner: Spawner,
    lifetimes: u64,
}

impl fmt::Debug for App {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("App")
            .field("root", &self.root)
            .field("config", &self.config)
            .field("shelf", &self.shelf)
            .finish_non_exhaustive()
    }
}

impl App {
    #[must_use]
    pub fn new(
        root: DataRoot,
        settings: Settings,
        config: SessionConfig,
        parts: Box<dyn FnMut(&Settings) -> Parts>,
        events: Box<dyn SessionEventSink>,
    ) -> Self {
        let shelf = Shelf::open(root.presets(), &settings.player.preset);
        Self {
            root,
            settings,
            config,
            parts,
            events: SharedEvents::new(events),
            shelf,
            reopen: PollDeadline::default(),
            coord: Coordinator::new(Caps::for_machine(0, 0)),
            spawner: Spawner::SYSTEM,
            lifetimes: 0,
        }
    }

    #[must_use]
    pub fn with_coordinator(mut self, coord: Coordinator) -> Self {
        self.coord = coord;
        self
    }

    #[doc(hidden)]
    #[must_use]
    pub const fn with_spawner(mut self, spawner: Spawner) -> Self {
        self.spawner = spawner;
        self
    }

    pub fn shelf(&self) -> Result<&Shelf, &ShelfError> {
        self.shelf.as_ref()
    }

    fn next_poll(&self, now: TimeUs) -> TimeUs {
        match &self.shelf {
            Ok(shelf) => shelf.deadline().next(now),
            Err(_) => self.reopen.next(now),
        }
    }

    fn poll(&mut self, now: TimeUs) -> bool {
        match &mut self.shelf {
            Ok(shelf) => {
                let before = shelf.revision();
                let _ = shelf.poll(now);
                shelf.revision() != before
            }
            Err(e) => {
                if !self.reopen.due(now) {
                    return false;
                }
                match Shelf::open(self.root.presets(), &self.settings.player.preset) {
                    Ok(mut shelf) => {
                        shelf.set_deadline(self.reopen);
                        self.shelf = Ok(shelf);
                        true
                    }
                    Err(again) if again == *e => false,
                    Err(again) => {
                        *e = again;
                        true
                    }
                }
            }
        }
    }

    fn step_presets<R: AppRig>(&mut self, rig: &mut R) -> bool {
        let mut changed = false;
        while let Some(step) = rig.take_preset_step() {
            changed |= match &mut self.shelf {
                Ok(shelf) => {
                    let before = shelf.revision();
                    shelf.step(step);
                    shelf.revision() != before
                }
                Err(_) => {
                    let default = PlayerSettings::default().preset;
                    match Shelf::open(self.root.presets(), &default) {
                        Ok(mut shelf) => {
                            shelf.set_deadline(self.reopen);
                            self.shelf = Ok(shelf);
                            true
                        }
                        Err(_) => false,
                    }
                }
            };
        }
        if let Ok(shelf) = &self.shelf
            && shelf.chosen_name() != self.settings.player.preset
        {
            self.settings.player.preset = shelf.chosen_name().to_owned();
        }
        changed
    }

    pub fn run<R: AppRig>(&mut self, rig: &mut R) -> Result<(), LiveError<R::ScreenError>> {
        let mut refusal = None;
        let mut recovered = false;
        'select: loop {
            if std::mem::take(&mut recovered) {
                rig.recovered_selection();
            } else {
                rig.entered_selection();
                if rig.entry_ended() {
                    threads_over(rig)?;
                }
            }
            rig.presets_changed(self.shelf.as_ref());
            self.events.on_event(&SessionEvent::Select);
            if let Some(r) = &refusal {
                rig.show_refusal(r);
            }
            let pick = loop {
                run_over(rig)?;
                if rig.quitting() {
                    return Ok(());
                }
                while rig.take().is_some() {}
                while rig.take_menu().is_some() {}
                if rig.screen_failed() {
                    rig.prepare_screen().map_err(LiveError::Screen)?;
                    recovered = true;
                    continue 'select;
                }
                let pick = rig.choose();
                let stepped = self.step_presets(rig);
                if let Some(pick) = pick {
                    if stepped {
                        rig.presets_changed(self.shelf.as_ref());
                    }
                    break pick;
                }
                let now = rig.now();
                if self.poll(now) | stepped {
                    if self.shelf.is_ok()
                        && refusal.as_ref().is_some_and(|r| {
                            matches!(r.reason, Refused::Chart(SessionError::Preset(_)))
                        })
                    {
                        refusal = None;
                    }
                    rig.presets_changed(self.shelf.as_ref());
                }
                let deadline = self.next_poll(now);
                let wake = rig.selection_wake().map_or(i64::MAX, |w| w.0);
                rig.idle_wait(TimeUs(
                    now.0.saturating_add(IDLE_WAIT.0).min(deadline.0).min(wake),
                ));
            };
            refusal = None;
            let (chart, practice) = (pick.chart().to_owned(), matches!(pick, Pick::Practice(_)));
            let playback = match &pick {
                Pick::Replay(_, playback) => Some(std::sync::Arc::clone(playback)),
                Pick::Play(_) | Pick::Practice(_) => None,
            };
            let mut decision = Decision::off();
            let went = match self.session_for(practice, playback.as_deref(), rig) {
                Err(reason) => Chosen::Refused(reason),
                Ok(session) => {
                    let now = rig.now();
                    self.lifetimes += 1;
                    let lifetime = DecisionLifetime(self.lifetimes);
                    let shown = rig.decision_shown(&pick, lifetime);
                    decision = Decision::begin(now, lifetime, shown, practice);
                    if decision.on() {
                        decision = rig.entered_decision(&pick, decision);
                    }
                    match decision.take_left() {
                        Some(left) => left_by(Ok(next_of(left)), rig)?,
                        None => self.play_chart(
                            &chart,
                            (practice, playback),
                            session,
                            &mut decision,
                            rig,
                        )?,
                    }
                }
            };
            match went {
                Chosen::Left(Leave::Back) => {
                    if decision.on() {
                        rig.closed_epoch();
                    }
                    rig.left_chart()?;
                }
                Chosen::Left(Leave::Quit) => return Ok(()),
                Chosen::Refused(reason) => {
                    if decision.on()
                        && !decision.past(rig.now())
                        && hold_refusal(&mut decision, rig)? == Next::End
                        && ended(rig)? == Leave::Quit
                    {
                        return Ok(());
                    }
                    if decision.on() {
                        rig.closed_epoch();
                    }
                    rig.left_chart()?;
                    threads_over(rig)?;
                    if decision.accepted() != Some(DecisionCommand::Cancel) {
                        refusal = Some(LoadRefusal { chart, reason });
                    }
                }
            }
        }
    }

    fn play_chart<R: AppRig>(
        &mut self,
        chart: &Path,
        (practice, playback): (bool, Option<std::sync::Arc<crate::Playback>>),
        session: (SessionConfig, Parts),
        decision: &mut Decision,
        rig: &mut R,
    ) -> Result<Chosen<R::BankError>, LiveError<R::ScreenError>> {
        let shelf = match std::mem::replace(&mut self.shelf, Err(lent())) {
            Ok(shelf) => shelf,
            Err(e) => {
                self.shelf = Err(e.clone());
                return Ok(Chosen::Refused(Refused::Chart(SessionError::Preset(e))));
            }
        };
        let (shelf, chosen) =
            self.play_on(shelf, chart, (practice, playback), session, decision, rig);
        self.shelf = Ok(shelf);
        chosen
    }

    fn session_for<R: AppRig>(
        &mut self,
        practice: bool,
        playback: Option<&crate::Playback>,
        rig: &mut R,
    ) -> Result<(SessionConfig, Parts), Refused<R::BankError>> {
        let mut config = self.config.clone();
        rig.panel_settings(&mut self.settings.player);
        let mut parts = (self.parts)(&self.settings);
        #[cfg(feature = "dev-tools")]
        rig.configure(&mut config, &mut parts);
        config.seed = parts.seeds.take();
        if practice {
            if config.autoplay.is_some() {
                return Err(Refused::Practice(PracticeError::Autoplay));
            }
            config.speed = Speed::NORMAL;
        }
        if let Some(playback) = playback {
            playback
                .configure(&mut config, &mut parts)
                .map_err(Refused::Chart)?;
        }
        Ok((config, parts))
    }

    fn play_on<R: AppRig>(
        &mut self,
        shelf: Shelf,
        chart: &Path,
        (practice, playback): (bool, Option<std::sync::Arc<crate::Playback>>),
        (config, parts): (SessionConfig, Parts),
        d: &mut Decision,
        rig: &mut R,
    ) -> (Shelf, Went<R>) {
        rig.play_state_began();
        if !practice && !d.on() {
            rig.entered_loading(chart);
        }
        let pending = match PendingLoad::new(
            self.root.clone(),
            self.settings.clone(),
            config,
            parts,
            self.events.clone(),
            shelf,
        ) {
            Ok(pending) => pending.with_playback(playback),
            Err(refused) => {
                let (e, shelf) = *refused;
                return (shelf, Ok(Chosen::Refused(Refused::Chart(e))));
            }
        };
        let mut why = None;
        let read = {
            let (ingest, arrangement) = pending.reader();
            let config = pending.config();
            let job = (JobKind::Ingest, chart.to_owned(), config.speed);
            std::thread::scope(|s| {
                match self.coord.run_scoped(s, self.spawner, job, |_| {
                    read_for_load(chart, config, ingest, arrangement)
                }) {
                    Err(failure) => Joined::Failed(failure),
                    Ok(job) if d.on() => {
                        job.wait(LOAD_SLICE, || match serve(d, rig, Origin::Read, None) {
                            Ok(Next::Go | Next::Stepped) => false,
                            other => {
                                why = Some(other);
                                true
                            }
                        })
                    }
                    Ok(job) => job.wait(LOAD_SLICE, || rig.load_cancelled()),
                }
            })
        };
        let read = match read {
            Joined::Done(read) => read,
            Joined::Cancelled(_) => {
                let left = match why {
                    None => cancelled(rig).map(Chosen::Left),
                    Some(next) => left_by(next, rig),
                };
                return (pending.into_shelf(), left);
            }
            Joined::Failed(failure) => {
                return (pending.into_shelf(), Err(LiveError::Load(failure)));
            }
        };
        let finished = pending.finish(chart, read);
        if d.on() {
            let reply = finished.is_err().then_some(Reply::Refusal);
            match serve(d, rig, Origin::Read, reply) {
                Ok(Next::Go | Next::Stepped | Next::Return) => {}
                next => {
                    let shelf = match finished {
                        Ok(loaded) => loaded.into_shelf(),
                        Err(refused) => refused.1,
                    };
                    return (shelf, left_by(next, rig));
                }
            }
        }
        let mut loaded = match finished {
            Ok(loaded) => loaded,
            Err(refused) => {
                let (e, shelf) = *refused;
                return (shelf, Ok(Chosen::Refused(Refused::Chart(e))));
            }
        };
        let chosen = if practice {
            match rig.practice_read(&loaded, d) {
                Err(e) => Ok(Chosen::Refused(Refused::Bank(e))),
                Ok(Loading::Failed(failure)) => Err(LiveError::Load(failure)),
                Ok(Loading::Cancelled) => match d.take_left() {
                    Some(left) => left_by(Ok(next_of(left)), rig),
                    None => cancelled(rig).map(Chosen::Left),
                },
                Ok(Loading::Ready) => match d.take_left() {
                    Some(left) => left_by(Ok(next_of(left)), rig),
                    None => match page_entry(d, rig) {
                        Ok(true) => practice_chart(&mut loaded, rig, &self.coord, self.spawner)
                            .map(Chosen::Left),
                        Ok(false) => ended(rig).map(Chosen::Left),
                        Err(e) => Err(e),
                    },
                },
            }
        } else {
            loaded.prepare_score();
            if d.on() {
                rig.chart_read(&loaded);
            }
            match rig.load_chart(&loaded, d) {
                Err(e) => match rig.screen_load_failed() {
                    Some(lost) => Err(LiveError::Screen(lost)),
                    None => Ok(Chosen::Refused(Refused::Bank(e))),
                },
                Ok(Loading::Cancelled) => match (
                    d.take_left(),
                    d.take_refusal().or_else(|| rig.early_refusal()),
                ) {
                    (Some(Verdict::Return), Some(r)) => {
                        Ok(Chosen::Refused(Refused::Preparation(r)))
                    }
                    (Some(left), _) => left_by(Ok(next_of(left)), rig),
                    (None, _) => cancelled(rig).map(Chosen::Left),
                },
                Ok(Loading::Failed(failure)) => Err(LiveError::Load(failure)),
                Ok(Loading::Ready) => match ready_at_deadline(d, rig) {
                    Ok(AtDeadline::Ended) => ended(rig).map(Chosen::Left),
                    Ok(AtDeadline::Refused(r)) => Ok(Chosen::Refused(Refused::Preparation(r))),
                    Err(e) => Err(e),
                    Ok(AtDeadline::Stepped) => match load_and_open(&mut loaded, rig) {
                        Ok(leave) => Ok(Chosen::Left(leave)),
                        Err(LiveError::Logic(e)) => Ok(Chosen::Refused(Refused::Play(e))),
                        Err(LiveError::Preparation(e)) => {
                            Ok(Chosen::Refused(Refused::Preparation(e)))
                        }
                        Err(e) => Err(e),
                    },
                },
            }
        };
        self.settings = loaded.settings().clone();
        (loaded.into_shelf(), chosen)
    }
}

fn practice_chart<R: AppRig>(
    loaded: &mut Loaded,
    rig: &mut R,
    coord: &Coordinator,
    spawner: Spawner,
) -> Result<Leave, LiveError<R::ScreenError>> {
    let mut screen = PracticeScreen::new(
        loaded.chart(),
        loaded.preset(),
        loaded.settings().player.displayed_gauge,
    );
    rig.entered_practice(&screen);
    loop {
        run_over(rig)?;
        if rig.quitting() {
            return Ok(Leave::Quit);
        }
        rig.poll_page()?;
        let mut back = false;
        let mut dirty = false;
        while let Some(c) = rig.take() {
            if c == Command::Quit && !back {
                match screen.quit() {
                    PracticeActed::Back => back = true,
                    _ => dirty = true,
                }
            }
        }
        while rig.take_menu().is_some() {}
        if back {
            return Ok(Leave::Back);
        }
        if rig.screen_failed() {
            rig.prepare_screen().map_err(LiveError::Screen)?;
            rig.entered_practice(&screen);
            continue;
        }
        let mut start = false;
        while let Some(input) = rig.take_practice() {
            match screen.input(input) {
                PracticeActed::Nothing => {}
                PracticeActed::Changed => dirty = true,
                PracticeActed::Start => {
                    start = true;
                    break;
                }
                PracticeActed::Back => return Ok(Leave::Back),
            }
        }
        if start && let Err(n) = rig.start_ready() {
            screen.set_notice(Some(n));
            rig.entered_practice(&screen);
            continue;
        }
        if start {
            let mut set_up = false;
            let ran = start_rounds(loaded, &screen, rig, &mut set_up, (coord, spawner));
            rig.turntable_resumed();
            if set_up {
                screen.sync(loaded);
            }
            let notice = match ran {
                Ok(Leave::Quit) => return Ok(Leave::Quit),
                Ok(Leave::Back) => None,
                Err(Stopped::Notice(n)) => {
                    threads_over(rig)?;
                    Some(n)
                }
                Err(Stopped::Run(e)) => return Err(e),
            };
            screen.set_notice(notice);
            rig.entered_practice(&screen);
            continue;
        }
        if dirty {
            rig.show_practice(&screen);
        }
        let now = rig.now();
        rig.idle_wait(TimeUs(now.0.saturating_add(IDLE_WAIT.0)));
    }
}

enum Stopped<S> {
    Notice(String),
    Run(LiveError<S>),
}

fn start_rounds<R: AppRig>(
    loaded: &mut Loaded,
    screen: &PracticeScreen,
    rig: &mut R,
    set_up: &mut bool,
    (coord, spawner): (&Coordinator, Spawner),
) -> Result<Leave, Stopped<R::ScreenError>> {
    let notice = |e: &(dyn std::error::Error + 'static)| Stopped::Notice(Chain(e).to_string());
    rig.entered_loading(loaded.path());
    let speed = screen.speed();
    if loaded.config().speed != speed {
        let read = {
            let reader = loaded.reader();
            let job = (JobKind::Ingest, loaded.path().to_owned(), speed);
            std::thread::scope(|s| {
                match coord.run_scoped(s, spawner, job, |_| reader.read_with(speed)) {
                    Err(failure) => Joined::Failed(failure),
                    Ok(job) => job.wait(LOAD_SLICE, || rig.load_cancelled()),
                }
            })
        };
        match read {
            Joined::Done(read) => loaded.apply_speed(speed, read).map_err(|e| notice(&e))?,
            Joined::Cancelled(_) => return cancelled(rig).map_err(Stopped::Run),
            Joined::Failed(failure) => return Err(Stopped::Run(LiveError::Load(failure))),
        }
    }
    let practice = screen.practice(loaded);
    let started = loaded.start_practice(practice);
    *set_up = true;
    started.map_err(|e| Stopped::Notice(e.to_string()))?;
    let load = rig.load_chart(loaded, &mut Decision::off());
    let lost = rig.screen_load_failed();
    match load.map_err(|e| match &lost {
        Some(lost) => Stopped::Notice(format!("{}: {}", Chain(&e), Chain(lost))),
        None => notice(&e),
    })? {
        Loading::Ready => {}
        Loading::Cancelled => return cancelled(rig).map_err(Stopped::Run),
        Loading::Failed(failure) => return Err(Stopped::Run(LiveError::Load(failure))),
    }
    match load_and_open(loaded, rig) {
        Ok(leave) => Ok(leave),
        Err(LiveError::Logic(e)) => Err(notice(&e)),
        Err(LiveError::Restore(e)) => Err(notice(&e)),
        Err(LiveError::Preparation(e)) => Err(notice(&e)),
        Err(e) => Err(Stopped::Run(e)),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Next {
    Go,
    Stepped,
    Page,
    Return,
    Back,
    End,
}

fn look<R: AppRig>(
    d: &mut Decision,
    rig: &mut R,
    origin: Origin,
    reply: Option<Reply>,
) -> Result<Verdict, LiveError<R::ScreenError>> {
    rig.decision_tick(origin)?;
    if let Some(takeover) = rig.take_decision_takeover()
        && d.apply_takeover(takeover, rig.now())
    {
        rig.decision_taken_over(d);
        #[cfg(feature = "dev-tools")]
        rig.decision_revised(d);
    }
    let terminal = rig.quitting() || threads_over(rig).is_err();
    let now = rig.now();
    if let Some(from) = d.accepts_from().filter(|from| now.0 >= from.0) {
        let presses = rig.decision_presses(from);
        let practice = d.practice();
        if let Some(command) = d.press_if(presses, now, |c| rig.claim_decision(practice, c)) {
            rig.decision_accepted(d, command);
        }
    }
    let reply = reply.or_else(|| rig.early_refusal().map(|_| Reply::Refusal));
    if (reply.is_some() || terminal) && !d.practice() {
        rig.refuse_reveal();
    }
    let mut seen = d.classify(origin, rig.now(), terminal, reply);
    if seen == Verdict::Step {
        if d.practice() {
            d.commit_step();
        } else {
            match rig.deadline_step() {
                StepOutcome::Stepped => d.commit_step(),
                StepOutcome::Refused(why) => seen = d.refuse_step(why),
                StepOutcome::Pending => seen = Verdict::Continue,
            }
        }
    }
    Ok(seen)
}

const fn next_for(d: &Decision, v: Verdict) -> Next {
    match v {
        Verdict::Continue => Next::Go,
        Verdict::Step if d.practice() => Next::Page,
        Verdict::Step => Next::Stepped,
        Verdict::End => Next::End,
        Verdict::Return => Next::Return,
        Verdict::Back => Next::Back,
    }
}

fn serve<R: AppRig>(
    d: &mut Decision,
    rig: &mut R,
    origin: Origin,
    reply: Option<Reply>,
) -> Result<Next, LiveError<R::ScreenError>> {
    let seen = look(d, rig, origin, reply)?;
    let mut next = next_for(d, seen);
    if seen.leaves() || !rig.screen_failed() {
        return Ok(next);
    }
    rig.begin_recovery();
    loop {
        let now = rig.now();
        let poll_until = now.0.saturating_add(IDLE_WAIT.0);
        let until = d
            .deadline()
            .filter(|t| t.0 > now.0)
            .map_or(poll_until, |t| t.0.min(poll_until));
        match rig.poll_recovery(TimeUs(until)) {
            Some(Ok(())) => return Ok(next),
            Some(Err(e)) => {
                threads_over(rig)?;
                if rig.quitting() {
                    return Ok(Next::End);
                }
                return Err(LiveError::Screen(e));
            }
            None => {
                let seen = look(d, rig, origin, None)?;
                if seen.leaves() {
                    return Ok(next_for(d, seen));
                }
                if seen == Verdict::Step {
                    next = next_for(d, seen);
                }
            }
        }
    }
}

const fn next_of(v: Verdict) -> Next {
    match v {
        Verdict::Continue => Next::Go,
        Verdict::Step => Next::Stepped,
        Verdict::End => Next::End,
        Verdict::Return => Next::Return,
        Verdict::Back => Next::Back,
    }
}

fn hold<R: AppRig>(
    d: &mut Decision,
    rig: &mut R,
    origin: Origin,
) -> Result<Next, LiveError<R::ScreenError>> {
    loop {
        if d.stepped() && d.left().is_none() && !d.latched() {
            return Ok(if d.practice() {
                Next::Page
            } else {
                Next::Stepped
            });
        }
        let next = serve(d, rig, origin, None)?;
        if next != Next::Go {
            return Ok(next);
        }
        let now = rig.now();
        let until = d
            .deadline()
            .filter(|at| at.0 > now.0)
            .map_or(now.0.saturating_add(PENDING_WAIT.0), |at| at.0);
        rig.idle_wait(TimeUs(now.0.saturating_add(IDLE_WAIT.0).min(until)));
    }
}

fn hold_refusal<R: AppRig>(
    d: &mut Decision,
    rig: &mut R,
) -> Result<Next, LiveError<R::ScreenError>> {
    match serve(d, rig, Origin::Ready, Some(Reply::Refusal))? {
        Next::Go => hold(d, rig, Origin::Ready),
        next => Ok(next),
    }
}

enum AtDeadline {
    Stepped,
    Refused(PreparationRefusal),
    Ended,
}

fn ready_at_deadline<R: AppRig>(
    d: &mut Decision,
    rig: &mut R,
) -> Result<AtDeadline, LiveError<R::ScreenError>> {
    if !d.on() || d.stepped() {
        return Ok(AtDeadline::Stepped);
    }
    Ok(match hold(d, rig, Origin::Ready)? {
        Next::Stepped | Next::Go | Next::Page => AtDeadline::Stepped,
        Next::Return => d
            .take_refusal()
            .or_else(|| rig.early_refusal())
            .map_or(AtDeadline::Ended, AtDeadline::Refused),
        Next::End | Next::Back => AtDeadline::Ended,
    })
}

fn page_entry<R: AppRig>(d: &mut Decision, rig: &mut R) -> Result<bool, LiveError<R::ScreenError>> {
    if !d.on() {
        return Ok(true);
    }
    let opens = match hold(d, rig, Origin::Jobs)? {
        Next::Page | Next::Go | Next::Stepped => true,
        Next::End | Next::Return | Next::Back => false,
    };
    if opens {
        rig.closed_epoch();
    }
    Ok(opens)
}

fn left_by<R: AppRig, B>(
    next: Result<Next, LiveError<R::ScreenError>>,
    rig: &mut R,
) -> Result<Chosen<B>, LiveError<R::ScreenError>> {
    match next? {
        Next::Back | Next::Return | Next::Go | Next::Stepped | Next::Page => {
            Ok(Chosen::Left(Leave::Back))
        }
        Next::End => ended(rig).map(Chosen::Left),
    }
}

fn ended<R: AppRig>(rig: &mut R) -> Result<Leave, LiveError<R::ScreenError>> {
    threads_over(rig)?;
    Ok(if rig.quitting() {
        Leave::Quit
    } else {
        Leave::Back
    })
}

fn cancelled<R: AppRig>(rig: &mut R) -> Result<Leave, LiveError<R::ScreenError>> {
    run_over(rig)?;
    while rig.take().is_some() {}
    Ok(if rig.quitting() {
        Leave::Quit
    } else {
        Leave::Back
    })
}

fn lent() -> ShelfError {
    ShelfError::Unknown(UnknownPreset(String::new()))
}
