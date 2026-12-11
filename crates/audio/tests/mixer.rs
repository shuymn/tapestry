mod common;

use audio::{BankLimits, Channel, Mixer, Sound, SoundBank, load_bank};
use bms_model::SoundId;
use common::{chart_of, put, tmp, wav};

const RATE: u32 = 48_000;

const H: f32 = 0.5;

fn left(out: &[f32]) -> Vec<f32> {
    out.iter().step_by(2).copied().collect()
}

fn render(m: &mut Mixer, bank: &SoundBank, frames: usize) -> Vec<f32> {
    let mut out = vec![0.0; frames * 2];
    m.render(bank, &mut out);
    out
}

fn split_bank() -> SoundBank {
    let stereo = (0..200i16).flat_map(|i| [5 * i + 3, -9 * i - 4]).collect();
    let loud = || Sound::mono(vec![30_000; 2_000]);
    SoundBank::from_sounds(
        RATE,
        vec![
            Sound::mono((1..=300).map(|i| i * 7).collect()),
            Sound::stereo(stereo),
            Sound::mono(vec![1_000, -2_000, 3_000]),
            loud(),
            loud(),
        ],
    )
}

const SPLIT_TRIGGERS: [(u16, u64); 9] = [
    (0, 1_000),
    (1, 1_037),
    (2, 2_399),
    (3, 0),
    (4, 500),
    (0, 4_321),
    (0, 1_100),
    (1, 1_200),
    (2, 2_399),
];

fn render_split(block: usize, ahead: Option<u64>, total: usize) -> (Vec<f32>, u64, u64) {
    let bank = split_bank();
    let mut m = Mixer::new(8, RATE);
    let mut pending: Vec<(u16, u64)> = SPLIT_TRIGGERS.to_vec();
    let mut out = vec![0.0f32; total * 2];
    let mut pos = 0;
    while pos < total {
        let n = block.min(total - pos);
        let end = (pos + n) as u64;
        pending.retain(|&(s, at)| {
            if ahead.is_some_and(|a| at >= end + a) {
                return true;
            }
            assert_eq!(m.trigger(&bank, SoundId(s), at, Channel::Key), Some(at));
            false
        });
        m.render(&bank, &mut out[pos * 2..(pos + n) * 2]);
        pos += n;
    }
    (out, m.saturated(), m.cuts())
}

#[test]
fn sound_starts_at_exact_sample_for_any_block_split() {
    let (reference, saturated, cuts) = render_split(1, None, 6_000);
    assert_eq!((saturated, cuts), (3_000, 3));
    assert!(reference.iter().all(|x| x.abs() <= 1.0));
    for block in [2, 7, 64, 441, 480, 1_024, 6_000] {
        for ahead in [None, Some(0), Some(1), Some(150)] {
            let (out, _, cuts) = render_split(block, ahead, 6_000);
            assert!(out == reference, "block {block}, ahead {ahead:?}");
            assert_eq!(cuts, 3, "block {block}, ahead {ahead:?}");
        }
    }

    let bank = split_bank();
    let solo = |s: u16, at: u64, frames: usize| {
        let mut m = Mixer::new(8, RATE);
        m.trigger(&bank, SoundId(s), at, Channel::Key).unwrap();
        let mut out = Vec::new();
        while out.len() < frames * 2 {
            out.extend(render(&mut m, &bank, 480));
        }
        (out, m.sounding())
    };
    let (out, _) = solo(0, 1_000, 1_440);
    assert!(out[..2 * 1_000].iter().all(|&x| x == 0.0));
    assert_eq!(
        (out[2 * 1_000], out[2 * 1_000 + 1]),
        (7.0 / 65_536.0, 7.0 / 65_536.0)
    );
    assert_eq!(out[2 * 1_299], 2_100.0 / 65_536.0);
    assert_eq!(out[2 * 1_300], 0.0);
    let (out, _) = solo(1, 1_037, 1_440);
    assert_eq!(out[2 * 1_036..2 * 1_037], [0.0, 0.0]);
    assert_eq!(out[2 * 1_037..2 * 1_038], [3.0 / 65_536.0, -4.0 / 65_536.0]);
    assert_eq!(
        out[2 * 1_236..2 * 1_237],
        [998.0 / 65_536.0, -1_795.0 / 65_536.0]
    );
    let (out, sounding) = solo(2, 2_399, 2_880);
    assert_eq!(
        left(&out)[2_398..2_403],
        [
            0.0,
            1_000.0 / 65_536.0,
            -2_000.0 / 65_536.0,
            3_000.0 / 65_536.0,
            0.0
        ]
    );
    assert_eq!(sounding, 0);
}

