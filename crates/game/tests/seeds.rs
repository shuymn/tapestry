//! Seeds per attempt (design.md "Seeds per Attempt") and the lane option
//! chosen for a play ("Lane Options", choosing it): one seed per full play,
//! the choice's then each retry's, the transform applied to the ingested
//! chart with it, and every attempt's record verifying on its own.

mod common;

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use audio::{AudioEngine, MAX_VOICES, RecordingOutput, SimConfig, SimDevice};
use bms_model::{Chart, Speed, TimeUs};
use chart_transform::{ChartTransform as _, LaneOption};
use common::{MS, PERIOD, RATE, count_judged, tapestry_settings};
use game::{
    BmsIngest, ChartIngest, DataRoot, DeviceSettings, FixedSeeds, IngestError, Ingested,
    LaneOptionSetting, Loaded, Parts, PlayReport, PlayScript, Practice, RunnerAudio, SeedSource,
    Session, SessionConfig,
};
use input::{DeviceKind, ScriptedInput, SourceSet};
use replay::{BuildProvenance, DecodeLimits, ReceiveMethod};
use rules::Judgment;

type Out = RecordingOutput<SimDevice>;

/// One note on each key, in measure 1 (2 s to 4 s at 120 BPM), each at a
/// time of its own, so every arrangement of the keys is another chart.
const KEYS: &str = "#PLAYER 1\n#TITLE keys\n#BPM 120\n#WAV01 a.wav\n\
                    #00111:0100000000000000\n#00112:0001000000000000\n\
                    #00113:0000010000000000\n#00114:0000000100000000\n\
                    #00115:0000000001000000\n#00118:0000000000010000\n\
                    #00119:0000000000000100\n";

/// [`KEYS`] with a `#RANDOM` choosing key 1's note or a note on key 2.
const RANDOM: &str = "#PLAYER 1\n#TITLE random\n#BPM 120\n#WAV01 a.wav\n\
                      #00113:0100000000000000\n\
                      #RANDOM 2\n#IF 1\n#00111:0001000000000000\n#ENDIF\n\
                      #IF 2\n#00112:0000010000000000\n#ENDIF\n";

/// [`KEYS`] with key 1's note in the branch a `#SETRANDOM` fixes, and
/// another in the branch it leaves: the seed draws nothing.
const FIXED: &str = "#PLAYER 1\n#TITLE fixed\n#BPM 120\n#WAV01 a.wav\n\
                     #SETRANDOM 2\n#IF 1\n#00111:0001000000000000\n#ENDIF\n\
                     #IF 2\n#00111:0100000000000000\n#ENDIF\n#ENDRANDOM\n\
                     #00112:0001000000000000\n\
                     #00113:0000010000000000\n#00114:0000000100000000\n\
                     #00115:0000000001000000\n#00118:0000000000010000\n\
                     #00119:0000000000000100\n";

/// The seed of the choice ([`SessionConfig::seed`]).
const CHOICE: u64 = 7;
/// The first retry's seed; each later retry's is one more.
const RETRY: u64 = 100;

fn temp_root() -> (tempfile::TempDir, DataRoot) {
    let dir = tempfile::Builder::new()
        .prefix("seeds")
        .tempdir_in(env!("CARGO_TARGET_TMPDIR"))
        .unwrap();
    let root = DataRoot::new(dir.path().to_owned());
    (dir, root)
}

fn write_chart(root: &DataRoot, text: &str) -> PathBuf {
    let dir = root.path().join("charts");
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join("chart.bms");
    fs::write(&path, text).unwrap();
    path
}

fn config() -> SessionConfig {
    SessionConfig {
        lead_in: TimeUs(1_000 * MS),
        step: TimeUs(MS),
        start: TimeUs(0),
        effects: 4_096,
        seed: CHOICE,
        speed: Speed::NORMAL,
        app_version: "0.0.0-test".to_owned(),
        provenance: BuildProvenance::Development,
        receive: ReceiveMethod::Scripted,
        autoplay: None,
    }
}

/// Counts the seeds taken from it.
struct Counted {
    inner: FixedSeeds,
    taken: Arc<AtomicUsize>,
}

