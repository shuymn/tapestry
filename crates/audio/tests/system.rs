mod system_rig;

use std::sync::Arc;

use audio::{
    AudioEngine, Channel, GenId, RecordingOutput, SYSTEM_VOICES, SimConfig, SimDevice, Sound,
    SoundBank, SoundCmd, SystemGeneration, SystemKind, SystemStart, SystemVoices,
};
use bms_model::TimeUs;
use system_rig::{RATE, Rig, constant, mix};

const PERIOD: u32 = 480;

fn generation(id: u64, kinds: &[(SystemKind, Arc<Sound>)]) -> SystemGeneration {
    kinds
        .iter()
        .fold(SystemGeneration::new(GenId(id), RATE), |g, (k, s)| {
            g.with(*k, Arc::clone(s))
        })
}

#[test]
fn starts_overlap_the_pool_bounds_and_one_clamp() {
    let level = 6_554_i16;
    let mut voices = SystemVoices::new(RATE);
    let mut rig = Rig::new();
    rig.install(
        1,
        generation(1, &[(SystemKind::FolderOpen, constant(level, 4_800))]),
    );
    for seq in 2..=4 {
        rig.start(seq, SystemKind::FolderOpen);
    }
    rig.apply(&mut voices, 4);
    assert_eq!(voices.sounding(), 3);
    let a = f32::from(level) / 32_768.0 * 0.45;
    let want = a + a + a;
    let out = mix(&mut voices, 480, 0.45);
    assert!((want - 0.27).abs() < 1e-4);
    assert!(
        out.iter().all(|&x| (x - want).abs() < 1e-6),
        "{:?}",
        &out[..4]
    );

    let ramp = Arc::new(Sound::mono(
        (0..48_000)
            .map(|i| i16::try_from(i % 3_000).unwrap() - 1_500)
            .collect(),
    ));
    let run = |thirty_third: bool| {
        let mut voices = SystemVoices::new(RATE);
        let mut rig = Rig::new();
        rig.install(
            1,
            generation(1, &[(SystemKind::FolderOpen, Arc::clone(&ramp))]),
        );
        rig.apply(&mut voices, 1);
        for k in 0..SYSTEM_VOICES as u64 {
            rig.start(2 + k, SystemKind::FolderOpen);
            rig.apply(&mut voices, 2 + k);
            mix(&mut voices, 3, 1.0 / 64.0);
        }
        assert_eq!(voices.sounding(), SYSTEM_VOICES);
        if thirty_third {
            rig.start(100, SystemKind::FolderOpen);
            rig.apply(&mut voices, 100);
        }
        let out = mix(&mut voices, 480, 1.0 / 64.0);
        (voices.refused(), voices.sounding(), out)
    };
    let (refused, sounding, with) = run(true);
    let (none, _, without) = run(false);
    assert_eq!((refused, none, sounding), (1, 0, SYSTEM_VOICES));
    assert!(
        with.iter()
            .zip(&without)
            .all(|(a, b)| a.to_bits() == b.to_bits()),
        "a voice changed when the pool was full"
    );

    let mut voices = SystemVoices::new(RATE);
    let mut rig = Rig::new();
    rig.install(
        1,
        generation(
            1,
            &[
                (SystemKind::OptionChange, constant(24_576, 4_800)),
                (SystemKind::FolderOpen, constant(24_576, 4_800)),
                (SystemKind::FolderClose, constant(-24_576, 4_800)),
            ],
        ),
    );
    rig.start(2, SystemKind::OptionChange);
    rig.start(3, SystemKind::FolderOpen);
    rig.start(4, SystemKind::FolderClose);
    rig.apply(&mut voices, 4);
    let out = mix(&mut voices, 480, 1.0);
    assert!(out.iter().all(|&x| x == 0.75), "{:?}", &out[..4]);
}

fn silent_engine() -> AudioEngine {
    let empty = Arc::new(SoundBank::from_sounds(RATE, Vec::new()));
    AudioEngine::new(empty, &[], RATE, PERIOD, 64, 64).unwrap()
}

fn system_run(
    setup: impl FnOnce(&mut SystemVoices, &mut Rig),
    steps: usize,
    mut before: impl FnMut(&mut AudioEngine, usize, TimeUs),
) -> (AudioEngine, Vec<f32>) {
    let mut e = silent_engine();
    let dev = SimDevice::new(SimConfig::steady(RATE, PERIOD, TimeUs(0)));
    let mut out = RecordingOutput::new(dev, RATE as usize * 4);
    let (_tx, mut rx) = rtrb::RingBuffer::<SoundCmd>::new(4);
    let mut at = TimeUs(0);
    for _ in 0..3 {
        if let Some(t) = e.step(&mut out, &mut rx).unwrap().at {
            at = t;
        }
    }
    let mut rig = Rig::new();
    setup(e.system_mut(), &mut rig);
    let from = out.samples().len();
    for k in 0..steps {
        before(&mut e, k, at);
        if let Some(t) = e.step(&mut out, &mut rx).unwrap().at {
            at = t;
        }
    }
    (e, out.samples()[from..].to_vec())
}

