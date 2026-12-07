use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use audio::{
    AudioEngine, BankLimits, Decoded, FileRefusal, PickBudget, PreviewState, RecordingOutput,
    SimConfig, SimDevice, Sound, SoundBank,
};
use bms_model::TimeUs;
use game::sound_sets::{DecodeFile, OneFile};
use game::{AudioWorker, OutputProbe, audio_control};

use super::{PREVIEW_REST, PreviewKey, SongPreview};

const RATE: u32 = 48_000;
const T0: TimeUs = TimeUs(0);
const RESTED: TimeUs = PREVIEW_REST;
const PATIENCE: Duration = Duration::from_secs(60);
const LONG_FRAMES: usize = 30 * 48_000;
const STOP_BOUND: Duration = Duration::from_secs(15);
const STOP_STEPS: u64 = 1_000;

fn shown(mut preview: SongPreview) -> SongPreview {
    preview.shown(Some(T0));
    preview
}

fn wait(what: &str, mut cond: impl FnMut() -> bool) {
    let until = Instant::now() + PATIENCE;
    while !cond() {
        assert!(Instant::now() < until, "waited too long for {what}");
        thread::sleep(Duration::from_millis(1));
    }
}

fn sine_wav(frames: usize, amplitude: f64) -> Vec<u8> {
    let data = u32::try_from(frames * 2).unwrap();
    let mut b = Vec::with_capacity(44 + frames * 2);
    b.extend_from_slice(b"RIFF");
    b.extend_from_slice(&(36 + data).to_le_bytes());
    b.extend_from_slice(b"WAVEfmt ");
    b.extend_from_slice(&16_u32.to_le_bytes());
    b.extend_from_slice(&[1, 0, 1, 0]);
    b.extend_from_slice(&RATE.to_le_bytes());
    b.extend_from_slice(&(RATE * 2).to_le_bytes());
    b.extend_from_slice(&[2, 0, 16, 0]);
    b.extend_from_slice(b"data");
    b.extend_from_slice(&data.to_le_bytes());
    for i in 0..frames {
        let t = i as f64 / f64::from(RATE);
        let s = amplitude * (std::f64::consts::TAU * 1_000.0 * t).sin();
        b.extend_from_slice(&((s * 32_767.0).round() as i16).to_le_bytes());
    }
    b
}

struct Charts {
    dir: tempfile::TempDir,
}

impl Charts {
    fn new() -> Self {
        Self {
            dir: tempfile::tempdir().unwrap(),
        }
    }

    fn chart(&self, folder: &str, preview: &str, sound: Option<&[u8]>) -> PreviewKey {
        let dir = self.dir.path().join(folder);
        std::fs::create_dir_all(&dir).unwrap();
        let chart = dir.join("x.bms");
        std::fs::write(&chart, format!("#PREVIEW {preview}\n#BPM 120\n#00111:01\n")).unwrap();
        if let Some(bytes) = sound {
            std::fs::write(dir.join(preview), bytes).unwrap();
        }
        PreviewKey {
            chart,
            name: preview.to_owned(),
        }
    }

    fn path(&self, rel: &str) -> PathBuf {
        self.dir.path().join(rel)
    }
}

struct Audio {
    control: game::AudioControl,
    probe: OutputProbe,
    shared: Arc<Stepped>,
    thread: Option<thread::JoinHandle<()>>,
}

struct Stepped {
    worker: Mutex<(AudioWorker, RecordingOutput<SimDevice>)>,
    stop: AtomicBool,
    steps: AtomicU64,
}

impl Audio {
    fn new() -> Self {
        let bank = Arc::new(SoundBank::from_sounds(RATE, Vec::new()));
        let engine = AudioEngine::new(bank, &[], RATE, 480, 64, 64).unwrap();
        let (control, worker) = audio_control(engine);
        let out = RecordingOutput::new(SimDevice::new(SimConfig::steady(RATE, 480, TimeUs(0))), 0);
        let shared = Arc::new(Stepped {
            worker: Mutex::new((worker, out)),
            stop: AtomicBool::new(false),
            steps: AtomicU64::new(0),
        });
        let theirs = Arc::clone(&shared);
        let thread = thread::spawn(move || {
            while !theirs.stop.load(Ordering::Acquire) {
                {
                    let mut w = theirs.worker.lock().unwrap();
                    let (worker, out) = &mut *w;
                    worker.step(out).unwrap();
                }
                theirs.steps.fetch_add(1, Ordering::AcqRel);
                thread::sleep(Duration::from_millis(1));
            }
        });
        Self {
            probe: control.failure_probe(),
            control,
            shared,
            thread: Some(thread),
        }
    }

