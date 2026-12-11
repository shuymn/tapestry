mod result_support;
mod selection_support;

use bms_model::{ChartBuilder, TimeUs};
use result_support::labels;
use selection_support::{frame_of, rect, skin_def, uvs};
use skin_model::{
    Attempt, Blend, BuildError, ChartMetadata, ChartText, DECISION, DecisionDefs, DecisionError,
    DecisionFrame, DecisionScreen, DecisionTimers, DecisionTiming, ElementDef, FontRef,
    ImageChoiceDef, ImageChoicePart, ImageSpan, KeyDef, Layout, LoadError, Overflow, PastTable,
    Place, PlayContext, PrepareError, Program, QuadBatch, ResultLabels, Scope, ScreenKind,
    SelectionText, Side, Skin, SkinDef, Source, TextDef, TextField, TextImage, TextTable,
    TextTableError, TextValue, TimerRef, Ty, UvTable, WidgetDefs, compile, decision_timer,
};

fn dint(src: &str) -> Program {
    compile(src, &Scope::new(&DECISION), Ty::Int).unwrap()
}

fn delement(source: Source, r: [i32; 4]) -> ElementDef {
    ElementDef {
        source,
        track: rect(r),
        timer: TimerRef::Builtin(decision_timer::SCREEN),
        visible: None,
        blend: Blend::Alpha,
        clip: None,
        place: Place::SCREEN,
    }
}

fn text(value: TextValue) -> TextDef {
    TextDef {
        value,
        font: FontRef::Default,
        align: skin_model::Align::Left,
        overflow: Overflow::Spill,
    }
}

fn choice(value: Program) -> ImageChoiceDef {
    ImageChoiceDef {
        value,
        choices: (0..3)
            .map(|image| {
                Some(ImageChoicePart {
                    span: ImageSpan {
                        image,
                        first: 0,
                        frames: 1,
                    },
                    cycle: None,
                    track: None,
                    native: None,
                })
            })
            .collect(),
        past_table: PastTable::Hide,
    }
}

fn label_fields() -> SkinDef {
    let fields = [
        TextField::Title,
        TextField::Subtitle,
        TextField::FullTitle,
        TextField::Genre,
        TextField::Artist,
        TextField::Subartist,
        TextField::FullArtist,
    ];
    let elements = (0..fields.len())
        .map(|i| {
            let i = u32::try_from(i).unwrap();
            delement(
                Source::Text(i),
                [0, 30 * i32::try_from(i).unwrap(), 300, 20],
            )
        })
        .collect();
    let widgets = WidgetDefs {
        texts: fields.iter().map(|&f| text(TextValue::Field(f))).collect(),
        ..WidgetDefs::default()
    };
    skin_def(elements, widgets)
}

struct DFx {
    skin: Skin,
    dec: DecisionScreen,
    uvs: UvTable,
    batch: QuadBatch,
    target: [u32; 2],
    layout: Layout,
    timers: DecisionTimers,
}

impl DFx {
    fn new(def: SkinDef) -> Self {
        let skin = Skin::new_decision(def, DecisionDefs::default()).unwrap();
        let dec = skin.prepare_decision();
        Self {
            uvs: uvs(&skin),
            batch: QuadBatch::with_capacity(skin.quad_capacity(), skin.run_capacity()),
            skin,
            dec,
            target: [1_920, 1_080],
            layout: Layout::AUTHOR,
            timers: DecisionTimers {
                screen: Some(TimeUs(0)),
                fadeout: None,
                input: None,
            },
        }
    }

    fn frame(&mut self, ms: i64) {
        self.batch.clear();
        let frame = DecisionFrame {
            now: TimeUs(ms * 1_000),
            target: self.target,
            layout: &self.layout,
            timers: self.timers,
        };
        self.skin
            .build_decision(&mut self.dec, &frame, &self.uvs, &mut self.batch)
            .unwrap();
    }

    fn at_y(&self, y: f32) -> Vec<(Option<(u32, u16)>, f32)> {
        self.batch
            .quads()
            .iter()
            .filter(|q| q.rect[1] == y)
            .map(|q| (frame_of(&self.uvs, q), q.color[3]))
            .collect()
    }

    fn lines(&self) -> usize {
        self.batch
            .quads()
            .iter()
            .filter(|q| frame_of(&self.uvs, q).is_none())
            .count()
    }
}