#[test]
fn system_voices_survive_chart_operations() {
    let setup = |voices: &mut SystemVoices, rig: &mut Rig| {
        let ramp = Arc::new(Sound::mono(
            (0..4_800)
                .map(|i| i16::try_from(i % 600).unwrap() * 20)
                .collect(),
        ));
        rig.install(
            1,
            generation(
                1,
                &[
                    (SystemKind::Select, ramp),
                    (SystemKind::Scratch, constant(-3_000, 24_000)),
                ],
            ),
        );
        rig.looped(2, SystemKind::Select, GenId(1));
        rig.start(3, SystemKind::Scratch);
        rig.tone = true;
        rig.apply(voices, 3);
        assert_eq!(voices.sounding(), 2);
        assert!(voices.tone_sounding());
    };
    let (_, alone) = system_run(setup, 70, |_, _, _| {});
    assert!(alone.iter().any(|&x| x != 0.0));
    let (e, through) = system_run(setup, 70, |e, k, at| match k {
        5 => {
            let bank = Arc::new(SoundBank::from_sounds(
                RATE,
                vec![Sound::mono(vec![1_000; 480])],
            ));
            e.replace(bank, audio::BgmSchedule::new(Vec::new()))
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
            e.restart(at);
            e.ring_out(TimeUs(0), TimeUs(20_000));
        }
        _ => {}
    });
    assert!(e.mixer().rung_out(), "the ring-out reached its end");
    assert_eq!(e.system().sounding(), 1, "the loop sounds on");
    assert!(
        through
            .iter()
            .zip(&alone)
            .all(|(a, b)| a.to_bits() == b.to_bits()),
        "a chart operation changed the system voices"
    );
    assert_eq!(through.len(), alone.len());
}

fn checksum(samples: &[f32]) -> u64 {
    samples.iter().fold(0xcbf2_9ce4_8422_2325, |h, x| {
        (h ^ u64::from(x.to_bits())).wrapping_mul(0x0100_0000_01b3)
    })
}

#[test]
fn the_tone_waveform_is_unchanged() {
    let reference: [(f32, u64, [u32; 32]); 2] = [
        (
            1.0,
            0xb77c_9026_739c_bc95,
            [
                1_002_489_860,
                3_188_322_522,
                1_012_127_427,
                3_178_571_799,
                1_042_162_064,
                3_184_608_490,
                1_008_669_958,
                3_174_443_944,
                1_038_635_914,
                3_180_845_097,
                1_004_789_261,
                3_170_928_973,
                1_033_982_757,
                3_176_084_724,
                999_849_442,
                3_165_153_694,
                1_028_551_372,
                3_170_966_547,
                993_549_885,
                3_158_635_117,
                1_021_849_807,
                3_163_215_440,
                985_418_091,
                3_149_705_401,
                1_011_761_488,
                3_152_065_077,
                973_566_427,
                3_135_807_844,
                994_957_801,
                3_131_348_250,
                946_827_089,
                3_096_640_848,
            ],
        ),
        (
            0.45,
            0x0afd_9a90_ee71_e7d3,
            [
                992_837_840,
                3_178_777_378,
                1_002_350_511,
                3_168_576_532,
                1_032_737_128,
                3_174_848_415,
                999_238_789,
                3_164_861_463,
                1_028_724_732,
                3_171_461_361,
                994_907_301,
                3_160_890_762,
                1_024_536_891,
                3_166_338_165,
                990_461_464,
                3_155_661_377,
                1_018_809_783,
                3_160_958_395,
                983_953_002,
                3_148_955_797,
                1_011_939_514,
                3_153_717_289,
                975_795_526,
                3_140_080_192,
                1_002_021_166,
                3_142_203_900,
                963_890_416,
                3_125_894_669,
                985_220_126,
                3_121_881_034,
                936_869_321,
                3_087_288_929,
            ],
        ),
    ];
    for (volume, sum, picks) in reference {
        let mut e = silent_engine();
        e.set_volume(Channel::System, volume).unwrap();
        let dev = SimDevice::new(SimConfig::steady(RATE, PERIOD, TimeUs(0)));
        let mut out = RecordingOutput::new(dev, RATE as usize * 4);
        let (_tx, mut rx) = rtrb::RingBuffer::<SoundCmd>::new(4);
        for _ in 0..3 {
            e.step(&mut out, &mut rx).unwrap();
        }
        let from = out.samples().len();
        let mut rig = Rig::new();
        rig.tone = true;
        assert!(rig.apply(e.system_mut(), 0).tone);
        for _ in 0..61 {
            e.step(&mut out, &mut rx).unwrap();
        }
        assert!(!e.tone_sounding());
        let tone = &out.samples()[from..from + 57_600];
        if cfg!(windows) {
            assert_eq!(checksum(tone), sum, "volume {volume}");
            let got: Vec<u32> = (0..32).map(|k| tone[2 * (k * 900 + 7)].to_bits()).collect();
            assert_eq!(got, picks, "volume {volume}");
        } else {
            let _ = (sum, picks);
            assert!(tone.iter().any(|&x| x != 0.0), "volume {volume}");
        }
        assert!(tone.chunks(2).all(|c| c[0].to_bits() == c[1].to_bits()));
        assert!(out.samples()[from + 57_600..].iter().all(|&x| x == 0.0));
    }
}

