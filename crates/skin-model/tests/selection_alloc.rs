mod selection_support;

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use bms_model::{ChartBuilder, ChartProfile, ChartSummary, Lane, Tempo, TimeUs};
use selection_support::{
    Fx, all, boolean, chart, digits, element, features, folder, int, labels, lamps, levels, list,
    list_element, load, ratio, rect, row_text, view,
};
use skin_model::chart_image::{ChartImage, ChartKey, ChartStretch, ChartTable, ChartUv};
use skin_model::{
    ActionDef, AppReadouts, BpmColors, BpmGraphDef, Button, ChartGraphs, ClickType, FolderId,
    FontRef, FrameUv, GaugeLook, GraphFit, HoverRect, JudgeGraphDef, JudgeGraphKind, LocalTime,
    NumberDef, OwnLamp, PointerDef, PointerHit, RatioBarDef, RatioForm, RatioSource, RowKey,
    RowRef, RowRefKind, RowScore, SelectionDefs, SelectionOrder, SelectionSettings,
    SliderDirection, Source, SpeedReference, SpeedView, TextDef, TextField, TextImage, TextTable,
    TextValue, VolumeReading, WidgetDefs,
};

struct Counting;

static ALLOCS: AtomicU64 = AtomicU64::new(0);
static FREES: AtomicU64 = AtomicU64::new(0);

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

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        if TRACK.try_with(Cell::get).unwrap_or(false) {
            FREES.fetch_add(1, Ordering::Relaxed);
        }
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

fn counted(f: impl FnOnce()) -> u64 {
    let [allocs, frees] = [&ALLOCS, &FREES].map(|c| c.load(Ordering::Relaxed));
    TRACK.with(|t| t.set(true));
    f();
    TRACK.with(|t| t.set(false));
    ALLOCS.load(Ordering::Relaxed) - allocs + FREES.load(Ordering::Relaxed) - frees
}

fn freed(f: impl FnOnce()) -> u64 {
    let before = FREES.load(Ordering::Relaxed);
    TRACK.with(|t| t.set(true));
    f();
    TRACK.with(|t| t.set(false));
    FREES.load(Ordering::Relaxed) - before
}

fn graphs(fast: i64) -> Arc<ChartGraphs> {
    let lane = |l| Lane::new(l).unwrap();
    let mut b = ChartBuilder::new(150_000).bpm(TimeUs(1_000_000), fast);
    for k in 1..=9 {
        b = b.tap(lane(1 + k % 7), TimeUs(100_000 * i64::from(k)));
    }
    let mut chart = b.tap(lane(2), TimeUs(3_000_000)).build().unwrap();
    chart.meta.length = ChartSummary::of(&chart).length;
    let p = ChartProfile::of(&chart, &[]);
    Arc::new(ChartGraphs {
        bins: p.bins().to_vec(),
        bin_seconds: p.bin_seconds(),
        length_ms: p.length_ms(),
        rows: Some(p.speeds().clone()),
        main: Some(Some(Tempo::from_units(150 * Tempo::UNITS_PER_BPM).unwrap())),
    })
}

const NOTES_AT: [i32; 2] = [1_500, 1_000];
const BPM_AT: [i32; 2] = [1_500, 820];

