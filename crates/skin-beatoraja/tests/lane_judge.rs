mod common;

use bms_model::{Chart, ChartBuilder, Lane, TimeUs};
use common::play::{Drawn, Loader, MS, context};
use common::{import_body, write};
use eval::{
    Binding, ControlId, DeviceProfile, EvalInput, InputFacts, InputKind, JudgeEvent, NoteFacts,
    PhysicalInputEvent, SourceId, SourceProfile,
};
use skin_beatoraja::{Cancel, Config, read_lua_header};
use skin_model::{Quad, Skin};

fn lane(n: u8) -> Lane {
    Lane::new(n).unwrap()
}

fn device() -> DeviceProfile {
    DeviceProfile {
        sources: vec![SourceProfile {
            input_offset: TimeUs(0),
            bindings: Lane::all()
                .map(|l| Binding {
                    control: ControlId(u32::try_from(l.index()).unwrap()),
                    lane: l,
                })
                .collect(),
            axes: Vec::new(),
        }],
    }
}

fn set(ms: i64, n: u8, value: i32) -> PhysicalInputEvent {
    PhysicalInputEvent {
        received: TimeUs(ms * MS),
        source: SourceId(0),
        kind: InputKind::Control {
            control: ControlId(u32::from(n)),
            value,
        },
    }
}

fn chart() -> Chart {
    ChartBuilder::new(150_000)
        .tap(lane(0), TimeUs(1_000 * MS))
        .tap(lane(1), TimeUs(1_000 * MS))
        .tap(lane(1), TimeUs(2_000 * MS))
        .tap(lane(1), TimeUs(3_000 * MS))
        .long(lane(2), TimeUs(4_000 * MS), TimeUs(4_500 * MS))
        .tap(lane(3), TimeUs(5_000 * MS))
        .tap(lane(3), TimeUs(5_500 * MS))
        .build()
        .unwrap()
}

fn inputs() -> Vec<PhysicalInputEvent> {
    let mut out = Vec::new();
    let mut tap = |ms: i64, n: u8| {
        out.push(set(ms, n, 1));
        out.push(set(ms + 5, n, 0));
    };
    tap(970, 1);
    tap(1_000, 0);
    tap(2_040, 1);
    tap(2_100, 1);
    tap(2_700, 1);
    tap(3_400, 1);
    let mut out2 = out;
    out2.push(set(3_990, 2, 1));
    out2.push(set(4_360, 2, 0));
    out2.push(set(5_100, 3, 1));
    out2.push(set(5_105, 3, 0));
    out2.push(set(5_350, 3, 1));
    out2.push(set(5_355, 3, 0));
    out2.sort_by_key(|e| e.received);
    out2
}

fn evaluate(chart: &Chart, inputs: &[PhysicalInputEvent]) -> eval::Evaluation {
    let input = EvalInput {
        events: inputs.to_vec(),
        device: device(),
        ..EvalInput::default()
    };
    eval::evaluate(chart, &input, &rules::beatoraja_style()).unwrap()
}

struct Play {
    d: Drawn,
    zero: [usize; 8],
    events: Vec<JudgeEvent>,
    inputs: Vec<PhysicalInputEvent>,
    next: (usize, usize),
}

impl Play {
    fn new(skin: Skin) -> Self {
        Self::of(skin, &chart(), inputs())
    }

    fn of(skin: Skin, chart: &Chart, inputs: Vec<PhysicalInputEvent>) -> Self {
        let events = evaluate(chart, &inputs).events;
        let mut d = Drawn::over(skin, chart);
        let quads = d.frame(0, &[]);
        let zero = std::array::from_fn(|l| {
            let q = Self::of_lane(&quads, l);
            assert_eq!(q.len(), 1, "lane {l}");
            Self::index(&d, q[0])
        });
        Self {
            d,
            zero,
            events,
            inputs,
            next: (0, 0),
        }
    }