const A_DECIDE: i16 = 8_192;
const B_DECIDE: i16 = 16_384;

fn level(voices: &mut SystemVoices) -> f32 {
    mix(voices, 1, 1.0)[0]
}

fn with_decide(id: u64, level: i16) -> SystemGeneration {
    generation(id, &[(SystemKind::Decide, constant(level, 48_000))])
}

fn with_a(a_has: bool) -> (SystemVoices, Rig) {
    let mut voices = SystemVoices::new(RATE);
    let mut rig = Rig::new();
    let a = if a_has {
        with_decide(1, A_DECIDE)
    } else {
        generation(1, &[])
    };
    rig.install(1, a);
    rig.apply(&mut voices, 1);
    (voices, rig)
}

#[test]
fn decide_resolves_against_the_generation_it_plays_from() {
    let b = |has: bool| {
        if has {
            with_decide(2, B_DECIDE)
        } else {
            generation(2, &[])
        }
    };
    let a_level = f32::from(A_DECIDE) / 32_768.0;
    let b_level = f32::from(B_DECIDE) / 32_768.0;

    let (mut voices, mut rig) = with_a(true);
    rig.start(10, SystemKind::Decide);
    rig.install(11, b(false));
    rig.apply(&mut voices, 11);
    assert_eq!(voices.current(), Some(GenId(2)));
    assert_eq!(voices.retired(), Some(GenId(1)));
    assert!(!voices.tone_sounding());
    assert_eq!(level(&mut voices), a_level);

    let (mut voices, mut rig) = with_a(true);
    rig.install(10, b(false));
    rig.start(11, SystemKind::Decide);
    rig.apply(&mut voices, 11);
    assert!(voices.tone_sounding());
    assert_eq!(voices.sounding(), 0);
    assert_eq!(rig.returned(), [GenId(1)]);

    let (mut voices, mut rig) = with_a(false);
    rig.start(10, SystemKind::Decide);
    rig.install(11, b(true));
    rig.apply(&mut voices, 11);
    assert!(voices.tone_sounding());
    assert_eq!(voices.sounding(), 0);

    let (mut voices, mut rig) = with_a(false);
    rig.install(10, b(true));
    rig.start(11, SystemKind::Decide);
    rig.apply(&mut voices, 11);
    assert!(!voices.tone_sounding());
    assert_eq!(level(&mut voices), b_level);

    let (mut voices, mut rig) = with_a(true);
    rig.install(10, b(true));
    rig.start(11, SystemKind::Decide);
    rig.install(12, SystemGeneration::empty(GenId(12)));
    rig.start(13, SystemKind::Decide);
    let report = rig.apply(&mut voices, 13);
    assert_eq!(report.installed, Some(GenId(12)));
    assert_eq!(voices.current(), Some(GenId(12)));
    assert_eq!(voices.sounding(), 0, "neither A's nor B's decide");
    assert!(voices.tone_sounding());
    assert_eq!(rig.returned(), [GenId(1), GenId(2)]);

    let mut voices = SystemVoices::new(RATE);
    let mut rig = Rig::new();
    rig.install(
        1,
        generation(1, &[(SystemKind::Select, constant(1_000, 48_000))]),
    );
    rig.looped(2, SystemKind::Select, GenId(1));
    rig.install(3, with_decide(3, A_DECIDE));
    rig.apply(&mut voices, 3);
    assert_eq!(
        (voices.current(), voices.retired()),
        (Some(GenId(3)), Some(GenId(1)))
    );
    rig.install(10, b(true));
    rig.start(11, SystemKind::Decide);
    rig.install(12, SystemGeneration::empty(GenId(12)));
    rig.start(13, SystemKind::Decide);
    for kind in SystemKind::ALL {
        rig.stop(12, kind);
    }
    rig.tone = true;
    let report = rig.apply(&mut voices, 13);
    assert!(report.blocked);
    assert_eq!(report.installed, None);
    assert_eq!(voices.install_waits(), 1);
    assert_eq!(voices.current(), Some(GenId(3)));
    assert_eq!(voices.sounding(), 0, "R's loop ended");
    assert!(
        !voices.tone_sounding(),
        "the tone waits for the empty install"
    );
    assert!(voices.tone_held());
    assert_eq!(rig.installs_rx.slots(), 2);
    assert_eq!(rig.starts_rx.slots(), 2);
    rig.sweep(&mut voices);
    assert_eq!(voices.retired(), None);
    let report = rig.apply(&mut voices, 13);
    assert!(!report.blocked);
    assert_eq!(report.installed, Some(GenId(12)));
    assert!(voices.tone_sounding());
    assert!(!voices.tone_held());
    assert_eq!(voices.sounding(), 0);
    assert_eq!(voices.install_waits(), 1);
    assert_eq!(rig.returned(), [GenId(1), GenId(3), GenId(2)]);

    let (mut voices, mut rig) = with_a(true);
    rig.install(10, b(true));
    rig.start(11, SystemKind::Decide);
    let report = rig.apply(&mut voices, 9);
    assert_eq!((report.installed, report.taken), (None, 0));
    assert_eq!(voices.current(), Some(GenId(1)));
    assert_eq!(voices.sounding(), 0);
    rig.apply(&mut voices, 11);
    assert_eq!(voices.current(), Some(GenId(2)));
    assert_eq!(level(&mut voices), b_level);
    let (mut voices, mut rig) = with_a(true);
    rig.install(10, b(true));
    rig.apply(&mut voices, 10);
    rig.start(9, SystemKind::Decide);
    rig.apply(&mut voices, 10);
    assert_eq!(voices.sounding(), 1);
    assert_eq!(level(&mut voices), b_level);
}

