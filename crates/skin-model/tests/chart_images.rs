mod lanes_support;
mod play_support;
mod widget_support;

use bms_model::TimeUs;
use skin_model::chart_image::{ChartImage, ChartKey, ChartStretch, ChartTable, ChartUv};

const KEY: ChartKey = ChartKey {
    renderer: 1,
    installation: 2,
    atlas: 3,
    generation: 4,
};

fn table(stage: Option<ChartUv>, back: Option<ChartUv>) -> ChartTable {
    ChartTable::new(stage, back, None).keyed(KEY)
}
use skin_model::{
    AtlasError, AtlasLimits, DecisionDefs, ElementDef, Filter, FrameUv, GUTTER, KeptLayers, Layout,
    LoadError, LoadState, Loading, LoadingFrame, MIN_TEXT_SIDE, Native, Place, QuadBatch,
    ResultDefs, ScreenKind, SelectionDefs, Skin, Source, TimerRef, UvTable, Variant, field, timer,
};

use lanes_support::rect;
use play_support::{Harness, VIEW, def, load, uvs, white_sheet};
use widget_support::{boolean, chart};

const STAGE: [i32; 4] = [100, 100, 400, 300];
const BACK: [i32; 4] = [600, 100, 400, 300];
const BACK_MARK: [i32; 4] = [1_100, 100, 50, 50];
const NO_BACK_MARK: [i32; 4] = [1_200, 100, 50, 50];

fn stage_uv(native: [u32; 2]) -> ChartUv {
    ChartUv {
        uv: FrameUv {
            uv: [0.0, 0.0, 0.25, 0.25],
            layer: 9,
        },
        native,
    }
}

fn back_uv(native: [u32; 2]) -> ChartUv {
    ChartUv {
        uv: FrameUv {
            uv: [0.5, 0.0, 0.75, 0.25],
            layer: 9,
        },
        native,
    }
}

fn chart_image(which: ChartImage, stretch: ChartStretch, r: [i32; 4]) -> ElementDef {
    ElementDef {
        source: Source::ChartImage {
            which,
            filter: Filter::Linear,
            stretch,
        },
        track: rect(r),
        timer: TimerRef::Builtin(timer::SCREEN),
        visible: None,
        blend: skin_model::Blend::Alpha,
        clip: None,
        place: Place::SCREEN,
    }
}

fn mark(r: [i32; 4], visible: &str) -> ElementDef {
    ElementDef {
        source: Source::Image(0),
        visible: Some(boolean(visible)),
        ..chart_image(ChartImage::Stage, ChartStretch::Fill, r)
    }
}

fn skin() -> Skin {
    load(
        Vec::new(),
        vec![
            chart_image(ChartImage::Stage, ChartStretch::Fill, STAGE),
            chart_image(ChartImage::Back, ChartStretch::Fill, BACK),
            mark(BACK_MARK, "chart.backbmp"),
            mark(NO_BACK_MARK, "!chart.backbmp"),
        ],
    )
    .unwrap()
}

fn drawn(batch: &QuadBatch) -> Vec<([f32; 4], [f32; 4])> {
    batch.quads().iter().map(|q| (q.rect, q.uv)).collect()
}

fn f(r: [i32; 4]) -> [f32; 4] {
    r.map(|v| v as f32)
}

struct Loader {
    skin: Skin,
    uvs: UvTable,
    loading: Loading,
    batch: QuadBatch,
}

impl Loader {
    fn new(skin: Skin) -> Self {
        Self {
            uvs: uvs(&skin),
            loading: {
                let mut l = skin.prepare_loading(skin_model::Side::Left);
                l.set_chart_live(Some(KEY));
                l
            },
            batch: QuadBatch::with_capacity(skin.quad_capacity(), skin.run_capacity()),
            skin,
        }
    }

