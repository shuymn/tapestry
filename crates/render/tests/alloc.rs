//! One test only: `ALLOCS` is process-wide.

mod common;
mod decl_support;
mod font_support;
mod json_support;
mod outline_support;

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use bms_model::{Chart, ChartBuilder, TimeUs};
use common::{GAUGES, MS, attempt, context, input, lane, offscreen, view};
use decl_support::{FULL_LANES, Look, Part, bundle, full_readouts, lane_chart, part_counts};
use eval::{JudgeEvent, JudgeEventKind};
use game::adjustment::PresentationSnapshot;
use render::{
    Blend, ClipTable, DeclSkin, FrameInput, Gpu, LoadingFrame, MAX_SPRITES, PlaySkin, Scissor,
    SimpleSkin, SkinError, Sprite, SpriteBatch, Staging,
};
use rules::Judgment;
use skin_model::{BuildError, ClipId, LaneView, ScreenKind, TextImage, TextTable};

struct Counting;

static ALLOCS: AtomicU64 = AtomicU64::new(0);

thread_local! {
    static TRACK: Cell<bool> = const { Cell::new(false) };
}

fn note() {
    if TRACK.try_with(Cell::get).unwrap_or(false) {
        ALLOCS.fetch_add(1, Ordering::Relaxed);
    }
}

// SAFETY: delegates to `System`; only adds a counter, which never allocates.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        note();
        // SAFETY: same contract as the caller's.
        unsafe { System.alloc(layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        note();
        // SAFETY: same contract as the caller's.
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: same contract as the caller's.
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        note();
        // SAFETY: same contract as the caller's.
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static GLOBAL: Counting = Counting;

struct Span {
    control: u64,
}

impl Span {
    fn start() -> Self {
        ALLOCS.store(0, Ordering::Relaxed);
        TRACK.with(|t| t.set(true));
        drop(std::hint::black_box(vec![1u8; 8]));
        Self {
            control: ALLOCS.swap(0, Ordering::Relaxed),
        }
    }

    fn end(self) -> (u64, u64) {
        let control = self.control;
        drop(self);
        (control, ALLOCS.swap(0, Ordering::Relaxed))
    }
}

impl Drop for Span {
    fn drop(&mut self) {
        let _ = TRACK.try_with(|t| t.set(false));
    }
}

fn counted<R>(work: impl FnOnce() -> R) -> (R, u64) {
    let span = Span::start();
    let out = work();
    let (control, allocs) = span.end();
    assert_eq!(control, 1, "the positive control was not counted");
    (out, allocs)
}

const FRAMES: i64 = 460;
const FRAME_US: i64 = 16_667;

fn chart() -> (Chart, Vec<(u8, TimeUs)>) {
    let mut b = ChartBuilder::new(150_000)
        .bpm(TimeUs(2_000 * MS), 180_000)
        .stop(TimeUs(3_000 * MS), TimeUs(250 * MS));
    let mut taps = Vec::new();
    for i in 0..240 {
        let l = u8::try_from(i % 8).unwrap();
        let t = TimeUs(500 * MS + i64::from(i) * 25 * MS);
        b = b.tap(lane(l), t);
        taps.push((l, t));
    }
    for l in 1..8 {
        let start = 6_500 + i64::from(l) * 50;
        b = b.long(lane(l), TimeUs(start * MS), TimeUs((start + 400) * MS));
    }
    (b.build().unwrap(), taps)
}

struct Feed<'a> {
    chart: &'a Chart,
    taps: &'a [(u8, TimeUs)],
    next: usize,
    seq: u64,
    held: u32,
    ended: u32,
}

impl Feed<'_> {
    fn fill(&mut self, now: TimeUs, effects: &mut Vec<JudgeEvent>) {
        effects.clear();
        while self.next < self.taps.len() && self.taps[self.next].1 <= now && effects.len() < 32 {
            let (l, t) = self.taps[self.next];
            let note = self.chart.lanes[usize::from(l)]
                .iter()
                .position(|n| n.time == t)
                .unwrap();
            effects.push(JudgeEvent {
                seq: self.seq,
                time: t,
                origin: Some(t),
                kind: JudgeEventKind::Judged {
                    end: false,
                    lane: lane(l),
                    note,
                    judgment: Judgment::ALL[self.next % 5],
                    deviation: Some(TimeUs(0)),
                    release: None,
                    combo: u32::try_from(self.next).unwrap(),
                    presses: 0,
                },
            });
            self.next += 1;
            self.seq += 1;
        }
        for l in 1..8u8 {
            let notes = &self.chart.lanes[usize::from(l)];
            let (index, ln) = (notes.len() - 1, notes[notes.len() - 1]);
            let end = ln.end();
            let release = if l % 2 == 1 {
                TimeUs(end.0 - 100 * MS)
            } else {
                end
            };
            let kinds: &[JudgeEventKind] = if ln.time.0 > now.0 - FRAME_US && ln.time <= now {
                self.held += 1;
                &[JudgeEventKind::LnHeld {
                    lane: lane(l),
                    note: index,
                    judgment: Judgment::Great,
                    deviation: TimeUs(0),
                    presses: 0,
                }]
            } else if release.0 > now.0 - FRAME_US && release <= now {
                self.ended += 1;
                &[
                    JudgeEventKind::LnHoldEnded {
                        lane: lane(l),
                        note: index,
                    },
                    JudgeEventKind::Judged {
                        end: false,
                        lane: lane(l),
                        note: index,
                        judgment: Judgment::Great,
                        deviation: Some(TimeUs(0)),
                        release: Some(TimeUs(release.0 - end.0)),
                        combo: 1,
                        presses: 0,
                    },
                ]
            } else {
                &[]
            };
            let skip = usize::from(release == end && kinds.len() == 2);
            for &kind in &kinds[skip..] {
                effects.push(JudgeEvent {
                    seq: self.seq,
                    time: now,
                    origin: None,
                    kind,
                });
                self.seq += 1;
            }
        }
    }
}

fn overlay_lines() -> (Vec<String>, usize) {
    let lines: Vec<String> = (0..13).map(|i| format!("{i:0>56}")).collect();
    (lines, 13 * 56)
}