fn skin() -> Fx {
    let mut def = list(24, 11);
    def.text = [
        Some(row_text([0, -40, 200, 20])),
        Some(row_text([0, -40, 200, 20])),
        Some(row_text([0, -40, 200, 20])),
    ];
    def.lamp = lamps([0, -10, 10, 10]);
    def.level = levels([20, -10, 10, 10], 3);
    def.label = labels([40, -10, 10, 10]);
    def.clickable = (0..24).rev().collect();
    let elements = vec![
        list_element(),
        element(Source::Number(0), [500, 0, 10, 10]),
        element(Source::Text(0), [500, 50, 200, 20]),
        element(Source::Text(1), [500, 80, 200, 20]),
        element(Source::RatioBar(0), [800, 0, 20, 200]),
        element(Source::RatioBar(1), [900, 0, 20, 20]),
        element(Source::Number(1), [500, 120, 10, 10]),
        element(Source::RatioBar(2), [1000, 0, 200, 20]),
        element(Source::Number(2), [500, 140, 10, 10]),
        element(Source::Number(3), [500, 160, 10, 10]),
        element(Source::Image(5), [1_300, 0, 100, 40]),
        element(Source::Number(4), [500, 180, 10, 10]),
        element(Source::Number(5), [500, 200, 10, 10]),
        element(Source::Number(6), [500, 220, 10, 10]),
        element(Source::Number(7), [500, 240, 10, 10]),
        element(Source::RatioBar(3), [1_100, 0, 200, 20]),
        element(Source::RatioBar(4), [1_100, 40, 200, 20]),
        element(
            Source::ChartImage {
                which: ChartImage::Stage,
                filter: skin_model::Filter::Linear,
                stretch: ChartStretch::Inner,
            },
            [1_200, 300, 640, 480],
        ),
        element(
            Source::ChartImage {
                which: ChartImage::Banner,
                filter: skin_model::Filter::Linear,
                stretch: ChartStretch::Fill,
            },
            [1_200, 100, 600, 160],
        ),
        {
            let mut e = element(Source::Image(0), [1_200, 900, 8, 8]);
            e.visible = Some(boolean("selected.stagefile"));
            e
        },
        element(Source::JudgeGraph(0), [NOTES_AT[0], NOTES_AT[1], 300, 60]),
        element(Source::BpmGraph(0), [BPM_AT[0], BPM_AT[1], 300, 60]),
        element(Source::Text(2), [500, 110, 200, 20]),
    ];
    let hover = HoverRect {
        x: 0,
        y: 0,
        w: 100,
        h: 40,
    };
    let text = |value| TextDef {
        value,
        font: FontRef::Default,
        align: skin_model::Align::Left,
        overflow: skin_model::Overflow::Spill,
    };
    let skin = load(
        elements,
        WidgetDefs {
            numbers: vec![
                NumberDef {
                    digits: digits(6),
                    value: int("selected.ex"),
                },
                NumberDef {
                    digits: digits(6),
                    value: int("settings.volume_system"),
                },
                NumberDef {
                    digits: digits(6),
                    value: int("app.uptime_s"),
                },
                NumberDef {
                    digits: digits(6),
                    value: int("clock.second"),
                },
                NumberDef {
                    digits: digits(6),
                    value: int("selected.point"),
                },
                NumberDef {
                    digits: digits(6),
                    value: int("selected.max_combo"),
                },
                NumberDef {
                    digits: digits(6),
                    value: int("selected.count.fast"),
                },
                NumberDef {
                    digits: digits(6),
                    value: int("selected.rate.perfect"),
                },
            ],
            texts: vec![
                text(TextValue::Field(TextField::FullTitle)),
                text(TextValue::Selection(skin_model::SelectionText::Place)),
                text(TextValue::Target(skin_model::TargetName::Before(10))),
            ],
            ..WidgetDefs::default()
        },
        SelectionDefs {
            song_list: Some(def),
            pointer: vec![
                PointerDef {
                    element: 10,
                    action: Some(ActionDef {
                        event: 12,
                        click: ClickType::Halves,
                    }),
                    hover: Some(hover),
                    search: false,
                    region: Some(rect([1_300, 0, 100, 40])),
                },
                PointerDef {
                    element: 1,
                    action: None,
                    hover: Some(hover),
                    search: false,
                    region: None,
                },
            ],
            ratio_bars: vec![
                RatioBarDef {
                    image: 3,
                    form: RatioForm::Bar { vertical: true },
                    source: RatioSource::ExRate,
                },
                RatioBarDef {
                    image: 4,
                    form: RatioForm::Slider {
                        direction: SliderDirection::Down,
                        range: skin_model::Ratio {
                            numerator: 601,
                            denominator: 2,
                        },
                        changeable: true,
                    },
                    source: RatioSource::ListPosition,
                },
                RatioBarDef {
                    image: 3,
                    form: RatioForm::Bar { vertical: false },
                    source: RatioSource::SystemVolume,
                },
                RatioBarDef {
                    image: 3,
                    form: RatioForm::Bar { vertical: false },
                    source: RatioSource::JudgeRate(0),
                },
                RatioBarDef {
                    image: 3,
                    form: RatioForm::Bar { vertical: false },
                    source: RatioSource::ComboRate,
                },
            ],
            judge_graphs: vec![JudgeGraphDef {
                kind: JudgeGraphKind::Notes,
                delay: TimeUs(0),
                reverse: false,
                back: true,
                chips: 0,
                solid: 0,
                fit: GraphFit::Stretch,
            }],
            bpm_graphs: vec![BpmGraphDef {
                delay: TimeUs(0),
                line_width: 2,
                colors: BpmColors::DEFAULT,
                solid: 0,
            }],
        },
    )
    .unwrap();
    Fx::new(skin)
}

