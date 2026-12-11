use std::collections::VecDeque;

use eval::ControlId;
use std::time::Duration;

use game::adjustment::Role as Adjust;
use game::{
    AdjustBinding, AdjustKeyError, Bound, DeviceSettings, KeyConfig, KeyConfigEnd, KeyConfigFlow,
    KeyConfigs, KeyError, KeyScreen, LaneKey, Press, ROLES, Refusal, Role, capture_keys,
    capture_keys_within,
};
use input::hid::{HidProduct, axis_cap};
use input::{Capture, DeviceId, DeviceKind, Packet};

#[derive(Clone, Copy)]
enum Step {
    Offer(DeviceKind, u32, bool, bool),
    Turn,
    TurnBack,
    TurnBackThenPause(Duration),
    Pause(Duration),
    Report(i32),
    Close,
}

use Step::{Close, Offer, Pause, Report, Turn, TurnBack, TurnBackThenPause};

const AXIS: u32 = 0x1_0030;

const KB: DeviceKind = DeviceKind::Keyboard;
const PAD: DeviceKind = DeviceKind::Controller;

const MODEL_A: HidProduct = HidProduct {
    vendor_id: 0x1A2B,
    product_id: 0x3C4D,
    interface: Some(2),
};
const MODEL_B: HidProduct = HidProduct {
    vendor_id: 0x5E6F,
    product_id: 0x7081,
    interface: None,
};
const MODEL_C: HidProduct = HidProduct {
    vendor_id: 0x92A3,
    product_id: 0xB4C5,
    interface: Some(5),
};

fn key(control: u32) -> Step {
    Offer(KB, control, true, false)
}

fn button(control: u32) -> Step {
    Offer(PAD, control, true, false)
}

struct Scripted {
    capture: Capture,
    steps: VecDeque<Step>,
    closed: bool,
    shown: Vec<(Option<Role>, Option<Refusal>)>,
    last: Option<i32>,
    learnt: Option<game::LearntRange>,
    asked: usize,
    revolution: Option<u32>,
    armings: Vec<u64>,
    reversing: usize,
}

impl Scripted {
    fn new(capture: &Capture, steps: &[Step]) -> Self {
        Self {
            capture: capture.clone(),
            steps: steps.iter().copied().collect(),
            closed: false,
            shown: Vec::new(),
            last: None,
            learnt: None,
            asked: 0,
            revolution: None,
            armings: Vec::new(),
            reversing: 0,
        }
    }
}

impl KeyScreen for Scripted {
    fn show(&mut self, flow: &KeyConfigFlow) {
        self.shown.push((flow.role(), flow.refused()));
        self.learnt = flow.learnt();
        if flow.turning() {
            self.asked += 1;
            self.revolution = self.capture.revolution(ControlId(AXIS));
            self.armings.push(self.capture.armings());
        }
        if flow.reversing() {
            self.reversing += 1;
        }
    }

    fn wait(&mut self) {
        match self.steps.pop_front() {
            Some(Offer(kind, control, pressed, recording)) => {
                let packet = Packet {
                    device: DeviceId(3),
                    control: ControlId(control),
                    value: i32::from(pressed),
                    background: false,
                };
                match kind {
                    KB => self.capture.offer(&packet, kind, recording),
                    PAD => self
                        .capture
                        .offer_controller(&packet, Some(MODEL_A), recording),
                }
            }
            Some(Pause(pause)) => std::thread::sleep(pause),
            Some(TurnBackThenPause(pause)) => {
                let packet = Packet {
                    device: DeviceId(3),
                    control: ControlId(AXIS),
                    value: -1,
                    background: false,
                };
                self.capture.offer_controller(&packet, Some(MODEL_A), false);
                std::thread::sleep(pause);
            }
            Some(step @ (Turn | TurnBack)) => {
                let packet = Packet {
                    device: DeviceId(3),
                    control: ControlId(AXIS),
                    value: if matches!(step, TurnBack) { -1 } else { 1 },
                    background: false,
                };
                self.capture.offer_controller(&packet, Some(MODEL_A), false);
            }
            Some(Report(value)) => {
                let cap = axis_cap(ControlId(AXIS), true, -127, 127, 8).unwrap();
                if self.capture.watched() == Some(cap.control) {
                    self.capture.observe(&cap, self.last, value);
                }
                self.last = Some(value);
            }
            Some(Close) => self.closed = true,
            None => panic!("the script ran out"),
        }
    }

    fn closed(&self) -> bool {
        self.closed
    }
}

fn current() -> KeyConfigs {
    let d = DeviceSettings::default();
    KeyConfigs {
        keyboard: d.keyboard,
        controller: KeyConfig {
            lanes: vec![LaneKey {
                control: 21,
                lane: 0,
            }],
            retry: None,
            quit: None,
            ..KeyConfig::default()
        },
        controller_device: Some(MODEL_C),
    }
}