    fn build(&mut self) {
        self.batch.clear();
        let layout = Layout::AUTHOR;
        let frame = LoadingFrame {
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
            now: TimeUs(100_000),
            load: LoadState {
                since: TimeUs(0),
                percent: 0,
            },
            target: [1_920, 1_080],
            layout: &layout,
            turntable: 0,
            lanes: VIEW,
            covers: play_support::readouts_for(VIEW).covers,
            gauge: None,
            play_level: None,
            lane_option: 0,
        };
        self.skin
            .build_loading(&mut self.loading, &frame, &self.uvs, &mut self.batch)
            .unwrap();
    }

    fn field(&self, slot: u16) -> i32 {
        self.loading.state().fields[usize::from(slot)]
    }
}

#[test]
fn loading_frames_wait_for_the_images_to_be_published() {
    let mut l = Loader::new(skin());
    l.build();
    assert_eq!(drawn(&l.batch), Vec::new(), "unavailable");

    let back = back_uv([640, 480]);
    l.loading.set_chart_images(Some(table(None, Some(back))));
    l.build();
    assert_eq!(
        drawn(&l.batch),
        vec![(f(BACK), back.uv.uv), (f(BACK_MARK), drawn(&l.batch)[1].1)]
    );
    assert_eq!(l.batch.quads()[0].layer, 9);
    assert_eq!(
        (
            l.field(field::CHART_STAGEFILE),
            l.field(field::CHART_BACKBMP)
        ),
        (0, 1)
    );

    l.loading
        .set_chart_images(Some(ChartTable::ABSENT.keyed(KEY)));
    l.build();
    let rects: Vec<_> = drawn(&l.batch).into_iter().map(|(r, _)| r).collect();
    assert_eq!(rects, vec![f(NO_BACK_MARK)], "absent: the negation holds");
    assert_eq!(l.field(field::CHART_BACKBMP), 0);

    l.loading.set_chart_images(None);
    l.build();
    assert_eq!(drawn(&l.batch), Vec::new(), "unavailable again");
}

#[test]
fn a_reset_keeps_the_published_images() {
    let mut l = Loader::new(skin());
    let table = table(Some(stage_uv([640, 480])), None);
    l.loading.set_chart_images(Some(table));
    l.loading.reset();
    assert_eq!(l.loading.chart_images(), Some(&table));
}

#[test]
fn a_play_draws_its_images_and_reads_their_fields() {
    let mut h = Harness::new(skin(), &chart(), &play_support::full(0));
    h.play.set_chart_live(Some(KEY));
    h.frame(0, &[]);
    let rects: Vec<_> = drawn(&h.batch).into_iter().map(|(r, _)| r).collect();
    assert_eq!(rects, vec![f(NO_BACK_MARK)], "absent until set");
    assert_eq!(h.field(field::CHART_STAGEFILE), 0);

    let (stage, back) = (stage_uv([640, 480]), back_uv([640, 480]));
    h.play.set_chart_images(table(Some(stage), Some(back)));
    h.frame(10, &[]);
    let got = drawn(&h.batch);
    assert_eq!(got[0], (f(STAGE), stage.uv.uv));
    assert_eq!(got[1], (f(BACK), back.uv.uv));
    assert_eq!(got[2].0, f(BACK_MARK));
    assert_eq!(got.len(), 3);
    assert_eq!(
        (
            h.field(field::CHART_STAGEFILE),
            h.field(field::CHART_BACKBMP)
        ),
        (1, 1)
    );
}

