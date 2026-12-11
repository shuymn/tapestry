mod common;

use std::path::Path;

use bms_model::{Chart, ChartBuilder, TimeSource, TimeUs, VirtualClock};
use common::{Built, MS, lane, tapestry_settings};
use game::{
    Adjust, AudioQueue, AudioWaitError, Closing, Command, DataRoot, DeviceSettings, InputWaitError,
    Leave, LiveError, Loaded, LoadingRig, Opening, Parts, PlayReport, Preparation,
    PreparationRefusal, RenderSide, RestoreError, Revalidated, Rig, ScreenKey, SessionConfig,
    Settings, Tuning, TuningSnapshot,
};
use input::{
    Action, DeviceId, DeviceKind, InputAdapter as _, ScriptItem, ScriptedInput, SourceReader,
    SourceSet,
};
use replay::{BuildProvenance, ReceiveMethod};

const T0: i64 = 7_300_000;
const OFFSET: i64 = 3_000;
const DISPLAY: i64 = 2_000;
const DISPLAY_UP: u32 = 0x40;
const COVER: u32 = 0x70;
const SECOND: i64 = 1_000_000;
const PREP_SLICE_US: i64 = 10_000;

fn chart() -> Chart {
    ChartBuilder::new(150_000)
        .tap(lane(1), TimeUs(1_000 * MS))
        .tap(lane(1), TimeUs(1_500 * MS))
        .build()
        .unwrap()
}

fn config() -> SessionConfig {
    SessionConfig {
        lead_in: TimeUs(1_000 * MS),
        step: TimeUs(MS),
        start: TimeUs(0),
        effects: 4_096,
        seed: 11,
        speed: bms_model::Speed::NORMAL,
        app_version: "0.0.0-test".to_owned(),
        provenance: BuildProvenance::Development,
        receive: ReceiveMethod::Scripted,
        autoplay: None,
    }
}

fn loaded_with(
    dir: &Path,
    preset: Option<&rules::RulePreset>,
    policy: Option<Box<dyn game::SessionPolicy>>,
) -> Loaded {
    let root = DataRoot::new(dir.to_owned());
    let mut settings = tapestry_settings(&root);
    settings.device.input_offset_us = OFFSET;
    settings.device.display_offset_us = DISPLAY;
    if let Some(preset) = preset {
        let presets = dir.join("presets");
        std::fs::create_dir_all(&presets).unwrap();
        std::fs::write(presets.join("mine.toml"), game::preset_to_toml(preset)).unwrap();
        settings.player.preset = "mine".to_owned();
    }
    let chart_path = dir.join("play.chart");
    std::fs::write(&chart_path, b"built in code").unwrap();
    let standard = Parts::standard(&root, &settings.player);
    let parts = match policy {
        Some(policy) => Parts {
            ingest: Box::new(Built(chart())),
            policy,
            ..standard
        },
        None => Parts {
            ingest: Box::new(Built(chart())),
            ..standard
        },
    };
    Loaded::load(root, settings, &chart_path, config(), parts).unwrap()
}

fn loaded(dir: &Path) -> Loaded {
    loaded_with(dir, None, None)
}

struct Lookups {
    answer: game::BestLookup,
    reads: std::sync::Arc<std::sync::atomic::AtomicUsize>,
}

impl game::RecordSink for Lookups {
    fn save(&mut self, _: &replay::PlayRecord) -> Result<game::RecordRef, game::SaveError> {
        Ok(game::RecordRef {
            path: "saved.tprl".into(),
        })
    }

    fn best_before(&mut self, _: &game::BestKey, _: &rules::RulePreset) -> game::BestLookup {
        self.reads.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        self.answer.clone()
    }
}

fn scored(
    dir: &Path,
    chart: Chart,
    answer: Option<game::BestLookup>,
    target: game::ScoreTarget,
) -> (Loaded, std::sync::Arc<std::sync::atomic::AtomicUsize>) {
    let root = DataRoot::new(dir.to_owned());
    let mut settings = tapestry_settings(&root);
    settings.device.input_offset_us = OFFSET;
    settings.device.display_offset_us = DISPLAY;
    settings.player.target = target;
    let chart_path = dir.join("play.chart");
    std::fs::write(&chart_path, b"built in code").unwrap();
    let reads = std::sync::Arc::default();
    let parts = Parts {
        ingest: Box::new(Built(chart)),
        records: answer.map(|answer| {
            Box::new(Lookups {
                answer,
                reads: std::sync::Arc::clone(&reads),
            }) as Box<dyn game::RecordSink>
        }),
        ..Parts::standard(&root, &settings.player)
    };
    let loaded = Loaded::load(root, settings, &chart_path, config(), parts).unwrap();
    (loaded, reads)
}

fn known(ex: u32) -> game::BestLookup {
    game::BestLookup::Known(game::BestScore {
        plays: 1,
        ex: Some(ex),
        bp: Some(0),
        max_combo: None,
        clear: None,
    })
}

fn reads(n: &std::sync::Arc<std::sync::atomic::AtomicUsize>) -> usize {
    n.load(std::sync::atomic::Ordering::SeqCst)
}

fn practising(dir: &Path) -> Loaded {
    let mut loaded = loaded(dir);
    let initial_gauges = loaded.preset().gauges.iter().map(|g| g.start).collect();
    loaded
        .set_practice(Some(game::Practice {
            start: TimeUs(500 * MS),
            end: TimeUs(2_000 * MS),
            lead_in: TimeUs(1_000 * MS),
            initial_gauges,
            repeat: true,
        }))
        .unwrap();
    loaded
}

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
#[error("the surface is lost")]
struct SurfaceLost;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Ev {
    Press(u32),
    Release(u32),
    Tap(u32),
    FocusLost,
    FocusBack,
    Overflow,
    Unstable(bool),
    StartAdjust,
}

#[derive(Clone, Debug)]
struct Model {
    values: Tuning,
    window: u64,
    input: u64,
    reducer: u64,
    held: Vec<u32>,
    overflow: bool,
    unstable: bool,
    focused: bool,
    gap_lost: bool,
    lost_since_reopen: bool,
    focus_losses: u64,
    last: Option<i64>,
    accepting: bool,
    acted: usize,
    discarded: usize,
}

impl Model {
    fn new(settings: &Settings) -> Self {
        Self {
            values: Tuning::of(settings),
            window: 0,
            input: 0,
            reducer: 0,
            held: Vec::new(),
            overflow: false,
            unstable: false,
            focused: true,
            gap_lost: false,
            lost_since_reopen: false,
            focus_losses: 0,
            last: None,
            accepting: true,
            acted: 0,
            discarded: 0,
        }
    }

    fn step(&mut self, control: u32) {
        if control == DISPLAY_UP {
            self.values = self.values.adjust(Adjust::DisplayOffsetUp);
        }
    }

    fn take(&mut self, ev: Ev, now: i64) {
        match ev {
            Ev::Press(c) | Ev::Tap(c) => {
                if !self.focused {
                    return;
                }
                if !self.accepting {
                    self.discarded += 1;
                    return;
                }
                self.acted += 1;
                self.step(c);
                self.window += 1;
                self.last = Some(now);
                if ev == Ev::Press(c) {
                    self.held.push(c);
                } else {
                    self.window += 1;
                }
            }
            Ev::Release(c) => {
                if let Some(i) = self.held.iter().position(|&h| h == c) {
                    self.held.remove(i);
                    self.window += 1;
                    self.last = Some(now);
                }
            }
            Ev::FocusLost => {
                self.held.clear();
                self.overflow = false;
                self.focused = false;
                self.lost_since_reopen = true;
                self.focus_losses += 1;
                self.gap_lost |= !self.accepting;
                self.window += 1;
            }
            Ev::FocusBack => {
                self.focused = true;
                self.window += 1;
                self.last = Some(now);
            }
            Ev::Overflow => {
                self.overflow = true;
                self.window += 1;
                self.last = Some(now);
            }
            Ev::Unstable(unstable) => self.unstable = unstable,
            Ev::StartAdjust => {
                if !self.accepting {
                    self.discarded += 1;
                    return;
                }
                self.acted += 1;
                self.input += 1;
                self.reducer += 1;
                self.last = Some(now);
            }
        }
    }

