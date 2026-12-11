mod common;

use std::sync::Arc;

use audio::{
    AudioEngine, AudioOutput, BankLimits, Channel, EngineError, RecordingOutput, Resume, Scheduled,
    ScheduledKind, ScheduledSound, SimConfig, SimDevice, Sound, SoundBank, SoundCmd, Speed,
    load_bank_at,
};
use bms_model::{BgmEvent, SoundId, TimeUs};
use rtrb::{Producer, RingBuffer};

const RATE: u32 = 48_000;
const PERIOD: u32 = 480;
const PERIOD_US: i64 = 10_000;

const KEY: SoundId = SoundId(0);
const CLICK: SoundId = SoundId(1);
const KEY_FIRST: i16 = 12_345;
const CLICK_FIRST: i16 = -23_456;

fn bank() -> Arc<SoundBank> {
    Arc::new(SoundBank::from_sounds(
        RATE,
        vec![
            Sound::mono((0..300).map(|i| KEY_FIRST - 17 * i).collect()),
            Sound::mono((0..48).map(|i| CLICK_FIRST + 101 * i).collect()),
        ],
    ))
}

fn tagged(events: &[BgmEvent]) -> Vec<ScheduledSound> {
    events.iter().map(|&e| e.into()).collect()
}

fn engine(bgm: &[BgmEvent]) -> AudioEngine {
    AudioEngine::new(bank(), bgm, RATE, PERIOD, 64, 1_024).unwrap()
}

fn queue() -> (Producer<SoundCmd>, rtrb::Consumer<SoundCmd>) {
    RingBuffer::new(64)
}

fn drain(e: &mut AudioEngine, into: &mut Vec<Scheduled>) {
    e.drain_scheduled(|s| into.push(*s));
}

#[test]
fn key_sound_starts_at_first_unwritten_frame_two_to_three_periods_after_receipt() {
    let cfg = SimConfig::steady(RATE, PERIOD, TimeUs(1_000_000));
    let mut out = RecordingOutput::new(SimDevice::new(cfg), 48_000);
    let mut e = engine(&[]);
    let (mut tx, mut rx) = queue();
    let cases = [(0, 30_000), (50, 25_000), (99, 20_100)];
    let mut last_wake = out.inner().next_wake();
    e.step(&mut out, &mut rx).unwrap();
    let mut seen = 0;
    for step in 1..80 {
        let mut expect = None;
        if step % 20 == 0 {
            let (pct, latency) = cases[step / 20 - 1];
            let origin = TimeUs(last_wake.0 + PERIOD_US * pct / 100);
            tx.push(SoundCmd { sound: KEY, origin }).unwrap();
            expect = Some((origin, latency, e.written()));
        }
        last_wake = out.inner().next_wake();
        e.step(&mut out, &mut rx).unwrap();
        let mut s = Vec::new();
        drain(&mut e, &mut s);
        let Some((origin, latency, first_unwritten)) = expect else {
            assert!(s.is_empty());
            continue;
        };
        assert_eq!(s.len(), 1);
        let s = s[0];
        assert_eq!(s.kind, ScheduledKind::Key { origin });
        assert_eq!(s.frame, first_unwritten);
        let truth = out.inner().true_time(s.frame);
        assert_eq!(truth.0 - origin.0, latency);
        assert!((2 * PERIOD_US..=3 * PERIOD_US).contains(&latency));
        assert_eq!(s.at, Some(truth));
        seen += 1;
    }
    assert_eq!(seen, cases.len());
    let left: Vec<f32> = out.samples().iter().step_by(2).copied().collect();
    let starts: Vec<usize> = left
        .windows(2)
        .enumerate()
        .filter(|(_, w)| w[0] == 0.0 && w[1] != 0.0)
        .map(|(i, _)| i + 1)
        .collect();
    assert_eq!(starts.len(), 3);
    for i in starts {
        assert_eq!(left[i], f32::from(KEY_FIRST) / 65_536.0);
    }
}

