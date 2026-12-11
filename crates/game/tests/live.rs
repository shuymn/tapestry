mod common;

use std::path::{Path, PathBuf};

use bms_model::{Chart, ChartBuilder, TimeSource, TimeUs, VirtualClock};
use common::{Built, Drew, MS, lane, tapestry_settings};
use eval::{ControlId, InputKind, JudgeEventKind, SourceId};
use game::{
    AbortCause, AudioControl, AudioQueue, AudioWaitError, Closing, Command, DataRoot,
    DeviceSettings, EntryId, InputWaitError, LiveError, Loaded, Notice, Opening, Parts, PlayEnd,
    PlayReport, Preparation, PreparationRefusal, RenderSide, ResultScreen, Rig, SessionConfig,
    Settings, ViewStatus,
};
use input::{
    Action, DeviceId, DeviceKind, InputAdapter, Packet, ScriptItem, ScriptedInput, SourceReader,
    SourceSet,
};
use replay::{BuildProvenance, ReceiveMethod};
use rules::Judgment;

const CLOCK_START: i64 = 7_300_000;
const OFFSET: i64 = 3_000;
const Z: ControlId = ControlId(0x2c);
const X: ControlId = ControlId(0x2d);

fn chart() -> Chart {
    ChartBuilder::new(150_000)
        .tap(lane(1), TimeUs(1_000 * MS))
        .tap(lane(1), TimeUs(1_500 * MS))
        .build()
        .unwrap()
}

fn loaded(dir: &Path) -> Loaded {
    loaded_with(dir, "tapestry")
}

fn write_user_preset(dir: &Path, preset: &rules::RulePreset) -> PathBuf {
    let presets = dir.join("presets");
    std::fs::create_dir_all(&presets).unwrap();
    let path = presets.join("mine.toml");
    std::fs::write(&path, game::preset_to_toml(preset)).unwrap();
    path
}

fn rewrite_preset(path: &Path, preset: &rules::RulePreset) {
    common::rewrite(path, &game::preset_to_toml(preset));
}

fn loaded_with(dir: &Path, preset: &str) -> Loaded {
    let root = DataRoot::new(dir.to_owned());
    let mut settings = tapestry_settings(&root);
    settings.player.preset = preset.to_owned();
    settings.device.input_offset_us = OFFSET;
    let chart_path = dir.join("play.chart");
    std::fs::write(&chart_path, b"built in code").unwrap();
    let parts = Parts {
        ingest: Box::new(Built(chart())),
        ..Parts::standard(&root, &settings.player)
    };
    let config = SessionConfig {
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
    };
    Loaded::load(root, settings, &chart_path, config, parts).unwrap()
}

fn key(at: i64, control: ControlId, value: i32) -> ScriptItem {
    ScriptItem {
        at: TimeUs(at),
        action: Action::Packet(Packet {
            device: DeviceId(4),
            control,
            value,
            background: false,
        }),
    }
}

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
#[error("the surface cannot be made again")]
struct SurfaceLost;

#[derive(Clone, Copy, Debug)]
enum CutoffEnd {
    CutOff,
    Lost,
    Waits,
}

#[derive(Clone, Debug)]
struct CutoffScript {
    attempt: usize,
    slices: usize,
    end: CutoffEnd,
    with: Option<FirstPoll>,
    parked: usize,
    asks: Vec<i64>,
}

impl CutoffScript {
    fn new(attempt: usize, slices: usize, end: CutoffEnd, with: Option<FirstPoll>) -> Self {
        Self {
            attempt,
            slices,
            end,
            with,
            parked: 0,
            asks: Vec::new(),
        }
    }
}

