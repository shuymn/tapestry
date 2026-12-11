use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use audio::OutputError;
use bms_model::{TimeSource, TimeUs};
use eval::JudgeEvent;
use game::{
    Advance, AudioQueue, AudioWaitError, Chain, Channel, Closing, Command, InputWaitError, Loaded,
    MenuCommand, Opening, PlayReport, Preparation, RenderSide, RestoreError, Restored,
    ResultScreen, Rig, Settings, Tuning,
};
use input::{QpcClock, SourceReader};

use crate::attempt_context::{AttemptContext, SIMPLE_SCRATCH};
use crate::audio_side::AudioLink;
use crate::controls::Controls;
use crate::end_screen::{self, Hints, LoadTimes, QueueLine};
use crate::input_side::{InputLink, Recorded, Request};
use crate::loading_state::{LoadInput, shown_gauge};
use crate::measure::{
    AudioBase, Figures, PlayMeasure, Step, StepSample, judgment_samples, limits_line, measure_path,
    process_page_faults, to_toml,
};
use crate::render_side::{
    AttemptSkin, Declared, EndPage, RenderEnd, RenderLink, RenderMsg, ScreenError,
};

use crate::result_input::ResultInput;
use crate::tuning::{Delivered, SettingsFiles};

const PARK: Duration = Duration::from_millis(2);

const IDLE_PARK: Duration = Duration::from_micros(game::IDLE_WAIT.0.unsigned_abs());

const CUTOFF_PARK: Duration = Duration::from_millis(10);

pub(crate) const MARKER_PARK: Duration = Duration::from_millis(1);

const LAYOUT_RELOOK: Duration = Duration::from_millis(1);

const MARKER_TIMEOUT: Duration = Duration::from_secs(2);

pub(crate) struct PlayerPump<'a> {
    pub(crate) input: &'a InputLink,
    pub(crate) tuning: &'a crate::tuning::LiveTuning,
    pub(crate) look: Option<&'a Controls>,
    pub(crate) since: Option<Duration>,
}

impl game::InputPump for PlayerPump<'_> {
    fn request_fence(&mut self, n: u64) {
        self.input.request_fence(n);
    }

    fn wake(&mut self) {
        self.input.wake_input();
    }

    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    fn display_offset_us(&self) -> i64 {
        self.tuning.display_offset_us()
    }

    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    fn with_ingress(&mut self, f: &mut game::IngressDrain<'_>) {
        self.tuning
            .with_ingress(|word| f(Some(word), &between_ingress));
    }

    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    fn look(&mut self) -> game::Verdict {
        self.look
            .and_then(Controls::look)
            .unwrap_or(game::Verdict::Continue)
    }

    fn park(&mut self) -> Result<(), InputWaitError> {
        if self.input.gone() {
            return Err(InputWaitError::Gone);
        }
        if let Some(e) = self.input.failure() {
            return Err(e);
        }
        let now = self.input.awake_now();
        let since = *self.since.get_or_insert(now);
        if now.saturating_sub(since) >= MARKER_TIMEOUT {
            return Err(InputWaitError::Timeout);
        }
        thread::park_timeout(MARKER_PARK);
        Ok(())
    }
}

#[cfg(not(test))]
#[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
const fn between_ingress() {}

#[cfg(test)]
thread_local! {
    pub(crate) static BETWEEN_INGRESS: std::cell::RefCell<Option<Box<dyn Fn()>>> =
        const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
#[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
fn between_ingress() {
    BETWEEN_INGRESS.with_borrow(|f| {
        if let Some(f) = f {
            f();
        }
    });
}

#[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
pub(crate) fn serve_adjustments(
    adjust: Option<&mut game::AdjustDriver>,
    input: &InputLink,
    tuning: &crate::tuning::LiveTuning,
) {
    if let Some(driver) = adjust {
        driver.pump(&mut PlayerPump {
            input,
            tuning,
            look: None,
            since: None,
        });
    }
}

#[cfg(feature = "dev-tools")]
pub type MeasuredPlays = std::sync::Arc<std::sync::Mutex<Vec<(std::path::PathBuf, Figures)>>>;

pub(crate) fn run_ends(
    controls: &Controls,
    input: &InputLink,
    failures: &crate::failures::Failures,
) -> bool {
    #[cfg(feature = "dev-tools")]
    crate::dev::specialization_signal(controls, || input.fail_for_script());
    #[cfg(not(feature = "dev-tools"))]
    let _ = input;
    controls.quitting() || failures.input().is_some() || failures.output().is_some()
}

pub(crate) fn take_notices(queue: &std::sync::Mutex<Vec<String>>) -> Vec<String> {
    std::mem::take(
        &mut *queue
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner),
    )
}

pub struct PlayerRig<'a> {
    pub failures: crate::failures::Failures,
    pub input: InputLink,
    pub audio: AudioLink,
    pub render: RenderLink,
    pub skin: crate::render_side::SkinState,
    pub pending: Option<crate::imports::PendingSkin>,
    pub reimport: crate::reimport::Reimport,
    pub early: Option<early::EarlyPrep>,
    pub machine: &'static (dyn crate::priority::Machine + Sync),
    pub chart_images: crate::chart_images::ChartImageWorker,
    pub bga: crate::bga::BgaWorker,
    pub play_chart: Option<u32>,
    pub selection_chart: bool,
    pub controls: &'a Controls,
    pub window: Option<crate::window::WindowShown>,
    pub cursor: Option<crate::window::CursorSwitch>,
    pub clock: QpcClock,
    pub recorded: Recorded,
    pub gauge: usize,
    pub autoplay: bool,
    pub replay_slots: game::ReplaySlots,
    pub slots: crate::result_slots::ResultSlots,
    pub playback: Option<Arc<game::Playback>>,
    pub bga_session: game::BgaSession,
    pub play_states: game::PlayStates,
    pub lead_in: TimeUs,
    pub restorer: Option<game::Restorer>,
    pub restore: Option<Box<game::Restore>>,
    pub restore_at: Option<TimeUs>,
    pub in_play: bool,
    pub fade_hold: Option<u64>,
    pub fade_result: bool,
    #[cfg(feature = "dev-tools")]
    pub held_layout: Option<crate::result_skin::ViewFacts>,
    #[cfg(feature = "dev-tools")]
    pub fade_layout_held: bool,
    pub input_offset_us: i64,
    pub files: SettingsFiles,
    pub seen: Delivered,
    pub shown_speed: end_screen::SpeedLine,
    pub end_page: Option<EndPage>,
    pub screen_load_failure: Option<ScreenError>,
    pub hints: Hints,
    pub result_input: ResultInput,
    pub viewed: Option<(game::EntryId, String)>,
    pub evaluated: u64,
    #[cfg(feature = "dev-tools")]
    pub result_script: Option<crate::dev::SelectScript>,
    pub load_start: TimeUs,
    pub ready_figure_due: bool,
    pub pending_retry: Option<TimeUs>,
    pub retry_from: Option<TimeUs>,
    pub(crate) state_clock: crate::state_clock::StateClock,
    pub(crate) result_retries: ResultRetries,
    pub times: LoadTimes,
    pub ready_state_at: Option<TimeUs>,
    pub origin: Option<TimeUs>,
    #[cfg(feature = "dev-tools")]
    pub attempt: Option<TimeUs>,
    pub declared: Declared,
    pub committed: Option<u64>,
    pub steps: rtrb::Producer<StepSample>,
    pub steps_dropped: u64,
    pub figures: Option<Figures>,
    pub interval: Option<crate::screens::PlayInterval>,
    pub generation: u64,
    pub queue: game::QueueChoice,
    pub queue_most: Option<u32>,
    pub queued_now: Option<u32>,
    pub queue_line: Option<QueueLine>,
    #[cfg(feature = "dev-tools")]
    pub measured_plays: Option<MeasuredPlays>,
    #[cfg(feature = "dev-tools")]
    pub scenario: Option<crate::dev::scenario::State>,
    #[cfg(feature = "dev-tools")]
    pub quit_after_end: Option<Duration>,
    #[cfg(feature = "dev-tools")]
    pub end_shown: Option<std::time::Instant>,
    #[cfg(feature = "dev-tools")]
    pub auto_retries: u32,
    #[cfg(feature = "dev-tools")]
    pub loading_script: bool,
    #[cfg(feature = "dev-tools")]
    pub adjust_in_play: Vec<game::Adjust>,
    #[cfg(feature = "dev-tools")]
    pub speed_in_play: Vec<u32>,
    #[cfg(feature = "dev-tools")]
    pub adjust_at: TimeUs,
    pub selection: Option<crate::selection::Selection>,
    pub gain: audio::Gain,
    #[cfg(feature = "dev-tools")]
    pub adjust_on_end: Vec<game::Adjust>,
    pub gate: Option<crate::start_gate::PlayerGate>,
    pub adjust: Option<game::AdjustDriver>,
    pub panels: Option<input::PanelLevel>,
    pub result_skin: crate::result_skin::ResultSkin,
    pub result_chart: Option<skin_model::ResultChart>,
    pub prep: Option<AttemptPrep>,
    pub accepted_at_o1: Option<u64>,
    pub accepted_focus: Option<u64>,
    pub preps: u64,
    pub presenter: crate::result_present::Presenter,
    pub result_labels: Option<skin_model::ResultLabels>,
    pub result_withdrawn: bool,
    pub pages_ticket: Option<PagesTicket>,
    pub cutoff_asked: bool,
    pub result_facts: Option<crate::result_present::OverlayFacts>,
    pub result_offset: Option<(i64, bool)>,
    pub result_leaving: bool,
    pub(crate) result_entry: Option<ResultEntry>,
    #[cfg(feature = "dev-tools")]
    pub views_shown: u64,
    pub result_outro: Option<TimeUs>,
    pub decision_claim: Option<crate::decision_side::ShownDecision>,
    pub preload_claim: Option<crate::result_skin::PreloadClaim>,
    #[cfg(feature = "dev-tools")]
    pub probe_ready: Option<(std::time::Instant, &'static str)>,
    #[cfg(test)]
    pub relooked: std::sync::Arc<std::sync::atomic::AtomicBool>,
    #[cfg(test)]
    pub result_started: std::sync::Arc<std::sync::atomic::AtomicBool>,
    #[cfg(test)]
    pub after_present: Option<crate::render_side::LinkHook>,
    #[cfg(test)]
    pub park_probe: std::sync::Arc<std::sync::atomic::AtomicBool>,
    #[cfg(all(test, feature = "dev-tools"))]
    pub audio_lost: std::sync::Arc<std::sync::atomic::AtomicBool>,
    #[cfg(test)]
    pub opening_gates: std::sync::Arc<loading::OpeningGates>,
    #[cfg(test)]
    pub result_gate: std::sync::Arc<crate::render_side::TestGate>,
    #[cfg(test)]
    pub rebuilds: std::sync::Arc<RebuildProbe>,
    #[cfg(test)]
    pub ended_plays: Vec<(game::PlayEnd, Option<replay::PlayRecord>)>,
    #[cfg(test)]
    pub ended_closings: Vec<Option<game::ClosingReport>>,
    pub system_sounds: Option<crate::system_sounds::SystemSounds>,
    pub system_notices: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
    pub song_preview: crate::song_preview::SongPreview,
    #[cfg(test)]
    pub system_polls_in_play: u32,
}

pub struct AttemptPrep {
    ticket: u64,
    attempt: Option<game::Attempt>,
    loading_gauge: Option<skin_model::LoadingGauge>,
    chart: crate::result_skin::PendingChart,
    class: Option<skin_beatoraja::JudgeClass>,
    difficulty: Option<u8>,
    labels: Option<skin_model::ResultLabels>,
    images: (std::path::PathBuf, [String; 2]),
    scratch_notes: Vec<game::ScratchNote>,
    specialized: Option<Arc<render::SkinBundle>>,
    retry: Option<game::Attempt>,
    handoff: Option<early::Handoff>,
    staging: Instant,
    reuse_only: bool,
    stage: PrepStage,
}

enum PrepStage {
    Skin(Box<crate::imports::Specializing>),
    Facts(AttemptSkin),
    Reimport(AttemptSkin, skin_model::ImageFacts),
    Image(AttemptSkin, Box<crate::result_skin::ImageJob>),
    Screen(crate::render_side::PendingAttempt),
    Images(u64, Option<u64>),
    Bga(u64),
    Ended(Preparation),
    Answered(Option<u64>),
}

#[derive(Debug)]
pub struct PagesTicket {
    pending: crate::render_side::PendingPages,
    pages: Arc<skin_model::PackedPages>,
    answer: Option<Result<crate::render_side::PagesAnswer, ScreenError>>,
}

enum SkinStep {
    Ready(AttemptSkin),
    Running(Box<crate::imports::Specializing>),
}

#[must_use]
#[derive(Debug)]
pub struct Shutdown {
    pub rendered: RenderEnd,
    pub page: Result<(), game::coord::LoadFailure>,
}