#[test]
fn stretches_meet_the_native_size() {
    let r = [100.0, 100.0, 400.0, 100.0];
    let n = [200, 100];
    let place = |s: ChartStretch| s.place(r, n);
    assert_eq!(place(ChartStretch::Fill), (r, None));
    assert_eq!(
        place(ChartStretch::Inner),
        ([200.0, 100.0, 200.0, 100.0], None)
    );
    assert_eq!(
        place(ChartStretch::Outer),
        ([100.0, 50.0, 400.0, 200.0], None)
    );
    assert_eq!(
        place(ChartStretch::FitWidth),
        ([100.0, 50.0, 400.0, 200.0], None)
    );
    assert_eq!(
        place(ChartStretch::FitHeight),
        ([200.0, 100.0, 200.0, 100.0], None)
    );
    assert_eq!(
        place(ChartStretch::NoExpanding),
        (r, Some(Native::NoLarger(n)))
    );
    assert_eq!(place(ChartStretch::NoResize), (r, Some(Native::Exact(n))));
    let tall = [100, 200];
    assert_eq!(
        ChartStretch::Inner.place(r, tall),
        ([275.0, 100.0, 50.0, 100.0], None)
    );
    assert_eq!(
        ChartStretch::Outer.place(r, tall),
        ([100.0, -250.0, 400.0, 800.0], None)
    );
    assert_eq!(ChartStretch::Inner.place(r, [0, 10]), (r, None));
}

#[test]
fn a_chart_image_draws_its_stretched_rect() {
    let s = load(
        Vec::new(),
        vec![chart_image(
            ChartImage::Stage,
            ChartStretch::Inner,
            [100, 100, 400, 100],
        )],
    )
    .unwrap();
    let mut h = Harness::new(s, &chart(), &play_support::full(0));
    h.play.set_chart_live(Some(KEY));
    h.play
        .set_chart_images(table(Some(stage_uv([200, 100])), None));
    h.frame(0, &[]);
    assert_eq!(drawn(&h.batch)[0].0, [200.0, 100.0, 200.0, 100.0]);
}

#[test]
fn a_chart_image_is_play_and_results_and_keeps_a_chart_layer() {
    let element = || chart_image(ChartImage::Stage, ChartStretch::Fill, STAGE);
    let selection_of = |which| {
        Skin::new_selection(
            def(
                Vec::new(),
                white_sheet(),
                vec![ElementDef {
                    timer: TimerRef::Builtin(skin_model::selection_timer::SCREEN),
                    ..chart_image(which, ChartStretch::Fill, STAGE)
                }],
            ),
            SelectionDefs::default(),
        )
    };
    for which in [ChartImage::Stage, ChartImage::Banner] {
        let selection = selection_of(which).unwrap();
        assert!(selection.has_chart_images(), "{which:?}");
        assert!(!selection.kept_layers().chart, "{which:?}");
    }
    assert!(matches!(
        selection_of(ChartImage::Back),
        Err(LoadError::SourceKind {
            kind: ScreenKind::Selection,
            ..
        })
    ));
    let banner = || chart_image(ChartImage::Banner, ChartStretch::Fill, STAGE);
    assert!(matches!(
        load(Vec::new(), vec![banner()]),
        Err(LoadError::SourceKind {
            kind: ScreenKind::Play,
            ..
        })
    ));
    assert!(matches!(
        Skin::new_result(
            def(
                Vec::new(),
                white_sheet(),
                vec![ElementDef {
                    timer: TimerRef::Builtin(skin_model::result_timer::SCREEN),
                    ..banner()
                }],
            ),
            ResultDefs::default(),
        ),
        Err(LoadError::SourceKind {
            kind: ScreenKind::Result,
            ..
        })
    ));
    let result = Skin::new_result(
        def(
            Vec::new(),
            white_sheet(),
            vec![ElementDef {
                timer: TimerRef::Builtin(skin_model::result_timer::SCREEN),
                ..element()
            }],
        ),
        ResultDefs::default(),
    )
    .unwrap();
    assert!(result.has_chart_images());
    assert!(result.kept_layers().chart);
    let decision = Skin::new_decision(
        def(Vec::new(), white_sheet(), vec![element()]),
        DecisionDefs::default(),
    );
    assert!(matches!(decision, Err(LoadError::SourceKind { .. })));

    let plain = load(Vec::new(), Vec::new()).unwrap();
    assert!(!plain.has_chart_images());
    assert_eq!(plain.kept_layers(), KeptLayers::NONE);
    let s = skin();
    assert!(s.has_chart_images());
    assert_eq!(
        s.kept_layers(),
        KeptLayers {
            text: false,
            chart: true
        }
    );
    let limits = AtlasLimits {
        max_side: 8_192,
        max_layers: 16,
        reserved_layers: 1,
    };
    let atlas = s.atlas(Variant::Lo, limits, &|| false).unwrap();
    assert_eq!(
        atlas.side(),
        MIN_TEXT_SIDE,
        "a chart layer alone sets the least side"
    );
    assert_eq!(atlas.text_layer(), None);
    let pages = u16::try_from(atlas.pages().len()).unwrap();
    assert_eq!(atlas.chart_layer(), Some(1 + pages));
    let side = u64::from(MIN_TEXT_SIDE);
    assert_eq!(
        s.sheet()
            .plan_keeping(Variant::Lo, limits, s.kept_layers())
            .unwrap(),
        (1 + u64::from(pages) + 1) * side * side
    );
    let both = KeptLayers {
        text: true,
        chart: true,
    };
    let a = s
        .sheet()
        .atlas_keeping(Variant::Lo, limits, both, &|| false)
        .unwrap();
    assert_eq!(a.text_layer(), Some(1 + pages));
    assert_eq!(a.chart_layer(), Some(2 + pages));
    assert_eq!(
        s.sheet().plan_keeping(Variant::Lo, limits, both).unwrap(),
        (1 + u64::from(pages) + 2) * side * side
    );
    assert!(matches!(
        a.rebind(s.sheet(), Variant::Lo, true),
        Err(AtlasError::NotHeld)
    ));
    assert!(a.rebind_keeping(s.sheet(), Variant::Lo, both).is_ok());
    let tight = AtlasLimits {
        max_layers: 1 + pages as u32 + 1,
        ..limits
    };
    assert!(
        s.sheet()
            .atlas_keeping(Variant::Lo, tight, both, &|| false)
            .is_err()
    );
}