    fn snapshot(&self) -> TuningSnapshot {
        TuningSnapshot {
            stable: !self.unstable,
            values: Some(self.values),
            revision: game::AcceptanceRevision {
                window: self.window,
                input: self.input,
                reducer: self.reducer,
            },
            held: !self.held.is_empty(),
            overflow: self.overflow,
            focused: self.focused,
            focus_losses: self.focus_losses,
            last_activity: self.last.map(TimeUs),
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum Happen {
    Ev(Ev),
    Quit,
    Close,
    InputFails,
    AudioFails,
    ScreenFails,
    Hold(i64),
    Gauge(usize),
}

#[derive(Clone, Copy, Debug)]
enum CutoffEnd {
    CutOff,
    Lost,
    Waits,
}

#[derive(Clone, Copy, Debug)]
struct CutoffScript {
    slices: usize,
    end: CutoffEnd,
    with: Option<Happen>,
    parked: usize,
}

impl CutoffScript {
    fn new(slices: usize, end: CutoffEnd, with: Option<Happen>) -> Self {
        Self {
            slices,
            end,
            with,
            parked: 0,
        }
    }
}

struct Loader {
    clock: VirtualClock,
    sources: SourceSet,
    script: ScriptedInput,
    commands: Vec<(i64, Command)>,
    closing: bool,
    log: Vec<(i64, &'static str)>,
    failed: Option<InputWaitError>,
    output_failed: bool,
    screen_failed: bool,
    screen_fails_from: usize,
    screen_fails_at_take: Option<i64>,
    prepares: usize,
    screen: ScreenKey,
    stale: Vec<ScreenKey>,
    lifetime: u64,
    acks: Vec<(i64, u64, i64)>,
    loadends: Vec<(i64, Option<TimeUs>)>,
    commit_loadend: Option<Option<TimeUs>>,
    begun: Vec<game::PrepKey>,
    scores: Vec<game::ScoreBasis>,
    answers: Vec<(i64, Preparation)>,
    polls: Vec<(i64, u64)>,
    poll_fails: bool,
    readied: Vec<(u32, u64)>,
    model: Model,
    events: Vec<(i64, Happen)>,
    at_step: Vec<(&'static str, Happen)>,
    holds: Vec<(i64, i64)>,
    gated: bool,
    generation: u32,
    too_many_sources: bool,
    deferred_for_focus: bool,
    refresh_refuses: bool,
    restore_refuses: bool,
    audio_fails: bool,
    audio_cancels: Option<Happen>,
    commit_waits: usize,
    commit_fails: bool,
    end_loading_waits: usize,
    end_loading_fails: bool,
    cutoff: Option<CutoffScript>,
    closes: Vec<(&'static str, u32)>,
    applied: Vec<TuningSnapshot>,
    origins: Vec<i64>,
    sounds: Option<AudioQueue>,
    sealed: bool,
    reports: Vec<PlayReport>,
    quit_on_open: usize,
    lost_staging: bool,
    opens: usize,
    requests: Vec<(i64, Option<i64>)>,
    production_poll: Option<Vec<(i64, std::time::Duration, std::time::Duration)>>,
    read_at: std::cell::Cell<Option<std::time::Instant>>,
    shown: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    after_quiet: Option<(i64, Ev)>,
}

impl Loader {
    fn new(loaded: &Loaded) -> Self {
        let mut sources = SourceSet::new(common::sources()).unwrap();
        let mut script = ScriptedInput::new(vec![ScriptItem {
            at: TimeUs(i64::MIN),
            action: Action::Connect(DeviceId(4), DeviceKind::Keyboard),
        }]);
        script.poll(TimeUs(T0), &mut sources);
        Self {
            clock: VirtualClock::new(TimeUs(T0)),
            sources,
            script,
            commands: Vec::new(),
            closing: false,
            log: Vec::new(),
            failed: None,
            output_failed: false,
            screen_failed: false,
            screen_fails_from: usize::MAX,
            screen_fails_at_take: None,
            prepares: 0,
            screen: ScreenKey::default(),
            stale: Vec::new(),
            lifetime: 7,
            acks: vec![(T0, 7, T0)],
            loadends: vec![(T0, Some(TimeUs(SECOND)))],
            commit_loadend: None,
            begun: Vec::new(),
            scores: Vec::new(),
            answers: Vec::new(),
            polls: Vec::new(),
            poll_fails: false,
            readied: Vec::new(),
            model: Model::new(loaded.settings()),
            events: Vec::new(),
            at_step: Vec::new(),
            holds: Vec::new(),
            gated: true,
            generation: 0,
            too_many_sources: false,
            deferred_for_focus: false,
            refresh_refuses: false,
            restore_refuses: false,
            audio_fails: false,
            audio_cancels: None,
            commit_waits: 0,
            commit_fails: false,
            end_loading_waits: 0,
            end_loading_fails: false,
            cutoff: None,
            closes: Vec::new(),
            applied: Vec::new(),
            origins: Vec::new(),
            sounds: None,
            sealed: false,
            reports: Vec::new(),
            quit_on_open: 1,
            lost_staging: false,
            opens: 0,
            requests: Vec::new(),
            production_poll: None,
            read_at: std::cell::Cell::new(None),
            shown: std::sync::Arc::default(),
            after_quiet: None,
        }
    }

    fn at(&mut self, at: i64, what: Happen) {
        self.events.push((at, what));
    }

    fn happen(&mut self, what: Happen) {
        self.happen_at(what, self.clock.now().0);
    }

    fn happen_at(&mut self, what: Happen, now: i64) {
        match what {
            Happen::Ev(ev) => self.model.take(ev, now),
            Happen::Quit => self.commands.push((i64::MIN, Command::Quit)),
            Happen::Close => self.closing = true,
            Happen::InputFails => self.failed = Some(InputWaitError::Gone),
            Happen::AudioFails => self.output_failed = true,
            Happen::ScreenFails => self.screen_failed = true,
            Happen::Hold(d) => self.holds.push((now, now + d)),
            Happen::Gauge(g) => self.shown.store(g, std::sync::atomic::Ordering::SeqCst),
        }
    }

    fn step(&mut self, name: &'static str) {
        self.log.push((self.clock.now().0, name));
        while let Some(i) = self.at_step.iter().position(|(n, _)| *n == name) {
            let what = self.at_step.remove(i).1;
            self.happen(what);
        }
    }

    fn times(&self, name: &str) -> Vec<i64> {
        self.log
            .iter()
            .filter(|(_, n)| *n == name)
            .map(|&(t, _)| t)
            .collect()
    }

    fn steps(&self) -> Vec<&'static str> {
        self.log.iter().map(|&(_, n)| n).collect()
    }

    fn opened_at(&self) -> i64 {
        let [at] = self.times("open")[..] else {
            panic!("{:?}", self.log);
        };
        at
    }

    fn count(&self, name: &str) -> usize {
        self.times(name).len()
    }

    fn serve(&mut self) {
        let now = self.clock.now().0;
        assert!(
            now < T0 + 60 * SECOND,
            "the run did not end: {:?}",
            self.log
        );
        if self.failed.is_none() {
            self.script.poll(TimeUs(now), &mut self.sources);
        }
        if let Some(s) = &mut self.sounds {
            while s.commands().pop().is_ok() {}
        }
        while let Some(i) = self.events.iter().position(|&(at, _)| at <= now) {
            let (at, what) = self.events.remove(i);
            self.happen_at(what, at);
        }
    }

    fn answer(
        &mut self,
        handle: &mut game::PrepHandle,
    ) -> Result<game::PrepPoll<Preparation>, SurfaceLost> {
        if self.poll_fails {
            return Err(SurfaceLost);
        }
        let i = usize::try_from(handle.ticket() - 1).unwrap();
        let (at, answer) = self
            .answers
            .get(i)
            .cloned()
            .unwrap_or((i64::MIN, Preparation::Ready));
        if self.clock.now().0 < at {
            return Ok(game::PrepPoll::Pending);
        }
        if answer == Preparation::Ready {
            handle.staged_with(self.screen);
        }
        Ok(game::PrepPoll::Done(answer))
    }

    fn request(&mut self, until: Option<TimeUs>, ends: [Option<i64>; 3]) {
        let now = self.clock.now().0;
        assert!(
            until.is_none_or(|u| u.0 > now),
            "a wait for {until:?} at {now}: {:?}",
            self.log
        );
        self.requests.push((now, until.map(|u| u.0)));
        assert!(
            self.requests.len() < 100_000,
            "the wait spins: {:?}",
            self.log
        );
        let end = ends
            .into_iter()
            .chain([until.map(|u| u.0)])
            .flatten()
            .map(|at| at.max(now))
            .min()
            .unwrap();
        self.clock.advance(TimeUs(end - now));
    }

    fn next_wake(&self, now: i64) -> Option<i64> {
        self.events
            .iter()
            .filter(|(_, what)| {
                matches!(what, Happen::Ev(ev) if !matches!(ev, Ev::Unstable(_)))
                    || matches!(what, Happen::Quit | Happen::Close)
            })
            .map(|&(at, _)| at)
            .chain(self.holds.iter().map(|&(_, to)| to))
            .filter(|&at| at > now)
            .min()
    }

    fn until_at(&self, at: i64) -> Option<i64> {
        let [(_, until)] = self
            .requests
            .iter()
            .filter(|&&(t, _)| t == at)
            .copied()
            .collect::<Vec<_>>()[..]
        else {
            panic!("no one request at {at}: {:?}", self.requests);
        };
        until
    }
}

impl Rig for Loader {
    type Reader = SourceReader;
    type ScreenError = SurfaceLost;
    type ResultPrep = ();

    fn now(&self) -> TimeUs {
        self.read_at.set(Some(std::time::Instant::now()));
        self.clock.now()
    }

    fn wait(&mut self) {
        self.clock.advance(TimeUs(MS));
        self.serve();
    }

    fn take(&mut self) -> Option<Command> {
        let now = self.clock.now().0;
        if self.screen_fails_at_take.is_some_and(|at| at <= now) {
            self.screen_fails_at_take = None;
            self.screen_failed = true;
        }
        let i = self.commands.iter().position(|&(at, _)| at <= now)?;
        Some(self.commands.remove(i).1)
    }

    fn quitting(&self) -> bool {
        self.closing
    }

    fn prepare_screen(&mut self) -> Result<(), SurfaceLost> {
        self.step("screen");
        self.prepares += 1;
        if self.prepares >= self.screen_fails_from {
            return Err(SurfaceLost);
        }
        if self.screen_failed {
            self.screen_failed = false;
            self.screen.device += 1;
        }
        Ok(())
    }

    fn begin_preparation(&mut self, loaded: &Loaded, key: game::PrepKey) -> game::PrepHandle {
        self.step("begin");
        self.begun.push(key.clone());
        self.scores.push(loaded.attempt().score);
        game::PrepHandle::new(key, self.begun.len() as u64)
    }

    fn poll_preparation(
        &mut self,
        handle: &mut game::PrepHandle,
        deadline: std::time::Instant,
    ) -> Result<game::PrepPoll<Preparation>, SurfaceLost> {
        let least = deadline.saturating_duration_since(std::time::Instant::now());
        let most = self
            .read_at
            .get()
            .map_or(least, |read| deadline.saturating_duration_since(read));
        let now = self.clock.now().0;
        if let Some(slices) = &mut self.production_poll {
            slices.push((now, least, most));
        }
        self.step("poll");
        self.polls.push((self.clock.now().0, handle.ticket()));
        self.wait();
        self.answer(handle)
    }

    fn ready_attempt(
        &mut self,
        number: u32,
        handle: &game::PrepHandle,
    ) -> Result<game::Readiness<SurfaceLost>, SurfaceLost> {
        self.step("ready");
        self.readied.push((number, handle.ticket()));
        if !self.stale.is_empty() {
            self.screen = self.stale.remove(0);
        }
        if handle.key().screen() == Some(self.screen) && !self.lost_staging {
            return Ok(game::Readiness::Ready);
        }
        Ok(game::Readiness::Stale(game::Stale {
            screen: self.screen,
            lost: SurfaceLost,
        }))
    }

    fn commit_attempt(&mut self) -> Result<(), SurfaceLost> {
        self.step("commit");
        for _ in 0..self.commit_waits {
            self.wait();
        }
        if self.commit_fails {
            return Err(SurfaceLost);
        }
        if let Some(d) = self.commit_loadend.take() {
            self.loadends.push((self.clock.now().0, d));
        }
        Ok(())
    }

    fn discard_attempt(&mut self) {
        self.step("discard");
    }

    fn end_loading(&mut self) -> Result<(), SurfaceLost> {
        self.step("end loading");
        for _ in 0..self.end_loading_waits {
            self.wait();
        }
        if self.end_loading_fails {
            return Err(SurfaceLost);
        }
        Ok(())
    }

    fn cutoff(&mut self) -> Result<game::Cutoff, SurfaceLost> {
        let Some(script) = self.cutoff else {
            return Ok(game::Cutoff::CutOff);
        };
        self.step("cutoff");
        if script.parked < script.slices {
            return Ok(game::Cutoff::Waiting);
        }
        match script.end {
            CutoffEnd::CutOff => Ok(game::Cutoff::CutOff),
            CutoffEnd::Lost => Err(SurfaceLost),
            CutoffEnd::Waits => Ok(game::Cutoff::Waiting),
        }
    }

    fn cutoff_park(&mut self) {
        let asked = self.times("cutoff").first().copied().unwrap_or(i64::MAX);
        assert!(
            self.clock.now().0 < asked.saturating_add(SECOND),
            "the cutoff's wait did not leave: {:?}",
            self.log
        );
        self.clock.advance(TimeUs(PREP_SLICE_US));
        self.serve();
        let script = self.cutoff.as_mut().expect("a park with no cutoff asked");
        script.parked += 1;
        if script.parked != script.slices {
            return;
        }
        let (end, with) = (script.end, script.with);
        if matches!(end, CutoffEnd::Lost) {
            self.screen_failed = true;
        }
        if let Some(what) = with {
            self.happen(what);
        }
    }

    fn prepare_audio(&mut self) -> Result<game::AudioReadiness, AudioWaitError> {
        self.step("audio");
        if self.audio_fails {
            return Err(AudioWaitError::Gone);
        }
        if let Some(what) = self.audio_cancels {
            self.happen(what);
            return Ok(game::AudioReadiness::Cancelled);
        }
        Ok(game::AudioReadiness::Ready)
    }

    fn before_play(&mut self, settings: &mut Settings) {
        self.step("before play");
        let _ = settings;
    }

    fn begin_presentation(
        &mut self,
        _loaded: &Loaded,
    ) -> Result<Option<PreparationRefusal>, InputWaitError> {
        self.step("presentation");
        Ok(None)
    }

    fn end_presentation(&mut self) {
        self.step("end presentation");
    }

    fn restore_ready(&mut self, _at: TimeUs) -> Result<(), RestoreError> {
        self.step("restore");
        if self.restore_refuses {
            return Err(RestoreError::NotPrepared);
        }
        Ok(())
    }

    fn open(&mut self, lead_in: TimeUs) -> Result<Opening<SourceReader>, InputWaitError> {
        self.step("open");
        if let Some(e) = self.failed {
            return Err(e);
        }
        self.model.accepting = true;
        let now = self.clock.now();
        self.opens += 1;
        if self.opens == self.quit_on_open {
            self.commands.push((now.0, Command::Quit));
        }
        let origin = TimeUs(now.0 + lead_in.0);
        let recorded = DeviceSettings::default().keyboard.recorded();
        let devices: Vec<_> = self.sources.devices().map(|(d, _)| d).collect();
        for d in devices {
            self.sources.set_recorded(d, recorded.clone());
        }
        self.sources.gate_mut().reset();
        let start = self.sources.open_play(now, origin);
        self.origins.push(origin.0);
        Ok(Opening {
            origin,
            start,
            readers: self.sources.take_readers(),
            kinds: if self.too_many_sources {
                vec![DeviceKind::Keyboard; 4_096]
            } else {
                self.sources.participants().map(|(_, k)| k).collect()
            },
            axes: Vec::new(),
        })
    }

    fn gated(&self) -> bool {
        self.gated
    }

    fn open_candidate(
        &mut self,
        lead_in: TimeUs,
        generation: u32,
    ) -> Result<Option<Opening<SourceReader>>, InputWaitError> {
        if !self.model.focused || self.model.gap_lost {
            self.step("deferred");
            self.deferred_for_focus = true;
            return Ok(None);
        }
        if self.holding() {
            self.step("deferred");
            self.deferred_for_focus = false;
            return Ok(None);
        }
        self.generation = generation;
        self.open(lead_in).map(Some)
    }

    fn defer(&mut self) {
        self.step("defer");
    }

    fn holding(&self) -> bool {
        let now = self.clock.now().0;
        self.holds.iter().any(|&(from, to)| from <= now && now < to)
    }

    fn candidate(&self) -> input::GateState {
        input::GateState {
            generation: self.generation,
            phase: input::GatePhase::Committed,
        }
    }

    fn start(&mut self, _origin: TimeUs, sounds: AudioQueue, _screen: RenderSide) {
        self.sounds = Some(sounds);
        self.sealed = false;
    }

    fn focus_lost(&self) -> bool {
        false
    }

    fn connected(&self) -> bool {
        true
    }

    fn audio_failure(&self) -> Option<audio::OutputError> {
        self.output_failed.then_some(audio::OutputError::DeviceLost)
    }

    fn screen_failed(&self) -> bool {
        self.screen_failed
    }

    fn cancel_audio(&mut self) {}

    fn seal_audio(&mut self) {
        self.sealed = true;
    }

    fn ring_out(&mut self, _fade_at: TimeUs, _end_at: TimeUs) {
        self.sealed = true;
    }

    fn audio_done(&self) -> bool {
        self.sealed
    }

    fn close(&mut self) -> Result<Closing, InputWaitError> {
        if let Some(e) = self.failed {
            return Err(e);
        }
        let closing = Closing {
            arrivals: self.sources.arrivals().to_vec(),
            overflowed: self.sources.overflowed(),
            source_limited: self.sources.source_limited(),
            axis_out_of_range: self.sources.axis_out_of_range().collect(),
        };
        self.sources.close_recording();
        Ok(closing)
    }

    fn input_failure(&self) -> Option<InputWaitError> {
        self.failed
    }

    fn ended(&mut self, report: &PlayReport) {
        self.reports.push(report.clone());
    }

    fn show_end(&mut self, _report: &PlayReport, _screen: &game::ResultScreen) {
        self.step("result");
    }
}

impl LoadingRig for Loader {
    fn loading_wait(&mut self, until: Option<TimeUs>) {
        let now = self.clock.now().0;
        let wake = self.next_wake(now);
        self.request(until, [Some(now + game::IDLE_WAIT.0), wake, None]);
        self.serve();
    }

    fn loading_poll(
        &mut self,
        handle: &mut game::PrepHandle,
        until: Option<TimeUs>,
    ) -> Result<game::PrepPoll<Preparation>, SurfaceLost> {
        if self.production_poll.is_some() {
            return game::poll_until(self, handle, until);
        }
        let now = self.clock.now().0;
        let answer = usize::try_from(handle.ticket() - 1)
            .ok()
            .and_then(|i| self.answers.get(i))
            .map_or(i64::MIN, |&(at, _)| at);
        self.step("poll");
        self.polls.push((now, handle.ticket()));
        if until == Some(TimeUs(now)) {
            self.serve();
            return self.answer(handle);
        }
        self.request(until, [Some(now + PREP_SLICE_US), Some(answer), None]);
        self.serve();
        self.answer(handle)
    }

    fn loading_lifetime(&self) -> u64 {
        self.lifetime
    }

    fn loading_ack(&self) -> Option<(u64, TimeUs)> {
        let now = self.clock.now().0;
        self.acks
            .iter()
            .rev()
            .find(|&&(visible, _, _)| visible <= now)
            .map(|&(_, l, at)| (l, TimeUs(at)))
    }

    fn loadend(&self) -> Option<TimeUs> {
        let now = self.clock.now().0;
        self.loadends
            .iter()
            .rev()
            .find(|&&(from, _)| from <= now)
            .and_then(|&(_, d)| d)
    }

    fn tuning_snapshot(&mut self) -> Result<TuningSnapshot, InputWaitError> {
        if let Some(e) = self.failed {
            return Err(e);
        }
        let snapshot = self.model.snapshot();
        let now = self.clock.now();
        if let Some((from, ev)) = self.after_quiet
            && now.0 >= from
            && snapshot.quiet_at(now)
        {
            self.after_quiet = None;
            self.model.take(ev, now.0);
        }
        Ok(snapshot)
    }

    fn apply_snapshot(&mut self, snapshot: &TuningSnapshot, settings: &mut Settings) {
        self.step("apply");
        self.applied.push(*snapshot);
        if let Some(values) = snapshot.values {
            values.apply_to(settings);
        }
    }

    fn refresh_presentation(
        &mut self,
        _loaded: &Loaded,
    ) -> Result<Option<PreparationRefusal>, InputWaitError> {
        self.step("refresh");
        if let Some(e) = self.failed {
            return Err(e);
        }
        Ok(self.refresh_refuses.then(|| PreparationRefusal {
            location: None,
            reason: "floating cannot be solved".to_owned(),
        }))
    }

    fn revalidate_and_close(
        &mut self,
        at_o1: &TuningSnapshot,
        generation: u32,
    ) -> Result<Revalidated, InputWaitError> {
        self.step("revalidate");
        if let Some(e) = self.failed {
            return Err(e);
        }
        if !self
            .model
            .snapshot()
            .unchanged_since(at_o1, self.clock.now())
        {
            return Ok(Revalidated::Changed);
        }
        self.model.accepting = false;
        self.model.gap_lost = false;
        self.closes.push(("revalidate", generation));
        Ok(Revalidated::Closed)
    }

    fn close_acceptance(&mut self, generation: u32) -> Result<TuningSnapshot, InputWaitError> {
        self.step("close");
        if let Some(e) = self.failed {
            return Err(e);
        }
        self.model.accepting = false;
        self.model.gap_lost = false;
        self.closes.push(("close", generation));
        Ok(self.model.snapshot())
    }

    fn reopen_acceptance(&mut self) -> Result<(), InputWaitError> {
        self.step("reopen");
        if let Some(e) = self.failed {
            return Err(e);
        }
        self.model.accepting = true;
        self.model.lost_since_reopen = false;
        Ok(())
    }

    fn focus_deferred(&self) -> bool {
        self.deferred_for_focus || self.model.lost_since_reopen
    }
}

const OPENING: [&str; 9] = [
    "apply",
    "screen",
    "refresh",
    "audio",
    "ready",
    "revalidate",
    "commit",
    "end loading",
    "open",
];

fn opening_steps(rig: &Loader) -> Vec<&'static str> {
    let steps = rig.steps();
    let from = steps
        .iter()
        .position(|&s| s == "apply")
        .expect("no opening");
    steps[from..].to_vec()
}

struct Shown(std::sync::Arc<std::sync::atomic::AtomicUsize>);

impl game::SessionPolicy for Shown {
    fn id(&self) -> &str {
        "shown"
    }

    fn initial_gauge(&self, _rules: &[rules::GaugeRule]) -> game::GaugeIndex {
        game::GaugeIndex(self.0.load(std::sync::atomic::Ordering::SeqCst))
    }
    fn displayed_gauge(
        &self,
        rules: &[rules::GaugeRule],
        _gauges: &[eval::GaugeState],
    ) -> game::GaugeIndex {
        self.initial_gauge(rules)
    }

    fn on_survival_failure(&self) -> game::FailureAction {
        game::FailureAction::PlayToEnd
    }
}

fn showing(dir: &Path) -> (Loaded, Loader) {
    let shown = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let loaded = loaded_with(
        dir,
        None,
        Some(Box::new(Shown(std::sync::Arc::clone(&shown)))),
    );
    let mut rig = Loader::new(&loaded);
    rig.shown = shown;
    (loaded, rig)
}

type Ran = Result<Leave, LiveError<SurfaceLost>>;

fn run(loaded: &mut Loaded, rig: &mut Loader) -> Ran {
    rig.serve();
    game::load_and_open(loaded, rig)
}

fn applied_at(rig: &Loader) -> Vec<i64> {
    rig.times("apply")
}

fn display_of(rig: &Loader, i: usize) -> i64 {
    rig.applied[i].values.unwrap().display_offset_us
}

fn last_steps(rig: &Loader, n: usize) -> Vec<&'static str> {
    let steps = rig.steps();
    steps[steps.len().saturating_sub(n)..].to_vec()
}

fn assert_tuning_open(rig: &mut Loader) {
    assert!(rig.model.accepting, "{:?}", rig.log);
    if !rig.model.focused {
        rig.happen(Happen::Ev(Ev::FocusBack));
    }
    let acted = rig.model.acted;
    rig.happen(Happen::Ev(Ev::Tap(DISPLAY_UP)));
    assert_eq!(rig.model.acted, acted + 1);
}

fn assert_abandoned_in_the_wait(loaded: &Loaded, rig: &mut Loader) {
    assert!(rig.times("apply").is_empty(), "{:?}", rig.log);
    assert_eq!(rig.count("discard"), 1, "{:?}", rig.log);
    assert_eq!(rig.count("open"), 0);
    assert_eq!(rig.begun.len(), 1);
    assert_eq!(loaded.attempt().number, 0);
    assert_tuning_open(rig);
}

fn refusal() -> PreparationRefusal {
    PreparationRefusal {
        location: Some("skin.json".to_owned()),
        reason: "the skin is refused".to_owned(),
    }
}

fn fails(input: bool) -> Happen {
    if input {
        Happen::InputFails
    } else {
        Happen::AudioFails
    }
}

fn assert_failed(ran: &Ran, input: bool, name: &str) {
    if input {
        assert!(
            matches!(ran, Err(LiveError::Input(InputWaitError::Gone))),
            "{name}: {ran:?}"
        );
    } else {
        assert!(
            matches!(ran, Err(LiveError::Output(audio::OutputError::DeviceLost))),
            "{name}: {ran:?}"
        );
    }
}

type Set = Box<dyn Fn(&mut Loader)>;

#[test]
fn the_minimum_counts_from_this_lifetimes_first_presented_frame() {
    let dir = tempfile::tempdir().unwrap();
    let mut loaded = loaded(dir.path());
    let mut rig = Loader::new(&loaded);
    rig.acks = vec![
        (T0 + 200_000, 7, T0 + 150_000),
        (T0 + 600_000, 7, T0 + 580_000),
    ];
    assert_eq!(run(&mut loaded, &mut rig).unwrap(), Leave::Back);
    assert_eq!(applied_at(&rig), [T0 + 1_150_000]);
    assert_eq!(opening_steps(&rig), OPENING);
    assert_eq!(rig.opened_at(), T0 + 1_150_000);
}

#[test]
fn an_older_lifetimes_frame_does_not_start_the_minimum() {
    let dir = tempfile::tempdir().unwrap();
    let mut loaded = loaded(dir.path());
    let mut rig = Loader::new(&loaded);
    rig.acks = vec![
        (T0 + 10_000, 6, T0 + 10_000),
        (T0 + 400_000, 7, T0 + 400_000),
    ];
    run(&mut loaded, &mut rig).unwrap();
    assert_eq!(applied_at(&rig), [T0 + 1_400_000]);
}

#[test]
fn a_delayed_first_frame_moves_the_minimum() {
    let dir = tempfile::tempdir().unwrap();
    let mut loaded = loaded(dir.path());
    let mut rig = Loader::new(&loaded);
    rig.acks = vec![(T0 + 2_000_000, 7, T0 + 2_000_000)];
    run(&mut loaded, &mut rig).unwrap();
    assert_eq!(applied_at(&rig), [T0 + 3_000_000]);
}

#[test]
fn a_wait_slice_ends_at_its_until() {
    use std::time::Duration;
    let now = TimeUs(5_000_000);
    let idle = Duration::from_millis(250);
    let slice = |until: Option<i64>, most| game::wait_slice(until.map(TimeUs), now, most);
    assert_eq!(slice(Some(5_030_000), idle), Duration::from_millis(30));
    assert_eq!(slice(Some(5_249_999), idle), Duration::from_micros(249_999));
    assert_eq!(slice(Some(6_000_000), idle), idle);
    assert_eq!(slice(None, idle), idle);
    assert_eq!(
        slice(Some(5_003_000), Duration::from_millis(10)),
        Duration::from_millis(3)
    );
    assert_eq!(slice(Some(5_000_000), idle), Duration::ZERO);
    assert_eq!(slice(Some(4_000_000), idle), Duration::ZERO);
}

#[test]
fn the_loading_wait_wakes_at_the_minimum_s_end() {
    let dir = tempfile::tempdir().unwrap();
    let mut loaded = loaded(dir.path());
    let mut rig = Loader::new(&loaded);
    rig.acks = vec![(T0 + 150_000, 7, T0 + 150_000)];
    run(&mut loaded, &mut rig).unwrap();
    assert_eq!(rig.until_at(T0 + 250_000), Some(T0 + 1_150_000));
    assert_eq!(applied_at(&rig), [T0 + 1_150_000]);
    assert_eq!(rig.opened_at(), T0 + 1_150_000);
}

#[test]
fn the_loading_wait_wakes_at_the_quiet_deadline() {
    let dir = tempfile::tempdir().unwrap();
    let mut loaded = loaded(dir.path());
    let mut rig = Loader::new(&loaded);
    rig.at(T0 + 620_000, Happen::Ev(Ev::Tap(DISPLAY_UP)));
    run(&mut loaded, &mut rig).unwrap();
    assert_eq!(rig.model.acted, 1);
    assert_eq!(rig.until_at(T0 + 620_000), Some(T0 + SECOND));
    assert_eq!(rig.until_at(T0 + SECOND), Some(T0 + 1_620_000));
    assert_eq!(applied_at(&rig), [T0 + 1_620_000]);
}

#[test]
fn the_reopened_wait_wakes_at_the_lengthened_minimum() {
    let dir = tempfile::tempdir().unwrap();
    let mut loaded = loaded(dir.path());
    let mut rig = Loader::new(&loaded);
    rig.commit_loadend = Some(Some(TimeUs(2_900_000)));
    run(&mut loaded, &mut rig).unwrap();
    assert_eq!(rig.times("commit"), [T0 + SECOND]);
    assert_eq!(rig.until_at(T0 + 2_750_000), Some(T0 + 2_900_000));
    assert_eq!(rig.times("close"), [T0 + 2_900_000]);
    assert_eq!(rig.opened_at(), T0 + 2_900_000);
}

#[test]
fn a_pending_poll_ends_at_the_next_wake() {
    let dir = tempfile::tempdir().unwrap();
    let mut loaded = loaded(dir.path());
    let mut rig = Loader::new(&loaded);
    rig.acks = vec![(T0, 7, T0 + 3_000)];
    rig.answers = vec![(T0 + 3 * SECOND, Preparation::Ready)];
    run(&mut loaded, &mut rig).unwrap();
    assert_eq!(rig.until_at(T0 + SECOND), Some(T0 + 1_003_000));
    assert_eq!(applied_at(&rig)[0], T0 + 1_003_000);
    let early: Vec<_> = rig
        .requests
        .iter()
        .filter(|&&(at, _)| at < T0 + SECOND)
        .collect();
    assert!(
        early.windows(2).all(|w| w[1].0 - w[0].0 == PREP_SLICE_US),
        "{early:?}"
    );
}

#[test]
fn an_event_condition_parks_until_its_event() {
    type Case = (&'static str, Vec<(i64, Ev)>, i64, i64, i64);
    let cases: [Case; 4] = [
        (
            "focus",
            vec![
                (100_000, Ev::Tap(DISPLAY_UP)),
                (200_000, Ev::FocusLost),
                (3_000_000, Ev::FocusBack),
            ],
            SECOND,
            3_000_000,
            4_000_000,
        ),
        (
            "held",
            vec![(100_000, Ev::Press(COVER)), (1_234_000, Ev::Release(COVER))],
            SECOND,
            1_234_000,
            2_234_000,
        ),
        (
            "overflow",
            vec![
                (100_000, Ev::Overflow),
                (1_200_000, Ev::FocusLost),
                (1_300_000, Ev::FocusBack),
            ],
            SECOND,
            1_300_000,
            2_300_000,
        ),
        (
            "unstable",
            vec![
                (300_000, Ev::Tap(DISPLAY_UP)),
                (900_000, Ev::Unstable(true)),
                (1_100_000, Ev::Unstable(false)),
            ],
            SECOND,
            1_250_000,
            1_300_000,
        ),
    ];
    for (name, events, none_at, ask_at, opens) in cases {
        let dir = tempfile::tempdir().unwrap();
        let mut loaded = loaded(dir.path());
        let mut rig = Loader::new(&loaded);
        let times: Vec<i64> = events.iter().map(|&(at, _)| T0 + at).collect();
        for (at, ev) in events {
            rig.at(T0 + at, Happen::Ev(ev));
        }
        run(&mut loaded, &mut rig).unwrap();
        assert_eq!(rig.until_at(T0 + none_at), None, "{name}");
        assert_eq!(rig.until_at(T0 + ask_at), Some(T0 + opens), "{name}");
        assert_eq!(applied_at(&rig), [T0 + opens], "{name}");
        let parks: Vec<_> = rig
            .requests
            .iter()
            .filter(|&&(at, _)| at >= T0 + none_at && at < T0 + ask_at)
            .collect();
        assert!(
            parks.iter().all(|&&(_, until)| until.is_none()),
            "{name}: {parks:?}"
        );
        assert!(
            parks
                .windows(2)
                .all(|w| w[1].0 - w[0].0 == game::IDLE_WAIT.0 || times.contains(&w[1].0)),
            "{name}: {parks:?}"
        );
    }
}

#[test]
fn a_committed_minimum_sooner_than_the_idle_wake_is_not_waited_past() {
    let dir = tempfile::tempdir().unwrap();
    let mut loaded = loaded(dir.path());
    let mut rig = Loader::new(&loaded);
    rig.commit_loadend = Some(Some(TimeUs(1_100_000)));
    run(&mut loaded, &mut rig).unwrap();
    assert_eq!(rig.times("commit"), [T0 + SECOND]);
    assert_eq!(rig.until_at(T0 + SECOND), Some(T0 + 1_100_000));
    assert_eq!(rig.times("close"), [T0 + 1_100_000]);
}

#[test]
fn a_wait_entered_with_its_conditions_met_waits_nothing() {
    for pending in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let mut loaded = loaded(dir.path());
        let mut rig = Loader::new(&loaded);
        rig.acks = vec![(T0, 7, T0 - 2 * SECOND)];
        if pending {
            rig.answers = vec![(T0 + 3 * SECOND, Preparation::Ready)];
        }
        run(&mut loaded, &mut rig).unwrap();
        assert_eq!(applied_at(&rig), [T0], "{pending}");
        assert!(rig.requests.is_empty(), "{pending}: {:?}", rig.requests);
    }
}

#[test]
fn a_tap_during_a_pending_poll_keeps_its_time() {
    let dir = tempfile::tempdir().unwrap();
    let mut loaded = loaded(dir.path());
    let mut rig = Loader::new(&loaded);
    rig.answers = vec![(T0 + 3 * SECOND, Preparation::Ready)];
    rig.at(T0 + 625_000, Happen::Ev(Ev::Tap(DISPLAY_UP)));
    run(&mut loaded, &mut rig).unwrap();
    assert_eq!(rig.applied[0].last_activity, Some(TimeUs(T0 + 625_000)));
    assert_eq!(rig.until_at(T0 + 1_620_000), Some(T0 + 1_625_000));
    assert_eq!(applied_at(&rig)[0], T0 + 1_625_000);
}

#[test]
fn a_focus_deferral_waits_for_its_quiet_deadline() {
    let dir = tempfile::tempdir().unwrap();
    let mut loaded = loaded(dir.path());
    let mut rig = Loader::new(&loaded);
    rig.at_step.push(("end loading", Happen::Hold(300_000)));
    rig.at(T0 + 1_100_000, Happen::Ev(Ev::FocusLost));
    rig.at(T0 + 1_234_000, Happen::Ev(Ev::FocusBack));
    run(&mut loaded, &mut rig).unwrap();
    assert_eq!(rig.times("deferred"), [T0 + SECOND]);
    assert_eq!(rig.until_at(T0 + 1_234_000), None);
    assert_eq!(rig.until_at(T0 + 1_300_000), Some(T0 + 2_234_000));
    assert_eq!(rig.times("close"), [T0 + 2_234_000]);
}

#[test]
fn production_s_poll_ends_at_the_next_wake() {
    use std::time::Duration;
    let dir = tempfile::tempdir().unwrap();
    let mut loaded = loaded(dir.path());
    let mut rig = Loader::new(&loaded);
    rig.acks = vec![(T0, 7, T0 + 3_000)];
    rig.answers = vec![(T0 + 3 * SECOND, Preparation::Ready)];
    rig.production_poll = Some(Vec::new());
    run(&mut loaded, &mut rig).unwrap();
    let slices = rig.production_poll.take().unwrap();
    let at = |t: i64| {
        let [(_, least, most)] = slices
            .iter()
            .filter(|&&(n, _, _)| n == T0 + t)
            .copied()
            .collect::<Vec<_>>()[..]
        else {
            panic!("no one poll at {t}");
        };
        (least, most)
    };
    let (least, most) = at(500_000);
    assert!(most > Duration::from_millis(3), "{most:?}");
    assert!(least <= Duration::from_millis(10), "{least:?}");
    let (least, _) = at(SECOND);
    assert!(least <= Duration::from_millis(3), "{least:?}");
    assert_eq!(applied_at(&rig)[0], T0 + 1_003_000);
}

#[test]
fn a_passed_deadline_is_not_asked_for() {
    let dir = tempfile::tempdir().unwrap();
    let mut loaded = loaded(dir.path());
    let mut rig = Loader::new(&loaded);
    rig.acks = vec![(T0 + 1_500_000, 7, T0 + 1_500_000)];
    rig.at(T0 + 100_000, Happen::Ev(Ev::Tap(DISPLAY_UP)));
    rig.at(T0 + 2_400_000, Happen::Ev(Ev::FocusLost));
    rig.at(T0 + 2_600_000, Happen::Ev(Ev::FocusBack));
    run(&mut loaded, &mut rig).unwrap();
    assert_eq!(rig.until_at(T0 + 1_350_000), None);
    assert_eq!(rig.until_at(T0 + 1_600_000), Some(T0 + 2_500_000));
    assert_eq!(rig.until_at(T0 + 2_500_000), None);
    assert_eq!(rig.until_at(T0 + 2_600_000), Some(T0 + 3_600_000));
    assert_eq!(applied_at(&rig), [T0 + 3_600_000]);
}

#[test]
fn loadend_converts_to_the_minimum() {
    for (loadend, minimum) in [
        (None, 0),
        (Some(0), 0),
        (Some(500_000), 500_000),
        (Some(1_500_000), 1_500_000),
        (Some(2_147_483_647_000), 2_147_483_647_000),
    ] {
        assert_eq!(
            game::loading_minimum(loadend.map(TimeUs)),
            TimeUs(minimum),
            "{loadend:?}"
        );
    }
    let dir = tempfile::tempdir().unwrap();
    let mut loaded = loaded(dir.path());
    let mut rig = Loader::new(&loaded);
    rig.loadends = vec![(T0, Some(TimeUs(1_500_000)))];
    run(&mut loaded, &mut rig).unwrap();
    assert_eq!(applied_at(&rig), [T0 + 1_500_000]);
    let mut loaded = self::loaded(dir.path());
    let mut rig = Loader::new(&loaded);
    rig.loadends = vec![(T0, None)];
    run(&mut loaded, &mut rig).unwrap();
    assert_eq!(applied_at(&rig), [T0]);
}

#[test]
fn a_minimum_near_the_clocks_end_saturates() {
    let ack = TimeUs(i64::MAX - 10);
    assert_eq!(game::minimum_ends(ack, None), ack);
    assert_eq!(
        game::minimum_ends(ack, Some(TimeUs(SECOND))),
        TimeUs(i64::MAX)
    );
    assert_eq!(
        game::minimum_ends(ack, Some(TimeUs(2_147_483_647_000))),
        TimeUs(i64::MAX)
    );
    assert_eq!(
        game::minimum_ends(TimeUs(5), Some(TimeUs(2_000_000))),
        TimeUs(2_000_005)
    );
}

#[test]
fn a_pending_skin_uses_its_base_loadend_until_committed() {
    for (loadends, end) in [
        (vec![(T0, Some(TimeUs(2_000_000)))], T0 + 2_000_000),
        (
            vec![
                (T0, Some(TimeUs(2_000_000))),
                (T0 + 1_500_000, Some(TimeUs(3_000_000))),
            ],
            T0 + 3_000_000,
        ),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let mut loaded = loaded(dir.path());
        let mut rig = Loader::new(&loaded);
        rig.loadends = loadends;
        run(&mut loaded, &mut rig).unwrap();
        assert_eq!(applied_at(&rig), [end]);
    }
}

#[test]
fn a_committed_specializations_minimum_holds_the_end_of_loading() {
    let dir = tempfile::tempdir().unwrap();
    let mut loaded = loaded(dir.path());
    let mut rig = Loader::new(&loaded);
    rig.commit_loadend = Some(Some(TimeUs(3 * SECOND)));
    assert_eq!(run(&mut loaded, &mut rig).unwrap(), Leave::Back);
    assert_eq!(
        opening_steps(&rig),
        [
            "apply",
            "screen",
            "refresh",
            "audio",
            "ready",
            "revalidate",
            "commit",
            "reopen",
            "close",
            "apply",
            "end loading",
            "open"
        ]
    );
    assert_eq!(rig.times("commit"), [T0 + SECOND]);
    assert_eq!(rig.times("reopen"), [T0 + SECOND]);
    assert_eq!(rig.times("close"), [T0 + 3 * SECOND]);
    assert_eq!(applied_at(&rig), [T0 + SECOND, T0 + 3 * SECOND]);
    assert_eq!(rig.times("end loading"), [T0 + 3 * SECOND]);
    assert_eq!(rig.opened_at(), T0 + 3 * SECOND);
    assert_eq!(rig.closes, [("revalidate", 1), ("close", 1)]);
    assert_eq!(rig.reports[0].attempt, 1);
}

#[test]
fn a_tap_while_a_committed_minimum_runs_acts_and_restarts_the_quiet_wait() {
    let dir = tempfile::tempdir().unwrap();
    let mut loaded = loaded(dir.path());
    let mut rig = Loader::new(&loaded);
    rig.commit_loadend = Some(Some(TimeUs(3 * SECOND)));
    rig.at(T0 + 2_500_000, Happen::Ev(Ev::Tap(DISPLAY_UP)));
    run(&mut loaded, &mut rig).unwrap();
    assert_eq!((rig.model.acted, rig.model.discarded), (1, 0));
    assert_eq!(rig.times("close"), [T0 + 3_500_000]);
    assert_eq!(applied_at(&rig), [T0 + SECOND, T0 + 3_500_000]);
    assert_eq!(display_of(&rig, 1), DISPLAY + 1_000);
    assert_eq!(rig.opened_at(), T0 + 3_500_000);
    assert_eq!(rig.count("commit"), 1);
}

#[test]
fn a_tap_between_the_committed_minimums_quiet_look_and_its_close_waits_again() {
    let dir = tempfile::tempdir().unwrap();
    let mut loaded = loaded(dir.path());
    let mut rig = Loader::new(&loaded);
    rig.commit_loadend = Some(Some(TimeUs(3 * SECOND)));
    rig.after_quiet = Some((T0 + 3 * SECOND, Ev::Tap(DISPLAY_UP)));
    run(&mut loaded, &mut rig).unwrap();
    assert_eq!(rig.times("reopen"), [T0 + SECOND, T0 + 3 * SECOND]);
    assert_eq!(rig.times("close"), [T0 + 3 * SECOND, T0 + 4 * SECOND]);
    assert_eq!(applied_at(&rig), [T0 + SECOND, T0 + 4 * SECOND]);
    assert_eq!(display_of(&rig, 1), DISPLAY + 1_000);
    assert_eq!(rig.times("end loading"), [T0 + 4 * SECOND]);
    assert_eq!(rig.opened_at(), T0 + 4 * SECOND);
    assert_eq!(rig.count("commit"), 1);
}

#[test]
fn a_quit_while_a_committed_minimum_runs_keeps_the_installation() {
    let dir = tempfile::tempdir().unwrap();
    let mut loaded = loaded(dir.path());
    let mut rig = Loader::new(&loaded);
    rig.commit_loadend = Some(Some(TimeUs(3 * SECOND)));
    rig.at(T0 + 2 * SECOND, Happen::Quit);
    assert_eq!(run(&mut loaded, &mut rig).unwrap(), Leave::Back);
    assert_eq!(rig.clock.now().0, T0 + 2 * SECOND);
    assert_eq!(
        last_steps(&rig, 3),
        ["commit", "reopen", "end presentation"]
    );
    assert_eq!(rig.count("discard"), 0);
    assert_eq!(rig.count("end loading"), 0);
    assert_eq!(rig.count("open"), 0);
    assert_eq!(loaded.attempt().number, 0);
    assert_tuning_open(&mut rig);
}

#[test]
fn a_screen_lost_while_a_committed_minimum_runs_ends_the_run() {
    for with_quit in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let mut loaded = loaded(dir.path());
        let mut rig = Loader::new(&loaded);
        rig.commit_loadend = Some(Some(TimeUs(3 * SECOND)));
        rig.at(T0 + 2 * SECOND, Happen::ScreenFails);
        if with_quit {
            rig.at(T0 + 2 * SECOND, Happen::Quit);
        }
        let ran = run(&mut loaded, &mut rig);
        assert!(
            matches!(ran, Err(LiveError::ScreenLost)),
            "quit {with_quit}: {ran:?}"
        );
        assert_eq!(rig.clock.now().0, T0 + 2 * SECOND, "quit {with_quit}");
        assert_eq!(
            last_steps(&rig, 3),
            ["commit", "reopen", "end presentation"],
            "quit {with_quit}"
        );
        assert_eq!(rig.count("screen"), 1, "quit {with_quit}");
        assert_eq!(rig.count("commit"), 1, "quit {with_quit}");
        assert_eq!(rig.count("discard"), 0, "quit {with_quit}");
        assert_eq!(rig.count("end loading"), 0, "quit {with_quit}");
        assert_eq!(rig.count("open"), 0, "quit {with_quit}");
        assert!(rig.reports.is_empty(), "quit {with_quit}");
        assert_eq!(loaded.attempt().number, 0, "quit {with_quit}");
    }
}

#[test]
fn a_screen_lost_between_two_looks_after_the_commit_ends_the_run() {
    let dir = tempfile::tempdir().unwrap();
    let mut loaded = loaded(dir.path());
    let mut rig = Loader::new(&loaded);
    rig.commit_loadend = Some(Some(TimeUs(3 * SECOND)));
    rig.screen_fails_at_take = Some(T0 + 2 * SECOND);
    let ran = run(&mut loaded, &mut rig);
    assert!(matches!(ran, Err(LiveError::ScreenLost)), "{ran:?}");
    assert!(rig.screen_fails_at_take.is_none(), "the loss came");
    assert_eq!(rig.count("screen"), 1);
    assert_eq!(rig.count("commit"), 1);
    assert_eq!(rig.count("end loading"), 0);
    assert_eq!(rig.count("open"), 0);
    assert!(rig.reports.is_empty());
    assert_eq!(loaded.attempt().number, 0);
}

fn each_wait() -> Vec<(&'static str, Set)> {
    vec![
        (
            "no ack",
            Box::new(|r: &mut Loader| {
                r.acks.clear();
                r.answers = vec![(T0 + 5 * SECOND, Preparation::Ready)];
            }),
        ),
        ("minimum only", Box::new(|_: &mut Loader| {})),
        (
            "held",
            Box::new(|r: &mut Loader| {
                r.at(T0, Happen::Ev(Ev::Press(COVER)));
                r.acks = vec![(T0, 7, T0 - 2 * SECOND)];
            }),
        ),
        (
            "quiet",
            Box::new(|r: &mut Loader| {
                r.at(T0, Happen::Ev(Ev::Tap(DISPLAY_UP)));
                r.acks = vec![(T0, 7, T0 - 2 * SECOND)];
            }),
        ),
        (
            "unfocused",
            Box::new(|r: &mut Loader| {
                r.at(T0, Happen::Ev(Ev::FocusLost));
                r.acks = vec![(T0, 7, T0 - 2 * SECOND)];
            }),
        ),
    ]
}

#[test]
fn a_quit_returns_at_once_from_each_wait() {
    for (name, set) in each_wait() {
        let dir = tempfile::tempdir().unwrap();
        let mut loaded = loaded(dir.path());
        let mut rig = Loader::new(&loaded);
        set(&mut rig);
        rig.at(T0 + 500_000, Happen::Quit);
        assert_eq!(run(&mut loaded, &mut rig).unwrap(), Leave::Back, "{name}");
        assert_eq!(rig.clock.now().0, T0 + 500_000, "{name}: {:?}", rig.log);
        assert_abandoned_in_the_wait(&loaded, &mut rig);
    }
}

#[test]
fn a_close_ends_the_run_from_each_wait() {
    for (name, set) in each_wait() {
        let dir = tempfile::tempdir().unwrap();
        let mut loaded = loaded(dir.path());
        let mut rig = Loader::new(&loaded);
        set(&mut rig);
        rig.at(T0 + 500_000, Happen::Close);
        assert_eq!(run(&mut loaded, &mut rig).unwrap(), Leave::Quit, "{name}");
        assert_eq!(rig.clock.now().0, T0 + 500_000, "{name}");
        assert_eq!(rig.count("discard"), 1, "{name}");
        assert_eq!(rig.count("apply"), 0, "{name}");
    }
}

#[test]
fn a_thread_failure_ends_the_run_from_each_wait() {
    for (name, set) in each_wait() {
        for input in [true, false] {
            let dir = tempfile::tempdir().unwrap();
            let mut loaded = loaded(dir.path());
            let mut rig = Loader::new(&loaded);
            set(&mut rig);
            rig.at(T0 + 500_000, fails(input));
            let ran = run(&mut loaded, &mut rig);
            assert_failed(&ran, input, name);
            assert_eq!(rig.clock.now().0, T0 + 500_000, "{name}");
            assert_eq!(rig.count("discard"), 1, "{name}");
            assert_eq!(rig.count("apply"), 0, "{name}");
        }
    }
}

#[test]
fn a_failure_during_the_abandonments_cleanup_ends_the_run() {
    for input in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let mut loaded = loaded(dir.path());
        let mut rig = Loader::new(&loaded);
        rig.at(T0 + 500_000, Happen::Quit);
        rig.at_step.push(("discard", fails(input)));
        let ran = run(&mut loaded, &mut rig);
        assert_failed(&ran, input, "discard");
        assert_eq!(rig.count("discard"), 1);
        assert_eq!(rig.count("apply"), 0);
    }
    let dir = tempfile::tempdir().unwrap();
    let mut loaded = loaded(dir.path());
    let mut rig = Loader::new(&loaded);
    rig.at(T0 + 500_000, Happen::Quit);
    rig.at_step.push(("discard", Happen::Close));
    assert_eq!(run(&mut loaded, &mut rig).unwrap(), Leave::Quit);
}

#[test]
fn a_failure_beats_a_refusal_in_the_same_slice() {
    for input in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let mut loaded = loaded(dir.path());
        let mut rig = Loader::new(&loaded);
        rig.answers = vec![(T0 + 300_000, Preparation::Refused(refusal()))];
        rig.at(T0 + 300_000, fails(input));
        let ran = run(&mut loaded, &mut rig);
        assert_failed(&ran, input, "refused");
        assert_eq!(rig.clock.now().0, T0 + 300_000);
    }
}

