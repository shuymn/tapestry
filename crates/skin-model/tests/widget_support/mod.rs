#![allow(dead_code)]

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use bms_model::{Chart, ChartBuilder, TimeUs};
use image::{Rgba, RgbaImage};
use rules::{GaugeValue, Judgment};
use skin_model::{
    Align, Anchor, Attach, Blend, ComboPart, CycleDef, DigitsDef, ElementDef, FileDef, Filter, Fit,
    Follow, GaugeDef, GaugeDesc, GaugeLook, GaugeParts, GlyphSet, GradePart, ImageDef, JudgeDef,
    JudgeSlot, LanesDef, LoadError, Motion, NumberDef, PLAY, Pad, Place, Program, Quad, Region,
    RegionDef, Scope, Sheet, Skin, SkinDef, Source, TimerRef, Ty, UvTable, WidgetDefs, compile,
    timer,
};

use crate::lanes_support::rect;
use crate::play_support::{Harness, MS, REGIONS, ev, full, judged, shared_folder};

pub const TEN: u32 = 1;
pub const ELEVEN: u32 = 2;
pub const TWENTY_FOUR: u32 = 3;
pub const TEN_CYCLED: u32 = 4;
pub const TWENTY_FIVE: u32 = 5;
pub const GRADE: u32 = 6;
pub const GAUGE: u32 = GRADE + 7;
pub const IMAGES: u32 = GAUGE + 12;

pub fn frames_of(i: u32) -> u16 {
    match i {
        TEN => 10,
        ELEVEN => 11,
        TWENTY_FOUR => 24,
        TEN_CYCLED => 20,
        TWENTY_FIVE => 25,
        _ => 1,
    }
}

fn root() -> &'static Path {
    static ROOT: OnceLock<PathBuf> = OnceLock::new();
    ROOT.get_or_init(|| {
        let files: Vec<_> = (0..IMAGES)
            .map(|i| {
                let image =
                    RgbaImage::from_pixel(2 * u32::from(frames_of(i)), 2 + i % 3, Rgba([255; 4]));
                (format!("{i}.png"), shared_folder::png(&image))
            })
            .collect();
        shared_folder::folder("skin-model-widgets", &files)
    })
}

pub fn sheet() -> Sheet {
    Sheet::new(
        root(),
        (0..IMAGES)
            .map(|i| FileDef {
                path: format!("{i}.png"),
                hi: None,
            })
            .collect(),
        (0..IMAGES)
            .map(|file| ImageDef {
                file,
                rect: None,
                grid: [frames_of(file), 1],
                cycle: (file == TEN_CYCLED).then_some(CycleDef {
                    period: TimeUs(100 * MS),
                    timer: TimerRef::Builtin(timer::JUDGE),
                }),
                filter: Filter::Linear,
            })
            .collect(),
    )
    .unwrap()
}

pub fn load_fit(
    fit: Fit,
    regions: [RegionDef; Region::COUNT],
    lanes: Option<LanesDef>,
    elements: Vec<ElementDef>,
    widgets: WidgetDefs,
) -> Result<Skin, LoadError> {
    Skin::new(SkinDef {
        fit,
        regions,
        whens: Vec::new(),
        sheet: sheet(),
        lanes,
        elements,
        widgets,
        bomb_up_to: Some(skin_model::Grade::Bad),
        close: None,
        loadend: None,
        present: None,
    })
}

pub fn load(elements: Vec<ElementDef>, widgets: WidgetDefs) -> Result<Skin, LoadError> {
    load_fit(Fit::Adapt, REGIONS, None, elements, widgets)
}

pub fn element(source: Source, r: [i32; 4], place: Place) -> ElementDef {
    ElementDef {
        source,
        track: rect(r),
        timer: TimerRef::Builtin(timer::READY),
        visible: None,
        blend: Blend::Alpha,
        clip: None,
        place,
    }
}

pub fn judge_element(i: u32) -> ElementDef {
    element(
        Source::Judge(i),
        [0; 4],
        Place {
            region: Region::Judge,
            ..Place::SCREEN
        },
    )
}

pub fn down(dy: i32) -> skin_model::DigitOffset {
    skin_model::DigitOffset {
        dy,
        ..skin_model::DigitOffset::default()
    }
}

