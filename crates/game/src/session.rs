//! The session: one chart played any number of times, through the extension
//! points (design.md "Play Lifecycle", "Extension Boundaries").
//!
//! Each play runs prepare → READY → play → evaluation complete → audio
//! tail → save → result. Retry, quit, focus loss, removal of the last
//! device and suspend abort it from any state: it ends at the watermark the
//! evaluator had already finalized, and what was recorded after it stays in
//! the record unevaluated.
//!
//! Each play has its own timeline: its chart time 0 lies `lead_in` after
//! its READY state starts, and recording opens at READY. The session
//! clock, which the audio output follows, only moves forward across plays.

use std::fmt;
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use ::audio::{AudioOutput, OutputError, ScheduledSound};
use bms_model::{
    Chart, ChartProfile, LnMode, ModelError, PresentationError, Speed, TimeSource, TimeUs,
    VirtualClock,
};
use eval::{ControlId, Evaluator, GaugeState, InputStart, JudgeEvent, Section, Tally};
use input::hid::is_axis;
use input::{Arrival as InputArrival, DeviceKind, InputAdapter, ScriptedInput, SourceSet};
use replay::{
    Arrival, BuildProvenance, ChartRecord, DeviceRecord, EndStatus, Incomplete, PlayRecord,
    PlayType, PresetRecord, ReceiveMethod, SourceRecord, Status, TransformRecord, Versions,
    WakePolicy,
};
use rules::{GaugeKind, GaugeValue, RulePreset};

use crate::attempt::{
    Attempt, NoteEnd, Preparation, PreparationRefusal, ScoreBasis, finish_anchor,
};
use crate::autoplay::{Autoplay, AutoplayError};
use crate::bests::{
    BestKey, BestLookup, BestScore, BestView, PlayerTotals, ProgressLookup, ProgressQuery,
    SavedPlay, TargetPlay, score_target,
};
use crate::live::{Closing, ClosingEnd, InputWaitError, LiveError, Opening, Rig};
use crate::logic::{AbortCause, LogicConfig, LogicError, Record};
use crate::policy::{
    DefaultPolicy, FailureAction, GaugeIndex, NoSessionEvents, SessionEvent, SessionEventSink,
    SessionPolicy, SharedEvents,
};
use crate::practice::{Practice, PracticeError, RESTORE_AHEAD, Reset, Unfit};
use crate::prepare::{BmsIngest, ChartIngest, ChartLabels, ChartTransform, IngestError};
use crate::presets::{PresetChange, Shelf, ShelfError};
use crate::render::PlayView;
use crate::render::RenderSide;
use crate::restore::RestoreError;
use crate::results::{ReEvaluate, ResultContext, ResultExtension, ResultSummary};
use crate::save::{LocalRecords, RecordRef, RecordSink, SaveError};
use crate::seeds::{RunSeeds, SeedSource};
use crate::settings::{DataRoot, DeviceSettings, KeyConfig, PlayerSettings, SettingsError};
use crate::sound::{AudioQueue, RunnerAudio, Wakes};
use rules_toml::PresetFileError;

/// Every extension point the session calls through, each with one
/// implementation in stage 1.
pub struct Parts {
    /// Reads the chart file.
    pub ingest: Box<dyn ChartIngest>,
    /// Transforms the chart before evaluation: every attempt applies it to
    /// the ingested chart with its own seed (design.md "Seeds per
    /// Attempt").
    pub transform: Box<dyn ChartTransform>,
    /// Gives each retry's seed; the first attempt's is taken at the choice
    /// into [`SessionConfig::seed`] (design.md "Seeds per Attempt").
    pub seeds: Box<dyn SeedSource>,
    /// Decides what the evaluator does not.
    pub policy: Box<dyn SessionPolicy>,
    /// Receives screen and play changes.
    pub events: Box<dyn SessionEventSink>,
    /// Summarizes each play.
    pub results: Box<dyn ResultExtension>,
    /// Saves each play's record; `None` for a session that saves nothing
    /// (autoplay), whose records stay in memory for the result.
    pub records: Option<Box<dyn RecordSink>>,
}

impl fmt::Debug for Parts {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Parts")
            .field("transform", &self.transform.id())
            .field("policy", &self.policy.id())
            .finish_non_exhaustive()
    }
}

impl Parts {
    /// The standard parts: BMS ingestion, the player's lane option, the
    /// run's seeds, the default policy showing the player's gauge, no
    /// session events, re-evaluation, and local records under `root`.
    #[must_use]
    pub fn standard(root: &DataRoot, player: &PlayerSettings) -> Self {
        Self {
            records: Some(Box::new(LocalRecords::new(root.records()))),
            ..Self::unsaved(player)
        }
    }

    /// The standard parts without a record sink: nothing a play records is
    /// saved, and each record is still re-evaluated for its result
    /// (design.md "Autoplay").
    #[must_use]
    pub fn unsaved(player: &PlayerSettings) -> Self {
        Self {
            ingest: Box::new(BmsIngest),
            transform: Box::new(player.lane_option.option()),
            seeds: Box::new(RunSeeds),
            policy: Box::new(DefaultPolicy {
                displayed: player.displayed_gauge,
                on_failure: player.on_failure,
            }),
            events: Box::new(NoSessionEvents),
            results: Box::new(ReEvaluate),
            records: None,
        }
    }
}

/// The settings a session runs with.
#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    /// `device.toml`.
    pub device: DeviceSettings,
    /// `player.toml`.
    pub player: PlayerSettings,
}

impl Settings {
    /// Reads both files from `root`; a missing file gives its defaults.
    ///
    /// # Errors
    ///
    /// The first file that exists but cannot be read, then
    /// [`SettingsError::InvalidDevice`] or
    /// [`SettingsError::InvalidPlayer`] for a value that cannot be used
    /// ([`DeviceSettings::validate`], [`PlayerSettings::validate`]).
    pub fn load(root: &DataRoot) -> Result<Self, SettingsError> {
        let s = Self {
            device: crate::settings::load_settings(&root.device_settings())?,
            player: crate::settings::load_settings(&root.player_settings())?,
        };
        s.device.validate().map_err(SettingsError::InvalidDevice)?;
        s.player.validate().map_err(SettingsError::InvalidPlayer)?;
        Ok(s)
    }

    /// Writes both files to `root`, each atomically.
    ///
    /// # Errors
    ///
    /// The first file that cannot be written.
    pub fn save(&self, root: &DataRoot) -> Result<(), SettingsError> {
        crate::settings::save_settings(&root.device_settings(), &self.device)?;
        crate::settings::save_settings(&root.player_settings(), &self.player)
    }
}

/// Fixed choices of a session.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionConfig {
    /// How long READY runs before chart time 0 (design.md "Play
    /// Lifecycle").
    pub lead_in: TimeUs,
    /// How far the clock moves per step.
    pub step: TimeUs,
    /// Where the session clock starts: the audio output's timeline.
    pub start: TimeUs,
    /// Effects the render queue holds.
    pub effects: usize,
    /// The first attempt's seed, taken at the choice, for `#RANDOM` and the
    /// chart transform; each retry takes its own from [`Parts::seeds`]
    /// (design.md "Seeds per Attempt").
    pub seed: u64,
    /// The practice speed the chart is loaded at, as recorded: its times
    /// are real times, so judgment windows and the recording window stay
    /// in real time (design.md "Practice Speed Changes").
    pub speed: Speed,
    /// The app's version, as recorded.
    pub app_version: String,
    /// Which kind of build records.
    pub provenance: BuildProvenance,
    /// How the sources' input is received, as recorded.
    pub receive: ReceiveMethod,
    /// Whether the session plays by itself (design.md "Autoplay"), and
    /// how its key sounds reach the mixer: every play is planned for the
    /// generated keyboard, with the built-in key config
    /// ([`KeyConfig::autoplay`]) and an input offset of 0 whatever the
    /// settings say, and a recording window of exactly its events.
    pub autoplay: Option<AutoKeySounds>,
}

/// How an autoplay session's key sounds reach the mixer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AutoKeySounds {
    /// Scheduled ahead, merged with the BGM, and none sent from judgments:
    /// `play --auto`.
    Scheduled,
    /// Sent from judgments as in a device play, the engine playing the
    /// chart's own BGM: the perfect measurement (design.md "Autoplay").
    #[cfg(feature = "dev-tools")]
    Judged,
}

/// Why a session could not be prepared.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum SessionError {
    /// No ingestion adapter reads the chart file.
    #[error("no adapter reads this chart format")]
    UnsupportedChart(PathBuf),
    /// The configured step does not move the clock forward.
    #[error("a step of {} us does not move the clock", .0.0)]
    InvalidStep(TimeUs),
    /// A file could not be read or written.
    #[error("a file cannot be used: {kind}")]
    Io {
        /// The file.
        path: PathBuf,
        /// The kind of failure.
        kind: io::ErrorKind,
    },
    /// The chart could not be ingested.
    #[error(transparent)]
    Ingest(IngestError),
    /// The preset `player.toml` names cannot be used: it is neither a
    /// built-in nor a user preset, or its file does not load.
    #[error(transparent)]
    Preset(ShelfError),
    /// The chart transform's output breaks a chart invariant
    /// ([`Chart::validate`]).
    #[error("the transformed chart is invalid")]
    Transform(#[source] ModelError),
    /// The chart transform's output has broken links between its notes,
    /// bar lines and timeline ([`Chart::validate_presentation_links`]).
    #[error("the transformed chart's timeline links are invalid")]
    TransformLinks(#[source] Box<PresentationError>),
    /// The chart cannot be presented at the speed it is loaded at
    /// ([`Chart::validate_presentation`]): two note endpoints sound at one
    /// µs at different positions (design.md "Chart Model", "Timeline"). Play
    /// is refused before anything is prepared for it; reading the chart for
    /// analysis is not ([`Loaded::chart_at`], [`ChartSource::read`]).
    #[error("the chart cannot be played at {}% speed", .speed.twentieths() * 5)]
    Presentation {
        /// The speed it was loaded at.
        speed: Speed,
        /// Where its endpoints conflict.
        #[source]
        reason: Box<PresentationError>,
    },
    /// The chart file is no longer the one loaded: its SHA-256 changed, so
    /// it is not read again at another speed. Opening it anew loads it.
    #[error("the chart file changed since it was loaded; open it again")]
    ChartChanged(PathBuf),
    #[error("the chart is no longer the one the replay played")]
    ReplayChart,
    #[error("an autoplay session plays no replay")]
    ReplayInAutoplay,
    #[error("the record's lead-in is not this player's")]
    ReplayLeadIn,
    #[error("the record's evaluation stops before the chart's end")]
    ReplayUnfinished,
    #[error("the record cannot be played back")]
    ReplayPlan(#[source] LogicError),
}

fn playback_admits(
    chart: &Chart,
    playback: &crate::Playback,
    effects: usize,
) -> Result<TimeUs, LogicError> {
    let device = playback.record.devices.profile();
    let inputs = playback.inputs();
    let probe = Evaluator::new(
        chart,
        &playback.preset,
        playback.record.ln_mode,
        &device,
        &InputStart::default(),
        None,
        0,
    )
    .map_err(LogicError::Eval)?;
    let r = Reservation::from_probe(&probe, chart, &device, effects)
        .with_playback(playback.feed_bytes());
    if !r.fits(inputs) {
        return Err(LogicError::RecordingTooLarge {
            needed: inputs,
            allowed: r.capacity(),
            section: false,
        });
    }
    Ok(probe.final_deadline())
}

/// A full play's finish anchor on `chart` and its finish point, for an
/// autoplay session when `autoplay`: the one place a load computes both.
fn finish_of(chart: &Chart, autoplay: bool) -> (TimeUs, TimeUs) {
    let anchor = finish_anchor(chart, autoplay);
    (anchor, crate::finish_point(anchor))
}

/// Play's admission of a chart read at `speed` (design.md "Chart Model",
/// "Timeline"): one playhead can present it. Checked before a loaded chart
/// is stored, first or at a new speed, so a refusal leaves everything as
/// it was.
fn admit(chart: &Chart, speed: Speed) -> Result<(), SessionError> {
    chart
        .validate_presentation()
        .map_err(|reason| SessionError::Presentation {
            speed,
            reason: Box::new(reason),
        })
}

fn io_error(path: &Path) -> impl FnOnce(io::Error) -> SessionError + '_ {
    move |e| SessionError::Io {
        path: path.to_owned(),
        kind: e.kind(),
    }
}

/// A system control, at a time on the play's timeline.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command {
    /// Start the chart over.
    Retry,
    /// Leave the chart.
    Quit,
    /// The system suspends.
    Suspend,
}

impl Command {
    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    pub(crate) const fn cause(self) -> AbortCause {
        match self {
            Self::Retry => AbortCause::Retry,
            Self::Quit => AbortCause::Quit,
            Self::Suspend => AbortCause::Suspend,
        }
    }
}

/// A command on the result screen, separate from the in-play [`Command`]
/// (design.md "Play Lifecycle").
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MenuCommand {
    /// Play the chart again.
    Retry,
    /// Leave the chart.
    Back,
    /// Show the result under the next preset; the play preset is unchanged.
    NextPreset,
    /// Show the result under the previous preset; the play preset is
    /// unchanged.
    PrevPreset,
    /// Emphasize the view's next listed gauge in its graph (design.md
    /// "Play Lifecycle", a view shows); it never leaves or retries.
    NextGauge,
    SaveSlot(crate::ReplaySlot),
}

/// What one play receives: device input and system controls, both on the
/// play's timeline (chart time; READY starts at `-lead_in`).
/// Script items before READY bootstrap the devices: connections and
/// controls held before recording opens.
#[derive(Debug)]
pub struct PlayScript {
    /// The device input.
    pub input: ScriptedInput,
    /// System controls, in time order.
    pub commands: Vec<(TimeUs, Command)>,
}

/// How a play ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlayEnd {
    /// Evaluation completed.
    Completed,
    /// The play was aborted before completing.
    Aborted(AbortCause),
}

/// A play's Closing (design.md "Play Lifecycle", Closing), on the play
/// clock.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ClosingReport {
    /// Where it started: the play time the lifecycle entered it, which
    /// the `failed` timer starts from.
    pub started_at: TimeUs,
    /// The play time of the wake that ended it.
    pub ended_at: TimeUs,
    /// How it ended.
    pub end: ClosingEnd,
}