#[test]
fn a_preparation_refusal_acts_before_the_minimum_ends() {
    let dir = tempfile::tempdir().unwrap();
    let mut loaded = loaded(dir.path());
    let mut rig = Loader::new(&loaded);
    rig.answers = vec![(T0 + 300_000, Preparation::Refused(refusal()))];
    let ran = run(&mut loaded, &mut rig);
    let Err(LiveError::Preparation(why)) = ran else {
        panic!("{ran:?}");
    };
    assert_eq!(why, refusal());
    assert_eq!(rig.clock.now().0, T0 + 300_000);
    assert_eq!(rig.polls.last(), Some(&(T0 + 290_000, 1)));
    assert_abandoned_in_the_wait(&loaded, &mut rig);
}

#[test]
fn a_screen_rebuilt_while_waiting_keeps_its_lifetime_and_minimum() {
    for acked in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let mut loaded = loaded(dir.path());
        let mut rig = Loader::new(&loaded);
        if !acked {
            rig.acks = vec![(T0 + 500_000, 7, T0 + 500_000)];
        }
        rig.at(T0 + 200_000, Happen::ScreenFails);
        run(&mut loaded, &mut rig).unwrap();
        assert_eq!(rig.times("screen")[0], T0 + 250_000, "{acked}");
        let end = if acked { T0 + SECOND } else { T0 + 1_500_000 };
        assert_eq!(applied_at(&rig), [end], "{acked}");
        assert_eq!(rig.begun.len(), 2);
        assert_eq!(rig.readied, [(1, 1), (1, 2)]);
        assert_eq!(rig.count("revalidate"), 1);
        assert_eq!(rig.opened_at(), end + MS);
    }
}