fn run(e: &mut AudioEngine, dev: &mut SimDevice, until: TimeUs) -> Vec<Scheduled> {
    let (_tx, mut rx) = queue();
    let mut all = Vec::new();
    while dev.next_wake() <= until {
        e.step(dev, &mut rx).unwrap();
        drain(e, &mut all);
    }
    all
}

fn bgm_every_half_second(from_s: i64, to_s: i64) -> Vec<BgmEvent> {
    (2 * from_s..2 * to_s)
        .map(|k| BgmEvent {
            time: TimeUs(k * 500_000),
            sound: CLICK,
        })
        .collect()
}

fn worst_bgm_error(starts: &[Scheduled], dev: &SimDevice, offset: i64, count: usize) -> i64 {
    let bgm: Vec<_> = starts
        .iter()
        .filter_map(|s| match s.kind {
            ScheduledKind::Bgm { time } => Some((time, s.frame)),
            ScheduledKind::Key { .. } => None,
        })
        .collect();
    assert_eq!(bgm.len(), count);
    bgm.iter()
        .map(|&(time, frame)| (dev.true_time(frame).0 - (time.0 - offset)).abs())
        .max()
        .unwrap()
}

#[test]
fn bgm_follows_qpc_under_100ppm_drift() {
    for drift in [100, -100] {
        let bgm = bgm_every_half_second(1, 180);
        let mut dev = SimDevice::new(SimConfig {
            drift_ppm: drift,
            jitter_us: 2_000,
            seed: 7,
            ..SimConfig::steady(RATE, PERIOD, TimeUs(-1_000_000))
        });
        let mut e = engine(&bgm);
        let starts = run(&mut e, &mut dev, TimeUs(181_000_000));
        let worst = worst_bgm_error(&starts, &dev, 0, 358);
        assert!(worst <= PERIOD_US, "drift {drift}: worst {worst} us");
        let estimate = e.clock().drift_ppm().unwrap();
        println!(
            "drift: injected {drift} ppm, estimated {estimate:.2} ppm; worst BGM start error {worst} us"
        );
        assert_eq!(e.underruns(), 0);
    }
}

#[test]
fn bgm_is_scheduled_by_chart_time_minus_output_offset() {
    let bgm = bgm_every_half_second(1, 5);
    let mut dev = SimDevice::new(SimConfig::steady(RATE, PERIOD, TimeUs(0)));
    let mut e = engine(&bgm);
    e.set_output_offset(TimeUs(3_000));
    let starts = run(&mut e, &mut dev, TimeUs(6_000_000));
    let worst = worst_bgm_error(&starts, &dev, 3_000, 8);
    assert!(worst <= 21, "{worst}");
}

#[test]
fn underrun_resets_the_clock_and_keeps_starts_on_time() {
    let bgm: Vec<BgmEvent> = [5_500_000, 6_070_000, 6_100_000, 7_000_000]
        .into_iter()
        .map(|t| BgmEvent {
            time: TimeUs(t),
            sound: CLICK,
        })
        .collect();
    let mut dev = SimDevice::new(SimConfig {
        missed_wakes: vec![600, 601, 602, 603],
        ..SimConfig::steady(RATE, PERIOD, TimeUs(0))
    });
    let mut e = engine(&bgm);
    let starts = run(&mut e, &mut dev, TimeUs(8_000_000));
    assert_eq!(dev.underruns(), 3);
    assert_eq!(e.underruns(), 1);
    let worst = worst_bgm_error(&starts, &dev, 0, 4);
    assert!(worst <= PERIOD_US, "{worst}");
}

