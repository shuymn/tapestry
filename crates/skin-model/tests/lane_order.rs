mod lanes_support;
mod play_support;

use bms_model::{Chart, ChartBuilder, Position, TimeUs, TimelineId};
use eval::Section;
use lanes_support::{
    BAR, BODY_OFF, BODY_ON, HEAD, LINE, MINE, NOTE, TAIL, lanes_element, lanes_skin, simple,
    skin_with, source,
};
use play_support::{Harness, MS, REGIONS, full, lane};
use skin_model::{
    Attempt, LANE_QUADS, LaneStyle, LanesDef, LanesError, LoadError, NoteOrder, PlayContext,
};

const BPM: i64 = 150_000;

const TAPS: [u32; 8] = [NOTE, HEAD, TAIL, BODY_ON, BODY_OFF, MINE, BAR, LINE];

fn coincident(base: LanesDef, order: NoteOrder) -> LanesDef {
    let mut def = base;
    for lane in def.lanes.iter_mut().skip(1) {
        *lane = [256, 64];
    }
    def.parts.note = TAPS;
    def.parts.line = None;
    def.bar_groups.clear();
    def.note_order = order;
    def
}

fn lanes_drawn(h: &Harness) -> Vec<usize> {
    let keys: Vec<([u32; 2], u16)> = TAPS
        .iter()
        .map(|&i| {
            let f = h.uvs.get(i).unwrap();
            ([f.uv[0].to_bits(), f.uv[2].to_bits()], f.layer)
        })
        .collect();
    h.batch
        .quads()
        .iter()
        .map(|q| {
            let key = ([q.uv[0].to_bits(), q.uv[2].to_bits()], q.layer);
            keys.iter().position(|&k| k == key).unwrap()
        })
        .collect()
}

type Cand = (TimelineId, Position, TimeUs, usize, usize, usize);

fn candidates(chart: &Chart, order: NoteOrder, section: Option<(TimeUs, TimeUs)>) -> Vec<Cand> {
    let mut cands = Vec::new();
    for (l, notes) in chart.lanes.iter().enumerate() {
        for (i, n) in notes.iter().enumerate() {
            if section.is_none_or(|(s, e)| s <= n.time && n.time < e) {
                let rank = match order {
                    NoteOrder::LaneMajor => l,
                    NoteOrder::Timeline { lanes } => {
                        lanes.iter().position(|&x| usize::from(x) == l).unwrap()
                    }
                };
                cands.push((n.anchors.head, n.pos, n.time, rank, i, l));
            }
        }
    }
    cands
}

fn expected(chart: &Chart, order: NoteOrder, section: Option<(TimeUs, TimeUs)>) -> Vec<usize> {
    let mut cands = candidates(chart, order, section);
    match order {
        NoteOrder::LaneMajor => cands.sort_by_key(|&(.., rank, i, _)| (rank, i)),
        NoteOrder::Timeline { .. } => cands.sort_by_key(|&(id, .., rank, i, _)| (id, rank, i)),
    }
    cands.into_iter().map(|c| c.5).collect()
}

fn by_position(chart: &Chart, order: NoteOrder) -> Vec<usize> {
    let mut cands = candidates(chart, order, None);
    cands.sort_by_key(|&(_, p, t, rank, i, _)| (p, t, rank, i));
    cands.into_iter().map(|c| c.5).collect()
}

const ORDERS: [NoteOrder; 3] = [
    NoteOrder::LaneMajor,
    NoteOrder::SOURCE,
    NoteOrder::Timeline {
        lanes: [7, 6, 5, 4, 3, 2, 1, 0],
    },
];

fn line(slots: usize, index: usize) -> String {
    (0..slots)
        .map(|i| if i == index { "01" } else { "00" })
        .collect()
}

