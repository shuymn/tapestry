use std::collections::BTreeMap;
use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use ::audio::{AudioEngine, Channel};
use bms_model::{AssistOptions, Lane, LnMode, TimeUs};
use chart_transform::{LaneOption, TransformId};
use eval::{
    AxisBinding, AxisMode, Binding, ControlId, DeviceProfile, ScratchSettings, SourceProfile,
};
use input::DeviceKind;
use input::hid::{AxisCap, HidProduct, is_axis, wrap_range};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::adjust_keys::{AdjustKeyError, AdjustmentKeys};
use crate::bests::ScoreTarget;
use crate::error::IoFailure;
use crate::hispeed::{Cover, Covers, HiSpeedSettings, PlayOptions, PlayOptionsError};
use crate::policy::{FailureAction, GaugeShiftFloor};
use crate::presets::UnknownPreset;
use crate::queue::{DEFAULT_QUEUED_PERIODS, QUEUED_PERIODS};
use crate::save::write_atomic;
use crate::sound_sets::{SOUND_KEYS, SoundSettings};
use crate::tuning::{Adjust, OFFSET_LIMIT_US, SPEED_KEYS};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DataRoot(PathBuf);

impl DataRoot {
    #[must_use]
    pub const fn new(path: PathBuf) -> Self {
        Self(path)
    }

    #[must_use]
    pub fn path(&self) -> &Path {
        &self.0
    }

    #[must_use]
    pub fn device_settings(&self) -> PathBuf {
        self.0.join("device.toml")
    }

    #[must_use]
    pub fn player_settings(&self) -> PathBuf {
        self.0.join("player.toml")
    }

    #[must_use]
    pub fn presets(&self) -> PathBuf {
        self.0.join("presets")
    }

    #[must_use]
    pub fn records(&self) -> PathBuf {
        self.0.join("records")
    }

    #[must_use]
    pub fn replays(&self) -> PathBuf {
        self.0.join("replays")
    }

    #[must_use]
    pub fn sound(&self) -> PathBuf {
        self.0.join("sound")
    }

    #[must_use]
    pub fn bgm(&self) -> PathBuf {
        self.0.join("bgm")
    }

    #[must_use]
    pub fn default_sounds(&self) -> PathBuf {
        self.0.join("defaultsound")
    }

    #[must_use]
    pub fn sound_sets(&self) -> PathBuf {
        self.0.join("sound-sets.toml")
    }

    #[must_use]
    pub fn sound_sets_lock(&self) -> PathBuf {
        self.0.join("sound-sets.lock")
    }