const PART_VOLUME: f32 = 1.0 / 64.0;

fn ramp(amplitude: i16, period: i16) -> Arc<Sound> {
    let step = 2 * i32::from(amplitude) / i32::from(period);
    Arc::new(Sound::mono(
        (0..48_000)
            .map(|i| i16::try_from(i % i32::from(period) * step - i32::from(amplitude)).unwrap())
            .collect(),
    ))
}

fn reserved_kit(id: u64) -> SystemGeneration {
    generation(
        id,
        &[
            (SystemKind::FolderOpen, ramp(1_500, 3_000)),
            (SystemKind::Select, ramp(4_000, 1_000)),
            (SystemKind::Clear, ramp(3_000, 700)),
            (SystemKind::Fail, ramp(2_000, 900)),
        ],
    )
}

fn installed(g: SystemGeneration) -> (SystemVoices, Rig, u64) {
    let mut voices = SystemVoices::new(RATE);
    let mut rig = Rig::new();
    rig.install(1, g);
    rig.apply(&mut voices, 1);
    (voices, rig, 1)
}

fn fill(voices: &mut SystemVoices, rig: &mut Rig, seq: &mut u64) {
    for _ in 0..SYSTEM_VOICES {
        *seq += 1;
        rig.start(*seq, SystemKind::FolderOpen);
        rig.apply(voices, *seq);
        mix(voices, 3, PART_VOLUME);
    }
}

fn step(voices: &mut SystemVoices, rig: &mut Rig, seq: &mut u64, start: SystemStart) {
    *seq += 1;
    rig.push(SystemStart { seq: *seq, ..start });
    rig.apply(voices, *seq);
}

const fn once(kind: SystemKind) -> SystemStart {
    SystemStart {
        kind,
        looped: false,
        generation: None,
        seq: 0,
    }
}

const fn looping(kind: SystemKind, generation: u64) -> SystemStart {
    SystemStart {
        kind,
        looped: true,
        generation: Some(GenId(generation)),
        seq: 0,
    }
}

fn same(a: &[f32], b: &[f32]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(x, y)| x.to_bits() == y.to_bits())
}

fn sums(sum: &[f32], a: &[f32], b: &[f32]) -> bool {
    sum.len() == a.len()
        && a.len() == b.len()
        && sum
            .iter()
            .zip(a.iter().zip(b))
            .all(|(s, (x, y))| (s - (x + y)).abs() < 1e-6)
}

