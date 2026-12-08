#![cfg_attr(not(any(test, feature = "std")), no_std)]
#![forbid(unsafe_code)]
#![deny(
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss
)]

pub mod boot;
#[cfg(feature = "std")]
pub mod clock;
#[cfg(feature = "std")]
pub mod contract;
pub mod device;
#[cfg(feature = "std")]
pub mod evidence;
pub mod faults;
#[cfg(feature = "std")]
pub mod hid;
pub mod keys;
pub mod lease;
#[cfg(feature = "std")]
pub mod matcher;
pub mod mode;
pub mod panel;
pub mod protocol;
#[cfg(feature = "std")]
pub mod provenance;
pub mod report;
pub mod revoke;
pub mod schedule;
pub mod trace;
pub mod uf2;
pub mod wrap;

// pid.codes' test product ids are only for devices never distributed.
pub const VID: u16 = 0x1209;
pub const PID: u16 = 0x0001;
pub const KEYBOARD_INTERFACE: u8 = 0;
pub const PAD_INTERFACE: u8 = 1;
pub const LINK_INTERFACE: u8 = 2;
