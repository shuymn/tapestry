//! Practice rounds (design.md "Mid-Chart Start and Section Repeat"): the
//! round's opening, its section and recording window, its ring-out and the
//! next round, its record, and the excerpt property end to end.
//!
//! Most tests run the example given there: 100 % speed, a 2 s lead-in,
//! input offset 0, aligned 1 ms steps and 48 kHz output; section
//! `[10 s, 20 s)` of a 180 s chart whose last target is a tap at 19.5 s,
//! with the tapestry preset's 180 ms late BAD edge. The rig below drives
//! the shared play lifecycle on a virtual clock with a real audio engine on
//! a simulated device, and logs when each thing happens on round 1's
//! timeline.

mod common;

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

use audio::{
    AudioEngine, HEADROOM, RecordingOutput, ScheduledKind, SimConfig, SimDevice, Sound, SoundBank,
};
use bms_model::{Chart, ChartBuilder, SoundId, Speed, TimeUs};
use common::{MS, lane, tapestry_settings};
use eval::{ControlId, JudgeEventKind};
use game::{
    AudioQueue, ChartIngest, Closing, Command, DataRoot, IngestError, Ingested, InputWaitError,
    Loaded, Opening, Parts, PlayEnd, PlayReport, Practice, RESTORE_AHEAD, RecordRef, RecordSink,
    RenderSide, Restore, RestoreError, Restored, Restorer, Rig, SaveError, SessionConfig,
};
use input::{
    Action, DeviceId, DeviceKind, InputAdapter, Packet, ScriptItem, ScriptedInput, SourceReader,
    SourceSet,
};
use replay::{BuildProvenance, PlayRecord, PlayType, ReceiveMethod};
use rules::GaugeValue;

const RATE: u32 = 48_000;
const PERIOD: u32 = 480;
/// Where the rig's clock starts.
const CLOCK_START: i64 = 1_000 * MS;
/// Lane 1's key in the default key config (Z).
const Z: ControlId = ControlId(0x2c);

/// The section and lead-in of the example.
const SECTION: (i64, i64) = (10_000 * MS, 20_000 * MS);
const LEAD_IN: TimeUs = TimeUs(2_000 * MS);

/// Reads the chart it holds, whatever the file.
struct Built(Chart);

impl ChartIngest for Built {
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
        _speed: Speed,
    ) -> Result<Ingested, IngestError> {
        Ok(Ingested {
            labels: game::ChartLabels::default(),
            profile: bms_model::ChartProfile::of(&self.0, &[]),
            chart: self.0.clone(),
            warnings: Vec::new(),
            seeded: false,
        })
    }
}

/// The example's chart: a 60 s BGM sound at 5 s (sound 0), a short one at 20.5 s
/// and 30 s (sound 1); taps on lane 1 at 9 s, then the targets at 10, 12,
/// 14, 16 and 19.5 s, and at 179 s; a tap on lane 2 at 20.4 s with key
/// sound 2, after the section.
fn example_chart() -> Chart {
    let mut b = ChartBuilder::new(120_000)
        .sound("long.wav")
        .sound("short.wav")
        .sound("key.wav")
        .bgm(TimeUs(5_000 * MS), SoundId(0))
        .bgm(TimeUs(20_500 * MS), SoundId(1))
        .bgm(TimeUs(30_000 * MS), SoundId(1))
        .tap(lane(2), TimeUs(20_400 * MS));
    for t in [9_000, 10_000, 12_000, 14_000, 16_000, 19_500, 179_000] {
        b = b.tap(lane(1), TimeUs(t * MS));
    }
    let mut chart = b.build().unwrap();
    chart.lanes[2][0].sound = Some(SoundId(2));
    chart
}

/// The level of frame `k` of the long sound: its 10 ms block number plus 1,
/// so the output tells how far into the sound a frame is.
fn long_level(k: usize) -> i16 {
    i16::try_from(k / 480 % 1_000 + 1).unwrap()
}

/// Sound 0 lasts 60 s ([`long_level`]); sounds 1 and 2 are 0.1 s at 3000
/// and 5000.
fn bank() -> Arc<SoundBank> {
    Arc::new(SoundBank::from_sounds(
        RATE,
        vec![
            Sound::mono((0..60 * RATE as usize).map(long_level).collect()),
            Sound::mono(vec![3_000; RATE as usize / 10]),
            Sound::mono(vec![5_000; RATE as usize / 10]),
        ],
    ))
}

/// When something happened, on the rig's clock.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Ev {
    Open { at: i64, opened_at: TimeUs },
    RingOut { at: i64, fade: TimeUs, end: TimeUs },
    Done { at: i64 },
    Cancel { at: i64 },
    Restored { at: i64, how: Restored },
    Close { at: i64 },
    Save { at: i64 },
}

type Log = Rc<RefCell<Vec<Ev>>>;

/// Saves in memory, logging when, and taking `delay` of the clock: a slow
/// write.
struct Saves {
    clock: Rc<Cell<i64>>,
    log: Log,
    delay: i64,
    records: Rc<RefCell<Vec<PlayRecord>>>,
}

impl RecordSink for Saves {
    fn save(&mut self, rec: &PlayRecord) -> Result<RecordRef, SaveError> {
        self.log.borrow_mut().push(Ev::Save {
            at: self.clock.get(),
        });
        self.clock.set(self.clock.get() + self.delay);
        self.records.borrow_mut().push(rec.clone());
        Ok(RecordRef {
            path: PathBuf::from("memory"),
        })
    }
}

/// A rig on a virtual clock, 1 ms a step, with an audio engine playing
/// into a simulated device stepped through the clock, and a keyboard fed by
/// a script on the clock. Commands are given by round and play time.
struct Rounds {
    clock: Rc<Cell<i64>>,
    sources: SourceSet,
    script: ScriptedInput,
    engine: AudioEngine,
    out: RecordingOutput<SimDevice>,
    queue: AudioQueue,
    /// (round from 1, play time, command).
    commands: Vec<(usize, i64, Command)>,
    round: usize,
    origin: i64,
    sealed: bool,
    done: Cell<bool>,
    log: Log,
    reports: Vec<PlayReport>,
    /// The rounds' restorer, as the player's rig keeps one.
    restorer: Option<Restorer>,
    /// The round's restore, planned at its opening.
    restore: Option<Box<Restore>>,
    /// The origin the engine plays on.
    engine_origin: i64,
    /// A refusal `restore_audio` gives instead of planning.
    refuse_restore: Option<RestoreError>,
    /// The results shown, by round.
    shown: Vec<usize>,
    /// Each result screen shown, as it showed.
    screens: Vec<game::ResultScreen>,
    /// Commands pressed by a record sink while a round is saved, taken
    /// first.
    pressed: Rc<RefCell<Vec<Command>>>,
    /// READY states opened ([`Rig::ready_began`]) and rounds admitted to
    /// Closing ([`Rig::closing_began`]).
    readies: u32,
    closings: u32,
}

impl Rounds {
    fn new(
        schedule: Vec<audio::ScheduledSound>,
        queued: u32,
        log: &Log,
        clock: &Rc<Cell<i64>>,
    ) -> Self {
        let mut sources = SourceSet::new(common::sources()).unwrap();
        let mut script = ScriptedInput::new(vec![ScriptItem {
            at: TimeUs(i64::MIN),
            action: Action::Connect(DeviceId(4), DeviceKind::Keyboard),
        }]);
        script.poll(TimeUs(CLOCK_START), &mut sources);
        let engine =
            AudioEngine::with_schedule(bank(), schedule.clone(), RATE, PERIOD, 64, 4_096).unwrap();
        let restorer = Some(Restorer::new(engine.seek_source(), schedule));
        let dev = SimDevice::new(SimConfig {
            queue_periods: queued,
            ..SimConfig::steady(RATE, PERIOD, TimeUs(CLOCK_START))
        });
        Self {
            clock: Rc::clone(clock),
            sources,
            script,
            engine,
            out: RecordingOutput::new(dev, 40 * RATE as usize),
            queue: game::audio_link(1).1,
            commands: Vec::new(),
            round: 0,
            origin: 0,
            sealed: false,
            done: Cell::new(false),
            log: Rc::clone(log),
            reports: Vec::new(),
            restorer,
            restore: None,
            engine_origin: 0,
            refuse_restore: None,
            shown: Vec::new(),
            screens: Vec::new(),
            pressed: Rc::default(),
            readies: 0,
            closings: 0,
        }
    }

    fn at(&self) -> i64 {
        self.clock.get()
    }