impl SeedSource for Counted {
    fn take(&mut self) -> u64 {
        self.taken.fetch_add(1, Ordering::Relaxed);
        self.inner.take()
    }
}

/// Counts the ingestions.
struct Ingests(Arc<AtomicUsize>);

impl ChartIngest for Ingests {
    fn accepts(&self, path: &Path) -> bool {
        BmsIngest.accepts(path)
    }

    fn max_bytes(&self) -> usize {
        BmsIngest.max_bytes()
    }

    fn ingest(
        &self,
        bytes: &[u8],
        dir: &Path,
        seed: u64,
        speed: Speed,
    ) -> Result<Ingested, IngestError> {
        self.0.fetch_add(1, Ordering::Relaxed);
        BmsIngest.ingest(bytes, dir, seed, speed)
    }
}

/// What a load counted: the seeds taken and the ingestions.
#[derive(Default)]
struct Counts {
    taken: Arc<AtomicUsize>,
    ingests: Arc<AtomicUsize>,
}

/// `path` loaded with `option`, its retries' seeds from [`RETRY`] on.
fn load(root: &DataRoot, path: &Path, option: LaneOptionSetting, counts: &Counts) -> Loaded {
    let mut settings = tapestry_settings(root);
    settings.player.lane_option = option;
    let parts = Parts {
        ingest: Box::new(Ingests(Arc::clone(&counts.ingests))),
        seeds: Box::new(Counted {
            inner: FixedSeeds::new(RETRY),
            taken: Arc::clone(&counts.taken),
        }),
        ..Parts::standard(root, &settings.player)
    };
    Loaded::load(root.clone(), settings, path, config(), parts).unwrap()
}

/// The chart the loader reads from `text` with `seed`, arranged by
/// `option` with it.
fn expected(path: &Path, text: &str, option: LaneOption, seed: u64) -> Chart {
    let read = bms_parser::load_bms(
        text.as_bytes(),
        path.parent().unwrap(),
        &bms_parser::LoadOptions {
            seed,
            ..Default::default()
        },
    )
    .unwrap();
    option.apply(read.chart, seed)
}

/// A retry: the attempt before it is begun, then the retry's draw.
fn retry(loaded: &mut Loaded) -> bool {
    drop(loaded.begin_play());
    loaded.arrange().unwrap()
}

/// Each retry takes the next seed once and arranges the ingested chart
/// with it, never the previous arrangement; the first attempt's draw is the
/// choice's, made at the load. Nothing is read again.
#[test]
fn each_retry_draws_a_new_seed_and_arrangement() {
    let (_dir, root) = temp_root();
    let path = write_chart(&root, KEYS);
    let counts = Counts::default();
    let mut loaded = load(&root, &path, LaneOptionSetting::Random, &counts);
    assert_eq!(counts.ingests.load(Ordering::Relaxed), 1);
    // The first attempt's draw was made at the load: Arrange finds it.
    assert!(!loaded.arrange().unwrap());
    assert_eq!(loaded.seed(), CHOICE);
    let random = |seed| expected(&path, KEYS, LaneOption::Random, seed);
    assert_eq!(*loaded.chart(), random(CHOICE));
    let mut seen = vec![loaded.chart().lanes.clone()];
    for (n, seed) in (RETRY..RETRY + 3).enumerate() {
        assert!(retry(&mut loaded), "seed {seed}");
        assert_eq!(loaded.seed(), seed);
        assert_eq!(*loaded.chart(), random(seed), "seed {seed}");
        // A second look at the same attempt takes nothing more.
        assert!(!loaded.arrange().unwrap());
        assert_eq!(counts.taken.load(Ordering::Relaxed), n + 1);
        assert!(
            !seen.contains(&loaded.chart().lanes),
            "seed {seed} drew an earlier arrangement"
        );
        seen.push(loaded.chart().lanes.clone());
    }
    // Nothing was read or ingested again.
    assert_eq!(counts.ingests.load(Ordering::Relaxed), 1);
    // The preparation's key follows the draw.
    let before = loaded.prep_key();
    assert!(retry(&mut loaded));
    assert!(before.changes(&loaded.prep_key()).chart);
}