fn app(ms: i64) -> AppReadouts {
    let k = u8::try_from(ms / 16 % 60).unwrap();
    AppReadouts {
        fps: u16::from(k),
        uptime_us: ms * 1_000_000 + 3_600_000_000,
        local: LocalTime {
            year: 2_026 + u16::from(k),
            month: 1 + k % 12,
            day: 1 + k % 31,
            hour: k % 24,
            minute: k,
            second: 59 - k,
        },
    }
}

fn settings(ms: i64) -> SelectionSettings {
    let k = u32::try_from(ms / 16).unwrap();
    SelectionSettings {
        display_offset_ms: i32::try_from(ms).unwrap() - 1_000,
        system_volume: VolumeReading::of_gain(f32::from(u8::try_from(k % 101).unwrap()) / 100.0),
        key_volume: VolumeReading::of_gain(f32::from(u8::try_from(k % 101).unwrap()) / 100.0),
        background_volume: VolumeReading::of_gain(
            f32::from(u8::try_from(k % 101).unwrap()) / 100.0,
        ),
        speed: if k % 2 == 0 {
            SpeedView::Classic
        } else {
            SpeedView::Floating {
                reference: SpeedReference::Main,
                green: 1 + k,
            }
        },
        order: [
            SelectionOrder::Title,
            SelectionOrder::Artist,
            SelectionOrder::Level,
            SelectionOrder::Modified,
        ][usize::try_from(k % 4).unwrap()],
        gauge: (k % 3 > 0).then_some(GaugeLook::Normal),
        covers_on: [k % 2 == 0, k % 3 == 0, k % 5 == 0],
        gauge_shift: if k % 2 == 1 {
            skin_model::GaugeShift::PlayToEnd
        } else {
            skin_model::GaugeShift::Close
        },
        gauge_shift_floor: skin_model::ShiftFloor::Normal,
        assignment: [
            None,
            Some(rules::Assignment::ComboPriority),
            Some(rules::Assignment::NearestTiesEarlier),
        ][usize::try_from(k % 3).unwrap()],
        bga: skin_model::SelectionBga {
            index: u8::try_from(k % 3).unwrap(),
            shown: k % 3 == 0,
        },
        lane_option: u8::try_from(k % 5).unwrap(),
        assist: bms_model::AssistOptions::NONE,
    }
}

const KEY: ChartKey = ChartKey {
    renderer: 1,
    installation: 2,
    atlas: 3,
    generation: 4,
};

fn chart_table(ms: i64) -> Option<ChartTable> {
    let uv = |native| ChartUv {
        uv: FrameUv {
            uv: [0.0, 0.0, 0.25, 0.25],
            layer: 9,
        },
        native,
    };
    let table = ChartTable::new(Some(uv([640, 480])), None, Some(uv([300, 80])));
    match ms / 16 % 3 {
        0 => Some(table.keyed(KEY)),
        1 => None,
        _ => Some(table.keyed(ChartKey {
            generation: 5,
            ..KEY
        })),
    }
}