struct Fake {
    clock: VirtualClock,
    sources: SourceSet,
    script: ScriptedInput,
    commands: Vec<(i64, Command)>,
    quit_at: i64,
    origin: Option<TimeUs>,
    close_lag: i64,
    quit_in_prepare: bool,
    quitting: bool,
    screen_fails_at: i64,
    prepare_fails_from: usize,
    prepares: usize,
    origins: Vec<TimeUs>,
    sounds: Option<AudioQueue>,
    sealed: bool,
    tail_waits: usize,
    waits_since_seal: usize,
    in_close: Option<Command>,
    cancels: usize,
    shows: usize,
    audio: Option<game::AudioControl>,
    reports: Vec<PlayReport>,
    offset_changes: Vec<(i64, i64)>,
    pending_offset: Option<i64>,
    volume_changes: Vec<(i64, f32)>,
    measured: Vec<Vec<game::Advance>>,
    judged_at: Vec<Vec<(u64, i64, i64)>>,
    read_cost: i64,
    reads: std::cell::Cell<i64>,
    order: std::sync::Arc<std::sync::Mutex<Vec<&'static str>>>,
    open_fails: Option<InputWaitError>,
    close_fails: Option<InputWaitError>,
    input_fails_at: i64,
    input_fails_in_prepare: bool,
    quit_in_open: bool,
    quit_in_close: bool,
    failed: Option<InputWaitError>,
    opens: usize,
    at: Vec<(i64, Box<dyn FnOnce()>)>,
    shown_at: Vec<i64>,
    screens: Vec<(i64, ResultScreen)>,
    idle_to_deadline: bool,
    idle_waits: Vec<(i64, i64)>,
    sound_due_until: i64,
    view_shown_from: i64,
    menu: Vec<(i64, game::MenuCommand)>,
    pressed: std::sync::Arc<std::sync::Mutex<Vec<Command>>>,
    steps: Vec<&'static str>,
    arranged: Vec<u64>,
    attempts: Vec<game::Attempt>,
    preparations: Vec<Preparation>,
    begun: Vec<game::PrepKey>,
    readied: Vec<(u32, u64)>,
    screen: game::ScreenKey,
    stale: Vec<game::ScreenKey>,
    in_stale: Vec<FirstPoll>,
    prep_recovers: bool,
    pending_polls: usize,
    pending_left: usize,
    prep_polls: usize,
    poll_fails: bool,
    ready_fails: bool,
    output_failed: bool,
    audio_cancels: Option<FirstPoll>,
    prepare_waits: usize,
    side: Option<RenderSide>,
    phases: Vec<Vec<(i64, bool)>>,
    shown: Vec<Vec<(i64, usize, bool)>>,
    paired: Vec<(usize, bool)>,
    closed_phases: Vec<bool>,
    gated: bool,
    lifetime: bool,
    generation: u32,
    declared_close: Option<TimeUs>,
    abort_closes: Vec<(i64, Option<TimeUs>, bool)>,
    abort_close_fails: Option<InputWaitError>,
    end_feedbacks: usize,
    closing_taken: Vec<(i64, Command)>,
    output_fails_at: i64,
    disconnected_at: i64,
    prep_gate: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
    in_first_poll: Option<FirstPoll>,
    in_rebuild: Option<FirstPoll>,
    preps: Vec<i64>,
    poll_deadlines: Vec<(i64, i64)>,
    screen_at: Vec<i64>,
    withdrawn: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    withdraw_calls: usize,
    accepted: Vec<game::MenuCommand>,
    compared: usize,
    compared_order: std::sync::Arc<std::sync::Mutex<Vec<&'static str>>>,
    timing: Option<game::ResultTiming>,
    timing_until: i64,
    origin_delay: Option<i64>,
    result_order: Vec<(&'static str, i64)>,
    served: Vec<(game::MenuCommand, i64)>,
    turntable: Vec<(&'static str, i64)>,
    prepare_cost: i64,
    falls_back_in_prepare: bool,
    settle_cost: i64,
    pinned_timing: Option<Option<game::ResultTiming>>,
    menu_pressed: std::sync::Arc<std::sync::Mutex<Vec<game::MenuCommand>>>,
    readies: u32,
    closings: Vec<(usize, Option<TimeUs>)>,
    cutoff: Option<CutoffScript>,
    outro_reuse: bool,
    outro_reveal_at: i64,
    outro_armed: Vec<i64>,
    answered: Option<u64>,
    poll_fails_on: usize,
}

#[derive(Clone, Copy, Debug)]
enum FirstPoll {
    Command(Command),
    Menu(game::MenuCommand),
    Close,
    ScreenFails,
    InputFails,
    AudioFails,
}

impl Fake {
    fn happen(&mut self, what: FirstPoll) {
        match what {
            FirstPoll::Command(c) => self.commands.push((i64::MIN, c)),
            FirstPoll::Menu(c) => self.menu.push((i64::MIN, c)),
            FirstPoll::Close => self.quitting = true,
            FirstPoll::ScreenFails => self.screen_fails_at = self.clock.now().0,
            FirstPoll::InputFails => self.failed = Some(InputWaitError::Gone),
            FirstPoll::AudioFails => self.output_failed = true,
        }
    }
}

#[derive(Default)]
struct FakePrep {
    withdrawn: Option<std::sync::Arc<std::sync::atomic::AtomicUsize>>,
    polls: usize,
    ready: bool,
}

impl Drop for FakePrep {
    fn drop(&mut self) {
        if let Some(w) = &self.withdrawn
            && !self.ready
        {
            w.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }
    }
}

impl Fake {
    fn prepare_ended(&mut self) -> Result<Preparation, SurfaceLost> {
        for _ in 0..self.prepare_waits {
            self.wait();
            let now = self.clock.now().0;
            let quit = self
                .commands
                .iter()
                .any(|&(at, c)| at <= now && c == Command::Quit);
            if self.quitting() || quit {
                return Ok(Preparation::Cancelled);
            }
        }
        if self.preparations.is_empty() {
            Ok(Preparation::Ready)
        } else {
            Ok(self.preparations.remove(0))
        }
    }

    fn new(items: Vec<ScriptItem>, commands: &[(i64, Command)], quit_at: i64) -> Self {
        let mut items = items;
        items.push(ScriptItem {
            at: TimeUs(i64::MIN),
            action: Action::Connect(DeviceId(4), DeviceKind::Keyboard),
        });
        let mut sources = SourceSet::new(common::sources()).unwrap();
        let mut script = ScriptedInput::new(items);
        script.poll(TimeUs(CLOCK_START), &mut sources);
        Self {
            clock: VirtualClock::new(TimeUs(CLOCK_START)),
            sources,
            script,
            commands: commands.to_vec(),
            quit_at,
            origin: None,
            close_lag: 0,
            quit_in_prepare: false,
            quitting: false,
            screen_fails_at: i64::MAX,
            prepare_fails_from: usize::MAX,
            prepares: 0,
            origins: Vec::new(),
            sounds: None,
            sealed: false,
            tail_waits: 0,
            waits_since_seal: 0,
            in_close: None,
            cancels: 0,
            shows: 0,
            audio: None,
            reports: Vec::new(),
            offset_changes: Vec::new(),
            pending_offset: None,
            volume_changes: Vec::new(),
            measured: Vec::new(),
            judged_at: Vec::new(),
            read_cost: 0,
            reads: std::cell::Cell::new(0),
            order: std::sync::Arc::default(),
            open_fails: None,
            close_fails: None,
            input_fails_at: i64::MAX,
            input_fails_in_prepare: false,
            quit_in_open: false,
            quit_in_close: false,
            failed: None,
            opens: 0,
            at: Vec::new(),
            shown_at: Vec::new(),
            screens: Vec::new(),
            idle_to_deadline: false,
            idle_waits: Vec::new(),
            sound_due_until: 0,
            view_shown_from: i64::MIN,
            menu: Vec::new(),
            pressed: std::sync::Arc::default(),
            steps: Vec::new(),
            arranged: Vec::new(),
            attempts: Vec::new(),
            preparations: Vec::new(),
            begun: Vec::new(),
            readied: Vec::new(),
            screen: game::ScreenKey::default(),
            stale: Vec::new(),
            in_stale: Vec::new(),
            prep_recovers: false,
            pending_polls: 0,
            pending_left: 0,
            prep_polls: 0,
            poll_fails: false,
            ready_fails: false,
            output_failed: false,
            audio_cancels: None,
            prepare_waits: 0,
            side: None,
            phases: Vec::new(),
            shown: Vec::new(),
            paired: Vec::new(),
            closed_phases: Vec::new(),
            gated: false,
            lifetime: false,
            generation: 0,
            declared_close: None,
            abort_closes: Vec::new(),
            abort_close_fails: None,
            end_feedbacks: 0,
            closing_taken: Vec::new(),
            output_fails_at: i64::MAX,
            disconnected_at: i64::MAX,
            prep_gate: None,
            in_first_poll: None,
            in_rebuild: None,
            poll_deadlines: Vec::new(),
            screen_at: Vec::new(),
            preps: Vec::new(),
            withdrawn: std::sync::Arc::default(),
            withdraw_calls: 0,
            accepted: Vec::new(),
            compared: 0,
            compared_order: std::sync::Arc::default(),
            timing: None,
            timing_until: i64::MAX,
            origin_delay: None,
            result_order: Vec::new(),
            served: Vec::new(),
            turntable: Vec::new(),
            prepare_cost: 0,
            falls_back_in_prepare: false,
            settle_cost: 0,
            pinned_timing: None,
            menu_pressed: std::sync::Arc::default(),
            readies: 0,
            closings: Vec::new(),
            cutoff: None,
            outro_reuse: true,
            outro_reveal_at: i64::MIN,
            outro_armed: Vec::new(),
            answered: None,
            poll_fails_on: 0,
        }
    }

    fn drain_sounds(&mut self) {
        if let Some(s) = &mut self.sounds {
            while s.commands().pop().is_ok() {}
        }
    }
}

impl Rig for Fake {
    type Reader = SourceReader;
    type ScreenError = SurfaceLost;
    type ResultPrep = FakePrep;

    fn now(&self) -> TimeUs {
        self.reads.set(self.reads.get() + self.read_cost);
        TimeUs(self.clock.now().0 + self.reads.get())
    }

    fn wait(&mut self) {
        self.reads.set(0);
        self.clock.advance(TimeUs(MS));
        assert!(
            self.clock.now().0 < CLOCK_START + 60_000_000,
            "the run did not end within a minute of its clock"
        );
        if self.sealed {
            self.waits_since_seal += 1;
        }
        if self.input_failure().is_none() {
            self.script.poll(self.clock.now(), &mut self.sources);
        }
        self.drain_sounds();
        let now = self.clock.now().0;
        while let Some(i) = self.offset_changes.iter().position(|&(at, _)| at <= now) {
            self.pending_offset = Some(self.offset_changes.remove(i).1);
        }
        while let Some(i) = self.at.iter().position(|(at, _)| *at <= now) {
            (self.at.remove(i).1)();
        }
    }

    fn idle_wait(&mut self, deadline: TimeUs) {
        let now = self.clock.now().0;
        self.idle_waits.push((now, deadline.0));
        if !self.idle_to_deadline {
            self.wait();
            return;
        }
        let next = self.at.iter().map(|(at, _)| *at).min().unwrap_or(i64::MAX);
        let to = deadline.0.min(next).max(now + 1);
        self.clock.advance(TimeUs(to - now - 1));
        self.reads.set(0);
        self.clock.advance(TimeUs(1));
        let now = self.clock.now().0;
        while let Some(i) = self.at.iter().position(|(at, _)| *at <= now) {
            (self.at.remove(i).1)();
        }
    }

    fn result_sound_due(&self) -> bool {
        self.clock.now().0 < self.sound_due_until
    }

    fn result_view_shown(&self) -> bool {
        self.clock.now().0 >= self.view_shown_from
    }

    fn take(&mut self) -> Option<Command> {
        if let Some(c) = self.pressed.lock().unwrap().pop() {
            return Some(c);
        }
        let now = self.clock.now().0;
        let i = self.commands.iter().position(|&(at, _)| at <= now)?;
        Some(self.commands.remove(i).1)
    }

    fn take_menu(&mut self) -> Option<game::MenuCommand> {
        let pressed = self.menu_pressed.lock().unwrap().pop();
        if pressed.is_some() {
            return pressed;
        }
        let now = self.clock.now().0;
        if let Some(i) = self.menu.iter().position(|&(at, _)| at <= now) {
            return Some(self.menu.remove(i).1);
        }
        match self.take()? {
            Command::Retry => Some(game::MenuCommand::Retry),
            Command::Quit => Some(game::MenuCommand::Back),
            Command::Suspend => None,
        }
    }

    fn quitting(&self) -> bool {
        self.quitting || self.clock.now().0 >= self.quit_at
    }

    fn withdraw_result(&mut self, _by: Option<game::MenuCommand>) {
        self.withdraw_calls += 1;
    }

    fn accept_leaving(&mut self, cmd: game::MenuCommand) {
        self.accepted.push(cmd);
        self.result_order.push(("accept", self.clock.now().0));
        self.clock.advance(TimeUs(self.settle_cost));
    }

    fn result_timing(&self) -> Option<game::ResultTiming> {
        self.timing
            .filter(|_| self.clock.now().0 < self.timing_until)
    }

    fn result_origin(&self) -> Option<TimeUs> {
        let shown = *self.shown_at.last()?;
        self.origin_delay.map(|d| TimeUs(shown + d))
    }

    fn begin_outro(&mut self, at: TimeUs, gate: Option<TimeUs>) -> game::Outro {
        assert_eq!(at, self.now(), "the outro starts as it is accepted");
        let timing = self.pinned_timing.unwrap_or_else(|| self.result_timing());
        let outro = game::gated(timing, at, gate);
        let step = match outro {
            game::Outro::Gated => "gated",
            game::Outro::Begun(_) => "outro",
        };
        self.result_order.push((step, at.0));
        outro
    }

    fn serve_leaving(&mut self, cmd: game::MenuCommand) {
        self.served.push((cmd, self.clock.now().0));
    }

    fn play_state_began(&mut self) {
        self.turntable.push(("began", self.clock.now().0));
    }

    fn turntable_paused(&mut self) {
        self.turntable.push(("paused", self.clock.now().0));
    }

    fn result_compared(&mut self, _report: &PlayReport, _screen: &ResultScreen) {
        self.compared += 1;
        self.compared_order.lock().unwrap().push("result_compared");
    }

    fn prepare_screen(&mut self) -> Result<(), SurfaceLost> {
        self.steps.push("screen");
        self.screen_at.push(self.clock.now().0);
        self.prepares += 1;
        if self.shows > 0 {
            self.clock.advance(TimeUs(self.prepare_cost));
            if self.falls_back_in_prepare {
                self.timing_until = self.timing_until.min(self.clock.now().0);
            }
        }
        if !self.preps.is_empty()
            && let Some(what) = self.in_rebuild.take()
        {
            self.happen(what);
        }
        if self.quit_in_prepare {
            self.quitting = true;
        }
        if self.input_fails_in_prepare {
            self.failed = Some(InputWaitError::Gone);
        }
        if self.prepares >= self.prepare_fails_from {
            return Err(SurfaceLost);
        }
        if self.clock.now().0 >= self.screen_fails_at {
            self.screen_fails_at = i64::MAX;
        }
        Ok(())
    }

    fn prepare_audio(&mut self) -> Result<game::AudioReadiness, AudioWaitError> {
        self.steps.push("audio");
        if let Some(what) = self.audio_cancels {
            self.happen(what);
            return Ok(game::AudioReadiness::Cancelled);
        }
        self.audio.as_mut().map_or(Ok(()), AudioControl::ready)?;
        Ok(game::AudioReadiness::Ready)
    }

    fn arranged(&mut self, loaded: &Loaded) -> Result<(), SurfaceLost> {
        self.steps.push("arranged");
        self.arranged.push(loaded.seed());
        Ok(())
    }

    fn begin_preparation(&mut self, loaded: &Loaded, key: game::PrepKey) -> game::PrepHandle {
        self.steps.push("attempt");
        self.attempts.push(loaded.attempt());
        self.begun.push(key.clone());
        self.pending_left = self.pending_polls;
        if self.prep_recovers && self.screen_failed() {
            self.screen_fails_at = i64::MAX;
        }
        game::PrepHandle::new(key, self.begun.len() as u64)
    }

    fn poll_preparation(
        &mut self,
        handle: &mut game::PrepHandle,
        _deadline: std::time::Instant,
    ) -> Result<game::PrepPoll<Preparation>, SurfaceLost> {
        self.prep_polls += 1;
        if self.poll_fails {
            return Err(SurfaceLost);
        }
        if self.pending_left > 0 {
            self.pending_left -= 1;
            return Ok(game::PrepPoll::Pending);
        }
        if self.answered == Some(handle.ticket()) {
            return Err(SurfaceLost);
        }
        if self.poll_fails_on == self.prep_polls {
            return Err(SurfaceLost);
        }
        let done = self.prepare_ended()?;
        if done == Preparation::Ready {
            handle.staged_with(self.screen);
            self.answered = Some(handle.ticket());
        }
        Ok(game::PrepPoll::Done(done))
    }

    fn ready_attempt(
        &mut self,
        number: u32,
        handle: &game::PrepHandle,
    ) -> Result<game::Readiness<SurfaceLost>, SurfaceLost> {
        self.steps.push("ready");
        self.readied.push((number, handle.ticket()));
        if self.ready_fails {
            return Err(SurfaceLost);
        }
        if self.stale.is_empty() {
            return Ok(game::Readiness::Ready);
        }
        self.screen = self.stale.remove(0);
        for what in std::mem::take(&mut self.in_stale) {
            self.happen(what);
        }
        Ok(game::Readiness::Stale(game::Stale {
            screen: self.screen,
            lost: SurfaceLost,
        }))
    }

    fn commit_attempt(&mut self) -> Result<(), SurfaceLost> {
        self.steps.push("commit");
        Ok(())
    }

    fn discard_attempt(&mut self) {
        self.steps.push("discard");
    }

    fn retry_outro_began(&mut self, end: TimeUs) {
        self.steps.push("outro armed");
        self.outro_armed.push(end.0);
    }

    fn outro_reuse(&mut self, _loaded: &Loaded) -> bool {
        self.steps.push("outro gate");
        self.outro_reuse
    }

    fn begin_outro_preparation(&mut self, loaded: &Loaded, key: game::PrepKey) -> game::PrepHandle {
        self.steps.push("outro attempt");
        self.begin_preparation(loaded, key)
    }

    fn outro_step(&mut self) -> game::OutroReveal {
        self.steps.push("outro step");
        if self.outro_reveal_at == i64::MAX {
            game::OutroReveal::Refused(PreparationRefusal {
                location: None,
                reason: "refused before its reveal".to_owned(),
            })
        } else if self.clock.now().0 >= self.outro_reveal_at {
            game::OutroReveal::Revealed
        } else {
            game::OutroReveal::Pending
        }
    }

    fn outro_withdrawn(&mut self) {
        self.steps.push("outro withdrawn");
    }

    fn outro_refused(&mut self) {
        self.steps.push("outro refused");
        self.outro_reveal_at = i64::MAX;
    }

    fn end_loading(&mut self) -> Result<(), SurfaceLost> {
        self.steps.push("end loading");
        Ok(())
    }

    fn cutoff(&mut self) -> Result<game::Cutoff, SurfaceLost> {
        let attempt = self.steps.iter().filter(|&&s| s == "commit").count();
        let now = self.clock.now().0;
        let Some(script) = self.cutoff.as_mut().filter(|c| c.attempt == attempt) else {
            return Ok(game::Cutoff::CutOff);
        };
        script.asks.push(now);
        let answer = if script.parked < script.slices {
            Ok(game::Cutoff::Waiting)
        } else {
            match script.end {
                CutoffEnd::CutOff => Ok(game::Cutoff::CutOff),
                CutoffEnd::Lost => Err(SurfaceLost),
                CutoffEnd::Waits => Ok(game::Cutoff::Waiting),
            }
        };
        self.steps.push("cutoff");
        answer
    }

    fn cutoff_park(&mut self) {
        let script = self.cutoff.as_ref().expect("a park with no cutoff asked");
        assert!(
            self.clock.now().0 < script.asks[0] + 1_000_000,
            "the cutoff's wait did not leave: {:?}",
            self.steps
        );
        for _ in 0..10 {
            self.wait();
        }
        let script = self.cutoff.as_mut().expect("a park with no cutoff asked");
        script.parked += 1;
        if script.parked != script.slices {
            return;
        }
        let (end, with) = (script.end, script.with);
        if matches!(end, CutoffEnd::Lost) {
            self.happen(FirstPoll::ScreenFails);
        }
        if let Some(what) = with {
            self.happen(what);
        }
    }

    fn open(&mut self, lead_in: TimeUs) -> Result<Opening<SourceReader>, InputWaitError> {
        self.steps.push("open");
        self.opens += 1;
        if let Some(e) = self.input_failure().or(self.open_fails) {
            self.failed = Some(e);
            return Err(e);
        }
        if self.quit_in_open {
            self.quitting = true;
        }
        let now = self.clock.now();
        let origin = TimeUs(now.0 + lead_in.0);
        let recorded = DeviceSettings::default().keyboard.recorded();
        let devices: Vec<_> = self.sources.devices().map(|(d, _)| d).collect();
        for d in devices {
            self.sources.set_recorded(d, recorded.clone());
        }
        self.sources.gate_mut().reset();
        let start = self.sources.open_play(now, origin);
        self.origins.push(origin);
        Ok(Opening {
            origin,
            start,
            readers: self.sources.take_readers(),
            kinds: self.sources.participants().map(|(_, k)| k).collect(),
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
        if self.sources.holding() {
            self.steps.push("deferred");
            return Ok(None);
        }
        self.generation = generation;
        self.open(lead_in).map(Some)
    }

    fn defer(&mut self) {
        self.steps.push(if self.lifetime {
            "resume loading"
        } else {
            "wait in preparing"
        });
    }

    fn holding(&self) -> bool {
        self.sources.holding()
    }

    fn candidate(&self) -> input::GateState {
        input::GateState {
            generation: self.generation,
            phase: input::GatePhase::Committed,
        }
    }

    fn start(&mut self, origin: TimeUs, sounds: AudioQueue, screen: RenderSide) {
        self.origin = Some(origin);
        self.side = Some(screen);
        self.phases.push(Vec::new());
        self.shown.push(Vec::new());
        self.sounds = Some(sounds);
        self.sealed = false;
        self.waits_since_seal = 0;
    }

    fn ready_began(&mut self) {
        self.readies += 1;
    }

    fn closing_began(&mut self, _at: TimeUs) {
        let closing = self.side.as_mut().and_then(|s| s.view().closing);
        self.closings.push((self.cancels, closing));
    }

    fn focus_lost(&self) -> bool {
        self.sources.gate().is_tripped()
    }

    fn connected(&self) -> bool {
        self.clock.now().0 < self.disconnected_at
    }

    fn audio_failure(&self) -> Option<audio::OutputError> {
        (self.output_failed || self.clock.now().0 >= self.output_fails_at)
            .then_some(audio::OutputError::DeviceLost)
    }

    fn declared_close(&self) -> Option<TimeUs> {
        self.declared_close
    }

    fn take_closing(&mut self) -> Option<Command> {
        let c = self.take()?;
        self.closing_taken.push((self.clock.now().0, c));
        Some(c)
    }

    fn abort_close(&mut self) -> Result<Closing, InputWaitError> {
        let (closing, playing) = self
            .side
            .as_mut()
            .map_or((None, false), |s| (s.view().closing, s.view().playing));
        self.abort_closes
            .push((self.clock.now().0, closing, playing));
        if let Some(e) = self.abort_close_fails {
            if let Some(c) = self.in_close.take() {
                self.commands.push((i64::MIN, c));
            }
            self.failed = Some(e);
            return Err(e);
        }
        self.close()
    }

    fn end_feedback(&mut self) -> Result<(), InputWaitError> {
        self.end_feedbacks += 1;
        Ok(())
    }

    fn screen_failed(&self) -> bool {
        self.clock.now().0 >= self.screen_fails_at
    }

    fn cancel_audio(&mut self) {
        self.cancels += 1;
        self.drain_sounds();
    }

    fn seal_audio(&mut self) {
        self.sealed = true;
    }

    fn ring_out(&mut self, _fade_at: TimeUs, _end_at: TimeUs) {
        panic!("this rig plays no practice round");
    }

    fn audio_done(&self) -> bool {
        self.sealed && self.waits_since_seal >= self.tail_waits
    }

    fn close(&mut self) -> Result<Closing, InputWaitError> {
        if let Some(side) = &mut self.side {
            self.closed_phases.push(side.view().playing);
        }
        if let Some(c) = self.in_close.take() {
            self.commands.push((i64::MIN, c));
        }
        if self.quit_in_close {
            self.quitting = true;
        }
        let gone = self.close_fails.filter(|&e| e == InputWaitError::Gone);
        if let Some(e) = self.input_failure().or(gone) {
            self.failed = Some(e);
            return Err(e);
        }
        let lag = TimeUs(self.clock.now().0 + self.close_lag);
        self.script.poll(lag, &mut self.sources);
        if let Some(e) = self.close_fails {
            self.failed = Some(e);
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
            .or((self.clock.now().0 >= self.input_fails_at).then_some(InputWaitError::Gone))
    }

    fn ended(&mut self, report: &PlayReport) {
        self.order.lock().unwrap().push("ended");
        self.reports.push(report.clone());
    }

    fn play_over(&mut self) {
        self.order.lock().unwrap().push("play over");
    }

    fn stepped(&mut self, _aborted: bool) {
        if let (Some(side), Some(origin), Some(phases)) =
            (&mut self.side, self.origin, self.phases.last_mut())
        {
            let at = self.clock.now().0 - origin.0;
            let view = side.view();
            phases.push((at, view.playing));
            if let Some(shown) = self.shown.last_mut() {
                shown.push((at, view.displayed.0, view.closing.is_some()));
            }
        }
    }

    fn measured(
        &mut self,
        advance: &game::Advance,
        events: &[eval::JudgeEvent],
        delivered: TimeUs,
    ) {
        if self.measured.len() < self.origins.len() {
            self.measured.push(Vec::new());
            self.judged_at.push(Vec::new());
        }
        self.measured.last_mut().unwrap().push(*advance);
        if let Some(side) = &mut self.side {
            let view = side.view();
            self.paired.push((
                view.displayed.0,
                view.gauges.get(1).is_some_and(|g| g.failed_at.is_some()),
            ));
        }
        for e in events {
            if let (JudgeEventKind::Judged { .. }, Some(o)) = (e.kind, e.origin) {
                self.judged_at
                    .last_mut()
                    .unwrap()
                    .push((e.seq, o.0, delivered.0));
            }
        }
    }

    fn begin_result(&mut self, _report: &PlayReport, _screen: &ResultScreen) -> FakePrep {
        self.preps.push(self.clock.now().0);
        self.menu_pressed.lock().unwrap().clear();
        FakePrep {
            withdrawn: Some(std::sync::Arc::clone(&self.withdrawn)),
            polls: 0,
            ready: false,
        }
    }

    fn poll_result(&mut self, prep: &mut FakePrep, deadline: TimeUs) -> game::Polled {
        prep.polls += 1;
        self.poll_deadlines.push((self.clock.now().0, deadline.0));
        if prep.polls == 1
            && let Some(what) = self.in_first_poll.take()
        {
            self.happen(what);
        }
        let held = self
            .prep_gate
            .as_ref()
            .is_some_and(|g| !g.load(std::sync::atomic::Ordering::SeqCst));
        if held {
            self.wait();
            return game::Polled::Pending;
        }
        prep.ready = true;
        game::Polled::Ready
    }

    fn show_end(&mut self, _report: &PlayReport, screen: &ResultScreen) {
        self.shows += 1;
        self.shown_at.push(self.clock.now().0);
        self.screens.push((self.clock.now().0, screen.clone()));
    }

    fn before_play(&mut self, settings: &mut Settings) {
        self.steps.push("before play");
        if let Some(o) = self.pending_offset.take() {
            settings.device.input_offset_us = o;
        }
        let now = self.clock.now().0;
        while let Some(i) = self.volume_changes.iter().position(|&(at, _)| at <= now) {
            settings.device.key_volume = self.volume_changes.remove(i).1;
        }
    }
}

fn judged(report: &PlayReport) -> Vec<(usize, Judgment, Option<i64>)> {
    report
        .live
        .iter()
        .filter_map(|e| match e.kind {
            JudgeEventKind::Judged {
                note,
                judgment,
                deviation,
                ..
            } => Some((note, judgment, deviation.map(|d| d.0))),
            _ => None,
        })
        .collect()
}

fn received(report: &PlayReport) -> Vec<(i64, u32, i32)> {
    report
        .record
        .as_ref()
        .unwrap()
        .events
        .iter()
        .map(|e| match e.kind {
            InputKind::Control { control, value } => (e.received.0, control.0, value),
            InputKind::Disconnected => (e.received.0, 0, -1),
        })
        .collect()
}

#[test]
fn two_plays_at_nonzero_origins_with_an_input_offset() {
    let dir = tempfile::tempdir().unwrap();
    let mut loaded = loaded(dir.path());
    let items = vec![
        key(9_303_000, Z, 1),
        key(9_353_000, Z, 0),
        key(11_503_000, Z, 1),
        key(11_553_000, Z, 0),
        key(12_003_000, Z, 1),
        key(12_053_000, Z, 0),
    ];
    let mut rig = Fake::new(items, &[(9_500_000, Command::Retry)], 13_500_000);
    game::live::run_chart(&mut loaded, &mut rig).unwrap();

    assert_eq!(rig.origins, [TimeUs(8_300_000), TimeUs(10_500_000)]);
    let [one, two] = &rig.reports[..] else {
        panic!("{} plays", rig.reports.len());
    };
    assert_eq!(one.end, PlayEnd::Aborted(AbortCause::Retry));
    assert_eq!(two.end, PlayEnd::Completed);
    for r in [one, two] {
        assert_eq!(
            r.record.as_ref().unwrap().start.opened_at,
            TimeUs(-1_000_000)
        );
    }
    assert_eq!(received(one), [(1_003_000, Z.0, 1), (1_053_000, Z.0, 0)]);
    assert_eq!(judged(one), [(0, Judgment::Perfect, Some(0))]);
    assert_eq!(
        received(two),
        [
            (1_003_000, Z.0, 1),
            (1_053_000, Z.0, 0),
            (1_503_000, Z.0, 1),
            (1_553_000, Z.0, 0)
        ]
    );
    assert_eq!(
        judged(two),
        [
            (0, Judgment::Perfect, Some(0)),
            (1, Judgment::Perfect, Some(0))
        ]
    );
}

#[test]
fn each_retry_arranges_before_its_preparation() {
    use chart_transform::{ChartTransform as _, LaneOption};
    let dir = tempfile::tempdir().unwrap();
    let root = DataRoot::new(dir.path().to_owned());
    let mut settings = tapestry_settings(&root);
    settings.player.lane_option = game::LaneOptionSetting::Random;
    let chart_path = dir.path().join("play.chart");
    std::fs::write(&chart_path, b"built in code").unwrap();
    let parts = Parts {
        ingest: Box::new(Built(chart())),
        seeds: Box::new(game::FixedSeeds::new(100)),
        ..Parts::standard(&root, &settings.player)
    };
    let config = SessionConfig {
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
    };
    let mut loaded = Loaded::load(root, settings, &chart_path, config, parts).unwrap();
    let retries = [(9_500_000, Command::Retry), (11_000_000, Command::Retry)];
    let mut rig = Fake::new(Vec::new(), &retries, 20_000_000);
    game::live::run_chart(&mut loaded, &mut rig).unwrap();
    let seeds: Vec<u64> = rig
        .reports
        .iter()
        .map(|r| r.record.as_ref().unwrap().chart.random_seed)
        .collect();
    assert_eq!(seeds, [11, 100, 101]);
    let lanes = |seed| LaneOption::Random.apply(chart(), seed).lanes;
    let changed: Vec<u64> = seeds
        .windows(2)
        .filter(|w| lanes(w[0]) != lanes(w[1]))
        .map(|w| w[1])
        .collect();
    assert!(!changed.is_empty());
    assert_eq!(rig.arranged, changed);
    let mut steps = rig
        .steps
        .iter()
        .filter(|s| matches!(**s, "arranged" | "attempt"));
    assert_eq!(steps.next(), Some(&"attempt"));
    for _ in &changed {
        assert_eq!(steps.next(), Some(&"arranged"), "{:?}", rig.steps);
        assert_eq!(steps.next(), Some(&"attempt"), "{:?}", rig.steps);
    }
}

#[test]
fn retry_with_a_key_held_down() {
    let dir = tempfile::tempdir().unwrap();
    let mut loaded = loaded(dir.path());
    let items = vec![
        key(9_303_000, Z, 1),
        key(9_600_000, Z, 0),
        key(11_503_000, Z, 1),
        key(11_553_000, Z, 0),
    ];
    let mut rig = Fake::new(items, &[(9_500_000, Command::Retry)], 13_500_000);
    game::live::run_chart(&mut loaded, &mut rig).unwrap();

    let two = &rig.reports[1];
    let rec = two.record.as_ref().unwrap();
    assert_eq!(rec.start.held, [(SourceId(0), Z, 1)]);
    assert_eq!(received(two)[0], (-900_000, Z.0, 0));
    assert_eq!(
        judged(two),
        [(0, Judgment::Perfect, Some(0)), (1, Judgment::Poor, None)]
    );
    assert!(
        two.live
            .iter()
            .all(|e| !matches!(e.kind, JudgeEventKind::EmptyPoor { .. }))
    );
}

#[test]
fn abort_and_close_drain_late_input_into_the_record() {
    let dir = tempfile::tempdir().unwrap();
    let mut loaded = loaded(dir.path());
    let items = vec![
        key(9_303_000, Z, 1),
        key(9_353_000, Z, 0),
        key(9_502_000, X, 1),
    ];
    let mut rig = Fake::new(items, &[(9_500_000, Command::Retry)], 9_500_000);
    rig.close_lag = 5 * MS;
    game::live::run_chart(&mut loaded, &mut rig).unwrap();

    let one = &rig.reports[0];
    assert_eq!(one.end, PlayEnd::Aborted(AbortCause::Quit));
    assert_eq!(
        received(one),
        [
            (1_003_000, Z.0, 1),
            (1_053_000, Z.0, 0),
            (1_202_000, X.0, 1)
        ]
    );
    let rec = one.record.as_ref().unwrap();
    assert!(rec.status.finalized < TimeUs(1_202_000));
    assert_eq!(judged(one), [(0, Judgment::Perfect, Some(0))]);
}

#[test]
fn a_close_during_startup_quits_before_recording() {
    let dir = tempfile::tempdir().unwrap();
    let mut loaded = loaded(dir.path());
    let mut rig = Fake::new(vec![key(9_303_000, Z, 1)], &[], i64::MAX);
    rig.quit_in_prepare = true;
    game::live::run_chart(&mut loaded, &mut rig).unwrap();
    assert_eq!(rig.prepares, 1);
    assert!(rig.origins.is_empty());
    assert!(rig.reports.is_empty());
    assert!(!dir.path().join("records").exists());
}

#[test]
fn a_screen_failure_ends_the_play_and_a_failed_recovery_the_run() {
    let dir = tempfile::tempdir().unwrap();
    let mut loaded = loaded(dir.path());
    let items = vec![key(9_303_000, Z, 1), key(9_353_000, Z, 0)];
    let mut rig = Fake::new(items, &[(9_600_000, Command::Retry)], i64::MAX);
    rig.screen_fails_at = 9_400_000;
    rig.prepare_fails_from = 2;
    let ran = game::live::run_chart(&mut loaded, &mut rig);
    assert!(
        matches!(&ran, Err(LiveError::Screen(SurfaceLost))),
        "{ran:?}"
    );
    let [one] = &rig.reports[..] else {
        panic!("{} plays", rig.reports.len());
    };
    assert_eq!(one.end, PlayEnd::Aborted(AbortCause::ScreenFailed));
    assert!(matches!(one.saved, Some(Ok(_))));
    assert_eq!(judged(one), [(0, Judgment::Perfect, Some(0))]);
}

fn incomplete(report: &PlayReport) -> replay::Incomplete {
    report.record.as_ref().unwrap().status.incomplete
}

#[test]
fn a_suspend_with_a_quit_in_one_step_marks_the_record() {
    let dir = tempfile::tempdir().unwrap();
    let mut loaded = loaded(dir.path());
    let items = vec![key(9_303_000, Z, 1), key(9_353_000, Z, 0)];
    let mut rig = Fake::new(items, &[(9_500_000, Command::Suspend)], 9_500_000);
    game::live::run_chart(&mut loaded, &mut rig).unwrap();
    let [one] = &rig.reports[..] else {
        panic!("{} plays", rig.reports.len());
    };
    assert_eq!(one.end, PlayEnd::Aborted(AbortCause::Quit));
    assert_eq!(judged(one), [(0, Judgment::Perfect, Some(0))]);
    assert!(incomplete(one).suspend);
}

#[test]
fn a_suspend_during_the_close_marks_the_record() {
    let dir = tempfile::tempdir().unwrap();
    let mut loaded = loaded(dir.path());
    let items = vec![key(9_303_000, Z, 1), key(9_353_000, Z, 0)];
    let mut rig = Fake::new(items, &[], 9_500_000);
    rig.in_close = Some(Command::Suspend);
    game::live::run_chart(&mut loaded, &mut rig).unwrap();
    let one = &rig.reports[0];
    assert_eq!(one.end, PlayEnd::Aborted(AbortCause::Quit));
    assert!(incomplete(one).suspend);
}

#[test]
fn a_screen_failure_in_the_tail_cuts_it_and_a_failed_rebuild_ends_the_run() {
    let dir = tempfile::tempdir().unwrap();
    let mut loaded = loaded(dir.path());
    let items = vec![key(9_303_000, Z, 1), key(9_353_000, Z, 0)];
    let mut rig = Fake::new(items, &[], i64::MAX);
    rig.tail_waits = 200;
    rig.screen_fails_at = 10_100_000;
    rig.prepare_fails_from = 2;
    let ran = game::live::run_chart(&mut loaded, &mut rig);
    assert!(matches!(ran, Err(LiveError::Screen(_))), "{ran:?}");
    let [one] = &rig.reports[..] else {
        panic!("{} plays", rig.reports.len());
    };
    assert_eq!(one.end, PlayEnd::Completed);
    assert_eq!(one.tail_cut, Some(AbortCause::ScreenFailed));
    assert_eq!(
        one.record.as_ref().unwrap().status.end,
        replay::EndStatus::PlayedToEnd
    );
    assert_eq!(rig.prepares, 2);
}

#[test]
fn a_screen_failure_on_the_end_screen_is_rebuilt_and_shown_again() {
    let dir = tempfile::tempdir().unwrap();
    let mut loaded = loaded(dir.path());
    let items = vec![key(9_303_000, Z, 1), key(9_353_000, Z, 0)];
    let mut rig = Fake::new(items, &[], 15_600_000);
    rig.screen_fails_at = 15_400_000;
    game::live::run_chart(&mut loaded, &mut rig).unwrap();
    assert_eq!(rig.reports[0].end, PlayEnd::Completed);
    assert_eq!(rig.reports[0].tail_cut, None);
    assert_eq!((rig.prepares, rig.shows), (2, 2));
}

#[test]
fn each_report_carries_the_preset_its_play_used() {
    let dir = tempfile::tempdir().unwrap();
    let path = write_user_preset(dir.path(), &rules::tapestry());
    let mut loaded = loaded_with(dir.path(), "mine");
    let mut renamed = rules::tapestry();
    for g in &mut renamed.gauges {
        g.id = format!("{}-renamed", g.id);
    }
    let items = vec![key(9_303_000, Z, 1), key(9_353_000, Z, 0)];
    let mut rig = Fake::new(items, &[(9_500_000, Command::Retry)], 12_500_000);
    let edited = renamed.clone();
    rig.at
        .push((8_000_000, Box::new(move || rewrite_preset(&path, &edited))));
    game::live::run_chart(&mut loaded, &mut rig).unwrap();
    let ids = |r: &PlayReport| {
        r.preset
            .gauges
            .iter()
            .map(|g| g.id.clone())
            .collect::<Vec<_>>()
    };
    let old: Vec<_> = rules::tapestry()
        .gauges
        .iter()
        .map(|g| g.id.clone())
        .collect();
    let new: Vec<_> = renamed.gauges.iter().map(|g| g.id.clone()).collect();
    assert_ne!(old, new);
    assert_eq!(ids(&rig.reports[0]), old);
    assert_eq!(ids(&rig.reports[1]), new);
}

fn status(report: &PlayReport) -> replay::Status {
    report.record.as_ref().unwrap().status
}

#[test]
fn a_retry_during_close_with_the_audio_done_retries() {
    let dir = tempfile::tempdir().unwrap();
    let mut loaded = loaded(dir.path());
    let items = vec![key(9_303_000, Z, 1), key(9_353_000, Z, 0)];
    let mut rig = Fake::new(items, &[], 12_500_000);
    rig.in_close = Some(Command::Retry);
    game::live::run_chart(&mut loaded, &mut rig).unwrap();
    assert_eq!(rig.reports.len(), 2);
    assert_eq!(rig.shows, 0);
    let one = &rig.reports[0];
    assert_eq!(one.end, PlayEnd::Completed);
    assert_eq!(one.tail_cut, Some(AbortCause::Retry));
    let s = status(one);
    assert_eq!(s.end, replay::EndStatus::PlayedToEnd);
    assert!(s.finalized >= TimeUs(1_680_000));
}

#[test]
fn a_retry_during_close_after_an_abort_retries() {
    let dir = tempfile::tempdir().unwrap();
    let mut loaded = loaded(dir.path());
    let items = vec![key(9_303_000, Z, 1), key(9_353_000, Z, 0)];
    let mut rig = Fake::new(items, &[(9_500_000, Command::Suspend)], 12_500_000);
    rig.in_close = Some(Command::Retry);
    game::live::run_chart(&mut loaded, &mut rig).unwrap();
    assert_eq!(rig.reports[0].end, PlayEnd::Aborted(AbortCause::Suspend));
    assert_eq!(rig.reports.len(), 2);
    assert_eq!(rig.origins.len(), 2);
}

#[test]
fn a_suspend_during_close_cuts_a_long_tail() {
    let dir = tempfile::tempdir().unwrap();
    let mut loaded = loaded(dir.path());
    let items = vec![key(9_303_000, Z, 1), key(9_353_000, Z, 0)];
    let mut rig = Fake::new(items, &[], 12_500_000);
    rig.tail_waits = 2_000;
    rig.in_close = Some(Command::Suspend);
    game::live::run_chart(&mut loaded, &mut rig).unwrap();
    let one = &rig.reports[0];
    assert_eq!(one.end, PlayEnd::Completed);
    assert_eq!(one.tail_cut, Some(AbortCause::Suspend));
    assert_eq!(rig.cancels, 1);
    let s = status(one);
    assert_eq!(s.end, replay::EndStatus::PlayedToEnd);
    assert!(s.incomplete.suspend);
}

fn gone_audio(took_a_play: bool) -> game::AudioControl {
    let chart = chart();
    let engine = audio::AudioEngine::new(
        common::bank(&chart),
        &chart.bgm,
        common::RATE,
        common::PERIOD,
        audio::MAX_VOICES,
        0,
    )
    .unwrap();
    let (mut control, mut worker) = game::audio_control(engine);
    if took_a_play {
        let mut out = audio::SimDevice::new(audio::SimConfig::steady(
            common::RATE,
            common::PERIOD,
            TimeUs(0),
        ));
        let (_sink, queue) = game::audio_link_at(4, TimeUs(0));
        control.play(TimeUs(0), queue).unwrap();
        worker.step(&mut out).unwrap();
        control.ready().unwrap();
    }
    drop(worker);
    control
}

#[test]
fn a_gone_audio_thread_fails_the_preparation() {
    for took_a_play in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let mut loaded = loaded(dir.path());
        let mut rig = Fake::new(Vec::new(), &[], i64::MAX);
        rig.audio = Some(gone_audio(took_a_play));
        let ran = game::live::run_chart(&mut loaded, &mut rig);
        assert!(
            matches!(&ran, Err(LiveError::Audio(AudioWaitError::Gone))),
            "{took_a_play}: {ran:?}"
        );
        assert!(rig.origins.is_empty(), "{took_a_play}");
    }
}

#[test]
fn input_offset_change_applies_next_play_only() {
    let dir = tempfile::tempdir().unwrap();
    let mut loaded = loaded(dir.path());
    let items = vec![
        key(9_303_000, Z, 1),
        key(9_353_000, Z, 0),
        key(11_503_000, Z, 1),
        key(11_553_000, Z, 0),
        key(12_003_000, Z, 1),
        key(12_053_000, Z, 0),
    ];
    let mut rig = Fake::new(items, &[(9_500_000, Command::Retry)], 13_500_000);
    rig.offset_changes = vec![(9_400_000, 8_000), (11_600_000, 21_000)];
    game::live::run_chart(&mut loaded, &mut rig).unwrap();

    let [one, two] = &rig.reports[..] else {
        panic!("{} plays", rig.reports.len());
    };
    let offset = |r: &PlayReport| {
        let sources = &r.record.as_ref().unwrap().devices.sources;
        assert_eq!(sources.len(), 1);
        sources[0].profile.input_offset
    };
    assert_eq!(offset(one), TimeUs(OFFSET));
    assert_eq!(offset(two), TimeUs(8_000));
    assert_eq!(judged(one), [(0, Judgment::Perfect, Some(0))]);
    assert_eq!(
        judged(two),
        [
            (0, Judgment::Perfect, Some(-5_000)),
            (1, Judgment::Perfect, Some(-5_000))
        ]
    );
    assert_eq!(rig.pending_offset, Some(21_000));
}

#[test]
fn every_step_is_measured() {
    let dir = tempfile::tempdir().unwrap();
    let mut loaded = loaded(dir.path());
    let items = vec![
        key(9_303_000, Z, 1),
        key(9_353_000, Z, 0),
        key(11_503_000, Z, 1),
        key(11_553_000, Z, 0),
        key(12_003_000, Z, 1),
        key(12_053_000, Z, 0),
    ];
    let mut rig = Fake::new(items, &[(9_500_000, Command::Retry)], 13_500_000);
    game::live::run_chart(&mut loaded, &mut rig).unwrap();
    assert_eq!(rig.measured.len(), 2);
    for (play, steps) in rig.measured.iter().enumerate() {
        assert!(!steps.is_empty());
        let advanced = steps.iter().filter(|a| a.watermark.is_some()).count();
        let delays = steps
            .iter()
            .filter_map(|a| a.finalization_delay)
            .collect::<Vec<_>>();
        assert_eq!(delays.len(), advanced);
        assert!(delays.iter().all(|d| d.0 >= 0));
        let judging = steps
            .iter()
            .filter(|a| a.judgment_latency.is_some())
            .count();
        assert_eq!(judging, [1, 2][play], "play {}", play + 1);
        for a in steps.iter().filter_map(|a| a.judgment_latency) {
            assert!((0..=3 * MS).contains(&a.0), "{a:?}");
        }
    }
    assert!(rig.measured[0].last().unwrap().aborted.is_some());
}

fn chord_loaded(dir: &Path) -> Loaded {
    let root = DataRoot::new(dir.to_owned());
    let settings = tapestry_settings(&root);
    let chart_path = dir.join("chord.chart");
    std::fs::write(&chart_path, b"built in code").unwrap();
    let chart = ChartBuilder::new(150_000)
        .tap(lane(1), TimeUs(1_000 * MS))
        .tap(lane(3), TimeUs(1_000 * MS))
        .build()
        .unwrap();
    let parts = Parts {
        ingest: Box::new(Built(chart)),
        ..Parts::standard(&root, &settings.player)
    };
    let config = SessionConfig {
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
    };
    Loaded::load(root, settings, &chart_path, config, parts).unwrap()
}

#[test]
fn input_to_judgment_is_timed_per_judgment_at_delivery() {
    let dir = tempfile::tempdir().unwrap();
    let mut loaded = chord_loaded(dir.path());
    let items = vec![
        key(9_303_000, Z, 1),
        key(9_303_300, X, 1),
        key(9_353_000, Z, 0),
        key(9_353_000, X, 0),
    ];
    let mut rig = Fake::new(items, &[], 10_500_000);
    rig.read_cost = 70;
    game::live::run_chart(&mut loaded, &mut rig).unwrap();
    let origin = rig.origins[0].0;
    let judged = &rig.judged_at[0];
    assert_eq!(judged.len(), 2, "{judged:?}");
    let (a, b) = (judged[0], judged[1]);
    assert_eq!(a.2, b.2, "one step");
    let mut origins = [a.1, b.1];
    origins.sort_unstable();
    assert_eq!(origins, [1_003_000, 1_003_300]);
    assert_eq!((a.2 + origin - 140) % MS, 0, "delivered at {}", a.2);
}

struct NotingSink(std::sync::Arc<std::sync::Mutex<Vec<&'static str>>>);

impl game::RecordSink for NotingSink {
    fn save(&mut self, _rec: &replay::PlayRecord) -> Result<game::RecordRef, game::SaveError> {
        self.0.lock().unwrap().push("saved");
        Ok(game::RecordRef {
            path: "noted.tprl".into(),
        })
    }
}

#[test]
fn the_play_is_over_before_it_is_saved() {
    let dir = tempfile::tempdir().unwrap();
    let root = DataRoot::new(dir.path().to_owned());
    let settings = tapestry_settings(&root);
    let chart_path = dir.path().join("play.chart");
    std::fs::write(&chart_path, b"built in code").unwrap();
    let order = std::sync::Arc::default();
    let parts = Parts {
        ingest: Box::new(Built(chart())),
        records: Some(Box::new(NotingSink(std::sync::Arc::clone(&order)))),
        ..Parts::standard(&root, &settings.player)
    };
    let config = SessionConfig {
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
    };
    let mut loaded = Loaded::load(root, settings, &chart_path, config, parts).unwrap();
    let items = vec![key(9_303_000, Z, 1), key(9_353_000, Z, 0)];
    let mut rig = Fake::new(items, &[(9_500_000, Command::Retry)], 13_500_000);
    rig.order = std::sync::Arc::clone(&order);
    game::live::run_chart(&mut loaded, &mut rig).unwrap();
    let order = order.lock().unwrap().clone();
    assert_eq!(
        order,
        ["play over", "saved", "ended", "play over", "saved", "ended"]
    );
}

#[test]
fn an_input_thread_gone_at_the_open_ends_the_run_with_its_cause() {
    for cause in [InputWaitError::Gone, InputWaitError::Timeout] {
        let dir = tempfile::tempdir().unwrap();
        let mut loaded = loaded(dir.path());
        let mut rig = Fake::new(vec![key(9_303_000, Z, 1)], &[], i64::MAX);
        rig.open_fails = Some(cause);
        let ran = game::live::run_chart(&mut loaded, &mut rig);
        assert!(
            matches!(&ran, Err(LiveError::Input(e)) if *e == cause),
            "{cause:?}: {ran:?}"
        );
        assert_eq!(rig.opens, 1, "{cause:?}");
        assert!(rig.reports.is_empty(), "{cause:?}");
        assert!(!dir.path().join("records").exists(), "{cause:?}");
        assert_eq!(loaded.attempt().number, 0, "{cause:?}");
    }
}

#[test]
fn a_quit_in_the_open_saves_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let mut loaded = loaded(dir.path());
    let mut rig = Fake::new(vec![key(9_303_000, Z, 1)], &[], i64::MAX);
    rig.quit_in_open = true;
    game::live::run_chart(&mut loaded, &mut rig).unwrap();
    let [one] = &rig.reports[..] else {
        panic!("{} plays", rig.reports.len());
    };
    assert_eq!(one.end, PlayEnd::Aborted(AbortCause::Quit));
    assert!(one.record.is_none());
    assert!(!dir.path().join("records").exists());
}

#[test]
fn a_failed_close_saves_the_record_marked_input_failed() {
    for cause in [InputWaitError::Gone, InputWaitError::Timeout] {
        let dir = tempfile::tempdir().unwrap();
        let mut loaded = loaded(dir.path());
        let items = vec![
            key(9_303_000, Z, 1),
            key(9_353_000, Z, 0),
            ScriptItem {
                at: TimeUs(9_400_000),
                action: Action::Connect(DeviceId(5), DeviceKind::Keyboard),
            },
        ];
        let mut rig = Fake::new(items, &[], 9_500_000);
        rig.close_fails = Some(cause);
        let ran = game::live::run_chart(&mut loaded, &mut rig);
        assert!(
            matches!(&ran, Err(LiveError::Input(e)) if *e == cause),
            "{cause:?}: {ran:?}"
        );
        let [one] = &rig.reports[..] else {
            panic!("{} plays", rig.reports.len());
        };
        assert_eq!(one.end, PlayEnd::Aborted(AbortCause::Quit));
        assert_eq!(one.input_error, Some(cause));
        assert!(matches!(one.saved, Some(Ok(_))));
        let rec = one.record.as_ref().unwrap();
        assert_eq!(rec.status.end, replay::EndStatus::EndedMidway);
        assert!(rec.status.incomplete.input_failed);
        assert!(rec.arrivals.is_empty());
        assert_eq!(judged(one), [(0, Judgment::Perfect, Some(0))]);
        assert_eq!(rig.shows, 0);
    }
}

#[test]
fn a_failed_close_keeps_only_what_the_play_took() {
    let dir = tempfile::tempdir().unwrap();
    let mut loaded = loaded(dir.path());
    let items = vec![
        key(9_303_000, Z, 1),
        key(9_353_000, Z, 0),
        key(9_502_000, X, 1),
    ];
    let mut rig = Fake::new(items, &[], 9_500_000);
    rig.close_lag = 5 * MS;
    rig.close_fails = Some(InputWaitError::Timeout);
    let ran = game::live::run_chart(&mut loaded, &mut rig);
    assert!(matches!(ran, Err(LiveError::Input(_))), "{ran:?}");
    let one = &rig.reports[0];
    assert_eq!(received(one), [(1_003_000, Z.0, 1), (1_053_000, Z.0, 0)]);
    assert!(incomplete(one).input_failed);
}

#[test]
fn a_retry_after_a_failed_close_ends_the_run_with_the_input_cause() {
    let dir = tempfile::tempdir().unwrap();
    let mut loaded = loaded(dir.path());
    let items = vec![key(9_303_000, Z, 1), key(9_353_000, Z, 0)];
    let mut rig = Fake::new(items, &[(9_500_000, Command::Retry)], i64::MAX);
    rig.close_fails = Some(InputWaitError::Gone);
    let ran = game::live::run_chart(&mut loaded, &mut rig);
    assert!(
        matches!(ran, Err(LiveError::Input(InputWaitError::Gone))),
        "{ran:?}"
    );
    let [one] = &rig.reports[..] else {
        panic!("{} plays", rig.reports.len());
    };
    assert_eq!(one.end, PlayEnd::Aborted(AbortCause::Retry));
    assert_eq!(status(one).end, replay::EndStatus::EndedMidway);
    assert!(incomplete(one).input_failed);
    assert_eq!((rig.opens, rig.prepares), (1, 1));
}

#[test]
fn a_quit_during_preparation_with_a_failed_input_thread_ends_the_run_with_its_cause() {
    let dir = tempfile::tempdir().unwrap();
    let mut loaded = loaded(dir.path());
    let mut rig = Fake::new(vec![key(9_303_000, Z, 1)], &[], i64::MAX);
    rig.quit_in_prepare = true;
    rig.input_fails_in_prepare = true;
    let ran = game::live::run_chart(&mut loaded, &mut rig);
    assert!(
        matches!(ran, Err(LiveError::Input(InputWaitError::Gone))),
        "{ran:?}"
    );
    assert_eq!(rig.opens, 0);
    assert!(rig.reports.is_empty());
}

#[test]
fn an_input_failure_in_play_aborts_at_the_last_watermark() {
    let dir = tempfile::tempdir().unwrap();
    let mut loaded = loaded(dir.path());
    let items = vec![
        key(9_303_000, Z, 1),
        key(9_353_000, Z, 0),
        key(9_803_000, Z, 1),
    ];
    let mut rig = Fake::new(items, &[], 10_500_000);
    rig.input_fails_at = 9_600_000;
    let ran = game::live::run_chart(&mut loaded, &mut rig);
    assert!(
        matches!(ran, Err(LiveError::Input(InputWaitError::Gone))),
        "{ran:?}"
    );
    let [one] = &rig.reports[..] else {
        panic!("{} plays", rig.reports.len());
    };
    assert_eq!(one.end, PlayEnd::Aborted(AbortCause::InputFailed));
    assert_eq!(one.input_error, Some(InputWaitError::Gone));
    let last = rig.measured[0]
        .iter()
        .filter_map(|a| a.watermark)
        .next_back()
        .unwrap();
    let s = status(one);
    assert_eq!(s.finalized, last);
    assert!(last < TimeUs(9_600_000 - rig.origins[0].0));
    assert!(s.incomplete.input_failed);
    assert!(one.result.as_ref().unwrap().matches_live);
    assert_eq!(judged(one), [(0, Judgment::Perfect, Some(0))]);
    assert_eq!(rig.shows, 1);
}

#[test]
fn a_failed_close_after_completion_keeps_the_play_complete() {
    let dir = tempfile::tempdir().unwrap();
    let mut loaded = loaded(dir.path());
    let items = vec![key(9_303_000, Z, 1), key(9_353_000, Z, 0)];
    let mut rig = Fake::new(items, &[], 12_000_000);
    rig.tail_waits = 200;
    rig.close_fails = Some(InputWaitError::Timeout);
    let ran = game::live::run_chart(&mut loaded, &mut rig);
    assert!(
        matches!(ran, Err(LiveError::Input(InputWaitError::Timeout))),
        "{ran:?}"
    );
    let one = &rig.reports[0];
    assert_eq!(one.end, PlayEnd::Completed);
    assert_eq!(one.tail_cut, Some(AbortCause::InputFailed));
    assert_eq!(rig.cancels, 1);
    let s = status(one);
    assert_eq!(s.end, replay::EndStatus::PlayedToEnd);
    assert!(s.incomplete.input_failed);
    assert_eq!(rig.shows, 1);
}

#[test]
fn a_quit_during_a_failed_close_ends_the_run_with_the_input_cause() {
    let dir = tempfile::tempdir().unwrap();
    let mut loaded = loaded(dir.path());
    let items = vec![key(9_303_000, Z, 1), key(9_353_000, Z, 0)];
    let mut rig = Fake::new(items, &[], i64::MAX);
    rig.tail_waits = 200;
    rig.close_fails = Some(InputWaitError::Timeout);
    rig.quit_in_close = true;
    let ran = game::live::run_chart(&mut loaded, &mut rig);
    assert!(
        matches!(ran, Err(LiveError::Input(InputWaitError::Timeout))),
        "{ran:?}"
    );
    let [one] = &rig.reports[..] else {
        panic!("{} plays", rig.reports.len());
    };
    assert_eq!(one.end, PlayEnd::Completed);
    assert_eq!(one.tail_cut, Some(AbortCause::InputFailed));
    assert!(matches!(one.saved, Some(Ok(_))));
    assert!(incomplete(one).input_failed);
    assert_eq!(rig.shows, 0);
}

#[test]
fn an_input_failure_in_the_tail_cuts_it_and_keeps_the_record_complete() {
    let dir = tempfile::tempdir().unwrap();
    let mut loaded = loaded(dir.path());
    let items = vec![key(9_303_000, Z, 1), key(9_353_000, Z, 0)];
    let mut rig = Fake::new(items, &[], 12_000_000);
    rig.tail_waits = 2_000;
    rig.input_fails_at = 10_100_000;
    let ran = game::live::run_chart(&mut loaded, &mut rig);
    assert!(
        matches!(ran, Err(LiveError::Input(InputWaitError::Gone))),
        "{ran:?}"
    );
    let one = &rig.reports[0];
    assert_eq!(one.end, PlayEnd::Completed);
    assert_eq!(one.tail_cut, Some(AbortCause::InputFailed));
    assert_eq!(one.input_error, Some(InputWaitError::Gone));
    let s = status(one);
    assert_eq!(s.end, replay::EndStatus::PlayedToEnd);
    assert!(!s.incomplete.any());
    assert_eq!(rig.shows, 1);
}

#[test]
fn an_input_failure_on_the_end_screen_ends_the_run_at_the_retry() {
    let dir = tempfile::tempdir().unwrap();
    let mut loaded = loaded(dir.path());
    let items = vec![key(9_303_000, Z, 1), key(9_353_000, Z, 0)];
    let mut rig = Fake::new(items, &[(15_600_000, Command::Retry)], i64::MAX);
    rig.input_fails_at = 15_400_000;
    let ran = game::live::run_chart(&mut loaded, &mut rig);
    assert!(
        matches!(ran, Err(LiveError::Input(InputWaitError::Gone))),
        "{ran:?}"
    );
    let [one] = &rig.reports[..] else {
        panic!("{} plays", rig.reports.len());
    };
    assert_eq!(one.end, PlayEnd::Completed);
    assert_eq!(one.tail_cut, None);
    assert_eq!(one.input_error, None);
    assert!(!incomplete(one).input_failed);
    assert_eq!((rig.opens, rig.shows), (1, 1));
}

#[test]
fn a_retry_with_a_failed_input_thread_and_screen_ends_with_the_input_cause() {
    for t in [None, timing(500_000, 0, None)] {
        let dir = tempfile::tempdir().unwrap();
        let mut loaded = loaded(dir.path());
        let items = vec![key(9_303_000, Z, 1), key(9_353_000, Z, 0)];
        let mut rig = Fake::new(items, &[(15_600_000, Command::Retry)], i64::MAX);
        rig.timing = t;
        rig.input_fails_at = 15_400_000;
        rig.screen_fails_at = 15_600_000;
        rig.prepare_fails_from = 2;
        let ran = game::live::run_chart(&mut loaded, &mut rig);
        assert!(
            matches!(ran, Err(LiveError::Input(InputWaitError::Gone))),
            "{t:?}: {ran:?}"
        );
        assert_eq!((rig.prepares, rig.opens, rig.shows), (1, 1, 1), "{t:?}");
        assert_eq!(rig.accepted, [game::MenuCommand::Retry], "{t:?}");
    }
}

fn mine(preset: rules::RulePreset) -> rules::RulePreset {
    rules::RulePreset {
        id: "mine".to_owned(),
        ..preset
    }
}

fn flat_normal() -> rules::RulePreset {
    let mut p = rules::tapestry();
    p.gauges[0].change.perfect = rules::GaugeDelta::Fixed(rules::GaugeValue(0));
    p
}

fn shown(rig: &Fake, at: i64) -> &ResultScreen {
    &rig.screens
        .iter()
        .rev()
        .find(|(t, _)| *t <= at)
        .unwrap_or_else(|| panic!("no result by {at}"))
        .1
}

fn ready(screen: &ResultScreen) -> game::ViewSummary {
    match screen.status() {
        ViewStatus::Ready(s) => s.clone(),
        other => panic!("{other:?}"),
    }
}

fn viewed(screen: &ResultScreen) -> EntryId {
    screen.viewed().unwrap().id.clone()
}

fn user(name: &str) -> EntryId {
    EntryId::UserFile(name.to_owned())
}

#[test]
fn changed_user_preset_reloads_within_a_poll() {
    let dir = tempfile::tempdir().unwrap();
    let path = write_user_preset(dir.path(), &rules::tapestry());
    let mut loaded = loaded_with(dir.path(), "mine");
    let items = vec![key(9_303_000, Z, 1), key(9_353_000, Z, 0)];
    let mut rig = Fake::new(items, &[], 17_000_000);
    let changed = 16_000_000;
    let edit = path.clone();
    rig.at.push((
        changed,
        Box::new(move || rewrite_preset(&edit, &flat_normal())),
    ));
    game::live::run_chart(&mut loaded, &mut rig).unwrap();

    assert!(rig.shown_at[0] < changed, "{:?}", rig.shown_at);
    let (at, after) = rig
        .screens
        .iter()
        .find(|(_, s)| s.notices().next().is_some())
        .unwrap();
    assert!(
        (changed..=changed + game::POLL_INTERVAL.0).contains(at),
        "reloaded at {at}"
    );
    assert_eq!(viewed(after), user("mine"));
    assert_eq!(
        after.viewed().unwrap().hash,
        Some(replay::preset_hash(&mine(flat_normal())))
    );
    let what_if = ready(after);
    assert!(!what_if.as_played);
    let played = &rig.reports[0];
    assert_eq!(played.preset, mine(rules::tapestry()));
    let live = played.result.as_ref().unwrap().evaluation.as_ref().unwrap();
    assert_ne!(what_if.gauges[0].unwrap().value, live.gauges[0].value);
    assert_eq!(what_if.tally, live.tally);
    assert_eq!(
        after.notices().cloned().collect::<Vec<_>>(),
        [
            Notice::Reloaded("mine".to_owned()),
            Notice::NextPlayUsesIt("mine".to_owned())
        ]
    );
    let pinned = EntryId::AsPlayed(replay::preset_hash(&mine(rules::tapestry())));
    let ids: Vec<EntryId> = after.entries().iter().map(|e| e.id.clone()).collect();
    let at_pin = ids.iter().position(|id| *id == pinned).unwrap();
    assert_eq!(ids[at_pin + 1], user("mine"), "{ids:?}");
    assert_eq!(loaded.shelf().chosen(), &mine(flat_normal()));
    assert_eq!(loaded.preset(), &mine(rules::tapestry()));
}

#[test]
fn failed_reload_keeps_the_previous_preset() {
    let dir = tempfile::tempdir().unwrap();
    let path = write_user_preset(dir.path(), &rules::tapestry());
    let mut loaded = loaded_with(dir.path(), "mine");
    let items = vec![key(9_303_000, Z, 1), key(9_353_000, Z, 0)];
    let mut rig = Fake::new(items, &[(16_500_000, Command::Retry)], 20_000_000);
    let edit = path.clone();
    rig.at.push((
        16_000_000,
        Box::new(move || common::rewrite(&edit, "windows = [")),
    ));
    game::live::run_chart(&mut loaded, &mut rig).unwrap();

    let failed = shown(&rig, 16_400_000);
    let e = failed.file_error().unwrap().clone();
    assert_eq!(e.path, path);
    assert!(
        matches!(
            &e.cause,
            game::PresetFileCause::Preset(game::PresetError::Parse(_))
        ),
        "{e:?}"
    );
    assert_eq!(
        failed.notices().cloned().collect::<Vec<_>>(),
        [Notice::Failed(e.clone())]
    );
    assert_eq!(viewed(failed), user("mine"));
    assert!(ready(failed).as_played);
    assert_eq!(rig.reports.len(), 2);
    for r in &rig.reports {
        assert_eq!(r.preset, mine(rules::tapestry()));
        assert_eq!(
            r.record.as_ref().unwrap().preset.sha256,
            replay::preset_hash(&mine(rules::tapestry()))
        );
    }
    assert_eq!(rig.reports[1].reload_error, None);
    let entry = loaded
        .shelf()
        .entries()
        .into_iter()
        .find(|e| e.name == "mine")
        .unwrap();
    assert_eq!(entry.error, Some(&e));
    assert_eq!(entry.preset, Some(&mine(rules::tapestry())));
}

#[test]
fn result_screen_shows_reload_and_error() {
    let dir = tempfile::tempdir().unwrap();
    let path = write_user_preset(dir.path(), &rules::tapestry());
    let mut loaded = loaded_with(dir.path(), "mine");
    let items = vec![key(9_303_000, Z, 1), key(9_353_000, Z, 0)];
    let mut rig = Fake::new(items, &[], 18_000_000);
    for (at, text) in [
        (16_000_000, Some(game::preset_to_toml(&flat_normal()))),
        (16_500_000, None),
        (17_000_000, Some(game::preset_to_toml(&flat_normal()))),
    ] {
        let edit = path.clone();
        rig.at.push((
            at,
            Box::new(move || common::rewrite(&edit, text.as_deref().unwrap_or("windows = ["))),
        ));
    }
    game::live::run_chart(&mut loaded, &mut rig).unwrap();

    let new_hash = Some(replay::preset_hash(&mine(flat_normal())));
    let reloaded = shown(&rig, 16_400_000);
    assert_eq!(viewed(reloaded), user("mine"));
    assert_eq!(reloaded.viewed().unwrap().hash, new_hash);
    assert!(!ready(reloaded).as_played);
    assert_eq!(reloaded.file_error(), None);
    assert_eq!(
        reloaded.notices().cloned().collect::<Vec<_>>(),
        [
            Notice::Reloaded("mine".to_owned()),
            Notice::NextPlayUsesIt("mine".to_owned())
        ]
    );
    let failed = shown(&rig, 16_900_000);
    let e = failed.file_error().unwrap().clone();
    assert_eq!(e.path, path);
    assert_eq!(viewed(failed), user("mine"));
    assert_eq!(ready(failed), ready(reloaded));
    assert_eq!(failed.notices().last(), Some(&Notice::Failed(e)));
    let recovered = shown(&rig, 17_900_000);
    assert_eq!(recovered.file_error(), None);
    assert!(
        !recovered.notices().any(|n| matches!(n, Notice::Failed(_))),
        "{:?}",
        recovered.notices().collect::<Vec<_>>()
    );
    assert_eq!(ready(recovered), ready(reloaded));
    assert_eq!(rig.screens.len(), 4, "{:?}", rig.shown_at);
}

#[test]
fn result_presets_wait_for_the_sounds_first_picture() {
    const DUE_UNTIL: i64 = 16_700_000;
    let dir = tempfile::tempdir().unwrap();
    let path = write_user_preset(dir.path(), &rules::tapestry());
    let mut loaded = loaded_with(dir.path(), "mine");
    let items = vec![key(9_303_000, Z, 1), key(9_353_000, Z, 0)];
    let mut rig = Fake::new(items, &[], 18_000_000);
    rig.idle_to_deadline = true;
    rig.sound_due_until = DUE_UNTIL;
    let edit = path.clone();
    rig.at.push((
        16_000_000,
        Box::new(move || rewrite_preset(&edit, &flat_normal())),
    ));
    game::live::run_chart(&mut loaded, &mut rig).unwrap();

    let first = rig.shown_at[0];
    assert!(first < 16_000_000, "{:?}", rig.shown_at);
    let waits: Vec<_> = rig
        .idle_waits
        .iter()
        .filter(|&&(at, _)| at >= first && at < DUE_UNTIL)
        .copied()
        .collect();
    assert!(!waits.is_empty());
    assert!(
        waits.iter().all(|&(at, deadline)| deadline > at),
        "a wait ended by the poll deadline: {waits:?}"
    );
    let (at, _) = rig
        .screens
        .iter()
        .find(|(_, s)| s.notices().next().is_some())
        .unwrap_or_else(|| panic!("never reloaded: {:?}", rig.shown_at));
    assert!(
        (DUE_UNTIL..DUE_UNTIL + 2 * game::IDLE_WAIT.0).contains(at),
        "reloaded at {at}"
    );
}

fn named(name: &str, preset: rules::RulePreset) -> rules::RulePreset {
    rules::RulePreset {
        id: name.to_owned(),
        ..preset
    }
}

fn write_named(dir: &Path, name: &str, preset: &rules::RulePreset) -> PathBuf {
    let presets = dir.join("presets");
    std::fs::create_dir_all(&presets).unwrap();
    let path = presets.join(format!("{name}.toml"));
    std::fs::write(&path, game::preset_to_toml(preset)).unwrap();
    path
}

fn late() -> rules::RulePreset {
    let mut p = rules::tapestry();
    for t in [&mut p.tables.keys, &mut p.tables.scratch] {
        t.windows.bad.late = TimeUs(220 * MS);
    }
    p.gauges[0].kind = rules::GaugeKind::EndThreshold {
        clear: p.gauges[0].min,
    };
    p
}

fn narrow() -> rules::RulePreset {
    let mut p = rules::tapestry();
    for t in [&mut p.tables.keys, &mut p.tables.scratch] {
        t.windows.bad.late = TimeUs(110 * MS);
    }
    let zero = rules::GaugeDelta::Fixed(rules::GaugeValue(0));
    let mut g = p.gauges[0].clone();
    g.kind = rules::GaugeKind::EndThreshold { clear: g.start };
    g.change = rules::PerJudgment {
        perfect: zero,
        great: zero,
        good: zero,
        bad: zero,
        poor: zero,
    };
    g.empty_poor = zero;
    g.low_damage = Vec::new();
    p.gauges = vec![g];
    p
}

#[test]
fn result_switches_presets_and_labels_what_if() {
    use game::MenuCommand::{NextPreset, PrevPreset};
    let dir = tempfile::tempdir().unwrap();
    write_named(dir.path(), "late", &late());
    write_named(dir.path(), "narrow", &narrow());
    let mut loaded = loaded(dir.path());
    let items = vec![key(9_303_000, Z, 1), key(9_353_000, Z, 0)];
    let mut rig = Fake::new(items, &[(18_000_000, Command::Retry)], 21_000_000);
    rig.menu = vec![
        (16_000_000, NextPreset),
        (16_100_000, NextPreset),
        (16_200_000, NextPreset),
        (16_300_000, PrevPreset),
        (16_400_000, NextPreset),
        (16_500_000, NextPreset),
        (16_600_000, NextPreset),
    ];
    game::live::run_chart(&mut loaded, &mut rig).unwrap();
    assert!(
        rig.accepted.iter().all(|c| !matches!(
            c,
            game::MenuCommand::NextPreset | game::MenuCommand::PrevPreset
        )),
        "{:?}",
        rig.accepted
    );

    let names = |s: &ResultScreen| s.entries().iter().map(|e| e.id.clone()).collect::<Vec<_>>();
    let first = shown(&rig, 15_999_000);
    let built_in = |n: &str| EntryId::BuiltIn(n.to_owned());
    assert_eq!(
        names(first),
        [
            built_in("tapestry"),
            built_in("beatoraja-style"),
            built_in("lr2-style"),
            user("late"),
            user("narrow"),
        ]
    );
    assert_eq!(viewed(first), built_in("tapestry"));
    let own = ready(first);
    let played = &rig.reports[0];
    assert!(own.as_played);
    assert_eq!(own.tally, played.tally);
    assert_eq!(own.coverage, replay::verify::Coverage::Recorded);
    let path: Vec<EntryId> = [
        16_050_000, 16_150_000, 16_250_000, 16_350_000, 16_450_000, 16_550_000, 16_650_000,
    ]
    .iter()
    .map(|&t| viewed(shown(&rig, t)))
    .collect();
    assert_eq!(
        path,
        [
            built_in("beatoraja-style"),
            built_in("lr2-style"),
            user("late"),
            built_in("lr2-style"),
            user("late"),
            user("narrow"),
            built_in("tapestry"),
        ]
    );
    let at_late = ready(shown(&rig, 16_250_000));
    let finalized = played.record.as_ref().unwrap().status.finalized;
    assert!(!at_late.as_played);
    assert_eq!(
        at_late.coverage,
        replay::verify::Coverage::NoInputAfter(finalized)
    );
    assert!(at_late.gauges[0].unwrap().cleared);
    let last = shown(&rig, 17_000_000);
    assert_eq!(last.evaluations(), 4);
    assert_eq!(loaded.preset(), &rules::tapestry());
    assert_eq!(rig.reports[1].preset, rules::tapestry());

    let mut loaded = loaded_with(dir.path(), "tapestry");
    let items = vec![key(9_303_000, Z, 1), key(9_353_000, Z, 0)];
    let mut rig = Fake::new(items, &[], 17_000_000);
    rig.menu = vec![(16_000_000, PrevPreset)];
    game::live::run_chart(&mut loaded, &mut rig).unwrap();
    assert_eq!(viewed(shown(&rig, 16_500_000)), user("narrow"));

    let mut loaded = loaded_with(dir.path(), "tapestry");
    let items = vec![
        key(9_303_000, Z, 1),
        key(9_353_000, Z, 0),
        ScriptItem {
            at: TimeUs(9_950_000),
            action: Action::FocusLoss,
        },
    ];
    let mut rig = Fake::new(items, &[], 13_000_000);
    rig.menu = vec![(11_000_000, PrevPreset)];
    game::live::run_chart(&mut loaded, &mut rig).unwrap();
    let report = &rig.reports[0];
    assert_eq!(report.end, PlayEnd::Aborted(AbortCause::FocusLoss));
    let record = report.record.as_ref().unwrap();
    let narrow_preset = named("narrow", narrow());
    let full = eval::evaluate(
        &chart(),
        &eval::EvalInput {
            ln_mode: bms_model::LnMode::Ln,
            events: record.events.clone(),
            device: record.devices.profile(),
            start: record.start.clone(),
            finalized: None,
            section: None,
        },
        &narrow_preset,
    )
    .unwrap();
    assert!(full.completed);
    assert!(full.gauges.iter().all(|g| g.cleared));
    let aborted = shown(&rig, 11_500_000);
    assert_eq!(viewed(aborted), user("narrow"));
    let s = ready(aborted);
    assert!(!s.as_played);
    assert_eq!(
        s.coverage,
        replay::verify::Coverage::EndedMidway(record.status.finalized)
    );
    assert!(s.gauges.iter().flatten().all(|g| !g.cleared));
    assert!(s.gauges[0].is_some());
}

#[test]
fn edited_preset_reevaluates_on_the_result_screen() {
    let dir = tempfile::tempdir().unwrap();
    let path = write_user_preset(dir.path(), &rules::tapestry());
    let mut loaded = loaded(dir.path());
    let items = vec![key(9_303_000, Z, 1), key(9_353_000, Z, 0)];
    let mut rig = Fake::new(items, &[], 17_000_000);
    rig.menu = vec![(15_900_000, game::MenuCommand::PrevPreset)];
    let changed = 16_000_000;
    let edit = path.clone();
    rig.at.push((
        changed,
        Box::new(move || rewrite_preset(&edit, &flat_normal())),
    ));
    game::live::run_chart(&mut loaded, &mut rig).unwrap();

    let before = shown(&rig, changed - 1);
    assert_eq!(viewed(before), user("mine"));
    let (at, after) = rig
        .screens
        .iter()
        .find(|(_, s)| s.viewed().unwrap().hash == Some(replay::preset_hash(&mine(flat_normal()))))
        .unwrap();
    assert!(
        (changed..=changed + game::POLL_INTERVAL.0).contains(at),
        "re-evaluated at {at}"
    );
    let (was, now) = (ready(before), ready(after));
    let expected = replay::verify::evaluate_under(
        rig.reports[0].record.as_ref().unwrap(),
        &chart(),
        &mine(flat_normal()),
    )
    .unwrap();
    assert_eq!(
        now.gauges[0].unwrap().value,
        expected.evaluation.gauges[0].value
    );
    assert_ne!(now.gauges[0], was.gauges[0]);
    assert_eq!(now.tally, was.tally);
    assert_eq!(
        after.notices().cloned().collect::<Vec<_>>(),
        [Notice::Reloaded("mine".to_owned())]
    );
    assert_eq!(loaded.shelf().chosen(), &rules::tapestry());
}

#[test]
fn result_poll_runs_at_its_deadline_after_an_early_wake() {
    let dir = tempfile::tempdir().unwrap();
    let path = write_user_preset(dir.path(), &rules::tapestry());
    let mut loaded = loaded_with(dir.path(), "mine");
    let items = vec![key(9_303_000, Z, 1), key(9_353_000, Z, 0)];
    let mut rig = Fake::new(items, &[], 17_000_000);
    rig.idle_to_deadline = true;
    game::live::run_chart(&mut loaded, &mut rig).unwrap();
    let waits = rig.idle_waits.clone();
    let deadline = waits[1].1;
    assert_eq!(
        deadline,
        waits[0].0 + 1 + game::POLL_INTERVAL.0,
        "{waits:?}"
    );

    let mut loaded = loaded_with(dir.path(), "mine");
    let items = vec![key(9_303_000, Z, 1), key(9_353_000, Z, 0)];
    let mut rig = Fake::new(items, &[], 17_000_000);
    rig.idle_to_deadline = true;
    let edit = path.clone();
    rig.at.push((
        deadline - 2,
        Box::new(move || rewrite_preset(&edit, &flat_normal())),
    ));
    rig.at.push((deadline - 1, Box::new(|| {})));
    game::live::run_chart(&mut loaded, &mut rig).unwrap();
    let woke = rig
        .idle_waits
        .iter()
        .position(|&(at, _)| at == deadline - 1);
    let woke = woke.unwrap_or_else(|| panic!("{:?}", rig.idle_waits));
    assert_eq!(rig.idle_waits[woke].1, deadline);
    let (at, _) = rig
        .screens
        .iter()
        .find(|(_, s)| s.notices().next().is_some())
        .unwrap();
    assert_eq!(*at, deadline);
}

#[test]
fn plays_use_reloads_from_the_next_play() {
    let dir = tempfile::tempdir().unwrap();
    let path = write_user_preset(dir.path(), &rules::tapestry());
    let mut loaded = loaded_with(dir.path(), "mine");
    let items = vec![key(9_303_000, Z, 1), key(9_353_000, Z, 0)];
    let mut rig = Fake::new(items, &[(16_500_000, Command::Retry)], 20_000_000);
    let edit = path.clone();
    rig.at.push((
        9_400_000,
        Box::new(move || rewrite_preset(&edit, &flat_normal())),
    ));
    game::live::run_chart(&mut loaded, &mut rig).unwrap();

    assert_eq!(rig.reports.len(), 2);
    assert!(
        rig.origins[0].0 + 1_500_000 > 9_400_000,
        "the edit is mid-play"
    );
    let [one, two] = &rig.reports[..] else {
        unreachable!()
    };
    assert_eq!(one.preset, mine(rules::tapestry()));
    assert_eq!(
        one.record.as_ref().unwrap().preset.sha256,
        replay::preset_hash(&mine(rules::tapestry()))
    );
    assert_eq!(two.preset, mine(flat_normal()));
    assert_eq!(
        two.record.as_ref().unwrap().preset.sha256,
        replay::preset_hash(&mine(flat_normal()))
    );
    assert_eq!(two.reload_error, None);
}

fn played(dir: &Path, preset: &str) -> (Loaded, PlayReport) {
    let mut loaded = loaded_with(dir, preset);
    let items = vec![key(9_303_000, Z, 1), key(9_353_000, Z, 0)];
    let mut rig = Fake::new(items, &[], 16_000_000);
    game::live::run_chart(&mut loaded, &mut rig).unwrap();
    let report = rig.reports.pop().unwrap();
    (loaded, report)
}

fn shelf_of(dir: &Path, name: &str) -> game::Shelf {
    game::Shelf::open(dir.join("presets"), name).unwrap()
}

fn view(screen: &mut ResultScreen, id: &EntryId, report: &PlayReport) {
    for _ in 0..screen.entries().len() {
        if viewed(screen) == *id {
            return;
        }
        screen.step(1, report, &chart());
    }
    panic!("{id:?} not listed");
}

#[test]
fn every_status_moves_on_a_switch() {
    let dir = tempfile::tempdir().unwrap();
    write_named(dir.path(), "broken", &rules::tapestry());
    common::rewrite(
        &dir.path().join("presets").join("broken.toml"),
        "windows = [",
    );
    let (loaded, report) = played(dir.path(), "tapestry");
    let shelf = loaded.shelf();
    let budget = game::RECORDING_MEMORY;
    let built_in = |n: &str| EntryId::BuiltIn(n.to_owned());

    let mut s = ResultScreen::new(&report, shelf, &chart(), budget);
    view(&mut s, &user("broken"), &report);
    assert!(matches!(s.status(), ViewStatus::CannotLoad(e) if e.path.ends_with("broken.toml")));
    s.step(1, &report, &chart());
    assert_eq!(viewed(&s), built_in("tapestry"));
    assert!(ready(&s).as_played);
    s.step(-1, &report, &chart());
    assert!(matches!(s.status(), ViewStatus::CannotLoad(_)));

    s.step(-1, &report, &chart());
    assert!(!ready(&s).as_played);
    let mut tiny = ResultScreen::new(&report, shelf, &chart(), 1_024);
    assert!(ready(&tiny).as_played);
    tiny.step(1, &report, &chart());
    assert!(matches!(
        tiny.status(),
        ViewStatus::OverBudget { needed, budget: 1_024 } if needed > 1_024
    ));
    tiny.step(1, &report, &chart());
    assert!(matches!(tiny.status(), ViewStatus::OverBudget { .. }));
    tiny.step(-2, &report, &chart());
    assert!(ready(&tiny).as_played);
    assert_eq!(tiny.evaluations(), 0);

    let mut other = report.clone();
    other.record.as_mut().unwrap().versions.evaluator += 1;
    let mut f = ResultScreen::new(&other, shelf, &chart(), budget);
    f.step(1, &other, &chart());
    assert!(matches!(
        f.status(),
        ViewStatus::Failed(game::ReEvaluationError::UnsupportedEvaluator(_))
    ));
    f.step(1, &other, &chart());
    assert!(matches!(f.status(), ViewStatus::Failed(_)));
    assert_eq!(f.evaluations(), 2);
    f.step(-1, &other, &chart());
    assert!(matches!(f.status(), ViewStatus::Failed(_)));
    assert_eq!(
        f.evaluations(),
        2,
        "a cached failure is not evaluated again"
    );

    let mut nothing = report.clone();
    nothing.record = None;
    nothing.result = None;
    let mut n = ResultScreen::new(&nothing, shelf, &chart(), budget);
    assert_eq!(n.status(), ViewStatus::NothingRecorded);
    for _ in 0..n.entries().len() {
        n.step(1, &nothing, &chart());
        assert_eq!(n.status(), ViewStatus::NothingRecorded, "{:?}", viewed(&n));
    }
    view(&mut n, &user("broken"), &nothing);
    assert_eq!(n.status(), ViewStatus::NothingRecorded);
    assert_eq!(n.evaluations(), 0);
}

#[test]
fn over_budget_view_is_refused_without_evaluating() {
    let dir = tempfile::tempdir().unwrap();
    let (loaded, report) = played(dir.path(), "tapestry");
    let mut s = ResultScreen::new(&report, loaded.shelf(), &chart(), 1_024);
    for _ in 1..s.entries().len() {
        s.step(1, &report, &chart());
        let ViewStatus::OverBudget { needed, budget } = s.status() else {
            panic!("{:?}", s.status());
        };
        let preset = s.viewed().unwrap().preset.clone().unwrap();
        let expected = game::what_if_bytes(&chart(), &preset, report.record.as_ref().unwrap());
        assert_eq!((Some(needed), budget), (expected, 1_024));
    }
    assert_eq!(s.evaluations(), 0);
}

#[test]
fn viewed_entry_removed_returns_to_as_played() {
    let dir = tempfile::tempdir().unwrap();
    let path = write_named(dir.path(), "other", &rules::tapestry());
    let (loaded, report) = played(dir.path(), "tapestry");
    let mut shelf = shelf_of(dir.path(), "tapestry");
    let mut nothing = report.clone();
    nothing.record = None;
    nothing.result = None;
    let mut s = ResultScreen::new(&report, &shelf, &chart(), game::RECORDING_MEMORY);
    let mut n = ResultScreen::new(&nothing, loaded.shelf(), &chart(), game::RECORDING_MEMORY);
    view(&mut s, &user("other"), &report);
    view(&mut n, &user("other"), &nothing);
    std::fs::remove_file(&path).unwrap();
    shelf.check();
    assert!(s.sync(&report, &shelf, &chart()));
    assert!(n.sync(&nothing, &shelf, &chart()));
    assert_eq!(viewed(&s), EntryId::BuiltIn("tapestry".to_owned()));
    assert!(ready(&s).as_played);
    assert_eq!(
        s.notices().cloned().collect::<Vec<_>>(),
        [Notice::Removed("other".to_owned())]
    );
    assert_eq!(viewed(&n), EntryId::BuiltIn("tapestry".to_owned()));
    assert_eq!(n.status(), ViewStatus::NothingRecorded);

    let mine_path = write_user_preset(dir.path(), &rules::tapestry());
    let (_, report) = played(dir.path(), "mine");
    let mut shelf = shelf_of(dir.path(), "mine");
    rewrite_preset(&mine_path, &flat_normal());
    shelf.check();
    let mut s = ResultScreen::new(&report, &shelf, &chart(), game::RECORDING_MEMORY);
    let pinned = EntryId::AsPlayed(replay::preset_hash(&mine(rules::tapestry())));
    assert_eq!(viewed(&s), pinned);
    rewrite_preset(&mine_path, &rules::tapestry());
    shelf.check();
    assert!(s.sync(&report, &shelf, &chart()));
    assert_eq!(viewed(&s), user("mine"));
    assert!(ready(&s).as_played);
    assert!(!s.entries().iter().any(|e| e.id == pinned));
    assert!(
        !s.notices().any(|n| matches!(n, Notice::Removed(_))),
        "{:?}",
        s.notices().collect::<Vec<_>>()
    );
}

#[test]
fn viewed_failure_keeps_the_view_and_recovery_clears_it() {
    let dir = tempfile::tempdir().unwrap();
    let a = write_named(dir.path(), "a", &flat_normal());
    let b = write_named(dir.path(), "b", &rules::tapestry());
    let c = write_named(dir.path(), "c", &rules::tapestry());
    let (_, report) = played(dir.path(), "tapestry");
    let mut shelf = shelf_of(dir.path(), "tapestry");
    let mut s = ResultScreen::new(&report, &shelf, &chart(), game::RECORDING_MEMORY);
    view(&mut s, &user("a"), &report);
    let was = ready(&s);
    common::rewrite(&a, "windows = [");
    shelf.check();
    s.sync(&report, &shelf, &chart());
    assert_eq!(viewed(&s), user("a"));
    assert_eq!(ready(&s), was);
    let e = s.file_error().unwrap().clone();
    assert_eq!(e.path, a);
    rewrite_preset(&a, &flat_normal());
    shelf.check();
    s.sync(&report, &shelf, &chart());
    assert_eq!(s.file_error(), None);
    assert_eq!(s.notices().count(), 0);
    assert_eq!(ready(&s), was);
    for p in [&a, &b, &c] {
        common::rewrite(p, "windows = [");
        shelf.check();
        s.sync(&report, &shelf, &chart());
    }
    let failed: Vec<_> = s
        .notices()
        .map(|n| match n {
            Notice::Failed(e) => e.path.clone(),
            other => panic!("{other:?}"),
        })
        .collect();
    assert_eq!(failed, [b, c]);
    assert_eq!(game::NOTICES, 2);
}

#[test]
fn result_cache_evicts_the_least_recently_viewed() {
    let dir = tempfile::tempdir().unwrap();
    let n = game::RESULT_CACHE + 1;
    for i in 0..n {
        let mut p = rules::tapestry();
        p.gauges[0].start = rules::GaugeValue(p.gauges[0].start.0 + i64::try_from(i).unwrap());
        write_named(dir.path(), &format!("p{i:02}"), &p);
    }
    let (loaded, report) = played(dir.path(), "tapestry");
    let mut s = ResultScreen::new(&report, loaded.shelf(), &chart(), game::RECORDING_MEMORY);
    view(&mut s, &user("p00"), &report);
    let base = s.evaluations();
    for _ in 1..n {
        s.step(1, &report, &chart());
        assert!(!ready(&s).as_played);
    }
    let last = user(&format!("p{:02}", n - 1));
    assert_eq!(viewed(&s), last);
    let evaluated = base + u64::try_from(n - 1).unwrap();
    assert_eq!(s.evaluations(), evaluated);
    assert_eq!(s.cached(), game::RESULT_CACHE);
    s.step(0, &report, &chart());
    assert_eq!(s.evaluations(), evaluated);
    s.step(-isize::try_from(n - 1).unwrap(), &report, &chart());
    assert_eq!(viewed(&s), user("p00"));
    assert_eq!(s.evaluations(), evaluated + 1);
    assert_eq!(s.cached(), game::RESULT_CACHE);
    s.step(isize::try_from(n - 1).unwrap(), &report, &chart());
    assert_eq!(viewed(&s), last);
    assert_eq!(s.evaluations(), evaluated + 1);
}

#[test]
fn duplicate_stem_beside_a_built_in_keeps_the_cursor() {
    let dir = tempfile::tempdir().unwrap();
    let presets = dir.path().join("presets");
    std::fs::create_dir_all(&presets).unwrap();
    std::fs::write(presets.join("tapestry.toml"), game::preset_to_toml(&late())).unwrap();
    let other = write_named(dir.path(), "other", &rules::tapestry());
    let (_, report) = played(dir.path(), "tapestry");
    let mut shelf = shelf_of(dir.path(), "tapestry");
    let mut s = ResultScreen::new(&report, &shelf, &chart(), game::RECORDING_MEMORY);
    let file = user("tapestry");
    let built_in = EntryId::BuiltIn("tapestry".to_owned());
    assert_eq!(viewed(&s), built_in);
    view(&mut s, &file, &report);
    assert!(matches!(s.status(), ViewStatus::CannotLoad(_)));
    for preset in [flat_normal(), late()] {
        rewrite_preset(&other, &preset);
        shelf.check();
        assert!(s.sync(&report, &shelf, &chart()));
        assert_eq!(viewed(&s), file);
    }
    let ids: Vec<_> = s.entries().iter().map(|e| e.id.clone()).collect();
    assert_eq!(ids.iter().filter(|id| **id == file).count(), 1);
    assert_eq!(ids.iter().filter(|id| **id == built_in).count(), 1);
    s.step(-(isize::try_from(ids.len()).unwrap()), &report, &chart());
    assert_eq!(viewed(&s), file);
}

#[test]
fn a_listing_failure_is_noticed_then_cleared() {
    let dir = tempfile::tempdir().unwrap();
    write_named(dir.path(), "other", &rules::tapestry());
    let (_, report) = played(dir.path(), "tapestry");
    let presets = dir.path().join("presets");
    let mut shelf = shelf_of(dir.path(), "tapestry");
    let mut s = ResultScreen::new(&report, &shelf, &chart(), game::RECORDING_MEMORY);
    let kept = presets.with_extension("kept");
    std::fs::rename(&presets, &kept).unwrap();
    std::fs::write(&presets, b"").unwrap();
    shelf.check();
    assert!(shelf.listing_error().is_some());
    assert!(s.sync(&report, &shelf, &chart()));
    assert!(matches!(
        s.notices().cloned().collect::<Vec<_>>()[..],
        [Notice::ListingFailed(_)]
    ));
    assert!(s.entries().iter().any(|e| e.id == user("other")));
    std::fs::remove_file(&presets).unwrap();
    std::fs::rename(&kept, &presets).unwrap();
    shelf.check();
    assert!(s.sync(&report, &shelf, &chart()));
    assert_eq!(s.notices().count(), 0);
    assert!(ready(&s).as_played);
}

#[test]
fn a_standing_listing_failure_shows_on_result_entry() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("presets"), b"").unwrap();
    let opened = shelf_of(dir.path(), "tapestry");
    assert_eq!(
        opened.listing_error().map(|e| &e.path),
        Some(&dir.path().join("presets"))
    );
    assert_eq!(opened.revision(), 0);
    let (loaded, report) = played(dir.path(), "tapestry");
    assert!(loaded.shelf().listing_error().is_some());
    let s = ResultScreen::new(&report, loaded.shelf(), &chart(), game::RECORDING_MEMORY);
    let notices: Vec<Notice> = s.notices().cloned().collect();
    let [Notice::ListingFailed(e)] = &notices[..] else {
        panic!("{notices:?}");
    };
    assert_eq!(e.path, dir.path().join("presets"));
    assert!(ready(&s).as_played);
}

#[test]
fn what_ifs_are_condensed_on_the_as_played_axis() {
    let dir = tempfile::tempdir().unwrap();
    write_named(dir.path(), "same", &rules::tapestry());
    write_named(dir.path(), "late", &late());
    let (loaded, report) = played(dir.path(), "tapestry");
    let mut s = ResultScreen::new(&report, loaded.shelf(), &chart(), game::RECORDING_MEMORY);
    let own = ready(&s);
    assert!(own.as_played);
    let played = report.result.as_ref().unwrap().evaluation.as_ref().unwrap();
    let axis = s.axis().unwrap();
    assert_eq!(
        axis,
        game::Axis {
            origin: TimeUs(0),
            end: played.final_deadline,
        }
    );
    assert_eq!(own.graphs.timing.samples(), 1);
    let normal = own.graphs.traces[0].unwrap();
    let start = rules::tapestry().gauges[0].start;
    assert!(normal.columns.iter().any(|c| c.high > start));
    assert!(normal.columns.iter().any(|c| c.low < c.high));

    view(&mut s, &user("same"), &report);
    let same = ready(&s);
    assert!(!same.as_played);
    assert_eq!(same.graphs, own.graphs);
    assert_eq!(same.gauges, own.gauges);

    view(&mut s, &user("late"), &report);
    let at_late = ready(&s);
    let preset = s.viewed().unwrap().preset.clone().unwrap();
    let ctx = game::ResultContext {
        record: report.record.as_ref().unwrap(),
        chart: &chart(),
        preset: &report.preset,
        live: &report.live,
        tally: &report.tally,
    };
    let r = game::ReEvaluate::under(&ctx, &preset).unwrap();
    assert!(r.evaluation.final_deadline > axis.end);
    let own_axis = game::Axis {
        end: r.evaluation.final_deadline,
        ..axis
    };
    for (i, g) in r.evaluation.gauges.iter().enumerate() {
        let mut on_play = [normal.columns[0]; game::GRAPH_COLUMNS];
        let mut on_own = on_play;
        game::condense(g, axis, &mut on_play);
        game::condense(g, own_axis, &mut on_own);
        assert_eq!(at_late.graphs.traces[i].unwrap().columns, on_play);
        if i == 0 {
            assert_ne!(on_play, on_own);
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum Event {
    QuitKey,
    Retry,
    Close,
    FocusLoss,
}

type Went = (PlayEnd, Option<AbortCause>, bool, usize, usize, game::Leave);

fn went(event: Event, at: i64) -> Went {
    let dir = tempfile::tempdir().unwrap();
    let mut loaded = loaded(dir.path());
    let mut items = vec![key(9_303_000, Z, 1), key(9_353_000, Z, 0)];
    let mut commands = vec![(20_000_000, Command::Quit)];
    let mut quit_at = 21_000_000;
    match event {
        Event::QuitKey => commands.push((at, Command::Quit)),
        Event::Retry => commands.push((at, Command::Retry)),
        Event::Close => quit_at = at,
        Event::FocusLoss => items.push(ScriptItem {
            at: TimeUs(at),
            action: Action::FocusLoss,
        }),
    }
    let mut rig = Fake::new(items, &commands, quit_at);
    rig.tail_waits = 2_000;
    let left = game::live::run_chart(&mut loaded, &mut rig).unwrap();
    let one = &rig.reports[0];
    (
        one.end,
        one.tail_cut,
        one.tail_skipped,
        rig.reports.len(),
        rig.shows,
        left,
    )
}

#[test]
fn every_state_and_event_of_a_play() {
    use game::Leave::{Back, Quit};
    let aborted = PlayEnd::Aborted;
    let done = PlayEnd::Completed;
    for (state, at, quit_shows) in [("ready", 7_800_000, 0), ("playing", 9_500_000, 1)] {
        let cases = [
            (
                Event::QuitKey,
                (aborted(AbortCause::Quit), None, false, 1, quit_shows, Back),
            ),
            (
                Event::Retry,
                (aborted(AbortCause::Retry), None, false, 2, 1, Back),
            ),
            (
                Event::Close,
                (aborted(AbortCause::Quit), None, false, 1, 0, Quit),
            ),
            (
                Event::FocusLoss,
                (aborted(AbortCause::FocusLoss), None, false, 1, 1, Back),
            ),
        ];
        for (event, expected) in cases {
            assert_eq!(went(event, at), expected, "{state}, {event:?}");
        }
    }
    let tail = [
        (Event::QuitKey, (done, None, true, 1, 1, Back)),
        (
            Event::Retry,
            (done, Some(AbortCause::Retry), false, 2, 1, Back),
        ),
        (
            Event::Close,
            (done, Some(AbortCause::Quit), false, 1, 0, Quit),
        ),
        (
            Event::FocusLoss,
            (done, Some(AbortCause::FocusLoss), false, 1, 1, Back),
        ),
    ];
    for (event, expected) in tail {
        assert_eq!(went(event, 10_100_000), expected, "tail, {event:?}");
    }
}

#[test]
fn the_quit_key_shows_the_result_from_the_charts_start() {
    for (at, shown) in [(8_299_000, None), (8_300_000, Some(9_300_000))] {
        let dir = tempfile::tempdir().unwrap();
        let mut loaded = loaded(dir.path());
        let items = vec![key(9_303_000, Z, 1), key(9_353_000, Z, 0)];
        let commands = [(at, Command::Quit), (15_000_000, Command::Quit)];
        let mut rig = Fake::new(items, &commands, i64::MAX);
        let left = game::live::run_chart(&mut loaded, &mut rig).unwrap();
        assert_eq!(left, game::Leave::Back, "{at}");
        let [one] = &rig.reports[..] else {
            panic!("{at}: {} plays", rig.reports.len());
        };
        assert_eq!(one.end, PlayEnd::Aborted(AbortCause::Quit), "{at}");
        assert_eq!(rig.shown_at.first().copied(), shown, "{at}");
        assert_eq!(status(one).end, replay::EndStatus::EndedMidway, "{at}");
        if shown.is_some() {
            assert!(rig.clock.now().0 >= 15_000_000, "{}", rig.clock.now().0);
            let result = one.result.as_ref().unwrap();
            let evaluation = result.evaluation.as_ref().unwrap();
            assert!(
                evaluation.gauges.iter().all(|g| !g.cleared),
                "{evaluation:?}"
            );
        }
    }
}

#[test]
fn a_quit_during_close_after_an_abort_shows_the_result() {
    let dir = tempfile::tempdir().unwrap();
    let mut loaded = loaded(dir.path());
    let items = vec![
        key(9_303_000, Z, 1),
        key(9_353_000, Z, 0),
        ScriptItem {
            at: TimeUs(9_500_000),
            action: Action::FocusLoss,
        },
    ];
    let mut rig = Fake::new(items, &[(15_000_000, Command::Quit)], i64::MAX);
    rig.in_close = Some(Command::Quit);
    let left = game::live::run_chart(&mut loaded, &mut rig).unwrap();
    assert_eq!(left, game::Leave::Back);
    let [one] = &rig.reports[..] else {
        panic!("{} plays", rig.reports.len());
    };
    assert_eq!(one.end, PlayEnd::Aborted(AbortCause::FocusLoss));
    assert_eq!(rig.shows, 1);
    assert!(rig.clock.now().0 >= 15_000_000, "{}", rig.clock.now().0);
}

#[test]
fn a_quit_in_the_tail_stops_the_audio_and_shows_the_result_at_once() {
    let dir = tempfile::tempdir().unwrap();
    let mut loaded = loaded(dir.path());
    let items = vec![key(9_303_000, Z, 1), key(9_353_000, Z, 0)];
    let commands = [(10_100_000, Command::Quit), (10_500_000, Command::Quit)];
    let mut rig = Fake::new(items, &commands, i64::MAX);
    rig.tail_waits = 2_000;
    let left = game::live::run_chart(&mut loaded, &mut rig).unwrap();
    assert_eq!(left, game::Leave::Back);
    let [one] = &rig.reports[..] else {
        panic!("{} plays", rig.reports.len());
    };
    assert_eq!((one.end, one.tail_cut), (PlayEnd::Completed, None));
    assert!(one.tail_skipped);
    assert_eq!(rig.cancels, 1);
    assert_eq!(rig.shown_at.first(), Some(&10_100_000));
    assert!(matches!(one.saved, Some(Ok(_))), "{:?}", one.saved);
    assert_eq!(status(one).end, replay::EndStatus::PlayedToEnd);
    assert_eq!((rig.readies, rig.closings.len()), (1, 0));
}

#[test]
fn a_quit_during_close_after_completion_skips_to_the_result() {
    let dir = tempfile::tempdir().unwrap();
    let mut loaded = loaded(dir.path());
    let items = vec![key(9_303_000, Z, 1), key(9_353_000, Z, 0)];
    let mut rig = Fake::new(items, &[(10_500_000, Command::Quit)], i64::MAX);
    rig.tail_waits = 2_000;
    rig.in_close = Some(Command::Quit);
    let left = game::live::run_chart(&mut loaded, &mut rig).unwrap();
    assert_eq!(left, game::Leave::Back);
    let one = &rig.reports[0];
    assert_eq!(one.end, PlayEnd::Completed);
    assert!(one.tail_skipped);
    assert_eq!((rig.cancels, rig.shows), (1, 1));
}

struct QuitWhileSaving(std::sync::Arc<std::sync::Mutex<Vec<Command>>>);

impl game::RecordSink for QuitWhileSaving {
    fn save(&mut self, _rec: &replay::PlayRecord) -> Result<game::RecordRef, game::SaveError> {
        self.0.lock().unwrap().push(Command::Quit);
        Ok(game::RecordRef {
            path: "pressed.tprl".into(),
        })
    }
}

#[test]
fn a_quit_during_the_save_shows_the_result() {
    for (abort, end) in [
        (None, PlayEnd::Completed),
        (Some(9_500_000), PlayEnd::Aborted(AbortCause::Quit)),
    ] {
        quit_during_the_save(abort, end);
    }
}

fn quit_during_the_save(abort: Option<i64>, end: PlayEnd) {
    let dir = tempfile::tempdir().unwrap();
    let root = DataRoot::new(dir.path().to_owned());
    let settings = tapestry_settings(&root);
    let chart_path = dir.path().join("play.chart");
    std::fs::write(&chart_path, b"built in code").unwrap();
    let pressed = std::sync::Arc::default();
    let parts = Parts {
        ingest: Box::new(Built(chart())),
        records: Some(Box::new(QuitWhileSaving(std::sync::Arc::clone(&pressed)))),
        ..Parts::standard(&root, &settings.player)
    };
    let config = SessionConfig {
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
    };
    let mut loaded = Loaded::load(root, settings, &chart_path, config, parts).unwrap();
    let items = vec![key(9_303_000, Z, 1), key(9_353_000, Z, 0)];
    let mut commands = vec![(16_000_000, Command::Quit)];
    commands.extend(abort.map(|at| (at, Command::Quit)));
    let mut rig = Fake::new(items, &commands, i64::MAX);
    rig.pressed = pressed;
    let left = game::live::run_chart(&mut loaded, &mut rig).unwrap();
    assert_eq!(left, game::Leave::Back, "{end:?}");
    let [one] = &rig.reports[..] else {
        panic!("{end:?}: {} plays", rig.reports.len());
    };
    assert_eq!((one.end, one.tail_cut), (end, None));
    assert!(matches!(one.saved, Some(Ok(_))), "{end:?}: {:?}", one.saved);
    assert_eq!(rig.shows, 1, "{end:?}");
    assert!(rig.pressed.lock().unwrap().is_empty(), "{end:?}");
    assert!(
        rig.clock.now().0 >= 16_000_000,
        "{end:?}: {}",
        rig.clock.now().0
    );
}

struct BlockedSave {
    began: std::sync::mpsc::SyncSender<()>,
    release: std::sync::mpsc::Receiver<()>,
}

impl game::RecordSink for BlockedSave {
    fn save(&mut self, _rec: &replay::PlayRecord) -> Result<game::RecordRef, game::SaveError> {
        self.began.send(()).unwrap();
        self.release.recv().unwrap();
        Ok(game::RecordRef {
            path: "blocked.tprl".into(),
        })
    }
}

const FRESH_AT: i64 = 17_000_000;
const LEAVE_AT: i64 = 25_000_000;

fn with_blocked_save(
    rig: &mut Fake,
    during_save: impl FnOnce() + Send,
) -> (game::Leave, Vec<SessionEvent>) {
    let (left, events) = try_with_blocked_save(rig, during_save);
    (left.unwrap(), events)
}

fn try_with_blocked_save(
    rig: &mut Fake,
    during_save: impl FnOnce() + Send,
) -> (
    Result<game::Leave, LiveError<SurfaceLost>>,
    Vec<SessionEvent>,
) {
    let dir = tempfile::tempdir().unwrap();
    let events = Events::default();
    let (began, saving) = std::sync::mpsc::sync_channel(0);
    let (release, released) = std::sync::mpsc::sync_channel(0);
    std::thread::scope(|s| {
        s.spawn(move || {
            saving.recv().unwrap();
            during_save();
            release.send(()).unwrap();
            while saving.recv().is_ok() {
                release.send(()).unwrap();
            }
        });
        let mut loaded = closing_loaded_with(
            dir.path(),
            chart(),
            0,
            FailureAction::PlayToEnd,
            &events,
            None,
            TimeUs(1_000 * MS),
            |p| Parts {
                records: Some(Box::new(BlockedSave {
                    began,
                    release: released,
                })),
                ..p
            },
        );
        let left = game::live::run_chart(&mut loaded, rig);
        (left, events.all())
    })
}

fn result_of(events: &[SessionEvent], attempt: u32) -> bool {
    events.contains(&SessionEvent::Result { attempt })
}

fn saved(report: &PlayReport) -> bool {
    matches!(report.saved, Some(Ok(_)))
}

fn withdrawn(rig: &Fake) -> usize {
    rig.withdrawn.load(std::sync::atomic::Ordering::SeqCst)
}

#[test]
fn a_quit_during_a_blocked_save_completes_it_and_shows_the_result() {
    for case in ["quit", "back"] {
        let mut rig = Fake::new(Vec::new(), &[(LEAVE_AT, Command::Quit)], i64::MAX);
        let pressed = std::sync::Arc::clone(&rig.pressed);
        let menu = std::sync::Arc::clone(&rig.menu_pressed);
        let (left, events) = with_blocked_save(&mut rig, move || {
            if case == "quit" {
                pressed.lock().unwrap().push(Command::Quit);
            } else {
                menu.lock().unwrap().push(game::MenuCommand::Back);
            }
        });
        assert_eq!(left, game::Leave::Back, "{case}");
        let [one] = &rig.reports[..] else {
            panic!("{case}: {} plays", rig.reports.len());
        };
        assert!(saved(one), "{case}: {:?}", one.saved);
        assert_eq!(rig.preps.len(), 1, "{case}");
        assert_eq!(rig.shows, 1, "{case}");
        assert_eq!(withdrawn(&rig), 0, "{case}");
        assert_eq!(rig.withdraw_calls, 0, "{case}");
        assert_eq!(rig.compared, 1, "{case}");
        assert_eq!(rig.accepted, [game::MenuCommand::Back], "{case}");
        assert_eq!(
            events.last(),
            Some(&SessionEvent::Result { attempt: 1 }),
            "{case}"
        );
        assert!(rig.clock.now().0 >= LEAVE_AT, "{case}");
    }
}

#[test]
fn a_retry_during_a_blocked_save_completes_it_and_retries() {
    let mut rig = Fake::new(Vec::new(), &[(30_000_000, Command::Quit)], i64::MAX);
    let pressed = std::sync::Arc::clone(&rig.pressed);
    let (left, events) = with_blocked_save(&mut rig, move || {
        pressed.lock().unwrap().push(Command::Retry);
    });
    assert_eq!(left, game::Leave::Back);
    let [one, two] = &rig.reports[..] else {
        panic!("{} plays", rig.reports.len());
    };
    assert!(saved(one) && saved(two));
    assert_eq!(one.end, PlayEnd::Completed);
    assert_eq!(rig.attempts.len(), 2);
    assert_eq!((rig.preps.len(), rig.shows), (1, 1));
    assert!(!result_of(&events, 1));
    assert!(result_of(&events, 2));
}

#[test]
fn a_fresh_command_during_the_preparation_withdraws_it() {
    use game::MenuCommand::Back;
    for case in ["quit after a quit in the save", "back", "retry"] {
        let gate = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let mut commands = vec![(LEAVE_AT, Command::Quit)];
        match case {
            "back" => {}
            "retry" => commands.push((FRESH_AT, Command::Retry)),
            _ => commands.push((FRESH_AT, Command::Quit)),
        }
        let mut rig = Fake::new(Vec::new(), &commands, i64::MAX);
        rig.prep_gate = Some(std::sync::Arc::clone(&gate));
        if case == "back" {
            rig.menu = vec![(FRESH_AT, Back)];
        }
        if case == "retry" {
            let open = std::sync::Arc::clone(&gate);
            rig.at.push((
                FRESH_AT + 1,
                Box::new(move || open.store(true, std::sync::atomic::Ordering::SeqCst)),
            ));
        }
        let pressed = std::sync::Arc::clone(&rig.pressed);
        let quit_in_save = case.starts_with("quit");
        let (left, events) = with_blocked_save(&mut rig, move || {
            if quit_in_save {
                pressed.lock().unwrap().push(Command::Quit);
            }
        });
        assert_eq!(left, game::Leave::Back, "{case}");
        assert!(saved(&rig.reports[0]), "{case}");
        assert!(!result_of(&events, 1), "{case}");
        assert_eq!(withdrawn(&rig), 1, "{case}");
        assert_eq!(rig.withdraw_calls, 1, "{case}");
        assert!(rig.preps[0] < FRESH_AT, "{case}");
        if case == "retry" {
            assert_eq!((rig.reports.len(), rig.attempts.len()), (2, 2));
            assert!(saved(&rig.reports[1]));
            assert_eq!((rig.preps.len(), rig.shows), (2, 1));
            assert!(result_of(&events, 2));
            assert!(rig.screens[0].0 > FRESH_AT);
        } else {
            assert_eq!(rig.reports.len(), 1, "{case}");
            assert_eq!(rig.shows, 0, "{case}");
            let now = rig.clock.now().0;
            assert!((FRESH_AT..LEAVE_AT).contains(&now), "{case}: {now}");
        }
    }
}

#[test]
fn a_command_during_the_ready_poll_is_served_before_the_result() {
    for (pressed, plays, leave) in [
        (FirstPoll::Command(Command::Quit), 1, game::Leave::Back),
        (FirstPoll::Command(Command::Retry), 2, game::Leave::Back),
        (
            FirstPoll::Menu(game::MenuCommand::Back),
            1,
            game::Leave::Back,
        ),
        (FirstPoll::Close, 1, game::Leave::Quit),
    ] {
        let mut rig = Fake::new(Vec::new(), &[(30_000_000, Command::Quit)], i64::MAX);
        rig.in_first_poll = Some(pressed);
        let (left, events) = with_blocked_save(&mut rig, || {});
        assert_eq!(left, leave, "{pressed:?}");
        assert_eq!(rig.reports.len(), plays, "{pressed:?}");
        assert!(saved(&rig.reports[0]), "{pressed:?}");
        assert!(!result_of(&events, 1), "{pressed:?}");
        assert_eq!(rig.shows, plays - 1, "{pressed:?}");
        assert_eq!(result_of(&events, 2), plays == 2, "{pressed:?}");
    }
}

struct BlockedLookup {
    began: std::sync::mpsc::SyncSender<()>,
    release: std::sync::mpsc::Receiver<()>,
    begun: bool,
}

impl game::RecordSink for BlockedLookup {
    fn save(&mut self, _rec: &replay::PlayRecord) -> Result<game::RecordRef, game::SaveError> {
        Ok(game::RecordRef {
            path: "saved.tprl".into(),
        })
    }

    fn best_before(&mut self, _: &game::BestKey, _: &rules::RulePreset) -> game::BestLookup {
        if !std::mem::replace(&mut self.begun, true) {
            return game::BestLookup::KnownEmpty;
        }
        self.began.send(()).unwrap();
        self.release.recv().unwrap();
        game::BestLookup::KnownEmpty
    }
}

#[test]
fn a_fresh_command_during_the_best_read_withdraws_the_result() {
    for case in ["back", "quit", "retry"] {
        let mut rig = Fake::new(Vec::new(), &[(LEAVE_AT, Command::Quit)], i64::MAX);
        let pressed = std::sync::Arc::clone(&rig.pressed);
        let menu = std::sync::Arc::clone(&rig.menu_pressed);
        let dir = tempfile::tempdir().unwrap();
        let events = Events::default();
        let (began, reading) = std::sync::mpsc::sync_channel(0);
        let (release, released) = std::sync::mpsc::sync_channel(0);
        let left = std::thread::scope(|s| {
            s.spawn(move || {
                reading.recv().unwrap();
                match case {
                    "back" => menu.lock().unwrap().push(game::MenuCommand::Back),
                    "quit" => pressed.lock().unwrap().push(Command::Quit),
                    _ => pressed.lock().unwrap().push(Command::Retry),
                }
                release.send(()).unwrap();
                while reading.recv().is_ok() {
                    release.send(()).unwrap();
                }
            });
            let mut loaded = closing_loaded_with(
                dir.path(),
                chart(),
                0,
                FailureAction::PlayToEnd,
                &events,
                None,
                TimeUs(1_000 * MS),
                |p| Parts {
                    records: Some(Box::new(BlockedLookup {
                        began,
                        release: released,
                        begun: false,
                    })),
                    ..p
                },
            );
            game::live::run_chart(&mut loaded, &mut rig)
        });
        let events = events.all();
        assert_eq!(left.unwrap(), game::Leave::Back, "{case}");
        assert!(saved(&rig.reports[0]), "{case}");
        assert!(!result_of(&events, 1), "{case}");
        assert_eq!(withdrawn(&rig), 1, "{case}");
        assert_eq!(rig.withdraw_calls, 1, "{case}");
        assert_eq!(rig.compared, usize::from(case == "retry"), "{case}");
        if case == "retry" {
            assert_eq!(rig.reports.len(), 2);
            assert_eq!(rig.shows, 1);
            assert!(result_of(&events, 2));
        } else {
            assert_eq!(rig.reports.len(), 1, "{case}");
            assert_eq!(rig.shows, 0, "{case}");
            assert!(rig.clock.now().0 < LEAVE_AT, "{case}");
        }
    }
}

#[test]
fn a_command_during_a_screen_rebuild_is_served_before_the_result() {
    for (pressed, plays, leave) in [
        (FirstPoll::Command(Command::Quit), 1, game::Leave::Back),
        (
            FirstPoll::Menu(game::MenuCommand::Back),
            1,
            game::Leave::Back,
        ),
        (FirstPoll::Command(Command::Retry), 2, game::Leave::Back),
        (FirstPoll::Close, 1, game::Leave::Quit),
    ] {
        let mut rig = Fake::new(Vec::new(), &[(30_000_000, Command::Quit)], i64::MAX);
        rig.in_first_poll = Some(FirstPoll::ScreenFails);
        rig.in_rebuild = Some(pressed);
        let (left, events) = with_blocked_save(&mut rig, || {});
        assert_eq!(left, leave, "{pressed:?}");
        assert!(rig.screen_at.len() >= 2, "{pressed:?}");
        assert!(rig.screen_at[1] >= rig.preps[0], "{pressed:?}");
        assert_eq!(rig.reports.len(), plays, "{pressed:?}");
        assert!(saved(&rig.reports[0]), "{pressed:?}");
        assert!(!result_of(&events, 1), "{pressed:?}");
        assert_eq!(rig.shows, plays - 1, "{pressed:?}");
        assert_eq!(result_of(&events, 2), plays == 2, "{pressed:?}");
    }
}

#[test]
fn a_window_close_during_the_preparation_ends_the_run() {
    let gate = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let mut rig = Fake::new(Vec::new(), &[], FRESH_AT);
    rig.prep_gate = Some(gate);
    let (left, events) = with_blocked_save(&mut rig, || {});
    assert_eq!(left, game::Leave::Quit);
    assert!(saved(&rig.reports[0]));
    assert!(rig.preps[0] < FRESH_AT);
    assert_eq!(withdrawn(&rig), 1);
    assert_eq!(rig.shows, 0);
    assert!(!result_of(&events, 1));
    assert_eq!(rig.clock.now().0, FRESH_AT);
}

#[test]
fn a_screen_failure_during_the_preparation_rebuilds_it_first() {
    for rebuilt in [true, false] {
        let gate = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let mut rig = Fake::new(Vec::new(), &[(LEAVE_AT, Command::Quit)], i64::MAX);
        rig.prep_gate = Some(std::sync::Arc::clone(&gate));
        rig.screen_fails_at = FRESH_AT;
        if !rebuilt {
            rig.prepare_fails_from = 2;
        }
        rig.at.push((
            FRESH_AT + 10_000,
            Box::new(move || gate.store(true, std::sync::atomic::Ordering::SeqCst)),
        ));
        let (left, events) = try_with_blocked_save(&mut rig, || {});
        assert_eq!(rig.screen_at.len(), 2, "{rebuilt}");
        let at = rig.screen_at[1];
        assert!(
            (FRESH_AT..FRESH_AT + 10_000).contains(&at),
            "{rebuilt}: {at}"
        );
        assert!(rig.poll_deadlines.len() > 1, "{rebuilt}");
        for &(now, deadline) in &rig.poll_deadlines {
            assert_eq!(deadline, now + game::IDLE_WAIT.0, "{rebuilt}");
        }
        if rebuilt {
            assert_eq!(left.unwrap(), game::Leave::Back);
            assert_eq!(rig.shows, 1);
            assert!(rig.shown_at[0] > at);
            assert!(result_of(&events, 1));
        } else {
            assert!(matches!(left, Err(LiveError::Screen(SurfaceLost))));
            assert_eq!(rig.shows, 0);
            assert!(!result_of(&events, 1));
        }
        assert!(saved(&rig.reports[0]), "{rebuilt}");
    }
}

#[test]
fn a_preset_step_during_the_preparation_is_dropped() {
    use game::MenuCommand::{NextPreset, PrevPreset};
    let gate = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let mut rig = Fake::new(Vec::new(), &[(LEAVE_AT, Command::Quit)], i64::MAX);
    rig.prep_gate = Some(std::sync::Arc::clone(&gate));
    rig.menu = vec![
        (FRESH_AT, NextPreset),
        (FRESH_AT, PrevPreset),
        (FRESH_AT, NextPreset),
    ];
    rig.at.push((
        FRESH_AT + 1,
        Box::new(move || gate.store(true, std::sync::atomic::Ordering::SeqCst)),
    ));
    let (left, events) = with_blocked_save(&mut rig, || {});
    assert_eq!(left, game::Leave::Back);
    assert!(result_of(&events, 1));
    assert_eq!(rig.shows, 1);
    let (at, first) = &rig.screens[0];
    assert!(*at > FRESH_AT);
    assert_eq!(viewed(first), EntryId::BuiltIn("tapestry".to_owned()));
    assert_eq!(withdrawn(&rig), 0);
}

#[test]
fn the_attempt_is_prepared_after_the_preset_refresh_and_before_loading_ends() {
    let dir = tempfile::tempdir().unwrap();
    let mut loaded = loaded(dir.path());
    let items = vec![key(9_303_000, Z, 1), key(9_353_000, Z, 0)];
    let mut rig = Fake::new(items, &[(9_500_000, Command::Retry)], 12_500_000);
    game::live::run_chart(&mut loaded, &mut rig).unwrap();
    let one = [
        "screen",
        "before play",
        "audio",
        "attempt",
        "ready",
        "commit",
        "end loading",
        "open",
    ];
    assert_eq!(rig.steps, [one, one].concat());
    assert_eq!(
        rig.attempts.iter().map(|a| a.number).collect::<Vec<_>>(),
        [1, 2]
    );
}

const STANDARD_ATTEMPT: [&str; 8] = [
    "screen",
    "before play",
    "audio",
    "attempt",
    "ready",
    "commit",
    "end loading",
    "open",
];

fn noting_loaded(
    dir: &Path,
    order: &std::sync::Arc<std::sync::Mutex<Vec<&'static str>>>,
) -> Loaded {
    let root = DataRoot::new(dir.to_owned());
    let mut settings = tapestry_settings(&root);
    settings.device.input_offset_us = OFFSET;
    let chart_path = dir.join("play.chart");
    std::fs::write(&chart_path, b"built in code").unwrap();
    let parts = Parts {
        ingest: Box::new(Built(chart())),
        records: Some(Box::new(NotingSink(std::sync::Arc::clone(order)))),
        ..Parts::standard(&root, &settings.player)
    };
    let config = SessionConfig {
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
    };
    Loaded::load(root, settings, &chart_path, config, parts).unwrap()
}

#[test]
fn a_completed_first_play_then_result_retry_opens_once_each() {
    let dir = tempfile::tempdir().unwrap();
    let order = std::sync::Arc::default();
    let mut loaded = noting_loaded(dir.path(), &order);
    let items = vec![key(9_303_000, Z, 1), key(9_353_000, Z, 0)];
    let mut rig = Fake::new(items, &[(15_600_000, Command::Retry)], 25_000_000);
    rig.order = std::sync::Arc::clone(&order);
    let left = game::live::run_chart(&mut loaded, &mut rig).unwrap();
    assert_eq!(left, game::Leave::Quit);
    assert_eq!(rig.steps, [STANDARD_ATTEMPT, STANDARD_ATTEMPT].concat());
    assert_eq!(rig.opens, 2);
    assert_eq!(rig.begun.len(), 2);
    assert_eq!(
        rig.attempts.iter().map(|a| a.number).collect::<Vec<_>>(),
        [1, 2]
    );
    assert_eq!(
        *order.lock().unwrap(),
        ["play over", "saved", "ended", "play over", "saved", "ended"]
    );
    let [one, two] = &rig.reports[..] else {
        panic!("{} plays", rig.reports.len());
    };
    assert_eq!((one.end, two.end), (PlayEnd::Completed, PlayEnd::Completed));
    assert_eq!(rig.preps.len(), 2);
    assert_eq!(rig.accepted, [game::MenuCommand::Retry]);
    assert_eq!(
        rig.served.iter().map(|&(c, _)| c).collect::<Vec<_>>(),
        [game::MenuCommand::Retry]
    );
}

#[test]
fn an_immediate_play_retry_uses_the_standard_opening() {
    let dir = tempfile::tempdir().unwrap();
    let order = std::sync::Arc::default();
    let mut loaded = noting_loaded(dir.path(), &order);
    let items = vec![key(9_303_000, Z, 1), key(9_353_000, Z, 0)];
    let mut rig = Fake::new(items, &[(9_500_000, Command::Retry)], 20_000_000);
    rig.order = std::sync::Arc::clone(&order);
    let left = game::live::run_chart(&mut loaded, &mut rig).unwrap();
    assert_eq!(left, game::Leave::Quit);
    assert_eq!(rig.steps, [STANDARD_ATTEMPT, STANDARD_ATTEMPT].concat());
    assert_eq!(rig.opens, 2);
    assert_eq!(rig.begun.len(), 2);
    assert_eq!(
        rig.attempts.iter().map(|a| a.number).collect::<Vec<_>>(),
        [1, 2]
    );
    assert_eq!(
        *order.lock().unwrap(),
        ["play over", "saved", "ended", "play over", "saved", "ended"]
    );
    let [one, two] = &rig.reports[..] else {
        panic!("{} plays", rig.reports.len());
    };
    assert_eq!(one.end, PlayEnd::Aborted(AbortCause::Retry));
    assert_eq!(two.end, PlayEnd::Completed);
    let [prep] = rig.preps[..] else {
        panic!("{:?}", rig.preps);
    };
    assert!(prep > rig.origins[1].0, "{prep} {:?}", rig.origins);
    assert!(rig.accepted.is_empty(), "{:?}", rig.accepted);
}

fn retried_with_cutoff(
    script: CutoffScript,
) -> (Fake, Result<game::Leave, LiveError<SurfaceLost>>) {
    let dir = tempfile::tempdir().unwrap();
    let mut loaded = loaded(dir.path());
    let items = vec![key(9_303_000, Z, 1), key(9_353_000, Z, 0)];
    let mut rig = Fake::new(items, &[(9_500_000, Command::Retry)], 20_000_000);
    rig.cutoff = Some(script);
    let ran = game::live::run_chart(&mut loaded, &mut rig);
    (rig, ran)
}

const RETRY_TO_END_LOADING: [&str; 7] = [
    "screen",
    "before play",
    "audio",
    "attempt",
    "ready",
    "commit",
    "end loading",
];

fn assert_sliced(rig: &Fake, n: usize) -> Vec<i64> {
    let asks = rig.cutoff.as_ref().unwrap().asks.clone();
    assert_eq!(asks.len(), n, "{:?}", rig.steps);
    assert!(asks.windows(2).all(|w| w[1] - w[0] == 10_000), "{asks:?}");
    asks
}

#[test]
fn a_retry_waits_for_the_cutoff_then_looks_last() {
    for quit in [false, true] {
        let with = quit.then_some(FirstPoll::Command(Command::Quit));
        let (rig, ran) = retried_with_cutoff(CutoffScript::new(2, 3, CutoffEnd::CutOff, with));
        let left = if quit {
            game::Leave::Back
        } else {
            game::Leave::Quit
        };
        assert_eq!(ran.unwrap(), left, "{quit}");
        let waited = [
            &RETRY_TO_END_LOADING[..],
            &["cutoff", "cutoff", "cutoff", "cutoff"],
        ]
        .concat();
        let asks = assert_sliced(&rig, 4);
        if quit {
            assert_eq!(rig.steps, [&STANDARD_ATTEMPT[..], &waited[..]].concat());
            assert_eq!(rig.opens, 1);
        } else {
            assert_eq!(
                rig.steps,
                [&STANDARD_ATTEMPT[..], &waited[..], &["open"]].concat()
            );
            assert_eq!(rig.origins[1].0, asks[3] + 1_000_000);
        }
    }
}

#[test]
fn a_quit_or_close_while_a_retrys_cutoff_waits_leaves_it() {
    for (case, what, left) in [
        (
            "quit key",
            FirstPoll::Command(Command::Quit),
            game::Leave::Back,
        ),
        ("close", FirstPoll::Close, game::Leave::Quit),
    ] {
        let script = CutoffScript::new(2, 2, CutoffEnd::Waits, Some(what));
        let (rig, ran) = retried_with_cutoff(script);
        assert_eq!(ran.unwrap(), left, "{case}");
        assert_sliced(&rig, 3);
        assert!(
            rig.steps
                .ends_with(&["end loading", "cutoff", "cutoff", "cutoff"]),
            "{case}: {:?}",
            rig.steps
        );
        assert_eq!(rig.opens, 1, "{case}");
        if case == "quit key" {
            assert!(rig.commands.is_empty(), "the quit was not taken");
        }
    }
}

#[test]
fn a_lost_or_failed_screen_while_a_retrys_cutoff_waits_ends_the_run() {
    for (case, end, with) in [
        ("lost", CutoffEnd::Lost, None),
        ("failed", CutoffEnd::Waits, Some(FirstPoll::ScreenFails)),
    ] {
        let (rig, ran) = retried_with_cutoff(CutoffScript::new(2, 2, end, with));
        if case == "lost" {
            assert!(
                matches!(ran, Err(LiveError::Screen(SurfaceLost))),
                "{case}: {ran:?}"
            );
        } else {
            assert!(matches!(ran, Err(LiveError::ScreenLost)), "{case}: {ran:?}");
        }
        assert_sliced(&rig, 3);
        assert!(
            rig.steps
                .ends_with(&["end loading", "cutoff", "cutoff", "cutoff"]),
            "{case}: {:?}",
            rig.steps
        );
        assert_eq!(rig.opens, 1, "{case}");
    }
}

#[test]
fn live_play_keeps_its_one_attempt_wrapper() {
    let dir = tempfile::tempdir().unwrap();
    let order = std::sync::Arc::default();
    let mut loaded = noting_loaded(dir.path(), &order);
    let items = vec![key(9_303_000, Z, 1), key(9_353_000, Z, 0)];
    let mut rig = Fake::new(items, &[(9_500_000, Command::Retry)], i64::MAX);
    rig.order = std::sync::Arc::clone(&order);
    let report = game::live::play(&mut loaded, &mut rig).unwrap().unwrap();
    assert_eq!(report.end, PlayEnd::Aborted(AbortCause::Retry));
    assert_eq!(report.attempt, 1);
    assert_eq!(rig.steps, STANDARD_ATTEMPT);
    assert_eq!(rig.opens, 1);
    assert_eq!(rig.begun.len(), 1);
    assert_eq!(*order.lock().unwrap(), ["play over", "saved"]);
    assert!(rig.reports.is_empty());
    assert!(rig.preps.is_empty(), "{:?}", rig.preps);
    assert_eq!(rig.shows, 0);
    assert_eq!(loaded.attempt().number, 1);
}

struct ShownGauge(std::sync::Arc<std::sync::atomic::AtomicUsize>);

impl game::SessionPolicy for ShownGauge {
    fn id(&self) -> &str {
        "shown-gauge"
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

fn loaded_showing(dir: &Path, shown: &std::sync::Arc<std::sync::atomic::AtomicUsize>) -> Loaded {
    let root = DataRoot::new(dir.to_owned());
    let mut settings = tapestry_settings(&root);
    settings.device.input_offset_us = OFFSET;
    let chart_path = dir.join("play.chart");
    std::fs::write(&chart_path, b"built in code").unwrap();
    let parts = Parts {
        ingest: Box::new(Built(chart())),
        policy: Box::new(ShownGauge(std::sync::Arc::clone(shown))),
        ..Parts::standard(&root, &settings.player)
    };
    let config = SessionConfig {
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
    };
    Loaded::load(root, settings, &chart_path, config, parts).unwrap()
}

#[test]
fn a_resolved_gauge_change_moves_the_key() {
    let dir = tempfile::tempdir().unwrap();
    let shown = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let mut loaded = loaded_showing(dir.path(), &shown);
    assert!(rules::tapestry().gauges.len() > 1);
    let items = vec![key(9_303_000, Z, 1), key(9_353_000, Z, 0)];
    let mut rig = Fake::new(items, &[(9_500_000, Command::Retry)], 12_500_000);
    let to = std::sync::Arc::clone(&shown);
    rig.at.push((
        9_400_000,
        Box::new(move || to.store(1, std::sync::atomic::Ordering::SeqCst)),
    ));
    game::live::run_chart(&mut loaded, &mut rig).unwrap();
    assert_eq!(loaded.displayed(), game::GaugeIndex(1));
    let [first, second] = &rig.begun[..] else {
        panic!("{:?}", rig.begun);
    };
    let changed = first.changes(second);
    assert_eq!(
        changed,
        game::Changes {
            displayed: true,
            ..game::Changes::default()
        }
    );
    assert_eq!(
        rig.attempts.iter().map(|a| a.displayed).collect::<Vec<_>>(),
        [game::GaugeIndex(0), game::GaugeIndex(1)]
    );
}

#[test]
fn an_unchanged_borrow_keeps_the_key() {
    let dir = tempfile::tempdir().unwrap();
    let mut loaded = loaded(dir.path());
    let items = vec![key(9_303_000, Z, 1), key(9_353_000, Z, 0)];
    let mut rig = Fake::new(items, &[(9_500_000, Command::Retry)], 12_500_000);
    game::live::run_chart(&mut loaded, &mut rig).unwrap();
    assert_eq!(rig.steps.iter().filter(|&&s| s == "before play").count(), 2);
    let [first, second] = &rig.begun[..] else {
        panic!("{:?}", rig.begun);
    };
    assert_eq!(first, second);
    assert!(first.changes(second).none());
}

#[test]
fn a_volume_or_offset_change_keeps_the_key() {
    let dir = tempfile::tempdir().unwrap();
    let mut loaded = loaded(dir.path());
    let items = vec![key(9_303_000, Z, 1), key(9_353_000, Z, 0)];
    let mut rig = Fake::new(items, &[(9_500_000, Command::Retry)], 12_500_000);
    rig.offset_changes = vec![(9_400_000, 8_000)];
    rig.volume_changes = vec![(9_400_000, 0.25)];
    game::live::run_chart(&mut loaded, &mut rig).unwrap();
    assert_eq!(loaded.settings().device.input_offset_us, 8_000);
    assert!((loaded.settings().device.key_volume - 0.25).abs() < f32::EPSILON);
    let [one, two] = &rig.reports[..] else {
        panic!("{} plays", rig.reports.len());
    };
    let offset = |r: &PlayReport| {
        r.record.as_ref().unwrap().devices.sources[0]
            .profile
            .input_offset
    };
    assert_eq!((offset(one), offset(two)), (TimeUs(OFFSET), TimeUs(8_000)));
    let [first, second] = &rig.begun[..] else {
        panic!("{:?}", rig.begun);
    };
    assert_eq!(first, second);
}

#[test]
fn a_retry_prepares_with_the_refreshed_play_preset_not_the_viewed_one() {
    let dir = tempfile::tempdir().unwrap();
    let path = write_user_preset(dir.path(), &rules::tapestry());
    let mut loaded = loaded_with(dir.path(), "mine");
    let items = vec![key(9_303_000, Z, 1), key(9_353_000, Z, 0)];
    let mut rig = Fake::new(items, &[(16_500_000, Command::Retry)], 20_000_000);
    rig.menu = vec![(15_500_000, game::MenuCommand::NextPreset)];
    let mut edited = rules::tapestry();
    edited.gauges.reverse();
    for g in &mut edited.gauges {
        g.id = format!("{}-edited", g.id);
    }
    let to = edited.clone();
    rig.at
        .push((16_000_000, Box::new(move || rewrite_preset(&path, &to))));
    game::live::run_chart(&mut loaded, &mut rig).unwrap();
    assert_ne!(viewed(shown(&rig, 16_400_000)), user("mine"));
    let [one, two, ..] = &rig.attempts[..] else {
        panic!("{:?}", rig.attempts.len());
    };
    assert_eq!(one.gauges, rules::tapestry().gauges);
    assert_eq!(two.gauges, edited.gauges);
    assert_eq!(two.preset.0, "mine");
    assert_eq!(rig.reports[1].preset, mine(edited));
    assert_eq!((one.number, two.number), (1, 2));
    assert_eq!(one.kind, two.kind);
    let [first, second] = &rig.begun[..] else {
        panic!("{:?}", rig.begun);
    };
    let changed = first.changes(second);
    assert!(changed.preset, "{changed:?}");
    assert!(
        !(changed.chart || changed.speed || changed.kind || changed.displayed),
        "{changed:?}"
    );
}

#[test]
fn a_stale_readiness_with_a_changed_screen_prepares_again_at_once() {
    let dir = tempfile::tempdir().unwrap();
    let mut loaded = loaded(dir.path());
    let items = vec![key(9_303_000, Z, 1), key(9_353_000, Z, 0)];
    let mut rig = Fake::new(items, &[], 12_500_000);
    let rebuilt = game::ScreenKey {
        device: 2,
        target: [1_920, 1_080],
        skin: 0,
    };
    rig.stale = vec![rebuilt];
    game::live::run_chart(&mut loaded, &mut rig).unwrap();
    assert_eq!(rig.opens, 1);
    assert_eq!(
        rig.steps,
        [
            "screen",
            "before play",
            "audio",
            "attempt",
            "ready",
            "attempt",
            "ready",
            "commit",
            "end loading",
            "open",
        ]
    );
    let [first, second] = &rig.begun[..] else {
        panic!("{:?}", rig.begun);
    };
    assert_eq!(first.screen(), None);
    assert_eq!(second.screen(), Some(rebuilt));
    assert_eq!(rig.readied, [(1, 1), (1, 2)]);
    assert_eq!(rig.attempts.len(), 2);
    assert!(rig.attempts.iter().all(|a| a.number == 1));
}

#[test]
fn a_stale_readiness_with_an_unchanged_key_ends_the_run_untried() {
    let dir = tempfile::tempdir().unwrap();
    let mut loaded = loaded(dir.path());
    let items = vec![key(9_303_000, Z, 1), key(9_353_000, Z, 0)];
    let mut rig = Fake::new(items, &[], 12_500_000);
    rig.stale = vec![game::ScreenKey::default(), game::ScreenKey::default()];
    let ran = game::live::run_chart(&mut loaded, &mut rig);
    assert!(
        matches!(ran, Err(LiveError::Screen(SurfaceLost))),
        "{ran:?}"
    );
    assert_eq!(rig.begun.len(), 1, "{:?}", rig.steps);
    assert_eq!(rig.readied.len(), 1);
    assert_eq!(rig.opens, 0);
    assert!(!rig.steps.contains(&"commit"), "{:?}", rig.steps);
    assert!(
        rig.steps.ends_with(&["attempt", "ready", "discard"]),
        "{:?}",
        rig.steps
    );
}

fn changed_screens(n: u64) -> Vec<game::ScreenKey> {
    (1..=n)
        .map(|device| game::ScreenKey {
            device,
            target: [1_920, 1_080],
            skin: 0,
        })
        .collect()
}

#[test]
fn a_screen_failed_after_staging_ends_the_run_at_a_stale_readiness() {
    let dir = tempfile::tempdir().unwrap();
    let mut loaded = loaded(dir.path());
    let items = vec![key(9_303_000, Z, 1), key(9_353_000, Z, 0)];
    let mut rig = Fake::new(items, &[], 12_500_000);
    rig.stale = changed_screens(1);
    rig.in_stale = vec![FirstPoll::ScreenFails];
    rig.prep_recovers = true;
    let ran = game::live::run_chart(&mut loaded, &mut rig);
    assert!(matches!(ran, Err(LiveError::ScreenLost)), "{ran:?}");
    assert_eq!(rig.begun.len(), 1, "{:?}", rig.steps);
    assert_eq!(rig.opens, 0);
    assert!(!rig.steps.contains(&"commit"), "{:?}", rig.steps);
    assert!(
        rig.steps.ends_with(&["attempt", "ready", "discard"]),
        "{:?}",
        rig.steps
    );
}

#[test]
fn a_terminal_event_at_a_stale_readiness_ends_the_play_at_once() {
    let cases = [
        ("quit key", FirstPoll::Command(Command::Quit)),
        ("close", FirstPoll::Close),
        ("input", FirstPoll::InputFails),
        ("audio", FirstPoll::AudioFails),
        ("screen", FirstPoll::ScreenFails),
    ];
    for changed in [true, false] {
        for (case, what) in cases {
            let dir = tempfile::tempdir().unwrap();
            let mut loaded = loaded(dir.path());
            let items = vec![key(9_303_000, Z, 1), key(9_353_000, Z, 0)];
            let mut rig = Fake::new(items, &[], 12_500_000);
            rig.stale = if changed {
                changed_screens(64)
            } else {
                vec![game::ScreenKey::default(); 2]
            };
            rig.in_stale = vec![what];
            rig.prep_recovers = true;
            let ran = game::live::run_chart(&mut loaded, &mut rig);
            let case = format!("{case}, changed {changed}");
            match &*case {
                c if c.starts_with("input") => {
                    assert!(matches!(ran, Err(LiveError::Input(_))), "{case}: {ran:?}");
                }
                c if c.starts_with("audio") => {
                    assert!(matches!(ran, Err(LiveError::Output(_))), "{case}: {ran:?}");
                }
                c if c.starts_with("screen") => {
                    assert!(matches!(ran, Err(LiveError::ScreenLost)), "{case}: {ran:?}");
                }
                _ => assert!(ran.is_ok(), "{case}: {ran:?}"),
            }
            assert_eq!(rig.begun.len(), 1, "{case}: {:?}", rig.steps);
            assert_eq!(rig.readied.len(), 1, "{case}");
            assert_eq!(rig.opens, 0, "{case}");
            assert!(!rig.steps.contains(&"commit"), "{case}: {:?}", rig.steps);
            assert!(rig.steps.contains(&"discard"), "{case}: {:?}", rig.steps);
        }
    }
}

#[test]
fn cancelled_audio_readiness_begins_no_preparation() {
    let cases = [
        ("quit key", FirstPoll::Command(Command::Quit)),
        ("close", FirstPoll::Close),
        ("input", FirstPoll::InputFails),
        ("audio", FirstPoll::AudioFails),
    ];
    for (case, what) in cases {
        let dir = tempfile::tempdir().unwrap();
        let mut loaded = loaded(dir.path());
        let items = vec![key(9_303_000, Z, 1), key(9_353_000, Z, 0)];
        let mut rig = Fake::new(items, &[], 12_500_000);
        rig.audio_cancels = Some(what);
        let ran = game::live::run_chart(&mut loaded, &mut rig);
        match case {
            "input" => assert!(matches!(ran, Err(LiveError::Input(_))), "{case}: {ran:?}"),
            "audio" => assert!(matches!(ran, Err(LiveError::Output(_))), "{case}: {ran:?}"),
            _ => assert!(ran.is_ok(), "{case}: {ran:?}"),
        }
        assert!(rig.begun.is_empty(), "{case}: {:?}", rig.steps);
        assert!(!rig.steps.contains(&"attempt"), "{case}: {:?}", rig.steps);
        assert_eq!(rig.opens, 0, "{case}");
        if case == "quit key" {
            assert!(rig.commands.is_empty(), "{case}: the quit was not taken");
        }
    }
}

#[test]
fn terminal_events_together_at_a_stale_readiness_keep_the_commits_precedence() {
    let all = [
        FirstPoll::InputFails,
        FirstPoll::AudioFails,
        FirstPoll::ScreenFails,
        FirstPoll::Close,
        FirstPoll::Command(Command::Quit),
    ];
    for (dropped, wins) in ["input", "audio", "screen", "quit"].into_iter().enumerate() {
        let dir = tempfile::tempdir().unwrap();
        let mut loaded = loaded(dir.path());
        let items = vec![key(9_303_000, Z, 1), key(9_353_000, Z, 0)];
        let mut rig = Fake::new(items, &[], 12_500_000);
        rig.stale = changed_screens(64);
        rig.in_stale = all[dropped..].to_vec();
        rig.prep_recovers = true;
        let ran = game::live::run_chart(&mut loaded, &mut rig);
        match wins {
            "input" => assert!(matches!(ran, Err(LiveError::Input(_))), "{wins}: {ran:?}"),
            "audio" => assert!(matches!(ran, Err(LiveError::Output(_))), "{wins}: {ran:?}"),
            "screen" => assert!(matches!(ran, Err(LiveError::ScreenLost)), "{wins}: {ran:?}"),
            _ => assert!(ran.is_ok(), "{wins}: {ran:?}"),
        }
        assert_eq!(rig.begun.len(), 1, "{wins}: {:?}", rig.steps);
        assert_eq!(rig.opens, 0, "{wins}");
    }
}

#[test]
fn a_pending_preparation_is_polled_until_it_ends() {
    let dir = tempfile::tempdir().unwrap();
    let mut loaded = loaded(dir.path());
    let items = vec![key(9_303_000, Z, 1), key(9_353_000, Z, 0)];
    let mut rig = Fake::new(items, &[], 12_500_000);
    rig.pending_polls = 3;
    game::live::run_chart(&mut loaded, &mut rig).unwrap();
    assert_eq!(rig.prep_polls, 4);
    assert_eq!((rig.begun.len(), rig.readied.len(), rig.opens), (1, 1, 1));
    assert_eq!(
        rig.steps.iter().filter(|&&s| s == "commit").count(),
        1,
        "{:?}",
        rig.steps
    );
}

#[test]
fn a_screen_error_while_preparing_or_readying_ends_the_run() {
    for case in ["poll", "ready"] {
        let dir = tempfile::tempdir().unwrap();
        let mut loaded = loaded(dir.path());
        let items = vec![key(9_303_000, Z, 1), key(9_353_000, Z, 0)];
        let mut rig = Fake::new(items, &[], 12_500_000);
        if case == "poll" {
            rig.poll_fails = true;
        } else {
            rig.ready_fails = true;
        }
        let ran = game::live::run_chart(&mut loaded, &mut rig);
        assert!(
            matches!(ran, Err(LiveError::Screen(SurfaceLost))),
            "{case}: {ran:?}"
        );
        assert_eq!(rig.begun.len(), 1, "{case}");
        assert_eq!(rig.readied.len(), usize::from(case == "ready"), "{case}");
        assert_eq!(rig.opens, 0, "{case}");
        assert!(!rig.steps.contains(&"commit"), "{case}: {:?}", rig.steps);
        assert!(
            rig.steps.last() == Some(&"discard"),
            "{case}: {:?}",
            rig.steps
        );
    }
}

#[test]
fn a_screen_lost_while_the_opening_is_deferred_opens_nothing() {
    const Q: ControlId = ControlId(0x10);
    let dir = tempfile::tempdir().unwrap();
    let mut loaded = loaded(dir.path());
    let items = vec![key(CLOCK_START, Q, 1), key(9_000_000, Q, 0)];
    let mut rig = Fake::new(items, &[], 11_000_000);
    let (mut tap, _rx) = input::adjustment_queue(input::AdjustmentBindings {
        controls: vec![(input::TapControl::Key(Q), 0)],
        latched: 1,
        wrap: None,
        ..input::AdjustmentBindings::default()
    })
    .unwrap();
    tap.set_active(true);
    rig.sources.set_adjustment(tap);
    rig.gated = true;
    rig.screen_fails_at = 8_000_000;
    let ran = game::live::run_chart(&mut loaded, &mut rig);
    assert!(matches!(ran, Err(LiveError::ScreenLost)), "{ran:?}");
    assert_eq!(rig.opens, 0);
    assert!(
        rig.clock.now().0 < 9_000_000,
        "it did not wait for the release"
    );
}

#[test]
fn a_hold_at_the_opening_defers_it_with_or_without_a_loading_lifetime() {
    const Q: ControlId = ControlId(0x10);
    for lifetime in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let mut loaded = loaded(dir.path());
        let items = vec![key(CLOCK_START, Q, 1), key(8_000_000, Q, 0)];
        let mut rig = Fake::new(items, &[], 11_000_000);
        let (mut tap, _rx) = input::adjustment_queue(input::AdjustmentBindings {
            controls: vec![(input::TapControl::Key(Q), 0)],
            latched: 1,
            wrap: None,
            ..input::AdjustmentBindings::default()
        })
        .unwrap();
        tap.set_active(true);
        rig.sources.set_adjustment(tap);
        rig.gated = true;
        rig.lifetime = lifetime;
        game::live::run_chart(&mut loaded, &mut rig).unwrap();
        let waited = if lifetime {
            "resume loading"
        } else {
            "wait in preparing"
        };
        assert_eq!(
            rig.steps,
            [
                "screen",
                "before play",
                "audio",
                "attempt",
                "ready",
                "commit",
                "end loading",
                "deferred",
                waited,
                "end loading",
                "open",
            ]
        );
        assert_eq!(rig.origins.len(), 1);
        assert!(
            rig.origins[0].0 >= 8_000_000 + 1_000_000,
            "{:?}",
            rig.origins
        );
    }
}

#[test]
fn a_refused_preparation_opens_nothing_and_gives_the_number_back() {
    let dir = tempfile::tempdir().unwrap();
    let mut loaded = loaded(dir.path());
    let mut rig = Fake::new(Vec::new(), &[], 12_500_000);
    let why = PreparationRefusal {
        location: Some("skin.json:7".to_owned()),
        reason: "a font cannot be drawn".to_owned(),
    };
    rig.preparations = vec![Preparation::Refused(why.clone())];
    let ran = game::live::run_chart(&mut loaded, &mut rig);
    match ran {
        Err(LiveError::Preparation(r)) => assert_eq!(r, why),
        other => panic!("{other:?}"),
    }
    assert_eq!(why.to_string(), "skin.json:7: a font cannot be drawn");
    assert_eq!((rig.opens, rig.reports.len()), (0, 0));
    assert!(!rig.steps.contains(&"end loading"));
    assert!(
        rig.steps.ends_with(&["attempt", "discard"]),
        "{:?}",
        rig.steps
    );
    assert!(!rig.steps.contains(&"commit"));
    assert_eq!(loaded.begin_play().attempt, 1);
}

#[test]
fn a_refused_preparation_never_hides_a_failed_output() {
    let dir = tempfile::tempdir().unwrap();
    let mut loaded = loaded(dir.path());
    let mut rig = Fake::new(Vec::new(), &[], 12_500_000);
    rig.preparations = vec![Preparation::Refused(PreparationRefusal {
        location: None,
        reason: "a font cannot be drawn".to_owned(),
    })];
    rig.output_failed = true;
    let ran = game::live::run_chart(&mut loaded, &mut rig);
    assert!(matches!(ran, Err(LiveError::Output(_))), "{ran:?}");
    assert_eq!((rig.opens, rig.reports.len()), (0, 0));
}

#[test]
fn a_slow_preparation_stays_cancellable_and_never_opens_recording() {
    for (quit, close, leave) in [
        (7_400_000, i64::MAX, game::Leave::Back),
        (i64::MAX, 7_400_000, game::Leave::Quit),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let mut loaded = loaded(dir.path());
        let commands = if quit == i64::MAX {
            Vec::new()
        } else {
            vec![(quit, Command::Quit)]
        };
        let mut rig = Fake::new(Vec::new(), &commands, close);
        rig.prepare_waits = 10_000;
        let left = game::live::run_chart(&mut loaded, &mut rig).unwrap();
        assert_eq!(left, leave);
        assert_eq!((rig.opens, rig.reports.len()), (0, 0), "{leave:?}");
        assert!(!rig.steps.contains(&"end loading"), "{leave:?}");
        assert!(
            rig.steps.ends_with(&["attempt", "discard"]),
            "{leave:?}: {:?}",
            rig.steps
        );
        assert!(!rig.steps.contains(&"commit"), "{leave:?}");
        assert_eq!(rig.clock.now().0, 7_400_000, "{leave:?}");
        assert!(rig.commands.is_empty(), "{leave:?}");
        assert_eq!(loaded.begin_play().attempt, 1, "{leave:?}");
    }
}

#[test]
fn the_play_phase_is_published_as_each_step_enters_it() {
    let dir = tempfile::tempdir().unwrap();
    let mut loaded = loaded(dir.path());
    let items = vec![key(9_303_000, Z, 1), key(9_353_000, Z, 0)];
    let mut rig = Fake::new(items, &[], 12_500_000);
    rig.tail_waits = 50;
    game::live::run_chart(&mut loaded, &mut rig).unwrap();
    assert_eq!(rig.reports[0].end, PlayEnd::Completed);
    let phases = &rig.phases[0];
    let completed = rig.measured[0].iter().position(|a| a.complete).unwrap();
    for (i, &(t, playing)) in phases.iter().enumerate() {
        let expected = t >= 0 && i <= completed;
        assert_eq!(playing, expected, "step {i} at {t}");
    }
    assert!(phases[completed].1);
    assert!(phases.len() > completed + 40);
    assert_eq!(rig.closed_phases, [false]);
}

#[test]
fn a_stopped_play_publishes_that_it_is_not_playing() {
    let dir = tempfile::tempdir().unwrap();
    let mut loaded = loaded(dir.path());
    let mut rig = Fake::new(Vec::new(), &[(9_000_000, Command::Quit)], 12_500_000);
    game::live::run_chart(&mut loaded, &mut rig).unwrap();
    assert_eq!(rig.reports[0].end, PlayEnd::Aborted(AbortCause::Quit));
    assert!(rig.phases[0].iter().any(|&(_, p)| p));
    assert_eq!(rig.closed_phases, [false]);
}

struct Strict;

impl game::SessionPolicy for Strict {
    fn id(&self) -> &str {
        "strict"
    }
    fn initial_gauge(&self, _rules: &[rules::GaugeRule]) -> game::GaugeIndex {
        game::GaugeIndex(1)
    }
    fn displayed_gauge(
        &self,
        rules: &[rules::GaugeRule],
        _gauges: &[eval::GaugeState],
    ) -> game::GaugeIndex {
        self.initial_gauge(rules)
    }
    fn on_survival_failure(&self) -> game::FailureAction {
        game::FailureAction::Close
    }
}

#[test]
fn the_step_processing_a_gauge_failure_enters_playing() {
    let dir = tempfile::tempdir().unwrap();
    let root = DataRoot::new(dir.path().to_owned());
    let mut settings = tapestry_settings(&root);
    settings.device.input_offset_us = OFFSET;
    let chart_path = dir.path().join("play.chart");
    std::fs::write(&chart_path, b"built in code").unwrap();
    let notes = (0..16).fold(ChartBuilder::new(150_000), |b, i| {
        b.tap(lane(1), TimeUs((1_000 + i * 100) * MS))
    });
    let parts = Parts {
        ingest: Box::new(Built(notes.build().unwrap())),
        policy: Box::new(Strict),
        ..Parts::standard(&root, &settings.player)
    };
    let config = SessionConfig {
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
    };
    let mut loaded = Loaded::load(root, settings, &chart_path, config, parts).unwrap();
    let mut rig = Fake::new(Vec::new(), &[], 15_000_000);
    game::live::run_chart(&mut loaded, &mut rig).unwrap();
    assert_eq!(
        rig.reports[0].end,
        PlayEnd::Aborted(AbortCause::GaugeFailed)
    );
    assert_eq!(rig.phases[0].last().map(|&(_, p)| p), Some(true));
    assert_eq!(rig.closed_phases, [false]);
}

#[test]
fn a_quit_pending_at_an_immediate_preparation_commits_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let mut loaded = loaded(dir.path());
    let mut rig = Fake::new(Vec::new(), &[(i64::MIN, Command::Quit)], i64::MAX);
    assert_eq!(rig.prepare_waits, 0);
    let left = game::live::run_chart(&mut loaded, &mut rig).unwrap();
    assert_eq!(left, game::Leave::Back);
    assert_eq!((rig.opens, rig.reports.len()), (0, 0));
    assert!(!rig.steps.contains(&"commit"), "{:?}", rig.steps);
    assert!(
        rig.steps.ends_with(&["attempt", "ready", "discard"]),
        "{:?}",
        rig.steps
    );
    assert!(rig.commands.is_empty());
}

#[derive(Clone, Default)]
struct Events(std::rc::Rc<std::cell::RefCell<Vec<game::SessionEvent>>>);

impl game::SessionEventSink for Events {
    fn on_event(&mut self, ev: &game::SessionEvent) {
        self.0.borrow_mut().push(*ev);
    }
}

impl Events {
    fn all(&self) -> Vec<game::SessionEvent> {
        self.0.borrow().clone()
    }
}

fn sixteen() -> Chart {
    (0..16)
        .fold(ChartBuilder::new(150_000), |b, i| {
            b.tap(lane(1), TimeUs((1_000 + i * 100) * MS))
        })
        .build()
        .unwrap()
}

fn closing_loaded(
    dir: &Path,
    chart: Chart,
    displayed: usize,
    on_failure: game::FailureAction,
    events: &Events,
    autoplay: Option<game::AutoKeySounds>,
    lead_in: TimeUs,
) -> Loaded {
    closing_loaded_with(
        dir,
        chart,
        displayed,
        on_failure,
        events,
        autoplay,
        lead_in,
        |p| p,
    )
}

#[expect(
    clippy::too_many_arguments,
    reason = "closing_loaded's, and the change"
)]
fn closing_loaded_with(
    dir: &Path,
    chart: Chart,
    displayed: usize,
    on_failure: game::FailureAction,
    events: &Events,
    autoplay: Option<game::AutoKeySounds>,
    lead_in: TimeUs,
    with: impl FnOnce(Parts) -> Parts,
) -> Loaded {
    let root = DataRoot::new(dir.to_owned());
    let mut settings = tapestry_settings(&root);
    settings.device.input_offset_us = OFFSET;
    settings.player.displayed_gauge = displayed;
    settings.player.on_failure = on_failure;
    let chart_path = dir.join("play.chart");
    std::fs::write(&chart_path, b"built in code").unwrap();
    let parts = with(Parts {
        ingest: Box::new(Built(chart)),
        events: Box::new(events.clone()),
        ..Parts::standard(&root, &settings.player)
    });
    let config = SessionConfig {
        lead_in,
        step: TimeUs(MS),
        start: TimeUs(0),
        effects: 4_096,
        seed: 11,
        speed: bms_model::Speed::NORMAL,
        app_version: "0.0.0-test".to_owned(),
        provenance: BuildProvenance::Development,
        receive: ReceiveMethod::Scripted,
        autoplay,
    };
    Loaded::load(root, settings, &chart_path, config, parts).unwrap()
}

fn failing(dir: &Path, on_failure: game::FailureAction, events: &Events) -> Loaded {
    closing_loaded(
        dir,
        sixteen(),
        1,
        on_failure,
        events,
        None,
        TimeUs(1_000 * MS),
    )
}

const ORIGIN: i64 = CLOCK_START + 1_000_000;

use game::{ClosingEnd, ClosingReport, FailureAction, SessionEvent};

const FAILS_AT: i64 = 2_584_000;
const FAILING_WATERMARK: i64 = 2_580_999;

fn closing(report: &PlayReport) -> ClosingReport {
    report.closing.expect("the play entered Closing")
}

fn closed_after_the_cut(rig: &Fake, readies: u32, plays: usize) {
    assert_eq!(rig.readies, readies, "READY states opened");
    assert_eq!(rig.closings.len(), plays, "{:?}", rig.closings);
    for &(cuts, published) in &rig.closings {
        assert!(cuts >= 1, "the closing sound came before the cut");
        assert_eq!(
            published, None,
            "Closing's start published before its sound"
        );
    }
}

fn start(attempt: u32) -> SessionEvent {
    SessionEvent::Start { attempt }
}

fn end(attempt: u32, status: replay::EndStatus) -> SessionEvent {
    SessionEvent::End { attempt, status }
}

#[test]
fn a_displayed_survival_failure_closes_the_play() {
    let dir = tempfile::tempdir().unwrap();
    let events = Events::default();
    let mut loaded = failing(dir.path(), FailureAction::Close, &events);
    let mut rig = Fake::new(Vec::new(), &[(30_000_000, Command::Quit)], i64::MAX);
    let left = game::live::run_chart(&mut loaded, &mut rig).unwrap();
    assert_eq!(left, game::Leave::Back);
    let one = &rig.reports[0];
    assert_eq!(one.end, PlayEnd::Aborted(AbortCause::GaugeFailed));
    assert_eq!(rig.phases[0].last(), Some(&(FAILS_AT, true)));
    assert_eq!(
        rig.measured[0].last().unwrap().watermark,
        Some(TimeUs(FAILING_WATERMARK))
    );
    assert_eq!(
        closing(one),
        ClosingReport {
            started_at: TimeUs(FAILS_AT),
            ended_at: TimeUs(FAILS_AT + 1_000_000),
            end: ClosingEnd::RanOut,
        }
    );
    assert_eq!(
        rig.abort_closes,
        [(ORIGIN + FAILS_AT, Some(TimeUs(FAILS_AT)), false)]
    );
    assert_eq!(rig.end_feedbacks, 1);
    assert_eq!(rig.shown_at, [ORIGIN + FAILS_AT + 1_000_000]);
    closed_after_the_cut(&rig, 1, 1);
    let record = one.record.as_ref().unwrap();
    assert_eq!(record.status.end, replay::EndStatus::EndedMidway);
    assert_eq!(record.status.finalized, TimeUs(FAILING_WATERMARK));
    assert_eq!(record.session_policy, "close-on-failure");
    let result = one.result.as_ref().unwrap();
    assert!(result.matches_live);
    let gauges = &result.evaluation.as_ref().unwrap().gauges;
    assert_eq!(gauges[1].failed_at, Some(TimeUs(2_580_000)));
    assert_eq!(
        events.all(),
        [
            SessionEvent::Load,
            start(1),
            end(1, replay::EndStatus::EndedMidway),
            SessionEvent::Result { attempt: 1 },
        ]
    );
}

#[test]
fn a_hidden_survival_failure_plays_to_the_end() {
    let dir = tempfile::tempdir().unwrap();
    let events = Events::default();
    let mut loaded = closing_loaded(
        dir.path(),
        sixteen(),
        0,
        FailureAction::Close,
        &events,
        None,
        TimeUs(1_000 * MS),
    );
    let mut rig = Fake::new(Vec::new(), &[(30_000_000, Command::Quit)], i64::MAX);
    game::live::run_chart(&mut loaded, &mut rig).unwrap();
    let one = &rig.reports[0];
    assert_eq!(one.end, PlayEnd::Completed);
    assert_eq!(one.closing, None);
    assert!(rig.abort_closes.is_empty());
    let gauges = &one
        .result
        .as_ref()
        .unwrap()
        .evaluation
        .as_ref()
        .unwrap()
        .gauges;
    assert_eq!(gauges[1].failed_at, Some(TimeUs(2_580_000)));
}

#[test]
fn play_to_end_keeps_playing_after_a_displayed_failure() {
    let dir = tempfile::tempdir().unwrap();
    let events = Events::default();
    let mut loaded = failing(dir.path(), FailureAction::PlayToEnd, &events);
    let mut rig = Fake::new(Vec::new(), &[(30_000_000, Command::Quit)], i64::MAX);
    game::live::run_chart(&mut loaded, &mut rig).unwrap();
    let one = &rig.reports[0];
    assert_eq!(one.end, PlayEnd::Completed);
    assert_eq!(one.closing, None);
    let record = one.record.as_ref().unwrap();
    assert_eq!(record.status.end, replay::EndStatus::PlayedToEnd);
    assert_eq!(record.session_policy, "play-to-end");
    let gauges = &one
        .result
        .as_ref()
        .unwrap()
        .evaluation
        .as_ref()
        .unwrap()
        .gauges;
    assert_eq!(gauges[1].failed_at, Some(TimeUs(2_580_000)));
}

#[test]
fn auto_shift_steps_down_and_plays_to_the_end() {
    let dir = tempfile::tempdir().unwrap();
    let mut loaded = failing(dir.path(), FailureAction::AutoShift, &Events::default());
    let mut rig = Fake::new(Vec::new(), &[(30_000_000, Command::Quit)], i64::MAX);
    game::live::run_chart(&mut loaded, &mut rig).unwrap();
    let one = &rig.reports[0];
    assert_eq!(one.end, PlayEnd::Completed);
    assert_eq!(one.closing, None);
    assert_eq!(one.displayed_gauge, game::GaugeIndex(0));
    assert_eq!(
        loaded.displayed(),
        game::GaugeIndex(1),
        "the selected gauge"
    );
    let record = one.record.as_ref().unwrap();
    assert_eq!(record.status.end, replay::EndStatus::PlayedToEnd);
    assert_eq!(record.session_policy, "auto-shift");
    let shown = &rig.shown[0];
    assert!(shown.iter().all(|&(_, _, closing)| !closing), "{shown:?}");
    assert!(
        shown
            .iter()
            .all(|&(at, gauge, _)| (gauge == 1) == (at < FAILS_AT)),
        "{shown:?}"
    );
    assert!(shown.iter().any(|&(at, _, _)| at < 0), "READY was stepped");
    assert!(
        rig.paired
            .iter()
            .all(|&(gauge, failed)| (gauge == 0) == failed),
        "{:?}",
        rig.paired
    );

    let dir = tempfile::tempdir().unwrap();
    let mut loaded = failing(dir.path(), FailureAction::PlayToEnd, &Events::default());
    let mut rig = Fake::new(Vec::new(), &[(30_000_000, Command::Quit)], i64::MAX);
    game::live::run_chart(&mut loaded, &mut rig).unwrap();
    let two = &rig.reports[0];
    assert_eq!(two.displayed_gauge, game::GaugeIndex(1));
    let evaluation = |r: &PlayReport| r.result.as_ref().unwrap().evaluation.clone().unwrap();
    assert_eq!(evaluation(one), evaluation(two));
    assert_eq!(evaluation(one).gauges[1].failed_at, Some(TimeUs(2_580_000)));
}

#[test]
fn auto_shift_on_the_last_note_is_shown() {
    let fifteen = (0..15)
        .fold(ChartBuilder::new(150_000), |b, i| {
            b.tap(lane(1), TimeUs((1_000 + i * 100) * MS))
        })
        .build()
        .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let mut loaded = closing_loaded(
        dir.path(),
        fifteen,
        1,
        FailureAction::AutoShift,
        &Events::default(),
        None,
        TimeUs(1_000 * MS),
    );
    let mut rig = Fake::new(Vec::new(), &[(30_000_000, Command::Quit)], i64::MAX);
    game::live::run_chart(&mut loaded, &mut rig).unwrap();
    let one = &rig.reports[0];
    assert_eq!(one.end, PlayEnd::Completed);
    assert_eq!(one.displayed_gauge, game::GaugeIndex(0));
    assert_eq!(
        rig.shown[0].last().map(|s| s.1),
        Some(0),
        "{:?}",
        rig.shown[0]
    );
}

#[test]
fn a_retry_after_auto_shift_shows_the_selected_gauge() {
    let dir = tempfile::tempdir().unwrap();
    let mut loaded = failing(dir.path(), FailureAction::AutoShift, &Events::default());
    let commands = [
        (ORIGIN + FAILS_AT + 20_000, Command::Retry),
        (60_000_000, Command::Quit),
    ];
    let mut rig = Fake::new(Vec::new(), &commands, i64::MAX);
    game::live::run_chart(&mut loaded, &mut rig).unwrap();
    let [one, two] = &rig.reports[..] else {
        panic!("{} plays", rig.reports.len());
    };
    assert_eq!(one.end, PlayEnd::Aborted(AbortCause::Retry));
    assert_eq!(one.displayed_gauge, game::GaugeIndex(0));
    assert_eq!(
        rig.shown[1].first().map(|s| s.1),
        Some(1),
        "{:?}",
        rig.shown[1]
    );
    assert_eq!(two.displayed_gauge, game::GaugeIndex(0));
}

// Source: SF-013
#[test]
fn the_quit_key_during_play_enters_closing() {
    for on_failure in [FailureAction::Close, FailureAction::PlayToEnd] {
        let dir = tempfile::tempdir().unwrap();
        let events = Events::default();
        let mut loaded = closing_loaded(
            dir.path(),
            chart(),
            1,
            on_failure,
            &events,
            None,
            TimeUs(1_000 * MS),
        );
        let items = vec![key(9_303_000, Z, 1), key(9_353_000, Z, 0)];
        let commands = [(9_500_000, Command::Quit), (15_000_000, Command::Quit)];
        let mut rig = Fake::new(items, &commands, i64::MAX);
        let left = game::live::run_chart(&mut loaded, &mut rig).unwrap();
        assert_eq!(left, game::Leave::Back, "{on_failure:?}");
        let one = &rig.reports[0];
        assert_eq!(one.end, PlayEnd::Aborted(AbortCause::Quit));
        assert_eq!(
            closing(one),
            ClosingReport {
                started_at: TimeUs(1_200_000),
                ended_at: TimeUs(2_200_000),
                end: ClosingEnd::RanOut,
            }
        );
        let gauges = &one
            .result
            .as_ref()
            .unwrap()
            .evaluation
            .as_ref()
            .unwrap()
            .gauges;
        assert!(gauges.iter().all(|g| g.failed_at.is_none()));
        let last = rig.measured[0].iter().rev().find_map(|a| a.watermark);
        assert_eq!(rig.phases[0].last().unwrap().0, 1_200_000);
        let record = one.record.as_ref().unwrap();
        assert_eq!(Some(record.status.finalized), last);
        assert_eq!(record.status.end, replay::EndStatus::EndedMidway);
        assert_eq!(rig.shown_at, [ORIGIN + 2_200_000]);
        assert_eq!(
            events.all(),
            [
                SessionEvent::Load,
                start(1),
                end(1, replay::EndStatus::EndedMidway),
                SessionEvent::Result { attempt: 1 },
            ]
        );
        closed_after_the_cut(&rig, 1, 1);
    }
}

#[test]
fn a_quit_in_ready_leaves_without_closing() {
    let dir = tempfile::tempdir().unwrap();
    let events = Events::default();
    let mut loaded = failing(dir.path(), FailureAction::Close, &events);
    let mut rig = Fake::new(Vec::new(), &[(ORIGIN - 1_000, Command::Quit)], i64::MAX);
    let left = game::live::run_chart(&mut loaded, &mut rig).unwrap();
    assert_eq!(left, game::Leave::Back);
    assert_eq!(rig.reports[0].closing, None);
    assert!(rig.abort_closes.is_empty());
    assert_eq!(rig.shows, 0);
    closed_after_the_cut(&rig, 1, 0);
}

#[test]
fn autoplay_quits_at_once_and_closes_on_failure() {
    for (at, shown) in [(ORIGIN - 1_000, false), (ORIGIN + 1_200_000, true)] {
        let dir = tempfile::tempdir().unwrap();
        let events = Events::default();
        let mut loaded = closing_loaded(
            dir.path(),
            chart(),
            1,
            FailureAction::Close,
            &events,
            Some(game::AutoKeySounds::Scheduled),
            TimeUs(1_000 * MS),
        );
        let commands = [(at, Command::Quit), (15_000_000, Command::Quit)];
        let mut rig = Fake::new(Vec::new(), &commands, i64::MAX);
        let left = game::live::run_chart(&mut loaded, &mut rig).unwrap();
        assert_eq!(left, game::Leave::Back);
        let one = &rig.reports[0];
        assert_eq!(one.end, PlayEnd::Aborted(AbortCause::Quit), "{at}");
        assert_eq!(one.closing, None, "{at}");
        assert_eq!(rig.shown_at, if shown { vec![at] } else { vec![] });
        closed_after_the_cut(&rig, 1, 0);
    }
    let dir = tempfile::tempdir().unwrap();
    let events = Events::default();
    let mut loaded = closing_loaded(
        dir.path(),
        sixteen(),
        1,
        FailureAction::Close,
        &events,
        Some(game::AutoKeySounds::Scheduled),
        TimeUs(1_000 * MS),
    );
    let mut rig = Fake::new(Vec::new(), &[(30_000_000, Command::Quit)], i64::MAX);
    game::live::run_chart(&mut loaded, &mut rig).unwrap();
    let one = &rig.reports[0];
    assert_eq!(one.end, PlayEnd::Aborted(AbortCause::GaugeFailed));
    assert_eq!(closing(one).end, ClosingEnd::RanOut);
    closed_after_the_cut(&rig, 1, 1);
}

const CLOSING_AT: i64 = ORIGIN + FAILS_AT;
const RUNS_OUT_AT: i64 = CLOSING_AT + 1_000_000;

fn failing_rig(commands: &[(i64, Command)]) -> Fake {
    let mut all = commands.to_vec();
    all.push((30_000_000, Command::Quit));
    Fake::new(Vec::new(), &all, i64::MAX)
}

#[test]
fn a_quit_in_closing_does_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let events = Events::default();
    let mut loaded = failing(dir.path(), FailureAction::Close, &events);
    let mut rig = failing_rig(&[
        (11_000_000, Command::Quit),
        (11_200_000, Command::Quit),
        (11_200_000, Command::Quit),
    ]);
    rig.in_close = Some(Command::Quit);
    let left = game::live::run_chart(&mut loaded, &mut rig).unwrap();
    assert_eq!(left, game::Leave::Back);
    assert!(rig.clock.now().0 >= 30_000_000);
    assert_eq!(closing(&rig.reports[0]).end, ClosingEnd::RanOut);
    assert_eq!(
        closing(&rig.reports[0]).ended_at,
        TimeUs(FAILS_AT + 1_000_000)
    );
    assert_eq!(
        rig.closing_taken,
        [
            (CLOSING_AT, Command::Quit),
            (11_000_000, Command::Quit),
            (11_200_000, Command::Quit),
            (11_200_000, Command::Quit),
        ]
    );
    assert_eq!(rig.shown_at, [RUNS_OUT_AT]);
}

struct PressOnce(
    std::sync::Arc<std::sync::Mutex<Vec<Command>>>,
    Option<Command>,
);

impl game::RecordSink for PressOnce {
    fn save(&mut self, _rec: &replay::PlayRecord) -> Result<game::RecordRef, game::SaveError> {
        if let Some(c) = self.1.take() {
            self.0.lock().unwrap().push(c);
        }
        Ok(game::RecordRef {
            path: "pressed.tprl".into(),
        })
    }
}

#[test]
fn a_retry_in_closing_saves_and_retries_once() {
    let fresh = [(11_000_000, Command::Retry), (11_000_000, Command::Retry)];
    let behind = [(11_000_000, Command::Quit), (11_000_000, Command::Retry)];
    for (case, commands, carried, at) in [
        ("fresh", &fresh[..], None, 11_000_000),
        ("carried", &[][..], Some(Command::Retry), CLOSING_AT),
        ("behind a quit", &behind[..], None, 11_000_000),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let events = Events::default();
        let pressed = std::sync::Arc::default();
        let mut loaded = closing_loaded_with(
            dir.path(),
            sixteen(),
            1,
            FailureAction::Close,
            &events,
            None,
            TimeUs(1_000 * MS),
            |p| Parts {
                records: Some(Box::new(PressOnce(
                    std::sync::Arc::clone(&pressed),
                    Some(Command::Retry),
                ))),
                ..p
            },
        );
        let mut rig = failing_rig(commands);
        rig.pressed = pressed;
        rig.in_close = carried;
        let left = game::live::run_chart(&mut loaded, &mut rig).unwrap();
        assert_eq!(left, game::Leave::Back, "{case}");
        let one = &rig.reports[0];
        assert_eq!(one.end, PlayEnd::Aborted(AbortCause::GaugeFailed), "{case}");
        assert_eq!(
            closing(one),
            ClosingReport {
                started_at: TimeUs(FAILS_AT),
                ended_at: TimeUs(at - ORIGIN),
                end: ClosingEnd::Retry,
            },
            "{case}"
        );
        assert_eq!(status(one).end, replay::EndStatus::EndedMidway, "{case}");
        assert_eq!(rig.reports.len(), 2, "{case}");
        assert_eq!(rig.shows, 1, "{case}");
        assert_eq!(
            events.all()[..6],
            [
                SessionEvent::Load,
                start(1),
                SessionEvent::Retry { attempt: 1 },
                end(1, replay::EndStatus::EndedMidway),
                start(2),
                end(2, replay::EndStatus::EndedMidway),
            ],
            "{case}"
        );
        assert_eq!(events.all()[6..], [SessionEvent::Result { attempt: 2 }]);
        closed_after_the_cut(&rig, 2, 2);
    }
}

#[test]
fn a_window_close_in_closing_saves_and_ends_the_run() {
    for declared in [None, Some(TimeUs(i64::from(i32::MAX) * 1_000))] {
        let dir = tempfile::tempdir().unwrap();
        let events = Events::default();
        let mut loaded = failing(dir.path(), FailureAction::Close, &events);
        let mut rig = Fake::new(Vec::new(), &[], CLOSING_AT + 1_000);
        rig.declared_close = declared;
        let left = game::live::run_chart(&mut loaded, &mut rig).unwrap();
        assert_eq!(left, game::Leave::Quit);
        let one = &rig.reports[0];
        assert_eq!(
            closing(one),
            ClosingReport {
                started_at: TimeUs(FAILS_AT),
                ended_at: TimeUs(FAILS_AT + 1_000),
                end: ClosingEnd::Cut(AbortCause::Quit),
            }
        );
        assert!(matches!(one.saved, Some(Ok(_))), "{:?}", one.saved);
        assert_eq!(rig.shows, 0);
        assert_eq!(
            events.all(),
            [
                SessionEvent::Load,
                start(1),
                end(1, replay::EndStatus::EndedMidway)
            ]
        );
    }
}

#[test]
fn a_window_close_during_play_enters_no_closing() {
    let dir = tempfile::tempdir().unwrap();
    let events = Events::default();
    let mut loaded = failing(dir.path(), FailureAction::Close, &events);
    let mut rig = Fake::new(Vec::new(), &[], ORIGIN + 1_200_000);
    let left = game::live::run_chart(&mut loaded, &mut rig).unwrap();
    assert_eq!(left, game::Leave::Quit);
    let one = &rig.reports[0];
    assert_eq!(one.end, PlayEnd::Aborted(AbortCause::Quit));
    assert_eq!(one.closing, None);
    assert!(rig.abort_closes.is_empty());
    closed_after_the_cut(&rig, 1, 0);
}

#[test]
fn focus_loss_and_device_removal_in_closing_change_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let events = Events::default();
    let mut loaded = failing(dir.path(), FailureAction::Close, &events);
    let focus = ScriptItem {
        at: TimeUs(11_000_000),
        action: Action::FocusLoss,
    };
    let mut rig = Fake::new(vec![focus], &[(30_000_000, Command::Quit)], i64::MAX);
    rig.disconnected_at = 11_100_000;
    game::live::run_chart(&mut loaded, &mut rig).unwrap();
    let one = &rig.reports[0];
    assert_eq!(closing(one).end, ClosingEnd::RanOut);
    assert_eq!(closing(one).ended_at, TimeUs(FAILS_AT + 1_000_000));
    assert_eq!(rig.shown_at, [RUNS_OUT_AT]);
}

#[test]
fn a_suspend_cuts_closing_and_marks_only_what_recording_saw() {
    let dir = tempfile::tempdir().unwrap();
    let events = Events::default();
    let mut loaded = closing_loaded(
        dir.path(),
        chart(),
        1,
        FailureAction::Close,
        &events,
        None,
        TimeUs(1_000 * MS),
    );
    let commands = [
        (9_500_000, Command::Quit),
        (9_500_000, Command::Suspend),
        (15_000_000, Command::Quit),
    ];
    let mut rig = Fake::new(Vec::new(), &commands, i64::MAX);
    game::live::run_chart(&mut loaded, &mut rig).unwrap();
    let one = &rig.reports[0];
    assert_eq!(one.end, PlayEnd::Aborted(AbortCause::Quit));
    assert_eq!(
        closing(one),
        ClosingReport {
            started_at: TimeUs(1_200_000),
            ended_at: TimeUs(1_200_000),
            end: ClosingEnd::Cut(AbortCause::Suspend),
        }
    );
    assert!(status(one).incomplete.suspend);
    assert_eq!(rig.shown_at, [9_500_000]);

    for (case, carried, commands, ended, marked) in [
        (
            "handshake",
            Some(Command::Suspend),
            vec![],
            CLOSING_AT,
            true,
        ),
        (
            "closing",
            None,
            vec![(11_000_000, Command::Suspend)],
            11_000_000,
            false,
        ),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let mut loaded = failing(dir.path(), FailureAction::Close, &Events::default());
        let mut rig = failing_rig(&commands);
        rig.in_close = carried;
        game::live::run_chart(&mut loaded, &mut rig).unwrap();
        let one = &rig.reports[0];
        assert_eq!(one.end, PlayEnd::Aborted(AbortCause::GaugeFailed), "{case}");
        assert_eq!(
            closing(one).end,
            ClosingEnd::Cut(AbortCause::Suspend),
            "{case}"
        );
        assert_eq!(closing(one).ended_at, TimeUs(ended - ORIGIN), "{case}");
        assert_eq!(status(one).incomplete.suspend, marked, "{case}");
        assert_eq!(rig.shown_at, [ended], "{case}");
        closed_after_the_cut(&rig, 1, 1);
    }
    let dir = tempfile::tempdir().unwrap();
    let mut loaded = failing(dir.path(), FailureAction::Close, &Events::default());
    let mut rig = failing_rig(&[(11_000_000, Command::Suspend), (11_000_000, Command::Retry)]);
    game::live::run_chart(&mut loaded, &mut rig).unwrap();
    assert_eq!(closing(&rig.reports[0]).end, ClosingEnd::Retry);
    assert!(!status(&rig.reports[0]).incomplete.suspend);
    assert_eq!(rig.reports.len(), 2);
}

#[test]
fn failures_cut_closing_with_their_diagnostics() {
    for at in [11_000_000, RUNS_OUT_AT] {
        let dir = tempfile::tempdir().unwrap();
        let mut loaded = failing(dir.path(), FailureAction::Close, &Events::default());
        let mut rig = failing_rig(&[]);
        rig.input_fails_at = at;
        let ran = game::live::run_chart(&mut loaded, &mut rig);
        assert!(
            matches!(ran, Err(LiveError::Input(InputWaitError::Gone))),
            "{ran:?}"
        );
        let one = &rig.reports[0];
        assert_eq!(one.end, PlayEnd::Aborted(AbortCause::GaugeFailed));
        assert_eq!(
            closing(one).end,
            ClosingEnd::Cut(AbortCause::InputFailed),
            "{at}"
        );
        assert_eq!(closing(one).ended_at, TimeUs(at - ORIGIN));
        assert_eq!(one.input_error, Some(InputWaitError::Gone));
        assert!(!status(one).incomplete.any());
        assert_eq!(rig.shown_at, [at]);
        closed_after_the_cut(&rig, 1, 1);

        let dir = tempfile::tempdir().unwrap();
        let mut loaded = failing(dir.path(), FailureAction::Close, &Events::default());
        let mut rig = failing_rig(&[]);
        rig.output_fails_at = at;
        game::live::run_chart(&mut loaded, &mut rig).unwrap();
        let one = &rig.reports[0];
        assert_eq!(
            closing(one).end,
            ClosingEnd::Cut(AbortCause::OutputFailed),
            "{at}"
        );
        assert_eq!(closing(one).ended_at, TimeUs(at - ORIGIN));
        assert_eq!(one.output_error, Some(audio::OutputError::DeviceLost));
        assert_eq!(rig.shown_at, [at]);
        closed_after_the_cut(&rig, 1, 1);
    }
    let dir = tempfile::tempdir().unwrap();
    let mut loaded = failing(dir.path(), FailureAction::Close, &Events::default());
    let mut rig = failing_rig(&[]);
    rig.screen_fails_at = 11_000_000;
    game::live::run_chart(&mut loaded, &mut rig).unwrap();
    let one = &rig.reports[0];
    assert_eq!(closing(one).end, ClosingEnd::Cut(AbortCause::ScreenFailed));
    assert_eq!(closing(one).ended_at, TimeUs(11_000_000 - ORIGIN));
    closed_after_the_cut(&rig, 1, 1);
}

#[test]
fn closing_lasts_the_declared_close_at_least_the_floor() {
    for (declared, lasts) in [
        (None, 1_000_000),
        (Some(0), 1_000_000),
        (Some(-1), 1_000_000),
        (Some(500_000), 1_000_000),
        (Some(3_000_000), 3_000_000),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let mut loaded = failing(dir.path(), FailureAction::Close, &Events::default());
        let mut rig = failing_rig(&[]);
        rig.declared_close = declared.map(TimeUs);
        game::live::run_chart(&mut loaded, &mut rig).unwrap();
        let c = closing(&rig.reports[0]);
        assert_eq!(c.end, ClosingEnd::RanOut, "{declared:?}");
        assert_eq!(c.ended_at.0 - c.started_at.0, lasts, "{declared:?}");
    }
}

#[test]
fn closing_time_and_deadline_saturate() {
    let max_ms = TimeUs(i64::from(i32::MAX) * 1_000);
    assert_eq!(game::CLOSE_FLOOR, TimeUs(1_000_000));
    assert_eq!(game::closing_time(None), game::CLOSE_FLOOR);
    assert_eq!(
        game::closing_time(Some(TimeUs(i64::MIN))),
        game::CLOSE_FLOOR
    );
    assert_eq!(
        game::closing_time(Some(TimeUs(1_000_001))),
        TimeUs(1_000_001)
    );
    assert_eq!(game::closing_time(Some(max_ms)), max_ms);
    assert_eq!(
        game::closing_deadline(TimeUs(i64::MAX - 5), Some(max_ms)),
        TimeUs(i64::MAX)
    );
    assert_eq!(
        game::closing_deadline(TimeUs(i64::MAX - 5), None),
        TimeUs(i64::MAX)
    );
    assert_eq!(
        game::closing_deadline(TimeUs(2_000), Some(max_ms)),
        TimeUs(2_000 + max_ms.0)
    );
}

#[test]
fn hold_until_adds_the_margins_saturating() {
    let ending = game::PlayEnding {
        finish_margin: TimeUs(3_000_000),
        fadeout: TimeUs(1_000_000),
    };
    assert_eq!(game::FINISH_MARGIN, TimeUs(5_000_000));
    assert_eq!(
        game::hold_until(game::finish_point(TimeUs(1_234_567)), ending),
        TimeUs(9_234_567)
    );
    let negative = game::PlayEnding {
        fadeout: TimeUs(-1_000),
        ..ending
    };
    assert_eq!(
        game::hold_until(game::finish_point(TimeUs(1_234_567)), negative),
        TimeUs(9_234_567)
    );
    let negative_margin = game::PlayEnding {
        finish_margin: TimeUs(-3_000_000),
        ..ending
    };
    assert_eq!(
        game::hold_until(game::finish_point(TimeUs(1_234_567)), negative_margin),
        TimeUs(6_234_567)
    );
    assert_eq!(
        game::hold_until(
            game::finish_point(TimeUs(1_234_567)),
            game::PlayEnding::NONE
        ),
        TimeUs(6_234_567)
    );
    assert_eq!(
        game::hold_until(game::finish_point(TimeUs(i64::MAX - 1)), ending),
        TimeUs(i64::MAX)
    );
}

#[test]
fn fade_deadline_is_none_without_a_positive_fadeout() {
    assert_eq!(
        game::fade_deadline(TimeUs(8_000_000), TimeUs(1_000_000)),
        Some(TimeUs(9_000_000))
    );
    assert_eq!(game::fade_deadline(TimeUs(8_000_000), TimeUs(0)), None);
    assert_eq!(game::fade_deadline(TimeUs(8_000_000), TimeUs(-1_000)), None);
    assert_eq!(
        game::fade_deadline(TimeUs(i64::MAX - 1), TimeUs(1_000_000)),
        Some(TimeUs(i64::MAX))
    );
}

#[test]
fn a_closing_with_no_watermark_saves_nothing_and_shows_its_result() {
    let dir = tempfile::tempdir().unwrap();
    let events = Events::default();
    let mut loaded = closing_loaded(
        dir.path(),
        chart(),
        1,
        FailureAction::Close,
        &events,
        None,
        TimeUs(0),
    );
    let commands = [
        (CLOCK_START + 1_000, Command::Quit),
        (15_000_000, Command::Quit),
    ];
    let mut rig = Fake::new(Vec::new(), &commands, i64::MAX);
    game::live::run_chart(&mut loaded, &mut rig).unwrap();
    let one = &rig.reports[0];
    assert_eq!(one.end, PlayEnd::Aborted(AbortCause::Quit));
    assert_eq!(closing(one).end, ClosingEnd::RanOut);
    assert_eq!((one.record.as_ref(), one.saved.as_ref()), (None, None));
    assert_eq!(rig.shown_at, [CLOCK_START + 1_001_000]);
}

#[test]
fn a_failed_abort_close_marks_the_record_and_ends_the_run() {
    for carried in [None, Some(Command::Retry)] {
        let dir = tempfile::tempdir().unwrap();
        let events = Events::default();
        let mut loaded = failing(dir.path(), FailureAction::Close, &events);
        let mut rig = failing_rig(&[]);
        rig.abort_close_fails = Some(InputWaitError::Timeout);
        rig.in_close = carried;
        let ran = game::live::run_chart(&mut loaded, &mut rig);
        assert!(
            matches!(ran, Err(LiveError::Input(InputWaitError::Timeout))),
            "{ran:?}"
        );
        assert_eq!(rig.abort_closes.len(), 1);
        assert_eq!(rig.end_feedbacks, 0);
        let [one] = &rig.reports[..] else {
            panic!("{} plays", rig.reports.len());
        };
        let record = one.record.as_ref().unwrap();
        assert!(record.status.incomplete.input_failed);
        assert!(record.arrivals.is_empty());
        let retried = carried.is_some();
        assert_eq!(
            closing(one).end,
            if retried {
                ClosingEnd::Retry
            } else {
                ClosingEnd::Cut(AbortCause::InputFailed)
            }
        );
        let mut expected = vec![SessionEvent::Load, start(1)];
        if retried {
            expected.push(SessionEvent::Retry { attempt: 1 });
        }
        expected.push(end(1, replay::EndStatus::EndedMidway));
        if !retried {
            expected.push(SessionEvent::Result { attempt: 1 });
        }
        assert_eq!(events.all(), expected);
    }
}

#[test]
fn a_window_close_beside_a_retry_in_closing_ends_the_run() {
    let dir = tempfile::tempdir().unwrap();
    let events = Events::default();
    let mut loaded = failing(dir.path(), FailureAction::Close, &events);
    let mut rig = Fake::new(Vec::new(), &[(11_000_000, Command::Retry)], 11_000_000);
    let left = game::live::run_chart(&mut loaded, &mut rig).unwrap();
    assert_eq!(left, game::Leave::Quit);
    assert_eq!(
        closing(&rig.reports[0]).end,
        ClosingEnd::Cut(AbortCause::Quit)
    );
    assert_eq!(
        events.all(),
        [
            SessionEvent::Load,
            start(1),
            end(1, replay::EndStatus::EndedMidway)
        ]
    );
}

#[test]
fn an_unknown_shown_gauge_resolves_to_the_first_everywhere() {
    for (displayed, resolved, closes) in [(5, 0, false), (1, 1, true)] {
        let dir = tempfile::tempdir().unwrap();
        let mut loaded = closing_loaded(
            dir.path(),
            sixteen(),
            displayed,
            FailureAction::Close,
            &Events::default(),
            None,
            TimeUs(1_000 * MS),
        );
        let mut rig = failing_rig(&[]);
        game::live::run_chart(&mut loaded, &mut rig).unwrap();
        let index = game::GaugeIndex(resolved);
        assert_eq!(loaded.displayed(), index, "{displayed}");
        assert_eq!(rig.attempts[0].displayed, index, "{displayed}");
        let one = &rig.reports[0];
        assert_eq!(one.displayed_gauge, index, "{displayed}");
        assert_eq!(one.closing.is_some(), closes, "{displayed}");
    }
}

struct BestsSink {
    local: game::LocalRecords,
    count: Option<game::BestView>,
    answers: Vec<([u8; 32], game::BestLookup)>,
    asked: std::sync::Arc<std::sync::Mutex<Vec<game::BestKey>>>,
}

impl game::RecordSink for BestsSink {
    fn save(&mut self, rec: &replay::PlayRecord) -> Result<game::RecordRef, game::SaveError> {
        self.local.save(rec)
    }