fn run(steps: &[Step]) -> (KeyConfigEnd, Scripted) {
    let capture = Capture::new();
    let mut screen = Scripted::new(&capture, steps);
    let end = capture_keys(&capture, &mut screen, current(), None);
    if let KeyConfigEnd::Done(keys, ..) = &end {
        saves(keys);
    }
    (end, screen)
}

#[track_caller]
fn saves(keys: &KeyConfigs) {
    let device = DeviceSettings {
        keyboard: keys.keyboard.clone(),
        controller: keys.controller.clone(),
        controller_device: keys.controller_device.map(Into::into),
        ..DeviceSettings::default()
    };
    assert_eq!(device.validate(), Ok(()), "{keys:?}");
}

#[test]
fn key_config_capture_binds_next_press() {
    let steps = [
        Offer(KB, 0x10, false, false),
        Offer(KB, 0x11, true, true),
        button(30),
        button(30),
        button(29),
        button(30),
        key(0x1e),
        key(0x3b),
        key(0x42),
        key(0x1f),
        key(0x20),
        key(0x21),
        key(0x22),
        key(0x23),
        button(31),
        button(32),
        key(0x20),
        key(0x1c),
        key(0x1c),
        key(0x39),
        key(0x58),
        key(0x58),
        key(0x58),
        key(0x58),
        button(29),
    ];
    let (end, screen) = run(&steps);
    let d = DeviceSettings::default().keyboard;
    let lane = |control, lane| LaneKey { control, lane };
    assert_eq!(
        end,
        KeyConfigEnd::Done(
            KeyConfigs {
                keyboard: KeyConfig {
                    lanes: vec![
                        lane(0x1e, 1),
                        lane(0x1f, 2),
                        lane(0x20, 3),
                        lane(0x21, 4),
                        lane(0x22, 5),
                        lane(0x23, 6),
                    ],
                    retry: Some(0x1c),
                    quit: Some(0x39),
                    start: d.start,
                    select: d.select,
                    aux_negative: d.aux_negative,
                    aux_positive: d.aux_positive,
                    ..KeyConfig::default()
                },
                controller: KeyConfig {
                    lanes: vec![lane(30, 0), lane(29, 0), lane(31, 7)],
                    retry: None,
                    quit: None,
                    scratch_positive: Some(29),
                    scratch_negative: Some(30),
                    ..KeyConfig::default()
                },
                controller_device: Some(MODEL_A),
            },
            None,
            None,
            None
        )
    );
    let overlap = |control, first, second| {
        Some(Refusal::Key(KeyError::Overlap {
            control,
            first,
            second,
        }))
    };
    let reserved = |control, reserved_for| {
        Some(Refusal::Key(KeyError::Reserved {
            control,
            reserved_for,
        }))
    };
    let l = Role::Lane;
    assert_eq!(
        screen.shown,
        [
            (Some(l(0)), None),
            (Some(l(0)), None),
            (Some(l(0)), None),
            (Some(l(0)), None),
            (Some(l(0)), overlap(30, l(0), l(0))),
            (Some(l(1)), None),
            (Some(l(1)), overlap(30, l(0), l(1))),
            (Some(l(2)), None),
            (Some(l(2)), reserved(0x3b, "hi-speed")),
            (Some(l(2)), reserved(0x42, "input offset")),
            (Some(l(3)), None),
            (Some(l(4)), None),
            (Some(l(5)), None),
            (Some(l(6)), None),
            (Some(l(7)), None),
            (Some(Role::Retry), None),
            (
                Some(Role::Retry),
                Some(Refusal::Key(KeyError::NotAKeyboardKey(Role::Retry)))
            ),
            (Some(Role::Retry), overlap(0x20, l(3), Role::Retry)),
            (Some(Role::Quit), None),
            (Some(Role::Quit), overlap(0x1c, Role::Retry, Role::Quit)),
            (Some(Role::Start), None),
            (Some(Role::Select), None),
            (Some(Role::AuxNegative), None),
            (Some(Role::AuxPositive), None),
            (Some(Role::ScratchPositive), None),
        ]
    );
}

#[test]
fn escape_and_closing_end_without_a_key_config() {
    let (end, screen) = run(&[key(0x2c), key(0x01)]);
    assert_eq!(end, KeyConfigEnd::Cancelled);
    assert_eq!(screen.shown.len(), 2);
    let (end, _) = run(&[button(1), Close]);
    assert_eq!(end, KeyConfigEnd::Closed);
}

