#![allow(dead_code)]

use std::sync::Arc;
use std::time::Duration;

use bms_model::{Chart, Lane, NoteKind, TimeUs};
use eval::{GaugeState, JudgeEvent, JudgeEventKind, NoteFacts, NoteHold, Section, Tally};
use game::PlayView;
use render::text::MenuText;
use render::{AdapterChoice, AttemptInput, FrameInput, LoadingFrame, Renderer, SkinBundle, Target};
use rules::{GaugeValue, PerJudgment};
use skin_model::{
    Attempt, ChartText, FrameReadouts, Gain, GaugeDesc, GaugeLook, LaneView, Layout, LoadState,
    PlayContext, ScreenKind, Side,
};

pub const MS: i64 = 1_000;
pub const WIDTH: u32 = 1280;
pub const HEIGHT: u32 = 1024;
pub const LANES: LaneView = LaneView {
    gain: Gain::new(10, 3),
    ..LaneView::NONE
};
pub const WARP: &str = "Microsoft Basic Render Driver";

pub fn lane(i: u8) -> Lane {
    Lane::new(i).unwrap()
}

pub fn offscreen(width: u32, height: u32) -> Renderer {
    let r = Renderer::new(Target::Offscreen { width, height }, AdapterChoice::Warp)
        .expect("WARP renderer");
    let name = &r.gpu().adapter().name;
    println!("adapter: {name}");
    assert_eq!(name, WARP);
    assert!(!r.has_frame_waitable());
    r
}

pub fn settle(r: &mut Renderer) {
    let began = std::time::Instant::now();
    while r.filled() > 0 {
        assert!(
            began.elapsed() < Duration::from_secs(10),
            "{} entries still filled after 10 s",
            r.filled()
        );
        r.poll_completion().expect("poll the completion");
        let _ = r.destroy_due(true);
        std::thread::yield_now();
    }
}

pub fn warp(chart: &Chart) -> Renderer {
    let mut r = offscreen(WIDTH, HEIGHT);
    r.load(chart, None).expect("load the chart");
    prepare(&mut r, chart);
    r
}

pub const GAUGES: [GaugeDesc; 1] = [GaugeDesc {
    start: GaugeValue(20 * GaugeValue::PERCENT),
    max: GaugeValue::FULL,
    look: GaugeLook::Normal,
    border: GaugeValue(80 * GaugeValue::PERCENT),
}];

pub fn context(gauges: &[GaugeDesc], counted: bool) -> PlayContext<'_> {
    PlayContext {
        meta: skin_model::ChartMetadata::UNKNOWN,
        autoplay: false,
        gauges,
        attempt: Attempt::Full {
            lead_in: TimeUs(1_000 * MS),
            finish: TimeUs(i64::MAX),
        },
        empty_poor_breaks_combo: false,
        empty_poor_counted: counted,
        scratch: Side::Left,
        ln_mode: bms_model::LnMode::Ln,
        last_note_end: TimeUs(3_600_000 * MS),
        bpm_range: None,
        bpm_whole_change: None,
        play_level: None,
        score: skin_model::PlayScore::NONE,
        bga_shown: true,
        lane_option: 0,
        lane_assist: skin_model::LaneAssist::OFF,
        replay: false,
    }
}

pub const TEXT: ChartText<'static> = ChartText {
    title: "title",
    subtitle: "",
    artist: "artist",
    subartist: "",
    genre: "genre",
};

pub fn attempt<'a>(r: &Renderer, chart: &'a Chart, ctx: &'a PlayContext<'a>) -> AttemptInput<'a> {
    AttemptInput {
        chart,
        context: ctx,
        text: &TEXT,
        target: r.target(),
    }
}

pub fn prepare(r: &mut Renderer, chart: &Chart) {
    let ctx = context(&GAUGES, false);
    r.prepare_attempt(&attempt(r, chart, &ctx))
        .expect("prepare the attempt");
}

pub fn prepare_section(r: &mut Renderer, chart: &Chart, section: &Section) {
    let ctx = PlayContext {
        attempt: Attempt::Section(section),
        ..context(&GAUGES, false)
    };
    r.prepare_attempt(&attempt(r, chart, &ctx))
        .expect("prepare the round");
}

pub fn view(combo: u32, ex_score: u32) -> PlayView {
    PlayView {
        tally: Tally {
            counts: PerJudgment {
                perfect: 3,
                great: 5,
                good: 7,
                bad: 11,
                poor: 13,
            },
            ex_score,
            bp: 17,
            combo,
            max_combo: combo + 19,
            empty_poor: 23,
            ..Default::default()
        },
        gauges: vec![GaugeState {
            value: GaugeValue(GaugeValue::PERCENT * 62),
            reference: GaugeValue(GaugeValue::PERCENT * 71),
            failed_at: None,
        }],
        playing: true,
        events: 31,
        ..PlayView::blank(game::JudgeBins::boxed())
    }
}