/// What happened in one play.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlayReport {
    /// The play's number in the session, from 1.
    pub attempt: u32,
    pub seeded: bool,
    /// How the play ended.
    pub end: PlayEnd,
    /// What ended the audio tail of a completed play early, if anything;
    /// the play stays complete.
    pub tail_cut: Option<AbortCause>,
    /// Whether the player skipped the rest of a completed play's audio
    /// tail to its result; the play stays complete.
    pub tail_skipped: bool,
    /// The play's Closing, if it entered one (design.md "Play Lifecycle",
    /// Closing): the play stays aborted with its cause.
    pub closing: Option<ClosingReport>,
    /// Why the preset file changed at this retry but was not used; the
    /// previous preset played instead.
    pub reload_error: Option<PresetFileError>,
    /// The audio output's failure, if it stopped the play.
    pub output_error: Option<OutputError>,
    /// The input thread's failure, if it ended the play, its recording or
    /// its tail.
    pub input_error: Option<InputWaitError>,
    /// The live event stream.
    pub live: Vec<JudgeEvent>,
    /// The live totals.
    pub tally: Tally,
    /// The gauge the policy shows.
    pub displayed_gauge: GaugeIndex,
    /// The record, unless the play ended before anything was finalized.
    pub record: Option<PlayRecord>,
    /// Where the record was saved, or why it was not; `None` when there is
    /// no record or the session saves nothing.
    pub saved: Option<Result<RecordRef, SaveError>>,
    /// The result extension's summary of a recorded play.
    pub result: Option<ResultSummary>,
    /// The play's standing against its personal best, as the record sink
    /// answered ([`RecordSink::after_result`]); `None` when it says
    /// nothing, or there is no sink, record or summary.
    pub best: Option<BestView>,
    /// The preset the play was evaluated under: after a reload at a
    /// retry, the new one.
    pub preset: RulePreset,
}

impl PlayReport {
    /// Whether the attempt was played: `false` for a capture cancelled
    /// before playback (design.md "Play Lifecycle", ending without a
    /// played attempt).
    #[must_use]
    pub fn played(&self) -> bool {
        self.record.as_ref().is_none_or(PlayRecord::played)
    }
}

/// A loaded chart, its preset and settings, before audio is attached: the
/// sound bank is built from [`Loaded::chart`].
///
/// It also holds what every play of the chart shares, whichever driver
/// runs the plays: [`Session::play`] headlessly, or the game's threads.
/// Each play goes [`begin_play`](Self::begin_play) →
/// [`plan`](Self::plan) once recording has opened → [`admitted`](Self::admitted)
/// once its logic step is built → evaluation →
/// [`finish_play`](Self::finish_play).
#[derive(Debug)]
pub struct Loaded {
    root: DataRoot,
    settings: Settings,
    config: SessionConfig,
    parts: Parts,
    /// The chart's file, read again at another speed.
    path: PathBuf,
    /// The coming or current attempt's chart: the ingested chart arranged
    /// by the transform with the attempt's seed.
    chart: Chart,
    /// The ingested chart of the draw, before the transform, which every
    /// attempt's transform starts from (design.md "Seeds per Attempt");
    /// `None` under the pass-through, whose output is `chart` itself.
    ingested: Option<Chart>,
    /// The seed chose how the chart resolved
    /// ([`Ingested::seeded`](crate::Ingested::seeded)).
    seeded: bool,
    bytes: Option<Arc<[u8]>>,
    redrawn: bool,
    /// The seed `chart` was drawn with: the choice's, then each retry's.
    seed: u64,
    /// Whether the coming attempt's draw is made: at the load (the
    /// choice's seed), and from a retry's [`arrange`](Self::arrange) until
    /// [`begin_play`](Self::begin_play) takes it; a withdrawn attempt
    /// leaves it to the attempt that replaces it.
    drawn: bool,
    /// How many draws changed the chart since the load, which a
    /// preparation's key reads ([`prep_key`](Self::prep_key)).
    draws: u64,
    /// A draw changed the chart since the rig last took it
    /// ([`take_rearranged`](Self::take_rearranged)): the screen's chart is
    /// another.
    rearranged: bool,
    /// A full play's finish anchor on `chart`, computed when it is read
    /// ([`finish_anchor`]), so completion reads it without allocating.
    finish_anchor: TimeUs,
    /// Its finish point ([`crate::finish_point`]), computed with it: what
    /// the attempt's readouts end at and the hold starts from.
    finish: TimeUs,
    chart_record: ChartRecord,
    /// The chart's labels, from the ingestion that read `chart`.
    labels: ChartLabels,
    warnings: Vec<String>,
    preset: RulePreset,
    shelf: Shelf,
    /// The chosen file's standing error when the chart loaded, which its
    /// first play reports: the shelf plays its last good version.
    first_error: Option<PresetFileError>,
    attempt: u32,
    /// The coming play is prepared before it begins (the loading state's
    /// first attempt): until [`begin_play`](Self::begin_play) numbers it,
    /// [`attempt`](Self::attempt) gives the number it will have.
    ahead: bool,
    /// Where the session events go, out of the parts so a play can report
    /// its start while its logic step borrows the chart.
    events: SharedEvents,
    /// The practice set up, with its section in the chart's real time:
    /// each play is then a round of it.
    practice: Option<(Practice, Section)>,
    /// The play preset the practice was checked under: a round under
    /// another refits it first ([`refit_practice`](Self::refit_practice)).
    practiced: Option<RulePreset>,
    /// The gauges' initial values the last fit to the play preset gave, in
    /// its order, whether or not the section passed its check: what the
    /// practice page shows ([`initial_gauge`](Self::initial_gauge)).
    fitted: Option<Vec<GaugeValue>>,
    /// The gauge the policy shows in the coming attempt, resolved once
    /// per attempt under its play preset ([`displayed`](Self::displayed)).
    displayed: GaugeIndex,
    /// Each gauge a fit since the practice page's Start found gone, with
    /// the gauge the page shows in its place
    /// ([`replacement`](Self::replacement)).
    lost: Vec<(String, Option<String>)>,
    /// The loaded chart's identity, which a preparation's key reads: each
    /// load is another ([`prep_key`](Self::prep_key)).
    generation: u64,
    /// The chart's 1× profile as its ingestion built it, kept unchanged
    /// for the load: a speed change reads the same file, seed and
    /// transform, whose 1× profile is the same.
    profile: Arc<ChartProfile>,
    /// The whole chart's MAIN tempo, computed once when the chart loaded
    /// from its original tempos, so a speed change keeps it; `None` when
    /// its histogram is refused.
    main: Option<bms_model::Tempo>,
    /// The play's best and target, read for it once
    /// ([`read_score`](Self::read_score)).
    score: ScoreBasis,
    /// The play's best paced by its play, read with its best.
    pace: Option<Arc<[u32]>>,
    /// The coming play's best and its pace as read, under the play
    /// preset's SHA-256: kept until that play is finished, so a loading
    /// opening that begins the same play again, or prepares it before it
    /// begins, reads no more ([`finish_play`](Self::finish_play) forgets
    /// it).
    coming: Option<Coming>,
    playback: Option<Arc<crate::Playback>>,
}

/// The coming play's best as read ([`Loaded::read_score`]).
#[derive(Debug)]
struct Coming {
    /// The play preset's SHA-256 it was read under.
    preset: [u8; 32],
    /// The best.
    best: BestLookup,
    /// Its pace.
    pace: Option<Arc<[u32]>>,
}

/// The identity of the next chart loaded.
static GENERATIONS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// What one read of a chart's file gave: the chart, its record, its labels,
/// its 1× profile and what the loader skipped or assumed, all from one
/// ingestion.
pub(crate) struct ReadChart {
    chart: Chart,
    /// The chart before the transform; `None` under the pass-through.
    ingested: Option<Chart>,
    /// [`Ingested::seeded`](crate::Ingested::seeded).
    seeded: bool,
    bytes: Option<Arc<[u8]>>,
    record: ChartRecord,
    labels: ChartLabels,
    profile: ChartProfile,
    warnings: Vec<String>,
}

/// A loaded chart's file, the seed it was read with and its SHA-256
/// ([`Loaded::source`]): what reads the chart again away from its session,
/// with parts of its own.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChartSource {
    path: PathBuf,
    seed: u64,
    sha256: [u8; 32],
}

impl ChartSource {
    /// The chart at `path`, read with `seed`, whose file's SHA-256 is
    /// `sha256`.
    #[must_use]
    pub const fn new(path: PathBuf, seed: u64, sha256: [u8; 32]) -> Self {
        Self { path, seed, sha256 }
    }

    /// The chart's file.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The chart read again from its file at `speed`, with `parts`'
    /// ingestion and transform and the seed it was loaded with, as
    /// [`Loaded::chart_at`] reads it.
    ///
    /// # Errors
    ///
    /// [`SessionError::ChartChanged`] when the file's SHA-256 is not the
    /// one loaded, and what reading it refuses.
    pub fn read(&self, parts: &Parts, speed: Speed) -> Result<Chart, SessionError> {
        self.read_with(parts, speed).map(|read| read.chart)
    }

    /// [`read`](Self::read), with the chart's record and warnings.
    fn read_with(&self, parts: &Parts, speed: Speed) -> Result<ReadChart, SessionError> {
        self.read_by(&*parts.ingest, &*parts.transform, speed)
    }

    /// [`read_with`](Self::read_with) through `ingest` and `transform`.
    fn read_by(
        &self,
        ingest: &dyn ChartIngest,
        transform: &dyn ChartTransform,
        speed: Speed,
    ) -> Result<ReadChart, SessionError> {
        let read = Loaded::read_chart(&self.path, self.seed, speed, ingest, transform)?;
        if read.record.identity.sha256 != self.sha256 {
            return Err(SessionError::ChartChanged(self.path.clone()));
        }
        Ok(read)
    }
}

/// What reads a loaded chart again away from the game thread: its source
/// with the session's configured ingestion and transform, both `Sync`
/// ([`Loaded::reader`]). A load's worker reads through it, the session's
/// other parts staying on the game thread.
#[derive(Clone)]
pub struct ChartReader<'a> {
    source: ChartSource,
    ingest: &'a dyn ChartIngest,
    transform: &'a dyn ChartTransform,
}

impl fmt::Debug for ChartReader<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ChartReader")
            .field("source", &self.source)
            .finish_non_exhaustive()
    }
}

impl ChartReader<'_> {
    /// The chart read again at `speed`, as [`ChartSource::read`] reads it.
    ///
    /// # Errors
    ///
    /// [`SessionError::ChartChanged`] when the file's SHA-256 is not the
    /// one loaded, and what reading it refuses.
    pub fn read(&self, speed: Speed) -> Result<Chart, SessionError> {
        self.read_with(speed).map(|read| read.chart)
    }

    /// [`read`](Self::read), with the chart's record and warnings.
    pub(crate) fn read_with(&self, speed: Speed) -> Result<ReadChart, SessionError> {
        self.source.read_by(self.ingest, self.transform, speed)
    }
}

/// A chart's load before its read: the session's settings and parts and
/// the lent shelf, checked, waiting for the chart that a worker reads
/// through [`reader`](Self::reader) ([`read_for_load`]).
pub(crate) struct PendingLoad {
    root: DataRoot,
    settings: Settings,
    config: SessionConfig,
    parts: Parts,
    events: SharedEvents,
    shelf: Shelf,
    playback: Option<Arc<crate::Playback>>,
}

impl PendingLoad {
    /// Checks what a load needs before its read: a positive step, and the
    /// shelf. A refusal hands the shelf back with its reason.
    pub(crate) fn new(
        root: DataRoot,
        settings: Settings,
        config: SessionConfig,
        parts: Parts,
        events: SharedEvents,
        mut shelf: Shelf,
    ) -> Result<Self, Box<(SessionError, Shelf)>> {
        if config.step.0 <= 0 {
            return Err(Box::new((SessionError::InvalidStep(config.step), shelf)));
        }
        shelf.check();
        Ok(Self {
            root,
            settings,
            config,
            parts,
            events,
            shelf,
            playback: None,
        })
    }

    pub(crate) fn with_playback(mut self, playback: Option<Arc<crate::Playback>>) -> Self {
        self.playback = playback;
        self
    }

    /// The session's configuration.
    pub(crate) const fn config(&self) -> &SessionConfig {
        &self.config
    }

    /// The configured ingestion and transform, for the read's worker.
    pub(crate) fn reader(&self) -> (&dyn ChartIngest, &dyn ChartTransform) {
        (&*self.parts.ingest, &*self.parts.transform)
    }

    /// The shelf back, the load given up.
    pub(crate) fn into_shelf(self) -> Shelf {
        self.shelf
    }

    /// The session of `chart_path`, from what its read gave; a refusal
    /// hands the shelf back with its reason.
    pub(crate) fn finish(
        self,
        chart_path: &Path,
        read: Result<ReadChart, SessionError>,
    ) -> Result<Loaded, Box<(SessionError, Shelf)>> {
        let Self {
            root,
            settings,
            config,
            parts,
            events,
            shelf,
            playback,
        } = self;
        let read = read.and_then(|r| match &playback {
            Some(p) if !p.plays(&r.record.identity) => Err(SessionError::ReplayChart),
            Some(p) => match playback_admits(&r.chart, p, config.effects) {
                Err(e) => Err(SessionError::ReplayPlan(e)),
                Ok(end) if p.record.status.finalized < end => Err(SessionError::ReplayUnfinished),
                Ok(_) => Ok(r),
            },
            None => Ok(r),
        });
        match read {
            Ok(ReadChart {
                chart,
                ingested,
                seeded,
                bytes,
                record: chart_record,
                labels,
                profile,
                warnings,
            }) => {
                events.on_event(&SessionEvent::Load);
                let main = crate::tempo::whole_main(&chart, crate::MAIN_HISTOGRAM_LIMIT).ok();
                let (anchor, finish) = finish_of(&chart, config.autoplay.is_some());
                let preset = playback
                    .as_ref()
                    .map_or_else(|| shelf.chosen().clone(), |p| p.preset.clone());
                let displayed = resolve_displayed(parts.policy.as_ref(), &preset);
                Ok(Loaded {
                    root,
                    settings,
                    config,
                    parts,
                    path: chart_path.to_owned(),
                    finish_anchor: anchor,
                    finish,
                    seed: chart_record.random_seed,
                    chart,
                    ingested,
                    seeded,
                    bytes,
                    redrawn: false,
                    drawn: true,
                    draws: 0,
                    rearranged: false,
                    chart_record,
                    labels,
                    warnings,
                    preset,
                    displayed,
                    first_error: shelf.chosen_error().cloned(),
                    shelf,
                    attempt: 0,
                    ahead: false,
                    events,
                    practice: None,
                    practiced: None,
                    fitted: None,
                    lost: Vec::new(),
                    generation: GENERATIONS
                        .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
                        .wrapping_add(1),
                    profile: Arc::new(profile),
                    main,
                    score: ScoreBasis::default(),
                    pace: None,
                    coming: None,
                    playback,
                })
            }
            Err(e) => Err(Box::new((e, shelf))),
        }
    }
}