#[test]
fn a_one_shot_burst_never_refuses_a_loop() {
    let full = || {
        let (mut voices, mut rig, mut seq) = installed(reserved_kit(1));
        fill(&mut voices, &mut rig, &mut seq);
        (voices, rig, seq)
    };
    let with_select = || {
        let (mut voices, mut rig, mut seq) = full();
        step(
            &mut voices,
            &mut rig,
            &mut seq,
            looping(SystemKind::Select, 1),
        );
        (voices, rig, seq)
    };

    let (mut voices, mut rig, mut seq) = with_select();
    let (mut part, _, _) = full();
    let (mut alone, mut alone_rig, mut alone_seq) = installed(reserved_kit(1));
    step(
        &mut alone,
        &mut alone_rig,
        &mut alone_seq,
        looping(SystemKind::Select, 1),
    );
    assert_eq!(
        (
            voices.sounding(),
            voices.reserved_sounding(),
            voices.refused()
        ),
        (SYSTEM_VOICES + 1, 1, 0)
    );
    let both = mix(&mut voices, 480, PART_VOLUME);
    let part = mix(&mut part, 480, PART_VOLUME);
    let select = mix(&mut alone, 480, PART_VOLUME);
    assert!(select.iter().any(|&x| x != 0.0));
    assert!(sums(&both, &part, &select), "a voice changed");

    let (mut burst, mut burst_rig, mut burst_seq) = with_select();
    let (mut without, _, _) = with_select();
    step(
        &mut burst,
        &mut burst_rig,
        &mut burst_seq,
        once(SystemKind::FolderOpen),
    );
    assert_eq!(burst.refused(), 1);
    assert!(same(
        &mix(&mut burst, 480, PART_VOLUME),
        &mix(&mut without, 480, PART_VOLUME)
    ));

    step(
        &mut voices,
        &mut rig,
        &mut seq,
        looping(SystemKind::Clear, 1),
    );
    step(&mut voices, &mut rig, &mut seq, once(SystemKind::Fail));
    assert_eq!(
        (
            voices.sounding(),
            voices.reserved_sounding(),
            voices.refused()
        ),
        (SYSTEM_VOICES + 3, 3, 0)
    );

    let second = |again: bool| {
        let (mut voices, mut rig, mut seq) = with_select();
        mix(&mut voices, 480, PART_VOLUME);
        if again {
            step(
                &mut voices,
                &mut rig,
                &mut seq,
                looping(SystemKind::Select, 1),
            );
        }
        (voices.refused(), mix(&mut voices, 2_400, PART_VOLUME))
    };
    let (refused, again) = second(true);
    let (none, once_only) = second(false);
    assert_eq!((refused, none), (1, 0));
    assert!(same(&again, &once_only), "the sounding select changed");

    let restarted = |stop: bool| {
        let (mut voices, mut rig, seq) = with_select();
        mix(&mut voices, 480, PART_VOLUME);
        if stop {
            rig.stop(seq + 1, SystemKind::Select);
            rig.looped(seq + 2, SystemKind::Select, GenId(1));
            rig.apply(&mut voices, seq + 2);
        }
        (
            voices.refused(),
            voices.reserved_sounding(),
            mix(&mut voices, 480, PART_VOLUME),
        )
    };
    let (refused, reserved, fresh) = restarted(true);
    let (_, _, on) = restarted(false);
    assert_eq!((refused, reserved), (0, 1));
    assert!(!same(&fresh, &on), "the new select starts from its start");

    let (mut voices, mut rig, mut seq) = full();
    step(
        &mut voices,
        &mut rig,
        &mut seq,
        looping(SystemKind::Select, 2),
    );
    assert!(voices.pending().is_some());
    assert_eq!(voices.reserved_sounding(), 0);
    seq += 1;
    rig.install(seq, reserved_kit(2));
    rig.apply(&mut voices, seq);
    assert_eq!(
        (voices.current(), voices.retired()),
        (Some(GenId(2)), Some(GenId(1)))
    );
    assert!(voices.pending().is_none());
    assert_eq!(
        (voices.reserved_sounding(), voices.refused()),
        (1, 0),
        "the loop started at the install"
    );

    let (mut voices, mut rig, mut seq) = installed(reserved_kit(1));
    step(
        &mut voices,
        &mut rig,
        &mut seq,
        looping(SystemKind::Select, 1),
    );
    step(
        &mut voices,
        &mut rig,
        &mut seq,
        looping(SystemKind::Clear, 1),
    );
    step(&mut voices, &mut rig, &mut seq, once(SystemKind::Fail));
    fill(&mut voices, &mut rig, &mut seq);
    assert_eq!(
        (voices.sounding(), voices.refused()),
        (SYSTEM_VOICES + 3, 0)
    );
    step(
        &mut voices,
        &mut rig,
        &mut seq,
        once(SystemKind::FolderOpen),
    );
    assert_eq!(voices.refused(), 1);
}

const DECIDE_LEVEL: i16 = 9_830;
const DECIDE_FRAMES: usize = 9_600;