fn overlay_drawn(staging: &Staging) -> usize {
    staging
        .batch()
        .sprites()
        .iter()
        .rev()
        .take_while(|s| s.rect[0] >= 1000.0 && s.rect[2] == 15.0 && s.rect[3] == 21.0)
        .count()
}

struct Refusing;

impl PlaySkin for Refusing {
    fn prepare(&mut self, _: &Gpu, _: &render::AttemptInput<'_>) -> Result<(), SkinError> {
        Ok(())
    }

    fn build(&mut self, _: &FrameInput<'_>, out: &mut SpriteBatch) -> Result<(), BuildError> {
        out.push(Blend::Alpha, Sprite::default());
        Err(BuildError::InvalidReadouts)
    }
}

#[test]
fn frames_do_not_allocate_from_the_first() {
    let (chart, taps) = chart();
    let mut skin = SimpleSkin::new();
    skin.prepare_attempt(&chart, None, bms_model::LnMode::Ln)
        .unwrap();
    let windows = game::attempt_windows(&chart, &rules::tapestry(), true).unwrap();
    skin.assist(
        &chart,
        skin_model::LaneAssist {
            judge_area: Some(skin_model::JudgeArea::of(&windows)),
            mark_note: true,
            bpm_guide: true,
        },
    );
    let capacity = u32::try_from(MAX_SPRITES).unwrap();
    let mut staging = Staging::new(capacity, &skin.canvas([1920, 1080]));
    staging.set_clips(ClipTable::new(vec![[0.0, 80.0, 1920.0, 800.0]]).unwrap());
    let v = view(42, 1_234);
    let mut effects: Vec<JudgeEvent> = Vec::with_capacity(64);
    let mut feed = Feed {
        chart: &chart,
        taps: &taps,
        next: 0,
        seq: 0,
        held: 0,
        ended: 0,
    };
    let (lines, glyphs) = overlay_lines();
    let overlay: Vec<&str> = lines.iter().map(String::as_str).collect();
    let mut frame = |staging: &mut Staging, skin: &mut SimpleSkin, k: i64| {
        let now = TimeUs(k * FRAME_US);
        feed.fill(now, &mut effects);
        let f = FrameInput {
            overlay: &overlay,
            ..input(&v, now, TimeUs(8 * MS), &effects)
        };
        staging.build(skin, &f).map(|()| staging.instances().len())
    };

    let (first, first_allocs) = counted(|| frame(&mut staging, &mut skin, 0));
    assert!(first.unwrap() > glyphs);
    assert_eq!(first_allocs, 0, "the first frame allocated");
    let (drawn, later_allocs) = counted(|| {
        (1..FRAMES)
            .map(|k| frame(&mut staging, &mut skin, k))
            .sum::<Result<usize, BuildError>>()
    });
    assert!(drawn.unwrap() > 0);
    assert_eq!(later_allocs, 0, "a later frame allocated");
    assert_eq!(overlay_drawn(&staging), glyphs, "the overlay was cut");

    let mut refusing = Refusing;
    let f = FrameInput {
        overlay: &overlay,
        ..input(&v, TimeUs(0), TimeUs(8 * MS), &[])
    };
    let (refused, error_allocs) = counted(|| staging.build(&mut refusing, &f));
    let reason = refused.unwrap_err().to_string();
    assert_eq!(
        ALLOCS.load(Ordering::Relaxed),
        0,
        "counting went on past the refusal"
    );
    assert!(!reason.is_empty());
    assert_eq!(error_allocs, 0, "a refused frame allocated");
    assert!(staging.instances().is_empty());

    let (resized, resize_allocs) = counted(|| {
        staging.project(&skin.canvas([2560, 1080]));
        frame(&mut staging, &mut skin, FRAMES)
    });
    assert!(resized.unwrap() > glyphs);
    assert_eq!(
        resize_allocs, 0,
        "the resize or the frame after it allocated"
    );
    assert_eq!(staging.projection().target(), [2560, 1080]);
    assert_eq!(
        staging.scissor(Some(ClipId(0))),
        Scissor::Rect([320, 80, 1920, 800])
    );
    let (drawn, after_allocs) = counted(|| {
        (FRAMES + 1..FRAMES + 60)
            .map(|k| frame(&mut staging, &mut skin, k))
            .sum::<Result<usize, BuildError>>()
    });
    assert!(drawn.unwrap() > 0);
    assert_eq!(after_allocs, 0, "a later frame after the resize allocated");
    assert_eq!(feed.next, taps.len(), "every tap judged");
    assert_eq!(
        (feed.held, feed.ended),
        (7, 7),
        "every long note held and finished"
    );

    skin.prepare_attempt(&chart, None, bms_model::LnMode::Ln)
        .unwrap();
    let mut small = Staging::new(32, &skin.canvas([1920, 1080]));
    let f = FrameInput {
        overlay: &overlay,
        ..input(&v, TimeUs(3_000 * MS), TimeUs(8 * MS), &[])
    };
    let (dropped, full_allocs) =
        counted(|| small.build(&mut skin, &f).map(|()| small.batch().dropped()));
    assert!(dropped.unwrap() > 0, "the full batch counted no refusal");
    assert_eq!(small.instances().len(), 32 + glyphs);
    assert_eq!(overlay_drawn(&small), glyphs, "the overlay was cut");
    assert_eq!(full_allocs, 0, "a full batch allocated");

    let mut graphs = game::ResultGraphs::EMPTY;
    graphs.traces.fill(Some(game::GaugeTrace {
        gauge: 0,
        columns: [game::GaugeColumn {
            low: rules::GaugeValue(0),
            high: rules::GaugeValue::FULL,
            last: rules::GaugeValue::FULL,
        }; game::GRAPH_COLUMNS],
        mark: rules::GaugeKind::Survival {
            fails_below: rules::GaugeValue(1),
        },
        failed: Some(100),
    }));
    graphs.emphasized = Some(2);
    graphs.no_input_from = Some(200);
    graphs.timing.bins = [3; game::TIMING_BINS];
    let lines = vec!["RESULT".repeat(12); 27];
    let (staged, result_allocs) = counted(|| {
        for _ in 0..3 {
            staging.fill(|b| render::result_screen(&lines, Some(&graphs), b));
        }
        staging.instances().len()
    });
    assert!(staged > 27 * 60);
    assert_eq!(result_allocs, 0, "the result page allocated");

    simple_presented_frames(&chart, &overlay);
    declarative_frames(&chart, &taps, &overlay, glyphs);
    declarative_lane_frames();
    loading_frames();
    staged_loading_frames();
    imported_frames(&chart, &overlay, glyphs);
    outline_frames(&chart, &overlay);
    result_frames();
}