#[test]
fn a_skin_without_its_chart_layer_keeps_none() {
    let limits = AtlasLimits {
        max_side: 8_192,
        max_layers: 16,
        reserved_layers: 1,
    };
    let mut s = skin();
    let with = s
        .sheet()
        .plan_keeping(Variant::Lo, limits, s.kept_layers())
        .unwrap();
    s.without_chart_layer();
    assert!(!s.has_chart_images());
    assert_eq!(s.kept_layers(), KeptLayers::NONE);
    let atlas = s.atlas(Variant::Lo, limits, &|| false).unwrap();
    assert_eq!(atlas.chart_layer(), None);
    assert!(
        atlas.side() < MIN_TEXT_SIDE,
        "no kept layer sets the least side: {}",
        atlas.side()
    );
    let without = s
        .sheet()
        .plan_keeping(Variant::Lo, limits, s.kept_layers())
        .unwrap();
    assert!(without < with, "{without} < {with}");
    let mut h = Harness::new(s, &chart(), &play_support::full(0));
    h.play.set_chart_live(Some(KEY));
    h.frame(0, &[]);
    let mut kept = Harness::new(skin(), &chart(), &play_support::full(0));
    kept.play.set_chart_live(Some(KEY));
    kept.frame(0, &[]);
    assert_eq!(drawn(&h.batch), drawn(&kept.batch));
}

fn big_skin(cells: usize, side: u32) -> Skin {
    let sheet = skin_model::Sheet::new(
        play_support::white_root(),
        vec![skin_model::FileDef {
            path: "white.png".into(),
            hi: None,
        }],
        (0..cells)
            .map(|i| skin_model::ImageDef {
                file: 0,
                rect: Some([0, 0, side + u32::try_from(i).unwrap(), side]),
                grid: [1, 1],
                cycle: None,
                filter: Filter::Linear,
            })
            .collect(),
    )
    .unwrap();
    let mut elements = vec![chart_image(ChartImage::Back, ChartStretch::Fill, BACK)];
    for i in 0..cells {
        elements.push(ElementDef {
            source: Source::Image(u32::try_from(i).unwrap()),
            ..mark(STAGE, "true")
        });
    }
    Skin::new(def(Vec::new(), sheet, elements)).unwrap()
}