#[test]
fn resume_discontinuity_rebases_the_clock() {
    let bgm: Vec<BgmEvent> = [2_000_000, 3_500_000, 4_000_000]
        .into_iter()
        .map(|t| BgmEvent {
            time: TimeUs(t),
            sound: CLICK,
        })
        .collect();
    let mut dev = SimDevice::new(SimConfig {
        resumes: vec![Resume {
            at_pass: 300,
            gap_us: 50_000,
        }],
        jitter_us: 500,
        seed: 3,
        ..SimConfig::steady(RATE, PERIOD, TimeUs(0))
    });
    let mut e = engine(&bgm);
    let starts = run(&mut e, &mut dev, TimeUs(5_000_000));
    assert_eq!(e.clock().rebases(), 1);
    assert_eq!(e.underruns(), 0);
    let worst = worst_bgm_error(&starts, &dev, 0, 3);
    assert!(worst <= PERIOD_US, "{worst}");
}

#[test]
fn starts_beyond_the_pending_capacity_wait_for_the_next_step() {
    const N: usize = 1_100;
    const RATE96: u32 = 96_000;
    let bank = || {
        Arc::new(SoundBank::from_sounds(
            RATE96,
            (0..N).map(|_| Sound::mono(vec![100])).collect(),
        ))
    };
    for as_bgm in [true, false] {
        let bgm: Vec<BgmEvent> = if as_bgm {
            (0..N as i64)
                .map(|k| BgmEvent {
                    time: TimeUs(10_000 + k * 10),
                    sound: SoundId(k as u16),
                })
                .collect()
        } else {
            Vec::new()
        };
        let mut e = AudioEngine::new(bank(), &bgm, RATE96, 960, 128, 2 * N).unwrap();
        let dev = SimDevice::new(SimConfig::steady(RATE96, 960, TimeUs(0)));
        let mut out = RecordingOutput::new(dev, 96_000);
        let (mut tx, mut rx) = RingBuffer::new(2 * N);
        if !as_bgm {
            for k in 0..N as i64 {
                tx.push(SoundCmd {
                    sound: SoundId(k as u16),
                    origin: TimeUs(k),
                })
                .unwrap();
            }
        }
        let mut starts = Vec::new();
        let (mut bgm_started, mut commands) = (0, 0);
        for _ in 0..20 {
            let r = e.step(&mut out, &mut rx).unwrap();
            bgm_started += r.bgm_started;
            commands += r.commands;
            drain(&mut e, &mut starts);
        }
        assert_eq!(starts.len(), N, "bgm {as_bgm}");
        assert_eq!(if as_bgm { bgm_started } else { commands }, N as u32);
        assert_eq!(e.mixer().dropped_starts(), 0);
        assert_eq!(e.mixer().cuts(), 0);
        let left: Vec<f32> = out.samples().iter().step_by(2).copied().collect();
        let one = 100.0 / 65_536.0;
        let mut per_frame = vec![0usize; left.len()];
        for s in &starts {
            per_frame[s.frame as usize] += 1;
        }
        let first = starts[0].frame as usize;
        if as_bgm {
            assert_eq!(per_frame[first + 1_920], 76);
            assert_eq!(e.mixer().steals(), 0);
        } else {
            assert_eq!(per_frame[first], 1_024);
            assert_eq!(per_frame[first + 1_920], 76);
            assert_eq!(left[first], 128.0 * one);
            assert_eq!(left[first + 1_920], 76.0 * one);
            assert_eq!(e.mixer().steals(), 896);
        }
        for (f, (&x, &n)) in left.iter().zip(&per_frame).enumerate() {
            assert_eq!(x, n.min(128) as f32 * one, "bgm {as_bgm}, frame {f}");
        }
    }
}

