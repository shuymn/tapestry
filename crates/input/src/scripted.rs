//! Fake input: a scenario or a recorded log fed by the clock.

use bms_model::TimeUs;
use eval::{
    AxisMode, ControlId, InputKind, InputStart, PhysicalInputEvent, SourceId, SourceProfile,
};

use crate::InputAdapter;
use crate::gate::{DeviceId, Packet};
use crate::hid::AxisCap;
use crate::sources::{DeviceKind, SourceSet};

pub const REPLAY_DEVICES: u64 = u64::MAX - 0x100;

/// Something that happens to the input side.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    /// A device is found.
    Connect(DeviceId, DeviceKind),
    /// A device is removed.
    Disconnect(DeviceId),
    /// A device reports a control change.
    Packet(Packet),
    /// The window loses focus: the gate's latch is set. Items after it,
    /// even at the same time, belong to a new batch.
    FocusLoss,
}

/// An action at a receive time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScriptItem {
    /// When it is received.
    pub at: TimeUs,
    /// What happens.
    pub action: Action,
}

/// Feeds a script to a [`SourceSet`] as the clock reaches each item. Items
/// with the same time form one batch, and every poll ends with a
/// publication, as the input thread's wake does. A device the script
/// connects gets the recorded controls given by
/// [`with_recorded`](Self::with_recorded), prepared for each connection
/// beforehand and moved in when it happens, so polling allocates nothing.
#[derive(Clone, Debug)]
pub struct ScriptedInput {
    items: Vec<ScriptItem>,
    next: usize,
    /// The recorded controls for each `Connect` item, by item index.
    connect_lists: Vec<Option<Vec<ControlId>>>,
    /// The axes each `Connect` item declares, by item index.
    connect_axes: Vec<Vec<AxisCap>>,
    fed: bool,
}

impl ScriptedInput {
    /// A script of `items`, ordered by time; items with equal times keep
    /// their order.
    #[must_use]
    pub fn new(mut items: Vec<ScriptItem>) -> Self {
        items.sort_by_key(|i| i.at);
        let connect_lists = vec![None; items.len()];
        let connect_axes = vec![Vec::new(); items.len()];
        Self {
            items,
            next: 0,
            connect_lists,
            connect_axes,
            fed: false,
        }
    }

    #[must_use]
    pub const fn fed(mut self) -> Self {
        self.fed = true;
        self
    }

    #[must_use]
    pub const fn log_bytes(sources: usize, held: usize, events: usize) -> usize {
        let items = sources.saturating_add(held).saturating_add(events);
        let item = size_of::<ScriptItem>()
            + size_of::<Option<Vec<ControlId>>>()
            + size_of::<Vec<AxisCap>>();
        let control = size_of::<ControlId>();
        items
            .saturating_mul(item)
            .saturating_add(held.saturating_add(events).saturating_mul(3 * control))
            .saturating_add(sources.saturating_mul(crate::hid::MAX_AXES * size_of::<AxisCap>()))
    }

    /// Declares `axes` for `device` each time the script connects it, as
    /// the adapter declares a controller's axes
    /// ([`SourceSet::add_axes`]): only declared axes are recorded.
    #[must_use]
    pub fn with_axes(mut self, device: DeviceId, axes: &[AxisCap]) -> Self {
        for (item, list) in self.items.iter().zip(&mut self.connect_axes) {
            if matches!(item.action, Action::Connect(d, _) if d == device) {
                list.clear();
                list.extend_from_slice(axes);
            }
        }
        self
    }

    /// The script with `extra` items fed among its own, each after the
    /// script's items at the same time: for packets no source records,
    /// which only the adjustment tap observes.
    #[must_use]
    pub fn with_packets(mut self, extra: impl IntoIterator<Item = ScriptItem>) -> Self {
        for item in extra {
            let at = self.items.partition_point(|i| i.at <= item.at);
            self.items.insert(at, item);
            self.connect_lists.insert(at, None);
            self.connect_axes.insert(at, Vec::new());
        }
        self
    }

    /// Records `controls` from `device` each time the script connects it.
    #[must_use]
    pub fn with_recorded(mut self, device: DeviceId, controls: Vec<ControlId>) -> Self {
        for (item, list) in self.items.iter().zip(&mut self.connect_lists) {
            if matches!(item.action, Action::Connect(d, _) if d == device) {
                *list = Some(controls.clone());
            }
        }
        self
    }

    /// A script that replays a recorded play. Source `i` becomes device
    /// `DeviceId(i)` of kind `kinds[i]`; the devices connect and press the
    /// held controls at the first poll, which must come before recording
    /// opens at `start.opened_at`. Each device records the controls its
    /// source has in the log. The events follow at their receive times, so
    /// polls after the opening record them again.
    #[must_use]
    pub fn from_log(
        start: &InputStart,
        events: &[PhysicalInputEvent],
        kinds: &[DeviceKind],
    ) -> Self {
        Self::from_log_on(start, events, kinds, (0, TimeUs(i64::MIN), TimeUs(0)))
    }

