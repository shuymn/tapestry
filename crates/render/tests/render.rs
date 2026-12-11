mod common;

use bms_model::{Chart, ChartBuilder, Speed, TimeUs};
use common::{MS, input, lane, note_center, view, warp, white_rows};
use eval::{JudgeEvent, JudgeEventKind};
use render::text::MenuText;
use render::{Blend, PlaySkin, Renderer, SimpleSkin, Sprite, SpriteBatch};
use rules::Judgment;
use skin_model::{FrameReadouts, Gain, LaneView};

const LANE_7: u32 = 448;
const LANE_5: u32 = 362;

#[track_caller]
fn assert_row(pixels: &[u8], x: u32, expected: f64) -> f64 {
    let got = note_center(pixels, x);
    assert!(
        (got - expected).abs() <= 1.0,
        "note at row {got}, expected {expected}"
    );
    got
}

fn draw(r: &mut Renderer, now_us: i64, offset_ms: i64) -> Vec<u8> {
    let v = view(0, 0);
    let timing = r
        .frame(&input(&v, TimeUs(now_us), TimeUs(offset_ms * MS), &[]))
        .unwrap();
    assert!(timing.presented());
    assert_eq!(timing.dropped, 0);
    r.read_back()
}

fn bpm_change_chart() -> Chart {
    ChartBuilder::new(120_000)
        .bpm(TimeUs(1_500 * MS), 240_000)
        .tap(lane(7), TimeUs(1_750 * MS))
        .build()
        .unwrap()
}

#[test]
fn note_is_drawn_where_the_playhead_says() {
    let mut r = warp(&bpm_change_chart());
    let mut checked = 0;
    for (now, row) in [(1_430, 249.78), (1_530, 383.11), (1_730, 738.67)] {
        assert_row(&draw(&mut r, now * MS, 20), LANE_7, row);
        checked += 1;
    }
    assert_eq!(checked, 3);
}

#[test]
fn bpm_change_speeds_notes_up_without_a_jump() {
    let mut r = warp(&bpm_change_chart());
    let cases = [
        (1_450_000, 249.78),
        (1_499_000, 293.33),
        (1_500_000, 294.22),
        (1_501_000, 296.0),
        (1_550_000, 383.11),
    ];
    let rows: Vec<f64> = cases
        .iter()
        .map(|&(now, row)| assert_row(&draw(&mut r, now, 0), LANE_7, row))
        .collect();
    assert_eq!(rows.len(), 5);
    assert!(rows[3] - rows[1] < 4.0, "{rows:?}");
    let before = rows[2] - rows[0];
    let after = rows[4] - rows[2];
    assert!(before > 40.0);
    assert!((after / before - 2.0).abs() < 0.1, "{before} then {after}");
}

fn presented(covers: game::Covers) -> (LaneView, FrameReadouts) {
    let options = game::PlayOptions::new(game::HiSpeedSettings::default(), covers).unwrap();
    let snapshot = game::adjustment::PresentationSnapshot {
        options,
        hispeed: game::Ratio::new(16, 5),
        target: None,
        display_offset_us: 0,
        adjusting: false,
        generation: 0,
        sequence: 1,
        epoch: 0,
        scratch: game::ScratchInput::NONE,
    };
    let bpm = Some(game::Ratio::integer(150));
    let refs = game::References::all(game::Ratio::integer(150));
    render::presentation::frame(&snapshot, bpm, Some(refs), Speed::NORMAL, true)
}

fn sudden(amount: u16) -> game::Covers {
    game::Covers {
        sudden: game::Cover { amount, on: true },
        ..game::Covers::default()
    }
}