impl PlayerRig<'_> {
    pub(crate) fn show_cursor(&self, shown: bool) {
        if let Some(cursor) = &self.cursor {
            cursor.set(shown);
        }
    }

    fn unheld(
        &mut self,
        facts: crate::result_skin::ViewFacts,
    ) -> Option<crate::result_skin::ViewFacts> {
        #[cfg(feature = "dev-tools")]
        if self.fade_hold.is_some() && self.fade_layout_held {
            if self.held_layout.replace(facts).is_none() {
                println!("dev: result layout held to the fade's end");
            }
            return None;
        }
        Some(facts)
    }

    fn request_layout(&mut self, facts: crate::result_skin::ViewFacts) {
        self.fresh_result_report();
        #[cfg(feature = "dev-tools")]
        self.result_skin.set_stage("the first view's build");
        self.result_skin.request(facts);
        #[cfg(feature = "dev-tools")]
        if self.result_skin.has_job() {
            crate::dev::stage_began(crate::dev::SpecializingStage::ResultLayout);
        }
    }

    fn take_result_input(&mut self, takeover: Option<TimeUs>) {
        self.show_cursor(true);
        let entered = match takeover {
            Some(at) => self.result_input.enter_from(at),
            None => self.result_input.enter(),
        };
        if entered {
            self.viewed = None;
            self.evaluated = 0;
        }
    }

    fn play_side(&self, skin: &AttemptSkin) -> Option<u32> {
        match skin {
            AttemptSkin::InUse => self.play_chart,
            AttemptSkin::Specialized(bundle) => bundle.chart_layer().map(|_| bundle.side()),
        }
    }

    fn enter_facts(&mut self, prep: &mut AttemptPrep, skin: AttemptSkin) -> PrepStage {
        let (dir, [stage, back]) = prep.images.clone();
        let play = self.play_side(&skin);
        self.chart_images.attempt(crate::chart_images::Want {
            dir,
            names: [stage, back, String::new()],
            play,
            result: None,
        });
        let coord = self.selection.as_ref().map(|s| (&s.coord, s.spawner));
        let publisher =
            (self.pending.is_none() && coord.is_some()).then(|| self.render.chart_publisher());
        let stops = || {
            preparation_stops(
                self.quitting(),
                self.controls.leaving(),
                self.input_failure(),
                self.audio_failure(),
            )
        };
        self.chart_images.step(coord, &stops, publisher.as_ref());
        match self.chart_images.facts() {
            Some(images) => self.after_skin(prep, skin, images),
            None => PrepStage::Facts(skin),
        }
    }

    fn poll_facts(&mut self, until: Instant) -> Option<FactsPoll> {
        let worker = self.chart_images.clone();
        let bound = self.render.answer_bound();
        let mut adjust = self.adjust.take();
        let out = loop {
            let stops = || {
                preparation_stops(
                    self.quitting(),
                    self.controls.leaving(),
                    self.input_failure(),
                    self.audio_failure(),
                )
            };
            let coord = self.selection.as_ref().map(|s| (&s.coord, s.spawner));
            let publisher =
                (self.pending.is_none() && coord.is_some()).then(|| self.render.chart_publisher());
            worker.step(coord, &stops, publisher.as_ref());
            if stops() {
                break Some(FactsPoll::Stopped);
            }
            if let Some(facts) = worker.facts() {
                break Some(FactsPoll::Ready(facts));
            }
            if worker.blocked_for().is_some_and(|d| d >= bound) {
                break Some(FactsPoll::Refused);
            }
            #[cfg(feature = "dev-tools")]
            crate::dev::press_due(self.controls, crate::dev::LoadPhase::Preparing);
            serve_adjustments(adjust.as_mut(), &self.input, self.controls.tuning());
            let now = Instant::now();
            if now >= until {
                break None;
            }
            std::thread::park_timeout(IMAGE_SLICE.min(until - now));
        };
        self.adjust = adjust;
        out
    }

    fn after_skin(
        &mut self,
        prep: &mut AttemptPrep,
        skin: AttemptSkin,
        images: skin_model::ImageFacts,
    ) -> PrepStage {
        let live = crate::imports::SkinSession::of(self.bga_session);
        if !prep.reuse_only && self.reimport.busy() {
            return PrepStage::Reimport(skin, images);
        }
        if let Some(outcome) = self.reimport.take_result(live)
            && let Some(notice) = self.result_skin.reimported(outcome, live)
        {
            self.queue_notice(notice);
        }
        let chart = prep.chart.resolved(images);
        self.result_chart = Some(chart);
        self.result_labels = prep.labels.take();
        if self.result_run_disabled() {
            self.preload_claim = None;
            self.result_skin.retire_preload();
            return self.send_screen(prep, skin);
        }
        let menus = self.render.result_status().menus;
        let kept = crate::result_skin::kept_probe_fits(menus);
        if prep.reuse_only && self.result_skin.kept_probe_differs(kept) {
            return PrepStage::Ended(Preparation::Missed);
        }
        self.result_skin.set_kept_probe(kept);
        #[cfg(feature = "dev-tools")]
        crate::dev::stage_began(crate::dev::SpecializingStage::ResultImage);
        self.fresh_result_report();
        let claim = if prep.reuse_only {
            None
        } else {
            self.preload_claim.take()
        };
        match self
            .result_skin
            .begin_image_stage(chart, prep.class, claim, prep.reuse_only)
        {
            crate::result_skin::ImageStage::Ready(staged) => self.after_image(prep, skin, staged),
            crate::result_skin::ImageStage::Running(job)
            | crate::result_skin::ImageStage::Adopted(job) => PrepStage::Image(skin, job),
            crate::result_skin::ImageStage::Missed => PrepStage::Ended(Preparation::Missed),
        }
    }

    fn poll_image(
        &mut self,
        job: &mut crate::result_skin::ImageJob,
        until: Instant,
    ) -> Option<crate::result_skin::Staged> {
        let mut result = std::mem::take(&mut self.result_skin);
        let rig = &*self;
        let staged = result.poll_image_stage(
            job,
            Some(until),
            || rig.controls.leaving(),
            || rig.run_ends(),
        );
        self.result_skin = result;
        staged
    }

    fn after_image(
        &mut self,
        prep: &mut AttemptPrep,
        skin: AttemptSkin,
        staged: crate::result_skin::Staged,
    ) -> PrepStage {
        #[cfg(feature = "dev-tools")]
        println!(
            "dev: result image stage: {}",
            self.result_skin.staged_line()
        );
        #[cfg(feature = "dev-tools")]
        crate::dev::loop_probe::mark(
            "img:stage_end",
            i64::from(staged == crate::result_skin::Staged::Ready),
        );
        match staged {
            crate::result_skin::Staged::Cancelled => PrepStage::Ended(Preparation::Cancelled),
            crate::result_skin::Staged::Ready => self.send_screen(prep, skin),
        }
    }

    // Source: SF-021
    fn begin_preparation_with(
        &mut self,
        loaded: &Loaded,
        key: game::PrepKey,
        reuse_only: bool,
    ) -> game::PrepHandle {
        if self.drop_prep().is_some() && self.run_ends() {
            self.preps += 1;
            self.prep = Some(AttemptPrep {
                ticket: self.preps,
                attempt: None,
                loading_gauge: None,
                chart: crate::result_skin::attempt_chart(loaded),
                class: crate::result_skin::attempt_class(loaded),
                difficulty: None,
                labels: None,
                images: (std::path::PathBuf::new(), [String::new(), String::new()]),
                scratch_notes: Vec::new(),
                specialized: None,
                retry: None,
                handoff: None,
                staging: Instant::now(),
                reuse_only,
                stage: PrepStage::Ended(Preparation::Cancelled),
            });
            return game::PrepHandle::new(key, self.preps);
        }
        #[cfg(feature = "dev-tools")]
        crate::dev::loop_probe::mark("prep:begin", i64::try_from(self.preps).unwrap_or(-1));
        self.result_skin.next_attempt();
        if !reuse_only {
            self.result_skin
                .follow_bga(crate::imports::SkinSession::of(self.bga_session));
        }
        self.presenter.next_attempt();
        self.cutoff_asked = false;
        self.preps += 1;
        let attempt = loaded.attempt();
        self.report_loaded(loaded, &attempt);
        let labels = crate::result_present::labels_of(&attempt.labels, attempt.score.setting);
        let images = (
            crate::chart_images::folder(loaded.path()),
            [
                attempt.labels.stagefile.clone(),
                attempt.labels.backbmp.clone(),
            ],
        );
        let difficulty = self.chosen_difficulty(loaded);
        let mut prep = AttemptPrep {
            ticket: self.preps,
            attempt: Some(attempt),
            loading_gauge: shown_gauge(loaded.preset(), loaded.displayed().0),
            chart: crate::result_skin::attempt_chart(loaded).with_difficulty(difficulty),
            class: crate::result_skin::attempt_class(loaded),
            difficulty,
            labels: Some(labels),
            images,
            scratch_notes: if self.autoplay {
                game::scratch_notes(loaded.chart(), loaded.ln_mode())
            } else {
                Vec::new()
            },
            specialized: None,
            retry: None,
            handoff: None,
            staging: Instant::now(),
            reuse_only,
            stage: PrepStage::Answered(None),
        };
        self.bga.attempt(crate::bga::Want::of(
            loaded.path(),
            loaded.chart(),
            self.bga_session.shown(),
            loaded.restore_at(),
        ));
        if let Some(s) = &self.selection {
            self.bga.step(Some((&s.coord, s.spawner)), &|| false);
        }
        prep.stage = match self.begin_skin(loaded, &mut prep.handoff, reuse_only) {
            Ok(SkinStep::Ready(skin)) => self.enter_facts(&mut prep, skin),
            Ok(SkinStep::Running(job)) => PrepStage::Skin(job),
            Err(ended) => PrepStage::Ended(ended),
        };
        let handle = game::PrepHandle::new(key, prep.ticket);
        self.prep = Some(prep);
        handle
    }

    fn outro_miss(&mut self, loaded: &Loaded) -> Option<&'static str> {
        if let Some(pending) = &self.pending
            && pending
                .kept_for(
                    &crate::imports::facts::attempt_facts(loaded, self.autoplay),
                    crate::imports::SkinSession::of(self.bga_session),
                )
                .is_none()
        {
            return Some("the play skin's specialization must run again");
        }
        if self.result_run_disabled() {
            return None;
        }
        let Some(images) = self.chart_images.facts() else {
            return Some("the chart's images are not resolved");
        };
        let chart = crate::result_skin::attempt_chart(loaded)
            .with_difficulty(self.chosen_difficulty(loaded))
            .resolved(images);
        let kept = crate::result_skin::kept_probe_fits(self.render.result_status().menus);
        self.result_skin
            .would_reuse(chart, crate::result_skin::attempt_class(loaded), kept)
            .err()
    }

    fn chosen_difficulty(&self, loaded: &Loaded) -> Option<u8> {
        self.selection
            .as_ref()?
            .chosen_difficulty
            .as_ref()
            .filter(|(path, _)| path == loaded.path())
            .map(|&(_, difficulty)| difficulty)
    }

    fn send_screen(&mut self, prep: &mut AttemptPrep, mut skin: AttemptSkin) -> PrepStage {
        let Some(attempt) = prep.attempt.take() else {
            return PrepStage::Ended(Preparation::Cancelled);
        };
        let mut early_refused = prep
            .handoff
            .as_ref()
            .and_then(|h| self.render.early_refused(h.request));
        if let Some(refusal) = &early_refused
            && let Some(kept) = self.staging_kept(&skin, &refusal.reason)
        {
            prep.handoff = None;
            early_refused = None;
            skin = AttemptSkin::Specialized(kept);
        }
        prep.specialized = match &skin {
            AttemptSkin::Specialized(bundle) => Some(Arc::clone(bundle)),
            AttemptSkin::InUse => None,
        };
        prep.retry = prep
            .specialized
            .as_ref()
            .is_some_and(|b| self.pending.as_ref().is_some_and(|p| p.falls_back(b)))
            .then(|| attempt.clone());
        let play = self.play_side(&skin);
        let result = self.result_skin.chart_side();
        let (dir, [stage, back]) = prep.images.clone();
        self.chart_images.attempt(crate::chart_images::Want {
            dir,
            names: [stage, back, String::new()],
            play,
            result,
        });
        refresh_loading_gauge(&self.render, self.loading_active(), prep.loading_gauge);
        let epoch = self.adjust.as_mut().and_then(game::AdjustDriver::prepared);
        let attempt =
            AttemptContext::new(attempt, SIMPLE_SCRATCH, epoch.unwrap_or(0), self.autoplay)
                .with_difficulty(prep.difficulty)
                .with_bga_shown(self.bga_session.shown())
                .with_scratch_notes(if prep.retry.is_some() {
                    prep.scratch_notes.clone()
                } else {
                    std::mem::take(&mut prep.scratch_notes)
                });
        #[cfg(feature = "dev-tools")]
        crate::dev::loop_probe::mark("att:send", 0);
        prep.staging = Instant::now();
        let handoff = prep.handoff.take();
        if let Some(refusal) = early_refused {
            return PrepStage::Ended(Preparation::Refused(refusal));
        }
        let adopts = handoff.as_ref().map(|h| h.request);
        let pending = if prep.reuse_only {
            self.render.begin_behind_outro(attempt, skin)
        } else {
            self.render.begin_adopting(attempt, skin, adopts)
        };
        let request = pending.request();
        let stage = PrepStage::Screen(pending);
        drop(handoff);
        if !prep.reuse_only {
            self.begin_pages_ticket([Some(request), adopts]);
        }
        stage
    }

    fn take_early_refused(&self, prep: &mut AttemptPrep) -> Option<game::PreparationRefusal> {
        let refusal = prep
            .handoff
            .as_ref()
            .and_then(|h| self.render.early_refused(h.request))?;
        prep.handoff = None;
        Some(refusal)
    }

    fn staging_kept(&mut self, skin: &AttemptSkin, why: &str) -> Option<Arc<render::SkinBundle>> {
        let AttemptSkin::Specialized(bundle) = skin else {
            return None;
        };
        let pending = self.pending.as_mut()?;
        let kept = pending.staging_refused(bundle, why)?;
        if let Some(notice) = pending.take_notice() {
            self.queue_notice(notice);
        }
        Some(kept)
    }

    fn begin_pages_ticket(&mut self, requests: [Option<u64>; 2]) {
        self.pages_ticket = None;
        let status = self.render.result_status();
        if status.disabled.is_some() {
            return;
        }
        if status.released.is_some_and(|r| requests.contains(&Some(r))) {
            return;
        }
        let Some(crate::result_skin::Upload::Pages(pages)) = self.result_skin.upload() else {
            return;
        };
        if status.installed == Some(pages.id()) {
            return;
        }
        #[cfg(feature = "dev-tools")]
        if crate::dev::result_cold() {
            return;
        }
        #[cfg(feature = "dev-tools")]
        crate::dev::loop_probe::mark("res:pages_begun", 0);
        self.pages_ticket = Some(PagesTicket {
            pending: self.render.begin_result_pages(Arc::clone(&pages)),
            pages,
            answer: None,
        });
    }

    fn look_at_pages_ticket(&mut self) {
        let Some(t) = self.pages_ticket.as_mut() else {
            return;
        };
        match t.pending.poll(Duration::ZERO) {
            Some(Ok(crate::render_side::PagesAnswer::Lost)) => {
                let pages = Arc::clone(&t.pages);
                self.pages_ticket = Some(PagesTicket {
                    pending: self.render.begin_result_pages(Arc::clone(&pages)),
                    pages,
                    answer: None,
                });
            }
            Some(answer) => t.answer = Some(answer),
            None => {}
        }
    }

    fn poll_screen(
        &mut self,
        prep: &AttemptPrep,
        pending: &mut crate::render_side::PendingAttempt,
        until: Instant,
    ) -> Option<Result<crate::render_side::Answered, ScreenError>> {
        let mut adjust = self.adjust.take();
        let rig = &*self;
        let answered = pending.wait_until(Some(until), || {
            #[cfg(feature = "dev-tools")]
            crate::dev::press_due(rig.controls, crate::dev::LoadPhase::Preparing);
            serve_adjustments(adjust.as_mut(), &rig.input, rig.controls.tuning());
            if preparation_stops(
                rig.quitting(),
                rig.controls.leaving(),
                rig.input_failure(),
                rig.audio_failure(),
            ) {
                return true;
            }
            if let Some(s) = &rig.selection {
                rig.bga.step(Some((&s.coord, s.spawner)), &|| false);
            }
            false
        });
        self.adjust = adjust;
        let answered = answered?;
        if prep.specialized.is_some() {
            crate::imports::log_staged(
                prep.staging.elapsed(),
                answered.as_ref().map(|a| &a.preparation),
            );
        }
        #[cfg(feature = "dev-tools")]
        crate::dev::print_adjustments("preparing", self.adjust.as_ref());
        Some(answered)
    }

    pub(crate) fn chart_images_at_choice(&mut self, loaded: &Loaded) {
        let labels = loaded.labels();
        self.chart_images.attempt(crate::chart_images::Want {
            dir: crate::chart_images::folder(loaded.path()),
            names: [
                labels.stagefile.clone(),
                labels.backbmp.clone(),
                String::new(),
            ],
            play: self.play_chart.filter(|_| self.pending.is_none()),
            result: None,
        });
        self.bga.attempt(crate::bga::Want::of(
            loaded.path(),
            loaded.chart(),
            self.bga_session.shown(),
            loaded.restore_at(),
        ));
        let coord = self.selection.as_ref().map(|s| (&s.coord, s.spawner));
        if coord.is_some() {
            let publisher = self.render.chart_publisher();
            self.chart_images.step(coord, &|| false, Some(&publisher));
            self.bga.step(coord, &|| false);
        }
    }

    fn poll_bga(&mut self, until: Instant) -> Option<ImagesPoll> {
        let worker = self.bga.clone();
        let mut adjust = self.adjust.take();
        let out = loop {
            let stops = || {
                preparation_stops(
                    self.quitting(),
                    self.controls.leaving(),
                    self.input_failure(),
                    self.audio_failure(),
                )
            };
            let coord = self.selection.as_ref().map(|s| (&s.coord, s.spawner));
            worker.step(coord, &stops);
            if stops() {
                break Some(ImagesPoll::Stopped);
            }
            match worker.poll() {
                crate::bga::Poll::Ready(_) => break Some(ImagesPoll::Ready),
                crate::bga::Poll::Expired => break Some(ImagesPoll::Expired),
                crate::bga::Poll::Waiting => {}
            }
            #[cfg(feature = "dev-tools")]
            crate::dev::press_due(self.controls, crate::dev::LoadPhase::Preparing);
            serve_adjustments(adjust.as_mut(), &self.input, self.controls.tuning());
            let now = Instant::now();
            if now >= until {
                break None;
            }
            std::thread::park_timeout(IMAGE_SLICE.min(until - now));
        };
        self.adjust = adjust;
        out
    }

    fn poll_images(&mut self, target: Option<u64>, until: Instant) -> Option<ImagesPoll> {
        let worker = self.chart_images.clone();
        let mut adjust = self.adjust.take();
        let out = loop {
            let stops = || {
                preparation_stops(
                    self.quitting(),
                    self.controls.leaving(),
                    self.input_failure(),
                    self.audio_failure(),
                )
            };
            let coord = self.selection.as_ref().map(|s| (&s.coord, s.spawner));
            worker.step(coord, &stops, None);
            if stops() {
                break Some(ImagesPoll::Stopped);
            }
            if worker.idle() {
                match worker.publish(&self.render, target) {
                    crate::chart_images::Publish::Answered(_) => break Some(ImagesPoll::Ready),
                    crate::chart_images::Publish::Expired => break Some(ImagesPoll::Expired),
                    crate::chart_images::Publish::Waiting => {}
                }
            }
            #[cfg(feature = "dev-tools")]
            crate::dev::press_due(self.controls, crate::dev::LoadPhase::Preparing);
            serve_adjustments(adjust.as_mut(), &self.input, self.controls.tuning());
            let now = Instant::now();
            if now >= until {
                break None;
            }
            std::thread::park_timeout(IMAGE_SLICE.min(until - now));
        };
        self.adjust = adjust;
        out
    }

    fn fresh_result_report(&mut self) {
        let status = self.render.result_status();
        #[cfg(feature = "dev-tools")]
        self.result_skin.set_holders(&status.holders);
        self.result_skin.note_retained(&status.retained);
    }

    pub(crate) fn poll_preload(&mut self) {
        let Some(sel) = &self.selection else {
            return;
        };
        let may_run = sel.page.preload_may_run();
        let coord = sel.coord.clone();
        if self.result_skin.poll_preload(&coord, may_run) {
            self.fresh_result_report();
            self.result_skin.begin_preload(&coord);
        }
    }

    pub(crate) fn gate_preload(&mut self) {
        let Some(sel) = &self.selection else {
            return;
        };
        let may_run = sel.page.preload_may_run();
        self.result_skin.gate_preload(may_run);
    }

    fn result_run_disabled(&mut self) -> bool {
        let status = self.render.result_status();
        self.presenter.status(&status);
        self.presenter.disabled().is_some()
    }

    fn result_skin_suppressed(&mut self) -> bool {
        self.presenter.attempt_fallen().is_some() || self.result_run_disabled()
    }

    fn drop_prep(&mut self) -> Option<crate::imports::Settled> {
        if let Some(mut t) = self.pages_ticket.take() {
            t.pending.withdraw();
        }
        let mut prep = self.prep.take()?;
        let settled = match std::mem::replace(&mut prep.stage, PrepStage::Answered(None)) {
            PrepStage::Skin(mut job) => {
                let settled = match self.pending.take() {
                    Some(mut pending) => {
                        let settled = pending.settle(&mut job, || self.run_ends());
                        self.pending = Some(pending);
                        settled
                    }
                    None => crate::imports::Settled::Ended,
                };
                #[cfg(feature = "dev-tools")]
                Self::print_specialization_left();
                settled
            }
            PrepStage::Image(_, mut job) => {
                let mut result = std::mem::take(&mut self.result_skin);
                let settled = result.settle_image_stage(&mut job, || self.run_ends());
                self.result_skin = result;
                settled
            }
            PrepStage::Facts(_)
            | PrepStage::Reimport(..)
            | PrepStage::Screen(_)
            | PrepStage::Images(..)
            | PrepStage::Bga(_)
            | PrepStage::Ended(_)
            | PrepStage::Answered(_) => crate::imports::Settled::Ended,
        };
        Some(settled)
    }

    fn end_prep(&mut self) {
        if let Some(mut t) = self.pages_ticket.take() {
            t.pending.withdraw();
        }
        let Some(mut prep) = self.prep.take() else {
            return;
        };
        match std::mem::replace(&mut prep.stage, PrepStage::Answered(None)) {
            PrepStage::Skin(mut job) => {
                if let Some(pending) = self.pending.as_mut() {
                    let _ = pending.settle(&mut job, || true);
                }
                #[cfg(feature = "dev-tools")]
                Self::print_specialization_left();
            }
            PrepStage::Image(_, mut job) => {
                let _ = self.result_skin.settle_image_stage(&mut job, || true);
            }
            PrepStage::Reimport(..) => self.reimport.settle(|| true),
            PrepStage::Facts(_)
            | PrepStage::Screen(_)
            | PrepStage::Images(..)
            | PrepStage::Bga(_)
            | PrepStage::Ended(_)
            | PrepStage::Answered(_) => {}
        }
    }

    pub(crate) fn run_ends(&self) -> bool {
        run_ends(self.controls, &self.input, &self.failures)
    }

    fn settle_system_sounds(&mut self) -> Result<crate::system_sounds::Settled, AudioWaitError> {
        let Some(sounds) = self.system_sounds.as_mut() else {
            return Ok(crate::system_sounds::Settled::Ready);
        };
        let mut adjust = self.adjust.take();
        let (controls, input, failures) = (self.controls, &self.input, &self.failures);
        let (render, selection) = (&self.render, &self.selection);
        let mut looks = 0_u32;
        let quit = || {
            looks = looks.saturating_add(1);
            if looks == 2 {
                println!("system sounds: waiting for the pick before READY");
                if let Some(sel) = selection {
                    crate::selection::show_stage(
                        render,
                        sel.loading.as_ref(),
                        crate::loading_text::Stage::SystemSounds,
                    );
                }
            }
            #[cfg(feature = "dev-tools")]
            crate::dev::press_due(controls, crate::dev::LoadPhase::Preparing);
            serve_adjustments(adjust.as_mut(), input, controls.tuning());
            controls.leaving()
        };
        let ends = || run_ends(controls, input, failures);
        let settled = sounds.settle_before_recording(&mut self.audio.control, quit, ends);
        self.adjust = adjust;
        settled
    }

    pub(crate) fn poll_system_sounds(&mut self) {
        #[cfg(test)]
        if self.in_play {
            self.system_polls_in_play += 1;
        }
        if let Some(sounds) = self.system_sounds.as_mut() {
            sounds.poll(&mut self.audio.control);
        }
    }

    pub(crate) fn receive_system_sounds(&mut self) -> Vec<String> {
        self.poll_system_sounds();
        take_notices(&self.system_notices)
    }

    fn land_result(&mut self) -> bool {
        let status = self.render.result_status();
        #[cfg(feature = "dev-tools")]
        self.result_skin.set_holders(&status.holders);
        self.result_skin.set_retained(&status.retained);
        let ready = self.result_skin.poll();
        if self.presenter.current() {
            if self.presenter.status(&status) || ready {
                let chart = match self.result_skin.shown() {
                    Some(crate::result_skin::Published::Skin(b, _, _)) => {
                        self.result_skin.chart_for(b)
                    }
                    _ => None,
                };
                self.presenter
                    .land(&mut self.render, self.result_skin.shown(), chart);
            }
            self.present_overlay();
        }
        ready
    }

    pub(crate) fn present_view(&mut self, report: &PlayReport, screen: &ResultScreen) {
        let (Some(chart), Some(page)) = (
            self.result_chart,
            self.end_page.as_ref().map(|base| {
                end_screen::with_settings(base, self.controls.tuning().get(), self.speed_line())
            }),
        ) else {
            return;
        };
        if !self.result_skin.has_skin() {
            return;
        }
        if !self.presenter.current() {
            self.presenter.begin(&mut self.render);
            self.result_leaving = false;
            self.result_offset = Some((self.controls.tuning().get().input_offset_us, false));
        }
        self.presenter.want(crate::result_present::Snapshot {
            view: crate::result_present::view_of(screen, chart),
            labels: self.result_labels.clone().unwrap_or_default(),
            lines: crate::result_present::view_lines(report, screen),
            page,
        });
        self.result_facts = Some(crate::result_present::OverlayFacts::of(
            report,
            screen,
            self.autoplay,
        ));
        self.land_result();
    }

    fn present_overlay(&mut self) {
        let Some(facts) = &self.result_facts else {
            return;
        };
        let now = self.controls.tuning().get().input_offset_us;
        let used = match &mut self.result_offset {
            Some((seen, used)) => {
                *used |= *seen != now;
                *seen = now;
                *used
            }
            None => false,
        };
        let failure = self
            .input_failure()
            .map(|e| format!("INPUT: {e}"))
            .or_else(|| self.audio_failure().map(|e| format!("AUDIO: {e}")));
        let lines = facts.lines(used.then_some(now), failure);
        self.presenter.lines(&mut self.render, lines);
    }

    pub(crate) fn leave_result(&mut self) {
        self.end_result_sounds();
        self.end_result();
    }

    fn end_result_sounds(&mut self) {
        if self.result_entry.take().is_none() {
            return;
        }
        if let Some(sounds) = self.system_sounds.as_mut() {
            // Source: SF-015
            sounds.result_left(&mut self.audio.control);
        }
    }

    fn start_result_sound(&mut self) {
        let acknowledged = self.render.result_acknowledged();
        let Some(entry) = self
            .result_entry
            .as_mut()
            .filter(|e| e.number == acknowledged)
        else {
            return;
        };
        let opens = !std::mem::replace(&mut entry.shown, true);
        let due = std::mem::replace(&mut entry.due, false);
        let cleared = entry.cleared;
        if opens {
            self.open_end_screen();
        }
        if !due {
            return;
        }
        if self.result_outro.is_some() {
            return;
        }
        #[cfg(test)]
        self.result_started
            .store(true, std::sync::atomic::Ordering::SeqCst);
        if let Some(sounds) = self.system_sounds.as_mut() {
            // Source: SF-015
            sounds.result_shown(&mut self.audio.control, cleared);
        }
    }

    pub(crate) fn view_shown(&self) -> bool {
        self.result_entry.as_ref().is_none_or(|e| e.shown)
    }

    fn result_gated(&self) -> bool {
        self.presenter.current()
            && self.presenter.disabled().is_none()
            && self.presenter.attempt_fallen().is_none()
            && !self.result_skin.attempt_built_in()
    }

    fn open_end_screen(&mut self) {
        let tuning = self.controls.tuning();
        tuning.open_end_screen();
        #[cfg(feature = "dev-tools")]
        for a in self.adjust_on_end.drain(..) {
            tuning.adjust(a);
        }
    }

    fn end_result(&mut self) {
        let _ = self.controls.tuning().close_end_screen();
        #[cfg(feature = "dev-tools")]
        if self.presenter.current() {
            crate::dev::print_result_work("left");
        }
        #[cfg(feature = "dev-tools")]
        if let Some(at) = self.result_outro {
            println!(
                "dev: result left {} us after its outro began",
                self.clock.now().0 - at.0
            );
        }
        self.presenter.end(&mut self.render);
        self.result_facts = None;
        self.result_offset = None;
        self.result_leaving = false;
        self.result_outro = None;
    }

    fn answered_request(&self) -> Option<u64> {
        match self.prep.as_ref().map(|p| &p.stage) {
            Some(PrepStage::Answered(r)) => *r,
            _ => None,
        }
    }

    pub(crate) fn result_step(&mut self) {
        self.result_withdrawn = false;
        let status = self.render.result_status();
        if status.disabled.is_some() {
            self.pages_ticket = None;
            return;
        }
        let Some(upload) = self.result_skin.upload() else {
            self.pages_ticket = None;
            return;
        };
        if let Some(t) = self.pages_ticket.take() {
            #[cfg(feature = "dev-tools")]
            if let Some((_, step)) = &mut self.probe_ready {
                *step = "uploaded";
            }
            self.wait_pages(t);
            return;
        }
        if let Some(request) = self.answered_request()
            && status.released == Some(request)
        {
            let why = "play's admission released it";
            println!("skin: result: built-in for this attempt: {why}");
            self.presenter.attempt_fallback(why.to_owned());
            return;
        }
        self.upload_result(upload, &status);
    }

    fn wait_pages(&mut self, mut t: PagesTicket) {
        use crate::render_side::PagesAnswer;
        loop {
            let answer = match t.answer.take() {
                Some(a) => a,
                None => {
                    if preparation_stops(
                        self.quitting(),
                        self.controls.leaving(),
                        self.input_failure(),
                        self.audio_failure(),
                    ) {
                        if !t.pending.withdraw() {
                            self.result_withdrawn = true;
                            #[cfg(feature = "dev-tools")]
                            println!("dev: result upload withdrawn");
                        }
                        return;
                    }
                    match t.pending.poll(crate::render_side::SELECT_SLICE) {
                        None if t.pending.settled() => Ok(PagesAnswer::Cancelled),
                        None => continue,
                        Some(a) => a,
                    }
                }
            };
            let why = match answer {
                Ok(PagesAnswer::Ready) => {
                    #[cfg(feature = "dev-tools")]
                    crate::dev::loop_probe::mark("res:pages_ready", 0);
                    return;
                }
                Ok(PagesAnswer::Cancelled) => "the upload was withdrawn".to_owned(),
                Ok(PagesAnswer::Refused(why)) => why,
                Ok(PagesAnswer::Lost) => "the screen was lost".to_owned(),
                Err(e) => Chain(&e).to_string(),
            };
            println!("skin: result: built-in for this attempt: {why}");
            self.presenter.attempt_fallback(why);
            return;
        }
    }

    fn upload_result(
        &mut self,
        upload: crate::result_skin::Upload,
        status: &crate::result_present::ResultReport,
    ) {
        #[cfg(feature = "dev-tools")]
        let installed = status.installed == Some(upload.atlas()) && !crate::dev::result_cold();
        #[cfg(feature = "dev-tools")]
        crate::dev::loop_probe::mark(
            "res:installed",
            i64::from(installed) | (i64::from(status.installed.is_some()) << 1),
        );
        #[cfg(not(feature = "dev-tools"))]
        let installed = status.installed == Some(upload.atlas());
        #[cfg(feature = "dev-tools")]
        if let Some((_, step)) = &mut self.probe_ready {
            *step = if installed { "reused" } else { "uploaded" };
        }
        if installed {
            return;
        }
        #[cfg(not(feature = "dev-tools"))]
        let cold = false;
        #[cfg(feature = "dev-tools")]
        let cold = crate::dev::result_cold();
        if matches!(upload, crate::result_skin::Upload::Pages(_)) && !cold {
            let why = "its pages were not uploaded for the attempt";
            println!("skin: result: built-in for this attempt: {why}");
            self.presenter.attempt_fallback(why.to_owned());
            return;
        }
        #[cfg(feature = "dev-tools")]
        crate::dev::loop_probe::mark("res:select_sent", 0);
        let mut pending = self.render.upload_result(upload);
        loop {
            if preparation_stops(
                self.quitting(),
                self.controls.leaving(),
                self.input_failure(),
                self.audio_failure(),
            ) {
                drop(pending);
                self.result_withdrawn = true;
                #[cfg(feature = "dev-tools")]
                println!("dev: result upload withdrawn");
                return;
            }
            let why = match pending.poll(crate::render_side::SELECT_SLICE) {
                None => continue,
                Some(Ok(Preparation::Ready)) => {
                    #[cfg(feature = "dev-tools")]
                    crate::dev::loop_probe::mark("res:select_ready", 0);
                    let _ = self.result_skin.upload_answered(true);
                    return;
                }
                Some(Ok(Preparation::Refused(why))) => why.to_string(),
                Some(Ok(Preparation::Cancelled | Preparation::Missed)) => {
                    "the upload was withdrawn".to_owned()
                }
                Some(Err(e)) => Chain(&e).to_string(),
            };
            if let Some(kept) = self.result_skin.upload_answered(false) {
                self.queue_notice(crate::reimport::kept(skin_model::ScreenKind::Result, &why));
                return self.upload_result(kept, status);
            }
            println!("skin: result: built-in for this attempt: {why}");
            self.presenter.attempt_fallback(why);
            return;
        }
    }

    fn settle_result(&mut self) {
        let mut result = std::mem::take(&mut self.result_skin);
        let rig = &*self;
        #[cfg(feature = "dev-tools")]
        let ended: std::cell::Cell<Option<std::time::Instant>> = std::cell::Cell::new(None);
        result.settle(|| {
            let ends = rig.run_ends();
            #[cfg(feature = "dev-tools")]
            if ends && ended.get().is_none() {
                ended.set(Some(std::time::Instant::now()));
            }
            ends
        });
        self.result_skin = result;
        #[cfg(feature = "dev-tools")]
        if let Some(at) = ended.get() {
            println!(
                "dev: result skin settled {} ms after the run's end",
                at.elapsed().as_millis()
            );
        }
        #[cfg(feature = "dev-tools")]
        println!(
            "dev: result skin jobs: live {} joined {} of {}",
            skin_beatoraja::vm_hooks::live(),
            crate::imports::jobs_joined(),
            crate::imports::jobs_started()
        );
    }

    fn begin_skin(
        &mut self,
        loaded: &Loaded,
        handoff: &mut Option<early::Handoff>,
        reuse_only: bool,
    ) -> Result<SkinStep, Preparation> {
        let Some(mut pending) = self.pending.take() else {
            return Ok(SkinStep::Ready(AttemptSkin::InUse));
        };
        let mut reimport = std::mem::take(&mut self.reimport);
        reimport.settle_pend(|| self.run_ends());
        self.reimport = reimport;
        let facts = crate::imports::facts::attempt_facts(loaded, self.autoplay);
        let session = crate::imports::SkinSession::of(self.bga_session);
        if reuse_only && pending.kept_for(&facts, session).is_none() {
            self.pending = Some(pending);
            return Err(Preparation::Missed);
        }
        let (taken, early) = self.take_early();
        *handoff = early;
        if let Some((s, ran)) = taken
            && let Some(took) = ran
        {
            pending.adopt(s, took);
        }
        let rig = &*self;
        let wait = || {
            println!("skin: play: building for the chart");
            match rig.selection.as_ref() {
                Some(sel) if sel.loading.is_some() => crate::selection::show_stage(
                    &rig.render,
                    sel.loading.as_ref(),
                    crate::loading_text::Stage::Skin,
                ),
                Some(sel) => {
                    let mut page = sel.screen.page("");
                    if let Some(notice) = page
                        .lines
                        .iter_mut()
                        .find(|l| l.style == crate::menu_screen::LineStyle::Notice)
                    {
                        crate::ui_text::Label::SkinPreparing
                            .text()
                            .clone_into(&mut notice.text);
                    }
                    rig.render.send(RenderMsg::Menu(Box::new(page)));
                }
                None => rig.render.send(RenderMsg::Menu(Box::new(
                    crate::loading_text::skin_wait_page(),
                ))),
            }
            #[cfg(feature = "dev-tools")]
            crate::dev::specialization_began();
        };
        let begun = pending.begin(facts, session, wait);
        let notice = pending.take_notice();
        self.pending = Some(pending);
        if let Some(notice) = notice {
            self.queue_notice(notice);
        }
        match begun {
            crate::imports::Begun::Ready(skin, how) => {
                self.skin_ended(skin, &how).map(SkinStep::Ready)
            }
            crate::imports::Begun::Running(job) => Ok(SkinStep::Running(job)),
        }
    }

    fn poll_skin(
        &mut self,
        job: &mut crate::imports::Specializing,
        until: Instant,
    ) -> Option<Result<AttemptSkin, Preparation>> {
        let mut adjust = self.adjust.take();
        let rig = &*self;
        let quit = || {
            #[cfg(feature = "dev-tools")]
            crate::dev::press_due(rig.controls, crate::dev::LoadPhase::Preparing);
            serve_adjustments(adjust.as_mut(), &rig.input, rig.controls.tuning());
            rig.controls.leaving()
        };
        let end_run = || rig.run_ends();
        let ran = job.wait_until(Some(until), quit, end_run);
        self.adjust = adjust;
        let ran = ran?;
        let mut pending = self.pending.take()?;
        let skin = pending.finish(job, ran);
        let notice = pending.take_notice();
        self.pending = Some(pending);
        if let Some(notice) = notice {
            self.queue_notice(notice);
        }
        Some(self.skin_ended(skin, &crate::imports::Specialized::Ran))
    }

    #[cfg(all(test, feature = "dev-tools"))]
    pub(crate) fn prepare_attempt(&mut self, loaded: &Loaded) -> Result<Preparation, ScreenError> {
        use game::Rig as _;
        let mut handle = self.begin_preparation(loaded, loaded.prep_key());
        let ended = loop {
            let until = Instant::now() + std::time::Duration::from_millis(10);
            if let game::PrepPoll::Done(ended) = self.poll_preparation(&mut handle, until)? {
                break ended;
            }
        };
        if ended != Preparation::Ready {
            return Ok(ended);
        }
        match self.ready_attempt(1, &handle)? {
            game::Readiness::Ready => Ok(Preparation::Ready),
            game::Readiness::Stale(stale) => Err(stale.lost),
        }
    }

    fn skin_ended(
        &self,
        skin: crate::imports::ForAttempt,
        how: &crate::imports::Specialized,
    ) -> Result<AttemptSkin, Preparation> {
        #[cfg(feature = "dev-tools")]
        println!("dev: specialization wait left");
        skin.report(how);
        #[cfg(feature = "dev-tools")]
        Self::print_specialization_ended();
        match skin {
            crate::imports::ForAttempt::Ready(bundle) => Ok(AttemptSkin::Specialized(bundle)),
            crate::imports::ForAttempt::Cancelled => Err(Preparation::Cancelled),
            crate::imports::ForAttempt::Refused(reason) => {
                Err(Preparation::Refused(game::PreparationRefusal {
                    location: None,
                    reason,
                }))
            }
        }
    }

    #[cfg(feature = "dev-tools")]
    fn print_specialization_left() {
        println!("dev: specialization wait left");
        Self::print_specialization_ended();
    }

    #[cfg(feature = "dev-tools")]
    fn print_specialization_ended() {
        println!(
            "dev: specialization ended: live {} joined {} of {}",
            skin_beatoraja::vm_hooks::live(),
            crate::imports::jobs_joined(),
            crate::imports::jobs_started()
        );
    }

    #[cfg(feature = "dev-tools")]
    fn print_lua(when: &str) {
        use skin_beatoraja::vm_hooks;
        println!(
            "dev: lua at {when}: live {} jobs {} passes {} steps {} frames {} collections {}",
            vm_hooks::live(),
            crate::imports::jobs_started(),
            vm_hooks::passes(),
            vm_hooks::steps(),
            crate::screens::runtime_frames(),
            crate::screens::collections()
        );
    }

    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    pub(crate) fn serve_adjustments(&mut self) {
        serve_adjustments(self.adjust.as_mut(), &self.input, self.controls.tuning());
    }

    fn print_adjustments(&self) {
        let Some(driver) = &self.adjust else {
            return;
        };
        let s = driver.snapshot();
        let h = s
            .hispeed
            .map(|h| {
                let (n, d) = (u128::from(h.num()), u128::from(h.den()));
                (200 * n + d) / (2 * d)
            })
            .map_or_else(|| "-".to_owned(), |x| format!("{}.{:02}", x / 100, x % 100));
        let o = s.options;
        let c = o.covers();
        let cover = |c: game::Cover| {
            if c.on {
                c.amount.to_string()
            } else {
                "off".to_owned()
            }
        };
        println!(
            "adjust: hi-speed {h} {} target {} sudden {} lift {} hidden {} out-of-order {}",
            match o.hispeed().mode {
                game::SpeedMode::Floating => "floating",
                game::SpeedMode::Classic => "classic",
            },
            o.hispeed().green_target,
            cover(c.sudden),
            cover(c.lift),
            cover(c.hidden),
            driver.diagnostics().out_of_order,
        );
    }

    pub(crate) fn next_window_scene(&self) {
        self.controls.next_scene();
    }

    pub(crate) fn enter_scene(&mut self) {
        self.next_window_scene();
        self.controls.enter_pad(input::PadMeaning::None);
        if let Some((driver, mut pump)) = self.adjustments() {
            let _ = driver.scene_changed(&mut pump);
        }
    }

    pub(crate) fn enter_attempt(&mut self) {
        self.next_window_scene();
        self.controls.enter_pad(input::PadMeaning::Leave);
        if let Some((driver, mut pump)) = self.adjustments() {
            let _ = driver.enter_attempt(None, &mut pump);
        }
    }

    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    fn adjustments_failure(&self) -> Option<InputWaitError> {
        self.adjust.as_ref().and_then(game::AdjustDriver::failure)
    }

    pub(crate) fn adjustments(&mut self) -> Option<(&mut game::AdjustDriver, PlayerPump<'_>)> {
        if self.adjustments_failure().is_some() {
            return None;
        }
        let pump = PlayerPump {
            input: &self.input,
            tuning: self.controls.tuning(),
            look: None,
            since: None,
        };
        self.adjust.as_mut().map(|d| (d, pump))
    }

    pub(crate) fn adjustments_watched(
        &mut self,
    ) -> Option<(&mut game::AdjustDriver, PlayerPump<'_>)> {
        let controls = self.controls;
        self.adjustments().map(|(driver, mut pump)| {
            pump.look = Some(controls);
            (driver, pump)
        })
    }

    pub(crate) fn page_at_end(&mut self) -> Result<(), game::coord::LoadFailure> {
        self.selection
            .as_mut()
            .and_then(|sel| {
                sel.page
                    .leave(Some(&mut sel.shelf), &mut || {
                        Some(crate::page_jobs::Terminal)
                    })
                    .failure()
            })
            .map_or(Ok(()), Err)
    }

    pub fn shut_down(mut self) -> Shutdown {
        self.song_preview.leave(&mut self.audio.control);
        #[cfg(feature = "dev-tools")]
        {
            self.finish_result(crate::dev::scenario::Leaving::Ended);
            self.finish_selection(crate::dev::scenario::Leaving::Ended);
        }
        let page = self.page_at_end();
        self.end_prep();
        self.end_early();
        self.reimport.settle(|| true);
        self.chart_images.end();
        self.bga.end();
        self.song_preview.close(&mut self.audio.control);
        if let Some(mut sounds) = self.system_sounds.take() {
            sounds.close(&mut self.audio.control);
        }
        self.persist();
        let rendered = self.render.exit();
        self.audio.exit();
        Shutdown { rendered, page }
    }

    pub(crate) fn persist(&mut self) {
        if let Some(driver) = &self.adjust {
            self.files.set_options(driver.options());
        }
        self.files
            .write(self.controls.tuning().get(), self.queue.periods());
    }

    fn judge_queue(&mut self) {
        let steady = self
            .audio
            .control
            .counters()
            .steady_underruns(self.generation);
        self.queue.play_ended(steady);
        let next = end_screen::next_queue(self.queue.periods(), self.queue_most);
        let line = QueueLine {
            played: self.queued_now,
            steady_underruns: steady,
            next,
        };
        println!(
            "audio: queued {} periods, {steady} underruns after READY{}",
            self.queued_now
                .map_or_else(|| "an unknown number of".to_owned(), |q| q.to_string()),
            if self.queued_now == Some(next) {
                String::new()
            } else {
                format!("; the next play queues {next}")
            }
        );
        self.queue_line = Some(line);
    }

    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    pub(crate) fn sync(&mut self) {
        let tuned = self.seen.take_new(self.controls.tuning());
        if tuned.is_some() {
            for channel in Channel::ALL {
                let _ = self
                    .audio
                    .control
                    .set_volume(channel, self.controls.tuning().volume(channel));
            }
        }
        let speed = self.speed_line();
        if tuned.is_some() || speed != self.shown_speed {
            self.shown_speed = speed;
            self.send_end(tuned.unwrap_or_else(|| self.controls.tuning().get()));
        }
    }

    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    pub(crate) fn speed_line(&self) -> end_screen::SpeedLine {
        let Some(driver) = &self.adjust else {
            return end_screen::SpeedLine::default();
        };
        let s = driver.snapshot();
        let h = s.options.hispeed();
        let reference = driver.tempo().and_then(|t| {
            let (k, d) = t.speed().ratio();
            let speed = game::Ratio::new(u64::from(k), u64::from(d))?;
            let bpm = t.references().ok()?.get(h.reference);
            bpm.times(speed).ok()
        });
        end_screen::SpeedLine::of(&s, reference)
    }

    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    fn send_end(&self, t: Tuning) {
        if let Some(base) = &self.end_page {
            self.render
                .show_end(end_screen::with_settings(base, t, self.speed_line()));
        }
    }

    fn write_measure(&mut self, report: &PlayReport) {
        let Some(mut fig) = self.figures.take() else {
            eprintln!("measure: no figures for play {}", report.attempt);
            return;
        };
        fig.steps_dropped = std::mem::take(&mut self.steps_dropped);
        println!("{}", limits_line(&fig));
        let Some(Ok(saved)) = &report.saved else {
            return;
        };
        let path = measure_path(&saved.path);
        let ms = |d: Option<Duration>| d.map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX));
        let text = to_toml(&fig, (ms(self.times.first), ms(self.times.retry)));
        #[cfg(feature = "dev-tools")]
        let text = crate::dev::with_load_stages(text);
        match game::write_atomic(&path, text.as_bytes()) {
            Ok(()) => println!("measure: {}", path.display()),
            Err(e) => eprintln!("measure: {}: {e}", path.display()),
        }
        #[cfg(feature = "dev-tools")]
        if let Some(plays) = &self.measured_plays
            && let Ok(mut plays) = plays.lock()
        {
            plays.push((saved.path.clone(), fig));
        }
        #[cfg(not(feature = "dev-tools"))]
        let _: Figures = fig;
    }

    fn print_restored(&mut self) {
        let Some(at) = self.restore_at.take() else {
            return;
        };
        let ms = |t: TimeUs| t.0 / 1_000;
        match self.audio.control.counters().restored(self.generation) {
            Some(Restored::First) => println!("audio: restored at {} ms (first)", ms(at)),
            Some(Restored::Fallback) => println!(
                "audio: restored at {} ms (fallback)",
                ms(TimeUs(at.0.saturating_add(game::RESTORE_RETRY.0)))
            ),
            Some(Restored::Refused(why)) => {
                println!("audio: not restored ({why:?}); the background music was silent");
            }
            None => println!("audio: the restore was not taken"),
        }
    }

    fn print(&self, report: &PlayReport) {
        let result = report.result.as_ref();
        let counts = result
            .and_then(|r| r.evaluation.as_ref().ok())
            .map(|e| e.tally.counts);
        match counts {
            Some(c) => println!(
                "play {}: {:?}; perfect {} great {} good {} bad {} poor {}; re-evaluation matches live: {}",
                report.attempt,
                report.end,
                c.perfect,
                c.great,
                c.good,
                c.bad,
                c.poor,
                result.is_some_and(|r| r.matches_live)
            ),
            None => println!(
                "play {}: {:?}; nothing recorded",
                report.attempt, report.end
            ),
        }
        if let Some(c) = &report.closing {
            println!("{}", closing_line(c));
        }
        match &report.saved {
            Some(Ok(r)) => println!("saved: {}", r.path.display()),
            Some(Err(e)) => eprintln!("not saved: {}", Chain(e)),
            None if self.autoplay => println!("autoplay: not saved"),
            None => {}
        }
        let ms = |d: Duration| format!("{} ms", d.as_millis());
        println!(
            "load: first {}, retry {}",
            self.times.first.map_or_else(|| "-".to_owned(), ms),
            self.times.retry.map_or_else(|| "-".to_owned(), ms)
        );
    }
}