    fn after_result(&mut self, _: &game::SavedPlay<'_>) -> Option<game::BestView> {
        self.count.clone()
    }

    fn best_before(&mut self, key: &game::BestKey, _: &rules::RulePreset) -> game::BestLookup {
        self.asked.lock().unwrap().push(*key);
        self.answers
            .iter()
            .find(|(h, _)| *h == key.preset_sha256)
            .map_or(game::BestLookup::Unavailable, |(_, a)| a.clone())
    }
}

struct TotalsSink {
    local: game::LocalRecords,
    answer: Option<game::PlayerTotals>,
    order: std::sync::Arc<std::sync::Mutex<Vec<&'static str>>>,
}

impl game::RecordSink for TotalsSink {
    fn save(&mut self, rec: &replay::PlayRecord) -> Result<game::RecordRef, game::SaveError> {
        self.local.save(rec)
    }

    fn after_result(&mut self, _: &game::SavedPlay<'_>) -> Option<game::BestView> {
        self.order.lock().unwrap().push("after_result");
        None
    }

    fn totals(&mut self) -> Option<game::PlayerTotals> {
        self.order.lock().unwrap().push("totals");
        self.answer
    }
}

#[test]
fn the_result_reads_the_totals_once_after_the_count() {
    use game::MenuCommand::{NextPreset, PrevPreset};
    let totals = game::PlayerTotals {
        plays: 7,
        clears: 3,
        counts: [101, 202, 303, 404, 505],
        play_us: 12_345_900_000,
    };
    for answer in [Some(totals), None] {
        let dir = tempfile::tempdir().unwrap();
        let root = DataRoot::new(dir.path().to_owned());
        let mut settings = tapestry_settings(&root);
        settings.device.input_offset_us = OFFSET;
        let chart_path = dir.path().join("play.chart");
        std::fs::write(&chart_path, b"built in code").unwrap();
        let order = std::sync::Arc::<std::sync::Mutex<Vec<&'static str>>>::default();
        let parts = Parts {
            ingest: Box::new(Built(chart())),
            records: Some(Box::new(TotalsSink {
                local: game::LocalRecords::new(root.records()),
                answer,
                order: std::sync::Arc::clone(&order),
            })),
            ..Parts::standard(&root, &settings.player)
        };
        let config = SessionConfig {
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
        };
        let mut loaded = Loaded::load(root, settings, &chart_path, config, parts).unwrap();
        let items = vec![key(9_303_000, Z, 1), key(9_353_000, Z, 0)];
        let mut rig = Fake::new(items, &[(18_000_000, Command::Quit)], 21_000_000);
        rig.compared_order = std::sync::Arc::clone(&order);
        rig.menu = vec![
            (16_000_000, NextPreset),
            (16_100_000, NextPreset),
            (16_200_000, PrevPreset),
        ];
        game::live::run_chart(&mut loaded, &mut rig).unwrap();
        assert_eq!(
            *order.lock().unwrap(),
            ["after_result", "totals", "result_compared"],
            "{answer:?}"
        );
        let views: Vec<_> = [15_999_000, 16_050_000, 16_150_000, 16_250_000]
            .map(|at| shown(&rig, at))
            .to_vec();
        assert_ne!(viewed(views[0]), viewed(views[1]));
        for screen in &views {
            assert_eq!(screen.totals(), Some(answer), "{answer:?}");
        }
        let mut again = views[3].clone();
        let mut asked = 0;
        again.read_totals(&mut || {
            asked += 1;
            Some(game::PlayerTotals::default())
        });
        assert_eq!((asked, again.totals()), (0, Some(answer)), "{answer:?}");
    }
}

fn loaded_with_bests(
    dir: &Path,
    ingest: Box<dyn game::ChartIngest>,
    count: Option<game::BestView>,
    answers: Vec<([u8; 32], game::BestLookup)>,
) -> (Loaded, std::sync::Arc<std::sync::Mutex<Vec<game::BestKey>>>) {
    let root = DataRoot::new(dir.to_owned());
    let mut settings = tapestry_settings(&root);
    settings.device.input_offset_us = OFFSET;
    let chart_path = dir.join("play.chart");
    std::fs::write(&chart_path, b"built in code").unwrap();
    let asked = std::sync::Arc::default();
    let parts = Parts {
        ingest,
        records: Some(Box::new(BestsSink {
            local: game::LocalRecords::new(root.records()),
            count,
            answers,
            asked: std::sync::Arc::clone(&asked),
        })),
        ..Parts::standard(&root, &settings.player)
    };
    let config = SessionConfig {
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
    };
    (
        Loaded::load(root, settings, &chart_path, config, parts).unwrap(),
        asked,
    )
}

fn best(ex: u32, bp: u32, clear: game::BestLamp) -> game::BestScore {
    game::BestScore {
        plays: 3,
        ex: Some(ex),
        bp: Some(bp),
        max_combo: None,
        clear: Some(clear),
    }
}

fn compared(screen: &ResultScreen) -> game::BestCompare {
    ready(screen)
        .best
        .expect("the best was read before the view showed")
}

#[test]
fn each_view_compares_with_its_presets_best_before_the_play() {
    use game::BestCompare::Known;
    use game::MenuCommand::{NextPreset, PrevPreset};
    use game::{BestFigures, BestLamp, BestLookup, BestRate, BestView, Rate};
    let dir = tempfile::tempdir().unwrap();
    let hash = |p: &rules::RulePreset| replay::preset_hash(p);
    let count = BestView::Counted {
        play: (0, 0),
        previous: Some(best(1, 5, BestLamp::Cleared { gauge: 0 })),
        current: best(2, 1, BestLamp::Cleared { gauge: 0 }),
        ineligible: None,
    };
    let answers = vec![
        (
            hash(&rules::beatoraja_style()),
            BestLookup::Known(best(3, 0, BestLamp::FullCombo)),
        ),
        (hash(&rules::lr2_style()), BestLookup::KnownEmpty),
        (hash(&rules::tapestry()), BestLookup::KnownEmpty),
    ];
    let (mut loaded, asked) =
        loaded_with_bests(dir.path(), Box::new(Built(chart())), Some(count), answers);
    let items = vec![key(9_303_000, Z, 1), key(9_353_000, Z, 0)];
    let mut rig = Fake::new(items, &[(18_000_000, Command::Retry)], 21_000_000);
    rig.menu = vec![
        (16_000_000, NextPreset),
        (16_100_000, NextPreset),
        (16_200_000, PrevPreset),
        (16_300_000, NextPreset),
        (16_400_000, NextPreset),
    ];
    game::live::run_chart(&mut loaded, &mut rig).unwrap();
    let own = ready(shown(&rig, 15_999_000));
    let (ex, bp) = (own.tally.ex_score, own.tally.bp);
    assert_eq!((own.figures.notes, own.figures.max_ex), (2, 4));
    assert!(ex > 1 && bp == 1, "{:?}", own.tally);
    let events = &rig.reports[0]
        .result
        .as_ref()
        .unwrap()
        .evaluation
        .as_ref()
        .unwrap()
        .events;
    assert_eq!(own.figures.timing, game::TimingStats::of(events));
    assert_eq!(own.figures.timing.map(|t| t.samples), Some(1));
    assert_eq!(own.figures.duration_us, game::mean_duration(events, 2));
    assert!(own.figures.duration_us.is_some_and(|d| d >= 500_000));
    assert_eq!(own.figures.rate, game::Rate::of(ex, 4));
    let rate = |best_ex| {
        Some(BestRate {
            rate: Rate::of(best_ex, 4).unwrap(),
            updated: ex > best_ex,
        })
    };
    assert_eq!(
        compared(shown(&rig, 15_999_000)),
        Known(BestFigures {
            ex: 1,
            ex_diff: i64::from(ex) - 1,
            bp: Some(5),
            bp_diff: Some(i64::from(bp) - 5),
            clear: Some(BestLamp::Cleared { gauge: 0 }),
            max_combo: None,
            max_combo_diff: None,
            ex_updated: true,
            bp_updated: true,
            rate: rate(1),
        })
    );
    let beatoraja = ready(shown(&rig, 16_050_000));
    let max = beatoraja.figures.max_ex;
    assert_eq!(
        compared(shown(&rig, 16_050_000)),
        Known(BestFigures {
            ex: 3,
            ex_diff: i64::from(beatoraja.tally.ex_score) - 3,
            bp: Some(0),
            bp_diff: Some(i64::from(beatoraja.tally.bp)),
            clear: Some(BestLamp::FullCombo),
            max_combo: None,
            max_combo_diff: None,
            ex_updated: beatoraja.tally.ex_score > 3,
            bp_updated: false,
            rate: Some(BestRate {
                rate: Rate::of(3, max).unwrap(),
                updated: beatoraja.tally.ex_score > 3,
            }),
        })
    );
    let lr2 = ready(shown(&rig, 16_150_000));
    let empty = compared(shown(&rig, 16_150_000));
    assert_eq!(
        empty,
        Known(BestFigures {
            ex: 0,
            ex_diff: i64::from(lr2.tally.ex_score),
            bp: None,
            bp_diff: None,
            clear: None,
            max_combo: None,
            max_combo_diff: None,
            ex_updated: lr2.tally.ex_score > 0,
            bp_updated: true,
            rate: Some(BestRate {
                rate: Rate::of(0, lr2.figures.max_ex).unwrap(),
                updated: lr2.tally.ex_score > 0,
            }),
        })
    );
    assert_eq!(
        compared(shown(&rig, 16_250_000)),
        compared(shown(&rig, 16_050_000))
    );
    assert_eq!(compared(shown(&rig, 16_350_000)), empty);
    assert_eq!(
        compared(shown(&rig, 16_450_000)),
        compared(shown(&rig, 15_999_000))
    );
    let chart_sha = rig.reports[0]
        .record
        .as_ref()
        .unwrap()
        .chart
        .identity
        .sha256;
    let asked = asked.lock().unwrap().clone();
    assert_eq!(
        asked,
        [
            hash(&rules::tapestry()),
            hash(&rules::beatoraja_style()),
            hash(&rules::lr2_style()),
            hash(&rules::tapestry()),
        ]
        .map(|preset_sha256| game::BestKey {
            ln_mode: bms_model::LnMode::Ln,
            chart_sha256: chart_sha,
            preset_sha256,
        })
    );
}

#[test]
fn an_uncounted_play_reads_its_own_best_and_a_random_chart_has_no_best_rate() {
    use game::{BestCompare, BestLookup, BestView};
    let tapestry = replay::preset_hash(&rules::tapestry());
    let items = || vec![key(9_303_000, Z, 1), key(9_353_000, Z, 0)];
    let not_counted = || {
        Some(BestView::NotCounted(game::BestMiss::unexpected(
            "not saved",
        )))
    };
    let dir = tempfile::tempdir().unwrap();
    let (mut loaded, asked) = loaded_with_bests(
        dir.path(),
        Box::new(Built(chart())),
        not_counted(),
        Vec::new(),
    );
    let mut rig = Fake::new(items(), &[(16_000_000, Command::Retry)], 17_000_000);
    game::live::run_chart(&mut loaded, &mut rig).unwrap();
    assert_eq!(compared(shown(&rig, 15_999_000)), BestCompare::Unavailable);
    assert_eq!(asked.lock().unwrap()[1].preset_sha256, tapestry);
    let mut fixed = chart();
    fixed.identity.random_results = vec![2];
    for (ingest, rated) in [
        (
            Box::new(Drew(fixed.clone())) as Box<dyn game::ChartIngest>,
            false,
        ),
        (Box::new(Built(fixed)), true),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let answers = vec![(
            tapestry,
            BestLookup::Known(best(1, 5, game::BestLamp::Failed)),
        )];
        let (mut loaded, _) = loaded_with_bests(dir.path(), ingest, not_counted(), answers);
        let mut rig = Fake::new(items(), &[(16_000_000, Command::Retry)], 17_000_000);
        game::live::run_chart(&mut loaded, &mut rig).unwrap();
        let own = ready(shown(&rig, 15_999_000));
        let BestCompare::Known(b) = compared(shown(&rig, 15_999_000)) else {
            panic!("unavailable");
        };
        assert_eq!(b.ex_diff, i64::from(own.tally.ex_score) - 1);
        assert_eq!(b.bp_diff, Some(i64::from(own.tally.bp) - 5));
        assert_eq!(b.clear, Some(game::BestLamp::Failed));
        assert_eq!(b.rate.is_some(), rated);
        assert!(own.figures.rate.is_some());
    }
}

fn result_start() -> i64 {
    let dir = tempfile::tempdir().unwrap();
    let mut loaded = loaded(dir.path());
    let mut rig = outro_rig(None, 17_000_000);
    game::live::run_chart(&mut loaded, &mut rig).unwrap();
    rig.shown_at[0]
}

fn outro_rig(timing: Option<game::ResultTiming>, quit_at: i64) -> Fake {
    let items = vec![key(9_303_000, Z, 1), key(9_353_000, Z, 0)];
    let mut rig = Fake::new(items, &[], quit_at);
    rig.timing = timing;
    rig.idle_to_deadline = true;
    rig
}

fn press(rig: &mut Fake, menu: &[(i64, game::MenuCommand)]) {
    for &(at, c) in menu {
        rig.menu.push((at, c));
        rig.at.push((at, Box::new(|| {})));
    }
}

fn timing(outro: i64, input: i64, scene: Option<i64>) -> Option<game::ResultTiming> {
    Some(game::ResultTiming {
        outro: TimeUs(outro),
        input: TimeUs(input),
        scene: scene.map(TimeUs),
    })
}

#[test]
fn commands_before_the_input_time_are_dropped() {
    use game::MenuCommand::{Back, NextPreset, Retry};
    let s = result_start();
    let dir = tempfile::tempdir().unwrap();
    let mut loaded = loaded(dir.path());
    let mut rig = outro_rig(timing(0, 2_000_000, None), i64::MAX);
    press(
        &mut rig,
        &[
            (s + 500_000, NextPreset),
            (s + 1_000_000, Back),
            (s + 1_500_000, Retry),
            (s + 2_500_000, Back),
        ],
    );
    let left = game::live::run_chart(&mut loaded, &mut rig).unwrap();
    assert_eq!(left, game::Leave::Back);
    assert_eq!(rig.shown_at[0], s);
    assert_eq!(rig.accepted, [Back]);
    assert_eq!(
        rig.result_order,
        [
            ("gated", s + 1_000_000),
            ("gated", s + 1_500_000),
            ("outro", s + 2_500_000),
            ("accept", s + 2_500_000)
        ]
    );
    assert_eq!(rig.shows, 1);
    assert_eq!(rig.reports.len(), 1, "no retry");

    let mut loaded = self::loaded(dir.path());
    let mut rig = outro_rig(timing(0, 2_000_000, None), s + 1_000_000);
    press(&mut rig, &[(s + 500_000, Back)]);
    rig.at.push((s + 1_000_000, Box::new(|| {})));
    let left = game::live::run_chart(&mut loaded, &mut rig).unwrap();
    assert_eq!(left, game::Leave::Quit);
    assert_eq!(rig.clock.now().0, s + 1_000_000);
    assert!(rig.accepted.is_empty());
}

#[test]
fn an_accepted_command_is_served_after_its_outro() {
    use game::MenuCommand::{Back, NextPreset, Retry};
    let s = result_start();
    let dir = tempfile::tempdir().unwrap();
    let at = s + 1_000_000;
    let mut loaded = loaded(dir.path());
    let mut rig = outro_rig(timing(500_000, 0, None), at + 5_000_000);
    press(
        &mut rig,
        &[
            (at, Back),
            (at + 200_000, Retry),
            (at + 300_000, NextPreset),
        ],
    );
    let left = game::live::run_chart(&mut loaded, &mut rig).unwrap();
    assert_eq!(left, game::Leave::Back);
    assert_eq!(rig.result_order, [("outro", at), ("accept", at)]);
    assert_eq!(rig.accepted, [Back]);
    assert_eq!(rig.clock.now().0, at + 500_000);
    assert!(rig.idle_waits.iter().any(|&(_, d)| d == at + 500_000));
    assert_eq!(rig.shows, 1, "the preset step was dropped");
    assert_eq!(rig.reports.len(), 1, "the retry was dropped");

    let mut loaded = self::loaded(dir.path());
    let mut rig = outro_rig(timing(500_000, 0, None), at + 2_000_000);
    press(&mut rig, &[(at, Retry), (at + 100_000, Back)]);
    let _ = game::live::run_chart(&mut loaded, &mut rig).unwrap();
    assert_eq!(rig.accepted, [Retry]);
    let next = rig.screen_at.iter().copied().find(|&t| t > s);
    assert_eq!(next, Some(at + 500_000), "{:?}", rig.screen_at);
}

fn emphases(rig: &Fake) -> Vec<(i64, Option<u8>)> {
    rig.screens
        .iter()
        .map(|(at, screen)| match screen.status() {
            game::ViewStatus::Ready(s) => (*at, s.graphs.emphasized),
            other => panic!("{other:?}"),
        })
        .collect()
}

#[test]
fn a_gauge_step_cycles_the_graphs_gauge_within_the_input_gate() {
    use game::MenuCommand::{Back, NextGauge};
    let s = result_start();
    let dir = tempfile::tempdir().unwrap();
    let mut loaded = loaded(dir.path());
    let mut rig = outro_rig(timing(1_000_000, 2_000_000, None), i64::MAX);
    press(
        &mut rig,
        &[
            (s + 1_000_000, NextGauge),
            (s + 2_500_000, NextGauge),
            (s + 3_000_000, NextGauge),
            (s + 4_000_000, Back),
            (s + 4_500_000, NextGauge),
        ],
    );
    let left = game::live::run_chart(&mut loaded, &mut rig).unwrap();
    assert_eq!(left, game::Leave::Back);
    assert_eq!(rig.accepted, [Back]);
    assert_eq!(rig.reports.len(), 1, "no retry");
    let shown = emphases(&rig);
    let Some(&(at, Some(first))) = shown.first() else {
        panic!("{shown:?}");
    };
    assert_eq!(at, s);
    let other = 1 - first;
    assert_eq!(
        shown,
        [
            (s, Some(first)),
            (s + 2_500_000, Some(other)),
            (s + 3_000_000, Some(first)),
        ]
    );

    let mut loaded = self::loaded(dir.path());
    let mut rig = outro_rig(timing(0, 0, None), s + 2_000_000);
    press(
        &mut rig,
        &[(s + 500_000, NextGauge), (s + 1_000_000, NextGauge)],
    );
    let left = game::live::run_chart(&mut loaded, &mut rig).unwrap();
    assert_eq!(left, game::Leave::Quit);
    assert!(rig.accepted.is_empty());
    assert_eq!(rig.reports.len(), 1, "no retry");
    assert_eq!(rig.shows, 3);
}

fn step_from(rig: &Fake, from: usize, step: &str) -> Option<usize> {
    rig.steps
        .iter()
        .skip(from)
        .position(|&s| s == step)
        .map(|i| i + from)
}

#[test]
fn a_retry_from_an_outro_is_prepared_during_it() {
    let s = result_start();
    let dir = tempfile::tempdir().unwrap();
    let at = s + 1_000_000;
    let end = at + 500_000;
    let mut loaded = loaded(dir.path());
    let mut rig = outro_rig(timing(500_000, 0, None), end + 30_000_000);
    press(&mut rig, &[(at, game::MenuCommand::Retry)]);
    let _ = game::live::run_chart(&mut loaded, &mut rig).unwrap();
    assert_eq!(rig.outro_armed, [end]);
    let armed = step_from(&rig, 0, "outro armed").expect("armed");
    let gate = step_from(&rig, armed, "outro gate").expect("the gate");
    let begun = step_from(&rig, gate, "outro attempt").expect("begun reuse-only");
    let step = step_from(&rig, begun, "outro step").expect("the step");
    let screen = step_from(&rig, step, "screen").expect("the result left");
    assert!(
        armed < gate && gate < begun && begun < step && step < screen,
        "{:?}",
        rig.steps
    );
    let audio = step_from(&rig, armed, "audio").expect("the audio");
    assert!(screen < audio, "{:?}", rig.steps);
    assert_eq!(step_from(&rig, screen, "attempt"), None, "{:?}", rig.steps);
    assert!(
        step_from(&rig, screen, "commit").is_some(),
        "{:?}",
        rig.steps
    );
    assert_eq!(rig.reports.len(), 2, "the retry played");
}

#[test]
fn an_unproved_retry_is_prepared_at_the_outros_end() {
    let s = result_start();
    let dir = tempfile::tempdir().unwrap();
    let at = s + 1_000_000;
    let end = at + 500_000;
    let mut loaded = loaded(dir.path());
    let mut rig = outro_rig(timing(500_000, 0, None), end + 30_000_000);
    rig.outro_reuse = false;
    press(&mut rig, &[(at, game::MenuCommand::Retry)]);
    let _ = game::live::run_chart(&mut loaded, &mut rig).unwrap();
    assert_eq!(rig.outro_armed, [end]);
    assert!(!rig.steps.contains(&"outro attempt"), "{:?}", rig.steps);
    let step = step_from(&rig, 0, "outro step").expect("the step");
    assert!(
        step_from(&rig, step, "attempt").is_some(),
        "{:?}",
        rig.steps
    );
    assert_eq!(rig.reports.len(), 2, "the retry played");
}

#[test]
fn a_missed_outro_preparation_prepares_again_at_the_end() {
    let s = result_start();
    let dir = tempfile::tempdir().unwrap();
    let at = s + 1_000_000;
    let end = at + 500_000;
    let mut loaded = loaded(dir.path());
    let mut rig = outro_rig(timing(500_000, 0, None), end + 30_000_000);
    rig.preparations.push(Preparation::Ready);
    rig.preparations.push(Preparation::Missed);
    press(&mut rig, &[(at, game::MenuCommand::Retry)]);
    let _ = game::live::run_chart(&mut loaded, &mut rig).unwrap();
    let begun = step_from(&rig, 0, "outro attempt").expect("begun reuse-only");
    let step = step_from(&rig, begun, "outro step").expect("the step");
    let discard = step_from(&rig, begun, "discard").expect("discarded");
    assert!(discard < step, "{:?}", rig.steps);
    assert!(
        step_from(&rig, step, "attempt").is_some(),
        "{:?}",
        rig.steps
    );
    assert_eq!(rig.reports.len(), 2, "the retry played");
}

#[test]
fn a_loss_under_a_retrys_outro_staging_builds_the_screen_again() {
    let s = result_start();
    let dir = tempfile::tempdir().unwrap();
    let at = s + 1_000_000;
    let end = at + 500_000;
    let mut loaded = loaded(dir.path());
    let mut rig = outro_rig(timing(500_000, 0, None), end + 30_000_000);
    rig.poll_fails_on = 2;
    press(&mut rig, &[(at, game::MenuCommand::Retry)]);
    let ran = game::live::run_chart(&mut loaded, &mut rig);
    assert!(ran.is_ok(), "{ran:?}");
    let begun = step_from(&rig, 0, "outro attempt").expect("begun reuse-only");
    let discard = step_from(&rig, begun, "discard").expect("discarded");
    let step = step_from(&rig, begun, "outro step").expect("the step");
    assert!(discard < step, "{:?}", rig.steps);
    let rebuilt = step_from(&rig, discard, "screen").expect("built again");
    assert!(rebuilt < step, "{:?}", rig.steps);
    assert!(
        step_from(&rig, step, "attempt").is_some(),
        "{:?}",
        rig.steps
    );
    assert_eq!(rig.reports.len(), 2, "the retry played");
}

#[test]
fn a_refused_reveal_opens_no_retry() {
    let s = result_start();
    let dir = tempfile::tempdir().unwrap();
    let at = s + 1_000_000;
    let end = at + 500_000;
    let mut loaded = loaded(dir.path());
    let mut rig = outro_rig(timing(500_000, 0, None), end + 30_000_000);
    rig.outro_reveal_at = i64::MAX;
    press(&mut rig, &[(at, game::MenuCommand::Retry)]);
    let ran = game::live::run_chart(&mut loaded, &mut rig);
    match ran {
        Err(LiveError::Preparation(r)) => assert_eq!(r.reason, "refused before its reveal"),
        other => panic!("{other:?}"),
    }
    let step = step_from(&rig, 0, "outro step").expect("the step");
    assert!(
        step_from(&rig, step, "discard").is_some(),
        "{:?}",
        rig.steps
    );
    for none in ["screen", "commit", "open", "outro withdrawn"] {
        assert!(
            !rig.steps[step..].contains(&none),
            "{none}: {:?}",
            rig.steps
        );
    }
    assert_eq!(rig.reports.len(), 1, "no retry");
}

#[test]
fn a_close_during_a_retrys_outro_withdraws_it() {
    let s = result_start();
    let dir = tempfile::tempdir().unwrap();
    let at = s + 1_000_000;
    let mut loaded = loaded(dir.path());
    let mut rig = outro_rig(timing(5_000_000, 0, None), at + 1_000_000);
    rig.pending_polls = 1_000_000;
    press(&mut rig, &[(at, game::MenuCommand::Retry)]);
    rig.at.push((at + 1_000_000, Box::new(|| {})));
    let left = game::live::run_chart(&mut loaded, &mut rig).unwrap();
    assert_eq!(left, game::Leave::Quit);
    assert!(rig.clock.now().0 < at + 5_000_000);
    let begun = step_from(&rig, 0, "outro attempt").expect("begun reuse-only");
    let withdrawn = step_from(&rig, begun, "outro withdrawn").expect("withdrawn");
    assert!(
        step_from(&rig, withdrawn, "discard").is_some(),
        "{:?}",
        rig.steps
    );
    assert_eq!(rig.reports.len(), 1, "no retry");
}

#[test]
fn a_retry_leaves_its_result_only_once_revealed() {
    let s = result_start();
    let dir = tempfile::tempdir().unwrap();
    let at = s + 1_000_000;
    let end = at + 500_000;
    let mut loaded = loaded(dir.path());
    let mut rig = outro_rig(timing(500_000, 0, None), end + 30_000_000);
    rig.outro_reveal_at = end + 5_000;
    press(&mut rig, &[(at, game::MenuCommand::Retry)]);
    let _ = game::live::run_chart(&mut loaded, &mut rig).unwrap();
    let steps = rig.steps.iter().filter(|&&s| s == "outro step").count();
    assert!(steps >= 2, "pending first: {:?}", rig.steps);
    let next = rig.screen_at.iter().copied().find(|&t| t > s);
    assert!(
        next.is_some_and(|t| t >= end + 5_000),
        "{:?}",
        rig.screen_at
    );
    assert_eq!(rig.reports.len(), 2, "the retry played");
}

#[test]
fn a_fallback_during_a_retrys_outro_opens_it_at_once() {
    let s = result_start();
    let dir = tempfile::tempdir().unwrap();
    let at = s + 1_000_000;
    let mut loaded = loaded(dir.path());
    let mut rig = outro_rig(timing(5_000_000, 0, None), at + 30_000_000);
    rig.timing_until = at + 200_000;
    rig.outro_reveal_at = at + 200_000;
    press(&mut rig, &[(at, game::MenuCommand::Retry)]);
    rig.at.push((at + 200_000, Box::new(|| {})));
    let _ = game::live::run_chart(&mut loaded, &mut rig).unwrap();
    let next = rig.screen_at.iter().copied().find(|&t| t > s);
    assert!(
        next.is_some_and(|t| t < at + 5_000_000),
        "{:?}",
        rig.screen_at
    );
    assert_eq!(rig.reports.len(), 2, "the retry played");
}

#[test]
fn a_preset_edited_during_a_retrys_outro_prepares_again() {
    let s = result_start();
    let dir = tempfile::tempdir().unwrap();
    let path = write_user_preset(dir.path(), &rules::tapestry());
    let mut loaded = loaded_with(dir.path(), "mine");
    let at = s + 1_000_000;
    let end = at + 2_000_000;
    let mut rig = outro_rig(timing(2_000_000, 0, None), end + 30_000_000);
    press(&mut rig, &[(at, game::MenuCommand::Retry)]);
    let mut edited = rules::tapestry();
    edited.gauges.reverse();
    for g in &mut edited.gauges {
        g.id = format!("{}-edited", g.id);
    }
    let to = edited.clone();
    rig.at
        .push((at + 1_000_000, Box::new(move || rewrite_preset(&path, &to))));
    game::live::run_chart(&mut loaded, &mut rig).unwrap();
    let begun = step_from(&rig, 0, "outro attempt").expect("begun reuse-only");
    let step = step_from(&rig, begun, "outro step").expect("the step");
    assert!(
        step_from(&rig, step, "attempt").is_some(),
        "{:?}",
        rig.steps
    );
    let [_, during, again] = &rig.begun[..] else {
        panic!("{:?}", rig.begun);
    };
    assert!(during.changes(again).preset);
    assert_eq!(rig.reports[1].preset, mine(edited));
}

#[test]
fn a_refusal_during_a_retrys_outro_refuses_its_reveal() {
    let s = result_start();
    let dir = tempfile::tempdir().unwrap();
    let at = s + 1_000_000;
    let end = at + 500_000;
    let mut loaded = loaded(dir.path());
    let mut rig = outro_rig(timing(500_000, 0, None), end + 30_000_000);
    let why = PreparationRefusal {
        location: None,
        reason: "a font cannot be drawn".to_owned(),
    };
    rig.preparations = vec![Preparation::Ready, Preparation::Refused(why.clone())];
    press(&mut rig, &[(at, game::MenuCommand::Retry)]);
    let ran = game::live::run_chart(&mut loaded, &mut rig);
    match ran {
        Err(LiveError::Preparation(r)) => assert_eq!(r, why),
        other => panic!("{other:?}"),
    }
    let begun = step_from(&rig, 0, "outro attempt").expect("begun reuse-only");
    let refused = step_from(&rig, begun, "outro refused").expect("refused");
    let step = step_from(&rig, refused, "outro step").expect("the step");
    assert!(rig.clock.now().0 >= end);
    assert!(!rig.steps[step..].contains(&"commit"), "{:?}", rig.steps);
    assert_eq!(rig.reports.len(), 1, "no retry");
}

#[test]
fn the_close_during_an_outro_ends_the_run_at_once() {
    let s = result_start();
    let at = s + 1_000_000;
    let dir = tempfile::tempdir().unwrap();
    let mut loaded = loaded(dir.path());
    let mut rig = outro_rig(timing(5_000_000, 0, None), at + 300_000);
    rig.settle_cost = 800_000;
    rig.screen_fails_at = at + 300_000;
    rig.prepare_fails_from = 2;
    press(&mut rig, &[(at, game::MenuCommand::Back)]);
    let left = game::live::run_chart(&mut loaded, &mut rig).unwrap();
    assert_eq!(left, game::Leave::Quit);
    assert_eq!(rig.clock.now().0, at + 800_000);
    assert_eq!(rig.prepares, 1, "no recovery");
    assert!(rig.served.is_empty());

    let mut loaded = self::loaded(dir.path());
    let mut rig = outro_rig(timing(5_000_000, 0, None), s + 2_000_000);
    press(&mut rig, &[(s + 1_000_000, game::MenuCommand::Back)]);
    rig.at.push((s + 2_000_000, Box::new(|| {})));
    let left = game::live::run_chart(&mut loaded, &mut rig).unwrap();
    assert_eq!(left, game::Leave::Quit);
    assert_eq!(rig.clock.now().0, s + 2_000_000);
}

#[test]
fn the_scene_time_accepts_back_with_its_outro() {
    let s = result_start();
    let dir = tempfile::tempdir().unwrap();
    let mut loaded = loaded(dir.path());
    let mut rig = outro_rig(timing(500_000, 1_000_000, Some(3_000_000)), s + 10_000_000);
    let left = game::live::run_chart(&mut loaded, &mut rig).unwrap();
    assert_eq!(left, game::Leave::Back);
    assert_eq!(rig.accepted, [game::MenuCommand::Back]);
    assert_eq!(rig.result_order[0], ("outro", s + 3_000_000));
    assert_eq!(rig.clock.now().0, s + 3_500_000);
}

#[test]
fn input_and_scene_count_from_the_rigs_origin() {
    use game::MenuCommand::Back;
    let s = result_start();
    let o = s + 300_000;
    let dir = tempfile::tempdir().unwrap();
    let mut loaded = loaded(dir.path());
    let mut rig = outro_rig(timing(0, 2_000_000, None), i64::MAX);
    rig.origin_delay = Some(300_000);
    press(&mut rig, &[(s + 2_100_000, Back), (o + 2_000_000, Back)]);
    let left = game::live::run_chart(&mut loaded, &mut rig).unwrap();
    assert_eq!(left, game::Leave::Back);
    assert_eq!(
        rig.result_order,
        [
            ("gated", s + 2_100_000),
            ("outro", o + 2_000_000),
            ("accept", o + 2_000_000)
        ]
    );

    let mut loaded = self::loaded(dir.path());
    let mut rig = outro_rig(timing(0, 0, Some(3_000_000)), i64::MAX);
    rig.origin_delay = Some(300_000);
    let left = game::live::run_chart(&mut loaded, &mut rig).unwrap();
    assert_eq!(left, game::Leave::Back);
    assert_eq!(rig.result_order[0], ("outro", o + 3_000_000));
}

#[test]
fn with_no_skin_timing_commands_act_at_once() {
    let s = result_start();
    let dir = tempfile::tempdir().unwrap();
    let mut loaded = loaded(dir.path());
    let mut rig = outro_rig(None, i64::MAX);
    press(&mut rig, &[(s + 1, game::MenuCommand::Back)]);
    let left = game::live::run_chart(&mut loaded, &mut rig).unwrap();
    assert_eq!(left, game::Leave::Back);
    assert_eq!(rig.result_order, [("outro", s + 1), ("accept", s + 1)]);
    assert_eq!(rig.served, [(game::MenuCommand::Back, s + 1)]);
    assert_eq!(rig.clock.now().0, s + 1);
}

#[test]
fn a_press_before_the_input_time_is_dropped_after_a_recovery() {
    use game::MenuCommand::Back;
    let s = result_start();
    let dir = tempfile::tempdir().unwrap();
    let mut loaded = loaded(dir.path());
    let mut rig = outro_rig(timing(0, 2_000_000, None), i64::MAX);
    rig.screen_fails_at = s + 400_000;
    rig.at.push((s + 400_000, Box::new(|| {})));
    rig.prepare_cost = 2_000_000;
    rig.menu.push((s + 500_000, Back));
    press(&mut rig, &[(s + 3_000_000, Back)]);
    let left = game::live::run_chart(&mut loaded, &mut rig).unwrap();
    assert_eq!(left, game::Leave::Back);
    assert!(
        rig.screen_at.contains(&(s + 400_000)),
        "{:?}",
        rig.screen_at
    );
    assert_eq!(rig.accepted, [Back]);
    assert_eq!(rig.result_order[0], ("outro", s + 3_000_000));
}

#[test]
fn a_settle_held_past_the_outro_serves_at_once() {
    let s = result_start();
    let at = s + 1_000_000;
    let dir = tempfile::tempdir().unwrap();
    let mut loaded = loaded(dir.path());
    let mut rig = outro_rig(timing(500_000, 0, None), i64::MAX);
    rig.settle_cost = 800_000;
    rig.screen_fails_at = at + 300_000;
    press(&mut rig, &[(at, game::MenuCommand::Back)]);
    let left = game::live::run_chart(&mut loaded, &mut rig).unwrap();
    assert_eq!(left, game::Leave::Back);
    assert_eq!(rig.served, [(game::MenuCommand::Back, at + 800_000)]);
    assert!(rig.screen_at.iter().all(|&t| t < s), "{:?}", rig.screen_at);
    assert_eq!(rig.shows, 1);
}

#[test]
fn a_screen_lost_mid_outro_keeps_the_command_pending() {
    let s = result_start();
    let at = s + 1_000_000;
    let dir = tempfile::tempdir().unwrap();
    let mut loaded = loaded(dir.path());
    let mut rig = outro_rig(timing(5_000_000, 0, None), i64::MAX);
    rig.screen_fails_at = at + 1_000_000;
    rig.at.push((at + 1_000_000, Box::new(|| {})));
    press(&mut rig, &[(at, game::MenuCommand::Back)]);
    let left = game::live::run_chart(&mut loaded, &mut rig).unwrap();
    assert_eq!(left, game::Leave::Back);
    assert!(
        rig.screen_at.contains(&(at + 1_000_000)),
        "{:?}",
        rig.screen_at
    );
    assert_eq!(rig.served, [(game::MenuCommand::Back, at + 5_000_000)]);
    assert_eq!(rig.result_order, [("outro", at), ("accept", at)]);
}

#[test]
fn an_input_failure_mid_outro_ends_the_run_before_a_recovery() {
    let s = result_start();
    let at = s + 1_000_000;
    let dir = tempfile::tempdir().unwrap();
    let mut loaded = loaded(dir.path());
    let mut rig = outro_rig(timing(5_000_000, 0, None), i64::MAX);
    rig.input_fails_at = at + 1_000_000;
    rig.screen_fails_at = at + 1_000_000;
    rig.prepare_fails_from = 2;
    rig.at.push((at + 1_000_000, Box::new(|| {})));
    press(&mut rig, &[(at, game::MenuCommand::Back)]);
    let ran = game::live::run_chart(&mut loaded, &mut rig);
    assert!(
        matches!(ran, Err(LiveError::Input(InputWaitError::Gone))),
        "{ran:?}"
    );
    assert_eq!(rig.prepares, 1);
    assert_eq!(rig.clock.now().0, at + 1_000_000);
}

#[test]
fn an_input_failure_during_a_retrys_outro_withdraws_it() {
    let s = result_start();
    let at = s + 1_000_000;
    let dir = tempfile::tempdir().unwrap();
    let mut loaded = loaded(dir.path());
    let mut rig = outro_rig(timing(3_000_000, 0, None), i64::MAX);
    rig.pending_polls = 1_000_000;
    rig.input_fails_at = at + 200_000;
    rig.at.push((at + 200_000, Box::new(|| {})));
    press(&mut rig, &[(at, game::MenuCommand::Retry)]);
    let ran = game::live::run_chart(&mut loaded, &mut rig);
    assert!(
        matches!(ran, Err(LiveError::Input(InputWaitError::Gone))),
        "{ran:?}"
    );
    assert!(rig.clock.now().0 < at + 3_000_000);
    let begun = step_from(&rig, 0, "outro attempt").expect("begun reuse-only");
    let withdrawn = step_from(&rig, begun, "outro withdrawn").expect("withdrawn");
    let discards = rig.steps[withdrawn..]
        .iter()
        .filter(|&&s| s == "discard")
        .count();
    assert_eq!(discards, 1, "{:?}", rig.steps);
    assert!(!rig.steps[begun..].contains(&"screen"), "{:?}", rig.steps);
    assert_eq!(rig.reports.len(), 1, "no retry");
}

#[test]
fn the_gate_is_the_pinned_views() {
    use game::MenuCommand::Back;
    let s = result_start();
    let dir = tempfile::tempdir().unwrap();
    let mut loaded = loaded(dir.path());
    let mut rig = outro_rig(None, i64::MAX);
    rig.pinned_timing = Some(timing(500_000, 5_000_000, None));
    press(&mut rig, &[(s + 1_000_000, Back), (s + 6_000_000, Back)]);
    let left = game::live::run_chart(&mut loaded, &mut rig).unwrap();
    assert_eq!(left, game::Leave::Back);
    assert_eq!(
        rig.result_order,
        [
            ("gated", s + 1_000_000),
            ("outro", s + 6_000_000),
            ("accept", s + 6_000_000)
        ]
    );
    assert_eq!(rig.accepted, [Back]);
    assert_eq!(rig.served, [(Back, s + 6_000_000)]);
}

#[test]
fn an_input_failure_during_the_gate_ends_the_run_at_the_first_accepted_press() {
    use game::MenuCommand::Back;
    let s = result_start();
    let dir = tempfile::tempdir().unwrap();
    let mut loaded = loaded(dir.path());
    let mut rig = outro_rig(timing(5_000_000, 3_000_000, None), i64::MAX);
    rig.input_fails_at = s + 500_000;
    press(&mut rig, &[(s + 1_000_000, Back), (s + 3_500_000, Back)]);
    let ran = game::live::run_chart(&mut loaded, &mut rig);
    assert!(
        matches!(ran, Err(LiveError::Input(InputWaitError::Gone))),
        "{ran:?}"
    );
    assert_eq!(rig.result_order[0], ("gated", s + 1_000_000));
    assert_eq!(rig.accepted, [Back]);
    assert_eq!(rig.served, [(Back, s + 3_500_000)]);
}

#[test]
fn what_happens_during_a_held_settle() {
    use game::MenuCommand::{Back, Retry};
    let s = result_start();
    let at = s + 1_000_000;
    let dir = tempfile::tempdir().unwrap();
    let held = |rig: &mut Fake| {
        rig.settle_cost = 800_000;
        press(rig, &[(at, Back)]);
    };
    let mut loaded = loaded(dir.path());
    let mut rig = outro_rig(timing(500_000, 0, None), i64::MAX);
    held(&mut rig);
    rig.menu.push((at + 300_000, Retry));
    assert_eq!(
        game::live::run_chart(&mut loaded, &mut rig).unwrap(),
        game::Leave::Back
    );
    assert_eq!(rig.accepted, [Back]);
    assert_eq!(rig.served, [(Back, at + 800_000)]);
    assert_eq!(rig.reports.len(), 1, "no retry");
    let mut loaded = self::loaded(dir.path());
    let mut rig = outro_rig(timing(5_000_000, 0, None), i64::MAX);
    held(&mut rig);
    rig.timing_until = at + 300_000;
    assert_eq!(
        game::live::run_chart(&mut loaded, &mut rig).unwrap(),
        game::Leave::Back
    );
    assert_eq!(rig.served, [(Back, at + 800_000)]);
    let mut loaded = self::loaded(dir.path());
    let mut rig = outro_rig(timing(5_000_000, 0, None), i64::MAX);
    held(&mut rig);
    rig.input_fails_at = at + 300_000;
    rig.screen_fails_at = at + 300_000;
    rig.prepare_fails_from = 2;
    let ran = game::live::run_chart(&mut loaded, &mut rig);
    assert!(
        matches!(ran, Err(LiveError::Input(InputWaitError::Gone))),
        "{ran:?}"
    );
    assert_eq!(rig.prepares, 1, "no recovery");
}

#[test]
fn a_screen_lost_during_a_short_hold_is_built_again() {
    let s = result_start();
    let at = s + 1_000_000;
    let dir = tempfile::tempdir().unwrap();
    let mut loaded = loaded(dir.path());
    let mut rig = outro_rig(timing(5_000_000, 0, None), i64::MAX);
    rig.settle_cost = 300_000;
    rig.screen_fails_at = at + 100_000;
    press(&mut rig, &[(at, game::MenuCommand::Back)]);
    let left = game::live::run_chart(&mut loaded, &mut rig).unwrap();
    assert_eq!(left, game::Leave::Back);
    assert!(
        rig.screen_at.contains(&(at + 300_000)),
        "{:?}",
        rig.screen_at
    );
    assert_eq!(rig.served, [(game::MenuCommand::Back, at + 5_000_000)]);
}

#[test]
fn a_fallback_during_the_gate_opens_it() {
    let s = result_start();
    let dir = tempfile::tempdir().unwrap();
    let mut loaded = loaded(dir.path());
    let mut rig = outro_rig(timing(500_000, 3_000_000, None), i64::MAX);
    rig.timing_until = s + 500_000;
    press(&mut rig, &[(s + 1_000_000, game::MenuCommand::Back)]);
    let left = game::live::run_chart(&mut loaded, &mut rig).unwrap();
    assert_eq!(left, game::Leave::Back);
    assert_eq!(rig.served, [(game::MenuCommand::Back, s + 1_000_000)]);
}

#[test]
fn the_scene_time_against_the_gate_and_an_outro() {
    use game::MenuCommand::Back;
    let s = result_start();
    let dir = tempfile::tempdir().unwrap();
    let mut loaded = loaded(dir.path());
    let mut rig = outro_rig(timing(500_000, 3_000_000, Some(1_000_000)), i64::MAX);
    let left = game::live::run_chart(&mut loaded, &mut rig).unwrap();
    assert_eq!(left, game::Leave::Back);
    assert_eq!(rig.result_order[0], ("outro", s + 1_000_000));
    assert_eq!(rig.served, [(Back, s + 1_500_000)]);

    let mut loaded = self::loaded(dir.path());
    let mut rig = outro_rig(timing(5_000_000, 0, Some(2_000_000)), i64::MAX);
    press(&mut rig, &[(s + 1_000_000, Back)]);
    let left = game::live::run_chart(&mut loaded, &mut rig).unwrap();
    assert_eq!(left, game::Leave::Back);
    assert_eq!(
        rig.result_order,
        [("outro", s + 1_000_000), ("accept", s + 1_000_000)]
    );
    assert_eq!(rig.served, [(Back, s + 6_000_000)]);
}

#[test]
fn an_audio_failure_mid_outro_waits_for_the_next_preparation() {
    let s = result_start();
    let at = s + 1_000_000;
    let dir = tempfile::tempdir().unwrap();
    let mut loaded = loaded(dir.path());
    let mut rig = outro_rig(timing(500_000, 0, None), i64::MAX);
    rig.output_fails_at = at + 100_000;
    press(&mut rig, &[(at, game::MenuCommand::Retry)]);
    let ran = game::live::run_chart(&mut loaded, &mut rig);
    assert!(
        matches!(ran, Err(LiveError::Output(audio::OutputError::DeviceLost))),
        "{ran:?}"
    );
    assert_eq!(rig.served, [(game::MenuCommand::Retry, at + 500_000)]);
}

#[test]
fn a_fallback_during_an_outro_serves_the_command() {
    let s = result_start();
    let dir = tempfile::tempdir().unwrap();
    let mut loaded = loaded(dir.path());
    let mut rig = outro_rig(timing(5_000_000, 0, None), s + 10_000_000);
    rig.timing_until = s + 2_000_000;
    press(&mut rig, &[(s + 1_000_000, game::MenuCommand::Back)]);
    rig.at.push((s + 2_000_000, Box::new(|| {})));
    let left = game::live::run_chart(&mut loaded, &mut rig).unwrap();
    assert_eq!(left, game::Leave::Back);
    assert_eq!(rig.clock.now().0, s + 2_000_000);
}

#[test]
fn a_screen_lost_mid_outro_serves_back_after_its_refused_rebuild() {
    let s = result_start();
    let dir = tempfile::tempdir().unwrap();
    let mut loaded = loaded(dir.path());
    let mut rig = outro_rig(timing(5_000_000, 0, None), s + 10_000_000);
    press(&mut rig, &[(s + 1_000_000, game::MenuCommand::Back)]);
    rig.screen_fails_at = s + 1_100_000;
    rig.prepare_cost = 2_500_000;
    rig.falls_back_in_prepare = true;
    let left = game::live::run_chart(&mut loaded, &mut rig).unwrap();
    assert_eq!(left, game::Leave::Back);
    let rebuilt: Vec<i64> = rig
        .screen_at
        .iter()
        .copied()
        .filter(|&t| t >= s + 1_100_000)
        .collect();
    assert_eq!(rebuilt.len(), 1, "{:?}", rig.screen_at);
    let ready = rebuilt[0] + 2_500_000;
    assert_eq!(rig.served.len(), 1, "{:?}", rig.served);
    let (cmd, at) = rig.served[0];
    assert_eq!(cmd, game::MenuCommand::Back);
    assert!(
        (ready..=ready + game::POLL_INTERVAL.0).contains(&at),
        "served at {at}, rebuilt by {ready}"
    );
    assert!(at < s + 6_000_000, "before the outro's end: {at}");
}

#[test]
fn the_turntable_signals_follow_the_outro() {
    use game::MenuCommand::{Back, Retry};
    let s = result_start();
    let at = s + 1_000_000;
    let dir = tempfile::tempdir().unwrap();
    let paused_before_result = |rig: &Fake| {
        rig.turntable
            .first()
            .is_some_and(|&(what, t)| what == "paused" && t <= s)
    };

    let mut loaded = loaded(dir.path());
    let mut rig = outro_rig(timing(500_000, 0, None), at + 2_000_000);
    press(&mut rig, &[(at, Retry)]);
    let _ = game::live::run_chart(&mut loaded, &mut rig).unwrap();
    assert!(paused_before_result(&rig), "{:?}", rig.turntable);
    let began: Vec<i64> = rig
        .turntable
        .iter()
        .filter(|(what, _)| *what == "began")
        .map(|&(_, t)| t)
        .collect();
    assert_eq!(began, [at + 500_000], "{:?}", rig.turntable);

    let mut loaded = self::loaded(dir.path());
    let mut rig = outro_rig(timing(500_000, 0, None), at + 5_000_000);
    press(&mut rig, &[(at, Back)]);
    let _ = game::live::run_chart(&mut loaded, &mut rig).unwrap();
    assert!(paused_before_result(&rig), "{:?}", rig.turntable);
    assert!(rig.turntable.iter().all(|(what, _)| *what != "began"));

    let mut loaded = self::loaded(dir.path());
    let mut rig = outro_rig(timing(5_000_000, 0, None), at + 300_000);
    press(&mut rig, &[(at, Retry)]);
    rig.at.push((at + 300_000, Box::new(|| {})));
    let left = game::live::run_chart(&mut loaded, &mut rig).unwrap();
    assert_eq!(left, game::Leave::Quit);
    assert!(rig.turntable.iter().all(|(what, _)| *what != "began"));

    let mut loaded = self::loaded(dir.path());
    let mut rig = outro_rig(timing(5_000_000, 0, None), i64::MAX);
    rig.input_fails_at = at + 1_000_000;
    rig.at.push((at + 1_000_000, Box::new(|| {})));
    press(&mut rig, &[(at, Retry)]);
    let ran = game::live::run_chart(&mut loaded, &mut rig);
    assert!(matches!(ran, Err(LiveError::Input(_))), "{ran:?}");
    assert!(paused_before_result(&rig), "{:?}", rig.turntable);
}

struct CountedIngest(std::sync::Arc<std::sync::atomic::AtomicUsize>);

impl game::ChartIngest for CountedIngest {
    fn max_bytes(&self) -> usize {
        1 << 20
    }