/// `ingested` arranged by `transform` with `seed`, checked (design.md
/// "Seeds per Attempt"): the arrangement, and the ingested chart it came
/// from, kept for the next attempt's draw unless the transform is the
/// pass-through, whose arrangement is the ingested chart itself.
fn arranged(
    transform: &dyn ChartTransform,
    ingested: Chart,
    seed: u64,
) -> Result<(Chart, Option<Chart>), SessionError> {
    let (chart, kept) = if transform.id() == chart_transform::PASSTHROUGH {
        (ingested, None)
    } else {
        (transform.apply(ingested.clone(), seed), Some(ingested))
    };
    // Rendering culls by position and evaluation walks lanes in time
    // order: a transform must keep both orders (design.md "Chart Model").
    chart.validate().map_err(SessionError::Transform)?;
    chart
        .validate_presentation_links()
        .map_err(|e| SessionError::TransformLinks(Box::new(e)))?;
    Ok((chart, kept))
}

/// Reads `chart_path` with `config`'s seed and speed through `ingest` and
/// `transform`, and admits it at that speed: a load's read, which a worker
/// runs away from the game thread.
pub(crate) fn read_for_load(
    chart_path: &Path,
    config: &SessionConfig,
    ingest: &dyn ChartIngest,
    transform: &dyn ChartTransform,
) -> Result<ReadChart, SessionError> {
    Loaded::read_chart(chart_path, config.seed, config.speed, ingest, transform)
        .and_then(|read| admit(&read.chart, config.speed).map(|()| read))
}

/// The start of one play: its number, and whether the preset file it
/// should have reloaded was refused.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlayStart {
    /// The play's number in the session, from 1.
    pub attempt: u32,
    /// Why the preset file changed at this retry but was not used; the
    /// previous preset plays instead.
    pub reload_error: Option<PresetFileError>,
}

/// What one play is sized and evaluated with, once its participating
/// sources are known.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlayPlan {
    /// The device profile, indexed by source id.
    pub device: eval::DeviceProfile,
    /// The logic step's sizes: the recording window's capacity (design.md
    /// "Recording Capacity").
    pub logic: LogicConfig,
    /// The recording window the capacity is sized for: from the opening
    /// (READY, or a round's lead-in) to the final deadline of the
    /// chart or of the round's section, before the input-offset allowance.
    pub window: TimeUs,
}

/// How one play went, as its driver saw it: what
/// [`Loaded::finish_play`] turns into the record, the saved file and the
/// result.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlayOutcome {
    /// From [`Loaded::begin_play`].
    pub start: PlayStart,
    /// How the play ended.
    pub end: PlayEnd,
    /// What ended the audio tail of a completed play early, if anything.
    pub tail_cut: Option<AbortCause>,
    /// Whether the player skipped the rest of the audio tail to the
    /// result.
    pub tail_skipped: bool,
    /// The audio output's failure, if it stopped the play or its tail.
    pub output_error: Option<OutputError>,
    /// The input thread's failure, if it ended the play, its recording or
    /// its tail.
    pub input_error: Option<InputWaitError>,
    /// The live event stream.
    pub live: Vec<JudgeEvent>,
    /// The play view after the last step.
    pub view: PlayView,
    /// What the logic step recorded.
    pub record: Record,
    /// The participating sources' kinds, indexed by source id.
    pub kinds: Vec<DeviceKind>,
    /// Devices that arrived while recording was open.
    pub arrivals: Vec<InputArrival>,
    /// How many axis values each source reported outside the range their
    /// conversion uses, by source id; recorded with the source.
    pub axis_out_of_range: Vec<u64>,
    /// Why the record may be incomplete. Suspend is set by
    /// [`Loaded::finish_play`] from `end`.
    pub incomplete: Incomplete,
    /// Why the attempt ended before its READY candidate's transport
    /// committed (design.md "Play Lifecycle", the start gate): `Some` saves
    /// the capture cancelled before playback, with no played attempt.
    /// Always `None` without the gate.
    pub cancelled: Option<replay::CancelReason>,
    /// The winning opening's starting tuning, as the rig's adjustment
    /// controls took it ([`crate::Rig::start_tuning`]); `None` for a rig
    /// without them, whose plays record the settings' options.
    pub start_tuning: Option<replay::StartTuning>,
    /// The play's Closing, if it entered one (design.md "Play Lifecycle",
    /// Closing).
    pub closing: Option<ClosingReport>,
}

impl Loaded {
    /// The best stored under `key` before this play, as the record sink
    /// answers ([`RecordSink::best_before`]); unavailable without a sink.
    pub(crate) fn best_before(&mut self, key: &BestKey, preset: &RulePreset) -> BestLookup {
        self.parts
            .records
            .as_mut()
            .map_or(BestLookup::Unavailable, |s| s.best_before(key, preset))
    }

    /// The player's totals, as the record sink answers
    /// ([`RecordSink::totals`]); unavailable without a sink (an autoplay).
    pub(crate) fn totals(&mut self) -> Option<PlayerTotals> {
        self.parts.records.as_mut().and_then(|s| s.totals())
    }

    /// Opens the shelf with the preset named in `player.toml` chosen (a
    /// built-in or a user preset; nothing is written), then ingests the
    /// chart and applies the transform.
    ///
    /// # Errors
    ///
    /// [`SessionError`] for a step that is not positive, a preset that is
    /// neither a built-in nor a user preset or whose file does not load
    /// ([`SessionError::Preset`]), an unreadable chart, or a chart no
    /// adapter reads.
    pub fn load(
        root: DataRoot,
        settings: Settings,
        chart_path: &Path,
        config: SessionConfig,
        parts: Parts,
    ) -> Result<Self, SessionError> {
        Self::load_with(root, settings, chart_path, (config, parts), None)
    }

    pub fn load_playback(
        root: DataRoot,
        settings: Settings,
        chart_path: &Path,
        (mut config, mut parts): (SessionConfig, Parts),
        playback: Arc<crate::Playback>,
    ) -> Result<Self, SessionError> {
        playback.configure(&mut config, &mut parts)?;
        Self::load_with(root, settings, chart_path, (config, parts), Some(playback))
    }

    fn load_with(
        root: DataRoot,
        settings: Settings,
        chart_path: &Path,
        (config, mut parts): (SessionConfig, Parts),
        playback: Option<Arc<crate::Playback>>,
    ) -> Result<Self, SessionError> {
        let events = SharedEvents::new(std::mem::replace(
            &mut parts.events,
            Box::new(NoSessionEvents),
        ));
        if config.step.0 <= 0 {
            return Err(SessionError::InvalidStep(config.step));
        }
        let shelf =
            Shelf::open(root.presets(), &settings.player.preset).map_err(SessionError::Preset)?;
        let pending = PendingLoad::new(root, settings, config, parts, events, shelf)
            .map_err(|b| b.0)?
            .with_playback(playback);
        let (ingest, transform) = pending.reader();
        let read = read_for_load(chart_path, pending.config(), ingest, transform);
        pending.finish(chart_path, read).map_err(|b| b.0)
    }

    /// Reads, ingests and transforms the chart at `chart_path`: the chart,
    /// its record and what the loader skipped or assumed. The chart is
    /// checked structurally, its links included, never for presentation at
    /// its speed: that is play's admission ([`admit`]), and an analysis
    /// read keeps a chart play would refuse at that speed.
    fn read_chart(
        chart_path: &Path,
        seed: u64,
        speed: Speed,
        ingest: &dyn ChartIngest,
        transform: &dyn ChartTransform,
    ) -> Result<ReadChart, SessionError> {
        if !ingest.accepts(chart_path) {
            return Err(SessionError::UnsupportedChart(chart_path.to_owned()));
        }
        // The file is untrusted: read one byte past the adapter's limit at
        // most, so a larger file is refused by the adapter without being
        // read whole.
        let limit = u64::try_from(ingest.max_bytes()).unwrap_or(u64::MAX);
        let mut bytes = Vec::new();
        fs::File::open(chart_path)
            .and_then(|f| f.take(limit.saturating_add(1)).read_to_end(&mut bytes))
            .map_err(io_error(chart_path))?;
        let dir = chart_path.parent().unwrap_or_else(|| Path::new("."));
        let ingested = ingest
            .ingest(&bytes, dir, seed, speed)
            .map_err(SessionError::Ingest)?;
        let identity = ingested.chart.identity.clone();
        let (chart, untransformed) = arranged(transform, ingested.chart, seed)?;
        let chart_record = ChartRecord {
            identity,
            random_seed: seed,
            transform: TransformRecord::from(transform.id()),
        };
        Ok(ReadChart {
            chart,
            ingested: untransformed,
            seeded: ingested.seeded,
            bytes: ingested.seeded.then(|| Arc::from(bytes)),
            record: chart_record,
            labels: ingested.labels,
            profile: ingested.profile,
            warnings: ingested.warnings,
        })
    }

    /// The shelf, handed back once the chart's plays are over.
    #[must_use]
    pub fn into_shelf(self) -> Shelf {
        self.shelf
    }

    /// The chart's file.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Reads the chart again from its file at `speed` (design.md "Practice
    /// Speed Changes"), with the same seed and transform; the attempt
    /// numbering, the shelf and the settings stay, and the practice set up
    /// is cleared, its section being in the old speed's real time.
    ///
    /// # Errors
    ///
    /// [`SessionError::ChartChanged`] when the file's SHA-256 is not the
    /// one loaded, what reading it refuses, and
    /// [`SessionError::Presentation`] for a chart that cannot be presented
    /// at `speed`; nothing changes then.
    pub fn set_speed(&mut self, speed: Speed) -> Result<(), SessionError> {
        let read = self.reader().read_with(speed);
        self.apply_speed(speed, read)
    }