fn steal_bank(rate: u32) -> SoundBank {
    SoundBank::from_sounds(
        rate,
        vec![
            Sound::mono(vec![16_384; 100]),
            Sound::mono(vec![8_192; 100]),
            Sound::mono(vec![4_096; 100]),
        ],
    )
}

fn assert_close(got: &[f32], want: &[f32]) {
    assert_eq!(got.len(), want.len());
    for (i, (g, w)) in got.iter().zip(want).enumerate() {
        assert!((g - H * w).abs() < 1e-6, "frame {i}: {g} vs {}", H * w);
    }
}

const F1: f32 = 0.853_553_4;
const F3: f32 = 0.146_446_6;

#[test]
fn oldest_voice_is_stolen_with_fade() {
    let bank = steal_bank(2_000);
    let mut m = Mixer::new(2, 2_000);
    assert_eq!(m.trigger(&bank, SoundId(0), 10, Channel::Key), Some(10));
    assert_eq!(m.trigger(&bank, SoundId(1), 5, Channel::Key), Some(5));
    assert_eq!(m.trigger(&bank, SoundId(2), 20, Channel::Key), Some(20));
    let out = left(&render(&mut m, &bank, 40));
    assert_eq!((m.steals(), m.hard_cuts()), (1, 0));
    let mut want = vec![0.0; 40];
    want[5..10].fill(0.25);
    want[10..20].fill(0.75);
    want[20] = 0.5 + 0.25 * F1 + 0.125;
    want[21] = 0.5 + 0.25 * 0.5 + 0.125;
    want[22] = 0.5 + 0.25 * F3 + 0.125;
    want[23..40].fill(0.625);
    assert_close(&out, &want);

    let mut m = Mixer::new(2, 2_000);
    m.trigger(&bank, SoundId(0), 0, Channel::Key).unwrap();
    m.trigger(&bank, SoundId(1), 0, Channel::Key).unwrap();
    m.trigger(&bank, SoundId(2), 1, Channel::Key).unwrap();
    let out = left(&render(&mut m, &bank, 3));
    assert_close(&out, &[0.75, 0.5 * F1 + 0.375, 0.5 * 0.5 + 0.375]);
}

#[test]
fn exhausted_release_slots_cut_the_most_faded() {
    let bank = steal_bank(2_000);
    let mut m = Mixer::new(1, 2_000);
    m.trigger(&bank, SoundId(0), 0, Channel::Key).unwrap();
    m.trigger(&bank, SoundId(1), 1, Channel::Key).unwrap();
    m.trigger(&bank, SoundId(2), 2, Channel::Key).unwrap();
    let out = left(&render(&mut m, &bank, 8));
    assert_eq!((m.steals(), m.hard_cuts()), (2, 1));
    assert_close(
        &out,
        &[
            0.5,
            0.5 * F1 + 0.25,
            0.25 * F1 + 0.125,
            0.25 * 0.5 + 0.125,
            0.25 * F3 + 0.125,
            0.125,
            0.125,
            0.125,
        ],
    );
}

#[test]
fn a_retrigger_stops_the_earlier_instance_at_the_new_start() {
    let bank = SoundBank::from_sounds(RATE, vec![Sound::mono((1..=300).map(|i| i * 7).collect())]);
    let mut m = Mixer::new(4, RATE);
    m.trigger(&bank, SoundId(0), 10, Channel::Key).unwrap();
    m.trigger(&bank, SoundId(0), 110, Channel::Key).unwrap();
    let mut out = left(&render(&mut m, &bank, 200));
    assert_eq!(m.sounding(), 1);
    out.extend(left(&render(&mut m, &bank, 300)));
    let mut want = vec![0.0f32; 500];
    for (f, w) in want.iter_mut().enumerate() {
        let k = match f {
            10..110 => f - 9,
            110..410 => f - 109,
            _ => continue,
        };
        *w = (k * 7) as f32 / 65_536.0;
    }
    assert_eq!(out, want);
    assert_eq!((m.cuts(), m.steals(), m.hard_cuts()), (1, 0, 0));
    assert_eq!(m.sounding(), 0);
}

#[test]
fn starts_of_one_id_at_the_same_frame_sound_once() {
    let bank = steal_bank(2_000);
    let mut m = Mixer::new(4, 2_000);
    for _ in 0..3 {
        m.trigger(&bank, SoundId(1), 5, Channel::Key).unwrap();
    }
    let out = left(&render(&mut m, &bank, 50));
    assert_eq!(m.sounding(), 1);
    let mut want = vec![0.0; 50];
    want[5..].fill(0.25 * H);
    assert_eq!(out, want);
    assert_eq!((m.cuts(), m.steals()), (2, 0));
}