#[test]
fn a_bgm_event_and_a_scheduled_key_sound_at_one_time_sound_once() {
    let event = BgmEvent {
        time: TimeUs(100_000),
        sound: KEY,
    };
    let mut e = AudioEngine::with_schedule(
        bank(),
        vec![
            ScheduledSound::on(event, Channel::Background),
            ScheduledSound::on(event, Channel::Key),
        ],
        RATE,
        PERIOD,
        64,
        1_024,
    )
    .unwrap();
    let dev = SimDevice::new(SimConfig::steady(RATE, PERIOD, TimeUs(0)));
    let mut out = RecordingOutput::new(dev, 48_000);
    let (_tx, mut rx) = queue();
    let mut starts = Vec::new();
    while out.inner().next_wake() <= TimeUs(300_000) {
        e.step(&mut out, &mut rx).unwrap();
        drain(&mut e, &mut starts);
    }
    assert_eq!(starts.len(), 2);
    assert_eq!(starts[0].frame, starts[1].frame);
    let left: Vec<f32> = out.samples().iter().step_by(2).copied().collect();
    let first = starts[0].frame as usize;
    assert!(left[..first].iter().all(|&x| x == 0.0));
    for (i, &x) in left[first..first + 300].iter().enumerate() {
        let want = f32::from(KEY_FIRST - 17 * i as i16) / 65_536.0;
        assert_eq!(x, want, "frame {}", first + i);
    }
    assert!(left[first + 300..].iter().all(|&x| x == 0.0));
    assert_eq!(e.mixer().cuts(), 1);
}

#[test]
fn engine_refuses_zero_rate_or_period_and_a_bank_at_another_rate() {
    let new = |rate, period| AudioEngine::new(bank(), &[], rate, period, 4, 4).map(|_| ());
    assert_eq!(new(0, PERIOD), Err(EngineError::ZeroRateOrPeriod));
    assert_eq!(new(RATE, 0), Err(EngineError::ZeroRateOrPeriod));
    assert_eq!(
        new(44_100, 441),
        Err(EngineError::RateMismatch {
            bank: RATE,
            output: 44_100
        })
    );
    assert_eq!(new(RATE, PERIOD), Ok(()));
}

#[test]
fn report_tracks_voices_bgm_and_a_full_schedule_log() {
    let bgm = bgm_every_half_second(1, 2);
    let long = || Sound::mono(vec![100; 2_000]);
    let bank = Arc::new(SoundBank::from_sounds(
        RATE,
        vec![long(), Sound::mono(vec![-100; 48]), long()],
    ));
    let mut e = AudioEngine::new(bank, &bgm, RATE, PERIOD, 4, 1).unwrap();
    let mut dev = SimDevice::new(SimConfig::steady(RATE, PERIOD, TimeUs(0)));
    let (mut tx, mut rx) = queue();
    let r = e.step(&mut dev, &mut rx).unwrap();
    assert_eq!((r.frames, r.bgm_left, r.active_voices), (960, 2, 0));
    for sound in [KEY, SoundId(2), SoundId(9)] {
        tx.push(SoundCmd {
            sound,
            origin: TimeUs(0),
        })
        .unwrap();
    }
    let r = e.step(&mut dev, &mut rx).unwrap();
    assert_eq!((r.commands, r.frames, r.active_voices), (3, 480, 2));
    assert_eq!(e.scheduled_dropped(), 1);
    let mut last = r;
    while dev.next_wake() <= TimeUs(2_000_000) {
        last = e.step(&mut dev, &mut rx).unwrap();
    }
    assert_eq!((last.bgm_left, last.active_voices), (0, 0));
    drain(&mut e, &mut Vec::new());
    e.restart(TimeUs(3_000_000));
    let r = e.step(&mut dev, &mut rx).unwrap();
    assert_eq!(r.bgm_left, 2);
    let mut starts = Vec::new();
    while dev.next_wake() <= TimeUs(5_000_000) {
        e.step(&mut dev, &mut rx).unwrap();
        drain(&mut e, &mut starts);
    }
    let times: Vec<i64> = starts.iter().map(|s| dev.true_time(s.frame).0).collect();
    assert_eq!(times.len(), 2);
    for (t, want) in times.into_iter().zip([4_000_000, 4_500_000]) {
        assert!((want - 21..=want).contains(&t), "{t} vs {want}");
    }
}