    /// What reads this chart again away from the game thread.
    #[must_use]
    pub fn reader(&self) -> ChartReader<'_> {
        ChartReader {
            source: self.source(),
            ingest: &*self.parts.ingest,
            transform: &*self.parts.transform,
        }
    }

    /// [`set_speed`](Self::set_speed) with the chart `read` again at
    /// `speed` ([`ChartReader`]), on a worker or here.
    pub(crate) fn apply_speed(
        &mut self,
        speed: Speed,
        read: Result<ReadChart, SessionError>,
    ) -> Result<(), SessionError> {
        let read = read?;
        admit(&read.chart, speed)?;
        self.config = SessionConfig {
            speed,
            ..self.config.clone()
        };
        (self.finish_anchor, self.finish) = finish_of(&read.chart, self.config.autoplay.is_some());
        self.chart = read.chart;
        self.ingested = read.ingested;
        self.seeded = read.seeded;
        self.seed = read.record.random_seed;
        self.chart_record = read.record;
        self.labels = read.labels;
        self.warnings = read.warnings;
        // The profile and MAIN stay the load's: the same file, seed and
        // transform give the same 1× profile and original tempos.
        self.clear_practice();
        Ok(())
    }

    /// Drops the practice set up, its fit and the gauges it lost.
    fn clear_practice(&mut self) {
        self.practice = None;
        self.practiced = None;
        self.fitted = None;
        self.lost.clear();
    }

    /// The chart read again from its file at `speed`, with the same seed
    /// and transform, the session unchanged: what the loudness analysis of
    /// a practice at another speed measures at 1× (design.md
    /// "Algorithms", per-chart volume normalization). It is checked
    /// structurally only: a chart that cannot be presented at `speed` is
    /// still read.
    ///
    /// # Errors
    ///
    /// As [`set_speed`](Self::set_speed), except
    /// [`SessionError::Presentation`].
    pub fn chart_at(&self, speed: Speed) -> Result<Chart, SessionError> {
        self.read_at(speed).map(|(_, read)| read.chart)
    }

    /// The chart's file, the seed of its current draw and its SHA-256: what
    /// reads it again away from the session, with parts of its own (a
    /// cancelled load's loudness, measured in the background: design.md
    /// "Algorithms", per-chart volume normalization).
    #[must_use]
    pub fn source(&self) -> ChartSource {
        ChartSource {
            path: self.path.clone(),
            seed: self.seed,
            sha256: self.chart_record.identity.sha256,
        }
    }

    /// The chart read again at `speed`; refused when its file's SHA-256 is
    /// not the one loaded.
    fn read_at(&self, speed: Speed) -> Result<(SessionConfig, ReadChart), SessionError> {
        let config = SessionConfig {
            speed,
            ..self.config.clone()
        };
        Ok((config, self.source().read_with(&self.parts, speed)?))
    }

    /// Sets up practice (design.md "Mid-Chart Start and Section Repeat"):
    /// from the next play on, each play is a round of `practice`'s section,
    /// or, with `None`, a full play again. The section is mapped to the
    /// chart's real time at the session's speed ([`Practice::section`]).
    /// The engine's schedule for the rounds is
    /// [`audio_schedule`](Self::audio_schedule), which changes with it.
    ///
    /// # Errors
    ///
    /// [`PracticeError::Autoplay`] in an autoplay session, and
    /// [`PracticeError::Section`] for a section the evaluator refuses on
    /// this chart under the current preset; the setup is unchanged.
    pub fn set_practice(&mut self, practice: Option<Practice>) -> Result<(), PracticeError> {
        let Some(practice) = practice else {
            self.clear_practice();
            return Ok(());
        };
        if self.config.autoplay.is_some() {
            return Err(PracticeError::Autoplay);
        }
        let section = practice.section(self.config.speed);
        crate::practice::check(&self.chart, &self.preset, &section)?;
        self.fitted = Some(practice.initial_gauges.clone());
        self.practice = Some((practice, section));
        self.practiced = Some(self.preset.clone());
        Ok(())
    }

    /// Sets up the practice page's Start: the play preset refreshed first,
    /// since the page can wait while its file is repaired or edited, then
    /// `practice`, whose initial values were set under the play preset
    /// before the refresh, fitted to it as a round's are
    /// ([`refit_practice`](Self::refit_practice)). A file that fails to
    /// load leaves the current preset, and its error goes with the next
    /// play.
    ///
    /// # Errors
    ///
    /// [`Unfit`] when the fit reset a value the player set or the section
    /// is refused under the refreshed preset: no round opens.
    pub fn start_practice(&mut self, practice: Practice) -> Result<(), Unfit> {
        let set_under = self.preset.clone();
        if let Some(e) = self.reload_preset() {
            self.first_error = Some(e);
        }
        self.lost.clear();
        self.settle(&set_under, practice)
    }

    /// Fits values set under `from`, in its gauges' order, to the play
    /// preset: each gauge's value follows it by ID and stays while it was
    /// set away from its start and the gauge still accepts it; any other
    /// gauge takes its start. What the player set and the fit reset comes
    /// back with them, and each gauge gone is remembered with the gauge the
    /// practice page shows in its place, the one now at its place.
    fn fit(&mut self, from: &RulePreset, values: &[GaugeValue]) -> (Vec<GaugeValue>, Vec<Reset>) {
        let old = from.gauges.iter().zip(values);
        let new = &self.preset.gauges;
        let at = |i: usize| new.get(i.min(new.len().saturating_sub(1)));
        let mut resets = Vec::new();
        for (i, (rule, &set)) in old.clone().enumerate() {
            let found = new.iter().find(|g| g.id == rule.id);
            if found.is_none() {
                self.lost
                    .push((rule.id.clone(), at(i).map(|g| g.id.clone())));
            }
            if set == rule.start {
                continue;
            }
            match found {
                Some(g) if eval::accepts_initial(g, set) => {}
                Some(g) => resets.push(Reset::Refused {
                    gauge: g.id.clone(),
                    set,
                    start: g.start,
                }),
                None => resets.push(Reset::Lost {
                    gauge: rule.id.clone(),
                    set,
                    shown: at(i).map(|g| (g.id.clone(), g.start)),
                }),
            }
        }
        let initial_gauges: Vec<_> = new
            .iter()
            .map(|g| match old.clone().find(|(rule, _)| rule.id == g.id) {
                Some((rule, value)) if *value != rule.start && eval::accepts_initial(g, *value) => {
                    *value
                }
                _ => g.start,
            })
            .collect();
        (initial_gauges, resets)
    }

    /// Sets up `practice`, its values set under `from`, fitted to the play
    /// preset ([`fit`](Self::fit)); refused with what the fit reset when it
    /// reset any value or the section is refused: a round never plays a
    /// reset value the player set.
    fn settle(&mut self, from: &RulePreset, mut practice: Practice) -> Result<(), Unfit> {
        let resets;
        (practice.initial_gauges, resets) = self.fit(from, &practice.initial_gauges);
        let fitted = practice.initial_gauges.clone();
        let refused = self.set_practice(Some(practice)).err();
        // What the page shows stays the fit's, the section refused or not.
        self.fitted = Some(fitted);
        if refused.is_none() && resets.is_empty() {
            return Ok(());
        }
        Err(Unfit { resets, refused })
    }

    /// Fits the practice to the play preset refreshed for this round
    /// ([`begin_play`](Self::begin_play)) when it changed since the
    /// practice was checked: each gauge's initial value follows its gauge
    /// by ID and keeps a value set away from its start while the gauge
    /// still accepts it; a gauge left at its start, or whose rule no longer
    /// accepts its value, takes the new start, a gauge the preset gained
    /// starts at its start, and a gauge the preset lost is dropped with its
    /// value. The section is then checked again under the new preset, and
    /// the practice page shows what the fit gave
    /// ([`PracticeScreen::sync`](crate::PracticeScreen::sync)).
    ///
    /// # Errors
    ///
    /// [`Unfit`] when the fit reset a value the player set, with what it
    /// reset, or the section is refused under the new preset, with what the
    /// fit reset too: the round does not open, so no round plays a reset
    /// value the player set, and the page states why.
    pub fn refit_practice(&mut self) -> Result<(), Unfit> {
        let (Some((practice, _)), Some(practiced)) = (&self.practice, &self.practiced) else {
            return Ok(());
        };
        if *practiced == self.preset {
            return Ok(());
        }
        let (practice, practiced) = (practice.clone(), practiced.clone());
        self.settle(&practiced, practice)
    }

    /// The initial value of the gauge `id` the last fit to the play preset
    /// gave, or the practice set up; `None` for a gauge the preset does
    /// not have, or without a practice.
    #[must_use]
    pub fn initial_gauge(&self, id: &str) -> Option<GaugeValue> {
        let i = self.preset.gauges.iter().position(|g| g.id == id)?;
        self.fitted.as_ref()?.get(i).copied()
    }

    /// The gauge the practice page shows in place of `id`, which a fit
    /// since its Start found gone: the gauge at its place when it went
    /// last, followed while that one is gone too, up to one the play
    /// preset has; `None` for a gauge no fit lost, or one whose
    /// replacements all left the preset.
    #[must_use]
    pub fn replacement(&self, id: &str) -> Option<&str> {
        let mut id = id;
        // Each step follows one loss, so the chain ends within them.
        for _ in 0..self.lost.len() {
            let (_, next) = self.lost.iter().rev().find(|(gone, _)| gone == id)?;
            let next = next.as_deref()?;
            if self.preset.gauges.iter().any(|g| g.id == next) {
                return Some(next);
            }
            id = next;
        }
        None
    }

    /// A full play's finish anchor on the chart as loaded (design.md "Play
    /// Lifecycle", Audio tail): the last note's end, or in autoplay the
    /// last object ([`finish_anchor`]).
    #[must_use]
    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    pub const fn finish_anchor(&self) -> TimeUs {
        self.finish_anchor
    }

    /// A full play's finish point on the chart as loaded: its
    /// [`finish_anchor`](Self::finish_anchor) plus
    /// [`FINISH_MARGIN`](crate::FINISH_MARGIN), computed with it. Its
    /// readouts end there ([`Attempt::finish`]) and its hold starts from it
    /// ([`hold_until`](crate::hold_until)).
    #[must_use]
    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    pub const fn finish(&self) -> TimeUs {
        self.finish
    }

    /// The practice set up, if any.
    #[must_use]
    pub fn practice(&self) -> Option<&Practice> {
        self.practice.as_ref().map(|(p, _)| p)
    }

    /// The section a round evaluates, in the chart's real time; `None`
    /// for a full play.
    #[must_use]
    pub fn section(&self) -> Option<&Section> {
        self.practice.as_ref().map(|(_, s)| s)
    }

    /// The schedule the audio engine plays for the plays set up now: a
    /// round's ([`crate::practice`]: the BGM with the key sounds of every
    /// note that is not a target) during practice, else the chart's BGM.
    /// An autoplay session's comes with [`autoplay`](Self::autoplay).
    #[must_use]
    pub fn audio_schedule(&self) -> Vec<ScheduledSound> {
        match self.section() {
            Some(section) => crate::practice::schedule(&self.chart, section),
            None => self.chart.bgm.iter().map(|&e| e.into()).collect(),
        }
    }

    /// Where a play's recording opens, in its chart time: READY
    /// before chart time 0 for a full play, [`RESTORE_AHEAD`] before the
    /// lead-in's start for a round, so the play's origin is fixed before its
    /// audio is restored there ([`restore_at`](Self::restore_at)).
    #[must_use]
    pub fn opens_at(&self) -> TimeUs {
        match self.restore_at() {
            Some(at) => TimeUs(at.0.saturating_sub(RESTORE_AHEAD.0)),
            None => TimeUs(-self.config.lead_in.0),
        }
    }

    /// Where a play's chart starts, in its chart time: chart time 0 for a
    /// full play, the section's start for a round. Until then it counts
    /// down, and the quit key leaves it without a result (design.md "Play
    /// Lifecycle").
    #[must_use]
    pub fn starts_at(&self) -> TimeUs {
        self.section().map_or(TimeUs(0), |s| s.start)
    }

    /// Where a round's audio is restored, in its chart time: its lead-in's
    /// start; `None` for a full play.
    #[must_use]
    pub fn restore_at(&self) -> Option<TimeUs> {
        self.section()
            .map(|s| TimeUs(s.start.0.saturating_sub(s.lead_in.0)))
    }

    /// The chart to be played, after the transform.
    #[must_use]
    pub const fn chart(&self) -> &Chart {
        &self.chart
    }

    /// The chart's 1× profile as its ingestion built it, which the play's
    /// judgment bins are of ([`Logic::bin_judgments`](crate::Logic::bin_judgments)).
    #[must_use]
    pub fn profile(&self) -> &ChartProfile {
        &self.profile
    }

    /// The chart's labels, from the ingestion that read
    /// [`chart`](Self::chart).
    #[must_use]
    pub const fn labels(&self) -> &ChartLabels {
        &self.labels
    }

    /// What the loader skipped or assumed.
    #[must_use]
    pub fn warnings(&self) -> &[String] {
        &self.warnings
    }

    /// The preset plays use now.
    #[must_use]
    pub const fn preset(&self) -> &RulePreset {
        &self.preset
    }

    /// The shelf: the built-ins and the user presets, with the chosen one.
    #[must_use]
    pub const fn shelf(&self) -> &Shelf {
        &self.shelf
    }

    /// While a result screen shows: checks the user preset files if the
    /// shelf's poll deadline is due at `now` (design.md "Tuning Without
    /// Restart"). Plays take a reloaded chosen preset from the next one on;
    /// the result screen sees every change in the shelf's revision. What
    /// changed for the chosen preset, if anything.
    pub fn poll_presets(&mut self, now: TimeUs) -> Option<PresetChange> {
        self.shelf.poll(now)
    }

    /// The settings the session runs with.
    #[must_use]
    pub const fn settings(&self) -> &Settings {
        &self.settings
    }

    /// Reports `ev` to the session event sink.
    pub(crate) fn emit(&self, ev: &SessionEvent) {
        self.events.on_event(ev);
    }

    /// The settings, to change between plays.
    pub(crate) const fn settings_mut(&mut self) -> &mut Settings {
        &mut self.settings
    }

    /// What the coming attempt's preparation reads, the screen's
    /// structural inputs aside (design.md "Play Lifecycle", preparing each
    /// attempt): the chart loaded and its speed, the whole chart's lead-in
    /// or the round's section and initial gauges, the play preset and the
    /// displayed gauge it resolved ([`displayed`](Self::displayed)).
    #[must_use]
    pub fn prep_key(&self) -> crate::prep::PrepKey {
        use std::hash::Hasher as _;
        let mut preset = std::hash::DefaultHasher::new();
        self.preset.write_canonical(|b| preset.write(b));
        let kind = match self.section() {
            Some(section) => crate::AttemptKind::Section(section.clone()),
            None => crate::AttemptKind::Full {
                lead_in: self.config.lead_in,
            },
        };
        crate::prep::PrepKey {
            chart: self.generation,
            draw: self.draws,
            speed: self.config.speed,
            kind,
            preset: preset.finish(),
            displayed: self.displayed,
            screen: None,
        }
    }

    /// Arrange (design.md "Seeds per Attempt", "State Model"): the coming
    /// attempt's draw, made once per full play. The first attempt's was
    /// made at the load with the choice's seed, and a practice round keeps
    /// the draw its page was read with; a retry takes a new seed from
    /// [`Parts::seeds`] and applies the transform to the ingested chart
    /// with it, never to a previous arrangement, so the record's seed alone
    /// reproduces it. A chart the seed did not resolve
    /// ([`Ingested::seeded`](crate::Ingested::seeded)), one whose branches
    /// only `#SETRANDOM` fixes included, keeps its ingestion; one it did is
    /// ingested again from its kept file bytes with the new seed
    /// ([`take_redrawn`](Self::take_redrawn)). Whether the chart changed,
    /// which the rig then takes ([`take_rearranged`](Self::take_rearranged)).
    ///
    /// # Errors
    ///
    /// What the ingestion refuses, what the transform's output breaks
    /// ([`SessionError::Transform`], [`SessionError::TransformLinks`]) or
    /// what play does not admit at the chart's speed; nothing changes then.
    pub fn arrange(&mut self) -> Result<bool, SessionError> {
        if self.drawn {
            return Ok(false);
        }
        self.drawn = true;
        if self.practice.is_some() || (self.seeded && self.bytes.is_none()) {
            return Ok(false);
        }
        let seed = self.parts.seeds.take();
        if self.bytes.is_some() {
            return match self.redraw(seed) {
                Ok(()) => Ok(true),
                Err(e) => {
                    self.drawn = false;
                    Err(e)
                }
            };
        }
        let Some(ingested) = &self.ingested else {
            // The pass-through: the chart is its ingestion whatever the
            // seed, which is recorded.
            self.seed = seed;
            self.chart_record.random_seed = seed;
            return Ok(false);
        };
        let drawn = arranged(&*self.parts.transform, ingested.clone(), seed)
            .and_then(|(chart, _)| admit(&chart, self.config.speed).map(|()| chart));
        let chart = match drawn {
            Ok(chart) => chart,
            Err(e) => {
                self.drawn = false;
                return Err(e);
            }
        };
        self.seed = seed;
        self.chart_record.random_seed = seed;
        if chart.lanes == self.chart.lanes {
            return Ok(false);
        }
        (self.finish_anchor, self.finish) = finish_of(&chart, self.config.autoplay.is_some());
        self.chart = chart;
        self.draws += 1;
        self.rearranged = true;
        Ok(true)
    }

    fn redraw(&mut self, seed: u64) -> Result<(), SessionError> {
        let Some(bytes) = &self.bytes else {
            return Ok(());
        };
        let dir = self.path.parent().unwrap_or_else(|| Path::new("."));
        let ingested = self
            .parts
            .ingest
            .ingest(bytes, dir, seed, self.config.speed)
            .map_err(SessionError::Ingest)?;
        let identity = ingested.chart.identity.clone();
        let (chart, untransformed) = arranged(&*self.parts.transform, ingested.chart, seed)?;
        admit(&chart, self.config.speed)?;
        self.main = crate::tempo::whole_main(&chart, crate::MAIN_HISTOGRAM_LIMIT).ok();
        (self.finish_anchor, self.finish) = finish_of(&chart, self.config.autoplay.is_some());
        self.chart = chart;
        self.ingested = untransformed;
        self.seeded = ingested.seeded;
        self.seed = seed;
        self.chart_record.identity = identity;
        self.chart_record.random_seed = seed;
        self.labels = ingested.labels;
        self.warnings = ingested.warnings;
        self.profile = Arc::new(ingested.profile);
        self.draws += 1;
        self.rearranged = true;
        self.redrawn = true;
        Ok(())
    }

    pub const fn take_redrawn(&mut self) -> bool {
        let r = self.redrawn;
        self.redrawn = false;
        r
    }

    pub fn engine_schedule(&self) -> Result<Vec<ScheduledSound>, AutoplayError> {
        match self.config.autoplay {
            Some(_) => self.autoplay().map(|made| made.schedule),
            None => Ok(self.audio_schedule()),
        }
    }

    /// Whether a draw changed the chart since the last call: the screen's
    /// chart and, in autoplay, its generated input are then another's.
    pub const fn take_rearranged(&mut self) -> bool {
        let r = self.rearranged;
        self.rearranged = false;
        r
    }

    /// The seed of the coming or current attempt's draw.
    #[must_use]
    pub const fn seed(&self) -> u64 {
        self.seed
    }

    /// The session's fixed choices.
    #[must_use]
    pub const fn config(&self) -> &SessionConfig {
        &self.config
    }

    /// The data root.
    #[must_use]
    pub const fn root(&self) -> &DataRoot {
        &self.root
    }

    /// Attaches audio and the input side, ready to play. The engine takes
    /// the device settings' volume and audio offset.
    #[must_use]
    pub fn start<O: AudioOutput + Wakes>(
        self,
        mut audio: RunnerAudio<O>,
        sources: SourceSet,
    ) -> Session<O> {
        self.settings.device.apply_to(audio.engine_mut());
        Session {
            clock: VirtualClock::new(self.config.start),
            loaded: self,
            audio,
            sources,
            gate: None,
            #[cfg(feature = "dev-tools")]
            hooks: SoundHooks::default(),
        }
    }

    /// Numbers the next play and refreshes its play preset, before the
    /// screen prepares its attempt ([`attempt`](Self::attempt)) and
    /// recording opens; its start is reported once it is
    /// [`admitted`](Self::admitted). Every play checks the user preset
    /// files first, the first one included (a practice page can wait
    /// between the chart's load and its first round), and uses a chosen
    /// file changed since from this one on. The first play reports the
    /// chosen file's error standing when the chart loaded unless its check
    /// found a newer one; a later play only an error its check found.
    ///
    /// The play's best and target are set here ([`ScoreBasis`]), the best
    /// read under its key with the refreshed preset unless this play read
    /// it already under that key ([`prepare_score`](Self::prepare_score),
    /// or an earlier begin of the same play the loading state withdrew).
    /// Every preparation of the attempt keeps them; a
    /// retry after a finished play reads again, seeing a play counted
    /// since.
    pub fn begin_play(&mut self) -> PlayStart {
        self.attempt += 1;
        self.ahead = false;
        // The attempt takes the draw: the next needs its own.
        self.drawn = false;
        let attempt = self.attempt;
        let checked = self.reload_preset();
        (self.score, self.pace) = self.read_score();
        let standing = self.first_error.take();
        PlayStart {
            attempt,
            reload_error: checked.or(standing),
        }
    }

    /// The coming play's best and target (stage 3, S10-10; design.md
    /// "Personal Bests", skin projections). A practice round reads none and
    /// has neither (0, unknown, target 0). Any other play, autoplay
    /// included, reads the best under the result's key, the chart file's
    /// and the play preset's SHA-256, through the record sink: a known
    /// best gives its EX, a known-empty one 0, and an unavailable one (no
    /// sink, a failed read) 0, not known. The target is
    /// [`score_target`] of the player's setting over the chart's judged
    /// notes and that best, a chart a `#RANDOM` drew
    /// ([`Ingested::seeded`](crate::Ingested::seeded)) a random one. The
    /// coming play reads at most once per key: a best already read for it
    /// under the same key is taken again.
    ///
    /// The best's progress is read with it, in the same read
    /// ([`RecordSink::play_best`]), for a chart no `#RANDOM` drew, whose
    /// best always has this chart's notes; the pace is
    /// [`best_series`](crate::best_series) of it under the play preset, and
    /// none when the progress is not known or not this best's.
    fn read_score(&mut self) -> (ScoreBasis, Option<Arc<[u32]>>) {
        if self.practice.is_some() {
            let score = ScoreBasis {
                seeded: self.seeded,
                ..ScoreBasis::default()
            };
            return (score, None);
        }
        let ln_mode = self.ln_mode();
        let key = BestKey {
            chart_sha256: self.chart_record.identity.sha256,
            preset_sha256: replay::preset_hash(&self.preset),
            ln_mode,
        };
        // The chart's judgments in the mode, as `ResultBasis` counts them
        // for the whole chart.
        let notes = self.chart.lanes.iter().flatten().fold(0_u32, |n, note| {
            n.saturating_add(ln_mode.judgments(&note.kind))
        });
        let random = self.seeded;
        let (lookup, pace) = match self.coming.take() {
            Some(c) if c.preset == key.preset_sha256 => (c.best, c.pace),
            _ => match self.parts.records.as_mut() {
                Some(sink) => {
                    let query = (!random).then_some(ProgressQuery {
                        targets: notes,
                        empty_poor_counted: self.preset.empty_poor.counted,
                    });
                    let read = sink.play_best(&key, &self.preset, query);
                    let pace = match (&read.best, &read.progress) {
                        (
                            BestLookup::Known(BestScore { ex: Some(ex), .. }),
                            ProgressLookup::Known(judgments),
                        ) if query.is_some() => {
                            crate::best_series(judgments, &self.preset, *ex, notes)
                        }
                        _ => None,
                    };
                    (read.best, pace)
                }
                None => (BestLookup::Unavailable, None),
            },
        };
        self.coming = Some(Coming {
            preset: key.preset_sha256,
            best: lookup.clone(),
            pace: pace.clone(),
        });
        let (best, best_known) = match lookup {
            BestLookup::Known(score) => (score.ex.unwrap_or(0), true),
            BestLookup::KnownEmpty => (0, true),
            BestLookup::Unavailable => (0, false),
        };
        let play = if random {
            TargetPlay::Random
        } else {
            TargetPlay::Fixed
        };
        let score = ScoreBasis {
            best,
            best_known,
            target: score_target(self.settings.player.target, notes, best, play),
            setting: Some(self.settings.player.target),
            seeded: random,
        };
        (score, pace)
    }

    /// The coming play's best and target, set before its attempt is first
    /// prepared when that comes before the play begins: the loading state
    /// prepares a chart's first attempt at load-ready
    /// ([`crate::load_and_open`]), and its skin takes them from that
    /// preparation. [`begin_play`](Self::begin_play) then reads no more
    /// under the same key. Until it begins, the attempt prepared carries
    /// the number the play will have.
    pub(crate) fn prepare_score(&mut self) {
        (self.score, self.pace) = self.read_score();
        self.ahead = true;
    }

    /// The loading state's opening is over: a play it prepared ahead began
    /// or was abandoned, and [`attempt`](Self::attempt) numbers the last
    /// play begun again.
    pub(crate) const fn end_ahead(&mut self) {
        self.ahead = false;
    }

    /// The play `start` stopped before recording opened (its preparation
    /// was cancelled or refused, or the player quit): its number goes back,
    /// and the error it would have reported goes with the next play. The
    /// refreshed preset stays.
    pub fn withdraw(&mut self, start: PlayStart) {
        if self.attempt == start.attempt {
            self.attempt -= 1;
            // Its draw is the one of the attempt that replaces it.
            self.drawn = true;
        }
        if start.reload_error.is_some() {
            self.first_error = start.reload_error;
        }
    }

    /// The attempt of the play [`begin_play`](Self::begin_play) numbered
    /// last, under the play preset it refreshed, or of the coming play when
    /// the loading state prepares it before it begins
    /// ([`prepare_score`](Self::prepare_score)): what the screen prepares
    /// it with, made afresh for each play.
    #[must_use]
    pub fn attempt(&self) -> Attempt {
        let ends = match &self.practice {
            Some((practice, _)) => NoteEnd::Practice {
                end: practice.end,
                speed: self.config.speed,
            },
            None => NoteEnd::Play,
        };
        Attempt {
            displayed: self.displayed,
            score: self.score,
            pace: self.pace.clone(),
            profile: Some(Arc::clone(&self.profile)),
            main: self.main,
            speed: self.config.speed,
            transform: self.parts.transform.id(),
            replay: self.playback.is_some(),
            ..Attempt::new(
                if self.ahead {
                    self.attempt + 1
                } else {
                    self.attempt
                },
                &self.preset,
                self.config.lead_in,
                self.section(),
                ends.of(&self.chart),
                self.finish,
                &self.labels,
                &self.chart,
                self.ln_mode(),
            )
        }
    }

    /// The LN mode the coming attempt is judged in: a replay's recorded
    /// one, else the one in effect for the chart under the player's
    /// `ln_mode` ([`Chart::ln_mode_in_effect`]).
    #[must_use]
    pub fn ln_mode(&self) -> LnMode {
        match &self.playback {
            Some(p) => p.record.ln_mode,
            None => self
                .chart
                .ln_mode_in_effect(self.settings.player.ln_mode.mode()),
        }
    }

    /// The tempo provider of the coming attempt ([`AttemptTempo::prepare`]):
    /// the chart as loaded, over its practice section if any.
    #[must_use]
    pub fn attempt_tempo(&self) -> crate::AttemptTempo {
        crate::AttemptTempo::prepare(&self.chart, self.section())
    }

    /// The play `start` was admitted: recording opened, the play was
    /// planned and its logic step built. Reports its start.
    pub fn admitted(&self, start: &PlayStart) {
        self.events.on_event(&SessionEvent::Start {
            attempt: start.attempt,
        });
    }

    /// Before a play: checks the user preset files, and plays the shelf's
    /// chosen preset from now on, reloaded at this check or at a poll since
    /// the previous play. A chosen file that changed and fails to load
    /// leaves the current preset, and its error is returned.
    fn reload_preset(&mut self) -> Option<PresetFileError> {
        if self.playback.is_some() {
            return None;
        }
        let error = match self.shelf.check() {
            Some(PresetChange::Failed(e)) => Some(e),
            Some(PresetChange::Reloaded) | None => None,
        };
        if self.preset != *self.shelf.chosen() {
            self.preset.clone_from(self.shelf.chosen());
        }
        self.displayed = resolve_displayed(self.parts.policy.as_ref(), &self.preset);
        error
    }

    /// The gauge the policy shows in the coming attempt, by its index in
    /// the play preset: resolved once per attempt, when
    /// [`begin_play`](Self::begin_play) refreshes the preset, through the
    /// policy, which falls back to the first. The attempt
    /// ([`Attempt::displayed`]), what closes the play
    /// ([`closes_on`](Self::closes_on)) and the report all use it.
    #[must_use]
    pub const fn displayed(&self) -> GaugeIndex {
        self.displayed
    }

    /// The device profile and the logic step's sizes for a play whose
    /// participating sources have `kinds` and declare `axes`, indexed by source
    /// id. The capacity is the recording window's (design.md "Recording
    /// Capacity"), never cut.
    ///
    /// # Errors
    ///
    /// [`LogicError::RecordingTooLarge`] when the window needs more than
    /// the recording policy reserves ([`Reservation`]): the play is refused
    /// right after recording opens, before it is handed to audio and the
    /// screen, rather than cut off midway.
    ///
    /// An autoplay session ([`SessionConfig::autoplay`]) plans with the
    /// built-in keyboard key config and an input offset of 0, whatever the
    /// settings hold, and its window holds exactly the generated events;
    /// the reservation also counts the session's own buffers
    /// ([`Reservation::with_autoplay`]).
    pub fn plan(
        &self,
        kinds: &[DeviceKind],
        axes: &[Vec<input::hid::AxisCap>],
    ) -> Result<PlayPlan, LogicError> {
        if self.config.autoplay.is_some() {
            return self.autoplay_plan(kinds, axes);
        }
        if let Some(playback) = &self.playback {
            return self.playback_plan(playback, kinds);
        }
        let device = self.settings.device.profile(kinds, axes);
        // Per source: its recorded lane buttons and keys, and its recorded
        // axes it declares (no other axis is read), played at their rates;
        // and its system controls, a fixed allowance each.
        let mut system = 0_usize;
        let rates: Vec<(usize, usize)> = kinds
            .iter()
            .enumerate()
            .map(|(i, &k)| {
                let keys = self.settings.device.keys(k);
                let declared = axes.get(i).map_or(&[][..], Vec::as_slice);
                let axis = |c: u32| k == DeviceKind::Controller && is_axis(ControlId(c));
                let bound = usize::from(keys.retry.is_some()) + usize::from(keys.quit.is_some());
                system = system.saturating_add(bound.saturating_mul(SYSTEM_CONTROL_INPUTS));
                (
                    keys.lanes.iter().filter(|l| !axis(l.control)).count(),
                    keys.lanes
                        .iter()
                        .filter(|l| axis(l.control))
                        .filter(|l| declared.iter().any(|c| c.control.0 == l.control))
                        .count(),
                )
            })
            .collect();
        // One probe sizes both the window and the reservation; a profile
        // the evaluator refuses is left for the play to report. A round's
        // probe is built with its section, so its window ends at the
        // section's final deadline (design.md "Recording Capacity").
        let section = self.section();
        let ln_mode = self.ln_mode();
        let probe = Evaluator::new(
            &self.chart,
            &self.preset,
            ln_mode,
            &device,
            &InputStart::default(),
            section,
            0,
        );
        let end = probe.as_ref().map_or(TimeUs(0), Evaluator::final_deadline);
        // A full play's window counts from its READY state to its final
        // deadline, or to chart time 0 if that comes first.
        let end = if section.is_some() {
            end
        } else {
            end.max(TimeUs(0))
        };
        let window = TimeUs(end.0.saturating_sub(self.opens_at().0).max(0));
        let inputs = window_inputs(&device, window, &rates).saturating_add(system);
        if let Ok(probe) = &probe
            && let r = Reservation::from_probe(probe, &self.chart, &device, self.config.effects)
            && !r.fits(inputs)
        {
            return Err(LogicError::RecordingTooLarge {
                needed: inputs,
                allowed: r.capacity(),
                section: section.is_some(),
            });
        }
        let logic = LogicConfig {
            inputs,
            effects: self.config.effects,
            ln_mode,
        };
        Ok(PlayPlan {
            device,
            logic,
            window,
        })
    }

    fn playback_plan(
        &self,
        playback: &crate::Playback,
        kinds: &[DeviceKind],
    ) -> Result<PlayPlan, LogicError> {
        let recorded = &playback.record.devices.sources;
        let opened = recorded.len() == kinds.len()
            && recorded.iter().zip(kinds).all(|(s, &k)| {
                k == match s.kind {
                    replay::DeviceKind::Keyboard => DeviceKind::Keyboard,
                    replay::DeviceKind::Controller => DeviceKind::Controller,
                }
            });
        if !opened {
            return Err(LogicError::ReplaySources {
                recorded: recorded.len(),
                opened: kinds.len(),
            });
        }
        let end = playback_admits(&self.chart, playback, self.config.effects)?.max(TimeUs(0));
        Ok(PlayPlan {
            device: playback.record.devices.profile(),
            logic: LogicConfig {
                inputs: playback.inputs(),
                effects: self.config.effects,
                ln_mode: playback.record.ln_mode,
            },
            window: TimeUs(end.0.saturating_sub(self.opens_at().0).max(0)),
        })
    }

    #[must_use]
    pub fn playback(&self) -> Option<&Arc<crate::Playback>> {
        self.playback.as_ref()
    }

    /// The device settings an autoplay play is planned with: the loaded
    /// ones with the built-in keyboard key config and an input offset of 0.
    /// The loaded settings, and so `device.toml`, keep their own.
    fn autoplay_device(&self) -> DeviceSettings {
        DeviceSettings {
            keyboard: KeyConfig::autoplay(),
            input_offset_us: 0,
            ..self.settings.device.clone()
        }
    }

    /// [`plan`](Self::plan) for an autoplay session.
    fn autoplay_plan(
        &self,
        kinds: &[DeviceKind],
        axes: &[Vec<input::hid::AxisCap>],
    ) -> Result<PlayPlan, LogicError> {
        let device = self.autoplay_device().profile(kinds, axes);
        let generated = generated();
        let inputs = input::autoplay_count(&self.chart, &generated);
        let schedule = match self.config.autoplay {
            None | Some(AutoKeySounds::Scheduled) => crate::autoplay::schedule_len(&self.chart),
            #[cfg(feature = "dev-tools")]
            Some(AutoKeySounds::Judged) => self.chart.bgm.len(),
        };
        // A profile the evaluator refuses is reported here, before the
        // session makes its stream: autoplay is never admitted unchecked.
        let ln_mode = self.ln_mode();
        let probe = Evaluator::new(
            &self.chart,
            &self.preset,
            ln_mode,
            &device,
            &InputStart::default(),
            None,
            0,
        )
        .map_err(LogicError::Eval)?;
        let r = Reservation::from_probe(&probe, &self.chart, &device, self.config.effects)
            .with_autoplay(inputs, schedule);
        if !r.fits(inputs) {
            return Err(LogicError::RecordingTooLarge {
                needed: inputs,
                allowed: r.capacity(),
                section: false,
            });
        }
        let logic = LogicConfig {
            inputs,
            effects: self.config.effects,
            ln_mode,
        };
        // An autoplay session plays whole charts only.
        let end = probe.final_deadline().max(TimeUs(0));
        Ok(PlayPlan {
            device,
            logic,
            window: TimeUs(end.0.saturating_add(self.config.lead_in.0)),
        })
    }

    /// What an autoplay session plays (design.md "Autoplay"), made once
    /// before its first play: the generated input of the built-in keyboard
    /// key config with an input offset of 0, and the audio schedule: the
    /// chart's BGM, merged with the key sounds it presses unless they are
    /// judged ([`AutoKeySounds`]). Its plays are planned as
    /// [`plan`](Self::plan) plans an autoplay session's, and the plan is
    /// checked first, so a chart whose recording reservation (autoplay's
    /// own buffers included) is over budget is refused before anything of
    /// it is allocated.
    ///
    /// # Errors
    ///
    /// [`AutoplayError::Plan`] for a chart the evaluator refuses or one over
    /// the budget, and
    /// [`AutoplayError::Time`] for a note too late to press.
    pub fn autoplay(&self) -> Result<Autoplay, AutoplayError> {
        self.autoplay_plan(&[DeviceKind::Keyboard], &[Vec::new()])?;
        let generated = generated();
        let events = input::autoplay(&self.chart, &generated)?;
        Ok(Autoplay {
            events,
            schedule: match self.config.autoplay {
                None | Some(AutoKeySounds::Scheduled) => crate::autoplay::schedule(&self.chart),
                #[cfg(feature = "dev-tools")]
                Some(AutoKeySounds::Judged) => self.chart.bgm.iter().map(|&e| e.into()).collect(),
            },
            recorded: KeyConfig::autoplay().recorded(),
        })
    }

    /// Whether the play closes with `gauges` (every gauge in the preset's
    /// order; design.md "Play Lifecycle", Closing): the attempt's displayed
    /// gauge ([`displayed`](Self::displayed)) is a survival gauge that
    /// failed, and the policy closes on failure. A hidden gauge's failure,
    /// or any under play-to-end, never closes it.
    #[must_use]
    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    pub fn closes_on(&self, gauges: &[GaugeState]) -> bool {
        if self.playback.is_some() {
            return false;
        }
        let i = self.displayed.0;
        let failed = gauges
            .get(i)
            .zip(self.preset.gauges.get(i))
            .is_some_and(|(g, rule)| {
                matches!(rule.kind, GaugeKind::Survival { .. }) && g.failed_at.is_some()
            });
        failed && self.parts.policy.on_survival_failure() == FailureAction::Close
    }

    /// Ends a play: builds its record (unless nothing was finalized),
    /// saves it, summarizes it through the result extension, and reports
    /// the session events.
    pub fn finish_play(&mut self, outcome: PlayOutcome) -> PlayReport {
        // The play is over: the next one reads its best again.
        self.coming = None;
        let PlayOutcome {
            start,
            end,
            tail_cut,
            tail_skipped,
            output_error,
            input_error,
            live,
            view,
            record,
            kinds,
            arrivals,
            axis_out_of_range,
            mut incomplete,
            cancelled,
            start_tuning,
            closing,
        } = outcome;
        incomplete.suspend |= end == PlayEnd::Aborted(AbortCause::Suspend);
        let PlayStart {
            attempt,
            reload_error,
        } = start;
        let played = cancelled.is_none();
        let status = match (cancelled, end) {
            (Some(reason), _) => EndStatus::CancelledBeforePlayback(reason),
            (None, PlayEnd::Completed) => EndStatus::PlayedToEnd,
            (None, PlayEnd::Aborted(_)) => EndStatus::EndedMidway,
        };
        let (config, settings, preset) = (&self.config, &self.settings, &self.preset);
        // A round records its section as evaluated and its gauges' starts
        // by gauge ID (design.md "Practice Records").
        let play_type = match &self.practice {
            None => PlayType::Full,
            Some((practice, section)) => {
                let round = replay::Practice {
                    start: section.start,
                    end: section.end,
                    lead_in: section.lead_in,
                    attempt,
                    initial_gauges: preset
                        .gauges
                        .iter()
                        .zip(&section.initial_gauges)
                        .map(|(rule, &value)| replay::InitialGauge {
                            id: rule.id.clone(),
                            value,
                        })
                        .collect(),
                };
                if practice.repeat {
                    PlayType::SectionRepeat(round)
                } else {
                    PlayType::MidChartStart(round)
                }
            }
        };
        // A capture cancelled before playback (design.md "Play Lifecycle",
        // ending without a played attempt) keeps its opening and its input,
        // with no finalized watermark and no score.
        let finalized = if played {
            record.finalized
        } else {
            Some(TimeUs(0))
        };
        let (start, events, ln_mode) = (record.start, record.events, record.ln_mode);
        let play_record = finalized.map(|finalized| PlayRecord {
            ln_mode,
            versions: Versions {
                evaluator: preset.implementation.version(),
                app: config.app_version.clone(),
                provenance: config.provenance,
            },
            chart: self.chart_record.clone(),
            preset: PresetRecord::of(preset),
            session_policy: self.parts.policy.id().to_owned(),
            devices: DeviceRecord {
                sources: kinds
                    .iter()
                    .zip(&record.device.sources)
                    .enumerate()
                    .map(|(i, (&kind, profile))| SourceRecord {
                        kind: replay_kind(kind),
                        receive: config.receive,
                        profile: profile.clone(),
                        axis_out_of_range: axis_out_of_range.get(i).copied().unwrap_or(0),
                    })
                    .collect(),
                audio_offset: TimeUs(settings.device.audio_offset_us),
                display_offset: TimeUs(settings.device.display_offset_us),
                wake: wake_policy(config.receive),
            },
            play_type,
            speed: config.speed,
            start,
            // A played attempt's tuning: its winning opening's, or, for a
            // rig without the adjustment controls, the settings' options
            // with no multiplier solved and no cover target. None without
            // a played attempt (design.md "Input Log Format").
            start_tuning: played.then(|| {
                start_tuning.unwrap_or_else(|| {
                    settings
                        .player
                        .options()
                        .unwrap_or_default()
                        .start_tuning(None, None)
                })
            }),
            events,
            arrivals: arrivals.iter().map(arrival).collect(),
            status: Status {
                end: status,
                finalized,
                incomplete,
            },
        });
        let parts = &mut self.parts;
        let saved = parts
            .records
            .as_mut()
            .zip(play_record.as_ref())
            .map(|(sink, r)| sink.save(r));
        // A capture with no played attempt has no result: no score, no play
        // count, no best.
        let result = play_record.as_ref().filter(|r| r.played()).map(|r| {
            parts.results.on_play_end(&ResultContext {
                record: r,
                chart: &self.chart,
                preset,
                live: &live,
                tally: &view.tally,
            })
        });
        let best = match (
            parts.records.as_mut(),
            play_record.as_ref(),
            saved.as_ref(),
            result.as_ref(),
        ) {
            (Some(sink), Some(record), Some(saved), Some(summary)) => {
                sink.after_result(&SavedPlay {
                    record,
                    saved: saved.as_ref(),
                    summary,
                    chart: &self.chart,
                    preset,
                })
            }
            _ => None,
        };
        let retried = end == PlayEnd::Aborted(AbortCause::Retry)
            || tail_cut == Some(AbortCause::Retry)
            || closing.is_some_and(|c| c.end == ClosingEnd::Retry);
        if retried {
            self.events.on_event(&SessionEvent::Retry { attempt });
        }
        self.events.on_event(&SessionEvent::End { attempt, status });
        PlayReport {
            attempt,
            seeded: self.seeded,
            end,
            tail_cut,
            tail_skipped,
            closing,
            reload_error,
            output_error,
            input_error,
            live,
            tally: view.tally,
            displayed_gauge: self.displayed,
            record: play_record,
            saved,
            result,
            best,
            preset: preset.clone(),
        }
    }
}