    fn steps(&self, n: u64) {
        let from = self.shared.steps.load(Ordering::Acquire);
        wait("the audio worker's steps", || {
            self.shared.steps.load(Ordering::Acquire) >= from + n
        });
    }

    fn preview_sound(&self) -> Option<Arc<Sound>> {
        let w = self.shared.worker.lock().unwrap();
        w.0.engine().system().preview_sound().cloned()
    }
}

impl Drop for Audio {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Release);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn playing(audio: &mut Audio, preview: &mut SongPreview) {
    wait("the preview playing", || {
        preview.poll(&mut audio.control, RESTED);
        matches!(audio.probe.preview(), Some(PreviewState::Playing(_)))
    });
}

fn stopped_within(what: &str, since: Instant, mut cond: impl FnMut() -> bool) {
    wait(what, &mut cond);
    assert!(
        since.elapsed() < STOP_BOUND,
        "{what} took {:?}, as long as the preview ending by itself",
        since.elapsed()
    );
}

fn silent(audio: &mut Audio, preview: &mut SongPreview) {
    let from = audio.shared.steps.load(Ordering::Acquire);
    wait("the preview stopped", || {
        preview.poll(&mut audio.control, RESTED);
        audio.probe.preview().is_none()
    });
    let steps = audio.shared.steps.load(Ordering::Acquire) - from;
    assert!(
        steps < STOP_STEPS,
        "the stop took {steps} audio steps, as long as the preview ending by itself"
    );
}

fn level_db(sound: &Sound) -> f64 {
    let channels = if sound.is_stereo() { 2 } else { 1 };
    let frames = usize::try_from(sound.frames()).unwrap();
    let span = frames / 4..frames * 3 / 4;
    let n = span.len() as f64;
    let energy: f64 = span
        .map(|i| (f64::from(sound.samples()[i * channels]) / 32_768.0).powi(2))
        .sum::<f64>();
    20.0 * ((energy / n).sqrt() * std::f64::consts::SQRT_2).log10()
}

#[test]
fn a_resting_cursor_plays_its_preview_normalized_toward_the_target() {
    let charts = Charts::new();
    let source_db = -18.0;
    let key = charts.chart(
        "a",
        "p.wav",
        Some(&sine_wav(48_000, 10_f64.powf(source_db / 20.0))),
    );
    let mut audio = Audio::new();
    let mut preview = shown(SongPreview::new(RATE));
    preview.cursor(&mut audio.control, Some(key), T0);
    wait("the preview handed over", || {
        preview.poll(&mut audio.control, RESTED);
        audio.probe.preview().is_some()
    });
    playing(&mut audio, &mut preview);
    assert_eq!(audio.probe.previews_played(), 1);
    let sound = audio.preview_sound().expect("the preview sounds");
    let level = level_db(&sound);
    assert!(
        (level - audio::TARGET_LUFS).abs() < 0.5,
        "{level:.2} dB against {} LUFS, from {source_db} dB",
        audio::TARGET_LUFS
    );
    preview.close(&mut audio.control);
}

#[test]
fn a_cursor_move_leaving_and_closing_each_stop_it() {
    let charts = Charts::new();
    let wav = sine_wav(LONG_FRAMES, 0.2);
    let a = charts.chart("a", "p.wav", Some(&wav));
    let b = charts.chart("b", "q.wav", Some(&wav));
    let mut audio = Audio::new();
    let mut preview = shown(SongPreview::new(RATE));

    preview.cursor(&mut audio.control, Some(a.clone()), T0);
    playing(&mut audio, &mut preview);
    preview.cursor(&mut audio.control, None, T0);
    silent(&mut audio, &mut preview);

    preview.cursor(&mut audio.control, Some(a.clone()), T0);
    playing(&mut audio, &mut preview);
    let first = audio.probe.preview();
    preview.cursor(&mut audio.control, Some(b), T0);
    wait("the next chart's preview", || {
        preview.poll(&mut audio.control, RESTED);
        matches!(audio.probe.preview(), Some(PreviewState::Playing(_)))
            && audio.probe.preview() != first
    });

    preview.leave(&mut audio.control);
    silent(&mut audio, &mut preview);

    preview.cursor(&mut audio.control, Some(a), T0);
    playing(&mut audio, &mut preview);
    preview.close(&mut audio.control);
    silent(&mut audio, &mut preview);
    audio.steps(5);
    assert!(!audio.control.previews_unreleased());
}

