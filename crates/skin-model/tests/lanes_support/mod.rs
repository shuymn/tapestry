#![allow(dead_code)]

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use bms_model::{Lane, TimeUs};
use image::{Rgba, RgbaImage};
use skin_model::{
    Anchor, BarGroupDef, Bind, Blend, CoverImage, CoverMotion, CoverPaintDef, CoverTrim, Ease,
    ElementDef, End, FileDef, Filter, Fit, Follow, ImageDef, KeyDef, LaneParts, LaneStyle,
    LanesDef, LoadError, NoteOrder, Place, Quad, Region, RegionDef, Sheet, Side, Skin, SkinDef,
    Source, SourceLanes, TimerRef, Track, WidgetDefs, timer,
};

use crate::play_support::{Harness, REGIONS, shared_folder};

pub const WHITE: u32 = 0;
pub const NOTE: u32 = 1;
pub const HEAD: u32 = 2;
pub const TAIL: u32 = 3;
pub const BODY_ON: u32 = 4;
pub const BODY_OFF: u32 = 5;
pub const MINE: u32 = 6;
pub const BAR: u32 = 7;
pub const LINE: u32 = 8;
pub const COVER: u32 = 9;
pub const LIFT: u32 = 10;
pub const HIDDEN: u32 = 11;
const SIZES: [(u32, u32); 12] = [
    (1, 1),
    (4, 16),
    (5, 16),
    (6, 16),
    (7, 8),
    (8, 8),
    (9, 8),
    (10, 2),
    (11, 6),
    (12, 32),
    (13, 32),
    (14, 32),
];

fn root() -> &'static Path {
    static ROOT: OnceLock<PathBuf> = OnceLock::new();
    ROOT.get_or_init(|| {
        let files: Vec<_> = SIZES
            .iter()
            .enumerate()
            .map(|(i, &(w, h))| {
                let image = RgbaImage::from_pixel(w, h, Rgba([255; 4]));
                (format!("{i}.png"), shared_folder::png(&image))
            })
            .collect();
        shared_folder::folder("skin-model-lanes", &files)
    })
}

pub fn sheet() -> Sheet {
    let n = u32::try_from(SIZES.len()).unwrap();
    Sheet::new(
        root(),
        (0..n)
            .map(|i| FileDef {
                path: format!("{i}.png"),
                hi: None,
            })
            .collect(),
        (0..n)
            .map(|file| ImageDef {
                file,
                rect: None,
                grid: [1, 1],
                cycle: None,
                filter: Filter::Linear,
            })
            .collect(),
    )
    .unwrap()
}

pub fn fallback_sheet() -> Sheet {
    let mut b = skin_model::SheetBuilder::new(&skin_model::Root::new(root()).unwrap());
    for i in 0..SIZES.len() {
        let file = b
            .admit_file(FileDef {
                path: format!("{i}.png"),
                hi: None,
            })
            .unwrap();
        b.add_image(ImageDef {
            file,
            rect: None,
            grid: [1, 1],
            cycle: None,
            filter: Filter::Linear,
        })
        .unwrap();
    }
    for color in [[255; 4], [255, 255, 0, 255], [255, 0, 0, 255]] {
        b.add_solid_image(skin_model::SolidImageDef {
            size: [32, 8],
            color,
            filter: Filter::Nearest,
            grid: None,
        })
        .unwrap();
    }
    b.finish()
}

pub const FALLBACK: u32 = 12;

pub fn bar_group(y: i32, h: i32) -> BarGroupDef {
    BarGroupDef {
        image: BAR,
        track: rect([160, y, 544, h]),
        timer: TimerRef::Builtin(timer::READY),
        visible: None,
        blend: Blend::Alpha,
        line: skin_model::BarLine::Bar,
        place: Place {
            region: Region::Playfield,
            bind: Bind::Lanes,
            follow: Follow::LIFT,
            ..Place::SCREEN
        },
    }
}