/// The gauge `policy` shows for an attempt under `preset`, from the
/// gauges' starting states: how [`Loaded::displayed`] resolves it, and how
/// a screen shown before the attempt exists (the select screen's loading
/// gauge) resolves it too.
#[must_use]
pub fn resolve_displayed(policy: &dyn SessionPolicy, preset: &RulePreset) -> GaugeIndex {
    let states: Vec<GaugeState> = preset
        .gauges
        .iter()
        .map(|g| GaugeState {
            value: g.start,
            reference: g.start,
            failed_at: None,
        })
        .collect();
    policy.displayed_gauge(&states)
}

/// The generated keyboard's profile: the built-in key config and an input
/// offset of 0.
fn generated() -> eval::SourceProfile {
    eval::SourceProfile {
        input_offset: TimeUs(0),
        bindings: KeyConfig::autoplay().bindings(DeviceKind::Keyboard),
        axes: Vec::new(),
    }
}

/// The session: a loaded chart, its audio and input, played any number of
/// times without threads, on a virtual clock.
#[derive(Debug)]
pub struct Session<O> {
    loaded: Loaded,
    audio: RunnerAudio<O>,
    sources: SourceSet,
    clock: VirtualClock,
    /// The start gate and the adjustment controls, once
    /// [`with_start_gate`](Self::with_start_gate) set them up.
    gate: Option<SessionGate>,
    /// The READY and Closing hooks every play called.
    #[cfg(feature = "dev-tools")]
    hooks: SoundHooks,
}