#[test]
fn each_condition_alone_holds_the_wait() {
    let cases: [(&str, Set, i64); 5] = [
        (
            "minimum",
            Box::new(|r| r.acks = vec![(T0 + 1_500_000, 7, T0 + 1_500_000)]),
            T0 + 2_500_000,
        ),
        (
            "held",
            Box::new(|r| {
                r.at(T0 + 100_000, Happen::Ev(Ev::Press(COVER)));
                r.at(T0 + 1_200_000, Happen::Ev(Ev::Release(COVER)));
            }),
            T0 + 2_200_000,
        ),
        (
            "quiet",
            Box::new(|r| r.at(T0 + 800_000, Happen::Ev(Ev::Tap(DISPLAY_UP)))),
            T0 + 1_800_000,
        ),
        (
            "focus",
            Box::new(|r| {
                r.at(T0 + 100_000, Happen::Ev(Ev::FocusLost));
                r.at(T0 + 1_300_000, Happen::Ev(Ev::FocusBack));
            }),
            T0 + 2_300_000,
        ),
        (
            "overflow",
            Box::new(|r| {
                r.at(T0 + 100_000, Happen::Ev(Ev::Overflow));
                r.at(T0 + 1_200_000, Happen::Ev(Ev::FocusLost));
                r.at(T0 + 1_300_000, Happen::Ev(Ev::FocusBack));
            }),
            T0 + 2_300_000,
        ),
    ];
    for (name, set, end) in cases {
        let dir = tempfile::tempdir().unwrap();
        let mut loaded = loaded(dir.path());
        let mut rig = Loader::new(&loaded);
        set(&mut rig);
        run(&mut loaded, &mut rig).unwrap();
        assert_eq!(applied_at(&rig), [end], "{name}");
        assert_eq!(opening_steps(&rig), OPENING, "{name}");
    }
}