#[test]
fn recording_output_counts_what_exceeds_its_capacity() {
    let mut out = RecordingOutput::new(
        SimDevice::new(SimConfig::steady(RATE, PERIOD, TimeUs(0))),
        100,
    );
    out.wait();
    out.write(|buf| buf.fill(0.5)).unwrap();
    assert_eq!(out.samples().len(), 200);
    assert!(out.samples().iter().all(|&x| x == 0.5));
    assert_eq!(out.dropped(), 860);
}

#[test]
fn a_simulated_device_that_queues_nothing_is_refused() {
    for (queue_periods, period, rate) in [(0, PERIOD, RATE), (2, 0, RATE), (2, PERIOD, 0)] {
        let cfg = SimConfig {
            queue_periods,
            ..SimConfig::steady(rate, period, TimeUs(0))
        };
        let refused = std::panic::catch_unwind(|| SimDevice::new(cfg));
        assert!(refused.is_err(), "{queue_periods} {period} {rate}");
    }
    let _ = SimDevice::new(SimConfig::steady(RATE, PERIOD, TimeUs(0)));
}

struct Priming {
    inner: SimDevice,
    primed: bool,
}

impl AudioOutput for Priming {
    fn rate(&self) -> u32 {
        self.inner.rate()
    }

    fn period(&self) -> u32 {
        self.inner.period()
    }

    fn wait(&mut self) -> audio::Wake {
        let mut w = self.inner.wait();
        w.priming = !std::mem::replace(&mut self.primed, true);
        w
    }

    fn write(&mut self, f: impl FnOnce(&mut [f32])) -> Result<(), audio::OutputError> {
        self.inner.write(f)
    }
}

#[test]
fn a_priming_wake_fills_silence_and_leaves_timing_to_the_first_timed_wake() {
    let mut e = engine(&[BgmEvent {
        time: TimeUs(0),
        sound: CLICK,
    }]);
    let dev = Priming {
        inner: SimDevice::new(SimConfig::steady(RATE, PERIOD, TimeUs(0))),
        primed: false,
    };
    let mut out = RecordingOutput::new(dev, 4 * PERIOD as usize);
    let (mut tx, mut rx) = queue();
    tx.push(SoundCmd {
        sound: KEY,
        origin: TimeUs(0),
    })
    .unwrap();
    let r = e.step(&mut out, &mut rx).unwrap();
    assert_eq!((r.frames, r.commands, r.bgm_started), (960, 0, 0));
    assert_eq!(e.clock().time_at(0), None);
    assert_eq!(e.written(), 960);
    assert_eq!(out.samples().len(), 1_920);
    assert!(out.samples().iter().all(|&x| x == 0.0));
    let r = e.step(&mut out, &mut rx).unwrap();
    assert_eq!((r.frames, r.commands, r.bgm_started), (480, 1, 1));
    assert!(e.clock().time_at(0).is_some());
}

fn click_bank_at(speed: Speed) -> SoundBank {
    let dir = common::tmp();
    let path = common::put(
        dir.path(),
        "click.wav",
        &common::wav(44_100, 1, &common::ramp(441, -9_000, 41)),
    );
    load_bank_at(
        &common::chart_of(&[Some(path)]),
        RATE,
        speed,
        &BankLimits::default(),
    )
    .unwrap()
}

#[test]
fn engine_accepts_a_bank_at_any_speed() {
    for speed in Speed::ladder() {
        let k = speed.twentieths();
        let bank = click_bank_at(speed);
        assert_eq!((bank.rate(), bank.speed()), (RATE, speed));
        let frames = bank.get(SoundId(0)).unwrap().frames();
        assert_eq!(frames, 480 * 20 / u64::from(k));
        let bgm = [BgmEvent {
            time: TimeUs(0),
            sound: SoundId(0),
        }];
        let mut e = AudioEngine::new(Arc::new(bank), &bgm, RATE, PERIOD, 4, 4).unwrap();
        let mut dev = SimDevice::new(SimConfig::steady(RATE, PERIOD, TimeUs(0)));
        let starts = run(&mut e, &mut dev, TimeUs(100_000));
        assert_eq!(starts.len(), 1, "speed {k}");
        assert_eq!(e.mixer().sounding(), 0, "speed {k}");
    }
}