/// What a session's plays asked of the system sounds' hooks
/// ([`Rig::ready_began`], [`Rig::closing_began`]), counted over every play
/// (development builds).
#[cfg(feature = "dev-tools")]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SoundHooks {
    /// READY states opened.
    pub ready: u32,
    /// Plays admitted to Closing.
    pub closing: u32,
    /// The chart audio's cuts the play had asked when Closing's hook was
    /// last called: 0 means the closing sound came before the cut.
    pub cuts_at_closing: u32,
}

impl<O: AudioOutput + Wakes> Session<O> {
    /// The preset plays use now.
    #[must_use]
    pub const fn preset(&self) -> &RulePreset {
        self.loaded.preset()
    }

    /// The shelf: the built-ins and the user presets, with the chosen one.
    #[must_use]
    pub const fn shelf(&self) -> &Shelf {
        self.loaded.shelf()
    }

    /// Calls `f` with each sound start the engine scheduled and kept (the
    /// engine's schedule log) since the last drain.
    pub fn drain_scheduled(&mut self, f: impl FnMut(&::audio::Scheduled)) {
        self.audio.engine_mut().drain_scheduled(f);
    }

    /// The session clock: the audio output's timeline.
    #[must_use]
    pub fn now(&self) -> TimeUs {
        self.clock.now()
    }

    /// The data root.
    #[must_use]
    pub const fn root(&self) -> &DataRoot {
        self.loaded.root()
    }

    /// The audio side.
    #[must_use]
    pub const fn audio(&self) -> &RunnerAudio<O> {
        &self.audio
    }

    /// The system sounds' hooks the plays called so far.
    #[cfg(feature = "dev-tools")]
    #[must_use]
    pub const fn sound_hooks(&self) -> SoundHooks {
        self.hooks
    }

    /// Sets up practice for the next plays, as [`Loaded::set_practice`]
    /// does, and gives the engine the schedule they play
    /// ([`Loaded::audio_schedule`]).
    ///
    /// # Errors
    ///
    /// As [`Loaded::set_practice`]; nothing changes.
    pub fn set_practice(&mut self, practice: Option<Practice>) -> Result<(), PracticeError> {
        self.loaded.set_practice(practice)?;
        // An autoplay session keeps its own schedule; it plays whole charts
        // only.
        if self.loaded.config.autoplay.is_none() {
            let engine = self.audio.engine_mut();
            let bank = std::sync::Arc::clone(engine.bank());
            let schedule = ::audio::BgmSchedule::new(self.loaded.audio_schedule());
            // The engine's own bank, so its rate: never refused.
            let _ = engine.replace(bank, schedule);
        }
        Ok(())
    }

    /// Plays the chart once with `script`, from READY to the
    /// result, or until a system control, focus loss, removal of the last
    /// device or an audio failure ends it, through the lifecycle every
    /// driver shares ([`crate::live`]). Every play after the first is a
    /// retry: a preset file changed since the previous play is used from
    /// this one on.
    ///
    /// # Errors
    ///
    /// [`SessionPlayError::Logic`] for what [`Logic::new`] refuses (for
    /// example a key config binding one control twice): recording is closed
    /// again and nothing is played. [`SessionPlayError::Restore`] for a
    /// round whose schedule is not the engine's (a practice set on the
    /// [`Loaded`] before [`Loaded::start`] rather than through
    /// [`set_practice`](Self::set_practice)): refused before recording
    /// opens. [`SessionPlayError::Left`] when, with the start gate, the
    /// script quit while a hold deferred the opening.
    pub fn play(&mut self, script: PlayScript) -> Result<PlayReport, SessionPlayError> {
        match self.play_until(script, None)? {
            Some(report) => Ok(report),
            None => Err(SessionPlayError::Left),
        }
    }

