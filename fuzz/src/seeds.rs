//! Seed inputs, generated from the public types each time the fuzzer runs
//! (`examples/write_seeds.rs`), so they follow format changes and no seed
//! bytes are committed. The `bms_load` seeds are the self-made charts in
//! `crates/bms-parser/tests/charts/`, which the runner passes as they are.

use bms_model::{ChartIdentity, Lane, TimeUs};
use eval::{
    AxisBinding, AxisMode, Binding, ControlId, InputKind, InputStart, PhysicalInputEvent,
    ScratchSettings, SourceId, SourceProfile,
};
use input::raw;
use replay::{
    Arrival, BuildProvenance, CancelReason, CancelledOpening, ChartRecord, DecodeLimits,
    DeviceKind, DeviceRecord, EndStatus, FORMAT_VERSION, Incomplete, InitialGauge, MAGIC,
    PlayRecord, PlayType, Practice, PresetRecord, ReadyHistory, ReceiveMethod, SourceRecord,
    Status, TransformRecord, Versions, WakePolicy,
};

/// A named seed.
pub type Seed = (&'static str, Vec<u8>);

/// The seeds of each generated target, by target name.
#[must_use]
pub fn all() -> Vec<(&'static str, Vec<Seed>)> {
    vec![
        ("replay_file", replay_files()),
        ("replay_body", replay_bodies()),
        ("raw_input", raw_inputs()),
        ("preset_canonical", preset_canonicals()),
        ("skin_json", skin_jsons()),
        ("skin_lua", skin_luas()),
        ("skin_fnt", skin_fnts()),
        ("skin_png", skin_pngs()),
        ("skin_cim", skin_cims()),
        ("present", presents()),
        ("bga_images", bga_images()),
        ("ring_bytes", rings()),
    ]
}

/// A slot header's words, as the frame ring orders them.
const RING_STATE: usize = 0;
const RING_SEQ: usize = 1;
const RING_RUN: usize = 2;
const RING_STAMP: usize = 3;
const RING_INDEX: usize = 4;
const RING_BYTES: usize = 5;
const RING_DURATION: usize = 6;
const RING_CHROMA: usize = 7;
/// How long the seeds' frames last, in µs.
pub const RING_FRAME_US: i64 = 33_333;

/// A frame ring of `size` ([`crate::RING_SIZES`], with
/// [`crate::RING_SECOND_RUN`] in its run started) as the game sets it up,
/// with `frames` published, each (sequence, run, stamp) lasting
/// [`RING_FRAME_US`], then each of
/// `words` (slot, slot header word, value) written over it: the input
/// [`crate::ring_bytes`] reads at `due`.
fn ring_seed(
    size: u8,
    due: i64,
    frames: &[(u64, u64, i64)],
    words: &[(usize, usize, u64)],
) -> Vec<u8> {
    use skin_model::media::{ChromaLocation, Geometry, Reader, SLOT_HEADER_WORDS, Stamp, Writer};
    use std::sync::atomic::{AtomicU64, Ordering};
    let [w, h] = crate::RING_SIZES[usize::from(size % 4)];
    let g = Geometry::new(w, h).expect("a ring's size");
    let mem: Vec<AtomicU64> = (0..g.words()).map(|_| AtomicU64::new(0)).collect();
    let mut reader = Reader::new(&*mem, g, crate::RING_WINDOW).expect("a ring");
    if size & crate::RING_SECOND_RUN != 0 {
        reader.start_run(crate::RING_WINDOW);
    }
    let writer = Writer::attach(&*mem).expect("the game's ring");
    for &(seq, run, stamp) in frames {
        let frame: Vec<u8> = (0..g.frame_bytes())
            .map(|i| (seq as usize * 31 + i) as u8)
            .collect();
        let slot = writer.claim(&*mem).expect("a free slot");
        writer
            .publish(
                &*mem,
                slot,
                &frame,
                seq,
                run,
                Stamp {
                    at: stamp,
                    duration: RING_FRAME_US,
                },
                ChromaLocation::Left,
            )
            .expect("a frame of the ring's size");
    }
    for &(slot, i, v) in words {
        mem[g.frame_start(slot) - SLOT_HEADER_WORDS + i].store(v, Ordering::Relaxed);
    }
    let mut out = vec![size];
    out.extend(due.to_le_bytes());
    for w in &mem {
        out.extend(w.load(Ordering::Relaxed).to_le_bytes());
    }
    out
}

/// `ring_bytes` seeds ([`crate::ring_bytes`]): rings of each size whose
/// frames are due, not due yet, filling every slot, of an earlier run, or
/// above the watermark; and one for each check a slot can fail, a
/// duration of 0, past the longest frame, and one whose end overflows
/// among them.
#[must_use]
pub fn rings() -> Vec<Seed> {
    let two = [(1, 1, 1_000), (2, 1, 1_000_000)];
    vec![
        ("empty", ring_seed(0, 0, &[], &[])),
        ("due", ring_seed(1, 1_000, &two, &[])),
        ("not_due", ring_seed(2, 999, &[(1, 1, 1_000)], &[])),
        (
            "full",
            ring_seed(
                3,
                30_000,
                &[
                    (1, 1, 10_000),
                    (2, 1, 20_000),
                    (3, 1, 30_000),
                    (4, 1, 40_000),
                ],
                &[],
            ),
        ),
        (
            "earlier_run",
            ring_seed(
                3 | crate::RING_SECOND_RUN,
                5_000,
                &[(1, 1, 1_000), (2, 2, 2_000)],
                &[],
            ),
        ),
        (
            "above_watermark",
            ring_seed(3, 1_000, &two, &[(1, RING_SEQ, 3)]),
        ),
        ("run_zero", ring_seed(3, 1_000, &two, &[(1, RING_RUN, 0)])),
        ("state", ring_seed(3, 1_000, &two, &[(2, RING_STATE, 3)])),
        ("index", ring_seed(3, 1_000, &two, &[(1, RING_INDEX, 0)])),
        ("size", ring_seed(3, 1_000, &two, &[(0, RING_BYTES, 8)])),
        ("run", ring_seed(3, 1_000, &two, &[(1, RING_RUN, 2)])),
        ("shared_seq", ring_seed(3, 1_000, &two, &[(1, RING_SEQ, 1)])),
        (
            "stamp_order",
            ring_seed(3, 1_000, &two, &[(1, RING_STAMP, 1_000)]),
        ),
        (
            "stamp_outside",
            ring_seed(3, 1_000, &two, &[(1, RING_STAMP, 1 << 21)]),
        ),
        (
            "chroma_unknown",
            ring_seed(1, 1_500, &[(1, 1, 1_000)], &[(0, RING_CHROMA, u64::MAX)]),
        ),
        (
            "chroma_unspecified",
            ring_seed(1, 1_500, &[(1, 1, 1_000)], &[(0, RING_CHROMA, 0)]),
        ),
        (
            "duration_zero",
            ring_seed(3, 1_000, &two, &[(1, RING_DURATION, 0)]),
        ),
        (
            "duration_long",
            ring_seed(3, 1_000, &two, &[(0, RING_DURATION, 3_600_000_001)]),
        ),
        (
            "duration_end",
            ring_seed(
                3,
                1_000,
                &two,
                &[
                    (1, RING_STAMP, (i64::MAX - 1).cast_unsigned()),
                    (1, RING_DURATION, 2),
                ],
            ),
        ),
    ]
}

/// A `w`x`h` RGBA PNG of `rgba`.
fn bga_png([w, h]: [u32; 2], rgba: [u8; 4]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut e = png::Encoder::new(&mut out, w, h);
    e.set_color(png::ColorType::Rgba);
    e.set_depth(png::BitDepth::Eight);
    let texels: Vec<u8> = (0..w * h).flat_map(|_| rgba).collect();
    e.write_header()
        .expect("a seed's header")
        .write_image_data(&texels)
        .expect("a seed's image");
    out
}

/// A 4x2 BMP of `bpp` bits, `compression` and `data`, with a palette.
fn bga_bmp(bpp: u16, compression: u32, palette: &[[u8; 3]], data: &[u8]) -> Vec<u8> {
    let offset = 14 + 40 + 4 * palette.len() as u32;
    let mut b = Vec::new();
    b.extend_from_slice(b"BM");
    b.extend_from_slice(&(offset + data.len() as u32).to_le_bytes());
    b.extend_from_slice(&0_u32.to_le_bytes());
    b.extend_from_slice(&offset.to_le_bytes());
    b.extend_from_slice(&40_u32.to_le_bytes());
    b.extend_from_slice(&4_i32.to_le_bytes());
    b.extend_from_slice(&2_i32.to_le_bytes());
    b.extend_from_slice(&1_u16.to_le_bytes());
    b.extend_from_slice(&bpp.to_le_bytes());
    b.extend_from_slice(&compression.to_le_bytes());
    b.extend_from_slice(&(data.len() as u32).to_le_bytes());
    b.extend_from_slice(&2835_i32.to_le_bytes());
    b.extend_from_slice(&2835_i32.to_le_bytes());
    b.extend_from_slice(&(palette.len() as u32).to_le_bytes());
    b.extend_from_slice(&0_u32.to_le_bytes());
    for [r, g, bl] in palette {
        b.extend_from_slice(&[*bl, *g, *r, 0]);
    }
    b.extend_from_slice(data);
    b
}

/// `bga_images` seeds ([`crate::bga_images`]): the name byte, the step
/// byte, then the file. A small PNG on its canvas and a large one at each
/// step; 24-bit, 8-bit and RLE8 BMPs; a PNG beside a JPEG name; a video
/// name; a GIF signature and bytes of no format, absent.
#[must_use]
pub fn bga_images() -> Vec<Seed> {
    let with = |name: u8, step: u8, file: Vec<u8>| {
        let mut v = vec![name, step];
        v.extend(file);
        v
    };
    let palette = [[200, 0, 0], [0, 200, 0]];
    // Rows bottom-up: 24-bit, three bytes a pixel, 12 a row.
    let rgb24: Vec<u8> = (0..8).flat_map(|i| [i * 20, 100, 200 - i * 20]).collect();
    let eight: Vec<u8> = vec![0, 1, 0, 1, 1, 0, 1, 0];
    // RLE8: each row a run of 4, then end of line; end of bitmap.
    let rle8: Vec<u8> = vec![4, 0, 0, 0, 4, 1, 0, 0, 0, 1];
    vec![
        (
            "png_canvas",
            with(0, 0, bga_png([64, 32], [10, 20, 30, 255])),
        ),
        (
            "png_full",
            with(0, 0, bga_png([300, 200], [40, 50, 60, 128])),
        ),
        (
            "png_cap",
            with(0, 4, bga_png([300, 200], [70, 80, 90, 255])),
        ),
        ("png_grid", with(0, 5, bga_png([300, 200], [1, 2, 3, 255]))),
        ("bmp24", with(1, 0, bga_bmp(24, 0, &[], &rgb24))),
        ("bmp8", with(1, 0, bga_bmp(8, 0, &palette, &eight))),
        ("bmp_rle8", with(1, 0, bga_bmp(8, 1, &palette, &rle8))),
        ("video", with(2, 0, vec![0; 16])),
        ("beside_jpeg", with(3, 0, bga_png([16, 16], [5, 6, 7, 255]))),
        (
            "gif",
            with(0, 0, b"GIF89a\x01\x00\x01\x00\x00\x00\x00;".to_vec()),
        ),
        ("unknown", with(1, 0, b"not a picture".to_vec())),
    ]
}

/// `present` seeds ([`crate::present_def`]): a value reading the combo
/// and a draw gated on it after that value, accepted; a backward jump; a
/// read of an enumeration; the constant pool's ±2^53 edge; and a latch, a
/// timer reading a slot beside a value storing into another, accepted.
#[must_use]
pub fn presents() -> Vec<Seed> {
    let accepted = [
        2, // two callbacks
        0, 2, 2, 1, 1, 255, 255, // a value: start 0, length 2, `Int`
        2, 3, 2, 0, 1, 1, 0, // a draw: start 2, length 3, gate 1, after 0
        1, 0, 0, 0, // Read r0 <- 0
        11, 0, 0, 0, // Ret r0
        0, 0, 1, 0, // Const r0 <- true
        6, 0, 0, 0, // Not r0
        11, 0, 0, 0, // Ret r0
    ];
    let mut jump = accepted.to_vec();
    jump[27..31].copy_from_slice(&[9, 0, 0, 0]);
    let mut kind = accepted.to_vec();
    kind[0] |= 0x80;
    kind[16] = 3;
    // The value a constant: 2^53 (pool 6), accepted; 2^53 + 1 (pool 8),
    // refused by V3.
    let mut edge = accepted.to_vec();
    edge[15..19].copy_from_slice(&[0, 0, 6, 0]);
    let mut wide = accepted.to_vec();
    wide[15..19].copy_from_slice(&[0, 0, 8, 0]);
    let latch = vec![
        2, // two callbacks
        0, 2, 2, 0x80, 1, 255, 255, // a timer: start 0, length 2
        2, 3, 2, 1, 1, 255, 255, // a value: start 2, length 3, `Int`
        241, 0, 0, 0, // r0 <- slot 0, the latch (off at first)
        11, 0, 0, 0, // Ret r0
        0, 0, 4, 0, // Const r0 <- 3
        242, 0, 1, 1, // slot 1 <- r0, in its domain 0..=3
        11, 0, 0, 0, // Ret r0
    ];
    vec![
        ("accepted", accepted.to_vec()),
        ("jump_back", jump),
        ("enum_read", kind),
        ("const_edge", edge),
        ("const_wide", wide),
        ("latch", latch),
    ]
}

fn lane(i: u8) -> Lane {
    Lane::new(i).expect("a lane below the lane count")
}

fn control(source: u16, at: i64, control: u32, value: i32) -> PhysicalInputEvent {
    PhysicalInputEvent {
        received: TimeUs(at),
        source: SourceId(source),
        kind: InputKind::Control {
            control: ControlId(control),
            value,
        },
    }
}

fn source(kind: DeviceKind, offset: i64, bindings: &[(u32, u8)]) -> SourceRecord {
    SourceRecord {
        kind,
        receive: ReceiveMethod::RawInput,
        profile: SourceProfile {
            input_offset: TimeUs(offset),
            bindings: bindings
                .iter()
                .map(|&(c, l)| Binding {
                    control: ControlId(c),
                    lane: lane(l),
                })
                .collect(),
            axes: Vec::new(),
        },
        axis_out_of_range: 0,
    }
}

fn axis(control: u32, l: u8, mode: AxisMode, press: u32) -> AxisBinding {
    AxisBinding {
        control: ControlId(control),
        lane: lane(l),
        scratch: ScratchSettings {
            mode,
            press_threshold: press,
            hold_threshold: press / 2,
            release_after_us: 120_000,
        },
    }
}

/// A keyboard and a controller with an absolute and a relative axis, a
/// held key, key and axis events, a disconnect and an arrival.
fn two_sources() -> PlayRecord {
    let mut controller = SourceRecord {
        receive: ReceiveMethod::Scripted,
        ..source(DeviceKind::Controller, -300, &[(5, 7)])
    };
    controller.profile.axes = vec![
        axis(0x1_0030, 0, AxisMode::Absolute { wrap: 256 }, 2),
        axis(0x1_0035, 6, AxisMode::Relative, 3),
    ];
    controller.axis_out_of_range = 4;
    PlayRecord {
        start_tuning: Some(replay::StartTuning::default()),
        versions: Versions {
            evaluator: 3,
            app: "0.1.0".to_owned(),
            provenance: BuildProvenance::Production,
        },
        chart: ChartRecord {
            identity: ChartIdentity {
                sha256: [0xa1; 32],
                md5: [0xb2; 16],
                resolved_hash: [0xc3; 32],
                played_hash: [0xc4; 32],
                loader_version: 5,
                random_results: vec![3, 1],
            },
            random_seed: 42,
            transform: TransformRecord {
                id: "passthrough".to_owned(),
                version: 4,
            },
        },
        // Its hash matches its bytes, so a mutated body gets past the preset
        // check while those bytes stay intact.
        preset: PresetRecord::of(&rules::tapestry()),
        session_policy: "default".to_owned(),
        devices: DeviceRecord {
            sources: vec![
                source(DeviceKind::Keyboard, 2_500, &[(0x1e, 1), (0x2c, 2)]),
                controller,
            ],
            audio_offset: TimeUs(-10_000),
            display_offset: TimeUs(16_000),
            wake: WakePolicy::Input {
                heartbeat_us: 1_000,
                input_gap_us: 125,
                drain_cut: 1_024,
            },
        },
        play_type: PlayType::Full,
        speed: bms_model::Speed::NORMAL,
        start: InputStart {
            opened_at: TimeUs(1_000_000),
            held: vec![(SourceId(0), ControlId(0x2c), 1)],
        },
        events: vec![
            control(0, 1_000_000, 0x1e, 1),
            control(1, 1_000_000, 5, 1),
            control(0, 1_020_000, 0x1e, 0),
            control(1, 1_200_000, 0x1_0030, 131),
            control(1, 1_250_000, 0x1_0035, -4),
            control(1, 1_300_000, 5, 0),
            PhysicalInputEvent {
                received: TimeUs(1_500_000),
                source: SourceId(1),
                kind: InputKind::Disconnected,
            },
        ],
        arrivals: vec![Arrival {
            at: TimeUs(1_400_000),
            kind: DeviceKind::Keyboard,
        }],
        status: Status {
            end: EndStatus::EndedMidway,
            finalized: TimeUs(1_450_000),
            incomplete: Incomplete {
                overflow: true,
                source_limit: false,
                suspend: true,
                input_failed: false,
            },
        },
        history: Default::default(),
    }
}

/// The adjustment controls recorded beside the lanes (design.md "Play
/// Adjustments"): START, SELECT and the auxiliary keys on the keyboard and
/// START on the controller, bound to no lane, pressed and released
/// around the lane events.
fn adjustment_controls() -> PlayRecord {
    let mut rec = two_sources();
    rec.events = vec![
        control(0, 1_000_000, 0x10, 1),
        control(0, 1_000_000, 0x1e, 1),
        control(1, 1_010_000, 9, 1),
        control(0, 1_020_000, 0x11, 1),
        control(0, 1_030_000, 0xE048, 1),
        control(0, 1_040_000, 0xE048, 0),
        control(0, 1_050_000, 0xE050, 1),
        control(0, 1_060_000, 0xE050, 0),
        control(0, 1_070_000, 0x1e, 0),
        control(0, 1_080_000, 0x11, 0),
        control(1, 1_090_000, 9, 0),
        control(0, 1_100_000, 0x10, 0),
    ];
    rec.status.finalized = TimeUs(1_450_000);
    rec
}

/// One keyboard, no events, no held keys, played to the end.
fn no_events() -> PlayRecord {
    let mut rec = two_sources();
    rec.devices.sources.truncate(1);
    rec.start.held.clear();
    rec.events.clear();
    rec.arrivals.clear();
    rec.status = Status {
        end: EndStatus::PlayedToEnd,
        finalized: TimeUs(0),
        incomplete: Incomplete::default(),
    };
    rec
}

/// The widest values each field takes: extreme times, offsets and
/// controls, and a delta from `i64::MAX` to `i64::MIN`.
fn extremes() -> PlayRecord {
    let mut rec = two_sources();
    rec.versions.evaluator = u32::MAX;
    rec.chart.random_seed = u64::MAX;
    rec.chart.identity.random_results = vec![u32::MAX, 0];
    rec.devices.sources[0].profile.input_offset = TimeUs(i64::MIN);
    rec.devices.sources[1].axis_out_of_range = u64::MAX;
    rec.devices.audio_offset = TimeUs(i64::MAX);
    rec.start.opened_at = TimeUs(i64::MAX);
    rec.start.held = vec![(SourceId(1), ControlId(u32::MAX), i32::MIN)];
    rec.events = vec![
        control(0, i64::MAX, u32::MAX, i32::MAX),
        control(0, i64::MIN, 0, i32::MIN),
        control(1, 0, 0x1_0030, -1),
    ];
    rec.status.finalized = TimeUs(i64::MIN);
    rec
}

/// A round of section repeat with both of the preset's gauges by ID.
fn practice_round() -> PlayRecord {
    let mut rec = no_events();
    rec.play_type = PlayType::SectionRepeat(Practice {
        start: TimeUs(10_000_000),
        end: TimeUs(20_000_000),
        lead_in: TimeUs(2_000_000),
        attempt: 2,
        initial_gauges: [("normal", 5_000_000), ("survival", 7_000_000)]
            .map(|(id, value)| InitialGauge {
                id: id.to_owned(),
                value: rules::GaugeValue(value),
            })
            .to_vec(),
    });
    rec
}

/// An opening opened at 0 on its own timeline, at `origin` on the last
/// one's, closing at 1 s.
fn opening(origin: i64, events: std::ops::Range<u32>, reason: CancelReason) -> CancelledOpening {
    CancelledOpening {
        start: InputStart {
            opened_at: TimeUs(0),
            held: vec![(SourceId(1), ControlId(1), 1)],
        },
        origin: TimeUs(origin),
        closed: TimeUs(1_000_000),
        events,
        arrivals: 0..0,
        reason,
    }
}

/// [`two_sources`] after two READY openings cancelled by a hold, with
/// their events and an arrival.
fn ready_history() -> PlayRecord {
    let mut rec = two_sources();
    let mut first = opening(-5_000_000, 0..2, CancelReason::Held);
    first.arrivals = 0..1;
    let mut second = opening(-3_000_000, 2..3, CancelReason::Held);
    second.arrivals = 1..1;
    rec.history = ReadyHistory {
        openings: vec![first, second],
        events: vec![
            control(0, 100, 0x1e, 1),
            control(1, 200, 0x1_0030, 7),
            control(0, 300, 0x1e, 0),
        ],
        arrivals: vec![Arrival {
            at: TimeUs(500),
            kind: DeviceKind::Keyboard,
        }],
    };
    rec
}

/// [`ready_history`] as a capture cancelled before playback: its last
/// opening quit at origin 0, and no winning opening.
fn cancelled_capture() -> PlayRecord {
    let mut rec = ready_history();
    rec.history.openings[0].origin = TimeUs(-2_000_000);
    rec.history.openings[1].origin = TimeUs(0);
    rec.history.openings[1].reason = CancelReason::Quit;
    rec.start = InputStart::default();
    rec.events.clear();
    rec.arrivals.clear();
    rec.status.end = EndStatus::CancelledBeforePlayback;
    rec.status.finalized = TimeUs(0);
    rec
}

fn valid_records() -> [(&'static str, PlayRecord); 7] {
    [
        ("two_sources", two_sources()),
        ("no_events", no_events()),
        ("extremes", extremes()),
        ("practice_round", practice_round()),
        ("ready_history", ready_history()),
        ("cancelled_capture", cancelled_capture()),
        ("adjustment_controls", adjustment_controls()),
    ]
}

/// The payloads of a body's sections, in order.
fn split_sections(body: &[u8]) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    let mut rest = body;
    while let Some((len, tail)) = rest.split_first_chunk::<4>() {
        let (payload, tail) = tail.split_at(u32::from_le_bytes(*len) as usize);
        out.push(payload.to_vec());
        rest = tail;
    }
    out
}

fn join_sections(sections: &[Vec<u8>]) -> Vec<u8> {
    let mut body = Vec::new();
    for s in sections {
        body.extend_from_slice(
            &u32::try_from(s.len())
                .expect("a section fits in u32")
                .to_le_bytes(),
        );
        body.extend_from_slice(s);
    }
    body
}

/// Section indexes in the body (`replay::Section` order).
const DEVICES: usize = replay::Section::Devices as usize;
const START: usize = replay::Section::Start as usize;
const TUNING: usize = replay::Section::Tuning as usize;
const EVENTS: usize = replay::Section::Events as usize;
const HISTORY: usize = replay::Section::History as usize;

/// A history section of one opening (opened at 0, nothing held, origin
/// −1, closed at 0, a hold) with the ranges and counts given.
fn history_payload(events: [u64; 2], arrivals: [u64; 2], counts: [u64; 2]) -> Vec<u8> {
    let mut out = vec![1, 0, 0, 1, 0];
    for v in events.into_iter().chain(arrivals) {
        varint(&mut out, v);
    }
    out.push(0);
    for v in counts {
        varint(&mut out, v);
    }
    out
}

fn varint(out: &mut Vec<u8>, mut v: u64) {
    loop {
        let byte = (v & 0x7f) as u8;
        v >>= 7;
        if v == 0 {
            out.push(byte);
            return;
        }
        out.push(byte | 0x80);
    }
}

/// `replay_body` seeds: valid bodies, then one malformed body per error
/// the smoke tests expect.
#[must_use]
pub fn replay_bodies() -> Vec<Seed> {
    let mut seeds: Vec<Seed> = valid_records()
        .into_iter()
        .map(|(name, rec)| (name, replay::body_bytes(&rec)))
        .collect();
    let body = replay::body_bytes(&two_sources());
    let sections = split_sections(&body);
    let with_section = |index: usize, payload: Vec<u8>| {
        let mut forged = sections.clone();
        forged[index] = payload;
        join_sections(&forged)
    };

    // The last section's length is one past the end of the body.
    let mut past_end = body.clone();
    let last_at = body.len() - sections[HISTORY].len() - 4;
    let len = u32::try_from(sections[HISTORY].len() + 1).expect("a short section");
    past_end[last_at..last_at + 4].copy_from_slice(&len.to_le_bytes());
    seeds.push(("section_past_end", past_end));

    // The history's limits and structure, each checked before anything is
    // allocated for it: 65 openings; an opening's events reaching past
    // 65,536; an event range not starting at 0; an event count other than
    // the ranges'; an origin not after the previous one; an event of a
    // source the record does not have.
    seeds.push(("too_many_openings", with_section(HISTORY, vec![65])));
    seeds.push((
        "history_events_beyond_limit",
        with_section(HISTORY, history_payload([0, 65_537], [0, 0], [0, 0])),
    ));
    seeds.push((
        "history_range",
        with_section(HISTORY, history_payload([1, 1], [0, 0], [0, 0])),
    ));
    seeds.push((
        "history_event_count",
        with_section(HISTORY, history_payload([0, 1], [0, 0], [2, 0])),
    ));
    let mut repeated = vec![2];
    for _ in 0..2 {
        repeated.extend_from_slice(&[0, 0, 1, 0, 0, 0, 0, 0, 0]);
    }
    repeated.extend_from_slice(&[0, 0]);
    seeds.push(("history_origin", with_section(HISTORY, repeated)));
    let mut unknown = history_payload([0, 1], [0, 0], [1, 0]);
    unknown.truncate(unknown.len() - 1);
    unknown.extend_from_slice(&[9, 0, 0, 1, 2, 0]);
    seeds.push(("history_unknown_source", with_section(HISTORY, unknown)));

    // A capture cancelled before playback with a winning opening's start
    // snapshot, and one with no opening.
    let cancelled = replay::body_bytes(&cancelled_capture());
    let mut cancelled_sections = split_sections(&cancelled);
    cancelled_sections[START] = vec![0, 0];
    seeds.push(("cancelled_with_winner", join_sections(&cancelled_sections)));
    cancelled_sections[START] = Vec::new();
    cancelled_sections[HISTORY] = vec![0, 0, 0];
    seeds.push((
        "cancelled_without_opening",
        join_sections(&cancelled_sections),
    ));

    // Two events, within the event limit, with five payload bytes left:
    // two events take at least six.
    seeds.push((
        "count_beyond_data",
        with_section(EVENTS, vec![2, 0, 0, 1, 0, 0]),
    ));

    // More events than `DecodeLimits::STANDARD` allows (4 Mi): 2^23 as a
    // varint.
    seeds.push((
        "too_many_events",
        with_section(EVENTS, vec![0x80, 0x80, 0x80, 0x04]),
    ));

    // A devices section with no source.
    seeds.push(("zero_sources", with_section(DEVICES, vec![0, 0, 0])));
    // A starting tuning whose speed mode has no tag.
    seeds.push(("tuning_tag", with_section(TUNING, vec![2])));

    // A byte after the last section.
    let mut trailing = body.clone();
    trailing.push(0);
    seeds.push(("trailing_bytes", trailing));

    // The first section, then half of the next section's length.
    seeds.push(("truncated", body[..4 + sections[0].len() + 2].to_vec()));

    seeds
}

fn header(version: u16, encoding: u8, declared: u32) -> Vec<u8> {
    let mut out = MAGIC.to_vec();
    out.extend_from_slice(&version.to_le_bytes());
    out.push(encoding);
    out.extend_from_slice(&declared.to_le_bytes());
    out
}

/// `replay_file` seeds: files as `replay::encode` writes them, then one
/// file per header and compression error, and an empty body.
#[must_use]
pub fn replay_files() -> Vec<Seed> {
    let mut seeds: Vec<Seed> = valid_records()
        .into_iter()
        .map(|(name, rec)| (name, replay::encode(&rec)))
        .collect();
    let file = replay::encode(&two_sources());
    let body_len = replay::body_bytes(&two_sources()).len();
    let declared = u32::try_from(body_len).expect("a short body");
    let compressed = &file[11..];
    let with_header = |head: Vec<u8>| [head.as_slice(), compressed].concat();

    let mut bad_magic = file.clone();
    bad_magic[0] ^= 0x20;
    seeds.push(("bad_magic", bad_magic));
    seeds.push((
        "unsupported_version",
        with_header(header(FORMAT_VERSION.wrapping_add(1), 1, declared)),
    ));
    seeds.push((
        "older_version",
        with_header(header(FORMAT_VERSION - 1, 1, declared)),
    ));
    seeds.push((
        "unsupported_encoding",
        with_header(header(FORMAT_VERSION, 2, declared)),
    ));
    seeds.push((
        "declared_too_large",
        with_header(header(
            FORMAT_VERSION,
            1,
            DecodeLimits::STANDARD.max_uncompressed + 1,
        )),
    ));
    // Declared one byte short, so the body does not fit.
    seeds.push((
        "decompress",
        with_header(header(FORMAT_VERSION, 1, declared - 1)),
    ));
    seeds.push((
        "length_mismatch",
        with_header(header(FORMAT_VERSION, 1, declared + 1)),
    ));
    // No compressed bytes and an empty body: the body decoder is reached.
    seeds.push(("header_only", header(FORMAT_VERSION, 1, 0)));
    seeds
}

/// `RIM_TYPEKEYBOARD` block with `RAWKEYBOARD` after the header, in the
/// build target's layout ([`raw::HEADER_SIZE`]).
fn keyboard(device: usize, wparam: usize, make: u16, flags: u16, vkey: u16) -> Vec<u8> {
    let size = raw::HEADER_SIZE + raw::KEYBOARD_SIZE;
    let mut b = Vec::with_capacity(size);
    b.extend_from_slice(&raw::RIM_TYPEKEYBOARD.to_ne_bytes());
    b.extend_from_slice(&u32::try_from(size).expect("a small block").to_ne_bytes());
    b.extend_from_slice(&device.to_ne_bytes());
    b.extend_from_slice(&wparam.to_ne_bytes());
    b.extend_from_slice(&make.to_ne_bytes());
    b.extend_from_slice(&flags.to_ne_bytes());
    b.extend_from_slice(&0u16.to_ne_bytes());
    b.extend_from_slice(&vkey.to_ne_bytes());
    let message: u32 = if flags & raw::RI_KEY_BREAK == 0 {
        0x100
    } else {
        0x101
    };
    b.extend_from_slice(&message.to_ne_bytes());
    b.extend_from_slice(&0x5EED_u32.to_ne_bytes());
    b
}

/// `RIM_TYPEHID` block with `count` reports of `size` bytes.
fn hid(device: usize, wparam: usize, size: u32, count: u32) -> Vec<u8> {
    let reports = (size * count) as usize;
    let len = raw::HEADER_SIZE + raw::HID_HEADER_SIZE + reports;
    let mut b = Vec::with_capacity(len);
    b.extend_from_slice(&raw::RIM_TYPEHID.to_ne_bytes());
    b.extend_from_slice(&u32::try_from(len).expect("a small block").to_ne_bytes());
    b.extend_from_slice(&device.to_ne_bytes());
    b.extend_from_slice(&wparam.to_ne_bytes());
    b.extend_from_slice(&size.to_ne_bytes());
    b.extend_from_slice(&count.to_ne_bytes());
    b.extend((0..reports).map(|i| (i * 37) as u8));
    b
}

/// A count byte, then `blocks` each padded to a pointer-size boundary as
/// `NEXTRAWINPUTBLOCK` expects.
fn buffer(count: u8, blocks: &[Vec<u8>]) -> Vec<u8> {
    let mut out = vec![count];
    for b in blocks {
        out.extend_from_slice(b);
        out.resize(1 + (out.len() - 1).next_multiple_of(size_of::<usize>()), 0);
    }
    out
}

/// `raw_input` seeds.
#[must_use]
pub fn raw_inputs() -> Vec<Seed> {
    let press = keyboard(0x11A0, 0, 0x1E, 0, 0x41);
    let release_e0 = keyboard(
        0x11A0,
        raw::RIM_INPUTSINK,
        0x1D,
        raw::RI_KEY_BREAK | raw::RI_KEY_E0,
        0x11,
    );
    // Three 3-byte reports: the block is not a multiple of the pointer size.
    let reports = hid(0x22B0, 0, 3, 3);
    let mut cut = keyboard(0x33C0, 0, 0x2C, 0, 0x5A);
    cut.truncate(raw::HEADER_SIZE + 4);
    vec![
        ("keyboard_press", buffer(1, std::slice::from_ref(&press))),
        ("hid_reports", buffer(1, std::slice::from_ref(&reports))),
        (
            "mixed_padded",
            buffer(3, &[press.clone(), reports, release_e0]),
        ),
        // The second block's size runs past the buffer.
        ("truncated", buffer(2, &[press.clone(), cut])),
        // Five blocks asked for, two present.
        ("count_beyond", buffer(5, &[press.clone(), press])),
    ]
}

/// Where `bytes`, [`rules::tapestry`]'s, hold the gauge count: the first byte
/// that differs from the same preset's without gauges.
fn gauge_count_at(bytes: &[u8]) -> usize {
    let mut empty = rules::tapestry();
    empty.gauges.clear();
    bytes
        .iter()
        .zip(empty.canonical_bytes())
        .position(|(&a, b)| a != b)
        .expect("the gauges change the bytes")
}

/// `preset_canonical` seeds: valid presets, then one malformed input per
/// refusal the smoke tests expect.
#[must_use]
pub fn preset_canonicals() -> Vec<Seed> {
    let tapestry = rules::tapestry();
    let bytes = tapestry.canonical_bytes();
    // Strings and a gauge list whose lengths take two varint bytes, and
    // lamp ranks of three.
    let mut long = tapestry.clone();
    long.id = "p".repeat(200);
    let gauge = long.gauges[1].clone();
    long.gauges = (0..130)
        .map(|i| rules::GaugeRule {
            id: format!("{}{i}", "g".repeat(130)),
            lamp: u16::MAX - i,
            ..gauge.clone()
        })
        .collect();
    // beatoraja-style carries the other header, window and assignment
    // policies, a scratch table of its own, damage bands, the increase
    // limit and the default #TOTAL from the note count; the gauge policies
    // seed the other correction and default and a failure threshold.
    let mut policies = rules::beatoraja_style();
    policies.default_total = rules::DefaultTotal::NotesLinear;
    policies.gauges[4].kind = rules::GaugeKind::Survival {
        fails_below: rules::GaugeValue(2 * rules::GaugeValue::PERCENT),
    };
    policies.gauges[4].correction = rules::TotalCorrection::ScaleDamage;
    let mut seeds: Vec<Seed> = vec![
        ("tapestry", bytes.clone()),
        (
            "beatoraja_style",
            rules::beatoraja_style().canonical_bytes(),
        ),
        // The interpolated window policy and tied LN-end edges.
        ("lr2_style", rules::lr2_style().canonical_bytes()),
        ("gauge_policies", policies.canonical_bytes()),
        ("long", long.canonical_bytes()),
    ];

    let edited = |edit: &dyn Fn(&mut Vec<u8>)| {
        let mut b = bytes.clone();
        edit(&mut b);
        b
    };
    seeds.push(("other_version", edited(&|b| b[0] += 1)));
    // The version with a redundant zero byte.
    seeds.push((
        "non_minimal_varint",
        edited(&|b| {
            b[0] |= 0x80;
            b.insert(1, 0);
        }),
    ));
    // 16383 gauges, more than the bytes left.
    let count_at = gauge_count_at(&bytes);
    assert!(
        bytes.len() - count_at < 16_383,
        "the tapestry preset is short"
    );
    seeds.push((
        "count_beyond_data",
        edited(&|b| {
            b.splice(count_at..=count_at, [0xff, 0x7f]);
        }),
    ));
    // The first gauge's kind, after the count, its id and its lamp rank, is
    // tag 2.
    let id = &tapestry.gauges[0].id;
    assert!(
        id.len() < 128 && tapestry.gauges.len() < 128,
        "one-byte lengths"
    );
    let lamp_at = count_at + 2 + id.len();
    assert_eq!(bytes[lamp_at], 0, "the first gauge's lamp rank");
    seeds.push(("unknown_tag", edited(&|b| b[lamp_at + 1] = 2)));
    // Both gauges ranked 0.
    let mut same_lamp = tapestry.clone();
    same_lamp.gauges[1].lamp = 0;
    seeds.push(("duplicate_lamp", same_lamp.canonical_bytes()));
    // The version as eleven varint bytes.
    seeds.push((
        "varint_overflow",
        edited(&|b| {
            b.splice(
                0..1,
                [0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x02],
            );
        }),
    ));
    // The id's first byte, then the preset version, after the id, as 2^32.
    let id = &tapestry.id;
    assert!(id.len() < 128 && tapestry.version < 128, "one-byte varints");
    seeds.push(("invalid_utf8", edited(&|b| b[2] = 0xff)));
    let version_at = 2 + id.len();
    seeds.push((
        "value_too_large",
        edited(&|b| {
            b.splice(version_at..=version_at, [0x80, 0x80, 0x80, 0x80, 0x10]);
        }),
    ));
    // The implementation's name, after the version and its length, starts
    // with a capital.
    seeds.push((
        "unknown_implementation",
        edited(&|b| b[version_at + 2] = b'S'),
    ));
    // Five rank scales: the count precedes the first scale, whose first
    // byte is the first to change with it.
    let first_change = |base: &[u8], other: &rules::RulePreset| {
        base.iter()
            .zip(other.canonical_bytes())
            .position(|(&a, b)| a != b)
            .expect("the edit changes the bytes")
    };
    let mut scaled = tapestry.clone();
    let rules::WindowPolicy::Thousandths(scale) = &mut scaled.window_policy else {
        panic!("tapestry scales in thousandths");
    };
    scale.rank_milli[0] += 1;
    let rank_at = first_change(&bytes, &scaled) - 1;
    assert_eq!(bytes[rank_at], 4, "the rank scale count");
    seeds.push(("wrong_length", edited(&|b| b[rank_at] = 5)));
    // Six rank percentages of beatoraja-style's window policy.
    let style = rules::beatoraja_style();
    let style_bytes = style.canonical_bytes();
    let mut percent = style.clone();
    let rules::WindowPolicy::Scaled(s) = &mut percent.window_policy else {
        panic!("beatoraja-style scales by whole percentages");
    };
    s.rank_percent[0] += 1;
    let percent_at = first_change(&style_bytes, &percent) - 1;
    assert_eq!(style_bytes[percent_at], 5, "the rank percentage count");
    let mut six = style_bytes;
    six[percent_at] = 6;
    seeds.push(("wrong_percent_length", six));
    seeds.push(("older_version", edited(&|b| b[0] -= 1)));
    seeds.push(("trailing_bytes", edited(&|b| b.push(0))));
    seeds.push((
        "truncated",
        edited(&|b| {
            b.pop();
        }),
    ));
    let mut no_gauges = tapestry;
    no_gauges.gauges.clear();
    seeds.push(("invalid", no_gauges.canonical_bytes()));
    seeds
}

/// One `skin_json` input: the files joined by NUL bytes, entry file first.
fn skin_input(files: &[&str]) -> Vec<u8> {
    files.join("\0").into_bytes()
}

/// `skin_json` seeds: headers whose wrapper-enabled fields (options, file
/// choices, offsets) hold includes, choices and conditional items, the
/// lenient syntax, one refused input per kind, then skins that import
/// ([`skin_imports`]).
#[must_use]
pub fn skin_jsons() -> Vec<Seed> {
    let options = r#"{"type": 0, "name": "seed", "author": "a", "w": 1920, "h": 1080,
        "property": [
            {"name": "mode", "item": [{"name": "on", "op": 901}, {"name": "off", "op": 902}], "def": "on"},
            {"include": "i1.json"},
            {"if": 901, "values": {"include": "i2.json"}},
            {"if": [[901, 902], -903], "value": {"name": "either"}}
        ],
        "filepath": [{"name": "defs", "path": "*.json", "def": "s"}],
        "offset": [{"name": "o", "id": 40, "x": true, "y": true, "a": "true"}]}"#;
    let choices = r#"{"type": 0,
        "property": [{"name": "c", "item": [{"name": "x", "op": 1}]}],
        "filepath": [[{"if": 1, "value": {"name": "one", "path": "*"}}, {"value": {"include": "i1.json"}}]],
        "offset": {"include": "i2.json"}}"#;
    let lenient = "\u{feff}// a comment\n{type: 0, name: unquoted name  ,\n\
        property: [\n  {name: a /* block */}\n  {name: b},\n],\n\
        offset: [{id: 10.7, x: TRUE}]}";
    let configured_fails = configured_fails_entry();
    vec![
        (
            "options",
            skin_input(&[
                options,
                r#"[{"name": "included", "item": [{"name": "i", "op": 903}]}]"#,
                r#"[{"name": "when on"}, {"include": "i3.json"}]"#,
                r#"{"name": "nested"}"#,
            ]),
        ),
        (
            "choices",
            skin_input(&[
                choices,
                r#"{"name": "fallback", "path": "*.json"}"#,
                r#"[{"if": 1, "values": [{"name": "o1", "id": 1}]}, {"name": "o2", "id": 2}]"#,
            ]),
        ),
        ("lenient", skin_input(&[lenient])),
        (
            "cycle",
            skin_input(&[
                r#"{"type": 0, "property": {"include": "i1.json"}}"#,
                r#"{"include": "s.json"}"#,
            ]),
        ),
        ("not_play", skin_input(&[r#"{"type": 1}"#])),
        ("header_selection", skin_input(&[r#"{"type": 5}"#])),
        ("header_decision", skin_input(&[r#"{"type": 6}"#])),
        ("header_result", skin_input(&[r#"{"type": 7}"#])),
        ("size", skin_input(&[r#"{"type": 0, "w": 1366, "h": 768}"#])),
        (
            "shared_id_judge",
            play_skin(
                r#""image": [{"id": "j", "src": "grid", "w": 4, "h": 4}],
                "judge": [{"id": "j", "index": 0, "images": [], "numbers": []}],
                "destination": [{"id": "j", "dst": [{"w": 10, "h": 10}]}]"#,
            ),
        ),
        (
            "shared_id_failure",
            play_skin(
                r#""customTimers": [{"id": 10000, "timer": 3}],
                "slider": [{"id": "u", "src": "none", "w": 4, "h": 4}], "bga": {"id": "u"},
                "destination": [{"id": "u", "timer": 10000, "dst": [{"w": 10, "h": 10}]}]"#,
            ),
        ),
        (
            "shared_id_failure_text",
            play_skin(
                r#""text": [{"id": "u", "font": "none"}], "bga": {"id": "u"},
                "destination": [{"id": "u", "timer": 3, "dst": [{"w": 10, "h": 10}]}]"#,
            ),
        ),
        (
            "syntax",
            skin_input(&[r#"{"type": 0, "property": [{} {}]}"#]),
        ),
        (
            "missing",
            skin_input(&[r#"{"type": 0, "offset": [{"include": "none.json"}]}"#]),
        ),
        ("configured_fails", skin_input(&[&configured_fails, "[]"])),
        ("bar_group_limit", play_skin(&bar_group_limit_body())),
        (
            "note_parts_null",
            play_skin(&note_parts_body(
                &[("mine", r#"["p", "p", "p", "p", "p", "p", "p", null]"#)],
                true,
            )),
        ),
        (
            "note_parts_unsized",
            play_skin(&note_parts_body(
                &[("note", r#"["p", "p", "u", "p", "p", "p", "p", "p"]"#)],
                false,
            )),
        ),
        (
            "note_parts_broken",
            play_skin(&note_parts_body(
                &[("lnstart", r#"["p", "p", "p", "p", "p", "p", "p", "gone"]"#)],
                true,
            )),
        ),
        (
            "digit_offset_fraction",
            play_skin(&digit_offset_body(r#"[{"x": 1}, {"y": 1.5}]"#, "")),
        ),
        (
            "digit_offset_unselected",
            play_skin(&digit_offset_body(
                r#"[{"x": 1}, [{"if": [901], "value": {"x": 2}}], {"x": 3}]"#,
                "",
            )),
        ),
        (
            "digit_offset_stretch",
            play_skin(&digit_offset_body(
                r#"[{"w": 6, "h": 9}]"#,
                r#""stretch": 1, "#,
            )),
        ),
        ("digit_offset_rows_limit", digit_offset_rows_limit()),
        (
            "lanes_scratch_overlap",
            play_skin(&lanes_body_over(SCRATCH_INTO_KEY)),
        ),
        (
            "gauge_over_budget",
            play_skin(&large_gauge_body(
                r#""parts": 16384, "type": 3, "cycle": 100"#,
                1,
            )),
        ),
        (
            "gauge_too_many_parts",
            play_skin(&large_gauge_body(r#""parts": 16385, "range": 0"#, 1)),
        ),
        (
            "gauge_fractional_parts",
            play_skin(&large_gauge_body(r#""parts": 50.5"#, 1)),
        ),
        (
            "gauge_node_count",
            play_skin(&large_gauge_body(r#""parts": 50"#, 1).replace(
                r#""nodes": ["n0", "n1", "n2", "n3"]"#,
                r#""nodes": ["n0", "n1", "n2", "n3", "n0"]"#,
            )),
        ),
        (
            "grade_anchor_trimmed",
            play_skin(&grade_anchors_body(GRADE_TRIMMED)),
        ),
        (
            "grade_anchor_turning",
            play_skin(&grade_anchors_body(GRADE_TURNING)),
        ),
    ]
    .into_iter()
    .chain(skin_imports())
    .collect()
}

/// One `skin_lua` input: the play snapshot's two bytes
/// ([`crate::lua_facts`]: autoplay off, the normal judgment class), then the files joined
/// by NUL bytes, entry file first ([`crate::LUA_FILES`]).
fn lua_input(files: &[&str]) -> Vec<u8> {
    let mut input = vec![LUA_AUTOPLAY_OFF, LUA_CLASS_NORMAL];
    input.extend_from_slice(files.join("\0").as_bytes());
    input
}

/// [`crate::lua_facts`]'s bytes for autoplay off and for the normal
/// judgment class.
pub const LUA_AUTOPLAY_OFF: u8 = 1;
pub const LUA_CLASS_NORMAL: u8 = (2 << 2) | 2;
/// [`crate::lua_facts`]'s first byte for autoplay off and play level 9.
pub const LUA_AUTOPLAY_OFF_LEVEL_9: u8 = (9 << 4) | (2 << 2) | LUA_AUTOPLAY_OFF;
/// [`crate::lua_facts`]'s first byte for a result scene.
pub const LUA_RESULT_SCENE: u8 = u8::MAX;
/// [`crate::lua_facts`]'s second byte for the normal judgment class with
/// the chart's gauge total and note count known: top bits 4, the low two
/// bits 2 (known) and `(r >> 2) % 6` = 32 % 6 = 2 (normal), the count
/// 2 × 41 = 82; with [`LUA_AUTOPLAY_OFF_LEVEL_9`] the total is 9 × 37 = 333.
pub const LUA_CLASS_NORMAL_CHART_KNOWN: u8 = (4 << 5) | 2;

/// The header of the `skin_lua` seeds: an option, a file choice over the
/// folder's PNGs and an offset. The configured pass adds `body`.
fn lua_skin(body: &str) -> String {
    format!(
        r#"local skin = {{ type = 0, name = "seed", w = 1920, h = 1080,
  property = {{ {{ name = "mode", item = {{ {{ name = "on", op = 901 }}, {{ name = "off", op = 902 }} }}, def = "on" }} }},
  filepath = {{ {{ name = "bg", path = "*.png", def = "strip" }} }},
  offset = {{ {{ name = "o", id = 40, x = true }} }} }}
if not skin_config then return skin end
skin.source = {{ {{ id = "s", path = skin_config.file_path.bg }} }}
skin.image = {{ {{ id = "i", src = "s", x = 0, y = 0, w = 10, h = 10 }} }}
skin.destination = {{ {{ id = "i", dst = {{ {{ x = 0, y = 0, w = 10, h = 10 }} }} }} }}
{body}
return skin
"#
    )
}

/// `skin_lua` seeds: skins that import (data only, local modules and
/// selected parts, configuration and a pass-local write to it, pass
/// isolation, callbacks converted, one of them into the presentation
/// program, one kept in the program after its element is dropped, and a
/// decorative one replaced, import facts read, numbers passed to the
/// string functions, constant observers, and a play text folded over the
/// chart's known gauge total and note count), then
/// one refusal per boundary: a callback with an unknown effect, a write
/// to a host module, the instruction and memory caps (also inside a
/// protected call), a path out of the folder, a coroutine, malformed
/// Lua and a value that is no table; then a selection skin in its own
/// slot, which has no importer yet, and a play skin in the result slot
/// and one whose configured pass returns the result type, each in
/// another kind's slot.
#[must_use]
pub fn skin_luas() -> Vec<Seed> {
    let config = lua_skin(
        r#"if skin_config.option.mode == 901 then
  skin.destination[2] = { id = "i", op = { 901 }, dst = { { x = 10, y = 0, w = 10, h = 10 } } }
end
assert(skin_config.get_path("*.png") == "strip.png")
assert(skin_config.offset.o.x == 0)"#,
    );
    let modules = lua_skin(
        r#"local m = require("m")
skin.destination = m.destinations(dofile("parts/p.lua"))"#,
    );
    let module = r#"local m = {}
function m.destinations(rects)
  local out = {}
  for i, r in ipairs(rects) do out[i] = { id = "i", dst = { r } } end
  return out
end
return m"#;
    let part = "return { { x = 0, y = 0, w = 10, h = 10 }, { x = 20, y = 0, w = 10, h = 10 } }";
    let isolation = lua_skin(r#"assert(leaked == nil and require("m").runs == 1)"#).replace(
        "if not skin_config then return skin end",
        "if not skin_config then leaked = true require(\"m\") return skin end",
    );
    let lowered = lua_skin(
        r#"local ms = require("main_state")
local function on() return skin_config.option["mode"] == 901 end
skin.destination[2] = { id = "i", draw = function()
  local kind = ms.gauge_type()
  return on() and (kind == 4 or ms.timer(143) ~= ms.timer_off_value)
end, dst = { { w = 10, h = 10 } } }
skin.value = { { id = "v", src = "s", w = 100, h = 10, divx = 10, digit = 2, value = function()
  return ms.number(106) - (ms.number(110) + ms.number(111)) * 2
end } }
skin.destination[3] = { id = "v", dst = { { w = 10, h = 10 } } }
skin.destination[4] = { id = "i", draw = function()
  return ms.judge(4) + ms.number(427) > 0 and ms.option(2242) and ms.option(2243)
    and not ms.option(2244) or ms.option(2245)
end, dst = { { w = 10, h = 10 } } }
skin.imageset = { { id = "c", images = { "i", "i" }, value = function() return ms.gauge_type() end } }
skin.destination[5] = { id = "c", dst = { { w = 10, h = 10 } } }"#,
    );
    // A value only the presentation program takes: its per-frame cost is
    // charged with the expressions'.
    let program = lua_skin(
        r#"local ms = require("main_state")
skin.value = { { id = "v", src = "s", w = 100, h = 10, divx = 10, digit = 2, value = function()
  return ms.number(110) % 2
end } }
skin.destination[2] = { id = "v", dst = { { w = 10, h = 10 } } }"#,
    );
    // An image dropped after its `op` callback went to the program: a
    // second program draw on it follows its decorative role.
    let dropped = lua_skin(
        r#"local ms = require("main_state")
skin.destination[2] = { id = "i", op = { function() return ms.number(110) / 2 >= 0 end },
  draw = function() return ms.number(111) / 2 >= 0 end, dst = { { w = 10, h = 10 } } }"#,
    );
    let replaced = lua_skin(
        r#"local ms = require("main_state")
skin.destination[2] = { id = "i", draw = function() return ms.number(426) > 0 end, dst = { { w = 10, h = 10 } } }"#,
    );
    let effect = lua_skin(
        r#"local ms = require("main_state")
skin.destination[2] = { id = "i", draw = function() ms.set_timer(1, 0) return true end, dst = { { w = 10, h = 10 } } }"#,
    );
    let facts = lua_skin(
        r#"local ms = require("main_state")
assert(not ms.option(33) and ms.option(32) and ms.option(182) and not ms.option(290))
assert(ms.number(96) == 9 and ms.text(1003) == "")
assert(pcall(function() return string.find(ms.text(1002), "x") end))"#,
    );
    let host_write =
        lua_skin(r#"local ms = require("main_state") pcall(function() ms.number = nil end)"#);
    // A number passed to the string functions, read as its text.
    let coercion = lua_skin(
        r#"assert(string.match(-102, "%d+") == "102" and string.len(-102) == 4)
assert(string.find(-102, "0") == 3 and string.sub(12345, 2, 3) == "23")
assert(string.match(-102, "notesgraph") == nil)"#,
    );
    // Constant observers: a true one on an unconditioned destination, and
    // one false under the configuration.
    let observers = lua_skin(
        r#"local tu = require("timer_util")
local on = tu.timer_observe_boolean(function() return true end)
local off = tu.timer_observe_boolean(function() return skin_config.option.mode == 902 end)
skin.destination[2] = { id = "i", timer = on, dst = { { x = 20, y = 0, w = 10, h = 10 } } }
skin.destination[3] = { id = "i", timer = off, dst = { { x = 40, y = 0, w = 10, h = 10 } } }"#,
    );
    // A play text joining the chart's gauge total and note count, folded
    // over the known facts ([`LUA_CLASS_NORMAL_CHART_KNOWN`]).
    let composition = lua_skin(
        r#"local ms = require("main_state")
skin.text = { { id = "t", font = "f", size = 10, value = function()
  local t = ms.number(368) local n = ms.number(74)
  local b = math.max(260.0, 7.605 * n / (0.01 * n + 6.5))
  local p = math.ceil(t / b * 100 * 100) / 100
  return t .. " (" .. p .. "%)"
end } }
skin.destination[2] = { id = "t", dst = { { x = 0, y = 20, w = 100, h = 10 } } }"#,
    );
    // A result skin reading [`crate::result_view`]'s values while it loads:
    // the offline constants, 17 to the next grade and no previous BP
    // (`i32::MIN`); its EX score and a status image under option 90.
    let result = lua_skin(
        r#"local ms = require("main_state")
assert(ms.option(50) and not ms.option(51) and ms.number(154) == 17)
local x = ms.number(178) == 0 and 100 or 200
skin.value = { { id = "ex", src = "s", w = 100, h = 10, divx = 10, digit = 4,
  value = function() return ms.number(71) end } }
skin.destination[2] = { id = "ex", dst = { { x = 0, y = 100, w = 10, h = 10 } } }
skin.destination[3] = { id = "i", op = { 90 }, dst = { { x = x, y = 0, w = 10, h = 10 } } }"#,
    )
    .replace("type = 0", "type = 7");
    vec![
        ("data_only", lua_input(&[&lua_skin("")])),
        ("config", lua_input(&[&config])),
        ("modules", lua_input(&[&modules, module, part])),
        (
            "isolation",
            lua_input(&[&isolation, "runs = (runs or 0) + 1\nreturn { runs = runs }"]),
        ),
        ("callback_lowered", lua_input(&[&lowered])),
        ("callback_program", lua_input(&[&program])),
        ("callback_dropped", lua_input(&[&dropped])),
        ("facts", {
            let mut input = lua_input(&[&facts]);
            input[0] = LUA_AUTOPLAY_OFF_LEVEL_9;
            input
        }),
        ("result_facts", {
            let mut input = lua_input(&[&result]);
            input[0] = LUA_RESULT_SCENE;
            input
        }),
        ("coercion", lua_input(&[&coercion])),
        ("observers", lua_input(&[&observers])),
        ("composition", {
            let mut input = lua_input(&[&composition]);
            input[0] = LUA_AUTOPLAY_OFF_LEVEL_9;
            input[1] = LUA_CLASS_NORMAL_CHART_KNOWN;
            input
        }),
        ("callback_replaced", lua_input(&[&replaced])),
        ("callback_effect", lua_input(&[&effect])),
        ("host_write", lua_input(&[&host_write])),
        ("loop", lua_input(&["while true do end"])),
        (
            "protected_loop",
            lua_input(&["pcall(function() while true do end end)\nreturn { type = 0 }"]),
        ),
        (
            "memory",
            lua_input(&["local s = \"x\"\nfor i = 1, 40 do s = s .. s end\nreturn { type = 0 }"]),
        ),
        (
            "escape",
            lua_input(&["pcall(dofile, \"../outside.lua\")\nreturn { type = 0 }"]),
        ),
        (
            "coroutine",
            lua_input(&["coroutine.wrap(function() end)()\nreturn { type = 0 }"]),
        ),
        (
            "config_local",
            lua_input(&[&lua_skin(
                "skin_config.option.mode = 0\nassert(skin_config.option.mode == 0)",
            )]),
        ),
        ("syntax", lua_input(&["return {"])),
        ("not_table", lua_input(&["return 1"])),
        ("lua_selection", lua_input(&["return { type = 5 }"])),
        ("slot_scene", {
            let mut input = lua_input(&[&lua_skin("")]);
            input[0] = LUA_RESULT_SCENE;
            input
        }),
        ("slot_retype", lua_input(&[&lua_skin("skin.type = 7")])),
    ]
}

/// The bitmap font `font.fnt` of the `skin_json` folder: `A`, `B` and `l`
/// side by side on its 16×8 page `font_0.png`, a missing glyph, and a
/// kerning pair.
pub const FONT_FNT: &str = "info face=\"seed\" size=8 bold=0 italic=0 padding=0,0,0,0 spacing=1,1
common lineHeight=8 base=7 scaleW=16 scaleH=8 pages=1 packed=0
page id=0 file=\"font_0.png\"
chars count=4
char id=65   x=0 y=0 width=4 height=6 xoffset=0 yoffset=1 xadvance=5 page=0 chnl=15
char id=66   x=4 y=0 width=4 height=6 xoffset=0 yoffset=1 xadvance=5 page=0 chnl=15
char id=108  x=8 y=0 width=2 height=7 xoffset=1 yoffset=0 xadvance=3 page=0 chnl=15
char id=-1   x=10 y=0 width=4 height=6 xoffset=0 yoffset=1 xadvance=5 page=0 chnl=15
kernings count=1
kerning first=65 second=66 amount=-1
";

/// `skin_fnt` seeds: [`FONT_FNT`] and its variants that parse, then one
/// refused file per error the smoke tests expect.
#[must_use]
pub fn skin_fnts() -> Vec<Seed> {
    let edit = |from: &str, to: &str| FONT_FNT.replacen(from, to, 1).into_bytes();
    vec![
        ("font", FONT_FNT.as_bytes().to_vec()),
        ("crlf", FONT_FNT.replace('\n', "\r\n").into_bytes()),
        (
            "two_pages",
            edit(
                "pages=1 packed=0\npage id=0 file=\"font_0.png\"",
                "pages=2 packed=0\npage id=0 file=\"font_0.png\"\npage id=1 file=\"sub/font_1.png\"",
            ),
        ),
        ("supplementary", edit("id=108", "id=128512")),
        ("binary", b"BMF\x03\x01\x00\x00\x00".to_vec()),
        ("no_size", edit(" size=8", "")),
        ("page_id", edit("page id=0", "page id=1")),
        ("glyph_page", edit("xadvance=3 page=0", "xadvance=3 page=1")),
        ("duplicate_id", edit("id=66", "id=65")),
        ("count", edit("chars count=4", "chars count=5")),
        ("trailing", format!("{FONT_FNT}char id=67\n").into_bytes()),
        ("lone_cr", edit("page=0 chnl=15\n", "page=0\rchnl=15\n")),
        (
            "no_glyphs",
            b"info face=\"\" size=8 padding=0,0,0,0\ncommon lineHeight=8 base=7 scaleW=16 \
              scaleH=8 pages=1\npage id=0 file=\"font_0.png\"\nchar id=65 x=0 y=0 width=0 \
              height=6 xoffset=0 yoffset=1 xadvance=5 page=0\n"
                .to_vec(),
        ),
    ]
}

/// A 1920×1080 play skin of `body` with the resources of the skin folder
/// as sources `strip`, `grid` and font `f`.
fn play_skin(body: &str) -> Vec<u8> {
    skin_input(&[&format!(
        r#"{{"type": 0, "w": 1920, "h": 1080,
            "source": [{{"id": "strip", "path": "strip.png"}}, {{"id": "grid", "path": "grid.png"}}],
            "font": [{{"id": "f", "path": "font.ttf"}}], {body}}}"#
    )])
}

/// `skin_json` seeds that import: images, numbers, text, bitmap text,
/// tracks, ops, offsets, a default file choice, the play objects, digit
/// offsets, a selection skin with its song list, its styles, a ratio
/// bar and the selection profile's numbers and options, and a result skin
/// with the result profile's numbers, options, image indices and timers.
#[must_use]
pub fn skin_imports() -> Vec<Seed> {
    vec![
        (
            "result",
            skin_input(&[r#"{"type": 7, "w": 1920, "h": 1080,
                "source": [{"id": "strip", "path": "strip.png"}],
                "font": [{"id": "f", "path": "font.ttf"}],
                "image": [
                    {"id": "b0", "src": "strip", "x": 0, "w": 10, "h": 10},
                    {"id": "b1", "src": "strip", "x": 10, "w": 10, "h": 10}],
                "imageset": [{"id": "clear", "ref": 370, "images": ["b0", "b1", "b0", "b1", "b0", "b1"]},
                             {"id": "lane", "ref": 450, "images": ["b0", "b1"]}],
                "value": [{"id": "ex", "src": "strip", "w": 100, "h": 10, "divx": 10, "digit": 4, "ref": 71},
                          {"id": "bp", "src": "strip", "w": 100, "h": 10, "divx": 10, "digit": 4, "ref": 178},
                          {"id": "mean", "src": "strip", "w": 100, "h": 10, "divx": 10, "digit": 3, "ref": 374},
                          {"id": "lv", "src": "strip", "w": 100, "h": 10, "divx": 10, "digit": 2, "value": "playlevel"}],
                "text": [{"id": "t", "font": "f", "ref": 12}],
                "gaugegraph": [{"id": "gg"}],
                "judgegraph": [{"id": "jg", "type": 2, "backTexOff": 1}],
                "timingdistributiongraph": [{"id": "td"}],
                "destination": [
                    {"id": "ex", "dst": [{"x": 0, "y": 500, "w": 10, "h": 10}]},
                    {"id": "bp", "op": [332], "dst": [{"x": 0, "y": 480, "w": 10, "h": 10}]},
                    {"id": "mean", "dst": [{"x": 0, "y": 460, "w": 10, "h": 10}]},
                    {"id": "lv", "dst": [{"x": 0, "y": 440, "w": 10, "h": 10}]},
                    {"id": "t", "dst": [{"x": 0, "y": 420, "w": 300, "h": 20}]},
                    {"id": "b0", "op": [90, -51], "dst": [{"x": 200, "y": 500, "w": 10, "h": 10}]},
                    {"id": "b1", "op": [301], "timer": 2, "dst": [{"x": 220, "y": 500, "w": 10, "h": 10}]},
                    {"id": "clear", "dst": [{"x": 240, "y": 500, "w": 10, "h": 10}]},
                    {"id": "lane", "dst": [{"x": 260, "y": 500, "w": 10, "h": 10}]},
                    {"id": "gg", "dst": [{"x": 0, "y": 0, "w": 300, "h": 100}]},
                    {"id": "jg", "dst": [{"x": 300, "y": 0, "w": 300, "h": 100}]},
                    {"id": "td", "stretch": 3, "dst": [{"x": 600, "y": 0, "w": 301, "h": 100}]}]}"#]),
        ),
        (
            "selection",
            skin_input(&[r#"{"type": 5, "w": 1920, "h": 1080,
                "source": [{"id": "strip", "path": "strip.png"}],
                "font": [{"id": "f", "path": "font.ttf"}],
                "image": [
                    {"id": "b0", "src": "strip", "x": 0, "w": 10, "h": 10},
                    {"id": "b1", "src": "strip", "x": 10, "w": 10, "h": 10},
                    {"id": "lamp", "src": "strip", "x": 20, "w": 10, "h": 10}],
                "imageset": [{"id": "set", "images": ["b0", "b1"]}],
                "value": [{"id": "lv", "src": "strip", "w": 100, "h": 10, "divx": 10, "digit": 2, "ref": 96},
                          {"id": "ex", "src": "strip", "w": 100, "h": 10, "divx": 10, "digit": 4, "ref": 71}],
                "text": [{"id": "t", "font": "f", "ref": 10}],
                "graph": [{"id": "rate", "src": "strip", "x": 30, "w": 10, "h": 10, "type": 147}],
                "slider": [{"id": "pos", "src": "strip", "x": 40, "w": 10, "h": 10, "type": 1, "angle": 2, "range": 300}],
                "songlist": {"id": "list", "center": 1,
                    "liston": [{"id": "set", "dst": [{"x": 0, "y": 700, "w": 400, "h": 40}]},
                               {"id": "set", "dst": [{"x": 20, "y": 650, "w": 400, "h": 40}]},
                               {"id": "set", "dst": [{"x": 0, "y": 600, "w": 400, "h": 40}]}],
                    "listoff": [{"id": "set", "dst": [{"x": 0, "y": 700, "w": 400, "h": 40}]},
                                {"id": "set", "dst": [{"x": 0, "y": 650, "w": 400, "h": 40}]},
                                {"id": "set", "dst": [{"x": 0, "y": 600, "w": 400, "h": 40}]}],
                    "text": [{"id": "t", "dst": [{"x": 50, "y": 10, "w": 300, "h": 20}]}],
                    "level": [{"id": "lv", "dst": [{"x": 360, "y": 10, "w": 10, "h": 10}]}],
                    "lamp": [{"id": "lamp", "dst": [{"x": 0, "y": 0, "w": 10, "h": 40}]}]},
                "destination": [
                    {"id": "list", "dst": [{"x": 0, "y": 0, "w": 0, "h": 0}]},
                    {"id": "ex", "op": [2], "dst": [{"x": 500, "y": 500, "w": 10, "h": 10}]},
                    {"id": "rate", "dst": [{"x": 500, "y": 400, "w": 100, "h": 10}]},
                    {"id": "pos", "dst": [{"x": 900, "y": 700, "w": 10, "h": 10}]},
                    {"id": "b0", "op": [21], "timer": 11, "dst": [{"x": 600, "y": 300, "w": 10, "h": 10}]}]}"#]),
        ),
        (
            "images",
            play_skin(
                r#""image": [
                    {"id": "s", "src": "strip", "w": 100, "h": 10, "divx": 10, "timer": 41, "cycle": 100},
                    {"id": "g", "src": "grid", "w": 8, "h": 8, "divx": 2, "divy": 2}],
                "destination": [
                    {"id": "s", "timer": 41, "dst": [{"x": 10, "y": 10, "w": 20, "h": 20}]},
                    {"id": "g", "blend": 2, "center": 7, "dst": [{"x": 50, "y": 10, "w": 8, "h": 8, "angle": 30}]}]"#,
            ),
        ),
        (
            "numbers",
            play_skin(
                r#""value": [
                    {"id": "ex", "src": "strip", "w": 100, "h": 10, "divx": 10, "digit": 4, "ref": 71},
                    {"id": "pg", "src": "strip", "w": 100, "h": 10, "divx": 10, "digit": 13, "ref": 110, "align": 2}],
                "destination": [
                    {"id": "ex", "timer": 41, "dst": [{"x": 10, "y": 500, "w": 10, "h": 10}]},
                    {"id": "pg", "timer": 41, "dst": [{"x": 10, "y": 600, "w": 10, "h": 10}]}]"#,
            ),
        ),
        (
            "text",
            play_skin(
                r#""text": [
                    {"id": "t", "font": "f", "size": 20, "ref": 10},
                    {"id": "c", "font": "f", "size": 20, "constantText": "seed", "align": 1, "overflow": 2}],
                "destination": [
                    {"id": "t", "timer": 41, "dst": [{"x": 400, "y": 900, "w": 300, "h": 20}]},
                    {"id": "c", "timer": 41, "dst": [{"x": 400, "y": 800, "w": 300, "h": 20}]}]"#,
            ),
        ),
        (
            "bitmap_text",
            skin_input(&[r#"{"type": 0, "w": 1920, "h": 1080,
                "font": [{"id": "b", "path": "font.fnt"}],
                "text": [
                    {"id": "c", "font": "b", "size": 16, "constantText": "ABl?", "align": 1},
                    {"id": "t", "font": "b", "size": 8, "ref": 10}],
                "destination": [
                    {"id": "c", "timer": 41, "dst": [{"x": 400, "y": 800, "w": 300, "h": 16}]},
                    {"id": "t", "timer": 41, "dst": [{"x": 400, "y": 900, "w": 300, "h": 8}]}]}"#]),
        ),
        (
            "tracks",
            play_skin(
                r#""image": [{"id": "g", "src": "grid", "w": 4, "h": 4}],
                "destination": [{"id": "g", "timer": 41, "loop": 100, "dst": [
                    {"time": 0, "x": 0, "y": 0, "w": 4, "h": 4, "acc": 2},
                    {"time": 100, "x": 100, "a": 128},
                    {"time": 200, "x": 0, "a": 255}]}]"#,
            ),
        ),
        (
            "ops",
            play_skin(
                r#""property": [{"name": "p", "item": [{"name": "x", "op": 900}]}],
                "image": [{"id": "g", "src": "grid", "w": 4, "h": 4}],
                "destination": [
                    {"id": "g", "op": [-233], "dst": [{"w": 4, "h": 4}]},
                    {"id": "g", "op": [232, 900], "dst": [{"w": 4, "h": 4}]},
                    {"id": "g", "op": [7777], "dst": [{"w": 4, "h": 4}]}]"#,
            ),
        ),
        (
            "offsets",
            play_skin(
                r#""offset": [{"name": "o", "id": 40, "x": true}],
                "image": [{"id": "g", "src": "grid", "w": 4, "h": 4}],
                "destination": [
                    {"id": "g", "offset": 40, "dst": [{"w": 4, "h": 4}]},
                    {"id": "g", "offsets": [4], "dst": [{"w": 4, "h": 4}]}]"#,
            ),
        ),
        (
            "choices_default",
            play_skin(
                r#""filepath": [{"name": "Look", "path": "*.png", "def": "GRID"}],
                "source": [{"id": "any", "path": "*.png"}],
                "image": [{"id": "i", "src": "any", "w": -1, "h": -1}],
                "destination": [{"id": "i", "stretch": 9, "dst": [{"w": 100, "h": 100}]}]"#,
            ),
        ),
        ("lanes", play_skin(&lanes_body())),
        (
            "shared_id_unselected",
            play_skin(
                r#""property": [{"name": "alt", "item": [{"name": "on", "op": 900}, {"name": "off", "op": 901}], "def": "on"}],
                "image": [{"id": "g0", "src": "grid", "w": 4, "h": 4}],
                "imageset": [{"id": "alt", "images": ["g0"]}],
                "judge": [
                    {"id": "j", "index": 0, "numbers": [],
                     "images": [{"id": "g0", "dst": [{"x": 600, "y": 500, "w": 80, "h": 20}]}]},
                    {"id": "alt", "index": 1, "images": [], "numbers": []}],
                "destination": [
                    {"id": "j", "dst": [{"w": 0, "h": 0}]},
                    {"id": "alt", "op": [901], "dst": [{"w": 10, "h": 10}]}]"#,
            ),
        ),
        (
            "shared_id_unaddressed",
            play_skin(
                r#""image": [{"id": "b", "src": "grid", "w": 4, "h": 4}],
                "judge": [{"id": {}}], "note": {"id": []},
                "destination": [{"id": "b", "dst": [{"w": 10, "h": 10}]}]"#,
            ),
        ),
        (
            "lanes_overlap",
            play_skin(&lanes_body_over(OVERLAPPING_LANES)),
        ),
        ("bar_groups", play_skin(&bar_groups_body())),
        ("paints", play_skin(&paints_body())),
        ("followers", play_skin(&followers_body())),
        ("trims", play_skin(&trims_body())),
        (
            "judge",
            play_skin(
                r#""image": [
                    {"id": "g0", "src": "grid", "w": 4, "h": 4}, {"id": "g1", "src": "grid", "x": 4, "w": 4, "h": 4},
                    {"id": "g2", "src": "grid", "y": 4, "w": 4, "h": 4}, {"id": "g3", "src": "grid", "x": 4, "y": 4, "w": 4, "h": 4}],
                "value": [
                    {"id": "ten", "src": "strip", "w": 100, "h": 10, "divx": 10, "digit": 4},
                    {"id": "eleven", "src": "strip", "w": 99, "h": 10, "divx": 11, "digit": 3}],
                "judge": [{"id": "j", "index": 0, "shift": true,
                    "images": [
                        {"id": "g0", "timer": 46, "dst": [{"x": 600, "y": 500, "w": 80, "h": 20}]},
                        {"id": "g1", "timer": 46, "dst": [{"x": 600, "y": 500, "w": 80, "h": 20}]},
                        {"id": "g2", "timer": 46, "dst": [{"x": 600, "y": 500, "w": 80, "h": 20}]},
                        {"id": "g3", "timer": 46, "dst": [{"x": 600, "y": 500, "w": 80, "h": 20}]},
                        {"id": "g3", "timer": 46, "dst": [{"x": 600, "y": 500, "w": 80, "h": 20}]},
                        {"id": "g3", "timer": 46, "dst": [{"x": 600, "y": 500, "w": 80, "h": 20}]},
                        {"id": "g0", "timer": 46, "dst": [{"x": 600, "y": 500, "w": 80, "h": 20}]}],
                    "numbers": [
                        {"id": "ten", "timer": 46, "dst": [{"x": 10, "y": 0, "w": 10, "h": 20}]},
                        {"id": "eleven", "timer": 46, "dst": [{"x": 10, "y": 0, "w": 10, "h": 20}]},
                        {"id": "ten", "timer": 46, "dst": [{"x": 10, "y": 0, "w": 10, "h": 20}]},
                        {"id": "ten", "dst": [{"x": 10, "y": 0, "w": 10, "h": 20}]},
                        {"id": "ten", "dst": [{"x": 10, "y": 0, "w": 10, "h": 20}]},
                        {"id": "ten", "dst": [{"x": 10, "y": 0, "w": 10, "h": 20}]},
                        {"id": "eleven", "timer": 46, "dst": [{"x": 10, "y": 0, "w": 10, "h": 20}]}]}],
                "destination": [{"id": "j", "dst": [{"w": 0, "h": 0}]}]"#,
            ),
        ),
        (
            "gauge",
            play_skin(
                r#""image": [
                    {"id": "n0", "src": "grid", "w": 4, "h": 4}, {"id": "n1", "src": "grid", "x": 4, "w": 4, "h": 4},
                    {"id": "n2", "src": "grid", "y": 4, "w": 4, "h": 4}, {"id": "n3", "src": "grid", "x": 4, "y": 4, "w": 4, "h": 4}],
                "gauge": {"id": "gg", "nodes": ["n0", "n1", "n2", "n3"], "parts": 50, "type": 3, "cycle": 100},
                "destination": [{"id": "gg", "dst": [{"x": 600, "y": 100, "w": 500, "h": 10}]}]"#,
            ),
        ),
        (
            "rates",
            play_skin(
                r#""image": [{"id": "g", "src": "grid", "w": 4, "h": 4}],
                "imageset": [
                    {"id": "kind", "images": ["g"], "ref": 40},
                    {"id": "first", "images": ["g"], "value": 40},
                    {"id": "byvalue", "images": ["g"], "value": 71, "ref": 40}],
                "value": [
                    {"id": "r102", "src": "strip", "w": 100, "h": 10, "divx": 10, "digit": 3, "ref": 102},
                    {"id": "r103", "src": "strip", "w": 100, "h": 10, "divx": 10, "digit": 2, "padding": 1, "value": "score_rate_afterdot"},
                    {"id": "r115", "src": "strip", "w": 100, "h": 10, "divx": 10, "digit": 3, "value": 115},
                    {"id": "r116", "src": "strip", "w": 100, "h": 10, "divx": 10, "digit": 2, "padding": 1, "value": 40, "ref": 116},
                    {"id": "r155", "src": "strip", "w": 100, "h": 10, "divx": 10, "digit": 3, "value": "score_rate2"},
                    {"id": "r156", "src": "strip", "w": 100, "h": 10, "divx": 10, "digit": 2, "padding": 1, "ref": 156}],
                "destination": [
                    {"id": "r102", "op": [42], "dst": [{"x": 10, "y": 100, "w": 10, "h": 10}]},
                    {"id": "r103", "op": [-42], "dst": [{"x": 10, "y": 120, "w": 10, "h": 10}]},
                    {"id": "r115", "op": [43, 43], "dst": [{"x": 10, "y": 140, "w": 10, "h": 10}]},
                    {"id": "r116", "draw": "!gauge_hard", "dst": [{"x": 10, "y": 160, "w": 10, "h": 10}]},
                    {"id": "r155", "op": ["gauge_ex"], "dst": [{"x": 10, "y": 180, "w": 10, "h": 10}]},
                    {"id": "r156", "op": [-1046], "dst": [{"x": 10, "y": 200, "w": 10, "h": 10}]},
                    {"id": "kind", "dst": [{"x": 100, "y": 100, "w": 4, "h": 4}]},
                    {"id": "first", "dst": [{"x": 100, "y": 120, "w": 4, "h": 4}]},
                    {"id": "byvalue", "dst": [{"x": 100, "y": 140, "w": 4, "h": 4}]}]"#,
            ),
        ),
        (
            "score figures",
            play_skin(
                r#""image": [{"id": "g", "src": "grid", "w": 4, "h": 4}],
                "graph": [
                    {"id": "s110", "src": "strip", "w": 40, "h": 4, "type": 110, "angle": 0},
                    {"id": "s111", "src": "strip", "w": 40, "h": 4, "type": 111},
                    {"id": "s112", "src": "strip", "w": 40, "h": 4, "type": 112, "angle": 0},
                    {"id": "s113", "src": "strip", "w": 40, "h": 4, "type": 113},
                    {"id": "s114", "src": "strip", "w": 40, "h": 4, "type": 114, "angle": 0},
                    {"id": "s115", "src": "strip", "w": 40, "h": 4, "type": 115}],
                "value": [
                    {"id": "b150", "src": "strip", "w": 100, "h": 10, "divx": 10, "digit": 5, "ref": 150},
                    {"id": "t151", "src": "strip", "w": 100, "h": 10, "divx": 10, "digit": 5, "value": "target_score2"},
                    {"id": "t121", "src": "strip", "w": 100, "h": 10, "divx": 10, "digit": 5, "ref": 121},
                    {"id": "d152", "src": "strip", "w": 100, "h": 10, "divx": 10, "digit": 5, "value": 152},
                    {"id": "d153", "src": "strip", "w": 100, "h": 10, "divx": 10, "digit": 5, "value": "diff_targetscore"},
                    {"id": "r122", "src": "strip", "w": 100, "h": 10, "divx": 10, "digit": 3, "ref": 122},
                    {"id": "r123", "src": "strip", "w": 100, "h": 10, "divx": 10, "digit": 2, "padding": 1, "ref": 123},
                    {"id": "r183", "src": "strip", "w": 100, "h": 10, "divx": 10, "digit": 3, "value": "best_rate"},
                    {"id": "r184", "src": "strip", "w": 100, "h": 10, "divx": 10, "digit": 2, "padding": 1, "ref": 184}],
                "destination": [
                    {"id": "s110", "dst": [{"x": 10, "y": 10, "w": 40, "h": 4}]},
                    {"id": "s111", "dst": [{"x": 60, "y": 10, "w": 4, "h": 40}]},
                    {"id": "s112", "dst": [{"x": 10, "y": 60, "w": 40, "h": 4}]},
                    {"id": "s113", "dst": [{"x": 70, "y": 10, "w": 4, "h": 40}]},
                    {"id": "s114", "dst": [{"x": 10, "y": 70, "w": 40, "h": 4}]},
                    {"id": "s115", "dst": [{"x": 80, "y": 10, "w": 4, "h": 40}]},
                    {"id": "b150", "dst": [{"x": 200, "y": 100, "w": 10, "h": 10}]},
                    {"id": "t151", "dst": [{"x": 200, "y": 120, "w": 10, "h": 10}]},
                    {"id": "t121", "dst": [{"x": 200, "y": 140, "w": 10, "h": 10}]},
                    {"id": "d152", "op": [201], "dst": [{"x": 200, "y": 160, "w": 10, "h": 10}]},
                    {"id": "d153", "op": [-225], "dst": [{"x": 200, "y": 180, "w": 10, "h": 10}]},
                    {"id": "r122", "timer": 351, "dst": [{"x": 200, "y": 200, "w": 10, "h": 10}]},
                    {"id": "r123", "timer": 352, "dst": [{"x": 200, "y": 220, "w": 10, "h": 10}]},
                    {"id": "r183", "op": [207], "dst": [{"x": 200, "y": 240, "w": 10, "h": 10}]},
                    {"id": "r184", "op": [227], "dst": [{"x": 200, "y": 260, "w": 10, "h": 10}]}]"#,
            ),
        ),
        (
            "play graphs",
            play_skin(
                r##""judgegraph": [{"id": "ng", "delay": 0}, {"id": "jg", "type": 1}],
                "bpmgraph": [{"id": "bg", "mainBPMColor": "#12ab34", "otherBPMColor": "ff00"}],
                "timingvisualizer": [{"id": "tv", "PRColor": "#20304080"}, {"id": "tw", "judgeWidthMillis": 1001}],
                "hiterrorvisualizer": [{"id": "he", "lineWidth": 6, "windowLength": 80, "alpha": 0.5}],
                "destination": [
                    {"id": "ng", "dst": [{"x": 10, "y": 10, "w": 300, "h": 100}]},
                    {"id": "jg", "dst": [{"x": 10, "y": 120, "w": 300, "h": 100}]},
                    {"id": "bg", "dst": [{"x": 10, "y": 230, "w": 300, "h": 100}]},
                    {"id": "tv", "dst": [{"x": 400, "y": 10, "w": 301, "h": 20}]},
                    {"id": "tw", "dst": [{"x": 400, "y": 40, "w": 301, "h": 20}]},
                    {"id": "he", "dst": [{"x": 400, "y": 70, "w": 406, "h": 50}]}]"##,
            ),
        ),
        (
            "readouts",
            play_skin(
                r#""image": [{"id": "g", "src": "grid", "w": 4, "h": 4}],
                "value": [
                    {"id": "b90", "src": "strip", "w": 100, "h": 10, "divx": 10, "digit": 3, "ref": 90},
                    {"id": "b91", "src": "strip", "w": 100, "h": 10, "divx": 10, "digit": 3, "value": "minbpm"},
                    {"id": "b160", "src": "strip", "w": 100, "h": 10, "divx": 10, "digit": 3, "value": 160},
                    {"id": "t161", "src": "strip", "w": 100, "h": 10, "divx": 10, "digit": 2, "value": "playtime_minute"},
                    {"id": "t162", "src": "strip", "w": 100, "h": 10, "divx": 10, "digit": 2, "padding": 1, "ref": 162},
                    {"id": "t163", "src": "strip", "w": 100, "h": 10, "divx": 10, "digit": 2, "value": 163},
                    {"id": "t164", "src": "strip", "w": 100, "h": 10, "divx": 10, "digit": 2, "value": "timeleft_second"},
                    {"id": "c14", "src": "strip", "w": 100, "h": 10, "divx": 10, "digit": 4, "value": "lanecover1"},
                    {"id": "c314", "src": "strip", "w": 100, "h": 10, "divx": 10, "digit": 4, "ref": 314},
                    {"id": "c315", "src": "strip", "w": 100, "h": 10, "divx": 10, "digit": 4, "value": "hidden1"},
                    {"id": "c316", "src": "strip", "w": 100, "h": 10, "divx": 10, "digit": 4, "value": 316},
                    {"id": "h10", "src": "strip", "w": 100, "h": 10, "divx": 10, "digit": 4, "value": "hispeed_lr2"},
                    {"id": "h310", "src": "strip", "w": 100, "h": 10, "divx": 10, "digit": 2, "ref": 310},
                    {"id": "h311", "src": "strip", "w": 100, "h": 10, "divx": 10, "digit": 2, "padding": 1, "value": "hispeed_afterdot"},
                    {"id": "d312", "src": "strip", "w": 100, "h": 10, "divx": 10, "digit": 4, "value": 312},
                    {"id": "d313", "src": "strip", "w": 100, "h": 10, "divx": 10, "digit": 4, "value": "duration_green"},
                    {"id": "v15", "src": "strip", "w": 100, "h": 10, "divx": 10, "digit": 3, "value": 15, "ref": 71},
                    {"id": "v131", "src": "strip", "w": 100, "h": 10, "divx": 10, "digit": 3, "ref": 131},
                    {"id": "v92", "src": "strip", "w": 100, "h": 10, "divx": 10, "digit": 3, "ref": 92}],
                "destination": [
                    {"id": "b90", "dst": [{"x": 10, "y": 100, "w": 10, "h": 10}]},
                    {"id": "b91", "dst": [{"x": 10, "y": 120, "w": 10, "h": 10}]},
                    {"id": "b160", "op": [271], "dst": [{"x": 10, "y": 140, "w": 10, "h": 10}]},
                    {"id": "t161", "dst": [{"x": 10, "y": 160, "w": 10, "h": 10}]},
                    {"id": "t162", "dst": [{"x": 10, "y": 180, "w": 10, "h": 10}]},
                    {"id": "t163", "dst": [{"x": 10, "y": 200, "w": 10, "h": 10}]},
                    {"id": "t164", "dst": [{"x": 10, "y": 220, "w": 10, "h": 10}]},
                    {"id": "c14", "dst": [{"x": 10, "y": 240, "w": 10, "h": 10}]},
                    {"id": "c314", "dst": [{"x": 10, "y": 260, "w": 10, "h": 10}]},
                    {"id": "c315", "dst": [{"x": 10, "y": 280, "w": 10, "h": 10}]},
                    {"id": "c316", "dst": [{"x": 10, "y": 300, "w": 10, "h": 10}]},
                    {"id": "h10", "dst": [{"x": 10, "y": 320, "w": 10, "h": 10}]},
                    {"id": "h310", "dst": [{"x": 10, "y": 340, "w": 10, "h": 10}]},
                    {"id": "h311", "dst": [{"x": 10, "y": 360, "w": 10, "h": 10}]},
                    {"id": "d312", "op": ["lift1_on"], "dst": [{"x": 10, "y": 380, "w": 10, "h": 10}]},
                    {"id": "d313", "dst": [{"x": 10, "y": 400, "w": 10, "h": 10}]},
                    {"id": "v15", "dst": [{"x": 10, "y": 420, "w": 10, "h": 10}]},
                    {"id": "v131", "dst": [{"x": 10, "y": 440, "w": 10, "h": 10}]},
                    {"id": "v92", "dst": [{"x": 10, "y": 460, "w": 10, "h": 10}]},
                    {"id": "g", "op": [270], "dst": [{"x": 100, "y": 100, "w": 4, "h": 4}]},
                    {"id": "g", "op": ["!lanecover1_changing"], "dst": [{"x": 100, "y": 120, "w": 4, "h": 4}]},
                    {"id": "g", "op": [271, "lanecover1_on"], "dst": [{"x": 100, "y": 140, "w": 4, "h": 4}]},
                    {"id": "g", "op": ["lift1_on"], "dst": [{"x": 100, "y": 160, "w": 4, "h": 4}]},
                    {"id": "g", "op": [-273], "dst": [{"x": 100, "y": 180, "w": 4, "h": 4}]}]"#,
            ),
        ),
        ("selectors", play_skin(&selectors_body())),
        ("digit_offsets", digit_offsets()),
        (
            "grade_anchors",
            play_skin(&grade_anchors_body(GRADE_ANCHORED)),
        ),
        (
            "gauge_max_still",
            play_skin(&large_gauge_body(r#""parts": 16384, "range": 0"#, 1)),
        ),
        (
            "gauge_max_flicker",
            play_skin(&large_gauge_body(
                r#""parts": 16383, "type": 3, "cycle": 100"#,
                1,
            )),
        ),
        (
            "gauge_shared",
            play_skin(&large_gauge_body(
                r#""parts": 8191, "type": 3, "cycle": 100"#,
                2,
            )),
        ),
        (
            "note_fallbacks",
            play_skin(&note_parts_body(
                &[
                    (
                        "note",
                        r#"["n0", "n1", "n2", "n3", "n4", "n5", "n6", "n7"]"#,
                    ),
                    (
                        "lnend",
                        r#"["e0", "e1", "e2", "e3", "e4", "e5", "e6", "e7"]"#,
                    ),
                    (
                        "lnbodyActive",
                        r#"["p", "p", "p", "p", "p", "p", "p", "p"]"#,
                    ),
                    ("lnactive", r#"[]"#),
                    (
                        "hcnbodyActive",
                        r#"["p", "p", "p", "p", "p", "p", "p", "p"]"#,
                    ),
                    (
                        "hcnbodyReactive",
                        r#"["p", "p", "p", "p", "p", "p", "p", "p"]"#,
                    ),
                    ("hcnbodyMiss", r#"["p", "p", "p", "p", "p", "p", "p", "p"]"#),
                    ("mine", r#"["", "", "", "", "", "", "", ""]"#),
                ],
                true,
            )),
        ),
    ]
}

/// A gauge of four nodes over `grid` with `fields`, drawn by `dsts`
/// destinations 20 px apart.
fn large_gauge_body(fields: &str, dsts: usize) -> String {
    let dsts: Vec<String> = (0..dsts)
        .map(|k| {
            format!(
                r#"{{"id": "gg", "dst": [{{"x": 600, "y": {}, "w": 500, "h": 10}}]}}"#,
                100 + 20 * k
            )
        })
        .collect();
    format!(
        r#""image": [
            {{"id": "n0", "src": "grid", "w": 4, "h": 4}}, {{"id": "n1", "src": "grid", "x": 4, "w": 4, "h": 4}},
            {{"id": "n2", "src": "grid", "y": 4, "w": 4, "h": 4}}, {{"id": "n3", "src": "grid", "x": 4, "y": 4, "w": 4, "h": 4}}],
        "gauge": {{"id": "gg", "nodes": ["n0", "n1", "n2", "n3"], {fields}}},
        "destination": [{}]"#,
        dsts.join(", ")
    )
}

/// PERFECT's grade for [`grade_anchors_body`]: the square image fitted
/// inside its destination (stretch 1) as it grows on `judge` over 100 ms,
/// following LIFT.
const GRADE_ANCHORED: &str = r#"{"id": "g", "timer": 46, "stretch": 1, "offsets": [3], "dst": [
    {"time": 0, "x": 600, "y": 500, "w": 80, "h": 20},
    {"time": 100, "x": 620, "w": 80, "h": 40}]}"#;
/// PERFECT's grade trimmed (stretch 3), which stays refused.
const GRADE_TRIMMED: &str =
    r#"{"id": "g", "timer": 46, "stretch": 3, "dst": [{"x": 600, "y": 500, "w": 80, "h": 20}]}"#;
/// PERFECT's grade fitted by its height, then by its width: a branch
/// change, which stays refused.
const GRADE_TURNING: &str = r#"{"id": "g", "timer": 46, "stretch": 1, "dst": [
    {"time": 0, "x": 600, "y": 500, "w": 80, "h": 20},
    {"time": 100, "w": 20, "h": 80}]}"#;

/// A shifting judge of `perfect` as PERFECT's grade, BAD's fitted grade
/// without a combo, and the full-gauge slot's fitted by width (stretch
/// 4), its bottom edge moved; PERFECT's two-digit combo, untimed, stands
/// in for the full-gauge slot's.
fn grade_anchors_body(perfect: &str) -> String {
    let none = r#"{"id": "none", "dst": []}"#;
    let fitted = |stretch: u8| {
        format!(
            r#"{{"id": "g", "timer": 46, "stretch": {stretch}, "dst": [{{"x": 600, "y": 500, "w": 80, "h": 20}}]}}"#
        )
    };
    format!(
        r#""image": [{{"id": "g", "src": "grid", "w": 4, "h": 4}}],
        "value": [{{"id": "c", "src": "strip", "w": 100, "h": 10, "divx": 10, "digit": 2}}],
        "judge": [{{"id": "j", "index": 0, "shift": true,
            "images": [{perfect}, {none}, {none}, {bad}, {none}, {none}, {full}],
            "numbers": [{{"id": "c", "dst": [{{"x": 10, "y": 0, "w": 10, "h": 20}}]}},
                {none}, {none}, {none}, {none}, {none}, {none}]}}],
        "destination": [{{"id": "j", "dst": [{{"w": 0, "h": 0}}]}}]"#,
        bad = fitted(1),
        full = fitted(4),
    )
}

/// Digit offsets: the EX score's four cells moved by rows a choice and an
/// included file insert, the perfect count's cell grown in its aspect
/// under stretch 1, and a combo's second cell moved.
fn digit_offsets() -> Vec<u8> {
    let entry = r#"{"type": 0, "w": 1920, "h": 1080,
        "source": [{"id": "strip", "path": "strip.png"}, {"id": "grid", "path": "grid.png"}],
        "image": [{"id": "g", "src": "grid", "w": 4, "h": 4}],
        "value": [
            {"id": "ex", "src": "strip", "w": 100, "h": 10, "divx": 10, "digit": 4, "ref": 71,
             "offset": [{"x": 1}, {"if": [-901], "value": {"y": 2}},
                        {"if": [-901], "values": {"include": "i1.json"}}]},
            {"id": "pg", "src": "strip", "w": 100, "h": 10, "divx": 10, "digit": 1, "ref": 110,
             "offset": {"w": 10, "h": 10}},
            {"id": "c", "src": "strip", "w": 100, "h": 10, "divx": 10, "digit": 3,
             "offset": [{}, {"x": 2}, {}]}],
        "judge": [{"id": "j", "index": 0, "shift": true,
            "images": [{"id": "g", "timer": 46, "dst": [{"x": 600, "y": 500, "w": 80, "h": 20}]}],
            "numbers": [{"id": "c", "timer": 46, "dst": [{"x": 10, "y": 0, "w": 10, "h": 20}]}]}],
        "destination": [
            {"id": "ex", "timer": 41, "dst": [{"x": 10, "y": 500, "w": 10, "h": 10}]},
            {"id": "pg", "stretch": 1, "dst": [{"x": 10, "y": 600, "w": 10, "h": 10}]},
            {"id": "j", "dst": [{"w": 0, "h": 0}]}]}"#;
    skin_input(&[entry, r#"[{"x": -1, "w": 2, "h": 2}, {"y": 1}]"#])
}

/// The EX score on one 10×10 cell of `strip`, its digit offset table
/// `offset`, `stretch` the destination's fields before its keys.
fn digit_offset_body(offset: &str, stretch: &str) -> String {
    format!(
        r#""value": [{{"id": "ex", "src": "strip", "w": 100, "h": 10, "divx": 10, "digit": 1,
            "ref": 71, "offset": {offset}}}],
        "destination": [{{"id": "ex", {stretch}"dst": [{{"x": 10, "y": 500, "w": 10, "h": 10}}]}}]"#
    )
}

/// Eight includes of one file of 8,193 rows: 65,544 resolved rows, past
/// the cap, in under 64 KiB.
fn digit_offset_rows_limit() -> Vec<u8> {
    let rows = vec!["{}"; 8_193].join(",");
    let includes = [r#"{"include": "i1.json"}"#; 8].join(", ");
    let entry = format!(
        r#"{{"type": 0, "w": 1920, "h": 1080,
            "source": [{{"id": "strip", "path": "strip.png"}}], {}}}"#,
        digit_offset_body(&format!("[{includes}]"), "")
    );
    skin_input(&[&entry, &format!("[{rows}]")])
}

/// The twelve part arrays of a note member.
const PART_FIELDS: [&str; 12] = [
    "note",
    "lnstart",
    "lnend",
    "lnbody",
    "lnactive",
    "mine",
    "hcnstart",
    "hcnend",
    "hcnbody",
    "hcnactive",
    "hcndamage",
    "hcnreactive",
];

/// The eight lanes' destinations: keys 50 wide from 100, the scratch
/// (source lane 7) 80 wide at 20, all from y 200, 600 tall.
/// [`lanes_body`] with `rects` for the lanes.
fn lanes_body_over(rects: &str) -> String {
    lanes_body().replace(&lane_dsts(), rects)
}

/// Overlapping and coincident keys: key 0 over key 1, keys 2 and 3 on
/// one column, keys 4 and 5 swapped in x; the scratch beside them.
const OVERLAPPING_LANES: &str = r#"{"x": 100, "y": 200, "w": 70, "h": 600},
    {"x": 150, "y": 200, "w": 50, "h": 600}, {"x": 200, "y": 200, "w": 50, "h": 600},
    {"x": 200, "y": 200, "w": 50, "h": 600}, {"x": 350, "y": 200, "w": 50, "h": 600},
    {"x": 300, "y": 200, "w": 50, "h": 600}, {"x": 400, "y": 200, "w": 50, "h": 600},
    {"x": 20, "y": 200, "w": 80, "h": 600}"#;

/// The scratch reaching one pixel into the first key.
const SCRATCH_INTO_KEY: &str = r#"{"x": 100, "y": 200, "w": 50, "h": 600},
    {"x": 150, "y": 200, "w": 50, "h": 600}, {"x": 200, "y": 200, "w": 50, "h": 600},
    {"x": 250, "y": 200, "w": 50, "h": 600}, {"x": 300, "y": 200, "w": 50, "h": 600},
    {"x": 350, "y": 200, "w": 50, "h": 600}, {"x": 400, "y": 200, "w": 50, "h": 600},
    {"x": 20, "y": 200, "w": 81, "h": 600}"#;

fn lane_dsts() -> String {
    let mut lanes: Vec<String> = (0..7)
        .map(|i| format!(r#"{{"x": {}, "y": 200, "w": 50, "h": 600}}"#, 100 + 50 * i))
        .collect();
    lanes.push(r#"{"x": 20, "y": 200, "w": 80, "h": 600}"#.to_owned());
    lanes.join(", ")
}

/// The lanes alone over one 4×4 part image `p` (`gone` names a source
/// that does not exist), every part array eight `p`s but those `edits` replace or add;
/// sized 20 per lane when `sized`.
fn note_parts_body(edits: &[(&str, &str)], sized: bool) -> String {
    let eight = format!("[{}]", [r#""p""#; 8].join(", "));
    let mut fields: Vec<(String, String)> = PART_FIELDS
        .iter()
        .map(|f| ((*f).to_owned(), eight.clone()))
        .collect();
    for &(field, list) in edits {
        match fields.iter_mut().find(|(f, _)| f == field) {
            Some(slot) => slot.1 = list.to_owned(),
            None => fields.push((field.to_owned(), list.to_owned())),
        }
    }
    let lists: Vec<String> = fields
        .iter()
        .map(|(f, l)| format!(r#""{f}": {l}"#))
        .collect();
    let size = if sized {
        r#""size": [20, 20, 20, 20, 20, 20, 20, 20], "#
    } else {
        ""
    };
    format!(
        r#""image": [{{"id": "p", "src": "grid", "w": 4, "h": 4}},
                     {{"id": "gone", "src": "nosuch", "w": 4, "h": 4}}],
            "note": {{"id": "notes", {}, {size}"dst": [{}]}},
            "destination": [{{"id": "notes", "dst": [{{"w": 0, "h": 0}}]}}]"#,
        lists.join(", "),
        lane_dsts()
    )
}

/// Image selection, generated: groups of the grid's four frames by the
/// gauge's type, the cover's switch, no property and past their frames;
/// image sets with a hole, an undefined id, a wider image and a repeat,
/// by each supported selector; and sets by image indices 508-515, which
/// the model cannot read.
fn selectors_body() -> String {
    let group = |id: &str, fields: &str| {
        format!(
            r#"{{"id": "{id}", "src": "grid", "w": 8, "h": 8, "divx": 2, "divy": 2,
                "timer": 41, "cycle": 100{fields}}}"#
        )
    };
    let groups = [
        ("q40", r#", "len": 2, "ref": 40"#),
        ("q330", r#", "len": 2, "ref": 330"#),
        ("qnull", r#", "len": 4"#),
        ("qnever", r#", "len": 5, "ref": 40"#),
    ];
    let sets: Vec<(String, String)> = [
        ("v71", r#""value": 71"#),
        ("v110", r#""value": 110"#),
        ("r40", r#""ref": 40"#),
        ("r331", r#""ref": 331"#),
        ("r332", r#""value": 40, "ref": 332"#),
    ]
    .into_iter()
    .map(|(id, f)| (id.to_owned(), f.to_owned()))
    .chain((508..=515).map(|r| (format!("r{r}"), format!(r#""ref": {r}"#))))
    .collect();
    let images: Vec<String> = groups
        .iter()
        .map(|(id, f)| group(id, f))
        .chain([
            r#"{"id": "a", "src": "grid", "w": 4, "h": 4}"#.to_owned(),
            r#"{"id": "b", "src": "grid", "x": 4, "w": 4, "h": 4}"#.to_owned(),
            r#"{"id": "wide", "src": "grid", "y": 4, "w": 8, "h": 4}"#.to_owned(),
        ])
        .collect();
    let imagesets: Vec<String> = sets
        .iter()
        .map(|(id, f)| {
            format!(r#"{{"id": "{id}", "images": ["a", "b", null, "none", "wide", "a"], {f}}}"#)
        })
        .collect();
    let dsts: Vec<String> = groups
        .iter()
        .map(|(id, _)| (*id).to_owned())
        .chain(sets.iter().map(|(id, _)| id.clone()))
        .enumerate()
        .map(|(i, id)| {
            format!(
                r#"{{"id": "{id}", "stretch": 1, "dst": [{{"x": {}, "y": 700, "w": 8, "h": 4}}]}}"#,
                10 + 20 * i
            )
        })
        .collect();
    format!(
        r#""image": [{}], "imageset": [{}], "destination": [{}]"#,
        images.join(", "),
        imagesets.join(", "),
        dsts.join(", ")
    )
}

/// The bar line group of [`lanes_body`].
const LANES_GROUP: &str =
    r#""group": [{"id": "bar", "dst": [{"x": 20, "y": 200, "w": 430, "h": 2}]}]"#;

/// [`lanes_body`] with four bar line groups: the plain one; an added,
/// translucent one following LIFT on the play timer over an image of two
/// frames whose `len` and `ref` (500) are unused; a turned one while
/// SUDDEN+ is on; and one of an undefined image, dropped.
fn bar_groups_body() -> String {
    lanes_body()
        .replace(
            r#"{"id": "cv", "src": "grid", "x": 4, "w": 4, "h": 4}],"#,
            r#"{"id": "cv", "src": "grid", "x": 4, "w": 4, "h": 4},
               {"id": "anim", "src": "grid", "w": 4, "h": 4, "divx": 2, "cycle": 100, "len": 2, "ref": 500}],"#,
        )
        .replace(
            LANES_GROUP,
            r#""group": [
                {"id": "bar", "dst": [{"x": 20, "y": 200, "w": 430, "h": 2}]},
                {"id": "anim", "blend": 2, "offset": 3, "timer": 41, "dst": [{"x": 20, "y": 199, "w": 430, "h": 4, "a": 128}]},
                {"id": "bar", "op": [271], "dst": [{"x": 100, "y": 198, "w": 50, "h": 6, "angle": 10}]},
                {"id": "nope", "dst": [{"x": 0, "y": 0, "w": 1, "h": 1}]}]"#,
        )
}

/// [`lanes_body`] with one bar line group past the cap.
fn bar_group_limit_body() -> String {
    // Empty records: the count is refused before any record is read.
    let groups = vec!["{}"; skin_model::MAX_BAR_GROUPS + 1].join(",");
    lanes_body().replace(LANES_GROUP, &format!(r#""group": [{groups}]"#))
}

/// [`lanes_body`] with what follows the covers, each id repeated: an image
/// beside the lanes following SUDDEN+, a number following LIFT, and a
/// judge whose grade follows LIFT, its relative combo taking 3 and 4
/// without motion of its own; HIDDEN+ keeps 3 and 5 as its own.
fn followers_body() -> String {
    lanes_body()
        .replace(
            r#"{"id": "cv", "src": "grid", "x": 4, "w": 4, "h": 4}],"#,
            r#"{"id": "cv", "src": "grid", "x": 4, "w": 4, "h": 4},
               {"id": "f", "src": "grid", "w": 4, "h": 4}],
            "value": [
                {"id": "num", "src": "strip", "w": 100, "h": 10, "divx": 10, "digit": 2, "ref": 71},
                {"id": "ten", "src": "strip", "w": 100, "h": 10, "divx": 10, "digit": 4}],
            "judge": [{"id": "j", "index": 0,
                "images": [{"id": "f", "timer": 46, "offsets": [3, 3], "dst": [{"x": 600, "y": 500, "w": 80, "h": 20}]}],
                "numbers": [{"id": "ten", "timer": 46, "offset": 3, "offsets": [4, 3, 4], "dst": [{"x": 10, "y": 0, "w": 10, "h": 20}]}]}],"#,
        )
        .replace(
            r#"{"id": "hid", "dst""#,
            r#"{"id": "f", "offsets": [4, 4], "dst": [{"x": 500, "y": 300, "w": 4, "h": 4}]},
                {"id": "num", "offset": 3, "offsets": [3], "dst": [{"x": 500, "y": 400, "w": 10, "h": 10}]},
                {"id": "j", "dst": [{"w": 0, "h": 0}]},
                {"id": "hid", "offsets": [3, 5, 3], "dst""#,
        )
}

/// [`lanes_body`] with LIFT's and HIDDEN+'s paint trimmed every way: LIFT
/// split in two at the fixed line, a fit-width LIFT gated away by its
/// unstretched destination below its line, a linked line following
/// SUDDEN+ as well, a negative line; HIDDEN+ fading, at a fixed line and
/// listing its offsets again.
fn trims_body() -> String {
    let body = lanes_body();
    let at = body.find(r#""liftCover""#).unwrap_or(body.len());
    format!(
        r#"{}"liftCover": [
                {{"id": "lc", "src": "grid", "x": 4, "y": 4, "w": 4, "h": 4, "disapearLine": 200}},
                {{"id": "lx", "src": "grid", "x": 4, "y": 4, "w": 4, "h": 4, "disapearLine": 990}},
                {{"id": "ll", "src": "grid", "x": 4, "y": 4, "w": 4, "h": 4, "disapearLine": 120, "isDisapearLineLinkLift": true}},
                {{"id": "ln", "src": "grid", "x": 4, "y": 4, "w": 4, "h": 4, "disapearLine": -5}}],
            "hiddenCover": [
                {{"id": "hid", "src": "grid", "y": 4, "w": 4, "h": 4, "disapearLine": 200}},
                {{"id": "hf", "src": "grid", "y": 4, "w": 4, "h": 4, "disapearLine": 150, "isDisapearLineLinkLift": false}}],
            "destination": [
                {{"id": "notes", "dst": [{{"w": 0, "h": 0}}]}},
                {{"id": "cv", "offset": 4, "dst": [{{"x": 20, "y": 800, "w": 430, "h": 600}}]}},
                {{"id": "lc", "dst": [{{"x": 20, "y": 0, "w": 215, "h": 200}}]}},
                {{"id": "lc", "dst": [{{"x": 235, "y": 0, "w": 215, "h": 200}}]}},
                {{"id": "lx", "stretch": 4, "dst": [{{"x": 20, "y": 970, "w": 40, "h": 10}}]}},
                {{"id": "ll", "offset": 4, "dst": [{{"x": 20, "y": 0, "w": 430, "h": 200}}]}},
                {{"id": "ln", "dst": [{{"x": 20, "y": 0, "w": 430, "h": 200}}]}},
                {{"id": "hid", "dst": [{{"time": 0, "x": 20, "y": -400, "w": 430, "h": 600, "a": 255}}, {{"time": 1000, "a": 0}}]}},
                {{"id": "hf", "dst": [{{"x": 20, "y": -400, "w": 430, "h": 600}}]}},
                {{"id": "hid", "offsets": [3, 5], "dst": [{{"x": 20, "y": -400, "w": 430, "h": 600}}]}}]"#,
        body.get(..at).unwrap_or_default()
    )
}

/// [`lanes_body`] with SUDDEN+ painted four ways between LIFT and HIDDEN+:
/// a split image, an additive one overhanging the lanes, a type-4 slider
/// and an image set chosen by the gauge's percent; and a type-6 slider,
/// the progress, moving right.
fn paints_body() -> String {
    let body = lanes_body();
    let at = body.find(r#""destination""#).unwrap_or(body.len());
    format!(
        r#"{}"slider": [{{"id": "sl", "src": "grid", "x": 4, "w": 4, "h": 4, "type": 4, "angle": 2, "range": 600}},
                       {{"id": "pg", "src": "grid", "x": 4, "w": 4, "h": 4, "type": 6, "angle": 1, "range": 400}}],
            "imageset": [{{"id": "cs", "images": ["cv", "p"], "value": 110}}],
            "destination": [
                {{"id": "notes", "dst": [{{"w": 0, "h": 0}}]}},
                {{"id": "lc", "dst": [{{"x": 20, "y": 0, "w": 430, "h": 200}}]}},
                {{"id": "cv", "offset": 4, "dst": [{{"x": 20, "y": 800, "w": 215, "h": 600}}]}},
                {{"id": "cv", "offset": 4, "blend": 2, "dst": [{{"x": 0, "y": 700, "w": 500, "h": 300}}]}},
                {{"id": "sl", "dst": [{{"x": 235, "y": 800, "w": 215, "h": 600}}]}},
                {{"id": "cs", "offset": 4, "dst": [{{"x": 20, "y": 760, "w": 430, "h": 40}}]}},
                {{"id": "hid", "dst": [{{"x": 20, "y": -400, "w": 430, "h": 600}}]}},
                {{"id": "pg", "dst": [{{"x": 500, "y": 40, "w": 20, "h": 20}}]}}]"#,
        body.get(..at).unwrap_or_default()
    )
}

/// Lanes of `grid` parts over x 20..450, y 200..800, with a bar line
/// group on their bottom edge, SUDDEN+'s paint, LIFT and HIDDEN+.
fn lanes_body() -> String {
    let eight = [r#""p""#; 8].join(", ");
    let lists = PART_FIELDS
        .map(|f| format!(r#""{f}": [{eight}]"#))
        .join(", ");
    format!(
        r#""image": [{{"id": "p", "src": "grid", "w": 4, "h": 4}},
                     {{"id": "bar", "src": "grid", "y": 4, "w": 4, "h": 1}},
                     {{"id": "cv", "src": "grid", "x": 4, "w": 4, "h": 4}}],
            "note": {{"id": "notes", {lists}, "size": [20, 20, 20, 20, 20, 20, 20, 20], "dst": [{}],
                     {LANES_GROUP}}},
            "liftCover": [{{"id": "lc", "src": "grid", "x": 4, "y": 4, "w": 4, "h": 4, "disapearLine": 200}}],
            "hiddenCover": [{{"id": "hid", "src": "grid", "y": 4, "w": 4, "h": 4, "disapearLine": 200}}],
            "destination": [
                {{"id": "notes", "dst": [{{"w": 0, "h": 0}}]}},
                {{"id": "cv", "offset": 4, "dst": [{{"x": 20, "y": 800, "w": 430, "h": 600}}]}},
                {{"id": "lc", "dst": [{{"x": 20, "y": 0, "w": 430, "h": 200}}]}},
                {{"id": "hid", "dst": [{{"x": 20, "y": -400, "w": 430, "h": 600}}]}}]"#,
        lane_dsts()
    )
}

/// A header pass of 600 includes; the configured pass makes them too, then
/// fails on a missing file, so the pass after it starts from a partly
/// filled arena and counts that are only right if they start again.
fn configured_fails_entry() -> String {
    let includes = vec![r#"{"include": "i1.json"}"#; 600].join(",");
    format!(
        r#"{{"type": 0, "property": [{{"name": "m", "item": [{{"op": 901}}]}}, {includes},
        {{"if": 901, "values": {{"include": "none.json"}}}}]}}"#
    )
}

/// A `skin_png` input: format `kind` (an index into its formats), width
/// bytes, height byte (its low bit for a file past the full-decode cap),
/// the ask to cancel at, flags, then sample bytes.
fn png_spec(kind: u8, width: u16, height: u8, cancel_at: u8, flags: u8) -> Vec<u8> {
    let [lo, hi] = width.to_le_bytes();
    let mut v = vec![kind, lo, hi, height, cancel_at, flags];
    v.extend_from_slice(&[
        3, 200, 17, 255, 0, 128, 129, 64, 1, 254, 77, 9, 33, 190, 5, 250,
    ]);
    v
}

/// A `skin_cim` input: `content` wrapped as `wrap` says.
fn cim_seed(wrap: crate::CimWrap, content: &[u8]) -> Vec<u8> {
    [&[wrap.byte()][..], content].concat()
}

/// `skin_cim` seeds: each format small and whole (each 40×36, past one
/// cell of 32 so the cell is cut from it); streams cut short, past their
/// pixels, with a byte after them and short of their pixels; a file that
/// is no zlib stream; an unknown format; and headers past the side and
/// full-decode texel caps.
#[must_use]
pub fn skin_cims() -> Vec<Seed> {
    use crate::{CimWrap, cim_content};
    let (w, h) = (40_u32, 36_u32);
    let samples = |n: usize| -> Vec<u8> {
        (0..w * h * u32::try_from(n).expect("a size"))
            .map(|i| u8::try_from((i * 37 + i / 7) % 256).expect("a byte"))
            .collect()
    };
    let whole =
        |code: u32, n: usize| cim_seed(CimWrap::Zlib, &cim_content(w, h, code, &samples(n)));
    let rgb = cim_content(w, h, 3, &samples(3));
    vec![
        ("alpha", whole(1, 1)),
        ("luminance_alpha", whole(2, 2)),
        ("rgb888", whole(3, 3)),
        ("rgba8888", whole(4, 4)),
        ("rgb565", whole(5, 2)),
        ("rgba4444", whole(6, 2)),
        ("cut", cim_seed(CimWrap::Cut, &rgb)),
        ("trailing", cim_seed(CimWrap::Trailing, &rgb)),
        (
            "overrun",
            cim_seed(CimWrap::Zlib, &[&rgb[..], &[0]].concat()),
        ),
        ("short", cim_seed(CimWrap::Zlib, &rgb[..rgb.len() - 1])),
        ("raw", cim_seed(CimWrap::Raw, &rgb)),
        (
            "format",
            cim_seed(CimWrap::Zlib, &cim_content(1, 1, 7, &[0; 4])),
        ),
        (
            "wide",
            cim_seed(CimWrap::Zlib, &cim_content(16_385, 1, 1, &[])),
        ),
        (
            "texels",
            cim_seed(CimWrap::Zlib, &cim_content(4_096, 3_073, 1, &[])),
        ),
    ]
}

/// `skin_png` seeds: each format small and decoded whole; files past the
/// full-decode cap, decoded in bands, in narrow formats so each stays
/// quick; a bad CRC after the image data, whole and in bands; an extra
/// empty image data chunk; and builds cancelled at an early and a late
/// ask.
#[must_use]
pub fn skin_pngs() -> Vec<Seed> {
    vec![
        ("grey8", png_spec(0, 61, 106, 0, 0)),
        ("grey16", png_spec(1, 61, 106, 0, 0)),
        ("grey_alpha8", png_spec(2, 61, 106, 0, 0)),
        ("rgb8", png_spec(3, 61, 106, 0, 0)),
        ("rgb16_trns", png_spec(4, 61, 106, 0, 0)),
        ("rgba8", png_spec(5, 61, 106, 0, 0)),
        ("rgba16", png_spec(6, 61, 106, 0, 0)),
        ("indexed8_trns", png_spec(7, 61, 106, 0, 0)),
        ("grey1_trns", png_spec(8, 61, 106, 0, 0)),
        ("banded_grey1", png_spec(8, 3_328, 1, 0, 0)),
        ("banded_indexed8", png_spec(7, 0, 3, 0, 5)),
        ("bad_text", png_spec(5, 61, 106, 0, 3)),
        ("banded_bad_text", png_spec(8, 3_328, 1, 0, 3)),
        ("cancelled_early", png_spec(8, 3_328, 1, 1, 0)),
        ("cancelled_late", png_spec(8, 3_328, 1, 190, 0)),
        // Past the full-decode cap in the widest format, with a text chunk
        // and an extra empty image data chunk, its second build cancelled
        // late: generating it texel by texel ran past the fuzzer's time
        // limit (#773).
        (
            "cancelled_rgba16",
            vec![6, 61, 0, 1, 254, 77, 9, 33, 190, 5, 250],
        ),
    ]
}