#[test]
fn a_decision_skin_refuses_what_other_screens_draw() {
    let widgets = || WidgetDefs {
        texts: vec![
            text(TextValue::Field(TextField::Title)),
            text(TextValue::Selection(SelectionText::Query)),
        ],
        image_choices: vec![choice(dint("1")), choice(dint("elapsed(screen) / 100"))],
        ..WidgetDefs::default()
    };
    let ok = vec![
        delement(Source::Image(0), [0, 0, 10, 10]),
        delement(Source::ImageChoice(0), [0, 20, 10, 10]),
        delement(Source::Text(0), [0, 40, 100, 20]),
    ];
    let skin =
        Skin::new_decision(skin_def(ok.clone(), widgets()), DecisionDefs::default()).unwrap();
    assert_eq!(skin.kind(), ScreenKind::Decision);
    let mut fx = DFx::new(skin_def(ok.clone(), widgets()));
    fx.frame(0);
    assert_eq!(fx.at_y(20.0), [(Some((1, 0)), 1.0)]);
    for refused in [
        Source::Lanes,
        Source::Number(0),
        Source::Gauge(0),
        Source::Judge(0),
        Source::CoverPaint(0),
        Source::SongList,
        Source::RatioBar(0),
        Source::JudgeGraph(0),
        Source::GaugeGraph(0),
        Source::TimingGraph(0),
        Source::Text(1),
        Source::ImageChoice(1),
    ] {
        let mut elements = ok.clone();
        elements.push(delement(refused, [0, 60, 10, 10]));
        let got = Skin::new_decision(skin_def(elements, widgets()), DecisionDefs::default());
        assert!(
            matches!(
                got,
                Err(LoadError::SourceKind {
                    element: 3,
                    kind: ScreenKind::Decision
                })
            ),
            "{refused:?}: {got:?}"
        );
    }
    let mut elements = ok;
    elements.push(ElementDef {
        timer: TimerRef::Builtin(decision_timer::BUILTIN),
        ..delement(Source::Image(0), [0, 0, 10, 10])
    });
    assert!(matches!(
        Skin::new_decision(skin_def(elements, widgets()), DecisionDefs::default()),
        Err(LoadError::UnknownTimer { element: 3 })
    ));
}