    /// Runs the start gate (design.md "Play Lifecycle", the start gate) in
    /// every play from now on, through the adjustment controls of `plan`:
    /// their tap goes into the session's source set, and a reducer with
    /// `options` takes what it observes, F1 and F2 included, publishing
    /// [`presentation`](Self::presentation). Each READY is then a candidate
    /// a hold of START or SELECT cancels before its transport commits, and
    /// the script's times are on the first opening attempted's timeline.
    ///
    /// # Errors
    ///
    /// What the tap refuses of `plan`'s bindings.
    pub fn with_start_gate(
        &mut self,
        plan: &crate::AdjustmentPlan,
        options: crate::PlayOptions,
    ) -> Result<(), input::TapError> {
        let (adjust, tap, reader) =
            crate::AdjustDriver::new(plan, options, self.loaded.settings.device.display_offset_us)?;
        let gate = tap.start_gate();
        self.sources.set_adjustment(tap);
        self.gate = Some(SessionGate {
            gate,
            adjust,
            reader,
        });
        Ok(())
    }

    /// The adjustments' latest snapshot, with the start gate.
    pub fn presentation(&mut self) -> Option<&crate::adjustment::PresentationSnapshot> {
        self.gate.as_mut().map(|g| g.reader.read())
    }

    /// The adjustments' driver, with the start gate.
    #[must_use]
    pub const fn adjustments(&self) -> Option<&crate::AdjustDriver> {
        match &self.gate {
            Some(g) => Some(&g.adjust),
            None => None,
        }
    }

    /// The session's source set: its devices and the adjustment tap.
    pub const fn sources(&self) -> &SourceSet {
        &self.sources
    }

    /// [`play`](Self::play), with the window closing at `close_at` on the
    /// script's timeline, if given: `None` when it closed before
    /// recording opened.
    ///
    /// # Errors
    ///
    /// As [`play`](Self::play).
    pub fn play_until(
        &mut self,
        script: PlayScript,
        close_at: Option<TimeUs>,
    ) -> Result<Option<PlayReport>, SessionPlayError> {
        let Self {
            loaded,
            audio,
            sources,
            clock,
            gate,
            #[cfg(feature = "dev-tools")]
            hooks,
        } = self;
        // The round's schedule, which the engine must be playing.
        let restorer = loaded
            .section()
            .map(|_| crate::Restorer::new(audio.engine().seek_source(), loaded.audio_schedule()));
        let commit_at = loaded.restore_at().unwrap_or(TimeUs(0));
        let display_offset_us = loaded.settings.device.display_offset_us;
        let gate = gate.as_mut().map(|g| {
            crate::start_gate::ScriptedGate::new(g.gate.clone(), commit_at, &mut g.adjust)
        });
        let mut rig = SessionRig {
            step: loaded.config.step,
            clock,
            sources,
            audio,
            script,
            next_command: 0,
            pending: PendingCommands::default(),
            origin: None,
            script_origin: None,
            participants: Vec::new(),
            sounds: None,
            screen: None,
            failure: None,
            sealed: false,
            restorer,
            restore: None,
            gate,
            display_offset_us,
            close_at,
            closing: false,
            #[cfg(feature = "dev-tools")]
            hooks,
            #[cfg(feature = "dev-tools")]
            cuts: 0,
        };
        match crate::live::play(loaded, &mut rig) {
            Ok(report) => Ok(report),
            Err(LiveError::Logic(e)) => Err(SessionPlayError::Logic(e)),
            Err(LiveError::Restore(e)) => Err(SessionPlayError::Restore(e)),
            Err(LiveError::Screen(e)) => match e {},
            Err(LiveError::Preparation(e)) => Err(SessionPlayError::Refused(e)),
            Err(LiveError::Audio(_) | LiveError::Output(_)) => {
                unreachable!("a session's audio cannot fail before its play opens")
            }
            Err(LiveError::ScreenLost) => {
                unreachable!("a session has no screen to fail")
            }
            Err(LiveError::Input(_)) => {
                unreachable!("a session has no input thread to fail")
            }
            Err(LiveError::Load(_)) => {
                unreachable!("a session's play loads nothing")
            }
        }
    }
}

/// A session's start gate: the tap's gate, the adjustment controls and
/// their snapshots.
#[derive(Debug)]
struct SessionGate {
    gate: input::StartGate,
    adjust: crate::AdjustDriver,
    reader: crate::adjustment::PresentationReader,
}

/// Why [`Session::play`] did not play.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum SessionPlayError {
    /// The logic step refused to start.
    #[error("the play cannot start")]
    Logic(#[source] LogicError),
    /// A round's audio cannot be restored; the round did not start.
    #[error("the round's audio cannot be restored")]
    Restore(#[source] RestoreError),
    /// The round cannot be prepared under the refreshed preset; it did
    /// not start.
    #[error("the round cannot be prepared")]
    Refused(#[source] crate::PreparationRefusal),
    /// The player left before recording opened (a quit while a held START
    /// or SELECT deferred the opening): nothing was played or saved.
    #[error("the player left before recording opened")]
    Left,
}

/// Commands published and not yet taken, held as the player's controls
/// hold them, whatever order they were published in: a quit, a suspend
/// and a retry each pending at most once. A take gives the quit first,
/// dropping a retry pending with it (outside Closing) and leaving a
/// suspend for the next take, then the suspend, then the retry.
#[derive(Clone, Copy, Debug, Default)]
struct PendingCommands {
    quit: bool,
    retry: bool,
    suspend: bool,
}

impl PendingCommands {
    fn publish(&mut self, c: Command) {
        match c {
            Command::Quit => self.quit = true,
            Command::Retry => self.retry = true,
            Command::Suspend => self.suspend = true,
        }
    }

    /// The next command taken; in Closing (`closing`) a quit keeps the
    /// retry pending with it.
    fn take(&mut self, closing: bool) -> Option<Command> {
        if std::mem::take(&mut self.quit) {
            if !closing {
                self.retry = false;
            }
            Some(Command::Quit)
        } else if std::mem::take(&mut self.suspend) {
            Some(Command::Suspend)
        } else if std::mem::take(&mut self.retry) {
            Some(Command::Retry)
        } else {
            None
        }
    }
}

/// The session's rig: one step of the virtual clock per wait, the script
/// fed on the play's timeline, and the audio stepped through every buffer
/// event before the step's logic (a buffer event at the step's own time
/// runs at the next wait, after the logic, as production orders them).
struct SessionRig<'s, O> {
    step: TimeUs,
    clock: &'s mut VirtualClock,
    sources: &'s mut SourceSet,
    audio: &'s mut RunnerAudio<O>,
    script: PlayScript,
    next_command: usize,
    /// The script's commands due and not yet taken, held as the player's
    /// controls hold them.
    pending: PendingCommands,
    /// The current READY candidate's chart time 0 on the session clock.
    origin: Option<TimeUs>,
    /// Where the script's timeline has its 0 on the session clock: the
    /// opening's chart time 0 (with the gate, the first one attempted). It
    /// is also the input side's batch clock.
    script_origin: Option<TimeUs>,
    /// Each participant with its connection at the opening.
    participants: Vec<(input::DeviceId, Option<u64>)>,
    sounds: Option<AudioQueue>,
    screen: Option<RenderSide>,
    failure: Option<OutputError>,
    sealed: bool,
    /// What restores a round's audio, as the player's rig keeps one.
    restorer: Option<crate::Restorer>,
    /// A round's restore, planned at its opening, applied with its start.
    restore: Option<Box<crate::Restore>>,
    /// The start gate, in a gated session.
    gate: Option<crate::start_gate::ScriptedGate<'s>>,
    /// The display offset the driver reads, µs.
    display_offset_us: i64,
    /// When the window closes, on the script's timeline.
    close_at: Option<TimeUs>,
    closing: bool,
    /// The session's count of the hooks.
    #[cfg(feature = "dev-tools")]
    hooks: &'s mut SoundHooks,
    /// The chart audio's cuts this play asked.
    #[cfg(feature = "dev-tools")]
    cuts: u32,
}

impl<O: AudioOutput + Wakes> SessionRig<'_, O> {
    /// Starts the play's audio with chart time 0 at `origin`, as the audio
    /// thread starts a play: the engine restarted,
    /// a round's restore applied (the lead-in's start, else its fallback,
    /// else silence: design.md "Mid-Chart Start and Section Repeat"), and,
    /// in a gated session, the transport held for the candidate's commit.
    fn restart_audio(&mut self, origin: TimeUs) {
        let engine = self.audio.engine_mut();
        engine.restart(origin);
        if let Some(restore) = self.restore.as_deref() {
            restore.apply(engine);
        }
        if let Some(g) = &self.gate {
            g.hold(engine);
        }
        self.sealed = false;
    }

    /// Every buffer event due before `now` (with `through`, at `now` too),
    /// until the output fails. In a gated session the engine holds the
    /// armed candidate's transport: the pass whose block reaches its commit
    /// point, by that pass's own wake, commits it first, and one that finds
    /// it cancelled or stale stops its audio there.
    fn step_audio(&mut self, now: TimeUs, through: bool) {
        let Some(sounds) = &mut self.sounds else {
            return;
        };
        if self.failure.is_some() {
            return;
        }
        loop {
            let at = self.audio.next_wake();
            if at > now || (at == now && !through) {
                return;
            }
            let woke = match &mut self.gate {
                Some(g) => self.audio.wake_admitting(sounds, &mut || g.admit()),
                None => self.audio.wake(sounds).map(|()| None),
            };
            match woke {
                Ok(Some(false)) => self.audio.cancel(sounds),
                Ok(_) => {}
                Err(e) => {
                    self.failure = Some(e);
                    return;
                }
            }
        }
    }
}

impl<O> SessionRig<'_, O> {
    /// What an opening at `origin` with `start` gives the play: the
    /// participants, kinds and axes as the source set froze them, and the
    /// readers.
    fn opening(&mut self, origin: TimeUs, start: InputStart) -> Opening<input::SourceReader> {
        let sources = &*self.sources;
        // One removed and connected again since counts as removed.
        self.participants = sources
            .participants()
            .map(|(d, _)| (d, sources.connection(d)))
            .collect();
        let kinds = sources.participants().map(|(_, k)| k).collect();
        let axes = sources
            .participants()
            .map(|(d, _)| sources.axes(d).to_vec())
            .collect();
        self.origin = Some(origin);
        Opening {
            origin,
            start,
            readers: self.sources.take_readers(),
            kinds,
            axes,
        }
    }

    /// The open recording's closing as it reads now.
    fn closing(&self) -> Closing {
        Closing {
            arrivals: self.sources.arrivals().to_vec(),
            overflowed: self.sources.overflowed(),
            source_limited: self.sources.source_limited(),
            axis_out_of_range: self.sources.axis_out_of_range().collect(),
        }
    }

    /// Publishes every script command due now into
    /// [`pending`](Self::pending), as the window publishes a key into the
    /// player's controls.
    fn publish_due(&mut self) {
        let Some(now) = self.play_time() else {
            return;
        };
        while let Some(&(at, c)) = self.script.commands.get(self.next_command) {
            if at > now {
                break;
            }
            self.next_command += 1;
            self.pending.publish(c);
        }
    }

    /// The script's time now.
    fn play_time(&self) -> Option<TimeUs> {
        self.script_origin.map(|o| TimeUs(self.clock.now().0 - o.0))
    }
}

