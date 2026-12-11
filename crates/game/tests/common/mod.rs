#![allow(dead_code)]

use std::sync::Arc;

use audio::{AudioEngine, MAX_VOICES, RecordingOutput, SimConfig, SimDevice, Sound, SoundBank};
use bms_model::{Chart, ChartBuilder, Lane, TimeUs};
use eval::{
    Binding, ControlId, DeviceProfile, InputKind, JudgeEvent, JudgeEventKind, PhysicalInputEvent,
    SourceId, SourceProfile,
};
use game::{DataRoot, Runner, RunnerAudio, Settings, Wakes};
use input::{DeviceKind, ScriptedInput, SourceConfig, autoplay};
use rules::Judgment;

pub const MS: i64 = 1_000;

pub fn tapestry_settings(root: &DataRoot) -> Settings {
    let mut settings = Settings::load(root).unwrap();
    settings.player.preset = "tapestry".to_owned();
    settings
}

pub fn rewrite(path: &std::path::Path, text: &str) {
    let minute = std::time::Duration::from_secs(60);
    let before = std::fs::metadata(path).and_then(|m| m.modified()).ok();
    let at = before.unwrap_or_else(std::time::SystemTime::now) + minute;
    std::fs::write(path, text).unwrap();
    std::fs::File::options()
        .write(true)
        .open(path)
        .unwrap()
        .set_modified(at)
        .unwrap();
    let stored = std::fs::metadata(path).unwrap().modified().unwrap();
    assert_eq!(stored, at, "{}", path.display());
    assert_ne!(Some(stored), before, "{}", path.display());
}

pub fn control(lane: Lane) -> ControlId {
    ControlId(0x100 + u32::try_from(lane.index()).unwrap())
}

pub fn device(offsets: &[i64]) -> DeviceProfile {
    DeviceProfile {
        sources: offsets
            .iter()
            .map(|&o| SourceProfile {
                input_offset: TimeUs(o),
                bindings: Lane::all()
                    .map(|l| Binding {
                        control: control(l),
                        lane: l,
                    })
                    .collect(),
                axes: Vec::new(),
            })
            .collect(),
    }
}

pub fn lane(n: u8) -> Lane {
    Lane::new(n).unwrap()
}

pub fn chart(count: i64, gap: i64, long: i64) -> Chart {
    let mut b = ChartBuilder::new(150_000);
    for i in 0..count {
        let l = lane(u8::try_from(i % 8).unwrap());
        let t = 1_000 * MS + i * gap;
        b = if i % 5 == 4 {
            b.long(l, TimeUs(t), TimeUs(t + long))
        } else {
            b.tap(l, TimeUs(t))
        };
    }
    b.build().unwrap()
}

pub fn window_capacity(start: TimeUs, end: TimeUs, buttons: usize) -> usize {
    let secs = u64::try_from(end.0 - start.0).unwrap().div_ceil(1_000_000);
    let secs = usize::try_from(secs).unwrap();
    buttons * 60 * secs
}

pub const RATE: u32 = 48_000;
pub const PERIOD: u32 = 480;

pub fn bank(chart: &Chart) -> Arc<SoundBank> {
    let sounds = (0..chart.sounds.len())
        .map(|i| Sound::mono(vec![1_000 + 7 * i16::try_from(i).unwrap(); 480]))
        .collect();
    Arc::new(SoundBank::from_sounds(RATE, sounds))
}

pub fn audio_with(
    chart: &Chart,
    start: TimeUs,
    record_frames: usize,
    log: usize,
) -> RunnerAudio<RecordingOutput<SimDevice>> {
    let engine = AudioEngine::new(bank(chart), &chart.bgm, RATE, PERIOD, MAX_VOICES, log).unwrap();
    let device = SimDevice::new(SimConfig::steady(RATE, PERIOD, start));
    RunnerAudio::new(engine, RecordingOutput::new(device, record_frames))
}

pub fn audio(chart: &Chart, start: TimeUs) -> RunnerAudio<RecordingOutput<SimDevice>> {
    audio_with(chart, start, 0, 0)
}

pub fn sources() -> SourceConfig {
    SourceConfig {
        max_devices: 4,
        max_sources: 4,
        max_held: 16,
        queue_capacity: 1024,
        max_arrivals: 2,
    }
}

pub fn autoplay_script(
    chart: &Chart,
    device: &DeviceProfile,
) -> (Vec<PhysicalInputEvent>, ScriptedInput) {
    let events = autoplay(chart, &device.sources[0]).unwrap();
    let script = ScriptedInput::from_log(&Default::default(), &events, &[DeviceKind::Keyboard]);
    (events, script)
}