#[test]
fn ids_sharing_one_stored_sound_still_overlap() {
    let dir = tmp();
    let samples = vec![8_192i16; 100];
    let a = put(dir.path(), "a.wav", &wav(8_000, 1, &samples));
    let b = put(dir.path(), "b.wav", &wav(8_000, 1, &samples));
    let bank = load_bank(
        &chart_of(&[Some(a), Some(b)]),
        8_000,
        &BankLimits::default(),
    )
    .unwrap();
    assert_eq!(bank.stored_count(), 1);
    assert_eq!(bank.slot(SoundId(0)), bank.slot(SoundId(1)));
    let mut m = Mixer::new(4, 8_000);
    m.trigger(&bank, SoundId(0), 0, Channel::Key).unwrap();
    m.trigger(&bank, SoundId(1), 0, Channel::Key).unwrap();
    m.trigger(&bank, SoundId(1), 50, Channel::Key).unwrap();
    let out = left(&render(&mut m, &bank, 160));
    let mut want = vec![0.0; 160];
    want[..100].fill(0.5 * H);
    want[100..150].fill(0.25 * H);
    assert_eq!(out, want);
    assert_eq!((m.cuts(), m.steals()), (1, 0));
}

#[test]
fn over_the_cap_a_victim_that_has_not_sounded_is_dropped() {
    let bank = steal_bank(2_000);
    let mut m = Mixer::new(2, 2_000);
    for s in [0, 1, 2, 0] {
        m.trigger(&bank, SoundId(s), 0, Channel::Key).unwrap();
    }
    let out = left(&render(&mut m, &bank, 10));
    assert_eq!(m.sounding(), 2);
    assert_eq!(out, [0.625 * H; 10]);
    assert_eq!((m.steals(), m.cuts(), m.hard_cuts()), (2, 0, 0));
}

#[test]
fn a_retrigger_stops_its_fading_release() {
    let bank = steal_bank(2_000);
    let mut m = Mixer::new(2, 2_000);
    for (s, at) in [(0, 0), (1, 0), (2, 10), (0, 11)] {
        m.trigger(&bank, SoundId(s), at, Channel::Key).unwrap();
    }
    let out = left(&render(&mut m, &bank, 40));
    let mut want = vec![0.0; 40];
    want[..10].fill(0.75);
    want[10] = 0.5 * F1 + 0.25 + 0.125;
    want[11] = 0.5 + 0.25 * F1 + 0.125;
    want[12] = 0.5 + 0.25 * 0.5 + 0.125;
    want[13] = 0.5 + 0.25 * F3 + 0.125;
    want[14..].fill(0.625);
    assert_close(&out, &want);
    assert_eq!((m.steals(), m.cuts(), m.hard_cuts()), (2, 1, 0));
}

#[test]
fn retriggers_of_one_id_never_steal() {
    let bank = SoundBank::from_sounds(RATE, vec![Sound::mono(vec![8_192; 1_000])]);
    let mut m = Mixer::new(256, RATE);
    for at in 0..300 {
        m.trigger(&bank, SoundId(0), at, Channel::Key).unwrap();
    }
    let out = left(&render(&mut m, &bank, 1_400));
    assert_eq!((m.steals(), m.cuts(), m.hard_cuts()), (0, 299, 0));
    let mut want = vec![0.0; 1_400];
    want[..1_299].fill(0.25 * H);
    assert_eq!(out, want);
}

#[test]
fn starts_scheduled_ahead_apply_in_time_order() {
    let bank = SoundBank::from_sounds(
        2_000,
        vec![
            Sound::mono(vec![16_384]),
            Sound::mono(vec![8_192]),
            Sound::mono(vec![4_096]),
        ],
    );
    let starts = [(0u16, 0u64), (1, 100), (2, 200)];
    let run = |block: usize, ahead: bool| {
        let mut m = Mixer::new(1, 2_000);
        let mut out = Vec::new();
        let mut next = 0;
        while out.len() < 2 * 480 {
            let from = m.mixed_to();
            while next < starts.len() && (ahead || starts[next].1 < from + block as u64) {
                let (s, at) = starts[next];
                assert_eq!(m.trigger(&bank, SoundId(s), at, Channel::Key), Some(at));
                next += 1;
            }
            out.extend(render(&mut m, &bank, block));
        }
        assert_eq!((m.steals(), m.hard_cuts()), (0, 0));
        left(&out)[..480].to_vec()
    };
    let mut want = vec![0.0; 480];
    want[0] = 0.5 * H;
    want[100] = 0.25 * H;
    want[200] = 0.125 * H;
    for block in [1, 7, 100, 150, 480] {
        for ahead in [true, false] {
            assert_eq!(run(block, ahead), want, "block {block}, ahead {ahead}");
        }
    }
}

