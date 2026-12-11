#![cfg(feature = "dev-tools")]

mod lanes_support;
mod play_support;
mod widget_support;

use bms_model::TimeUs;
use lanes_support::{HIDDEN, LIFT, lanes_element, moving, paint, skin_with_widgets, source};
use play_support::{Harness, REGIONS, full, readouts_for};
use skin_model::{
    Adjust, Align, Blend, ChartText, CoverMotion, CoverPaintDef, CoverTrim, Ease, ElementDef, End,
    Follow, GlyphSet, ImageChoiceDef, ImageChoicePart, ImageSpan, KeyDef, Outcome, Pad, PastTable,
    Place, Quad, QuadBatch, QuadSource, Region, RunKey, Skin, Source, TimerRef, Track, WidgetDefs,
    timer,
};
use widget_support::{TEN, TEN_CYCLED, boolean, digits, element, harness, int, load, number};

const KEY: [i32; 4] = [100, 100, 40, 40];

fn observed(h: &Harness, element: u32) -> skin_model::ElementObservation {
    *h.batch
        .observations()
        .iter()
        .find(|o| o.element == element)
        .unwrap()
}

fn choice(value: &str, choices: Vec<Option<ImageChoicePart>>) -> ImageChoiceDef {
    ImageChoiceDef {
        value: int(value),
        past_table: PastTable::Hide,
        choices,
    }
}

fn entry(image: u32) -> ImageChoicePart {
    ImageChoicePart {
        span: ImageSpan {
            image,
            first: 0,
            frames: 1,
        },
        cycle: None,
        track: None,
        native: None,
    }
}

fn image(i: u32) -> ElementDef {
    element(Source::Image(i), KEY, Place::SCREEN)
}

fn outcomes() -> Skin {
    let hidden = ElementDef {
        visible: Some(boolean("false")),
        ..image(TEN)
    };
    let timer_off = ElementDef {
        timer: TimerRef::Builtin(timer::FAILED),
        ..image(TEN)
    };
    let in_region = element(
        Source::Image(TEN),
        KEY,
        Place {
            region: Region::Judge,
            ..Place::SCREEN
        },
    );
    load(
        vec![
            image(TEN),
            hidden,
            timer_off,
            element(Source::Number(0), KEY, Place::SCREEN),
            element(Source::ImageChoice(0), KEY, Place::SCREEN),
            element(Source::ImageChoice(1), KEY, Place::SCREEN),
            image(TEN_CYCLED),
            in_region,
        ],
        WidgetDefs {
            numbers: vec![number(
                digits(TEN, GlyphSet::Ten, 4, Align::Right, Pad::Blank),
                "42",
            )],
            image_choices: vec![
                choice("1", vec![Some(entry(TEN)), Some(entry(TEN))]),
                choice("0", vec![None]),
            ],
            ..WidgetDefs::default()
        },
    )
    .unwrap()
}

#[test]
fn an_observation_says_where_each_element_stopped() {
    let mut h = harness(outcomes());
    let mut layout = skin_model::Layout::AUTHOR;
    layout
        .set(
            Region::Judge,
            Adjust {
                visible: false,
                ..Adjust::IDENTITY
            },
        )
        .unwrap();
    h.layout = layout;
    h.frame(250, &[]);
    assert_eq!(h.batch.observations().len(), 8);
    assert_eq!(observed(&h, 0).outcome, Outcome::Sampled);
    assert!(observed(&h, 0).t.is_some_and(|t| t > TimeUs(0)));
    assert_eq!(observed(&h, 0).age, observed(&h, 0).t);
    assert_eq!(observed(&h, 1).outcome, Outcome::NotSampled);
    assert_eq!(observed(&h, 1).t, None);
    assert_eq!(observed(&h, 1).age, observed(&h, 0).t);
    assert_eq!(observed(&h, 2).outcome, Outcome::NotSampled);
    assert_eq!(observed(&h, 2).age, None, "its timer is off");
    assert_eq!(observed(&h, 7).age, None, "stopped before its track");
    let number = observed(&h, 3);
    assert_eq!((number.outcome, number.value), (Outcome::Sampled, Some(42)));
    let selected = observed(&h, 4);
    assert_eq!(
        (selected.outcome, selected.choice),
        (Outcome::Sampled, Some(1))
    );
    assert_eq!(observed(&h, 5).outcome, Outcome::NoChoice);
    assert_eq!(observed(&h, 6).outcome, Outcome::Sampled);
    assert_eq!(observed(&h, 7).outcome, Outcome::RegionHidden);
}

#[test]
fn an_observation_says_where_a_cover_paint_stopped() {
    let late = Track::new(
        &[KeyDef {
            at: TimeUs(9_000_000),
            props: [
                Some(0),
                Some(0),
                Some(1),
                Some(1),
                None,
                None,
                None,
                None,
                None,
            ],
        }],
        Ease::Linear,
        End::Hold,
    )
    .unwrap();
    let defs = vec![
        moving(HIDDEN, CoverMotion::Hidden, CoverTrim::None),
        CoverPaintDef {
            gate_track: Some(late),
            ..moving(LIFT, CoverMotion::Lift, CoverTrim::Fixed(105))
        },
        moving(LIFT, CoverMotion::Lift, CoverTrim::Fixed(10)),
    ];
    let skin = skin_with_widgets(
        REGIONS,
        Some(source()),
        vec![
            lanes_element(),
            paint(0, [160, 280, 544, 600], Follow::NONE),
            paint(1, [160, 55, 544, 100], Follow::NONE),
            paint(2, [160, 55, 544, 100], Follow::NONE),
        ],
        WidgetDefs {
            cover_paints: defs,
            ..WidgetDefs::default()
        },
    )
    .unwrap();
    let mut h = Harness::new(skin, &lanes_support::tap_chart(), &full(0));
    let mut readouts = readouts_for(h.view);
    readouts.covers.hidden_enabled = false;
    h.readouts = Some(readouts);
    h.frame(0, &[]);
    assert_eq!(observed(&h, 1).outcome, Outcome::HiddenOff);
    assert_eq!(observed(&h, 2).outcome, Outcome::GateNotSampled);
    assert_eq!(observed(&h, 3).outcome, Outcome::TrimSuppressed);
}