fn result_skin(dir: &std::path::Path, elements: &[(u32, i32)], texts: usize) -> skin_model::Skin {
    use skin_model::{
        Align, Anchor, Ease, ElementDef, End, Filter, Fit, FontRef, KeyDef, Overflow, Place,
        Region, RegionDef, ResultDefs, Root, SheetBuilder, SkinDef, SolidImageDef, Source, TextDef,
        TextField, TextValue, TimerRef, Track, WidgetDefs, result_timer,
    };
    let mut b = SheetBuilder::new(&Root::new(dir).unwrap());
    for color in [[255, 0, 0, 255], [0, 255, 0, 255]] {
        b.add_solid_image(SolidImageDef {
            size: [16, 16],
            color,
            filter: Filter::Nearest,
            grid: None,
        })
        .unwrap();
    }
    let elements = elements
        .iter()
        .map(|&(image, x)| {
            let mut props = [None; 9];
            props[..4].copy_from_slice(&[Some(x), Some(0), Some(400), Some(1_080)]);
            ElementDef {
                source: Source::Image(image),
                track: Track::new(
                    &[KeyDef {
                        at: TimeUs(0),
                        props,
                    }],
                    Ease::Linear,
                    End::Hold,
                )
                .unwrap(),
                timer: TimerRef::Builtin(result_timer::SCREEN),
                visible: None,
                blend: Blend::Alpha,
                clip: None,
                place: Place::SCREEN,
            }
        })
        .collect();
    let def = SkinDef {
        fit: Fit::Fixed,
        regions: [RegionDef {
            anchor: Anchor::TopLeft,
            optional: false,
        }; Region::COUNT],
        whens: Vec::new(),
        sheet: b.finish(),
        lanes: None,
        elements,
        widgets: WidgetDefs::default(),
        bomb_up_to: None,
        close: None,
        loadend: None,
        present: None,
    };
    let mut def = def;
    for k in 0..texts {
        def.widgets.texts.push(TextDef {
            value: TextValue::Field(TextField::Title),
            font: FontRef::Default,
            align: Align::Left,
            overflow: Overflow::Spill,
        });
        let mut e = def.elements[0].clone();
        e.source = Source::Text(u32::try_from(k).unwrap());
        def.elements.push(e);
    }
    skin_model::Skin::new_result(def, ResultDefs::default()).unwrap()
}

fn stub_text() -> Arc<dyn render::AttemptText> {
    Arc::new(decl_support::Text {
        calls: std::sync::atomic::AtomicU32::new(0),
        rasters: std::sync::atomic::AtomicU32::new(0),
        refuse: std::sync::atomic::AtomicBool::new(false),
        strings: std::sync::Mutex::new(Vec::new()),
    })
}

fn result_frames() {
    use skin_model::{
        BestView, LampKey, Layout, ResultChart, ResultFrame, ResultLabels, ResultScore,
        ResultStatus, ResultTimers, ResultView, Side, Variant,
    };
    let mut r = offscreen(1_920, 1_080);
    let dir = tempfile::tempdir().unwrap();
    let a = result_skin(dir.path(), &[(0, 0), (1, 1_500)], 1);
    let atlas = a.atlas(Variant::Lo, r.atlas_limits(), &|| false).unwrap();
    let texts = skin_model::MAX_TEXT_ELEMENTS;
    let b = result_skin(dir.path(), &[(1, 1_000)], texts);
    assert_eq!(b.text_slots(), texts);
    let rebound = atlas.rebind(b.sheet(), Variant::Lo, true).unwrap();
    let none = || ClipTable::new(Vec::new()).unwrap();
    let bundle = |s, atlas| {
        Arc::new(
            render::SkinBundle::new(Arc::new(s), atlas, none(), Side::Left)
                .unwrap()
                .with_text(stub_text())
                .unwrap(),
        )
    };
    let a = bundle(a, atlas);
    let b = bundle(b, rebound);
    let token = r.install(ScreenKind::Result, &a, 1).unwrap();
    r.commit(token).unwrap();
    let view = ResultView {
        status: ResultStatus::Ready,
        chart: ResultChart::default(),
        score: ResultScore {
            clear: LampKey::Normal,
            ..ResultScore::default()
        },
        best: BestView::Unavailable,
        timing: None,
        gauge: None,
        deviations: None,
        timing_areas: None,
        timelines: None,
        totals: Default::default(),
    };
    let token = r.install(ScreenKind::Result, &b, 2).unwrap();
    let mut res = b.skin().prepare_result();
    let labels = ResultLabels {
        title: "T".to_owned(),
        ..ResultLabels::default()
    };
    b.skin().update_result(&mut res, &view, &labels).unwrap();
    r.prepare_result_text(&mut res).unwrap();
    let layout = Layout::AUTHOR;
    let strip = [Sprite {
        rect: [0.0, 0.0, 1_920.0, 42.0],
        uv: render::solid_uv(),
        color: [0.0, 0.0, 0.0, 0.75],
        ..Sprite::default()
    }; render::RESULT_STRIP_SPRITES];
    let ((), commit) = counted(|| r.commit(token).unwrap());
    let (installed, text) = counted(|| r.install_staged_result_text());
    assert!(installed);
    let ((), allocs) = counted(|| {
        for k in 0..60 {
            let f = ResultFrame {
                now: TimeUs(k * 16_667),
                target: [1_920, 1_080],
                layout: &layout,
                timers: ResultTimers {
                    screen: Some(TimeUs(0)),
                    fadeout: (k >= 30).then_some(TimeUs(30 * 16_667)),
                },
                app: skin_model::AppReadouts::LAUNCH,
                replay_slots: [0; 4],
            };
            r.build_result(&mut res, &f, &strip).unwrap();
        }
    });
    assert_eq!(commit, 0, "the result's commit allocated");
    assert_eq!(text, 0, "the result's staged lines' installation allocated");
    assert_eq!(allocs, 0, "the result's frames allocated");
    let other = tempfile::tempdir().unwrap();
    let c = result_skin(other.path(), &[(0, 0)], 0);
    let c_atlas = c.atlas(Variant::Lo, r.atlas_limits(), &|| false).unwrap();
    let c = Arc::new(render::SkinBundle::new(Arc::new(c), c_atlas, none(), Side::Left).unwrap());
    let token = r.install(ScreenKind::Result, &c, 3).unwrap();
    let ((), commit) = counted(|| r.commit(token).unwrap());
    assert_eq!(commit, 0, "a commit on another array allocated");
}