#[test]
fn late_command_never_cuts_the_head() {
    let data: Vec<i16> = (1..=300).map(|i| i * 11).collect();
    let bank = SoundBank::from_sounds(RATE, vec![Sound::mono(data.clone())]);
    for (target, start) in [(100, 480), (479, 480), (480, 480), (481, 481)] {
        let mut m = Mixer::new(4, RATE);
        render(&mut m, &bank, 480);
        assert_eq!(
            m.trigger(&bank, SoundId(0), target, Channel::Key),
            Some(start),
            "target {target}"
        );
        let out = left(&render(&mut m, &bank, 480));
        let at = (start - 480) as usize;
        assert!(out[..at].iter().all(|&x| x == 0.0));
        assert_eq!(out[at], 11.0 / 65_536.0, "target {target}");
        assert_eq!(out[at + 299], 3_300.0 / 65_536.0, "target {target}");
        assert_eq!(out[at + 300], 0.0);
    }
}

#[test]
fn volume_scales_before_the_soft_clipper() {
    let bank = SoundBank::from_sounds(RATE, vec![Sound::mono(vec![16_384; 4])]);
    let mut m = Mixer::new(1, RATE);
    m.set_volume(Channel::Key, 0.5).unwrap();
    m.trigger(&bank, SoundId(0), 0, Channel::Key).unwrap();
    assert_eq!(left(&render(&mut m, &bank, 4)), [0.125; 4]);
}

#[test]
fn channels_scale_their_own_voices() {
    let bank = SoundBank::from_sounds(
        RATE,
        vec![Sound::mono(vec![24_576; 64]), Sound::mono(vec![24_576; 64])],
    );
    let sample = |key: f32, background: f32| {
        let mut m = Mixer::new(4, RATE);
        m.set_gain(1.0).unwrap();
        m.set_volume(Channel::Key, key).unwrap();
        m.set_volume(Channel::Background, background).unwrap();
        m.set_volume(Channel::System, 0.45).unwrap();
        m.trigger(&bank, SoundId(0), 0, Channel::Key).unwrap();
        m.trigger(&bank, SoundId(1), 0, Channel::Background)
            .unwrap();
        render(&mut m, &bank, 4)[0]
    };
    let close = |a: f32, b: f32| (a - b).abs() <= f32::EPSILON * b.abs().max(f32::MIN_POSITIVE);
    let both = sample(0.2, 0.999);
    let expected = audio::soft_clip(0.75 * 0.2 + 0.75 * 0.999);
    assert!(close(both, expected), "{both} {expected}");
    assert!(both > 0.8, "the sum passes the knee: {both}");
    assert_eq!(sample(0.0, 0.999), 0.75 * 0.999);
    assert_eq!(sample(0.2, 0.0), 0.75 * 0.2);
    assert_eq!(sample(0.0, 0.0), 0.0);

    let mut m = Mixer::new(4, RATE);
    m.set_gain(1.0).unwrap();
    m.trigger(&bank, SoundId(0), 0, Channel::Key).unwrap();
    m.trigger(&bank, SoundId(1), 0, Channel::Background)
        .unwrap();
    assert_eq!(left(&render(&mut m, &bank, 2)), [audio::soft_clip(1.5); 2]);
    m.set_volume(Channel::Key, 0.0).unwrap();
    assert_eq!(left(&render(&mut m, &bank, 2)), [0.75; 2]);
}

