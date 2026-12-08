#![deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use bms_model::TimeUs;
use eval::ControlId;

use crate::activity::{ActivityRecord, Ingress, SectionValue};
use crate::hid::{HidProduct, wrapped};
use crate::pad::{PadHold, PadPost, PadScene};
use crate::sources::DeviceKind;

pub const ADJUST_QUEUE: usize = 1024;
pub const MAX_TAPPED: usize = 128;
pub const RESERVED: usize = 5;
pub const WINDOW_KEYS: usize = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TapControl {
    Key(ControlId),
    Controller {
        product: HidProduct,
        control: ControlId,
    },
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AdjustmentBindings {
    pub controls: Vec<(TapControl, u8)>,
    pub latched: u128,
    pub wrap: Option<u32>,
    pub repeating: u128,
    pub repeat_us: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum TapError {
    #[error("{0} tapped controls exceed the limit of {MAX_TAPPED}")]
    TooMany(usize),
    #[error("tapped control number {0} is not below {MAX_TAPPED}")]
    Number(u8),
    #[error("a tapped control is listed twice")]
    Duplicate,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TapEvent {
    Press(u8),
    Release(u8),
    Repeat(u8),
    Axis {
        control: u8,
        delta: i64,
        revolution: u32,
    },
    Tick,
    Lost,
    Resync {
        held: u128,
        verified: bool,
    },
    Opened {
        generation: u32,
        origin: TimeUs,
    },
    Fence(u64),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TapObservation {
    pub at: TimeUs,
    pub seq: u64,
    pub event: TapEvent,
    pub ingress: Ingress,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Hold {
    pub held: bool,
    pub presses: u64,
    pub unverified: bool,
}

#[derive(Clone, Debug)]
pub struct HoldLatch(Arc<AtomicU64>);

impl HoldLatch {
    #[must_use]
    pub fn read(&self) -> Hold {
        let v = self.0.load(Ordering::Acquire);
        Hold {
            held: v & 1 != 0,
            unverified: v & 2 != 0,
            presses: v >> 2,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Panels {
    pub start: bool,
    pub select: bool,
    pub generation: u64,
}

impl Panels {
    #[must_use]
    pub const fn open(self) -> Option<usize> {
        match (self.start, self.select) {
            (true, false) => Some(0),
            (false, true) => Some(1),
            (true, true) => Some(2),
            (false, false) => None,
        }
    }
}

#[derive(Clone, Debug)]
pub struct PanelLevel(Arc<AtomicU64>);

impl PanelLevel {
    #[must_use]
    pub fn read(&self) -> Panels {
        let v = self.0.load(Ordering::Acquire);
        Panels {
            start: v & 1 != 0,
            select: v & 2 != 0,
            generation: v >> 2,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GatePhase {
    Idle,
    Armed,
    Committed,
    Cancelled,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GateState {
    pub generation: u32,
    pub phase: GatePhase,
}

#[derive(Clone, Debug)]
pub struct StartGate(Arc<AtomicU64>);

impl Default for StartGate {
    fn default() -> Self {
        Self::new()
    }
}

impl StartGate {
    #[must_use]
    pub fn new() -> Self {
        Self(Arc::new(AtomicU64::new(0)))
    }

    const fn word(generation: u32, phase: GatePhase) -> u64 {
        let code = match phase {
            GatePhase::Idle => 0,
            GatePhase::Armed => 1,
            GatePhase::Committed => 2,
            GatePhase::Cancelled => 3,
        };
        ((generation as u64) << 2) | code
    }

    fn decode(v: u64) -> GateState {
        GateState {
            generation: u32::try_from(v >> 2).unwrap_or(u32::MAX),
            phase: match v & 3 {
                0 => GatePhase::Idle,
                1 => GatePhase::Armed,
                2 => GatePhase::Committed,
                _ => GatePhase::Cancelled,
            },
        }
    }

    #[must_use]
    pub fn state(&self) -> GateState {
        Self::decode(self.0.load(Ordering::Acquire))
    }

    pub fn arm(&self, generation: u32) {
        self.0
            .store(Self::word(generation, GatePhase::Armed), Ordering::Release);
    }

    pub fn commit(&self, generation: u32) -> bool {
        self.0
            .compare_exchange(
                Self::word(generation, GatePhase::Armed),
                Self::word(generation, GatePhase::Committed),
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .is_ok()
    }

    pub fn cancel(&self) -> Option<u32> {
        let v = self.0.load(Ordering::Acquire);
        let state = Self::decode(v);
        if state.phase != GatePhase::Armed {
            return None;
        }
        self.0
            .compare_exchange(
                v,
                Self::word(state.generation, GatePhase::Cancelled),
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .is_ok()
            .then_some(state.generation)
    }

    pub fn disarm(&self) {
        let generation = self.state().generation;
        self.0
            .store(Self::word(generation, GatePhase::Idle), Ordering::Release);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WindowKeyEvent {
    Press,
    Repeat,
    Release,
}

#[derive(Debug, Default)]
struct WindowKeyShared {
    word: AtomicU64,
}

const OVERFLOW: u64 = 1 << 2;

const ACK_TRIES: u32 = 4;

const fn held_keys(word: u64) -> u8 {
    (word & 3) as u8
}

impl WindowKeyShared {
    fn held(&self) -> u8 {
        held_keys(self.word.load(Ordering::Acquire))
    }

    fn acknowledge(&self, mut between: impl FnMut()) -> Option<u8> {
        for _ in 0..ACK_TRIES {
            let w = self.word.load(Ordering::Acquire);
            between();
            if self
                .word
                .compare_exchange(w, w & !OVERFLOW, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
            {
                return Some(held_keys(w));
            }
        }
        None
    }
}

#[derive(Debug)]
pub struct WindowKeys {
    queue: rtrb::Producer<(u8, WindowKeyEvent, Option<Ingress>)>,
    shared: Arc<WindowKeyShared>,
}

#[derive(Debug)]
pub struct WindowKeyReceiver {
    queue: rtrb::Consumer<(u8, WindowKeyEvent, Option<Ingress>)>,
    shared: Arc<WindowKeyShared>,
}

#[must_use]
pub fn window_keys() -> (WindowKeys, WindowKeyReceiver) {
    let (producer, consumer) = rtrb::RingBuffer::new(WINDOW_KEYS);
    let shared = Arc::new(WindowKeyShared::default());
    (
        WindowKeys {
            queue: producer,
            shared: Arc::clone(&shared),
        },
        WindowKeyReceiver {
            queue: consumer,
            shared,
        },
    )
}

impl WindowKeys {
    pub fn key(&mut self, key: u8, event: WindowKeyEvent, synthetic: bool) -> bool {
        self.queue_key(key, event, synthetic, None)
    }

    pub fn key_stamped(
        &mut self,
        key: u8,
        event: WindowKeyEvent,
        synthetic: bool,
        stamp: Ingress,
    ) -> bool {
        self.queue_key(key, event, synthetic, Some(stamp))
    }

    fn queue_key(
        &mut self,
        key: u8,
        event: WindowKeyEvent,
        synthetic: bool,
        stamp: Option<Ingress>,
    ) -> bool {
        let bit = 1_u64 << (key & 1);
        let changed = |w: u64| {
            let held = match event {
                WindowKeyEvent::Press | WindowKeyEvent::Repeat => (w & 3) | bit,
                WindowKeyEvent::Release => (w & 3) & !bit,
            };
            Some(((w >> 8).wrapping_add(1) << 8) | (w & OVERFLOW) | held)
        };
        let before = self
            .shared
            .word
            .try_update(Ordering::AcqRel, Ordering::Acquire, changed)
            .unwrap_or(0);
        if synthetic || before & OVERFLOW != 0 {
            return false;
        }
        if self.queue.push((key & 1, event, stamp)).is_ok() {
            return true;
        }
        self.shared.word.fetch_or(OVERFLOW, Ordering::AcqRel);
        false
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Change {
    Press(u8),
    Event(u8),
    Loss,
    Held,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Marker {
    Recovery { lost: bool },
    Opened { generation: u32, origin: TimeUs },
    Fence(u64),
}

impl Marker {
    const fn slots(self) -> usize {
        match self {
            Self::Recovery { lost: true } => 2,
            _ => 1,
        }
    }

    const fn same_kind(self, other: Self) -> bool {
        matches!(
            (self, other),
            (Self::Recovery { .. }, Self::Recovery { .. })
                | (Self::Opened { .. }, Self::Opened { .. })
                | (Self::Fence(_), Self::Fence(_))
        )
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct Owed {
    entries: [Option<Marker>; 4],
}

impl Owed {
    fn is_empty(&self) -> bool {
        self.entries[0].is_none()
    }

    fn front(&self) -> Option<Marker> {
        self.entries[0]
    }

    fn pop(&mut self) {
        self.entries.rotate_left(1);
        if let Some(last) = self.entries.last_mut() {
            *last = None;
        }
    }

    fn push(&mut self, m: Marker) {
        for slot in &mut self.entries {
            match slot {
                Some(Marker::Recovery { lost })
                    if m.same_kind(Marker::Recovery { lost: false }) =>
                {
                    if let Marker::Recovery { lost: more } = m {
                        *lost |= more;
                    }
                    return;
                }
                Some(e) if e.same_kind(m) => {
                    *e = m;
                    return;
                }
                Some(_) => {}
                None => {
                    *slot = Some(m);
                    return;
                }
            }
        }
    }
}

#[derive(Debug)]
pub struct AdjustmentTap {
    controls: Vec<(TapControl, u8)>,
    latched: u128,
    wrap: Option<u32>,
    repeating: u128,
    repeat_us: i64,
    holders: [u16; MAX_TAPPED],
    pressed_at: [TimeUs; MAX_TAPPED],
    presses: u64,
    unverified: bool,
    active: bool,
    focused: bool,
    losses: u64,
    owed: Owed,
    seq: u64,
    last_at: TimeUs,
    last_tick: TimeUs,
    unclosed: Option<TimeUs>,
    queue: rtrb::Producer<TapObservation>,
    latch: Arc<AtomicU64>,
    gate: StartGate,
    dropped: Arc<AtomicU64>,
    owed_flag: Arc<AtomicBool>,
    window: Option<(WindowKeyReceiver, [Option<u8>; 2])>,
    window_held: u8,
    window_baseline: Option<u8>,
    panel_roles: [u128; 2],
    panels: Arc<AtomicU64>,
    panel_losses: u64,
    panel_mask: u128,
    tuning: u128,
    disarmed: u128,
    admitted: u128,
    activity: Option<Arc<ActivityRecord>>,
    written: SectionValue,
    seen_at: TimeUs,
    pad: PadHold,
}

#[derive(Debug)]
pub struct AdjustmentReceiver {
    queue: rtrb::Consumer<TapObservation>,
    dropped: Arc<AtomicU64>,
    owed: Arc<AtomicBool>,
}

pub fn adjustment_queue(
    bindings: AdjustmentBindings,
) -> Result<(AdjustmentTap, AdjustmentReceiver), TapError> {
    let controls = bindings.controls;
    if controls.len() > MAX_TAPPED {
        return Err(TapError::TooMany(controls.len()));
    }
    if let Some(&(_, n)) = controls.iter().find(|(_, n)| usize::from(*n) >= MAX_TAPPED) {
        return Err(TapError::Number(n));
    }
    for (i, (c, _)) in controls.iter().enumerate() {
        if controls.iter().skip(i + 1).any(|(d, _)| d == c) {
            return Err(TapError::Duplicate);
        }
    }
    let (producer, consumer) = rtrb::RingBuffer::new(ADJUST_QUEUE);
    let dropped = Arc::new(AtomicU64::new(0));
    let owed = Arc::new(AtomicBool::new(false));
    Ok((
        AdjustmentTap {
            controls,
            latched: bindings.latched,
            wrap: bindings.wrap,
            repeating: bindings.repeating,
            repeat_us: bindings.repeat_us,
            holders: [0; MAX_TAPPED],
            pressed_at: [TimeUs(0); MAX_TAPPED],
            presses: 0,
            unverified: false,
            active: false,
            focused: true,
            losses: 0,
            owed: Owed::default(),
            seq: 0,
            last_at: TimeUs(i64::MIN),
            last_tick: TimeUs(i64::MIN),
            unclosed: None,
            queue: producer,
            latch: Arc::new(AtomicU64::new(0)),
            gate: StartGate::new(),
            dropped: Arc::clone(&dropped),
            owed_flag: Arc::clone(&owed),
            window: None,
            window_held: 0,
            window_baseline: None,
            panel_roles: [0; 2],
            panels: Arc::new(AtomicU64::new(0)),
            panel_losses: 0,
            panel_mask: 0,
            tuning: 0,
            disarmed: 0,
            admitted: 0,
            activity: None,
            written: SectionValue::default(),
            seen_at: TimeUs(i64::MIN),
            pad: PadHold::new(),
        },
        AdjustmentReceiver {
            queue: consumer,
            dropped,
            owed,
        },
    ))
}

impl AdjustmentTap {
    #[must_use]
    pub fn latch(&self) -> HoldLatch {
        HoldLatch(Arc::clone(&self.latch))
    }

    #[must_use]
    pub fn start_gate(&self) -> StartGate {
        self.gate.clone()
    }

    pub(crate) const fn gate(&self) -> &StartGate {
        &self.gate
    }

    #[must_use]
    pub const fn presses(&self) -> u64 {
        self.presses
    }

    #[must_use]
    pub fn holding(&self) -> bool {
        self.unverified || self.held_set() & self.latched != 0
    }

    pub fn set_panel_roles(&mut self, start: u128, select: u128) {
        self.panel_roles = [start, select];
        let levels = self.role_levels();
        self.pad.levels(levels);
    }

    fn role_levels(&self) -> [bool; 2] {
        let held = self.held_set();
        self.panel_roles.map(|bits| held & bits != 0)
    }

    pub fn set_pad_scene(&mut self, scene: PadScene) {
        self.pad.set_scene(scene);
        let levels = self.role_levels();
        self.pad.levels(levels);
    }

    pub fn take_pad(&mut self, now: TimeUs) -> Option<PadPost> {
        self.pad.take(now)
    }

    pub(crate) fn interrupt_pad(&mut self) {
        self.pad.interrupt();
    }

    pub const fn set_tuning_controls(&mut self, tuning: u128) {
        self.tuning = tuning;
    }

    pub fn set_activity(&mut self, record: Arc<ActivityRecord>) {
        self.written = SectionValue::default();
        self.activity = Some(record);
        if let Some(record) = &self.activity {
            self.written.held = self.activity_held();
            record.input.publish(self.written);
        }
    }

    fn activity_held(&self) -> bool {
        self.unverified || self.held_set() & self.tuning & !self.disarmed != 0
    }

    fn admit(&mut self, change: Change) {
        let held = self.held_set();
        let entered = held & !self.admitted;
        let armed = match change {
            Change::Press(n) if self.focused => 1_u128 << (n & 127),
            _ => 0,
        };
        let carried = if matches!(change, Change::Loss) {
            held
        } else {
            0
        };
        self.disarmed = (self.disarmed | carried | (entered & !armed)) & held & self.tuning;
        self.admitted = held;
        self.panel_mask &= held;
    }

    fn publish_activity(&mut self, at: Option<TimeUs>, change: Change, stamp: Option<Ingress>) {
        let before = self.disarmed;
        self.admit(change);
        let counted = match change {
            Change::Press(n) | Change::Event(n) => {
                self.tuning & !(before | self.disarmed) & (1_u128 << (n & 127)) != 0
                    && self.activity.as_ref().is_none_or(|r| {
                        let now = r.ingress();
                        now.admits(stamp.unwrap_or(now))
                    })
            }
            Change::Loss | Change::Held => false,
        };
        let held = self.activity_held();
        if !counted && held == self.written.held {
            return;
        }
        let at = at.unwrap_or(self.seen_at);
        let w = &mut self.written;
        w.revision = w.revision.wrapping_add(1);
        w.held = held;
        if at.0 != i64::MIN {
            w.last = Some(w.last.map_or(at, |l| l.max(at)));
        }
        if let Some(record) = &self.activity {
            record.input.publish(*w);
        }
    }

    #[must_use]
    pub fn panel_level(&self) -> PanelLevel {
        PanelLevel(Arc::clone(&self.panels))
    }

    #[must_use]
    pub fn held_panels(&self) -> Panels {
        let held = self.held_set() & !self.panel_mask;
        let [start, select] = self.panel_roles;
        Panels {
            start: held & start != 0,
            select: held & select != 0,
            generation: 0,
        }
    }

    pub fn mask_held_panels(&mut self) {
        let [start, select] = self.panel_roles;
        self.panel_mask = self.held_set() & (start | select);
    }

    pub fn publish_panels(&mut self, open: bool, losses: u64) -> bool {
        let held = if open {
            self.held_panels()
        } else {
            Panels::default()
        };
        let bits = u64::from(held.start) | (u64::from(held.select) << 1);
        let before = self.panels.load(Ordering::Acquire);
        let lost = self.panel_losses != losses;
        self.panel_losses = losses;
        if before & 3 == bits && !lost {
            return false;
        }
        let generation = (before >> 2).wrapping_add(1);
        self.panels
            .store((generation << 2) | bits, Ordering::Release);
        true
    }

    pub fn set_active(&mut self, active: bool) {
        if active && !self.active {
            self.owed.push(Marker::Recovery { lost: false });
        }
        self.active = active;
    }

    pub fn set_window_keys(&mut self, keys: WindowKeyReceiver, numbers: [Option<u8>; 2]) {
        self.window = Some((keys, numbers));
    }

    pub fn set_focus(&mut self, focused: bool, losses: u64) {
        let lost = losses != self.losses || (self.focused && !focused);
        let back = focused && !self.focused;
        self.losses = losses;
        self.focused = focused;
        if lost {
            self.publish_activity(None, Change::Loss, None);
            self.pad.interrupt();
        }
        if lost || back {
            self.unclosed = None;
            self.window_baseline = None;
        }
        if self.active && (lost || back) {
            self.owed.push(Marker::Recovery { lost });
        }
    }

    #[must_use]
    pub const fn focused(&self) -> bool {
        self.focused
    }

    #[must_use]
    pub const fn focus_losses(&self) -> u64 {
        self.losses
    }

    pub(crate) fn number(
        &self,
        kind: DeviceKind,
        product: Option<HidProduct>,
        control: ControlId,
    ) -> Option<u8> {
        let wanted = match (kind, product) {
            (DeviceKind::Keyboard, _) => TapControl::Key(control),
            (DeviceKind::Controller, Some(product)) => TapControl::Controller { product, control },
            (DeviceKind::Controller, None) => return None,
        };
        self.controls
            .iter()
            .find(|(c, _)| *c == wanted)
            .map(|&(_, n)| n)
    }

    pub(crate) fn recount(
        &mut self,
        held: impl Iterator<Item = (DeviceKind, Option<HidProduct>, ControlId)>,
        unverified: bool,
        owners_changed: bool,
    ) {
        let before = self.held_set();
        self.holders = [0; MAX_TAPPED];
        for (kind, product, control) in held {
            if let Some(h) = self
                .number(kind, product, control)
                .and_then(|n| self.holders.get_mut(usize::from(n)))
            {
                *h = h.saturating_add(1);
            }
        }
        if self.active && (owners_changed || self.held_set() != before) {
            self.owed.push(Marker::Recovery { lost: false });
        }
        let levels = self.role_levels();
        self.pad.levels(levels);
        if owners_changed {
            self.pad.interrupt();
        }
        self.set_unverified(unverified);
    }

    pub(crate) fn button(&mut self, n: u8, was: bool, now: bool, at: TimeUs, foreground: bool) {
        let latched = self.latched & (1_u128 << (n & 127)) != 0;
        let roles_before = self.role_levels();
        let Some(h) = self.holders.get_mut(usize::from(n)) else {
            return;
        };
        let event = match (was, now) {
            (false, true) => {
                *h = h.saturating_add(1);
                if latched && *h == 1 {
                    self.presses = self.presses.wrapping_add(1);
                }
                (*h == 1).then_some(TapEvent::Press(n))
            }
            (true, false) => {
                *h = h.saturating_sub(1);
                (*h == 0).then_some(TapEvent::Release(n))
            }
            (true, true) => Some(TapEvent::Repeat(n)),
            (false, false) => None,
        };
        if let (Some(TapEvent::Press(_)), Some(p)) =
            (event, self.pressed_at.get_mut(usize::from(n)))
        {
            *p = at;
        }
        self.store_latch();
        let roles_after = self.role_levels();
        for (role, (was, now)) in roles_before.into_iter().zip(roles_after).enumerate() {
            match (was, now) {
                (false, true) => self.pad.press(role, at, foreground && self.focused),
                (true, false) => self.pad.release(role, at),
                _ => {}
            }
        }
        self.seen_at = self.seen_at.max(at);
        let change = match event {
            Some(TapEvent::Press(_)) => Change::Press(n),
            Some(_) => Change::Event(n),
            None => Change::Held,
        };
        self.publish_activity(Some(at), change, None);
        if let Some(event) = event {
            self.observe(at, event, foreground, None);
        }
    }

    pub(crate) fn axis(
        &mut self,
        n: u8,
        raw: i64,
        declared: Option<u32>,
        at: TimeUs,
        foreground: bool,
    ) {
        let revolution = declared.map_or(0, |d| self.wrap.unwrap_or(d));
        let delta = wrapped(raw, revolution);
        if delta != 0 {
            let event = TapEvent::Axis {
                control: n,
                delta,
                revolution,
            };
            self.observe(at, event, foreground, None);
        }
    }

    pub(crate) fn set_unverified(&mut self, unverified: bool) {
        self.unverified = unverified;
        self.store_latch();
        self.publish_activity(None, Change::Held, None);
    }

    pub fn opened(&mut self, generation: u32, origin: TimeUs, at: TimeUs) {
        if self.active {
            self.owed.push(Marker::Opened { generation, origin });
            self.flush(at);
        }
    }

    pub fn fence(&mut self, n: u64, at: TimeUs) {
        if self.active {
            self.owed.push(Marker::Fence(n));
            self.flush(at);
        }
    }

    pub(crate) fn send_owed(&mut self, at: TimeUs) {
        self.seen_at = self.seen_at.max(at);
        if self.active {
            self.flush(at);
        }
    }

    pub fn tick(&mut self, at: TimeUs) {
        self.seen_at = self.seen_at.max(at);
        if !self.active {
            return;
        }
        self.flush(at);
        self.window_keys(at);
        if !self.owed.is_empty() {
            return;
        }
        let closing = self.unclosed.is_some_and(|t| at > t);
        if at > self.last_tick && (closing || self.held_set() != 0) {
            let repeats = self.next_repeat().is_some_and(|due| due <= at);
            self.last_tick = at;
            if self.observe(at, TapEvent::Tick, true, None) && repeats {
                self.unclosed = Some(at);
            }
        }
    }

    #[must_use]
    pub fn next_due(&self) -> Option<TimeUs> {
        let pad = self.pad.due().filter(|_| self.focused);
        let tick = if !self.active || !self.focused || !self.owed.is_empty() {
            None
        } else {
            let closing = self.unclosed.map(|t| TimeUs(t.0.saturating_add(1)));
            match (closing, self.next_repeat()) {
                (Some(a), Some(b)) => Some(a.min(b)),
                (a, b) => a.or(b),
            }
        };
        match (tick, pad) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        }
    }

    fn next_repeat(&self) -> Option<TimeUs> {
        if self.repeat_us <= 0 {
            return None;
        }
        let held = self.held_set() & self.repeating;
        let mut due: Option<TimeUs> = None;
        for (n, &pressed) in self.pressed_at.iter().enumerate() {
            if held & (1_u128 << (n & 127)) == 0 {
                continue;
            }
            let since = self.last_tick.0.saturating_sub(pressed.0).max(0);
            let k = since / self.repeat_us + 1;
            let at = TimeUs(pressed.0.saturating_add(k.saturating_mul(self.repeat_us)));
            due = Some(due.map_or(at, |d| d.min(at)));
        }
        due
    }

    fn window_keys(&mut self, at: TimeUs) {
        if !self.owed.is_empty() {
            return;
        }
        let Some((keys, numbers)) = &mut self.window else {
            return;
        };
        let numbers = *numbers;
        let overflow = keys.shared.word.load(Ordering::Acquire) & OVERFLOW != 0;
        let mut events = [None; WINDOW_KEYS];
        let mut taken = 0;
        while let Some(slot) = events.get_mut(taken)
            && let Ok(e) = keys.queue.pop()
        {
            *slot = Some(e);
            taken += 1;
        }
        for (key, event, stamp) in events.into_iter().flatten() {
            let Some(n) = numbers.get(usize::from(key)).copied().flatten() else {
                continue;
            };
            let bit = 1_u8 << key;
            let tap = match event {
                WindowKeyEvent::Press if self.window_held & bit == 0 => {
                    self.window_held |= bit;
                    TapEvent::Press(n)
                }
                WindowKeyEvent::Release if self.window_held & bit != 0 => {
                    self.window_held &= !bit;
                    TapEvent::Release(n)
                }
                WindowKeyEvent::Repeat if self.window_held & bit != 0 => TapEvent::Repeat(n),
                _ => continue,
            };
            let change = match tap {
                TapEvent::Press(_) => Change::Press(n),
                _ => Change::Event(n),
            };
            self.publish_activity(Some(at), change, stamp);
            self.observe(at, tap, true, stamp);
        }
        if overflow
            && let Some((keys, _)) = &self.window
            && let Some(held) = keys.shared.acknowledge(|| {})
        {
            self.window_baseline = Some(held);
            self.owed.push(Marker::Recovery { lost: true });
            self.flush(at);
        }
    }

    fn flush(&mut self, at: TimeUs) {
        self.flush_racing(at, || {});
    }

    fn flush_racing(&mut self, at: TimeUs, before_publish: impl FnOnce()) {
        self.send_owed_entries(at);
        if self.owed.is_empty() {
            self.owed_flag.store(false, Ordering::Release);
            return;
        }
        before_publish();
        self.owed_flag.store(true, Ordering::Release);
        self.send_owed_entries(at);
        if self.owed.is_empty() {
            self.owed_flag.store(false, Ordering::Release);
        }
    }

    fn send_owed_entries(&mut self, at: TimeUs) {
        while let Some(m) = self.owed.front() {
            if self.queue.slots() < m.slots() {
                return;
            }
            match m {
                Marker::Recovery { lost } => {
                    if lost {
                        self.send(at, TapEvent::Lost, None);
                    }
                    let verified = self.focused && !self.unverified;
                    if let Some((keys, _)) = &mut self.window {
                        self.window_held = match self.window_baseline.take() {
                            Some(held) => held,
                            None => {
                                while keys.queue.pop().is_ok() {}
                                keys.shared.held()
                            }
                        };
                    }
                    self.publish_activity(Some(at), Change::Held, None);
                    let held = self.held_set();
                    self.send(at, TapEvent::Resync { held, verified }, None);
                }
                Marker::Opened { generation, origin } => {
                    self.send(at, TapEvent::Opened { generation, origin }, None);
                }
                Marker::Fence(n) => {
                    self.send(at, TapEvent::Fence(n), None);
                }
            }
            self.owed.pop();
        }
    }

    fn held_set(&self) -> u128 {
        let devices = self
            .holders
            .iter()
            .zip(0_u32..)
            .filter(|&(h, _)| *h > 0)
            .fold(0, |set, (_, n)| set | (1_u128 << n));
        let window = self.window.as_ref().map_or(0, |(_, numbers)| {
            numbers
                .iter()
                .zip(0_u8..)
                .filter(|&(n, key)| n.is_some() && self.window_held & (1 << key) != 0)
                .fold(0, |set, (n, _)| set | n.map_or(0, |n| 1_u128 << (n & 127)))
        });
        devices | window
    }

    fn observe(
        &mut self,
        at: TimeUs,
        event: TapEvent,
        foreground: bool,
        stamp: Option<Ingress>,
    ) -> bool {
        if !self.active || !self.focused {
            return false;
        }
        self.flush(at);
        if !foreground || !self.owed.is_empty() || self.queue.slots() <= RESERVED {
            self.dropped.fetch_add(1, Ordering::Relaxed);
            self.owed.push(Marker::Recovery { lost: true });
            self.flush(at);
            return false;
        }
        self.send(at, event, stamp);
        true
    }

    fn send(&mut self, at: TimeUs, event: TapEvent, stamp: Option<Ingress>) {
        let at = at.max(self.last_at);
        let seq = self.seq;
        let ingress = stamp.unwrap_or_else(|| {
            self.activity
                .as_ref()
                .map_or(Ingress::INITIAL, |r| r.ingress())
        });
        let observation = TapObservation {
            at,
            seq,
            event,
            ingress,
        };
        if self.queue.push(observation).is_err() {
            self.dropped.fetch_add(1, Ordering::Relaxed);
            return;
        }
        self.last_at = at;
        self.seq = seq.wrapping_add(1);
        if matches!(
            event,
            TapEvent::Press(_) | TapEvent::Release(_) | TapEvent::Repeat(_) | TapEvent::Axis { .. }
        ) {
            self.unclosed = Some(at);
        } else if self.unclosed.is_some_and(|t| at > t) {
            self.unclosed = None;
        }
    }

    fn store_latch(&self) {
        let held = self.held_set() & self.latched != 0;
        let v = (self.presses << 2) | (u64::from(self.unverified) << 1) | u64::from(held);
        self.latch.store(v, Ordering::Release);
    }
}

impl AdjustmentReceiver {
    pub fn pop(&mut self) -> Option<TapObservation> {
        self.queue.pop().ok()
    }

    #[must_use]
    pub fn dropped(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
    }

    #[must_use]
    pub fn owed(&self) -> bool {
        self.owed.load(Ordering::Acquire)
    }
}

#[derive(Clone, Debug)]
pub struct PresentationFocus(Arc<FocusWords>);

#[derive(Debug)]
struct FocusWords {
    focused: AtomicBool,
    losses: AtomicU64,
}

impl Default for PresentationFocus {
    fn default() -> Self {
        Self::new()
    }
}

impl PresentationFocus {
    #[must_use]
    pub fn new() -> Self {
        Self(Arc::new(FocusWords {
            focused: AtomicBool::new(true),
            losses: AtomicU64::new(0),
        }))
    }

    pub fn set(&self, focused: bool) {
        if !focused {
            self.0.losses.fetch_add(1, Ordering::AcqRel);
        }
        self.0.focused.store(focused, Ordering::Release);
    }

    #[must_use]
    pub fn read(&self) -> (bool, u64) {
        let losses = self.0.losses.load(Ordering::Acquire);
        (self.0.focused.load(Ordering::Acquire), losses)
    }
}

#[cfg(test)]
mod tests {
    use super::{WindowKeyEvent, window_keys};

    #[test]
    fn an_acknowledgement_keeps_a_release_made_while_it_reads() {
        let (mut keys, receiver) = window_keys();
        assert!(keys.key(1, WindowKeyEvent::Press, false));
        for _ in 1..super::WINDOW_KEYS {
            assert!(keys.key(1, WindowKeyEvent::Repeat, false));
        }
        assert!(!keys.key(1, WindowKeyEvent::Repeat, false), "overflowed");
        let mut released = false;
        let held = receiver.shared.acknowledge(|| {
            if !std::mem::replace(&mut released, true) {
                assert!(!keys.key(1, WindowKeyEvent::Release, false));
            }
        });
        assert_eq!(held, Some(0), "the release is in the baseline");
    }

    #[test]
    fn a_busy_window_leaves_the_acknowledgement_for_the_next_wake() {
        let (mut keys, receiver) = window_keys();
        for _ in 0..=super::WINDOW_KEYS {
            keys.key(1, WindowKeyEvent::Press, false);
        }
        let mut tries = 0;
        let held = receiver.shared.acknowledge(|| {
            tries += 1;
            assert!(!keys.key(1, WindowKeyEvent::Repeat, false));
        });
        assert_eq!(held, None);
        assert_eq!(tries, super::ACK_TRIES);
        assert!(
            receiver
                .shared
                .word
                .load(std::sync::atomic::Ordering::Acquire)
                & super::OVERFLOW
                != 0
        );
        assert_eq!(receiver.shared.acknowledge(|| {}), Some(2));
    }
}

#[cfg(test)]
mod owed_tests {
    use bms_model::TimeUs;

    use super::{ADJUST_QUEUE, AdjustmentBindings, Marker, TapEvent, adjustment_queue};

    #[test]
    fn a_drain_before_owed_is_published_is_caught_by_the_recheck() {
        let (mut tap, mut rx) = adjustment_queue(AdjustmentBindings::default()).unwrap();
        tap.set_active(true);
        tap.tick(TimeUs(0));
        while rx.pop().is_some() {}
        for k in 0..ADJUST_QUEUE as i64 {
            tap.send(TimeUs(k + 1), TapEvent::Tick, None);
        }
        tap.owed.push(Marker::Fence(1));
        let rx = std::cell::RefCell::new(rx);
        tap.flush_racing(TimeUs(5_000), || {
            let mut rx = rx.borrow_mut();
            assert!(!rx.owed(), "not published yet");
            while rx.pop().is_some() {}
        });
        let mut rx = rx.into_inner();
        assert!(!rx.owed(), "the recheck sent it");
        assert_eq!(rx.pop().map(|o| o.event), Some(TapEvent::Fence(1)));
    }
}

#[cfg(test)]
mod pad_tests {
    use bms_model::TimeUs;

    use super::{
        AdjustmentBindings, AdjustmentReceiver, AdjustmentTap, TapControl, adjustment_queue,
    };
    use crate::pad::{PadCommand, PadMeaning, PadScene};
    use crate::sources::DeviceKind;

    fn tap(meaning: PadMeaning) -> (AdjustmentTap, PadScene, AdjustmentReceiver) {
        let bindings = AdjustmentBindings {
            controls: vec![
                (TapControl::Key(eval::ControlId(18)), 0),
                (TapControl::Key(eval::ControlId(17)), 1),
            ],
            latched: 0b11,
            ..AdjustmentBindings::default()
        };
        let (mut tap, receiver) = adjustment_queue(bindings).unwrap();
        tap.set_active(true);
        tap.set_panel_roles(0b01, 0b10);
        let scene = PadScene::new();
        scene.enter(meaning);
        tap.set_pad_scene(scene.clone());
        (tap, scene, receiver)
    }

    #[test]
    fn the_hold_is_a_deadline_of_the_tap() {
        let (mut tap, scene, _rx) = tap(PadMeaning::Play);
        tap.button(0, false, true, TimeUs(1_000), true);
        tap.button(1, false, true, TimeUs(3_000), true);
        assert_eq!(tap.next_due(), Some(TimeUs(3_001)));
        tap.tick(TimeUs(3_001));
        assert_eq!(tap.next_due(), Some(TimeUs(1_003_000)));
        assert_eq!(tap.take_pad(TimeUs(1_002_999)), None);
        let post = tap.take_pad(TimeUs(1_003_000)).unwrap();
        assert_eq!(post.command, PadCommand::Quit);
        assert_eq!(post.at, TimeUs(1_003_000));
        assert_eq!(post.generation, scene.read().0);
    }

    #[test]
    fn a_focus_loss_ends_the_hold() {
        let (mut tap, _, _rx) = tap(PadMeaning::Tail);
        tap.button(0, false, true, TimeUs(0), true);
        tap.button(1, false, true, TimeUs(0), true);
        tap.set_focus(false, 1);
        tap.set_focus(true, 1);
        assert_eq!(tap.next_due(), None);
        assert_eq!(tap.take_pad(TimeUs(5_000_000)), None);
        tap.button(1, true, false, TimeUs(5_000_001), true);
        assert_eq!(tap.take_pad(TimeUs(5_000_002)), None);
    }

    #[test]
    fn an_ownership_change_ends_the_hold() {
        let (mut tap, _, _rx) = tap(PadMeaning::Play);
        tap.button(0, false, true, TimeUs(0), true);
        tap.button(1, false, true, TimeUs(0), true);
        let held = [
            (DeviceKind::Keyboard, None, eval::ControlId(18)),
            (DeviceKind::Keyboard, None, eval::ControlId(17)),
        ];
        tap.recount(held.into_iter(), false, true);
        assert_eq!(tap.take_pad(TimeUs(5_000_000)), None);
    }

    #[test]
    fn only_a_foreground_press_from_released_is_fresh() {
        let (mut tap, _, _rx) = tap(PadMeaning::Closing);
        tap.button(0, false, true, TimeUs(0), false);
        tap.button(0, true, false, TimeUs(10), true);
        assert_eq!(tap.take_pad(TimeUs(20)), None, "background press");
        tap.button(0, false, true, TimeUs(30), true);
        tap.button(0, true, false, TimeUs(40), true);
        assert_eq!(
            tap.take_pad(TimeUs(50)).map(|p| p.command),
            Some(PadCommand::Retry)
        );
    }

    #[test]
    fn a_release_drained_before_the_deadline_wake_keeps_the_hold() {
        let (mut tap, _, _rx) = tap(PadMeaning::Play);
        tap.button(0, false, true, TimeUs(0), true);
        tap.button(1, false, true, TimeUs(0), true);
        tap.button(1, true, false, TimeUs(1_004_000), true);
        let post = tap.take_pad(TimeUs(1_004_000)).unwrap();
        assert_eq!(
            (post.command, post.at),
            (PadCommand::Quit, TimeUs(1_000_000))
        );
    }
}