#[test]
fn decide_sounds_over_a_full_one_shot_part() {
    let kit =
        |id: u64| reserved_kit(id).with(SystemKind::Decide, constant(DECIDE_LEVEL, DECIDE_FRAMES));
    let decide = f32::from(DECIDE_LEVEL) / 32_768.0;
    let full = || {
        let (mut voices, mut rig, mut seq) = installed(kit(1));
        fill(&mut voices, &mut rig, &mut seq);
        (voices, rig, seq)
    };
    let with_decide = || {
        let (mut voices, mut rig, mut seq) = full();
        step(&mut voices, &mut rig, &mut seq, once(SystemKind::Decide));
        (voices, rig, seq)
    };

    let (mut voices, _, _) = with_decide();
    let (mut part, _, _) = full();
    assert_eq!(
        (voices.reserved_sounding(), voices.refused()),
        (1, 0),
        "the decision sound took its reserved voice"
    );
    let with = mix(&mut voices, 480, PART_VOLUME);
    let without = mix(&mut part, 480, PART_VOLUME);
    assert!(
        with.iter()
            .zip(&without)
            .all(|(a, b)| (a - b - decide * PART_VOLUME).abs() < 1e-6),
        "{} {}",
        with[0],
        without[0]
    );

    let thirty_third = |start: bool| {
        let (mut voices, mut rig, mut seq) = with_decide();
        if start {
            step(
                &mut voices,
                &mut rig,
                &mut seq,
                once(SystemKind::FolderOpen),
            );
        }
        (voices.refused(), mix(&mut voices, DECIDE_FRAMES + 480, 1.0))
    };
    let (refused, with) = thirty_third(true);
    let (none, without) = thirty_third(false);
    assert_eq!((refused, none), (1, 0));
    assert!(same(&with, &without));

    let (mut voices, mut rig, mut seq) = installed(kit(1));
    step(
        &mut voices,
        &mut rig,
        &mut seq,
        looping(SystemKind::Select, 1),
    );
    step(
        &mut voices,
        &mut rig,
        &mut seq,
        looping(SystemKind::Clear, 1),
    );
    step(
        &mut voices,
        &mut rig,
        &mut seq,
        looping(SystemKind::Fail, 1),
    );
    fill(&mut voices, &mut rig, &mut seq);
    step(&mut voices, &mut rig, &mut seq, once(SystemKind::Decide));
    assert_eq!(
        (
            voices.sounding(),
            voices.reserved_sounding(),
            voices.refused()
        ),
        (SYSTEM_VOICES + 4, 4, 0)
    );

    let second = |again: bool| {
        let (mut voices, mut rig, mut seq) = with_decide();
        mix(&mut voices, 4_800, 1.0);
        if again {
            step(&mut voices, &mut rig, &mut seq, once(SystemKind::Decide));
        }
        (voices.refused(), mix(&mut voices, DECIDE_FRAMES, 1.0))
    };
    let (refused, again) = second(true);
    let (none, once_only) = second(false);
    assert_eq!((refused, none), (1, 0));
    assert!(same(&again, &once_only), "the sounding decide changed");

    let restarted = |stop: bool| {
        let (mut voices, mut rig, seq) = with_decide();
        mix(&mut voices, 4_800, 1.0);
        if stop {
            rig.stop(seq + 1, SystemKind::Decide);
            rig.start(seq + 2, SystemKind::Decide);
            rig.apply(&mut voices, seq + 2);
        }
        (
            voices.refused(),
            voices.reserved_sounding(),
            mix(&mut voices, DECIDE_FRAMES, 1.0),
        )
    };
    let (refused, reserved, fresh) = restarted(true);
    let (_, _, on) = restarted(false);
    assert_eq!((refused, reserved), (0, 1));
    assert!(!same(&fresh, &on), "the new decide sounds from its start");

    let (mut voices, mut rig, mut seq) = installed(reserved_kit(2));
    fill(&mut voices, &mut rig, &mut seq);
    step(&mut voices, &mut rig, &mut seq, once(SystemKind::Decide));
    assert!(voices.tone_sounding());
    assert_eq!(
        (
            voices.sounding(),
            voices.reserved_sounding(),
            voices.refused()
        ),
        (SYSTEM_VOICES, 0, 0)
    );
}

const FLOOR: usize = 960;
const STEP_FRAMES: usize = 240;

fn counting(frames: usize) -> Arc<Sound> {
    Arc::new(Sound::mono(
        (1..=frames).map(|i| i16::try_from(i).unwrap()).collect(),
    ))
}

fn frame_of(out: &[f32]) -> Vec<usize> {
    out.chunks(2)
        .map(|f| usize::try_from((f[0] * 32_768.0).round() as i64).unwrap())
        .collect()
}