#[test]
fn decision_entry_points_refuse_other_kinds() {
    let elements = || vec![delement(Source::Image(0), [0, 0, 10, 10])];
    let play = Skin::new(skin_def(elements(), WidgetDefs::default())).unwrap();
    assert_eq!(play.kind(), ScreenKind::Play);
    let mut inert = play.prepare_decision();
    assert_eq!(
        play.update_decision(&mut inert, &labels()),
        Err(DecisionError::Kind)
    );
    let mut fx = DFx::new(skin_def(elements(), WidgetDefs::default()));
    let frame = DecisionFrame {
        now: TimeUs(0),
        target: fx.target,
        layout: &fx.layout,
        timers: fx.timers,
    };
    assert_eq!(
        play.build_decision(&mut inert, &frame, &fx.uvs, &mut fx.batch),
        Err(BuildError::Kind)
    );
    let chart = ChartBuilder::new(150_000).build().unwrap();
    let ctx = PlayContext {
        meta: ChartMetadata::UNKNOWN,
        autoplay: false,
        gauges: &[],
        attempt: Attempt::Full {
            lead_in: TimeUs(0),
            finish: TimeUs(i64::MAX),
        },
        empty_poor_breaks_combo: false,
        empty_poor_counted: false,
        scratch: Side::Left,
        ln_mode: bms_model::LnMode::Ln,
        last_note_end: TimeUs(0),
        bpm_range: None,
        bpm_whole_change: None,
        play_level: None,
        score: skin_model::PlayScore::NONE,
        bga_shown: true,
        lane_option: 0,
        lane_assist: skin_model::LaneAssist::OFF,
        replay: false,
    };
    assert!(matches!(
        fx.skin.prepare(&chart, &ctx),
        Err(PrepareError::Kind)
    ));
    let mut sel = fx.skin.prepare_selection();
    assert!(
        fx.skin
            .update_selection(
                &mut sel,
                &selection_support::view(Vec::new(), None),
                &selection_support::labels_of()
            )
            .is_err()
    );
    let mut res = fx.skin.prepare_result();
    let result_frame = skin_model::ResultFrame {
        now: TimeUs(0),
        target: fx.target,
        layout: &fx.layout,
        timers: skin_model::ResultTimers::default(),
        app: skin_model::AppReadouts::LAUNCH,
        replay_slots: [0; 4],
    };
    assert_eq!(
        fx.skin
            .build_result(&mut res, &result_frame, &fx.uvs, &mut fx.batch),
        Err(BuildError::Kind)
    );
    let other = Skin::new_decision(
        skin_def(elements(), WidgetDefs::default()),
        DecisionDefs::default(),
    )
    .unwrap();
    let mut foreign = other.prepare_decision();
    assert_eq!(
        fx.skin.update_decision(&mut foreign, &labels()),
        Err(DecisionError::Kind)
    );
    assert_eq!(
        fx.skin
            .attach_decision_text(&mut foreign, TextTable::default()),
        Err(TextTableError::Foreign)
    );
    assert!(
        fx.skin
            .decision_text_requests(&foreign, fx.target, &fx.layout)
            .is_empty()
    );
    fx.skin.update_decision(&mut fx.dec, &labels()).unwrap();
    fx.frame(0);
    assert_eq!(fx.at_y(0.0), [(Some((0, 0)), 1.0)]);
    let frame = DecisionFrame {
        now: TimeUs(0),
        target: fx.target,
        layout: &fx.layout,
        timers: fx.timers,
    };
    fx.batch.clear();
    fx.skin
        .build_decision(&mut foreign, &frame, &fx.uvs, &mut fx.batch)
        .unwrap();
    assert!(fx.batch.quads().is_empty());
    let other_uvs = uvs(&Skin::new_decision(
        skin_def(elements(), WidgetDefs::default()),
        DecisionDefs::default(),
    )
    .unwrap());
    assert_ne!(other_uvs.sheet_id(), fx.uvs.sheet_id());
    fx.skin
        .build_decision(&mut fx.dec, &frame, &other_uvs, &mut fx.batch)
        .unwrap();
    assert!(fx.batch.quads().is_empty());
}

#[test]
fn decision_text_shows_the_labels() {
    let mut fx = DFx::new(label_fields());
    let chosen = ResultLabels {
        subartist: "Other".to_owned(),
        ..labels()
    };
    assert!(
        fx.skin
            .decision_text_requests(&fx.dec, fx.target, &fx.layout)
            .is_empty()
    );
    fx.skin.update_decision(&mut fx.dec, &chosen).unwrap();
    let requests = fx
        .skin
        .decision_text_requests(&fx.dec, fx.target, &fx.layout);
    let texts: Vec<(u16, &str)> = requests.iter().map(|r| (r.slot, r.text.as_str())).collect();
    assert_eq!(
        texts,
        [
            (0, "Song"),
            (1, "[X]"),
            (2, "Song [X]"),
            (3, "Genre"),
            (4, "Someone"),
            (5, "Other"),
            (6, "Someone Other"),
        ]
    );
    fx.skin.update_decision(&mut fx.dec, &labels()).unwrap();
    let slots: Vec<u16> = fx
        .skin
        .decision_text_requests(&fx.dec, fx.target, &fx.layout)
        .iter()
        .map(|r| r.slot)
        .collect();
    assert_eq!(slots, [0, 1, 2, 3, 4, 6]);
    assert_eq!(
        fx.skin
            .attach_decision_text(&mut fx.dec, TextTable::new(vec![None])),
        Err(TextTableError::Len {
            expected: 7,
            got: 1
        })
    );
    let line = || {
        TextImage::new(
            skin_model::FrameUv {
                uv: [0.0, 0.0, 0.5, 0.5],
                layer: 0,
            },
            [0.0, 0.0, 1.0, 1.0],
            1.0,
        )
    };
    let table = (0..7)
        .map(|s| slots.contains(&s).then(line).flatten())
        .collect();
    fx.frame(0);
    assert_eq!(fx.lines(), 0);
    fx.skin
        .attach_decision_text(&mut fx.dec, TextTable::new(table))
        .unwrap();
    fx.frame(0);
    assert_eq!(fx.lines(), 6);
}

