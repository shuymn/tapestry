use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering};

use bms_model::{TimeSource, TimeUs};
use eval::ControlId;
use input::cadence::{self, Boundary, Cadence, Driven, Wait, WaitFailed, Waiter, Woken};
use input::hid::{HidDevice, HidLayout, HidProduct, HidReport, axis_cap, axis_control};
use input::{
    Action, DeviceId, DeviceKind, InputAdapter, MenuAction, MenuBindings, MenuEvent, Packet, Phase,
    ScriptItem, ScriptedInput, SourceConfig, SourceSet, WakeReport, menu_queue,
};

struct Counting;

static ALLOCS: AtomicU64 = AtomicU64::new(0);

thread_local! {
    static TRACK: Cell<bool> = const { Cell::new(false) };
}

fn note() {
    if TRACK.try_with(Cell::get).unwrap_or(false) {
        ALLOCS.fetch_add(1, Ordering::Relaxed);
    }
}

// SAFETY: delegates to `System`; only adds a counter, which never allocates.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        note();
        // SAFETY: same contract as the caller's.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: same contract as the caller's.
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        note();
        // SAFETY: same contract as the caller's.
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static GLOBAL: Counting = Counting;

#[derive(Clone)]
struct Clock(Arc<AtomicI64>);

impl TimeSource for Clock {
    fn now(&self) -> TimeUs {
        TimeUs(self.0.load(Ordering::Relaxed))
    }
}

struct Stub {
    clock: Clock,
    n: u32,
}

impl Waiter for Stub {
    fn wait(&mut self, wait: Wait) -> Result<Woken, WaitFailed> {
        self.n += 1;
        self.clock.0.fetch_add(50, Ordering::Relaxed);
        Ok(match self.n % 3 {
            0 if wait.input => Woken::Input,
            1 => Woken::Event,
            _ => Woken::Timer,
        })
    }
}

#[test]
fn batches_do_not_allocate() {
    const QUEUE: usize = 256;
    let controls = [ControlId(0x1e), ControlId(0x1f), ControlId(0x20)];
    let mut set = SourceSet::new(SourceConfig {
        max_devices: 4,
        max_sources: 2,
        max_held: 2,
        queue_capacity: QUEUE,
        max_arrivals: 1,
    })
    .unwrap();
    set.begin_batch(TimeUs(0));
    for d in 0..3 {
        set.connect(DeviceId(d), DeviceKind::Keyboard);
        set.set_recorded(DeviceId(d), controls.to_vec());
    }
    set.open_recording(TimeUs(0));
    let mut readers = set.take_readers();
    let key = |device, control, value| Packet {
        device: DeviceId(device),
        control,
        value,
        background: false,
    };

    TRACK.with(|t| t.set(true));
    drop(std::hint::black_box(vec![1u8; 8]));
    assert_eq!(ALLOCS.swap(0, Ordering::Relaxed), 1);
    let mut popped = 0;
    for t in 1..=1_000_i64 {
        set.begin_batch(TimeUs(t * 10));
        let c = controls[(t % 3) as usize];
        set.packet(&key(0, c, 1));
        set.packet(&key(0, c, 0));
        set.packet(&key(1, c, 1));
        if t == 500 {
            set.connect(DeviceId(10), DeviceKind::Controller);
            set.connect(DeviceId(11), DeviceKind::Controller);
            set.disconnect(DeviceId(2));
        }
        set.end_batch(TimeUs(t * 10 + 1));
        while readers[0].pop().is_some() {
            popped += 1;
        }
    }
    TRACK.with(|t| t.set(false));
    let item = |at, action| ScriptItem {
        at: TimeUs(at),
        action,
    };
    let device = DeviceId(20);
    let mut script = ScriptedInput::new(vec![
        item(15_000, Action::Connect(device, DeviceKind::Controller)),
        item(15_100, Action::Disconnect(device)),
        item(15_200, Action::Connect(device, DeviceKind::Controller)),
    ])
    .with_recorded(device, vec![ControlId(0x101), ControlId(0x102)]);
    TRACK.with(|t| t.set(true));
    for now in [15_000, 15_100, 15_200] {
        script.poll(TimeUs(now), &mut set);
    }
    assert!(script.is_done());
    set.begin_batch(TimeUs(20_000));
    set.packet(&Packet {
        background: true,
        ..key(0, controls[0], 1)
    });
    set.end_batch(TimeUs(20_001));
    TRACK.with(|t| t.set(false));
    assert_eq!(popped, 2_000);
    assert!(readers[1].overflowed());
    assert!(set.overflowed());
    assert_eq!(set.arrivals().len(), 1);
    assert_eq!(set.arrivals_dropped(), 3);
    assert!(set.gate().is_tripped());
    set.gate_mut().reset();

    let clock = Clock(Arc::new(AtomicI64::new(30_000)));
    let stop = AtomicBool::new(false);
    let mut waiter = Stub {
        clock: clock.clone(),
        n: 0,
    };
    let mut cadence = Cadence::new(Driven::Input, clock.now());
    let mut report = WakeReport::new();
    let mut wakes = 0_u32;
    let mut looped = 0_u64;
    TRACK.with(|t| t.set(true));
    let ran = cadence::run(
        &clock,
        &mut waiter,
        &stop,
        &mut cadence,
        &mut report,
        |now, may_read| {
            wakes += 1;
            let mut queued = if wakes.is_multiple_of(10) { 1_500 } else { 3 };
            let (published, n) = cadence::batch(&clock, &mut set, now, may_read, |set, budget| {
                if queued == 0 {
                    return 0;
                }
                queued -= 1;
                set.packet(&key(0, controls[0], i32::from(budget % 2 == 0)));
                1
            });
            while readers[0].pop().is_some() {
                looped += 1;
            }
            if wakes == 2_000 {
                stop.store(true, Ordering::Release);
            }
            Boundary {
                published,
                read: n,
                phase: if wakes.is_multiple_of(7) {
                    Phase::Idle
                } else {
                    Phase::Open
                },
                due: None,
            }
        },
    );
    TRACK.with(|t| t.set(false));
    assert_eq!(ran, Ok(()));
    assert_eq!(wakes, 2_000);
    assert!(report.cuts >= 100, "{}", report.cuts);
    assert!(looped > 2_000, "{looped}");
    assert_eq!(ALLOCS.load(Ordering::Relaxed), 0);
    menu_does_not_allocate();
    pad_does_not_allocate();
}