#[test]
fn the_chart_layer_is_given_up_only_where_it_does_not_fit() {
    let lo = Variant::Lo;
    let mut s = skin();
    let roomy = AtlasLimits {
        max_side: 8_192,
        max_layers: 16,
        reserved_layers: 1,
    };
    assert!(s.fit_chart_layer(lo, roomy).is_none());
    assert!(s.has_chart_images());

    let mut s = skin();
    let tight = AtlasLimits {
        max_layers: 2,
        ..roomy
    };
    assert!(matches!(
        s.fit_chart_layer(lo, tight),
        Some(AtlasError::Limits)
    ));
    assert!(!s.has_chart_images());
    assert!(s.atlas(lo, tight, &|| false).is_ok());

    let mut s = big_skin(3, 1_500);
    let four = AtlasLimits {
        max_side: 2_048,
        max_layers: 4,
        reserved_layers: 1,
    };
    assert!(matches!(
        s.fit_chart_layer(lo, four),
        Some(AtlasError::TooManyPages)
    ));
    assert!(!s.has_chart_images());
    assert_eq!(
        s.sheet().plan_keeping(lo, four, s.kept_layers()).unwrap(),
        4 * 1_536 * 1_536,
        "three pages and the reserved layer, at a side the chart layer no longer raises"
    );

    let mut s = big_skin(3, 8_000);
    let big = AtlasLimits {
        max_side: 8_192,
        max_layers: 16,
        reserved_layers: 1,
    };
    assert!(matches!(
        s.fit_chart_layer(lo, big),
        Some(AtlasError::AtlasTooLarge { .. })
    ));
    assert!(!s.has_chart_images());
    let without = s.sheet().plan_keeping(lo, big, s.kept_layers()).unwrap();
    assert!(without <= skin_model::MAX_ATLAS_TEXELS, "{without}");

    let mut s = big_skin(1, 9_000);
    assert!(s.fit_chart_layer(lo, big).is_none());
    assert!(s.has_chart_images());
    assert!(matches!(
        s.atlas(lo, big, &|| false),
        Err(AtlasError::CellTooLarge { .. })
    ));
}

#[cfg(feature = "dev-tools")]
#[test]
fn a_plans_shape_names_its_side_pages_and_layers() {
    let limits = AtlasLimits {
        max_side: 8_192,
        max_layers: 16,
        reserved_layers: 1,
    };
    let s = skin();
    let kept = KeptLayers {
        text: true,
        chart: true,
    };
    let shape = s.sheet().plan_shape(Variant::Lo, limits, kept).unwrap();
    assert_eq!(shape.side, MIN_TEXT_SIDE);
    assert_eq!(shape.layers, 1 + shape.pages + 2);
    assert_eq!(
        shape.texels,
        s.sheet().plan_keeping(Variant::Lo, limits, kept).unwrap()
    );
    assert_eq!(
        shape.texels,
        u64::from(shape.layers) * u64::from(shape.side) * u64::from(shape.side)
    );
    let none = s
        .sheet()
        .plan_shape(Variant::Lo, limits, KeptLayers::NONE)
        .unwrap();
    assert_eq!(none.layers, 1 + none.pages);
    assert!(none.side < shape.side);
}