#[test]
fn keep_keeps_the_current_bindings() {
    let mut flow = KeyConfigFlow::new(current());
    let kb = |control| Bound { kind: KB, control };
    let keep = kb(game::KEEP_KEY);
    assert_eq!(
        flow.press(keep),
        Press::Bound(
            Role::Lane(0),
            vec![
                kb(0x2a),
                Bound {
                    kind: PAD,
                    control: 21
                }
            ]
        )
    );
    for (lane, control) in (1..=7).zip([0x2c, 0x1f, 0x2d, 0x20, 0x2e, 0x21, 0x2f]) {
        assert_eq!(
            flow.press(keep),
            Press::Bound(Role::Lane(lane), vec![kb(control)])
        );
    }
    assert_eq!(flow.press(keep), Press::Bound(Role::Retry, vec![kb(0x0e)]));
    assert_eq!(flow.press(keep), Press::Bound(Role::Quit, vec![kb(0x01)]));
    for (role, control) in [
        (Role::Start, 0x12),
        (Role::Select, 0x11),
        (Role::AuxNegative, 0xE048),
    ] {
        assert_eq!(flow.press(keep), Press::Bound(role, vec![kb(control)]));
    }
    let Press::Done(keys) = flow.press(keep) else {
        panic!("not done");
    };
    saves(&keys);
    assert_eq!(keys.keyboard, DeviceSettings::default().keyboard);
    assert_eq!(
        keys.controller,
        KeyConfig {
            scratch_positive: Some(21),
            ..current().controller
        }
    );
    assert_eq!(keys.controller_device, Some(MODEL_C));
    assert_eq!(flow.press(kb(0x30)), Press::Done(keys));

    let mut flow = KeyConfigFlow::new(KeyConfigs {
        keyboard: KeyConfig {
            lanes: Vec::new(),
            retry: None,
            quit: None,
            ..KeyConfig::default()
        },
        controller: current().controller,
        controller_device: current().controller_device,
    });
    assert_eq!(
        flow.press(keep),
        Press::Bound(
            Role::Lane(0),
            vec![Bound {
                kind: PAD,
                control: 21
            }]
        )
    );
    assert_eq!(
        flow.press(keep),
        Press::Refused(Refusal::NothingToKeep(Role::Lane(1)))
    );
    for control in 0x10..0x17 {
        assert!(matches!(flow.press(kb(control)), Press::Bound(..)));
    }
    assert_eq!(flow.press(keep), Press::Bound(Role::Retry, Vec::new()));

    let mut edited = current();
    edited.controller.retry = Some(8);
    edited.controller.quit = Some(9);
    let mut flow = KeyConfigFlow::new(edited);
    for _ in 0..8 {
        assert!(matches!(flow.press(keep), Press::Bound(..)));
    }
    assert_eq!(flow.press(keep), Press::Bound(Role::Retry, vec![kb(0x0e)]));
    let keys = keep_until_done(&mut flow);
    saves(&keys);
    assert_eq!((keys.controller.retry, keys.controller.quit), (None, None));
    assert_eq!(keys.keyboard.quit, Some(0x01));
}

#[test]
fn controller_bindings_belong_to_one_controller() {
    let pad = |control| Bound { kind: PAD, control };
    let kb = |control| Bound { kind: KB, control };
    let keep = kb(game::KEEP_KEY);
    let mut flow = KeyConfigFlow::new(current());
    assert!(matches!(
        flow.press_from(pad(5), Some(MODEL_A)),
        Press::Bound(..)
    ));
    assert_eq!(
        flow.press_from(pad(6), Some(MODEL_B)),
        Press::Refused(Refusal::OtherController)
    );
    assert_eq!(
        flow.press_from(pad(6), None),
        Press::Refused(Refusal::UnknownController)
    );
    assert!(matches!(flow.press(keep), Press::Bound(..)));
    assert!(matches!(flow.press(keep), Press::Bound(..)));
    assert_eq!(flow.refused(), None);
    for control in [0x1f, 0x2d, 0x20, 0x2e, 0x21] {
        assert!(matches!(flow.press(kb(control)), Press::Bound(..)));
    }
    assert!(matches!(
        flow.press_from(pad(7), Some(MODEL_A)),
        Press::Bound(..)
    ));
    assert!(matches!(flow.press(keep), Press::Bound(..)));
    let keys = keep_until_done(&mut flow);
    saves(&keys);
    assert_eq!(keys.controller_device, Some(MODEL_A));
    assert_eq!(keys.controller.lanes.len(), 2);

    let mut flow = KeyConfigFlow::new(KeyConfigs {
        keyboard: current().keyboard,
        controller: KeyConfig {
            lanes: vec![LaneKey {
                control: 22,
                lane: 1,
            }],
            retry: None,
            quit: None,
            ..KeyConfig::default()
        },
        controller_device: Some(MODEL_C),
    });
    assert!(matches!(
        flow.press_from(pad(5), Some(MODEL_A)),
        Press::Bound(..)
    ));
    assert_eq!(flow.press(keep), Press::Bound(Role::Lane(0), Vec::new()));
    assert_eq!(flow.press(keep), Press::Refused(Refusal::OtherController));

    let mut flow = KeyConfigFlow::new(current());
    for control in 0x10..=0x19 {
        assert!(matches!(flow.press(kb(control)), Press::Bound(..)));
    }
    assert!(matches!(flow.press(keep), Press::Bound(..)));
    for control in [0x1e, 0x1f, 0x20, 0x22] {
        assert!(matches!(flow.press(kb(control)), Press::Bound(..)));
    }
    assert_eq!(flow.choosing(), Some(KB));
    let Press::Done(keys) = flow.press(kb(0x11)) else {
        panic!("not done");
    };
    saves(&keys);
    assert_eq!(
        (
            keys.keyboard.scratch_positive,
            keys.keyboard.scratch_negative
        ),
        (Some(0x11), Some(0x10))
    );
    assert!(keys.controller.lanes.is_empty());
    assert_eq!(keys.controller_device, None);
}