fn menu_does_not_allocate() {
    let product = HidProduct {
        vendor_id: 1,
        product_id: 2,
        interface: None,
    };
    let x = axis_control(0x01, 0x30);
    let wheel = axis_control(0x01, 0x38);
    let caps = [
        axis_cap(x, true, 0, 255, 8).unwrap(),
        axis_cap(wheel, false, -127, 127, 8).unwrap(),
    ];
    let turn = MenuAction::Turn {
        forward: MenuEvent::Down,
        backward: MenuEvent::Up,
    };
    let (tap, mut menu) = menu_queue(MenuBindings {
        product,
        controls: vec![
            (ControlId(1), MenuAction::Press(MenuEvent::Key(1))),
            (ControlId(2), MenuAction::Press(MenuEvent::Key(2))),
            (ControlId(3), MenuAction::Press(MenuEvent::Up)),
            (x, turn),
            (wheel, turn),
        ],
        step: 2,
        relative: None,
        wrap: Some(256),
    });
    let mut set = SourceSet::new(SourceConfig {
        max_devices: 2,
        max_sources: 2,
        max_held: 4,
        queue_capacity: 4,
        max_arrivals: 1,
    })
    .unwrap();
    let pad = DeviceId(30);
    set.set_menu(tap);
    let (mut adjust, _rx) = input::adjustment_queue(input::AdjustmentBindings {
        controls: vec![(
            input::TapControl::Controller {
                product,
                control: ControlId(1),
            },
            0,
        )],
        latched: 1,
        ..input::AdjustmentBindings::default()
    })
    .unwrap();
    adjust.set_panel_roles(1, 0);
    adjust.set_tuning_controls(1);
    let record = std::sync::Arc::new(input::ActivityRecord::default());
    adjust.set_activity(std::sync::Arc::clone(&record));
    let level = adjust.panel_level();
    set.set_adjustment(adjust);
    let mut opened = 0_u64;
    set.set_axis_mode(product, vec![wheel], false);
    let layout = HidLayout {
        collection: 0,
        axes: &caps,
        buttons: &[],
    };
    let mut reader = HidDevice::new(pad, &layout);
    let capture = input::Capture::new();
    let packet = |control, value| Packet {
        device: pad,
        control,
        value,
        background: false,
    };
    let mut popped = 0_u64;
    let mut sent = 0_u64;

    TRACK.with(|t| t.set(true));
    for _ in 0..2 {
        set.begin_batch(TimeUs(40_000));
        set.connect(pad, DeviceKind::Controller);
        set.set_product(pad, product);
        set.add_axes(pad, &caps);
        set.end_batch(TimeUs(40_000));
        set.menu_mut().unwrap().set_active(true);
        for t in 0..500_i32 {
            set.begin_batch(TimeUs(40_001));
            set.packet(&packet(ControlId(1 + t.unsigned_abs() % 2), 1));
            set.packet(&packet(ControlId(1 + t.unsigned_abs() % 2), 0));
            set.packet(&packet(x, (t * 5) % 256));
            set.packet(&Packet {
                background: true,
                ..packet(ControlId(1), 1)
            });
            if t % 50 == 0 {
                set.packet(&packet(wheel, -127));
            }
            let axes = [None, Some(t % 3)];
            let report = HidReport {
                id: 0,
                buttons: Some(&[]),
                axes: &axes,
            };
            reader.report(&report, false, &capture, &mut set);
            set.end_batch(TimeUs(40_002));
            sent += u64::from(set.menu_mut().unwrap().take_sent());
            let held = t % 7 != 0;
            set.adjustment_mut().unwrap().publish_panels(held, 0);
            opened += u64::from(level.read().open().is_some());
            if t % 40 == 0 {
                while menu.pop_panel().is_some() {
                    popped += 1;
                }
            }
            if t == 250 {
                set.menu_mut().unwrap().set_active(false);
                set.menu_mut().unwrap().set_active(true);
            }
        }
        for k in 0..200_i64 {
            let at = TimeUs(50_000 + k * 10_000);
            if k % 100 == 0 || k % 100 == 80 {
                set.begin_batch(at);
                set.packet(&packet(ControlId(3), i32::from(k % 100 == 0)));
                set.end_batch(at);
            }
            set.tick_menu(at);
            sent += u64::from(set.menu_mut().unwrap().take_sent());
            assert!(set.next_due().is_some() == (k % 100 < 80));
            while menu.pop_panel().is_some() {
                popped += 1;
            }
        }
        set.begin_batch(TimeUs(40_003));
        set.disconnect(pad);
        set.end_batch(TimeUs(40_003));
    }
    TRACK.with(|t| t.set(false));
    assert!(sent > 100, "{sent}");
    assert!(opened > 0, "{opened}");
    assert!(popped > 1_000, "{popped}");
    assert!(menu.dropped() > 1_000, "{}", menu.dropped());
    let activity = record.read().unwrap().input;
    assert!(activity.revision > 1_000, "{activity:?}");
    assert_eq!(ALLOCS.load(Ordering::Relaxed), 0);
}

