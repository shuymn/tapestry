//! Controller menu input on the source set: which packets become menu
//! events, and the bounded queue they go through.

use bms_model::TimeUs;
use eval::ControlId;
use input::hid::{AxisCap, HidDevice, HidLayout, HidProduct, HidReport, axis_cap, axis_control};
use input::{
    Capture, DeviceId, DeviceKind, MENU_QUEUE, MenuAction, MenuBindings, MenuEvent, MenuReceiver,
    Packet, SourceConfig, SourceSet, menu_queue,
};

const PAD: HidProduct = HidProduct {
    vendor_id: 0x1A2B,
    product_id: 0x3C4D,
    interface: None,
};
const OTHER: HidProduct = HidProduct {
    product_id: 0x0001,
    ..PAD
};
const CONFIRM: ControlId = ControlId(1);
const UP: ControlId = ControlId(8);
const X: ControlId = axis_control(0x01, 0x30);
const WHEEL: ControlId = axis_control(0x01, 0x38);
const STEP: u32 = 4;

fn bindings() -> MenuBindings {
    let turn = MenuAction::Turn {
        forward: MenuEvent::Down,
        backward: MenuEvent::Up,
    };
    MenuBindings {
        product: PAD,
        controls: vec![
            (CONFIRM, MenuAction::Press(MenuEvent::Key(1))),
            (UP, MenuAction::Press(MenuEvent::Up)),
            (X, turn),
            (WHEEL, turn),
        ],
        step: STEP,
        relative: None,
        wrap: None,
    }
}

fn caps() -> [AxisCap; 2] {
    [
        axis_cap(X, true, 0, 255, 8).unwrap(),
        axis_cap(WHEEL, false, -127, 127, 8).unwrap(),
    ]
}

/// A set with controllers `pads` (device, product) in the order found,
/// each with X (absolute, 256 values) and a relative wheel, and the menu
/// active.
fn set(pads: &[(u64, HidProduct)]) -> (SourceSet, MenuReceiver) {
    set_with(pads, &caps(), bindings())
}

/// As [`set`], each controller with axes `caps`, the menu with
/// `bindings`.
fn set_with(
    pads: &[(u64, HidProduct)],
    caps: &[AxisCap],
    bindings: MenuBindings,
) -> (SourceSet, MenuReceiver) {
    let mut set = SourceSet::new(SourceConfig {
        max_devices: 4,
        max_sources: 4,
        max_held: 8,
        queue_capacity: 64,
        max_arrivals: 2,
    })
    .unwrap();
    set.begin_batch(TimeUs(0));
    for &(d, product) in pads {
        plug(&mut set, d, product, caps);
    }
    set.end_batch(TimeUs(0));
    let (tap, receiver) = menu_queue(bindings);
    set.set_menu(tap);
    set.menu_mut().unwrap().set_active(true);
    (set, receiver)
}

fn plug(set: &mut SourceSet, d: u64, product: HidProduct, caps: &[AxisCap]) {
    set.connect(DeviceId(d), DeviceKind::Controller);
    set.set_product(DeviceId(d), product);
    set.add_axes(DeviceId(d), caps);
}

/// Bindings of X alone, turning at `step`, with the revolution `wrap`
/// when set.
fn x_only(step: u32, wrap: Option<u32>) -> MenuBindings {
    MenuBindings {
        controls: vec![(
            X,
            MenuAction::Turn {
                forward: MenuEvent::Down,
                backward: MenuEvent::Up,
            },
        )],
        step,
        wrap,
        ..bindings()
    }
}

fn packet(device: u64, control: ControlId, value: i32) -> Packet {
    Packet {
        device: DeviceId(device),
        control,
        value,
        background: false,
    }
}

fn send(set: &mut SourceSet, packets: &[Packet]) {
    set.begin_batch(TimeUs(1));
    for p in packets {
        set.packet(p);
    }
    set.end_batch(TimeUs(2));
}

fn events(receiver: &mut MenuReceiver) -> Vec<MenuEvent> {
    std::iter::from_fn(|| receiver.pop()).collect()
}

/// A button press sends its event once; its release sends nothing.
#[test]
fn a_bound_button_press_sends_its_event() {
    let (mut set, mut rx) = set(&[(10, PAD)]);
    send(&mut set, &[packet(10, CONFIRM, 1), packet(10, CONFIRM, 0)]);
    send(&mut set, &[packet(10, UP, 1), packet(10, ControlId(2), 1)]);
    assert_eq!(events(&mut rx), [MenuEvent::Key(1), MenuEvent::Up]);
    assert!(set.menu_mut().unwrap().take_sent());
    assert!(!set.menu_mut().unwrap().take_sent());
}