    /// Every buffer event due before now, or at now with `through`.
    fn step_audio(&mut self, through: bool) {
        loop {
            let at = self.out.inner().next_wake().0;
            if at > self.at() || (at == self.at() && !through) {
                return;
            }
            self.engine
                .step(&mut self.out, self.queue.commands())
                .unwrap();
        }
    }

    fn push(&self, ev: Ev) {
        self.log.borrow_mut().push(ev);
    }
}

impl Rig for Rounds {
    type Reader = SourceReader;
    type ScreenError = std::convert::Infallible;
    type ResultPrep = ();

    fn now(&self) -> TimeUs {
        TimeUs(self.at())
    }

    fn wait(&mut self) {
        self.clock.set(self.at() + MS);
        assert!(
            self.at() < CLOCK_START + 120_000 * MS,
            "the run did not end within two minutes of its clock"
        );
        self.script.poll(TimeUs(self.at()), &mut self.sources);
        self.step_audio(false);
    }

    fn stepped(&mut self, aborted: bool) {
        if !aborted {
            self.step_audio(true);
        }
    }

    fn take(&mut self) -> Option<Command> {
        if let Some(c) = self.pressed.borrow_mut().pop() {
            return Some(c);
        }
        let now = self.at() - self.origin;
        let i = self
            .commands
            .iter()
            .position(|&(round, at, _)| round == self.round && at <= now)?;
        Some(self.commands.remove(i).2)
    }

    fn quitting(&self) -> bool {
        false
    }

    fn prepare_screen(&mut self) -> Result<(), Self::ScreenError> {
        Ok(())
    }

    fn open(&mut self, lead_in: TimeUs) -> Result<Opening<SourceReader>, InputWaitError> {
        let now = TimeUs(self.at());
        let origin = TimeUs(now.0 + lead_in.0);
        let recorded = game::DeviceSettings::default().keyboard.recorded();
        let devices: Vec<_> = self.sources.devices().map(|(d, _)| d).collect();
        for d in devices {
            self.sources.set_recorded(d, recorded.clone());
        }
        self.sources.gate_mut().reset();
        let start = self.sources.open_play(now, origin);
        self.round += 1;
        self.origin = origin.0;
        self.push(Ev::Open {
            at: now.0,
            opened_at: start.opened_at,
        });
        Ok(Opening {
            origin,
            start,
            readers: self.sources.take_readers(),
            kinds: self.sources.participants().map(|(_, k)| k).collect(),
            axes: Vec::new(),
        })
    }

    fn ready_began(&mut self) {
        self.readies += 1;
    }

    fn closing_began(&mut self, _at: TimeUs) {
        self.closings += 1;
    }

    fn start(&mut self, origin: TimeUs, sounds: AudioQueue, _screen: RenderSide) {
        self.engine.restart(origin);
        self.engine_origin = origin.0;
        // As the audio thread applies a round's restore with its start.
        if let Some(r) = self.restore.take() {
            let how = r.apply(&mut self.engine);
            self.push(Ev::Restored { at: self.at(), how });
        }
        self.queue = sounds;
        self.sealed = false;
        self.done.set(false);
    }

    fn restore_ready(&mut self, _at: TimeUs) -> Result<(), RestoreError> {
        self.restorer
            .as_ref()
            .ok_or(RestoreError::NotPrepared)?
            .check()
    }

    fn restore_audio(&mut self, origin: TimeUs, at: TimeUs) -> Result<(), RestoreError> {
        if let Some(e) = self.refuse_restore {
            return Err(e);
        }
        // The line of the opening's origin, as the player's rig reads it
        // from the audio thread.
        let mut line = self.engine.frame_line();
        line.base_us += origin.0 - self.engine_origin;
        let restorer = self.restorer.as_ref().ok_or(RestoreError::NotPrepared)?;
        self.restore = Some(restorer.plan(line, at)?);
        Ok(())
    }

    fn focus_lost(&self) -> bool {
        false
    }

    fn connected(&self) -> bool {
        true
    }

    fn audio_failure(&self) -> Option<audio::OutputError> {
        None
    }

    fn screen_failed(&self) -> bool {
        false
    }

    fn cancel_audio(&mut self) {
        self.push(Ev::Cancel { at: self.at() });
        self.engine.stop();
        while self.queue.commands().pop().is_ok() {}
    }

    fn seal_audio(&mut self) {
        self.sealed = true;
    }

    fn ring_out(&mut self, fade_at: TimeUs, end_at: TimeUs) {
        self.push(Ev::RingOut {
            at: self.at(),
            fade: fade_at,
            end: end_at,
        });
        self.engine.ring_out(fade_at, end_at);
        self.sealed = true;
    }

    fn audio_done(&self) -> bool {
        let m = self.engine.mixer();
        let done = self.sealed
            && self.queue.is_empty()
            && m.pending() == 0
            && m.sounding() == 0
            && self.engine.bgm_left() == 0;
        if done && !self.done.replace(true) {
            self.log.borrow_mut().push(Ev::Done { at: self.at() });
        }
        done
    }

    fn close(&mut self) -> Result<Closing, InputWaitError> {
        self.push(Ev::Close { at: self.at() });
        let closing = Closing {
            arrivals: self.sources.arrivals().to_vec(),
            overflowed: self.sources.overflowed(),
            source_limited: self.sources.source_limited(),
            axis_out_of_range: self.sources.axis_out_of_range().collect(),
        };
        self.sources.close_recording();
        Ok(closing)
    }

    fn ended(&mut self, report: &PlayReport) {
        self.reports.push(report.clone());
    }

    fn show_end(&mut self, _report: &PlayReport, screen: &game::ResultScreen) {
        self.screens.push(screen.clone());
        if self.shown.last() != Some(&self.round) {
            self.shown.push(self.round);
        }
    }
}

fn config() -> SessionConfig {
    SessionConfig {
        lead_in: TimeUs(1_000 * MS),
        step: TimeUs(MS),
        start: TimeUs(CLOCK_START),
        effects: 4_096,
        seed: 0,
        speed: Speed::NORMAL,
        app_version: "0.0.0-test".to_owned(),
        provenance: BuildProvenance::Development,
        receive: ReceiveMethod::Scripted,
        autoplay: None,
    }
}

/// The example's practice: the section repeated, every gauge at its start.
fn example_practice(loaded: &Loaded) -> Practice {
    Practice {
        start: TimeUs(SECTION.0),
        end: TimeUs(SECTION.1),
        lead_in: LEAD_IN,
        initial_gauges: loaded.preset().gauges.iter().map(|g| g.start).collect(),
        repeat: true,
    }
}

/// The chart loaded under the tapestry preset, saving to `saves`.
fn load(dir: &Path, chart: Chart, saves: Saves, config: SessionConfig) -> Loaded {
    load_with(dir, chart, saves, config, 0, None)
}

/// Session events seen, in order.
#[derive(Clone, Default)]
struct Events(Rc<RefCell<Vec<game::SessionEvent>>>);

impl game::SessionEventSink for Events {
    fn on_event(&mut self, ev: &game::SessionEvent) {
        self.0.borrow_mut().push(*ev);
    }
}

/// [`load`] with the keyboard's input offset, and the session events into
/// `events`.
fn load_with(
    dir: &Path,
    chart: Chart,
    saves: impl RecordSink + 'static,
    config: SessionConfig,
    input_offset_us: i64,
    events: Option<Events>,
) -> Loaded {
    let root = DataRoot::new(dir.to_owned());
    let mut settings = tapestry_settings(&root);
    settings.device.input_offset_us = input_offset_us;
    let chart_path = dir.join("play.chart");
    std::fs::write(&chart_path, b"built in code").unwrap();
    let standard = Parts::standard(&root, &settings.player);
    let parts = match events {
        Some(events) => Parts {
            ingest: Box::new(Built(chart)),
            records: Some(Box::new(saves)),
            events: Box::new(events),
            ..standard
        },
        None => Parts {
            ingest: Box::new(Built(chart)),
            records: Some(Box::new(saves)),
            ..standard
        },
    };
    Loaded::load(root, settings, &chart_path, config, parts).unwrap()
}

/// What a run of the example's rounds left: the log, the reports, the saved
/// records, the rig, and round 1's origin on the clock.
struct Run {
    log: Vec<Ev>,
    reports: Vec<PlayReport>,
    records: Vec<PlayRecord>,
    rig: Rounds,
}

impl Run {
    /// Round 1's play time of a clock time.
    fn t(&self, at: i64) -> i64 {
        let Some(&Ev::Open { at: opened, .. }) = self.log.first() else {
            panic!("no round opened");
        };
        at - opened + SECTION.0 - LEAD_IN.0 - RESTORE_AHEAD.0
    }
}