#[test]
fn a_display_list_attributes_quads_and_their_sources() {
    let mut h = harness(outcomes());
    h.frame(250, &[]);
    let skin_quads = h.batch.quads().len();
    h.batch.open_reserve();
    let key = RunKey {
        blend: Blend::Add,
        clip: None,
    };
    assert!(h.batch.push(key, Quad::default()));
    let chart = ChartText::default();
    let list = h.skin.display_list(&h.batch, &h.uvs, &chart, &|_| None);
    assert_eq!(list.element_count, 8);
    assert_eq!(list.observations_dropped, 0);
    assert_eq!(list.quads.len(), skin_quads + 1);
    let first = list.quads.first().unwrap();
    assert_eq!(first.element, Some(0));
    assert_eq!(first.blend, Blend::Alpha);
    let QuadSource::File { name, rect, .. } = &first.source else {
        panic!("{first:?}");
    };
    assert_eq!(name, &format!("{TEN}.png"));
    assert_eq!(rect[2..], [2.0, 3.0]);
    assert!(list.quads.iter().any(|q| q.element == Some(3)));
    let last = list.quads.last().unwrap();
    assert_eq!(last.element, None);
    assert_eq!(last.blend, Blend::Add);
}

#[test]
fn a_listed_source_is_the_part_sampled_and_its_mirroring() {
    let mut h = harness(outcomes());
    h.frame(250, &[]);
    let first = h.batch.quads()[0];
    let [l, t, r, b] = first.uv;
    let key = RunKey {
        blend: Blend::Alpha,
        clip: None,
    };
    h.batch.open_reserve();
    let crop = Quad {
        uv: [f32::midpoint(l, r), t, r, b],
        ..first
    };
    let mirror = Quad {
        uv: [r, t, l, b],
        ..first
    };
    assert!(h.batch.push(key, crop));
    assert!(h.batch.push(key, mirror));
    let list = h
        .skin
        .display_list(&h.batch, &h.uvs, &ChartText::default(), &|_| None);
    let source = |i: usize| list.quads[list.quads.len() - 2 + i].source.clone();
    let QuadSource::File { rect: whole, .. } = list.quads[0].source.clone() else {
        panic!();
    };
    let QuadSource::File { rect, flip, .. } = source(0) else {
        panic!();
    };
    assert_eq!(
        rect,
        [
            whole[0] + whole[2] / 2.0,
            whole[1],
            whole[2] / 2.0,
            whole[3]
        ]
    );
    assert_eq!(flip, [false, false]);
    let QuadSource::File { rect, flip, .. } = source(1) else {
        panic!();
    };
    assert_eq!(rect, whole);
    assert_eq!(flip, [true, false]);
}

#[test]
fn a_listed_source_keeps_sub_texel_differences() {
    let mut h = harness(outcomes());
    h.frame(250, &[]);
    let first = h.batch.quads()[0];
    let [l, t, r, b] = first.uv;
    let QuadSource::File { rect: whole, .. } = h
        .skin
        .display_list(&h.batch, &h.uvs, &ChartText::default(), &|_| None)
        .quads[0]
        .source
        .clone()
    else {
        panic!();
    };
    let nudge = (r - l) / whole[2] * 0.0004;
    let key = RunKey {
        blend: Blend::Alpha,
        clip: None,
    };
    h.batch.open_reserve();
    assert!(h.batch.push(
        key,
        Quad {
            uv: [l + nudge, t, r, b],
            ..first
        }
    ));
    let list = h
        .skin
        .display_list(&h.batch, &h.uvs, &ChartText::default(), &|_| None);
    let QuadSource::File { rect, .. } = list.quads.last().unwrap().source.clone() else {
        panic!();
    };
    assert!(rect[0] > whole[0], "{rect:?} {whole:?}");
    assert!(rect[2] < whole[2], "{rect:?} {whole:?}");
}

#[test]
fn a_listed_clip_has_its_installations_rectangle() {
    let clipped = ElementDef {
        clip: Some(skin_model::ClipId(0)),
        ..image(TEN)
    };
    let mut h = harness(load(vec![clipped], WidgetDefs::default()).unwrap());
    h.frame(250, &[]);
    let chart = ChartText::default();
    for table in [[0.0, 0.0, 960.0, 1080.0], [100.0, 0.0, 0.0, 1080.0]] {
        let list = h
            .skin
            .display_list(&h.batch, &h.uvs, &chart, &|id| (id.0 == 0).then_some(table));
        let q = list.quads.first().unwrap();
        assert_eq!((q.clip, q.clip_geometry), (Some(0), Some(table)));
    }
}

#[test]
fn clearing_a_batch_starts_its_observations_over() {
    let mut h = harness(outcomes());
    h.frame(250, &[]);
    assert_eq!(h.batch.observations().len(), 8);
    assert_eq!(
        h.batch.observation_end().map(|e| e as usize),
        Some(h.batch.quads().len())
    );
    h.batch.clear();
    assert!(h.batch.observations().is_empty());
    assert_eq!(h.batch.observation_end(), None);
    let fresh = QuadBatch::with_capacity(4, 4);
    assert_eq!(fresh.observations_dropped(), 0);
}