/// An absolute axis sends an event per step of movement (4) taken the
/// short way round its revolution, higher values one way and lower the
/// other; its first report only says where it is, and a change of
/// direction starts the count again.
#[test]
fn an_axis_steps_the_short_way_round() {
    use MenuEvent::{Down, Up};
    let (mut set, mut rx) = set(&[(10, PAD)]);
    // First seen at 250, then 3 forward: nothing yet.
    send(&mut set, &[packet(10, X, 250), packet(10, X, 253)]);
    assert_eq!(events(&mut rx), []);
    // 253 to 1 is 4 forward across the boundary: 7 in all, one step.
    send(&mut set, &[packet(10, X, 1)]);
    assert_eq!(events(&mut rx), [Down]);
    // 3 more forward makes a step of the 3 left; then 3 back restarts
    // the count, and 1 more back makes 4.
    send(
        &mut set,
        &[packet(10, X, 4), packet(10, X, 1), packet(10, X, 0)],
    );
    assert_eq!(events(&mut rx), [Down, Up]);
    // Eight back in one report: two steps.
    send(&mut set, &[packet(10, X, 248)]);
    assert_eq!(events(&mut rx), [Up, Up]);
}

/// The movement past a step counts toward the next: at a step of 2,
/// 0 → 3 → 4 is two steps, and one report of 7 more is three, its last
/// one counting on.
#[test]
fn the_remainder_counts_toward_the_next_step() {
    let (mut set, mut rx) = set_with(&[(10, PAD)], &caps(), x_only(2, None));
    send(
        &mut set,
        &[packet(10, X, 0), packet(10, X, 3), packet(10, X, 4)],
    );
    assert_eq!(events(&mut rx), [MenuEvent::Down; 2]);
    send(&mut set, &[packet(10, X, 11), packet(10, X, 12)]);
    assert_eq!(events(&mut rx), [MenuEvent::Down; 4]);
}

/// A controller removed and connected again starts from nothing: the
/// movement counted before and its last position are forgotten, so its
/// first report after only says where it is.
#[test]
fn removal_forgets_the_movement_counted() {
    let (mut set, mut rx) = set_with(&[(10, PAD)], &caps(), x_only(2, None));
    send(&mut set, &[packet(10, X, 0), packet(10, X, 1)]);
    set.begin_batch(TimeUs(3));
    set.disconnect(DeviceId(10));
    plug(&mut set, 10, PAD, &caps());
    set.end_batch(TimeUs(3));
    send(&mut set, &[packet(10, X, 100), packet(10, X, 101)]);
    assert_eq!(events(&mut rx), []);
    send(&mut set, &[packet(10, X, 102)]);
    assert_eq!(events(&mut rx), [MenuEvent::Down]);
}

/// The axis turns in the revolution play converts it with: a device
/// declaring −127..127 (255 values) whose revolution `device.toml` sets to
/// 256 moves 126 → 127 → −128 by two, one step of 2; under the declared
/// revolution the last move would be none.
#[test]
fn the_configured_revolution_is_used() {
    let declared = [axis_cap(X, true, -127, 127, 8).unwrap()];
    let (mut set, mut rx) = set_with(&[(10, PAD)], &declared, x_only(2, Some(256)));
    send(
        &mut set,
        &[packet(10, X, 126), packet(10, X, 127), packet(10, X, -128)],
    );
    assert_eq!(events(&mut rx), [MenuEvent::Down]);
}

/// A relative axis counts its reported movement.
#[test]
fn a_relative_axis_counts_its_movement() {
    let (mut set, mut rx) = set(&[(10, PAD)]);
    send(&mut set, &[packet(10, WHEEL, 2), packet(10, WHEEL, 2)]);
    send(&mut set, &[packet(10, WHEEL, -5)]);
    assert_eq!(events(&mut rx), [MenuEvent::Down, MenuEvent::Up]);
}

/// Only the first connected unit of the configured model sends: another
/// model and a second unit of the model send nothing, and when the first
/// is removed the second takes over.
#[test]
fn only_the_first_unit_of_the_model_sends() {
    let (mut set, mut rx) = set(&[(9, OTHER), (10, PAD), (11, PAD)]);
    send(
        &mut set,
        &[
            packet(9, CONFIRM, 1),
            packet(11, CONFIRM, 1),
            packet(10, UP, 1),
        ],
    );
    assert_eq!(events(&mut rx), [MenuEvent::Up]);
    set.begin_batch(TimeUs(3));
    set.disconnect(DeviceId(10));
    set.end_batch(TimeUs(3));
    send(&mut set, &[packet(11, CONFIRM, 0), packet(11, CONFIRM, 1)]);
    assert_eq!(events(&mut rx), [MenuEvent::Key(1)]);
}