#[test]
fn controller_bindings_without_a_controller_are_not_kept() {
    let unnamed = KeyConfigs {
        controller_device: None,
        ..current()
    };
    let kb = |control| Bound { kind: KB, control };
    let keep = kb(game::KEEP_KEY);
    let mut flow = KeyConfigFlow::new(unnamed);
    assert_eq!(flow.press(keep), Press::Refused(Refusal::UnknownController));
    assert!(matches!(
        flow.press_from(
            Bound {
                kind: PAD,
                control: 21
            },
            Some(MODEL_B)
        ),
        Press::Bound(..)
    ));
    for _ in 0..20 {
        if let Press::Done(keys) = flow.press(keep) {
            saves(&keys);
            assert_eq!(keys.controller_device, Some(MODEL_B));
            return;
        }
    }
    panic!("not done");
}

fn keep_the_rest() -> Vec<Step> {
    vec![key(0x58); 14]
}

#[track_caller]
fn keep_until_done(flow: &mut KeyConfigFlow) -> KeyConfigs {
    let keep = Bound {
        kind: KB,
        control: game::KEEP_KEY,
    };
    for _ in 0..20 {
        match flow.press(keep) {
            Press::Done(keys) => return keys,
            Press::Bound(..) => {}
            other => panic!("{other:?} at {:?}", flow.role()),
        }
    }
    panic!("not done");
}

fn run_within(steps: &[Step], limit: Duration) -> (KeyConfigEnd, Scripted) {
    run_settled(steps, limit, Duration::ZERO)
}

fn run_settled(steps: &[Step], limit: Duration, settle: Duration) -> (KeyConfigEnd, Scripted) {
    run_from(steps, current(), None, limit, settle)
}

fn run_from(
    steps: &[Step],
    current: KeyConfigs,
    wrap: Option<u32>,
    limit: Duration,
    settle: Duration,
) -> (KeyConfigEnd, Scripted) {
    let capture = Capture::new();
    let mut screen = Scripted::new(&capture, steps);
    let end = capture_keys_within(&capture, &mut screen, current, wrap, limit, settle);
    if let KeyConfigEnd::Done(keys, ..) = &end {
        saves(keys);
    }
    (end, screen)
}

const HOUR: Duration = Duration::from_secs(3_600);

#[test]
fn an_axis_covers_both_directions_and_learns_its_range() {
    let mut steps = vec![Report(100), Turn];
    steps.extend([110, 127, -128, -120, -60, 0, 60].map(Report));
    steps.extend([-90, -127, -128, 127, 110].map(Report));
    steps.push(TurnBack);
    steps.extend(keep_the_rest());
    let (end, screen) = run_within(&steps, HOUR);
    let KeyConfigEnd::Done(keys, widened, menu_reversed, None) = end else {
        panic!("{end:?}");
    };
    assert_eq!(menu_reversed, Some(true));
    assert_eq!(
        keys.controller.lanes,
        [LaneKey {
            control: AXIS,
            lane: 0
        }]
    );
    assert_eq!(widened, Some(256));
    assert_eq!(
        screen.learnt,
        Some(game::LearntRange {
            declared: (-127, 127),
            observed: (-128, 127),
            wrap: 256,
            widened: true,
        })
    );
}

#[test]
fn a_genuine_255_position_axis_keeps_its_range() {
    let mut steps = vec![Report(0), Turn];
    steps.extend([100, 127, -127, -100, -127, 127].map(Report));
    steps.push(Turn);
    steps.extend(keep_the_rest());
    let (end, screen) = run_within(&steps, HOUR);
    assert!(
        matches!(end, KeyConfigEnd::Done(_, None, Some(false), None)),
        "{end:?}"
    );
    assert_eq!(
        screen.learnt.map(|l| (l.wrap, l.widened)),
        Some((255, false))
    );
}

