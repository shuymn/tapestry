pub const LIFETIME_US: u64 = 30_000_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Fault {
    CompletionAtWrite,
    EveryOtherPoll,
    ModeByteOnly,
    ParserOff,
    BaudOff,
    Hang,
    SlowWatchdog,
    BootHang,
    IgnoreDisarm,
    Suspend,
    KeepArmed,
    DropItem,
    Split,
    ClockOffset,
    PongOffset,
}

const ALL: [Fault; 15] = [
    Fault::CompletionAtWrite,
    Fault::EveryOtherPoll,
    Fault::ModeByteOnly,
    Fault::ParserOff,
    Fault::BaudOff,
    Fault::Hang,
    Fault::SlowWatchdog,
    Fault::BootHang,
    Fault::IgnoreDisarm,
    Fault::Suspend,
    Fault::KeepArmed,
    Fault::DropItem,
    Fault::Split,
    Fault::ClockOffset,
    Fault::PongOffset,
];

impl Fault {
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::CompletionAtWrite => "c-at-write",
            Self::EveryOtherPoll => "every-other-poll",
            Self::ModeByteOnly => "mode-byte-only",
            Self::ParserOff => "parser-off",
            Self::BaudOff => "baud-off",
            Self::Hang => "hang",
            Self::SlowWatchdog => "watchdog-8s",
            Self::BootHang => "boot-hang",
            Self::IgnoreDisarm => "ignore-disarm",
            Self::Suspend => "suspend",
            Self::KeepArmed => "keep-armed",
            Self::DropItem => "drop-item",
            Self::Split => "split",
            Self::ClockOffset => "clock-offset",
            Self::PongOffset => "pong-offset",
        }
    }

    #[must_use]
    pub fn parse(s: &str) -> Option<Self> {
        ALL.into_iter().find(|f| f.name() == s)
    }

    #[must_use]
    pub const fn takes_arg(self) -> bool {
        matches!(self, Self::BootHang | Self::DropItem | Self::PongOffset)
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Faults {
    until: [u64; ALL.len()],
    arg: [i64; ALL.len()],
}

impl Default for Faults {
    fn default() -> Self {
        Self::new()
    }
}

impl Faults {
    #[must_use]
    pub const fn new() -> Self {
        Self {
            until: [0; ALL.len()],
            arg: [0; ALL.len()],
        }
    }

    pub fn set(&mut self, fault: Fault, arg: i64, now: u64) {
        let i = fault as usize;
        let until = match fault {
            Fault::ClockOffset => u64::MAX,
            _ => now.saturating_add(LIFETIME_US),
        };
        if let (Some(u), Some(a)) = (self.until.get_mut(i), self.arg.get_mut(i)) {
            *u = until;
            *a = arg;
        }
    }

    #[must_use]
    pub fn on(&self, fault: Fault, now: u64) -> Option<i64> {
        let i = fault as usize;
        match (self.until.get(i), self.arg.get(i)) {
            (Some(&until), Some(&arg)) if now < until => Some(arg),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_fault_clears_itself_after_its_lifetime() {
        let mut f = Faults::new();
        assert_eq!(f.on(Fault::Hang, 0), None);
        f.set(Fault::DropItem, 37, 1_000);
        assert_eq!(f.on(Fault::DropItem, 1_000), Some(37));
        assert_eq!(f.on(Fault::DropItem, 1_000 + LIFETIME_US - 1), Some(37));
        assert_eq!(f.on(Fault::DropItem, 1_000 + LIFETIME_US), None);
        f.set(Fault::ClockOffset, 0, 5);
        assert_eq!(
            f.on(Fault::ClockOffset, u64::MAX - 1),
            Some(0),
            "until reboot"
        );
    }

    #[test]
    fn every_name_parses_back() {
        for f in ALL {
            assert_eq!(Fault::parse(f.name()), Some(f));
        }
    }
}
