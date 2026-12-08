use bms_model::TimeUs;
use eval::{
    AxisMode, ControlId, InputKind, InputStart, PhysicalInputEvent, SourceId, SourceProfile,
};

use crate::InputAdapter;
use crate::gate::{DeviceId, Packet};
use crate::hid::AxisCap;
use crate::sources::{DeviceKind, SourceSet};

pub const REPLAY_DEVICES: u64 = u64::MAX - 0x100;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Connect(DeviceId, DeviceKind),
    Disconnect(DeviceId),
    Packet(Packet),
    FocusLoss,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScriptItem {
    pub at: TimeUs,
    pub action: Action,
}

#[derive(Clone, Debug)]
pub struct ScriptedInput {
    items: Vec<ScriptItem>,
    next: usize,
    connect_lists: Vec<Option<Vec<ControlId>>>,
    connect_axes: Vec<Vec<AxisCap>>,
    fed: bool,
}

impl ScriptedInput {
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

    #[must_use]
    pub fn with_recorded(mut self, device: DeviceId, controls: Vec<ControlId>) -> Self {
        for (item, list) in self.items.iter().zip(&mut self.connect_lists) {
            if matches!(item.action, Action::Connect(d, _) if d == device) {
                *list = Some(controls.clone());
            }
        }
        self
    }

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
        let now = sources.presentation_time(now);
        sources.tick_presentation(now);
    }
}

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