fn resolve(staging: &Staging) -> (usize, usize) {
    staging
        .batch()
        .runs()
        .iter()
        .fold((0, 0), |(drawn, inline), run| {
            let drawn = drawn + usize::from(staging.run_scissor(run) != Scissor::Empty);
            (drawn, inline + usize::from(run.clip_rect.is_some()))
        })
}

fn imported_frames(chart: &Chart, overlay: &[&str], glyphs: usize) {
    let mut r = offscreen(1_920, 1_080);
    let (_dir, b) = json_support::bundle(&r);
    let token = r.install(ScreenKind::Play, &b, 1).unwrap();
    r.commit(token).unwrap();
    r.enter_loading(1);
    let labels = skin_model::ChartText {
        title: "AB",
        subtitle: "C",
        artist: "D",
        subartist: "",
        genre: "E",
    };
    r.prepare_loading_text(1, 1, skin_model::TextSlots::ALL, &labels);
    assert_eq!(common::settle_text(&mut r), Ok(true));
    let mut skin = DeclSkin::of(&r.installation(ScreenKind::Play).unwrap());
    let mut staging = Staging::with_runs(
        skin.capacity(),
        skin.run_capacity(),
        &skin.canvas([1920, 1080]),
    );
    staging.set_clips(b.clips().clone());
    let lifted = |lifetime: u64, k: i64, lift: u16| {
        let mut f = common::loading_frame(lifetime, TimeUs(k * FRAME_US), TimeUs(0));
        f.lanes.lift = lift;
        f.covers.lift = lift;
        f.covers.lift_enabled = true;
        f.text = 1;
        f
    };
    let at = |lifetime: u64, k: i64| {
        lifted(
            lifetime,
            k,
            u16::try_from((k * 30).rem_euclid(1_000)).unwrap(),
        )
    };
    let loading = |staging: &mut Staging, skin: &mut DeclSkin, f: &LoadingFrame<'_>| {
        staging
            .build_loading(skin, f)
            .map(|()| (staging.instances().len(), resolve(staging)))
    };
    skin.enter_loading(1);
    let (first, first_allocs) = counted(|| loading(&mut staging, &mut skin, &at(1, 0)));
    let (quads, (drawn, _)) = first.unwrap();
    assert!(quads > 4 && drawn > 0, "{quads} {drawn}");
    assert_eq!(first_allocs, 0, "an imported loading frame allocated");
    let (later, later_allocs) = counted(|| {
        (1..FRAMES)
            .map(|k| loading(&mut staging, &mut skin, &at(1, k)).map(|(_, (_, i))| i))
            .sum::<Result<usize, BuildError>>()
    });
    assert!(later.unwrap() > 0, "no run carried an inline clip");
    assert_eq!(later_allocs, 0, "a later imported loading frame allocated");
    let (full, full_allocs) =
        counted(|| loading(&mut staging, &mut skin, &lifted(1, FRAMES, 1_000)));
    assert!(full.unwrap().0 > 0);
    assert_eq!(full_allocs, 0, "a fully covered imported frame allocated");

    let (resized, resize_allocs) = counted(|| {
        staging.project(&skin.canvas([2560, 1080]));
        (FRAMES..FRAMES + 60)
            .map(|k| loading(&mut staging, &mut skin, &at(1, k)).map(|(_, (_, i))| i))
            .sum::<Result<usize, BuildError>>()
    });
    assert!(resized.unwrap() > 0);
    assert_eq!(resize_allocs, 0, "an imported resize allocated");
    assert_eq!(staging.projection().target(), [2560, 1080]);

    let mut bad = at(1, FRAMES + 60);
    bad.covers.lift = bad.lanes.lift + 1;
    let (refused, error_allocs) = counted(|| {
        let first = staging.build_loading(&mut skin, &bad);
        (first, staging.build_loading(&mut skin, &at(1, FRAMES + 61)))
    });
    assert_eq!(
        refused,
        (
            Err(BuildError::InvalidReadouts),
            Err(BuildError::InvalidReadouts)
        )
    );
    assert_eq!(
        error_allocs, 0,
        "a refused imported loading frame allocated"
    );
    assert!(staging.instances().is_empty());
    let (second, second_allocs) = counted(|| {
        skin.enter_loading(2);
        loading(&mut staging, &mut skin, &at(2, FRAMES + 62))
    });
    assert!(second.unwrap().0 > 0);
    assert_eq!(second_allocs, 0, "an imported second lifetime allocated");

    let ctx = context(&GAUGES, false);
    let a = render::AttemptInput {
        chart,
        context: &ctx,
        text: &labels,
        target: [1_920, 1_080],
    };
    let mut skin = DeclSkin::new(b.clone());
    skin.prepare(r.gpu(), &a).unwrap();
    let mut staging = Staging::with_runs(
        skin.capacity(),
        skin.run_capacity(),
        &skin.canvas([1920, 1080]),
    );
    staging.set_clips(b.clips().clone());
    let v = view(0, 0);
    let frame = |staging: &mut Staging, skin: &mut DeclSkin, k: i64| {
        let f = FrameInput {
            overlay,
            ..input(&v, TimeUs(k * FRAME_US), TimeUs(8 * MS), &[])
        };
        staging
            .build(skin, &f)
            .map(|()| (staging.instances().len(), resolve(staging)))
    };
    let (first, first_allocs) = counted(|| frame(&mut staging, &mut skin, 0));
    let (quads, _) = first.unwrap();
    assert!(quads >= glyphs + 9, "{quads}");
    assert_eq!(
        first_allocs, 0,
        "an imported attempt's first frame allocated"
    );
    let (later, later_allocs) = counted(|| {
        (1..FRAMES)
            .map(|k| frame(&mut staging, &mut skin, k).map(|(n, _)| n))
            .sum::<Result<usize, BuildError>>()
    });
    assert!(later.unwrap() > 0);
    assert_eq!(
        later_allocs, 0,
        "an imported attempt's later frame allocated"
    );
    assert_eq!(overlay_drawn(&staging), glyphs, "the overlay was cut");

    let mut small = Staging::with_runs(4, 2, &skin.canvas([1920, 1080]));
    small.set_clips(b.clips().clone());
    let f = FrameInput {
        overlay,
        ..input(&v, TimeUs(0), TimeUs(8 * MS), &[])
    };
    let (dropped, full_allocs) = counted(|| {
        small
            .build(&mut skin, &f)
            .map(|()| (small.batch().dropped(), resolve(&small)))
    });
    assert!(dropped.unwrap().0 > 0, "the full batch counted no refusal");
    assert_eq!(overlay_drawn(&small), glyphs, "the overlay was cut");
    assert_eq!(full_allocs, 0, "an imported full batch allocated");

    let mut narrow = Staging::with_runs(skin.capacity(), 1, &skin.canvas([1920, 1080]));
    narrow.set_clips(b.clips().clone());
    let (refused, run_allocs) = counted(|| {
        narrow
            .build(&mut skin, &f)
            .map(|()| (narrow.batch().dropped(), resolve(&narrow)))
    });
    let (dropped, (drawn, _)) = refused.unwrap();
    assert!(dropped > 0, "the run-limited batch counted no refusal");
    let skin_quads = narrow.instances().len() - glyphs;
    assert!(
        skin_quads < usize::try_from(skin.capacity()).unwrap(),
        "no sprite left over: {skin_quads}"
    );
    assert_eq!(drawn, narrow.batch().runs().len(), "every run drawn");
    assert_eq!(overlay_drawn(&narrow), glyphs, "the overlay was cut");
    assert_eq!(run_allocs, 0, "a run-limited imported batch allocated");
}

