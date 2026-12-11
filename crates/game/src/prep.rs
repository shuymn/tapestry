use bms_model::Speed;
use rules::GaugeValue;

use crate::attempt::AttemptKind;
use crate::policy::GaugeIndex;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ScreenKey {
    pub device: u64,
    pub target: [u32; 2],
    pub skin: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PrepKey {
    pub(crate) chart: u64,
    pub(crate) draw: u64,
    pub(crate) speed: Speed,
    pub(crate) kind: AttemptKind,
    pub(crate) preset: u64,
    pub(crate) displayed: GaugeIndex,
    pub(crate) screen: Option<ScreenKey>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "one flag per input of the key, named as the key's fields"
)]
pub struct Changes {
    pub chart: bool,
    pub speed: bool,
    pub kind: bool,
    pub gauges: bool,
    pub preset: bool,
    pub displayed: bool,
    pub screen: bool,
}

impl Changes {
    #[must_use]
    pub const fn none(&self) -> bool {
        !(self.chart
            || self.speed
            || self.kind
            || self.gauges
            || self.preset
            || self.displayed
            || self.screen)
    }
}

impl PrepKey {
    #[must_use]
    pub const fn screen(&self) -> Option<ScreenKey> {
        self.screen
    }

    #[must_use]
    pub fn with_screen(self, screen: ScreenKey) -> Self {
        Self {
            screen: Some(screen),
            ..self
        }
    }

    #[must_use]
    pub fn changes(&self, other: &Self) -> Changes {
        Changes {
            chart: self.chart != other.chart || self.draw != other.draw,
            speed: self.speed != other.speed,
            kind: self.kind != other.kind,
            gauges: gauges(&self.kind) != gauges(&other.kind),
            preset: self.preset != other.preset,
            displayed: self.displayed != other.displayed,
            screen: self.screen != other.screen,
        }
    }
}

fn gauges(kind: &AttemptKind) -> &[GaugeValue] {
    match kind {
        AttemptKind::Section(section) => &section.initial_gauges,
        AttemptKind::Full { .. } => &[],
    }
}

#[derive(Debug)]
pub struct PrepHandle {
    key: PrepKey,
    ticket: u64,
}

impl PrepHandle {
    #[must_use]
    pub const fn new(key: PrepKey, ticket: u64) -> Self {
        Self { key, ticket }
    }

    #[must_use]
    pub const fn key(&self) -> &PrepKey {
        &self.key
    }

    #[must_use]
    pub const fn ticket(&self) -> u64 {
        self.ticket
    }

    pub fn staged_with(&mut self, screen: ScreenKey) {
        self.key.screen = Some(screen);
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PrepPoll<T> {
    Pending,
    Done(T),
}

#[derive(Debug)]
pub enum Readiness<E> {
    Ready,
    Stale(Stale<E>),
}

#[derive(Debug)]
pub struct Stale<E> {
    pub screen: ScreenKey,
    pub lost: E,
}
