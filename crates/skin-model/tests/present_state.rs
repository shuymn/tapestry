mod lanes_support;
mod play_support;
mod present_support;
mod widget_support;

use bms_model::TimeUs;
use present_support::{Builder, Cb, load, read};
use skin_model::present::{
    Arith, Cmp, Conv, Domain, Insn, MAX_CALLBACK_OPS, MAX_SLOTS, OFF, OutTy, PresentError, SlotDef,
    Val,
};
use skin_model::{
    Ease, ElementDef, End, KeyDef, LoadError, MAX_KEY_US, MAX_SKIN_OPS, Place, Skin, Source,
    TimerRef, Track, Ty, WidgetDefs, timer,
};
use widget_support::{drawn, element, harness};

const COUNT: Domain = Domain {
    off: false,
    ints: Some((0, 1 << 53)),
};

fn counter(b: &mut Builder) {
    b.0.slots.push(SlotDef {
        init: Val::Int(0),
        domain: COUNT,
    });
    b.0.domains.push(COUNT);
}

fn counted(on: i64, cmp: Cmp, n: i64, other: Val) -> Cb {
    Cb::code(
        vec![
            Insn::LoadSlot { dst: 0, slot: 0 },
            Insn::Const { dst: 1, k: 0 },
            Insn::Arith {
                op: Arith::Add,
                dst: 1,
                a: 0,
                b: 1,
            },
            Insn::Const { dst: 2, k: 1 },
            Insn::Cmp {
                op: cmp,
                dst: 2,
                a: 0,
                b: 2,
            },
            Insn::Const { dst: 3, k: 2 },
            Insn::Test {
                cond: 2,
                when: true,
                to: 9,
            },
            Insn::Const { dst: 3, k: 3 },
            Insn::Jump { to: 9 },
            Insn::StoreSlot {
                slot: 0,
                src: 1,
                domain: 0,
            },
            Insn::Ret { src: 3 },
        ],
        vec![Val::Int(1), Val::Int(n), Val::Int(on), other],
        vec![],
        Conv::Timer,
    )
}

fn on_output(k: u16, track: Track) -> ElementDef {
    let mut e = element(Source::Image(0), [0, 0, 10, 10], Place::SCREEN);
    e.timer = TimerRef::Output(k);
    e.track = track;
    e
}

fn held() -> Track {
    key_track(&[0], End::Hold)
}

fn key_track(at: &[i64], end: End) -> Track {
    let mut props = [None; 9];
    props[2] = Some(10);
    props[3] = Some(10);
    let keys: Vec<KeyDef> = at
        .iter()
        .map(|&t| KeyDef {
            at: TimeUs(t),
            props,
        })
        .collect();
    Track::new(&keys, Ease::Linear, end).unwrap()
}

fn timed(b: Builder, ks: &[u16], track: impl Fn() -> Track) -> Result<Skin, LoadError> {
    let elements = ks.iter().map(|&k| on_output(k, track())).collect();
    load(Some(b.0), Vec::new(), elements, WidgetDefs::default())
}

fn program_timer(i: u16) -> u16 {
    timer::BUILTIN + i
}

fn count(h: &play_support::Harness) -> Val {
    h.play.bank().values()[0]
}

#[test]
fn a_timer_callback_is_charged_for_one_run_and_its_slot() {
    let mut b = Builder::default();
    counter(&mut b);
    let k = b.push(counted(0, Cmp::Lt, 0, OFF));
    let want = 11 + 1;
    let d = &b.0;
    let cb = d.callbacks[usize::from(k)];
    let span = &d.code[cb.start as usize..][..usize::from(cb.len)];
    assert_eq!(span.len(), 11);
    assert_eq!(
        skin_model::present::callback_cost(span, &d.reads, None),
        want
    );
    let skin = timed(b, &[k], held).unwrap();
    assert_eq!(skin.ops().total(), want);
}

