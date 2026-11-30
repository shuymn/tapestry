//! Imported skins through the loading runtime: untimed destinations and
//! image cycles run on `screen` from the loading state's origin, and the
//! gauge-type conditions, image index 40 and the gauge's empty frame
//! follow the loading frame's gauge descriptor (stage3.md R2, R3, D3, D4).

mod common;

use bms_model::TimeUs;
use common::import_body;
use common::play::{Loader, round};
use skin_beatoraja::{DeviationId, NoteKind};
use skin_model::{GaugeDesc, GaugeLook, LoadingGauge, Quad, UvTable, timer};

/// A 10×10 still `i` and a cycled `c` (two 32×64 frames over 100 ms).
const IMAGES: &str = r#""image": [
    {"id": "i", "src": "a", "w": 64, "h": 64},
    {"id": "c", "src": "a", "w": 64, "h": 64, "divx": 2, "cycle": 100}
]"#;

/// Each quad's frame: its index in the uv table.
fn frames(uvs: &UvTable, quads: &[Quad]) -> Vec<usize> {
    quads
        .iter()
        .map(|q| {
            uvs.frames()
                .iter()
                .position(|f| f.uv == q.uv && f.layer == q.layer)
                .expect("a frame of the sheet")
        })
        .collect()
}

/// The rect of the quad `w` wide, if one drew.
fn of_width(rects: &[[i32; 4]], w: i32) -> Option<[i32; 4]> {
    rects.iter().copied().find(|r| r[2] == w)
}

/// The play level is the chosen chart's while loading: its digits follow
/// the frame's level, draw nothing without one, whatever a frame gave
/// before, and a condition on it reads false without one rather than
/// inverted.
#[test]
fn the_play_level_follows_the_frames_chosen_chart() {
    let body = r#""value": [{"id": "v", "src": "n", "w": 120, "h": 20, "divx": 10, "digit": 4,
                             "ref": 96}],
                  "destination": [{"id": "v", "dst": [{"w": 12, "h": 20}]}]"#;
    let mut l = import_body(body).loading();
    assert_eq!(l.frame(0).len(), 0);
    l.play_level = Some(12);
    assert_eq!(l.frame(1).len(), 2);
    l.play_level = Some(7);
    assert_eq!(l.frame(2).len(), 1);
    l.play_level = None;
    assert_eq!(l.frame(3).len(), 0);
    l.play_level = Some(i32::MAX);
    assert_eq!(l.frame(4).len(), 0);
}

/// Untimed destinations and image cycles draw while loading, from the
/// loading state's origin, while those on an explicit `ready` (40) stay
/// absent; a play runs them on from the play state's screen origin, here
/// 1 234 ms before READY, never restarted at READY.
#[test]
fn untimed_elements_run_from_the_loading_origin() {
    // Told apart by width: 10 untimed, 11 on ready, 12 moving untimed,
    // 13 an untimed cycle, 14 a cycle on ready.
    let body = format!(
        r#"{IMAGES}, "destination": [
            {{"id": "i", "dst": [{{"x": 0, "y": 0, "w": 10, "h": 10}}]}},
            {{"id": "i", "timer": 40, "dst": [{{"x": 0, "y": 0, "w": 11, "h": 10}}]}},
            {{"id": "i", "dst": [{{"time": 0, "x": 0, "y": 0, "w": 12, "h": 10}},
                                 {{"time": 1000, "x": 1000}}]}},
            {{"id": "c", "dst": [{{"x": 0, "y": 0, "w": 13, "h": 10}}]}},
            {{"id": "c", "timer": 40, "dst": [{{"x": 0, "y": 0, "w": 14, "h": 10}}]}}
        ]"#
    );
    let mut l = import_body(&body).loading();
    let rects = l.rects(500);
    assert!(of_width(&rects, 10).is_some());
    assert_eq!(of_width(&rects, 11), None);
    assert_eq!(of_width(&rects, 14), None);
    assert_eq!(of_width(&rects, 12).map(|r| r[0]), Some(500));
    // The cycle advances on the loading clock: frame 0, then 1 50 ms on.
    let cycle = |l: &mut Loader, ms: i64| {
        let quads = l.frame(ms);
        let at: Vec<_> = quads
            .iter()
            .filter(|q| round(q.rect)[2] == 13)
            .copied()
            .collect();
        frames(&l.uvs, &at)
    };
    let (first, later) = (cycle(&mut l, 0), cycle(&mut l, 50));
    assert_eq!(first.len(), 1);
    assert_ne!(first, later);
    assert_eq!(l.loading.timer(timer::SCREEN), Some(bms_model::TimeUs(0)));

    // In the play the same element runs on from the screen origin,
    // 1 234 ms before READY: at READY + 500 ms it is 1 734 ms into its
    // track, which loops from 0 at 1 000 ms, where a restart at READY
    // would put it at 500.
    let mut d = import_body(&body).drawn();
    d.screen_from -= 1_234_000;
    d.frame(0, &[]);
    let ready = d.play.timer(timer::READY).expect("ready has started").0 / 1_000;
    assert_eq!(
        d.play.timer(timer::SCREEN).map(|t| t.0 / 1_000),
        Some(ready - 1_234)
    );
    let rects = d.rects(ready - 1_234 + 500);
    assert_eq!(of_width(&rects, 12).map(|r| r[0]), Some(500));
    let rects = d.rects(ready + 500);
    assert_eq!(of_width(&rects, 12).map(|r| r[0]), Some(734));
}

