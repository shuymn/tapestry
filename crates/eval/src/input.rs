#![deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]

use bms_model::{Lane, Note, TimeUs};
use rules::GaugeValue;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SourceId(pub u16);

impl SourceId {
    #[must_use]
    pub const fn index(self) -> usize {
        self.0 as usize
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ControlId(pub u32);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InputKind {
    Control { control: ControlId, value: i32 },
    Disconnected,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PhysicalInputEvent {
    pub received: TimeUs,
    pub source: SourceId,
    pub kind: InputKind,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct InputStart {
    pub opened_at: TimeUs,
    pub held: Vec<(SourceId, ControlId, i32)>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Section {
    pub start: TimeUs,
    pub end: TimeUs,
    pub lead_in: TimeUs,
    pub initial_gauges: Vec<GaugeValue>,
}

impl Section {
    #[must_use]
    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    pub fn is_target(&self, note: &Note) -> bool {
        self.start <= note.time && note.time < self.end && note.end() < self.end
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Binding {
    pub control: ControlId,
    pub lane: Lane,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AxisMode {
    Absolute { wrap: u32 },
    Relative,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScratchSettings {
    pub mode: AxisMode,
    pub press_threshold: u32,
    pub hold_threshold: u32,
    pub release_after_us: u32,
}

impl ScratchSettings {
    pub const DEFAULT: Self = Self {
        mode: AxisMode::Absolute { wrap: 0 },
        press_threshold: 2,
        hold_threshold: 1,
        release_after_us: 100_000,
    };
}

impl Default for ScratchSettings {
    fn default() -> Self {
        Self::DEFAULT
    }
}

pub const MAX_AXES_PER_SOURCE: usize = 8;
pub const MAX_AXES: usize = 16;
pub const MAX_BINDINGS_PER_SOURCE: usize = 256;
pub const MAX_BINDINGS: usize = 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AxisBinding {
    pub control: ControlId,
    pub lane: Lane,
    pub scratch: ScratchSettings,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SourceProfile {
    pub input_offset: TimeUs,
    pub bindings: Vec<Binding>,
    pub axes: Vec<AxisBinding>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DeviceProfile {
    pub sources: Vec<SourceProfile>,
}

impl DeviceProfile {
    #[must_use]
    pub fn offset(&self, source: SourceId) -> TimeUs {
        self.sources
            .get(source.index())
            .map_or(TimeUs(0), |s| s.input_offset)
    }
}

#[must_use]
pub fn evaluation_time(ev: &PhysicalInputEvent, device: &DeviceProfile) -> TimeUs {
    TimeUs(ev.received.0.saturating_sub(device.offset(ev.source).0))
}

pub const BUTTON_EDGES_PER_SEC: usize = 60;

pub const SOURCE_BUTTON_EDGES_PER_SEC: usize = 240;

pub const AXIS_REPORTS_PER_SEC: usize = 1000;

#[must_use]
pub fn window_inputs(span: TimeUs, sources: &[(usize, usize)]) -> usize {
    let secs = u64::try_from(span.0).unwrap_or(0).div_ceil(1_000_000);
    let secs = usize::try_from(secs).unwrap_or(usize::MAX);
    sources
        .iter()
        .map(|&(buttons, axes)| {
            buttons
                .saturating_mul(BUTTON_EDGES_PER_SEC)
                .min(SOURCE_BUTTON_EDGES_PER_SEC)
                .saturating_add(axes.saturating_mul(AXIS_REPORTS_PER_SEC))
        })
        .fold(0_usize, usize::saturating_add)
        .saturating_mul(secs)
}