pub fn simple() -> LanesDef {
    let mut lanes = [[160, 96]; 8];
    for (k, lane) in lanes.iter_mut().enumerate().skip(1) {
        *lane = [256 + 64 * (i32::try_from(k).unwrap() - 1), 64];
    }
    LanesDef {
        style: LaneStyle::Simple,
        note_order: NoteOrder::LaneMajor,
        lanes,
        scratch: Side::Left,
        top: 80,
        line: 880,
        bottom: 960,
        note_h: 16,
        mine_h: 8,
        line_h: 6,
        parts: LaneParts {
            note: [NOTE; 8],
            head: [HEAD; 8],
            tail: [TAIL; 8],
            body_on: [BODY_ON; 8],
            body_off: [BODY_OFF; 8],
            mine: [MINE; 8],
            line: Some(LINE),
            hcn: None,
            processed: [None; 8],
            area: None,
        },
        bar_groups: vec![bar_group(879, 2)],
    }
}

pub const AREA: skin_model::JudgeArea = {
    const fn band(early: i64, late: i64) -> [TimeUs; 2] {
        [TimeUs(early * 1_000), TimeUs(late * 1_000)]
    }
    let bands = [
        band(20, 20),
        band(60, 60),
        band(150, 150),
        band(220, 220),
        band(250, 120),
    ];
    skin_model::JudgeArea {
        keys: bands,
        scratch: bands,
    }
};

pub const ASSISTED: skin_model::LaneAssist = skin_model::LaneAssist {
    judge_area: Some(AREA),
    mark_note: true,
    bpm_guide: true,
};

pub fn assisted(def: LanesDef, y: i32) -> LanesDef {
    let group = |line| BarGroupDef {
        line,
        ..bar_group(y, 2)
    };
    LanesDef {
        parts: LaneParts {
            area: Some(WHITE),
            ..def.parts
        },
        bar_groups: vec![
            group(skin_model::BarLine::Bar),
            group(skin_model::BarLine::Bpm),
            group(skin_model::BarLine::Stop),
        ],
        ..def
    }
}

pub fn source() -> LanesDef {
    LanesDef {
        style: LaneStyle::Source(SourceLanes {
            bottom: 880.0,
            height: 600.0,
            offset_y: 0.0,
            note_h: [20.0; 8],
        }),
        top: 270,
        line: 870,
        bottom: 880,
        note_h: 20,
        mine_h: 20,
        bar_groups: vec![bar_group(869, 2)],
        note_order: NoteOrder::SOURCE,
        ..simple()
    }
}

pub fn source_with(set: impl FnOnce(&mut SourceLanes)) -> LanesDef {
    let mut def = source();
    if let LaneStyle::Source(s) = &mut def.style {
        set(s);
    }
    def
}

pub fn still(props: [Option<i32>; 9]) -> Track {
    Track::new(
        &[KeyDef {
            at: TimeUs(0),
            props,
        }],
        Ease::Linear,
        End::Hold,
    )
    .unwrap()
}

pub fn rect([x, y, w, h]: [i32; 4]) -> Track {
    let mut props = [None; 9];
    props[0] = Some(x);
    props[1] = Some(y);
    props[2] = Some(w);
    props[3] = Some(h);
    still(props)
}

pub fn image(image: u32, r: [i32; 4], place: Place) -> ElementDef {
    ElementDef {
        source: Source::Image(image),
        track: rect(r),
        timer: TimerRef::Builtin(timer::READY),
        visible: None,
        blend: Blend::Alpha,
        clip: None,
        place,
    }
}

pub fn in_region(region: Region) -> Place {
    Place {
        region,
        ..Place::SCREEN
    }
}

pub fn bound(bind: Bind) -> Place {
    Place {
        region: Region::Playfield,
        bind,
        ..Place::SCREEN
    }
}

pub fn lanes_element() -> ElementDef {
    ElementDef {
        source: Source::Lanes,
        track: still([None; 9]),
        timer: TimerRef::Builtin(timer::READY),
        visible: None,
        blend: Blend::Alpha,
        clip: None,
        place: in_region(Region::Playfield),
    }
}