fn loading_frames() {
    let mut r = offscreen(1_920, 1_080);
    let dir = tempfile::tempdir().unwrap();
    let look = Look {
        copies: 63,
        loading: true,
        structure: true,
        chart_text: true,
        progress: true,
        chart: true,
        ..Look::left([255, 0, 0, 255])
    };
    let (b, _) = bundle(&r, dir.path(), &look);
    let token = r.install(ScreenKind::Play, &b, 1).unwrap();
    r.commit(token).unwrap();
    let stage = chart_picture(
        skin_model::chart_image::ChartImage::Stage,
        b.side(),
        [64, 48],
    );
    let table = r
        .publish_chart_images(render::ChartTarget::Committed, [Some(&stage), None, None])
        .unwrap();
    assert!(table.present(skin_model::chart_image::ChartImage::Stage));
    r.enter_loading(1);
    let chart = skin_model::ChartText {
        title: "T",
        subtitle: "S",
        artist: "A",
        subartist: "",
        genre: "G",
    };
    r.prepare_loading_text(1, 1, skin_model::TextSlots::ALL, &chart);
    assert_eq!(r.text_report().counts.placements, 4);
    assert_eq!(common::settle_text(&mut r), Ok(true));
    let mut skin = DeclSkin::of(&r.installation(ScreenKind::Play).unwrap());
    skin.set_chart_live(r.chart_key());
    let mut staging = Staging::with_runs(
        skin.capacity(),
        skin.run_capacity(),
        &skin.canvas([1920, 1080]),
    );
    staging.set_clips(b.clips().clone());
    let at = |k: i64| LoadingFrame {
        load: skin_model::LoadState {
            since: TimeUs(0),
            percent: 40,
        },
        gauge: Some(skin_model::LoadingGauge::of(0, &GAUGES[0])),
        text: 1,
        play_level: Some(12),
        ..common::loading_frame(1, TimeUs(k * FRAME_US), TimeUs(0))
    };
    skin.enter_loading(1);
    let (first, first_allocs) = counted(|| {
        staging
            .build_loading(&mut skin, &at(0))
            .map(|()| staging.instances().len())
    });
    assert!(first.unwrap() > 0);
    assert_eq!(first_allocs, 0, "the first loading frame allocated");
    let (later, later_allocs) = counted(|| {
        (1..FRAMES)
            .map(|k| staging.build_loading(&mut skin, &at(k)).map(|()| 1))
            .sum::<Result<usize, BuildError>>()
    });
    assert!(later.unwrap() > 0);
    assert_eq!(later_allocs, 0, "a later loading frame allocated");
    staging.build_loading(&mut skin, &at(FRAMES)).unwrap();
    let with_level = staging.instances().len();
    let without = LoadingFrame {
        play_level: None,
        ..at(FRAMES)
    };
    staging.build_loading(&mut skin, &without).unwrap();
    assert_eq!(staging.instances().len() + 1, with_level);
    let mut bad = at(FRAMES);
    bad.covers.cover_enabled = true;
    bad.covers.cover = 100;
    let (refused, error_allocs) = counted(|| {
        let first = staging.build_loading(&mut skin, &bad);
        (first, staging.build_loading(&mut skin, &at(FRAMES + 1)))
    });
    assert_eq!(
        refused,
        (
            Err(BuildError::InvalidReadouts),
            Err(BuildError::InvalidReadouts)
        )
    );
    assert_eq!(error_allocs, 0, "a refused loading frame allocated");
    assert!(staging.instances().is_empty());
    let next = common::loading_frame(2, TimeUs((FRAMES + 2) * FRAME_US), TimeUs(0));
    let (second, second_allocs) = counted(|| {
        skin.enter_loading(2);
        staging
            .build_loading(&mut skin, &next)
            .map(|()| staging.instances().len())
    });
    assert!(second.unwrap() > 0);
    assert_eq!(
        second_allocs, 0,
        "a second lifetime's first frame allocated"
    );
    let shown = staging.instances().len();
    r.invalidate_chart_images();
    let (unavailable, unavailable_allocs) = counted(|| {
        staging
            .build_loading(&mut skin, &next)
            .map(|()| staging.instances().len())
    });
    assert!(
        unavailable.unwrap() < shown,
        "the stage file is unavailable"
    );
    assert_eq!(
        unavailable_allocs, 0,
        "a frame after an invalidation allocated"
    );
    r.publish_chart_absent(render::ChartTarget::Committed)
        .unwrap();
    skin.set_chart_live(r.chart_key());
    let (absent, absent_allocs) = counted(|| {
        staging
            .build_loading(&mut skin, &next)
            .map(|()| staging.instances().len())
    });
    assert!(absent.unwrap() > 0);
    assert_eq!(absent_allocs, 0, "a frame with the images absent allocated");
}