/// An attempt withdrawn before recording opened leaves its draw to the
/// attempt that replaces it: no seed is taken again.
#[test]
fn a_withdrawn_attempt_keeps_its_draw() {
    let (_dir, root) = temp_root();
    let path = write_chart(&root, KEYS);
    let counts = Counts::default();
    let mut loaded = load(&root, &path, LaneOptionSetting::SRandom, &counts);
    let first = loaded.begin_play();
    loaded.withdraw(first);
    assert!(!loaded.arrange().unwrap());
    assert_eq!(loaded.seed(), CHOICE);
    assert!(retry(&mut loaded));
    let start = loaded.begin_play();
    loaded.withdraw(start);
    assert!(!loaded.arrange().unwrap());
    assert_eq!(loaded.seed(), RETRY);
    assert_eq!(counts.taken.load(Ordering::Relaxed), 1);
}

/// A practice page's rounds keep the seed its page was read with: no round
/// takes one or arranges anew.
#[test]
fn practice_rounds_keep_their_seed() {
    let (_dir, root) = temp_root();
    let path = write_chart(&root, KEYS);
    let counts = Counts::default();
    let mut loaded = load(&root, &path, LaneOptionSetting::Random, &counts);
    let practice = Practice {
        start: TimeUs(2_000 * MS),
        end: TimeUs(4_000 * MS),
        lead_in: game::LEAD_IN,
        initial_gauges: loaded.preset().gauges.iter().map(|g| g.start).collect(),
        repeat: true,
    };
    loaded.set_practice(Some(practice)).unwrap();
    let chart = loaded.chart().clone();
    for _ in 0..3 {
        assert!(!retry(&mut loaded));
        assert_eq!(loaded.seed(), CHOICE);
        assert_eq!(*loaded.chart(), chart);
    }
    assert_eq!(counts.taken.load(Ordering::Relaxed), 0);
}

/// The `#RANDOM` results `text` resolves to with `seed`.
fn drawn(text: &str, seed: u64) -> Vec<u32> {
    bms_parser::load_bms(
        text.as_bytes(),
        Path::new("."),
        &bms_parser::LoadOptions {
            seed,
            ..Default::default()
        },
    )
    .unwrap()
    .chart
    .identity
    .random_results
}

/// The first seed from `from` on whose draw of `text` is `results`.
fn seed_drawing(text: &str, results: &[u32], from: u64) -> u64 {
    (from..from + 1_000)
        .find(|&seed| drawn(text, seed) == results)
        .unwrap()
}

/// A retry of a `#RANDOM` chart resolves its branches again with the
/// retry's seed from the file bytes kept at the load: the file is neither
/// read nor checked again, so its new contents do not reach the retry.
#[test]
fn a_random_chart_draws_its_branches_anew_on_a_retry() {
    let (_dir, root) = temp_root();
    let path = write_chart(&root, RANDOM);
    let counts = Counts::default();
    let mut loaded = load(&root, &path, LaneOptionSetting::Random, &counts);
    assert_eq!(
        loaded.chart().identity.random_results,
        drawn(RANDOM, CHOICE)
    );
    fs::write(&path, KEYS).unwrap();
    let mut seen = vec![drawn(RANDOM, CHOICE)];
    for (n, seed) in (RETRY..RETRY + 8).enumerate() {
        assert!(retry(&mut loaded), "seed {seed}");
        assert!(loaded.take_redrawn());
        assert_eq!(loaded.seed(), seed);
        assert_eq!(
            *loaded.chart(),
            expected(&path, RANDOM, LaneOption::Random, seed),
            "seed {seed}"
        );
        assert_eq!(loaded.chart().identity.random_results, drawn(RANDOM, seed));
        assert_eq!(counts.taken.load(Ordering::Relaxed), n + 1);
        assert_eq!(counts.ingests.load(Ordering::Relaxed), n + 2);
        seen.push(drawn(RANDOM, seed));
    }
    seen.sort();
    seen.dedup();
    assert_eq!(seen, [vec![1], vec![2]]);
}