/// Runs the example's rounds with `queued` periods on the output, a save taking
/// `save_delay`, and `commands`, until a quit in round 2 at 9 s.
fn example_rounds(queued: u32, save_delay: i64, commands: &[(usize, i64, Command)]) -> Run {
    example_rounds_pressing(queued, save_delay, commands, false)
}

/// [`Saves`] that also presses the quit key while it saves round 1.
struct QuitWhileSaving {
    saves: Saves,
    pressed: Rc<RefCell<Vec<Command>>>,
    saved: usize,
}

impl RecordSink for QuitWhileSaving {
    fn save(&mut self, rec: &PlayRecord) -> Result<RecordRef, SaveError> {
        self.saved += 1;
        if self.saved == 1 {
            self.pressed.borrow_mut().push(Command::Quit);
        }
        self.saves.save(rec)
    }
}

/// [`example_rounds`], with the quit key pressed while round 1 is saved
/// when `quit_while_saving`.
fn example_rounds_pressing(
    queued: u32,
    save_delay: i64,
    commands: &[(usize, i64, Command)],
    quit_while_saving: bool,
) -> Run {
    let dir = tempfile::tempdir().unwrap();
    let clock = Rc::new(Cell::new(CLOCK_START));
    let log = Log::default();
    let records = Rc::new(RefCell::new(Vec::new()));
    let saves = Saves {
        clock: Rc::clone(&clock),
        log: Rc::clone(&log),
        delay: save_delay,
        records: Rc::clone(&records),
    };
    let pressed: Rc<RefCell<Vec<Command>>> = Rc::default();
    let mut loaded = if quit_while_saving {
        let sink = QuitWhileSaving {
            saves,
            pressed: Rc::clone(&pressed),
            saved: 0,
        };
        load_with(dir.path(), example_chart(), sink, config(), 0, None)
    } else {
        load(dir.path(), example_chart(), saves, config())
    };
    loaded
        .set_practice(Some(example_practice(&loaded)))
        .unwrap();
    let mut rig = Rounds::new(loaded.audio_schedule(), queued, &log, &clock);
    rig.pressed = pressed;
    rig.commands = commands.to_vec();
    rig.commands.push((2, 9_000 * MS, Command::Quit));
    let left = game::live::run_chart(&mut loaded, &mut rig).unwrap();
    assert_eq!(left, game::Leave::Back);
    let log = log.borrow().clone();
    let records = records.borrow().clone();
    Run {
        log,
        reports: std::mem::take(&mut rig.reports),
        records,
        rig,
    }
}

/// The first logged event `pick` takes, as round 1's play time.
fn first(run: &Run, pick: impl Fn(&Ev) -> Option<i64>) -> i64 {
    run.t(run.log.iter().find_map(pick).expect("logged"))
}

#[test]
fn section_round_rings_out_and_repeats() {
    let mut run = example_rounds(2, 0, &[]);
    assert_eq!(run.reports.len(), 2);
    let round1 = &run.reports[0];
    assert_eq!(round1.end, PlayEnd::Completed);
    assert_eq!(round1.tail_cut, None);
    // Round 1 opened 200 ms before its lead-in's start, at chart time
    // 7.8 s.
    assert_eq!(
        run.log[0],
        Ev::Open {
            at: CLOCK_START,
            opened_at: TimeUs(7_800 * MS)
        }
    );
    // SongEnd at the section's final deadline, 19.5 s + 180 ms.
    let song_end: Vec<TimeUs> = round1
        .live
        .iter()
        .filter(|e| e.kind == JudgeEventKind::SongEnd)
        .map(|e| e.time)
        .collect();
    assert_eq!(song_end, [TimeUs(19_680_000)]);
    // Completion and the close in the step at 19.681 s, where the ring-out
    // is sent.
    assert_eq!(
        first(&run, |e| match *e {
            Ev::Close { at } => Some(at),
            _ => None,
        }),
        19_681 * MS
    );
    let Some(&Ev::RingOut { at, fade, end }) =
        run.log.iter().find(|e| matches!(e, Ev::RingOut { .. }))
    else {
        panic!("no ring-out");
    };
    assert_eq!(run.t(at), 19_681 * MS);
    assert_eq!((fade, end), (TimeUs(20_681 * MS), TimeUs(21_181 * MS)));
    // The record is saved only after the engine reported the ring-out
    // done, in the step at 21.181 s.
    let done = first(&run, |e| match *e {
        Ev::Done { at } => Some(at),
        _ => None,
    });
    let saved = first(&run, |e| match *e {
        Ev::Save { at } => Some(at),
        _ => None,
    });
    assert!(done <= saved, "{done} {saved}");
    assert_eq!(saved, 21_181 * MS);
    let save_index = run.log.iter().position(|e| matches!(e, Ev::Save { .. }));
    let done_index = run.log.iter().position(|e| matches!(e, Ev::Done { .. }));
    assert!(done_index < save_index);
    assert_eq!(run.records.len(), 2);
    assert_eq!(run.records[0].status.end, replay::EndStatus::PlayedToEnd);
    // During the ring-out the BGM event at 20.5 s and the autoplay key
    // sound of the note at 20.4 s started; the one at 30 s never did.
    let mut starts = Vec::new();
    run.rig.engine.drain_scheduled(|s| {
        if let ScheduledKind::Bgm { time } = s.kind {
            starts.push(time.0);
        }
    });
    for t in [20_400 * MS, 20_500 * MS] {
        assert!(starts.contains(&t), "{t} {starts:?}");
    }
    assert!(!starts.contains(&(30_000 * MS)), "{starts:?}");
    // Round 2's recording opened at 21.182 s, at its own chart time 7.8 s.
    let opens: Vec<(i64, TimeUs)> = run
        .log
        .iter()
        .filter_map(|e| match *e {
            Ev::Open { at, opened_at } => Some((run.t(at), opened_at)),
            _ => None,
        })
        .collect();
    assert_eq!(opens[1], (21_182 * MS, TimeUs(7_800 * MS)));
    // Each round's restore was planned on its opening's origin and placed
    // at its lead-in's start.
    let restored: Vec<Restored> = run
        .log
        .iter()
        .filter_map(|e| match *e {
            Ev::Restored { how, .. } => Some(how),
            _ => None,
        })
        .collect();
    assert_eq!(restored, [Restored::First, Restored::First]);
    // The 60 s BGM voice that started at 5 s is playing 3 s in at round 2's
    // lead-in start, 200 ms after its opening, restored at full gain: the
    // first frame that sounds is that start's, the first of its 3.00 s
    // block.
    let left: Vec<f32> = run.rig.out.samples().iter().step_by(2).copied().collect();
    // Frame `n` plays at `CLOCK_START + (n + 480) / RATE`, and round 1's
    // chart time 7.8 s at `CLOCK_START`.
    let lead_in =
        usize::try_from((21_382 - 7_800 - 10) * MS * i64::from(RATE) / 1_000_000).unwrap();
    let entry = (lead_in - 4 * PERIOD as usize..)
        .find(|&f| left[f] != 0.0)
        .unwrap();
    assert_eq!(entry, lead_in);
    let level = left[entry] / HEADROOM * 32_768.0;
    assert_eq!(level, 301.0);
    // Silent before, from round 1's ring-out's end at 21.181 s.
    let rung = usize::try_from((21_181 - 7_800 - 10) * MS * i64::from(RATE) / 1_000_000).unwrap();
    assert!(left[rung - 1] > 0.0);
    assert!(left[rung..entry].iter().all(|&x| x == 0.0));
}

#[test]
fn early_done_report_waits_for_end_at() {
    for queued in [2, 3] {
        let run = example_rounds(queued, 0, &[]);
        let done = first(&run, |e| match *e {
            Ev::Done { at } => Some(at),
            _ => None,
        });
        // The engine mixes ahead: it reports done before 21.181 s.
        assert!(done < 21_181 * MS, "{queued} queued: done at {done}");
        let saved = first(&run, |e| match *e {
            Ev::Save { at } => Some(at),
            _ => None,
        });
        assert_eq!(saved, 21_181 * MS, "{queued} queued");
        let Some(Ev::Open { at, .. }) = run
            .log
            .iter()
            .filter(|e| matches!(e, Ev::Open { .. }))
            .nth(1)
        else {
            panic!("no round 2");
        };
        assert_eq!(run.t(*at), 21_182 * MS, "{queued} queued");
    }
}

