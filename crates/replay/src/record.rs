use bms_model::{AssistOptions, ChartIdentity, LnMode, Speed, TimeUs};
use chart_transform::TransformId;
use eval::{DeviceProfile, InputStart, PhysicalInputEvent, SourceProfile};
use rules::{GaugeValue, RulePreset};

use sha2::{Digest, Sha256};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BuildProvenance {
    Production,
    Development,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Versions {
    pub evaluator: u32,
    pub app: String,
    pub provenance: BuildProvenance,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ChartRecord {
    pub identity: ChartIdentity,
    pub random_seed: u64,
    pub transform: TransformRecord,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TransformRecord {
    pub id: String,
    pub version: u32,
}

impl From<TransformId> for TransformRecord {
    fn from(id: TransformId) -> Self {
        Self {
            id: id.id.to_owned(),
            version: id.version,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PresetRecord {
    pub id: String,
    pub sha256: [u8; 32],
    pub canonical_bytes: Vec<u8>,
}

impl PresetRecord {
    #[must_use]
    pub fn of(preset: &RulePreset) -> Self {
        let canonical_bytes = preset.canonical_bytes();
        Self {
            id: preset.id.clone(),
            sha256: Sha256::digest(&canonical_bytes).into(),
            canonical_bytes,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeviceKind {
    Keyboard,
    Controller,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReceiveMethod {
    RawInput,
    Scripted,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SourceRecord {
    pub kind: DeviceKind,
    pub receive: ReceiveMethod,
    pub profile: SourceProfile,
    pub axis_out_of_range: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WakePolicy {
    Input {
        heartbeat_us: u32,
        input_gap_us: u32,
        drain_cut: u32,
    },
    Timer {
        heartbeat_us: u32,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceRecord {
    pub sources: Vec<SourceRecord>,
    pub audio_offset: TimeUs,
    pub display_offset: TimeUs,
    pub wake: WakePolicy,
}

impl DeviceRecord {
    #[must_use]
    pub fn profile(&self) -> DeviceProfile {
        DeviceProfile {
            sources: self.sources.iter().map(|s| s.profile.clone()).collect(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PlayType {
    Full,
    MidChartStart(Practice),
    SectionRepeat(Practice),
}

impl PlayType {
    #[must_use]
    pub const fn practice(&self) -> Option<&Practice> {
        match self {
            Self::Full => None,
            Self::MidChartStart(p) | Self::SectionRepeat(p) => Some(p),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Practice {
    pub start: TimeUs,
    pub end: TimeUs,
    pub lead_in: TimeUs,
    pub attempt: u32,
    pub initial_gauges: Vec<InitialGauge>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InitialGauge {
    pub id: String,
    pub value: GaugeValue,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Arrival {
    pub at: TimeUs,
    pub kind: DeviceKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EndStatus {
    PlayedToEnd,
    EndedMidway,
    CancelledBeforePlayback(CancelReason),
}

impl EndStatus {
    #[must_use]
    pub const fn played(self) -> bool {
        !matches!(self, Self::CancelledBeforePlayback(_))
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Incomplete {
    pub overflow: bool,
    pub source_limit: bool,
    pub suspend: bool,
    pub input_failed: bool,
}

impl Incomplete {
    #[must_use]
    pub const fn any(self) -> bool {
        self.overflow || self.source_limit || self.suspend || self.input_failed
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Status {
    pub end: EndStatus,
    pub finalized: TimeUs,
    pub incomplete: Incomplete,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CancelReason {
    Quit,
    Retry,
    Close,
    FocusLost,
    Failed,
    Exhausted,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlayRecord {
    pub versions: Versions,
    pub chart: ChartRecord,
    pub preset: PresetRecord,
    pub session_policy: String,
    pub devices: DeviceRecord,
    pub play_type: PlayType,
    pub speed: Speed,
    pub ln_mode: LnMode,
    pub assist: AssistOptions,
    pub start: InputStart,
    pub start_tuning: Option<StartTuning>,
    pub events: Vec<PhysicalInputEvent>,
    pub arrivals: Vec<Arrival>,
    pub status: Status,
}

impl PlayRecord {
    #[must_use]
    pub const fn played(&self) -> bool {
        self.status.end.played()
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TuningMode {
    Classic,
    #[default]
    Floating,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TuningReference {
    #[default]
    Start,
    Maximum,
    Main,
    Minimum,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TuningCover {
    Sudden,
    Lift,
    Hidden,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CoverRecord {
    pub amount: u16,
    pub on: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HiSpeedRatio {
    pub num: u64,
    pub den: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StartTuning {
    pub mode: TuningMode,
    pub reference: TuningReference,
    pub classic_hispeed_x100: u32,
    pub classic_step_x100: u32,
    pub floating_step_x100: u32,
    pub green_target: u32,
    pub sudden: CoverRecord,
    pub lift: CoverRecord,
    pub hidden: CoverRecord,
    pub target: Option<TuningCover>,
    pub hispeed: Option<HiSpeedRatio>,
}

impl Default for StartTuning {
    fn default() -> Self {
        Self {
            mode: TuningMode::Floating,
            reference: TuningReference::Start,
            classic_hispeed_x100: 100,
            classic_step_x100: 25,
            floating_step_x100: 50,
            green_target: 300,
            sudden: CoverRecord::default(),
            lift: CoverRecord::default(),
            hidden: CoverRecord::default(),
            target: None,
            hispeed: None,
        }
    }
}

pub const CLASSIC_HISPEED_X100: std::ops::RangeInclusive<u32> = 1..=2000;
pub const CLASSIC_STEP_X100: std::ops::RangeInclusive<u32> = 1..=100;
pub const FLOATING_STEP_X100: std::ops::RangeInclusive<u32> = 5..=100;
pub const GREEN_TARGET: std::ops::RangeInclusive<u32> = 1..=6000;
pub const MAX_COVER: u16 = 1000;
pub const HISPEED_MIN: HiSpeedRatio = HiSpeedRatio { num: 1, den: 100 };
pub const HISPEED_MAX: HiSpeedRatio = HiSpeedRatio { num: 20, den: 1 };

impl HiSpeedRatio {
    #[must_use]
    pub fn is_valid(self) -> bool {
        let Self { num, den } = self;
        let (n, d) = (u128::from(num), u128::from(den));
        den != 0
            && gcd(num, den) == 1
            && n * u128::from(HISPEED_MIN.den) >= u128::from(HISPEED_MIN.num) * d
            && n * u128::from(HISPEED_MAX.den) <= u128::from(HISPEED_MAX.num) * d
    }
}

const fn gcd(mut a: u64, mut b: u64) -> u64 {
    while b != 0 {
        let t = a % b;
        a = b;
        b = t;
    }
    a
}

impl StartTuning {
    #[must_use]
    pub fn invalid(&self) -> Option<&'static str> {
        let covers = [self.sudden, self.lift, self.hidden];
        if !CLASSIC_HISPEED_X100.contains(&self.classic_hispeed_x100) {
            Some("classic hi-speed")
        } else if !CLASSIC_STEP_X100.contains(&self.classic_step_x100) {
            Some("classic step")
        } else if !FLOATING_STEP_X100.contains(&self.floating_step_x100)
            || !self.floating_step_x100.is_multiple_of(5)
        {
            Some("floating step")
        } else if !GREEN_TARGET.contains(&self.green_target) {
            Some("green target")
        } else if covers.iter().any(|c| c.amount > MAX_COVER) {
            Some("cover amount")
        } else if self.hispeed.is_some_and(|h| !h.is_valid()) {
            Some("hi-speed")
        } else {
            None
        }
    }
}