#[test]
fn decision_bitmap_text_follows_the_labels() {
    let (_dir, sheet) = selection_support::bitmap_sheet();
    let mut def = skin_def(
        vec![
            delement(Source::Text(0), [0, 0, 200, 20]),
            delement(Source::Text(1), [0, 40, 200, 20]),
        ],
        WidgetDefs {
            texts: [TextField::Title, TextField::Genre]
                .map(|f| TextDef {
                    font: FontRef::Bitmap(0),
                    ..text(TextValue::Field(f))
                })
                .to_vec(),
            ..WidgetDefs::default()
        },
    );
    def.sheet = sheet;
    let skin = Skin::new_decision(def.clone(), DecisionDefs::default()).unwrap();
    let mut dec = skin.prepare_decision();
    let atlas_uvs = |skin: &Skin| {
        skin.sheet()
            .atlas(
                skin_model::Variant::Lo,
                skin_model::AtlasLimits {
                    max_side: 2_048,
                    max_layers: 4,
                    reserved_layers: 1,
                },
                &|| false,
            )
            .unwrap()
            .into_parts()
            .1
    };
    let uvs = atlas_uvs(&skin);
    let layout = Layout::AUTHOR;
    let glyphs_of = |skin: &Skin, uvs: &UvTable, dec: &mut DecisionScreen| {
        let mut batch = QuadBatch::with_capacity(skin.quad_capacity(), skin.run_capacity());
        let frame = DecisionFrame {
            now: TimeUs(0),
            target: [1_920, 1_080],
            layout: &layout,
            timers: DecisionTimers {
                screen: Some(TimeUs(0)),
                fadeout: None,
                input: None,
            },
        };
        skin.build_decision(dec, &frame, uvs, &mut batch).unwrap();
        let first = batch.quads().iter().filter(|q| q.rect[1] < 20.0).count();
        [first, batch.quads().len() - first]
    };
    let glyphs_at = |dec: &mut DecisionScreen| glyphs_of(&skin, &uvs, dec);
    let chosen = |title: &str, genre: &str| ResultLabels {
        title: title.to_owned(),
        genre: genre.to_owned(),
        ..labels()
    };
    skin.update_decision(&mut dec, &chosen("ABA", "B")).unwrap();
    assert_eq!(glyphs_at(&mut dec), [0, 0]);
    skin.attach_decision_bitmap_text(&mut dec);
    assert_eq!(glyphs_at(&mut dec), [3, 1]);
    skin.update_decision(&mut dec, &chosen("BB", "AAAB"))
        .unwrap();
    skin.attach_decision_bitmap_text(&mut dec);
    assert_eq!(glyphs_at(&mut dec), [2, 4]);
    let tabs = format!("A{}B", "\t".repeat(511));
    skin.update_decision(&mut dec, &chosen(&tabs, "B")).unwrap();
    skin.attach_decision_bitmap_text(&mut dec);
    assert_eq!(glyphs_at(&mut dec), [2, 1]);
    let other = Skin::new_decision(def, DecisionDefs::default()).unwrap();
    let other_uvs = atlas_uvs(&other);
    let mut foreign = other.prepare_decision();
    other
        .update_decision(&mut foreign, &chosen("AB", "B"))
        .unwrap();
    skin.attach_decision_bitmap_text(&mut foreign);
    assert_eq!(glyphs_of(&other, &other_uvs, &mut foreign), [0, 0]);
    other.attach_decision_bitmap_text(&mut foreign);
    assert_eq!(glyphs_of(&other, &other_uvs, &mut foreign), [2, 1]);
}

#[test]
fn decision_text_matches_plays_lines() {
    let mut fx = DFx::new(label_fields());
    let raw = ResultLabels {
        title: format!("A{}B", "\t".repeat(511)),
        subtitle: "\t".to_owned(),
        artist: "é".repeat(400),
        subartist: format!("\u{7}{}", "y".repeat(600)),
        genre: "\n\n".to_owned(),
        target: String::new(),
    };
    assert_eq!(raw.title.len(), 513);
    fx.skin.update_decision(&mut fx.dec, &raw).unwrap();
    let decision = fx
        .skin
        .decision_text_requests(&fx.dec, fx.target, &fx.layout);
    let play = fx.skin.text_requests(
        &ChartText {
            title: &raw.title,
            subtitle: &raw.subtitle,
            artist: &raw.artist,
            subartist: &raw.subartist,
            genre: &raw.genre,
        },
        fx.target,
        &fx.layout,
    );
    let lines = |r: &[skin_model::TextRequest]| -> Vec<(u16, String)> {
        r.iter().map(|r| (r.slot, r.text.clone())).collect()
    };
    assert_eq!(lines(&decision), lines(&play));
    assert_eq!(decision.first().map(|r| r.text.as_str()), Some("AB"));
}

