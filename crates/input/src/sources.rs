#![deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]

use bms_model::TimeUs;
use eval::{ControlId, InputKind, InputStart, PhysicalInputEvent, SourceId};

use crate::adjust::{AdjustmentTap, PresentationFocus};
use crate::gate::{Admit, DeviceId, FocusGate, Packet};
use crate::hid::{AxisCap, HidProduct, MAX_AXES, is_axis};
use crate::menu::MenuTap;
use crate::queue::{SourceReader, SourceWriter, source_queue};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeviceKind {
    Keyboard,
    Controller,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Arrival {
    pub at: TimeUs,
    pub kind: DeviceKind,
}

pub const SOURCE_LIMIT: usize = 1 << 16;

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ConfigError {
    #[error("{0} sources exceed the limit of {SOURCE_LIMIT}")]
    TooManySources(usize),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SourceConfig {
    pub max_devices: usize,
    pub max_sources: usize,
    pub max_held: usize,
    pub queue_capacity: usize,
    pub max_arrivals: usize,
}

#[derive(Debug)]
struct Device {
    id: DeviceId,
    kind: DeviceKind,
    held: Vec<(ControlId, i32)>,
    axes: [AxisCap; MAX_AXES],
    n_axes: usize,
    positions: [Option<i32>; MAX_AXES],
    source: Option<SourceId>,
    recorded: Vec<ControlId>,
    axis_ranges: Vec<(ControlId, Option<(i32, i32)>)>,
    product: Option<HidProduct>,
    takes_part: bool,
    adjusts: bool,
    fed: bool,
    state_lost: bool,
    connection: u64,
}

#[derive(Debug)]
struct Participant {
    device: DeviceId,
    kind: DeviceKind,
    writer: SourceWriter,
    closed: bool,
    recorded: Vec<ControlId>,
    axis_ranges: Vec<(ControlId, Option<(i32, i32)>)>,
    out_of_range: u64,
    out_of_set_range: u64,
}

#[derive(Debug)]
struct Recording {
    participants: Vec<Participant>,
    readers: Vec<SourceReader>,
    arrivals: Vec<Arrival>,
    arrivals_dropped: usize,
    overflowed: bool,
    left_out: usize,
    origin: TimeUs,
    start: InputStart,
    stage: Stage,
    feedback_dropped: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Stage {
    Play,
    Feedback,
    Sealed,
}

impl Recording {
    fn frozen(&self) -> bool {
        self.stage != Stage::Play
    }

    const fn play_time(&self, at: TimeUs) -> TimeUs {
        TimeUs(at.0.saturating_sub(self.origin.0))
    }
}

#[derive(Debug)]
pub struct SourceSet {
    config: SourceConfig,
    devices: Vec<Device>,
    spare_held: Vec<Vec<(ControlId, i32)>>,
    fed_spare: Vec<Vec<(ControlId, i32)>>,
    untracked: usize,
    unread: Vec<DeviceId>,
    next_connection: u64,
    gate: FocusGate,
    batch_at: TimeUs,
    in_batch: bool,
    recording: Option<Recording>,
    menu: Option<MenuTap>,
    axis_mode: Option<AxisMode>,
    adjust: Option<AdjustmentTap>,
    focus: PresentationFocus,
    presentation_offset: TimeUs,
    wake_at: Option<TimeUs>,
    publish_limit: Option<TimeUs>,
    watched: bool,
}

#[derive(Debug)]
struct AxisMode {
    product: HidProduct,
    controls: Vec<ControlId>,
    relative: bool,
}

impl SourceSet {
    pub fn new(config: SourceConfig) -> Result<Self, ConfigError> {
        if config.max_sources > SOURCE_LIMIT {
            return Err(ConfigError::TooManySources(config.max_sources));
        }
        let devices = Vec::with_capacity(config.max_devices);
        let unread = Vec::with_capacity(config.max_devices);
        let spare_held = (0..config.max_devices)
            .map(|_| Vec::with_capacity(config.max_held))
            .collect();
        Ok(Self {
            config,
            devices,
            spare_held,
            fed_spare: Vec::new(),
            untracked: 0,
            unread,
            next_connection: 0,
            gate: FocusGate::new(),
            batch_at: TimeUs(i64::MIN),
            in_batch: false,
            recording: None,
            menu: None,
            axis_mode: None,
            adjust: None,
            focus: PresentationFocus::new(),
            presentation_offset: TimeUs(0),
            wake_at: None,
            publish_limit: None,
            watched: false,
        })
    }

    pub const fn set_queue_capacity(&mut self, capacity: usize) {
        self.config.queue_capacity = capacity;
    }

    #[must_use]
    pub const fn queue_capacity(&self) -> usize {
        self.config.queue_capacity
    }

    pub fn reset(&mut self, config: SourceConfig) -> Result<(), ConfigError> {
        let mut fresh = Self::new(config)?;
        std::mem::swap(&mut fresh.gate, &mut self.gate);
        fresh.menu = self.menu.take();
        fresh.axis_mode = self.axis_mode.take();
        fresh.focus = self.focus.clone();
        fresh.presentation_offset = self.presentation_offset;
        if let Some(tap) = self.adjust.take() {
            fresh.adjust = Some(tap);
            fresh.recount_adjustment(true);
        }
        *self = fresh;
        Ok(())
    }

    #[must_use]
    pub const fn gate(&self) -> &FocusGate {
        &self.gate
    }

    pub const fn gate_mut(&mut self) -> &mut FocusGate {
        &mut self.gate
    }

    pub fn begin_batch(&mut self, received: TimeUs) -> bool {
        self.batch_at = received;
        self.in_batch = true;
        let open = self.gate.check();
        let (focused, losses) = self.focus.read();
        let at = self.presentation_time(received);
        if let Some(tap) = &mut self.adjust {
            tap.set_focus(focused, losses);
            tap.send_owed(at);
        }
        open
    }

    pub fn end_batch(&mut self, fresh: TimeUs) {
        self.in_batch = false;
        let open = self.gate.check();
        let at = self.presentation_time(self.batch_at);
        if let Some(tap) = &mut self.adjust {
            tap.tick(at);
        }
        if !open {
            return;
        }
        let Some(rec) = &self.recording else {
            return;
        };
        let fresh = self
            .publish_limit
            .map_or(rec.play_time(fresh), |l| rec.play_time(fresh).min(l));
        let up_to = TimeUs(fresh.0.saturating_sub(1));
        for p in rec.participants.iter().filter(|p| !p.closed) {
            p.writer.publish(up_to);
        }
    }

    pub fn packet(&mut self, packet: &Packet) -> Admit {
        let admit = self.gate.admit(packet);
        self.offer_menu(packet);
        let max_held = self.config.max_held;
        let at = self.presentation_time(self.batch_at);
        let Some(device) = self.devices.iter_mut().find(|d| d.id == packet.device) else {
            return admit;
        };
        let source = device.source;
        let reaches = device.adjusts && !device.fed;
        let tapped = self
            .adjust
            .as_ref()
            .filter(|_| reaches)
            .and_then(|t| t.number(device.kind, device.product, packet.control));
        let foreground = !packet.background;
        let axis = device
            .axes
            .iter()
            .take(device.n_axes)
            .position(|a| a.control == packet.control);
        if let Some(i) = axis {
            #[expect(
                clippy::indexing_slicing,
                reason = "`i` is a position below `n_axes`, at most MAX_AXES"
            )]
            let (cap, slot) = (&device.axes[i], &mut device.positions[i]);
            let value = i64::from(packet.value);
            let (moved, wrap) = if resolved_relative(self.axis_mode.as_ref(), device.product, cap) {
                (value, None)
            } else {
                let prev = slot.replace(packet.value);
                let declared = if cap.relative { 0 } else { cap.wrap };
                (prev.map_or(0, |p| value - i64::from(p)), Some(declared))
            };
            if let (Some(n), Some(tap)) = (tapped, &mut self.adjust) {
                tap.axis(n, moved, wrap, at, foreground);
            }
        } else {
            if let Some(was) = track(&mut device.held, max_held, packet.control, packet.value) {
                if let (Some(n), Some(tap)) = (tapped, &mut self.adjust) {
                    tap.button(n, was, packet.value != 0, at, foreground);
                }
            } else {
                device.state_lost = true;
                if reaches && let Some(tap) = &mut self.adjust {
                    tap.set_unverified(true);
                }
                if source.is_some()
                    && let Some(rec) = self.recording.as_mut().filter(|r| !r.frozen())
                {
                    rec.overflowed = true;
                }
            }
        }
        #[expect(
            clippy::indexing_slicing,
            reason = "a source id is its device's position in `participants`, set when recording opens"
        )]
        if admit == Admit::Record
            && let Some(source) = source
            && let Some(rec) = &self.recording
            && rec.participants[source.index()]
                .recorded
                .contains(&packet.control)
        {
            self.push(
                source,
                InputKind::Control {
                    control: packet.control,
                    value: packet.value,
                },
            );
        }
        admit
    }

    pub fn set_menu(&mut self, tap: MenuTap) {
        self.menu = Some(tap);
    }

    pub const fn take_menu(&mut self) -> Option<MenuTap> {
        self.menu.take()
    }

    pub const fn menu_mut(&mut self) -> Option<&mut MenuTap> {
        self.menu.as_mut()
    }

    pub fn set_adjustment(&mut self, tap: AdjustmentTap) {
        self.adjust = Some(tap);
        self.recount_adjustment(false);
    }

    fn recount_adjustment(&mut self, owners_changed: bool) {
        let reach = if self.recording.is_some() {
            Reach::Sources
        } else {
            Reach::Taking(self.config.max_sources)
        };
        recount(
            self.adjust.as_mut(),
            &mut self.devices,
            (reach, self.watched),
            owners_changed,
        );
        let at = self.presentation_time(self.batch_at);
        if self.in_batch
            && let Some(tap) = &mut self.adjust
        {
            tap.send_owed(at);
        }
    }

    pub const fn adjustment_mut(&mut self) -> Option<&mut AdjustmentTap> {
        self.adjust.as_mut()
    }

    #[must_use]
    pub const fn adjustment(&self) -> Option<&AdjustmentTap> {
        self.adjust.as_ref()
    }

    pub fn set_presentation_focus(&mut self, focus: PresentationFocus) {
        self.focus = focus;
    }

    pub const fn set_presentation_offset(&mut self, offset: TimeUs) {
        self.presentation_offset = offset;
    }

    #[must_use]
    #[cfg(feature = "dev-tools")]
    pub const fn presentation_offset(&self) -> TimeUs {
        self.presentation_offset
    }

    #[must_use]
    pub const fn presentation_time(&self, at: TimeUs) -> TimeUs {
        TimeUs(at.0.saturating_add(self.presentation_offset.0))
    }

    pub fn tick_presentation(&mut self, now: TimeUs) {
        let (focused, losses) = self.focus.read();
        if let Some(tap) = &mut self.adjust {
            tap.set_focus(focused, losses);
            tap.tick(now);
        }
    }

    pub fn take_pad(&mut self, now: TimeUs) -> Option<crate::PadPost> {
        let (focused, losses) = self.focus.read();
        let tap = self.adjust.as_mut()?;
        tap.set_focus(focused, losses);
        tap.take_pad(now)
    }

    #[must_use]
    pub fn next_due(&self) -> Option<TimeUs> {
        let tap = self.adjust.as_ref().and_then(AdjustmentTap::next_due);
        let menu = self
            .menu
            .as_ref()
            .and_then(MenuTap::next_due)
            .map(|at| self.presentation_time(at));
        [tap, menu, self.wake_at].into_iter().flatten().min()
    }

    pub fn tick_menu(&mut self, now: TimeUs) {
        let Some(menu) = &mut self.menu else {
            return;
        };
        if self.recording.is_some() || !menu.is_active() {
            return;
        }
        menu.set_panel(self.adjust.as_ref().and_then(|t| t.held_panels().open()));
        menu.tick(TimeUs(now.0.saturating_sub(self.presentation_offset.0)));
    }

    pub const fn set_publish_limit(&mut self, limit: Option<TimeUs>) {
        self.publish_limit = limit;
    }

    pub const fn set_wake_at(&mut self, at: Option<TimeUs>) {
        self.wake_at = at;
    }

    fn focus_held(&self) -> bool {
        let Some(tap) = &self.adjust else {
            return true;
        };
        let (focused, losses) = self.focus.read();
        focused && tap.focused() && losses == tap.focus_losses()
    }

    fn offer_menu(&mut self, packet: &Packet) {
        let Some(menu) = &mut self.menu else {
            return;
        };
        if self.recording.is_some() || !menu.is_active() {
            return;
        }
        let product = menu.product();
        let Some(device) = self
            .devices
            .iter()
            .find(|d| d.kind == DeviceKind::Controller && d.product == Some(product))
            .filter(|d| d.id == packet.device)
        else {
            return;
        };
        let axis = device
            .axes
            .iter()
            .take(device.n_axes)
            .find(|a| a.control == packet.control);
        menu.set_panel(self.adjust.as_ref().and_then(|t| t.held_panels().open()));
        menu.offer(packet, axis, self.batch_at);
    }

    pub fn connect(&mut self, device: DeviceId, kind: DeviceKind) {
        self.connect_with(device, kind, false);
    }

    pub fn reserve_fed(&mut self, n: usize) {
        let connected = self.devices.iter().filter(|d| d.fed).count();
        let spare = n.saturating_sub(connected);
        let max_held = self.config.max_held;
        self.fed_spare.truncate(spare);
        self.fed_spare
            .reserve_exact(n.saturating_sub(self.fed_spare.len()));
        self.fed_spare
            .resize_with(spare, || Vec::with_capacity(max_held));
        let devices = self.config.max_devices.saturating_add(n);
        self.devices
            .reserve(devices.saturating_sub(self.devices.len()));
    }

    pub fn connect_fed(&mut self, device: DeviceId, kind: DeviceKind) {
        self.connect_with(device, kind, true);
    }

    fn connect_with(&mut self, device: DeviceId, kind: DeviceKind, fed: bool) {
        if self.devices.iter().any(|d| d.id == device) {
            return;
        }
        self.forget_unread(device);
        let spare = if fed {
            &mut self.fed_spare
        } else {
            &mut self.spare_held
        };
        if let Some(held) = spare.pop() {
            self.devices.push(Device {
                id: device,
                kind,
                held,
                axes: [AxisCap {
                    control: ControlId(0),
                    relative: false,
                    wrap: 0,
                    min: 0,
                    max: 0,
                    bits: 0,
                    signed: false,
                }; MAX_AXES],
                n_axes: 0,
                positions: [None; MAX_AXES],
                source: None,
                recorded: Vec::new(),
                axis_ranges: Vec::new(),
                product: None,
                takes_part: true,
                adjusts: false,
                fed,
                state_lost: false,
                connection: self.next_connection,
            });
            self.next_connection += 1;
            self.recount_adjustment(false);
        } else {
            self.connect_unread(device, kind);
            return;
        }
        self.arrived(kind);
    }

    pub fn connect_unread(&mut self, device: DeviceId, kind: DeviceKind) {
        if self.unread.contains(&device) || self.devices.iter().any(|d| d.id == device) {
            return;
        }
        if self.unread.len() < self.config.max_devices {
            self.unread.push(device);
        }
        self.untracked += 1;
        self.arrived(kind);
    }

    pub fn add_axes(&mut self, device: DeviceId, axes: &[AxisCap]) -> [bool; MAX_AXES] {
        let mut kept = [false; MAX_AXES];
        let Some(d) = self.devices.iter_mut().find(|d| d.id == device) else {
            return kept;
        };
        for (a, k) in axes.iter().zip(&mut kept) {
            if d.axes.iter().take(d.n_axes).any(|b| b.control == a.control) {
                *k = true;
            } else if d.n_axes < MAX_AXES {
                #[expect(
                    clippy::indexing_slicing,
                    reason = "the branch requires `n_axes` below MAX_AXES"
                )]
                {
                    d.axes[d.n_axes] = *a;
                }
                d.n_axes += 1;
                *k = true;
            }
        }
        kept
    }

    #[must_use]
    #[expect(
        clippy::indexing_slicing,
        reason = "`add_axes` keeps `n_axes` at most MAX_AXES"
    )]
    pub fn axes(&self, device: DeviceId) -> &[AxisCap] {
        self.devices
            .iter()
            .find(|d| d.id == device)
            .map_or(&[], |d| &d.axes[..d.n_axes])
    }

    pub fn background(&mut self) {
        self.gate.background();
    }

    pub fn axis_value(&mut self, device: DeviceId, cap: &AxisCap, value: i32) {
        if let Some(rec) = self.recording.as_mut().filter(|r| !r.frozen())
            && let Some(p) = rec.participants.iter_mut().find(|p| p.device == device)
        {
            let set = p.axis_ranges.iter().find(|(c, _)| *c == cap.control);
            let range = match set {
                Some(&(_, range)) => range,
                None => (!cap.relative).then_some((cap.min, cap.max)),
            };
            if range.is_some_and(|(min, max)| !(min..=max).contains(&value)) {
                p.out_of_range = p.out_of_range.saturating_add(1);
                if set.is_some() {
                    p.out_of_set_range = p.out_of_set_range.saturating_add(1);
                }
            }
        }
    }

    pub fn set_axis_mode(&mut self, product: HidProduct, controls: Vec<ControlId>, relative: bool) {
        self.axis_mode = Some(AxisMode {
            product,
            controls,
            relative,
        });
        let remapped = self
            .devices
            .iter()
            .any(|d| d.adjusts && d.product == Some(product));
        self.recount_adjustment(remapped);
    }

    #[must_use]
    pub fn axis_relative(&self, device: DeviceId, cap: &AxisCap) -> bool {
        let product = self
            .devices
            .iter()
            .find(|d| d.id == device)
            .and_then(|d| d.product);
        resolved_relative(self.axis_mode.as_ref(), product, cap)
    }

    pub fn set_axis_ranges(
        &mut self,
        device: DeviceId,
        ranges: Vec<(ControlId, Option<(i32, i32)>)>,
    ) -> bool {
        match self.devices.iter_mut().find(|d| d.id == device) {
            Some(d) => {
                d.axis_ranges = ranges;
                true
            }
            None => false,
        }
    }

    pub fn axis_out_of_range(&self) -> impl Iterator<Item = u64> + '_ {
        self.recording
            .iter()
            .flat_map(|r| r.participants.iter().map(|p| p.out_of_range))
    }

    pub fn axis_out_of_set_range(&self) -> impl Iterator<Item = u64> + '_ {
        self.recording
            .iter()
            .flat_map(|r| r.participants.iter().map(|p| p.out_of_set_range))
    }

    pub fn input_lost(&mut self) {
        if let Some(rec) = self.recording.as_mut().filter(|r| !r.frozen()) {
            rec.overflowed = true;
        }
    }

    pub fn forget_unread(&mut self, device: DeviceId) {
        if let Some(i) = self.unread.iter().position(|&d| d == device) {
            self.unread.swap_remove(i);
            self.untracked = self.untracked.saturating_sub(1);
        }
    }

    fn arrived(&mut self, kind: DeviceKind) {
        if let Some(rec) = self.recording.as_mut().filter(|r| !r.frozen()) {
            if rec.arrivals.len() < self.config.max_arrivals {
                rec.arrivals.push(Arrival {
                    at: rec.play_time(self.batch_at),
                    kind,
                });
            } else {
                rec.arrivals_dropped += 1;
            }
        }
    }

    pub fn set_recorded(&mut self, device: DeviceId, controls: Vec<ControlId>) -> bool {
        match self.devices.iter_mut().find(|d| d.id == device) {
            Some(d) => {
                d.recorded = controls;
                true
            }
            None => false,
        }
    }

    pub fn set_product(&mut self, device: DeviceId, product: HidProduct) -> bool {
        match self.devices.iter_mut().find(|d| d.id == device) {
            Some(d) => {
                let remapped = d.adjusts && d.product != Some(product);
                d.product = Some(product);
                self.recount_adjustment(remapped);
                true
            }
            None => false,
        }
    }

    #[must_use]
    pub fn has_product(&self, device: DeviceId, product: HidProduct) -> bool {
        self.devices
            .iter()
            .find(|d| d.id == device)
            .is_some_and(|d| d.product == Some(product))
    }

    #[must_use]
    pub fn takes_part(&self, device: DeviceId) -> Option<bool> {
        self.devices
            .iter()
            .find(|d| d.id == device)
            .map(|d| d.takes_part)
    }

    pub fn set_takes_part(&mut self, device: DeviceId, takes_part: bool) -> bool {
        match self.devices.iter_mut().find(|d| d.id == device) {
            Some(d) => {
                d.takes_part = takes_part;
                self.recount_adjustment(false);
                true
            }
            None => false,
        }
    }

    pub fn set_watched(&mut self, watched: bool) {
        self.watched = watched;
        self.recount_adjustment(false);
    }

    pub fn disconnect(&mut self, device: DeviceId) {
        if let Some(menu) = &mut self.menu {
            menu.removed(device);
        }
        if let Some(i) = self.unread.iter().position(|&d| d == device) {
            self.unread.swap_remove(i);
            self.untracked = self.untracked.saturating_sub(1);
            return;
        }
        let Some(i) = self.devices.iter().position(|d| d.id == device) else {
            if self.untracked > self.unread.len() {
                self.untracked -= 1;
            }
            return;
        };
        let mut removed = self.devices.remove(i);
        let at = self.presentation_time(self.batch_at);
        if let Some(tap) = &mut self.adjust
            && removed.adjusts
            && !removed.fed
        {
            tap.interrupt_pad();
            for &(c, _) in &removed.held {
                if let Some(n) = tap.number(removed.kind, removed.product, c) {
                    tap.button(n, true, false, at, true);
                }
            }
        }
        self.recount_adjustment(removed.adjusts);
        removed.held.clear();
        if removed.fed {
            self.fed_spare.push(removed.held);
        } else {
            self.spare_held.push(removed.held);
        }
        let Some(source) = removed.source else {
            return;
        };
        if self.gate.is_tripped() {
            return;
        }
        self.push(source, InputKind::Disconnected);
        if let Some(rec) = &mut self.recording {
            let at = rec.play_time(self.batch_at);
            #[expect(
                clippy::indexing_slicing,
                reason = "a source id is its device's position in `participants`, set when recording opens"
            )]
            let p = &mut rec.participants[source.index()];
            p.writer.close(at);
            p.closed = true;
        }
    }

    fn push(&mut self, source: SourceId, kind: InputKind) {
        let Some(rec) = self.recording.as_mut().filter(|r| r.stage != Stage::Sealed) else {
            return;
        };
        let received = rec.play_time(self.batch_at);
        let ev = PhysicalInputEvent {
            received,
            source,
            kind,
        };
        #[expect(
            clippy::indexing_slicing,
            reason = "a source id is its device's position in `participants`, set when recording opens"
        )]
        if rec.participants[source.index()].writer.push(ev).is_err() {
            if rec.stage == Stage::Feedback {
                rec.feedback_dropped = rec.feedback_dropped.saturating_add(1);
            } else {
                rec.overflowed = true;
            }
        }
    }

    pub fn open_recording(&mut self, now: TimeUs) -> InputStart {
        self.open_play(now, TimeUs(0))
    }

    pub fn open_play(&mut self, now: TimeUs, origin: TimeUs) -> InputStart {
        self.open_attempt(now, origin).clone()
    }

    pub fn open_attempt(&mut self, now: TimeUs, origin: TimeUs) -> &InputStart {
        self.close_recording();
        let watched = self.watched;
        let sourced = |d: &Device| d.takes_part && !watching(d, watched);
        let taking = self.devices.iter().filter(|d| sourced(d)).count();
        let n = self
            .devices
            .iter()
            .filter(|d| d.adjusts && sourced(d))
            .count();
        let left_out = taking - n + self.untracked;
        let capacity = self.config.queue_capacity;
        let mut overflowed = false;
        let mut participants = Vec::with_capacity(n);
        let mut readers = Vec::with_capacity(n);
        for kind in [DeviceKind::Controller, DeviceKind::Keyboard] {
            let devices = self.devices.iter_mut();
            for device in devices.filter(|d| d.adjusts && sourced(d) && d.kind == kind) {
                let i = participants.len();
                #[expect(
                    clippy::expect_used,
                    reason = "`SourceSet::new` bounds `max_sources` by SOURCE_LIMIT, which fits in u16"
                )]
                let source = SourceId(u16::try_from(i).expect("source ids fit in u16"));
                device.source = Some(source);
                overflowed |= device.state_lost;
                let declared = device.axes.iter().take(device.n_axes);
                let recorded: Vec<ControlId> = device
                    .recorded
                    .iter()
                    .copied()
                    .filter(|&c| {
                        device.kind != DeviceKind::Controller
                            || !is_axis(c)
                            || declared.clone().any(|a| a.control == c)
                    })
                    .collect();
                let (writer, reader) = source_queue(capacity);
                participants.push(Participant {
                    device: device.id,
                    kind: device.kind,
                    writer,
                    closed: false,
                    recorded,
                    axis_ranges: device.axis_ranges.clone(),
                    out_of_range: 0,
                    out_of_set_range: 0,
                });
                readers.push(reader);
            }
        }
        let held = n.saturating_mul(self.config.max_held.saturating_add(MAX_AXES));
        let rec = self.recording.insert(Recording {
            participants,
            readers,
            arrivals: Vec::with_capacity(self.config.max_arrivals),
            arrivals_dropped: 0,
            overflowed,
            left_out,
            origin,
            start: InputStart {
                opened_at: TimeUs(0),
                held: Vec::with_capacity(held),
            },
            stage: Stage::Play,
            feedback_dropped: 0,
        });
        snapshot(rec, &self.devices, now);
        recount(
            self.adjust.as_mut(),
            &mut self.devices,
            (Reach::Sources, self.watched),
            false,
        );
        &rec.start
    }

    #[must_use]
    pub fn holding(&self) -> bool {
        self.adjust.as_ref().is_some_and(AdjustmentTap::holding)
    }

    pub fn open_candidate(
        &mut self,
        now: TimeUs,
        origin: TimeUs,
        generation: u32,
    ) -> Option<&InputStart> {
        if self.holding() || !self.focus_held() {
            return None;
        }
        let _ = self.open_attempt(now, origin);
        let (at, origin) = (self.presentation_time(now), self.presentation_time(origin));
        if let Some(tap) = &mut self.adjust {
            tap.gate().arm(generation);
            tap.opened(generation, origin, at);
        }
        self.recording.as_ref().map(|r| &r.start)
    }

    pub fn take_readers(&mut self) -> Vec<SourceReader> {
        self.recording
            .as_mut()
            .map(|r| std::mem::take(&mut r.readers))
            .unwrap_or_default()
    }

    pub fn hand_off(&mut self) {
        if let Some(rec) = &mut self.recording {
            if rec.stage == Stage::Play {
                rec.stage = Stage::Feedback;
            }
            if let Some(tap) = &self.adjust {
                tap.gate().disarm();
            }
        }
    }

    #[must_use]
    pub fn is_handed_off(&self) -> bool {
        self.recording
            .as_ref()
            .is_some_and(|r| r.stage == Stage::Feedback)
    }

    pub fn seal_recording(&mut self) {
        if let Some(rec) = &mut self.recording {
            rec.stage = Stage::Sealed;
        }
        self.hand_off();
    }

    #[must_use]
    pub fn is_sealed(&self) -> bool {
        self.recording
            .as_ref()
            .is_some_and(|r| r.stage == Stage::Sealed)
    }

    #[must_use]
    pub fn feedback_dropped(&self) -> u64 {
        self.recording.as_ref().map_or(0, |r| r.feedback_dropped)
    }

    pub fn close_recording(&mut self) {
        self.recording = None;
        if let Some(tap) = &self.adjust {
            tap.gate().disarm();
        }
        for d in &mut self.devices {
            d.source = None;
        }
        self.recount_adjustment(false);
    }

    #[must_use]
    pub const fn is_recording(&self) -> bool {
        self.recording.is_some()
    }

    pub fn devices(&self) -> impl Iterator<Item = (DeviceId, DeviceKind)> + '_ {
        self.devices.iter().map(|d| (d.id, d.kind))
    }

    pub fn participants(&self) -> impl Iterator<Item = (DeviceId, DeviceKind)> + '_ {
        self.recording
            .iter()
            .flat_map(|r| r.participants.iter().map(|p| (p.device, p.kind)))
    }

    #[must_use]
    pub fn connection(&self, device: DeviceId) -> Option<u64> {
        self.devices
            .iter()
            .find(|d| d.id == device)
            .map(|d| d.connection)
    }

    #[must_use]
    pub fn opening(&self) -> Option<&InputStart> {
        self.recording.as_ref().map(|r| &r.start)
    }

    #[must_use]
    pub fn arrivals(&self) -> &[Arrival] {
        self.recording.as_ref().map_or(&[], |r| &r.arrivals)
    }

    #[must_use]
    pub const fn max_arrivals(&self) -> usize {
        self.config.max_arrivals
    }

    #[must_use]
    pub fn arrivals_dropped(&self) -> usize {
        self.recording.as_ref().map_or(0, |r| r.arrivals_dropped)
    }

    #[must_use]
    pub fn overflowed(&self) -> bool {
        self.recording.as_ref().is_some_and(|r| r.overflowed)
    }

    #[must_use]
    pub fn source_limited(&self) -> bool {
        self.left_out() > 0
    }

    #[must_use]
    pub fn left_out(&self) -> usize {
        self.recording.as_ref().map_or(0, |r| r.left_out)
    }
}