#[test]
fn a_timer_runs_once() {
    let mut b = Builder::default();
    counter(&mut b);
    let k = b.push(counted(0, Cmp::Lt, 0, OFF));
    let mut h = harness(timed(b, &[k], held).unwrap());
    h.frame(1_000, &[]);
    assert_eq!(count(&h), Val::Int(1));
    assert_eq!(h.play.timer(program_timer(0)), None);
    assert!(drawn(&h).is_empty());
    h.frame(1_016, &[]);
    assert_eq!(count(&h), Val::Int(2));

    let mut b = Builder::default();
    counter(&mut b);
    let k = b.push(counted(0, Cmp::Eq, 0, OFF));
    let mut h = harness(timed(b, &[k], held).unwrap());
    h.state_us = 1_234_567;
    h.frame(1_000, &[]);
    assert_eq!(count(&h), Val::Int(1));
    assert_eq!(h.play.timer(program_timer(0)), Some(TimeUs(-234_567)));
    assert_eq!(drawn(&h).len(), 1);
    h.frame(1_016, &[]);
    assert_eq!(count(&h), Val::Int(2));
    assert_eq!(h.play.timer(program_timer(0)), None);

    let mut b = Builder::default();
    counter(&mut b);
    let k = b.push(counted(0, Cmp::Le, 0, Val::Int(0)));
    let j = b.share(k);
    let mut h = harness(timed(b, &[k, j], held).unwrap());
    h.state_us = 5_000;
    h.frame(1_000, &[]);
    assert_eq!(count(&h), Val::Int(2));
    for i in [0, 1] {
        assert_eq!(
            h.play.timer(program_timer(i)),
            Some(TimeUs(1_000_000 - 5_000))
        );
    }
    assert_eq!(drawn(&h).len(), 2);
}

#[test]
fn a_failing_timer_runs_once_and_is_off() {
    let fails = [
        Insn::Arith {
            op: Arith::Add,
            dst: 3,
            a: 4,
            b: 1,
        },
        Insn::Read { dst: 3, read: 0 },
    ];
    for fail in fails {
        let mut b = Builder::default();
        counter(&mut b);
        let k = b.push(Cb::code(
            vec![
                Insn::LoadSlot { dst: 0, slot: 0 },
                Insn::Const { dst: 1, k: 0 },
                Insn::Arith {
                    op: Arith::Add,
                    dst: 1,
                    a: 0,
                    b: 1,
                },
                Insn::StoreSlot {
                    slot: 0,
                    src: 1,
                    domain: 0,
                },
                Insn::Const { dst: 2, k: 1 },
                Insn::Cmp {
                    op: Cmp::Eq,
                    dst: 2,
                    a: 0,
                    b: 2,
                },
                Insn::Test {
                    cond: 2,
                    when: true,
                    to: 8,
                },
                fail,
                Insn::Const { dst: 3, k: 1 },
                Insn::Ret { src: 3 },
            ],
            vec![Val::Int(1), Val::Int(0)],
            vec![read("combo", Ty::Int, Some("combo > 100"))],
            Conv::Timer,
        ));
        let after = b.push(Cb::ret(Val::Int(0), Conv::Timer).after(k));
        let other = b.push(Cb::ret(Val::Int(7), Conv::Int));
        let mut h = harness(timed(b, &[k, after], held).unwrap());
        h.state_us = 5_000;
        h.frame(1_000, &[]);
        assert_eq!(count(&h), Val::Int(1), "{fail:?}");
        assert_eq!(h.play.timer(program_timer(0)), Some(TimeUs(995_000)));
        assert_eq!(h.play.timer(program_timer(1)), Some(TimeUs(995_000)));
        for t in [1_016, 1_032] {
            h.frame(t, &[]);
            assert_eq!(h.play.timer(program_timer(0)), None, "{fail:?}");
            assert_eq!(h.play.timer(program_timer(1)), None, "{fail:?}");
            assert!(drawn(&h).is_empty(), "{fail:?}");
            let f = h.play.state().fields;
            let at = present_support::slot(usize::from(other));
            assert_eq!([f[at], f[at + 1]], [7, 1], "{fail:?}");
        }
        assert_eq!(count(&h), Val::Int(3), "{fail:?}");
    }
}

#[test]
fn the_elapsed_time_is_one_subtraction() {
    for (state_us, start, installed) in [
        (2_000, Val::Int(1_999), 1_000_000 - 1),
        (2_001, Val::Int(2_000), 1_000_000 - 1),
        (1_999, Val::Int(1_001), 1_000_000 - 998),
        (
            2_000,
            Val::Float(-9_223_372_036_854_774_784.0),
            1_000_000 - MAX_KEY_US,
        ),
    ] {
        let mut b = Builder::default();
        let k = b.push(Cb::ret(start, Conv::Timer));
        let mut h = harness(timed(b, &[k], held).unwrap());
        h.state_us = state_us;
        h.frame(1_000, &[]);
        assert_eq!(
            h.play.timer(program_timer(0)),
            Some(TimeUs(installed)),
            "{start:?}"
        );
    }
}