pub fn digits(image: u32, set: GlyphSet, cells: u8, align: Align, pad: Pad) -> DigitsDef {
    DigitsDef {
        image,
        set,
        cells,
        align,
        pad,
        space: 2,
        offsets: Vec::new(),
    }
}

pub fn int(src: &str) -> Program {
    compile(src, &Scope::new(&PLAY), Ty::Int).unwrap()
}

pub fn boolean(src: &str) -> Program {
    compile(src, &Scope::new(&PLAY), Ty::Bool).unwrap()
}

pub fn number(d: DigitsDef, src: &str) -> NumberDef {
    NumberDef {
        digits: d,
        value: int(src),
    }
}

pub fn parts(set: u32) -> GaugeParts {
    let at = |k: u32| [GAUGE + 6 * set + 2 * k, GAUGE + 6 * set + 2 * k + 1];
    GaugeParts {
        front: at(0),
        back: at(1),
        tip: at(2),
    }
}

pub fn gauge(segments: u16, motion: Motion) -> GaugeDef {
    let mut looks = [parts(0); GaugeLook::COUNT];
    looks[GaugeLook::Hard.index()] = parts(1);
    GaugeDef {
        segments,
        looks,
        motion,
    }
}

pub fn grade(image: u32, r: [i32; 4]) -> GradePart {
    GradePart {
        image,
        track: rect(r),
        timer: TimerRef::Builtin(timer::JUDGE),
        pivot: Anchor::TopLeft,
        blend: Blend::Alpha,
        visible: None,
        native: None,
        follow: Follow::NONE,
        attachment: None,
    }
}

pub fn combo(d: DigitsDef, r: [i32; 4]) -> ComboPart {
    ComboPart {
        digits: d,
        track: rect(r),
        timer: TimerRef::Builtin(timer::JUDGE),
        attach: Attach::Top,
        pivot: Anchor::TopLeft,
        blend: Blend::Alpha,
        visible: None,
        native: None,
    }
}

pub fn empty_judge() -> JudgeDef {
    JudgeDef {
        grades: Default::default(),
        combos: Default::default(),
        shift: true,
    }
}

pub fn judge_all(r: [i32; 4]) -> JudgeDef {
    let mut j = empty_judge();
    for s in JudgeSlot::ALL {
        j.grades[s.index()] = Some(grade(GRADE + u32::try_from(s.index()).unwrap(), r));
    }
    j
}

pub fn chart() -> Chart {
    ChartBuilder::new(150_000).build().unwrap()
}

pub fn harness(skin: Skin) -> Harness {
    Harness::new(skin, &chart(), &full(0))
}

pub fn judgment(ms: i64, judgment: Judgment, combo: u32) -> eval::JudgeEvent {
    ev(ms, judged(1, 0, judgment, Some(0), None, combo))
}

pub fn frame_of(uvs: &UvTable, q: &Quad) -> Option<(u32, u16)> {
    let mut first = 0;
    for i in 0..IMAGES {
        for f in 0..frames_of(i) {
            if uvs
                .get(first + u32::from(f))
                .is_some_and(|u| u.uv == q.uv && u.layer == q.layer)
            {
                return Some((i, f));
            }
        }
        first += u32::from(frames_of(i));
    }
    None
}

pub fn shown(h: &Harness, q: &Quad) -> Option<(u32, u16)> {
    frame_of(&h.uvs, q)
}

pub fn drawn(h: &Harness) -> Vec<(u32, u16, Quad)> {
    h.batch
        .quads()
        .iter()
        .map(|q| {
            let (i, f) = shown(h, q).expect("a known frame");
            (i, f, *q)
        })
        .collect()
}

pub fn glyphs(h: &Harness) -> Vec<(u16, f32)> {
    drawn(h)
        .into_iter()
        .map(|(_, f, q)| (f, q.rect[0]))
        .collect()
}

pub fn desc(look: GaugeLook, border: i64) -> GaugeDesc {
    GaugeDesc {
        start: GaugeValue(20 * GaugeValue::PERCENT),
        max: GaugeValue::FULL,
        look,
        border: GaugeValue(border * GaugeValue::PERCENT),
    }
}

pub fn sum(leaves: usize) -> String {
    if leaves <= 1 {
        "bp".to_owned()
    } else {
        format!("({} + {})", sum(leaves / 2), sum(leaves / 2))
    }
}