#[test]
fn learning_ends_on_f12_or_at_its_time_limit() {
    let mut steps = vec![Report(0), Turn, Report(-128), key(0x58), key(0x58)];
    steps.extend(keep_the_rest());
    let (end, screen) = run_within(&steps, HOUR);
    assert!(
        matches!(end, KeyConfigEnd::Done(_, Some(256), None, None)),
        "{end:?}"
    );
    assert_eq!(screen.learnt.map(|l| l.observed), Some((-128, -128)));
    let mut steps = vec![Report(0), Turn, Close];
    steps.extend(keep_the_rest());
    let (end, _) = run_within(&steps[..3], Duration::ZERO);
    assert_eq!(end, KeyConfigEnd::Closed);
    let mut steps = vec![Report(0), Turn, Report(5), key(0x58)];
    steps.extend(keep_the_rest());
    let (end, screen) = run_within(&steps, Duration::ZERO);
    assert!(
        matches!(end, KeyConfigEnd::Done(_, None, None, None)),
        "{end:?}"
    );
    assert_eq!(
        screen.learnt.map(|l| (l.observed, l.wrap)),
        Some(((5, 5), 255))
    );
    let (end, _) = run_within(&[Report(0), Turn, key(0x01)], HOUR);
    assert_eq!(end, KeyConfigEnd::Cancelled);
}

#[test]
fn the_scratch_axis_is_turned_for_the_menu_direction() {
    let learnt = || vec![Report(0), Turn, Report(5)];
    let answered = |answer: &[Step]| {
        let mut steps = learnt();
        steps.extend_from_slice(answer);
        steps.extend(keep_the_rest());
        let (end, screen) = run_within(&steps, Duration::ZERO);
        let KeyConfigEnd::Done(keys, _, menu_reversed, None) = end else {
            panic!("{end:?}");
        };
        assert_eq!(
            keys.controller.lanes,
            [LaneKey {
                control: AXIS,
                lane: 0
            }]
        );
        assert!(screen.asked >= 1);
        menu_reversed
    };
    assert_eq!(answered(&[Turn]), Some(false));
    assert_eq!(answered(&[TurnBack]), Some(true));
    assert_eq!(answered(&[key(0x58)]), None);
    assert_eq!(
        answered(&[button(5), key(0x2c), Report(9), TurnBack]),
        Some(true)
    );
    for (last, want) in [
        (key(0x01), KeyConfigEnd::Cancelled),
        (Close, KeyConfigEnd::Closed),
    ] {
        let mut steps = learnt();
        steps.push(last);
        let (end, _) = run_within(&steps, Duration::ZERO);
        assert_eq!(end, want);
    }
    let mut steps = learnt();
    steps.extend([TurnBack, key(0x58)]);
    steps.extend(keep_the_rest());
    let (end, _) = run_settled(&steps, Duration::ZERO, HOUR);
    assert!(
        matches!(end, KeyConfigEnd::Done(_, None, None, None)),
        "{end:?}"
    );
}

#[test]
fn keeping_the_scratch_axis_asks_about_that_axis() {
    let mut keyboard = DeviceSettings::default().keyboard;
    keyboard.lanes.retain(|k| k.lane != 0);
    let kept = KeyConfigs {
        keyboard,
        controller: KeyConfig {
            lanes: vec![LaneKey {
                control: AXIS,
                lane: 0,
            }],
            retry: None,
            quit: None,
            ..KeyConfig::default()
        },
        controller_device: Some(MODEL_A),
    };
    let mut steps = vec![key(0x58), Report(0), TurnBack];
    steps.extend(keep_the_rest());
    let (end, screen) = run_from(&steps, kept, None, Duration::ZERO, Duration::ZERO);
    let KeyConfigEnd::Done(keys, _, menu_reversed, None) = end else {
        panic!("{end:?}");
    };
    assert_eq!(menu_reversed, Some(true));
    assert_eq!(keys.controller.lanes.len(), 1);
    assert_eq!(screen.learnt.map(|l| l.observed), Some((0, 0)));
}

#[test]
fn the_menu_direction_is_counted_in_the_resolved_revolution() {
    let mut steps = vec![Report(0), Turn, Report(-128), key(0x58), Turn];
    steps.extend(keep_the_rest());
    let (end, screen) = run_from(&steps, current(), Some(300), HOUR, Duration::ZERO);
    assert!(
        matches!(end, KeyConfigEnd::Done(_, Some(256), Some(false), None)),
        "{end:?}"
    );
    assert_eq!(screen.revolution, Some(256));
    let mut steps = vec![Report(0), Turn, Report(5), Turn];
    steps.extend(keep_the_rest());
    let (end, screen) = run_from(&steps, current(), Some(300), Duration::ZERO, Duration::ZERO);
    assert!(
        matches!(end, KeyConfigEnd::Done(_, None, Some(false), None)),
        "{end:?}"
    );
    assert_eq!(screen.revolution, Some(300));
    assert_eq!(screen.capture.revolution(ControlId(AXIS)), None);
    let (_, screen) = run_from(&steps, current(), None, Duration::ZERO, Duration::ZERO);
    assert_eq!(screen.revolution, None);
}