    #[must_use]
    pub fn tables(&self) -> PathBuf {
        self.0.join("tables")
    }
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum SettingsError {
    #[error("the settings file cannot be used")]
    Io(#[source] IoFailure),
    #[error("the settings file cannot be read")]
    Parse(#[source] toml::de::Error),
    #[error("the settings cannot be used: device.toml")]
    InvalidDevice(#[source] DeviceSettingsError),
    #[error("the settings cannot be used: player.toml")]
    InvalidPlayer(#[source] PlayerSettingsError),
    #[error(
        "device.toml has version {}; this tapestry reads only version {DEVICE_SETTINGS_VERSION} \
         (the system, key and background volumes). Move device.toml aside; tapestry then \
         starts from defaults, and `tapestry keys` writes a new one.",
        found.map_or_else(|| "none".to_owned(), |v| v.to_string())
    )]
    DeviceVersion { found: Option<i64> },
    #[error(
        "player.toml has version {}; this tapestry reads only version {PLAYER_SETTINGS_VERSION}, \
         where displayed_gauge counts the built-in presets' gauges easiest first (ASSIST EASY 0, \
         EASY 1, NORMAL 2, HARD 3, EX HARD 4, HAZARD 5). Check displayed_gauge and add \
         `version = {PLAYER_SETTINGS_VERSION}`, or move player.toml aside; tapestry then starts \
         from defaults.",
        found.map_or_else(|| "none".to_owned(), |v| v.to_string())
    )]
    PlayerVersion { found: Option<i64> },
}

impl From<io::Error> for SettingsError {
    fn from(e: io::Error) -> Self {
        Self::Io(e.into())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum DeviceSettingsError {
    #[error("keyboard key config")]
    KeyboardKeys(#[source] KeyError),
    #[error("controller key config")]
    ControllerKeys(#[source] KeyError),
    #[error(
        "controller key config: it does not say which controller it belongs to; \
         run `tapestry keys` again"
    )]
    ControllerUnnamed,
    #[error("{name} {value} is outside -{OFFSET_LIMIT_US} to {OFFSET_LIMIT_US}")]
    Offset { name: &'static str, value: i64 },
    #[error("{key} {} is outside 0.0 to 1.0", f32::from_bits(*.bits))]
    Volume { key: &'static str, bits: u32 },
    #[error(
        "queued_periods {0} is outside {start} to {end}",
        start = QUEUED_PERIODS.start(),
        end = QUEUED_PERIODS.end()
    )]
    QueuedPeriods(u32),
    #[error("[scratch] adjust_counts_per_step 0 is not positive")]
    AdjustCountsPerStep,
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum PlayerSettingsError {
    #[error(
        "visible_time_ms is no longer read; hi-speed is set by [hispeed] green_target \
         (Floating) or classic_hispeed_x100 (Classic); remove the line"
    )]
    VisibleTimeRemoved,
    #[error("[{section}] {setting} {value} is outside {expected}")]
    PlayOption {
        section: &'static str,
        setting: &'static str,
        value: u32,
        expected: &'static str,
    },
    #[error(transparent)]
    Preset(UnknownPreset),
    #[error("[skins.{kind}] {key} '{value}' {why}")]
    Skin {
        kind: &'static str,
        key: &'static str,
        value: String,
        why: &'static str,
    },
    #[error(
        "[{table}] has no key {key}; [skins] takes play, selection, decision and result, \
         and each of them root, entry, options and files"
    )]
    SkinKey { table: String, key: String },
    #[error("[sounds] {key} '{value}' is not an absolute path")]
    SoundRoot { key: &'static str, value: String },
    #[error("[sounds] has no key {key}; [sounds] takes sound_root, bgm_root and loop_result")]
    SoundKey { key: String },
    #[error(
        "[controls] quit_hold_ms {0} is outside {min} to {max}",
        min = QUIT_HOLD_MS.start(),
        max = QUIT_HOLD_MS.end()
    )]
    QuitHold(i64),
}

pub const QUIT_HOLD_MS: std::ops::RangeInclusive<i64> = 200..=10_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct ControlSettings {
    pub quit_hold_ms: i64,
}

impl Default for ControlSettings {
    fn default() -> Self {
        Self { quit_hold_ms: 1000 }
    }
}

impl ControlSettings {
    #[must_use]
    pub fn is_default(&self) -> bool {
        self == &Self::default()
    }

    pub fn check(&self) -> Result<(), PlayerSettingsError> {
        if QUIT_HOLD_MS.contains(&self.quit_hold_ms) {
            Ok(())
        } else {
            Err(PlayerSettingsError::QuitHold(self.quit_hold_ms))
        }
    }