    fn accepts(&self, path: &Path) -> bool {
        path.extension().is_some_and(|e| e == "chart")
    }

    fn ingest(
        &self,
        _bytes: &[u8],
        _dir: &Path,
        _seed: u64,
        _speed: bms_model::Speed,
    ) -> Result<game::Ingested, game::IngestError> {
        self.0.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let chart = chart();
        Ok(game::Ingested {
            labels: game::ChartLabels::default(),
            profile: bms_model::ChartProfile::of(&chart, &[]),
            chart,
            warnings: Vec::new(),
            seeded: false,
        })
    }
}

struct Raising {
    local: game::LocalRecords,
    answers: Vec<([u8; 32], game::BestLookup)>,
    raise: Option<u32>,
    asked: std::sync::Arc<std::sync::Mutex<Vec<game::BestKey>>>,
}

impl game::RecordSink for Raising {
    fn save(&mut self, rec: &replay::PlayRecord) -> Result<game::RecordRef, game::SaveError> {
        self.local.save(rec)
    }

    fn after_result(&mut self, play: &game::SavedPlay<'_>) -> Option<game::BestView> {
        let ex = self.raise?;
        let current = best(ex, 0, game::BestLamp::Failed);
        self.answers.push((
            play.record.preset.sha256,
            game::BestLookup::Known(current.clone()),
        ));
        Some(game::BestView::Counted {
            play: (0, 0),
            previous: None,
            current,
            ineligible: None,
        })
    }