fn snapshot(rec: &mut Recording, devices: &[Device], now: TimeUs) {
    rec.start.opened_at = rec.play_time(now);
    let held = &mut rec.start.held;
    held.clear();
    for (p, id) in rec.participants.iter().zip(0_u16..) {
        let source = SourceId(id);
        let Some(device) = devices.iter().find(|d| d.source == Some(source)) else {
            continue;
        };
        let recorded = &p.recorded;
        held.extend(
            device
                .held
                .iter()
                .filter(|(c, _)| recorded.contains(c))
                .map(|&(c, v)| (source, c, v)),
        );
        held.extend(
            device
                .axes
                .iter()
                .take(device.n_axes)
                .zip(device.positions)
                .filter(|(a, _)| recorded.contains(&a.control))
                .filter_map(|(a, p)| p.map(|v| (source, a.control, v))),
        );
    }
}

#[derive(Clone, Copy)]
enum Reach {
    Sources,
    Taking(usize),
}

const fn watching(device: &Device, watched: bool) -> bool {
    watched && !device.fed
}

fn recount(
    tap: Option<&mut AdjustmentTap>,
    devices: &mut [Device],
    (reach, watched): (Reach, bool),
    owners_changed: bool,
) {
    let mut changed = owners_changed;
    let mut taken = 0;
    for kind in [DeviceKind::Controller, DeviceKind::Keyboard] {
        for d in devices.iter_mut().filter(|d| d.kind == kind) {
            let adjusts = watching(d, watched)
                || match reach {
                    Reach::Sources => d.source.is_some(),
                    Reach::Taking(max) => {
                        let within = d.takes_part && taken < max;
                        taken += usize::from(d.takes_part);
                        within
                    }
                };
            changed |= adjusts != d.adjusts;
            d.adjusts = adjusts;
        }
    }
    let Some(tap) = tap else {
        return;
    };
    let reaching = || devices.iter().filter(|d| d.adjusts && !d.fed);
    tap.recount(
        reaching().flat_map(|d| d.held.iter().map(|&(c, _)| (d.kind, d.product, c))),
        reaching().any(|d| d.state_lost),
        changed,
    );
}

fn resolved_relative(set: Option<&AxisMode>, product: Option<HidProduct>, cap: &AxisCap) -> bool {
    set.filter(|m| product == Some(m.product) && m.controls.contains(&cap.control))
        .map_or(cap.relative, |m| m.relative)
}

fn track(
    held: &mut Vec<(ControlId, i32)>,
    max: usize,
    control: ControlId,
    value: i32,
) -> Option<bool> {
    let found = held.iter().position(|&(c, _)| c == control);
    match found {
        Some(i) if value == 0 => {
            held.swap_remove(i);
        }
        #[expect(clippy::indexing_slicing, reason = "`i` was just found by `position`")]
        Some(i) => held[i].1 = value,
        None if value == 0 => {}
        None if held.len() < max => held.push((control, value)),
        None => return None,
    }
    Some(found.is_some())
}