pub(crate) fn closing_line(c: &game::ClosingReport) -> String {
    let end = match c.end {
        game::ClosingEnd::RanOut => "ran out".to_owned(),
        game::ClosingEnd::Retry => "retried".to_owned(),
        game::ClosingEnd::Cut(cause) => format!("cut by {cause:?}"),
    };
    format!(
        "closing: from {} us, {} us, {end}",
        c.started_at.0,
        c.ended_at.0.saturating_sub(c.started_at.0)
    )
}

pub(crate) fn commit_ready(
    render: &RenderLink,
    loading: bool,
    declared: &mut Declared,
) -> Result<(), ScreenError> {
    *declared = Declared::default();
    if loading {
        render.loading().report(LoadInput::Ready, None);
    }
    *declared = render.commit_attempt()?;
    Ok(())
}

pub(crate) fn ready_score(
    loaded: &Loaded,
    attempt: &game::Attempt,
) -> Option<skin_model::LoadingScore> {
    if !(matches!(attempt.kind, game::AttemptKind::Full { .. })
        && !attempt.score.seeded
        && attempt.score.best_known
        && !attempt.replay)
    {
        return None;
    }
    let ln_mode = loaded.ln_mode();
    let targets = loaded
        .chart()
        .lanes
        .iter()
        .flatten()
        .fold(0_u32, |n, note| {
            n.saturating_add(ln_mode.judgments(&note.kind))
        });
    Some(skin_model::LoadingScore {
        best: attempt.score.best,
        target: attempt.score.target,
        targets,
    })
}