#[test]
fn retry_cuts_the_ring_out_and_saves() {
    let run = example_rounds(2, 0, &[(1, 20_900 * MS, Command::Retry)]);
    let round1 = &run.reports[0];
    assert_eq!(round1.end, PlayEnd::Completed);
    assert_eq!(round1.tail_cut, Some(game::AbortCause::Retry));
    // The ring-out was under way, and was cut in that step: the audio
    // stopped at 20.9 s, before its end, and the frozen record was saved
    // then.
    let rung = first(&run, |e| match *e {
        Ev::RingOut { at, .. } => Some(at),
        _ => None,
    });
    assert_eq!(rung, 19_681 * MS);
    let cancel = first(&run, |e| match *e {
        Ev::Cancel { at } => Some(at),
        _ => None,
    });
    assert_eq!(cancel, 20_900 * MS);
    let saved = first(&run, |e| match *e {
        Ev::Save { at } => Some(at),
        _ => None,
    });
    assert_eq!(saved, 20_900 * MS);
    assert!(round1.saved.as_ref().is_some_and(Result::is_ok));
    assert_eq!(run.records[0].status.end, replay::EndStatus::PlayedToEnd);
    assert_eq!(run.records[0].status.finalized, TimeUs(19_680_999));
    // The retry starts the round over.
    assert_eq!(run.reports.len(), 2);
}

/// C26-1: each practice round opens its own READY: the first, the
/// automatic repeat after its ring-out (whose ring-out opens none) and a
/// retry in the repeat's lead-in; the quit in the third's lead-in leaves
/// with no Closing.
#[test]
fn each_round_opens_one_ready() {
    let run = example_rounds(
        2,
        0,
        &[
            (2, 8_500 * MS, Command::Retry),
            (3, 9_000 * MS, Command::Quit),
        ],
    );
    assert_eq!(run.reports.len(), 3);
    assert_eq!(run.reports[0].end, PlayEnd::Completed);
    assert_eq!(
        run.reports[1].end,
        PlayEnd::Aborted(game::AbortCause::Retry)
    );
    assert_eq!((run.rig.readies, run.rig.closings), (3, 0));
}

/// The quit key during a round's ring-out skips the rest of it to the
/// round's result, a repeated round's too, instead of leaving the rounds:
/// the audio stops in that step, the frozen record is saved complete, and
/// the quit key on the result then leaves (design.md "Audio tail").
#[test]
fn quit_skips_the_ring_out_to_the_rounds_result() {
    let run = example_rounds(
        2,
        0,
        &[
            (1, 20_900 * MS, Command::Quit),
            (1, 21_500 * MS, Command::Quit),
        ],
    );
    let [round1] = &run.reports[..] else {
        panic!("{} rounds", run.reports.len());
    };
    assert_eq!(round1.end, PlayEnd::Completed);
    assert!(round1.tail_skipped);
    assert_eq!(round1.tail_cut, None);
    assert_eq!(run.rig.shown, [1]);
    let cancel = first(&run, |e| match *e {
        Ev::Cancel { at } => Some(at),
        _ => None,
    });
    assert_eq!(cancel, 20_900 * MS);
    let saved = first(&run, |e| match *e {
        Ev::Save { at } => Some(at),
        _ => None,
    });
    assert_eq!(saved, 20_900 * MS);
    assert!(round1.saved.as_ref().is_some_and(Result::is_ok));
    assert_eq!(run.records.len(), 1);
    assert_eq!(run.records[0].status.end, replay::EndStatus::PlayedToEnd);
    assert_eq!(run.records[0].status.finalized, TimeUs(19_680_999));
    // Nothing sounds after the skip: frame `n` plays at
    // `CLOCK_START + (n + 480) / RATE`, round 1's chart time 7.8 s at
    // `CLOCK_START`, and the output queues two periods ahead.
    let left: Vec<f32> = run.rig.out.samples().iter().step_by(2).copied().collect();
    let cut = usize::try_from((20_900 - 7_800 + 20) * MS * i64::from(RATE) / 1_000_000).unwrap();
    assert!(left[..cut].iter().any(|&x| x != 0.0));
    assert!(left[cut..].iter().all(|&x| x == 0.0));
}

/// A round starts at its section's start (10 s): the quit key in the step
/// before it, in the lead-in, leaves the rounds with no result; from the
/// step at it on it closes the round, ended midway, and its result shows
/// once Closing ran out, never cleared, which the quit key at 11.5 s
/// leaves.
#[test]
fn a_rounds_quit_shows_its_result_from_the_sections_start() {
    for (at, shown) in [(9_999 * MS, vec![]), (10_000 * MS, vec![1])] {
        let run = example_rounds(
            2,
            0,
            &[(1, at, Command::Quit), (1, 11_500 * MS, Command::Quit)],
        );
        let [round1] = &run.reports[..] else {
            panic!("{at}: {} rounds", run.reports.len());
        };
        assert_eq!(round1.end, PlayEnd::Aborted(game::AbortCause::Quit), "{at}");
        assert_eq!(run.rig.shown, shown, "{at}");
        for record in &run.records {
            assert_eq!(record.status.end, replay::EndStatus::EndedMidway, "{at}");
        }
        if !shown.is_empty() {
            assert_eq!(run.records.len(), 1);
            let evaluation = round1.result.as_ref().unwrap().evaluation.as_ref().unwrap();
            assert!(evaluation.gauges.iter().all(|g| !g.cleared), "{at}");
        }
    }
}

/// [`Saves`] that answers every best before the play as `best`, noting
/// each key it is asked.
struct BestSaves {
    saves: Saves,
    best: game::BestLookup,
    asked: Rc<Cell<usize>>,
}

impl RecordSink for BestSaves {
    fn save(&mut self, rec: &PlayRecord) -> Result<RecordRef, SaveError> {
        self.saves.save(rec)
    }

    fn best_before(&mut self, _: &game::BestKey, _: &rules::RulePreset) -> game::BestLookup {
        self.asked.set(self.asked.get() + 1);
        self.best.clone()
    }
}

/// A round's result compares with no best (design.md "Personal Bests",
/// skin projections): its largest EX score counts the section's notes
/// while a best is the whole chart's, so a best of 16, the whole chart's
/// largest, over the section's 10 would read 160 %. Its best is
/// unavailable, read from no store, while its own rate stays.
#[test]
fn a_rounds_result_compares_with_no_best() {
    let dir = tempfile::tempdir().unwrap();
    let clock = Rc::new(Cell::new(CLOCK_START));
    let log = Log::default();
    let asked = Rc::new(Cell::new(0));
    let sink = BestSaves {
        saves: Saves {
            clock: Rc::clone(&clock),
            log: Rc::clone(&log),
            delay: 0,
            records: Rc::default(),
        },
        best: game::BestLookup::Known(game::BestScore {
            plays: 1,
            ex: Some(16),
            bp: Some(0),
            max_combo: None,
            clear: Some(game::BestLamp::FullCombo),
        }),
        asked: Rc::clone(&asked),
    };
    let mut loaded = load_with(dir.path(), example_chart(), sink, config(), 0, None);
    loaded
        .set_practice(Some(example_practice(&loaded)))
        .unwrap();
    let mut rig = Rounds::new(loaded.audio_schedule(), 2, &log, &clock);
    rig.commands = vec![
        (1, 10_000 * MS, Command::Quit),
        (1, 11_500 * MS, Command::Quit),
    ];
    let left = game::live::run_chart(&mut loaded, &mut rig).unwrap();
    assert_eq!(left, game::Leave::Back);
    assert_eq!(rig.shown, vec![1]);
    let game::ViewStatus::Ready(own) = rig.screens[0].status() else {
        panic!("{:?}", rig.screens[0].status());
    };
    assert_eq!((own.figures.notes, own.figures.max_ex), (5, 10));
    assert!(own.figures.rate.is_some());
    assert_eq!(own.best, Some(game::BestCompare::Unavailable));
    assert_eq!(asked.get(), 0);
}

/// The quit key pressed while a repeated round is saved, after its
/// ring-out ran to its end, is the skip to that round's result: the result
/// shows instead of the next round starting, and the quit key on it at
/// 25 s leaves the rounds.
#[test]
fn a_quit_during_a_rounds_save_shows_its_result() {
    let run = example_rounds_pressing(2, 0, &[(1, 25_000 * MS, Command::Quit)], true);
    let [round1] = &run.reports[..] else {
        panic!("{} rounds", run.reports.len());
    };
    assert_eq!((round1.end, round1.tail_cut), (PlayEnd::Completed, None));
    assert!(!round1.tail_skipped);
    assert_eq!(run.rig.shown, [1]);
    assert!(run.rig.pressed.borrow().is_empty());
    let opens = run
        .log
        .iter()
        .filter(|e| matches!(e, Ev::Open { .. }))
        .count();
    assert_eq!(opens, 1);
}

