use std::fmt;
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use ::audio::{AudioOutput, OutputError, ScheduledSound};
use bms_model::{
    AssistOptions, Chart, ChartProfile, LnMode, ModelError, NoteKind, PresentationError, Speed,
    TimeSource, TimeUs, VirtualClock,
};
use eval::{
    Conditions, ControlId, Evaluator, GaugeState, InputStart, JudgeAssist, JudgeEvent, Section,
    Tally,
};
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

pub struct Parts {
    pub ingest: Box<dyn ChartIngest>,
    pub transform: Box<dyn ChartTransform>,
    pub assist: AssistOptions,
    pub seeds: Box<dyn SeedSource>,
    pub policy: Box<dyn SessionPolicy>,
    pub events: Box<dyn SessionEventSink>,
    pub results: Box<dyn ResultExtension>,
    pub records: Option<Box<dyn RecordSink>>,
}

impl fmt::Debug for Parts {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Parts")
            .field("transform", &self.transform.id())
            .field("assist", &self.assist)
            .field("policy", &self.policy.id())
            .finish_non_exhaustive()
    }
}

impl Parts {
    #[must_use]
    pub fn standard(root: &DataRoot, player: &PlayerSettings) -> Self {
        Self {
            records: Some(Box::new(LocalRecords::new(root.records()))),
            ..Self::unsaved(player)
        }
    }

