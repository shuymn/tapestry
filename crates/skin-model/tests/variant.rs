mod lanes_support;
mod play_support;
mod widget_support;

use bms_model::Lane;
use lanes_support::{WHITE, bound, image, in_region, lanes_element, sheet, simple, skin_with};
use play_support::{REGIONS, bool_program};
use skin_model::{
    Adjust, Align, Bind, DigitOffset, DigitsDef, ElementDef, Fill, Fit, GlyphSet, Layout, Pad,
    Place, Region, Skin, SkinDef, Source, Variant, WidgetDefs,
};

fn scaled(r: Region, scale: u16) -> Layout {
    let mut l = Layout::AUTHOR;
    l.set(
        r,
        Adjust {
            scale,
            ..Adjust::IDENTITY
        },
    )
    .unwrap();
    l
}

fn adapted(elements: Vec<ElementDef>) -> Skin {
    skin_with(REGIONS, None, elements).unwrap()
}

fn fixed(elements: Vec<ElementDef>) -> Skin {
    Skin::new(SkinDef {
        fit: Fit::Fixed,
        regions: REGIONS,
        whens: Vec::new(),
        sheet: sheet(),
        lanes: None,
        elements,
        widgets: skin_model::WidgetDefs::default(),
        bomb_up_to: Some(skin_model::Grade::Bad),
        close: None,
        loadend: None,
        present: None,
    })
    .unwrap()
}

fn playfield_image() -> ElementDef {
    image(WHITE, [0, 0, 10, 10], in_region(Region::Playfield))
}

#[test]
fn the_canvas_scale_alone() {
    let s = adapted(vec![image(WHITE, [0, 0, 10, 10], Place::SCREEN)]);
    let l = Layout::AUTHOR;
    for (target, want) in [
        ([1_920, 1_080], Variant::Lo),
        ([1_921, 1_081], Variant::Hi),
        ([3_840, 1_080], Variant::Lo),
        ([2_560, 1_080], Variant::Lo),
        ([3_840, 2_160], Variant::Hi),
        ([1_280, 720], Variant::Lo),
        ([1_920, 1_081], Variant::Lo),
        ([1_921, 1_080], Variant::Lo),
    ] {
        assert_eq!(s.variant(target, &l), want, "{target:?}");
    }
    let s = fixed(vec![image(WHITE, [0, 0, 10, 10], Place::SCREEN)]);
    assert_eq!(s.variant([3_840, 1_080], &l), Variant::Lo);
    assert_eq!(s.variant([3_840, 2_160], &l), Variant::Hi);
    assert_eq!(s.variant([1_921, 1_081], &l), Variant::Hi);
}

#[test]
fn a_regions_scale_counts() {
    let s = adapted(vec![playfield_image()]);
    assert_eq!(
        s.variant([1_920, 1_080], &scaled(Region::Playfield, 120)),
        Variant::Hi
    );
    assert_eq!(
        s.variant([1_920, 1_080], &scaled(Region::Playfield, 101)),
        Variant::Hi
    );
    assert_eq!(s.variant([1_920, 1_080], &Layout::AUTHOR), Variant::Lo);
    assert_eq!(
        s.variant([3_840, 2_160], &scaled(Region::Playfield, 50)),
        Variant::Lo
    );
    assert_eq!(
        s.variant([3_840, 2_160], &scaled(Region::Playfield, 51)),
        Variant::Hi
    );
    assert_eq!(
        s.variant([1_920, 1_080], &scaled(Region::Top, 200)),
        Variant::Lo
    );
    let s = adapted(vec![image(WHITE, [0, 0, 10, 10], in_region(Region::Judge))]);
    let mut l = scaled(Region::Judge, 150);
    assert_eq!(s.variant([1_920, 1_080], &l), Variant::Hi);
    l.set(
        Region::Judge,
        Adjust {
            scale: 150,
            visible: false,
            ..Adjust::IDENTITY
        },
    )
    .unwrap();
    assert_eq!(s.variant([1_920, 1_080], &l), Variant::Lo);
}