    fn best_before(&mut self, key: &game::BestKey, _: &rules::RulePreset) -> game::BestLookup {
        self.asked.lock().unwrap().push(*key);
        self.answers
            .iter()
            .rev()
            .find(|(h, _)| *h == key.preset_sha256)
            .map_or(game::BestLookup::KnownEmpty, |(_, a)| a.clone())
    }
}

fn loaded_raising(
    dir: &Path,
    preset: &str,
    answers: Vec<([u8; 32], game::BestLookup)>,
    raise: Option<u32>,
) -> (
    Loaded,
    std::sync::Arc<std::sync::atomic::AtomicUsize>,
    std::sync::Arc<std::sync::Mutex<Vec<game::BestKey>>>,
) {
    let root = DataRoot::new(dir.to_owned());
    let mut settings = tapestry_settings(&root);
    settings.player.preset = preset.to_owned();
    settings.player.target = game::ScoreTarget::Next;
    settings.device.input_offset_us = OFFSET;
    let chart_path = dir.join("play.chart");
    std::fs::write(&chart_path, b"built in code").unwrap();
    let ingests = std::sync::Arc::default();
    let asked = std::sync::Arc::default();
    let parts = Parts {
        ingest: Box::new(CountedIngest(std::sync::Arc::clone(&ingests))),
        records: Some(Box::new(Raising {
            local: game::LocalRecords::new(root.records()),
            answers,
            raise,
            asked: std::sync::Arc::clone(&asked),
        })),
        ..Parts::standard(&root, &settings.player)
    };
    let config = SessionConfig {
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
    };
    (
        Loaded::load(root, settings, &chart_path, config, parts).unwrap(),
        ingests,
        asked,
    )
}

#[test]
fn a_play_reads_its_best_once_however_often_it_is_prepared() {
    let dir = tempfile::tempdir().unwrap();
    let (mut loaded, ingests, asked) = loaded_raising(dir.path(), "tapestry", Vec::new(), Some(3));
    let items = vec![key(9_303_000, Z, 1), key(9_353_000, Z, 0)];
    let mut rig = Fake::new(items, &[(13_000_000, Command::Retry)], 16_000_000);
    rig.stale = changed_screens(2);
    game::live::run_chart(&mut loaded, &mut rig).unwrap();
    let numbers: Vec<_> = rig.attempts.iter().map(|a| a.number).collect();
    assert_eq!(numbers, [1, 1, 1, 2]);
    let scores: Vec<_> = rig.attempts.iter().map(|a| a.score).collect();
    let first = game::ScoreBasis {
        best: 0,
        best_known: true,
        target: 3,
        setting: Some(game::ScoreTarget::Next),
        seeded: false,
    };
    let retry = game::ScoreBasis {
        best: 3,
        best_known: true,
        target: 4,
        setting: Some(game::ScoreTarget::Next),
        seeded: false,
    };
    assert_eq!(scores, [first, first, first, retry]);
    let tapestry = game::BestKey {
        ln_mode: bms_model::LnMode::Ln,
        chart_sha256: rig.reports[0]
            .record
            .as_ref()
            .unwrap()
            .chart
            .identity
            .sha256,
        preset_sha256: replay::preset_hash(&rules::tapestry()),
    };
    assert_eq!(*asked.lock().unwrap(), [tapestry, tapestry]);
    let profile = rig.attempts[0].profile.clone().unwrap();
    assert_eq!(*profile, bms_model::ChartProfile::of(&chart(), &[]));
    for a in &rig.attempts {
        assert!(std::sync::Arc::ptr_eq(
            a.profile.as_ref().unwrap(),
            &profile
        ));
        assert_eq!(a.main, Some(chart().timeline.meta().initial));
    }
    assert_eq!(ingests.load(std::sync::atomic::Ordering::Relaxed), 1);
}

#[test]
fn a_play_reads_its_best_under_its_refreshed_preset() {
    let dir = tempfile::tempdir().unwrap();
    let path = write_user_preset(dir.path(), &rules::tapestry());
    let named = |mut p: rules::RulePreset| {
        p.id = "mine".to_owned();
        p
    };
    let (before, after) = (named(rules::tapestry()), named(flat_normal()));
    let answers = vec![
        (
            replay::preset_hash(&before),
            game::BestLookup::Known(best(1, 0, game::BestLamp::Failed)),
        ),
        (
            replay::preset_hash(&after),
            game::BestLookup::Known(best(2, 0, game::BestLamp::Failed)),
        ),
    ];
    let (mut loaded, _, asked) = loaded_raising(dir.path(), "mine", answers, None);
    assert_eq!(*loaded.preset(), before);
    let items = vec![key(9_303_000, Z, 1), key(9_353_000, Z, 0)];
    let mut rig = Fake::new(items, &[(9_500_000, Command::Retry)], 12_500_000);
    let edited = flat_normal();
    rig.at
        .push((8_000_000, Box::new(move || rewrite_preset(&path, &edited))));
    game::live::run_chart(&mut loaded, &mut rig).unwrap();
    let bests: Vec<_> = rig
        .attempts
        .iter()
        .map(|a| (a.number, a.score.best))
        .collect();
    assert_eq!(bests, [(1, 1), (2, 2)]);
    let presets: Vec<_> = asked
        .lock()
        .unwrap()
        .iter()
        .map(|k| k.preset_sha256)
        .collect();
    assert_eq!(
        presets[..2],
        [replay::preset_hash(&before), replay::preset_hash(&after)]
    );
}

struct PacedReads {
    answers: Vec<game::PlayBest>,
    reads: std::sync::Arc<std::sync::atomic::AtomicUsize>,
}

impl game::RecordSink for PacedReads {
    fn save(&mut self, _rec: &replay::PlayRecord) -> Result<game::RecordRef, game::SaveError> {
        Ok(game::RecordRef {
            path: "saved.tprl".into(),
        })
    }