#[test]
fn slots_and_uvs_cover_the_content_only() {
    let (origin, slot) = ChartImage::Back.slot(2_048).unwrap();
    assert_eq!((origin, slot.size()), ([1_024, 0], [1_024, 1_024]));
    assert_eq!(ChartImage::Stage.slot(2_048).unwrap().0, [0, 0]);
    let (at, banner) = ChartImage::Banner.slot(2_048).unwrap();
    assert_eq!((at, banner.size()), ([0, 1_024], [1_024, 512]));
    assert!(ChartImage::Stage.slot(40).is_none());
    for side in [2_048, 4_096, 8_192] {
        let rects = ChartImage::ALL.map(|w| {
            let ([x, y], s) = w.slot(side).unwrap();
            let [sw, sh] = s.size();
            assert!(x + sw <= side && y + sh <= side, "{w:?} in {side}");
            [x, y, x + sw, y + sh]
        });
        for (i, a) in rects.iter().enumerate() {
            for b in rects.iter().skip(i + 1) {
                let apart = a[2] <= b[0] || b[2] <= a[0] || a[3] <= b[1] || b[3] <= a[1];
                assert!(apart, "{a:?} and {b:?} in {side}");
            }
        }
    }

    let d = tempfile::tempdir().unwrap();
    image::RgbaImage::from_pixel(5, 3, image::Rgba([9, 9, 9, 255]))
        .save(d.path().join("s.png"))
        .unwrap();
    let dir = skin_model::chart_image::ChartDir::new(d.path()).unwrap();
    let read = skin_model::chart_image::read(&dir, "s.png", &[], slot, &|| false, &|_| None);
    let fitted = read.image.unwrap();
    let uv = ChartUv::of(&fitted, ChartImage::Back, 2_048, 7).unwrap();
    let at = |v: u32| v as f32 / 2_048.0;
    assert_eq!(
        uv.uv.uv,
        [
            at(1_024 + GUTTER),
            at(GUTTER),
            at(1_024 + GUTTER + 5),
            at(GUTTER + 3)
        ]
    );
    assert_eq!((uv.uv.layer, uv.native), (7, [5, 3]));
    let big = image::RgbaImage::from_pixel(1_500, 10, image::Rgba([9; 4]));
    big.save(d.path().join("b.png")).unwrap();
    let wide = skin_model::chart_image::read(
        &dir,
        "b.png",
        &[],
        ChartImage::Stage.slot(4_096).unwrap().1,
        &|| false,
        &|_| None,
    )
    .image
    .unwrap();
    assert!(ChartUv::of(&wide, ChartImage::Stage, 2_048, 7).is_none());
}

#[test]
fn a_cells_uv_covers_its_content_at_its_origin() {
    use skin_model::chart_image::{POOL_LAYER, Slot};
    let d = tempfile::tempdir().unwrap();
    image::RgbaImage::from_pixel(50, 30, image::Rgba([9, 9, 9, 255]))
        .save(d.path().join("s.png"))
        .unwrap();
    let dir = skin_model::chart_image::ChartDir::new(d.path()).unwrap();
    let cell = Slot::new([128, 64]).unwrap();
    let fitted = skin_model::chart_image::read(&dir, "s.png", &[], cell, &|| false, &|_| None)
        .image
        .unwrap();
    let side = 1_536;
    let layer = 3 | POOL_LAYER;
    let uv = ChartUv::at(&fitted, [256, 704], cell, side, layer).unwrap();
    let at = |v: u32| v as f32 / side as f32;
    assert_eq!(
        uv.uv.uv,
        [
            at(256 + GUTTER),
            at(704 + GUTTER),
            at(256 + GUTTER + 50),
            at(704 + GUTTER + 30)
        ]
    );
    assert_eq!((uv.uv.layer, uv.native), (layer, [50, 30]));
    assert!(ChartUv::at(&fitted, [side - 128, side - 64], cell, side, 0).is_some());
    assert!(ChartUv::at(&fitted, [side - 127, 0], cell, side, 0).is_none());
    assert!(ChartUv::at(&fitted, [0, side - 63], cell, side, 0).is_none());
    assert!(ChartUv::at(&fitted, [u32::MAX, 0], cell, side, 0).is_none());
    let small = Slot::new([64, 64]).unwrap();
    assert!(ChartUv::at(&fitted, [0, 0], small, side, 0).is_none());
    for which in ChartImage::ALL {
        let (origin, slot) = which.slot(2_048).unwrap();
        assert_eq!(
            ChartUv::of(&fitted, which, 2_048, 7),
            ChartUv::at(&fitted, origin, slot, 2_048, 7),
            "{which:?}"
        );
    }
}