fn staged_loading_frames() {
    let mut r = offscreen(1_920, 1_080);
    let dir = tempfile::tempdir().unwrap();
    let look = Look {
        loading: true,
        chart_text: true,
        progress: true,
        ..Look::left([255, 0, 0, 255])
    };
    let (installed, _) = bundle(&r, dir.path(), &look);
    let (own, _) = bundle(&r, dir.path(), &look);
    let token = r.install(ScreenKind::Play, &installed, 1).unwrap();
    r.commit(token).unwrap();
    let chart = ChartBuilder::new(120_000).build().unwrap();
    let ctx = context(&GAUGES, false);
    for (request, b, what) in [
        (2, &own, "own resources"),
        (3, &installed, "installed ones"),
    ] {
        let at = |k: i64| common::loading_frame(request, TimeUs(k * FRAME_US), TimeUs(0));
        let a = attempt(&r, &chart, &ctx);
        let token = r.stage(b, &a, request).unwrap();
        let on = render::LoadingOn::Staged(token);
        r.enter_loading_on(on, request);
        let (first, first_allocs) = counted(|| r.build_loading_on(on, &at(0)));
        assert_eq!(first.unwrap(), Ok(()), "{what}");
        assert_eq!(first_allocs, 0, "the first staged frame allocated: {what}");
        let (later, later_allocs) = counted(|| {
            (1..FRAMES)
                .map(|k| r.build_loading_on(on, &at(k)).map(|b| b.map(|()| 1)))
                .sum::<Result<Result<usize, BuildError>, render::RenderError>>()
        });
        assert!(later.unwrap().unwrap() > 0, "{what}");
        assert_eq!(later_allocs, 0, "a later staged frame allocated: {what}");
        let mut bad = at(FRAMES);
        bad.covers.cover_enabled = true;
        bad.covers.cover = 100;
        let (refused, refused_allocs) = counted(|| {
            let first = r.build_loading_on(on, &bad);
            (first, r.build_loading_on(on, &at(FRAMES + 1)))
        });
        assert!(
            matches!(
                refused,
                (
                    Ok(Err(BuildError::InvalidReadouts)),
                    Ok(Err(BuildError::InvalidReadouts))
                )
            ),
            "{what}: {refused:?}"
        );
        assert_eq!(
            refused_allocs, 0,
            "a refused staged frame allocated: {what}"
        );
        r.discard();
    }
}

fn chart_picture(
    which: skin_model::chart_image::ChartImage,
    side: u32,
    [w, h]: [u32; 2],
) -> skin_model::chart_image::Fitted {
    let d = tempfile::tempdir().unwrap();
    let file = std::fs::File::create(d.path().join("p.png")).unwrap();
    let mut e = png::Encoder::new(std::io::BufWriter::new(file), w, h);
    e.set_color(png::ColorType::Rgba);
    e.set_depth(png::BitDepth::Eight);
    let texels = [0, 255, 0, 255].repeat(usize::try_from(w * h).unwrap());
    e.write_header().unwrap().write_image_data(&texels).unwrap();
    let dir = skin_model::chart_image::ChartDir::new(d.path()).unwrap();
    let slot = which.slot(side).unwrap().1;
    skin_model::chart_image::read(&dir, "p.png", &[], slot, &|| false, &|_| None)
        .image
        .unwrap()
}

fn snapshots() -> Vec<PresentationSnapshot> {
    let mut out = Vec::new();
    for k in 0..40_u16 {
        let covers = game::Covers {
            sudden: game::Cover {
                amount: k * 20,
                on: k % 3 != 0,
            },
            lift: game::Cover {
                amount: k * 10,
                on: k % 4 == 1,
            },
            hidden: game::Cover {
                amount: 1_000 - k * 20,
                on: k % 2 == 0,
            },
        };
        out.push(snapshot(covers, u64::from(k) * 3 + 1));
    }
    for (sudden, lift) in [(1_000, 0), (0, 1_000), (1_000, 1_000)] {
        let covers = game::Covers {
            sudden: game::Cover {
                amount: sudden,
                on: true,
            },
            lift: game::Cover {
                amount: lift,
                on: true,
            },
            hidden: game::Cover::default(),
        };
        out.push(snapshot(covers, 1));
    }
    out
}

fn snapshot(covers: game::Covers, h: u64) -> PresentationSnapshot {
    PresentationSnapshot {
        options: game::PlayOptions::new(game::HiSpeedSettings::default(), covers).unwrap(),
        hispeed: game::Ratio::new(h, 40),
        target: None,
        display_offset_us: 0,
        adjusting: h.is_multiple_of(2),
        generation: 0,
        sequence: h,
        epoch: 0,
        scratch: game::ScratchInput::NONE,
    }
}