#[test]
fn the_wait_ends_when_all_four_hold() {
    let dir = tempfile::tempdir().unwrap();
    let mut loaded = loaded(dir.path());
    let mut rig = Loader::new(&loaded);
    rig.acks = vec![(T0 + 500_000, 7, T0 + 500_000)];
    rig.answers = vec![(T0 + 2_000_000, Preparation::Ready)];
    rig.at(T0 + 700_000, Happen::Ev(Ev::Tap(DISPLAY_UP)));
    rig.at(T0 + 800_000, Happen::Ev(Ev::FocusLost));
    rig.at(T0 + 1_000_000, Happen::Ev(Ev::FocusBack));
    rig.at(T0 + 1_100_000, Happen::Ev(Ev::Press(COVER)));
    rig.at(T0 + 1_900_000, Happen::Ev(Ev::Release(COVER)));
    run(&mut loaded, &mut rig).unwrap();
    assert_eq!(applied_at(&rig), [T0 + 2_900_000]);
    assert_eq!(opening_steps(&rig), OPENING);
    assert_eq!(display_of(&rig, 0), DISPLAY + 1_000);
    assert_eq!(rig.applied[0].last_activity, Some(TimeUs(T0 + 1_900_000)));
}

#[test]
fn a_preparation_ready_before_the_first_ack_is_not_polled_again() {
    let dir = tempfile::tempdir().unwrap();
    let mut loaded = loaded(dir.path());
    let mut rig = Loader::new(&loaded);
    rig.acks = vec![(T0 + 500_000, 7, T0 + 500_000)];
    run(&mut loaded, &mut rig).unwrap();
    assert_eq!(rig.polls, [(T0, 1)]);
    assert_eq!(applied_at(&rig), [T0 + 1_500_000]);
    assert_eq!(rig.readied, [(1, 1)]);
}

#[test]
fn a_preparation_ready_before_the_minimum_ends_is_not_polled_again() {
    let dir = tempfile::tempdir().unwrap();
    let mut loaded = loaded(dir.path());
    let mut rig = Loader::new(&loaded);
    rig.answers = vec![(T0 + 100_000, Preparation::Ready)];
    run(&mut loaded, &mut rig).unwrap();
    assert_eq!(rig.polls.len(), 11);
    assert_eq!(rig.polls.last(), Some(&(T0 + 90_000, 1)));
    assert_eq!(applied_at(&rig), [T0 + SECOND]);
    assert_eq!(opening_steps(&rig), OPENING);
}

#[test]
fn a_ready_preparation_survives_a_same_key_local_retry() {
    let dir = tempfile::tempdir().unwrap();
    let (mut loaded, lookups) =
        scored(dir.path(), chart(), Some(known(1)), game::ScoreTarget::Next);
    let mut rig = Loader::new(&loaded);
    rig.at_step.push(("audio", Happen::Ev(Ev::Tap(DISPLAY_UP))));
    run(&mut loaded, &mut rig).unwrap();
    let basis = game::ScoreBasis {
        best: 1,
        best_known: true,
        target: 3,
        setting: Some(game::ScoreTarget::Next),
        seeded: false,
    };
    assert_eq!(reads(&lookups), 1);
    assert_eq!(rig.scores, [basis]);
    assert_eq!(loaded.attempt().score, basis);
    assert_eq!(rig.begun.len(), 1);
    assert_eq!(rig.polls, [(T0, 1)]);
    assert_eq!(rig.readied, [(1, 1), (1, 1)]);
    assert_eq!(applied_at(&rig), [T0 + SECOND, T0 + 2 * SECOND]);
    assert_eq!(rig.count("discard"), 0);
    assert_eq!(rig.count("end presentation"), 1);
    assert_eq!(rig.closes, [("revalidate", 1)]);
}

#[test]
fn a_cancelled_preparation_defers_to_the_thread_look() {
    for failed in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let mut loaded = loaded(dir.path());
        let mut rig = Loader::new(&loaded);
        rig.answers = vec![(T0 + 200_000, Preparation::Cancelled)];
        rig.at(
            T0 + 200_000,
            if failed {
                Happen::InputFails
            } else {
                Happen::Quit
            },
        );
        let ran = run(&mut loaded, &mut rig);
        if failed {
            assert_failed(&ran, true, "cancelled");
        } else {
            assert_eq!(ran.unwrap(), Leave::Back);
        }
        assert_eq!(rig.clock.now().0, T0 + 200_000);
        assert_eq!(rig.count("discard"), 1);
        assert_eq!(rig.count("apply"), 0);
    }
}