fn pad_does_not_allocate() {
    let start = ControlId(0x12);
    let select = ControlId(0x11);
    let mut set = SourceSet::new(SourceConfig {
        max_devices: 2,
        max_sources: 2,
        max_held: 4,
        queue_capacity: 4,
        max_arrivals: 1,
    })
    .unwrap();
    let keyboard = DeviceId(40);
    let (mut adjust, mut rx) = input::adjustment_queue(input::AdjustmentBindings {
        controls: vec![
            (input::TapControl::Key(start), 0),
            (input::TapControl::Key(select), 1),
        ],
        latched: 0b11,
        ..input::AdjustmentBindings::default()
    })
    .unwrap();
    adjust.set_active(true);
    adjust.set_panel_roles(0b01, 0b10);
    let scene = input::PadScene::new();
    scene.set_hold(200_000);
    adjust.set_pad_scene(scene.clone());
    set.set_adjustment(adjust);
    let focus = input::PresentationFocus::new();
    set.set_presentation_focus(focus.clone());
    let key = |control, value| Packet {
        device: keyboard,
        control,
        value,
        background: false,
    };
    let mut posts = 0_u64;

    TRACK.with(|t| t.set(true));
    for round in 0..2_i64 {
        let base = round * 1_000_000_000;
        set.begin_batch(TimeUs(base));
        set.connect(keyboard, DeviceKind::Keyboard);
        set.end_batch(TimeUs(base));
        for i in 0..500_i64 {
            let t = base + 1 + i * 1_000_000;
            scene.enter(match i % 4 {
                0 => input::PadMeaning::Play,
                1 => input::PadMeaning::Closing,
                2 => input::PadMeaning::Tail,
                _ => input::PadMeaning::Leave,
            });
            set.begin_batch(TimeUs(t));
            set.packet(&key(start, 1));
            set.packet(&key(select, 1));
            set.end_batch(TimeUs(t));
            let late = if i % 3 == 0 { 100_000 } else { 300_000 };
            set.tick_presentation(TimeUs(t + late));
            posts += u64::from(set.take_pad(TimeUs(t + late)).is_some());
            set.begin_batch(TimeUs(t + 400_000));
            set.packet(&key(start, 0));
            set.packet(&key(select, 0));
            set.end_batch(TimeUs(t + 400_000));
            set.begin_batch(TimeUs(t + 500_000));
            set.packet(&key(select, 1));
            set.end_batch(TimeUs(t + 500_000));
            if i % 10 == 0 {
                focus.set(false);
                focus.set(true);
            }
            set.begin_batch(TimeUs(t + 600_000));
            set.packet(&key(select, 0));
            set.end_batch(TimeUs(t + 600_000));
            posts += u64::from(set.take_pad(TimeUs(t + 600_000)).is_some());
            while rx.pop().is_some() {}
        }
        set.begin_batch(TimeUs(base + 900_000_000));
        set.packet(&key(start, 1));
        set.disconnect(keyboard);
        set.end_batch(TimeUs(base + 900_000_000));
        assert!(set.take_pad(TimeUs(base + 999_000_000)).is_none());
        while rx.pop().is_some() {}
    }
    TRACK.with(|t| t.set(false));
    assert!(posts > 500, "{posts}");
    assert_eq!(ALLOCS.load(Ordering::Relaxed), 0);
}