/// Inactive, the menu sends nothing and forgets the movement counted, so
/// movement before it went inactive never completes a step after.
#[test]
fn an_inactive_menu_sends_nothing_and_forgets_movement() {
    let (mut set, mut rx) = set(&[(10, PAD)]);
    send(&mut set, &[packet(10, X, 0), packet(10, X, 3)]);
    set.menu_mut().unwrap().set_active(false);
    send(&mut set, &[packet(10, CONFIRM, 1), packet(10, X, 6)]);
    set.menu_mut().unwrap().set_active(true);
    send(&mut set, &[packet(10, X, 7)]);
    assert_eq!(events(&mut rx), []);
    assert!(!set.menu_mut().unwrap().take_sent());
}

/// A packet received in the background sends nothing, and a step it would
/// have completed is not completed by it.
#[test]
fn a_background_packet_sends_nothing() {
    let (mut set, mut rx) = set(&[(10, PAD)]);
    let background = |p: Packet| Packet {
        background: true,
        ..p
    };
    send(&mut set, &[packet(10, X, 0), packet(10, X, 3)]);
    send(
        &mut set,
        &[
            background(packet(10, CONFIRM, 1)),
            background(packet(10, X, 4)),
        ],
    );
    assert_eq!(events(&mut rx), []);
}

/// While recording is open nothing is sent, even with the menu active;
/// the controls are recorded as any play's.
#[test]
fn open_recording_sends_nothing() {
    let (mut set, mut rx) = set(&[(10, PAD)]);
    set.set_recorded(DeviceId(10), vec![CONFIRM]);
    set.open_recording(TimeUs(1));
    let mut readers = set.take_readers();
    send(&mut set, &[packet(10, CONFIRM, 1)]);
    assert_eq!(events(&mut rx), []);
    assert!(readers[0].pop().is_some());
    set.close_recording();
    send(&mut set, &[packet(10, CONFIRM, 0), packet(10, CONFIRM, 1)]);
    assert_eq!(events(&mut rx), [MenuEvent::Key(1)]);
}

/// A full queue drops and counts the events past it, and takes events
/// again once read.
#[test]
fn a_full_queue_drops_and_counts() {
    let (mut set, mut rx) = set(&[(10, PAD)]);
    let n = MENU_QUEUE + 3;
    for _ in 0..n {
        send(&mut set, &[packet(10, CONFIRM, 1), packet(10, CONFIRM, 0)]);
    }
    assert_eq!(rx.dropped(), 3);
    assert_eq!(events(&mut rx).len(), MENU_QUEUE);
    send(&mut set, &[packet(10, CONFIRM, 1)]);
    assert_eq!(events(&mut rx), [MenuEvent::Key(1)]);
    assert_eq!(rx.dropped(), 3);
}

/// Events observed at or before the receiver's bound are refused and not
/// counted, so they never fill the queue; those after it are queued, and
/// the queued events observed by a later bound can be dropped from the
/// front.
#[test]
fn a_bound_refuses_what_was_observed_by_it_uncounted() {
    let (mut set, mut rx) = set(&[(10, PAD)]);
    let press_at = |set: &mut SourceSet, at: i64| {
        set.begin_batch(TimeUs(at));
        set.packet(&packet(10, CONFIRM, 1));
        set.packet(&packet(10, CONFIRM, 0));
        set.end_batch(TimeUs(at + 1));
    };
    rx.refuse_until(TimeUs(1_000));
    for at in 0..=1_000 {
        press_at(&mut set, at);
    }
    assert_eq!(rx.dropped(), 0);
    assert_eq!(timed_all(&mut rx), []);
    for at in [1_001, 1_500, 2_001] {
        press_at(&mut set, at);
    }
    rx.drop_until(TimeUs(1_500));
    rx.refuse_until(TimeUs(i64::MIN));
    press_at(&mut set, 10);
    assert_eq!(timed_all(&mut rx), [2_001, 10]);
}

fn timed_all(receiver: &mut MenuReceiver) -> Vec<i64> {
    std::iter::from_fn(|| receiver.pop_stamped())
        .map(|(_, _, _, at)| at.0)
        .collect()
}