    fn play_best(
        &mut self,
        _: &game::BestKey,
        _: &rules::RulePreset,
        _: Option<game::ProgressQuery>,
    ) -> game::PlayBest {
        let i = self.reads.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        self.answers[i.min(self.answers.len() - 1)].clone()
    }
}

#[test]
fn a_retry_reads_the_best_and_its_pace_again() {
    use rules::Judgment::{Great, Perfect};
    let best = |ex, progress: &[rules::Judgment]| game::PlayBest {
        best: game::BestLookup::Known(game::BestScore {
            plays: 1,
            ex: Some(ex),
            bp: Some(0),
            max_combo: Some(2),
            clear: Some(game::BestLamp::FullCombo),
        }),
        progress: game::ProgressLookup::Known(progress.into()),
    };
    let reads = std::sync::Arc::default();
    let dir = tempfile::tempdir().unwrap();
    let events = Events::default();
    let mut loaded = closing_loaded_with(
        dir.path(),
        chart(),
        0,
        game::FailureAction::PlayToEnd,
        &events,
        None,
        TimeUs(1_000 * MS),
        |p| Parts {
            records: Some(Box::new(PacedReads {
                answers: vec![best(3, &[Great, Perfect]), best(4, &[Perfect, Perfect])],
                reads: std::sync::Arc::clone(&reads),
            })),
            ..p
        },
    );
    let items = vec![key(9_303_000, Z, 1), key(9_353_000, Z, 0)];
    let mut rig = Fake::new(items, &[(9_500_000, Command::Retry)], 13_500_000);
    game::live::run_chart(&mut loaded, &mut rig).unwrap();
    assert_eq!(rig.reports.len(), 2);
    let paces = |number: u32| -> Vec<Option<Vec<u32>>> {
        rig.attempts
            .iter()
            .filter(|a| a.number == number)
            .map(|a| a.pace.as_deref().map(<[u32]>::to_vec))
            .collect()
    };
    let (one, two) = (paces(1), paces(2));
    assert!(!one.is_empty() && !two.is_empty(), "{one:?} {two:?}");
    assert!(
        one.iter().all(|p| p.as_deref() == Some(&[0, 1, 3][..])),
        "{one:?}"
    );
    assert!(
        two.iter().all(|p| p.as_deref() == Some(&[0, 2, 4][..])),
        "{two:?}"
    );
    assert_eq!(reads.load(std::sync::atomic::Ordering::SeqCst), 2);
}

#[test]
fn a_step_before_the_result_shows_is_dropped() {
    use game::MenuCommand::NextPreset;
    let s = result_start();
    let dir = tempfile::tempdir().unwrap();
    let mut loaded = loaded(dir.path());
    let mut rig = outro_rig(None, s + 3_000_000);
    rig.view_shown_from = s + 1_000_000;
    press(
        &mut rig,
        &[(s + 500_000, NextPreset), (s + 1_500_000, NextPreset)],
    );
    game::live::run_chart(&mut loaded, &mut rig).unwrap();
    let played = viewed(shown(&rig, s));
    assert_eq!(
        viewed(shown(&rig, s + 1_400_000)),
        played,
        "a step taken before the result showed"
    );
    assert_ne!(
        viewed(shown(&rig, s + 2_000_000)),
        played,
        "the step after the result showed dropped"
    );
}

#[test]
fn a_back_before_the_result_shows_is_taken_at_once() {
    let s = result_start();
    let dir = tempfile::tempdir().unwrap();
    let mut loaded = loaded(dir.path());
    let mut rig = outro_rig(None, s + 3_000_000);
    rig.view_shown_from = i64::MAX;
    press(&mut rig, &[(s + 500_000, game::MenuCommand::Back)]);
    let left = game::live::run_chart(&mut loaded, &mut rig).unwrap();
    assert_eq!(left, game::Leave::Back);
    assert_eq!(rig.served, [(game::MenuCommand::Back, s + 500_000)]);
}

#[test]
fn a_back_during_a_recovery_before_the_result_shows_is_taken_next() {
    use game::MenuCommand::Back;
    let s = result_start();
    let dir = tempfile::tempdir().unwrap();
    let mut loaded = loaded(dir.path());
    let mut rig = outro_rig(None, s + 6_000_000);
    rig.view_shown_from = i64::MAX;
    rig.screen_fails_at = s + 400_000;
    rig.at.push((s + 400_000, Box::new(|| {})));
    rig.prepare_cost = 2_000_000;
    rig.menu.push((s + 500_000, Back));
    let left = game::live::run_chart(&mut loaded, &mut rig).unwrap();
    assert_eq!(left, game::Leave::Back);
    assert!(
        rig.screen_at.contains(&(s + 400_000)),
        "{:?}",
        rig.screen_at
    );
    assert_eq!(rig.accepted, [Back], "the back dropped after the recovery");
    assert!(
        rig.served.iter().all(|&(_, at)| at >= s + 2_400_000),
        "{:?}",
        rig.served
    );
}