/// OFF and MIRROR take a seed per retry too, which is recorded, and leave
/// the chart as it was: the screen's chart is not another.
#[test]
fn a_retry_under_a_seedless_option_keeps_the_chart() {
    for option in [LaneOptionSetting::Off, LaneOptionSetting::Mirror] {
        let (_dir, root) = temp_root();
        let path = write_chart(&root, KEYS);
        let counts = Counts::default();
        let mut loaded = load(&root, &path, option, &counts);
        let chart = loaded.chart().clone();
        assert_eq!(chart, expected(&path, KEYS, option.option(), CHOICE));
        let key = loaded.prep_key();
        assert!(!retry(&mut loaded), "{option:?}");
        assert_eq!(loaded.seed(), RETRY);
        assert_eq!(*loaded.chart(), chart);
        assert!(key.changes(&loaded.prep_key()).none(), "{option:?}");
        assert!(!loaded.take_rearranged());
    }
}

fn steady_audio(chart: &Chart) -> RunnerAudio<Out> {
    let engine = AudioEngine::new(
        common::bank(chart),
        &chart.bgm,
        RATE,
        PERIOD,
        MAX_VOICES,
        64,
    )
    .unwrap();
    let device = SimDevice::new(SimConfig::steady(RATE, PERIOD, TimeUs(0)));
    RunnerAudio::new(engine, RecordingOutput::new(device, 0))
}

/// One keyboard pressing every note of `chart` on time.
fn perfect_on(chart: &Chart) -> PlayScript {
    let profile = DeviceSettings::default().profile(&[DeviceKind::Keyboard], &[]);
    let events = input::autoplay(chart, &profile.sources[0]).unwrap();
    PlayScript {
        input: ScriptedInput::from_log(&Default::default(), &events, &[DeviceKind::Keyboard]),
        commands: Vec::new(),
    }
}

/// The saved record of `report`, verified on its own: loaded from the
/// chart file with its seed and transform, it is the chart played, on
/// which its input evaluates as played.
fn verifies(report: &PlayReport, path: &Path, played: &Chart) -> replay::PlayRecord {
    let saved = &report.saved.as_ref().unwrap().as_ref().unwrap().path;
    let record = replay::decode(&fs::read(saved).unwrap(), &DecodeLimits::STANDARD).unwrap();
    let bytes = fs::read(path).unwrap();
    let chart =
        replay::verify::load_recorded_chart(&record, &bytes, path.parent().unwrap()).unwrap();
    assert_eq!(chart, *played);
    let r = replay::verify::evaluate_record(&record, &chart, None).unwrap();
    assert!(r.as_played);
    assert_eq!(r.evaluation.tally.counts.perfect, 7);
    record
}

/// A play under each lane option, and its retry, are played on their
/// arrangement and record the option's id and version and the attempt's
/// seed, so each record verifies through `replay::verify` on its own.
#[test]
fn each_options_plays_record_their_draw_and_verify() {
    for option in LaneOptionSetting::ALL {
        let (_dir, root) = temp_root();
        let path = write_chart(&root, KEYS);
        let loaded = load(&root, &path, option, &Counts::default());
        let audio = steady_audio(loaded.chart());
        let mut s: Session<Out> = loaded.start(audio, SourceSet::new(common::sources()).unwrap());
        for seed in [CHOICE, RETRY] {
            let played = expected(&path, KEYS, option.option(), seed);
            let report = s.play(perfect_on(&played)).unwrap();
            assert_eq!(
                count_judged(&report.live, Judgment::Perfect),
                7,
                "{option:?} seed {seed}"
            );
            let record = verifies(&report, &path, &played);
            assert_eq!(record.chart.random_seed, seed, "{option:?}");
            assert_eq!(
                record.chart.transform,
                replay::TransformRecord::from(option.option().transform_id()),
            );
        }
    }
}

