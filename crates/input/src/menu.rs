#![deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]

use std::sync::Arc;
use std::sync::atomic::{AtomicI64, AtomicU64, Ordering};

use bms_model::TimeUs;
use eval::ControlId;

use crate::activity::{ActivityRecord, Ingress};
use crate::gate::{DeviceId, Packet};
use crate::hid::{AxisCap, HidProduct, wrapped};

pub const MENU_QUEUE: usize = 64;

pub const MENU_REPEAT_DELAY: TimeUs = TimeUs(400_000);

pub const MENU_REPEAT_INTERVAL: TimeUs = TimeUs(50_000);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MenuEvent {
    Key(u8),
    Up,
    Down,
}

impl MenuEvent {
    #[must_use]
    pub const fn is_white(self) -> bool {
        matches!(self, Self::Key(n) if n % 2 == 1)
    }

    #[must_use]
    pub const fn is_black(self) -> bool {
        matches!(self, Self::Key(n) if n % 2 == 0)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MenuAction {
    Press(MenuEvent),
    Turn {
        forward: MenuEvent,
        backward: MenuEvent,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MenuBindings {
    pub product: HidProduct,
    pub controls: Vec<(ControlId, MenuAction)>,
    pub step: u32,
    pub relative: Option<bool>,
    pub wrap: Option<u32>,
}

#[derive(Debug)]
struct Bound {
    control: ControlId,
    action: MenuAction,
    travel: i64,
    last: Option<i32>,
}

#[derive(Clone, Copy, Debug)]
struct Repeat {
    control: ControlId,
    event: MenuEvent,
    pressed: TimeUs,
    next: TimeUs,
    stamp: Ingress,
}

impl Repeat {
    fn after(&self, at: TimeUs) -> TimeUs {
        let first = self.pressed.0.saturating_add(MENU_REPEAT_DELAY.0);
        let k = at.0.saturating_sub(first).max(0) / MENU_REPEAT_INTERVAL.0 + 1;
        TimeUs(first.saturating_add(k.saturating_mul(MENU_REPEAT_INTERVAL.0)))
    }
}

#[derive(Debug)]
pub struct MenuTap {
    product: HidProduct,
    controls: Vec<Bound>,
    step: i64,
    relative: Option<bool>,
    wrap: Option<u32>,
    counting: Option<DeviceId>,
    active: bool,
    sent: bool,
    panel: Option<u8>,
    repeat: Option<Repeat>,
    queue: rtrb::Producer<(MenuEvent, Option<u8>, Ingress, TimeUs)>,
    dropped: Arc<AtomicU64>,
    refused_until: Arc<AtomicI64>,
    activity: Option<Arc<ActivityRecord>>,
}

#[derive(Debug)]
pub struct MenuReceiver {
    queue: rtrb::Consumer<(MenuEvent, Option<u8>, Ingress, TimeUs)>,
    dropped: Arc<AtomicU64>,
    refused_until: Arc<AtomicI64>,
}

#[must_use]
pub fn menu_queue(bindings: MenuBindings) -> (MenuTap, MenuReceiver) {
    let (producer, consumer) = rtrb::RingBuffer::new(MENU_QUEUE);
    let dropped = Arc::new(AtomicU64::new(0));
    let refused_until = Arc::new(AtomicI64::new(i64::MIN));
    (
        MenuTap {
            product: bindings.product,
            controls: bindings
                .controls
                .into_iter()
                .map(|(control, action)| Bound {
                    control,
                    action,
                    travel: 0,
                    last: None,
                })
                .collect(),
            step: i64::from(bindings.step.max(1)),
            relative: bindings.relative,
            wrap: bindings.wrap,
            counting: None,
            active: false,
            sent: false,
            panel: None,
            repeat: None,
            queue: producer,
            dropped: Arc::clone(&dropped),
            refused_until: Arc::clone(&refused_until),
            activity: None,
        },
        MenuReceiver {
            queue: consumer,
            dropped,
            refused_until,
        },
    )
}

impl MenuTap {
    pub fn set_active(&mut self, active: bool) {
        if self.active && !active {
            self.reset();
        }
        self.active = active;
    }

    pub fn set_activity(&mut self, record: Arc<ActivityRecord>) {
        self.activity = Some(record);
    }

    pub fn set_panel(&mut self, panel: Option<usize>) {
        self.panel = panel.and_then(|p| u8::try_from(p).ok());
    }

    #[must_use]
    pub const fn is_active(&self) -> bool {
        self.active
    }

    #[must_use]
    pub const fn product(&self) -> HidProduct {
        self.product
    }

    fn reset(&mut self) {
        self.counting = None;
        self.repeat = None;
        for b in &mut self.controls {
            b.travel = 0;
            b.last = None;
        }
    }

    pub fn removed(&mut self, device: DeviceId) {
        if self.counting == Some(device) {
            self.reset();
        }
    }

    pub fn take_sent(&mut self) -> bool {
        std::mem::take(&mut self.sent)
    }

    pub fn offer(&mut self, packet: &Packet, axis: Option<&AxisCap>, at: TimeUs) {
        if !self.active {
            return;
        }
        if packet.background {
            if let Some(b) = self
                .controls
                .iter_mut()
                .find(|b| b.control == packet.control)
            {
                b.last = None;
            }
            if self.repeat.is_some_and(|r| r.control == packet.control) {
                self.repeat = None;
            }
            return;
        }
        if self.counting != Some(packet.device) {
            self.reset();
            self.counting = Some(packet.device);
        }
        let (step, relative, wrap) = (self.step, self.relative, self.wrap);
        let stamp = self.stamp();
        let Some(b) = self
            .controls
            .iter_mut()
            .find(|b| b.control == packet.control)
        else {
            return;
        };
        let (event, count) = match (b.action, axis) {
            (MenuAction::Press(event), None) => {
                let pressed = packet.value != 0;
                if pressed && matches!(event, MenuEvent::Up | MenuEvent::Down) {
                    self.repeat = Some(Repeat {
                        control: packet.control,
                        event,
                        pressed: at,
                        next: TimeUs(at.0.saturating_add(MENU_REPEAT_DELAY.0)),
                        stamp,
                    });
                } else if !pressed && self.repeat.is_some_and(|r| r.control == packet.control) {
                    self.repeat = None;
                }
                (event, u64::from(pressed))
            }
            (MenuAction::Turn { forward, backward }, Some(cap)) => {
                let value = i64::from(packet.value);
                let moved = if relative.unwrap_or(cap.relative) {
                    value
                } else {
                    let wrap = wrap.unwrap_or(if cap.relative { 0 } else { cap.wrap });
                    let prev = b.last.replace(packet.value);
                    prev.map_or(0, |p| wrapped(value - i64::from(p), wrap))
                };
                if moved.signum() * b.travel.signum() < 0 {
                    b.travel = 0;
                }
                b.travel = b.travel.saturating_add(moved);
                let steps = b.travel / step;
                b.travel -= steps * step;
                let event = if steps > 0 { forward } else { backward };
                (event, steps.unsigned_abs())
            }
            _ => return,
        };
        self.send(event, count, stamp, at);
    }

    pub fn tick(&mut self, at: TimeUs) {
        if !self.active {
            return;
        }
        let Some(r) = self.repeat else {
            return;
        };
        if self.stamp() != r.stamp {
            self.repeat = None;
            return;
        }
        if at < r.next {
            return;
        }
        self.repeat = Some(Repeat {
            next: r.after(at),
            ..r
        });
        self.send(r.event, 1, r.stamp, at);
    }

    #[must_use]
    pub fn next_due(&self) -> Option<TimeUs> {
        self.repeat.filter(|_| self.active).map(|r| r.next)
    }

    fn stamp(&self) -> Ingress {
        self.activity
            .as_ref()
            .map_or(Ingress::INITIAL, |r| r.ingress())
    }

    fn send(&mut self, event: MenuEvent, count: u64, stamp: Ingress, at: TimeUs) {
        let bound = self.refused_until.load(Ordering::SeqCst);
        if bound != i64::MIN && at.0 <= bound {
            return;
        }
        let room = self.queue.slots() as u64;
        let mut over = count.saturating_sub(room);
        for _ in 0..count.min(room) {
            if self.queue.push((event, self.panel, stamp, at)).is_ok() {
                self.sent = true;
            } else {
                over += 1;
            }
        }
        if over > 0 {
            self.dropped.fetch_add(over, Ordering::Relaxed);
        }
    }
}

impl MenuReceiver {
    pub fn pop(&mut self) -> Option<MenuEvent> {
        self.pop_panel().map(|(event, _)| event)
    }

    pub fn pop_panel(&mut self) -> Option<(MenuEvent, Option<usize>)> {
        self.pop_stamped()
            .map(|(event, panel, _, _)| (event, panel))
    }

    pub fn pop_stamped(&mut self) -> Option<(MenuEvent, Option<usize>, Ingress, TimeUs)> {
        self.queue
            .pop()
            .ok()
            .map(|(event, panel, stamp, at)| (event, panel.map(usize::from), stamp, at))
    }

    #[must_use]
    pub fn dropped(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
    }

    pub fn refuse_until(&self, at: TimeUs) {
        self.refused_until.store(at.0, Ordering::SeqCst);
    }

    pub fn drop_until(&mut self, at: TimeUs) {
        while self.queue.peek().is_ok_and(|e| e.3.0 <= at.0) {
            let _ = self.queue.pop();
        }
    }
}
