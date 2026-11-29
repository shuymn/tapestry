//! Controller menu input (design.md "Input"): while the input thread is
//! Idle and the window has focus, the bound controls of the configured
//! controller become menu events for the select screen. They go through a
//! bounded single-producer queue to the game thread and are never
//! recorded.
//!
//! What each control does is the caller's table ([`MenuBindings`]): a
//! button press is one event, and an axis sends one event for each whole
//! `step` of movement in one direction, taken the short way round its
//! revolution as play converts it (the revolution and whether it is
//! relative as `device.toml` sets them, else as the device declares
//! them); the remainder counts toward the next event, and the count starts
//! again when the direction changes. A packet received in the background,
//! any packet while the menu is not [`active`](MenuTap::set_active), and a
//! packet of any other device never reach the queue. Turning the menu off,
//! another device sending, or the device's removal forgets the movement
//! counted and every axis's position, so the next report of an axis only
//! says where it is; a background report of an axis forgets its position
//! the same way, so movement made in the background never counts.

#![deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use bms_model::TimeUs;
use eval::ControlId;

use crate::activity::{ActivityRecord, Ingress};
use crate::gate::{DeviceId, Packet};
use crate::hid::{AxisCap, HidProduct, wrapped};

/// Events the queue holds; one past them is dropped and counted.
pub const MENU_QUEUE: usize = 64;

/// What a menu control does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MenuEvent {
    /// Lane key `n` (1 to 7) was pressed: what it does is each menu's
    /// (the white keys, odd, confirm and the black keys, even, go back on
    /// most; the select screen's option panels tell each key apart).
    Key(u8),
    /// Move the cursor up one line.
    Up,
    /// Move the cursor down one line.
    Down,
}

impl MenuEvent {
    /// Whether it is a white key's press: keys 1, 3, 5 and 7.
    #[must_use]
    pub const fn is_white(self) -> bool {
        matches!(self, Self::Key(n) if n % 2 == 1)
    }

    /// Whether it is a black key's press: keys 2, 4 and 6.
    #[must_use]
    pub const fn is_black(self) -> bool {
        matches!(self, Self::Key(n) if n % 2 == 0)
    }
}

/// What one bound control sends.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MenuAction {
    /// A button: each press sends the event.
    Press(MenuEvent),
    /// An axis: each `step` of movement toward higher values sends
    /// `forward`, toward lower values `backward`.
    Turn {
        /// The event of movement toward higher values.
        forward: MenuEvent,
        /// The event of movement toward lower values.
        backward: MenuEvent,
    },
}

/// The controls that send menu events, of one controller model.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MenuBindings {
    /// The controller: the first connected unit of this model and function
    /// sends them, as the first one plays.
    pub product: HidProduct,
    /// Each control and what it sends.
    pub controls: Vec<(ControlId, MenuAction)>,
    /// The movement of an axis that sends one event, at least 1.
    pub step: u32,
    /// Whether the axes report movement rather than position, when set
    /// (`device.toml`); else as each declares.
    pub relative: Option<bool>,
    /// The values in an absolute axis's revolution, 0 if it does not wrap,
    /// when set (`device.toml`); else its declared range.
    pub wrap: Option<u32>,
}

/// One bound control and what is counted for it.
#[derive(Debug)]
struct Bound {
    control: ControlId,
    action: MenuAction,
    /// An axis's movement toward its next event.
    travel: i64,
    /// An absolute axis's last position; `None` until it reports.
    last: Option<i32>,
}

/// The input thread's end: the bindings, each axis's movement so far, and
/// the queue.
#[derive(Debug)]
pub struct MenuTap {
    product: HidProduct,
    controls: Vec<Bound>,
    step: i64,
    relative: Option<bool>,
    wrap: Option<u32>,
    /// The device whose movement is counted.
    counting: Option<DeviceId>,
    active: bool,
    /// Events queued since [`take_sent`](Self::take_sent).
    sent: bool,
    /// The panel the held START and SELECT open as packets are offered
    /// ([`set_panel`](Self::set_panel)), sent with each event.
    panel: Option<u8>,
    queue: rtrb::Producer<(MenuEvent, Option<u8>, Ingress, TimeUs)>,
    dropped: Arc<AtomicU64>,
    /// The record whose ingress word each event is stamped with as it is
    /// sent ([`set_activity`](Self::set_activity)).
    activity: Option<Arc<ActivityRecord>>,
}

/// The game thread's end of the queue.
#[derive(Debug)]
pub struct MenuReceiver {
    queue: rtrb::Consumer<(MenuEvent, Option<u8>, Ingress, TimeUs)>,
    dropped: Arc<AtomicU64>,
}

/// A tap for `bindings` and its receiver; the queue holds
/// [`MENU_QUEUE`] events. It allocates; nothing does after it.
#[must_use]
pub fn menu_queue(bindings: MenuBindings) -> (MenuTap, MenuReceiver) {
    let (producer, consumer) = rtrb::RingBuffer::new(MENU_QUEUE);
    let dropped = Arc::new(AtomicU64::new(0));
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
            queue: producer,
            dropped: Arc::clone(&dropped),
            activity: None,
        },
        MenuReceiver {
            queue: consumer,
            dropped,
        },
    )
}