fn selection_of(elements: Vec<ElementDef>) -> Skin {
    let elements = elements
        .into_iter()
        .map(|e| ElementDef {
            timer: TimerRef::Builtin(skin_model::selection_timer::SCREEN),
            ..e
        })
        .collect();
    Skin::new_selection(
        def(Vec::new(), white_sheet(), elements),
        SelectionDefs::default(),
    )
    .unwrap()
}

fn keys(rects: &[[i32; 4]]) -> skin_model::Track {
    let keys: Vec<_> = (0_i64..)
        .zip(rects)
        .map(|(i, &[x, y, w, h])| {
            let mut props = [None; 9];
            props[0] = Some(x);
            props[1] = Some(y);
            props[2] = Some(w);
            props[3] = Some(h);
            skin_model::KeyDef {
                at: TimeUs(i * 100_000),
                props,
            }
        })
        .collect();
    skin_model::Track::new(&keys, skin_model::Ease::Linear, skin_model::End::Hold).unwrap()
}

#[test]
fn chart_cells_follow_each_stretchs_reach() {
    use skin_model::chart_image::{ChartCells, Slot};
    let hd = [1_920, 1_080];
    let cell = |w, h| Some(Slot::new([w, h]).unwrap());
    let stage_at = |stretch, r| chart_image(ChartImage::Stage, stretch, r);
    let stage = |stretch| stage_at(stretch, [100, 100, 400, 300]);
    for stretch in [
        ChartStretch::Fill,
        ChartStretch::Inner,
        ChartStretch::NoExpanding,
    ] {
        let s = selection_of(vec![stage(stretch)]);
        assert_eq!(
            s.chart_cells(hd, 2_048),
            ChartCells {
                stage: cell(448, 320),
                stage_fills: stretch == ChartStretch::Fill,
                ..ChartCells::NONE
            },
            "{stretch:?}"
        );
        for target in [[3_840, 2_160], [5_120, 2_880]] {
            assert_eq!(
                s.chart_cells(target, 2_048).stage,
                cell(832, 640),
                "{stretch:?}"
            );
        }
        assert_eq!(
            s.chart_cells([1_280, 720], 2_048).stage,
            cell(320, 256),
            "{stretch:?}"
        );
    }
    for stretch in [
        ChartStretch::Outer,
        ChartStretch::FitWidth,
        ChartStretch::FitHeight,
        ChartStretch::NoResize,
    ] {
        let s = selection_of(vec![stage(stretch)]);
        assert_eq!(
            s.chart_cells(hd, 2_048).stage,
            cell(1_024, 1_024),
            "{stretch:?}"
        );
        assert_eq!(
            s.chart_cells(hd, 1_024).stage,
            cell(1_024, 1_024),
            "{stretch:?}"
        );
        assert_eq!(
            s.chart_cells(hd, 4_096).stage,
            cell(2_048, 2_048),
            "{stretch:?}"
        );
    }
    let filled = selection_of(vec![ElementDef {
        place: Place {
            fill: skin_model::Fill::Cover,
            ..Place::SCREEN
        },
        ..stage(ChartStretch::Fill)
    }]);
    assert_eq!(filled.chart_cells(hd, 2_048).stage, cell(1_024, 1_024));
    let s = selection_of(vec![
        ElementDef {
            track: keys(&[[0, 0, 200, 100], [0, 0, -500, 40]]),
            ..stage(ChartStretch::Inner)
        },
        stage_at(ChartStretch::Fill, [0, 0, 100, 400]),
        chart_image(ChartImage::Banner, ChartStretch::Fill, [0, 0, 300, 80]),
        chart_image(ChartImage::Banner, ChartStretch::Inner, [0, 0, 60, 900]),
    ]);
    assert_eq!(
        s.chart_cells(hd, 2_048),
        ChartCells {
            stage: cell(576, 448),
            banner: cell(320, 512),
            stage_fills: true,
            banner_fills: true,
        }
    );
    let edge = |w| {
        selection_of(vec![stage_at(ChartStretch::Fill, [0, 0, w, 48])])
            .chart_cells(hd, 2_048)
            .stage
    };
    assert_eq!(edge(112), cell(128, 64));
    assert_eq!(edge(113), cell(192, 64));
    let plain = selection_of(Vec::new());
    assert_eq!(plain.chart_cells(hd, 2_048), ChartCells::NONE);
}