#[test]
fn a_start_after_the_clock_is_not_drawn() {
    for (start, shown) in [
        (3_000, false),
        (2_500, false),
        (2_001, false),
        (2_000, true),
        (1_999, true),
    ] {
        let mut b = Builder::default();
        let k = b.push(Cb::ret(Val::Int(start), Conv::Timer));
        let mut h = harness(timed(b, &[k], held).unwrap());
        h.state_us = 2_000;
        h.frame(1_000, &[]);
        assert_eq!(!drawn(&h).is_empty(), shown, "{start}");
    }
}

#[test]
fn a_program_timers_track_ignores_the_cap() {
    let max = MAX_KEY_US;
    let one = |end: End, last: i64| {
        let mut b = Builder::default();
        let k = b.push(Cb::ret(Val::Int(0), Conv::Timer));
        timed(b, &[k], || key_track(&[0, last], end))
    };
    assert!(matches!(
        one(End::Hide, max),
        Err(LoadError::ProgramTimerTrack { element: 0 })
    ));
    assert!(matches!(
        one(End::Loop { from: TimeUs(0) }, max),
        Err(LoadError::ProgramTimerTrack { element: 0 })
    ));
    assert!(one(End::Hold, max).is_ok());
    let mut h = harness(one(End::Hide, max - 1_000).unwrap());
    h.state_us = max + 5_000;
    h.frame(1_000, &[]);
    assert!(drawn(&h).is_empty());
    h.state_us = max - 1_000;
    h.frame(1_016, &[]);
    assert_eq!(drawn(&h).len(), 1);
}

#[test]
fn a_choice_entrys_track_on_a_program_timer_ignores_the_cap() {
    use skin_model::{ImageChoiceDef, ImageChoicePart, ImageSpan, PastTable};
    let max = MAX_KEY_US;
    let with_entry = |track: Track| {
        let mut b = Builder::default();
        let k = b.push(Cb::ret(Val::Int(0), Conv::Timer));
        let mut e = on_output(k, held());
        e.source = Source::ImageChoice(0);
        let entry = ImageChoicePart {
            span: ImageSpan {
                image: 0,
                first: 0,
                frames: 1,
            },
            cycle: None,
            track: Some(track),
            native: None,
        };
        let widgets = WidgetDefs {
            image_choices: vec![ImageChoiceDef {
                value: widget_support::int("0"),
                past_table: PastTable::Hide,
                choices: vec![Some(entry)],
            }],
            ..WidgetDefs::default()
        };
        load(Some(b.0), Vec::new(), vec![e], widgets)
    };
    for end in [End::Loop { from: TimeUs(0) }, End::Hide] {
        assert!(
            matches!(
                with_entry(key_track(&[0, max], end)),
                Err(LoadError::ProgramTimerTrack { element: 0 })
            ),
            "{end:?}"
        );
    }
    assert!(with_entry(key_track(&[0, max], End::Hold)).is_ok());
    assert!(with_entry(key_track(&[0, max - 1_000], End::Hide)).is_ok());
}

#[test]
fn a_cover_gate_on_a_program_timer_ignores_the_cap() {
    use skin_model::{CoverImage, CoverMotion, CoverPaintDef, CoverTrim};
    let max = MAX_KEY_US;
    let with_gate = |gate: Track| {
        let mut b = Builder::default();
        let k = b.push(Cb::ret(Val::Int(0), Conv::Timer));
        let mut e = on_output(k, held());
        e.source = Source::CoverPaint(0);
        let widgets = WidgetDefs {
            cover_paints: vec![CoverPaintDef {
                image: CoverImage::Image(0),
                slider: None,
                motion: CoverMotion::None,
                trim: CoverTrim::Fixed(960),
                gate_track: Some(gate),
            }],
            ..WidgetDefs::default()
        };
        load(Some(b.0), Vec::new(), vec![e], widgets)
    };
    for end in [End::Loop { from: TimeUs(0) }, End::Hide] {
        let r = with_gate(key_track(&[0, max], end));
        assert!(
            matches!(r, Err(LoadError::ProgramTimerTrack { element: 0 })),
            "{end:?}: {:?}",
            r.map(|_| ())
        );
    }
    let r = with_gate(key_track(&[0, max], End::Hold));
    assert!(r.is_ok(), "{:?}", r.map(|_| ()));
}

#[test]
fn a_timer_after_a_false_draw_does_not_run() {
    for (combo, on) in [(0, false), (5, true)] {
        let mut b = Builder::default();
        counter(&mut b);
        let d = b.push(Cb::code(
            vec![Insn::Read { dst: 0, read: 0 }, Insn::Ret { src: 0 }],
            vec![],
            vec![read("combo > 3", Ty::Bool, None)],
            Conv::Truthy,
        ));
        let k = b.push(counted(0, Cmp::Le, 0, Val::Int(0)).after(d));
        let mut h = harness(timed(b, &[k], held).unwrap());
        h.tally.combo = combo;
        h.frame(1_000, &[]);
        assert_eq!(count(&h) == Val::Int(1), on, "{combo}");
        assert_eq!(h.play.timer(program_timer(0)).is_some(), on, "{combo}");
    }
}