/// The quit key pressed while a round the quit key ended at 15 s, as it
/// played, is saved is taken with that round: its result shows and stays
/// until the quit key on it at 25 s leaves the rounds.
#[test]
fn a_quit_during_an_aborted_rounds_save_keeps_its_result() {
    let run = example_rounds_pressing(
        2,
        0,
        &[
            (1, 15_000 * MS, Command::Quit),
            (1, 25_000 * MS, Command::Quit),
        ],
        true,
    );
    let [round1] = &run.reports[..] else {
        panic!("{} rounds", run.reports.len());
    };
    assert_eq!(round1.end, PlayEnd::Aborted(game::AbortCause::Quit));
    assert!(round1.saved.as_ref().is_some_and(Result::is_ok));
    assert_eq!(run.rig.shown, [1]);
    assert!(run.rig.pressed.borrow().is_empty());
    // Left by the quit at 25 s, not at once.
    assert!(
        run.t(run.rig.at()) >= 25_000 * MS,
        "{}",
        run.t(run.rig.at())
    );
}

#[test]
fn saving_never_delays_the_ring_out() {
    // A ring-out run to its end, and one skipped to the round's result by
    // the quit key at 20.9 s and left there, each with an instant save and
    // one taking 400 ms.
    let skipped = vec![
        (1, 20_900 * MS, Command::Quit),
        (1, 21_500 * MS, Command::Quit),
    ];
    for commands in [vec![], skipped] {
        let instant = example_rounds(2, 0, &commands);
        let slow = example_rounds(2, 400 * MS, &commands);
        // Everything of round 1 up to its save, at the same times.
        let round1 = |run: &Run| -> Vec<Ev> {
            let to = run
                .log
                .iter()
                .position(|e| matches!(e, Ev::Save { .. }))
                .unwrap();
            run.log[..=to].to_vec()
        };
        assert_eq!(round1(&instant), round1(&slow));
        assert!(
            round1(&instant)
                .iter()
                .any(|e| matches!(e, Ev::RingOut { .. }))
        );
        // The quit skips the rest of the ring-out in its step, before the
        // save.
        if !commands.is_empty() {
            assert!(round1(&slow).contains(&Ev::Cancel {
                at: CLOCK_START + 20_900 * MS - 7_800 * MS
            }));
        }
        // The fade and the stop on the output, sample for sample, through
        // the ring-out's end.
        // Frame `n` plays at `CLOCK_START + (n + 480) / RATE`, and round
        // 1's chart time 7.8 s at `CLOCK_START`.
        // A skip stops the output at 20.9 s.
        let end = usize::try_from((21_181 - 7_800) * MS * i64::from(RATE) / 1_000_000).unwrap();
        let (a, b) = (instant.rig.out.samples(), slow.rig.out.samples());
        let n = (2 * end).min(a.len());
        assert!(n > 2 * 600_000, "{n}");
        assert_eq!(a[..n], b[..n]);
        assert_eq!(instant.records[0], slow.records[0]);
    }
}

#[test]
fn section_round_records_its_conditions() {
    let dir = tempfile::tempdir().unwrap();
    let clock = Rc::new(Cell::new(CLOCK_START));
    let log = Log::default();
    let records = Rc::new(RefCell::new(Vec::new()));
    let saves = Saves {
        clock: Rc::clone(&clock),
        log: Rc::clone(&log),
        delay: 0,
        records: Rc::clone(&records),
    };
    // A user preset whose survival gauge has another ID: a what-if under it
    // starts that gauge at its start value.
    let presets = dir.path().join("presets");
    std::fs::create_dir_all(&presets).unwrap();
    let mut renamed = rules::tapestry();
    renamed.gauges[1].id = "other".to_owned();
    std::fs::write(presets.join("renamed.toml"), game::preset_to_toml(&renamed)).unwrap();
    let mut loaded = load(dir.path(), example_chart(), saves, config());
    let mut reports = Vec::new();
    let ids: Vec<String> = loaded
        .preset()
        .gauges
        .iter()
        .map(|g| g.id.clone())
        .collect();
    assert_eq!(ids, ["normal", "survival"]);
    let pct = |n: i64| GaugeValue(n * GaugeValue::PERCENT);
    for repeat in [true, false] {
        let practice = Practice {
            initial_gauges: vec![pct(50), pct(70)],
            repeat,
            ..example_practice(&loaded)
        };
        loaded.set_practice(Some(practice)).unwrap();
        let mut rig = Rounds::new(loaded.audio_schedule(), 2, &log, &clock);
        // Round 1 is closed by a quit at 18 s, and its result, shown once
        // Closing ran out, left at 19.5 s.
        rig.commands.push((1, 18_000 * MS, Command::Quit));
        rig.commands.push((1, 19_500 * MS, Command::Quit));
        game::live::run_chart(&mut loaded, &mut rig).unwrap();
        assert_eq!(rig.shown, [1]);
        reports.append(&mut rig.reports);
    }
    // G9: each round's result is drawn from its section's start, each gauge
    // from its transferred value; under `renamed` the survival gauge,
    // which has no transferred value, from its start value, marked so.
    assert_eq!(reports.len(), 2);
    for report in &reports {
        let mut screen = game::ResultScreen::new(
            report,
            loaded.shelf(),
            &example_chart(),
            game::RECORDING_MEMORY,
        );
        assert_eq!(screen.axis().unwrap().origin, TimeUs(SECTION.0));
        let game::ViewStatus::Ready(own) = screen.status() else {
            panic!("{:?}", screen.status());
        };
        let first = |s: &game::ViewSummary, i: usize| s.graphs.traces[i].unwrap().columns[0];
        for (i, v) in [(0, pct(50)), (1, pct(70))] {
            let c = first(own, i);
            assert!(c.low <= v && v <= c.high, "{i}: {c:?}");
            assert!(!own.gauges[i].unwrap().started_at_default);
        }
        // Quit at 18 s: nothing drawn past it.
        let w = report.record.as_ref().unwrap().status.finalized;
        assert_eq!(own.graphs.reached, screen.axis().unwrap().column(w) + 1);
        while screen.viewed().unwrap().name != "renamed" {
            screen.step(1, report, &example_chart());
        }
        let game::ViewStatus::Ready(what_if) = screen.status() else {
            panic!("{:?}", screen.status());
        };
        let c = first(what_if, 0);
        assert!(c.low <= pct(50) && pct(50) <= c.high, "{c:?}");
        let c = first(what_if, 1);
        assert!(
            c.low <= GaugeValue::FULL && GaugeValue::FULL <= c.high,
            "{c:?}"
        );
        assert!(what_if.gauges[1].unwrap().started_at_default);
        assert!(!what_if.gauges[0].unwrap().started_at_default);
    }

    let records = records.borrow();
    assert_eq!(records.len(), 2);
    let round = |attempt| replay::Practice {
        start: TimeUs(SECTION.0),
        end: TimeUs(SECTION.1),
        lead_in: LEAD_IN,
        attempt,
        initial_gauges: vec![
            replay::InitialGauge {
                id: "normal".to_owned(),
                value: pct(50),
            },
            replay::InitialGauge {
                id: "survival".to_owned(),
                value: pct(70),
            },
        ],
    };
    assert_eq!(records[0].play_type, PlayType::SectionRepeat(round(1)));
    assert_eq!(records[1].play_type, PlayType::MidChartStart(round(2)));
    assert_eq!(records[0].start.opened_at, TimeUs(7_800 * MS));
    for r in records.iter() {
        assert_eq!(r.speed, Speed::NORMAL);
        let back = replay::decode(&replay::encode(r), &replay::DecodeLimits::STANDARD).unwrap();
        assert_eq!(&back, r);
        // The record re-evaluates as played, in its section, from its
        // recorded gauges.
        let chart = example_chart();
        let re = replay::verify::evaluate_under(r, &chart, loaded.preset()).unwrap();
        assert!(re.as_played);
        assert_eq!(re.started_at_default, [false, false]);
    }
}

/// `text` (a BMS chart) loaded at `speed` under the tapestry preset.
fn load_bms(dir: &Path, text: &str, speed: Speed) -> Loaded {
    let root = DataRoot::new(dir.to_owned());
    let settings = tapestry_settings(&root);
    let chart_path = dir.join("chart.bms");
    std::fs::write(&chart_path, text).unwrap();
    let parts = Parts::standard(&root, &settings.player);
    Loaded::load(
        root,
        settings,
        &chart_path,
        SessionConfig { speed, ..config() },
        parts,
    )
    .unwrap()
}

