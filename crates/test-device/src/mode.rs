#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Rate {
    #[default]
    Hz1000,
    Hz125,
}

impl Rate {
    #[must_use]
    pub const fn interval_ms(self) -> u8 {
        match self {
            Self::Hz1000 => 1,
            Self::Hz125 => 8,
        }
    }

    #[must_use]
    pub const fn interval_us(self) -> u32 {
        self.interval_ms() as u32 * 1000
    }

    #[must_use]
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "1000" => Some(Self::Hz1000),
            "125" => Some(Self::Hz125),
            _ => None,
        }
    }

    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Hz1000 => "1000",
            Self::Hz125 => "125",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Reporting {
    #[default]
    OnChange,
    Continuous,
}

impl Reporting {
    #[must_use]
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "change" => Some(Self::OnChange),
            "continuous" => Some(Self::Continuous),
            _ => None,
        }
    }

    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::OnChange => "change",
            Self::Continuous => "continuous",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Mode {
    pub rate: Rate,
    pub reporting: Reporting,
}

const TAG: u32 = 0x4D4F_0000;

impl Mode {
    #[must_use]
    pub const fn byte(self) -> u8 {
        let continuous = match self.reporting {
            Reporting::OnChange => 0,
            Reporting::Continuous => 0x10,
        };
        self.rate.interval_ms() | continuous
    }

    #[must_use]
    pub const fn from_byte(b: u8) -> Option<Self> {
        let rate = match b & 0x0F {
            1 => Rate::Hz1000,
            8 => Rate::Hz125,
            _ => return None,
        };
        let reporting = match b & 0x70 {
            0 => Reporting::OnChange,
            0x10 => Reporting::Continuous,
            _ => return None,
        };
        Some(Self { rate, reporting })
    }

    // Windows keys interface instances on VID, PID and MI, so a changed
    // `bcdDevice` makes no new device instance.
    #[must_use]
    pub const fn bcd_device(self) -> u16 {
        0x0100 | self.byte() as u16
    }

    #[must_use]
    pub const fn scratch(self) -> u32 {
        TAG | self.byte() as u32
    }

    #[must_use]
    pub const fn from_scratch(word: u32) -> Self {
        if word & 0xFFFF_FF00 != TAG {
            return Self {
                rate: Rate::Hz1000,
                reporting: Reporting::OnChange,
            };
        }
        let b = (word & 0xFF) as u8;
        match Self::from_byte(b) {
            Some(m) => m,
            None => Self {
                rate: Rate::Hz1000,
                reporting: Reporting::OnChange,
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_mode_survives_its_byte_and_scratch_word() {
        for rate in [Rate::Hz1000, Rate::Hz125] {
            for reporting in [Reporting::OnChange, Reporting::Continuous] {
                let m = Mode { rate, reporting };
                assert_eq!(Mode::from_byte(m.byte()), Some(m));
                assert_eq!(Mode::from_scratch(m.scratch()), m);
                assert_eq!(m.byte() & crate::report::PREVIOUS_VALID, 0);
                assert_eq!(m.bcd_device() >> 8, 1);
            }
        }
        assert_eq!(Mode::from_scratch(0), Mode::default());
        assert_eq!(Mode::from_scratch(0x4D4F_0003), Mode::default());
        assert_eq!(Rate::Hz125.interval_us(), 8000);
    }
}
