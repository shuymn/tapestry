#![deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]

use eval::ControlId;

use crate::gate::{DeviceId, Packet};

const PTR: usize = size_of::<usize>();

pub const HEADER_SIZE: usize = 8 + 2 * PTR;

pub const KEYBOARD_SIZE: usize = 16;

pub const RIM_TYPEKEYBOARD: u32 = 1;
pub const RIM_INPUTSINK: usize = 1;
pub const RI_KEY_BREAK: u16 = 1;
pub const RI_KEY_E0: u16 = 2;
pub const RI_KEY_E1: u16 = 4;
const OVERRUN_MAKE_CODE: u16 = 0xFF;
const VK_FAKE: u16 = 0xFF;

#[must_use]
pub const fn key_control(make_code: u8, flags: u16) -> ControlId {
    let prefix = if flags & RI_KEY_E1 != 0 {
        0xE100
    } else if flags & RI_KEY_E0 != 0 {
        0xE000
    } else {
        0
    };
    ControlId(prefix | make_code as u32)
}

// A window message names Pause `0x45` and NumLock `0xE045`, where Raw Input gives `0xE11D`
// and `0x45`.
#[must_use]
pub const fn window_scan_code(control: ControlId) -> u32 {
    match key_identity(control).0 {
        0xE11D => 0x45,
        0x45 => 0xE045,
        c => c,
    }
}

// Raw Input names Print Screen `0x54` with Alt held and `0xE037` without, and Pause `0xE046`
// with Ctrl.
#[must_use]
pub const fn key_identity(control: ControlId) -> ControlId {
    ControlId(match control.0 {
        0x54 => 0xE037,
        0xE046 => 0xE11D,
        0xE045 => 0x45,
        0xE0F1 => 0x71,
        0xE0F2 => 0x72,
        c => c,
    })
}

fn u16_at(bytes: &[u8], at: usize) -> Option<u16> {
    let b = bytes.get(at..at + 2)?.try_into().ok()?;
    Some(u16::from_ne_bytes(b))
}

fn u32_at(bytes: &[u8], at: usize) -> Option<u32> {
    let b = bytes.get(at..at + 4)?.try_into().ok()?;
    Some(u32::from_ne_bytes(b))
}

fn usize_at(bytes: &[u8], at: usize) -> Option<usize> {
    let b = bytes.get(at..at + PTR)?;
    let mut word = [0; PTR];
    word.copy_from_slice(b);
    Some(usize::from_ne_bytes(word))
}

// Raw Input sends fake `E0 2A` and `E0 36` shifts around Print Screen and the navigation keys,
// and a `45` with no virtual key after Pause's `E1 1D`; NumLock's `45` keeps its virtual key.
#[must_use]
pub fn decode_keyboard(block: &[u8]) -> Option<Packet> {
    if block.len() < HEADER_SIZE + KEYBOARD_SIZE || u32_at(block, 0)? != RIM_TYPEKEYBOARD {
        return None;
    }
    let device = usize_at(block, 8)?;
    let wparam = usize_at(block, 8 + PTR)?;
    let make = u16_at(block, HEADER_SIZE)?;
    let flags = u16_at(block, HEADER_SIZE + 2)?;
    let vkey = u16_at(block, HEADER_SIZE + 6)?;
    if device == 0 || make == 0 || make >= OVERRUN_MAKE_CODE {
        return None;
    }
    let e0 = flags & RI_KEY_E0 != 0;
    let fake_shift = e0 && (make == 0x2A || make == 0x36);
    let pause_tail = flags & (RI_KEY_E0 | RI_KEY_E1) == 0 && make == 0x45 && vkey == VK_FAKE;
    if fake_shift || pause_tail {
        return None;
    }
    let make = u8::try_from(make).ok()?;
    Some(Packet {
        device: DeviceId(device as u64),
        control: key_control(make, flags),
        value: i32::from(flags & RI_KEY_BREAK == 0),
        background: wparam & 0xFF == RIM_INPUTSINK,
    })
}

// `GetRawInputBuffer` starts each block at a pointer-size boundary (`NEXTRAWINPUTBLOCK`).
#[must_use]
pub const fn blocks(bytes: &[u8], count: usize) -> Blocks<'_> {
    Blocks {
        bytes,
        at: 0,
        left: count,
    }
}

#[derive(Clone, Debug)]
pub struct Blocks<'a> {
    bytes: &'a [u8],
    at: usize,
    left: usize,
}

impl<'a> Iterator for Blocks<'a> {
    type Item = &'a [u8];

    fn next(&mut self) -> Option<&'a [u8]> {
        if self.left == 0 {
            return None;
        }
        let size = u32_at(self.bytes, self.at + 4)? as usize;
        let end = self.at.checked_add(size)?;
        if size < HEADER_SIZE || end > self.bytes.len() {
            self.left = 0;
            return None;
        }
        let block = self.bytes.get(self.at..end)?;
        self.left -= 1;
        self.at = end.next_multiple_of(PTR);
        Some(block)
    }
}

pub const RIM_TYPEHID: u32 = 2;

pub const HID_HEADER_SIZE: usize = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HidBlock<'a> {
    pub device: DeviceId,
    pub background: bool,
    size: usize,
    data: &'a [u8],
}

impl<'a> HidBlock<'a> {
    pub fn reports(&self) -> impl Iterator<Item = &'a [u8]> + use<'a> {
        self.data.chunks_exact(self.size)
    }
}

#[must_use]
pub fn decode_hid(block: &[u8]) -> Option<HidBlock<'_>> {
    if u32_at(block, 0)? != RIM_TYPEHID {
        return None;
    }
    let device = usize_at(block, 8)?;
    let wparam = usize_at(block, 8 + PTR)?;
    let size = u32_at(block, HEADER_SIZE)? as usize;
    let count = u32_at(block, HEADER_SIZE + 4)? as usize;
    let start = HEADER_SIZE + HID_HEADER_SIZE;
    let end = start.checked_add(size.checked_mul(count)?)?;
    if device == 0 || size == 0 {
        return None;
    }
    Some(HidBlock {
        device: DeviceId(device as u64),
        background: wparam & 0xFF == RIM_INPUTSINK,
        size,
        data: block.get(start..end)?,
    })
}