#[test]
fn a_selection_build_allocates_nothing() {
    let mut fx = skin();
    let line = TextImage::new(
        FrameUv {
            uv: [0.0, 0.0, 0.5, 0.5],
            layer: 0,
        },
        [0.0, 0.0, 1.0, 1.0],
        1.0,
    );
    let rows: Vec<_> = (0..40)
        .map(|i| {
            let mut r = match i % 7 {
                0 => folder(&format!("f{i}"), 3),
                1 => all(40),
                _ => chart(&format!("c{i}")),
            };
            r.level_value = i;
            r.difficulty = u8::try_from(i % 6).ok().filter(|&d| d > 0);
            r.features = features(i % 2 == 0, i % 3 == 0);
            r.random = i % 4 == 0;
            r.score = match i % 3 {
                0 => RowScore::Unplayed,
                1 => RowScore::NoBest {
                    plays: 2,
                    lamp: None,
                },
                _ => RowScore::Best {
                    plays: 3,
                    ex: 100,
                    bp: 2,
                    lamp: OwnLamp::Cleared {
                        gauge: 0,
                        rank: 1,
                        look: GaugeLook::Hard,
                    },
                },
            };
            r
        })
        .collect();
    let mut total = 0;
    for cursor in [0_usize, 5, 20, 39] {
        let mut v = view(rows.clone(), Some(cursor));
        v.position = ratio(u64::try_from(cursor).unwrap(), 39);
        v.totals = skin_model::PlayerTotals {
            plays: 7 + u64::try_from(cursor).unwrap(),
            clears: 3,
            counts: [101, 202, 303, 404, 505],
            play_us: 12_345_900_000,
        };
        if let Some(c) = v.selected.as_mut() {
            c.max_ex = Some(300);
            c.judge_class = u8::try_from(cursor % 5).ok();
            c.summary = Some(selection_support::summary(200, 30, 0, 90, 150, 150));
            c.clears = 1;
            let mut tally = eval::Tally::default();
            tally.counts.perfect = 120;
            tally.counts.great = 80;
            tally.early.great = 50;
            tally.max_combo = 150;
            c.best = Some(skin_model::SelectedBest {
                max_combo: 190,
                play: skin_model::BestPlay { tally, notes: 230 },
            });
            c.graphs = Some(graphs(200_000 + 10_000 * i64::try_from(cursor).unwrap()));
        }
        let mut bare = v.clone();
        if let Some(c) = bare.selected.as_mut() {
            c.best = None;
            c.clears = 0;
        }
        let labels = skin_model::SelectionLabels {
            targets: skin_model::TargetNames {
                chosen: "MAX".to_owned(),
                before: std::array::from_fn(|i| format!("RANK {i}")),
                after: std::array::from_fn(|i| format!("NEXT {i}")),
            },
            ..selection_support::labels_of()
        };
        fx.skin.update_selection(&mut fx.sel, &v, &labels).unwrap();
        let texts = TextTable::new(vec![line; fx.skin.text_slots()]);
        let row_texts = TextTable::new(vec![line; fx.skin.song_list_slots()]);
        fx.skin
            .attach_selection_text(&mut fx.sel, texts, row_texts)
            .unwrap();
        fx.sel.set_chart_images(chart_table(0));
        fx.sel.set_chart_live(Some(KEY));
        fx.frame(0);
        assert_eq!(fx.batch.quads().iter().filter(|q| q.layer == 9).count(), 2);
        let in_graphs = |fx: &Fx, [x, y]: [i32; 2]| {
            fx.batch
                .quads()
                .iter()
                .filter(|q| {
                    q.rect[0] >= x as f32 && q.rect[1] >= y as f32 && q.rect[1] < (y + 60) as f32
                })
                .count()
        };
        let drawn = v.selected.is_some();
        assert_eq!(
            in_graphs(&fx, NOTES_AT) > 0,
            drawn,
            "{cursor}: the notes graph"
        );
        assert_eq!(in_graphs(&fx, BPM_AT) > 0, drawn, "{cursor}: the BPM graph");
        total += counted(|| {
            for view in [&bare, &v] {
                fx.skin
                    .update_selection(&mut fx.sel, view, &labels)
                    .unwrap();
            }
        });
        for ms in (0..2_000).step_by(16) {
            fx.timers.change = Some(TimeUs(0));
            fx.timers.panels[0] = (ms > 1_000).then_some(TimeUs(1_000_000));
            fx.app = app(ms);
            total += counted(|| {
                fx.skin
                    .update_selection_settings(&mut fx.sel, &settings(ms))
                    .unwrap();
                fx.sel.set_chart_images(chart_table(ms));
                fx.sel.set_chart_live(Some(KEY));
                fx.sel.write_chart_fields();
                fx.frame(ms);
                std::hint::black_box(fx.skin.drag_at(&fx.sel, [910.0, 30.0], fx.target));
            });
        }
    }
    assert_eq!(total, 0);
    let (_dir, skin) = selection_support::bitmap_list(5, 2);
    let mut fx = Fx::new(skin);
    let mut bitmap_total = 0;
    for cursor in [0_usize, 2, 4] {
        let rows = vec![
            chart("AB"),
            chart("BA"),
            chart("ABAB"),
            chart("B"),
            chart("A"),
        ];
        fx.view(&view(rows, Some(cursor)));
        fx.skin.attach_selection_bitmap_text(&mut fx.sel);
        fx.frame(0);
        assert!(fx.batch.quads().len() > 5);
        for ms in (0..500).step_by(16) {
            bitmap_total += counted(|| fx.frame(ms));
        }
    }
    assert_eq!(bitmap_total, 0);
    let mut fx = crate::skin();
    let long = |i: usize| PathBuf::from(format!("{}{i:03}", "p".repeat(257)));
    let rows: Vec<_> = (0..60)
        .map(|i| {
            let mut r = if i < 30 {
                chart(&format!("c{i}"))
            } else {
                folder(&format!("f{i}"), 2)
            };
            assert_eq!(long(i).as_os_str().len(), 260);
            r.key = if i < 30 {
                RowKey::Chart(long(i))
            } else {
                RowKey::Folder(FolderId::new(long(i)))
            };
            r.index = Some(u32::try_from(i).unwrap());
            r
        })
        .collect();
    let mut pointer_total = 0;
    let (mut actions, mut drags) = (0, 0);
    let mut hits = [0_u32; 2];
    for (cursor, kind, first) in [(11, RowRefKind::Chart, 0), (41, RowRefKind::Folder, 30)] {
        let mut v = view(rows.clone(), Some(cursor));
        v.position = ratio(u64::try_from(cursor).unwrap(), 59);
        v.list_revision = 9;
        fx.view(&v);
        let texts = TextTable::new(vec![line; fx.skin.text_slots()]);
        let row_texts = TextTable::new(vec![line; fx.skin.song_list_slots()]);
        fx.skin
            .attach_selection_text(&mut fx.sel, texts, row_texts)
            .unwrap();
        fx.frame(0);
        pointer_total += counted(|| {
            for k in 0..100_u16 {
                let x = if k % 2 == 0 { 1_350.0 } else { 1_500.0 };
                fx.pointer = Some([x, 20.0 + f32::from(k % 20)]);
                fx.frame(i64::from(k) * 16);
                let press = fx
                    .skin
                    .hit_at(&fx.sel, [1_310.0, 20.0], fx.target, Button::Right);
                if let Some(PointerHit::Action { event: 12, .. }) = press.hit {
                    actions += 1;
                }
            }
            for k in 0..50_u16 {
                let slot = k % 24;
                let want = PointerHit::Row {
                    row: RowRef {
                        list_revision: 9,
                        index: first + u32::from(slot),
                        kind,
                    },
                    button: Button::Left,
                };
                let at = [110.0, 100.0 * f32::from(slot) + 25.0];
                if fx.skin.hit_at(&fx.sel, at, fx.target, Button::Left).hit == Some(want) {
                    hits[usize::from(kind == RowRefKind::Folder)] += 1;
                }
            }
            for k in 0..25_u16 {
                let at = [910.0, 20.0 + 10.0 * f32::from(k)];
                if fx.skin.drag_at(&fx.sel, at, fx.target).is_some() {
                    drags += 1;
                }
            }
        });
    }
    assert_eq!(pointer_total, 0);
    assert_eq!((actions, hits, drags), (100, [50, 50], 50));
    assert_eq!(size_of::<RowRef>(), 16);
    assert!(
        counted(|| {
            std::hint::black_box(vec![0_u8; 1]);
        }) > 0
    );
    let boxed = std::hint::black_box(Box::new(7_u64));
    assert_eq!(freed(|| drop(boxed)), 1);
}