#[test]
fn the_fade_out_starts_at_the_scene() {
    let fade = {
        let key = |ms: i64, alpha: i32| {
            let mut props = [None; 9];
            props[..5].copy_from_slice(&[Some(0), Some(100), Some(10), Some(10), Some(alpha)]);
            KeyDef {
                at: TimeUs(ms * 1_000),
                props,
            }
        };
        skin_model::Track::new(
            &[key(0, 0), key(500, 255)],
            skin_model::Ease::Linear,
            skin_model::End::Hold,
        )
        .unwrap()
    };
    let mut fx = DFx::new(skin_def(
        vec![
            delement(Source::Image(0), [0, 0, 10, 10]),
            ElementDef {
                track: fade,
                timer: TimerRef::Builtin(decision_timer::FADEOUT),
                ..delement(Source::Image(1), [0, 100, 10, 10])
            },
        ],
        WidgetDefs::default(),
    ));
    fx.skin.update_decision(&mut fx.dec, &labels()).unwrap();
    let scene = 2_500;
    let mut alpha_at = |ms: i64| {
        fx.timers.fadeout = (ms >= scene).then_some(TimeUs(scene * 1_000));
        fx.frame(ms);
        assert_eq!(fx.at_y(0.0), [(Some((0, 0)), 1.0)], "{ms} ms");
        fx.at_y(100.0)
            .into_iter()
            .map(|(f, a)| {
                assert_eq!(f, Some((1, 0)));
                a
            })
            .next()
    };
    assert_eq!(alpha_at(0), None);
    assert_eq!(alpha_at(2_499), None);
    for (ms, want) in [(2_500, 0.0), (2_750, 127.5), (2_999, 254.49)] {
        match alpha_at(ms) {
            Some(a) => assert!((a - want / 255.0).abs() < 0.005, "{ms} ms: {a}"),
            None => assert_eq!(want, 0.0, "{ms} ms"),
        }
    }
}

#[test]
fn the_input_timer_is_on_from_its_deadline() {
    let timing = |input: i64| DecisionTiming {
        scene: TimeUs(2_500_000),
        fadeout: TimeUs(500_000),
        input: TimeUs(input),
    };
    let choice = TimeUs(7_000_000);
    let deadline = TimeUs(7_700_000);
    let input_at =
        |t: &DecisionTiming, choice: TimeUs, now: TimeUs| DecisionTimers::at(choice, t, now).input;
    let t = timing(700_000);
    assert_eq!(input_at(&t, choice, TimeUs(deadline.0 - 1)), None);
    assert_eq!(input_at(&t, choice, deadline), Some(deadline));
    assert_eq!(input_at(&t, choice, TimeUs(deadline.0 + 1)), Some(deadline));
    assert_eq!(input_at(&timing(0), choice, choice), Some(choice));
    let late = TimeUs(i64::MAX - 100);
    assert_eq!(input_at(&t, late, TimeUs(i64::MAX - 1)), None);
    assert_eq!(input_at(&t, late, TimeUs(i64::MAX)), Some(TimeUs(i64::MAX)));
}

#[test]
fn a_decision_output_read_starts_at_the_schema_s_end() {
    use skin_model::output::OutTy;
    assert!(DECISION.fields.is_empty());
    let outputs = [OutTy::Bool];
    let visible = compile("lua.0", &Scope::new(&DECISION).outputs(&outputs), Ty::Bool).unwrap();
    let e = ElementDef {
        visible: Some(visible),
        ..delement(Source::Image(0), [0, 0, 10, 10])
    };
    assert!(matches!(
        Skin::new_decision(
            skin_def(vec![e], WidgetDefs::default()),
            DecisionDefs::default()
        ),
        Err(LoadError::OutputRead)
    ));
}