#[test]
fn starts_align_across_the_ladder() {
    let exact = [1_000_000i64, 1_234_567, 2_500_001, 7_777_777];
    let origin = TimeUs(500_000);
    for speed in Speed::ladder() {
        let k = i64::from(speed.twentieths());
        let mapped: Vec<i64> = exact.iter().map(|t| t * 20 / k).collect();
        let bgm: Vec<BgmEvent> = mapped
            .iter()
            .map(|&t| BgmEvent {
                time: TimeUs(t),
                sound: SoundId(0),
            })
            .collect();
        let bank = Arc::new(click_bank_at(speed));
        let mut e = AudioEngine::new(bank, &bgm, RATE, PERIOD, 8, 64).unwrap();
        let mut dev = SimDevice::new(SimConfig::steady(RATE, PERIOD, TimeUs(0)));
        e.restart(origin);
        let starts = run(&mut e, &mut dev, TimeUs(origin.0 + 16_000_000));
        assert_eq!(starts.len(), mapped.len(), "speed {k}");
        let origin_frame = e.clock().frame_at(origin).unwrap() as i64;
        for (s, &t) in starts.iter().zip(&mapped) {
            let got = s.frame as i64 - origin_frame;
            let off = got * 1_000_000 - t * i64::from(RATE);
            assert!(
                off.abs() <= 1_000_000,
                "speed {k}: frame {got} for {t} us is {off} / 1 000 000 frames off"
            );
        }
    }
}

#[test]
fn another_chart_replaces_the_bank_and_bgm() {
    let old_bgm = bgm_every_half_second(0, 1);
    let mut e = engine(&old_bgm);
    let dev = SimDevice::new(SimConfig::steady(RATE, PERIOD, TimeUs(0)));
    let mut out = RecordingOutput::new(dev, RATE as usize * 4);
    let (_tx, mut rx) = queue();
    e.restart(TimeUs(0));
    for _ in 0..10 {
        e.step(&mut out, &mut rx).unwrap();
    }
    assert!(e.bgm_left() > 0);
    const NEW_FIRST: i16 = 7_777;
    let new_bank = Arc::new(SoundBank::from_sounds(
        RATE,
        vec![
            Sound::mono(vec![1; 10]),
            Sound::mono((0..48).map(|i| NEW_FIRST + i).collect()),
        ],
    ));
    let new_bgm = vec![BgmEvent {
        time: TimeUs(300_000),
        sound: CLICK,
    }];
    let stale = audio::SeekPlan::new(
        &e.seek_source(),
        e.schedule(),
        e.frame_line(),
        TimeUs(60_000_000),
    )
    .unwrap();
    let (back, back_bgm) = e
        .replace(
            Arc::clone(&new_bank),
            audio::BgmSchedule::new(tagged(&new_bgm)),
        )
        .expect("same rate");
    assert_eq!(e.seek(&stale), Err(audio::SeekError::Source));
    assert_eq!(back_bgm.events(), tagged(&old_bgm));
    assert_eq!(back.stored_count(), 2);
    assert!(Arc::ptr_eq(e.bank(), &new_bank));
    assert_eq!((e.mixer().sounding(), e.bgm_left()), (0, 0));
    let r = e.step(&mut out, &mut rx).unwrap();
    assert_eq!((r.bgm_started, r.active_voices), (0, 0));
    let before = out.samples().len();
    e.restart(r.at.unwrap());
    assert_eq!(e.bgm_left(), 1);
    for _ in 0..60 {
        e.step(&mut out, &mut rx).unwrap();
    }
    assert_eq!(e.bgm_left(), 0);
    let left: Vec<f32> = out.samples()[before..].iter().step_by(2).copied().collect();
    let first = left
        .iter()
        .position(|&x| x != 0.0)
        .expect("the click sounded");
    let expect = f32::from(NEW_FIRST) / 32_768.0 / 2.0;
    assert!(
        (left[first] - expect).abs() < 0.01,
        "{} vs {expect}",
        left[first]
    );

    let other = Arc::new(SoundBank::from_sounds(44_100, Vec::new()));
    let (refused, refused_bgm) = e
        .replace(Arc::clone(&other), audio::BgmSchedule::new(Vec::new()))
        .expect_err("another rate");
    assert!(Arc::ptr_eq(&refused, &other));
    assert!(refused_bgm.events().is_empty());
    assert!(Arc::ptr_eq(e.bank(), &new_bank));
}