#[test]
fn a_note_travels_500_ms_at_3_2() {
    let chart = ChartBuilder::new(150_000)
        .tap(lane(7), TimeUs(1_000 * MS))
        .build()
        .unwrap();
    let mut r = warp(&chart);
    let v = view(0, 0);
    let shown = |r: &mut Renderer, now_ms: i64, covers: game::Covers| {
        let (lanes, readouts) = presented(covers);
        let f = render::FrameInput {
            lanes,
            readouts,
            ..input(&v, TimeUs(now_ms * MS), TimeUs(0), &[])
        };
        let timing = r.frame(&f).unwrap();
        assert!(timing.presented());
        r.read_back()
    };
    let open = game::Covers::default();
    assert_eq!(
        white_rows(&shown(&mut r, 494, open), LANE_7),
        Vec::<u32>::new()
    );
    let top = shown(&mut r, 500, open);
    assert_row(&top, LANE_7, 208.0);
    assert!(white_rows(&top, LANE_7).len() <= 6);
    assert_row(&shown(&mut r, 1_000, open), LANE_7, 738.67);

    assert_row(&shown(&mut r, 575, open), LANE_7, 285.33);
    let covered = shown(&mut r, 575, sudden(250));
    assert_eq!(white_rows(&covered, LANE_7), Vec::<u32>::new());
    let grey = common::rgb_at(&covered, common::WIDTH, (LANE_7, 285));
    assert!(grey.iter().all(|&c| (15..=45).contains(&c)), "{grey:?}");

    for now in [500, 575, 1_000] {
        assert_eq!(
            white_rows(&shown(&mut r, now, sudden(1_000)), LANE_7),
            Vec::<u32>::new(),
            "{now}"
        );
    }
}

#[test]
fn the_native_line_shows_the_presented_values() {
    let chart = ChartBuilder::new(150_000).build().unwrap();
    let mut skin = SimpleSkin::new();
    skin.prepare_attempt(&chart, None, bms_model::LnMode::Ln)
        .unwrap();
    let v = view(0, 0);
    let (lanes, readouts) = presented(sudden(250));
    let f = render::FrameInput {
        lanes,
        readouts,
        ..input(&v, TimeUs(0), TimeUs(0), &[])
    };
    let mut batch = SpriteBatch::with_capacity(4_096);
    skin.build(&f, &mut batch).unwrap();
    let line = "HI-SPEED 3.20 FLOATING  GREEN 300 (TARGET 300)  SUDDEN+ 250  LIFT OFF  HIDDEN+ OFF";
    let glyphs = batch
        .blended(Blend::Alpha)
        .filter(|s| s.rect[1] == 1_040.0 && s.rect[3] == 14.0)
        .count();
    assert_eq!(glyphs, line.bytes().filter(|&c| c != b' ').count());
}

#[test]
fn stop_freezes_notes() {
    let chart = ChartBuilder::new(120_000)
        .stop(TimeUs(1_000 * MS), TimeUs(500 * MS))
        .tap(lane(7), TimeUs(1_600 * MS))
        .build()
        .unwrap();
    let mut r = warp(&chart);
    let cases = [
        (950_000, 605.33),
        (999_000, 648.89),
        (1_000_000, 649.78),
        (1_001_000, 649.78),
        (1_250_000, 649.78),
        (1_499_000, 649.78),
        (1_500_000, 649.78),
        (1_501_000, 650.67),
        (1_550_000, 694.22),
    ];
    let mut frozen = Vec::new();
    let mut rows = Vec::new();
    for (now, row) in cases {
        let pixels = draw(&mut r, now, 0);
        rows.push(assert_row(&pixels, LANE_7, row));
        if (1_000_000..=1_500_000).contains(&now) {
            frozen.push(white_rows(&pixels, LANE_7));
        }
    }
    assert_eq!(frozen.len(), 5);
    assert!(!frozen[0].is_empty());
    assert!(frozen.iter().all(|r| *r == frozen[0]));
    assert!(
        rows[2] - rows[1] < 2.0 && rows[7] - rows[6] < 2.0,
        "{rows:?}"
    );
}