struct Gated {
    started: AtomicBool,
    release: AtomicBool,
    saw_cancel: AtomicBool,
    returned: AtomicBool,
    ignore_cancel: bool,
}

impl Gated {
    fn new(ignore_cancel: bool) -> Arc<Self> {
        Arc::new(Self {
            started: AtomicBool::new(false),
            release: AtomicBool::new(false),
            saw_cancel: AtomicBool::new(false),
            returned: AtomicBool::new(false),
            ignore_cancel,
        })
    }
}

impl DecodeFile for Gated {
    fn decode(
        &self,
        path: &Path,
        rate: u32,
        budget: &PickBudget,
        limits: &BankLimits,
        cancel: &(dyn Fn() -> bool + Sync),
    ) -> Result<Decoded, FileRefusal> {
        self.started.store(true, Ordering::Release);
        let decoded = loop {
            if cancel() {
                self.saw_cancel.store(true, Ordering::Release);
                if !self.ignore_cancel {
                    break Err(FileRefusal::Cancelled);
                }
            }
            if self.release.load(Ordering::Acquire) {
                break OneFile.decode(path, rate, budget, limits, &|| false);
            }
            thread::sleep(Duration::from_millis(1));
        };
        self.returned.store(true, Ordering::Release);
        decoded
    }
}

fn nothing_plays(audio: &mut Audio, preview: &mut SongPreview) {
    wait("the decode settled", || {
        preview.poll(&mut audio.control, RESTED);
        !preview.waiting()
    });
    audio.steps(20);
    preview.poll(&mut audio.control, RESTED);
    audio.steps(20);
    assert_eq!(audio.probe.preview(), None);
    assert_eq!(audio.probe.previews_played(), 0);
    assert!(!audio.control.previews_unreleased(), "nothing handed over");
}

#[test]
fn a_move_during_the_decode_cancels_it_and_nothing_it_made_plays() {
    for ignore_cancel in [false, true] {
        let charts = Charts::new();
        let key = charts.chart("a", "p.wav", Some(&sine_wav(48_000, 0.2)));
        let mut audio = Audio::new();
        let gate = Gated::new(ignore_cancel);
        let mut preview = shown(SongPreview::with_decoder(
            RATE,
            Arc::clone(&gate) as super::Decoder,
        ));
        preview.cursor(&mut audio.control, Some(key), T0);
        preview.poll(&mut audio.control, RESTED);
        wait("the decode started", || {
            gate.started.load(Ordering::Acquire)
        });
        preview.cursor(&mut audio.control, None, T0);
        wait("the cancel seen", || {
            gate.saw_cancel.load(Ordering::Acquire)
        });
        gate.release.store(true, Ordering::Release);
        wait("the decode returned", || {
            preview.poll(&mut audio.control, RESTED);
            gate.returned.load(Ordering::Acquire)
        });
        nothing_plays(&mut audio, &mut preview);
        preview.close(&mut audio.control);
    }
}

#[test]
fn a_preview_escaping_its_folder_or_missing_plays_nothing() {
    let charts = Charts::new();
    let wav = sine_wav(48_000, 0.2);
    std::fs::write(charts.path("outside.wav"), &wav).unwrap();
    let mut audio = Audio::new();
    let mut preview = shown(SongPreview::new(RATE));
    for key in [
        charts.chart("a", "../outside.wav", None),
        charts.chart("b", "..\\outside.wav", None),
        charts.chart("c", "missing.wav", None),
        PreviewKey {
            chart: charts.path("d/x.bms"),
            name: charts.path("outside.wav").display().to_string(),
        },
    ] {
        preview.cursor(&mut audio.control, Some(key), T0);
        nothing_plays(&mut audio, &mut preview);
    }
    preview.close(&mut audio.control);
}

#[test]
fn leaving_selection_stops_the_preview() {
    let charts = Charts::new();
    let key = charts.chart("a", "p.wav", Some(&sine_wav(LONG_FRAMES, 0.2)));
    crate::tests::on_rig_hooked(
        game::Settings {
            device: game::DeviceSettings::default(),
            player: game::PlayerSettings::default(),
        },
        crate::render_side::tests::Installers::default().spawn_bare(),
        input::QpcClock::start(),
        |rig, _, _| {
            let probe = rig.audio.control.failure_probe();
            rig.song_preview.shown(Some(T0));
            rig.song_preview
                .cursor(&mut rig.audio.control, Some(key), T0);
            wait("the preview playing on the rig", || {
                rig.song_preview.poll(&mut rig.audio.control, RESTED);
                probe.preview().is_some()
            });
            let since = Instant::now();
            rig.left_selection();
            stopped_within("the preview stopped on leaving", since, || {
                probe.preview().is_none()
            });
            assert!(!rig.song_preview.waiting());
        },
    );
}