fn collisions() -> Chart {
    let m0 = |slot| line(25, slot);
    let m2 = |slot| line(32, slot);
    let text = [
        "#BPM 150\n#WAV01 a.wav\n".to_owned(),
        "#00002:0.78125\n#00102:0.000000000000000001\n".to_owned(),
        format!(
            "#00016:{}\n#00116:{}\n#00216:{}\n",
            m0(22),
            line(4097, 1),
            m2(2)
        ),
        format!("#00211:{}\n", m2(1)),
        format!("#00012:{}\n#00212:{}\n", m0(24), m2(2)),
        format!("#00113:{}\n", line(4096, 1)),
        format!("#00214:{}\n", m2(1)),
        format!("#00018:{}\n#00218:{}\n#00218:{}\n", m0(23), m2(2), m2(4)),
        format!("#00119:{}\n#00219:{}\n", line(4096, 1), m2(2)),
    ]
    .concat();
    let dir = tempfile::tempdir().unwrap();
    let chart = bms_parser::load_bms(text.as_bytes(), dir.path(), &Default::default())
        .unwrap()
        .chart;
    chart.validate_presentation().unwrap();
    let [s, k3, k7] = [(0, 1), (3, 0), (7, 0)].map(|(l, i)| chart.lanes[l][i]);
    assert_eq!((s.time, s.pos), (k3.time, k3.pos));
    assert_eq!((k3.time, k3.pos), (k7.time, k7.pos));
    assert!(s.anchors.head < k3.anchors.head);
    assert_eq!(k3.anchors.head, k7.anchors.head);
    assert_eq!(s.time, TimeUs(1_250 * MS));
    chart
}

const SECTION: (i64, i64) = (1_200, 1_400);

#[test]
fn notes_are_painted_in_the_order_s_exact_sequence() {
    let section = Section {
        start: TimeUs(SECTION.0 * MS),
        end: TimeUs(SECTION.1 * MS),
        lead_in: TimeUs(500 * MS),
        initial_gauges: vec![rules::GaugeValue::FULL; 2],
    };
    let sectioned = PlayContext {
        attempt: Attempt::Section(&section),
        ..full(0)
    };
    let chart = collisions();
    for style in [simple(), source()] {
        let name = match style.style {
            LaneStyle::Simple => "simple",
            LaneStyle::Source(_) => "source",
        };
        for order in ORDERS {
            for (ctx, bounds) in [
                (full(0), None),
                (sectioned, Some((section.start, section.end))),
            ] {
                let mut h =
                    Harness::new(lanes_skin(coincident(style.clone(), order)), &chart, &ctx);
                h.frame(1_000, &[]);
                let want = expected(&chart, order, bounds);
                assert_eq!(
                    lanes_drawn(&h),
                    want,
                    "{name} {order:?} section {}",
                    bounds.is_some()
                );
            }
        }
    }
    let want = expected(&chart, NoteOrder::SOURCE, None);
    assert_eq!(want, [0, 6, 2, 0, 3, 7, 1, 4, 2, 6, 7, 0, 6]);
    assert_eq!(
        by_position(&chart, NoteOrder::SOURCE),
        [0, 6, 2, 3, 7, 0, 1, 4, 2, 6, 7, 0, 6]
    );
    let reversed = ORDERS[2];
    assert_ne!(
        expected(&chart, reversed, None),
        by_position(&chart, reversed)
    );
}

#[test]
fn a_chord_follows_the_order_s_lane_ranks() {
    let chord = (0..8_u8)
        .fold(ChartBuilder::new(BPM), |b, l| {
            b.tap(lane(l), TimeUs(1_000 * MS))
        })
        .build()
        .unwrap();
    for (order, want) in [
        (NoteOrder::LaneMajor, [0, 1, 2, 3, 4, 5, 6, 7]),
        (NoteOrder::SOURCE, [1, 2, 3, 4, 5, 6, 7, 0]),
        (
            NoteOrder::Timeline {
                lanes: [7, 6, 5, 4, 3, 2, 1, 0],
            },
            [7, 6, 5, 4, 3, 2, 1, 0],
        ),
    ] {
        for style in [simple(), source()] {
            let mut h = Harness::new(lanes_skin(coincident(style, order)), &chord, &full(0));
            h.frame(900, &[]);
            assert_eq!(lanes_drawn(&h), want, "{order:?}");
        }
    }
}