pub fn follow(notes: &mut NoteFacts, chart: &Chart, ev: &JudgeEvent) {
    let end_of = |lane: Lane, note: usize| match chart.lanes[lane.index()].get(note)?.kind {
        NoteKind::Long { end, .. } => Some(end),
        NoteKind::Tap | NoteKind::Mine { .. } => None,
    };
    match ev.kind {
        JudgeEventKind::Judged {
            lane,
            note,
            deviation,
            release,
            ..
        } => {
            notes.set_done(lane, note);
            let Some(end) = end_of(lane, note) else {
                return;
            };
            if deviation.is_some() && release.is_none() && ev.time < end {
                notes.set_hold(
                    lane,
                    Some(NoteHold {
                        note,
                        start: ev.time,
                        end,
                    }),
                );
            } else if notes.hold(lane).is_some_and(|h| h.note == note) {
                notes.set_hold(lane, None);
            }
        }
        JudgeEventKind::LnHeld { lane, note, .. } => {
            notes.set_done(lane, note);
            if let Some(end) = end_of(lane, note) {
                notes.set_hold(
                    lane,
                    Some(NoteHold {
                        note,
                        start: ev.time,
                        end,
                    }),
                );
            }
        }
        JudgeEventKind::LnHoldEnded { lane, note } => {
            if notes.hold(lane).is_some_and(|h| h.note == note) {
                notes.set_hold(lane, None);
            }
        }
        JudgeEventKind::MineHit { lane, note } => notes.set_done(lane, note),
        JudgeEventKind::EmptyPoor { .. }
        | JudgeEventKind::PlaySound { .. }
        | JudgeEventKind::Gauge { .. }
        | JudgeEventKind::HcnTick { .. }
        | JudgeEventKind::SongEnd => {}
    }
}

pub fn with_notes(v: PlayView, chart: &Chart, effects: &[JudgeEvent]) -> PlayView {
    let mut notes = NoteFacts::new(chart);
    for ev in effects {
        follow(&mut notes, chart, ev);
    }
    PlayView { notes, ..v }
}

pub fn input<'a>(
    view: &'a PlayView,
    now: TimeUs,
    display_offset: TimeUs,
    effects: &'a [JudgeEvent],
) -> FrameInput<'a> {
    FrameInput {
        app: skin_model::AppReadouts::LAUNCH,
        state_us: 0,
        screen_us: 0,
        now,
        display_offset,
        lanes: LANES,
        readouts: FrameReadouts::UNAVAILABLE,
        view,
        effects,
        gauge: 0,
        overlay: &[],
        target: [WIDTH, HEIGHT],
        turntable: 0,
    }
}

pub const fn loading_frame(lifetime: u64, now: TimeUs, since: TimeUs) -> LoadingFrame<'static> {
    LoadingFrame {
        app: skin_model::AppReadouts::LAUNCH,
        display_offset: TimeUs(0),
        fix_hispeed: 0,
        readouts: skin_model::LoadingReadouts::UNAVAILABLE,
        difficulty: None,
        bga: None,
        length: None,
        remaining: None,
        score: None,
        autoplay: false,
        lifetime,
        now,
        load: LoadState { since, percent: 0 },
        target: [1_920, 1_080],
        layout: &Layout::AUTHOR,
        turntable: 0,
        lanes: LaneView::NONE,
        covers: FrameReadouts::UNAVAILABLE.covers,
        gauge: None,
        text: 0,
        play_level: None,
        lane_option: 0,
    }
}

#[track_caller]
pub fn read_back(r: &Renderer) -> Vec<u8> {
    let done = r.gpu().device().poll(wgpu::PollType::Wait {
        submission_index: None,
        timeout: Some(Duration::from_secs(10)),
    });
    assert!(done.is_ok(), "frames: {done:?}");
    r.read_back()
}

#[track_caller]
pub fn loading(r: &mut Renderer, text: &MenuText, f: &LoadingFrame<'_>) -> Vec<u8> {
    let timing = r.loading_frame(f, Some(text)).unwrap().unwrap();
    assert!(timing.presented());
    read_back(r)
}

#[allow(
    dead_code,
    reason = "each test binary uses its own share of the helpers"
)]
pub fn settle_text(r: &mut Renderer) -> Result<bool, render::LoadingTextError> {
    if r.loading_text_in_hand().is_none() {
        return Ok(false);
    }
    let end = std::time::Instant::now() + Duration::from_secs(10);
    loop {
        if let Some(done) = r.upload_boundary().text {
            return match done.result {
                Ok(()) => Ok(true),
                Err(render::TextFault::Install(e)) => Err(e),
                Err(render::TextFault::Prepare(e)) => panic!("the loading text failed: {e}"),
            };
        }
        assert!(
            std::time::Instant::now() < end,
            "the loading text never ended"
        );
        r.wait_step(Duration::from_secs(1)).unwrap();
    }
}

pub fn install(r: &mut Renderer, b: &Arc<SkinBundle>, request: u64) {
    let token = r.install(ScreenKind::Play, b, request).unwrap();
    r.commit(token).unwrap();
}

pub fn rgb_at(pixels: &[u8], width: u32, (x, y): (u32, u32)) -> [u8; 3] {
    let i = ((y * width + x) * 4) as usize;
    [pixels[i], pixels[i + 1], pixels[i + 2]]
}

pub fn white_rows(pixels: &[u8], x: u32) -> Vec<u32> {
    white_rows_in(pixels, (WIDTH, HEIGHT), x)
}

pub fn white_rows_in(pixels: &[u8], (width, height): (u32, u32), x: u32) -> Vec<u32> {
    (0..height)
        .filter(|&y| {
            let i = ((y * width + x) * 4) as usize;
            pixels[i..i + 3].iter().all(|&c| c > 200)
        })
        .collect()
}

#[track_caller]
pub fn note_center(pixels: &[u8], x: u32) -> f64 {
    note_center_in(pixels, (WIDTH, HEIGHT), x)
}

#[track_caller]
pub fn note_center_in(pixels: &[u8], size: (u32, u32), x: u32) -> f64 {
    let rows = white_rows_in(pixels, size, x);
    assert!(!rows.is_empty(), "no note in column {x}");
    let (first, last) = (rows[0], rows[rows.len() - 1]);
    assert_eq!(
        (last - first + 1) as usize,
        rows.len(),
        "one contiguous note in column {x}: {rows:?}"
    );
    f64::from(first + last + 1) / 2.0
}