#[test]
fn a_seek_planned_before_a_bank_replacement_is_refused() {
    let schedule = vec![BgmEvent {
        time: TimeUs(0),
        sound: KEY,
    }];
    let empty = Arc::new(SoundBank::from_sounds(RATE, Vec::new()));
    let mut e = AudioEngine::new(empty, &schedule, RATE, PERIOD, 64, 64).unwrap();
    let at = TimeUs(10_000_000);
    let stale =
        audio::SeekPlan::new(&e.seek_source(), &tagged(&schedule), e.frame_line(), at).unwrap();
    e.replace(bank(), audio::BgmSchedule::new(tagged(&schedule)))
        .expect("same rate");
    assert_eq!(e.seek(&stale), Err(audio::SeekError::Source));
    let fresh =
        audio::SeekPlan::new(&e.seek_source(), &tagged(&schedule), e.frame_line(), at).unwrap();
    assert_eq!(e.seek(&fresh), Ok(()));
}

fn silent_engine() -> AudioEngine {
    let empty = Arc::new(SoundBank::from_sounds(RATE, Vec::new()));
    AudioEngine::new(empty, &[], RATE, PERIOD, 64, 64).unwrap()
}

fn with_tone(
    mut e: AudioEngine,
    steps: usize,
    mut before: impl FnMut(&mut AudioEngine, usize, TimeUs),
) -> (AudioEngine, Vec<f32>) {
    let dev = SimDevice::new(SimConfig::steady(RATE, PERIOD, TimeUs(0)));
    let mut out = RecordingOutput::new(dev, RATE as usize * 4);
    let (_tx, mut rx) = queue();
    let mut at = TimeUs(0);
    for _ in 0..3 {
        if let Some(t) = e.step(&mut out, &mut rx).unwrap().at {
            at = t;
        }
    }
    let from = out.samples().len();
    e.play_tone();
    for k in 0..steps {
        before(&mut e, k, at);
        if let Some(t) = e.step(&mut out, &mut rx).unwrap().at {
            at = t;
        }
    }
    let tail = out.samples()[from..].to_vec();
    (e, tail)
}

fn tone_alone() -> Vec<f32> {
    let (e, tone) = with_tone(silent_engine(), 70, |_, _, _| {});
    assert!(!e.tone_sounding());
    assert!(tone.iter().any(|&x| x != 0.0));
    assert!(
        tone[tone.len() - 2 * PERIOD as usize..]
            .iter()
            .all(|&x| x == 0.0)
    );
    tone
}