    fn of_lane(quads: &[Quad], l: usize) -> Vec<&Quad> {
        quads
            .iter()
            .filter(|q| q.rect[2].round() as i32 == 10 && q.rect[0].round() as usize == 100 * l)
            .collect()
    }

    fn index(d: &Drawn, q: &Quad) -> usize {
        d.uvs
            .frames()
            .iter()
            .position(|f| f.uv == q.uv && f.layer == q.layer)
            .expect("a frame of the sheet")
    }

    fn at(&mut self, ms: i64) -> Vec<Option<usize>> {
        let us = ms * MS;
        let (e0, i0) = self.next;
        let e1 = e0
            + self.events[e0..]
                .iter()
                .take_while(|e| e.time.0 <= us)
                .count();
        let i1 = i0
            + self.inputs[i0..]
                .iter()
                .take_while(|e| e.received.0 <= us)
                .count();
        for e in &self.inputs[i0..i1] {
            let InputKind::Control { control, value } = e.kind else {
                unreachable!()
            };
            let l = lane(u8::try_from(control.0).unwrap());
            if value != 0 {
                self.d.input.press(l, e.received);
            } else {
                self.d.input.release(l, e.received);
            }
        }
        let quads = self.d.frame(ms, &self.events[e0..e1]);
        self.next = (e1, i1);
        (0..8)
            .map(|l| {
                let q = Self::of_lane(&quads, l);
                assert!(q.len() <= 1, "lane {l}");
                q.first().map(|q| Self::index(&self.d, q) - self.zero[l])
            })
            .collect()
    }

    fn retry(&mut self) {
        self.d.notes = NoteFacts::new(&self.d.chart);
        self.d.input = InputFacts::NONE;
        self.d.play = self.d.skin.prepare(&self.d.chart, &context()).unwrap();
        self.next = (0, 0);
    }
}

fn lanes(v: [usize; 8]) -> Vec<Option<usize>> {
    v.into_iter().map(Some).collect()
}

fn walk(p: &mut Play) {
    assert_eq!(p.at(500), lanes([0; 8]), "before any");
    assert_eq!(p.at(980), lanes([0, 2, 0, 0, 0, 0, 0, 0]), "early GREAT");
    assert_eq!(p.at(1_000), lanes([1, 2, 0, 0, 0, 0, 0, 0]), "PERFECT");
    assert_eq!(p.at(2_040), lanes([1, 3, 0, 0, 0, 0, 0, 0]), "late GREAT");
    assert_eq!(p.at(2_100), lanes([1, 11, 0, 0, 0, 0, 0, 0]), "late empty");
    assert_eq!(p.at(2_700), lanes([1, 10, 0, 0, 0, 0, 0, 0]), "early empty");
    assert_eq!(p.at(3_300), lanes([1, 10, 0, 0, 0, 0, 0, 0]), "miss");
    assert_eq!(p.at(3_400), lanes([1, 0, 0, 0, 0, 0, 0, 0]), "unmatched");
    assert_eq!(p.at(3_995), lanes([1, 0, 8, 0, 0, 0, 0, 0]), "held");
    assert_eq!(p.at(4_370), lanes([1, 0, 4, 0, 0, 0, 0, 0]), "released");
    assert_eq!(p.at(5_100), lanes([1, 0, 4, 5, 0, 0, 0, 0]), "late GOOD");
    assert_eq!(p.at(5_350), lanes([1, 0, 4, 6, 0, 0, 0, 0]), "early BAD");
}