struct Recording {
    started: Mutex<Vec<PathBuf>>,
}

impl Recording {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            started: Mutex::new(Vec::new()),
        })
    }

    fn started(&self) -> Vec<PathBuf> {
        self.started.lock().unwrap().clone()
    }
}

impl DecodeFile for Recording {
    fn decode(
        &self,
        path: &Path,
        rate: u32,
        budget: &PickBudget,
        limits: &BankLimits,
        cancel: &(dyn Fn() -> bool + Sync),
    ) -> Result<Decoded, FileRefusal> {
        self.started.lock().unwrap().push(path.to_owned());
        OneFile.decode(path, rate, budget, limits, cancel)
    }
}

fn preview_path(key: &PreviewKey) -> PathBuf {
    key.chart.with_file_name(&key.name).canonicalize().unwrap()
}

fn settled(audio: &mut Audio, preview: &mut SongPreview, now: TimeUs) {
    wait("the decode settled", || {
        preview.poll(&mut audio.control, now);
        !preview.waiting()
    });
}

#[test]
fn only_a_rest_of_300_ms_starts_the_decode() {
    let charts = Charts::new();
    let wav = sine_wav(4_800, 0.2);
    let a = charts.chart("a", "p.wav", Some(&wav));
    let b = charts.chart("b", "q.wav", Some(&wav));
    let mut audio = Audio::new();
    let recording = Recording::new();
    let mut preview = shown(SongPreview::with_decoder(
        RATE,
        Arc::clone(&recording) as super::Decoder,
    ));
    let just_short = TimeUs(PREVIEW_REST.0 - 1);
    preview.cursor(&mut audio.control, Some(a), T0);
    preview.poll(&mut audio.control, just_short);
    assert!(!preview.waiting(), "no decode before the rest");
    assert_eq!(preview.asks(), 0);
    preview.cursor(&mut audio.control, Some(b.clone()), just_short);
    assert_eq!(preview.due(), Some(TimeUs(just_short.0 + PREVIEW_REST.0)));
    preview.poll(
        &mut audio.control,
        TimeUs(just_short.0 + PREVIEW_REST.0 - 1),
    );
    assert_eq!(preview.asks(), 0);
    let rested = TimeUs(just_short.0 + PREVIEW_REST.0);
    preview.poll(&mut audio.control, rested);
    assert_eq!(preview.asks(), 1);
    assert_eq!(preview.due(), None);
    settled(&mut audio, &mut preview, rested);
    assert_eq!(recording.started(), [preview_path(&b)]);
    preview.close(&mut audio.control);
}

#[test]
fn a_fast_run_decodes_only_the_newest_chart() {
    let charts = Charts::new();
    let wav = sine_wav(4_800, 0.2);
    let keys: Vec<PreviewKey> = (0..40)
        .map(|i| charts.chart(&format!("r{i}"), "p.wav", Some(&wav)))
        .collect();
    let mut audio = Audio::new();
    let recording = Recording::new();
    let mut preview = shown(SongPreview::with_decoder(
        RATE,
        Arc::clone(&recording) as super::Decoder,
    ));
    let step = TimeUs(50_000);
    let mut now = T0;
    for key in &keys {
        preview.cursor(&mut audio.control, Some(key.clone()), now);
        preview.poll(&mut audio.control, now);
        now = TimeUs(now.0 + step.0);
    }
    assert_eq!(preview.asks(), 0, "the rows passed in between ask nothing");
    let rested = TimeUs(now.0 - step.0 + PREVIEW_REST.0);
    preview.poll(&mut audio.control, rested);
    settled(&mut audio, &mut preview, rested);
    assert_eq!(preview.asks(), 1);
    assert_eq!(recording.started(), [preview_path(keys.last().unwrap())]);
    preview.close(&mut audio.control);
}

struct HeldFirst {
    started: Mutex<Vec<PathBuf>>,
    release: AtomicBool,
}