#[test]
fn judged_note_disappears() {
    let chart = ChartBuilder::new(120_000)
        .tap(lane(5), TimeUs(2_000 * MS))
        .tap(lane(7), TimeUs(2_000 * MS))
        .build()
        .unwrap();
    let mut r = warp(&chart);
    let v = view(1, 2);
    let now = TimeUs(1_800 * MS);
    r.frame(&input(&v, now, TimeUs(0), &[])).unwrap();
    let before = r.read_back();
    assert_row(&before, LANE_5, 560.89);
    assert_row(&before, LANE_7, 560.89);
    let judged = JudgeEvent {
        seq: 0,
        time: TimeUs(1_790 * MS),
        origin: Some(TimeUs(1_789 * MS)),
        kind: JudgeEventKind::Judged {
            end: false,
            lane: lane(7),
            note: 0,
            judgment: Judgment::Perfect,
            deviation: Some(TimeUs(-210 * MS)),
            release: None,
            combo: 1,
            presses: 0,
        },
    };
    let v = common::with_notes(v, &chart, &[judged]);
    r.frame(&input(&v, now, TimeUs(0), &[judged])).unwrap();
    let after = r.read_back();
    assert_row(&after, LANE_5, 560.89);
    assert_eq!(white_rows(&after, LANE_7), Vec::<u32>::new());
    r.frame(&input(&v, TimeUs(1_850 * MS), TimeUs(0), &[]))
        .unwrap();
    let later = r.read_back();
    assert!(!white_rows(&later, LANE_5).is_empty());
    assert_eq!(white_rows(&later, LANE_7), Vec::<u32>::new());
}

const FULL: (u32, u32) = (1_920, 1_080);
const FULL_KEY_1: u32 = 288;
const FULL_KEY_3: u32 = 416;
const FULL_KEY_4: u32 = 480;
const FULL_KEY_5: u32 = 544;
const FULL_KEY_7: u32 = 672;

fn loaded(text: &str) -> Chart {
    use game::ChartTransform;
    let dir = tempfile::tempdir().unwrap();
    let opts = bms_parser::LoadOptions::default();
    let chart = bms_parser::load_bms(text.as_bytes(), dir.path(), &opts)
        .unwrap()
        .chart;
    let chart = game::Passthrough.apply(chart, 0);
    chart.validate().unwrap();
    chart
}

fn fractional() -> Chart {
    let mut text = String::from("#BPM 9990400\n#LNTYPE 1\n#WAV01 a.wav\n");
    for m in 0..=9 {
        text.push_str(&format!("#{m:03}02:0.0625\n"));
    }
    text.push_str("#00119:01\n#00315:01\n#00713:01\n#00551:01\n#00951:01\n");
    loaded(&text)
}

fn runs(pixels: &[u8], x: u32, keep: impl Fn([u8; 3]) -> bool) -> Vec<f64> {
    let mut out = Vec::new();
    let mut start = None;
    for y in 0..=FULL.1 {
        let on = y < FULL.1 && keep(common::rgb_at(pixels, FULL.0, (x, y)));
        match (on, start) {
            (true, None) => start = Some(y),
            (false, Some(s)) => {
                out.push(f64::from(s + y) / 2.0);
                start = None;
            }
            _ => {}
        }
    }
    out
}

fn white(c: [u8; 3]) -> bool {
    c.iter().all(|&v| v > 200)
}

fn grey(c: [u8; 3]) -> bool {
    c.iter().all(|v| (100..=160).contains(v))
}

#[track_caller]
fn assert_rows(got: &[f64], want: &[f64]) {
    assert_eq!(got.len(), want.len(), "rows {got:?}, expected {want:?}");
    for (g, w) in got.iter().zip(want) {
        assert!((g - w).abs() <= 1.0, "rows {got:?}, expected {want:?}");
    }
}