impl MenuTap {
    /// Whether packets become menu events: set at each boundary, true only
    /// while the thread is Idle and the window has focus. Turning it off
    /// forgets the movement counted.
    pub fn set_active(&mut self, active: bool) {
        if self.active && !active {
            self.reset();
        }
        self.active = active;
    }

    /// Each event is stamped from here with `record`'s ingress word as it
    /// is sent (design.md "Play Lifecycle", the decision screen), which the
    /// game thread validates where it takes the event; without one, with
    /// [`Ingress::INITIAL`].
    pub fn set_activity(&mut self, record: Arc<ActivityRecord>) {
        self.activity = Some(record);
    }

    /// The panel START and SELECT open as they are held now (`None`:
    /// neither held), sent with the events from here: the select screen
    /// drops every event under a panel (design.md "Input", Menu input).
    pub fn set_panel(&mut self, panel: Option<usize>) {
        self.panel = panel.and_then(|p| u8::try_from(p).ok());
    }

    /// Whether packets become menu events now.
    #[must_use]
    pub const fn is_active(&self) -> bool {
        self.active
    }

    /// The controller model the bindings belong to.
    #[must_use]
    pub const fn product(&self) -> HidProduct {
        self.product
    }

    fn reset(&mut self) {
        self.counting = None;
        for b in &mut self.controls {
            b.travel = 0;
            b.last = None;
        }
    }

    /// `device` was removed: what was counted for it is forgotten, so a
    /// reconnection starts from nothing.
    pub fn removed(&mut self, device: DeviceId) {
        if self.counting == Some(device) {
            self.reset();
        }
    }

    /// Whether an event was queued since the last call; clears it.
    pub fn take_sent(&mut self) -> bool {
        std::mem::take(&mut self.sent)
    }

    /// One packet of the configured controller's first unit, with the
    /// axis's capability (`None` for a button). Sends what its binding
    /// says, if the menu is active and the packet was received in the
    /// foreground. A background report of an axis sends nothing and makes
    /// its position unknown, so movement made in the background never
    /// counts: the next foreground report only says where it is.
    /// `at` is the batch's receive time, which each event carries as the
    /// time its press was observed.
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
            return;
        }
        if self.counting != Some(packet.device) {
            self.reset();
            self.counting = Some(packet.device);
        }
        let (step, relative, wrap) = (self.step, self.relative, self.wrap);
        let Some(b) = self
            .controls
            .iter_mut()
            .find(|b| b.control == packet.control)
        else {
            return;
        };
        let (event, count) = match (b.action, axis) {
            (MenuAction::Press(event), None) => (event, u64::from(packet.value != 0)),
            (MenuAction::Turn { forward, backward }, Some(cap)) => {
                let value = i64::from(packet.value);
                let moved = if relative.unwrap_or(cap.relative) {
                    value
                } else {
                    // As play converts it: the revolution set, else the
                    // declared one, else none.
                    let wrap = wrap.unwrap_or(if cap.relative { 0 } else { cap.wrap });
                    let prev = b.last.replace(packet.value);
                    prev.map_or(0, |p| wrapped(value - i64::from(p), wrap))
                };
                if moved.signum() * b.travel.signum() < 0 {
                    b.travel = 0;
                }
                b.travel = b.travel.saturating_add(moved);
                // Every whole step sends; the remainder counts on.
                let steps = b.travel / step;
                b.travel -= steps * step;
                let event = if steps > 0 { forward } else { backward };
                (event, steps.unsigned_abs())
            }
            // A button bound as an axis or the other way round sends
            // nothing.
            _ => return,
        };
        self.send(event, count, at);
    }

    /// Sends `event` `count` times; those past the queue's room are
    /// dropped and counted.
    fn send(&mut self, event: MenuEvent, count: u64, at: TimeUs) {
        let room = self.queue.slots() as u64;
        let mut over = count.saturating_sub(room);
        let stamp = self
            .activity
            .as_ref()
            .map_or(Ingress::INITIAL, |r| r.ingress());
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
    /// Takes the oldest event.
    pub fn pop(&mut self) -> Option<MenuEvent> {
        self.pop_panel().map(|(event, _)| event)
    }

    /// Takes the oldest event with the panel START and SELECT opened as it
    /// was sent ([`MenuTap::set_panel`]).
    pub fn pop_panel(&mut self) -> Option<(MenuEvent, Option<usize>)> {
        self.pop_stamped()
            .map(|(event, panel, _, _)| (event, panel))
    }

    /// [`pop_panel`](Self::pop_panel), with the ingress word the event was
    /// sent under ([`MenuTap::set_activity`]) and the time its press was
    /// observed (its batch's receive time).
    pub fn pop_stamped(&mut self) -> Option<(MenuEvent, Option<usize>, Ingress, TimeUs)> {
        self.queue
            .pop()
            .ok()
            .map(|(event, panel, stamp, at)| (event, panel.map(usize::from), stamp, at))
    }

    /// Events dropped so far because the queue was full.
    #[must_use]
    pub fn dropped(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
    }
}