fn scroll_kit() -> SystemGeneration {
    generation(
        1,
        &[
            (SystemKind::Scratch, counting(2_400)),
            (SystemKind::Decide, constant(DECIDE_LEVEL, DECIDE_FRAMES)),
            (SystemKind::FolderOpen, constant(3_000, 24_000)),
        ],
    )
}

fn scroll_run(every: usize, others: &[(usize, SystemKind)]) -> (Vec<f32>, usize, u64) {
    let (mut voices, mut rig, mut seq) = installed(scroll_kit());
    let mut out = Vec::new();
    let mut most = 0;
    for k in 0..400 {
        if every != 0 && k % every == 0 {
            seq += 1;
            rig.start(seq, SystemKind::Scratch);
        }
        for &(at, kind) in others {
            if at == k {
                seq += 1;
                rig.start(seq, kind);
            }
        }
        rig.apply(&mut voices, seq);
        most = most.max(voices.sounding());
        out.extend(mix(&mut voices, STEP_FRAMES, 1.0));
    }
    (out, most, voices.refused())
}

#[test]
fn a_scroll_burst_restarts_one_voice_at_the_floor() {
    let (out, most, refused) = scroll_run(1, &[]);
    assert_eq!((most, refused), (1, 0));
    let frames = frame_of(&out);
    let want: Vec<usize> = (0..frames.len()).map(|f| f % FLOOR + 1).collect();
    assert_eq!(frames, want);

    let (out, most, refused) = scroll_run(6, &[]);
    assert_eq!((most, refused), (1, 0));
    let frames = frame_of(&out);
    let want: Vec<usize> = (0..frames.len())
        .map(|f| f % (6 * STEP_FRAMES) + 1)
        .collect();
    assert_eq!(frames, want);
}

#[test]
fn a_scroll_burst_leaves_decide_and_the_one_shots_alone() {
    let others = [(37, SystemKind::Decide), (11, SystemKind::FolderOpen)];
    let (all, _, refused) = scroll_run(1, &others);
    let (scroll, _, _) = scroll_run(1, &[]);
    let (decide, _, _) = scroll_run(0, &others[..1]);
    let (folder, _, _) = scroll_run(0, &others[1..]);
    assert_eq!(refused, 0);
    let first = |out: &[f32]| out.chunks(2).position(|f| f[0] != 0.0);
    assert_eq!(first(&decide), Some(37 * STEP_FRAMES), "decide not delayed");
    assert_eq!(first(&folder), Some(11 * STEP_FRAMES));
    let rest: Vec<f32> = decide.iter().zip(&folder).map(|(a, b)| a + b).collect();
    assert!(sums(&all, &scroll, &rest), "a kind was cut or moved");
}

#[test]
fn a_waiting_restart_keeps_its_generation_and_a_stop_drops_it() {
    let short = || generation(1, &[(SystemKind::Scratch, counting(100))]);
    let (mut voices, mut rig, _) = installed(short());
    rig.start(2, SystemKind::Scratch);
    rig.apply(&mut voices, 2);
    mix(&mut voices, STEP_FRAMES, 1.0);
    assert_eq!(voices.sounding(), 0);
    rig.start(3, SystemKind::Scratch);
    rig.apply(&mut voices, 3);
    assert!(voices.restart_waiting());
    rig.install(
        4,
        generation(2, &[(SystemKind::Scratch, constant(-5_000, 2_400))]),
    );
    rig.apply(&mut voices, 4);
    assert_eq!(
        (voices.current(), voices.retired()),
        (Some(GenId(2)), Some(GenId(1)))
    );
    assert!(rig.returned().is_empty(), "the waiting restart keeps 1");
    let frames = frame_of(&mix(&mut voices, FLOOR, 1.0));
    let restart = FLOOR - STEP_FRAMES;
    assert!(frames[..restart].iter().all(|&f| f == 0));
    assert_eq!(&frames[restart..restart + 3], &[1, 2, 3], "from 1's sound");
    mix(&mut voices, STEP_FRAMES, 1.0);
    rig.sweep(&mut voices);
    assert_eq!(rig.returned(), [GenId(1)]);

    let (mut voices, mut rig, _) = installed(short());
    rig.start(2, SystemKind::Scratch);
    rig.apply(&mut voices, 2);
    mix(&mut voices, STEP_FRAMES, 1.0);
    rig.start(3, SystemKind::Scratch);
    rig.apply(&mut voices, 3);
    assert!(voices.restart_waiting());
    rig.stop(4, SystemKind::Scratch);
    rig.apply(&mut voices, 4);
    assert!(!voices.restart_waiting());
    assert!(mix(&mut voices, 2 * FLOOR, 1.0).iter().all(|&x| x == 0.0));
}