#[test]
fn a_turn_across_the_settle_time_is_no_answer() {
    let settle = Duration::from_millis(50);
    let mut steps = vec![Report(0), Turn, Report(5)];
    steps.extend([TurnBackThenPause(settle * 2), Turn]);
    steps.extend(keep_the_rest());
    let (end, _) = run_settled(&steps, Duration::ZERO, settle);
    assert!(
        matches!(end, KeyConfigEnd::Done(_, None, Some(false), None)),
        "{end:?}"
    );
    let mut steps = vec![Report(0), Turn, Report(5)];
    steps.extend([Pause(settle * 2), Turn]);
    steps.extend(keep_the_rest());
    let (end, screen) = run_settled(&steps, Duration::ZERO, settle);
    assert!(
        matches!(end, KeyConfigEnd::Done(_, None, Some(false), None)),
        "{end:?}"
    );
    assert_eq!(
        screen
            .armings
            .windows(2)
            .map(|w| w[1] - w[0])
            .collect::<Vec<_>>(),
        [1],
        "armed once more, at the settle time"
    );
}

#[test]
fn a_button_or_key_scratch_is_asked_for_both_directions() {
    let mut steps = vec![button(40), button(41)];
    steps.extend(vec![key(0x58); 13]);
    steps.push(button(40));
    let (end, screen) = run(&steps);
    let KeyConfigEnd::Done(keys, None, None, None) = end else {
        panic!("{end:?}");
    };
    assert_eq!(screen.asked, 0);
    let lane = |control, lane| LaneKey { control, lane };
    assert_eq!(keys.controller.lanes, [lane(40, 0), lane(41, 0)]);
    let mut steps = vec![key(0x36), key(0x58)];
    steps.extend(vec![key(0x58); 13]);
    let (end, _) = run(&steps);
    let KeyConfigEnd::Done(keys, None, None, None) = end else {
        panic!("{end:?}");
    };
    assert_eq!(
        keys.keyboard.lanes.iter().filter(|k| k.lane == 0).count(),
        1
    );
    let mut flow = KeyConfigFlow::new(current());
    let b = Bound {
        kind: PAD,
        control: 40,
    };
    assert_eq!(
        flow.press_from(b, Some(MODEL_A)),
        Press::Bound(Role::Lane(0), vec![b])
    );
    assert!(flow.other_direction());
    assert!(matches!(
        flow.press_from(b, Some(MODEL_A)),
        Press::Refused(Refusal::Key(_))
    ));
    assert!(flow.other_direction());
}

#[test]
fn the_overlay_key_is_refused_for_either_scratch_direction() {
    let mut flow = KeyConfigFlow::new(current());
    let f9 = Bound {
        kind: KB,
        control: game::OVERLAY_KEY,
    };
    let refused = Press::Refused(Refusal::Key(KeyError::Reserved {
        control: game::OVERLAY_KEY,
        reserved_for: "the measurement overlay",
    }));
    assert_eq!(flow.press(f9), refused);
    let b = Bound {
        kind: PAD,
        control: 40,
    };
    assert!(matches!(
        flow.press_from(b, Some(MODEL_A)),
        Press::Bound(..)
    ));
    assert!(flow.other_direction());
    assert_eq!(flow.press(f9), refused);
    assert!(flow.other_direction());
}

const fn kb(control: u32) -> Bound {
    Bound { kind: KB, control }
}

const fn pad(control: u32) -> Bound {
    Bound { kind: PAD, control }
}

fn keep_to_start(flow: &mut KeyConfigFlow) {
    for _ in 0..10 {
        assert!(matches!(flow.press(kb(game::KEEP_KEY)), Press::Bound(..)));
    }
    assert_eq!(flow.role(), Some(Role::Start));
}