fn simple_presented_frames(chart: &Chart, overlay: &[&str]) {
    let snapshots = snapshots();
    let mut skin = SimpleSkin::new();
    skin.prepare_attempt(chart, None, bms_model::LnMode::Ln)
        .unwrap();
    let mut staging = Staging::new(
        u32::try_from(MAX_SPRITES).unwrap(),
        &skin.canvas([1920, 1080]),
    );
    let v = view(42, 1_234);
    let refs = game::References::all(game::Ratio::integer(150));
    let frame = |staging: &mut Staging, skin: &mut SimpleSkin, k: i64| {
        let i = usize::try_from(k).unwrap() % snapshots.len();
        let (lanes, readouts) = render::presentation::frame(
            &snapshots[i],
            Some(game::Ratio::integer(150)),
            Some(refs),
            bms_model::Speed::NORMAL,
            k % 7 != 6,
        );
        let f = FrameInput {
            lanes,
            readouts,
            overlay,
            ..input(&v, TimeUs(500 * MS + k * FRAME_US), TimeUs(8 * MS), &[])
        };
        staging.build(skin, &f).map(|()| staging.instances().len())
    };
    let (first, first_allocs) = counted(|| frame(&mut staging, &mut skin, 0));
    assert!(first.unwrap() > 0);
    assert_eq!(first_allocs, 0, "a presented first frame allocated");
    let (drawn, later_allocs) = counted(|| {
        (1..FRAMES)
            .map(|k| frame(&mut staging, &mut skin, k))
            .sum::<Result<usize, BuildError>>()
    });
    assert!(drawn.unwrap() > 0);
    assert_eq!(later_allocs, 0, "a presented later frame allocated");
}

fn declarative_lane_frames() {
    let r = offscreen(1_920, 1_080);
    let dir = tempfile::tempdir().unwrap();
    let look = Look {
        structure: true,
        full_lanes: true,
        ..Look::left([255, 0, 0, 255])
    };
    let (b, _) = bundle(&r, dir.path(), &look);
    let chart = lane_chart();
    let ctx = context(&GAUGES, false);
    let mut skin = DeclSkin::new(b.clone());
    skin.prepare(r.gpu(), &attempt(&r, &chart, &ctx)).unwrap();
    let canvas = skin.canvas([1920, 1080]);
    let mut staging = Staging::with_runs(skin.capacity(), skin.run_capacity(), &canvas);
    staging.set_clips(b.clips().clone());
    let v = view(0, 0);
    let frame = |staging: &mut Staging, skin: &mut DeclSkin, now_ms: i64, lanes: LaneView| {
        let f = FrameInput {
            lanes,
            readouts: full_readouts(lanes),
            ..input(&v, TimeUs(now_ms * MS), TimeUs(0), &[])
        };
        staging.build(skin, &f)
    };
    let (first, first_allocs) = counted(|| frame(&mut staging, &mut skin, 900, FULL_LANES));
    assert_eq!(first, Ok(()));
    assert_eq!(
        first_allocs, 0,
        "the full lane fixture's first frame allocated"
    );
    let counts = part_counts(&r, &b, staging.instances());
    assert!(counts.iter().all(|&n| n > 0), "{counts:?}");
    let (later, later_allocs) = counted(|| {
        (1..FRAMES).try_for_each(|k| {
            let lanes = LaneView {
                gain: skin_model::Gain::new(1 + u64::try_from(k % 20).unwrap(), 3),
                cover: u16::try_from(k % 900).unwrap(),
                ..FULL_LANES
            };
            frame(&mut staging, &mut skin, 900 + k, lanes)
        })
    });
    assert_eq!(later, Ok(()));
    assert_eq!(
        later_allocs, 0,
        "the full lane fixture's later frames allocated"
    );
    for (cover, lift) in [(200, 1_000), (1_000, 100), (1_000, 1_000)] {
        assert_eq!(frame(&mut staging, &mut skin, 900, FULL_LANES), Ok(()));
        let counts = part_counts(&r, &b, staging.instances());
        assert!(counts.iter().all(|&n| n > 0), "{counts:?}");
        let zero = LaneView {
            cover,
            lift,
            ..FULL_LANES
        };
        let (built, allocs) = counted(|| frame(&mut staging, &mut skin, 900, zero));
        assert_eq!(built, Ok(()));
        assert_eq!(allocs, 0, "a frame with no field allocated");
        let counts = part_counts(&r, &b, staging.instances());
        let case = format!("cover {cover}, lift {lift}: {counts:?}");
        for p in Part::NOTES {
            assert_eq!(counts[p as usize - 1], 0, "{p:?}, {case}");
        }
        assert!(counts[Part::Sudden as usize - 1] > 0, "{case}");
    }
}