#[test]
fn the_decision_tone_survives_unload_load_stop_restart_and_seek() {
    let alone = tone_alone();
    let (_, through) = with_tone(silent_engine(), 70, |e, k, at| match k {
        5 => {
            e.replace(bank(), audio::BgmSchedule::new(Vec::new()))
                .expect("same rate");
        }
        10 => e.stop(),
        15 => e.restart(at),
        20 => {
            let plan =
                audio::SeekPlan::new(&e.seek_source(), &[], e.frame_line(), TimeUs(10_000_000))
                    .unwrap();
            assert_eq!(e.seek(&plan), Ok(()));
        }
        25 => {
            let empty = Arc::new(SoundBank::from_sounds(RATE, Vec::new()));
            e.replace(empty, audio::BgmSchedule::new(Vec::new()))
                .expect("same rate");
        }
        _ => {}
    });
    assert_eq!(through, alone);
}

#[test]
fn the_decision_tone_sounds_after_a_run_out_round() {
    let alone = tone_alone();
    let mut e = silent_engine();
    let dev = SimDevice::new(SimConfig::steady(RATE, PERIOD, TimeUs(0)));
    let mut out = RecordingOutput::new(dev, RATE as usize * 4);
    let (_tx, mut rx) = queue();
    let mut at = TimeUs(0);
    for _ in 0..3 {
        if let Some(t) = e.step(&mut out, &mut rx).unwrap().at {
            at = t;
        }
    }
    e.restart(at);
    e.ring_out(TimeUs(0), TimeUs(20_000));
    for _ in 0..10 {
        e.step(&mut out, &mut rx).unwrap();
    }
    assert!(e.mixer().rung_out());
    let (e, after) = with_tone(e, 70, |_, _, _| {});
    assert!(e.mixer().rung_out(), "still rung out");
    assert_eq!(after, alone);
}

#[test]
fn the_decision_tone_follows_the_system_volume_not_the_gain() {
    let alone = tone_alone();
    let mut gained = silent_engine();
    gained.set_gain(audio::MAX_GAIN).unwrap();
    let (_, with_gain) = with_tone(gained, 70, |_, _, _| {});
    assert_eq!(with_gain, alone);
    let quiet = |key: f32| {
        let mut e = silent_engine();
        e.set_gain(audio::MAX_GAIN).unwrap();
        e.set_volume(Channel::System, 0.45).unwrap();
        e.set_volume(Channel::Key, key).unwrap();
        e.set_volume(Channel::Background, 0.2).unwrap();
        with_tone(e, 70, |_, _, _| {}).1
    };
    let scaled = quiet(0.2);
    assert!(scaled.iter().any(|&x| x != 0.0));
    for (s, a) in scaled.iter().zip(&alone) {
        assert!((s - a * 0.45).abs() < 1e-6, "{s} vs {a}");
    }
    assert_eq!(quiet(1.0), scaled);
}

#[test]
fn no_tone_leaves_the_output_unchanged() {
    let schedule = vec![BgmEvent {
        time: TimeUs(100_000),
        sound: CLICK,
    }];
    let play = |tone: bool| {
        let mut e = engine(&schedule);
        let dev = SimDevice::new(SimConfig::steady(RATE, PERIOD, TimeUs(0)));
        let mut out = RecordingOutput::new(dev, RATE as usize * 4);
        let (_tx, mut rx) = queue();
        let mut at = TimeUs(0);
        for _ in 0..3 {
            if let Some(t) = e.step(&mut out, &mut rx).unwrap().at {
                at = t;
            }
        }
        if tone {
            e.play_tone();
        }
        for _ in 0..70 {
            if let Some(t) = e.step(&mut out, &mut rx).unwrap().at {
                at = t;
            }
        }
        assert!(!e.tone_sounding());
        let from = out.samples().len();
        e.restart(at);
        for _ in 0..30 {
            e.step(&mut out, &mut rx).unwrap();
        }
        let after = out.samples()[from..].to_vec();
        assert!(after.iter().any(|&x| x != 0.0), "the click sounded");
        after
    };
    let (with, without) = (play(true), play(false));
    assert!(
        with.iter()
            .zip(&without)
            .all(|(a, b)| a.to_bits() == b.to_bits()),
        "the output changed after the tone"
    );
    assert_eq!(with.len(), without.len());
}
