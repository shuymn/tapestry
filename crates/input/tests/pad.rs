//! START and SELECT as the controller's session commands through the
//! source set (design.md "Controller Play Loop"): the hold's deadline is
//! the set's next due wake, a hold spans devices, and a focus loss or the
//! removal of a holding device ends it with nothing posted.

use bms_model::TimeUs;
use eval::ControlId;
use input::hid::HidProduct;
use input::{
    AdjustmentBindings, AdjustmentReceiver, DeviceId, DeviceKind, Packet, PadCommand, PadMeaning,
    PadScene, PresentationFocus, SourceConfig, SourceSet, TapControl, adjustment_queue,
};

const E: ControlId = ControlId(0x12);
const W: ControlId = ControlId(0x11);
const KEYBOARD: DeviceId = DeviceId(1);
const PAD: DeviceId = DeviceId(7);
const PRODUCT: HidProduct = HidProduct {
    vendor_id: 1,
    product_id: 2,
    interface: None,
};
/// The controller's START button.
const PAD_START: ControlId = ControlId(9);

fn packet(device: DeviceId, control: ControlId, value: i32) -> Packet {
    Packet {
        device,
        control,
        value,
        background: false,
    }
}

/// A keyboard and a controller; START on E and the controller's button 9,
/// SELECT on W; START and SELECT mean `meaning`.
fn rig(meaning: PadMeaning) -> (SourceSet, PadScene, PresentationFocus, AdjustmentReceiver) {
    let mut set = SourceSet::new(SourceConfig {
        max_devices: 4,
        max_sources: 4,
        max_held: 8,
        queue_capacity: 16,
        max_arrivals: 2,
    })
    .unwrap();
    set.begin_batch(TimeUs(0));
    set.connect(KEYBOARD, DeviceKind::Keyboard);
    set.connect(PAD, DeviceKind::Controller);
    set.set_product(PAD, PRODUCT);
    set.end_batch(TimeUs(1));
    let (mut tap, rx) = adjustment_queue(AdjustmentBindings {
        controls: vec![
            (TapControl::Key(E), 0),
            (TapControl::Key(W), 1),
            (
                TapControl::Controller {
                    product: PRODUCT,
                    control: PAD_START,
                },
                2,
            ),
        ],
        latched: 0b111,
        ..AdjustmentBindings::default()
    })
    .unwrap();
    tap.set_active(true);
    tap.set_panel_roles(0b101, 0b010);
    let scene = PadScene::new();
    scene.enter(meaning);
    tap.set_pad_scene(scene.clone());
    set.set_adjustment(tap);
    let focus = PresentationFocus::new();
    set.set_presentation_focus(focus.clone());
    (set, scene, focus, rx)
}

fn batch(set: &mut SourceSet, at: i64, packets: &[Packet]) {
    set.begin_batch(TimeUs(at));
    for p in packets {
        set.packet(p);
    }
    set.end_batch(TimeUs(at));
    // Every wake is a tick of the tap's clock, as on the input thread.
    set.tick_presentation(TimeUs(at));
}

/// START on the controller and SELECT on the keyboard make one hold,
/// counted from the later press; the set's next due wake is its deadline,
/// and the wake there posts one quit stamped with it.
#[test]
fn a_hold_across_devices_posts_at_its_deadline() {
    let (mut set, scene, _focus, _rx) = rig(PadMeaning::Play);
    batch(&mut set, 1_000, &[packet(PAD, PAD_START, 1)]);
    batch(&mut set, 2_000, &[packet(KEYBOARD, W, 1)]);
    // The tick closing the press's group, then nothing but the hold.
    batch(&mut set, 2_001, &[]);
    assert_eq!(set.next_due(), Some(TimeUs(1_002_000)));
    assert_eq!(set.take_pad(TimeUs(1_001_999)), None);
    let post = set.take_pad(TimeUs(1_002_000)).unwrap();
    assert_eq!(post.command, PadCommand::Quit);
    assert_eq!(post.at, TimeUs(1_002_000));
    assert_eq!(post.generation, scene.read().0);
    assert_eq!(set.take_pad(TimeUs(9_000_000)), None);
}