    #[must_use]
    pub fn from_log_on(
        start: &InputStart,
        events: &[PhysicalInputEvent],
        kinds: &[DeviceKind],
        (first_device, held_at, offset): (u64, TimeUs, TimeUs),
    ) -> Self {
        let id = |i: u64| DeviceId(first_device.wrapping_add(i));
        let device = |s: SourceId| id(u64::from(s.0));
        let first = held_at;
        let mut items: Vec<ScriptItem> = kinds
            .iter()
            .enumerate()
            .map(|(i, &kind)| ScriptItem {
                at: first,
                action: Action::Connect(id(i as u64), kind),
            })
            .collect();
        items.extend(start.held.iter().map(|&(s, control, value)| ScriptItem {
            at: first,
            action: Action::Packet(Packet {
                device: device(s),
                control,
                value,
                background: false,
            }),
        }));
        items.extend(events.iter().map(|ev| ScriptItem {
            at: TimeUs(ev.received.0.saturating_add(offset.0)),
            action: match ev.kind {
                InputKind::Control { control, value } => Action::Packet(Packet {
                    device: device(ev.source),
                    control,
                    value,
                    background: false,
                }),
                InputKind::Disconnected => Action::Disconnect(device(ev.source)),
            },
        }));
        // The controls of each source in the log, in one pass.
        let mut buckets: Vec<Vec<ControlId>> = vec![Vec::new(); kinds.len()];
        let controls = start
            .held
            .iter()
            .map(|&(s, c, _)| (s, c))
            .chain(events.iter().filter_map(|e| match e.kind {
                InputKind::Control { control, .. } => Some((e.source, control)),
                InputKind::Disconnected => None,
            }));
        for (source, control) in controls {
            if let Some(bucket) = buckets.get_mut(source.index()) {
                bucket.push(control);
            }
        }
        let mut script = Self::new(items);
        for (i, mut bucket) in buckets.into_iter().enumerate() {
            bucket.sort_unstable();
            bucket.dedup();
            script = script.with_recorded(id(i as u64), bucket);
        }
        script
    }

    /// The time of the next item to feed, if any.
    #[must_use]
    pub fn next_at(&self) -> Option<TimeUs> {
        self.items.get(self.next).map(|i| i.at)
    }

    #[must_use]
    pub fn next_after(&self, now: TimeUs) -> Option<TimeUs> {
        self.items
            .get(self.next..)?
            .iter()
            .map(|i| i.at)
            .find(|&at| at > now)
    }

    /// Whether every item has been fed.
    #[must_use]
    pub fn is_done(&self) -> bool {
        self.next == self.items.len()
    }
}

impl InputAdapter for ScriptedInput {
    fn poll(&mut self, now: TimeUs, sources: &mut SourceSet) {
        while let Some(&ScriptItem { at, .. }) = self.items.get(self.next)
            && at <= now
        {
            sources.begin_batch(at);
            while let Some(item) = self.items.get(self.next)
                && item.at == at
            {
                let index = self.next;
                self.next += 1;
                match item.action {
                    Action::Connect(device, kind) => {
                        if self.fed {
                            sources.connect_fed(device, kind);
                        } else {
                            sources.connect(device, kind);
                        }
                        if let Some(controls) = self.connect_lists[index].take() {
                            sources.set_recorded(device, controls);
                        }
                        sources.add_axes(device, &self.connect_axes[index]);
                    }
                    Action::Disconnect(device) => sources.disconnect(device),
                    Action::Packet(p) => {
                        sources.packet(&p);
                    }
                    Action::FocusLoss => {
                        sources.gate().latch();
                        break;
                    }
                }
            }
        }
        sources.end_batch(now);
        // The wake itself: the tap is due its ticks at the script's time
        // now, whether or not an item was.
        let now = sources.presentation_time(now);
        sources.tick_presentation(now);
    }
}

/// The axes a recorded source with `profile` declared, as far as its
/// evaluation reads them: each bound axis, relative or absolute with the
/// revolution its scratch settings resolved to ([`ScriptedInput::with_axes`]
/// for a replay).
#[must_use]
pub fn declared_axes(profile: &SourceProfile) -> Vec<AxisCap> {
    profile
        .axes
        .iter()
        .map(|a| match a.scratch.mode {
            AxisMode::Relative => AxisCap {
                control: a.control,
                relative: true,
                wrap: 0,
                min: 0,
                max: 0,
                bits: 0,
                signed: false,
            },
            AxisMode::Absolute { wrap } => AxisCap {
                control: a.control,
                relative: false,
                wrap,
                min: 0,
                max: i32::try_from(wrap.wrapping_sub(1)).unwrap_or(i32::MAX),
                bits: 0,
                signed: false,
            },
        })
        .collect()
}