#[test]
fn key_config_prompts_start_select_and_the_auxiliary_keys() {
    assert_eq!(
        ROLES[10..],
        [
            Role::Start,
            Role::Select,
            Role::AuxNegative,
            Role::AuxPositive
        ]
    );
    let mut flow = KeyConfigFlow::new(current());
    keep_to_start(&mut flow);
    assert_eq!(
        flow.press(kb(0x13)),
        Press::Bound(Role::Start, vec![kb(0x13)])
    );
    assert_eq!(
        flow.press_from(pad(22), Some(MODEL_C)),
        Press::Bound(Role::Select, vec![pad(22)])
    );
    let refused = |e| Press::Refused(Refusal::Key(KeyError::Adjustment(e)));
    assert_eq!(
        flow.press_from(pad(AXIS), Some(MODEL_C)),
        refused(AdjustKeyError::Axis(Adjust::AuxNegative))
    );
    assert_eq!(
        flow.press(kb(0x3b)),
        refused(AdjustKeyError::Reserved {
            control: 0x3b,
            reserved_for: "hi-speed",
        })
    );
    assert_eq!(
        flow.press_from(pad(23), Some(MODEL_A)),
        Press::Refused(Refusal::OtherController)
    );
    assert_eq!(flow.role(), Some(Role::AuxNegative));
    assert_eq!(
        flow.press(kb(game::KEEP_KEY)),
        Press::Bound(Role::AuxNegative, vec![kb(0xE048)])
    );
    assert_eq!(
        flow.press(kb(0x13)),
        refused(AdjustKeyError::Overlap {
            control: 0x13,
            first: AdjustBinding::Adjustment(Adjust::Start),
            second: AdjustBinding::Adjustment(Adjust::AuxPositive),
        })
    );
    let Press::Done(keys) = flow.press(kb(0x14)) else {
        panic!("not done");
    };
    saves(&keys);
    let k = &keys.keyboard;
    assert_eq!(
        (k.start, k.select, k.aux_negative, k.aux_positive),
        (Some(0x13), None, Some(0xE048), Some(0x14))
    );
    assert_eq!((k.scratch_positive, k.scratch_negative), (Some(0x2a), None));
    let c = &keys.controller;
    assert_eq!((c.start, c.select), (None, Some(22)));
    assert_eq!((c.scratch_positive, c.scratch_negative), (Some(21), None));
    assert_eq!(keys.controller_device, Some(MODEL_C));
}

#[test]
fn a_start_on_a_lane_key_is_refused() {
    let mut flow = KeyConfigFlow::new(current());
    keep_to_start(&mut flow);
    let refused = |control, first| {
        Press::Refused(Refusal::Key(KeyError::Adjustment(
            AdjustKeyError::Overlap {
                control,
                first: AdjustBinding::Key(first),
                second: AdjustBinding::Adjustment(Adjust::Start),
            },
        )))
    };
    assert_eq!(flow.press(kb(0x2c)), refused(0x2c, Role::Lane(1)));
    assert_eq!(flow.press(kb(0x2a)), refused(0x2a, Role::Lane(0)));
    assert_eq!(flow.press(kb(0x0e)), refused(0x0e, Role::Retry));
    assert_eq!(
        flow.press_from(pad(21), Some(MODEL_C)),
        refused(21, Role::Lane(0))
    );
    assert_eq!(flow.role(), Some(Role::Start));
    assert!(flow.refused().is_some());
    assert_eq!(
        flow.press(kb(0x13)),
        Press::Bound(Role::Start, vec![kb(0x13)])
    );
    assert_eq!(flow.refused(), None);
}

#[test]
fn the_scratch_axis_direction_writes_adjust_reversed() {
    let answered = |answer: &[Step]| {
        let mut steps = vec![Report(0), Turn, Report(5), Turn];
        steps.extend(vec![key(0x58); 13]);
        steps.extend_from_slice(answer);
        let (end, screen) = run_within(&steps, Duration::ZERO);
        let KeyConfigEnd::Done(keys, _, Some(false), adjust_reversed) = end else {
            panic!("{end:?}");
        };
        assert_eq!(keys.controller.scratch_positive, None);
        assert!(screen.reversing >= 1);
        adjust_reversed
    };
    assert_eq!(answered(&[TurnBack]), Some(true));
    assert_eq!(answered(&[Turn]), Some(false));
    assert_eq!(answered(&[key(0x58)]), None);
    assert_eq!(answered(&[button(5), key(0x2c), TurnBack]), Some(true));
    let mut steps = vec![Report(0), Turn, Report(5), Turn];
    steps.extend(vec![key(0x58); 13]);
    steps.push(key(0x01));
    let (end, _) = run_within(&steps, Duration::ZERO);
    assert_eq!(end, KeyConfigEnd::Cancelled);

    let mut flow = KeyConfigFlow::new(current());
    assert!(matches!(
        flow.press_from(pad(AXIS), Some(MODEL_A)),
        Press::Bound(..)
    ));
    while !flow.reversing() {
        assert!(matches!(flow.press(kb(game::KEEP_KEY)), Press::Bound(..)));
    }
    assert_eq!(flow.role(), None);
    assert_eq!(flow.press(kb(0x30)), Press::Refused(Refusal::NotATurn));
    let Press::Done(keys) = flow.reverse(Some(true)) else {
        panic!("not done");
    };
    saves(&keys);
    assert_eq!(flow.adjust_reversed(), Some(true));
    assert!(!flow.reversing());
}