impl<O: AudioOutput + Wakes> Rig for SessionRig<'_, O> {
    type Reader = input::SourceReader;
    type ScreenError = std::convert::Infallible;
    type ResultPrep = ();

    fn redrawn(&mut self, loaded: &Loaded) -> Result<Preparation, LiveError<Self::ScreenError>> {
        let refused = |reason: String| {
            Preparation::Refused(PreparationRefusal {
                location: None,
                reason,
            })
        };
        let schedule = match loaded.engine_schedule() {
            Ok(schedule) => schedule,
            Err(e) => return Ok(refused(crate::Chain(&e).to_string())),
        };
        let engine = self.audio.engine_mut();
        let reuse = engine.seek_source().bank().reusable(loaded.chart());
        if !reuse.covers(loaded.chart()) {
            let released = Arc::new(::audio::SoundBank::from_sounds(reuse.rate(), Vec::new()));
            if engine
                .replace(released, ::audio::BgmSchedule::new(Vec::new()))
                .is_err()
            {
                return Ok(refused("the previous bank is at another rate".to_owned()));
            }
        }
        let bank = match ::audio::load_bank_reusing(
            loaded.chart(),
            &::audio::BankLimits::default(),
            &reuse,
            &|_, _| {},
            &|| false,
            &::audio::FullWidth,
        ) {
            Ok(bank) => bank,
            Err(e) => return Ok(refused(crate::Chain(&e).to_string())),
        };
        Ok(
            match engine.replace(Arc::new(bank), ::audio::BgmSchedule::new(schedule)) {
                Ok(_) => Preparation::Ready,
                Err(_) => refused("the draw's bank is at another rate".to_owned()),
            },
        )
    }

    fn now(&self) -> TimeUs {
        self.clock.now()
    }

    fn wait(&mut self) {
        self.clock.advance(self.step);
        let global = self.clock.now();
        if let Some(now) = self.play_time() {
            self.script.input.poll(now, self.sources);
            self.closing |= self.close_at.is_some_and(|at| now >= at);
        }
        if let Some(g) = &mut self.gate {
            let now = self
                .script_origin
                .map_or(global, |o| TimeUs(global.0 - o.0));
            g.drain(&mut crate::start_gate::SessionPump {
                sources: self.sources,
                now,
                display_offset_us: self.display_offset_us,
            });
        }
        if !self.sealed {
            self.step_audio(global, false);
        }
        if let Some(screen) = &mut self.screen {
            screen.drain_effects(|_| {});
        }
    }

    fn stepped(&mut self, aborted: bool) {
        if !aborted {
            self.step_audio(self.clock.now(), true);
        }
    }

    fn take(&mut self) -> Option<Command> {
        self.publish_due();
        self.pending.take(false)
    }

    fn take_closing(&mut self) -> Option<Command> {
        self.publish_due();
        self.pending.take(true)
    }

    fn quitting(&self) -> bool {
        self.closing
    }

    fn prepare_screen(&mut self) -> Result<(), Self::ScreenError> {
        Ok(())
    }

    fn open(&mut self, lead_in: TimeUs) -> Result<Opening<Self::Reader>, InputWaitError> {
        // READY starts now; chart time 0 is `lead_in` later.
        let origin = TimeUs(self.clock.now().0 + lead_in.0);
        let open_at = TimeUs(-lead_in.0);
        self.script_origin = Some(origin);
        self.script.input.poll(TimeUs(open_at.0 - 1), self.sources);
        self.sources.gate_mut().reset();
        let start = self.sources.open_recording(open_at);
        Ok(self.opening(origin, start))
    }

    fn gated(&self) -> bool {
        self.gate.is_some()
    }

    fn open_candidate(
        &mut self,
        lead_in: TimeUs,
        generation: u32,
    ) -> Result<Option<Opening<Self::Reader>>, InputWaitError> {
        // The script's timeline is the first attempt's: a deferred opening
        // keeps it.
        let global = self.clock.now();
        let script_origin = *self
            .script_origin
            .get_or_insert(TimeUs(global.0 + lead_in.0));
        let now = TimeUs(global.0 - script_origin.0);
        // The tap stamps on the session clock.
        self.sources.set_presentation_offset(script_origin);
        self.script.input.poll(TimeUs(now.0 - 1), self.sources);
        self.sources.gate_mut().reset();
        let chart0 = TimeUs(now.0 + lead_in.0);
        let Some(start) = self
            .sources
            .open_candidate(now, chart0, generation)
            .cloned()
        else {
            return Ok(None);
        };
        let origin = TimeUs(script_origin.0 + chart0.0);
        if let Some(g) = &mut self.gate {
            g.opened(generation);
        }
        Ok(Some(self.opening(origin, start)))
    }

    fn holding(&self) -> bool {
        self.sources.holding()
    }

    fn candidate(&self) -> input::GateState {
        self.gate.as_ref().map_or(
            input::GateState {
                generation: 0,
                phase: input::GatePhase::Idle,
            },
            crate::start_gate::ScriptedGate::state,
        )
    }

    fn start_tuning(&self, generation: u32) -> Option<replay::StartTuning> {
        self.gate.as_ref().and_then(|g| g.adjust.opened(generation))
    }

    fn settle_candidate(&mut self, generation: u32) -> bool {
        self.gate.as_ref().is_some_and(|g| g.settle(generation))
    }

    fn cancel_candidate(&mut self, generation: u32) {
        self.cancel_audio();
        if let Some(g) = &mut self.gate {
            g.cancelled(generation);
        }
    }

    fn begin_presentation(
        &mut self,
        loaded: &Loaded,
    ) -> Result<Option<crate::PreparationRefusal>, InputWaitError> {
        let Some(g) = &mut self.gate else {
            return Ok(None);
        };
        let global = self.clock.now();
        let now = self
            .script_origin
            .map_or(global, |o| TimeUs(global.0 - o.0));
        let mut pump = crate::start_gate::SessionPump {
            sources: self.sources,
            now,
            display_offset_us: self.display_offset_us,
        };
        let refused = g.adjust.begin_presentation(loaded, &mut pump)?;
        // A session prepares no screen: the attempt is prepared at once.
        let _ = g.adjust.prepared();
        Ok(refused)
    }

    fn end_presentation(&mut self) {
        if let Some(g) = &mut self.gate {
            g.adjust.invalidate();
        }
    }

    fn start(&mut self, origin: TimeUs, sounds: AudioQueue, screen: RenderSide) {
        self.restart_audio(origin);
        self.sounds = Some(sounds);
        self.screen = Some(screen);
    }

    fn focus_lost(&self) -> bool {
        self.sources.gate().is_tripped()
    }

    fn connected(&self) -> bool {
        self.participants
            .iter()
            .any(|&(d, c)| c.is_some() && self.sources.connection(d) == c)
    }

    fn audio_failure(&self) -> Option<OutputError> {
        self.failure
    }

    fn screen_failed(&self) -> bool {
        false
    }

    fn cancel_audio(&mut self) {
        #[cfg(feature = "dev-tools")]
        {
            self.cuts += 1;
        }
        if let Some(sounds) = &mut self.sounds {
            self.audio.cancel(sounds);
        }
    }

    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    fn ready_began(&mut self) {
        #[cfg(feature = "dev-tools")]
        {
            self.hooks.ready += 1;
        }
    }

    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    fn closing_began(&mut self, at: TimeUs) {
        #[cfg(feature = "dev-tools")]
        {
            self.hooks.closing += 1;
            self.hooks.cuts_at_closing = self.cuts;
        }
        if let Some(g) = &mut self.gate {
            g.adjust.enter_closing(at);
        }
    }

    fn seal_audio(&mut self) {
        self.sealed = true;
    }

    fn ring_out(&mut self, fade_at: TimeUs, end_at: TimeUs) {
        self.audio.engine_mut().ring_out(fade_at, end_at);
        self.sealed = true;
    }

    fn restore_ready(&mut self, _at: TimeUs) -> Result<(), RestoreError> {
        self.restore = None;
        self.restorer
            .as_ref()
            .ok_or(RestoreError::NotPrepared)?
            .check()
    }

    fn restore_audio(&mut self, origin: TimeUs, at: TimeUs) -> Result<(), RestoreError> {
        let restorer = self.restorer.as_ref().ok_or(RestoreError::NotPrepared)?;
        // On the line of the opening's origin, before the play starts there.
        let line = self.audio.engine().frame_line_at(origin);
        self.restore = Some(restorer.plan(line, at)?);
        Ok(())
    }

    fn audio_done(&self) -> bool {
        let engine = self.audio.engine();
        self.sealed
            && self.sounds.as_ref().is_none_or(AudioQueue::is_empty)
            && engine.mixer().pending() == 0
            && engine.mixer().sounding() == 0
            && engine.bgm_left() == 0
    }

    fn close(&mut self) -> Result<Closing, InputWaitError> {
        let closing = self.closing();
        self.sources.close_recording();
        Ok(closing)
    }

    fn hand_off(&mut self) -> Result<Closing, InputWaitError> {
        let closing = self.closing();
        self.sources.hand_off();
        Ok(closing)
    }

    fn end_feedback(&mut self) -> Result<(), InputWaitError> {
        self.sources.close_recording();
        Ok(())
    }

    fn ended(&mut self, _report: &PlayReport) {}

    fn show_end(&mut self, _report: &PlayReport, _screen: &crate::result_screen::ResultScreen) {}
}

#[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
const fn replay_kind(kind: DeviceKind) -> replay::DeviceKind {
    match kind {
        DeviceKind::Keyboard => replay::DeviceKind::Keyboard,
        DeviceKind::Controller => replay::DeviceKind::Controller,
    }
}

/// The wake policy of the input thread that receives input `receive`'s
/// way: the Raw Input thread wakes on input, the thread of generated input
/// on its timer (design.md "Raw Input reception", "Autoplay").
#[must_use]
pub fn wake_policy(receive: ReceiveMethod) -> WakePolicy {
    use input::cadence::{DRAIN_CUT, HEARTBEAT, INPUT_GAP};
    let us = |t: TimeUs| u32::try_from(t.0).unwrap_or(u32::MAX);
    let (heartbeat_us, input_gap_us) = (us(HEARTBEAT), us(INPUT_GAP));
    match receive {
        ReceiveMethod::RawInput => WakePolicy::Input {
            heartbeat_us,
            input_gap_us,
            drain_cut: DRAIN_CUT,
        },
        ReceiveMethod::Scripted => WakePolicy::Timer { heartbeat_us },
    }
}

#[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
pub(crate) fn arrival(a: &InputArrival) -> Arrival {
    Arrival {
        at: a.at,
        kind: replay_kind(a.kind),
    }
}

/// The memory one play may reserve for its recording, right after
/// recording opens and before the play is handed to audio and the screen
/// (design.md "Recording Capacity"): what [`Reservation`] counts.
pub const RECORDING_MEMORY: usize = 512 << 20;

/// An allowance for the logic step's small fixed parts (its per-source
/// bookkeeping, the play view's buffers and the gauges).
pub const SMALL_PARTS_BYTES: usize = 64 << 10;

/// The copies of the note facts a play holds beside the evaluator's own,
/// at its peak: the initial play view, each of the view's three buffers
/// made from it, and the view the play's end takes.
pub const VIEW_NOTE_COPIES: usize = 5;

/// What a play reserves right after recording opens, before it is handed
/// to audio and the screen, as a function of its input
/// capacity: `fixed + per_input × inputs` bytes (design.md "Recording
/// Capacity").
///
/// It counts what the constructors reserve: [`Logic::new`](crate::Logic::new)
/// sizes the evaluator's input ring, the merge and the record for the
/// input budget (the capacity plus a disconnect per source), each source's
/// staging for the capacity plus one, and its output for
/// [`Evaluator::max_events`] of the budget; a live play adds an audio
/// command queue and a copy of the events, each also of
/// [`Evaluator::max_events`]. The fixed part holds the chart's share of
/// those events (its notes, mines and song end), the render effect queue,
/// the play view's copies of the note facts ([`VIEW_NOTE_COPIES`] of
/// [`Evaluator::note_bytes`]), the judgment bins' copies and each note's
/// bin ([`judge_bins`](Self::judge_bins), [`note_bins`](Self::note_bins)),
/// and the allowances for tables
/// ([`Evaluator::table_bytes`], the evaluator's own note facts included)
/// and small parts. Its components are `eval`'s, which also composes the batch
/// evaluation's peak from them ([`Evaluator::batch_bytes`]); a play holds
/// no gauge histories.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Reservation {
    /// Bytes reserved whatever the capacity, `judge_bins` and `note_bins`
    /// included.
    pub fixed: usize,
    /// Bytes reserved per input of the capacity.
    pub per_input: usize,
    /// Of `fixed`: the judgment bins' copies,
    /// [`JUDGE_BIN_COPIES`](crate::JUDGE_BIN_COPIES) of
    /// [`JudgeBins`](crate::JudgeBins) (design.md "Recording Capacity").
    pub judge_bins: usize,
    /// Of `fixed`: each chart object's judgment bin, 2 bytes a note,
    /// mines included ([`Logic::bin_judgments`](crate::Logic::bin_judgments)).
    pub note_bins: usize,
}

impl Reservation {
    /// The reservation of a play of `chart` under `preset` in `ln_mode` with the
    /// sources of `device` and a render effect queue of `effects`; `None`
    /// when the evaluator refuses them, which the play then reports.
    #[must_use]
    pub fn of(
        chart: &Chart,
        preset: &RulePreset,
        ln_mode: LnMode,
        device: &eval::DeviceProfile,
        effects: usize,
    ) -> Option<Self> {
        let probe = Evaluator::new(
            chart,
            preset,
            ln_mode,
            device,
            &InputStart::default(),
            None,
            0,
        )
        .ok()?;
        Some(Self::from_probe(&probe, chart, device, effects))
    }

    /// [`of`](Self::of), with an evaluator built for the play's `chart`
    /// and preset with no input capacity.
    #[must_use]
    pub fn from_probe(
        probe: &Evaluator<'_>,
        chart: &Chart,
        device: &eval::DeviceProfile,
        effects: usize,
    ) -> Self {
        let sources = device.sources.len();
        let event = 2 * eval::EVENT_BYTES + size_of::<::audio::SoundCmd>();
        let input = eval::INPUT_BYTES;
        let total = |inputs: usize| {
            let budget = inputs + sources;
            probe.max_events(budget) * event
                + sources * (inputs + 1) * input
                + 2 * budget * input
                + budget * eval::RING_SLOT_BYTES
        };
        let empty = total(0);
        let judge_bins = crate::JUDGE_BIN_COPIES * size_of::<crate::JudgeBins>();
        let objects = chart.lanes.iter().map(Vec::len).sum();
        let note_bins = crate::judge_bins::NoteBins::bytes_for(objects);
        Self {
            fixed: empty
                + effects * eval::EVENT_BYTES
                + VIEW_NOTE_COPIES * probe.note_bytes()
                + judge_bins
                + note_bins
                + probe.table_bytes()
                + SMALL_PARTS_BYTES,
            per_input: total(1) - empty,
            judge_bins,
            note_bins,
        }
    }

    /// The bytes reserved for a capacity of `inputs`.
    #[must_use]
    pub const fn bytes(&self, inputs: usize) -> usize {
        self.fixed
            .saturating_add(self.per_input.saturating_mul(inputs))
    }

    /// This reservation with an autoplay session's own buffers added to
    /// its fixed part (design.md "Autoplay"): the source queue holding the
    /// whole stream of `events`, the generated events kept for every play,
    /// and the merged audio schedule of `schedule` entries. All three are
    /// allocated at once while the session starts, so this is also their
    /// peak.
    #[must_use]
    pub const fn with_autoplay(self, events: usize, schedule: usize) -> Self {
        let event = size_of::<eval::PhysicalInputEvent>();
        let own = events
            .saturating_mul(2 * event)
            .saturating_add(schedule.saturating_mul(size_of::<ScheduledSound>()));
        Self {
            fixed: self.fixed.saturating_add(own),
            ..self
        }
    }

    #[must_use]
    pub const fn with_playback(self, feed: usize) -> Self {
        Self {
            fixed: self.fixed.saturating_add(feed),
            ..self
        }
    }

    /// Whether a capacity of `inputs` fits in [`RECORDING_MEMORY`], fixed
    /// costs included: a chart whose fixed part alone exceeds it fits no
    /// capacity, not even 0.
    #[must_use]
    pub const fn fits(&self, inputs: usize) -> bool {
        self.bytes(inputs) <= RECORDING_MEMORY
    }

    /// The largest capacity within [`RECORDING_MEMORY`]; 0 also when not
    /// even 0 fits ([`fits`](Self::fits)).
    #[must_use]
    pub const fn capacity(&self) -> usize {
        RECORDING_MEMORY.saturating_sub(self.fixed)
            / if self.per_input == 0 {
                1
            } else {
                self.per_input
            }
    }
}

/// The inputs each bound system control (retry, quit) of a source gets in the
/// recording window, whatever its length: a press and a release. Its first
/// press ends the play, so it is not played at a rate; a key held across a
/// retry and auto-repeating, which the window takes no further press from, may
/// use up the window, which ends the play at its last finalized watermark with
/// the log incomplete (design.md "Recording Capacity").
pub const SYSTEM_CONTROL_INPUTS: usize = 2;

/// The recording window's input capacity (design.md "Recording Capacity",
/// [`eval::window_inputs`]): each source's lane-bound buttons pressed and
/// released 30 times a second each, up to 240 edges a second together, and its
/// lane-bound axes it declares reporting 1000 times a second each, over the
/// `window` (from the opening to the final deadline) plus the largest input
/// offset, in whole seconds, for sources recording `(buttons, axes)` each.
/// The caller adds [`SYSTEM_CONTROL_INPUTS`] per bound system control.
fn window_inputs(
    device: &eval::DeviceProfile,
    window: TimeUs,
    sources: &[(usize, usize)],
) -> usize {
    let offset = device
        .sources
        .iter()
        .map(|s| s.input_offset.0)
        .max()
        .unwrap_or(0)
        .max(0);
    let span = window.0.saturating_add(offset);
    eval::window_inputs(TimeUs(span), sources)
}