#[test]
fn a_screen_error_from_the_poll_ends_the_run() {
    let dir = tempfile::tempdir().unwrap();
    let mut loaded = loaded(dir.path());
    let mut rig = Loader::new(&loaded);
    rig.poll_fails = true;
    let ran = run(&mut loaded, &mut rig);
    assert!(
        matches!(ran, Err(LiveError::Screen(SurfaceLost))),
        "{ran:?}"
    );
    assert_eq!(rig.polls.len(), 1);
    assert_eq!(rig.count("discard"), 1);
}

#[test]
fn a_screen_error_at_o2_disposes_of_the_early_handle() {
    let dir = tempfile::tempdir().unwrap();
    let mut loaded = loaded(dir.path());
    let mut rig = Loader::new(&loaded);
    rig.screen_fails_from = 1;
    let ran = run(&mut loaded, &mut rig);
    assert!(
        matches!(ran, Err(LiveError::Screen(SurfaceLost))),
        "{ran:?}"
    );
    assert_eq!(last_steps(&rig, 3), ["apply", "screen", "discard"]);
    assert_eq!(loaded.attempt().number, 0);
}

fn unfit(dir: &Path) -> Loaded {
    let mut preset = rules::tapestry();
    preset.id = "mine".to_owned();
    let mut loaded = loaded_with(dir, Some(&preset), None);
    let gauges = &loaded.preset().gauges;
    let mut initial_gauges: Vec<_> = gauges.iter().map(|g| g.start).collect();
    let set = rules::GaugeValue(gauges[0].start.0 + 10 * rules::GaugeValue::PERCENT);
    assert!(eval::accepts_initial(&gauges[0], set));
    initial_gauges[0] = set;
    loaded
        .set_practice(Some(game::Practice {
            start: TimeUs(500 * MS),
            end: TimeUs(2_000 * MS),
            lead_in: TimeUs(1_000 * MS),
            initial_gauges,
            repeat: true,
        }))
        .unwrap();
    preset.gauges[0].id = "renamed".to_owned();
    common::rewrite(
        &dir.join("presets").join("mine.toml"),
        &game::preset_to_toml(&preset),
    );
    loaded
}

#[test]
fn opening_o4_refit_refusal_disposes_and_returns_to_the_page() {
    let dir = tempfile::tempdir().unwrap();
    let mut loaded = unfit(dir.path());
    let mut rig = Loader::new(&loaded);
    let ran = run(&mut loaded, &mut rig);
    let Err(LiveError::Preparation(why)) = ran else {
        panic!("{ran:?}");
    };
    assert_eq!(why.location, None);
    assert!(!why.reason.is_empty());
    assert_eq!(
        last_steps(&rig, 4),
        ["apply", "screen", "discard", "end presentation"]
    );
    assert_eq!(loaded.attempt().number, 0);
    assert_tuning_open(&mut rig);
}

#[test]
fn opening_o5_refusal_disposes_of_the_handle() {
    for input in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let mut loaded = loaded(dir.path());
        let mut rig = Loader::new(&loaded);
        if input {
            rig.at_step.push(("refresh", Happen::InputFails));
        } else {
            rig.refresh_refuses = true;
        }
        let ran = run(&mut loaded, &mut rig);
        if input {
            assert_failed(&ran, true, "refresh");
        } else {
            assert!(matches!(ran, Err(LiveError::Preparation(_))), "{ran:?}");
        }
        assert_eq!(
            last_steps(&rig, 3),
            ["refresh", "discard", "end presentation"]
        );
        assert_eq!(loaded.attempt().number, 0);
    }
}

#[test]
fn opening_o6_audio_error_disposes_of_the_handle() {
    let dir = tempfile::tempdir().unwrap();
    let mut loaded = loaded(dir.path());
    let mut rig = Loader::new(&loaded);
    rig.audio_fails = true;
    let ran = run(&mut loaded, &mut rig);
    assert!(
        matches!(ran, Err(LiveError::Audio(AudioWaitError::Gone))),
        "{ran:?}"
    );
    assert_eq!(
        last_steps(&rig, 3),
        ["audio", "discard", "end presentation"]
    );
    assert_eq!(loaded.attempt().number, 0);
}

#[test]
fn cancelled_audio_readiness_begins_no_preparation() {
    for (case, what) in [
        ("quit key", Happen::Quit),
        ("close", Happen::Close),
        ("input", Happen::InputFails),
        ("audio", Happen::AudioFails),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let mut loaded = loaded(dir.path());
        let mut rig = Loader::new(&loaded);
        rig.audio_cancels = Some(what);
        let ran = run(&mut loaded, &mut rig);
        match case {
            "input" => assert!(matches!(ran, Err(LiveError::Input(_))), "{case}: {ran:?}"),
            "audio" => assert!(matches!(ran, Err(LiveError::Output(_))), "{case}: {ran:?}"),
            _ => assert!(ran.is_ok(), "{case}: {ran:?}"),
        }
        let steps: Vec<_> = rig.log.iter().map(|&(_, n)| n).collect();
        let audio = steps.iter().position(|&n| n == "audio").unwrap();
        assert_eq!(
            steps.iter().filter(|&&n| n == "begin").count(),
            1,
            "{case}: {steps:?}"
        );
        assert!(
            !steps[audio..]
                .iter()
                .any(|n| ["begin", "poll", "ready", "commit"].contains(n)),
            "{case}: {steps:?}"
        );
        assert_eq!(loaded.attempt().number, 0, "{case}");
        if case == "quit key" {
            assert!(rig.commands.is_empty(), "{case}: the quit was not taken");
        }
    }
}

#[test]
fn a_moved_key_replaces_a_pending_preparation() {
    let dir = tempfile::tempdir().unwrap();
    let (mut loaded, mut rig) = showing(dir.path());
    rig.answers = vec![(T0 + 5 * SECOND, Preparation::Ready)];
    rig.at_step.push(("apply", Happen::Gauge(1)));
    run(&mut loaded, &mut rig).unwrap();
    let [first, second] = &rig.begun[..] else {
        panic!("{:?}", rig.begun);
    };
    assert_eq!(
        first.changes(second),
        game::Changes {
            displayed: true,
            ..game::Changes::default()
        }
    );
    assert!(
        rig.polls
            .iter()
            .all(|&(t, k)| (k == 1) == (t < T0 + SECOND))
    );
    assert_eq!(rig.polls.iter().filter(|&&(_, k)| k == 2).count(), 1);
    assert_eq!(rig.readied, [(1, 2)]);
    assert_eq!(rig.count("revalidate"), 1);
    assert_eq!(rig.opened_at(), T0 + SECOND + MS);
}

#[test]
fn an_o3_gauge_change_replaces_the_preparation_without_a_retry() {
    let dir = tempfile::tempdir().unwrap();
    let (mut loaded, mut rig) = showing(dir.path());
    rig.at_step.push(("apply", Happen::Gauge(1)));
    run(&mut loaded, &mut rig).unwrap();
    assert_eq!(rig.begun.len(), 2);
    assert_eq!(
        rig.polls.iter().map(|&(_, k)| k).collect::<Vec<_>>(),
        [1, 2]
    );
    assert_eq!(rig.readied, [(1, 2)]);
    assert_eq!(applied_at(&rig).len(), 1);
    assert_eq!(rig.closes, [("revalidate", 1)]);
    assert_eq!(loaded.displayed(), game::GaugeIndex(1));
}

#[test]
fn a_structural_stale_begins_again() {
    let dir = tempfile::tempdir().unwrap();
    let mut loaded = loaded(dir.path());
    let mut rig = Loader::new(&loaded);
    rig.stale = vec![ScreenKey {
        target: [640, 480],
        ..ScreenKey::default()
    }];
    run(&mut loaded, &mut rig).unwrap();
    assert_eq!(rig.begun.len(), 2);
    assert_eq!(rig.readied, [(1, 1), (1, 2)]);
    assert_eq!(applied_at(&rig).len(), 1);
    assert_eq!(rig.count("revalidate"), 1);
    assert_eq!(rig.count("open"), 1);
}

#[test]
fn a_first_staging_is_not_a_change() {
    let dir = tempfile::tempdir().unwrap();
    let mut loaded = loaded(dir.path());
    let mut rig = Loader::new(&loaded);
    rig.screen = ScreenKey {
        device: 3,
        target: [800, 600],
        skin: 9,
    };
    run(&mut loaded, &mut rig).unwrap();
    assert_eq!(rig.begun.len(), 1);
    assert_eq!(rig.begun[0].screen(), None);
    assert_eq!(rig.readied, [(1, 1)]);
}

#[test]
fn a_stale_with_a_quit_abandons_without_replacing() {
    let dir = tempfile::tempdir().unwrap();
    let mut loaded = loaded(dir.path());
    let mut rig = Loader::new(&loaded);
    rig.stale = vec![ScreenKey {
        device: 1,
        ..ScreenKey::default()
    }];
    rig.at_step.push(("ready", Happen::Quit));
    assert_eq!(run(&mut loaded, &mut rig).unwrap(), Leave::Back);
    assert_eq!(rig.begun.len(), 1);
    assert_eq!(
        last_steps(&rig, 3),
        ["ready", "discard", "end presentation"]
    );
    assert_eq!(loaded.attempt().number, 0);
    assert_tuning_open(&mut rig);
}

#[test]
fn a_stale_with_a_failure_ends_the_run() {
    for input in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let mut loaded = loaded(dir.path());
        let mut rig = Loader::new(&loaded);
        rig.stale = vec![ScreenKey {
            device: 1,
            ..ScreenKey::default()
        }];
        rig.at_step.push(("ready", fails(input)));
        let ran = run(&mut loaded, &mut rig);
        assert_failed(&ran, input, "stale");
        assert_eq!(rig.begun.len(), 1);
        assert_eq!(rig.count("discard"), 1);
    }
}

#[test]
fn a_stale_readiness_with_an_unchanged_key_ends_the_run_untried() {
    let dir = tempfile::tempdir().unwrap();
    let mut loaded = loaded(dir.path());
    let mut rig = Loader::new(&loaded);
    rig.lost_staging = true;
    let ran = run(&mut loaded, &mut rig);
    assert!(
        matches!(ran, Err(LiveError::Screen(SurfaceLost))),
        "{ran:?}"
    );
    assert_eq!(rig.begun.len(), 1);
    assert_eq!(rig.readied, [(1, 1)]);
    assert_eq!(rig.count("discard"), 1);
}

#[test]
fn a_mixed_tuning_and_structural_stale_retries_through_the_wait() {
    let dir = tempfile::tempdir().unwrap();
    let (mut loaded, lookups) =
        scored(dir.path(), chart(), Some(known(1)), game::ScoreTarget::Next);
    let mut rig = Loader::new(&loaded);
    rig.stale = vec![ScreenKey {
        device: 1,
        ..ScreenKey::default()
    }];
    rig.at_step.push(("ready", Happen::Ev(Ev::Tap(DISPLAY_UP))));
    run(&mut loaded, &mut rig).unwrap();
    assert_eq!(applied_at(&rig), [T0 + SECOND, T0 + 2 * SECOND]);
    assert_eq!(rig.begun.len(), 2);
    assert_eq!(rig.times("begin")[1], T0 + 2 * SECOND);
    assert_eq!(rig.readied, [(1, 1), (1, 2)]);
    assert_eq!(rig.count("revalidate"), 1);
    assert_eq!(display_of(&rig, 1), DISPLAY + 1_000);
    let basis = game::ScoreBasis {
        best: 1,
        best_known: true,
        target: 3,
        setting: Some(game::ScoreTarget::Next),
        seeded: false,
    };
    assert_eq!(reads(&lookups), 1);
    assert_eq!(rig.scores, [basis, basis]);
}

#[test]
fn the_preparation_at_load_ready_carries_the_plays_best_and_target() {
    let notes = || {
        let mut b = ChartBuilder::new(150_000);
        for i in 0..27 {
            b = b.tap(lane(1), TimeUs((1_000 + 100 * i) * MS));
        }
        b.build().unwrap()
    };
    let cases = [
        (Some(known(40)), game::ScoreTarget::Next, (40, true, 42), 1),
        (None, game::ScoreTarget::Max, (0, false, 54), 0),
    ];
    for (answer, target, (best, best_known, t), read) in cases {
        let dir = tempfile::tempdir().unwrap();
        let (mut loaded, lookups) = scored(dir.path(), notes(), answer, target);
        let mut rig = Loader::new(&loaded);
        run(&mut loaded, &mut rig).unwrap();
        let basis = game::ScoreBasis {
            best,
            best_known,
            target: t,
            setting: Some(target),
            seeded: false,
        };
        assert_eq!(rig.begun.len(), 1, "{target:?}");
        assert_eq!(rig.scores, [basis], "{target:?}");
        assert_eq!(loaded.attempt().score, basis, "{target:?}");
        assert_eq!(reads(&lookups), read, "{target:?}");
    }
}

#[test]
fn opening_o9_restore_refusal_disposes_and_returns_to_the_page() {
    let dir = tempfile::tempdir().unwrap();
    let mut loaded = practising(dir.path());
    let mut rig = Loader::new(&loaded);
    rig.restore_refuses = true;
    let ran = run(&mut loaded, &mut rig);
    assert!(
        matches!(ran, Err(LiveError::Restore(RestoreError::NotPrepared))),
        "{ran:?}"
    );
    assert_eq!(
        last_steps(&rig, 3),
        ["restore", "discard", "end presentation"]
    );
    assert_eq!(loaded.attempt().number, 0);
    assert_tuning_open(&mut rig);
}