pub fn release(received: i64, source: u16, lane: Lane) -> PhysicalInputEvent {
    PhysicalInputEvent {
        kind: InputKind::Control {
            control: control(lane),
            value: 0,
        },
        ..press(received, source, lane)
    }
}

pub fn tap_offset_ms(i: i64) -> i64 {
    i % 41 - 20
}

pub fn offset_taps(count: i64) -> (Chart, Vec<PhysicalInputEvent>) {
    let mut b = ChartBuilder::new(150_000);
    let mut events = Vec::new();
    for i in 0..count {
        let l = lane(u8::try_from(i % 7).unwrap() + 1);
        let t = tap_time(i);
        b = b.tap(l, TimeUs(t));
        let ms = tap_offset_ms(i);
        let at = t - (ms * MS + ms.signum() * 400);
        events.push(press(at, 0, l));
        events.push(release(at + 50 * MS, 0, l));
    }
    events.sort_by_key(|e| e.received);
    (b.build().unwrap(), events)
}

pub fn tap_time(i: i64) -> i64 {
    1_000 * MS + i * 100 * MS
}

pub fn press(received: i64, source: u16, lane: Lane) -> PhysicalInputEvent {
    PhysicalInputEvent {
        received: TimeUs(received),
        source: SourceId(source),
        kind: InputKind::Control {
            control: control(lane),
            value: 1,
        },
    }
}

pub fn judgments(events: &[JudgeEvent]) -> Vec<(usize, usize, Judgment, Option<i64>)> {
    events
        .iter()
        .filter_map(|e| match e.kind {
            JudgeEventKind::Judged {
                lane,
                note,
                judgment,
                deviation,
                ..
            } => Some((lane.index(), note, judgment, deviation.map(|d| d.0))),
            _ => None,
        })
        .collect()
}

pub fn count_judged(events: &[JudgeEvent], j: Judgment) -> usize {
    events
        .iter()
        .filter(|e| matches!(e.kind, JudgeEventKind::Judged { judgment, .. } if judgment == j))
        .count()
}

pub fn left<O: audio::AudioOutput + Wakes>(runner: &Runner<'_, RecordingOutput<O>>) -> Vec<f32> {
    runner
        .audio()
        .output()
        .samples()
        .iter()
        .step_by(2)
        .copied()
        .collect()
}

pub fn write_bms(dir: &std::path::Path) -> std::path::PathBuf {
    let text = "#PLAYER 1\n#TITLE generated\n#BPM 120\n#LNOBJ ZZ\n#WAV01 kick.wav\n\
                #00111:01010101\n#00112:00010001\n#00216:01000000\n#00213:0100ZZ00\n";
    std::fs::create_dir_all(dir).unwrap();
    let path = dir.join("generated.bms");
    std::fs::write(&path, text).unwrap();
    path
}

pub fn judgeable(chart: &Chart) -> usize {
    chart
        .lanes
        .iter()
        .flatten()
        .filter(|n| !matches!(n.kind, bms_model::NoteKind::Mine { .. }))
        .count()
}

pub fn onsets(left: &[f32]) -> Vec<usize> {
    (1..left.len())
        .filter(|&f| left[f - 1] == 0.0 && left[f] != 0.0)
        .collect()
}

pub struct Built(pub Chart);

pub struct Drew(pub Chart);

impl game::ChartIngest for Drew {
    fn max_bytes(&self) -> usize {
        1 << 20
    }

    fn accepts(&self, path: &std::path::Path) -> bool {
        path.extension().is_some_and(|e| e == "chart")
    }

    fn ingest(
        &self,
        bytes: &[u8],
        dir: &std::path::Path,
        seed: u64,
        speed: bms_model::Speed,
    ) -> Result<game::Ingested, game::IngestError> {
        let ingested = Built(self.0.clone()).ingest(bytes, dir, seed, speed)?;
        Ok(game::Ingested {
            seeded: true,
            ..ingested
        })
    }
}

impl game::ChartIngest for Built {
    fn max_bytes(&self) -> usize {
        1 << 20
    }

    fn accepts(&self, path: &std::path::Path) -> bool {
        path.extension().is_some_and(|e| e == "chart")
    }

    fn ingest(
        &self,
        _bytes: &[u8],
        _dir: &std::path::Path,
        _seed: u64,
        _speed: bms_model::Speed,
    ) -> Result<game::Ingested, game::IngestError> {
        Ok(game::Ingested {
            labels: game::ChartLabels::default(),
            profile: bms_model::ChartProfile::of(&self.0, &[]),
            chart: self.0.clone(),
            warnings: Vec::new(),
            seeded: false,
        })
    }
}