#[test]
fn only_a_table_of_the_live_array_draws() {
    let others = [
        ChartKey { renderer: 9, ..KEY },
        ChartKey {
            installation: 9,
            ..KEY
        },
        ChartKey { atlas: 9, ..KEY },
        ChartKey {
            generation: 9,
            ..KEY
        },
    ];
    let back = back_uv([640, 480]);
    let mut l = Loader::new(skin());
    l.loading.set_chart_images(Some(table(None, Some(back))));
    l.build();
    assert!(!drawn(&l.batch).is_empty(), "its own array draws");
    for live in others.map(Some).into_iter().chain([None]) {
        l.loading.set_chart_live(live);
        l.build();
        assert_eq!(drawn(&l.batch), Vec::new(), "{live:?}: unavailable");
    }
    l.loading.set_chart_live(Some(KEY));
    l.loading
        .set_chart_images(Some(ChartTable::new(None, Some(back), None)));
    l.build();
    assert_eq!(drawn(&l.batch), Vec::new(), "an unkeyed table: unavailable");

    let mut h = Harness::new(skin(), &chart(), &play_support::full(0));
    h.play.set_chart_images(table(None, Some(back)));
    for live in others.map(Some).into_iter().chain([None]) {
        h.play.set_chart_live(live);
        h.frame(0, &[]);
        let rects: Vec<_> = drawn(&h.batch).into_iter().map(|(r, _)| r).collect();
        assert_eq!(rects, vec![f(NO_BACK_MARK)], "{live:?}: absent");
        assert_eq!(h.field(field::CHART_BACKBMP), 0);
    }
    h.play.set_chart_live(Some(KEY));
    h.frame(10, &[]);
    assert_eq!(h.field(field::CHART_BACKBMP), 1);
}

#[test]
fn placement_rounds_exactly() {
    let r = [0.0, 0.0, 7.0, 8.0];
    assert_eq!(
        ChartStretch::Inner.place(r, [25, 25]).0,
        [0.0, 1.0, 7.0, 7.0]
    );
    assert_eq!(
        ChartStretch::Outer.place(r, [25, 25]).0,
        [0.0, 0.0, 8.0, 8.0]
    );
}

#[test]
fn an_animated_destination_rounds_at_each_sample() {
    let at_key = ChartStretch::Inner.place([1.0, 0.0, 7.0, 8.0], [25, 25]).0;
    assert_eq!(at_key, [1.0, 1.0, 7.0, 7.0]);
    let quarter = ChartStretch::Inner.place([0.25, 0.0, 7.0, 8.0], [25, 25]).0;
    assert_eq!(quarter, [0.0, 1.0, 7.0, 7.0]);
}

#[test]
fn a_size_animation_rounds_its_sample_not_its_keys() {
    let native = [2, 1];
    assert_eq!(
        ChartStretch::Inner.place([0.0, 0.0, 2.0, 2.0], native).0,
        [0.0, 1.0, 2.0, 1.0]
    );
    let quarter = ChartStretch::Inner.place([0.0, 0.0, 2.25, 2.0], native).0;
    assert_eq!(quarter[1], 0.0, "the sample's top, rounded");
}