#[test]
fn endpoints_meet_the_line_at_fractional_us() {
    let chart = fractional();
    let measure = 120.0;
    let y = |m: i32, k: i32| 880.0 - f64::from(m - k) * measure;
    let mut r = common::offscreen(FULL.0, FULL.1);
    r.load(&chart, None).unwrap();
    common::prepare(&mut r, &chart);
    let v = view(0, 0);
    let draw = |r: &mut Renderer, now: i64, offset: i64| {
        let f = render::FrameInput {
            lanes: LaneView {
                gain: Gain::new(12, 5),
                ..LaneView::NONE
            },
            target: [FULL.0, FULL.1],
            ..input(&v, TimeUs(now), TimeUs(offset), &[])
        };
        let timing = r.frame(&f).unwrap();
        assert!(timing.presented());
        r.read_back()
    };
    let notes = |p: &[u8], x| runs(p, x, white);

    let at_1 = draw(&mut r, 1, 0);
    assert_rows(&notes(&at_1, FULL_KEY_7), &[880.0]);
    assert_rows(&notes(&at_1, FULL_KEY_5), &[y(3, 1)]);
    assert_rows(&notes(&at_1, FULL_KEY_3), &[y(7, 1)]);
    assert_rows(&notes(&at_1, FULL_KEY_1), &[y(5, 1)]);
    let bars: Vec<f64> = (2..=7).rev().map(|m| y(m, 1)).collect();
    assert_rows(&runs(&at_1, FULL_KEY_4, grey), &bars);

    let offset = draw(&mut r, 1, 3);
    assert_rows(&notes(&offset, FULL_KEY_5), &[880.0]);
    assert_rows(&notes(&offset, FULL_KEY_1), &[y(9, 3), y(5, 3)]);
    assert_rows(&notes(&offset, FULL_KEY_3), &[y(7, 3)]);
    assert_rows(&notes(&offset, FULL_KEY_7), &[]);

    assert_rows(&notes(&draw(&mut r, 7, 0), FULL_KEY_1), &[y(9, 5), 880.0]);
    assert_rows(&notes(&draw(&mut r, 13, 0), FULL_KEY_1), &[880.0]);

    let section = eval::Section {
        start: TimeUs(9),
        end: TimeUs(12),
        lead_in: TimeUs(0),
        initial_gauges: Vec::new(),
    };
    common::prepare_section(&mut r, &chart, &section);
    let round = draw(&mut r, 10, 0);
    assert_rows(&notes(&round, FULL_KEY_3), &[880.0]);
    for x in [FULL_KEY_1, FULL_KEY_5, FULL_KEY_7] {
        assert_rows(&notes(&round, x), &[]);
    }
}

#[test]
fn a_refused_preparation_keeps_the_renderer_and_draws_no_attempt() {
    let chart = ChartBuilder::new(120_000)
        .tap(lane(7), TimeUs(2_000 * MS))
        .build()
        .unwrap();
    let past = ChartBuilder::new(120_000)
        .tap(lane(7), TimeUs(2_000 * MS))
        .tap(lane(5), TimeUs(bms_model::DOMAIN + 1))
        .build()
        .unwrap();
    let mut r = warp(&chart);
    assert_row(&draw(&mut r, 1_800 * MS, 0), LANE_7, 560.89);
    r.load(&past, None).unwrap();
    let ctx = common::context(&common::GAUGES, false);
    let refused = r
        .prepare_attempt(&common::attempt(&r, &past, &ctx))
        .unwrap_err();
    assert!(refused.is_refusal(), "{refused}");
    let render::RenderError::Skin(why) = &refused else {
        panic!("{refused:?}");
    };
    assert!(why.reason.contains("outside the playhead's range"), "{why}");
    assert_eq!(
        r.memory().attempt,
        size_of::<render::SimpleSkin>() as u64,
        "the refused attempt kept memory"
    );
    assert_eq!(
        white_rows(&draw(&mut r, 1_800 * MS, 0), LANE_7),
        Vec::<u32>::new()
    );
    r.load(&chart, None).unwrap();
    common::prepare(&mut r, &chart);
    assert_row(&draw(&mut r, 1_800 * MS, 0), LANE_7, 560.89);
}

