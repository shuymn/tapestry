#![deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]

use eval::ControlId;

use crate::capture::Capture;
use crate::gate::{DeviceId, Packet};
use crate::sources::SourceSet;

pub const BUTTON_PAGE: u16 = 0x09;
pub const DESKTOP_PAGE: u16 = 0x01;
pub const AXIS_USAGES: std::ops::RangeInclusive<u16> = 0x30..=0x38;

pub const MAX_BUTTON: u16 = 128;
pub const MAX_AXES: usize = 16;
pub const MAX_REPORT_IDS: usize = 16;
pub const MAX_REPORT_BYTES: usize = 4096;

#[must_use]
pub const fn button_control(usage: u16) -> ControlId {
    ControlId(usage as u32)
}

#[must_use]
pub const fn axis_control(page: u16, usage: u16) -> ControlId {
    ControlId(((page as u32) << 16) | usage as u32)
}

#[must_use]
pub const fn in_collection(control: ControlId, collection: u8) -> ControlId {
    ControlId((control.0 & 0x00FF_FFFF) | ((collection as u32) << 24))
}

#[must_use]
pub const fn is_axis(control: ControlId) -> bool {
    control.0 & 0x00FF_FFFF >= 0x1_0000
}

#[must_use]
pub const fn axis_value(raw: u32, bits: u16, signed: bool) -> i32 {
    if !signed || bits == 0 || bits >= 32 {
        return raw as i32;
    }
    let shift = 32 - bits as u32;
    ((raw << shift) as i32) >> shift
}

// A field unsigned to its full width declares its maximum as negative (0xFFFF reads -1 in 16
// bits); Windows decodes a field as signed when its declared minimum is negative.
#[must_use]
pub fn axis_cap(
    control: ControlId,
    absolute: bool,
    min: i32,
    max: i32,
    bits: u16,
) -> Option<AxisCap> {
    if !absolute {
        return Some(AxisCap {
            control,
            relative: true,
            wrap: 0,
            min: 0,
            max: 0,
            bits,
            signed: min < 0,
        });
    }
    let max = if max < min && (1..32).contains(&bits) {
        i32::try_from(max.cast_unsigned() & ((1_u32 << bits) - 1)).ok()?
    } else {
        max
    };
    let span = i64::from(max) - i64::from(min) + 1;
    let wrap = u32::try_from(span).ok().filter(|&s| s > 0)?;
    Some(AxisCap {
        control,
        relative: false,
        wrap,
        min,
        max,
        bits,
        signed: min < 0,
    })
}

#[must_use]
pub fn widened_wrap(cap: &AxisCap, lo: i32, hi: i32) -> Option<u32> {
    if cap.relative || (cap.min <= lo && hi <= cap.max) {
        return None;
    }
    let (lo, hi) = (lo.min(cap.min), hi.max(cap.max));
    (1..=cap.bits.min(31)).find_map(|k| {
        let size = 1_u32 << k;
        let (low, high) = wrap_range(cap, size)?;
        (low <= lo && hi <= high).then_some(size)
    })
}

#[must_use]
pub fn wrap_range(cap: &AxisCap, wrap: u32) -> Option<(i32, i32)> {
    if wrap == 0 {
        return None;
    }
    let low = if cap.signed { -i64::from(wrap / 2) } else { 0 };
    let high = low + i64::from(wrap) - 1;
    Some((
        i32::try_from(low).unwrap_or(i32::MIN),
        i32::try_from(high).unwrap_or(i32::MAX),
    ))
}

#[must_use]
pub fn collection_of(path: &[u16]) -> u8 {
    hex_after(path, b"&col").unwrap_or(0)
}

#[must_use]
pub fn interface_of(path: &[u16]) -> Option<u8> {
    hex_after(path, b"&mi_")
}

#[must_use]
pub fn until_nul(buf: &[u16]) -> Option<&[u16]> {
    let len = buf.iter().position(|&c| c == 0)?;
    buf.get(..len)
}

pub type Group = (u128, Option<u8>);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Placement {
    pub group: Option<Group>,
    pub collection: u8,
    pub product: Option<HidProduct>,
}