#[test]
fn a_quit_at_o10_disposes() {
    for (what, left) in [(Happen::Quit, Leave::Back), (Happen::Close, Leave::Quit)] {
        let dir = tempfile::tempdir().unwrap();
        let mut loaded = loaded(dir.path());
        let mut rig = Loader::new(&loaded);
        rig.at_step.push(("ready", what));
        assert_eq!(run(&mut loaded, &mut rig).unwrap(), left);
        assert_eq!(
            last_steps(&rig, 3),
            ["ready", "discard", "end presentation"]
        );
        assert_eq!(rig.count("revalidate"), 0);
        assert_eq!(loaded.attempt().number, 0);
    }
}

#[test]
fn opening_o11_activity_goes_back_to_the_wait() {
    let cases: [(&str, Set, i64); 4] = [
        (
            "activity",
            Box::new(|r| r.at_step.push(("audio", Happen::Ev(Ev::Tap(DISPLAY_UP))))),
            T0 + 2 * SECOND,
        ),
        (
            "hold",
            Box::new(|r| {
                r.at_step.push(("audio", Happen::Ev(Ev::Press(COVER))));
                r.at(T0 + 1_500_000, Happen::Ev(Ev::Release(COVER)));
            }),
            T0 + 2_500_000,
        ),
        (
            "overflow",
            Box::new(|r| {
                r.at_step.push(("audio", Happen::Ev(Ev::Overflow)));
                r.at(T0 + 1_200_000, Happen::Ev(Ev::FocusLost));
                r.at(T0 + 1_400_000, Happen::Ev(Ev::FocusBack));
            }),
            T0 + 2_400_000,
        ),
        (
            "focus",
            Box::new(|r| {
                r.at_step.push(("audio", Happen::Ev(Ev::FocusLost)));
                r.at(T0 + 1_300_000, Happen::Ev(Ev::FocusBack));
            }),
            T0 + 2_300_000,
        ),
    ];
    for (name, set, again) in cases {
        let dir = tempfile::tempdir().unwrap();
        let mut loaded = loaded(dir.path());
        let mut rig = Loader::new(&loaded);
        set(&mut rig);
        run(&mut loaded, &mut rig).unwrap();
        assert_eq!(applied_at(&rig), [T0 + SECOND, again], "{name}");
        assert_eq!(rig.count("revalidate"), 2, "{name}");
        assert_eq!(rig.closes, [("revalidate", 1)], "{name}");
        assert_eq!(rig.count("discard"), 0, "{name}");
        assert_eq!(rig.opened_at(), again, "{name}");
    }
}

#[test]
fn a_delayed_then_failed_commit_ends_the_run() {
    let dir = tempfile::tempdir().unwrap();
    let mut loaded = loaded(dir.path());
    let mut rig = Loader::new(&loaded);
    rig.commit_waits = 100;
    rig.commit_fails = true;
    let ran = run(&mut loaded, &mut rig);
    assert!(
        matches!(ran, Err(LiveError::Screen(SurfaceLost))),
        "{ran:?}"
    );
    assert_eq!(rig.clock.now().0, T0 + SECOND + 100_000);
    assert_eq!(last_steps(&rig, 2), ["commit", "end presentation"]);
    assert_eq!(rig.count("reopen"), 0);
    assert_eq!(rig.count("discard"), 0);
}

#[test]
fn a_failed_end_loading_acknowledgement_ends_the_run() {
    let dir = tempfile::tempdir().unwrap();
    let mut loaded = loaded(dir.path());
    let mut rig = Loader::new(&loaded);
    rig.end_loading_waits = 100;
    rig.end_loading_fails = true;
    let ran = run(&mut loaded, &mut rig);
    assert!(
        matches!(ran, Err(LiveError::Screen(SurfaceLost))),
        "{ran:?}"
    );
    assert_eq!(rig.clock.now().0, T0 + SECOND + 100_000);
    assert_eq!(
        last_steps(&rig, 3),
        ["commit", "end loading", "end presentation"]
    );
    assert_eq!(rig.count("reopen"), 0);
    assert_eq!(rig.count("discard"), 0);
    assert_eq!(loaded.attempt().number, 0);
}

#[test]
fn a_local_retry_keeps_holds_selection_and_acceptance() {
    let dir = tempfile::tempdir().unwrap();
    let mut loaded = loaded(dir.path());
    let mut rig = Loader::new(&loaded);
    rig.at_step.push(("audio", Happen::Ev(Ev::Tap(DISPLAY_UP))));
    rig.at(T0 + 1_200_000, Happen::Ev(Ev::StartAdjust));
    rig.at(T0 + 1_400_000, Happen::Ev(Ev::Tap(DISPLAY_UP)));
    run(&mut loaded, &mut rig).unwrap();
    assert_eq!(rig.model.discarded, 0);
    assert_eq!(rig.model.acted, 3);
    assert_eq!(applied_at(&rig), [T0 + SECOND, T0 + 2_400_000]);
    assert_eq!(display_of(&rig, 1), DISPLAY + 2_000);
    assert_eq!(rig.applied[1].revision.reducer, 1);
    assert_eq!(rig.count("end presentation"), 1);
    assert_eq!(rig.closes, [("revalidate", 1)]);
}

#[test]
fn the_revalidation_closes_both_sides() {
    let dir = tempfile::tempdir().unwrap();
    let mut loaded = loaded(dir.path());
    let mut rig = Loader::new(&loaded);
    rig.at_step
        .push(("commit", Happen::Ev(Ev::Tap(DISPLAY_UP))));
    rig.at_step
        .push(("end loading", Happen::Ev(Ev::StartAdjust)));
    run(&mut loaded, &mut rig).unwrap();
    assert_eq!(rig.closes, [("revalidate", 1)]);
    assert_eq!(rig.model.discarded, 2);
    assert_eq!(rig.model.acted, 0);
    assert_eq!(rig.generation, 1);
    assert_eq!(loaded.settings().device.display_offset_us, DISPLAY);
}

#[test]
fn a_quit_at_the_last_look_reopens_tuning_on_the_page() {
    let dir = tempfile::tempdir().unwrap();
    let mut loaded = loaded(dir.path());
    let mut rig = Loader::new(&loaded);
    rig.at_step.push(("end loading", Happen::Quit));
    assert_eq!(run(&mut loaded, &mut rig).unwrap(), Leave::Back);
    assert_eq!(
        last_steps(&rig, 4),
        ["commit", "end loading", "end presentation", "reopen"]
    );
    assert_eq!(rig.count("discard"), 0);
    assert_eq!(rig.count("open"), 0);
    assert_eq!(loaded.attempt().number, 0);
    assert_tuning_open(&mut rig);
}

fn after_end_loading(rig: &Loader) -> Vec<&'static str> {
    let steps = rig.steps();
    let from = steps.iter().position(|&s| s == "end loading").unwrap();
    steps[from..].to_vec()
}

const ENDED: i64 = T0 + SECOND;

fn cutoff_asks(slices: i64) -> Vec<i64> {
    (0..=slices).map(|i| ENDED + i * PREP_SLICE_US).collect()
}

#[test]
fn a_loading_opening_waits_for_the_cutoff_then_looks_last() {
    for quit in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let mut loaded = loaded(dir.path());
        let mut rig = Loader::new(&loaded);
        let with = quit.then_some(Happen::Quit);
        rig.cutoff = Some(CutoffScript::new(3, CutoffEnd::CutOff, with));
        assert_eq!(run(&mut loaded, &mut rig).unwrap(), Leave::Back, "{quit}");
        assert_eq!(rig.times("end loading"), [ENDED], "{quit}");
        assert_eq!(rig.times("cutoff"), cutoff_asks(3), "{quit}");
        let waited = ["end loading", "cutoff", "cutoff", "cutoff", "cutoff"];
        if quit {
            assert_eq!(
                after_end_loading(&rig),
                [&waited[..], &["end presentation", "reopen"]].concat()
            );
            assert_eq!(rig.count("open"), 0);
            assert_eq!(rig.count("discard"), 0);
            assert_eq!(loaded.attempt().number, 0);
            assert_tuning_open(&mut rig);
        } else {
            assert_eq!(
                after_end_loading(&rig)[..6],
                [&waited[..], &["open"]].concat()
            );
            assert_eq!(rig.opened_at(), ENDED + 3 * PREP_SLICE_US);
        }
    }
}

#[test]
fn a_quit_or_close_while_the_cutoff_waits_leaves_the_opening() {
    for (case, what, left) in [
        ("quit key", Happen::Quit, Leave::Back),
        ("close", Happen::Close, Leave::Quit),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let mut loaded = loaded(dir.path());
        let mut rig = Loader::new(&loaded);
        rig.cutoff = Some(CutoffScript::new(2, CutoffEnd::Waits, Some(what)));
        assert_eq!(run(&mut loaded, &mut rig).unwrap(), left, "{case}");
        assert_eq!(rig.times("cutoff"), cutoff_asks(2), "{case}");
        assert_eq!(
            rig.times("end presentation"),
            [ENDED + 2 * PREP_SLICE_US],
            "{case}"
        );
        assert_eq!(rig.count("open"), 0, "{case}");
        assert_eq!(rig.count("discard"), 0, "{case}");
        assert_eq!(loaded.attempt().number, 0, "{case}");
    }
}

#[test]
fn a_lost_or_failed_screen_while_the_cutoff_waits_ends_the_run() {
    for (case, end, with) in [
        ("lost", CutoffEnd::Lost, None),
        ("failed", CutoffEnd::Waits, Some(Happen::ScreenFails)),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let mut loaded = loaded(dir.path());
        let mut rig = Loader::new(&loaded);
        rig.cutoff = Some(CutoffScript::new(2, end, with));
        let ran = run(&mut loaded, &mut rig);
        if case == "lost" {
            assert!(
                matches!(ran, Err(LiveError::Screen(SurfaceLost))),
                "{case}: {ran:?}"
            );
        } else {
            assert!(matches!(ran, Err(LiveError::ScreenLost)), "{case}: {ran:?}");
        }
        assert_eq!(rig.times("cutoff"), cutoff_asks(2), "{case}");
        assert_eq!(
            last_steps(&rig, 2),
            ["cutoff", "end presentation"],
            "{case}"
        );
        assert_eq!(rig.count("open"), 0, "{case}");
        assert_eq!(rig.count("reopen"), 0, "{case}");
        assert_eq!(rig.count("discard"), 0, "{case}");
    }
}

#[test]
fn a_deferred_opening_reopens_tuning() {
    let dir = tempfile::tempdir().unwrap();
    let mut loaded = loaded(dir.path());
    let mut rig = Loader::new(&loaded);
    rig.at_step.push(("end loading", Happen::Hold(300_000)));
    rig.at(T0 + 1_100_000, Happen::Ev(Ev::Tap(COVER)));
    run(&mut loaded, &mut rig).unwrap();
    assert_eq!(
        after_end_loading(&rig),
        [
            "end loading",
            "deferred",
            "defer",
            "reopen",
            "close",
            "apply",
            "end loading",
            "open"
        ]
    );
    assert_eq!(rig.times("close"), [T0 + 1_300_000]);
    assert_eq!(rig.opened_at(), T0 + 1_300_000);
    assert_eq!(rig.model.acted, 1);
    assert_eq!(rig.closes, [("revalidate", 1), ("close", 1)]);
    assert_eq!(rig.generation, 1);
}

#[test]
fn focus_lost_during_the_commit_reply_waits_a_quiet_second_after_return() {
    let dir = tempfile::tempdir().unwrap();
    let mut loaded = loaded(dir.path());
    let mut rig = Loader::new(&loaded);
    rig.commit_waits = 100;
    rig.at(T0 + 1_050_000, Happen::Ev(Ev::FocusLost));
    rig.at(T0 + 1_200_000, Happen::Ev(Ev::FocusBack));
    run(&mut loaded, &mut rig).unwrap();
    assert_eq!(rig.times("deferred"), [T0 + 1_100_000]);
    assert_eq!(rig.times("close"), [T0 + 2_200_000]);
    assert_eq!(rig.opened_at(), T0 + 2_200_000);
    assert_eq!(rig.count("commit"), 1);
    assert_eq!(rig.count("discard"), 0);
    assert_eq!(rig.closes, [("revalidate", 1), ("close", 1)]);
    assert_eq!(rig.reports[0].attempt, 1);
}

#[test]
fn focus_lost_during_the_end_loading_acknowledgement_waits_a_quiet_second_after_return() {
    let dir = tempfile::tempdir().unwrap();
    let mut loaded = loaded(dir.path());
    let mut rig = Loader::new(&loaded);
    rig.end_loading_waits = 100;
    rig.at(T0 + 1_020_000, Happen::Ev(Ev::FocusLost));
    rig.at(T0 + 1_080_000, Happen::Ev(Ev::FocusBack));
    run(&mut loaded, &mut rig).unwrap();
    assert_eq!(rig.times("deferred"), [T0 + 1_100_000]);
    assert_eq!(rig.times("close"), [T0 + 2_080_000]);
    assert_eq!(rig.opened_at(), T0 + 2_180_000);
    assert_eq!(rig.closes, [("revalidate", 1), ("close", 1)]);
}

#[test]
fn focus_lost_while_deferred_waits_a_quiet_second_after_return() {
    let dir = tempfile::tempdir().unwrap();
    let mut loaded = loaded(dir.path());
    let mut rig = Loader::new(&loaded);
    rig.at_step.push(("end loading", Happen::Hold(300_000)));
    rig.at(T0 + 1_100_000, Happen::Ev(Ev::FocusLost));
    rig.at(T0 + 1_200_000, Happen::Ev(Ev::FocusBack));
    run(&mut loaded, &mut rig).unwrap();
    assert_eq!(rig.times("deferred"), [T0 + SECOND]);
    assert_eq!(rig.times("close"), [T0 + 2_200_000]);
    assert_eq!(rig.opened_at(), T0 + 2_200_000);
    assert_eq!(rig.closes, [("revalidate", 1), ("close", 1)]);
}