pub fn skin_with_widgets(
    regions: [RegionDef; Region::COUNT],
    lanes: Option<LanesDef>,
    elements: Vec<ElementDef>,
    widgets: WidgetDefs,
) -> Result<Skin, LoadError> {
    Skin::new(SkinDef {
        fit: Fit::Adapt,
        regions,
        whens: Vec::new(),
        sheet: sheet(),
        elements,
        lanes,
        widgets,
        bomb_up_to: Some(skin_model::Grade::Bad),
        close: None,
        loadend: None,
        present: None,
    })
}

pub fn skin_with(
    regions: [RegionDef; Region::COUNT],
    lanes: Option<LanesDef>,
    elements: Vec<ElementDef>,
) -> Result<Skin, LoadError> {
    skin_with_widgets(regions, lanes, elements, WidgetDefs::default())
}

pub fn paint(index: u32, r: [i32; 4], follow: Follow) -> ElementDef {
    ElementDef {
        source: Source::CoverPaint(index),
        track: rect(r),
        timer: TimerRef::Builtin(timer::READY),
        visible: None,
        blend: Blend::Alpha,
        clip: None,
        place: Place {
            region: Region::Playfield,
            follow,
            ..Place::SCREEN
        },
    }
}

pub fn cover_image(range: Option<u32>) -> CoverPaintDef {
    CoverPaintDef {
        image: CoverImage::Image(COVER),
        slider: range.map(skin_model::Slider::sudden),
        motion: CoverMotion::None,
        trim: CoverTrim::None,
        gate_track: None,
    }
}

pub fn moving(image: u32, motion: CoverMotion, trim: CoverTrim) -> CoverPaintDef {
    CoverPaintDef {
        image: CoverImage::Image(image),
        slider: None,
        motion,
        trim,
        gate_track: None,
    }
}

pub fn lanes_skin(def: LanesDef) -> Skin {
    skin_with(REGIONS, Some(def), vec![lanes_element()]).unwrap()
}

pub fn anchored(anchor: Anchor) -> [RegionDef; Region::COUNT] {
    [RegionDef {
        anchor,
        optional: false,
    }; Region::COUNT]
}

fn part_key(h: &Harness, image: u32) -> ([u32; 2], u16) {
    let f = h.uvs.get(image).unwrap();
    ([f.uv[0].to_bits(), f.uv[2].to_bits()], f.layer)
}

pub fn quads_of(h: &Harness, image: u32) -> Vec<Quad> {
    let key = part_key(h, image);
    h.batch
        .quads()
        .iter()
        .filter(|q| ([q.uv[0].to_bits(), q.uv[2].to_bits()], q.layer) == key)
        .copied()
        .collect()
}

pub fn rects(h: &Harness, image: u32) -> Vec<[f32; 4]> {
    quads_of(h, image).iter().map(|q| q.rect).collect()
}

pub fn in_column(h: &Harness, image: u32, x: f32) -> Vec<[f32; 4]> {
    rects(h, image).into_iter().filter(|r| r[0] == x).collect()
}

pub fn lane_x(lane: Lane) -> f32 {
    match lane.index() {
        0 => 160.0,
        k => 256.0 + 64.0 * (k as f32 - 1.0),
    }
}

pub fn in_lane(h: &Harness, image: u32, lane: Lane) -> Vec<[f32; 4]> {
    in_column(h, image, lane_x(lane))
}

pub fn tap_chart() -> bms_model::Chart {
    bms_model::ChartBuilder::new(150_000)
        .tap(
            crate::play_support::lane(3),
            TimeUs(1_000 * crate::play_support::MS),
        )
        .tap(
            crate::play_support::lane(3),
            TimeUs(1_300 * crate::play_support::MS),
        )
        .build()
        .unwrap()
}

pub fn shown(skin: Skin, [cover, lift, hidden]: [u16; 3]) -> Harness {
    let mut h = Harness::new(skin, &tap_chart(), &crate::play_support::full(0));
    (h.view.cover, h.view.lift, h.view.hidden) = (cover, lift, hidden);
    h.view.gain = skin_model::Gain::new(2, 1);
    h.frame(700, &[]);
    h
}