fn json_skin() -> common::Loaded {
    let images: Vec<String> = (0..8)
        .map(|n| {
            format!(
                r#"{{"id": "g{n}", "src": "n", "w": 120, "h": 20, "divx": 12, "len": 12,
                     "ref": {}}}"#,
                500 + n
            )
        })
        .chain([r#"{"id": "i", "src": "a", "w": 64, "h": 64}"#.to_owned()])
        .collect();
    let dsts: Vec<String> = (0..8)
        .map(|n| {
            format!(
                r#"{{"id": "g{n}", "dst": [{{"x": {}, "w": 10, "h": 10}}]}}"#,
                100 * n
            )
        })
        .chain([r#"{"id": "i", "dst": [{"y": 200, "w": 50, "h": 10}]}"#.to_owned()])
        .collect();
    let loaded = import_body(&format!(
        r#""image": [{}], "destination": [{}]"#,
        images.join(","),
        dsts.join(",")
    ));
    assert!(
        loaded.report().notes.is_empty(),
        "{:?}",
        loaded.report().notes
    );
    loaded
}

#[test]
fn a_json_skin_shows_each_lane() {
    walk(&mut Play::new(json_skin().ok().skin.clone()));
}

#[test]
fn an_empty_poor_on_its_note_reads_early() {
    let c = ChartBuilder::new(150_000)
        .tap(lane(1), TimeUs(1_000 * MS))
        .build()
        .unwrap();
    let ins = vec![set(970, 1, 1), set(975, 1, 0), set(1_000, 1, 1)];
    let tally = evaluate(&c, &ins).tally;
    assert_eq!(
        (tally.empty_poor_early, tally.empty_poor_late),
        (1, 0),
        "the count's side"
    );
    let mut p = Play::of(json_skin().ok().skin.clone(), &c, ins);
    assert_eq!(p.at(980), lanes([0, 2, 0, 0, 0, 0, 0, 0]), "early GREAT");
    assert_eq!(p.at(1_000), lanes([0, 10, 0, 0, 0, 0, 0, 0]), "on time");
}

#[test]
fn a_retry_starts_at_zero() {
    let mut p = Play::new(json_skin().ok().skin.clone());
    assert_eq!(p.at(1_000), lanes([1, 2, 0, 0, 0, 0, 0, 0]));
    p.retry();
    assert_eq!(p.at(500), lanes([0; 8]), "retried");
    assert_eq!(
        p.at(980),
        lanes([0, 2, 0, 0, 0, 0, 0, 0]),
        "after the retry"
    );
}

#[test]
fn loading_draws_no_lane_state() {
    let mut l: Loader = json_skin().loading();
    for ms in [0, 100] {
        assert_eq!(l.rects(ms).iter().map(|r| r[2]).collect::<Vec<_>>(), [50]);
    }
}

#[test]
fn a_lua_skin_shows_each_lane() {
    let d = tempfile::tempdir().unwrap();
    let images: String = (0..8)
        .map(|n| {
            format!(
                "{{ id = \"g{n}\", src = \"n\", x = 0, y = 0, w = 120, h = 20, divx = 12, \
                 len = 12, ref = {} }},\n",
                500 + n
            )
        })
        .collect();
    let dsts: String = (0..8)
        .map(|n| {
            format!(
                "{{ id = \"g{n}\", dst = {{ {{ x = {}, w = 10, h = 10 }} }} }},\n",
                100 * n
            )
        })
        .collect();
    let lua = format!(
        "local skin = {{ type = 0, name = \"t\", w = 1920, h = 1080 }}\n\
         if not skin_config then return skin end\n\
         skin.source = {{ {{ id = \"n\", path = \"n.png\" }} }}\n\
         skin.image = {{ {images} }}\n\
         skin.destination = {{ {dsts} }}\n\
         return skin\n"
    );
    write(d.path(), "s.luaskin", lua.as_bytes());
    common::png(d.path(), "n.png", 120, 20);
    let cancel = Cancel::new();
    let h = read_lua_header(d.path(), "s.luaskin", &cancel).unwrap();
    let i = common::lua_play(&h, &Config::default(), &cancel).unwrap();
    assert!(
        i.imported.report.notes.is_empty(),
        "{:?}",
        i.imported.report.notes
    );
    walk(&mut Play::new(i.imported.skin));
}