#[test]
fn background_level_is_unchanged_by_a_loud_key_sound() {
    let bgm = (0..400).flat_map(|_| [16_384i16, 12_288]).collect();
    let key = || Sound::mono(vec![29_491; 50]);
    let bank = SoundBank::from_sounds(2_000, vec![Sound::stereo(bgm), key(), key()]);
    let mut m = Mixer::new(3, 2_000);
    for (s, at) in [(0, 0), (1, 100), (1, 250), (2, 250)] {
        m.trigger(&bank, SoundId(s), at, Channel::Key).unwrap();
    }
    let out = render(&mut m, &bank, 400);
    let key = 29_491.0 / 32_768.0;
    let (mut single, mut double) = (0, 0);
    for (i, f) in out.chunks(2).enumerate() {
        if (250..300).contains(&i) {
            double += 1;
            assert!(f[0] > f[1] && f[1] > 0.8 && f[0] <= 1.0, "frame {i}: {f:?}");
            continue;
        }
        let (l, r) = if (100..150).contains(&i) {
            single += 1;
            ((0.5 + key) * H, (0.375 + key) * H)
        } else {
            (0.5 * H, 0.375 * H)
        };
        assert!(
            (f[0] - l).abs() < 1e-6 && (f[1] - r).abs() < 1e-6,
            "frame {i}: {f:?} vs ({l}, {r})"
        );
    }
    assert_eq!((single, double), (50, 50));
    assert_eq!(m.saturated(), 100);
}

#[test]
fn a_saturated_channel_leaves_the_other_unchanged() {
    let sound = || Sound::stereo((0..100).flat_map(|_| [30_000i16, 1_000]).collect());
    let bank = SoundBank::from_sounds(2_000, vec![sound(), sound()]);
    let mut m = Mixer::new(2, 2_000);
    m.trigger(&bank, SoundId(0), 0, Channel::Key).unwrap();
    m.trigger(&bank, SoundId(1), 0, Channel::Key).unwrap();
    let out = render(&mut m, &bank, 100);
    let mut frames = 0;
    for f in out.chunks(2) {
        assert!(f[0] > 0.8 && f[0] < 60_000.0 / 65_536.0, "{f:?}");
        assert_eq!(f[1], 2_000.0 / 65_536.0);
        frames += 1;
    }
    assert_eq!(frames, 100);
    assert_eq!(m.saturated(), 100);
}

#[test]
fn render_is_mix_raw_then_gain_and_clipper() {
    let bank = split_bank();
    let mixer = |key: f32, background: f32, gain: f32| {
        let mut m = Mixer::new(8, RATE);
        m.set_volume(Channel::Key, key).unwrap();
        m.set_volume(Channel::Background, background).unwrap();
        m.set_gain(gain).unwrap();
        for (s, at) in SPLIT_TRIGGERS {
            let channel = if s % 2 == 0 {
                Channel::Key
            } else {
                Channel::Background
            };
            m.trigger(&bank, SoundId(s), at, channel).unwrap();
        }
        m.ring_out(3_000, 5_000);
        m
    };
    let raw_of = |mut m: Mixer| {
        let mut raw = Vec::new();
        for _ in 0..13 {
            let mut block = vec![0.0; 480 * 2];
            m.mix_raw(&bank, &mut block);
            raw.extend(block);
        }
        (raw, m.saturated())
    };
    let (unity_raw, _) = raw_of(mixer(1.0, 1.0, H));
    let (scaled_raw, saturated) = raw_of(mixer(0.2, 0.999, audio::MAX_GAIN));
    assert_eq!(saturated, 0);
    assert!(
        unity_raw
            .iter()
            .zip(&scaled_raw)
            .all(|(a, b)| a.to_bits() == b.to_bits()),
        "the volumes moved the raw sum"
    );
    for (volume, gain) in [
        (1.0f32, H),
        (1.0, 1.3),
        (1.0, audio::MAX_GAIN),
        (0.5, audio::MAX_GAIN),
        (2.0, 1.3),
    ] {
        let mut m = mixer(volume, volume, gain);
        let (raw, raw_saturated) = raw_of(m.clone());
        let mut out = Vec::new();
        for _ in 0..13 {
            out.extend(render(&mut m, &bank, 480));
        }
        assert_eq!(raw_saturated, 0);
        assert!(m.saturated() > 0, "{volume} {gain}");
        assert!(raw.iter().any(|x| x.abs() > 1.0));
        let expected: Vec<f32> = raw
            .chunks(2)
            .enumerate()
            .flat_map(|(f, frame)| {
                let f = f as i64;
                let e = if f < 3_000 {
                    1.0
                } else if f >= 5_000 {
                    0.0
                } else {
                    ((5_000 - f) as f64 / 2_000.0) as f32
                };
                frame
                    .iter()
                    .map(move |&x| audio::soft_clip((x * volume) * gain) * e)
            })
            .collect();
        assert_eq!(out.len(), expected.len());
        for (i, (a, b)) in out.iter().zip(&expected).enumerate() {
            assert_eq!(a.to_bits(), b.to_bits(), "sample {i} at {volume} {gain}");
        }
    }
}
