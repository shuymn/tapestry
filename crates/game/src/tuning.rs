use ::audio::Channel;

use crate::session::Settings;

pub const VOLUME_STEP_PERCENT: u32 = 5;
pub const MAX_VOLUME_PERCENT: u32 = 100;
pub const OFFSET_LIMIT_US: i64 = 1_000_000;
pub const OFFSET_STEP_US: i64 = 1_000;
pub const SPEED_KEYS: [u32; 2] = [0x3B, 0x3C];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Adjust {
    VolumeDown,
    VolumeUp,
    DisplayOffsetDown,
    DisplayOffsetUp,
    InputOffsetDown,
    InputOffsetUp,
}

impl Adjust {
    pub const ALL: [Self; 6] = [
        Self::VolumeDown,
        Self::VolumeUp,
        Self::DisplayOffsetDown,
        Self::DisplayOffsetUp,
        Self::InputOffsetDown,
        Self::InputOffsetUp,
    ];

    #[must_use]
    pub const fn key(self) -> u32 {
        0x3D + self as u32
    }

    #[must_use]
    pub fn from_key(code: u32) -> Option<Self> {
        Self::ALL.into_iter().find(|a| a.key() == code)
    }

    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::VolumeDown | Self::VolumeUp => "volume",
            Self::DisplayOffsetDown | Self::DisplayOffsetUp => "display offset",
            Self::InputOffsetDown | Self::InputOffsetUp => "input offset",
        }
    }

    #[must_use]
    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    pub const fn is_input_offset(self) -> bool {
        matches!(self, Self::InputOffsetDown | Self::InputOffsetUp)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Volume {
    pub percent: u32,
    pub intent: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Tuning {
    pub system: Volume,
    pub key: Volume,
    pub background: Volume,
    pub display_offset_us: i64,
    pub input_offset_us: i64,
}

impl Tuning {
    #[must_use]
    pub fn of(settings: &Settings) -> Self {
        // `Settings::load` keeps each volume within 0.0 to 1.0.
        let volume = |channel| Volume {
            percent: (settings.device.volume(channel) * 100.0).round() as u32,
            intent: false,
        };
        Self {
            system: volume(Channel::System),
            key: volume(Channel::Key),
            background: volume(Channel::Background),
            display_offset_us: settings.device.display_offset_us,
            input_offset_us: settings.device.input_offset_us,
        }
    }

    #[must_use]
    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    pub const fn channel(&self, channel: Channel) -> Volume {
        match channel {
            Channel::System => self.system,
            Channel::Key => self.key,
            Channel::Background => self.background,
        }
    }

    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    pub fn set_volume(&mut self, channel: Channel, percent: u32) {
        let volume = Volume {
            percent: percent.min(MAX_VOLUME_PERCENT),
            intent: true,
        };
        match channel {
            Channel::System => self.system = volume,
            Channel::Key => self.key = volume,
            Channel::Background => self.background = volume,
        }
    }

    #[must_use]
    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    pub fn adjust(self, adjust: Adjust) -> Self {
        let offset = |us: i64| us.clamp(-OFFSET_LIMIT_US, OFFSET_LIMIT_US);
        let mut t = self;
        match adjust {
            Adjust::VolumeDown | Adjust::VolumeUp => {
                for channel in [Channel::Key, Channel::Background] {
                    let percent = t.channel(channel).percent;
                    let stepped = if adjust == Adjust::VolumeDown {
                        percent.saturating_sub(VOLUME_STEP_PERCENT)
                    } else {
                        percent
                            .saturating_add(VOLUME_STEP_PERCENT)
                            .min(MAX_VOLUME_PERCENT)
                    };
                    if stepped != percent {
                        t.set_volume(channel, stepped);
                    }
                }
            }
            Adjust::DisplayOffsetDown => {
                t.display_offset_us = offset(t.display_offset_us.saturating_sub(OFFSET_STEP_US));
            }
            Adjust::DisplayOffsetUp => {
                t.display_offset_us = offset(t.display_offset_us.saturating_add(OFFSET_STEP_US));
            }
            Adjust::InputOffsetDown => {
                t.input_offset_us = offset(t.input_offset_us.saturating_sub(OFFSET_STEP_US));
            }
            Adjust::InputOffsetUp => {
                t.input_offset_us = offset(t.input_offset_us.saturating_add(OFFSET_STEP_US));
            }
        }
        t
    }

    #[must_use]
    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    pub fn volume(self, channel: Channel) -> f32 {
        self.channel(channel).percent as f32 / 100.0
    }

    pub fn apply_to(self, settings: &mut Settings) {
        for channel in Channel::ALL {
            if self.channel(channel).intent {
                settings.device.set_volume(channel, self.volume(channel));
            }
        }
        settings.device.display_offset_us = self.display_offset_us;
        settings.device.input_offset_us = self.input_offset_us;
    }
}