/// Through the controller's report reader: with focus lost and regained
/// within one boundary interval (the menu stays active), X reported at 100
/// in the foreground, 110 in the background and 112 in the foreground
/// sends nothing for the movement made in the background; the report after
/// it only says where X is, and movement from there counts again.
#[test]
fn background_movement_never_counts() {
    let (mut set, mut rx) = set_with(&[(10, PAD)], &caps(), x_only(2, None));
    let layout = HidLayout {
        collection: 0,
        axes: &caps(),
        buttons: &[],
    };
    let mut pad = HidDevice::new(DeviceId(10), &layout);
    let capture = Capture::new();
    let mut report = |x: i32, background: bool, set: &mut SourceSet| {
        let axes = [Some(x), None];
        let r = HidReport {
            id: 0,
            buttons: None,
            axes: &axes,
        };
        set.begin_batch(TimeUs(1));
        pad.report(&r, background, &capture, set);
        set.end_batch(TimeUs(2));
    };
    report(100, false, &mut set);
    report(110, true, &mut set);
    report(112, false, &mut set);
    assert_eq!(events(&mut rx), []);
    report(114, false, &mut set);
    assert_eq!(events(&mut rx), [MenuEvent::Down]);
}

/// The down direction of a scratch of two buttons; [`UP`] is its up.
const DOWN: ControlId = ControlId(9);

/// A menu with a scratch of two buttons ([`UP`], [`DOWN`]), a lane key
/// and the scratch axis X, active, on one controller.
fn digital() -> (SourceSet, MenuReceiver) {
    let mut b = bindings();
    b.controls.push((DOWN, MenuAction::Press(MenuEvent::Down)));
    set_with(&[(10, PAD)], &caps(), b)
}

/// One batch of `packets` received at `at`.
fn batch_at(set: &mut SourceSet, at: i64, packets: &[Packet]) {
    set.begin_batch(TimeUs(at));
    for p in packets {
        set.packet(p);
    }
    set.end_batch(TimeUs(at));
}

/// The input thread's wake at `at`: the menu's repeat, if due.
fn wake(set: &mut SourceSet, at: i64) {
    set.tick_menu(TimeUs(at));
}

/// Each event taken with the time it carries.
fn timed(receiver: &mut MenuReceiver) -> Vec<(MenuEvent, i64)> {
    std::iter::from_fn(|| receiver.pop_stamped())
        .map(|(event, _, _, at)| (event, at.0))
        .collect()
}

const DELAY: i64 = input::MENU_REPEAT_DELAY.0;
const INTERVAL: i64 = input::MENU_REPEAT_INTERVAL.0;
const T0: i64 = 1_000_000;

/// A tap shorter than the repeat delay is one step, however often the
/// thread wakes before and after its release; nothing is due after it.
#[test]
fn a_tap_is_one_step() {
    let (mut set, mut rx) = digital();
    batch_at(&mut set, T0, &[packet(10, UP, 1)]);
    assert_eq!(set.next_due(), Some(TimeUs(T0 + DELAY)));
    for at in (T0..T0 + DELAY).step_by(1_000) {
        wake(&mut set, at);
    }
    batch_at(&mut set, T0 + DELAY - 1, &[packet(10, UP, 0)]);
    assert_eq!(set.next_due(), None);
    for at in (T0 + DELAY..T0 + 4 * DELAY).step_by(1_000) {
        wake(&mut set, at);
    }
    assert_eq!(timed(&mut rx), [(MenuEvent::Up, T0)]);
}

/// Held past the delay, a direction steps once at the delay and then at
/// every interval, each step at the wake that finds it due, none before
/// its deadline; each deadline is the thread's next due wake.
#[test]
fn a_held_direction_repeats_after_the_delay_at_the_interval() {
    let (mut set, mut rx) = digital();
    batch_at(&mut set, T0, &[packet(10, DOWN, 1)]);
    let mut want = vec![(MenuEvent::Down, T0)];
    for k in 0..4 {
        let due = T0 + DELAY + k * INTERVAL;
        assert_eq!(set.next_due(), Some(TimeUs(due)), "repeat {k}");
        wake(&mut set, due - 1);
        assert_eq!(timed(&mut rx), want, "none before repeat {k}");
        want.clear();
        wake(&mut set, due);
        want.push((MenuEvent::Down, due));
        assert_eq!(timed(&mut rx), want, "repeat {k}");
        want.clear();
    }
    // A wake at a deadline already served sends nothing more.
    wake(&mut set, T0 + DELAY + 3 * INTERVAL);
    assert_eq!(timed(&mut rx), []);
}