#[test]
fn practice_window_is_sized_by_the_section() {
    // 60 BPM, so a measure is 4 s: a tap at 69.5 s is 1.5 s into measure
    // 17; taps at 2 s and 74 s lie before and after the section.
    let text = "#BPM 60\n#WAV01 a.wav\n#00011:0001\n#01711:0000000100000000\n#01811:0001\n";
    let dir = tempfile::tempdir().unwrap();
    let mut seen = 0;
    for (k, window) in [
        (10, 21_380_000),
        (13, 16_995_384),
        (20, 11_880_000),
        (30, 8_713_333),
    ] {
        let speed = Speed::from_twentieths(k).unwrap();
        let mut loaded = load_bms(dir.path(), text, speed);
        let practice = Practice {
            start: TimeUs(60_000 * MS),
            end: TimeUs(70_000 * MS),
            lead_in: LEAD_IN,
            initial_gauges: loaded.preset().gauges.iter().map(|g| g.start).collect(),
            repeat: true,
        };
        loaded.set_practice(Some(practice)).unwrap();
        let plan = loaded.plan(&[DeviceKind::Keyboard], &[]).unwrap();
        assert_eq!(plan.window, TimeUs(window), "{k}/20");
        // Capacity counts whole seconds of the window, rounded up: the
        // keyboard's 240 edges a second, and 2 inputs for each of its
        // retry and quit keys.
        let secs = usize::try_from((window + 999_999) / 1_000_000).unwrap();
        assert_eq!(plan.logic.inputs, secs * 240 + 4, "{k}/20");
        seen += 1;
    }
    assert_eq!(seen, 4);
}

#[test]
fn practice_window_includes_ln_end_deadlines() {
    // One long note from 18.000 s to 19.900 s, and a tap at 30 s.
    let chart = ChartBuilder::new(120_000)
        .long(lane(1), TimeUs(18_000 * MS), TimeUs(19_900 * MS))
        .tap(lane(2), TimeUs(30_000 * MS))
        .build()
        .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let saves = Saves {
        clock: Rc::new(Cell::new(0)),
        log: Log::default(),
        delay: 0,
        records: Rc::default(),
    };
    let mut loaded = load(dir.path(), chart, saves, config());
    let mut practice = example_practice(&loaded);
    practice.end = TimeUs(20_000 * MS);
    loaded.set_practice(Some(practice)).unwrap();
    let plan = loaded.plan(&[DeviceKind::Keyboard], &[]).unwrap();
    // The deadline is the LN end, 19.900 s, not the head's miss (18.180 s):
    // a window of 12.100 s from the opening at 7.8 s, and a capacity of 13
    // seconds.
    assert_eq!(plan.window, TimeUs(12_100_000));
    assert_eq!(plan.logic.inputs, 13 * 240 + 4);
}

#[test]
fn slow_full_play_over_budget_is_refused() {
    // 30 minutes at 1× (one note in measure 450 at 60 BPM): 60 at 50 %,
    // more than one keyboard's 54.8 minutes.
    let text = "#BPM 60\n#WAV01 a.wav\n#45011:01\n";
    let dir = tempfile::tempdir().unwrap();
    let mut loaded = load_bms(dir.path(), text, Speed::SLOWEST);
    let err = loaded.plan(&[DeviceKind::Keyboard], &[]).unwrap_err();
    let game::LogicError::RecordingTooLarge {
        needed,
        allowed,
        section,
    } = err
    else {
        panic!("{err:?}");
    };
    assert!(!section);
    assert!(needed > allowed, "{needed} {allowed}");
    let message = err.to_string();
    for part in [
        format!("{needed} inputs"),
        format!("{allowed} fit"),
        "practice a section".to_owned(),
    ] {
        assert!(message.contains(&part), "{message}");
    }
    // Played, it is refused at the opening: READY is never handed
    // to audio and the screen.
    let log = Log::default();
    let clock = Rc::new(Cell::new(CLOCK_START));
    let mut rig = Rounds::new(loaded.audio_schedule(), 2, &log, &clock);
    let refused = game::live::run_chart(&mut loaded, &mut rig).unwrap_err();
    assert!(
        matches!(
            refused,
            game::LiveError::Logic(game::LogicError::RecordingTooLarge { section: false, .. })
        ),
        "{refused:?}"
    );
    assert!(rig.reports.is_empty());
    assert!(rig.out.samples().iter().all(|&x| x == 0.0));
    // A section of it fits, with no hint.
    let practice = Practice {
        start: TimeUs(1_700_000 * MS),
        end: TimeUs(1_801_000 * MS),
        lead_in: LEAD_IN,
        initial_gauges: loaded.preset().gauges.iter().map(|g| g.start).collect(),
        repeat: true,
    };
    loaded.set_practice(Some(practice)).unwrap();
    assert!(loaded.plan(&[DeviceKind::Keyboard], &[]).is_ok());
}

#[test]
fn excerpt_matches_mid_chart_start_end_to_end() {
    // Lane 1 taps every 500 ms from 1 s to 20 s.
    let mut b = ChartBuilder::new(120_000);
    for i in 0..39 {
        b = b.tap(lane(1), TimeUs(1_000 * MS + i * 500 * MS));
    }
    let chart = b.build().unwrap();
    // The player's presses on the chart's time: lane 1 hit 20 ms late from
    // 3 s on, and lane 3's key held from 5.5 s to 7 s, across the
    // lead-in's start at 6 s.
    let x = ControlId(0x2d);
    let mut presses: Vec<(i64, ControlId, i32)> = vec![(5_500 * MS, x, 1), (7_000 * MS, x, 0)];
    for i in 4..39 {
        let t = 1_000 * MS + i * 500 * MS + 20 * MS;
        presses.push((t, Z, 1));
        presses.push((t + 50 * MS, Z, 0));
    }
    let section = (8_000 * MS, 14_000 * MS);
    let play = |practice: bool| -> PlayRecord {
        let dir = tempfile::tempdir().unwrap();
        let clock = Rc::new(Cell::new(CLOCK_START));
        let log = Log::default();
        let records = Rc::new(RefCell::new(Vec::new()));
        let saves = Saves {
            clock: Rc::clone(&clock),
            log: Rc::clone(&log),
            delay: 0,
            records: Rc::clone(&records),
        };
        let mut loaded = load(dir.path(), chart.clone(), saves, config());
        if practice {
            let p = Practice {
                start: TimeUs(section.0),
                end: TimeUs(section.1),
                lead_in: LEAD_IN,
                initial_gauges: loaded.preset().gauges.iter().map(|g| g.start).collect(),
                repeat: false,
            };
            loaded.set_practice(Some(p)).unwrap();
        }
        let mut rig = Rounds::new(loaded.audio_schedule(), 2, &log, &clock);
        // The play opens now, so chart time `t` is on the clock at
        // `CLOCK_START + t - opens_at`.
        let shift = CLOCK_START - loaded.opens_at().0;
        let mut items: Vec<ScriptItem> = presses
            .iter()
            .map(|&(t, control, value)| ScriptItem {
                at: TimeUs(shift + t),
                action: Action::Packet(Packet {
                    device: DeviceId(4),
                    control,
                    value,
                    background: false,
                }),
            })
            .collect();
        items.push(ScriptItem {
            at: TimeUs(i64::MIN),
            action: Action::Connect(DeviceId(4), DeviceKind::Keyboard),
        });
        rig.sources = SourceSet::new(common::sources()).unwrap();
        rig.script = ScriptedInput::new(items);
        rig.script.poll(TimeUs(CLOCK_START - 1), &mut rig.sources);
        // The full play is left on its result, after its hold to 5 s past
        // its last note (20 s); the round shows its result too, as a
        // mid-chart start does.
        rig.commands.push((1, 30_000 * MS, Command::Quit));
        let _ = game::live::run_chart(&mut loaded, &mut rig);
        // Live, the play judged what its record re-evaluates to.
        let summary = rig.reports[0].result.as_ref().unwrap();
        assert!(summary.matches_live, "practice: {practice}");
        let records = records.borrow();
        assert_eq!(records.len(), 1);
        records[0].clone()
    };
    let full = play(false);
    let round = play(true);
    assert_eq!(
        round.start.opened_at,
        TimeUs(section.0 - LEAD_IN.0 - RESTORE_AHEAD.0)
    );
    assert!(
        round.start.held.iter().any(|&(_, c, v)| c == x && v != 0),
        "lane 3's key is held at the opening"
    );
    let preset = rules::tapestry();
    let sec = eval::Section {
        start: TimeUs(section.0),
        end: TimeUs(section.1),
        lead_in: LEAD_IN,
        initial_gauges: preset.gauges.iter().map(|g| g.start).collect(),
    };
    // The excerpt of the full play's record, evaluated in the section.
    let excerpt = eval::evaluate(
        &chart,
        &eval::EvalInput {
            ln_mode: bms_model::LnMode::Ln,
            events: full.events.clone(),
            device: full.devices.profile(),
            start: full.start.clone(),
            finalized: Some(full.status.finalized),
            section: Some(sec),
        },
        &preset,
    )
    .unwrap();
    // The mid-chart start's record, as played.
    let started = replay::verify::evaluate_under(&round, &chart, &preset)
        .unwrap()
        .evaluation;
    assert!(excerpt.completed && started.completed);
    // 12 targets, each GREAT or better 20 ms late.
    assert_eq!(
        excerpt.tally.counts.perfect + excerpt.tally.counts.great,
        12
    );
    assert_eq!(excerpt, started);
}