/// A chart whose branches only `#SETRANDOM` fixes resolves alike whatever
/// the seed, so each retry draws its arrangement anew, as a chart without
/// branches does, and each attempt's record verifies on its own.
#[test]
fn a_fixed_branch_chart_draws_anew_on_each_retry() {
    let (_dir, root) = temp_root();
    let path = write_chart(&root, FIXED);
    let counts = Counts::default();
    let loaded = load(&root, &path, LaneOptionSetting::Random, &counts);
    assert_eq!(loaded.chart().identity.random_results, vec![2]);
    let audio = steady_audio(loaded.chart());
    let mut s: Session<Out> = loaded.start(audio, SourceSet::new(common::sources()).unwrap());
    let mut seen = Vec::new();
    for seed in [CHOICE, RETRY, RETRY + 1] {
        let played = expected(&path, FIXED, LaneOption::Random, seed);
        let report = s.play(perfect_on(&played)).unwrap();
        assert_eq!(
            count_judged(&report.live, Judgment::Perfect),
            7,
            "seed {seed}"
        );
        let record = verifies(&report, &path, &played);
        assert_eq!(record.chart.random_seed, seed);
        assert_eq!(record.chart.identity.random_results, vec![2]);
        assert!(
            !seen.contains(&played.lanes),
            "seed {seed} drew an earlier arrangement"
        );
        seen.push(played.lanes);
    }
    assert_eq!(counts.taken.load(Ordering::Relaxed), 2);
    assert_eq!(counts.ingests.load(Ordering::Relaxed), 1);
}

/// Two sounds, `a.wav` under every draw and `b.wav` only under the
/// `#RANDOM` value 2, each with a note of its own on a key of its own.
const SOUNDED: &str = "#PLAYER 1\n#TITLE sounded\n#BPM 120\n#WAV01 a.wav\n#WAV02 b.wav\n\
                       #00113:01000000\n\
                       #RANDOM 2\n#IF 1\n#00111:00000100\n#ENDIF\n\
                       #IF 2\n#00112:00000002\n#ENDIF\n";

/// A 16-bit mono WAV at 48 kHz of `frames` frames of `value`.
fn wav(frames: usize, value: i16) -> Vec<u8> {
    let data = u32::try_from(frames * 2).unwrap();
    let mut b = Vec::new();
    b.extend_from_slice(b"RIFF");
    b.extend_from_slice(&(36 + data).to_le_bytes());
    b.extend_from_slice(b"WAVEfmt ");
    b.extend_from_slice(&16u32.to_le_bytes());
    b.extend_from_slice(&1u16.to_le_bytes());
    b.extend_from_slice(&1u16.to_le_bytes());
    b.extend_from_slice(&48_000u32.to_le_bytes());
    b.extend_from_slice(&96_000u32.to_le_bytes());
    b.extend_from_slice(&2u16.to_le_bytes());
    b.extend_from_slice(&16u16.to_le_bytes());
    b.extend_from_slice(b"data");
    b.extend_from_slice(&data.to_le_bytes());
    for _ in 0..frames {
        b.extend_from_slice(&value.to_le_bytes());
    }
    b
}

/// [`SOUNDED`] chosen with the seed drawing `first` and retried with the
/// seed drawing `then`, its sounds written beside it; its first play's
/// bank is decoded from the files.
fn sounded(root: &DataRoot, first: u32, then: u32) -> (PathBuf, u64, u64, Session<Out>) {
    let path = write_chart(root, SOUNDED);
    let dir = path.parent().unwrap();
    fs::write(dir.join("a.wav"), wav(480, 1_000)).unwrap();
    fs::write(dir.join("b.wav"), wav(480, 2_000)).unwrap();
    let choice = seed_drawing(SOUNDED, &[first], 1);
    let again = seed_drawing(SOUNDED, &[then], choice + 1);
    let mut settings = tapestry_settings(root);
    settings.player.lane_option = LaneOptionSetting::Random;
    let parts = Parts {
        seeds: Box::new(FixedSeeds::new(again)),
        ..Parts::standard(root, &settings.player)
    };
    let config = SessionConfig {
        seed: choice,
        ..config()
    };
    let loaded = Loaded::load(root.clone(), settings, &path, config, parts).unwrap();
    let bank = audio::load_bank(loaded.chart(), RATE, &audio::BankLimits::default()).unwrap();
    let engine = AudioEngine::new(
        Arc::new(bank),
        &loaded.chart().bgm,
        RATE,
        PERIOD,
        MAX_VOICES,
        64,
    )
    .unwrap();
    let device = SimDevice::new(SimConfig::steady(RATE, PERIOD, TimeUs(0)));
    let audio = RunnerAudio::new(engine, RecordingOutput::new(device, 0));
    let s = loaded.start(audio, SourceSet::new(common::sources()).unwrap());
    (path, choice, again, s)
}

