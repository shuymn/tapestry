mod common;

use std::sync::Arc;

use bms_model::{BgaEvent, BgaImage, BgaImageId, ChartBga, TimeUs};
use common::play::{Drawn, chart, round};
use common::{import_body, kinds};
use skin_beatoraja::{NoteKind, Object};
use skin_model::bga::{BgaCell, BgaEntry, BgaKey, BgaTable};
use skin_model::{Blend, Filter, FrameUv, Quad};

const KEY: BgaKey = BgaKey {
    renderer: 1,
    array: 2,
};

const CELL: BgaCell = BgaCell {
    uv: FrameUv {
        uv: [0.0, 0.0, 0.125, 0.0625],
        layer: 3,
    },
    native: [512, 256],
};

fn drawn(skin: skin_model::Skin) -> Vec<Quad> {
    let mut c = chart(0);
    c.bga = Some(
        ChartBga::new(
            vec![BgaImage {
                id: 1,
                name: "a.png".into(),
            }],
            vec![BgaEvent {
                time: TimeUs(0),
                image: Some(BgaImageId(0)),
            }],
            Vec::new(),
            Vec::new(),
        )
        .unwrap(),
    );
    let mut d = Drawn::over(skin, &c);
    d.play.set_bga_images(Arc::new(
        BgaTable::new(vec![BgaEntry::Picture(CELL)]).keyed(KEY),
    ));
    d.play.set_bga_live(Some(KEY));
    d.frame(100, &[])
}

fn model([x, y, w, h]: [i32; 4]) -> [f32; 4] {
    [x as f32, (1_080 - y - h) as f32, w as f32, h as f32]
}

#[test]
fn bga_destination_imports_with_track_blend_colour_stretch() {
    let rect = model([100, 200, 300, 300]);
    let [x, y, w, _] = rect;
    for (mode, want, uv) in [
        ("3", rect, [0.03125, 0.0, 0.09375, 0.0625]),
        ("1", [x, y + 75.0, w, 150.0], CELL.uv.uv),
        ("0", rect, CELL.uv.uv),
    ] {
        let l = import_body(&format!(
            r#""bga": {{"id": "b"}},
            "destination": [{{"id": "b", "blend": 2, "filter": 0, "stretch": {mode},
                "dst": [{{"time": 0, "x": 100, "y": 200, "w": 300, "h": 300, "a": 200, "r": 64, "g": 128, "b": 192}},
                        {{"time": 1000, "x": 100, "y": 200, "w": 300, "h": 300, "a": 200, "r": 64, "g": 128, "b": 192}}]}}]"#
        ));
        let r = l.report();
        assert!(r.notes.is_empty(), "{mode}: {:?}", kinds(r));
        assert_eq!(r.usage.images, 0, "the BGA charges no image");
        let skin = l.ok().skin.clone();
        let quads = drawn(skin);
        let [q] = quads.as_slice() else {
            panic!("{mode}: {quads:?}");
        };
        assert_eq!(round(q.rect), round(want), "mode {mode}");
        assert_eq!(q.uv, uv, "mode {mode}");
        assert_eq!(q.layer, 3);
        assert_eq!(q.filter, Filter::Bga);
        assert_eq!(
            q.color,
            [64.0 / 255.0, 128.0 / 255.0, 192.0 / 255.0, 200.0 / 255.0]
        );
    }
    let l = import_body(
        r#""bga": {"id": "b"},
        "destination": [{"id": "b", "blend": 2, "dst": [{"x": 0, "y": 0, "w": 10, "h": 10}]}]"#,
    );
    let skin = l.ok().skin.clone();
    let mut d = Drawn::new(skin, 0);
    d.frame(0, &[]);
    assert_eq!(d.batch.runs()[0].key.blend, Blend::Add);
}

#[test]
fn a_bga_destination_without_a_stretch_takes_the_bga_expansion() {
    use skin_beatoraja::BgaExpand;
    let rect = model([100, 0, 1_024, 1_024]);
    let [x, y, ..] = rect;
    let inner = [x, y + 256.0, 1_024.0, 512.0];
    let off = [x + 256.0, y + 384.0, 512.0, 256.0];
    for (mode, expand, want) in [
        ("-1", BgaExpand::Full, rect),
        ("-1", BgaExpand::KeepAspect, inner),
        ("-1", BgaExpand::Off, off),
        ("11", BgaExpand::Full, rect),
        ("11", BgaExpand::KeepAspect, inner),
        ("11", BgaExpand::Off, off),
        ("0", BgaExpand::Off, rect),
        ("1", BgaExpand::Full, inner),
        ("8", BgaExpand::Full, off),
    ] {
        let l = common::import_config(
            [1_920, 1_080],
            &format!(
                r#""bga": {{"id": "b"}},
            "destination": [{{"id": "b", "stretch": {mode},
                "dst": [{{"x": 100, "y": 0, "w": 1024, "h": 1024}}]}}]"#
            ),
            &[],
            |c| c.bga.expand = expand,
        );
        assert!(
            l.report().notes.is_empty(),
            "{mode} {expand:?}: {:?}",
            kinds(l.report())
        );
        let quads = drawn(l.ok().skin.clone());
        let [q] = quads.as_slice() else {
            panic!("{mode} {expand:?}: {quads:?}");
        };
        assert_eq!(round(q.rect), round(want), "{mode} {expand:?}");
    }
}

#[test]
fn the_bga_object_is_play_only() {
    let undefined = NoteKind::UndefinedObject;
    let ours = r#"{"id": "b", "dst": [{"x": 0, "y": 0, "w": 10, "h": 10}]}, "#;
    let selection = common::selection::minimal(r#""bga": {"id": "b"},"#).replacen(
        "\"destination\": [",
        &format!("\"destination\": [{ours}"),
        1,
    );
    let s = common::selection::folder(&selection);
    let i = common::selection::import_selection(s.path()).unwrap();
    assert!(i.report.notes.iter().any(|n| n.kind == undefined));
    let d = common::decision::folder(
        r#""bga": {"id": "b"},
        "destination": [{"id": "b", "dst": [{"x": 0, "y": 0, "w": 10, "h": 10}]}]"#,
    );
    let i = common::decision::import_decision(d.path()).unwrap();
    assert!(i.report.notes.iter().any(|n| n.kind == undefined));
    let _ = Object::Bga;
}