#[test]
fn restore_lands_at_the_lead_in_start() {
    // Round 1 opens at chart time 7.8 s, and its audio is restored at the
    // lead-in's start, 8 s: the 60 s BGM voice that started at 5 s enters
    // there 3 s in, at its 3.00 s block's level, from the first frame, and
    // nothing sounds between the opening and it.
    let run = example_rounds(2, 0, &[]);
    assert_eq!(
        run.log[0],
        Ev::Open {
            at: CLOCK_START,
            opened_at: TimeUs(7_800 * MS)
        }
    );
    assert!(run.log.contains(&Ev::Restored {
        at: CLOCK_START,
        how: Restored::First
    }));
    let left: Vec<f32> = run.rig.out.samples().iter().step_by(2).copied().collect();
    // Frame `n` plays at `CLOCK_START + (n + 480) / RATE`: the opening's
    // first frame is 0, the lead-in's start 200 ms later.
    let lead_in = usize::try_from(190 * MS * i64::from(RATE) / 1_000_000).unwrap();
    assert!(left[..lead_in].iter().all(|&x| x == 0.0));
    assert_eq!(left[lead_in] / HEADROOM * 32_768.0, 301.0);
    // 50 ms in, the voice is 3.05 s into its sound.
    assert_eq!(left[lead_in + 2_400] / HEADROOM * 32_768.0, 306.0);
}

/// What a refused round left: the error it ended with, the rig, the
/// records saved and the session events.
type Refused = (
    game::LiveError<std::convert::Infallible>,
    Rounds,
    Vec<PlayRecord>,
    Vec<game::SessionEvent>,
);

/// The example's round with `restorer` in place of the engine's, and `refuse`
/// given by `restore_audio`.
fn refused_round(
    restorer: impl FnOnce(&AudioEngine) -> Option<Restorer>,
    refuse: Option<RestoreError>,
) -> Refused {
    let dir = tempfile::tempdir().unwrap();
    let clock = Rc::new(Cell::new(CLOCK_START));
    let log = Log::default();
    let records = Rc::new(RefCell::new(Vec::new()));
    let saves = Saves {
        clock: Rc::clone(&clock),
        log: Rc::clone(&log),
        delay: 0,
        records: Rc::clone(&records),
    };
    let events = Events::default();
    let mut loaded = load_with(
        dir.path(),
        example_chart(),
        saves,
        config(),
        0,
        Some(events.clone()),
    );
    loaded
        .set_practice(Some(example_practice(&loaded)))
        .unwrap();
    let mut rig = Rounds::new(loaded.audio_schedule(), 2, &log, &clock);
    rig.restorer = restorer(&rig.engine);
    rig.refuse_restore = refuse;
    let err = game::live::run_chart(&mut loaded, &mut rig).unwrap_err();
    let records = records.borrow().clone();
    let events = events.0.borrow().clone();
    (err, rig, records, events)
}

fn started(events: &[game::SessionEvent]) -> bool {
    events
        .iter()
        .any(|e| matches!(e, game::SessionEvent::Start { .. }))
}

#[test]
fn a_schedule_mismatch_refuses_the_round_before_opening() {
    // The rig's restorer holds the chart's BGM, not the round's schedule
    // (the BGM with the key sounds of the notes outside the section) that
    // the engine plays.
    let (err, rig, records, events) = refused_round(
        |e| {
            Some(Restorer::new(
                e.seek_source(),
                example_chart().bgm.iter().map(|&e| e.into()).collect(),
            ))
        },
        None,
    );
    assert!(
        matches!(err, game::LiveError::Restore(RestoreError::Schedule)),
        "{err:?}"
    );
    // Nothing opened: no recording, no start, no record, no sound.
    assert!(rig.log.borrow().is_empty(), "{:?}", rig.log.borrow());
    assert!(rig.reports.is_empty());
    assert!(records.is_empty());
    assert!(!started(&events), "{events:?}");
    assert!(rig.out.samples().iter().all(|&x| x == 0.0));
    // A rig without a restorer refuses the round the same way.
    let (err, rig, records, events) = refused_round(|_| None, None);
    assert!(
        matches!(err, game::LiveError::Restore(RestoreError::NotPrepared)),
        "{err:?}"
    );
    assert!(rig.log.borrow().is_empty());
    assert!(records.is_empty());
    assert!(!started(&events), "{events:?}");
}

#[test]
fn a_restore_refused_after_the_opening_closes_recording() {
    let (err, rig, records, events) = refused_round(
        |e| Some(Restorer::new(e.seek_source(), e.schedule().to_vec())),
        Some(RestoreError::Plan(audio::SeekError::Source)),
    );
    assert!(
        matches!(
            err,
            game::LiveError::Restore(RestoreError::Plan(audio::SeekError::Source))
        ),
        "{err:?}"
    );
    // Recording opened and closed again in the same step; nothing started,
    // played or was saved.
    assert_eq!(
        *rig.log.borrow(),
        [
            Ev::Open {
                at: CLOCK_START,
                opened_at: TimeUs(7_800 * MS)
            },
            Ev::Close { at: CLOCK_START }
        ]
    );
    assert!(rig.reports.is_empty());
    assert!(records.is_empty());
    assert!(!started(&events), "{events:?}");
    assert!(rig.out.samples().iter().all(|&x| x == 0.0));
}

#[test]
fn chart_end_stays_past_the_last_note_at_every_speed() {
    // 60 BPM: a final tap at exactly 3 s, and a final long note from 1 s to
    // 3 s. Floors tie at 150 %: one microsecond past the 1× end maps to
    // floor(3,000,001 × 2/3) = 2,000,000, the note's own mapped time, so a
    // section ending there would leave the note out.
    let charts = [
        "#BPM 60\n#WAV01 a.wav\n#00011:01000001\n",
        "#BPM 60\n#WAV01 a.wav\n#00011:01\n#00052:00010001\n",
    ];
    let naive = |t: i64, k: u32| (i128::from(t) * 20).div_euclid(i128::from(k));
    assert_eq!(naive(3_000_001, 30), 2_000_000);
    let dir = tempfile::tempdir().unwrap();
    for text in charts {
        let mut seen = 0;
        for speed in Speed::ladder() {
            let mut loaded = load_bms(dir.path(), text, speed);
            let end = game::chart_end(loaded.chart(), speed);
            let last = loaded
                .chart()
                .lanes
                .iter()
                .flatten()
                .map(|n| n.end().0)
                .max()
                .unwrap();
            let practice = Practice {
                start: TimeUs(0),
                end,
                lead_in: LEAD_IN,
                initial_gauges: loaded.preset().gauges.iter().map(|g| g.start).collect(),
                repeat: false,
            };
            let section = practice.section(speed);
            assert!(section.end.0 > last, "{speed:?}");
            for n in loaded.chart().lanes.iter().flatten() {
                assert!(section.is_target(n), "{speed:?} {n:?}");
            }
            loaded.set_practice(Some(practice)).unwrap();
            seen += 1;
        }
        assert_eq!(seen, 21);
    }
}

