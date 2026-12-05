//! Controller menu input (design.md "Input"): while the input thread is
//! Idle and the window has focus, the bound controls of the configured
//! controller become menu events for the select screen. They go through a
//! bounded single-producer queue to the game thread and are never
//! recorded.
//!
//! What each control does is the caller's table ([`MenuBindings`]): a
//! button press is one event (a scratch direction's also repeats, below),
//! and an axis sends one event for each whole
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
//!
//! A button bound to [`MenuEvent::Up`] or [`MenuEvent::Down`] (a scratch
//! of two buttons) repeats while held, in the keyboard's typematic shape:
//! once [`MENU_REPEAT_DELAY`] after its press, then every
//! [`MENU_REPEAT_INTERVAL`] until its release. Only the direction pressed
//! last repeats. A repeat is due on its press's grid
//! ([`MenuTap::next_due`], one of the input thread's deadlines) and sent by
//! the [`tick`](MenuTap::tick) that finds it due, one step however late,
//! stamped with the press's ingress word; whatever forgets the movement
//! counted, or a new ingress word, ends it.

#![deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]

use std::sync::Arc;
use std::sync::atomic::{AtomicI64, AtomicU64, Ordering};

use bms_model::TimeUs;
use eval::ControlId;

use crate::activity::{ActivityRecord, Ingress};
use crate::gate::{DeviceId, Packet};
use crate::hid::{AxisCap, HidProduct, wrapped};

/// Events the queue holds; one past them is dropped and counted.
pub const MENU_QUEUE: usize = 64;

/// How long a scratch's digital direction is held before its first
/// repeat (design.md "Input", menu input).
pub const MENU_REPEAT_DELAY: TimeUs = TimeUs(400_000);

/// The time between a held direction's repeats after the first (design.md
/// "Input", menu input): the digital scratch's adjustment repeat period.
pub const MENU_REPEAT_INTERVAL: TimeUs = TimeUs(50_000);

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

/// The direction that repeats while held.
#[derive(Clone, Copy, Debug)]
struct Repeat {
    /// The held button.
    control: ControlId,
    /// What it sends.
    event: MenuEvent,
    /// When it was pressed: its batch's receive time.
    pressed: TimeUs,
    /// The next repeat's deadline, on the press's grid.
    next: TimeUs,
    /// The ingress word of its press, which every repeat carries.
    stamp: Ingress,
}

impl Repeat {
    /// The first deadline of the press's grid after `at`.
    fn after(&self, at: TimeUs) -> TimeUs {
        let first = self.pressed.0.saturating_add(MENU_REPEAT_DELAY.0);
        let k = at.0.saturating_sub(first).max(0) / MENU_REPEAT_INTERVAL.0 + 1;
        TimeUs(first.saturating_add(k.saturating_mul(MENU_REPEAT_INTERVAL.0)))
    }
}

/// The input thread's end: the bindings, each axis's movement so far, the
/// held direction's repeat, and the queue.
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
    /// The direction repeating while held, if any.
    repeat: Option<Repeat>,
    queue: rtrb::Producer<(MenuEvent, Option<u8>, Ingress, TimeUs)>,
    dropped: Arc<AtomicU64>,
    /// The receiver's bound ([`MenuReceiver::refuse_until`]).
    refused_until: Arc<AtomicI64>,
    /// The record whose ingress word each event is stamped with as it is
    /// sent ([`set_activity`](Self::set_activity)).
    activity: Option<Arc<ActivityRecord>>,
}

/// The game thread's end of the queue.
#[derive(Debug)]
pub struct MenuReceiver {
    queue: rtrb::Consumer<(MenuEvent, Option<u8>, Ingress, TimeUs)>,
    dropped: Arc<AtomicU64>,
    /// Events observed at or before it are refused as they are sent, and
    /// not counted; `i64::MIN`: none.
    refused_until: Arc<AtomicI64>,
}

/// A tap for `bindings` and its receiver; the queue holds
/// [`MENU_QUEUE`] events. It allocates; nothing does after it.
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
        self.repeat = None;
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
            // It may hide a release: the repeat ends.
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
                    // The latest direction pressed repeats.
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
        self.send(event, count, stamp, at);
    }

    /// The input thread woke at `at` on the batch clock: a held direction
    /// whose repeat is due sends one step stamped `at` with its press's
    /// ingress word, however many deadlines have passed, and its next
    /// deadline is the first of its grid after `at`. Its repeat ends,
    /// sending nothing, once the ingress word is no longer its press's.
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

    /// When a held direction's next repeat is due on the batch clock, while
    /// the menu is active; `None` for none.
    #[must_use]
    pub fn next_due(&self) -> Option<TimeUs> {
        self.repeat.filter(|_| self.active).map(|r| r.next)
    }

    /// The ingress word events are stamped with now.
    fn stamp(&self) -> Ingress {
        self.activity
            .as_ref()
            .map_or(Ingress::INITIAL, |r| r.ingress())
    }

    /// Sends `event` `count` times under `stamp`; those past the queue's
    /// room are dropped and counted. An event observed at or before the
    /// receiver's bound ([`MenuReceiver::refuse_until`]) is refused, and
    /// not counted.
    fn send(&mut self, event: MenuEvent, count: u64, stamp: Ingress, at: TimeUs) {
        // After the batch's time was read: a bound lifted before a reading
        // the event postdates is seen lifted (`refuse_until`).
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

    /// From now on, events observed at or before `at` are refused as they
    /// are sent and not counted as dropped (`TimeUs(i64::MIN)`: none is,
    /// `TimeUs(i64::MAX)`: all are): the reader drops them anyway. The tap
    /// reads the bound after the event's time, and the store is
    /// sequentially consistent, so an event observed after a clock reading
    /// taken once this returns is judged by this bound or a later one.
    pub fn refuse_until(&self, at: TimeUs) {
        self.refused_until.store(at.0, Ordering::SeqCst);
    }

    /// Drops the events at the queue's front observed at or before `at`.
    pub fn drop_until(&mut self, at: TimeUs) {
        while self.queue.peek().is_ok_and(|e| e.3.0 <= at.0) {
            let _ = self.queue.pop();
        }
    }
}