#[test]
fn two_scratch_buttons_take_positive_then_negative() {
    let mut flow = KeyConfigFlow::new(current());
    for b in [pad(40), pad(41)] {
        assert!(matches!(
            flow.press_from(b, Some(MODEL_A)),
            Press::Bound(..)
        ));
    }
    while flow.role() != Some(Role::ScratchPositive) {
        assert!(matches!(flow.press(kb(game::KEEP_KEY)), Press::Bound(..)));
    }
    assert_eq!(flow.choosing(), Some(PAD));
    let not_scratch = |control| {
        Press::Refused(Refusal::Key(KeyError::Adjustment(
            AdjustKeyError::NotScratch {
                control,
                role: Adjust::ScratchPositive,
            },
        )))
    };
    assert_eq!(flow.press_from(pad(3), Some(MODEL_A)), not_scratch(3));
    assert_eq!(flow.press(kb(0x2c)), not_scratch(0x2c));
    assert_eq!(
        flow.press(kb(game::KEEP_KEY)),
        Press::Refused(Refusal::NothingToKeep(Role::ScratchPositive))
    );
    let Press::Done(keys) = flow.press_from(pad(41), Some(MODEL_A)) else {
        panic!("not done");
    };
    saves(&keys);
    assert_eq!(
        (
            keys.controller.scratch_positive,
            keys.controller.scratch_negative
        ),
        (Some(41), Some(40))
    );
    assert_eq!(keys.keyboard.scratch_positive, None);

    let mut flow = KeyConfigFlow::new(keys.clone());
    let kept = keep_until_done(&mut flow);
    assert_eq!(kept.controller, keys.controller);
    let mut flow = KeyConfigFlow::new(current());
    for b in [kb(0x36), kb(0x2a)] {
        assert!(matches!(flow.press(b), Press::Bound(..)));
    }
    while flow.role() != Some(Role::ScratchPositive) {
        assert!(matches!(flow.press(kb(game::KEEP_KEY)), Press::Bound(..)));
    }
    assert_eq!(flow.choosing(), Some(KB));
    let Press::Done(keys) = flow.press(kb(0x2a)) else {
        panic!("not done");
    };
    saves(&keys);
    assert_eq!(
        (
            keys.keyboard.scratch_positive,
            keys.keyboard.scratch_negative
        ),
        (Some(0x2a), Some(0x36))
    );
}

#[test]
fn three_scratch_keys_take_a_positive_then_a_distinct_negative() {
    let mut cur = current();
    cur.keyboard.lanes.extend([
        LaneKey {
            control: 0x36,
            lane: 0,
        },
        LaneKey {
            control: 0x1d,
            lane: 0,
        },
    ]);
    cur.controller = KeyConfig::default();
    cur.controller_device = None;
    let to_directions = |flow: &mut KeyConfigFlow| {
        while flow.role() != Some(Role::ScratchPositive) {
            assert!(matches!(flow.press(kb(game::KEEP_KEY)), Press::Bound(..)));
        }
        assert_eq!(flow.choosing(), Some(KB));
    };
    let mut flow = KeyConfigFlow::new(cur.clone());
    to_directions(&mut flow);
    assert!(matches!(flow.press(kb(0x36)), Press::Bound(..)));
    assert_eq!(flow.role(), Some(Role::ScratchNegative));
    assert_eq!(
        flow.press(kb(0x36)),
        Press::Refused(Refusal::Key(KeyError::Adjustment(
            AdjustKeyError::NotScratch {
                control: 0x36,
                role: Adjust::ScratchNegative,
            },
        )))
    );
    let Press::Done(keys) = flow.press(kb(0x1d)) else {
        panic!("not done");
    };
    saves(&keys);
    assert_eq!(
        (
            keys.keyboard.scratch_positive,
            keys.keyboard.scratch_negative
        ),
        (Some(0x36), Some(0x1d))
    );
    cur.keyboard.scratch_positive = Some(0x2a);
    cur.keyboard.scratch_negative = Some(0x1d);
    let mut flow = KeyConfigFlow::new(cur);
    to_directions(&mut flow);
    let Press::Done(keys) = flow.press(kb(game::KEEP_KEY)) else {
        panic!("not done");
    };
    assert_eq!(
        (
            keys.keyboard.scratch_positive,
            keys.keyboard.scratch_negative
        ),
        (Some(0x2a), Some(0x1d))
    );
}

#[test]
fn a_scratch_direction_checks_the_controller() {
    let mut flow = KeyConfigFlow::new(current());
    for b in [pad(40), pad(41)] {
        assert!(matches!(
            flow.press_from(b, Some(MODEL_A)),
            Press::Bound(..)
        ));
    }
    while flow.role() != Some(Role::ScratchPositive) {
        assert!(matches!(flow.press(kb(game::KEEP_KEY)), Press::Bound(..)));
    }
    assert_eq!(
        flow.press_from(pad(41), None),
        Press::Refused(Refusal::UnknownController)
    );
    assert_eq!(
        flow.press_from(pad(41), Some(MODEL_B)),
        Press::Refused(Refusal::OtherController)
    );
    assert!(matches!(
        flow.press_from(pad(41), Some(MODEL_A)),
        Press::Done(_)
    ));
}