fn declarative_frames(chart: &Chart, taps: &[(u8, TimeUs)], overlay: &[&str], glyphs: usize) {
    let r = offscreen(1_920, 1_080);
    let dir = tempfile::tempdir().unwrap();
    let look = Look {
        copies: 63,
        text: true,
        ..Look::left([255, 0, 0, 255])
    };
    let (b, _) = bundle(&r, dir.path(), &look);
    let ctx = context(&GAUGES, false);
    let mut skin = DeclSkin::new(b.clone());
    skin.prepare(r.gpu(), &attempt(&r, chart, &ctx)).unwrap();
    let line = TextImage::new(b.uvs().get(0).unwrap(), [0.0, 0.0, 1.0, 1.0], 1.0);
    skin.attach_text(TextTable::new(vec![line])).unwrap();
    let (capacity, runs) = (skin.capacity(), skin.run_capacity());
    assert_eq!(capacity, 65);
    let mut staging = Staging::with_runs(capacity, runs, &skin.canvas([1920, 1080]));
    staging.set_clips(b.clips().clone());
    let views: Vec<_> = (0..4)
        .map(|k| {
            let mut v = view(k, 100 * k);
            v.gauges[0].value = rules::GaugeValue(rules::GaugeValue::PERCENT * i64::from(20 * k));
            v
        })
        .collect();
    let mut effects: Vec<JudgeEvent> = Vec::with_capacity(64);
    let mut feed = Feed {
        chart,
        taps,
        next: 0,
        seq: 0,
        held: 0,
        ended: 0,
    };
    let mut frame = |staging: &mut Staging, skin: &mut DeclSkin, k: i64| {
        let now = TimeUs(k * FRAME_US);
        feed.fill(now, &mut effects);
        let v = &views[usize::try_from(k).unwrap() % views.len()];
        let f = FrameInput {
            overlay,
            ..input(v, now, TimeUs(8 * MS), &effects)
        };
        staging.build(skin, &f).map(|()| staging.instances().len())
    };

    let (first, first_allocs) = counted(|| frame(&mut staging, &mut skin, 0));
    assert_eq!(first.unwrap(), 65 + glyphs, "every quad and the overlay");
    assert_eq!(
        first_allocs, 0,
        "a declarative skin's first frame allocated"
    );
    let (drawn, later_allocs) = counted(|| {
        (1..FRAMES)
            .map(|k| frame(&mut staging, &mut skin, k))
            .sum::<Result<usize, BuildError>>()
    });
    assert!(drawn.unwrap() > 0);
    assert_eq!(
        later_allocs, 0,
        "a declarative skin's later frame allocated"
    );
    assert_eq!(overlay_drawn(&staging), glyphs, "the overlay was cut");

    let (resized, resize_allocs) = counted(|| {
        staging.project(&skin.canvas([2560, 1080]));
        (FRAMES..FRAMES + 60)
            .map(|k| frame(&mut staging, &mut skin, k))
            .sum::<Result<usize, BuildError>>()
    });
    assert!(resized.unwrap() > 0);
    assert_eq!(resize_allocs, 0, "a declarative skin's resize allocated");
    assert_eq!(
        staging.scissor(Some(ClipId(0))),
        Scissor::Rect([320, 0, 960, 1080])
    );

    let refusing_ctx = context(&GAUGES, true);
    let mut refusing = DeclSkin::new(b.clone());
    refusing
        .prepare(r.gpu(), &attempt(&r, chart, &refusing_ctx))
        .unwrap();
    let v = view(0, 0);
    let f = FrameInput {
        overlay,
        ..input(&v, TimeUs(0), TimeUs(8 * MS), &[])
    };
    let (refused, error_allocs) = counted(|| staging.build(&mut refusing, &f));
    assert_eq!(refused, Err(BuildError::InconsistentTally));
    assert_eq!(
        error_allocs, 0,
        "a declarative skin's refused frame allocated"
    );
    assert!(staging.instances().is_empty());

    let mut small = Staging::new(8, &skin.canvas([1920, 1080]));
    small.set_clips(b.clips().clone());
    let (dropped, full_allocs) =
        counted(|| small.build(&mut skin, &f).map(|()| small.batch().dropped()));
    assert!(dropped.unwrap() > 0, "the full batch counted no refusal");
    assert_eq!(small.instances().len(), 8 + glyphs);
    assert_eq!(overlay_drawn(&small), glyphs, "the overlay was cut");
    assert_eq!(full_allocs, 0, "a declarative skin's full batch allocated");
}

fn outline_frames(chart: &Chart, overlay: &[&str]) {
    use outline_support::{Value, default_font, text, ttf};
    let mut r = offscreen(1_920, 1_080);
    let font = font_support::build(&font_support::latin("Skin"));
    let dir = outline_support::folder(
        &[("ttf.ttf", font)],
        &[ttf(), outline_support::distance_field()],
        &[
            text("f", 100, Value::Ref(10), [100, 100, 800, 100]),
            text("f", 60, Value::Ref(16), [100, 300, 800, 60]),
            text(
                "d",
                40,
                Value::Literal("Lit".to_owned()),
                [100, 400, 800, 40],
            ),
        ],
    );
    let b = outline_support::bundle_in(&r, dir.path(), &default_font());
    let labels = skin_model::ChartText {
        title: "Title",
        subtitle: "",
        artist: "Artist",
        subartist: "",
        genre: "",
    };
    let ctx = context(&GAUGES, false);
    let a = render::AttemptInput {
        chart,
        context: &ctx,
        text: &labels,
        target: r.target(),
    };
    let token = r.stage(&b, &a, 1).unwrap();
    r.commit(token).unwrap();
    assert_eq!(r.text_report().counts.placements, 3);
    let v = view(0, 0);
    let frame = |k: i64| FrameInput {
        overlay,
        ..input(&v, TimeUs(k * FRAME_US), TimeUs(0), &[])
    };
    let (first, first_allocs) = counted(|| r.build(&frame(0)));
    first.unwrap();
    assert_eq!(first_allocs, 0, "an outline text frame allocated");
    let (later, later_allocs) = counted(|| {
        (1..FRAMES)
            .try_for_each(|k| r.build(&frame(k)))
            .map(|()| FRAMES - 1)
    });
    assert!(later.unwrap() > 0);
    assert_eq!(later_allocs, 0, "a later outline text frame allocated");
    r.submit().unwrap();

    r.enter_loading(1);
    let chosen = skin_model::ChartText {
        title: "Chosen",
        ..labels
    };
    r.prepare_loading_text(1, 1, skin_model::TextSlots::ALL, &chosen);
    let counts = r.text_report().counts;
    assert_eq!((counts.placements, counts.hits), (1, 2), "{counts:?}");
    assert_eq!(common::settle_text(&mut r), Ok(true));
    let at = |k: i64| common::loading_frame(1, TimeUs(k * FRAME_US), TimeUs(0));
    let (first, first_allocs) = counted(|| r.build_loading(&at(0)));
    first.unwrap();
    assert_eq!(first_allocs, 0, "an outline text loading frame allocated");
    let (later, later_allocs) = counted(|| {
        (1..FRAMES)
            .try_for_each(|k| r.build_loading(&at(k)))
            .map(|()| FRAMES - 1)
    });
    assert!(later.unwrap() > 0);
    assert_eq!(
        later_allocs, 0,
        "a later outline text loading frame allocated"
    );
}