impl DecodeFile for HeldFirst {
    fn decode(
        &self,
        path: &Path,
        rate: u32,
        budget: &PickBudget,
        limits: &BankLimits,
        cancel: &(dyn Fn() -> bool + Sync),
    ) -> Result<Decoded, FileRefusal> {
        let first = {
            let mut started = self.started.lock().unwrap();
            started.push(path.to_owned());
            started.len() == 1
        };
        while first && !self.release.load(Ordering::Acquire) {
            thread::sleep(Duration::from_millis(1));
        }
        OneFile.decode(path, rate, budget, limits, cancel)
    }
}

#[test]
fn rests_during_a_held_decode_keep_one_request_waiting_and_the_last_decodes_next() {
    let charts = Charts::new();
    let wav = sine_wav(4_800, 0.2);
    let keys: Vec<PreviewKey> = (0..8)
        .map(|i| charts.chart(&format!("h{i}"), "p.wav", Some(&wav)))
        .collect();
    let mut audio = Audio::new();
    let held = Arc::new(HeldFirst {
        started: Mutex::new(Vec::new()),
        release: AtomicBool::new(false),
    });
    let mut preview = shown(SongPreview::with_decoder(
        RATE,
        Arc::clone(&held) as super::Decoder,
    ));
    let mut now = T0;
    for (i, key) in keys.iter().enumerate() {
        preview.cursor(&mut audio.control, Some(key.clone()), now);
        now = TimeUs(now.0 + PREVIEW_REST.0);
        preview.poll(&mut audio.control, now);
        if i == 0 {
            wait("the first decode held", || {
                !held.started.lock().unwrap().is_empty()
            });
        }
        assert!(
            preview.requests_alive() <= 2,
            "{} requests after {} rests",
            preview.requests_alive(),
            i + 1
        );
    }
    assert_eq!(preview.asks(), 8);
    held.release.store(true, Ordering::Release);
    settled(&mut audio, &mut preview, now);
    assert_eq!(
        held.started.lock().unwrap().clone(),
        [preview_path(&keys[0]), preview_path(&keys[7])]
    );
    preview.close(&mut audio.control);
}

#[test]
fn the_rest_counts_from_selection_s_first_presented_frame() {
    use bms_model::TimeSource as _;
    use game::AppRig as _;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("root0");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(
        root.join("a.bms"),
        "#TITLE a\n#BPM 120\n#PREVIEW hidden.wav\n#00138:01\n",
    )
    .unwrap();
    std::fs::write(root.join("hidden.wav"), sine_wav(LONG_FRAMES, 0.2)).unwrap();
    let (mut sel, roots) = crate::selection::tests::over(dir.path(), vec![root]);
    sel.screen.show_all();
    assert!(sel.screen.select_path(&roots[0].join("a.bms")));
    let screens = crate::render_side::tests::Installers::default();
    screens.splash.store(true, Ordering::Release);
    screens.launch.store(true, Ordering::Release);
    let clock = input::QpcClock::start();
    let render = screens.spawn_bare_on(clock);
    render.set_launch_elapsed(Some(Duration::from_secs(5)));
    let settings = game::Settings {
        device: game::DeviceSettings::default(),
        player: game::PlayerSettings::default(),
    };
    crate::tests::on_rig_hooked(settings, render, clock, |rig, _, _| {
        rig.adjust = None;
        rig.result_input = crate::result_input::ResultInput::new(Arc::clone(&sel.menu), None);
        rig.selection = Some(sel);
        rig.entered_selection();
        assert!(rig.render.fence(PATIENCE));
        screens.unpresented_selection.store(true, Ordering::Release);
        rig.render
            .set_launch_elapsed(Some(Duration::from_millis(5_300)));
        let held_past = TimeUs(rig.clock.now().0 + PREVIEW_REST.0 + 200_000);
        while rig.clock.now() < held_past {
            assert!(rig.choose().is_none());
            assert_eq!(rig.render.launch_ended(), None);
            assert_eq!(rig.song_preview.asks(), 0, "asked under the launch screen");
            thread::sleep(Duration::from_millis(1));
        }
        screens
            .unpresented_selection
            .store(false, Ordering::Release);
        assert!(crate::render_side::tests::wait_until(|| {
            rig.render.launch_ended().is_some()
        }));
        let probe = rig.audio.control.failure_probe();
        wait("the preview after selection showed", || {
            assert!(rig.choose().is_none());
            probe.preview().is_some()
        });
        assert_eq!(rig.song_preview.asks(), 1);
    });
}