#[test]
fn a_long_note_s_parts_stay_together_at_its_head() {
    let chart = ChartBuilder::new(BPM)
        .long(lane(2), TimeUs(1_000 * MS), TimeUs(1_300 * MS))
        .tap(lane(1), TimeUs(1_100 * MS))
        .build()
        .unwrap();
    let mut def = coincident(simple(), NoteOrder::SOURCE);
    def.parts.note = [TAIL; 8];
    for (order, want) in [
        (NoteOrder::SOURCE, [BODY_OFF, TAIL, HEAD, TAIL]),
        (NoteOrder::LaneMajor, [TAIL, BODY_OFF, TAIL, HEAD]),
    ] {
        def.note_order = order;
        let mut h = Harness::new(lanes_skin(def.clone()), &chart, &full(0));
        h.frame(900, &[]);
        let images: Vec<u32> = h
            .batch
            .quads()
            .iter()
            .map(|q| {
                [BODY_OFF, TAIL, HEAD]
                    .into_iter()
                    .find(|&i| {
                        let f = h.uvs.get(i).unwrap();
                        [f.uv[0], f.uv[2]] == [q.uv[0], q.uv[2]] && f.layer == q.layer
                    })
                    .unwrap()
            })
            .collect();
        assert_eq!(images, want, "{order:?}");
    }
}

fn dense(n: i64, step: i64) -> Chart {
    let mut b = ChartBuilder::new(BPM);
    for k in 0..n {
        for l in 0..8 {
            b = b.tap(lane(l), TimeUs(1_000 * MS + k * step));
        }
    }
    b.build().unwrap()
}

#[test]
fn the_quad_budget_keeps_the_order_s_prefix() {
    let chart = dense(1_100, 360);
    for order in ORDERS {
        let mut h = Harness::new(lanes_skin(coincident(simple(), order)), &chart, &full(0));
        h.frame(900, &[]);
        let lanes = lanes_drawn(&h);
        assert_eq!(lanes.len(), LANE_QUADS as usize, "{order:?}");
        assert_eq!(h.batch.dropped(), 1, "{order:?}");
        let want: Vec<usize> = match order {
            NoteOrder::LaneMajor => (0..8).flat_map(|l| [l; 1_100]).take(8_192).collect(),
            NoteOrder::Timeline { lanes } => {
                (0..1_024).flat_map(|_| lanes.map(usize::from)).collect()
            }
        };
        assert_eq!(lanes, want, "{order:?}");
        assert_eq!(
            lanes,
            expected(&chart, order, None)[..LANE_QUADS as usize],
            "{order:?}"
        );
    }
}

#[test]
fn a_long_note_may_be_cut_between_its_parts() {
    let run = |taps: i64, long: bool| {
        let mut b = ChartBuilder::new(BPM);
        for k in 0..taps {
            b = b.tap(
                lane(u8::try_from(k % 8).unwrap()),
                TimeUs(1_000 * MS + (k / 8) * 300),
            );
        }
        if long {
            b = b.long(lane(1), TimeUs(1_399 * MS), TimeUs(1_450 * MS));
        }
        let mut def = coincident(simple(), NoteOrder::SOURCE);
        def.parts.note = [NOTE; 8];
        let mut h = Harness::new(lanes_skin(def), &b.build().unwrap(), &full(0));
        h.frame(900, &[]);
        let count = |image: u32| {
            let f = h.uvs.get(image).unwrap();
            h.batch
                .quads()
                .iter()
                .filter(|q| [q.uv[0], q.uv[2]] == [f.uv[0], f.uv[2]] && q.layer == f.layer)
                .count()
        };
        (
            [count(NOTE), count(BODY_OFF), count(TAIL), count(HEAD)],
            h.batch.dropped(),
        )
    };
    assert_eq!(run(8_190, true), ([8_190, 1, 1, 0], 1));
    assert_eq!(run(8_191, true), ([8_191, 1, 0, 0], 1));
    assert_eq!(run(8_192, false), ([8_192, 0, 0, 0], 0));
}

#[test]
fn a_timeline_order_lists_every_lane_once() {
    let err = |lanes: [u8; 8]| {
        let mut def = simple();
        def.note_order = NoteOrder::Timeline { lanes };
        match skin_with(REGIONS, Some(def), vec![lanes_element()]) {
            Ok(_) => None,
            Err(LoadError::Lanes(e)) => Some(e),
            Err(e) => panic!("{e:?}"),
        }
    };
    assert_eq!(err([1, 2, 3, 4, 5, 6, 7, 0]), None);
    assert_eq!(err([7, 6, 5, 4, 3, 2, 1, 0]), None);
    for lanes in [
        [1, 1, 3, 4, 5, 6, 7, 0],
        [1, 2, 3, 4, 5, 6, 7, 8],
        [0, 1, 2, 3, 4, 5, 6, 255],
        [0; 8],
    ] {
        assert_eq!(err(lanes), Some(LanesError::NoteOrder), "{lanes:?}");
    }
}