    #[must_use]
    pub fn unsaved(player: &PlayerSettings) -> Self {
        Self {
            ingest: Box::new(BmsIngest),
            transform: Box::new(player.lane_option.option()),
            assist: player.assist.options(),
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

#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    pub device: DeviceSettings,
    pub player: PlayerSettings,
}

impl Settings {
    pub fn load(root: &DataRoot) -> Result<Self, SettingsError> {
        let s = Self {
            device: crate::settings::load_settings(&root.device_settings())?,
            player: crate::settings::load_settings(&root.player_settings())?,
        };
        s.device.validate().map_err(SettingsError::InvalidDevice)?;
        s.player.validate().map_err(SettingsError::InvalidPlayer)?;
        Ok(s)
    }

    pub fn save(&self, root: &DataRoot) -> Result<(), SettingsError> {
        crate::settings::save_settings(&root.device_settings(), &self.device)?;
        crate::settings::save_settings(&root.player_settings(), &self.player)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionConfig {
    pub lead_in: TimeUs,
    pub step: TimeUs,
    pub start: TimeUs,
    pub effects: usize,
    pub seed: u64,
    pub speed: Speed,
    pub app_version: String,
    pub provenance: BuildProvenance,
    pub receive: ReceiveMethod,
    pub autoplay: Option<AutoKeySounds>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AutoKeySounds {
    Scheduled,
    #[cfg(feature = "dev-tools")]
    Judged,
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum SessionError {
    #[error("no adapter reads this chart format")]
    UnsupportedChart(PathBuf),
    #[error("a step of {} us does not move the clock", .0.0)]
    InvalidStep(TimeUs),
    #[error("a file cannot be used: {kind}")]
    Io { path: PathBuf, kind: io::ErrorKind },
    #[error(transparent)]
    Ingest(IngestError),
    #[error(transparent)]
    Preset(ShelfError),
    #[error("the transformed chart is invalid")]
    Transform(#[source] ModelError),
    #[error("the transformed chart's timeline links are invalid")]
    TransformLinks(#[source] Box<PresentationError>),
    #[error("the chart cannot be played at {}% speed", .speed.twentieths() * 5)]
    Presentation {
        speed: Speed,
        #[source]
        reason: Box<PresentationError>,
    },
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
        replay::verify::conditions(&playback.record, chart),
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

fn finish_of(chart: &Chart, autoplay: bool) -> (TimeUs, TimeUs) {
    let anchor = finish_anchor(chart, autoplay);
    (anchor, crate::finish_point(anchor))
}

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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command {
    Retry,
    Quit,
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MenuCommand {
    Retry,
    Back,
    NextPreset,
    PrevPreset,
    NextGauge,
    SaveSlot(crate::ReplaySlot),
}

#[derive(Debug)]
pub struct PlayScript {
    pub input: ScriptedInput,
    pub commands: Vec<(TimeUs, Command)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlayEnd {
    Completed,
    Aborted(AbortCause),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ClosingReport {
    pub started_at: TimeUs,
    pub ended_at: TimeUs,
    pub end: ClosingEnd,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlayReport {
    pub attempt: u32,
    pub seeded: bool,
    pub assisted: bool,
    pub end: PlayEnd,
    pub tail_cut: Option<AbortCause>,
    pub tail_skipped: bool,
    pub closing: Option<ClosingReport>,
    pub reload_error: Option<PresetFileError>,
    pub output_error: Option<OutputError>,
    pub input_error: Option<InputWaitError>,
    pub live: Vec<JudgeEvent>,
    pub tally: Tally,
    pub displayed_gauge: GaugeIndex,
    pub record: Option<PlayRecord>,
    pub saved: Option<Result<RecordRef, SaveError>>,
    pub result: Option<ResultSummary>,
    pub best: Option<BestView>,
    pub preset: RulePreset,
}

impl PlayReport {
    #[must_use]
    pub fn played(&self) -> bool {
        self.record.as_ref().is_none_or(PlayRecord::played)
    }
}

#[derive(Debug)]
pub struct Loaded {
    root: DataRoot,
    settings: Settings,
    config: SessionConfig,
    parts: Parts,
    path: PathBuf,
    chart: Chart,
    facts: ArrangedFacts,
    ingested: Option<Chart>,
    seeded: bool,
    bytes: Option<Arc<[u8]>>,
    redrawn: bool,
    seed: u64,
    drawn: bool,
    draws: u64,
    rearranged: bool,
    finish_anchor: TimeUs,
    finish: TimeUs,
    chart_record: ChartRecord,
    labels: ChartLabels,
    warnings: Vec<String>,
    preset: RulePreset,
    shelf: Shelf,
    first_error: Option<PresetFileError>,
    attempt: u32,
    ahead: bool,
    events: SharedEvents,
    practice: Option<(Practice, Section)>,
    practiced: Option<RulePreset>,
    fitted: Option<Vec<GaugeValue>>,
    displayed: GaugeIndex,
    lost: Vec<(String, Option<String>)>,
    generation: u64,
    profile: Arc<ChartProfile>,
    main: Option<bms_model::Tempo>,
    score: ScoreBasis,
    pace: Option<Arc<[u32]>>,
    coming: Option<Coming>,
    playback: Option<Arc<crate::Playback>>,
}

#[derive(Debug)]
struct Coming {
    preset: [u8; 32],
    best: BestLookup,
    pace: Option<Arc<[u32]>>,
}

static GENERATIONS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct ArrangedFacts {
    assisted: bool,
    long_notes: bool,
}

pub(crate) struct ReadChart {
    chart: Chart,
    facts: ArrangedFacts,
    ingested: Option<Chart>,
    seeded: bool,
    bytes: Option<Arc<[u8]>>,
    record: ChartRecord,
    labels: ChartLabels,
    profile: ChartProfile,
    warnings: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChartSource {
    path: PathBuf,
    seed: u64,
    sha256: [u8; 32],
}

impl ChartSource {
    #[must_use]
    pub const fn new(path: PathBuf, seed: u64, sha256: [u8; 32]) -> Self {
        Self { path, seed, sha256 }
    }

    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn read(&self, parts: &Parts, speed: Speed) -> Result<Chart, SessionError> {
        self.read_with(parts, speed).map(|read| read.chart)
    }

    fn read_with(&self, parts: &Parts, speed: Speed) -> Result<ReadChart, SessionError> {
        self.read_by(&*parts.ingest, (&*parts.transform, parts.assist), speed)
    }

    fn read_by(
        &self,
        ingest: &dyn ChartIngest,
        arrangement: (&dyn ChartTransform, AssistOptions),
        speed: Speed,
    ) -> Result<ReadChart, SessionError> {
        let read = Loaded::read_chart(&self.path, self.seed, speed, ingest, arrangement)?;
        if read.record.identity.sha256 != self.sha256 {
            return Err(SessionError::ChartChanged(self.path.clone()));
        }
        Ok(read)
    }
}

#[derive(Clone)]
pub struct ChartReader<'a> {
    source: ChartSource,
    ingest: &'a dyn ChartIngest,
    transform: &'a dyn ChartTransform,
    assist: AssistOptions,
}

impl fmt::Debug for ChartReader<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ChartReader")
            .field("source", &self.source)
            .finish_non_exhaustive()
    }
}

impl ChartReader<'_> {
    pub fn read(&self, speed: Speed) -> Result<Chart, SessionError> {
        self.read_with(speed).map(|read| read.chart)
    }

    pub(crate) fn read_with(&self, speed: Speed) -> Result<ReadChart, SessionError> {
        self.source
            .read_by(self.ingest, (self.transform, self.assist), speed)
    }
}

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

    pub(crate) const fn config(&self) -> &SessionConfig {
        &self.config
    }

    pub(crate) fn reader(&self) -> (&dyn ChartIngest, (&dyn ChartTransform, AssistOptions)) {
        (
            &*self.parts.ingest,
            (&*self.parts.transform, self.parts.assist),
        )
    }

    pub(crate) fn into_shelf(self) -> Shelf {
        self.shelf
    }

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
                facts,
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
                    facts,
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

type Arranged = (Chart, Option<Chart>, ArrangedFacts, bool);

fn arranged(
    (transform, assist): (&dyn ChartTransform, AssistOptions),
    ingested: Chart,
    seed: u64,
) -> Result<Arranged, SessionError> {
    let facts = ArrangedFacts {
        assisted: assist.applied(&ingested),
        long_notes: ingested
            .lanes
            .iter()
            .flatten()
            .any(|n| matches!(n.kind, NoteKind::Long { .. })),
    };
    let (chart, kept) = if transform.id() == chart_transform::PASSTHROUGH {
        (ingested, None)
    } else {
        (transform.apply(ingested.clone(), seed), Some(ingested))
    };
    let before = (note_kinds(&chart), chart.scroll.clone());
    let chart = assist.apply(chart).map_err(SessionError::Transform)?;
    chart.validate().map_err(SessionError::Transform)?;
    chart
        .validate_presentation_links()
        .map_err(|e| SessionError::TransformLinks(Box::new(e)))?;
    let changed = before != (note_kinds(&chart), chart.scroll.clone());
    Ok((chart, kept, facts, changed))
}

fn note_kinds(chart: &Chart) -> [usize; 3] {
    chart
        .lanes
        .iter()
        .flatten()
        .fold([0; 3], |[taps, longs, mines], n| match n.kind {
            NoteKind::Tap => [taps + 1, longs, mines],
            NoteKind::Long { .. } => [taps, longs + 1, mines],
            NoteKind::Mine { .. } => [taps, longs, mines + 1],
        })
}

pub(crate) fn stop_rows(chart: &Chart) -> Vec<bms_model::TimelineId> {
    let stops: Vec<TimeUs> = chart
        .scroll
        .segments()
        .iter()
        .filter(|s| s.slope == 0)
        .map(|s| s.start)
        .collect();
    (0_u32..)
        .zip(chart.timeline.points())
        .filter(|(_, p)| stops.binary_search(&p.at).is_ok())
        .map(|(i, _)| bms_model::TimelineId(i))
        .collect()
}

fn profile_of(chart: &Chart, profile: ChartProfile, changed: bool) -> ChartProfile {
    if changed {
        ChartProfile::of(chart, &stop_rows(chart))
    } else {
        profile
    }
}

pub(crate) fn read_for_load(
    chart_path: &Path,
    config: &SessionConfig,
    ingest: &dyn ChartIngest,
    arrangement: (&dyn ChartTransform, AssistOptions),
) -> Result<ReadChart, SessionError> {
    Loaded::read_chart(chart_path, config.seed, config.speed, ingest, arrangement)
        .and_then(|read| admit(&read.chart, config.speed).map(|()| read))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlayStart {
    pub attempt: u32,
    pub reload_error: Option<PresetFileError>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlayPlan {
    pub device: eval::DeviceProfile,
    pub logic: LogicConfig,
    pub window: TimeUs,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlayOutcome {
    pub start: PlayStart,
    pub end: PlayEnd,
    pub tail_cut: Option<AbortCause>,
    pub tail_skipped: bool,
    pub output_error: Option<OutputError>,
    pub input_error: Option<InputWaitError>,
    pub live: Vec<JudgeEvent>,
    pub view: PlayView,
    pub record: Record,
    pub kinds: Vec<DeviceKind>,
    pub arrivals: Vec<InputArrival>,
    pub axis_out_of_range: Vec<u64>,
    pub incomplete: Incomplete,
    pub cancelled: Option<replay::CancelReason>,
    pub start_tuning: Option<replay::StartTuning>,
    pub closing: Option<ClosingReport>,
}

impl Loaded {
    pub(crate) fn best_before(&mut self, key: &BestKey, preset: &RulePreset) -> BestLookup {
        self.parts
            .records
            .as_mut()
            .map_or(BestLookup::Unavailable, |s| s.best_before(key, preset))
    }

    pub(crate) fn totals(&mut self) -> Option<PlayerTotals> {
        self.parts.records.as_mut().and_then(|s| s.totals())
    }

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
        let (ingest, arrangement) = pending.reader();
        let read = read_for_load(chart_path, pending.config(), ingest, arrangement);
        pending.finish(chart_path, read).map_err(|b| b.0)
    }

    fn read_chart(
        chart_path: &Path,
        seed: u64,
        speed: Speed,
        ingest: &dyn ChartIngest,
        arrangement: (&dyn ChartTransform, AssistOptions),
    ) -> Result<ReadChart, SessionError> {
        if !ingest.accepts(chart_path) {
            return Err(SessionError::UnsupportedChart(chart_path.to_owned()));
        }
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
        let (chart, untransformed, facts, changed) = arranged(arrangement, ingested.chart, seed)?;
        let profile = profile_of(&chart, ingested.profile, changed);
        let chart_record = ChartRecord {
            identity,
            random_seed: seed,
            transform: TransformRecord::from(arrangement.0.id()),
        };
        Ok(ReadChart {
            chart,
            facts,
            ingested: untransformed,
            seeded: ingested.seeded,
            bytes: ingested.seeded.then(|| Arc::from(bytes)),
            record: chart_record,
            labels: ingested.labels,
            profile,
            warnings: ingested.warnings,
        })
    }

    #[must_use]
    pub fn into_shelf(self) -> Shelf {
        self.shelf
    }

    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn set_speed(&mut self, speed: Speed) -> Result<(), SessionError> {
        let read = self.reader().read_with(speed);
        self.apply_speed(speed, read)
    }

    #[must_use]
    pub fn reader(&self) -> ChartReader<'_> {
        ChartReader {
            source: self.source(),
            ingest: &*self.parts.ingest,
            transform: &*self.parts.transform,
            assist: self.parts.assist,
        }
    }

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
        self.facts = read.facts;
        self.ingested = read.ingested;
        self.seeded = read.seeded;
        self.seed = read.record.random_seed;
        self.chart_record = read.record;
        self.labels = read.labels;
        self.warnings = read.warnings;
        self.clear_practice();
        Ok(())
    }

    fn clear_practice(&mut self) {
        self.practice = None;
        self.practiced = None;
        self.fitted = None;
        self.lost.clear();
    }

    pub fn chart_at(&self, speed: Speed) -> Result<Chart, SessionError> {
        self.read_at(speed).map(|(_, read)| read.chart)
    }

    #[must_use]
    pub fn source(&self) -> ChartSource {
        ChartSource {
            path: self.path.clone(),
            seed: self.seed,
            sha256: self.chart_record.identity.sha256,
        }
    }

    fn read_at(&self, speed: Speed) -> Result<(SessionConfig, ReadChart), SessionError> {
        let config = SessionConfig {
            speed,
            ..self.config.clone()
        };
        Ok((config, self.source().read_with(&self.parts, speed)?))
    }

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

    pub fn start_practice(&mut self, practice: Practice) -> Result<(), Unfit> {
        let set_under = self.preset.clone();
        if let Some(e) = self.reload_preset() {
            self.first_error = Some(e);
        }
        self.lost.clear();
        self.settle(&set_under, practice)
    }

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

    fn settle(&mut self, from: &RulePreset, mut practice: Practice) -> Result<(), Unfit> {
        let resets;
        (practice.initial_gauges, resets) = self.fit(from, &practice.initial_gauges);
        let fitted = practice.initial_gauges.clone();
        let refused = self.set_practice(Some(practice)).err();
        self.fitted = Some(fitted);
        if refused.is_none() && resets.is_empty() {
            return Ok(());
        }
        Err(Unfit { resets, refused })
    }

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

    #[must_use]
    pub fn initial_gauge(&self, id: &str) -> Option<GaugeValue> {
        let i = self.preset.gauges.iter().position(|g| g.id == id)?;
        self.fitted.as_ref()?.get(i).copied()
    }

    #[must_use]
    pub fn replacement(&self, id: &str) -> Option<&str> {
        let mut id = id;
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

    #[must_use]
    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    pub const fn finish_anchor(&self) -> TimeUs {
        self.finish_anchor
    }

    #[must_use]
    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    pub const fn finish(&self) -> TimeUs {
        self.finish
    }

    #[must_use]
    pub fn practice(&self) -> Option<&Practice> {
        self.practice.as_ref().map(|(p, _)| p)
    }

    #[must_use]
    pub fn section(&self) -> Option<&Section> {
        self.practice.as_ref().map(|(_, s)| s)
    }

    #[must_use]
    pub fn audio_schedule(&self) -> Vec<ScheduledSound> {
        match self.section() {
            Some(section) => crate::practice::schedule(&self.chart, section),
            None => self.chart.bgm.iter().map(|&e| e.into()).collect(),
        }
    }

    #[must_use]
    pub fn opens_at(&self) -> TimeUs {
        match self.restore_at() {
            Some(at) => TimeUs(at.0.saturating_sub(RESTORE_AHEAD.0)),
            None => TimeUs(-self.config.lead_in.0),
        }
    }

    #[must_use]
    pub fn starts_at(&self) -> TimeUs {
        self.section().map_or(TimeUs(0), |s| s.start)
    }

    #[must_use]
    pub fn restore_at(&self) -> Option<TimeUs> {
        self.section()
            .map(|s| TimeUs(s.start.0.saturating_sub(s.lead_in.0)))
    }

    #[must_use]
    pub const fn chart(&self) -> &Chart {
        &self.chart
    }

    #[must_use]
    pub fn profile(&self) -> &ChartProfile {
        &self.profile
    }

    #[must_use]
    pub const fn labels(&self) -> &ChartLabels {
        &self.labels
    }

    #[must_use]
    pub fn warnings(&self) -> &[String] {
        &self.warnings
    }

    #[must_use]
    pub const fn preset(&self) -> &RulePreset {
        &self.preset
    }

    #[must_use]
    pub const fn shelf(&self) -> &Shelf {
        &self.shelf
    }

    pub fn poll_presets(&mut self, now: TimeUs) -> Option<PresetChange> {
        self.shelf.poll(now)
    }

    #[must_use]
    pub const fn settings(&self) -> &Settings {
        &self.settings
    }

    pub(crate) fn emit(&self, ev: &SessionEvent) {
        self.events.on_event(ev);
    }

    pub(crate) const fn settings_mut(&mut self) -> &mut Settings {
        &mut self.settings
    }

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
            self.seed = seed;
            self.chart_record.random_seed = seed;
            return Ok(false);
        };
        let arrangement = (&*self.parts.transform, self.parts.assist);
        let drawn = arranged(arrangement, ingested.clone(), seed)
            .and_then(|(chart, ..)| admit(&chart, self.config.speed).map(|()| chart));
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
        let arrangement = (&*self.parts.transform, self.parts.assist);
        let (chart, untransformed, facts, changed) = arranged(arrangement, ingested.chart, seed)?;
        admit(&chart, self.config.speed)?;
        let profile = profile_of(&chart, ingested.profile, changed);
        self.main = crate::tempo::whole_main(&chart, crate::MAIN_HISTOGRAM_LIMIT).ok();
        (self.finish_anchor, self.finish) = finish_of(&chart, self.config.autoplay.is_some());
        self.chart = chart;
        self.facts = facts;
        self.ingested = untransformed;
        self.seeded = ingested.seeded;
        self.seed = seed;
        self.chart_record.identity = identity;
        self.chart_record.random_seed = seed;
        self.labels = ingested.labels;
        self.warnings = ingested.warnings;
        self.profile = Arc::new(profile);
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

    pub const fn take_rearranged(&mut self) -> bool {
        let r = self.rearranged;
        self.rearranged = false;
        r
    }

    #[must_use]
    pub const fn seed(&self) -> u64 {
        self.seed
    }

    #[must_use]
    pub const fn config(&self) -> &SessionConfig {
        &self.config
    }

    #[must_use]
    pub const fn root(&self) -> &DataRoot {
        &self.root
    }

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

    pub fn begin_play(&mut self) -> PlayStart {
        self.attempt += 1;
        self.ahead = false;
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

    pub(crate) fn prepare_score(&mut self) {
        (self.score, self.pace) = self.read_score();
        self.ahead = true;
    }

    pub(crate) const fn end_ahead(&mut self) {
        self.ahead = false;
    }

    pub fn withdraw(&mut self, start: PlayStart) {
        if self.attempt == start.attempt {
            self.attempt -= 1;
            self.drawn = true;
        }
        if start.reload_error.is_some() {
            self.first_error = start.reload_error;
        }
    }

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
            assist: self.parts.assist,
            windows: crate::attempt::windows(
                &self.chart,
                &self.preset,
                self.parts.assist.expand_judge,
            ),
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

    #[must_use]
    pub fn ln_mode(&self) -> LnMode {
        match &self.playback {
            Some(p) => p.record.ln_mode,
            None => LnMode::in_effect(
                self.facts.long_notes,
                self.chart.meta.ln_mode,
                self.settings.player.ln_mode.mode(),
            ),
        }
    }

    #[must_use]
    pub fn assisted(&self) -> bool {
        self.facts.assisted
    }

    #[must_use]
    pub fn conditions(&self) -> Conditions {
        Conditions {
            ln_mode: self.chart.ln_mode_in_effect(self.ln_mode()),
            judge: JudgeAssist::of(self.parts.assist.expand_judge),
        }
    }

    #[must_use]
    pub fn attempt_tempo(&self) -> crate::AttemptTempo {
        crate::AttemptTempo::prepare(&self.chart, self.section())
    }

    pub fn admitted(&self, start: &PlayStart) {
        self.events.on_event(&SessionEvent::Start {
            attempt: start.attempt,
        });
    }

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

    #[must_use]
    pub const fn displayed(&self) -> GaugeIndex {
        self.displayed
    }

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
        let section = self.section();
        let conditions = self.conditions();
        let probe = Evaluator::new(
            &self.chart,
            &self.preset,
            conditions,
            &device,
            &InputStart::default(),
            section,
            0,
        );
        let end = probe.as_ref().map_or(TimeUs(0), Evaluator::final_deadline);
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
            ln_mode: conditions.ln_mode,
            judge: conditions.judge,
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
            logic: {
                let conditions = replay::verify::conditions(&playback.record, &self.chart);
                LogicConfig {
                    inputs: playback.inputs(),
                    effects: self.config.effects,
                    ln_mode: conditions.ln_mode,
                    judge: conditions.judge,
                }
            },
            window: TimeUs(end.0.saturating_sub(self.opens_at().0).max(0)),
        })
    }

    #[must_use]
    pub fn playback(&self) -> Option<&Arc<crate::Playback>> {
        self.playback.as_ref()
    }

    fn autoplay_device(&self) -> DeviceSettings {
        DeviceSettings {
            keyboard: KeyConfig::autoplay(),
            input_offset_us: 0,
            ..self.settings.device.clone()
        }
    }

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
        let conditions = self.conditions();
        let probe = Evaluator::new(
            &self.chart,
            &self.preset,
            conditions,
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
            ln_mode: conditions.ln_mode,
            judge: conditions.judge,
        };
        let end = probe.final_deadline().max(TimeUs(0));
        Ok(PlayPlan {
            device,
            logic,
            window: TimeUs(end.0.saturating_add(self.config.lead_in.0)),
        })
    }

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

    pub fn finish_play(&mut self, outcome: PlayOutcome) -> PlayReport {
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
        let finalized = if played {
            record.finalized
        } else {
            Some(TimeUs(0))
        };
        let (start, events, ln_mode) = (record.start, record.events, self.ln_mode());
        let play_record = finalized.map(|finalized| PlayRecord {
            ln_mode,
            assist: self.parts.assist,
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
                    assisted: self.facts.assisted,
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
            assisted: self.facts.assisted,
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

fn generated() -> eval::SourceProfile {
    eval::SourceProfile {
        input_offset: TimeUs(0),
        bindings: KeyConfig::autoplay().bindings(DeviceKind::Keyboard),
        axes: Vec::new(),
    }
}

#[derive(Debug)]
pub struct Session<O> {
    loaded: Loaded,
    audio: RunnerAudio<O>,
    sources: SourceSet,
    clock: VirtualClock,
    gate: Option<SessionGate>,
    #[cfg(feature = "dev-tools")]
    hooks: SoundHooks,
}

#[cfg(feature = "dev-tools")]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SoundHooks {
    pub ready: u32,
    pub closing: u32,
    pub cuts_at_closing: u32,
}

impl<O: AudioOutput + Wakes> Session<O> {
    #[must_use]
    pub const fn preset(&self) -> &RulePreset {
        self.loaded.preset()
    }

    #[must_use]
    pub const fn shelf(&self) -> &Shelf {
        self.loaded.shelf()
    }

    pub fn drain_scheduled(&mut self, f: impl FnMut(&::audio::Scheduled)) {
        self.audio.engine_mut().drain_scheduled(f);
    }

    #[must_use]
    pub fn now(&self) -> TimeUs {
        self.clock.now()
    }

    #[must_use]
    pub const fn root(&self) -> &DataRoot {
        self.loaded.root()
    }

    #[must_use]
    pub const fn audio(&self) -> &RunnerAudio<O> {
        &self.audio
    }

    #[cfg(feature = "dev-tools")]
    #[must_use]
    pub const fn sound_hooks(&self) -> SoundHooks {
        self.hooks
    }

    pub fn set_practice(&mut self, practice: Option<Practice>) -> Result<(), PracticeError> {
        self.loaded.set_practice(practice)?;
        if self.loaded.config.autoplay.is_none() {
            let engine = self.audio.engine_mut();
            let bank = std::sync::Arc::clone(engine.bank());
            let schedule = ::audio::BgmSchedule::new(self.loaded.audio_schedule());
            let _ = engine.replace(bank, schedule);
        }
        Ok(())
    }

    pub fn play(&mut self, script: PlayScript) -> Result<PlayReport, SessionPlayError> {
        match self.play_until(script, None)? {
            Some(report) => Ok(report),
            None => Err(SessionPlayError::Left),
        }
    }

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

    pub fn presentation(&mut self) -> Option<&crate::adjustment::PresentationSnapshot> {
        self.gate.as_mut().map(|g| g.reader.read())
    }

    #[must_use]
    pub const fn adjustments(&self) -> Option<&crate::AdjustDriver> {
        match &self.gate {
            Some(g) => Some(&g.adjust),
            None => None,
        }
    }

    pub const fn sources(&self) -> &SourceSet {
        &self.sources
    }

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

#[derive(Debug)]
struct SessionGate {
    gate: input::StartGate,
    adjust: crate::AdjustDriver,
    reader: crate::adjustment::PresentationReader,
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum SessionPlayError {
    #[error("the play cannot start")]
    Logic(#[source] LogicError),
    #[error("the round's audio cannot be restored")]
    Restore(#[source] RestoreError),
    #[error("the round cannot be prepared")]
    Refused(#[source] crate::PreparationRefusal),
    #[error("the player left before recording opened")]
    Left,
}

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

struct SessionRig<'s, O> {
    step: TimeUs,
    clock: &'s mut VirtualClock,
    sources: &'s mut SourceSet,
    audio: &'s mut RunnerAudio<O>,
    script: PlayScript,
    next_command: usize,
    pending: PendingCommands,
    origin: Option<TimeUs>,
    script_origin: Option<TimeUs>,
    participants: Vec<(input::DeviceId, Option<u64>)>,
    sounds: Option<AudioQueue>,
    screen: Option<RenderSide>,
    failure: Option<OutputError>,
    sealed: bool,
    restorer: Option<crate::Restorer>,
    restore: Option<Box<crate::Restore>>,
    gate: Option<crate::start_gate::ScriptedGate<'s>>,
    display_offset_us: i64,
    close_at: Option<TimeUs>,
    closing: bool,
    #[cfg(feature = "dev-tools")]
    hooks: &'s mut SoundHooks,
    #[cfg(feature = "dev-tools")]
    cuts: u32,
}

impl<O: AudioOutput + Wakes> SessionRig<'_, O> {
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
    fn opening(&mut self, origin: TimeUs, start: InputStart) -> Opening<input::SourceReader> {
        let sources = &*self.sources;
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

    fn closing(&self) -> Closing {
        Closing {
            arrivals: self.sources.arrivals().to_vec(),
            overflowed: self.sources.overflowed(),
            source_limited: self.sources.source_limited(),
            axis_out_of_range: self.sources.axis_out_of_range().collect(),
        }
    }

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
        let global = self.clock.now();
        let script_origin = *self
            .script_origin
            .get_or_insert(TimeUs(global.0 + lead_in.0));
        let now = TimeUs(global.0 - script_origin.0);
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

pub const RECORDING_MEMORY: usize = 512 << 20;

pub const SMALL_PARTS_BYTES: usize = 64 << 10;

pub const VIEW_NOTE_COPIES: usize = 5;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Reservation {
    pub fixed: usize,
    pub per_input: usize,
    pub judge_bins: usize,
    pub note_bins: usize,
}

impl Reservation {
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

    #[must_use]
    pub const fn bytes(&self, inputs: usize) -> usize {
        self.fixed
            .saturating_add(self.per_input.saturating_mul(inputs))
    }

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

    #[must_use]
    pub const fn fits(&self, inputs: usize) -> bool {
        self.bytes(inputs) <= RECORDING_MEMORY
    }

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

pub const SYSTEM_CONTROL_INPUTS: usize = 2;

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