/// On a batch clock offset from the presentation clock (an input log's or
/// autoplay's play), the hold's presses are stamped on the presentation
/// clock and its deadline is read there too: the wake before the later
/// press plus the hold time posts nothing, the wake at it posts the quit.
#[test]
fn a_hold_on_an_offset_batch_clock_posts_at_its_deadline() {
    const OFFSET: i64 = 7_000_000;
    let (mut set, _scene, _focus, _rx) = rig(PadMeaning::Play);
    set.set_presentation_offset(TimeUs(OFFSET));
    let wake = |set: &mut SourceSet, at: i64, packets: &[Packet]| {
        set.begin_batch(TimeUs(at));
        for p in packets {
            set.packet(p);
        }
        set.end_batch(TimeUs(at));
        set.tick_presentation(TimeUs(at + OFFSET));
    };
    wake(&mut set, 1_000, &[packet(PAD, PAD_START, 1)]);
    wake(&mut set, 2_000, &[packet(KEYBOARD, W, 1)]);
    wake(&mut set, 2_001, &[]);
    let deadline = OFFSET + 1_002_000;
    assert_eq!(set.next_due(), Some(TimeUs(deadline)));
    assert_eq!(set.take_pad(TimeUs(OFFSET + 2_001)), None, "at the press");
    assert_eq!(set.take_pad(TimeUs(deadline - 1)), None);
    let post = set.take_pad(TimeUs(deadline)).unwrap();
    assert_eq!(post.command, PadCommand::Quit);
    assert_eq!(post.at, TimeUs(deadline));
}

/// Another binding of START pressed while START is held moves nothing:
/// the hold still counts from the first START press and SELECT's.
#[test]
fn a_second_start_binding_is_no_fresh_press() {
    let (mut set, _scene, _focus, _rx) = rig(PadMeaning::Tail);
    batch(
        &mut set,
        0,
        &[packet(KEYBOARD, E, 1), packet(KEYBOARD, W, 1)],
    );
    batch(&mut set, 500_000, &[packet(PAD, PAD_START, 1)]);
    batch(&mut set, 500_001, &[]);
    assert_eq!(set.next_due(), Some(TimeUs(1_000_000)));
}

/// The removal of the device holding START ends the hold with nothing
/// posted, and its release by the removal posts no single press either.
#[test]
fn removing_a_holding_device_ends_the_hold_silently() {
    let (mut set, _scene, _focus, _rx) = rig(PadMeaning::Tail);
    batch(
        &mut set,
        0,
        &[packet(PAD, PAD_START, 1), packet(KEYBOARD, W, 1)],
    );
    set.begin_batch(TimeUs(10));
    set.disconnect(PAD);
    set.end_batch(TimeUs(10));
    assert_eq!(set.take_pad(TimeUs(5_000_000)), None);
    // SELECT, held across the removal, does nothing when released.
    batch(&mut set, 5_000_001, &[packet(KEYBOARD, W, 0)]);
    assert_eq!(set.take_pad(TimeUs(5_000_002)), None);

    // A single START on the controller, removed before its release.
    let (mut set, _scene, _focus, _rx) = rig(PadMeaning::Closing);
    batch(&mut set, 0, &[packet(PAD, PAD_START, 1)]);
    set.begin_batch(TimeUs(10));
    set.disconnect(PAD);
    set.end_batch(TimeUs(10));
    assert_eq!(set.take_pad(TimeUs(20)), None);
}

/// A focus loss ends the hold with nothing posted, even one already back
/// when the wake reaches the deadline.
#[test]
fn a_focus_loss_ends_the_hold_silently() {
    let (mut set, _scene, focus, _rx) = rig(PadMeaning::Leave);
    batch(
        &mut set,
        0,
        &[packet(KEYBOARD, E, 1), packet(KEYBOARD, W, 1)],
    );
    focus.set(false);
    focus.set(true);
    assert_eq!(set.take_pad(TimeUs(2_000_000)), None);
}