#[test]
fn a_tap_between_the_deferrals_quiet_look_and_its_close_waits_again() {
    let dir = tempfile::tempdir().unwrap();
    let mut loaded = loaded(dir.path());
    let mut rig = Loader::new(&loaded);
    rig.commit_waits = 100;
    rig.at(T0 + 1_050_000, Happen::Ev(Ev::FocusLost));
    rig.at(T0 + 1_200_000, Happen::Ev(Ev::FocusBack));
    rig.after_quiet = Some((T0 + 2_000_000, Ev::Tap(DISPLAY_UP)));
    run(&mut loaded, &mut rig).unwrap();
    assert_eq!(rig.times("deferred"), [T0 + 1_100_000]);
    assert_eq!(rig.times("close"), [T0 + 2_200_000, T0 + 3_200_000]);
    assert_eq!(rig.times("reopen"), [T0 + 1_100_000, T0 + 2_200_000]);
    assert_eq!(applied_at(&rig), [T0 + SECOND, T0 + 3_200_000]);
    assert_eq!(display_of(&rig, 1), DISPLAY + 1_000);
    assert_eq!(rig.opened_at(), T0 + 3_200_000);
    assert_eq!(rig.closes, [("revalidate", 1), ("close", 1), ("close", 1)]);
}

#[test]
fn an_event_between_the_wait_and_o1_goes_back_to_the_wait() {
    let dir = tempfile::tempdir().unwrap();
    let mut loaded = loaded(dir.path());
    let mut rig = Loader::new(&loaded);
    rig.after_quiet = Some((T0 + SECOND, Ev::Tap(DISPLAY_UP)));
    run(&mut loaded, &mut rig).unwrap();
    assert_eq!(applied_at(&rig), [T0 + 2 * SECOND]);
    assert_eq!(display_of(&rig, 0), DISPLAY + 1_000);
    assert_eq!(rig.applied[0].last_activity, Some(TimeUs(T0 + SECOND)));
    assert_eq!(opening_steps(&rig), OPENING);
    assert_eq!(rig.opened_at(), T0 + 2 * SECOND);
}

#[test]
fn the_release_snapshots_and_closes_again() {
    let dir = tempfile::tempdir().unwrap();
    let mut loaded = loaded(dir.path());
    let mut rig = Loader::new(&loaded);
    rig.at_step.push(("end loading", Happen::Hold(300_000)));
    rig.at(T0 + 1_100_000, Happen::Ev(Ev::Tap(DISPLAY_UP)));
    run(&mut loaded, &mut rig).unwrap();
    assert_eq!(applied_at(&rig), [T0 + SECOND, T0 + 1_300_000]);
    assert_eq!(display_of(&rig, 1), DISPLAY + 1_000);
    assert_eq!(loaded.settings().device.display_offset_us, DISPLAY + 1_000);
    assert_eq!(rig.count("screen"), 1);
    assert_eq!(rig.reports[0].attempt, 1);
    assert_eq!(rig.closes, [("revalidate", 1), ("close", 1)]);
}

#[test]
fn repeated_deferrals_each_reopen_and_close() {
    let dir = tempfile::tempdir().unwrap();
    let mut loaded = loaded(dir.path());
    let mut rig = Loader::new(&loaded);
    rig.at_step.push(("end loading", Happen::Hold(200_000)));
    rig.at_step.push(("close", Happen::Hold(200_000)));
    run(&mut loaded, &mut rig).unwrap();
    assert_eq!(rig.times("deferred"), [T0 + SECOND, T0 + 1_200_000]);
    assert_eq!(rig.times("reopen"), [T0 + SECOND, T0 + 1_200_000]);
    assert_eq!(rig.times("close"), [T0 + 1_200_000, T0 + 1_400_000]);
    assert_eq!(rig.closes, [("revalidate", 1), ("close", 1), ("close", 1)]);
    assert_eq!(rig.opened_at(), T0 + 1_400_000);
}

#[test]
fn a_deferred_opening_plays_with_its_starting_tuning_then_retries_standard() {
    let dir = tempfile::tempdir().unwrap();
    let mut loaded = loaded(dir.path());
    let mut rig = Loader::new(&loaded);
    rig.quit_on_open = 2;
    rig.at_step.push(("end loading", Happen::Hold(300_000)));
    rig.at(T0 + 1_100_000, Happen::Ev(Ev::Tap(DISPLAY_UP)));
    rig.commands.push((T0 + 2_500_000, Command::Retry));
    assert_eq!(run(&mut loaded, &mut rig).unwrap(), Leave::Back);
    let [one, two] = &rig.reports[..] else {
        panic!("{} plays", rig.reports.len());
    };
    let display = |r: &PlayReport| r.record.as_ref().unwrap().devices.display_offset;
    assert_eq!(display(one), TimeUs(DISPLAY + 1_000));
    assert_eq!(one.end, game::PlayEnd::Aborted(game::AbortCause::Retry));
    assert_eq!(loaded.settings().device.display_offset_us, DISPLAY + 1_000);
    assert_eq!((one.attempt, two.attempt), (1, 2));
    assert_eq!(rig.times("open")[0], T0 + 1_300_000);
    let steps = rig.steps();
    let second = steps.iter().rposition(|&s| s == "before play").unwrap();
    assert_eq!(
        steps[second..],
        [
            "before play",
            "presentation",
            "audio",
            "begin",
            "poll",
            "ready",
            "commit",
            "end loading",
            "open"
        ]
    );
    assert_eq!(rig.steps()[second - 1], "screen");
    assert_eq!(rig.count("apply"), 2);
    assert_eq!(rig.closes, [("revalidate", 1), ("close", 1)]);
    assert_eq!(rig.generation, 2);
}

#[test]
fn a_quit_during_a_deferral_reopens_tuning() {
    for released in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let mut loaded = loaded(dir.path());
        let mut rig = Loader::new(&loaded);
        rig.at_step.push(("end loading", Happen::Hold(300_000)));
        if released {
            rig.at_step.push(("close", Happen::Quit));
        } else {
            rig.at(T0 + 1_100_000, Happen::Quit);
        }
        assert_eq!(run(&mut loaded, &mut rig).unwrap(), Leave::Back);
        assert_eq!(rig.count("open"), 0, "{released}");
        assert_eq!(rig.count("discard"), 0, "{released}");
        let last = if released {
            "reopen"
        } else {
            "end presentation"
        };
        assert_eq!(last_steps(&rig, 1), [last], "{released}");
        assert_eq!(loaded.attempt().number, 0);
        assert_tuning_open(&mut rig);
    }
}

#[test]
fn a_failure_during_a_deferral_ends_the_run() {
    for what in [Happen::Close, Happen::InputFails, Happen::AudioFails] {
        let dir = tempfile::tempdir().unwrap();
        let mut loaded = loaded(dir.path());
        let mut rig = Loader::new(&loaded);
        rig.at_step.push(("end loading", Happen::Hold(300_000)));
        rig.at(T0 + 1_100_000, what);
        let ran = run(&mut loaded, &mut rig);
        match what {
            Happen::Close => assert_eq!(ran.unwrap(), Leave::Quit),
            Happen::InputFails => assert_failed(&ran, true, "deferred"),
            _ => assert_failed(&ran, false, "deferred"),
        }
        let seen = if matches!(what, Happen::Close) {
            1_100_000
        } else {
            1_251_000
        };
        assert_eq!(rig.clock.now().0, T0 + seen, "{what:?}");
        assert_eq!(rig.count("open"), 0);
        assert_eq!(rig.count("reopen"), 1);
    }
}

#[test]
fn a_logic_refusal_after_a_loading_opening_returns_with_tuning() {
    let dir = tempfile::tempdir().unwrap();
    let mut loaded = loaded(dir.path());
    let mut rig = Loader::new(&loaded);
    rig.too_many_sources = true;
    let ran = run(&mut loaded, &mut rig);
    assert!(matches!(ran, Err(LiveError::Logic(_))), "{ran:?}");
    assert_eq!(rig.count("open"), 1);
    assert!(rig.reports.is_empty());
    assert_tuning_open(&mut rig);
}

#[test]
fn every_nonterminal_return_reopens_tuning() {
    let cases: Vec<(&str, Set)> = vec![
        (
            "quit in the wait",
            Box::new(|r| r.at(T0 + 500_000, Happen::Quit)),
        ),
        (
            "quit at O10",
            Box::new(|r| r.at_step.push(("ready", Happen::Quit))),
        ),
        ("refused at O5", Box::new(|r| r.refresh_refuses = true)),
        (
            "quit at the last look",
            Box::new(|r| r.at_step.push(("end loading", Happen::Quit))),
        ),
        (
            "quit while deferred",
            Box::new(|r| {
                r.at_step.push(("end loading", Happen::Hold(300_000)));
                r.at(T0 + 1_100_000, Happen::Quit);
            }),
        ),
        (
            "quit after the release",
            Box::new(|r| {
                r.at_step.push(("end loading", Happen::Hold(300_000)));
                r.at_step.push(("close", Happen::Quit));
            }),
        ),
        ("logic refusal", Box::new(|r| r.too_many_sources = true)),
    ];
    for (name, set) in cases {
        let dir = tempfile::tempdir().unwrap();
        let mut loaded = loaded(dir.path());
        let mut rig = Loader::new(&loaded);
        set(&mut rig);
        let ran = run(&mut loaded, &mut rig);
        match &ran {
            Ok(left) => assert_eq!(*left, Leave::Back, "{name}"),
            Err(e) => assert!(
                matches!(e, LiveError::Preparation(_) | LiveError::Logic(_)),
                "{name}: {e:?}"
            ),
        }
        assert_tuning_open(&mut rig);
    }
    for restore in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let mut loaded = if restore {
            practising(dir.path())
        } else {
            unfit(dir.path())
        };
        let mut rig = Loader::new(&loaded);
        rig.restore_refuses = restore;
        let ran = run(&mut loaded, &mut rig);
        assert!(
            matches!(ran, Err(LiveError::Preparation(_) | LiveError::Restore(_))),
            "{ran:?}"
        );
        assert_tuning_open(&mut rig);
    }
}

#[test]
fn standard_openings_keep_todays_tuning_rules() {
    let dir = tempfile::tempdir().unwrap();
    let mut loaded = loaded(dir.path());
    let mut rig = Loader::new(&loaded);
    rig.at_step.push(("end loading", Happen::Hold(300_000)));
    rig.at(T0 + 100_000, Happen::Ev(Ev::Tap(DISPLAY_UP)));
    assert_eq!(
        game::live::run_chart(&mut loaded, &mut rig).unwrap(),
        Leave::Back
    );
    assert_eq!(
        rig.steps(),
        [
            "screen",
            "before play",
            "presentation",
            "audio",
            "begin",
            "poll",
            "ready",
            "commit",
            "end loading",
            "deferred",
            "defer",
            "end loading",
            "open"
        ]
    );
    assert_eq!(rig.times("open"), [T0 + 300_000 + MS]);
    assert!(rig.closes.is_empty());
    assert_eq!(rig.model.discarded, 0);
}

#[test]
fn a_two_round_practice_loop_uses_loading_once() {
    let dir = tempfile::tempdir().unwrap();
    let mut loaded = practising(dir.path());
    let mut rig = Loader::new(&loaded);
    rig.quit_on_open = 2;
    assert_eq!(run(&mut loaded, &mut rig).unwrap(), Leave::Back);
    assert_eq!(rig.count("open"), 2);
    assert_eq!(rig.count("apply"), 1);
    assert_eq!(rig.count("refresh"), 1);
    assert_eq!(rig.count("revalidate"), 1);
    assert_eq!(rig.count("before play"), 1);
    assert_eq!(rig.count("presentation"), 1);
    assert_eq!(rig.count("restore"), 2);
    assert_eq!(rig.begun.len(), 2);
    let [one, two] = &rig.reports[..] else {
        panic!("{} rounds", rig.reports.len());
    };
    assert_eq!((one.attempt, two.attempt), (1, 2));
    assert_eq!(one.end, game::PlayEnd::Completed);
    assert!(rig.times("before play")[0] > rig.times("open")[0]);
    assert_eq!(rig.closes, [("revalidate", 1)]);
}

#[test]
fn an_adjustment_at_each_opening_step_reaches_the_record() {
    let dir = tempfile::tempdir().unwrap();
    let mut loaded = loaded(dir.path());
    let mut rig = Loader::new(&loaded);
    rig.quit_on_open = 0;
    for step in ["apply", "screen", "refresh", "audio", "ready"] {
        rig.at_step.push((step, Happen::Ev(Ev::Tap(DISPLAY_UP))));
    }
    rig.commands.push((T0 + 10 * SECOND, Command::Quit));
    assert_eq!(run(&mut loaded, &mut rig).unwrap(), Leave::Back);
    assert_eq!(applied_at(&rig), [T0 + SECOND, T0 + 2 * SECOND]);
    assert_eq!(display_of(&rig, 1), DISPLAY + 5_000);
    let [report] = &rig.reports[..] else {
        panic!("{} plays", rig.reports.len());
    };
    assert_eq!(report.end, game::PlayEnd::Completed);
    let record = report.record.as_ref().unwrap();
    assert_eq!(record.devices.display_offset, TimeUs(DISPLAY + 5_000));
    assert_eq!(loaded.settings().device.display_offset_us, DISPLAY + 5_000);
}