fn refused(r: Result<Skin, LoadError>) -> PresentError {
    match r {
        Err(LoadError::Present(e)) => e,
        other => panic!("{:?}", other.map(|_| ())),
    }
}

#[test]
fn the_verifier_refuses_slots_and_timers() {
    let plain = |b: Builder| load(Some(b.0), Vec::new(), Vec::new(), WidgetDefs::default());
    let n = MAX_SKIN_OPS / MAX_CALLBACK_OPS;
    let long = |touch: bool, conv: Conv| {
        let mut code = vec![Insn::Const { dst: 0, k: 0 }; MAX_CALLBACK_OPS - 1];
        if touch {
            code[0] = Insn::LoadSlot { dst: 0, slot: 0 };
        }
        code.push(Insn::Ret { src: 0 });
        let mut b = Builder::default();
        counter(&mut b);
        let k = b.push(Cb::code(code, vec![Val::Int(0)], vec![], conv));
        for _ in 1..n {
            b.share(k);
        }
        b
    };
    assert!(plain(long(false, Conv::Int)).is_ok());
    assert_eq!(refused(plain(long(true, Conv::Int))), PresentError::Cost);
    assert!(plain(long(false, Conv::Timer)).is_ok());

    let mut b = Builder::default();
    b.push(Cb::ret(Val::Int(0), Conv::Timer));
    for _ in 0..=MAX_SLOTS {
        counter(&mut b);
    }
    assert_eq!(
        refused(plain(b)),
        PresentError::TooManySlots { n: MAX_SLOTS + 1 }
    );
    let mut b = Builder::default();
    b.push(Cb::ret(Val::Int(0), Conv::Timer));
    b.0.slots.push(SlotDef {
        init: OFF,
        domain: COUNT,
    });
    assert_eq!(refused(plain(b)), PresentError::Slot { slot: 0 });
    let mut b = Builder::default();
    counter(&mut b);
    b.0.domains[0] = Domain {
        off: true,
        ints: None,
    };
    b.push(counted(0, Cmp::Lt, 0, OFF));
    assert_eq!(
        refused(plain(b)),
        PresentError::Store { callback: 0, pc: 9 }
    );
    let mut b = Builder::default();
    b.push(counted(0, Cmp::Lt, 0, OFF));
    assert_eq!(
        refused(plain(b)),
        PresentError::Operand { callback: 0, pc: 0 }
    );

    for conv in [Conv::Int, Conv::Truthy] {
        let mut b = Builder::default();
        let k = b.push(Cb::ret(Val::Int(0), conv));
        assert!(matches!(
            timed(b, &[k], held),
            Err(LoadError::UnknownTimer { element: 0 })
        ));
    }
    let mut b = Builder::default();
    b.push(Cb::ret(Val::Int(0), Conv::Timer));
    assert!(matches!(
        timed(b, &[1], held),
        Err(LoadError::UnknownTimer { element: 0 })
    ));
    let sig = [OutTy::Timer];
    for name in ["lua.0", "lua.0.ok"] {
        let scope = skin_model::Scope::new(&skin_model::PLAY).outputs(&sig);
        assert!(
            skin_model::compile(name, &scope, Ty::Bool).is_err(),
            "{name}"
        );
    }
}

#[test]
fn a_decision_skin_has_no_program_timer() {
    let def = skin_model::SkinDef {
        elements: vec![on_output(0, held())],
        ..play_support::def(Vec::new(), widget_support::sheet(), Vec::new())
    };
    assert!(matches!(
        Skin::new_decision(def, skin_model::DecisionDefs::default()),
        Err(LoadError::UnknownTimer { element: 0 })
    ));
}

#[test]
fn slots_are_fresh_at_each_prepare() {
    let mut b = Builder::default();
    counter(&mut b);
    let k = b.push(counted(0, Cmp::Lt, 0, OFF));
    let skin = timed(b, &[k], held).unwrap();
    let mut h = harness(skin);
    h.frame(1_000, &[]);
    h.frame(1_016, &[]);
    assert_eq!(count(&h), Val::Int(2));
    let fresh = h
        .skin
        .prepare(&widget_support::chart(), &play_support::full(0))
        .unwrap();
    assert_eq!(fresh.bank().values(), [Val::Int(0)]);
}