/// Op 80 holds in every loading frame, whatever the load's progress, and
/// op 81 from READY's first frame on, through the play: each the other's
/// complement, a negative id negating it. Told apart by width: 10 on 80,
/// 11 on 81, 12 on -80, 13 on -81.
#[test]
fn now_loading_and_loaded_follow_the_loading_state() {
    let body = format!(
        r#"{IMAGES}, "destination": [
            {{"id": "i", "op": [80], "dst": [{{"x": 0, "y": 0, "w": 10, "h": 10}}]}},
            {{"id": "i", "op": [81], "dst": [{{"x": 0, "y": 0, "w": 11, "h": 10}}]}},
            {{"id": "i", "op": [-80], "dst": [{{"x": 0, "y": 0, "w": 12, "h": 10}}]}},
            {{"id": "i", "op": [-81], "dst": [{{"x": 0, "y": 0, "w": 13, "h": 10}}]}}
        ]"#
    );
    let widths = |rects: &[[i32; 4]]| -> Vec<i32> {
        let mut w: Vec<i32> = rects.iter().map(|r| r[2]).collect();
        w.sort_unstable();
        w
    };
    let mut l = import_body(&body).loading();
    assert_eq!(widths(&l.rects(0)), [10, 13]);
    l.percent = 100;
    assert_eq!(
        widths(&l.rects(5_000)),
        [10, 13],
        "progress does not end it"
    );

    let mut d = import_body(&body).drawn();
    d.frame(0, &[]);
    let ready = d.play.timer(timer::READY).expect("ready has started").0 / 1_000;
    assert_eq!(widths(&d.rects(ready)), [11, 12], "READY at elapsed zero");
    assert_eq!(widths(&d.rects(ready + 3_000)), [11, 12], "in the play");
    d.playing = false;
    assert_eq!(
        widths(&d.rects(ready + 4_000)),
        [11, 12],
        "in the audio tail"
    );
    d.closing = Some(TimeUs((ready + 4_500) * 1_000));
    assert_eq!(widths(&d.rects(ready + 5_000)), [11, 12], "in Closing");
}

/// The descriptor of a preset's gauge 0 with `look`, its border at 80 %.
fn descriptor(look: GaugeLook) -> Option<LoadingGauge> {
    let desc = GaugeDesc {
        start: rules::GaugeValue(20 * rules::GaugeValue::PERCENT),
        max: rules::GaugeValue::FULL,
        look,
        border: rules::GaugeValue(80 * rules::GaugeValue::PERCENT),
    };
    Some(LoadingGauge::of(0, &desc))
}

const D4: NoteKind = NoteKind::Deviation(DeviationId::D4);

/// The gauge-type conditions, negated or not, follow the descriptor's
/// look while loading, and draw nothing without one.
#[test]
fn gauge_type_conditions_follow_the_loading_descriptor() {
    // Shown under a normal, then a hard look.
    for (op, normal, hard) in [
        ("42", true, false),
        ("-42", false, true),
        ("43", false, true),
        (r#""!gauge_hard""#, true, false),
        (r#""gauge_ex""#, false, false),
        ("-1046", true, true),
    ] {
        let loaded = import_body(&format!(
            r#"{IMAGES}, "destination": [{{"id": "i", "op": [{op}],
                                          "dst": [{{"w": 10, "h": 10}}]}}]"#
        ));
        assert_eq!(common::kinds(loaded.report()), [D4], "{op}");
        let mut l = loaded.loading();
        l.gauge = descriptor(GaugeLook::Normal);
        assert_eq!(l.frame(0).len(), usize::from(normal), "{op}");
        l.gauge = descriptor(GaugeLook::Hard);
        assert_eq!(l.frame(16).len(), usize::from(hard), "{op}");
        l.gauge = None;
        assert_eq!(l.frame(32).len(), 0, "{op}");
    }
}

