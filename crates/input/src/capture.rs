#![deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering};

use eval::ControlId;

use crate::gate::Packet;
use crate::hid::{AxisCap, HidProduct, wrapped};
use crate::sources::DeviceKind;

const PRESENT: u64 = 1 << 33;
const CONTROLLER: u64 = 1 << 32;

const PRODUCT: u64 = 1 << 48;
const INTERFACE: u64 = 1 << 49;

fn pack_product(p: HidProduct) -> u64 {
    let interface = p.interface.map_or(0, |i| (u64::from(i) << 32) | INTERFACE);
    u64::from(p.product_id) | (u64::from(p.vendor_id) << 16) | interface | PRODUCT
}

fn unpack_product(stored: u64) -> Option<HidProduct> {
    (stored & PRODUCT != 0).then_some(HidProduct {
        vendor_id: (stored >> 16) as u16,
        product_id: stored as u16,
        interface: (stored & INTERFACE != 0).then_some((stored >> 32) as u8),
    })
}

#[derive(Debug, Default)]
struct Slot {
    armed: AtomicBool,
    control: AtomicU64,
    product: AtomicU64,
    lower: AtomicBool,
    turn_control: AtomicU64,
    turn_wrap: AtomicU64,
    armings: AtomicU64,
    watch: AtomicU64,
    declared_min: AtomicI64,
    declared_max: AtomicI64,
    bits: AtomicU64,
    lo: AtomicI64,
    hi: AtomicI64,
    flags: AtomicU64,
}

const SEEN: u64 = 1;
const FORWARD: u64 = 1 << 1;
const BACKWARD: u64 = 1 << 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Watched {
    pub cap: AxisCap,
    pub lo: i32,
    pub hi: i32,
    pub forward: bool,
    pub backward: bool,
}

#[derive(Clone, Debug, Default)]
pub struct Capture(Arc<Slot>);

impl Capture {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub fn arm(&self) {
        self.0.armings.fetch_add(1, Ordering::Relaxed);
        self.0.control.store(0, Ordering::Relaxed);
        self.0.armed.store(true, Ordering::Release);
    }

    #[must_use]
    pub fn armings(&self) -> u64 {
        self.0.armings.load(Ordering::Relaxed)
    }

    #[must_use]
    pub fn take(&self) -> Option<(ControlId, DeviceKind)> {
        let stored = self.0.control.swap(0, Ordering::Acquire);
        if stored & PRESENT == 0 {
            return None;
        }
        self.0.armed.store(false, Ordering::Release);
        let kind = if stored & CONTROLLER == 0 {
            DeviceKind::Keyboard
        } else {
            DeviceKind::Controller
        };
        Some((ControlId(stored as u32), kind))
    }

    #[must_use]
    pub fn product(&self) -> Option<HidProduct> {
        unpack_product(self.0.product.load(Ordering::Acquire))
    }

    #[must_use]
    pub fn lower(&self) -> bool {
        self.0.lower.load(Ordering::Acquire)
    }

    pub fn set_revolution(&self, control: ControlId, wrap: u32) {
        self.0.turn_wrap.store(u64::from(wrap), Ordering::Relaxed);
        self.0
            .turn_control
            .store(u64::from(control.0) | PRESENT, Ordering::Release);
    }

    pub fn clear_revolution(&self) {
        self.0.turn_control.store(0, Ordering::Release);
    }

    #[must_use]
    pub fn revolution(&self, control: ControlId) -> Option<u32> {
        let set = self.0.turn_control.load(Ordering::Acquire);
        (set == u64::from(control.0) | PRESENT)
            .then(|| self.0.turn_wrap.load(Ordering::Relaxed) as u32)
    }

    pub fn watch(&self, control: ControlId) {
        self.0.flags.store(0, Ordering::Relaxed);
        self.0.lo.store(i64::MAX, Ordering::Relaxed);
        self.0.hi.store(i64::MIN, Ordering::Relaxed);
        self.0
            .watch
            .store(u64::from(control.0) | PRESENT, Ordering::Release);
    }

    pub fn unwatch(&self) {
        self.0.watch.store(0, Ordering::Release);
    }

    #[must_use]
    pub fn watched(&self) -> Option<ControlId> {
        let w = self.0.watch.load(Ordering::Acquire);
        (w & PRESENT != 0).then_some(ControlId(w as u32))
    }

    pub fn observe(&self, cap: &AxisCap, prev: Option<i32>, value: i32) {
        let slot = &self.0;
        slot.declared_min
            .store(i64::from(cap.min), Ordering::Relaxed);
        slot.declared_max
            .store(i64::from(cap.max), Ordering::Relaxed);
        slot.bits.store(u64::from(cap.bits), Ordering::Relaxed);
        slot.lo.fetch_min(i64::from(value), Ordering::Relaxed);
        slot.hi.fetch_max(i64::from(value), Ordering::Relaxed);
        let mut flags = SEEN;
        if let Some(prev) = prev {
            let raw = i64::from(value) - i64::from(prev);
            let field = if (1..32).contains(&cap.bits) {
                1_u32 << cap.bits
            } else {
                cap.wrap
            };
            let short = wrapped(raw, field);
            if short > 0 && raw < 0 {
                flags |= FORWARD;
            }
            if short < 0 && raw > 0 {
                flags |= BACKWARD;
            }
        }
        slot.flags.fetch_or(flags, Ordering::Release);
    }