fn previews() -> (
    rtrb::Producer<audio::PreviewStart>,
    rtrb::Consumer<audio::PreviewStart>,
) {
    rtrb::RingBuffer::new(audio::PREVIEW_STARTS)
}

fn left(buf: &[f32], frame: usize) -> f32 {
    buf[2 * frame]
}

fn bgm_looping(voices: &mut SystemVoices, rig: &mut Rig) {
    rig.install(
        1,
        generation(1, &[(SystemKind::Select, constant(16_384, 48_000))]),
    );
    rig.looped(2, SystemKind::Select, GenId(1));
    rig.apply(voices, 2);
}

#[test]
fn a_preview_fades_the_bgm_out_then_plays_once_and_the_bgm_returns() {
    use audio::PreviewState::Fading;
    let fade = usize::try_from(u64::from(RATE) * audio::PREVIEW_FADE_US / 1_000_000).unwrap();
    let mut voices = SystemVoices::new(RATE);
    let mut rig = Rig::new();
    bgm_looping(&mut voices, &mut rig);
    let bgm = left(&mix(&mut voices, 4, 1.0), 0);
    assert!((bgm - 0.5).abs() < 1e-4, "{bgm}");
    let (mut tx, mut rx) = previews();
    let preview = constant(8_192, 2_400);
    tx.push(audio::PreviewStart {
        sound: Arc::clone(&preview),
        seq: 3,
    })
    .unwrap();
    voices.apply_previews(0, rx.slots(), &mut rx);
    assert_eq!(voices.preview_state(), Some(Fading(3)));
    let faded = mix(&mut voices, fade, 1.0);
    assert!((left(&faded, 0) - 0.5).abs() < 1e-4);
    assert!((left(&faded, fade / 2) - 0.25).abs() < 1e-3);
    assert!(left(&faded, fade - 1) < 1e-3);
    for w in (0..fade).collect::<Vec<_>>().windows(2) {
        assert!(left(&faded, w[1]) <= left(&faded, w[0]) + 1e-6, "{w:?}");
    }
    assert_eq!(voices.preview_state(), Some(Fading(3)));
    assert_eq!(voices.previews_played(), 0);
    let played = mix(&mut voices, 2_400 + 100, 1.0);
    assert_eq!(voices.previews_played(), 1);
    assert!((left(&played, 0) - 0.25).abs() < 1e-4, "the preview alone");
    assert!((left(&played, 2_399) - 0.25).abs() < 1e-4);
    assert!((left(&played, 2_400) - 0.5).abs() < 1e-4, "the BGM at once");
    assert_eq!(voices.preview_state(), None);
    assert_eq!(Arc::strong_count(&preview), 1, "released");
}

#[test]
fn a_stop_ends_a_preview_at_once_and_a_stale_start_never_plays() {
    let fade = usize::try_from(u64::from(RATE) * audio::PREVIEW_FADE_US / 1_000_000).unwrap();
    let mut voices = SystemVoices::new(RATE);
    let mut rig = Rig::new();
    bgm_looping(&mut voices, &mut rig);
    let (mut tx, mut rx) = previews();
    let preview = constant(8_192, 48_000);
    tx.push(audio::PreviewStart {
        sound: Arc::clone(&preview),
        seq: 5,
    })
    .unwrap();
    voices.apply_previews(0, rx.slots(), &mut rx);
    let playing = mix(&mut voices, fade + 10, 1.0);
    assert!((left(&playing, fade + 5) - 0.25).abs() < 1e-4);
    assert_eq!(
        voices.preview_state(),
        Some(audio::PreviewState::Playing(5))
    );
    voices.apply_previews(6, rx.slots(), &mut rx);
    assert_eq!(voices.preview_state(), None);
    assert!((left(&mix(&mut voices, 4, 1.0), 0) - 0.5).abs() < 1e-4);
    tx.push(audio::PreviewStart {
        sound: Arc::clone(&preview),
        seq: 4,
    })
    .unwrap();
    voices.apply_previews(6, rx.slots(), &mut rx);
    assert_eq!(voices.preview_state(), None);
    let after = mix(&mut voices, fade + 10, 1.0);
    assert!((left(&after, fade + 5) - 0.5).abs() < 1e-4);
    assert_eq!(voices.previews_played(), 1);
    tx.push(audio::PreviewStart {
        sound: Arc::clone(&preview),
        seq: 7,
    })
    .unwrap();
    voices.apply_previews(6, rx.slots(), &mut rx);
    voices.fail();
    assert_eq!(voices.preview_state(), None);
    assert_eq!(Arc::strong_count(&preview), 1);
}