#[test]
fn zero_size_target_is_one_pixel() {
    let mut r = Renderer::new(
        render::Target::Offscreen {
            width: 0,
            height: 0,
        },
        render::AdapterChoice::Warp,
    )
    .expect("WARP renderer");
    let v = view(0, 0);
    let timing = r.frame(&input(&v, TimeUs(0), TimeUs(0), &[])).unwrap();
    assert!(timing.presented());
    assert_eq!(r.read_back().len(), 4);
}

#[test]
fn render_cpu_indicator() {
    const FRAMES: i64 = 400;
    let mut b = ChartBuilder::new(150_000)
        .bpm(TimeUs(2_000 * MS), 180_000)
        .stop(TimeUs(3_000 * MS), TimeUs(250 * MS));
    for i in 0..400 {
        let l = u8::try_from(i % 8).unwrap();
        b = b.tap(lane(l), TimeUs(300 * MS + i64::from(i) * 17 * MS));
    }
    let mut r = warp(&b.build().unwrap());
    let v = view(42, 1_234);
    let mut cpu: Vec<_> = (0..FRAMES)
        .map(|k| {
            let f = input(&v, TimeUs(k * 16_667), TimeUs(8 * MS), &[]);
            r.frame(&f).unwrap().cpu
        })
        .collect();
    assert_eq!(cpu.len(), FRAMES as usize);
    cpu.sort();
    let us = |q: usize| cpu[(cpu.len() - 1) * q / 100].as_secs_f64() * 1e6;
    println!(
        "render cpu per frame on WARP over {FRAMES} frames: p50 {:.0} us, p99 {:.0} us, max {:.0} us",
        us(50),
        us(99),
        us(100)
    );
}

#[test]
fn offscreen_pacing_indicator() {
    const FRAMES: i64 = 60;
    let mut r = Renderer::new(
        render::Target::Offscreen {
            width: 1_920,
            height: 1_080,
        },
        render::AdapterChoice::Warp,
    )
    .expect("WARP renderer");
    let mut b = ChartBuilder::new(150_000);
    for i in 0..400 {
        let l = u8::try_from(i % 8).unwrap();
        b = b.tap(lane(l), TimeUs(i64::from(i) * 5 * MS));
    }
    let chart = b.build().unwrap();
    r.load(&chart, None).unwrap();
    common::prepare(&mut r, &chart);
    let v = view(42, 1_234);
    let (mut slowest, mut skipped) = (std::time::Duration::ZERO, 0);
    let began = std::time::Instant::now();
    for k in 0..FRAMES {
        let at = std::time::Instant::now();
        let timing = r
            .frame(&input(&v, TimeUs(k * 1_000), TimeUs(0), &[]))
            .unwrap();
        slowest = slowest.max(at.elapsed());
        skipped += usize::from(!timing.presented());
    }
    let frames = began.elapsed();
    let at = std::time::Instant::now();
    let _ = r.read_back();
    let read = at.elapsed();
    println!(
        "{FRAMES} frames ({skipped} skipped) in {} ms, the slowest {} ms; read back in {} ms",
        frames.as_millis(),
        slowest.as_millis(),
        read.as_millis()
    );
    assert!(!r.read_back().is_empty());
}

const HALF_W: u32 = 960;
const HALF_H: u32 = 540;

fn sprites_frame(push: impl FnOnce(&mut SpriteBatch)) -> Vec<u8> {
    let mut r = Renderer::new(
        render::Target::Offscreen {
            width: HALF_W,
            height: HALF_H,
        },
        render::AdapterChoice::Warp,
    )
    .expect("WARP renderer");
    let text = MenuText::new(&r);
    let timing = r.menu_frame(push, &text).unwrap();
    assert!(timing.presented());
    assert_eq!(timing.dropped, 0);
    r.read_back()
}

