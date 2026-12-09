use ::audio::OutputError;
use bms_model::TimeUs;
use eval::{InputStart, JudgeEvent};
use input::{Arrival, DeviceKind};
use replay::{CancelReason, Incomplete};

use crate::app::IDLE_WAIT;
use crate::attempt::{Preparation, PreparationRefusal};
use crate::audio_loop::AudioWaitError;
use crate::logic::{AbortCause, Advance, Logic, LogicError, SourceRead};
use crate::opening::{LoadingOpener, LoadingRig};
use crate::policy::SessionEvent;
use crate::practice::{FADE, RING_OUT};
use crate::prep::{PrepHandle, PrepKey, PrepPoll, Readiness};
use crate::render::RenderSide;
use crate::restore::RestoreError;
use crate::result_screen::ResultScreen;
use crate::session::{
    ClosingReport, Command, Loaded, MenuCommand, PlayEnd, PlayOutcome, PlayReport, PlayStart,
    RECORDING_MEMORY, SessionError, Settings,
};
use crate::sound::{AudioQueue, audio_link_at};

#[derive(Debug)]
pub struct Opening<R> {
    pub origin: TimeUs,
    pub start: InputStart,
    pub readers: Vec<R>,
    pub kinds: Vec<DeviceKind>,
    pub axes: Vec<Vec<input::hid::AxisCap>>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Closing {
    pub arrivals: Vec<Arrival>,
    pub overflowed: bool,
    pub source_limited: bool,
    pub axis_out_of_range: Vec<u64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum InputWaitError {
    #[error("the input thread is gone")]
    Gone,
    #[error("the input thread did not answer")]
    Timeout,
}

pub trait Rig {
    type Reader: SourceRead;
    type ScreenError: std::error::Error + Send + Sync + 'static;
    type ResultPrep: Default;

    fn now(&self) -> TimeUs;
    fn wait(&mut self);
    fn idle_wait(&mut self, deadline: TimeUs) {
        let _ = deadline;
        self.wait();
    }
    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    fn result_sound_due(&self) -> bool {
        false
    }
    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    fn stepped(&mut self, aborted: bool) {
        let _ = aborted;
    }
    fn measured(&mut self, advance: &Advance, events: &[JudgeEvent], delivered: TimeUs) {
        let _ = (advance, events, delivered);
    }
    fn play_over(&mut self) {}
    fn take(&mut self) -> Option<Command>;
    fn take_received(&mut self, until: TimeUs) -> Option<(Command, TimeUs)> {
        if self.now().0 > until.0 {
            return None;
        }
        let c = self.take()?;
        Some((c, self.now()))
    }
    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    fn take_closing(&mut self) -> Option<Command> {
        self.take()
    }
    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    fn declared_close(&self) -> Option<TimeUs> {
        None
    }
    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    fn declared_ending(&self) -> PlayEnding {
        PlayEnding::NONE
    }
    fn take_menu(&mut self) -> Option<MenuCommand> {
        loop {
            match self.take()? {
                Command::Retry => return Some(MenuCommand::Retry),
                Command::Quit => return Some(MenuCommand::Back),
                Command::Suspend => {}
            }
        }
    }
    fn quitting(&self) -> bool;
    fn prepare_screen(&mut self) -> Result<(), Self::ScreenError>;
    fn arranged(&mut self, loaded: &Loaded) -> Result<(), Self::ScreenError> {
        let _ = loaded;
        Ok(())
    }
    fn redrawn(&mut self, loaded: &Loaded) -> Result<Preparation, LiveError<Self::ScreenError>> {
        let _ = loaded;
        Ok(Preparation::Ready)
    }
    fn begin_preparation(&mut self, loaded: &Loaded, key: PrepKey) -> PrepHandle {
        let _ = loaded;
        PrepHandle::new(key, 0)
    }
    fn poll_preparation(
        &mut self,
        handle: &mut PrepHandle,
        deadline: std::time::Instant,
    ) -> Result<PrepPoll<Preparation>, Self::ScreenError> {
        let _ = (handle, deadline);
        Ok(PrepPoll::Done(Preparation::Ready))
    }
    fn ready_attempt(
        &mut self,
        number: u32,
        handle: &PrepHandle,
    ) -> Result<Readiness<Self::ScreenError>, Self::ScreenError> {
        let _ = (number, handle);
        Ok(Readiness::Ready)
    }
    fn commit_attempt(&mut self) -> Result<(), Self::ScreenError> {
        Ok(())
    }
    fn discard_attempt(&mut self) {}
    fn end_loading(&mut self) -> Result<(), Self::ScreenError> {
        Ok(())
    }
    fn cutoff(&mut self) -> Result<Cutoff, Self::ScreenError> {
        Ok(Cutoff::CutOff)
    }
    fn cutoff_park(&mut self) {
        self.wait();
    }
    fn prepare_audio(&mut self) -> Result<AudioReadiness, AudioWaitError> {
        Ok(AudioReadiness::Ready)
    }
    fn open(&mut self, lead_in: TimeUs) -> Result<Opening<Self::Reader>, InputWaitError>;
    fn start(&mut self, origin: TimeUs, sounds: AudioQueue, screen: RenderSide);
    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    fn ready_began(&mut self) {}
    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    fn closing_began(&mut self, _at: TimeUs) {}
    fn focus_lost(&self) -> bool;
    fn connected(&self) -> bool;
    fn audio_failure(&self) -> Option<OutputError>;
    fn screen_failed(&self) -> bool;
    fn cancel_audio(&mut self);
    fn seal_audio(&mut self);
    fn ring_out(&mut self, fade_at: TimeUs, end_at: TimeUs);
    #[cfg(feature = "dev-tools")]
    fn fade_began(&mut self, from: TimeUs, to: TimeUs) {
        let _ = (from, to);
    }
    fn save_returned(&mut self, fade: Option<TimeUs>) -> TimeUs {
        let _ = fade;
        self.now()
    }
    fn fade_phase(&mut self, start: TimeUs, deadline: TimeUs) {
        let _ = (start, deadline);
    }
    fn fade_skipped(&mut self, at: TimeUs) {
        let _ = at;
    }
    fn fade_ended(&mut self, how: FadeEnd, takeover: TimeUs) {
        let _ = (how, takeover);
    }
    fn restore_ready(&mut self, at: TimeUs) -> Result<(), RestoreError> {
        let _ = at;
        Ok(())
    }
    fn restore_audio(&mut self, origin: TimeUs, at: TimeUs) -> Result<(), RestoreError> {
        let _ = (origin, at);
        Ok(())
    }
    fn audio_done(&self) -> bool;
    fn close(&mut self) -> Result<Closing, InputWaitError>;
    fn hand_off(&mut self) -> Result<Closing, InputWaitError> {
        self.close()
    }
    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    fn abort_close(&mut self) -> Result<Closing, InputWaitError> {
        self.close()
    }
    fn end_feedback(&mut self) -> Result<(), InputWaitError> {
        Ok(())
    }
    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    fn input_failure(&self) -> Option<InputWaitError> {
        None
    }
    fn ended(&mut self, report: &PlayReport);
    fn begin_result(&mut self, report: &PlayReport, screen: &ResultScreen) -> Self::ResultPrep {
        let _ = (report, screen);
        Self::ResultPrep::default()
    }
    fn result_compared(&mut self, report: &PlayReport, screen: &ResultScreen) {
        let _ = (report, screen);
    }
    fn poll_result(&mut self, prep: &mut Self::ResultPrep, deadline: TimeUs) -> Polled {
        let _ = (prep, deadline);
        Polled::Ready
    }
    fn withdraw_result(&mut self, by: Option<MenuCommand>) {
        let _ = by;
    }
    fn accept_leaving(&mut self, cmd: MenuCommand) {
        let _ = cmd;
    }
    fn save_slot(&mut self, slot: crate::ReplaySlot, report: &PlayReport) -> bool {
        let _ = (slot, report);
        false
    }
    fn result_timing(&self) -> Option<ResultTiming> {
        None
    }
    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    fn result_view_shown(&self) -> bool {
        true
    }
    fn result_origin(&self) -> Option<TimeUs> {
        None
    }
    fn begin_outro(&mut self, at: TimeUs, gate: Option<TimeUs>) -> Outro {
        gated(self.result_timing(), at, gate)
    }
    fn serve_leaving(&mut self, cmd: MenuCommand) {
        let _ = cmd;
    }
    fn retry_outro_began(&mut self, end: TimeUs) {
        let _ = end;
    }
    fn outro_reuse(&mut self, loaded: &Loaded) -> bool {
        let _ = loaded;
        false
    }
    fn begin_outro_preparation(&mut self, loaded: &Loaded, key: PrepKey) -> PrepHandle {
        self.begin_preparation(loaded, key)
    }
    fn outro_step(&mut self) -> OutroReveal {
        OutroReveal::Revealed
    }
    fn outro_withdrawn(&mut self) {}
    fn outro_refused(&mut self) {}
    fn show_end(&mut self, report: &PlayReport, screen: &ResultScreen);
    fn before_play(&mut self, settings: &mut Settings) {
        let _ = settings;
    }
    fn begin_presentation(
        &mut self,
        loaded: &Loaded,
    ) -> Result<Option<PreparationRefusal>, InputWaitError> {
        let _ = loaded;
        Ok(None)
    }
    fn end_presentation(&mut self) {}
    fn play_state_began(&mut self) {}
    fn turntable_paused(&mut self) {}
    fn turntable_resumed(&mut self) {}
    fn gated(&self) -> bool {
        false
    }
    fn open_candidate(
        &mut self,
        lead_in: TimeUs,
        generation: u32,
    ) -> Result<Option<Opening<Self::Reader>>, InputWaitError> {
        let _ = generation;
        self.open(lead_in).map(Some)
    }
    fn defer(&mut self) {}
    fn holding(&self) -> bool {
        false
    }
    fn candidate(&self) -> input::GateState {
        input::GateState {
            generation: 0,
            phase: input::GatePhase::Idle,
        }
    }
    fn settle_candidate(&mut self, generation: u32) -> bool {
        self.candidate()
            == input::GateState {
                generation,
                phase: input::GatePhase::Committed,
            }
    }
    fn cancel_candidate(&mut self, generation: u32) {
        let _ = generation;
        self.cancel_audio();
    }
    fn start_tuning(&self, generation: u32) -> Option<replay::StartTuning> {
        let _ = generation;
        None
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Polled {
    Ready,
    Pending,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cutoff {
    CutOff,
    Waiting,
}

#[derive(Debug, thiserror::Error)]
pub enum LiveError<S> {
    #[error("the play cannot start")]
    Logic(#[source] LogicError),
    #[error("the screen cannot draw the play")]
    Screen(#[source] S),
    #[error("the play cannot be prepared")]
    Preparation(#[source] PreparationRefusal),
    #[error("audio cannot play")]
    Audio(#[source] AudioWaitError),
    #[error("the audio output failed")]
    Output(#[source] OutputError),
    #[error("the screen failed before the play opened")]
    ScreenLost,
    #[error("the input thread failed")]
    Input(#[source] InputWaitError),
    #[error("the round's audio cannot be restored")]
    Restore(#[source] RestoreError),
    #[error("the chart's load failed")]
    Load(#[source] crate::coord::LoadFailure),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AudioReadiness {
    Ready,
    Cancelled,
}

pub(crate) fn audio_ready<R: Rig>(rig: &mut R) -> Result<bool, LiveError<R::ScreenError>> {
    match rig.prepare_audio().map_err(LiveError::Audio)? {
        AudioReadiness::Ready => Ok(true),
        AudioReadiness::Cancelled => {
            threads_over(rig)?;
            Ok(false)
        }
    }
}

pub(crate) fn run_over<R: Rig>(rig: &R) -> Result<(), LiveError<R::ScreenError>> {
    rig.input_failure()
        .map_or(Ok(()), |e| Err(LiveError::Input(e)))
}

pub(crate) fn threads_over<R: Rig>(rig: &R) -> Result<(), LiveError<R::ScreenError>> {
    run_over(rig)?;
    rig.audio_failure()
        .map_or(Ok(()), |e| Err(LiveError::Output(e)))
}

pub(crate) fn refused<R: Rig>(
    rig: &R,
    error: LiveError<R::ScreenError>,
) -> LiveError<R::ScreenError> {
    match error {
        LiveError::Preparation(_) | LiveError::Restore(_) | LiveError::Logic(_) => {
            threads_over(rig).err().unwrap_or(error)
        }
        other => other,
    }
}

pub(crate) fn preflight<R: Rig>(rig: &R) -> Result<(), LiveError<R::ScreenError>> {
    threads_over(rig)?;
    if rig.screen_failed() {
        return Err(LiveError::ScreenLost);
    }
    Ok(())
}

#[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
pub(crate) fn wait_cutoff<R: Rig>(
    rig: &mut R,
    mut quit: impl FnMut(&mut R) -> bool,
) -> Result<bool, LiveError<R::ScreenError>> {
    loop {
        if rig.cutoff().map_err(LiveError::Screen)? == Cutoff::CutOff {
            return Ok(true);
        }
        threads_over(rig)?;
        if rig.quitting() {
            return Ok(false);
        }
        if rig.screen_failed() {
            return Err(LiveError::ScreenLost);
        }
        if quit(rig) {
            return Ok(false);
        }
        rig.cutoff_park();
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Leave {
    Back,
    Quit,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FadeEnd {
    RanOut,
    Skipped,
    Cut(AbortCause),
}

impl FadeEnd {
    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    const fn of(action: TailAction) -> Self {
        match action {
            TailAction::SkipToResult => Self::Skipped,
            TailAction::Cut(cause) => Self::Cut(cause),
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct Fade {
    deadline: TimeUs,
    saved: TimeUs,
    end: Option<FadeEnd>,
}

impl Fade {
    fn takeover(self) -> TimeUs {
        TimeUs(self.deadline.0.max(self.saved.0))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TailAction {
    SkipToResult,
    Cut(AbortCause),
}

impl TailAction {
    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    const fn of(c: Command) -> Self {
        match c {
            Command::Quit => Self::SkipToResult,
            Command::Retry | Command::Suspend => Self::Cut(c.cause()),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PlayEnding {
    pub finish_margin: TimeUs,
    pub fadeout: TimeUs,
}

impl PlayEnding {
    pub const NONE: Self = Self {
        finish_margin: TimeUs(0),
        fadeout: TimeUs(0),
    };
}

pub const FINISH_MARGIN: TimeUs = TimeUs(5_000_000);

#[must_use]
#[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
pub const fn finish_point(anchor: TimeUs) -> TimeUs {
    TimeUs(anchor.0.saturating_add(FINISH_MARGIN.0))
}

#[must_use]
#[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
pub const fn hold_until(finish: TimeUs, ending: PlayEnding) -> TimeUs {
    let margin = if ending.finish_margin.0 > 0 {
        ending.finish_margin.0
    } else {
        0
    };
    TimeUs(finish.0.saturating_add(margin))
}

#[must_use]
#[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
pub const fn fade_deadline(start: TimeUs, fadeout: TimeUs) -> Option<TimeUs> {
    if fadeout.0 > 0 {
        Some(TimeUs(start.0.saturating_add(fadeout.0)))
    } else {
        None
    }
}

pub const CLOSE_FLOOR: TimeUs = TimeUs(1_000_000);

#[must_use]
#[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
pub const fn closing_time(declared: Option<TimeUs>) -> TimeUs {
    match declared {
        Some(d) if d.0 > CLOSE_FLOOR.0 => d,
        _ => CLOSE_FLOOR,
    }
}

#[must_use]
#[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
pub const fn closing_deadline(start: TimeUs, declared: Option<TimeUs>) -> TimeUs {
    TimeUs(start.0.saturating_add(closing_time(declared).0))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClosingEnd {
    RanOut,
    Retry,
    Cut(AbortCause),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ClosingStage {
    start: TimeUs,
    deadline: TimeUs,
}

impl ClosingStage {
    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    const fn begin(start: TimeUs, declared: Option<TimeUs>) -> Self {
        Self {
            start,
            deadline: closing_deadline(start, declared),
        }
    }

    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    const fn over(self, now: TimeUs) -> bool {
        now.0 >= self.deadline.0
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ResultTiming {
    pub outro: TimeUs,
    pub input: TimeUs,
    pub scene: Option<TimeUs>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outro {
    Gated,
    Begun(Option<ResultTiming>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OutroReveal {
    Revealed,
    Refused(PreparationRefusal),
    Pending,
}

pub(crate) enum OutroPrep {
    None,
    Running(PrepHandle),
    Ready(PrepHandle),
    Refused(PreparationRefusal),
}

#[must_use]
pub fn gated(timing: Option<ResultTiming>, at: TimeUs, gate: Option<TimeUs>) -> Outro {
    match (timing, gate) {
        (Some(t), Some(start)) if at.0 < start.0.saturating_add(t.input.0) => Outro::Gated,
        _ => Outro::Begun(timing),
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct ClosingLatches {
    retry: bool,
    suspend: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Admit {
    Failure,
    Quit,
}

fn draw_refused(e: &SessionError) -> PreparationRefusal {
    PreparationRefusal {
        location: None,
        reason: crate::Chain(e).to_string(),
    }
}

fn retry_play_state<R: Rig>(loaded: &Loaded, rig: &mut R) {
    if loaded.practice().is_some() {
        rig.turntable_resumed();
    } else {
        rig.play_state_began();
    }
}

fn leave<R: Rig>(rig: &R) -> Result<Leave, LiveError<R::ScreenError>> {
    run_over(rig)?;
    Ok(if rig.quitting() {
        Leave::Quit
    } else {
        Leave::Back
    })
}

pub fn run_chart<R: Rig>(
    loaded: &mut Loaded,
    rig: &mut R,
) -> Result<Leave, LiveError<R::ScreenError>> {
    run_from(loaded, rig, play_standard)
}

pub fn run_chart_with<R: LoadingRig>(
    loaded: &mut Loaded,
    rig: &mut R,
    first: FirstOpening<'_>,
) -> Result<Leave, LiveError<R::ScreenError>> {
    run_from(loaded, rig, |loaded, rig| match first {
        FirstOpening::Standard => play_standard(loaded, rig),
        FirstOpening::Loading(opener) => crate::opening::play_loading(loaded, rig, opener),
    })
}

fn run_from<R: Rig>(
    loaded: &mut Loaded,
    rig: &mut R,
    first: impl FnOnce(&mut Loaded, &mut R) -> Result<Option<Played>, LiveError<R::ScreenError>>,
) -> Result<Leave, LiveError<R::ScreenError>> {
    let mut first = Some(first);
    let mut from_outro: Option<OutroPrep> = None;
    'attempts: loop {
        let played = match first.take() {
            Some(first) => first(loaded, rig)?,
            None => play_standard_from(loaded, rig, from_outro.take())?,
        };
        let Some(Played {
            report,
            next,
            next_round,
            counted_down,
            fade,
            saved,
        }) = played
        else {
            return leave(rig);
        };
        let retried = report.end == PlayEnd::Aborted(AbortCause::Retry)
            || report.tail_cut == Some(AbortCause::Retry)
            || report.closing.is_some_and(|c| c.end == ClosingEnd::Retry)
            || next == Some(Command::Retry);
        if !retried && !next_round && !counted_down {
            rig.turntable_paused();
        }
        let mut fade = fade.map(|deadline| Fade {
            deadline,
            saved,
            end: None,
        });
        if fade.is_none() {
            rig.ended(&report);
        }
        if rig.quitting() || counted_down {
            if fade.is_some() {
                rig.withdraw_result(None);
                end_fade(rig, &report, &mut fade, FadeEnd::Cut(AbortCause::Quit));
            }
            return leave(rig);
        }
        if retried {
            retry_play_state(loaded, rig);
            continue;
        }
        if next_round {
            rig.wait();
            continue;
        }
        let mut screen =
            ResultScreen::new(&report, loaded.shelf(), loaded.chart(), RECORDING_MEMORY);
        let prepared = prepare_result(rig, &report, &mut screen, loaded, &mut fade)?;
        match prepared {
            Prepared::Ready => {}
            Prepared::Retry => {
                retry_play_state(loaded, rig);
                continue;
            }
            Prepared::Leave => return leave(rig),
        }
        loaded.emit(&SessionEvent::Result {
            attempt: report.attempt,
        });
        rig.show_end(&report, &screen);
        while fade.is_some() {
            if let Some(f) = fade {
                rig.idle_wait(f.deadline);
            }
            match fade_step(rig, &report, &mut fade) {
                Some(Prepared::Retry) => {
                    retry_play_state(loaded, rig);
                    continue 'attempts;
                }
                Some(Prepared::Leave) => return leave(rig),
                Some(Prepared::Ready) | None => {}
            }
            if fade.is_some() && rig.screen_failed() {
                rig.prepare_screen().map_err(LiveError::Screen)?;
                rig.show_end(&report, &screen);
            }
        }
        let shown = rig.now();
        let start = |rig: &R| rig.result_origin().unwrap_or(shown);
        let mut outro: Option<(MenuCommand, TimeUs)> = None;
        loop {
            let now = rig.now();
            let mut until = now.0.saturating_add(IDLE_WAIT.0);
            if !rig.result_sound_due() {
                until = until.min(loaded.shelf().deadline().next(now).0);
            }
            let due = match outro {
                Some((_, end)) => Some(end.0),
                None => rig
                    .result_timing()
                    .and_then(|t| t.scene)
                    .map(|scene| start(rig).0.saturating_add(scene.0)),
            };
            until = due.map_or(until, |d| until.min(d));
            if matches!(from_outro, Some(OutroPrep::Running(_))) {
                until = now.0;
            }
            rig.idle_wait(TimeUs(until));
            if rig.quitting() {
                drop_carried(rig, from_outro.as_ref());
                return leave(rig);
            }
            if !rig.result_sound_due() {
                let _ = loaded.poll_presets(rig.now());
            }
            let mut dirty = screen.sync(&report, loaded.shelf(), loaded.chart());
            let now = rig.now();
            let timing = rig.result_timing();
            let start = start(rig);
            let shown = rig.result_view_shown();
            let mut open = true;
            if outro.is_none() {
                open = timing.is_none_or(|t| now.0 >= start.0.saturating_add(t.input.0));
                let mut accepted = None;
                while let Some(c) = rig.take_menu() {
                    match c {
                        MenuCommand::Retry | MenuCommand::Back => {
                            let at = rig.now();
                            if let Outro::Begun(t) = rig.begin_outro(at, Some(start)) {
                                accepted = Some((c, at, t));
                                break;
                            }
                        }
                        _ if !open || !shown => {}
                        MenuCommand::NextPreset => {
                            #[cfg(feature = "dev-tools")]
                            crate::probe::stamp(&crate::probe::STEP_ACCEPTED);
                            dirty |= screen.step(1, &report, loaded.chart());
                        }
                        MenuCommand::PrevPreset => {
                            #[cfg(feature = "dev-tools")]
                            crate::probe::stamp(&crate::probe::STEP_ACCEPTED);
                            dirty |= screen.step(-1, &report, loaded.chart());
                        }
                        MenuCommand::NextGauge => dirty |= screen.step_gauge(),
                        MenuCommand::SaveSlot(slot) => dirty |= rig.save_slot(slot, &report),
                    }
                }
                if accepted.is_none()
                    && let Some(scene) = timing.and_then(|t| t.scene)
                    && now.0 >= start.0.saturating_add(scene.0)
                {
                    let at = rig.now();
                    if let Outro::Begun(t) = rig.begin_outro(at, None) {
                        accepted = Some((MenuCommand::Back, at, t));
                    }
                }
                if let Some((cmd, at, pinned)) = accepted {
                    rig.accept_leaving(cmd);
                    if rig.quitting() {
                        return leave(rig);
                    }
                    let length = pinned.map_or(0, |t| t.outro.0);
                    let end = TimeUs(at.0.saturating_add(length));
                    outro = Some((cmd, end));
                    if cmd == MenuCommand::Retry && rig.now().0 < end.0 {
                        from_outro = Some(outro_retry(loaded, rig, end));
                    }
                }
            }
            if let Some((cmd, end)) = outro {
                while rig.take_menu().is_some() {}
                poll_outro(rig, &mut from_outro)?;
                if rig.now().0 >= end.0
                    || rig.result_timing().is_none()
                    || rig.input_failure().is_some()
                {
                    rig.serve_leaving(cmd);
                    if cmd == MenuCommand::Retry {
                        retry_play_state(loaded, rig);
                        break;
                    }
                    return leave(rig);
                }
            }
            if rig.screen_failed() {
                rig.prepare_screen().map_err(LiveError::Screen)?;
                dirty = true;
            }
            if !open {
                while rig.take_menu().is_some() {}
            }
            if dirty {
                screen.compare_best(&report, &mut |k, p| loaded.best_before(k, p));
                rig.show_end(&report, &screen);
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Prepared {
    Ready,
    Retry,
    Leave,
}

fn prepare_result<R: Rig>(
    rig: &mut R,
    report: &PlayReport,
    screen: &mut ResultScreen,
    loaded: &mut Loaded,
    fade: &mut Option<Fade>,
) -> Result<Prepared, LiveError<R::ScreenError>> {
    if let Some(withdrawn) = fade_step(rig, report, fade) {
        return Ok(withdrawn);
    }
    let mut prep = rig.begin_result(report, screen);
    screen.compare_best(report, &mut |k, p| loaded.best_before(k, p));
    screen.read_totals(&mut || loaded.totals());
    if let Some(withdrawn) = looked(rig, report, fade) {
        return Ok(withdrawn);
    }
    rig.result_compared(report, screen);
    loop {
        let mut deadline = TimeUs(rig.now().0.saturating_add(IDLE_WAIT.0));
        if let Some(f) = fade {
            deadline = TimeUs(deadline.0.min(f.deadline.0));
        }
        let polled = rig.poll_result(&mut prep, deadline);
        if let Some(withdrawn) = looked(rig, report, fade) {
            return Ok(withdrawn);
        }
        if rig.screen_failed() {
            rig.prepare_screen().map_err(LiveError::Screen)?;
            if let Some(withdrawn) = looked(rig, report, fade) {
                return Ok(withdrawn);
            }
        }
        if polled == Polled::Ready {
            return Ok(Prepared::Ready);
        }
    }
}

fn looked<R: Rig>(rig: &mut R, report: &PlayReport, fade: &mut Option<Fade>) -> Option<Prepared> {
    fade_step(rig, report, fade).or_else(|| fade.is_none().then(|| withdrawn(rig)).flatten())
}

fn fade_step<R: Rig>(
    rig: &mut R,
    report: &PlayReport,
    fade: &mut Option<Fade>,
) -> Option<Prepared> {
    let f = fade.as_mut()?;
    if rig.quitting() {
        rig.cancel_audio();
        rig.withdraw_result(None);
        end_fade(rig, report, fade, FadeEnd::Cut(AbortCause::Quit));
        return Some(Prepared::Leave);
    }
    while let Some((c, at)) = rig.take_received(f.takeover()) {
        let action = TailAction::of(c);
        if action == TailAction::Cut(AbortCause::Retry) {
            while rig.take().is_some() {}
            rig.cancel_audio();
            rig.withdraw_result(None);
            end_fade(rig, report, fade, FadeEnd::Cut(AbortCause::Retry));
            return Some(Prepared::Retry);
        }
        if f.end.is_none() {
            f.end = Some(FadeEnd::of(action));
            rig.cancel_audio();
        }
        if at.0 < f.deadline.0 {
            f.deadline = at;
            rig.fade_skipped(at);
        }
    }
    if f.end.is_none() {
        let cut = if rig.input_failure().is_some() {
            Some(AbortCause::InputFailed)
        } else if rig.focus_lost() {
            Some(AbortCause::FocusLoss)
        } else if !rig.connected() {
            Some(AbortCause::LastSourceRemoved)
        } else if rig.audio_failure().is_some() {
            Some(AbortCause::OutputFailed)
        } else if rig.screen_failed() {
            Some(AbortCause::ScreenFailed)
        } else {
            None
        };
        if let Some(cause) = cut {
            f.end = Some(FadeEnd::Cut(cause));
            rig.cancel_audio();
            let now = rig.now();
            if now.0 < f.deadline.0 {
                f.deadline = now;
                rig.fade_skipped(now);
            }
        }
    }
    if rig.now().0 >= f.deadline.0 {
        let how = f.end.unwrap_or(FadeEnd::RanOut);
        end_fade(rig, report, fade, how);
    }
    None
}

fn end_fade<R: Rig>(rig: &mut R, report: &PlayReport, fade: &mut Option<Fade>, how: FadeEnd) {
    let Some(f) = fade.take() else {
        return;
    };
    rig.play_over();
    rig.ended(report);
    rig.fade_ended(how, f.takeover());
}

fn withdrawn<R: Rig>(rig: &mut R) -> Option<Prepared> {
    if rig.quitting() {
        rig.withdraw_result(None);
        return Some(Prepared::Leave);
    }
    while let Some(c) = rig.take_menu() {
        let withdrawn = match c {
            MenuCommand::Retry => Prepared::Retry,
            MenuCommand::Back => Prepared::Leave,
            MenuCommand::NextPreset
            | MenuCommand::PrevPreset
            | MenuCommand::NextGauge
            | MenuCommand::SaveSlot(_) => {
                continue;
            }
        };
        while rig.take_menu().is_some() {}
        rig.withdraw_result(Some(c));
        return Some(withdrawn);
    }
    None
}

pub fn play<R: Rig>(
    loaded: &mut Loaded,
    rig: &mut R,
) -> Result<Option<PlayReport>, LiveError<R::ScreenError>> {
    Ok(play_standard(loaded, rig)?.map(|p| p.report))
}

#[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
fn ready_to_open<R: Rig>(
    loaded: &Loaded,
    number: u32,
    rig: &mut R,
    outro: Option<OutroPrep>,
) -> Result<bool, LiveError<R::ScreenError>> {
    let ready = ready_to_commit(loaded, number, rig, outro);
    if !matches!(ready, Ok(true)) {
        rig.discard_attempt();
        return ready;
    }
    rig.commit_attempt().map_err(LiveError::Screen)?;
    rig.end_loading().map_err(LiveError::Screen)?;
    if !wait_cutoff(rig, |rig| {
        rig.quitting() || rig.take() == Some(Command::Quit)
    })? {
        return Ok(false);
    }
    preflight(rig)?;
    Ok(!(rig.quitting() || rig.take() == Some(Command::Quit)))
}

#[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
fn ready_to_commit<R: Rig>(
    loaded: &Loaded,
    number: u32,
    rig: &mut R,
    outro: Option<OutroPrep>,
) -> Result<bool, LiveError<R::ScreenError>> {
    if !audio_ready(rig)? {
        while rig.take().is_some() {}
        return Ok(false);
    }
    match prepare_attempt(loaded, number, rig, outro)? {
        Preparation::Ready => {}
        Preparation::Cancelled | Preparation::Missed => {
            threads_over(rig)?;
            while rig.take().is_some() {}
            return Ok(false);
        }
        Preparation::Refused(why) => return Err(LiveError::Preparation(why)),
    }
    if let Some(at) = loaded.restore_at() {
        rig.restore_ready(at).map_err(LiveError::Restore)?;
    }
    preflight(rig)?;
    Ok(!(rig.quitting() || rig.take() == Some(Command::Quit)))
}

fn outro_retry<R: Rig>(loaded: &mut Loaded, rig: &mut R, end: TimeUs) -> OutroPrep {
    rig.retry_outro_began(end);
    match loaded.arrange() {
        Ok(false) => {}
        Ok(true) => {
            loaded.prepare_score();
            return OutroPrep::None;
        }
        Err(e) => return OutroPrep::Refused(draw_refused(&e)),
    }
    loaded.prepare_score();
    if !rig.outro_reuse(loaded) {
        return OutroPrep::None;
    }
    let key = loaded.prep_key();
    OutroPrep::Running(rig.begin_outro_preparation(loaded, key))
}

fn poll_outro<R: Rig>(
    rig: &mut R,
    outro: &mut Option<OutroPrep>,
) -> Result<(), LiveError<R::ScreenError>> {
    let mut handle = match outro.take() {
        Some(OutroPrep::Running(handle)) => handle,
        other => {
            *outro = other;
            return Ok(());
        }
    };
    let deadline = std::time::Instant::now() + PREP_SLICE;
    let Ok(polled) = rig.poll_preparation(&mut handle, deadline) else {
        rig.discard_attempt();
        *outro = Some(OutroPrep::None);
        return rig.prepare_screen().map_err(LiveError::Screen);
    };
    *outro = Some(match polled {
        PrepPoll::Pending => OutroPrep::Running(handle),
        PrepPoll::Done(Preparation::Ready) => OutroPrep::Ready(handle),
        PrepPoll::Done(Preparation::Refused(why)) => {
            rig.outro_refused();
            OutroPrep::Refused(why)
        }
        PrepPoll::Done(Preparation::Missed | Preparation::Cancelled) => {
            rig.discard_attempt();
            OutroPrep::None
        }
    });
    Ok(())
}

fn drop_carried<R: Rig>(rig: &mut R, outro: Option<&OutroPrep>) {
    if outro.is_none() {
        return;
    }
    rig.outro_withdrawn();
    if matches!(outro, Some(OutroPrep::Running(_) | OutroPrep::Ready(_))) {
        rig.discard_attempt();
    }
}

fn outro_revealed<R: Rig>(
    rig: &mut R,
    outro: Option<&OutroPrep>,
) -> Result<bool, LiveError<R::ScreenError>> {
    loop {
        match rig.outro_step() {
            OutroReveal::Revealed => return Ok(!rig.quitting()),
            _ if rig.quitting() => return Ok(false),
            OutroReveal::Refused(why) => {
                let why = match outro {
                    Some(OutroPrep::Refused(r)) => r.clone(),
                    _ => why,
                };
                return Err(refused(rig, LiveError::Preparation(why)));
            }
            OutroReveal::Pending => {}
        }
        let next = rig.now().0.saturating_add(1_000);
        rig.idle_wait(TimeUs(next));
        if rig.quitting() {
            return Ok(false);
        }
        threads_over(rig)?;
    }
}

pub(crate) const PREP_SLICE: std::time::Duration = std::time::Duration::from_millis(10);

#[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
fn prepare_attempt<R: Rig>(
    loaded: &Loaded,
    number: u32,
    rig: &mut R,
    outro: Option<OutroPrep>,
) -> Result<Preparation, LiveError<R::ScreenError>> {
    let mut key = loaded.prep_key();
    let mut resumed = match outro {
        Some(OutroPrep::Refused(why)) => return Ok(Preparation::Refused(why)),
        Some(OutroPrep::Running(h)) if !crate::opening::moved(&key, h.key()) => Some((h, false)),
        Some(OutroPrep::Ready(h)) if !crate::opening::moved(&key, h.key()) => Some((h, true)),
        _ => None,
    };
    'prepare: loop {
        let (mut handle, ready) = match resumed.take() {
            Some(carried) => carried,
            None => (rig.begin_preparation(loaded, key.clone()), false),
        };
        if !ready {
            loop {
                let deadline = std::time::Instant::now() + PREP_SLICE;
                match rig
                    .poll_preparation(&mut handle, deadline)
                    .map_err(LiveError::Screen)?
                {
                    PrepPoll::Pending => {}
                    PrepPoll::Done(Preparation::Ready) => break,
                    PrepPoll::Done(Preparation::Missed) => continue 'prepare,
                    PrepPoll::Done(ended) => return Ok(ended),
                }
            }
        }
        match rig
            .ready_attempt(number, &handle)
            .map_err(LiveError::Screen)?
        {
            Readiness::Ready => return Ok(Preparation::Ready),
            Readiness::Stale(stale) => {
                preflight(rig)?;
                if rig.quitting() || rig.take() == Some(Command::Quit) {
                    return Ok(Preparation::Cancelled);
                }
                let now = loaded.prep_key().with_screen(stale.screen);
                if now == *handle.key() {
                    return Err(LiveError::Screen(stale.lost));
                }
                key = now;
            }
        }
    }
}

pub(crate) struct Played {
    report: PlayReport,
    next: Option<Command>,
    next_round: bool,
    counted_down: bool,
    fade: Option<TimeUs>,
    saved: TimeUs,
}

#[non_exhaustive]
#[derive(Debug)]
pub enum FirstOpening<'o> {
    Standard,
    Loading(&'o mut LoadingOpener),
}

pub(crate) enum OpenPolicy<'o, R: Rig> {
    Standard,
    Loading(&'o mut dyn LoadingGate<R>),
}

pub(crate) trait LoadingGate<R: Rig> {
    fn open(
        &mut self,
        loaded: &mut Loaded,
        rig: &mut R,
        lead_in: TimeUs,
        generation: u32,
    ) -> Result<Option<Opening<R::Reader>>, LiveError<R::ScreenError>>;
}

pub(crate) fn play_standard<R: Rig>(
    loaded: &mut Loaded,
    rig: &mut R,
) -> Result<Option<Played>, LiveError<R::ScreenError>> {
    play_standard_from(loaded, rig, None)
}

fn play_standard_from<R: Rig>(
    loaded: &mut Loaded,
    rig: &mut R,
    outro: Option<OutroPrep>,
) -> Result<Option<Played>, LiveError<R::ScreenError>> {
    match ready_standard(loaded, rig, outro)? {
        Some(start) => open_and_play(loaded, rig, start, OpenPolicy::Standard),
        None => Ok(None),
    }
}

#[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
fn ready_standard<R: Rig>(
    loaded: &mut Loaded,
    rig: &mut R,
    outro: Option<OutroPrep>,
) -> Result<Option<PlayStart>, LiveError<R::ScreenError>> {
    if rig.quitting() {
        drop_carried(rig, outro.as_ref());
        return Ok(None);
    }
    if let Err(e) = run_over(rig) {
        drop_carried(rig, outro.as_ref());
        return Err(e);
    }
    if outro.is_some() {
        match outro_revealed(rig, outro.as_ref()) {
            Ok(true) => {}
            Ok(false) => {
                drop_carried(rig, outro.as_ref());
                return Ok(None);
            }
            Err(e @ LiveError::Preparation(_)) => {
                if matches!(outro, Some(OutroPrep::Running(_) | OutroPrep::Ready(_))) {
                    rig.discard_attempt();
                }
                return Err(e);
            }
            Err(e) => {
                drop_carried(rig, outro.as_ref());
                return Err(e);
            }
        }
    }
    rig.prepare_screen().map_err(LiveError::Screen)?;
    if let Err(e) = loaded.arrange() {
        drop_carried(rig, outro.as_ref());
        return Err(refused(rig, LiveError::Preparation(draw_refused(&e))));
    }
    if loaded.take_rearranged() {
        rig.arranged(loaded).map_err(LiveError::Screen)?;
    }
    if loaded.take_redrawn() {
        match rig.redrawn(loaded)? {
            Preparation::Ready => {}
            Preparation::Cancelled | Preparation::Missed => {
                drop_carried(rig, outro.as_ref());
                threads_over(rig)?;
                while rig.take().is_some() {}
                return Ok(None);
            }
            Preparation::Refused(why) => {
                drop_carried(rig, outro.as_ref());
                return Err(refused(rig, LiveError::Preparation(why)));
            }
        }
    }
    rig.before_play(loaded.settings_mut());
    let start = loaded.begin_play();
    let ready = match loaded.refit_practice() {
        Ok(()) => match rig.begin_presentation(loaded) {
            Ok(None) => ready_to_open(loaded, start.attempt, rig, outro),
            Ok(Some(refusal)) => Err(LiveError::Preparation(refusal)),
            Err(e) => Err(LiveError::Input(e)),
        },
        Err(unfit) => Err(LiveError::Preparation(PreparationRefusal {
            location: None,
            reason: unfit.to_string(),
        })),
    };
    match ready {
        Ok(true) => Ok(Some(start)),
        Ok(false) => {
            rig.end_presentation();
            loaded.withdraw(start);
            Ok(None)
        }
        Err(e) => {
            rig.end_presentation();
            loaded.withdraw(start);
            Err(refused(rig, e))
        }
    }
}

#[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
pub(crate) fn open_and_play<R: Rig>(
    loaded: &mut Loaded,
    rig: &mut R,
    start: PlayStart,
    policy: OpenPolicy<'_, R>,
) -> Result<Option<Played>, LiveError<R::ScreenError>> {
    let opens_at = loaded.opens_at();
    let restore_at = loaded.restore_at();
    let lead_in = TimeUs(opens_at.0.saturating_neg());
    let gated = rig.gated();
    let generation = rig.candidate().generation.wrapping_add(1).max(1);
    let opened = match policy {
        OpenPolicy::Loading(gate) => gate.open(loaded, rig, lead_in, generation),
        OpenPolicy::Standard if gated => open_gated(rig, lead_in, generation),
        OpenPolicy::Standard => rig.open(lead_in).map(Some).map_err(LiveError::Input),
    };
    let opening = match opened {
        Ok(Some(opening)) => opening,
        Ok(None) => {
            rig.end_presentation();
            loaded.withdraw(start);
            return Ok(None);
        }
        Err(e) => {
            rig.end_presentation();
            loaded.withdraw(start);
            return Err(e);
        }
    };
    let origin = opening.origin;
    let plan = match loaded.plan(&opening.kinds, &opening.axes) {
        Ok(plan) => plan,
        Err(e) => {
            let _ = rig.close();
            return Err(refused(rig, LiveError::Logic(e)));
        }
    };
    let (mut logic, screen) = match Logic::with_section(
        loaded.chart(),
        loaded.preset(),
        &plan.device,
        &opening.start,
        loaded.section(),
        opening.readers,
        plan.logic,
        Vec::new(),
    ) {
        Ok(pair) => pair,
        Err(e) => {
            let _ = rig.close();
            return Err(refused(rig, LiveError::Logic(e)));
        }
    };
    let _ = logic.bin_judgments(loaded.chart(), loaded.profile());
    let mut committed = !gated;
    let mut failed = None;
    if let Some(at) = restore_at
        && let Err(e) = rig.restore_audio(origin, at)
    {
        if !gated {
            let _ = rig.close();
            return Err(refused(rig, LiveError::Restore(e)));
        }
        failed = Some(AbortCause::RestoreFailed);
    }
    loaded.admitted(&start);
    let (mut sink, sounds) = audio_link_at(logic.max_events(), origin);
    if loaded.config().autoplay == Some(crate::AutoKeySounds::Scheduled) {
        sink = sink.without_key_sounds();
    }
    logic.add_sink(Box::new(sink));
    let mut live = Vec::with_capacity(logic.max_events());
    logic.set_displayed(loaded.displayed());
    rig.start(origin, sounds, screen);
    // Source: SF-013
    rig.ready_began();
    let round = restore_at.is_some();
    let mut stage = None;
    let mut output_error = None;
    let mut input_error = None;
    let mut suspended = false;
    let mut last;
    let mut key_quit = false;
    let mut pending = false;
    let mut failed_closed = false;

    let starts_at = loaded.starts_at();
    let end = loop {
        rig.wait();
        let now = TimeUs(rig.now().0 - origin.0);
        let mut command = None;
        while let Some(c) = rig.take() {
            suspended |= c == Command::Suspend;
            command = command.or(Some(c));
        }
        let ending = if rig.quitting() {
            Some(AbortCause::Quit)
        } else if let Some(c) = command {
            key_quit = c == Command::Quit;
            Some(c.cause())
        } else if let Some(e) = rig.input_failure() {
            input_error = Some(e);
            Some(AbortCause::InputFailed)
        } else if rig.focus_lost() {
            Some(AbortCause::FocusLoss)
        } else if let Some(e) = rig.audio_failure() {
            output_error = Some(e);
            Some(AbortCause::OutputFailed)
        } else if rig.screen_failed() {
            Some(AbortCause::ScreenFailed)
        } else {
            failed.take()
        };
        if !committed && let Some(cause) = ending {
            logic.abort(cause);
            rig.cancel_audio();
            last = now;
            break PlayEnd::Aborted(cause);
        }
        committed = committed
            || rig.candidate()
                == input::GateState {
                    generation,
                    phase: input::GatePhase::Committed,
                };
        logic.set_playing(
            committed && now >= starts_at && !logic.is_complete() && logic.aborted().is_none(),
        );
        if let Some(cause) = ending {
            logic.abort(cause);
        }
        last = now;
        if pending {
            let held = logic.hold();
            rig.stepped(held.aborted.is_some());
            if let Some(cause) = held.aborted {
                rig.cancel_audio();
                break PlayEnd::Aborted(cause);
            }
            if committed {
                logic.abort(AbortCause::GaugeFailed);
                rig.cancel_audio();
                failed_closed = true;
                break PlayEnd::Aborted(AbortCause::GaugeFailed);
            }
            continue;
        }
        let started = now >= starts_at;
        let advance = logic.advance_showing(now, |gauges, emitted| {
            (started || emitted > 0).then(|| loaded.displayed_for(gauges))
        });
        live.extend_from_slice(logic.events());
        let delivered = TimeUs(rig.now().0 - origin.0);
        rig.measured(&advance, logic.events(), delivered);
        rig.stepped(advance.aborted.is_some());
        if let Some(cause) = advance.aborted {
            rig.cancel_audio();
            break PlayEnd::Aborted(cause);
        }
        if advance.complete {
            stage = Some(TailStage::begin(rig, loaded, round, now));
            break PlayEnd::Completed;
        }
        if let Some(e) = rig.audio_failure() {
            output_error = Some(e);
            logic.abort(AbortCause::OutputFailed);
            rig.cancel_audio();
            break PlayEnd::Aborted(AbortCause::OutputFailed);
        }
        if loaded.closes_on(logic.gauges()) {
            if committed {
                logic.abort(AbortCause::GaugeFailed);
                rig.cancel_audio();
                failed_closed = true;
                break PlayEnd::Aborted(AbortCause::GaugeFailed);
            }
            pending = true;
        }
    };
    if !committed {
        if rig.settle_candidate(generation) {
            committed = true;
        } else {
            rig.cancel_candidate(generation);
        }
    }
    let played = committed;
    let admit = if rig.quitting() || !played {
        None
    } else if failed_closed {
        Some(Admit::Failure)
    } else if end == PlayEnd::Aborted(AbortCause::Quit)
        && key_quit
        && loaded.config().autoplay.is_none()
        && last >= starts_at
    {
        Some(Admit::Quit)
    } else {
        None
    };
    let closing_now = admit.map(|_| rig.now());
    let closing_at = closing_now.map(|now| TimeUs(now.0 - origin.0));
    match closing_now.zip(closing_at) {
        Some((now, at)) => {
            // Source: SF-013
            rig.closing_began(now);
            logic.enter_closing(at);
        }
        None => logic.stop_playing(),
    }

    let handed_off = end == PlayEnd::Completed;
    let closed = if handed_off {
        rig.hand_off()
    } else if admit.is_some() {
        rig.abort_close()
    } else {
        rig.close()
    };
    let handed_off = handed_off && closed.is_ok();
    let sealed = admit.is_some() && closed.is_ok();
    let mut carried = None;
    let mut latches = ClosingLatches::default();
    if admit.is_some() {
        while let Some(c) = rig.take_closing() {
            suspended |= c == Command::Suspend;
            latches.retry |= c == Command::Retry;
        }
    } else {
        while let Some(c) = rig.take() {
            suspended |= c == Command::Suspend;
            carried = carried.or(Some(c));
        }
    }
    latches.suspend = suspended;
    let closing = match closed {
        Ok(closing) => {
            logic.drain_after_close();
            closing
        }
        Err(e) => {
            input_error = input_error.or(Some(e));
            Closing::default()
        }
    };
    let cancelled = (!played).then(|| cancel_reason(end, rig.quitting()));
    let incomplete = Incomplete {
        overflow: logic.overflowed() || closing.overflowed,
        source_limit: closing.source_limited,
        suspend: suspended,
        input_failed: input_error.is_some(),
    };
    let tail = match stage {
        Some(stage) => run_tail(
            rig,
            &mut logic,
            stage,
            origin,
            carried,
            &mut input_error,
            &mut output_error,
        ),
        None => TailEnd::NoTail,
    };
    let fade = match tail {
        TailEnd::Fade { start, deadline } => {
            rig.fade_phase(start, deadline);
            Some(deadline)
        }
        _ => None,
    };
    let closing_report = closing_at.map(|start| {
        let stage = ClosingStage::begin(start, rig.declared_close());
        let end = run_closing(
            rig,
            stage,
            origin,
            &mut latches,
            &mut input_error,
            &mut output_error,
        );
        ClosingReport {
            started_at: stage.start,
            ended_at: TimeUs(rig.now().0 - origin.0),
            end,
        }
    });
    if (handed_off || sealed)
        && let Err(e) = rig.end_feedback()
    {
        input_error = input_error.or(Some(e));
    }
    let view = logic.view();
    let record = logic.into_record();

    let start_tuning = rig.start_tuning(generation);
    if fade.is_none() {
        rig.play_over();
    }
    let report = loaded.finish_play(PlayOutcome {
        start,
        end,
        tail_cut: tail.cut(),
        tail_skipped: tail == TailEnd::Skipped,
        output_error,
        input_error,
        live,
        view,
        record,
        kinds: opening.kinds,
        arrivals: closing.arrivals,
        axis_out_of_range: closing.axis_out_of_range,
        incomplete,
        cancelled,
        start_tuning,
        closing: closing_report,
    });
    let saved = rig.save_returned(fade);
    let next = carried.filter(|_| end != PlayEnd::Completed);
    let quit = end == PlayEnd::Aborted(AbortCause::Quit) || next == Some(Command::Quit);
    let counted_down = admit.is_none() && quit && (!report.played() || last < starts_at);
    let mut next = next.filter(|&c| c != Command::Quit);
    let mut next_round = stage.is_some_and(|s| s.repeats) && tail == TailEnd::RanOut;
    while fade.is_none()
        && let Some(c) = rig.take()
    {
        match TailAction::of(c) {
            TailAction::SkipToResult => next_round = false,
            TailAction::Cut(AbortCause::Retry) => next = next.or(Some(c)),
            TailAction::Cut(_) => {}
        }
    }
    Ok(Some(Played {
        report,
        next,
        next_round,
        counted_down,
        fade,
        saved,
    }))
}

#[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
fn open_gated<R: Rig>(
    rig: &mut R,
    lead_in: TimeUs,
    generation: u32,
) -> Result<Option<Opening<R::Reader>>, LiveError<R::ScreenError>> {
    loop {
        if let Some(opening) = rig
            .open_candidate(lead_in, generation)
            .map_err(LiveError::Input)?
        {
            return Ok(Some(opening));
        }
        rig.defer();
        loop {
            rig.wait();
            preflight(rig)?;
            let mut quit = rig.quitting();
            while let Some(c) = rig.take() {
                quit |= c == Command::Quit;
            }
            if quit {
                return Ok(None);
            }
            if !rig.holding() {
                break;
            }
        }
        rig.end_loading().map_err(LiveError::Screen)?;
        preflight(rig)?;
    }
}

#[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
const fn cancel_reason(end: PlayEnd, closing: bool) -> CancelReason {
    if closing {
        return CancelReason::Close;
    }
    match end {
        PlayEnd::Aborted(AbortCause::Quit) => CancelReason::Quit,
        PlayEnd::Aborted(AbortCause::Retry) => CancelReason::Retry,
        PlayEnd::Aborted(AbortCause::FocusLoss) => CancelReason::FocusLost,
        PlayEnd::Aborted(AbortCause::Overflow) => CancelReason::Exhausted,
        PlayEnd::Completed
        | PlayEnd::Aborted(
            AbortCause::LastSourceRemoved
            | AbortCause::Suspend
            | AbortCause::OutputFailed
            | AbortCause::GaugeFailed
            | AbortCause::ScreenFailed
            | AbortCause::InputFailed
            | AbortCause::RestoreFailed,
        ) => CancelReason::Failed,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct TailStage {
    end_at: TimeUs,
    fadeout: Option<TimeUs>,
    repeats: bool,
}

impl TailStage {
    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    fn begin<R: Rig>(rig: &mut R, loaded: &Loaded, round: bool, now: TimeUs) -> Self {
        if round {
            let end_at = TimeUs(now.0.saturating_add(RING_OUT.0));
            let fade_at = TimeUs(end_at.0.saturating_sub(FADE.0));
            rig.ring_out(fade_at, end_at);
            Self {
                end_at,
                fadeout: None,
                repeats: loaded.practice().is_some_and(|p| p.repeat),
            }
        } else {
            rig.seal_audio();
            let ending = rig.declared_ending();
            Self {
                end_at: hold_until(loaded.finish(), ending),
                fadeout: Some(ending.fadeout),
                repeats: false,
            }
        }
    }

    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    fn over<R: Rig>(self, rig: &R, origin: TimeUs) -> Option<TimeUs> {
        if !rig.audio_done() {
            return None;
        }
        let now = TimeUs(rig.now().0 - origin.0);
        (now.0 >= self.end_at.0).then_some(now)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct FadeStage {
    deadline: TimeUs,
}

impl FadeStage {
    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    const fn begin(start: TimeUs, fadeout: TimeUs) -> Option<Self> {
        match fade_deadline(start, fadeout) {
            Some(deadline) => Some(Self { deadline }),
            None => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TailEnd {
    NoTail,
    RanOut,
    Skipped,
    Cut(AbortCause),
    Fade { start: TimeUs, deadline: TimeUs },
}

impl TailEnd {
    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    const fn of(action: TailAction) -> Self {
        match action {
            TailAction::SkipToResult => Self::Skipped,
            TailAction::Cut(cause) => Self::Cut(cause),
        }
    }

    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    const fn cut(self) -> Option<AbortCause> {
        match self {
            Self::Cut(cause) => Some(cause),
            Self::NoTail | Self::RanOut | Self::Skipped | Self::Fade { .. } => None,
        }
    }
}

#[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
fn run_tail<R: Rig>(
    rig: &mut R,
    logic: &mut Logic<'_, R::Reader>,
    stage: TailStage,
    origin: TimeUs,
    carried: Option<Command>,
    input_error: &mut Option<InputWaitError>,
    output_error: &mut Option<OutputError>,
) -> TailEnd {
    let early = if let Some(c) = carried {
        Some(TailEnd::of(TailAction::of(c)))
    } else if let Some(e) = rig.input_failure() {
        *input_error = Some(e);
        Some(TailEnd::Cut(AbortCause::InputFailed))
    } else if let Some(e) = rig.audio_failure() {
        *output_error = Some(e);
        Some(TailEnd::Cut(AbortCause::OutputFailed))
    } else {
        None
    };
    if let Some(end) = early {
        rig.cancel_audio();
        return end;
    }
    let held = loop {
        if let Some(now) = stage.over(rig, origin) {
            break now;
        }
        rig.wait();
        if let Some(end) = tail_exit(rig, input_error, output_error).or_else(|| {
            let _ = logic.feedback_to();
            tail_stepped(rig, output_error)
        }) {
            rig.cancel_audio();
            return end;
        }
    };
    let Some(fade) = stage.fadeout.and_then(|fo| FadeStage::begin(held, fo)) else {
        return TailEnd::RanOut;
    };
    let (start, deadline) = (
        TimeUs(origin.0.saturating_add(held.0)),
        TimeUs(origin.0.saturating_add(fade.deadline.0)),
    );
    #[cfg(feature = "dev-tools")]
    rig.fade_began(start, deadline);
    logic.enter_fade(held);
    TailEnd::Fade { start, deadline }
}

#[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
fn tail_exit<R: Rig>(
    rig: &mut R,
    input_error: &mut Option<InputWaitError>,
    output_error: &mut Option<OutputError>,
) -> Option<TailEnd> {
    if rig.quitting() {
        Some(TailEnd::Cut(AbortCause::Quit))
    } else if let Some(c) = rig.take() {
        Some(TailEnd::of(TailAction::of(c)))
    } else if let Some(e) = rig.input_failure() {
        *input_error = Some(e);
        Some(TailEnd::Cut(AbortCause::InputFailed))
    } else if rig.focus_lost() {
        Some(TailEnd::Cut(AbortCause::FocusLoss))
    } else if !rig.connected() {
        Some(TailEnd::Cut(AbortCause::LastSourceRemoved))
    } else if let Some(e) = rig.audio_failure() {
        *output_error = Some(e);
        Some(TailEnd::Cut(AbortCause::OutputFailed))
    } else if rig.screen_failed() {
        Some(TailEnd::Cut(AbortCause::ScreenFailed))
    } else {
        None
    }
}

#[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
fn tail_stepped<R: Rig>(rig: &mut R, output_error: &mut Option<OutputError>) -> Option<TailEnd> {
    rig.stepped(false);
    rig.audio_failure().map(|e| {
        *output_error = Some(e);
        TailEnd::Cut(AbortCause::OutputFailed)
    })
}

#[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
fn run_closing<R: Rig>(
    rig: &mut R,
    stage: ClosingStage,
    origin: TimeUs,
    latches: &mut ClosingLatches,
    input_error: &mut Option<InputWaitError>,
    output_error: &mut Option<OutputError>,
) -> ClosingEnd {
    loop {
        while let Some(c) = rig.take_closing() {
            match c {
                Command::Quit => {}
                Command::Retry => latches.retry = true,
                Command::Suspend => latches.suspend = true,
            }
        }
        let input = rig.input_failure();
        if let Some(e) = input {
            *input_error = input_error.or(Some(e));
        }
        let audio = rig.audio_failure();
        if let Some(e) = audio {
            *output_error = output_error.or(Some(e));
        }
        let screen = rig.screen_failed();
        let now = TimeUs(rig.now().0 - origin.0);
        let end = if rig.quitting() {
            Some(ClosingEnd::Cut(AbortCause::Quit))
        } else if latches.retry {
            Some(ClosingEnd::Retry)
        } else if input.is_some() {
            Some(ClosingEnd::Cut(AbortCause::InputFailed))
        } else if audio.is_some() {
            Some(ClosingEnd::Cut(AbortCause::OutputFailed))
        } else if screen {
            Some(ClosingEnd::Cut(AbortCause::ScreenFailed))
        } else if latches.suspend {
            Some(ClosingEnd::Cut(AbortCause::Suspend))
        } else if stage.over(now) {
            Some(ClosingEnd::RanOut)
        } else {
            None
        };
        if let Some(end) = end {
            return end;
        }
        rig.wait();
    }
}
