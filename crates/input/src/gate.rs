#![deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use eval::ControlId;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct DeviceId(pub u64);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Packet {
    pub device: DeviceId,
    pub control: ControlId,
    pub value: i32,
    pub background: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Admit {
    Record,
    Reject,
}

#[derive(Clone, Debug)]
pub struct FocusLatch(Arc<AtomicBool>);

impl FocusLatch {
    pub fn latch(&self) {
        self.0.store(true, Ordering::Release);
    }
}

#[derive(Debug)]
pub struct FocusGate {
    latch: Arc<AtomicBool>,
    tripped: bool,
}

impl Default for FocusGate {
    fn default() -> Self {
        Self::new()
    }
}

impl FocusGate {
    #[must_use]
    pub fn new() -> Self {
        Self {
            latch: Arc::new(AtomicBool::new(false)),
            tripped: false,
        }
    }

    #[must_use]
    pub fn handle(&self) -> FocusLatch {
        FocusLatch(Arc::clone(&self.latch))
    }

    pub fn latch(&self) {
        self.latch.store(true, Ordering::Release);
    }

    pub fn check(&mut self) -> bool {
        if self.latch.load(Ordering::Acquire) {
            self.tripped = true;
        }
        !self.tripped
    }

    pub fn background(&mut self) {
        self.latch();
        self.tripped = true;
    }

    pub fn admit(&mut self, packet: &Packet) -> Admit {
        if packet.background {
            self.background();
        }
        if self.tripped {
            Admit::Reject
        } else {
            Admit::Record
        }
    }

    #[must_use]
    pub const fn is_tripped(&self) -> bool {
        self.tripped
    }

    pub fn reset(&mut self) {
        self.latch.store(false, Ordering::Release);
        self.tripped = false;
    }
}

#[cfg(test)]
mod tests {
    use eval::ControlId;

    use super::{Admit, DeviceId, FocusGate, Packet};

    #[test]
    fn latch_from_another_thread_trips_at_the_next_check_until_reset() {
        let mut gate = FocusGate::new();
        let packet = Packet {
            device: DeviceId(2),
            control: ControlId(9),
            value: 1,
            background: false,
        };
        let handle = gate.handle();
        std::thread::spawn(move || handle.latch()).join().unwrap();
        assert_eq!(gate.admit(&packet), Admit::Record);
        assert!(!gate.check());
        assert_eq!(gate.admit(&packet), Admit::Reject);
        gate.reset();
        assert!(gate.check());
        assert_eq!(gate.admit(&packet), Admit::Record);
    }
}