/// Image index 40 selects the run of the descriptor's look while
/// loading, and nothing without one.
#[test]
fn image_index_40_follows_the_loading_descriptor() {
    // Five runs of two frames, cycled over 300 ms, untimed.
    let loaded = import_body(
        r#""image": [{"id": "g", "src": "a", "w": 50, "h": 20, "divx": 5, "divy": 2,
                      "cycle": 300, "len": 5, "ref": 40}],
           "destination": [{"id": "g", "dst": [{"w": 10, "h": 10}]}]"#,
    );
    assert_eq!(common::kinds(loaded.report()), [D4]);
    let mut l = loaded.loading();
    let shown = |l: &mut Loader, gauge, ms| {
        l.gauge = gauge;
        let quads = l.frame(ms);
        frames(&l.uvs, &quads)
    };
    assert_eq!(shown(&mut l, descriptor(GaugeLook::Normal), 0), [4]);
    assert_eq!(shown(&mut l, descriptor(GaugeLook::Hard), 16), [6]);
    assert_eq!(shown(&mut l, descriptor(GaugeLook::Easy), 32), [2]);
    assert_eq!(shown(&mut l, None, 48), []);
}

/// Image index 42 selects the run of the lane option the chart is loaded
/// with while loading, as the play that follows reads it (design.md "Lane
/// Options"; "Rendering and Skins", loading state).
#[test]
fn image_index_42_follows_the_loaded_lane_option() {
    // Five runs of two frames, cycled over 300 ms, untimed.
    let loaded = import_body(
        r#""image": [{"id": "g", "src": "a", "w": 50, "h": 20, "divx": 5, "divy": 2,
                      "cycle": 300, "len": 5, "ref": 42}],
           "destination": [{"id": "g", "dst": [{"w": 10, "h": 10}]}]"#,
    );
    assert_eq!(common::kinds(loaded.report()), []);
    let mut l = loaded.loading();
    for (n, lane_option) in [0, 3, 4, 1, 2].into_iter().enumerate() {
        l.lane_option = lane_option;
        let quads = l.frame(16 * i64::try_from(n).unwrap());
        assert_eq!(
            frames(&l.uvs, &quads),
            [2 * usize::from(lane_option)],
            "{lane_option}"
        );
    }
}

/// The gauge draws the descriptor's start while loading, as a play draws
/// its gauge at that value: those segments lit, the others unlit, below
/// the border and at or above it with their own images; without a
/// descriptor nothing.
#[test]
fn the_gauge_draws_its_start_while_loading() {
    let nodes: Vec<String> = (0..4)
        .map(|k| {
            format!(
                r#"{{"id": "n{k}", "src": "a", "x": {}, "y": 0, "w": 8, "h": 8}}"#,
                8 * k
            )
        })
        .collect();
    let body = format!(
        r#""image": [{}], "gauge": {{"id": "g", "nodes": ["n0", "n1", "n2", "n3"], "parts": 10}},
           "destination": [{{"id": "g", "dst": [{{"x": 100, "y": 500, "w": 100, "h": 10}}]}}]"#,
        nodes.join(", ")
    );
    let mut l = import_body(&body).loading();
    let quads = l.frame(100);
    assert_eq!(quads.len(), 10);
    let uvs = frames(&l.uvs, &quads);
    // Border 80 % of 10 segments: segment i (from 1) is below when
    // i·100 < 80·10, the last three at or above it with their own image.
    assert!(
        uvs[7..]
            .iter()
            .all(|&u| u == uvs[9] && !uvs[..7].contains(&u))
    );
    // The frame a play draws of its gauge at that start of 20 %, which
    // lights segments an empty gauge leaves unlit.
    let mut d = import_body(&body).drawn();
    d.gauges[0].value = rules::GaugeValue(20 * rules::GaugeValue::PERCENT);
    let start = d.frame(1_000, &[]);
    assert_eq!(frames(&d.uvs, &start), uvs);
    let mut e = import_body(&body).drawn();
    e.gauges[0].value = rules::GaugeValue(0);
    let empty = e.frame(1_000, &[]);
    assert_ne!(frames(&e.uvs, &empty), uvs);
    l.gauge = None;
    assert!(l.frame(116).is_empty());
}

/// Every sign of the BPM-change conditions draws nothing while loading,
/// where no chart fact is given; so does SUDDEN+'s paint under one, while
/// the same paint under the adjustment condition alone draws.
#[test]
fn bpm_change_conditions_draw_nothing_while_loading() {
    for op in ["176", "-176", "177", "-177"] {
        let loaded = import_body(&format!(
            r#"{IMAGES}, "destination": [{{"id": "i", "op": [{op}],
                                          "dst": [{{"w": 10, "h": 10}}]}}]"#
        ));
        assert_eq!(common::kinds(loaded.report()), [D4], "{op}");
        let mut l = loaded.loading();
        l.adjusting = true;
        assert!(l.frame(0).is_empty(), "{op}");
    }
    for (op, shown) in [("270, 177", false), ("270, -177", false), ("270", true)] {
        let mut l = common::lanes::with("", &[&common::lanes::cover(&format!(r#""op": [{op}]"#))])
            .loading();
        l.adjusting = true;
        let paints = l.rects(0).into_iter().filter(|r| r[2] == 430).count();
        assert_eq!(paints, usize::from(shown), "{op}");
    }
}