// Windows exposes each top-level collection of a controller as a device of its own.
pub fn place_collection(
    path: Option<&[u16]>,
    container: Option<u128>,
    ids: Option<(u16, u16)>,
    connected: impl IntoIterator<Item = (Option<Group>, u8)>,
) -> Placement {
    let Some(path) = path else {
        return Placement {
            group: None,
            collection: 0,
            product: None,
        };
    };
    let collection = collection_of(path);
    let interface = interface_of(path);
    let group = container.map(|c| (c, interface));
    let taken = group.is_some_and(|g| {
        connected
            .into_iter()
            .any(|(other, number)| other == Some(g) && number == collection)
    });
    Placement {
        group: group.filter(|_| !taken),
        collection,
        product: ids.map(|(vendor_id, product_id)| HidProduct {
            vendor_id,
            product_id,
            interface,
        }),
    }
}

// Raw Input handles are pointers, below 2^63; these ids sit above them.
#[must_use]
pub const fn group_device(group: Group) -> DeviceId {
    let (container, interface) = group;
    let function = match interface {
        Some(i) => (i as u64 + 1) << 48,
        None => 0,
    };
    DeviceId((container as u64 ^ (container >> 64) as u64 ^ function) | 1 << 63)
}

fn hex_after(path: &[u16], marker: &[u8]) -> Option<u8> {
    let lower = |c: u16| u8::try_from(c).map_or(0, |b| b.to_ascii_lowercase());
    path.windows(marker.len() + 2)
        .find(|w| w.iter().zip(marker).all(|(&c, &m)| lower(c) == m))
        .and_then(|w| {
            let hex = |c: u16| char::from(lower(c)).to_digit(16);
            match w {
                [.., high, low] => Some(hex(*high)? * 16 + hex(*low)?),
                _ => None,
            }
        })
        .and_then(|n| u8::try_from(n).ok())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct HidProduct {
    pub vendor_id: u16,
    pub product_id: u16,
    pub interface: Option<u8>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AxisCap {
    pub control: ControlId,
    pub relative: bool,
    pub wrap: u32,
    pub min: i32,
    pub max: i32,
    pub bits: u16,
    pub signed: bool,
}

const NO_AXIS: AxisCap = AxisCap {
    control: ControlId(0),
    relative: false,
    wrap: 0,
    min: 0,
    max: 0,
    bits: 0,
    signed: false,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ButtonGroup {
    pub report_id: u8,
    pub buttons: u128,
}

#[derive(Clone, Copy, Debug)]
pub struct HidLayout<'a> {
    pub collection: u8,
    pub axes: &'a [AxisCap],
    pub buttons: &'a [ButtonGroup],
}

#[derive(Clone, Copy, Debug)]
pub struct HidReport<'a> {
    pub id: u8,
    pub buttons: Option<&'a [u16]>,
    pub axes: &'a [Option<i32>],
}

#[must_use]
pub fn capture_travel(cap: &AxisCap) -> i64 {
    i64::from((cap.wrap / 16).max(16))
}

#[derive(Clone, Debug)]
pub struct HidDevice {
    device: DeviceId,
    collection: u8,
    caps: [AxisCap; MAX_AXES],
    n_axes: usize,
    groups: [ButtonGroup; MAX_REPORT_IDS],
    n_groups: usize,
    pressed: u128,
    values: [Option<i32>; MAX_AXES],
    travel: [i64; MAX_AXES],
    armed: u64,
    product: Option<HidProduct>,
}

impl HidDevice {
    #[must_use]
    pub fn new(device: DeviceId, layout: &HidLayout<'_>) -> Self {
        let mut caps = [NO_AXIS; MAX_AXES];
        let n_axes = layout.axes.len().min(MAX_AXES);
        #[expect(
            clippy::indexing_slicing,
            reason = "construction: `n_axes` is at most both lengths"
        )]
        caps[..n_axes].copy_from_slice(&layout.axes[..n_axes]);
        let mut groups = [ButtonGroup {
            report_id: 0,
            buttons: 0,
        }; MAX_REPORT_IDS];
        let n_groups = layout.buttons.len().min(MAX_REPORT_IDS);
        #[expect(
            clippy::indexing_slicing,
            reason = "construction: `n_groups` is at most both lengths"
        )]
        groups[..n_groups].copy_from_slice(&layout.buttons[..n_groups]);
        Self {
            device,
            collection: layout.collection,
            caps,
            n_axes,
            groups,
            n_groups,
            pressed: 0,
            values: [None; MAX_AXES],
            travel: [0; MAX_AXES],
            armed: 0,
            product: None,
        }
    }

    #[must_use]
    pub const fn with_product(mut self, product: Option<HidProduct>) -> Self {
        self.product = product;
        self
    }

    #[must_use]
    pub const fn device(&self) -> DeviceId {
        self.device
    }

    #[must_use]
    #[expect(
        clippy::indexing_slicing,
        reason = "`new` keeps `n_axes` at most MAX_AXES"
    )]
    pub fn axes(&self) -> &[AxisCap] {
        &self.caps[..self.n_axes]
    }

    fn carried(&self, id: u8) -> u128 {
        if self.n_groups == 0 {
            return !0;
        }
        self.groups
            .iter()
            .take(self.n_groups)
            .filter(|g| g.report_id == id)
            .fold(0, |bits, g| bits | g.buttons)
    }

    pub fn report(
        &mut self,
        report: &HidReport<'_>,
        background: bool,
        capture: &Capture,
        sources: &mut SourceSet,
    ) {
        if background {
            sources.background();
        }
        let recording = sources.is_recording();
        let product = self.product;
        let (device, collection) = (self.device, self.collection);
        let packet = |control, value| Packet {
            device,
            control: in_collection(control, collection),
            value,
            background,
        };
        if let Some(buttons) = report.buttons {
            let carried = self.carried(report.id);
            let now = buttons
                .iter()
                .filter(|&&u| (1..=MAX_BUTTON).contains(&u))
                .fold(0_u128, |bits, &u| bits | 1 << (u - 1))
                & carried;
            let mut changed = (now ^ self.pressed) & carried;
            self.pressed = (self.pressed & !carried) | now;
            while changed != 0 {
                let bit = changed.trailing_zeros();
                changed &= changed - 1;
                let usage = u16::try_from(bit + 1).unwrap_or(MAX_BUTTON);
                let p = packet(button_control(usage), i32::from(now >> bit & 1 == 1));
                capture.offer_controller(&p, product, recording);
                sources.packet(&p);
            }
        }
        let armed = capture.armings();
        if armed != self.armed {
            self.armed = armed;
            self.travel = [0; MAX_AXES];
        }
        let axes = report
            .axes
            .iter()
            .zip(&self.caps)
            .zip(self.values.iter_mut().zip(self.travel.iter_mut()))
            .take(self.n_axes);
        for ((value, &cap), (last, travel)) in axes {
            let Some(value) = *value else {
                continue;
            };
            sources.axis_value(device, &cap, value);
            let prev = *last;
            if !cap.relative && capture.watched() == Some(cap.control) {
                capture.observe(&cap, prev, value);
            }
            let relative = sources.axis_relative(device, &cap);
            let moved = if relative {
                i64::from(value)
            } else {
                match last.replace(value) {
                    None => 0,
                    Some(prev) if prev == value => continue,
                    Some(prev) => wrapped(
                        i64::from(value) - i64::from(prev),
                        capture.revolution(cap.control).unwrap_or(cap.wrap),
                    ),
                }
            };
            if relative && value == 0 {
                continue;
            }
            let p = packet(cap.control, value);
            sources.packet(&p);
            *travel = travel.saturating_add(moved);
            if travel.abs() >= capture_travel(&cap) {
                let value = if *travel < 0 { -1 } else { 1 };
                *travel = 0;
                let offer = Packet { value, ..p };
                capture.offer_controller(&offer, product, recording);
            }
        }
    }
}

pub trait CollectionSlot {
    fn key(&self) -> Option<u64>;
    fn state(&self) -> &HidDevice;
    fn free(&mut self);
}

pub fn remove_collection<S: CollectionSlot>(
    slots: &mut [S],
    key: u64,
    sources: &mut SourceSet,
) -> bool {
    let Some(device) = slots
        .iter()
        .find(|s| s.key() == Some(key))
        .map(|s| s.state().device())
    else {
        return false;
    };
    for s in slots
        .iter_mut()
        .filter(|s| s.key().is_some() && s.state().device() == device)
    {
        s.free();
    }
    sources.disconnect(device);
    true
}

pub fn read_report<'a>(
    report: &[u8],
    buf: &'a mut [u8],
    sources: &mut SourceSet,
) -> Option<&'a mut [u8]> {
    let Some(copy) = buf.get_mut(..report.len()) else {
        sources.input_lost();
        return None;
    };
    copy.copy_from_slice(report);
    Some(copy)
}

pub(crate) fn wrapped(d: i64, wrap: u32) -> i64 {
    if wrap == 0 {
        return d;
    }
    let wrap = i64::from(wrap);
    let d = d.rem_euclid(wrap);
    if d > wrap / 2 { d - wrap } else { d }
}