pub(crate) fn refresh_loading_gauge(
    render: &RenderLink,
    loading: bool,
    gauge: Option<skin_model::LoadingGauge>,
) {
    if loading {
        render.loading().report(LoadInput::Gauge(gauge), None);
    }
}

pub(crate) fn loading_gauge(
    preset: &rules::RulePreset,
    gauge: usize,
) -> Option<skin_model::LoadingGauge> {
    let policy = game::DefaultPolicy {
        displayed: gauge,
        on_failure: game::FailureAction::default(),
        floor: game::GaugeShiftFloor::default(),
    };
    shown_gauge(preset, game::resolve_displayed(&policy, preset).0)
}

fn plan_restore(
    restorer: &game::Restorer,
    counters: &game::AudioCounters,
    origin: TimeUs,
    at: TimeUs,
) -> Result<Box<game::Restore>, RestoreError> {
    restorer.plan(counters.frame_line(origin), at)
}

pub(crate) fn since(from: TimeUs, to: TimeUs) -> Duration {
    Duration::from_micros(u64::try_from(to.0 - from.0).unwrap_or(0))
}

#[cfg(feature = "dev-tools")]
#[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
pub(crate) fn until_fired<C: Copy>(
    until: &mut Option<(TimeUs, C)>,
    origin: Option<TimeUs>,
    now: TimeUs,
) -> Option<C> {
    let (Some(origin), Some((at, command))) = (origin, *until) else {
        return None;
    };
    if !until_due(origin, at, now) {
        return None;
    }
    *until = None;
    Some(command)
}

/// `until`'s command once due at `now` and, when `after_fault`, the
/// development fault `fired`: taken.
#[cfg(feature = "dev-tools")]
#[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
pub(crate) fn until_released<C: Copy>(
    until: &mut Option<(TimeUs, C)>,
    after_fault: bool,
    fired: bool,
    origin: Option<TimeUs>,
    now: TimeUs,
) -> Option<C> {
    if after_fault && !fired {
        return None;
    }
    until_fired(until, origin, now)
}

#[cfg(feature = "dev-tools")]
#[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
pub(crate) const fn until_due(origin: TimeUs, at: TimeUs, now: TimeUs) -> bool {
    now.0 - origin.0 >= at.0
}

impl PlayerRig<'_> {
    fn retire_unstarted(&mut self) {
        if let Some(request) = self.committed.take() {
            self.render.abandon_attempt(request);
        }
    }

    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    fn wait_parked(&mut self, park: Duration) {
        thread::park_timeout(park);
        self.serve_adjustments();
        #[cfg(feature = "dev-tools")]
        if let Some(sc) = &mut self.scenario
            && let Some(command) = until_released(
                &mut sc.until,
                sc.after_fault,
                crate::dev::scenario::FAULT_FIRED.load(std::sync::atomic::Ordering::Acquire),
                self.origin,
                self.clock.now(),
            )
        {
            let at = TimeUs(self.clock.now().0 - self.origin.map_or(0, |o| o.0));
            crate::dev::loop_probe::mark("until:sent", at.0);
            sc.sent = Some((command, at));
            self.controls.command(command.command());
        }
        #[cfg(feature = "dev-tools")]
        if let Some(origin) = self.origin
            && !self.adjust_in_play.is_empty()
            && until_due(origin, self.adjust_at, self.clock.now())
        {
            for a in self.adjust_in_play.drain(..) {
                self.controls.tuning().adjust(a);
            }
        }
        #[cfg(feature = "dev-tools")]
        if let Some(origin) = self.origin
            && self.autoplay
            && !self.speed_in_play.is_empty()
            && until_due(origin, self.adjust_at, self.clock.now())
        {
            for code in self.speed_in_play.drain(..) {
                let key = u8::from(code != game::SPEED_KEYS[0]);
                self.controls
                    .window_key(key, input::WindowKeyEvent::Press, false);
                self.controls
                    .window_key(key, input::WindowKeyEvent::Release, false);
            }
        }
        self.sync();
    }

    fn loading_park_slice(&self, until: Option<TimeUs>) -> Duration {
        game::wait_slice(until, self.clock.now(), IDLE_PARK)
    }

    pub(crate) fn loading_park(&mut self, until: Option<TimeUs>) {
        let park = self.loading_park_slice(until);
        self.wait_parked(park);
    }
}