fn solid(rect: [f32; 4], color: [f32; 4]) -> Sprite {
    Sprite {
        rect,
        uv: render::solid_uv(),
        color,
        ..Sprite::default()
    }
}

fn rgb(pixels: &[u8], x: u32, y: u32) -> [u8; 3] {
    let i = ((y / 2 * HALF_W + x / 2) * 4) as usize;
    [pixels[i], pixels[i + 1], pixels[i + 2]]
}

#[track_caller]
fn assert_rgb(got: [u8; 3], want: [u8; 3]) {
    assert!(
        got.iter().zip(want).all(|(&g, w)| g.abs_diff(w) <= 2),
        "{got:?}, expected {want:?}"
    );
}

#[test]
fn alpha_pushed_after_additive_is_drawn_over_it() {
    let pixels = sprites_frame(|b| {
        b.push(
            Blend::Alpha,
            solid([100.0, 100.0, 400.0, 200.0], [0.2, 0.2, 0.2, 1.0]),
        );
        b.push(
            Blend::Add,
            solid([100.0, 100.0, 400.0, 200.0], [1.0, 0.0, 0.0, 0.6]),
        );
        b.push(
            Blend::Alpha,
            solid([300.0, 100.0, 200.0, 200.0], [0.0, 0.0, 1.0, 1.0]),
        );
    });
    assert_rgb(rgb(&pixels, 200, 200), [204, 51, 51]);
    assert_rgb(rgb(&pixels, 400, 200), [0, 0, 255]);
}

#[test]
fn translucent_sprite_composites_its_colour_once() {
    let pixels = sprites_frame(|b| {
        b.push(
            Blend::Alpha,
            solid([100.0, 100.0, 200.0, 200.0], [0.0, 0.4, 1.0, 1.0]),
        );
        b.push(
            Blend::Alpha,
            solid([100.0, 100.0, 400.0, 200.0], [1.0, 0.6, 0.2, 0.25]),
        );
    });
    assert_rgb(rgb(&pixels, 200, 200), [64, 115, 204]);
    assert_rgb(rgb(&pixels, 400, 200), [64, 38, 13]);
}

#[test]
fn rotated_sprite_turns_clockwise_about_its_pivot() {
    let pixels = sprites_frame(|b| {
        b.push(
            Blend::Alpha,
            Sprite {
                pivot: [600.0, 300.0],
                angle: std::f32::consts::FRAC_PI_2,
                ..solid([600.0, 300.0, 200.0, 40.0], [1.0; 4])
            },
        );
    });
    assert_rgb(rgb(&pixels, 580, 450), [255, 255, 255]);
    assert_rgb(rgb(&pixels, 700, 320), [0, 0, 0]);
    assert_rgb(rgb(&pixels, 620, 150), [0, 0, 0]);
}

#[test]
fn fading_beam_adds_its_colour_once() {
    let chart = ChartBuilder::new(120_000)
        .tap(lane(1), TimeUs(60_000 * MS))
        .build()
        .unwrap();
    let mut r = warp(&chart);
    let mut v = view(0, 0);
    v.input.press(lane(7), TimeUs(990 * MS));
    v.input.release(lane(7), TimeUs(1_000 * MS));
    let mut at = |now_ms: i64, effects: &[JudgeEvent]| {
        r.frame(&input(&v, TimeUs(now_ms * MS), TimeUs(0), effects))
            .unwrap();
        let pixels = r.read_back();
        let i = ((352 * common::WIDTH + LANE_7) * 4) as usize;
        [pixels[i], pixels[i + 1], pixels[i + 2]]
    };
    assert_rgb(at(1_025, &[]), [48, 56, 97]);
    assert_rgb(at(1_075, &[]), [23, 25, 41]);
    assert_rgb(at(1_100, &[]), [10, 10, 13]);
}