/// The release stops the repeat: nothing more is sent or due.
#[test]
fn the_release_stops_the_repeat() {
    let (mut set, mut rx) = digital();
    batch_at(&mut set, T0, &[packet(10, UP, 1)]);
    wake(&mut set, T0 + DELAY);
    batch_at(&mut set, T0 + DELAY + INTERVAL / 2, &[packet(10, UP, 0)]);
    assert_eq!(set.next_due(), None);
    for k in 1..10 {
        wake(&mut set, T0 + DELAY + k * INTERVAL);
    }
    assert_eq!(
        timed(&mut rx),
        [(MenuEvent::Up, T0), (MenuEvent::Up, T0 + DELAY)]
    );
}

/// A late wake sends one step and skips the repeats it missed: the next
/// is the first deadline of the press's grid after it.
#[test]
fn a_late_wake_sends_one_step_not_a_backlog() {
    let (mut set, mut rx) = digital();
    batch_at(&mut set, T0, &[packet(10, UP, 1)]);
    let late = T0 + DELAY + 5 * INTERVAL + 7;
    wake(&mut set, late);
    assert_eq!(timed(&mut rx), [(MenuEvent::Up, T0), (MenuEvent::Up, late)]);
    assert_eq!(set.next_due(), Some(TimeUs(T0 + DELAY + 6 * INTERVAL)));
}

/// Only the direction pressed last repeats: the other direction pressed
/// while one is held takes the repeat over on its own grid, and the
/// release of the one it took over from changes nothing.
#[test]
fn the_direction_pressed_last_repeats() {
    let (mut set, mut rx) = digital();
    batch_at(&mut set, T0, &[packet(10, UP, 1)]);
    let t1 = T0 + DELAY / 2;
    batch_at(&mut set, t1, &[packet(10, DOWN, 1)]);
    batch_at(&mut set, t1 + 10, &[packet(10, UP, 0)]);
    assert_eq!(set.next_due(), Some(TimeUs(t1 + DELAY)));
    wake(&mut set, T0 + DELAY);
    wake(&mut set, t1 + DELAY);
    assert_eq!(
        timed(&mut rx),
        [
            (MenuEvent::Up, T0),
            (MenuEvent::Down, t1),
            (MenuEvent::Down, t1 + DELAY)
        ]
    );
}

/// A lane key and the scratch axis never repeat: an axis steps by its
/// movement alone, as before, and nothing is due for either.
#[test]
fn lane_keys_and_the_scratch_axis_do_not_repeat() {
    let (mut set, mut rx) = digital();
    batch_at(&mut set, T0, &[packet(10, CONFIRM, 1)]);
    batch_at(
        &mut set,
        T0 + 1,
        &[packet(10, X, 100), packet(10, X, 100 + STEP as i32)],
    );
    assert_eq!(set.next_due(), None);
    for k in 0..20 {
        wake(&mut set, T0 + DELAY + k * INTERVAL);
    }
    assert_eq!(events(&mut rx), [MenuEvent::Key(1), MenuEvent::Down]);
}

/// What ends the menu ends the repeat, and so does a new ingress word:
/// a hold across one sends no repeat, until a fresh press starts one.
#[test]
fn ending_the_menu_or_a_new_ingress_word_ends_the_repeat() {
    let (mut set, mut rx) = digital();
    batch_at(&mut set, T0, &[packet(10, UP, 1)]);
    set.menu_mut().unwrap().set_active(false);
    set.menu_mut().unwrap().set_active(true);
    assert_eq!(set.next_due(), None);
    wake(&mut set, T0 + 2 * DELAY);
    assert_eq!(timed(&mut rx), [(MenuEvent::Up, T0)]);

    let record = std::sync::Arc::new(input::ActivityRecord::default());
    set.menu_mut()
        .unwrap()
        .set_activity(std::sync::Arc::clone(&record));
    let t1 = T0 + 3 * DELAY;
    batch_at(&mut set, t1, &[packet(10, UP, 0), packet(10, UP, 1)]);
    record.set_ingress(record.ingress().next(true));
    wake(&mut set, t1 + DELAY);
    assert_eq!(timed(&mut rx), [(MenuEvent::Up, t1)]);
    assert_eq!(set.next_due(), None);

    // The controller's removal ends it too.
    let t2 = t1 + 2 * DELAY;
    batch_at(&mut set, t2, &[packet(10, UP, 0), packet(10, UP, 1)]);
    set.disconnect(DeviceId(10));
    wake(&mut set, t2 + DELAY);
    assert_eq!(timed(&mut rx), [(MenuEvent::Up, t2)]);
}
