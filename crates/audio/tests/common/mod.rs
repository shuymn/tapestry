#![allow(dead_code)]

use std::path::{Path, PathBuf};

use bms_model::{Chart, ChartBuilder, SoundId, TimeUs};

pub fn tmp() -> tempfile::TempDir {
    let root = Path::new(env!("CARGO_TARGET_TMPDIR"));
    std::fs::create_dir_all(root).unwrap();
    tempfile::Builder::new()
        .prefix("audio-")
        .tempdir_in(root)
        .unwrap()
}

fn header(rate: u32, channels: u16, data_len: u32, riff_len: u32) -> Vec<u8> {
    let block = channels.wrapping_mul(2);
    let mut b = Vec::with_capacity(44);
    b.extend_from_slice(b"RIFF");
    b.extend_from_slice(&riff_len.to_le_bytes());
    b.extend_from_slice(b"WAVE");
    b.extend_from_slice(b"fmt ");
    b.extend_from_slice(&16u32.to_le_bytes());
    b.extend_from_slice(&1u16.to_le_bytes());
    b.extend_from_slice(&channels.to_le_bytes());
    b.extend_from_slice(&rate.to_le_bytes());
    b.extend_from_slice(&rate.wrapping_mul(u32::from(block)).to_le_bytes());
    b.extend_from_slice(&block.to_le_bytes());
    b.extend_from_slice(&16u16.to_le_bytes());
    b.extend_from_slice(b"data");
    b.extend_from_slice(&data_len.to_le_bytes());
    b
}

fn append(mut b: Vec<u8>, samples: &[i16]) -> Vec<u8> {
    for s in samples {
        b.extend_from_slice(&s.to_le_bytes());
    }
    b
}

pub fn wav(rate: u32, channels: u16, samples: &[i16]) -> Vec<u8> {
    let data_len = (samples.len() * 2) as u32;
    append(header(rate, channels, data_len, 36 + data_len), samples)
}

pub fn wav_declaring(rate: u32, channels: u16, declared_frames: u64, samples: &[i16]) -> Vec<u8> {
    let data_len = u32::try_from(declared_frames * u64::from(channels) * 2).unwrap();
    append(header(rate, channels, data_len, 36 + data_len), samples)
}

pub fn wav_padded(rate: u32, channels: u16, samples: &[i16], pad: u32) -> Vec<u8> {
    let plain = wav(rate, channels, samples);
    let mut b = Vec::with_capacity(plain.len() + 8 + pad as usize);
    b.extend_from_slice(b"RIFF");
    let riff_len = u32::from_le_bytes(plain[4..8].try_into().unwrap()) + 8 + pad;
    b.extend_from_slice(&riff_len.to_le_bytes());
    b.extend_from_slice(b"WAVE");
    b.extend_from_slice(b"JUNK");
    b.extend_from_slice(&pad.to_le_bytes());
    b.resize(b.len() + pad as usize, 0);
    b.extend_from_slice(&plain[12..]);
    b
}

pub fn wav_streaming(rate: u32, channels: u16, samples: &[i16]) -> Vec<u8> {
    append(header(rate, channels, u32::MAX, u32::MAX), samples)
}

pub fn put(dir: &Path, name: &str, bytes: &[u8]) -> PathBuf {
    let path = dir.join(name);
    std::fs::write(&path, bytes).unwrap();
    path
}

pub fn chart_of(paths: &[Option<PathBuf>]) -> Chart {
    let mut b = ChartBuilder::new(120_000);
    for (i, _) in paths.iter().enumerate() {
        b = b
            .sound(&format!("s{i}.wav"))
            .bgm(TimeUs(i as i64 * 1_000), SoundId(i as u16));
    }
    let mut chart = b.build().unwrap();
    for (s, p) in chart.sounds.iter_mut().zip(paths) {
        s.path.clone_from(p);
    }
    chart
}

pub fn ramp(n: usize, first: i16, step: i16) -> Vec<i16> {
    (0..n)
        .map(|i| first.wrapping_add(step.wrapping_mul(i as i16)))
        .collect()
}