    #[must_use]
    pub const fn quit_hold_us(&self) -> i64 {
        self.quit_hold_ms.saturating_mul(1000)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LaneKey {
    pub control: u32,
    pub lane: u8,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KeyConfig {
    pub lanes: Vec<LaneKey>,
    pub retry: Option<u32>,
    pub quit: Option<u32>,
    pub start: Option<u32>,
    pub select: Option<u32>,
    pub aux_negative: Option<u32>,
    pub aux_positive: Option<u32>,
    pub scratch_positive: Option<u32>,
    pub scratch_negative: Option<u32>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    Lane(u8),
    Retry,
    Quit,
    Start,
    Select,
    AuxNegative,
    AuxPositive,
    ScratchPositive,
    ScratchNegative,
}

impl Role {
    #[must_use]
    pub const fn is_adjustment(self) -> bool {
        !matches!(self, Self::Lane(_) | Self::Retry | Self::Quit)
    }
}

impl fmt::Display for Role {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Lane(0) => f.write_str("scratch"),
            Self::Lane(n) => write!(f, "key {n}"),
            Self::Retry => f.write_str("retry"),
            Self::Quit => f.write_str("quit"),
            Self::Start => f.write_str("START"),
            Self::Select => f.write_str("SELECT"),
            Self::AuxNegative => f.write_str("the auxiliary negative key"),
            Self::AuxPositive => f.write_str("the auxiliary positive key"),
            Self::ScratchPositive => f.write_str("the scratch's positive direction"),
            Self::ScratchNegative => f.write_str("the scratch's negative direction"),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum KeyError {
    #[error("control {control:#x} is bound to both {first} and {second}")]
    Overlap {
        control: u32,
        first: Role,
        second: Role,
    },
    #[error("key {control:#x} is reserved for {reserved_for}")]
    Reserved {
        control: u32,
        reserved_for: &'static str,
    },
    #[error("lane {0} does not exist (lanes are 0 to 7)")]
    NoSuchLane(u8),
    #[error("{0} takes keyboard keys only")]
    NotAKeyboardKey(Role),
    #[error(transparent)]
    Adjustment(AdjustKeyError),
}

pub const OVERLAY_KEY: u32 = 0x43;

pub const PREV_PRESET_KEY: u32 = 0x57;

pub const NEXT_PRESET_KEY: u32 = crate::keys::KEEP_KEY;

pub const ORDER_KEY: u32 = 0x03;

pub const SLOT_KEYS: [u32; 4] = [0x02, ORDER_KEY, 0x04, 0x05];

#[must_use]
pub fn reserved_key(code: u32) -> Option<&'static str> {
    if code == NEXT_PRESET_KEY {
        return Some("keeping a binding in key config and the next play preset");
    }
    if code == PREV_PRESET_KEY {
        return Some("the previous play preset");
    }
    if code == OVERLAY_KEY {
        return Some("the measurement overlay");
    }
    if code == ORDER_KEY {
        return Some("the select screen's order");
    }
    if SLOT_KEYS.contains(&code) {
        return Some("the replay slots");
    }
    if SPEED_KEYS.contains(&code) {
        return Some("hi-speed");
    }
    Adjust::from_key(code).map(Adjust::name)
}

impl KeyConfig {
    pub fn roles(&self) -> impl Iterator<Item = (u32, Role)> + '_ {
        let adjustments = [
            (self.start, Role::Start),
            (self.select, Role::Select),
            (self.aux_negative, Role::AuxNegative),
            (self.aux_positive, Role::AuxPositive),
            (self.scratch_positive, Role::ScratchPositive),
            (self.scratch_negative, Role::ScratchNegative),
        ];
        self.lanes
            .iter()
            .map(|k| (k.control, Role::Lane(k.lane)))
            .chain(self.retry.map(|c| (c, Role::Retry)))
            .chain(self.quit.map(|c| (c, Role::Quit)))
            .chain(
                adjustments
                    .into_iter()
                    .filter_map(|(c, r)| c.map(|c| (c, r))),
            )
    }

    pub fn check(&self, kind: DeviceKind) -> Result<(), KeyError> {
        let mut seen: Vec<(u32, Role)> = Vec::new();
        for (control, role) in self.roles().filter(|(_, r)| !r.is_adjustment()) {
            let key = match kind {
                DeviceKind::Keyboard => input::raw::key_identity(ControlId(control)).0,
                DeviceKind::Controller => control,
            };
            if kind != DeviceKind::Keyboard && matches!(role, Role::Retry | Role::Quit) {
                return Err(KeyError::NotAKeyboardKey(role));
            }
            if let Role::Lane(l) = role
                && Lane::new(l).is_none()
            {
                return Err(KeyError::NoSuchLane(l));
            }
            if kind == DeviceKind::Keyboard
                && let Some(reserved_for) = reserved_key(key)
            {
                return Err(KeyError::Reserved {
                    control,
                    reserved_for,
                });
            }
            if let Some(&(_, first)) = seen.iter().find(|(k, _)| *k == key) {
                return Err(KeyError::Overlap {
                    control,
                    first,
                    second: role,
                });
            }
            seen.push((key, role));
        }
        AdjustmentKeys::of(self)
            .check(kind)
            .map_err(KeyError::Adjustment)
    }

    #[must_use]
    pub fn autoplay() -> Self {
        Self {
            retry: None,
            quit: None,
            ..DeviceSettings::default().keyboard
        }
    }

    #[must_use]
    pub fn recorded(&self) -> Vec<ControlId> {
        self.roles()
            .filter(|(_, r)| !matches!(r, Role::ScratchPositive | Role::ScratchNegative))
            .map(|(c, _)| ControlId(c))
            .collect()
    }

    #[must_use]
    pub fn bindings(&self, kind: DeviceKind) -> Vec<Binding> {
        self.lanes
            .iter()
            .filter(|k| !axis_of(kind, k.control))
            .filter_map(|k| {
                Lane::new(k.lane).map(|lane| Binding {
                    control: ControlId(k.control),
                    lane,
                })
            })
            .collect()
    }

    #[must_use]
    pub fn axes(
        &self,
        kind: DeviceKind,
        scratch: &ScratchConfig,
        caps: &[AxisCap],
    ) -> Vec<AxisBinding> {
        self.lanes
            .iter()
            .filter(|k| axis_of(kind, k.control))
            .filter_map(|k| {
                let control = ControlId(k.control);
                Lane::new(k.lane).map(|lane| AxisBinding {
                    control,
                    lane,
                    scratch: scratch.settings(caps.iter().find(|c| c.control == control)),
                })
            })
            .collect()
    }
}

const fn axis_of(kind: DeviceKind, control: u32) -> bool {
    matches!(kind, DeviceKind::Controller) && is_axis(ControlId(control))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct ScratchConfig {
    pub relative: Option<bool>,
    pub wrap: Option<u32>,
    pub press_threshold: u32,
    pub hold_threshold: u32,
    pub release_after_us: u32,
    pub menu_reversed: bool,
    pub adjust_reversed: bool,
    pub adjust_counts_per_step: Option<u32>,
}

impl Default for ScratchConfig {
    fn default() -> Self {
        let d = ScratchSettings::DEFAULT;
        Self {
            relative: None,
            wrap: None,
            press_threshold: d.press_threshold,
            hold_threshold: d.hold_threshold,
            release_after_us: d.release_after_us,
            menu_reversed: false,
            adjust_reversed: false,
            adjust_counts_per_step: None,
        }
    }
}

impl ScratchConfig {
    #[must_use]
    pub fn settings(&self, cap: Option<&AxisCap>) -> ScratchSettings {
        let default_wrap = match ScratchSettings::DEFAULT.mode {
            AxisMode::Absolute { wrap } => wrap,
            AxisMode::Relative => 0,
        };
        let relative = self.relative.or(cap.map(|c| c.relative)).unwrap_or(false);
        let declared = cap.filter(|c| !c.relative).map(|c| c.wrap);
        ScratchSettings {
            mode: if relative {
                AxisMode::Relative
            } else {
                AxisMode::Absolute {
                    wrap: self.wrap.or(declared).unwrap_or(default_wrap),
                }
            },
            press_threshold: self.press_threshold,
            hold_threshold: self.hold_threshold,
            release_after_us: self.release_after_us,
        }
    }

    #[must_use]
    pub fn range(&self, cap: &AxisCap) -> Option<(i32, i32)> {
        if self.relative.unwrap_or(cap.relative) {
            return None;
        }
        match self.wrap {
            Some(wrap) => wrap_range(cap, wrap),
            None => (!cap.relative).then_some((cap.min, cap.max)),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ControllerDevice {
    pub vendor_id: u16,
    pub product_id: u16,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interface: Option<u8>,
}

impl From<HidProduct> for ControllerDevice {
    fn from(p: HidProduct) -> Self {
        Self {
            vendor_id: p.vendor_id,
            product_id: p.product_id,
            interface: p.interface,
        }
    }
}

impl From<ControllerDevice> for HidProduct {
    fn from(d: ControllerDevice) -> Self {
        Self {
            vendor_id: d.vendor_id,
            product_id: d.product_id,
            interface: d.interface,
        }
    }
}

#[must_use]
pub const fn volume_key(channel: Channel) -> &'static str {
    match channel {
        Channel::System => "system_volume",
        Channel::Key => "key_volume",
        Channel::Background => "background_volume",
    }
}

pub const DEVICE_SETTINGS_VERSION: u32 = 3;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct DeviceSettings {
    pub version: u32,
    pub keyboard: KeyConfig,
    pub controller: KeyConfig,
    pub controller_device: Option<ControllerDevice>,
    pub input_offset_us: i64,
    pub audio_offset_us: i64,
    pub display_offset_us: i64,
    pub audio_device: Option<String>,
    pub monitor: Option<String>,
    pub system_volume: f32,
    pub key_volume: f32,
    pub background_volume: f32,
    pub scratch: ScratchConfig,
    pub queued_periods: u32,
    pub library: LibrarySettings,
    pub speculation: Option<bool>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct LibrarySettings {
    pub roots: Vec<String>,
}

impl Default for DeviceSettings {
    fn default() -> Self {
        let codes = [0x2a, 0x2c, 0x1f, 0x2d, 0x20, 0x2e, 0x21, 0x2f];
        Self {
            version: DEVICE_SETTINGS_VERSION,
            keyboard: KeyConfig {
                lanes: (0..)
                    .zip(codes)
                    .map(|(lane, control)| LaneKey { control, lane })
                    .collect(),
                retry: Some(0x0e),
                quit: Some(0x01),
                start: Some(0x12),
                select: Some(0x11),
                aux_negative: Some(0xE048),
                aux_positive: Some(0xE050),
                scratch_positive: Some(0x2a),
                scratch_negative: None,
            },
            controller: KeyConfig::default(),
            controller_device: None,
            input_offset_us: 0,
            audio_offset_us: 0,
            display_offset_us: 0,
            audio_device: None,
            monitor: None,
            system_volume: 1.0,
            key_volume: 1.0,
            background_volume: 1.0,
            scratch: ScratchConfig::default(),
            queued_periods: DEFAULT_QUEUED_PERIODS,
            library: LibrarySettings::default(),
            speculation: None,
        }
    }
}

impl DeviceSettings {
    #[must_use]
    pub const fn keys(&self, kind: DeviceKind) -> &KeyConfig {
        match kind {
            DeviceKind::Keyboard => &self.keyboard,
            DeviceKind::Controller => &self.controller,
        }
    }

    pub fn validate(&self) -> Result<(), DeviceSettingsError> {
        self.keyboard
            .check(DeviceKind::Keyboard)
            .map_err(DeviceSettingsError::KeyboardKeys)?;
        self.controller
            .check(DeviceKind::Controller)
            .map_err(DeviceSettingsError::ControllerKeys)?;
        if self.controller.roles().next().is_some() && self.controller_device.is_none() {
            return Err(DeviceSettingsError::ControllerUnnamed);
        }
        for (name, value) in [
            ("input_offset_us", self.input_offset_us),
            ("display_offset_us", self.display_offset_us),
        ] {
            if !(-OFFSET_LIMIT_US..=OFFSET_LIMIT_US).contains(&value) {
                return Err(DeviceSettingsError::Offset { name, value });
            }
        }
        for channel in Channel::ALL {
            let volume = self.volume(channel);
            if !(0.0..=1.0).contains(&volume) {
                return Err(DeviceSettingsError::Volume {
                    key: volume_key(channel),
                    bits: volume.to_bits(),
                });
            }
        }
        if !QUEUED_PERIODS.contains(&self.queued_periods) {
            return Err(DeviceSettingsError::QueuedPeriods(self.queued_periods));
        }
        if self.scratch.adjust_counts_per_step == Some(0) {
            return Err(DeviceSettingsError::AdjustCountsPerStep);
        }
        Ok(())
    }

    #[must_use]
    pub const fn volume(&self, channel: Channel) -> f32 {
        match channel {
            Channel::System => self.system_volume,
            Channel::Key => self.key_volume,
            Channel::Background => self.background_volume,
        }
    }

    pub const fn set_volume(&mut self, channel: Channel, volume: f32) {
        match channel {
            Channel::System => self.system_volume = volume,
            Channel::Key => self.key_volume = volume,
            Channel::Background => self.background_volume = volume,
        }
    }

    pub fn apply_to(&self, engine: &mut AudioEngine) {
        for channel in Channel::ALL {
            let _ = engine.set_volume(channel, self.volume(channel));
        }
        engine.set_output_offset(TimeUs(self.audio_offset_us));
    }

    #[must_use]
    pub fn profile(&self, kinds: &[DeviceKind], axes: &[Vec<AxisCap>]) -> DeviceProfile {
        DeviceProfile {
            sources: kinds
                .iter()
                .enumerate()
                .map(|(i, &kind)| SourceProfile {
                    input_offset: TimeUs(self.input_offset_us),
                    bindings: self.keys(kind).bindings(kind),
                    axes: self.keys(kind).axes(
                        kind,
                        &self.scratch,
                        axes.get(i).map_or(&[], Vec::as_slice),
                    ),
                })
                .collect(),
        }
    }
}

pub const PLAYER_SETTINGS_VERSION: u32 = 2;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct PlayerSettings {
    pub version: u32,
    pub preset: String,
    pub displayed_gauge: usize,
    pub on_failure: FailureAction,
    pub gauge_shift_floor: GaugeShiftFloor,
    pub language: Language,
    pub target: ScoreTarget,
    pub lane_option: LaneOptionSetting,
    pub ln_mode: LnModeSetting,
    #[serde(skip_serializing_if = "AssistSettings::is_default")]
    pub assist: AssistSettings,
    pub hispeed: HiSpeedSettings,
    pub covers: CoverSettings,
    #[serde(skip_serializing_if = "SkinChoices::is_empty")]
    pub skins: SkinChoices,
    #[serde(skip_serializing_if = "SoundSettings::is_default")]
    pub sounds: SoundSettings,
    #[serde(skip_serializing_if = "BgaSettings::is_default")]
    pub bga: BgaSettings,
    #[serde(skip_serializing_if = "ControlSettings::is_default")]
    pub controls: ControlSettings,
}

impl Default for PlayerSettings {
    fn default() -> Self {
        Self {
            version: PLAYER_SETTINGS_VERSION,
            preset: "beatoraja-style".to_owned(),
            displayed_gauge: 2,
            on_failure: FailureAction::Close,
            gauge_shift_floor: GaugeShiftFloor::Normal,
            language: Language::Ja,
            target: ScoreTarget::Max,
            lane_option: LaneOptionSetting::Off,
            ln_mode: LnModeSetting::Ln,
            assist: AssistSettings::default(),
            hispeed: HiSpeedSettings::default(),
            covers: CoverSettings::default(),
            skins: SkinChoices::default(),
            sounds: SoundSettings::default(),
            bga: BgaSettings::default(),
            controls: ControlSettings::default(),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct AssistSettings {
    pub expand_judge: bool,
    pub constant: bool,
    pub judge_area: bool,
    pub legacy_note: bool,
    pub mark_note: bool,
    pub bpm_guide: bool,
    pub no_mine: bool,
}

impl AssistSettings {
    #[must_use]
    pub fn is_default(&self) -> bool {
        self == &Self::default()
    }

    #[must_use]
    pub const fn options(self) -> AssistOptions {
        let Self {
            expand_judge,
            constant,
            judge_area,
            legacy_note,
            mark_note,
            bpm_guide,
            no_mine,
        } = self;
        AssistOptions {
            expand_judge,
            constant,
            judge_area,
            legacy_note,
            mark_note,
            bpm_guide,
            no_mine,
        }
    }

    #[must_use]
    pub const fn of(options: AssistOptions) -> Self {
        let AssistOptions {
            expand_judge,
            constant,
            judge_area,
            legacy_note,
            mark_note,
            bpm_guide,
            no_mine,
        } = options;
        Self {
            expand_judge,
            constant,
            judge_area,
            legacy_note,
            mark_note,
            bpm_guide,
            no_mine,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum LnModeSetting {
    #[default]
    Ln,
    Cn,
    Hcn,
}

impl LnModeSetting {
    pub const ALL: [Self; 3] = [Self::Ln, Self::Cn, Self::Hcn];

    #[must_use]
    pub const fn mode(self) -> LnMode {
        match self {
            Self::Ln => LnMode::Ln,
            Self::Cn => LnMode::Cn,
            Self::Hcn => LnMode::Hcn,
        }
    }

    #[must_use]
    pub const fn of(mode: LnMode) -> Self {
        match mode {
            LnMode::Ln => Self::Ln,
            LnMode::Cn => Self::Cn,
            LnMode::Hcn => Self::Hcn,
        }
    }

    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Ln => "ln",
            Self::Cn => "cn",
            Self::Hcn => "hcn",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum LaneOptionSetting {
    #[default]
    Off,
    Mirror,
    Random,
    RRandom,
    SRandom,
}

impl LaneOptionSetting {
    pub const ALL: [Self; 5] = [
        Self::Off,
        Self::Mirror,
        Self::Random,
        Self::RRandom,
        Self::SRandom,
    ];

    #[must_use]
    pub const fn option(self) -> LaneOption {
        match self {
            Self::Off => LaneOption::Off,
            Self::Mirror => LaneOption::Mirror,
            Self::Random => LaneOption::Random,
            Self::RRandom => LaneOption::RRandom,
            Self::SRandom => LaneOption::SRandom,
        }
    }

    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Mirror => "mirror",
            Self::Random => "random",
            Self::RRandom => "r-random",
            Self::SRandom => "s-random",
        }
    }

    #[must_use]
    pub const fn index(self) -> u8 {
        match self {
            Self::Off => 0,
            Self::Mirror => 1,
            Self::Random => 2,
            Self::RRandom => 3,
            Self::SRandom => 4,
        }
    }

    #[must_use]
    pub fn of(id: TransformId) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|s| s.option().transform_id() == id)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct BgaSettings {
    pub mode: BgaMode,
    pub expand: BgaExpand,
}

impl BgaSettings {
    #[must_use]
    pub fn is_default(&self) -> bool {
        self == &Self::default()
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum BgaMode {
    #[default]
    On,
    Autoplay,
    Off,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BgaSession {
    pub settings: BgaSettings,
    pub autoplay: bool,
}

impl BgaSession {
    #[must_use]
    pub const fn shown(self) -> bool {
        match self.settings.mode {
            BgaMode::On => true,
            BgaMode::Autoplay => self.autoplay,
            BgaMode::Off => false,
        }
    }

    #[must_use]
    pub const fn expand(self) -> BgaExpand {
        self.settings.expand
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum BgaExpand {
    Full,
    #[default]
    KeepAspect,
    Off,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Language {
    #[default]
    #[serde(rename = "ja")]
    Ja,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SkinChoices {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub play: Option<SkinChoice>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selection: Option<SkinChoice>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decision: Option<SkinChoice>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<SkinChoice>,
}

impl SkinChoices {
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.play.is_none()
            && self.selection.is_none()
            && self.decision.is_none()
            && self.result.is_none()
    }

    #[must_use]
    pub const fn by_kind(&self) -> [(&'static str, Option<&SkinChoice>); 4] {
        [
            ("play", self.play.as_ref()),
            ("selection", self.selection.as_ref()),
            ("decision", self.decision.as_ref()),
            ("result", self.result.as_ref()),
        ]
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SkinChoice {
    pub root: PathBuf,
    pub entry: String,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub options: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub files: BTreeMap<String, String>,
}

impl SkinChoice {
    pub fn check(&self, kind: &'static str) -> Result<(), PlayerSettingsError> {
        let refuse = |key, value: &str, why| {
            Err(PlayerSettingsError::Skin {
                kind,
                key,
                value: value.to_owned(),
                why,
            })
        };
        if self.root.as_os_str().is_empty() {
            return refuse("root", "", "is empty");
        }
        let entry = self.entry.as_str();
        if entry.is_empty() {
            return refuse("entry", entry, "is empty");
        }
        if entry.starts_with(['/', '\\']) || entry.contains([':', '\0']) {
            return refuse("entry", entry, "is not a name relative to root");
        }
        let mut depth = 0_usize;
        for part in entry.split(['/', '\\']) {
            match part {
                "" | "." => {}
                ".." => match depth.checked_sub(1) {
                    Some(d) => depth = d,
                    None => return refuse("entry", entry, "leads out of root"),
                },
                _ => depth += 1,
            }
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct CoverSettings {
    pub sudden: u16,
    pub sudden_on: bool,
    pub lift: u16,
    pub lift_on: bool,
    pub hidden: u16,
    pub hidden_on: bool,
}

impl Default for CoverSettings {
    fn default() -> Self {
        Self::from(Covers::default())
    }
}

impl From<Covers> for CoverSettings {
    fn from(c: Covers) -> Self {
        Self {
            sudden: c.sudden.amount,
            sudden_on: c.sudden.on,
            lift: c.lift.amount,
            lift_on: c.lift.on,
            hidden: c.hidden.amount,
            hidden_on: c.hidden.on,
        }
    }
}

impl From<CoverSettings> for Covers {
    fn from(c: CoverSettings) -> Self {
        let cover = |amount, on| Cover { amount, on };
        Self {
            sudden: cover(c.sudden, c.sudden_on),
            lift: cover(c.lift, c.lift_on),
            hidden: cover(c.hidden, c.hidden_on),
        }
    }
}

impl PlayerSettings {
    pub fn options(&self) -> Result<PlayOptions, PlayerSettingsError> {
        PlayOptions::new(self.hispeed, self.covers.into()).map_err(|e| match e {
            PlayOptionsError::Invalid {
                setting,
                value,
                expected,
            } => PlayerSettingsError::PlayOption {
                section: if matches!(setting, "sudden" | "lift" | "hidden") {
                    "covers"
                } else {
                    "hispeed"
                },
                setting,
                value,
                expected,
            },
        })
    }

    pub fn set_options(&mut self, options: &PlayOptions) {
        self.hispeed = options.hispeed();
        self.covers = options.covers().into();
    }

    pub fn validate(&self) -> Result<(), PlayerSettingsError> {
        self.options()?;
        self.sounds.check()?;
        self.controls.check()?;
        for (kind, choice) in self.skins.by_kind() {
            if let Some(choice) = choice {
                choice.check(kind)?;
            }
        }
        if !rules::BUILT_IN_PRESETS.contains(&self.preset.as_str())
            && rules_toml::check_user_preset_name(&self.preset).is_err()
        {
            return Err(PlayerSettingsError::Preset(UnknownPreset(
                self.preset.clone(),
            )));
        }
        Ok(())
    }
}

pub trait SettingsFile: DeserializeOwned + Default {
    fn refuse(table: &toml::Table) -> Result<(), SettingsError>;
}

fn other_version(table: &toml::Table, expected: u32) -> Option<Option<i64>> {
    let found = match table.get("version") {
        None => None,
        Some(toml::Value::Integer(v)) => Some(*v),
        Some(_) => return None,
    };
    (found != Some(i64::from(expected))).then_some(found)
}

impl SettingsFile for DeviceSettings {
    fn refuse(table: &toml::Table) -> Result<(), SettingsError> {
        match other_version(table, DEVICE_SETTINGS_VERSION) {
            Some(found) => Err(SettingsError::DeviceVersion { found }),
            None => Ok(()),
        }
    }
}

impl SettingsFile for PlayerSettings {
    fn refuse(table: &toml::Table) -> Result<(), SettingsError> {
        if let Some(found) = other_version(table, PLAYER_SETTINGS_VERSION) {
            return Err(SettingsError::PlayerVersion { found });
        }
        if table.contains_key("visible_time_ms") {
            return Err(SettingsError::InvalidPlayer(
                PlayerSettingsError::VisibleTimeRemoved,
            ));
        }
        if let Some(toml::Value::Table(sounds)) = table.get("sounds")
            && let Some(key) = sounds.keys().find(|k| !SOUND_KEYS.contains(&k.as_str()))
        {
            return Err(SettingsError::InvalidPlayer(
                PlayerSettingsError::SoundKey { key: key.clone() },
            ));
        }
        let Some(toml::Value::Table(skins)) = table.get("skins") else {
            return Ok(());
        };
        let unknown = |table: String, key: &str| {
            SettingsError::InvalidPlayer(PlayerSettingsError::SkinKey {
                table,
                key: key.to_owned(),
            })
        };
        for (kind, choice) in skins {
            if !SKIN_KINDS.contains(&kind.as_str()) {
                return Err(unknown("skins".to_owned(), kind));
            }
            if let toml::Value::Table(choice) = choice
                && let Some(key) = choice.keys().find(|k| !SKIN_KEYS.contains(&k.as_str()))
            {
                return Err(unknown(format!("skins.{kind}"), key));
            }
        }
        Ok(())
    }
}

const SKIN_KINDS: [&str; 4] = ["play", "selection", "decision", "result"];
const SKIN_KEYS: [&str; 4] = ["root", "entry", "options", "files"];

pub fn load_settings<T: SettingsFile>(path: &Path) -> Result<T, SettingsError> {
    match fs::read_to_string(path) {
        Ok(text) => {
            let table: toml::Table = toml::from_str(&text).map_err(SettingsError::Parse)?;
            T::refuse(&table)?;
            toml::from_str(&text).map_err(SettingsError::Parse)
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(T::default()),
        Err(e) => Err(e.into()),
    }
}

pub fn save_settings<T: Serialize>(path: &Path, settings: &T) -> Result<(), SettingsError> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let text = toml::to_string(settings).expect("every settings field has a TOML form");
    write_atomic(path, text.as_bytes())?;
    Ok(())
}