/// `report`'s record verified on its own through `replay::verify`: loaded
/// with its seed, it is `played`, on which its input evaluates as played
/// with every note PERFECT.
fn verified(report: &PlayReport, path: &Path, played: &Chart) -> replay::PlayRecord {
    let saved = &report.saved.as_ref().unwrap().as_ref().unwrap().path;
    let record = replay::decode(&fs::read(saved).unwrap(), &DecodeLimits::STANDARD).unwrap();
    let chart = replay::verify::load_recorded_chart(
        &record,
        &fs::read(path).unwrap(),
        path.parent().unwrap(),
    )
    .unwrap();
    assert_eq!(chart, *played);
    let r = replay::verify::evaluate_record(&record, &chart, None).unwrap();
    assert!(r.as_played);
    assert_eq!(
        r.evaluation.tally.counts.perfect,
        count_judged(&report.live, Judgment::Perfect) as u32
    );
    record
}

fn bank_of(s: &Session<Out>) -> Arc<audio::SoundBank> {
    Arc::clone(s.audio().engine().seek_source().bank())
}

/// The retry of a `#RANDOM` chart plays the branches its seed draws and
/// records that seed, and its record verifies on its own. Its bank is
/// assembled from the sounds the first play decoded, which cover its draw:
/// shared, and no file decoded again.
#[test]
fn a_covered_retry_draws_anew_and_shares_the_decoded_sounds() {
    let (_dir, root) = temp_root();
    let (path, choice, again, mut s) = sounded(&root, 2, 1);
    let first = bank_of(&s);
    for (seed, results) in [(choice, vec![2]), (again, vec![1])] {
        let played = expected(&path, SOUNDED, LaneOption::Random, seed);
        assert_eq!(played.identity.random_results, results);
        let report = s.play(perfect_on(&played)).unwrap();
        assert_eq!(
            count_judged(&report.live, Judgment::Perfect),
            2,
            "seed {seed}"
        );
        let record = verified(&report, &path, &played);
        assert_eq!(record.chart.random_seed, seed);
        assert_eq!(record.chart.identity.random_results, results);
    }
    let bank = bank_of(&s);
    assert!(!Arc::ptr_eq(&bank, &first));
    assert_eq!(bank.stats().files, 0);
    let a = |b: &audio::SoundBank, chart: &Chart| {
        let id = chart.sounds.iter().position(|r| r.name == "a.wav").unwrap();
        std::ptr::from_ref(
            b.get(bms_model::SoundId(u16::try_from(id).unwrap()))
                .unwrap(),
        )
    };
    let chart = expected(&path, SOUNDED, LaneOption::Random, again);
    let at_load = expected(&path, SOUNDED, LaneOption::Random, choice);
    assert_eq!(a(&bank, &chart), a(&first, &at_load));
}

/// A retry whose draw references a sound the first play's bank did not
/// decode has its bank built before the attempt: the sound it lacks is
/// decoded, the one it holds shared, and the retry plays its draw.
#[test]
fn an_uncovered_retry_decodes_what_is_missing_and_plays() {
    let (_dir, root) = temp_root();
    let (path, choice, again, mut s) = sounded(&root, 1, 2);
    for (seed, results) in [(choice, vec![1]), (again, vec![2])] {
        let played = expected(&path, SOUNDED, LaneOption::Random, seed);
        assert_eq!(played.identity.random_results, results);
        let report = s.play(perfect_on(&played)).unwrap();
        assert_eq!(
            count_judged(&report.live, Judgment::Perfect),
            2,
            "seed {seed}"
        );
        let record = verified(&report, &path, &played);
        assert_eq!(record.chart.random_seed, seed);
    }
    let bank = bank_of(&s);
    assert_eq!(bank.stats().files, 1);
    assert_eq!(bank.stored_count(), 2);
}