impl Rig for PlayerRig<'_> {
    type Reader = SourceReader;
    type ScreenError = ScreenError;
    type ResultPrep = ();

    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    fn now(&self) -> TimeUs {
        let now = self.clock.now();
        #[cfg(test)]
        self.opening_gates.read_clock(now);
        now
    }

    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    fn wait(&mut self) {
        self.wait_parked(if self.in_play { PARK } else { IDLE_PARK });
    }

    fn idle_wait(&mut self, deadline: TimeUs) {
        self.start_result_sound();
        let left = deadline.0 - self.clock.now().0;
        if left > 0 {
            #[cfg(test)]
            self.park_probe
                .store(true, std::sync::atomic::Ordering::SeqCst);
            thread::park_timeout(Duration::from_micros(left.unsigned_abs()));
        }
        self.start_result_sound();
        while !self.land_result() && self.result_skin.landing() && !self.controls.quitting() {
            #[cfg(test)]
            self.relooked
                .store(true, std::sync::atomic::Ordering::SeqCst);
            let left = deadline.0 - self.clock.now().0;
            if left <= 0 {
                break;
            }
            thread::park_timeout(Duration::from_micros(left.unsigned_abs()).min(LAYOUT_RELOOK));
            self.start_result_sound();
        }
        if self.controls.quitting() && self.result_skin.has_job() {
            self.result_skin.settle(|| true);
        }
        self.start_result_sound();
        self.serve_adjustments();
        self.sync();
        self.present_overlay();
        #[cfg(feature = "dev-tools")]
        if self.end_page.is_some() {
            self.poll_result_script();
        }
    }

    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    fn take(&mut self) -> Option<Command> {
        let c = self.controls.take();
        if c == Some(Command::Retry) {
            self.pending_retry = self.controls.retry_at();
        }
        c
    }

    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    fn take_received(&mut self, until: TimeUs) -> Option<(Command, TimeUs)> {
        let (c, at) = self.controls.take_received(until)?;
        if c == Command::Retry {
            self.pending_retry = self.controls.retry_at();
        }
        Some((c, at))
    }

    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    fn declared_close(&self) -> Option<TimeUs> {
        self.declared.close
    }

    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    fn declared_ending(&self) -> game::PlayEnding {
        self.declared.ending
    }

    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    fn take_closing(&mut self) -> Option<Command> {
        let c = self.controls.take_closing();
        if c == Some(Command::Retry) {
            self.pending_retry = self.controls.retry_at();
        }
        c
    }

    fn take_menu(&mut self) -> Option<MenuCommand> {
        let takeover = self.result_input.takeover();
        while let Some((c, at)) = self.controls.take_received(TimeUs(i64::MAX)) {
            if takeover.is_some_and(|t| at.0 <= t.0) {
                continue;
            }
            match c {
                Command::Retry => {
                    if let Some(at) = self.controls.retry_at() {
                        self.result_retries.offer(at);
                    }
                    return Some(MenuCommand::Retry);
                }
                Command::Quit => return Some(MenuCommand::Back),
                Command::Suspend => {}
            }
        }
        let c = self.result_input.take();
        if c == Some(MenuCommand::Retry) {
            self.result_retries.offer(self.clock.now());
        }
        c
    }

    fn withdraw_result(&mut self, by: Option<MenuCommand>) {
        let first = self.result_retries.first.take();
        if by == Some(MenuCommand::Retry)
            && let Some(at) = first
        {
            self.pending_retry = Some(at);
        }
        self.render.release_result_hold();
        self.settle_result();
        #[cfg(feature = "dev-tools")]
        println!("dev: result skin settled: withdrawn");
    }

    fn accept_leaving(&mut self, cmd: MenuCommand) {
        if cmd == MenuCommand::Retry
            && let Some(at) = self.result_retries.last
        {
            self.pending_retry = Some(at);
        }
        self.settle_result();
        #[cfg(feature = "dev-tools")]
        println!("dev: result skin settled: accepted");
    }

    fn result_timing(&self) -> Option<game::ResultTiming> {
        if !self.view_shown() {
            return None;
        }
        self.presenter.timing(&self.render).map(flow_timing)
    }

    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    fn result_view_shown(&self) -> bool {
        self.view_shown()
    }

    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    fn result_sound_due(&self) -> bool {
        self.result_entry.as_ref().is_some_and(|e| e.due)
    }

    fn result_origin(&self) -> Option<TimeUs> {
        self.presenter.origin(&self.render)
    }

    fn begin_outro(&mut self, at: TimeUs, gate: Option<TimeUs>) -> game::Outro {
        let shown = self.view_shown();
        let gate = gate.filter(|_| shown);
        let Some((pinned, timing)) = self.presenter.pin(&mut self.render, at, gate) else {
            return game::Outro::Gated;
        };
        let timing = timing.filter(|_| shown);
        self.result_outro = Some(at);
        #[cfg(feature = "dev-tools")]
        println!("dev: result outro began, view {pinned:?} pinned");
        #[cfg(feature = "dev-tools")]
        crate::dev::transitions::game_mark(
            "outro-end",
            TimeUs(at.0.saturating_add(timing.map_or(0, |t| t.outro.0))),
            self.attempt.map_or(-1, |o| o.0),
        );
        #[cfg(not(feature = "dev-tools"))]
        let _ = pinned;
        if let Some(sounds) = self.system_sounds.as_mut() {
            // Source: SF-015
            sounds.result_fading(&mut self.audio.control, timing.is_some());
        }
        game::Outro::Begun(timing.map(flow_timing))
    }

    fn serve_leaving(&mut self, _cmd: MenuCommand) {
        self.result_leaving = true;
    }

    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    fn quitting(&self) -> bool {
        #[cfg(feature = "dev-tools")]
        if let (Some(after), Some(shown)) = (self.quit_after_end, self.end_shown)
            && scripted_end_over(after, shown.elapsed(), &self.render, self.result_steps())
        {
            return true;
        }
        self.controls.quitting()
    }

    fn prepare_audio(&mut self) -> Result<game::AudioReadiness, AudioWaitError> {
        #[cfg(feature = "dev-tools")]
        crate::dev::audio_readiness_began();
        self.pause_scan();
        if !self.render.park_scripts() {
            eprintln!("render: the screens' runtimes were not acknowledged parked");
        }
        if self.settle_system_sounds()? == crate::system_sounds::Settled::Cancelled {
            return Ok(game::AudioReadiness::Cancelled);
        }
        self.audio.control.ready()?;
        self.queued_now = self
            .audio
            .control
            .set_queued_periods(self.queue.periods())?;
        self.sync();
        Ok(game::AudioReadiness::Ready)
    }

    fn commit_attempt(&mut self) -> Result<(), ScreenError> {
        let loading = self.loading_active();
        commit_ready(&self.render, loading, &mut self.declared)?;
        self.committed = Some(self.render.last_request());
        self.chart_images.committed();
        self.bga.committed();
        self.result_skin
            .take_images(self.chart_images.take_result());
        #[cfg(feature = "dev-tools")]
        {
            self.probe_ready = Some((std::time::Instant::now(), "none"));
        }
        #[cfg(feature = "dev-tools")]
        crate::dev::loop_probe::mark("att:committed", 0);
        self.result_step();
        #[cfg(feature = "dev-tools")]
        crate::dev::print_result_work("commit");
        Ok(())
    }

    fn discard_attempt(&mut self) {
        #[cfg(feature = "dev-tools")]
        crate::dev::transitions::game_mark_now("withdrawal", 0);
        let _ = self.drop_prep();
        self.render.discard_attempt();
    }

    fn end_loading(&mut self) -> Result<(), ScreenError> {
        #[cfg(feature = "dev-tools")]
        crate::dev::loop_probe::mark("g:end_loading", 0);
        #[cfg(feature = "dev-tools")]
        if let Some(at) = self
            .render
            .loading_ack()
            .and_then(|(lifetime, _)| self.render.revealed_at(lifetime))
        {
            crate::dev::stage_at("decision_end", Some(at));
        }
        #[cfg(test)]
        self.opening_gates.ending();
        let loading = self
            .selection
            .as_mut()
            .and_then(|s| s.loading.take())
            .is_some();
        if std::mem::take(&mut self.result_withdrawn) {
            self.render.clear_loading();
            return Ok(());
        }
        match &mut self.gate {
            Some(gate) => gate.end_loading(&self.render, loading),
            None if loading => self.render.end_loading(),
            None => Ok(()),
        }
    }

    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    fn cutoff(&mut self) -> Result<game::Cutoff, ScreenError> {
        if !self.cutoff_asked {
            if self.quitting() || self.controls.leaving() {
                return Ok(game::Cutoff::Waiting);
            }
            self.cutoff_asked = true;
            self.render.ask_cutoff();
        }
        match self.render.cutoff_phase() {
            crate::render_side::CutoffPhase::CutOff => Ok(game::Cutoff::CutOff),
            crate::render_side::CutoffPhase::Lost => Err(ScreenError::Lost),
            crate::render_side::CutoffPhase::Running | crate::render_side::CutoffPhase::Waiting => {
                Ok(game::Cutoff::Waiting)
            }
        }
    }

    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    fn cutoff_park(&mut self) {
        self.wait_parked(CUTOFF_PARK);
    }

    fn prepare_screen(&mut self) -> Result<(), ScreenError> {
        self.before_rebuild();
        #[cfg(test)]
        self.rebuilds
            .rebuilt
            .fetch_add(1, std::sync::atomic::Ordering::AcqRel);
        loop {
            match self.render.serve_recovery(
                Some(std::time::Instant::now() + std::time::Duration::from_millis(10)),
                true,
            ) {
                crate::render_side::Recovered::Nothing => return self.render.prepare(),
                crate::render_side::Recovered::Running => {}
                crate::render_side::Recovered::Answered(answered) => return answered,
            }
        }
    }

    fn redrawn(
        &mut self,
        loaded: &Loaded,
    ) -> Result<game::Preparation, game::LiveError<ScreenError>> {
        self.redraw_bank(loaded)
    }

    fn arranged(&mut self, loaded: &Loaded) -> Result<(), ScreenError> {
        self.render
            .rearrange(Arc::new(loaded.chart().clone()), loaded.section().cloned())?;
        if self.autoplay
            && let Ok(made) = loaded.autoplay()
        {
            let capacity = made.queue_capacity();
            let feed = (
                input::AutoplayInput::new(made.events),
                capacity,
                made.recorded,
            );
            #[cfg(feature = "dev-tools")]
            let feed = self.scenario_input(Some(feed));
            #[cfg(not(feature = "dev-tools"))]
            let feed = Some(feed);
            if let Some((input, capacity, recorded)) = feed {
                self.input.feed(input, capacity);
                self.recorded.keyboard = recorded;
            }
        }
        Ok(())
    }

    fn begin_preparation(&mut self, loaded: &Loaded, key: game::PrepKey) -> game::PrepHandle {
        self.begin_preparation_with(loaded, key, false)
    }

    fn begin_outro_preparation(&mut self, loaded: &Loaded, key: game::PrepKey) -> game::PrepHandle {
        self.begin_preparation_with(loaded, key, true)
    }

    fn retry_outro_began(&mut self, end: TimeUs) {
        self.begin_retry_loading(end);
    }

    fn outro_reuse(&mut self, loaded: &Loaded) -> bool {
        match self.outro_miss(loaded) {
            None => {
                println!("retry: prepared during the result's outro");
                true
            }
            Some(why) => {
                println!("retry: prepared after the result's outro: {why}");
                false
            }
        }
    }

    fn outro_step(&mut self) -> game::OutroReveal {
        match self.render.reveal_at_step() {
            crate::render_side::AtStep::Revealed => game::OutroReveal::Revealed,
            crate::render_side::AtStep::Refused => {
                game::OutroReveal::Refused(crate::selection::refused_before_reveal())
            }
            crate::render_side::AtStep::Pending => game::OutroReveal::Pending,
        }
    }

    fn outro_withdrawn(&mut self) {
        self.render.close_reveal();
    }

    fn outro_refused(&mut self) {
        self.render.refuse_reveal();
    }

    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    fn poll_preparation(
        &mut self,
        handle: &mut game::PrepHandle,
        deadline: Instant,
    ) -> Result<game::PrepPoll<Preparation>, ScreenError> {
        let mut prep = match self.prep.take() {
            Some(p) if p.ticket == handle.ticket() => p,
            other => {
                self.prep = other;
                return Err(ScreenError::Lost);
            }
        };
        self.look_at_pages_ticket();
        if self.pending.is_none() && self.selection.is_some() {
            let coord = self.selection.as_ref().map(|s| (&s.coord, s.spawner));
            let publisher = self.render.chart_publisher();
            self.chart_images.step(coord, &|| false, Some(&publisher));
            let _ = self.chart_images.publish(&self.render, None);
        }
        let skin = match &prep.stage {
            PrepStage::Facts(skin) | PrepStage::Image(skin, _) => Some(skin),
            _ => None,
        };
        let falls_back = skin.is_some_and(|skin| match (skin, &self.pending) {
            (AttemptSkin::Specialized(b), Some(p)) => p.falls_back(b),
            _ => false,
        });
        if skin.is_some()
            && !falls_back
            && let Some(refusal) = self.take_early_refused(&mut prep)
        {
            if let PrepStage::Image(_, job) = &mut prep.stage {
                let mut result = std::mem::take(&mut self.result_skin);
                let _ = result.settle_image_stage(job, || self.run_ends());
                self.result_skin = result;
            }
            prep.stage = PrepStage::Ended(Preparation::Refused(refusal));
        }
        let polled = loop {
            match std::mem::replace(&mut prep.stage, PrepStage::Answered(None)) {
                PrepStage::Skin(mut job) => match self.poll_skin(&mut job, deadline) {
                    None => {
                        prep.stage = PrepStage::Skin(job);
                        break Ok(game::PrepPoll::Pending);
                    }
                    Some(Ok(skin)) => prep.stage = self.enter_facts(&mut prep, skin),
                    Some(Err(ended)) => prep.stage = PrepStage::Ended(ended),
                },
                PrepStage::Facts(skin) => match self.poll_facts(deadline) {
                    None => {
                        prep.stage = PrepStage::Facts(skin);
                        break Ok(game::PrepPoll::Pending);
                    }
                    Some(FactsPoll::Ready(images)) => {
                        prep.stage = self.after_skin(&mut prep, skin, images);
                    }
                    Some(FactsPoll::Stopped) => {
                        prep.stage = PrepStage::Ended(Preparation::Cancelled);
                    }
                    Some(FactsPoll::Refused) => {
                        prep.stage =
                            PrepStage::Ended(Preparation::Refused(game::PreparationRefusal {
                                location: None,
                                reason: "the chart's images were not read in time".to_owned(),
                            }));
                    }
                },
                PrepStage::Reimport(skin, images) => match self.poll_reimport(deadline) {
                    None => {
                        prep.stage = PrepStage::Reimport(skin, images);
                        break Ok(game::PrepPoll::Pending);
                    }
                    Some(true) => prep.stage = self.after_skin(&mut prep, skin, images),
                    Some(false) => prep.stage = PrepStage::Ended(Preparation::Cancelled),
                },
                PrepStage::Image(skin, mut job) => match self.poll_image(&mut job, deadline) {
                    None => {
                        prep.stage = PrepStage::Image(skin, job);
                        break Ok(game::PrepPoll::Pending);
                    }
                    Some(staged) => prep.stage = self.after_image(&mut prep, skin, staged),
                },
                PrepStage::Screen(mut pending) => {
                    if self.selection.is_none() && self.bga_session.shown() {
                        let stops = || {
                            preparation_stops(
                                self.quitting(),
                                self.controls.leaving(),
                                self.input_failure(),
                                self.audio_failure(),
                            )
                        };
                        self.bga.clone().step(None, &stops);
                    }
                    match self.poll_screen(&prep, &mut pending, deadline) {
                        None => {
                            prep.stage = PrepStage::Screen(pending);
                            break Ok(game::PrepPoll::Pending);
                        }
                        Some(Ok(answered)) => {
                            if let Preparation::Refused(refusal) = &answered.preparation
                                && let Some(bundle) = &prep.specialized
                                && prep.retry.is_some()
                                && let Some(kept) = self.staging_kept(
                                    &AttemptSkin::Specialized(Arc::clone(bundle)),
                                    &refusal.reason,
                                )
                            {
                                prep.attempt = prep.retry.take();
                                prep.stage =
                                    self.send_screen(&mut prep, AttemptSkin::Specialized(kept));
                                continue;
                            }
                            if answered.preparation != Preparation::Ready {
                                break Ok(game::PrepPoll::Done(answered.preparation));
                            }
                            handle.staged_with(answered.screen);
                            prep.retry = None;
                            if let (Some(skin), Some(bundle)) =
                                (self.pending.as_mut(), prep.specialized.as_ref())
                            {
                                skin.staged(bundle);
                            }
                            let request = pending.request();
                            let target = prep.specialized.is_some().then_some(request);
                            prep.stage = PrepStage::Images(request, target);
                        }
                        Some(Err(e)) => break Err(e),
                    }
                }
                PrepStage::Images(request, target) => match self.poll_images(target, deadline) {
                    None => {
                        prep.stage = PrepStage::Images(request, target);
                        break Ok(game::PrepPoll::Pending);
                    }
                    Some(ImagesPoll::Ready) if !self.bga_session.shown() => {
                        let coord = self.selection.as_ref().map(|s| (&s.coord, s.spawner));
                        self.bga.step(coord, &|| false);
                        prep.stage = PrepStage::Answered(Some(request));
                        break Ok(game::PrepPoll::Done(Preparation::Ready));
                    }
                    Some(ImagesPoll::Ready) => prep.stage = PrepStage::Bga(request),
                    Some(ImagesPoll::Stopped) => {
                        self.render.discard_attempt();
                        prep.stage = PrepStage::Ended(Preparation::Cancelled);
                        break Ok(game::PrepPoll::Done(Preparation::Cancelled));
                    }
                    Some(ImagesPoll::Expired) => {
                        self.render.discard_attempt();
                        let refused = Preparation::Refused(game::PreparationRefusal {
                            location: None,
                            reason: "the chart's images were not published in time".to_owned(),
                        });
                        prep.stage = PrepStage::Ended(refused.clone());
                        break Ok(game::PrepPoll::Done(refused));
                    }
                },
                PrepStage::Bga(request) => match self.poll_bga(deadline) {
                    None => {
                        prep.stage = PrepStage::Bga(request);
                        break Ok(game::PrepPoll::Pending);
                    }
                    Some(ImagesPoll::Ready) => {
                        prep.stage = PrepStage::Answered(Some(request));
                        break Ok(game::PrepPoll::Done(Preparation::Ready));
                    }
                    Some(ImagesPoll::Stopped) => {
                        self.render.discard_attempt();
                        prep.stage = PrepStage::Ended(Preparation::Cancelled);
                        break Ok(game::PrepPoll::Done(Preparation::Cancelled));
                    }
                    Some(ImagesPoll::Expired) => {
                        self.render.discard_attempt();
                        let refused = Preparation::Refused(game::PreparationRefusal {
                            location: None,
                            reason: "the chart's BGA was not published in time".to_owned(),
                        });
                        prep.stage = PrepStage::Ended(refused.clone());
                        break Ok(game::PrepPoll::Done(refused));
                    }
                },
                PrepStage::Ended(ended) => {
                    prep.stage = PrepStage::Ended(ended.clone());
                    break Ok(game::PrepPoll::Done(ended));
                }
                PrepStage::Answered(request) => {
                    prep.stage = PrepStage::Answered(request);
                    break Err(ScreenError::Lost);
                }
            }
        };
        self.prep = Some(prep);
        polled
    }

    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    fn ready_attempt(
        &mut self,
        number: u32,
        handle: &game::PrepHandle,
    ) -> Result<game::Readiness<ScreenError>, ScreenError> {
        let _ = number;
        if let Some(window) = &self.window {
            match window.readiness() {
                crate::window::Readiness::FirstPresent => {}
                crate::window::Readiness::Failed(why) => {
                    return Err(ScreenError::NotShown(why.to_string()));
                }
                other => return Err(ScreenError::NotShown(format!("{other:?}"))),
            }
        }
        let lost = |screen| {
            game::Readiness::Stale(game::Stale {
                screen,
                lost: ScreenError::Lost,
            })
        };
        let Some(request) = self
            .prep
            .as_ref()
            .filter(|p| p.ticket == handle.ticket())
            .and_then(|p| match p.stage {
                PrepStage::Answered(request) => request,
                _ => None,
            })
        else {
            return Ok(lost(handle.key().screen().unwrap_or_default()));
        };
        let epoch = self
            .adjust
            .as_mut()
            .and_then(game::AdjustDriver::prepared)
            .unwrap_or(0);
        Ok(match self.render.ready_attempt(request, epoch)? {
            crate::render_side::ReadyAnswer::Ready => game::Readiness::Ready,
            crate::render_side::ReadyAnswer::Stale(now) => lost(now),
        })
    }

    fn open(&mut self, lead_in: TimeUs) -> Result<Opening<SourceReader>, InputWaitError> {
        #[cfg(feature = "dev-tools")]
        let p_open =
            crate::dev::loop_probe::opening(self.probe_ready.take(), &mut std::io::stderr());
        self.show_cursor(false);
        self.in_play = true;
        self.lead_in = lead_in;
        let opened = self.input.open(Request::Open {
            lead_in,
            logic: thread::current(),
            recorded: self.recorded.clone(),
            gate: None,
            focus: None,
        });
        #[cfg(feature = "dev-tools")]
        if opened.is_ok() {
            crate::dev::loop_probe::opened(p_open, 0);
            Self::print_lua("open");
        }
        if opened.is_ok() {
            self.controls.enter_pad(input::PadMeaning::Play);
        }
        opened
    }

    fn gated(&self) -> bool {
        self.gate.is_some()
    }

    fn begin_presentation(
        &mut self,
        loaded: &Loaded,
    ) -> Result<Option<game::PreparationRefusal>, InputWaitError> {
        #[cfg(feature = "dev-tools")]
        if std::mem::take(&mut self.loading_script) {
            self.input.loading_script(self.clock.now());
        }
        self.controls.enter_pad(input::PadMeaning::Leave);
        if let Some(e) = self.adjustments_failure() {
            return Err(e);
        }
        if self.adjust.as_ref().is_some_and(|d| !d.has_pending()) {
            self.next_window_scene();
        }
        match self.adjustments() {
            Some((driver, mut pump)) => driver.begin_presentation(loaded, &mut pump),
            None => Ok(None),
        }
    }

    fn end_presentation(&mut self) {
        self.retire_unstarted();
        #[cfg(feature = "dev-tools")]
        self.input.end_loading_script();
        if let Some(driver) = &mut self.adjust {
            driver.invalidate();
        }
    }

    fn open_candidate(
        &mut self,
        lead_in: TimeUs,
        generation: u32,
    ) -> Result<Option<Opening<SourceReader>>, InputWaitError> {
        #[cfg(feature = "dev-tools")]
        let p_open =
            crate::dev::loop_probe::opening(self.probe_ready.take(), &mut std::io::stderr());
        if let Some((driver, mut pump)) = self.adjustments() {
            driver.before_opening(&mut pump)?;
        }
        self.show_cursor(false);
        self.in_play = true;
        self.lead_in = lead_in;
        let opened = self.input.open_candidate(Request::Open {
            lead_in,
            logic: thread::current(),
            recorded: self.recorded.clone(),
            gate: Some(generation),
            focus: self.accepted_focus,
        })?;
        #[cfg(test)]
        if opened.is_none() {
            self.opening_gates.deferred.pass();
        }
        if opened.is_some() {
            self.accepted_focus = None;
            self.controls.enter_pad(input::PadMeaning::Play);
        }
        #[cfg(feature = "dev-tools")]
        if opened.is_some() {
            crate::dev::loop_probe::opened(p_open, 1);
            Self::print_lua("open");
        }
        if let (Some(_), Some(gate)) = (&opened, &mut self.gate) {
            gate.opened(generation);
            gate.end_paused_loading(&self.render);
        }
        if opened.is_none()
            && let Some(driver) = &mut self.adjust
        {
            driver.no_opening();
        }
        Ok(opened)
    }

    fn defer(&mut self) {
        if let Some(gate) = &self.gate {
            gate.defer(&self.render);
        }
    }

    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    fn holding(&self) -> bool {
        self.gate
            .as_ref()
            .is_some_and(crate::start_gate::PlayerGate::holding)
    }

    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    fn candidate(&self) -> input::GateState {
        self.gate.as_ref().map_or(
            input::GateState {
                generation: 0,
                phase: input::GatePhase::Idle,
            },
            crate::start_gate::PlayerGate::state,
        )
    }

    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    fn start_tuning(&self, generation: u32) -> Option<replay::StartTuning> {
        self.adjust.as_ref().and_then(|a| a.opened(generation))
    }

    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    fn settle_candidate(&mut self, generation: u32) -> bool {
        self.gate.as_ref().is_some_and(|g| g.settle(generation))
    }

    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    fn cancel_candidate(&mut self, generation: u32) {
        self.audio.control.cancel();
        if let Some(gate) = &mut self.gate {
            crate::start_gate::wait_dropped(&self.audio.control, gate, generation);
        }
    }

    fn start(&mut self, origin: TimeUs, sounds: AudioQueue, screen: RenderSide) {
        self.next_window_scene();
        let started = self.clock.now();
        let page_faults = process_page_faults();
        let ready_state_at = TimeUs(origin.0 - self.lead_in.0);
        self.ready_state_at = Some(ready_state_at);
        #[cfg(feature = "dev-tools")]
        if let Some((_, ack)) = self.render.loading_ack() {
            let end = game::minimum_ends(ack, self.render.loading_loadend());
            crate::dev::stage_at("minimum_end", Some(end));
        }
        #[cfg(feature = "dev-tools")]
        crate::dev::stage_at("ready", Some(ready_state_at));
        self.origin = Some(origin);
        #[cfg(feature = "dev-tools")]
        {
            self.attempt = Some(origin);
        }
        println!("play started");
        #[cfg(feature = "dev-tools")]
        crate::dev::print_result_work("ready");
        if let Some(sel) = &self.selection
            && std::mem::take(&mut self.ready_figure_due)
        {
            let after = since(sel.chosen_at, ready_state_at);
            println!(
                "load: READY started {} ms after the choice ({} us)",
                after.as_millis(),
                after.as_micros()
            );
        }
        let audio = AudioBase::new(self.audio.control.counters());
        let gain = self
            .selection
            .as_ref()
            .map_or(self.gain, |s| s.shelf.gain());
        let restore = self.restore.take();
        let commit_at = self.restore_at.unwrap_or(TimeUs(0));
        let _ = match &mut self.gate {
            Some(gate) => {
                let transport = gate.transport(commit_at);
                self.audio
                    .control
                    .play_gated(origin, sounds, gain, restore, transport)
            }
            None => self.audio.control.play_at(origin, sounds, gain, restore),
        };
        self.generation = self.audio.control.generation();
        self.steps_dropped = 0;
        let measure = PlayMeasure {
            generation: self.generation,
            origin,
            ready_state_at,
            started,
            page_faults,
            load_from: self.retry_from.unwrap_or(self.load_start),
            retry: self.retry_from.is_some(),
            audio: Some(audio),
            queued_periods: self.queued_now,
        };
        #[cfg(feature = "dev-tools")]
        self.scenario_started();
        let state_origin = self.state_clock.origin().unwrap_or(self.load_start);
        self.interval = Some(self.render.scripts().open_interval());
        self.committed = None;
        self.render.send(RenderMsg::Play {
            side: screen,
            measure: Box::new(measure),
            state_origin,
        });
    }

    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    fn ready_began(&mut self) {
        // Source: SF-013
        if let Some(sounds) = self.system_sounds.as_mut() {
            sounds.start(&mut self.audio.control, audio::SystemKind::PlayReady, None);
        }
    }

    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    fn closing_began(&mut self, at: TimeUs) {
        self.controls.enter_pad(input::PadMeaning::Closing);
        if let Some(sounds) = self.system_sounds.as_mut() {
            sounds.start(&mut self.audio.control, audio::SystemKind::PlayStop, None);
        }
        if let Some(driver) = self.adjust.as_mut() {
            driver.enter_closing(at);
        }
    }

    fn restore_ready(&mut self, at: TimeUs) -> Result<(), RestoreError> {
        self.restore = None;
        self.restore_at = None;
        self.restorer
            .as_ref()
            .ok_or(RestoreError::NotPrepared)?
            .check()?;
        self.restore_at = Some(at);
        Ok(())
    }

    fn restore_audio(&mut self, origin: TimeUs, at: TimeUs) -> Result<(), RestoreError> {
        let restorer = self.restorer.as_ref().ok_or(RestoreError::NotPrepared)?;
        self.restore = Some(plan_restore(
            restorer,
            &self.audio.control.counters(),
            origin,
            at,
        )?);
        Ok(())
    }

    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    fn measured(&mut self, advance: &Advance, events: &[JudgeEvent], delivered: TimeUs) {
        let generation = self.generation;
        let finalization = advance.finalization_delay.map(|d| Step::Finalization(d.0));
        let judgments = judgment_samples(events, delivered).map(Step::Judgment);
        for kind in finalization.into_iter().chain(judgments) {
            if self.steps.push(StepSample { generation, kind }).is_err() {
                self.steps_dropped += 1;
            }
        }
    }

    fn play_over(&mut self) {
        self.figures = self.render.finish(self.clock.now());
        if let Some(closed) = self
            .interval
            .take()
            .map(crate::screens::PlayInterval::close)
            && self.render.scripts().orphaned()
        {
            self.render
                .scripts()
                .retire(crate::screens::Quiet::Closed(closed));
        }
        #[cfg(feature = "dev-tools")]
        Self::print_lua("play end");
        #[cfg(feature = "dev-tools")]
        self.scenario_over();
        self.in_play = false;
        self.show_cursor(true);
        self.input.idle();
    }

    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    fn focus_lost(&self) -> bool {
        self.input.tripped()
    }

    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    fn connected(&self) -> bool {
        self.input.connected()
    }

    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    fn audio_failure(&self) -> Option<OutputError> {
        self.failures.output()
    }

    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    fn screen_failed(&self) -> bool {
        self.render.screen_outstanding()
    }

    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    fn cancel_audio(&mut self) {
        self.audio.control.cancel();
    }

    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    fn seal_audio(&mut self) {
        self.controls.enter_pad(input::PadMeaning::Tail);
        self.audio.control.seal();
    }

    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    fn ring_out(&mut self, fade_at: TimeUs, end_at: TimeUs) {
        self.controls.enter_pad(input::PadMeaning::Tail);
        self.audio.control.ring_out(fade_at, end_at);
    }

    #[cfg(feature = "dev-tools")]
    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    fn fade_began(&mut self, from: TimeUs, to: TimeUs) {
        let _ = from;
        let attempt = self.attempt.map_or(-1, |o| o.0);
        crate::dev::transitions::game_mark("play-fade-end", to, attempt);
    }

    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    fn fade_phase(&mut self, start: TimeUs, deadline: TimeUs) {
        self.result_input.fade_began();
        self.fade_hold = Some(self.render.fade_phase(start, deadline));
        self.fade_result = true;
    }

    fn save_returned(&mut self, fade: Option<TimeUs>) -> TimeUs {
        match fade {
            Some(deadline) => self.controls.mark_takeover_with(
                &mut self.result_input,
                ResultInput::fade_saving,
                |input, saved| {
                    let takeover = TimeUs(deadline.0.max(saved.0));
                    input.fade_saved(takeover, saved);
                    takeover
                },
            ),
            None => self.clock.now(),
        }
    }

    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    fn fade_skipped(&mut self, at: TimeUs) {
        self.result_input.fade_skipped(at);
        if let Some(number) = self.fade_hold {
            self.render.fade_skipped(number, at);
        }
    }

    fn fade_ended(&mut self, how: game::FadeEnd, takeover: TimeUs) {
        println!("{}", end_screen::fade_end_line(how));
        self.fade_hold = None;
        #[cfg(feature = "dev-tools")]
        let held = self.held_layout.take();
        if matches!(
            how,
            game::FadeEnd::Cut(game::AbortCause::Retry | game::AbortCause::Quit)
        ) {
            self.fade_result = false;
            self.controls.clear_takeover();
        } else {
            self.take_result_input(Some(takeover));
            #[cfg(feature = "dev-tools")]
            if let Some(facts) = held {
                self.request_layout(facts);
            }
        }
    }

    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    fn audio_done(&self) -> bool {
        self.audio.control.done()
    }

    fn close(&mut self) -> Result<Closing, InputWaitError> {
        self.retire_unstarted();
        self.input.close()
    }

    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    fn hand_off(&mut self) -> Result<Closing, InputWaitError> {
        self.input.hand_off()
    }

    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    fn abort_close(&mut self) -> Result<Closing, InputWaitError> {
        self.input.abort_close()
    }

    fn end_feedback(&mut self) -> Result<(), InputWaitError> {
        self.input.close().map(|_| ())
    }

    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    fn input_failure(&self) -> Option<InputWaitError> {
        self.failures.input()
    }

    fn before_play(&mut self, settings: &mut Settings) {
        self.result_input.release();
        let t = self.controls.tuning().close_end_screen();
        t.apply_to(settings);
        if let Some(driver) = &self.adjust {
            settings.player.set_options(&driver.options());
        }
        self.input_offset_us = t.input_offset_us;
    }

    fn play_state_began(&mut self) {
        let state = self.play_states.begin(self.clock.now());
        self.state_clock.began(state.origin);
        self.render.play_state(state);
    }

    fn turntable_paused(&mut self) {
        if let Some(s) = self.play_states.current() {
            self.render.turntable(s.number, true);
        }
    }

    fn turntable_resumed(&mut self) {
        if let Some(s) = self.play_states.current() {
            self.render.turntable(s.number, false);
        }
    }

    fn save_slot(&mut self, slot: game::ReplaySlot, report: &PlayReport) -> bool {
        if !self.slots.save(&self.replay_slots, slot, report) {
            return false;
        }
        self.render.set_replay_slots(self.slots.shown());
        true
    }

    fn ended(&mut self, report: &PlayReport) {
        #[cfg(test)]
        self.ended_plays.push((report.end, report.record.clone()));
        #[cfg(test)]
        self.ended_closings.push(report.closing);
        self.enter_scene();
        #[cfg(feature = "dev-tools")]
        crate::dev::print_result_work("ended");
        if let Some(c) = self.figures.as_ref().and_then(|f| f.ready_state) {
            println!(
                "ready: setup {} us, first frame {} after it started",
                c.setup_us,
                c.first_frame_us
                    .map_or_else(|| "N/A".to_owned(), |us| format!("{us} us"))
            );
        }
        if let Some(frame) = self.render.first_frame() {
            match self.retry_from.take() {
                Some(from) => self.times.retry = Some(since(from, frame)),
                None if self.times.first.is_none() => {
                    self.times.first = Some(since(self.load_start, frame));
                }
                None => {}
            }
        }
        self.print(report);
        self.print_adjustments();
        #[cfg(feature = "dev-tools")]
        self.scenario_ended(report);
        self.print_restored();
        self.judge_queue();
        self.write_measure(report);
        self.persist();
    }

    fn begin_result(&mut self, report: &PlayReport, _screen: &ResultScreen) {
        self.slots = crate::result_slots::ResultSlots::of(
            report,
            &self.replay_slots,
            self.autoplay,
            self.playback.is_some(),
        );
        self.render.set_replay_slots(self.slots.shown());
        #[cfg(feature = "dev-tools")]
        {
            game::probe::stamp(&game::probe::RESULT_BEGAN);
            game::probe::clear(&game::probe::STEP_ACCEPTED);
        }
        if std::mem::take(&mut self.fade_result) {
            #[cfg(feature = "dev-tools")]
            self.result_began();
            return;
        }
        self.take_result_input(None);
        if self.result_chart.is_some()
            && self.result_skin.has_skin()
            && !self.result_skin_suppressed()
        {
            self.render.hold_result(self.clock.now());
        }
        #[cfg(feature = "dev-tools")]
        self.result_began();
    }

    fn result_compared(&mut self, _report: &PlayReport, screen: &ResultScreen) {
        if let Some(chart) = self.result_chart
            && !self.result_skin_suppressed()
        {
            #[cfg(feature = "dev-tools")]
            {
                let best = match screen.status() {
                    game::ViewStatus::Ready(s) => match s.best {
                        None => "none",
                        Some(game::BestCompare::Unavailable) => "unavailable",
                        Some(game::BestCompare::Known(_)) => "known",
                    },
                    _ => "no view",
                };
                println!("dev: result layout requested: best {best}");
            }
            let facts = crate::result_skin::view_facts(screen, chart);
            if let Some(facts) = self.unheld(facts) {
                self.request_layout(facts);
            }
        }
    }

    fn poll_result(&mut self, _prep: &mut (), deadline: TimeUs) -> game::Polled {
        loop {
            #[cfg(test)]
            self.result_gate.pass();
            #[cfg(feature = "dev-tools")]
            crate::dev::specialization_signal(self.controls, || self.input.fail_for_script());
            if self.land_result() {
                return game::Polled::Ready;
            }
            let left = deadline.0 - self.clock.now().0;
            if left <= 0 {
                return game::Polled::Pending;
            }
            let slice =
                Duration::from_micros(left.unsigned_abs()).min(crate::render_side::SELECT_SLICE);
            thread::park_timeout(slice);
        }
    }

    fn show_end(&mut self, report: &PlayReport, screen: &ResultScreen) {
        self.chart_images.result_began();
        self.print_view(screen);
        if let Some(chart) = self.result_chart
            && self.result_outro.is_none()
            && !self.result_skin_suppressed()
            && let Some(facts) = self.unheld(crate::result_skin::view_facts(screen, chart))
        {
            self.fresh_result_report();
            #[cfg(feature = "dev-tools")]
            self.result_skin.set_stage("a switch's build");
            self.result_skin.request(facts);
        }
        let tuning = self.controls.tuning();
        let queue = self.queue_line.unwrap_or(QueueLine {
            played: self.queued_now,
            steady_underruns: 0,
            next: end_screen::next_queue(self.queue.periods(), self.queue_most),
        });
        self.end_page = Some(EndPage {
            lines: end_screen::lines(
                report,
                screen,
                self.input_offset_us,
                self.times,
                queue,
                &self.hints,
                &self.slots.line,
            ),
            graphs: end_screen::view_graphs(screen),
            #[cfg(feature = "dev-tools")]
            id: self.scenario.as_ref().and_then(|s| s.result_id),
        });
        let entered = self.result_entry.is_none();
        if entered {
            self.result_entry = Some(ResultEntry {
                number: self.render.enter_result_entry(self.controls.game_thread()),
                cleared: screen.own_cleared() == Some(true),
                due: true,
                shown: true,
            });
        }
        self.present_view(report, screen);
        #[cfg(test)]
        if let Some(f) = self.after_present.take() {
            f(&self.render);
        }
        let gated = entered && self.result_gated();
        if let Some(entry) = self.result_entry.as_mut() {
            entry.shown &= !gated;
            if entry.shown {
                self.open_end_screen();
            }
        }
        self.send_end(tuning.get());
        #[cfg(test)]
        self.rebuilds.shown.store(
            self.rebuilds
                .rebuilt
                .load(std::sync::atomic::Ordering::Acquire),
            std::sync::atomic::Ordering::Release,
        );

        self.result_shown();
        #[cfg(feature = "dev-tools")]
        if self.auto_retries > 0 {
            self.auto_retries -= 1;
            self.controls.command(Command::Retry);
        } else {
            self.end_shown = Some(std::time::Instant::now());
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ResultEntry {
    pub number: u64,
    pub cleared: bool,
    pub due: bool,
    pub shown: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct ResultRetries {
    first: Option<TimeUs>,
    last: Option<TimeUs>,
}

impl ResultRetries {
    fn offer(&mut self, at: TimeUs) {
        self.first.get_or_insert(at);
        self.last = Some(at);
    }
}

pub(crate) const IMAGE_SLICE: std::time::Duration = std::time::Duration::from_millis(2);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ImagesPoll {
    Ready,
    Stopped,
    Expired,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FactsPoll {
    Ready(skin_model::ImageFacts),
    Stopped,
    Refused,
}

pub(crate) const fn preparation_stops(
    quitting: bool,
    leaving: bool,
    input: Option<InputWaitError>,
    output: Option<OutputError>,
) -> bool {
    quitting || leaving || input.is_some() || output.is_some()
}

pub(crate) const fn flow_timing(t: skin_model::ResultTiming) -> game::ResultTiming {
    game::ResultTiming {
        outro: t.outro,
        input: t.input,
        scene: t.scene,
    }
}

impl PlayerRig<'_> {
    pub(crate) fn before_rebuild(&mut self) {
        if self.presenter.current() && !self.result_leaving {
            return;
        }
        #[cfg(feature = "dev-tools")]
        if self.result_leaving {
            self.finish_result(crate::dev::scenario::Leaving::Left);
        }
        if self.result_leaving {
            self.end_result_sounds();
        }
        self.end_result();
        self.retry_from = self.pending_retry.take();
        self.result_retries = ResultRetries::default();
        #[cfg(feature = "dev-tools")]
        self.scenario_pending();
        self.end_page = None;
        self.render.clear_end();
    }
}

#[cfg(all(test, feature = "dev-tools"))]
impl PlayerRig<'_> {
    pub(crate) fn step_at_deadline(&mut self) -> game::StepOutcome {
        self.render.reveal_armed_now();
        game::AppRig::deadline_step(self)
    }
}

#[cfg(test)]
pub(crate) fn prepare_render(
    end_page: &mut Option<EndPage>,
    render: &RenderLink,
) -> Result<(), ScreenError> {
    *end_page = None;
    render.clear_end();
    render.prepare()
}

#[cfg(test)]
mod closing_tests {
    use bms_model::TimeUs;
    use game::{AbortCause, ClosingEnd, ClosingReport};

    use super::{closing_line, loading_gauge};
    use crate::loading_state::shown_gauge;

    #[test]
    fn the_loading_gauge_resolves_as_the_attempt_does() {
        let preset = rules::beatoraja_style();
        assert!(shown_gauge(&preset, 3).is_some());
        assert_eq!(loading_gauge(&preset, 3), shown_gauge(&preset, 3));
        assert_eq!(shown_gauge(&preset, 99), None);
        assert!(shown_gauge(&preset, 0).is_some());
        assert_eq!(loading_gauge(&preset, 99), shown_gauge(&preset, 0));
    }

    #[test]
    fn the_closing_line_gives_start_length_and_end() {
        let c = |end| ClosingReport {
            started_at: TimeUs(2_584_000),
            ended_at: TimeUs(3_584_000),
            end,
        };
        assert_eq!(
            closing_line(&c(ClosingEnd::RanOut)),
            "closing: from 2584000 us, 1000000 us, ran out"
        );
        assert_eq!(
            closing_line(&c(ClosingEnd::Retry)),
            "closing: from 2584000 us, 1000000 us, retried"
        );
        assert_eq!(
            closing_line(&c(ClosingEnd::Cut(AbortCause::Suspend))),
            "closing: from 2584000 us, 1000000 us, cut by Suspend"
        );
    }
}

#[cfg(test)]
mod restore_tests {
    use std::sync::Arc;

    use audio::{AudioEngine, Gain, RecordingOutput, SimConfig, SimDevice, Sound, SoundBank};
    use bms_model::{BgmEvent, SoundId, TimeUs};
    use game::{RESTORE_AHEAD, Restored, Restorer, audio_control, audio_link_at};

    use super::plan_restore;

    #[test]
    fn a_round_planned_on_the_published_line_restores_at_its_lead_in() {
        let bank = Arc::new(SoundBank::from_sounds(
            48_000,
            vec![Sound::mono(vec![1_000; 4 * 48_000])],
        ));
        let schedule = vec![audio::ScheduledSound::from(BgmEvent {
            time: TimeUs(5_000_000),
            sound: SoundId(0),
        })];
        let engine =
            AudioEngine::with_schedule(bank, schedule.clone(), 48_000, 480, 16, 0).unwrap();
        let (mut control, mut worker) = audio_control(engine);
        let mut out = RecordingOutput::new(
            SimDevice::new(SimConfig::steady(48_000, 480, TimeUs(0))),
            48_000,
        );
        for _ in 0..3 {
            worker.step(&mut out).unwrap();
        }
        let at = TimeUs(8_000_000);
        let origin = TimeUs(30_000 - (at.0 - RESTORE_AHEAD.0));
        let restorer = Restorer::new(control.seek_source(), schedule);
        let restore = plan_restore(&restorer, &control.counters(), origin, at).unwrap();
        assert_eq!(restore.at(), at);
        let (_sink, queue) = audio_link_at(4, origin);
        control
            .play_at(origin, queue, Gain::HEADROOM, Some(restore))
            .unwrap();
        for _ in 0..40 {
            worker.step(&mut out).unwrap();
        }
        assert_eq!(
            control.counters().restored(control.generation()),
            Some(Restored::First)
        );
        let left: Vec<f32> = out.samples().iter().step_by(2).copied().collect();
        assert_eq!(left.iter().position(|&x| x != 0.0), Some(10_560));
    }
}

#[cfg(feature = "dev-tools")]
pub(crate) fn scripted_end_over(
    after: Duration,
    shown: Duration,
    render: &RenderLink,
    script: Option<&crate::dev::SelectScript>,
) -> bool {
    !script.is_some_and(crate::dev::SelectScript::holds_result)
        && shown >= after
        && (render.end_page_drawn() || render.failed() || shown >= crate::dev::STEP_TIMEOUT)
}

pub mod early;
mod loading;

#[cfg(all(test, feature = "dev-tools"))]
mod prep_tests;

#[cfg(all(test, feature = "dev-tools"))]
mod tests {
    use bms_model::TimeUs;

    use game::Command;

    use super::{IDLE_PARK, until_due, until_fired};
    use bms_model::TimeSource;

    #[test]
    fn a_loading_park_ends_at_its_until() {
        use std::time::Duration;
        let ((near, none, passed), _) =
            crate::tests::on_rig(game::DeviceSettings::default(), |rig, _| {
                let now = rig.clock.now();
                (
                    rig.loading_park_slice(Some(TimeUs(now.0 + 30_000))),
                    rig.loading_park_slice(None),
                    rig.loading_park_slice(Some(TimeUs(now.0 - 1))),
                )
            });
        assert!(near <= Duration::from_millis(30), "{near:?}");
        assert!(near < IDLE_PARK, "{near:?}");
        assert_eq!(none, IDLE_PARK);
        assert_eq!(passed, Duration::ZERO);
    }

    mod preparation {
        use std::sync::Arc;
        use std::time::{Duration, Instant};

        use game::Rig as _;
        use skin_beatoraja::JudgeClass;
        use skin_beatoraja::vm_hooks;

        use crate::imports::facts::tests::loaded;
        use crate::imports::tests as imports;
        use crate::play::{PrepStage, ResultEntry};
        use crate::render_side::ScreenError;
        use crate::render_side::tests::{Installers, bundle};
        use crate::result_skin::tests as result;
        use crate::result_skin::{ResultSkin, ResultStart};

        fn settings() -> game::Settings {
            game::Settings {
                device: game::DeviceSettings::default(),
                player: game::PlayerSettings::default(),
            }
        }

        fn render(loaded: &game::Loaded) -> crate::render_side::RenderLink {
            Installers::default().spawn(&Arc::new(loaded.chart().clone()), &bundle())
        }

        fn stage<'r>(rig: &'r crate::play::PlayerRig<'_>) -> Option<&'r PrepStage> {
            rig.prep.as_ref().map(|p| &p.stage)
        }

        fn pending_play(body: &str) -> (tempfile::TempDir, crate::imports::PendingSkin) {
            let r = crate::render_common::offscreen(1_920, 1_080);
            let t = imports::target(&r);
            let dir = imports::lua_skin(body);
            let (p, _) = imports::pending(imports::play(
                &imports::choice(dir.path(), "play.luaskin"),
                &t,
            ));
            (dir, crate::imports::PendingSkin::new(p))
        }

        #[test]
        fn a_rig_shut_down_mid_specialization_settles_its_job() {
            let _serial = imports::serial();
            let (_dir, skin) = pending_play("if ms.number(96) == 12 then while true do end end");
            let loaded = loaded("#PLAYLEVEL 12\n", "tapestry");
            let base = vm_hooks::live();
            let before = imports::jobs_counted();
            let (began, _) =
                super::super::super::tests::on_rig_with(settings(), render(&loaded), |rig, _| {
                    rig.pending = Some(skin);
                    let _handle = rig.begin_preparation(&loaded, loaded.prep_key());
                    matches!(stage(rig), Some(PrepStage::Skin(_)))
                });
            assert!(began, "the specialization runs");
            let after = imports::jobs_counted();
            assert_eq!((after.0 - before.0, after.1 - before.1), (1, 1));
            assert_eq!(vm_hooks::live(), base);
        }

        #[test]
        fn a_discarded_preparation_keeps_its_finished_specialization() {
            let _serial = imports::serial();
            let r = crate::render_common::offscreen(1_920, 1_080);
            let t = imports::target(&r);
            let dir = imports::class_skin();
            let (p, _) = imports::pending(imports::play(
                &imports::choice(dir.path(), "play.luaskin"),
                &t,
            ));
            let loaded = loaded("#RANK 2\n", "tapestry");
            let before = imports::jobs_counted();
            let ((ran, reused), _) =
                super::super::super::tests::on_rig_with(settings(), render(&loaded), |rig, _| {
                    rig.pending = Some(crate::imports::PendingSkin::new(p));
                    let _first = rig.begin_preparation(&loaded, loaded.prep_key());
                    let ran = matches!(stage(rig), Some(PrepStage::Skin(_)));
                    let deadline = Instant::now() + Duration::from_secs(10);
                    while !matches!(stage(rig), Some(PrepStage::Skin(job)) if job.finished())
                        && Instant::now() < deadline
                    {
                        std::thread::sleep(Duration::from_millis(1));
                    }
                    rig.discard_attempt();
                    let _second = rig.begin_preparation(&loaded, loaded.prep_key());
                    (ran, !matches!(stage(rig), Some(PrepStage::Skin(_))))
                });
            assert!(ran, "the first preparation runs the specialization");
            assert!(reused, "the second reuses it");
            assert_eq!(imports::jobs_counted().0 - before.0, 1);
        }

        fn until(done: impl Fn() -> bool) {
            let end = Instant::now() + Duration::from_secs(20);
            while !done() {
                assert!(Instant::now() < end, "never came");
                std::thread::sleep(Duration::from_millis(1));
            }
        }

        struct LetGo;

        impl Drop for LetGo {
            fn drop(&mut self) {
                imports::hold_exit(false);
                crate::dev::hold_result_settles(false);
            }
        }

        fn staged_skin() -> (tempfile::TempDir, ResultSkin, game::Loaded) {
            let d = result::skin(
                "",
                "{ { id = \"dot\", src = \"s\", x = 0, y = 0, w = 8, h = 8 } }",
            );
            let p = result::pending(d.path(), result::LIMITS);
            let mut rs = ResultSkin::new(Some(ResultStart::Pending(p)));
            result::staged_at(&mut rs, 12, JudgeClass::Normal);
            (d, rs, loaded("#PLAYLEVEL 12\n", "tapestry"))
        }

        #[test]
        fn the_idle_wait_lands_a_layout_whose_thread_still_ends() {
            use std::sync::atomic::Ordering;
            let _serial = imports::serial();
            let (_d, rs, loaded) = staged_skin();
            let ((landed, kept), _) =
                super::super::super::tests::on_rig_with(settings(), render(&loaded), |rig, _| {
                    let _let_go = LetGo;
                    rig.result_skin = rs;
                    rig.result_skin.set_wake(rig.controls.game_thread());
                    let relooked = Arc::clone(&rig.relooked);
                    imports::hold_exit(true);
                    rig.result_skin.request(result::view(5));
                    let far = bms_model::TimeUs(rig.now().0 + 60_000_000);
                    let landed = std::thread::scope(|s| {
                        s.spawn(|| {
                            let _let_go = LetGo;
                            until(|| relooked.load(Ordering::SeqCst));
                            imports::hold_exit(false);
                        });
                        loop {
                            assert!(rig.now().0 < far.0, "the outcome never came in");
                            rig.idle_wait(far);
                            if !rig.result_skin.has_job() || rig.result_skin.landing() {
                                break;
                            }
                        }
                        !rig.result_skin.has_job() && rig.now().0 < far.0
                    });
                    imports::hold_exit(true);
                    rig.result_skin.request(result::view(7));
                    until(|| imports::exit_waiting() == 1);
                    rig.idle_wait(bms_model::TimeUs(rig.now().0 + 50_000));
                    let kept = rig.result_skin.has_job() && rig.result_skin.landing();
                    imports::hold_exit(false);
                    rig.result_skin.settle(|| false);
                    (landed, kept)
                });
            assert!(
                landed,
                "landed after its thread's release, woken by the job"
            );
            assert!(kept, "given up at the deadline, the job kept");
        }

        #[test]
        fn an_acknowledgement_during_the_relooks_starts_at_once() {
            use std::sync::atomic::Ordering;
            let _serial = imports::serial();
            let (_d, rs, loaded) = staged_skin();
            let (started, _) =
                super::super::super::tests::on_rig_with(settings(), render(&loaded), |rig, _| {
                    let _let_go = LetGo;
                    rig.result_skin = rs;
                    rig.result_skin.set_wake(rig.controls.game_thread());
                    let number = rig.render.enter_result_entry(rig.controls.game_thread());
                    rig.result_entry = Some(ResultEntry {
                        number,
                        cleared: true,
                        due: true,
                        shown: true,
                    });
                    let relooked = Arc::clone(&rig.relooked);
                    let started = Arc::clone(&rig.result_started);
                    let acknowledge = rig.render.result_acknowledger();
                    imports::hold_exit(true);
                    rig.result_skin.request(result::view(5));
                    let far = bms_model::TimeUs(rig.now().0 + 60_000_000);
                    std::thread::scope(|s| {
                        let render = s.spawn(|| {
                            let _let_go = LetGo;
                            until(|| relooked.load(Ordering::SeqCst));
                            acknowledge(number);
                            let end = Instant::now() + Duration::from_secs(5);
                            while !started.load(Ordering::SeqCst) && Instant::now() < end {
                                std::thread::sleep(Duration::from_millis(1));
                            }
                            let at_once = started.load(Ordering::SeqCst);
                            imports::hold_exit(false);
                            at_once
                        });
                        while rig.result_skin.has_job() {
                            assert!(rig.now().0 < far.0, "the layout never landed");
                            rig.idle_wait(far);
                        }
                        render.join().unwrap()
                    })
                });
            assert!(started, "started while the layout's thread was held");
        }

        #[test]
        fn an_acknowledgement_is_read_before_the_results_status() {
            use std::sync::atomic::Ordering;
            let _serial = imports::serial();
            let loaded = loaded("#PLAYLEVEL 12\n", "tapestry");
            let (started, _) =
                super::super::super::tests::on_rig_with(settings(), render(&loaded), |rig, _| {
                    let number = rig.render.enter_result_entry(rig.controls.game_thread());
                    rig.result_entry = Some(ResultEntry {
                        number,
                        cleared: true,
                        due: true,
                        shown: true,
                    });
                    let parked = Arc::clone(&rig.park_probe);
                    parked.store(false, Ordering::SeqCst);
                    let started = Arc::clone(&rig.result_started);
                    let acknowledge = rig.render.result_acknowledger();
                    let hold = rig.render.result_status_hold();
                    let far = bms_model::TimeUs(rig.now().0 + 20_000_000);
                    std::thread::scope(|s| {
                        let render = s.spawn(|| {
                            until(|| parked.load(Ordering::SeqCst));
                            let mut at_once = false;
                            hold(&mut || {
                                acknowledge(number);
                                let end = Instant::now() + Duration::from_secs(5);
                                while !started.load(Ordering::SeqCst) && Instant::now() < end {
                                    std::thread::sleep(Duration::from_millis(1));
                                }
                                at_once = started.load(Ordering::SeqCst);
                            });
                            at_once
                        });
                        rig.idle_wait(far);
                        render.join().unwrap()
                    })
                });
            assert!(started, "started while the result's status was held");
        }

        #[test]
        fn a_close_during_the_relooks_settles_at_once() {
            use std::sync::atomic::Ordering;
            let _serial = imports::serial();
            let (_d, rs, loaded) = staged_skin();
            let (held, _) =
                super::super::super::tests::on_rig_with(settings(), render(&loaded), |rig, _| {
                    let _let_go = LetGo;
                    rig.result_skin = rs;
                    rig.result_skin.set_wake(rig.controls.game_thread());
                    let relooked = Arc::clone(&rig.relooked);
                    let controls = rig.controls;
                    imports::hold_exit(true);
                    crate::dev::hold_result_settles(true);
                    rig.result_skin.request(result::view(5));
                    let far = bms_model::TimeUs(rig.now().0 + 60_000_000);
                    std::thread::scope(|s| {
                        let closer = s.spawn(|| {
                            let _let_go = LetGo;
                            until(|| relooked.load(Ordering::SeqCst));
                            controls.close();
                            until(crate::dev::result_settle_holding);
                            let held = imports::exit_waiting() == 1;
                            crate::dev::hold_result_settles(false);
                            imports::hold_exit(false);
                            held
                        });
                        while !rig.controls.quitting() {
                            assert!(rig.now().0 < far.0, "the close never came");
                            rig.idle_wait(far);
                        }
                        closer.join().unwrap()
                    })
                });
            assert!(held, "the settlement began while the thread was still held");
        }

        #[test]
        fn a_discarded_preparation_hands_the_image_stages_images_back() {
            let _serial = imports::serial();
            let d = result::skin(
                "if ms.number(96) == 13 then while true do end end",
                "{ { id = \"dot\", src = \"s\", x = 0, y = 0, w = 8, h = 8 } }",
            );
            let p = result::pending(d.path(), result::LIMITS);
            let mut rs = ResultSkin::new(Some(ResultStart::Pending(p)));
            result::staged_at(&mut rs, 12, JudgeClass::Normal);
            assert!(rs.image().is_some(), "the probe's images");
            let loaded = loaded("#PLAYLEVEL 13\n", "tapestry");
            let ((ran, back), _) =
                super::super::super::tests::on_rig_with(settings(), render(&loaded), |rig, _| {
                    rig.result_skin = rs;
                    let _handle = rig.begin_preparation(&loaded, loaded.prep_key());
                    let ran = matches!(stage(rig), Some(PrepStage::Image(..)));
                    rig.discard_attempt();
                    (ran, rig.result_skin.image().is_some())
                });
            assert!(ran, "the image stage runs");
            assert!(back, "its images handed back");
        }

        #[test]
        fn a_foreign_or_late_poll_keeps_the_preparation() {
            let loaded = loaded("", "tapestry");
            let ((foreign, ended, late, ready), _) =
                super::super::super::tests::on_rig_with(settings(), render(&loaded), |rig, _| {
                    let mut handle = rig.begin_preparation(&loaded, loaded.prep_key());
                    let mut other = game::PrepHandle::new(loaded.prep_key(), handle.ticket() + 1);
                    let foreign = matches!(
                        rig.poll_preparation(&mut other, Instant::now()),
                        Err(ScreenError::Lost)
                    );
                    let ended = loop {
                        let until = Instant::now() + Duration::from_millis(10);
                        if let game::PrepPoll::Done(ended) =
                            rig.poll_preparation(&mut handle, until).unwrap()
                        {
                            break ended;
                        }
                    };
                    let late = matches!(
                        rig.poll_preparation(&mut handle, Instant::now()),
                        Err(ScreenError::Lost)
                    );
                    let ready = matches!(rig.ready_attempt(1, &handle), Ok(game::Readiness::Ready));
                    (foreign, ended, late, ready)
                });
            assert!(foreign, "another ticket's poll is lost");
            assert_eq!(ended, game::Preparation::Ready);
            assert!(late, "a poll after the end answers nothing new");
            assert!(ready, "the answered request stays");
        }
    }

    static AWAKE_MS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

    fn awake() -> std::time::Duration {
        std::time::Duration::from_millis(AWAKE_MS.load(std::sync::atomic::Ordering::SeqCst))
    }

    #[test]
    fn the_marker_wait_counts_awake_time_only() {
        use game::InputPump as _;
        use std::sync::atomic::Ordering;
        let controls =
            std::sync::Arc::new(crate::controls::Controls::new(input::QpcClock::start()));
        let (_hook, mut link) = crate::input_side::link(
            std::sync::Arc::clone(&controls),
            crate::input_side::Mode::Clock,
            input::Waker::new().unwrap(),
        );
        link.set_awake(awake);
        let mut pump = super::PlayerPump {
            input: &link,
            tuning: controls.tuning(),
            look: None,
            since: None,
        };
        AWAKE_MS.store(1_000, Ordering::SeqCst);
        assert_eq!(pump.park(), Ok(()));
        std::thread::sleep(std::time::Duration::from_millis(50));
        AWAKE_MS.store(2_999, Ordering::SeqCst);
        assert_eq!(pump.park(), Ok(()), "1.999 s awake");
        AWAKE_MS.store(3_000, Ordering::SeqCst);
        assert_eq!(pump.park(), Err(game::InputWaitError::Timeout));
    }

    #[test]
    fn the_ingress_validation_and_action_hold_the_lock() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};
        let controls = Arc::new(crate::controls::Controls::new(input::QpcClock::start()));
        let (_hook, link) = crate::input_side::link(
            Arc::clone(&controls),
            crate::input_side::Mode::Clock,
            input::Waker::new().unwrap(),
        );
        let device = game::DeviceSettings::default();
        let keys = game::KeyConfigs {
            keyboard: device.keyboard.clone(),
            controller: device.controller.clone(),
            controller_device: None,
        };
        let plan = game::AdjustmentConfig::default()
            .plan(&keys, None, None)
            .unwrap();
        let (mut driver, mut tap, _reader) =
            game::AdjustDriver::new(&plan, game::PlayOptions::default(), 0).unwrap();
        tap.set_activity(Arc::clone(controls.tuning().activity()));
        let mut set = input::SourceSet::new(input::SourceConfig {
            max_devices: 2,
            max_sources: 2,
            max_held: 8,
            queue_capacity: 64,
            max_arrivals: 2,
        })
        .unwrap();
        set.set_presentation_focus(input::PresentationFocus::new());
        set.begin_batch(TimeUs(0));
        set.connect(input::DeviceId(1), input::DeviceKind::Keyboard);
        set.end_batch(TimeUs(1));
        set.set_adjustment(tap);
        set.begin_batch(TimeUs(10));
        for value in [1, 0] {
            set.packet(&input::Packet {
                device: input::DeviceId(1),
                control: eval::ControlId(0x3C),
                value,
                background: false,
            });
        }
        set.end_batch(TimeUs(11));
        let met = Arc::new(AtomicUsize::new(0));
        let held = Arc::new(AtomicUsize::new(0));
        {
            let (met, held, tuning) = (
                Arc::clone(&met),
                Arc::clone(&held),
                Arc::clone(controls.tuning()),
            );
            super::BETWEEN_INGRESS.with_borrow_mut(|f| {
                *f = Some(Box::new(move || {
                    met.fetch_add(1, Ordering::SeqCst);
                    if !tuning.step_free() {
                        held.fetch_add(1, Ordering::SeqCst);
                    }
                }));
            });
        }
        driver.pump(&mut super::PlayerPump {
            input: &link,
            tuning: controls.tuning(),
            look: None,
            since: None,
        });
        super::BETWEEN_INGRESS.with_borrow_mut(|f| *f = None);
        assert!(
            met.load(Ordering::SeqCst) > 0,
            "the meeting point was reached"
        );
        assert_eq!(held.load(Ordering::SeqCst), met.load(Ordering::SeqCst));
        assert!(controls.tuning().step_free());
    }

    struct SyncPump<'a> {
        set: &'a mut input::SourceSet,
        tuning: &'a crate::tuning::LiveTuning,
        now: TimeUs,
    }

    impl game::InputPump for SyncPump<'_> {
        fn request_fence(&mut self, n: u64) {
            let now = self.now;
            self.set.adjustment_mut().unwrap().fence(n, now);
        }
        fn wake(&mut self) {
            self.set.tick_presentation(self.now);
        }
        fn display_offset_us(&self) -> i64 {
            0
        }
        fn with_ingress(&mut self, f: &mut game::IngressDrain<'_>) {
            self.tuning.with_ingress(|word| f(Some(word), &|| {}));
        }
        fn park(&mut self) -> Result<(), game::InputWaitError> {
            Err(game::InputWaitError::Timeout)
        }
    }

    #[test]
    fn a_window_speed_key_queued_in_the_epoch_does_not_act_after_it() {
        use std::sync::Arc;
        for crossing in [true, false] {
            let controls = crate::controls::Controls::new(input::QpcClock::start());
            let device = game::DeviceSettings::default();
            let keys = game::KeyConfigs {
                keyboard: device.keyboard.clone(),
                controller: device.controller.clone(),
                controller_device: None,
            };
            let plan = game::AdjustmentConfig::default()
                .plan(&keys, None, None)
                .unwrap();
            let (mut driver, mut tap, mut reader) =
                game::AdjustDriver::new(&plan, game::PlayOptions::default(), 0).unwrap();
            tap.set_activity(Arc::clone(controls.tuning().activity()));
            let number = |code| {
                plan.bindings
                    .controls
                    .iter()
                    .find(|(c, _)| *c == input::TapControl::Key(eval::ControlId(code)))
                    .map(|&(_, n)| n)
            };
            let [f1, f2] = game::SPEED_KEYS;
            let (window, receiver) = input::window_keys();
            tap.set_window_keys(receiver, [number(f1), number(f2)]);
            controls.set_window_keys(window);
            let mut set = input::SourceSet::new(input::SourceConfig {
                max_devices: 2,
                max_sources: 2,
                max_held: 8,
                queue_capacity: 64,
                max_arrivals: 2,
            })
            .unwrap();
            set.set_presentation_focus(input::PresentationFocus::new());
            set.begin_batch(TimeUs(0));
            set.connect(input::DeviceId(1), input::DeviceKind::Keyboard);
            set.end_batch(TimeUs(1));
            set.set_adjustment(tap);
            let tuning = Arc::clone(controls.tuning());
            fn pump<'a>(
                set: &'a mut input::SourceSet,
                tuning: &'a crate::tuning::LiveTuning,
                at: i64,
            ) -> SyncPump<'a> {
                SyncPump {
                    set,
                    tuning,
                    now: TimeUs(at),
                }
            }
            driver
                .enter_attempt(Some(TimeUs(-2_000_000)), &mut pump(&mut set, &tuning, 2))
                .unwrap();
            let chart = bms_model::ChartBuilder::new(150_000).build().unwrap();
            driver
                .attach(
                    game::AttemptTempo::prepare(&chart, None),
                    TimeUs(-2_000_000),
                    &mut pump(&mut set, &tuning, 3),
                )
                .unwrap();
            driver.pump(&mut pump(&mut set, &tuning, 4));
            let before = reader.read().hispeed;
            if crossing {
                controls.close_epoch();
            }
            controls.window_key(1, input::WindowKeyEvent::Press, false);
            controls.window_key(1, input::WindowKeyEvent::Release, false);
            if crossing {
                controls.open_epoch();
            }
            set.tick_presentation(TimeUs(10_000));
            set.tick_presentation(TimeUs(11_000));
            driver.pump(&mut pump(&mut set, &tuning, 12_000));
            let after = reader.read().hispeed;
            if crossing {
                assert_eq!(after, before, "a key from the epoch acted after it");
            } else {
                assert_ne!(after, before, "the positive control moved nothing");
            }
        }
    }

    #[test]
    fn until_is_due_exactly_at_its_time() {
        let origin = TimeUs(6_000_000);
        let at = TimeUs(2_250_000);
        assert!(!until_due(origin, at, TimeUs(8_249_999)));
        assert!(until_due(origin, at, TimeUs(8_250_000)));
        assert!(!until_due(origin, TimeUs(0), TimeUs(5_999_999)));
        assert!(until_due(origin, TimeUs(0), TimeUs(6_000_000)));
    }

    #[test]
    fn until_fires_once_at_its_time() {
        let origin = TimeUs(6_000_000);
        let mut until = Some((TimeUs(2_250_000), Command::Retry));
        assert_eq!(until_fired(&mut until, None, TimeUs(9_000_000)), None);
        for now in [5_000_000, 7_000_000, 8_249_999] {
            assert_eq!(until_fired(&mut until, Some(origin), TimeUs(now)), None);
        }
        assert!(until.is_some());
        assert_eq!(
            until_fired(&mut until, Some(origin), TimeUs(8_250_000)),
            Some(Command::Retry)
        );
        assert_eq!(until, None);
        assert_eq!(
            until_fired(&mut until, Some(origin), TimeUs(8_250_001)),
            None
        );
    }
}

#[cfg(test)]
#[derive(Debug, Default)]
pub struct RebuildProbe {
    pub rebuilt: std::sync::atomic::AtomicU64,
    pub shown: std::sync::atomic::AtomicU64,
}