#[test]
fn a_section_without_targets_is_refused() {
    // Taps at 2 s and 6 s, a mine at 4 s: [3 s, 5 s) holds only the mine,
    // [7 s, 9 s) nothing.
    let chart = ChartBuilder::new(120_000)
        .tap(lane(1), TimeUs(2_000 * MS))
        .mine(lane(2), TimeUs(4_000 * MS), 10)
        .tap(lane(1), TimeUs(6_000 * MS))
        .build()
        .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let saves = Saves {
        clock: Rc::new(Cell::new(0)),
        log: Log::default(),
        delay: 0,
        records: Rc::default(),
    };
    let mut loaded = load(dir.path(), chart.clone(), saves, config());
    for (start, end) in [(3_000, 5_000), (7_000, 9_000)] {
        let practice = Practice {
            start: TimeUs(start * MS),
            end: TimeUs(end * MS),
            ..example_practice(&loaded)
        };
        assert_eq!(
            loaded.set_practice(Some(practice.clone())),
            Err(game::PracticeError::NoTargets),
            "[{start}, {end})"
        );
        assert!(loaded.practice().is_none());
        // The evaluator's own answer for the same section is unchanged: it
        // takes it, and its final deadline is the mine or the start.
        let device = eval::DeviceProfile {
            sources: Vec::new(),
        };
        let section = practice.section(Speed::NORMAL);
        let e = eval::Evaluator::new(
            &chart,
            loaded.preset(),
            bms_model::LnMode::Ln,
            &device,
            &eval::InputStart::default(),
            Some(&section),
            0,
        )
        .unwrap();
        let want = if start == 3_000 {
            TimeUs(4_000 * MS)
        } else {
            section.start
        };
        assert_eq!(e.final_deadline(), want);
    }
    // One with the tap at 2 s is taken.
    let practice = Practice {
        start: TimeUs(1_000 * MS),
        end: TimeUs(5_000 * MS),
        ..example_practice(&loaded)
    };
    loaded.set_practice(Some(practice)).unwrap();
}

#[test]
fn input_before_the_lead_in_feeds_conversion_only() {
    // Section [4 s, 10 s) with a 2 s lead-in: recording opens at 1.8 s.
    // Lane 1's key and the scratch key are pressed at 1.9 s, before the
    // lead-in, and held across target mines at 4 s and 4.5 s; lane 3 is
    // tapped at 6 s. The keyboard's input offset is 3 ms.
    let lshift = ControlId(0x2a);
    let x = ControlId(0x2d);
    let chart = ChartBuilder::new(120_000)
        .mine(lane(1), TimeUs(4_000 * MS), 10)
        .mine(lane(0), TimeUs(4_500 * MS), 10)
        .tap(lane(3), TimeUs(6_000 * MS))
        .build()
        .unwrap();
    let presses: Vec<(i64, ControlId, i32)> = vec![
        (1_900 * MS, Z, 1),
        (1_900 * MS, lshift, 1),
        (4_200 * MS, Z, 0),
        (4_700 * MS, lshift, 0),
        (6_003 * MS, x, 1),
        (6_050 * MS, x, 0),
    ];
    let dir = tempfile::tempdir().unwrap();
    let clock = Rc::new(Cell::new(CLOCK_START));
    let log = Log::default();
    let records = Rc::new(RefCell::new(Vec::new()));
    let saves = Saves {
        clock: Rc::clone(&clock),
        log: Rc::clone(&log),
        delay: 0,
        records: Rc::clone(&records),
    };
    let mut loaded = load_with(dir.path(), chart.clone(), saves, config(), 3_000, None);
    let practice = Practice {
        start: TimeUs(4_000 * MS),
        end: TimeUs(10_000 * MS),
        lead_in: LEAD_IN,
        initial_gauges: loaded.preset().gauges.iter().map(|g| g.start).collect(),
        repeat: false,
    };
    loaded.set_practice(Some(practice)).unwrap();
    assert_eq!(loaded.opens_at(), TimeUs(1_800 * MS));
    assert_eq!(loaded.restore_at(), Some(TimeUs(2_000 * MS)));
    let mut rig = Rounds::new(loaded.audio_schedule(), 2, &log, &clock);
    let shift = CLOCK_START - loaded.opens_at().0;
    let mut items: Vec<ScriptItem> = presses
        .iter()
        .map(|&(t, control, value)| ScriptItem {
            at: TimeUs(shift + t),
            action: Action::Packet(Packet {
                device: DeviceId(4),
                control,
                value,
                background: false,
            }),
        })
        .collect();
    items.push(ScriptItem {
        at: TimeUs(i64::MIN),
        action: Action::Connect(DeviceId(4), DeviceKind::Keyboard),
    });
    rig.sources = SourceSet::new(common::sources()).unwrap();
    rig.script = ScriptedInput::new(items);
    rig.script.poll(TimeUs(CLOCK_START - 1), &mut rig.sources);
    rig.commands.push((1, 20_000 * MS, Command::Quit));
    game::live::run_chart(&mut loaded, &mut rig).unwrap();
    let report = &rig.reports[0];
    assert_eq!(report.end, PlayEnd::Completed);
    // Live: the early presses judged and sounded nothing, and both mines
    // went off on the keys held since then.
    let mines: Vec<(usize, TimeUs)> = report
        .live
        .iter()
        .filter_map(|e| match e.kind {
            JudgeEventKind::MineHit { lane, .. } => Some((lane.index(), e.time)),
            _ => None,
        })
        .collect();
    assert_eq!(mines, [(1, TimeUs(4_000 * MS)), (0, TimeUs(4_500 * MS))]);
    assert!(
        report
            .live
            .iter()
            .filter(|e| matches!(
                e.kind,
                JudgeEventKind::Judged { .. }
                    | JudgeEventKind::PlaySound { .. }
                    | JudgeEventKind::EmptyPoor { .. }
            ))
            .all(|e| e.time >= TimeUs(6_000 * MS)),
        "{:?}",
        report.live
    );
    assert!(report.result.as_ref().unwrap().matches_live);
    // The record keeps the early presses, and re-evaluates to the same
    // events after a round trip through its encoding.
    let records = records.borrow();
    let record = &records[0];
    assert_eq!(record.start.opened_at, TimeUs(1_800 * MS));
    let early = record
        .events
        .iter()
        .filter(|e| e.received < TimeUs(2_000 * MS))
        .count();
    assert_eq!(early, 2);
    let back = replay::decode(&replay::encode(record), &replay::DecodeLimits::STANDARD).unwrap();
    assert_eq!(&back, record);
    let re = replay::verify::evaluate_under(&back, &chart, loaded.preset()).unwrap();
    assert!(re.as_played);
    assert_eq!(re.evaluation.events, report.live);
}

/// A preparation's key (design.md "Play Lifecycle", preparing each
/// attempt) moves with each input the preparation reads: another load of
/// the same chart, a practice section, its initial gauges and lead-in, and
/// the speed, each naming only what changed; the attempt's number does not
/// move it.
#[test]
fn a_preparations_key_moves_with_each_input_it_reads() {
    let dir = tempfile::tempdir().unwrap();
    let saves = || Saves {
        clock: Rc::new(Cell::new(0)),
        log: Log::default(),
        delay: 0,
        records: Rc::default(),
    };
    let mut loaded = load(dir.path(), example_chart(), saves(), config());
    let full = loaded.prep_key();
    let only = |c: game::Changes| {
        let mut flags = Vec::new();
        for (name, on) in [
            ("chart", c.chart),
            ("speed", c.speed),
            ("kind", c.kind),
            ("gauges", c.gauges),
            ("preset", c.preset),
            ("displayed", c.displayed),
            ("screen", c.screen),
        ] {
            if on {
                flags.push(name);
            }
        }
        flags
    };
    // The number is not in the key.
    let start = loaded.begin_play();
    assert!(full.changes(&loaded.prep_key()).none());
    loaded.withdraw(start);
    // Another load of the same file is another chart.
    let again = load(dir.path(), example_chart(), saves(), config());
    assert_eq!(only(full.changes(&again.prep_key())), ["chart"]);
    // A section.
    let practice = example_practice(&loaded);
    loaded.set_practice(Some(practice.clone())).unwrap();
    let section = loaded.prep_key();
    assert_eq!(only(full.changes(&section)), ["kind", "gauges"]);
    // Its initial gauges, which the round's section carries too.
    let pct = |n: i64| GaugeValue(n * GaugeValue::PERCENT);
    let mut gauges = practice.clone();
    gauges.initial_gauges[0] = pct(50);
    loaded.set_practice(Some(gauges)).unwrap();
    assert_eq!(
        only(section.changes(&loaded.prep_key())),
        ["kind", "gauges"]
    );
    // Its lead-in alone.
    let mut lead_in = practice;
    lead_in.lead_in = TimeUs(lead_in.lead_in.0 + 500 * MS);
    loaded.set_practice(Some(lead_in)).unwrap();
    assert_eq!(only(section.changes(&loaded.prep_key())), ["kind"]);
    // The speed.
    loaded.set_practice(None).unwrap();
    loaded
        .set_speed(Speed::from_twentieths(15).unwrap())
        .unwrap();
    assert_eq!(only(full.changes(&loaded.prep_key())), ["speed"]);
    // The screen's structural inputs.
    let staged = full.clone().with_screen(game::ScreenKey::default());
    let rebuilt = full.clone().with_screen(game::ScreenKey {
        device: 1,
        ..game::ScreenKey::default()
    });
    assert_eq!(only(staged.changes(&rebuilt)), ["screen"]);
}