    #[must_use]
    pub fn watch_result(&self) -> Option<Watched> {
        let slot = &self.0;
        let flags = slot.flags.load(Ordering::Acquire);
        let control = self.watched()?;
        if flags & SEEN == 0 {
            return None;
        }
        let narrow = |a: &AtomicI64| i32::try_from(a.load(Ordering::Relaxed)).unwrap_or(0);
        let (min, max) = (narrow(&slot.declared_min), narrow(&slot.declared_max));
        Some(Watched {
            cap: AxisCap {
                control,
                relative: false,
                wrap: u32::try_from(i64::from(max) - i64::from(min) + 1).unwrap_or(0),
                min,
                max,
                bits: u16::try_from(slot.bits.load(Ordering::Relaxed)).unwrap_or(0),
                signed: min < 0,
            },
            lo: narrow(&slot.lo),
            hi: narrow(&slot.hi),
            forward: flags & FORWARD != 0,
            backward: flags & BACKWARD != 0,
        })
    }

    pub fn offer(&self, packet: &Packet, kind: DeviceKind, recording_open: bool) {
        self.offer_from(packet, kind, None, recording_open);
    }

    pub fn offer_controller(
        &self,
        packet: &Packet,
        product: Option<HidProduct>,
        recording_open: bool,
    ) {
        self.offer_from(packet, DeviceKind::Controller, product, recording_open);
    }

    fn offer_from(
        &self,
        packet: &Packet,
        kind: DeviceKind,
        product: Option<HidProduct>,
        recording_open: bool,
    ) {
        if recording_open || packet.background || packet.value == 0 {
            return;
        }
        if self.0.armed.swap(false, Ordering::Acquire) {
            let kind = match kind {
                DeviceKind::Keyboard => 0,
                DeviceKind::Controller => CONTROLLER,
            };
            self.0
                .product
                .store(product.map_or(0, pack_product), Ordering::Relaxed);
            self.0.lower.store(packet.value < 0, Ordering::Relaxed);
            let stored = u64::from(packet.control.0) | kind | PRESENT;
            self.0.control.store(stored, Ordering::Release);
        }
    }
}

#[cfg(test)]
mod tests {
    use eval::ControlId;

    use super::Capture;
    use crate::gate::{DeviceId, Packet};
    use crate::hid::HidProduct;
    use crate::sources::DeviceKind;

    fn press(control: u32) -> Packet {
        Packet {
            device: DeviceId(7),
            control: ControlId(control),
            value: 1,
            background: false,
        }
    }

    #[test]
    fn capture_takes_the_first_press_after_arming() {
        let capture = Capture::new();
        capture.offer(&press(0x10), DeviceKind::Keyboard, false);
        assert_eq!(capture.take(), None, "a disarmed slot captures nothing");
        capture.arm();
        capture.offer(&press(0xE11D), DeviceKind::Keyboard, false);
        capture.offer(&press(0x2C), DeviceKind::Keyboard, false);
        assert_eq!(
            capture.take(),
            Some((ControlId(0xE11D), DeviceKind::Keyboard))
        );
        assert_eq!(capture.take(), None);
    }

    #[test]
    fn capture_skips_releases_background_and_open_recording() {
        let capture = Capture::new();
        capture.arm();
        capture.offer(
            &Packet {
                value: 0,
                ..press(0x1E)
            },
            DeviceKind::Keyboard,
            false,
        );
        capture.offer(
            &Packet {
                background: true,
                ..press(0x1F)
            },
            DeviceKind::Keyboard,
            false,
        );
        capture.offer(&press(0x20), DeviceKind::Keyboard, true);
        assert_eq!(capture.take(), None);
        capture.offer(&press(0x21), DeviceKind::Keyboard, false);
        assert_eq!(
            capture.take(),
            Some((ControlId(0x21), DeviceKind::Keyboard))
        );
    }

    #[test]
    fn capture_keeps_the_kind_and_every_control_value() {
        let capture = Capture::new();
        for (control, kind) in [
            (0, DeviceKind::Controller),
            (u32::MAX, DeviceKind::Controller),
            (0, DeviceKind::Keyboard),
            (u32::MAX, DeviceKind::Keyboard),
        ] {
            capture.arm();
            capture.offer(&press(control), kind, false);
            assert_eq!(capture.take(), Some((ControlId(control), kind)));
            assert_eq!(capture.take(), None);
        }
    }

    #[test]
    fn capture_keeps_the_controller_product() {
        let capture = Capture::new();
        for (vendor_id, product_id, interface) in [
            (0x1A2B, 0x3C4D, Some(0x5E)),
            (0xFFFF, 0, None),
            (0, 0xFFFF, Some(0xFF)),
            (0x6F70, 0x8192, Some(0)),
        ] {
            let product = HidProduct {
                vendor_id,
                product_id,
                interface,
            };
            capture.arm();
            capture.offer_controller(&press(3), Some(product), false);
            assert_eq!(capture.take(), Some((ControlId(3), DeviceKind::Controller)));
            assert_eq!(capture.product(), Some(product));
        }
        capture.arm();
        capture.offer(&press(0x1E), DeviceKind::Keyboard, false);
        assert!(capture.take().is_some());
        assert_eq!(capture.product(), None);
        capture.arm();
        capture.offer_controller(&press(4), None, false);
        assert!(capture.take().is_some());
        assert_eq!(capture.product(), None);
    }
}