#[test]
fn fills_count_their_own_scale() {
    let fill = |fill| {
        image(
            WHITE,
            [0, 0, 1_920, 1_080],
            Place {
                fill,
                ..Place::SCREEN
            },
        )
    };
    let l = Layout::AUTHOR;
    assert_eq!(
        adapted(vec![fill(Fill::Cover)]).variant([2_560, 1_080], &l),
        Variant::Hi
    );
    assert_eq!(
        adapted(vec![fill(Fill::Stretch)]).variant([2_560, 1_080], &l),
        Variant::Lo
    );
    assert_eq!(
        adapted(vec![fill(Fill::Cover)]).variant([1_440, 1_080], &l),
        Variant::Lo
    );
    assert_eq!(
        adapted(vec![fill(Fill::Stretch)]).variant([2_560, 1_440], &l),
        Variant::Hi
    );
}

#[test]
fn the_lane_width_narrows_lane_bound_images_only() {
    let beam = image(
        WHITE,
        [264, 100, 48, 780],
        bound(Bind::Lane(Lane::new(1).unwrap())),
    );
    let s = skin_with(REGIONS, Some(simple()), vec![lanes_element(), beam]).unwrap();
    let width = |pct| {
        let mut l = Layout::AUTHOR;
        l.set_lane_width(pct).unwrap();
        l
    };
    assert_eq!(s.variant([3_840, 2_160], &width(50)), Variant::Lo);
    assert_eq!(s.variant([3_840, 2_160], &width(51)), Variant::Hi);
    assert_eq!(s.variant([3_840, 2_160], &width(100)), Variant::Hi);
    assert_eq!(s.variant([1_920, 1_080], &width(150)), Variant::Lo);
    assert_eq!(s.variant([1_920, 1_080], &width(200)), Variant::Lo);
    let s = skin_with(
        REGIONS,
        Some(simple()),
        vec![lanes_element(), playfield_image()],
    )
    .unwrap();
    assert_eq!(s.variant([3_840, 2_160], &width(50)), Variant::Hi);
}

#[test]
fn an_element_that_can_never_draw_does_not_count() {
    let decoration = |src: &str| ElementDef {
        visible: Some(bool_program(src)),
        ..image(WHITE, [0, 0, 10, 10], in_region(Region::Top))
    };
    let plain = image(WHITE, [0, 0, 10, 10], Place::SCREEN);
    let l = scaled(Region::Top, 200);
    for never in ["false", "false && combo >= 1", "1 > 2"] {
        let s = adapted(vec![plain.clone(), decoration(never)]);
        assert_eq!(s.variant([1_920, 1_080], &l), Variant::Lo, "{never}");
    }
    for maybe in ["combo >= 1", "true"] {
        let s = adapted(vec![plain.clone(), decoration(maybe)]);
        assert_eq!(s.variant([1_920, 1_080], &l), Variant::Hi, "{maybe}");
    }
}

#[test]
fn digit_offsets_magnify_nothing() {
    let grown = DigitsDef {
        offsets: vec![
            DigitOffset {
                dx: -40,
                dy: -40,
                dw: 400,
                dh: 400,
            };
            3
        ],
        ..widget_support::digits(
            widget_support::TEN,
            GlyphSet::Ten,
            3,
            Align::Right,
            Pad::Zero,
        )
    };
    let s = widget_support::load(
        vec![widget_support::element(
            Source::Number(0),
            [0, 0, 10, 10],
            Place::SCREEN,
        )],
        WidgetDefs {
            numbers: vec![widget_support::number(grown, "123")],
            ..WidgetDefs::default()
        },
    )
    .unwrap();
    assert_eq!(s.variant([1_920, 1_080], &Layout::AUTHOR), Variant::Lo);
    assert_eq!(s.variant([3_840, 2_160], &Layout::AUTHOR), Variant::Hi);
}
